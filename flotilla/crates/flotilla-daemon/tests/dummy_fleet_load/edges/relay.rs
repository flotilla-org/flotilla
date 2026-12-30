//! GitHub's webhooks through flotilla.work's relay: what GitHub sends, the relay it sends them to,
//! and the line flotillad reads them by. All of it is in the process [`outside`](super::outside).
//!
//! ```text
//! script ─webhooks─▶ relay (a real one, or StandIn) ◀─stream─ Line ◀─[relay]─ flotillad
//! ```
//!
//! The faults are the [`Line`]'s, at flotillad's side of the relay, so that they are the same with a
//! real relay. The line passes on only what this run sent: runs side by side, and whatever else the
//! install receives, do not reach each other's flotillad.

use std::{
    collections::HashMap,
    future::Future,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{body::Body, extract::Request, response::Response, Router};
use flotilla_fake_forge::github::webhook::Webhook;
use futures::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use http::{header, HeaderMap, StatusCode};
use http_body_util::BodyExt;
use hyper_util::rt::TokioIo;
use rigging_relay_protocol::{ConsumerFrame, Delivery, StreamFrame};
use serde_json::{json, Value};
use sha2::Sha256;
use tokio::{
    io::AsyncReadExt,
    sync::{mpsc, watch},
    time::{sleep_until, timeout, Instant},
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, handshake::derive_accept_key, protocol::Role, Message},
    WebSocketStream,
};
use tokio_util::task::AbortOnDropHandle;

use super::{
    outside::{count, Counts, Told},
    script,
};
use crate::env_or;

/// Which of the compared runs this one is.
pub(crate) const RUN: &str = "FLOTILLA_LOAD_RELAY_RUN";
/// A real relay to run against: its address, install, source, and the files of the install's
/// consumer token and the source's webhook secret. All of them, or none for the stand-in.
const REAL: [&str; 5] = [
    "FLOTILLA_LOAD_RELAY_URL",
    "FLOTILLA_LOAD_RELAY_INSTALL",
    "FLOTILLA_LOAD_RELAY_SOURCE",
    "FLOTILLA_LOAD_RELAY_TOKEN_FILE",
    "FLOTILLA_LOAD_RELAY_SECRET_FILE",
];
/// The changes whose events are lost, by their names in the script and separated by commas.
const LOSE: &str = "FLOTILLA_LOAD_RELAY_LOSE";
/// For how many minutes the relay is away.
const AWAY: &str = "FLOTILLA_LOAD_RELAY_AWAY_MINUTES";
/// When it goes away: a review comes just after, which waits longest for the loss to be noticed.
const AWAY_FROM: Duration = Duration::from_secs(420);

/// The events of a run, as the process outside counts them.
pub(crate) const SENT: &str = "events sent";
pub(crate) const REFUSED: &str = "events refused";
pub(crate) const RECEIVED: &str = "events received";
pub(crate) const DROPPED: &str = "events dropped";
pub(crate) const CONNECTED: &str = "relay connections";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Run {
    /// flotillad has no relay.
    Off,
    On,
    /// Some events are lost, and the relay stays connected.
    Lost,
    /// The relay cannot be reached for some minutes.
    Away,
}

impl Run {
    pub(crate) const ALL: [Self; 4] = [Self::Off, Self::On, Self::Lost, Self::Away];

    /// What the setting calls it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "on",
            Self::Lost => "lost",
            Self::Away => "away",
        }
    }

    pub(crate) fn named(name: &str) -> Self {
        let run = Self::ALL.into_iter().find(|run| run.name() == name);
        run.unwrap_or_else(|| panic!("no run is named `{name}`; there are off, on, lost and away"))
    }

    pub(crate) fn chosen() -> Option<Self> {
        std::env::var(RUN).ok().map(|name| Self::named(&name))
    }
}

