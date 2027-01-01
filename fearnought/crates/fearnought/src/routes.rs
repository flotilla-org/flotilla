use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::iter::once;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use conversation_events::Event;
use futures_util::stream::{self, StreamExt};
use rigging_http_wire::{Encoding, Wire};
use serde::Deserialize;
use serde_json::{from_value, json, to_value, Value};
use tokio::select;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::command;
use crate::feeder::{ControlKind, OutputPart, RefusalKind, Reply};
use crate::feeders::Feeder;
use crate::server::{Refused, Run, Server, Taken, Unanswered};

/// How long a control waits for its feeder's first reply.
const REPLY_WITHIN: Duration = Duration::from_secs(30);
/// A run's input may carry pasted text and images.
const RUN_LIMIT: usize = 8 * 1024 * 1024;
const SEARCH_LIMIT: u32 = 500;

/// What conversations are read and joined by.
pub fn conversations(server: Arc<Server>) -> Router {
    Router::new()
        .route("/threads", get(threads))
        .route("/threads/{id}/events", get(events))
        .route("/threads/{id}/run", post(run))
        .route("/threads/{id}/given", get(given))
        .route("/threads/{id}/stop", post(stop))
        .route("/threads/{id}/withdraw", post(withdraw))
        .route("/threads/{id}/files", get(files))
        .route("/threads/{id}/tasks/{task}/stop", post(stop_task))
        .route("/threads/{id}/tasks/{task}/output", get(output))
        .with_state(server)
}

/// What starts, lists and stops feeders, for whoever runs the server.
pub fn control(server: Arc<Server>) -> Router {
    Router::new()
        .route("/feeders", get(feeders).post(add_feeder))
        .route("/feeders/{id}", get(feeder).delete(stop_feeder))
        .with_state(server)
}

/// The prototypes' error shape, which Wheelhouse reads as it is.
fn refuse(status: StatusCode, error: impl Into<String>) -> Response {
    (status, Json(json!({"error": error.into()}))).into_response()
}

fn refused(id: &str, refusal: Refused) -> Response {
    match refusal {
        Refused::NoThread => refuse(StatusCode::NOT_FOUND, format!("no thread {id}")),
        Refused::NoInput => refuse(StatusCode::CONFLICT, format!("thread {id} takes no input")),
        Refused::NoWithdraw => refuse(StatusCode::CONFLICT, format!("thread {id} can't withdraw a queued prompt")),
        Refused::FeederExited(why) => refuse(StatusCode::SERVICE_UNAVAILABLE, format!("thread {id}'s feeder has exited: {why}")),
        Refused::NoInterrupt(interrupt) => refuse(StatusCode::NOT_FOUND, format!("no interrupt {interrupt}")),
        Refused::Answered(by) => (StatusCode::CONFLICT, Json(json!({"error": "answered", "by": by}))).into_response(),
    }
}

