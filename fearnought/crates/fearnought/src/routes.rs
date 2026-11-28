use std::collections::HashMap;
use std::convert::Infallible;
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
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::command;
use crate::feeder::{ControlKind, OutputPart, RefusalKind, Reply};
use crate::feeders::Feeder;
use crate::server::{Refused, Server};

/// How long a control waits for its feeder's first reply.
const REPLY_WITHIN: Duration = Duration::from_secs(30);
/// A run's input may carry pasted text and images.
const RUN_LIMIT: usize = 8 * 1024 * 1024;
const SEARCH_LIMIT: u32 = 500;

pub fn router(server: Arc<Server>) -> Router {
    Router::new()
        .route("/threads", get(threads))
        .route("/threads/{id}/events", get(events))
        .route("/threads/{id}/run", post(run))
        .route("/threads/{id}/stop", post(stop))
        .route("/threads/{id}/files", get(files))
        .route("/threads/{id}/tasks/{task}/stop", post(stop_task))
        .route("/threads/{id}/tasks/{task}/output", get(output))
        .route("/feeders", get(feeders).post(add_feeder))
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

/// Why a control has no result.
struct Unanswered(StatusCode, String);

impl IntoResponse for Unanswered {
    fn into_response(self) -> Response {
        refuse(self.0, self.1)
    }
}

/// Asks `feeder` and waits for its first reply: its result, the reply and
/// the replies that may follow.
async fn ask(feeder: &Feeder, kind: ControlKind) -> Result<(Value, Reply, mpsc::UnboundedReceiver<Reply>), Unanswered> {
    let mut replies =
        feeder.ask(kind).map_err(|why| Unanswered(StatusCode::SERVICE_UNAVAILABLE, format!("the feeder can't be asked: {why}")))?;
    let reply = match timeout(REPLY_WITHIN, replies.recv()).await {
        Ok(Some(reply)) => reply,
        Ok(None) => return Err(Unanswered(StatusCode::SERVICE_UNAVAILABLE, "the feeder exited before it answered".into())),
        Err(_) => return Err(Unanswered(StatusCode::GATEWAY_TIMEOUT, "the feeder didn't answer".into())),
    };
    if let Some(error) = &reply.error {
        return Err(Unanswered(status_of(error.kind), error.reason.clone()));
    }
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
    let after = number("after").and_then(Result::ok);
    let Some(watch) = server.watch(&id, after) else { return refuse(StatusCode::NOT_FOUND, format!("no thread {id}")) };
    let hello = serde_json::to_value(Event::Hello(watch.hello)).unwrap_or_default();
    let head = stream::iter(once(Arc::new(hello)).chain(watch.events));
    let live = stream::unfold(watch.live, |mut live| async move { live.recv().await.map(|event| (event, live)) });
    let body = head
        .chain(live)
        .filter_map(move |event| async move { encoding.encode_item(&*event).ok().map(Bytes::from).map(Ok::<_, Infallible>) });
    ([(CONTENT_TYPE, encoding.sequence_type()), (CACHE_CONTROL, "no-store")], Body::from_stream(body)).into_response()
}

async fn run(State(server): State<Arc<Server>>, Path(id): Path<String>, Wire(input): Wire<Value, RUN_LIMIT>) -> Response {
    let message = input
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|m| m.iter().any(|m| m.get("role").and_then(Value::as_str) == Some("user")));
    let resume = input.get("resume").and_then(Value::as_array).cloned().unwrap_or_default();
    if !message && resume.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "no user message");
    }
    let mut interrupts: Vec<&str> = resume.iter().map(|e| e.get("interruptId").and_then(Value::as_str).unwrap_or_default()).collect();
    interrupts.sort_unstable();
    if interrupts.windows(2).any(|pair| pair[0] == pair[1]) {
        return refuse(StatusCode::BAD_REQUEST, "an interrupt answered twice");
    }
    let feeder = match server.begin_run(&id, message, &resume) {
        Ok(feeder) => feeder,
        Err(refusal) => return refused(&id, refusal),
    };
    let asked = ask(&feeder, ControlKind::Run { thread_id: id.clone(), input }).await;
    server.settle(&id, &resume, asked.is_ok());
    match asked {
        Ok(_) => (StatusCode::ACCEPTED, Json(json!({"accepted": true}))).into_response(),
        Err(unanswered) => unanswered.into_response(),
    }
}

async fn stop(State(server): State<Arc<Server>>, Path(id): Path<String>) -> Response {
    control(&server, &id, ControlKind::Stop { thread_id: id.clone() }).await
}

async fn stop_task(State(server): State<Arc<Server>>, Path((id, task)): Path<(String, String)>) -> Response {
    control(&server, &id, ControlKind::StopTask { thread_id: id.clone(), task_id: task }).await
}

/// A control answered by one reply, its result the response.
async fn control(server: &Server, id: &str, kind: ControlKind) -> Response {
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
    let first: OutputPart = serde_json::from_value(first).unwrap_or_default();
    let media_type = first.media_type.as_deref().unwrap_or("text/plain");
    let content_type = format!("{media_type}; charset=utf-8");
    let rest = (reply.more).then_some(rest);
    let rest = stream::unfold(rest, |rest| async move {
        let mut rest = rest?;
        let reply = rest.recv().await?;
        let part: OutputPart = reply.result.and_then(|result| serde_json::from_value(result).ok()).unwrap_or_default();
        Some((part.data, reply.more.then_some(rest)))
    });
    let body = stream::iter([first.data]).chain(rest).map(|data| Ok::<_, Infallible>(Bytes::from(data)));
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
    match Feeder::spawn(&server, argv, asked.cwd) {
        Ok(feeder) => (StatusCode::CREATED, Json(feeder.entry())).into_response(),
        Err(error) => refuse(StatusCode::BAD_REQUEST, format!("the feeder didn't start: {error}")),
    }
}