/// The changes whose events are lost, which must be the script's. By default one event, which is all
/// there is of its pull request, and those of the pull requests that are then submitted.
pub(crate) fn lost_changes() -> Vec<String> {
    let lost = env_or(LOSE, "merge #7,checks passed #8,merge #8,open new 2,merge new 2".to_owned());
    let lost = lost.split(',').map(|name| name.trim().to_owned()).collect::<Vec<_>>();
    for name in &lost {
        assert!(script::steps().iter().any(|step| step.to_string() == *name), "{LOSE} names `{name}`, which is no change of the script");
    }
    lost
}

pub(crate) fn away_for() -> Duration {
    let minutes: f64 = env_or(AWAY, 5.0);
    let away = Duration::try_from_secs_f64(minutes * 60.0).unwrap_or_else(|_| panic!("{AWAY} is a number of minutes, not {minutes}"));
    assert!(AWAY_FROM + away <= script::LENGTH, "{AWAY}: the relay is to be back before the script ends");
    away
}

/// A relay, and what opens it to this run. Its files are read where they are used, and never told.
#[derive(Clone)]
pub(crate) struct Relay {
    url: url::Url,
    install: String,
    source: String,
    token_file: PathBuf,
    secret_file: PathBuf,
}

impl Relay {
    /// The relay the settings name; none where they name none.
    pub(crate) fn given() -> Option<Self> {
        let given = REAL.map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()));
        if given.iter().all(Option::is_none) {
            return None;
        }
        let missing = REAL.iter().zip(&given).filter(|(_, value)| value.is_none()).map(|(name, _)| *name).collect::<Vec<_>>();
        assert!(missing.is_empty(), "a real relay needs {} too", missing.join(", "));
        let [url, install, source, token_file, secret_file] = given.map(Option::unwrap_or_default);
        let url = url::Url::parse(&url).unwrap_or_else(|error| panic!("{}: {error}", REAL[0]));
        assert!(matches!(url.scheme(), "http" | "https"), "{} is http or https", REAL[0]);
        let relay = Self { url, install, source, token_file: token_file.into(), secret_file: secret_file.into() };
        for (file, name) in [(&relay.token_file, REAL[3]), (&relay.secret_file, REAL[4])] {
            assert!(!secret(file).is_empty(), "{name} names an empty file");
        }
        Some(relay)
    }

    /// flotillad's section for it, which reads it at `line`.
    fn section(&self, line: std::net::SocketAddr) -> String {
        let quoted = |text: &str| serde_json::to_string(text).expect("JSON");
        let (install, token) = (quoted(&self.install), quoted(&self.token_file.display().to_string()));
        format!("[relay]\nendpoint = \"http://{line}\"\ninstall_id = {install}\nconsumer_token_file = {token}\n")
    }

    fn webhook_url(&self) -> url::Url {
        let mut url = self.url.clone();
        url.path_segments_mut().expect("an http address").pop_if_empty().extend(["i", &self.install, &self.source]);
        url
    }
}

/// What a file holds, less the line's end. An error names the file and nothing of what is in it.
fn secret(file: &Path) -> String {
    match std::fs::read_to_string(file) {
        Ok(text) => text.trim().to_owned(),
        Err(error) => panic!("{}: {}", file.display(), error.kind()),
    }
}

/// Where `begin` leaves the `[relay]` section for the flotillad of this directory.
fn section(directory: &Path) -> PathBuf {
    directory.join("relay.toml")
}

/// The `[relay]` section of the flotillad that is to read this run's events; empty without one.
pub(super) fn configuration(directory: &Path) -> String {
    std::fs::read_to_string(section(directory)).unwrap_or_default()
}

/// Everything between GitHub and flotillad in one run.
pub(super) struct Events {
    line: Arc<Line>,
    webhooks: mpsc::UnboundedSender<(Webhook, String)>,
    /// For how long the relay goes away, where it does.
    away_for: Option<Duration>,
    _serving: Vec<AbortOnDropHandle<()>>,
}