fn status_of(kind: RefusalKind) -> StatusCode {
    match kind {
        RefusalKind::Refused => StatusCode::BAD_REQUEST,
        RefusalKind::NotFound => StatusCode::NOT_FOUND,
        RefusalKind::Conflict => StatusCode::CONFLICT,
        RefusalKind::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        RefusalKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

impl IntoResponse for Unanswered {
    fn into_response(self) -> Response {
        refuse(self.0, self.1)
    }
}

fn late() -> Unanswered {
    Unanswered(StatusCode::GATEWAY_TIMEOUT, "the feeder didn't answer".into())
}

type Replies = mpsc::UnboundedReceiver<Reply>;

fn put(feeder: &Feeder, kind: ControlKind) -> Result<(String, Replies), Unanswered> {
    feeder.ask(kind).map_err(|why| Unanswered(StatusCode::SERVICE_UNAVAILABLE, format!("the feeder can't be asked: {why}")))
}

/// The first of `replies`, however long it takes.
async fn first(replies: &mut Replies) -> Result<Reply, Unanswered> {
    let Some(reply) = replies.recv().await else {
        return Err(Unanswered(StatusCode::SERVICE_UNAVAILABLE, "the feeder exited before it answered".into()));
    };
    match &reply.error {
        Some(error) => Err(Unanswered(status_of(error.kind), error.reason.clone())),
        None => Ok(reply),
    }
}

/// Asks `feeder` and waits for its first reply: its result, the reply and
/// the replies that may follow.
async fn ask(feeder: &Feeder, kind: ControlKind) -> Result<(Value, Reply, Replies), Unanswered> {
    let (id, mut replies) = put(feeder, kind)?;
    let Ok(reply) = timeout(REPLY_WITHIN, first(&mut replies)).await else {
        feeder.forget(&id);
        return Err(late());
    };
    let reply = reply?;
    Ok((reply.result.clone().unwrap_or(Value::Null), reply, replies))
}

async fn threads(State(server): State<Arc<Server>>, headers: HeaderMap) -> Response {
    match Encoding::negotiate(&headers) {
        Ok(encoding) => encoding.render(StatusCode::OK, server.threads()),
        Err(refusal) => refusal.respond(&headers),
    }
}

async fn events(
    State(server): State<Arc<Server>>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let number = |key: &str| query.get(key).map(|value| value.parse::<u64>());
    if let Some(before) = number("before") {
        let Ok(before) = before else { return refuse(StatusCode::BAD_REQUEST, "before takes a seq") };
        let limit = query.get("limit").and_then(|limit| limit.parse::<u32>().ok()).filter(|&limit| limit > 0).unwrap_or(50).min(500);
        let encoding = match Encoding::negotiate(&headers) {
            Ok(encoding) => encoding,
            Err(refusal) => return refusal.respond(&headers),
        };
        return match server.page(&id, Some(before), limit) {
            Some(page) => encoding.render(StatusCode::OK, page),
            None => refuse(StatusCode::NOT_FOUND, format!("no thread {id}")),
        };
    }
    let encoding = match Encoding::negotiate_sequence(&headers) {
        Ok(encoding) => encoding,
        Err(refusal) => return refusal.respond(&headers),
    };
    let after = match number("after").transpose() {
        Ok(after) => after,
        Err(_) => return refuse(StatusCode::BAD_REQUEST, "after takes a seq"),
    };
    let Some(watch) = server.watch(&id, after) else { return refuse(StatusCode::NOT_FOUND, format!("no thread {id}")) };
    let hello = to_value(Event::Hello(watch.hello)).unwrap_or_default();
    let head = stream::iter(once(Arc::new(hello)).chain(watch.events));
    let live = stream::unfold(watch.live, |mut live| async move { live.recv().await.map(|event| (event, live)) });
    let body = head
        .chain(live)
        .filter_map(move |event| async move { encoding.encode_item(&*event).ok().map(Bytes::from).map(Ok::<_, Infallible>) });
    ([(CONTENT_TYPE, encoding.sequence_type()), (CACHE_CONTROL, "no-store")], Body::from_stream(body)).into_response()
}

async fn run(State(server): State<Arc<Server>>, Path(id): Path<String>, Wire(input): Wire<Value, RUN_LIMIT>) -> Response {
    // The one a feeder reads, as the harness keeps the history.
    let message = input.get("messages").and_then(Value::as_array).into_iter().flatten().rfind(|m| m["role"] == "user").cloned();
    let resume = input.get("resume").and_then(Value::as_array).cloned().unwrap_or_default();
    if message.is_none() && resume.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "no user message");
    }
    let mut interrupts: Vec<&str> = resume.iter().map(|e| e.get("interruptId").and_then(Value::as_str).unwrap_or_default()).collect();
    interrupts.sort_unstable();
    if interrupts.windows(2).any(|pair| pair[0] == pair[1]) {
        return refuse(StatusCode::BAD_REQUEST, "an interrupt answered twice");
    }
    let mut answer = match server.begin_run(&id, message.as_ref(), &resume) {
        Err(refusal) => return refused(&id, refusal),
        Ok(Run::Shown) => return accepted(),
        Ok(Run::Again(answer)) => answer,
        Ok(Run::New(feeder, answered)) => {
            let answer = answered.subscribe();
            // Settled apart from this request, so a run whose sender lets go
            // still settles as the feeder takes it, rather than staying held.
            tokio::spawn(async move {
                let kind = ControlKind::Run { thread_id: id.clone(), input };
                let taken = give(&feeder, kind, message.is_some()).await;
                // The answer first: an accepted prompt the server forgets as
                // the thread goes idle is one it can read the answer to.
                answered.send_replace(Some(taken.clone()));
                server.settle(&id, message.as_ref(), &resume, taken.is_ok());
            });
            answer
        }
    };
    let answered = match timeout(REPLY_WITHIN, answer.wait_for(Option::is_some)).await {
        Ok(Ok(taken)) => taken.clone(),
        Ok(Err(_)) => return refuse(StatusCode::SERVICE_UNAVAILABLE, "the run was given up on"),
        Err(_) => Some(Err(late())),
    };
    match answered {
        Some(Err(unanswered)) => unanswered.into_response(),
        _ => accepted(),
    }
}

/// A prompt's answer is waited for however long it takes: until it comes, the
/// prompt may be the agent's. An interrupt's may be given again after the wait.
async fn give(feeder: &Feeder, kind: ControlKind, prompt: bool) -> Taken {
    if !prompt {
        return ask(feeder, kind).await.map(drop);
    }
    let (_, mut replies) = put(feeder, kind)?;
    first(&mut replies).await.map(drop)
}

fn accepted() -> Response {
    (StatusCode::ACCEPTED, Json(json!({"accepted": true}))).into_response()
}

/// `repeats` tells a caller that this server gives a message offered again
/// once; one that doesn't answers this route as any it doesn't know.
async fn given(State(server): State<Arc<Server>>, Path(id): Path<String>) -> Response {
    match server.given(&id) {
        Some(messages) => Json(json!({"repeats": true, "messages": messages})).into_response(),
        None => refuse(StatusCode::NOT_FOUND, format!("no thread {id}")),
    }
}

async fn stop(State(server): State<Arc<Server>>, Path(id): Path<String>) -> Response {
    controlled(&server, &id, ControlKind::Stop { thread_id: id.clone() }).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Withdraw {
    message_id: String,
}

async fn withdraw(State(server): State<Arc<Server>>, Path(id): Path<String>, Wire(asked): Wire<Withdraw>) -> Response {
    let feeder = match server.withdrawer(&id) {
        Ok(feeder) => feeder,
        Err(refusal) => return refused(&id, refusal),
    };
    match ask(&feeder, ControlKind::Withdraw { thread_id: id.clone(), message_id: asked.message_id.clone() }).await {
        Ok((result, _, _)) => {
            if result["withdrawn"] == true {
                server.withdrawn(&id, &asked.message_id);
            }
            Json(result).into_response()
        }
        Err(unanswered) => unanswered.into_response(),
    }
}

async fn stop_task(State(server): State<Arc<Server>>, Path((id, task)): Path<(String, String)>) -> Response {
    controlled(&server, &id, ControlKind::StopTask { thread_id: id.clone(), task_id: task }).await
}

/// A control answered by one reply, its result the response.
async fn controlled(server: &Server, id: &str, kind: ControlKind) -> Response {
    let feeder = match server.controller(id) {
        Ok(feeder) => feeder,
        Err(refusal) => return refused(id, refusal),
    };
    match ask(&feeder, kind).await {
        Ok((result, _, _)) => Json(result).into_response(),
        Err(unanswered) => unanswered.into_response(),
    }
}

#[derive(Deserialize)]
struct Asked {
    #[serde(default)]
    q: String,
    limit: Option<String>,
}

async fn files(State(server): State<Arc<Server>>, Path(id): Path<String>, Query(asked): Query<Asked>, headers: HeaderMap) -> Response {
    let encoding = match Encoding::negotiate(&headers) {
        Ok(encoding) => encoding,
        Err(refusal) => return refusal.respond(&headers),
    };
    let feeder = match server.controller(&id) {
        Ok(feeder) => feeder,
        Err(refusal) => return refused(&id, refusal),
    };
    let limit = asked.limit.and_then(|limit| limit.parse::<u32>().ok()).filter(|&limit| limit > 0).unwrap_or(50).min(SEARCH_LIMIT);
    match ask(&feeder, ControlKind::Search { thread_id: id, query: asked.q, limit }).await {
        Ok((result, _, _)) => encoding.render(StatusCode::OK, result),
        Err(unanswered) => unanswered.into_response(),
    }
}

/// The task's output as its feeder sends it, part by part.
async fn output(State(server): State<Arc<Server>>, Path((id, task)): Path<(String, String)>) -> Response {
    let feeder = match server.controller(&id) {
        Ok(feeder) => feeder,
        Err(refusal) => return refused(&id, refusal),
    };
    let (first, reply, rest) = match ask(&feeder, ControlKind::ReadOutput { thread_id: id, task_id: task }).await {
        Ok(asked) => asked,
        Err(unanswered) => return unanswered.into_response(),
    };
    let Ok(first) = from_value::<OutputPart>(first) else {
        return refuse(StatusCode::BAD_GATEWAY, "the feeder's output is not an output part");
    };
    let media_type = first.media_type.as_deref().unwrap_or("text/plain");
    let content_type = format!("{media_type}; charset=utf-8");
    // A part that fails, or a feeder that exits before the last part, aborts
    // the body rather than ending it, so a cut output never reads as whole.
    let rest = stream::unfold(reply.more.then_some(rest), |rest| async move {
        let mut rest = rest?;
        let part = match rest.recv().await {
            None => Err("the feeder exited mid-output".to_owned()),
            Some(Reply { error: Some(error), .. }) => Err(error.reason),
            Some(reply) => match reply.result.map(from_value::<OutputPart>) {
                Some(Ok(part)) => return Some((Ok(Bytes::from(part.data)), reply.more.then_some(rest))),
                _ => Err("the feeder's output is not an output part".to_owned()),
            },
        };
        Some((part.map_err(io::Error::other), None))
    });
    let body = stream::iter([Ok(Bytes::from(first.data))]).chain(rest);
    ([(CONTENT_TYPE, content_type)], Body::from_stream(body)).into_response()
}

async fn feeders(State(server): State<Arc<Server>>) -> Response {
    Json(server.feeders().iter().map(|feeder| feeder.entry()).collect::<Vec<_>>()).into_response()
}

#[derive(Deserialize)]
struct AddFeeder {
    /// The words of its command, or else one line split as `--feeder` is.
    #[serde(default)]
    argv: Vec<String>,
    command: Option<String>,
    cwd: Option<PathBuf>,
    /// Added to the server's environment for this feeder only.
    #[serde(default)]
    env: HashMap<String, String>,
    #[serde(default)]
    until: Option<Until>,
}

/// What the reply to `POST /feeders` or `GET /feeders/{id}` waits for.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Until {
    /// The feeder's first thread, or its exit: a caller can then give that
    /// thread a run.
    Declared,
    /// The feeder's exit.
    Exited,
}