impl Events {
    /// Starts it, and leaves flotillad's configuration for it in `directory`.
    pub(super) async fn begin(run: Run, directory: &Path, did: &Counts, told: &Arc<Mutex<Told>>) -> Self {
        rigging_tls::install_default_provider();
        let mut serving = Vec::new();
        let relay = match Relay::given() {
            Some(relay) => relay,
            None => {
                let (relay, served) = StandIn::serve(directory).await;
                serving.push(served);
                relay
            }
        };
        let line = Arc::new(Line {
            relay: relay.clone(),
            lose: if run == Run::Lost { lost_changes() } else { Vec::new() },
            sent: Mutex::default(),
            away: watch::Sender::new(false),
            did: Arc::clone(did),
            told: Arc::clone(told),
        });
        let (address, served) = Arc::clone(&line).serve().await;
        serving.push(served);
        let (webhooks, given) = mpsc::unbounded_channel();
        serving.push(AbortOnDropHandle::new(tokio::spawn(send(relay.clone(), given, Arc::clone(&line)))));
        std::fs::write(section(directory), relay.section(address)).expect("the relay's section");
        Self { line, webhooks, away_for: (run == Run::Away).then(away_for), _serving: serving }
    }

    /// Has GitHub send `webhook`, of the script's change `name`. It waits for no answer.
    pub(super) fn send(&self, webhook: Webhook, name: String) {
        self.webhooks.send((webhook, name)).expect("the webhooks are being sent");
    }

    /// Takes the relay away and brings it back, where this run does, the script having begun now.
    pub(super) fn faults(&self) -> Option<AbortOnDropHandle<()>> {
        let (away_for, line) = (self.away_for?, Arc::clone(&self.line));
        Some(AbortOnDropHandle::new(tokio::spawn(async move {
            tokio::time::sleep(AWAY_FROM).await;
            line.away.send_replace(true);
            tokio::time::sleep(away_for).await;
            line.away.send_replace(false);
        })))
    }
}

/// Posts each webhook as GitHub does, in turn. GitHub sends none again that failed, but this tries
/// one that the relay could not take a second and a third time, so that a run is what it says.
async fn send(relay: Relay, mut webhooks: mpsc::UnboundedReceiver<(Webhook, String)>, line: Arc<Line>) {
    let (client, url, secret) = (rigging_tls::client(), relay.webhook_url(), secret(&relay.secret_file));
    while let Some((webhook, name)) = webhooks.recv().await {
        let delivery = uuid::Uuid::new_v4().to_string();
        let body = serde_json::to_vec(&webhook.body).expect("JSON");
        let headers = headers(&webhook, &body, &delivery, &secret);
        // Known before it is sent: it can come back before the relay has answered.
        line.sent.lock().expect("the events sent").insert(delivery, name);
        let mut refused = String::new();
        for attempt in 0..3 {
            tokio::time::sleep(Duration::from_secs(attempt)).await;
            let post = client.post(url.clone()).headers(headers.clone()).body(body.clone()).timeout(Duration::from_secs(10));
            match post.send().await {
                Ok(answer) if answer.status().is_success() => {
                    refused.clear();
                    break;
                }
                Ok(answer) => refused = answer.status().to_string(),
                Err(error) => refused = error.without_url().to_string(),
            }
        }
        match refused.as_str() {
            "" => count(&line.did, SENT, 1),
            why => {
                eprintln!("the relay did not take a {} event: {why}", webhook.event);
                count(&line.did, REFUSED, 1);
            }
        }
    }
}

/// The headers GitHub's webhooks have, less the old SHA-1 signature.
fn headers(webhook: &Webhook, body: &[u8], delivery: &str, secret: &str) -> HeaderMap {
    let repository = webhook.body["repository"]["id"].to_string();
    let signature = format!("sha256={}", hex::encode(signature(secret, body).finalize().into_bytes()));
    let headers = [
        ("user-agent", "GitHub-Hookshot/760256b"),
        ("content-type", "application/json"),
        ("accept", "*/*"),
        ("x-github-event", webhook.event),
        ("x-github-delivery", delivery),
        ("x-github-hook-id", "1"),
        ("x-github-hook-installation-target-id", &repository),
        ("x-github-hook-installation-target-type", "repository"),
        ("x-hub-signature-256", &signature),
    ];
    headers.into_iter().map(|(name, value)| (header::HeaderName::from_static(name), value.parse().expect("a header"))).collect()
}