async fn add_feeder(State(server): State<Arc<Server>>, Wire(asked): Wire<AddFeeder>) -> Response {
    let argv = match (asked.argv.is_empty(), asked.command) {
        (false, None) => asked.argv,
        (true, Some(line)) => match command::split(&line) {
            Ok(argv) => argv,
            Err(why) => return refuse(StatusCode::BAD_REQUEST, why),
        },
        _ => return refuse(StatusCode::BAD_REQUEST, "name the feeder by argv or command, one of them"),
    };
    match Feeder::spawn(&server, argv, asked.cwd, asked.env).await {
        Ok(feeder) => (StatusCode::CREATED, entry_once(&server, &feeder, asked.until).await).into_response(),
        Err(error) => refuse(StatusCode::BAD_REQUEST, format!("the feeder didn't start: {error}")),
    }
}

/// `feeder`'s entry once it is `until`.
async fn entry_once(server: &Server, feeder: &Feeder, until: Option<Until>) -> Response {
    match until {
        Some(Until::Declared) => feeder.until_declared().await,
        // The server stops its feeders only once its requests are answered.
        Some(Until::Exited) => select! {
            () = feeder.until_exited() => {}
            () = server.until_closed() => return refuse(StatusCode::SERVICE_UNAVAILABLE, "the server is stopping"),
        },
        None => {}
    }
    Json(feeder.entry()).into_response()
}

#[derive(Deserialize)]
struct ReadFeeder {
    until: Option<Until>,
}

async fn feeder(State(server): State<Arc<Server>>, Path(id): Path<u64>, Query(asked): Query<ReadFeeder>) -> Response {
    match server.feeders().into_iter().find(|feeder| feeder.id == id) {
        Some(feeder) => entry_once(&server, &feeder, asked.until).await,
        None => refuse(StatusCode::NOT_FOUND, format!("no feeder {id}")),
    }
}

async fn stop_feeder(State(server): State<Arc<Server>>, Path(id): Path<u64>) -> Response {
    let Some(feeder) = server.feeders().into_iter().find(|feeder| feeder.id == id) else {
        return refuse(StatusCode::NOT_FOUND, format!("no feeder {id}"));
    };
    feeder.stop().await;
    Json(feeder.entry()).into_response()
}