fn signature(secret: &str, body: &[u8]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("any key");
    mac.update(body);
    mac
}

type Socket = WebSocketStream<TokioIo<hyper::upgrade::Upgraded>>;

/// Answers `request` with a websocket, and has `serve` serve it.
fn websocket<F: Future<Output = ()> + Send>(mut request: Request, serve: impl FnOnce(Socket) -> F + Send + 'static) -> Response {
    let Some(key) = request.headers().get(header::SEC_WEBSOCKET_KEY).map(|key| derive_accept_key(key.as_bytes())) else {
        return answer(StatusCode::NOT_IMPLEMENTED);
    };
    let upgrade = hyper::upgrade::on(&mut request);
    tokio::spawn(async move {
        let Ok(upgraded) = upgrade.await else { return };
        serve(WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, None).await).await;
    });
    let response = Response::builder().status(StatusCode::SWITCHING_PROTOCOLS).header(header::CONNECTION, "upgrade");
    let response = response.header(header::UPGRADE, "websocket").header(header::SEC_WEBSOCKET_ACCEPT, key);
    response.body(Body::empty()).expect("an answer")
}

fn answer(status: StatusCode) -> Response {
    Response::builder().status(status).body(Body::empty()).expect("an answer")
}

/// Serves `app` on loopback.
async fn served(app: Router) -> (std::net::SocketAddr, AbortOnDropHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("an address");
    let address = listener.local_addr().expect("an address");
    let serving = tokio::spawn(async move { axum::serve(listener, app).await.expect("it serves") });
    (address, AbortOnDropHandle::new(serving))
}

/// How long the line waits for the relay to say anything before it asks, and then for the answer.
const QUIET: Duration = Duration::from_secs(45);
const ANSWER: Duration = Duration::from_secs(10);

/// Where flotillad reads the relay's stream: each of its connections is one to the relay, with its
/// own token, whose frames pass through here.
struct Line {
    relay: Relay,
    /// The changes whose events do not pass.
    lose: Vec<String>,
    /// Each event sent, by its delivery: the change it is of.
    sent: Mutex<HashMap<String, String>>,
    away: watch::Sender<bool>,
    did: Counts,
    told: Arc<Mutex<Told>>,
}

impl Line {
    async fn serve(self: Arc<Self>) -> (std::net::SocketAddr, AbortOnDropHandle<()>) {
        served(Router::new().fallback(move |request: Request| Arc::clone(&self).connect(request))).await
    }

    async fn connect(self: Arc<Self>, request: Request) -> Response {
        if *self.away.borrow() {
            // As an address that nothing answers at: whoever asked gives up.
            std::future::pending::<()>().await;
        }
        let mut url = self.relay.url.clone();
        url.set_path(&format!("{}{}", url.path().trim_end_matches('/'), request.uri().path()));
        url.set_query(request.uri().query());
        url.set_scheme(if url.scheme() == "https" { "wss" } else { "ws" }).expect("a websocket's scheme");
        let mut upstream = url.as_str().into_client_request().expect("a request");
        if let Some(token) = request.headers().get(header::AUTHORIZATION) {
            upstream.headers_mut().insert(header::AUTHORIZATION, token.clone());
        }
        match timeout(ANSWER, connect_async(upstream)).await {
            Ok(Ok((relay, _))) => {
                count(&self.did, CONNECTED, 1);
                websocket(request, |flotillad| async move { self.pass(relay, flotillad).await })
            }
            failed => {
                let why = failed
                    .map_or_else(|_| "no answer".to_owned(), |failed| failed.err().map(|error| error.to_string()).unwrap_or_default());
                eprintln!("the relay gave no stream: {why}");
                answer(StatusCode::BAD_GATEWAY)
            }
        }
    }

    /// Passes frames both ways until either end is gone, or the relay goes away.
    async fn pass<S>(&self, mut relay: WebSocketStream<S>, mut flotillad: Socket)
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        let mut away = self.away.subscribe();
        let (mut heard, mut asked) = (Instant::now(), false);
        loop {
            let passed = tokio::select! {
                () = async { drop(away.wait_for(|away| *away).await) } => break,
                frame = flotillad.next() => match frame {
                    Some(Ok(Message::Text(text))) => relay.send(Message::Text(text)).await,
                    Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                    Some(Ok(_)) => Ok(()),
                },
                frame = relay.next() => {
                    (heard, asked) = (Instant::now(), false);
                    match frame {
                        Some(Ok(Message::Text(text))) if self.passes(&text) => flotillad.send(Message::Text(text)).await,
                        Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                        Some(Ok(_)) => Ok(()),
                    }
                }
                () = sleep_until(heard + if asked { QUIET + ANSWER } else { QUIET }) => {
                    if asked {
                        return;
                    }
                    asked = true;
                    relay.send(Message::Ping(Vec::new().into())).await
                }
            };
            if passed.is_err() {
                return;
            }
        }
        // The connection stays, and nothing more comes of it: no frame, and no answer to a ping.
        // flotillad ends it once it has noticed.
        drop(relay);
        let cut = Instant::now();
        let mut unanswered = flotillad.into_inner();
        while matches!(unanswered.read(&mut [0; 1024]).await, Ok(1..)) {}
        self.told.lock().expect("what is told").noticed_after = Some(cut.elapsed().as_secs_f64());
    }

    /// Whether a frame of the relay's goes on to flotillad.
    fn passes(&self, frame: &str) -> bool {
        let Ok(StreamFrame::Delivery(delivery)) = serde_json::from_str(frame) else { return true };
        let sent = self.sent.lock().expect("the events sent");
        let Some(change) = sent.get(&delivery.delivery_id) else { return false };
        let lost = self.lose.contains(change);
        count(&self.did, if lost { DROPPED } else { RECEIVED }, 1);
        !lost
    }
}

/// A relay as small as this needs: one install with one source, whose deliveries it verifies and
/// keeps, and streams to whoever has the install's token.
struct StandIn {
    token: String,
    secret: String,
    held: Mutex<Vec<Delivery>>,
    grown: watch::Sender<()>,
}

impl StandIn {
    /// Serves one, its token and secret made for this run and left in `directory`.
    async fn serve(directory: &Path) -> (Relay, AbortOnDropHandle<()>) {
        let made = || format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let relay = Arc::new(Self { token: made(), secret: made(), held: Mutex::default(), grown: watch::channel(()).0 });
        let (token_file, secret_file) = (directory.join("relay-token"), directory.join("relay-secret"));
        std::fs::write(&token_file, &relay.token).expect("the relay's token");
        std::fs::write(&secret_file, &relay.secret).expect("the source's secret");
        let (address, serving) = served(Router::new().fallback(move |request: Request| Arc::clone(&relay).answer(request))).await;
        let url = url::Url::parse(&format!("http://{address}")).expect("an address");
        (Relay { url, install: "load".into(), source: "github".into(), token_file, secret_file }, serving)
    }

    async fn answer(self: Arc<Self>, request: Request) -> Response {
        match request.uri().path() {
            "/i/load/github" => {
                let (parts, body) = request.into_parts();
                let body = body.collect().await.expect("a webhook's body").to_bytes();
                answer(self.take(&parts.headers, &body))
            }
            "/i/load/stream" => {
                let token = request.headers().get(header::AUTHORIZATION).and_then(|token| token.to_str().ok());
                if token != Some(&format!("Bearer {}", self.token)) {
                    return answer(StatusCode::UNAUTHORIZED);
                }
                let query = request.uri().query().unwrap_or_default().as_bytes();
                let cursor = url::form_urlencoded::parse(query).find(|(name, _)| name == "cursor").and_then(|(_, at)| at.parse().ok());
                match cursor {
                    Some(cursor) => websocket(request, move |reader| async move { self.stream(cursor, reader).await }),
                    None => answer(StatusCode::BAD_REQUEST),
                }
            }
            _ => answer(StatusCode::UNAUTHORIZED),
        }
    }

    fn take(&self, headers: &HeaderMap, body: &[u8]) -> StatusCode {
        let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
        let signed = header("x-hub-signature-256").and_then(|signed| hex::decode(signed.strip_prefix("sha256=")?).ok()).unwrap_or_default();
        if signature(&self.secret, body).verify_slice(&signed).is_err() {
            return StatusCode::UNAUTHORIZED;
        }
        let (Some(event), Some(delivery_id), Ok(body)) =
            (header("x-github-event"), header("x-github-delivery"), serde_json::from_slice(body))
        else {
            return StatusCode::BAD_REQUEST;
        };
        let mut held = self.held.lock().expect("the deliveries");
        if held.iter().all(|delivery| delivery.delivery_id != delivery_id) {
            let cursor = held.len() as u64 + 1;
            held.push(Delivery {
                cursor,
                source: "github".into(),
                event: event.into(),
                delivery_id: delivery_id.into(),
                received_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                subjects: subjects(event, &body),
                fields: [("action", "/action"), ("head_ref", "/pull_request/head/ref")]
                    .into_iter()
                    .filter_map(|(name, at)| Some((name.to_owned(), body.pointer(at)?.clone())))
                    .collect(),
                body: None,
            });
            self.grown.send_replace(());
        }
        StatusCode::NO_CONTENT
    }

    async fn stream(&self, mut cursor: u64, mut reader: Socket) {
        let mut grown = self.grown.subscribe();
        let mut frames = Vec::new();
        let mut told_ready = false;
        loop {
            grown.borrow_and_update();
            {
                let held = self.held.lock().expect("the deliveries");
                frames.extend(held.iter().skip(cursor as usize).cloned().map(StreamFrame::Delivery));
                cursor = held.len() as u64;
            }
            if !std::mem::replace(&mut told_ready, true) {
                frames.push(StreamFrame::Ready { cursor });
            }
            for frame in frames.drain(..) {
                let text = serde_json::to_string(&frame).expect("JSON");
                if reader.send(Message::Text(text.into())).await.is_err() {
                    return;
                }
            }
            tokio::select! {
                _ = grown.changed() => {}
                frame = reader.next() => match frame {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(ConsumerFrame::Ack { cursor }) = serde_json::from_str(&text) {
                            frames.push(StreamFrame::Acked { cursor });
                        }
                    }
                    Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                    Some(Ok(_)) => {}
                },
            }
        }
    }
}

/// What a GitHub event is about, by the rules flotilla.work's README gives for a GitHub source.
fn subjects(event: &str, body: &Value) -> Vec<String> {
    let repository = body["repository"]["full_name"].as_str().unwrap_or_default().to_lowercase();
    let numbers = |pulls: &Value| pulls.as_array().into_iter().flatten().filter_map(|pull| pull["number"].as_u64()).collect::<Vec<_>>();
    let (kind, numbers) = match event {
        "pull_request" | "pull_request_review" => ("cr", Vec::from_iter(body["pull_request"]["number"].as_u64())),
        "check_run" | "check_suite" => ("cr", numbers(&body[event]["pull_requests"])),
        "issue_comment" if !body["issue"]["pull_request"].is_null() => ("cr", Vec::from_iter(body["issue"]["number"].as_u64())),
        "issues" | "issue_comment" => ("issue", Vec::from_iter(body["issue"]["number"].as_u64())),
        _ => return Vec::new(),
    };
    numbers.into_iter().map(|number| format!("{kind}/github.com/{repository}/{number}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn webhook(number: u64) -> Webhook {
        let body = json!({ "action": "closed", "pull_request": { "number": number, "head": { "ref": "work" } },
            "repository": { "id": 1, "full_name": "Flotilla-Load/flotilla" } });
        Webhook { event: "pull_request", body }
    }

    /// The deliveries that come within a second, then nothing.
    async fn deliveries(
        reader: &mut (impl futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin),
    ) -> Vec<Delivery> {
        let mut came = Vec::new();
        while let Ok(Some(Ok(message))) = timeout(Duration::from_secs(1), reader.next()).await {
            if let Ok(StreamFrame::Delivery(delivery)) = serde_json::from_str(message.to_text().expect("text")) {
                came.push(delivery);
            }
        }
        came
    }

    // One run through the stand-in: what is sent arrives, but for the event that is lost and what is
    // not signed. When the relay goes away the connection only falls silent, and once it is back the
    // reader has what it missed.
    #[tokio::test]
    async fn events_reach_flotillad_but_for_the_one_lost_and_while_the_relay_is_away() {
        let directory = tempfile::tempdir().expect("a directory");
        let (did, told) = (Counts::default(), Arc::new(Mutex::new(Told::default())));
        rigging_tls::install_default_provider();
        let (relay, _standing_in) = StandIn::serve(directory.path()).await;
        let line = Arc::new(Line {
            relay: relay.clone(),
            lose: vec!["merge #2".into()],
            sent: Mutex::default(),
            away: watch::Sender::new(false),
            did: Arc::clone(&did),
            told: Arc::clone(&told),
        });
        let (address, _line) = Arc::clone(&line).serve().await;
        let (webhooks, given) = mpsc::unbounded_channel();
        let _sending = AbortOnDropHandle::new(tokio::spawn(send(relay.clone(), given, Arc::clone(&line))));
        let read = |cursor: u64| {
            let url = format!("ws://{address}/i/load/stream?cursor={cursor}&bodies=false");
            let mut request = url.into_client_request().expect("a request");
            let token = format!("Bearer {}", secret(&relay.token_file));
            request.headers_mut().insert(header::AUTHORIZATION, token.parse().expect("a header"));
            connect_async(request)
        };

        let (mut reader, _) = read(0).await.expect("a stream");
        for number in 1..=3 {
            webhooks.send((webhook(number), format!("merge #{number}"))).expect("sent");
        }
        let unsigned = rigging_tls::client().post(relay.webhook_url()).header("x-github-event", "pull_request").body("{}");
        assert_eq!(unsigned.send().await.expect("an answer").status(), 401);
        let came = deliveries(&mut reader).await;
        let subjects = came.iter().flat_map(|delivery| &delivery.subjects).collect::<Vec<_>>();
        assert_eq!(subjects, ["cr/github.com/flotilla-load/flotilla/1", "cr/github.com/flotilla-load/flotilla/3"]);
        assert_eq!(came[0].fields["head_ref"], "work");

        line.away.send_replace(true);
        webhooks.send((webhook(4), "merge #4".into())).expect("sent");
        assert_eq!(deliveries(&mut reader).await, []);
        assert!(timeout(Duration::from_millis(200), read(3)).await.is_err(), "no new connection is answered");
        drop(reader);
        timeout(Duration::from_secs(5), async {
            while told.lock().expect("told").noticed_after.is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the line saw the reader give up");
        line.away.send_replace(false);
        let (mut reader, _) = read(3).await.expect("a stream");
        assert_eq!(deliveries(&mut reader).await.len(), 1);
        let did = did.lock().expect("counts").clone();
        let of = |what: &str| did.get(what).copied().unwrap_or_default();
        assert_eq!([SENT, RECEIVED, DROPPED, REFUSED].map(of), [4, 3, 1, 0]);
    }
}
