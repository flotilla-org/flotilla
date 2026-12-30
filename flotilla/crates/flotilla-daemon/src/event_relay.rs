//! Outbound consumer of the webhook relay's delivery stream. Each GitHub
//! delivery becomes the events of the subjects it names, which the forge
//! observers take; the stream is read without bodies.
//! Transport is kept behind a small session seam so the state machine can be
//! exercised without a network socket.
use std::{collections::VecDeque, path::PathBuf, sync::Arc, time::Duration};

use async_trait::async_trait;
use flotilla_address::{resolve, Address, BuiltinForges, Error as AddressError, Kind, GITHUB_FORGE_ID};
use flotilla_config::RelayConfig;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_observation::forge_events::{ChangedPart, ForgeEvent, ForgeEvents};
use futures::{SinkExt, StreamExt};
use rigging_process::atomic_write::{write_atomic, Durability};
use rigging_relay_protocol::{ConsumerFrame, Delivery, StreamFrame};
use serde::{Deserialize, Serialize};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};
use tracing::warn;

/// Parses a relay subject to its address. Hints name only public GitHub change
/// requests and issues, spelled `<cr|issue>/github.com/<owner>/<repo>/<number>`
/// by the GitHub source's configuration; anything else is refused. The canonical
/// address text is accepted too.
fn parse_hint_subject(subject: &str) -> Result<Address, AddressError> {
    let address = resolve(subject, &BuiltinForges)?;
    match address.kind() {
        Kind::ChangeRequest | Kind::Issue if address.get(Kind::Forge) == Some(GITHUB_FORGE_ID) => Ok(address),
        _ => Err(AddressError::Unrecognised(subject.to_string())),
    }
}

#[async_trait]
trait RelaySession: Send {
    async fn next(&mut self) -> Result<StreamFrame, String>;
    async fn ack(&mut self, cursor: u64) -> Result<(), String>;
}

#[async_trait]
trait RelayConnector: Send + Sync {
    async fn connect(&self, cursor: u64) -> Result<Box<dyn RelaySession>, String>;
}

/// The field a source passes a pull request's branch on as, copied from `/pull_request/head/ref`.
const HEAD_REF_FIELD: &str = "head_ref";

/// The events of GitHub's `delivery`, one for each change request or issue it names.
fn forge_events(delivery: &Delivery) -> Vec<ForgeEvent> {
    let changed = match delivery.event.as_str() {
        "check_run" | "check_suite" => ChangedPart::Checks,
        "pull_request_review" | "pull_request_review_comment" | "pull_request_review_thread" | "issue_comment" => ChangedPart::Reviews,
        _ => ChangedPart::Anything,
    };
    let head_branch = delivery.fields.get(HEAD_REF_FIELD).and_then(|branch| branch.as_str());
    let subjects = delivery.subjects.iter().filter_map(|subject| parse_hint_subject(subject).ok());
    subjects.map(|subject| ForgeEvent { subject, changed, head_branch: head_branch.map(str::to_owned) }).collect()
}

/// What takes the relay's events. None of these waits for what it causes to be read.
#[async_trait]
trait EventTarget: Send + Sync {
    async fn arrived(&self, event: &ForgeEvent);
    /// The relay no longer holds events this consumer has not seen.
    async fn missed(&self);
    /// The connection ended, however it had been.
    async fn disconnected(&self);
}

#[async_trait]
impl EventTarget for ForgeEvents {
    async fn arrived(&self, event: &ForgeEvent) {
        self.arrived(event).await;
    }
    async fn missed(&self) {
        self.missed().await;
    }
    async fn disconnected(&self) {
        self.disconnected().await;
    }
}

#[derive(Serialize, Deserialize)]
struct SavedCursor {
    install_id: String,
    cursor: u64,
}

struct CursorFile {
    path: PathBuf,
    install_id: String,
}

impl CursorFile {
    fn load(&self) -> Result<u64, String> {
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let saved: SavedCursor = serde_json::from_slice(&bytes).map_err(|e| format!("decode relay cursor: {e}"))?;
                Ok(if saved.install_id == self.install_id { saved.cursor } else { 0 })
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(format!("read relay cursor: {error}")),
        }
    }

    fn save(&self, cursor: u64) -> Result<(), String> {
        let parent = self.path.parent().ok_or("relay cursor path has no parent")?;
        std::fs::create_dir_all(parent).map_err(|e| format!("create relay state directory: {e}"))?;
        let body = serde_json::to_vec(&SavedCursor { install_id: self.install_id.clone(), cursor })
            .map_err(|e| format!("encode relay cursor: {e}"))?;
        write_atomic(&self.path, &body, None, Durability::Unsynced).map_err(|e| format!("write relay cursor: {e}"))
    }
}

struct RelayClient {
    connector: Arc<dyn RelayConnector>,
    target: Arc<dyn EventTarget>,
    cursor_file: CursorFile,
}

impl RelayClient {
    async fn run(self) {
        let mut cursor = match self.cursor_file.load() {
            Ok(cursor) => cursor,
            Err(error) => {
                warn!(%error, "relay cursor unavailable; starting from zero");
                0
            }
        };
        let mut delay = Duration::from_secs(1);
        loop {
            match self.connector.connect(cursor).await {
                Ok(mut session) => {
                    let mut connected = false;
                    loop {
                        match session.next().await {
                            Ok(frame) => {
                                connected = true;
                                delay = Duration::from_secs(1);
                                match self.process(frame, &mut cursor, &mut *session).await {
                                    Ok(()) => {}
                                    Err(error) => {
                                        warn!(%error, "relay frame processing failed");
                                        break;
                                    }
                                }
                            }
                            Err(error) => {
                                warn!(%error, "relay connection lost");
                                break;
                            }
                        }
                    }
                    if connected {
                        self.target.disconnected().await;
                    }
                }
                Err(error) => {
                    warn!(%error, "relay connection failed");
                }
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(60));
        }
    }

    async fn process(&self, frame: StreamFrame, cursor: &mut u64, session: &mut dyn RelaySession) -> Result<(), String> {
        match frame {
            StreamFrame::Delivery(delivery) => {
                if delivery.cursor <= *cursor {
                    return Ok(());
                }
                // Acknowledged once taken: the reads it asks for may wait, and a restart, which
                // loses them, reads everything followed.
                for event in forge_events(&delivery) {
                    self.target.arrived(&event).await;
                }
                self.advance(delivery.cursor, cursor, session).await?;
            }
            StreamFrame::Gap { latest_cursor, .. } => {
                self.target.missed().await;
                self.advance(latest_cursor, cursor, session).await?;
            }
            StreamFrame::Ready { .. } | StreamFrame::Acked { .. } => {}
            StreamFrame::Error { message } => return Err(message),
        }
        Ok(())
    }

    async fn advance(&self, next: u64, cursor: &mut u64, session: &mut dyn RelaySession) -> Result<(), String> {
        self.cursor_file.save(next)?;
        *cursor = next;
        session.ack(next).await
    }
}

struct HttpRelayConnector {
    endpoint: url::Url,
    config: RelayConfig,
    client: reqwest::Client,
}

impl HttpRelayConnector {
    fn new(config: RelayConfig) -> Result<Self, String> {
        let endpoint = url::Url::parse(&config.endpoint).map_err(|e| format!("invalid relay endpoint: {e}"))?;
        if !matches!(endpoint.scheme(), "https" | "http") {
            return Err("relay endpoint must be http or https".into());
        }
        if config.install_id.is_empty() || config.install_id.contains('/') {
            return Err("invalid relay install id".into());
        }
        Ok(Self { endpoint, config, client: reqwest::Client::new() })
    }

    fn stream_url(&self, cursor: u64) -> Result<url::Url, String> {
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| "relay endpoint cannot be a base URL".to_string())?
            .pop_if_empty()
            .push("i")
            .push(&self.config.install_id)
            .push("stream");
        url.query_pairs_mut().append_pair("cursor", &cursor.to_string()).append_pair("bodies", "false");
        Ok(url)
    }
}

#[async_trait]
impl RelayConnector for HttpRelayConnector {
    async fn connect(&self, cursor: u64) -> Result<Box<dyn RelaySession>, String> {
        let token = self.config.consumer_token().await?;
        let mut ws_url = self.stream_url(cursor)?;
        ws_url.set_scheme(if ws_url.scheme() == "https" { "wss" } else { "ws" }).map_err(|_| "invalid websocket scheme")?;
        let mut request = ws_url.as_str().into_client_request().map_err(|e| e.to_string())?;
        request.headers_mut().insert("Authorization", HeaderValue::from_str(&format!("Bearer {token}")).map_err(|e| e.to_string())?);
        match tokio::time::timeout(Duration::from_secs(10), connect_async(request)).await {
            Ok(Ok((socket, _))) => Ok(Box::new(WebsocketSession { socket })),
            result => {
                let error = match result {
                    Ok(Err(error)) => error.to_string(),
                    Err(_) => "websocket handshake timed out".to_string(),
                    Ok(Ok(_)) => unreachable!(),
                };
                tracing::debug!(%error, "relay websocket unavailable; using long poll");
                Ok(Box::new(LongPollSession {
                    client: self.client.clone(),
                    url: self.stream_url(cursor)?,
                    token,
                    pending: VecDeque::new(),
                    cursor,
                }))
            }
        }
    }
}

type Websocket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
struct WebsocketSession {
    socket: Websocket,
}

#[async_trait]
impl RelaySession for WebsocketSession {
    async fn next(&mut self) -> Result<StreamFrame, String> {
        loop {
            let message = match tokio::time::timeout(Duration::from_secs(45), self.socket.next()).await {
                Ok(message) => message,
                Err(_) => {
                    self.socket.send(Message::Ping(Vec::new().into())).await.map_err(|e| e.to_string())?;
                    tokio::time::timeout(Duration::from_secs(10), self.socket.next())
                        .await
                        .map_err(|_| "relay websocket heartbeat timed out".to_string())?
                }
            };
            match message {
                Some(Ok(Message::Text(text))) => return serde_json::from_str(&text).map_err(|e| e.to_string()),
                Some(Ok(Message::Close(_))) | None => return Err("websocket closed".into()),
                Some(Ok(_)) => {}
                Some(Err(error)) => return Err(error.to_string()),
            }
        }
    }
    async fn ack(&mut self, cursor: u64) -> Result<(), String> {
        let text = serde_json::to_string(&ConsumerFrame::Ack { cursor }).map_err(|e| e.to_string())?;
        self.socket.send(Message::Text(text.into())).await.map_err(|e| e.to_string())
    }
}

/// How long one long poll may take: the 20 seconds the relay holds it and time to spare, so a
/// connection that died is noticed as soon as a websocket's is.
const LONG_POLL_TIMEOUT: Duration = Duration::from_secs(45);

struct LongPollSession {
    client: reqwest::Client,
    url: url::Url,
    token: String,
    pending: VecDeque<StreamFrame>,
    cursor: u64,
}

#[async_trait]
impl RelaySession for LongPollSession {
    async fn next(&mut self) -> Result<StreamFrame, String> {
        if let Some(frame) = self.pending.pop_front() {
            return Ok(frame);
        }
        self.url
            .query_pairs_mut()
            .clear()
            .append_pair("cursor", &self.cursor.to_string())
            .append_pair("bodies", "false")
            .append_pair("wait", "20");
        let response = self
            .client
            .get(self.url.clone())
            .bearer_auth(&self.token)
            .timeout(LONG_POLL_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.to_string())?
            .error_for_status()
            .map_err(|e| e.to_string())?;
        self.pending = response.json::<VecDeque<StreamFrame>>().await.map_err(|e| e.to_string())?;
        Ok(self.pending.pop_front().unwrap_or(StreamFrame::Ready { cursor: self.cursor }))
    }

    async fn ack(&mut self, cursor: u64) -> Result<(), String> {
        let mut ack_url = self.url.clone();
        ack_url.set_query(None);
        ack_url.path_segments_mut().map_err(|_| "invalid ack URL")?.push("ack");
        self.client
            .post(ack_url)
            .bearer_auth(&self.token)
            .json(&ConsumerFrame::Ack { cursor })
            .send()
            .await
            .map_err(|e| e.to_string())?
            .error_for_status()
            .map_err(|e| e.to_string())?;
        self.cursor = cursor;
        Ok(())
    }
}

pub(crate) fn spawn(daemon: Arc<InProcessDaemon>, config: RelayConfig, state_dir: PathBuf) -> Result<tokio::task::JoinHandle<()>, String> {
    let install_id = config.install_id.clone();
    let connector = Arc::new(HttpRelayConnector::new(config)?);
    let target = Arc::new(daemon.crew().forge_events());
    let cursor_file = CursorFile { path: state_dir.join("relay-cursor.json"), install_id };
    Ok(tokio::spawn(RelayClient { connector, target, cursor_file }.run()))
}

#[cfg(test)]
mod tests {
    // HTTP audit (#1512): relay long-poll GET/ack POST and WebSocket upgrade
    // implement the relay's own ConsumerFrame/StreamFrame protocol, not an external
    // service with separately documented header requirements. The in-memory relay
    // scenarios below cover that protocol; there is no live replay fixture or
    // external-service stand-in for this owned boundary. HTTP transport coverage
    // remains separate from these lifecycle scenarios.
    use std::sync::Mutex;

    fn github_cr(number: u64) -> Address {
        Address::change_request(&flotilla_address::Forge::github(), "flotilla-org/flotilla", number).expect("change request")
    }

    use super::*;

    #[derive(Debug, PartialEq)]
    enum Told {
        Arrived(ForgeEvent),
        Missed,
        Disconnected,
    }

    #[derive(Default)]
    struct MemoryTarget(Mutex<Vec<Told>>);

    impl MemoryTarget {
        fn told(&self) -> Vec<Told> {
            std::mem::take(&mut *self.0.lock().expect("told"))
        }
        fn tell(&self, told: Told) {
            self.0.lock().expect("told").push(told);
        }
    }

    #[async_trait]
    impl EventTarget for MemoryTarget {
        async fn arrived(&self, event: &ForgeEvent) {
            self.tell(Told::Arrived(event.clone()));
        }
        async fn missed(&self) {
            self.tell(Told::Missed);
        }
        async fn disconnected(&self) {
            self.tell(Told::Disconnected);
        }
    }

    fn anything(subject: Address) -> Told {
        Told::Arrived(ForgeEvent { subject, changed: ChangedPart::Anything, head_branch: None })
    }

    struct MemoryRelay {
        horizon: u64,
        latest: u64,
        deliveries: Vec<Delivery>,
        acks: Arc<Mutex<Vec<u64>>>,
    }

    struct MemorySession {
        frames: VecDeque<StreamFrame>,
        acks: Arc<Mutex<Vec<u64>>>,
    }

    #[async_trait]
    impl RelaySession for MemorySession {
        async fn next(&mut self) -> Result<StreamFrame, String> {
            self.frames.pop_front().ok_or_else(|| "relay disconnected".into())
        }
        async fn ack(&mut self, cursor: u64) -> Result<(), String> {
            self.acks.lock().expect("acks").push(cursor);
            Ok(())
        }
    }

    fn hint(cursor: u64, subject: &str) -> Delivery {
        Delivery {
            cursor,
            source: "github".into(),
            event: "pull_request".into(),
            delivery_id: cursor.to_string(),
            received_at: "2026-11-05T18:00:00.000Z".into(),
            subjects: vec![subject.into()],
            fields: Default::default(),
            body: None,
        }
    }

    #[async_trait]
    impl RelayConnector for MemoryRelay {
        async fn connect(&self, cursor: u64) -> Result<Box<dyn RelaySession>, String> {
            let frames = if cursor < self.horizon {
                VecDeque::from([StreamFrame::Gap { oldest_cursor: self.deliveries.first().map(|d| d.cursor), latest_cursor: self.latest }])
            } else {
                let mut frames = self
                    .deliveries
                    .iter()
                    .filter(|delivery| delivery.cursor > cursor)
                    .cloned()
                    .map(StreamFrame::Delivery)
                    .collect::<VecDeque<_>>();
                if frames.is_empty() {
                    frames.push_back(StreamFrame::Ready { cursor });
                }
                frames
            };
            Ok(Box::new(MemorySession { frames, acks: Arc::clone(&self.acks) }))
        }
    }

    #[tokio::test]
    async fn a_delivery_is_told_once_under_its_subjects_address() {
        let subject = github_cr(2051);
        let target = Arc::new(MemoryTarget::default());
        let acks = Arc::new(Mutex::new(Vec::new()));
        let relay = Arc::new(MemoryRelay {
            horizon: 0,
            latest: 2,
            deliveries: vec![hint(1, "cr/GitHub.com/Flotilla-Org/Flotilla/2051"), hint(2, "cr/github.com/other/repo/10")],
            acks: Arc::clone(&acks),
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let cursor_file = CursorFile { path: dir.path().join("cursor"), install_id: "test".into() };
        let client = RelayClient { connector: relay.clone(), target: target.clone(), cursor_file };
        let mut session = relay.connect(0).await.expect("connect");
        let mut cursor = 0;
        let frame = session.next().await.expect("hint");
        client.process(frame.clone(), &mut cursor, &mut *session).await.expect("hint");
        client.process(frame, &mut cursor, &mut *session).await.expect("duplicate");
        let frame = session.next().await.expect("unowned hint");
        client.process(frame, &mut cursor, &mut *session).await.expect("unowned hint");
        let other = Address::change_request(&flotilla_address::Forge::github(), "other/repo", 10).expect("change request");
        assert_eq!(target.told(), [anything(subject), anything(other)]);
        assert_eq!(*acks.lock().expect("acks"), vec![1, 2]);
        assert_eq!(client.cursor_file.load().expect("persisted cursor"), 2);
    }

    #[tokio::test]
    async fn expired_cursor_gaps_and_resyncs_before_ack() {
        let target = Arc::new(MemoryTarget::default());
        let acks = Arc::new(Mutex::new(Vec::new()));
        let relay = Arc::new(MemoryRelay {
            horizon: 8,
            latest: 12,
            deliveries: vec![hint(8, "cr/github.com/other/repo/10")],
            acks: Arc::clone(&acks),
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let cursor_file = CursorFile { path: dir.path().join("cursor"), install_id: "test".into() };
        cursor_file.save(4).expect("initial cursor");
        let client = RelayClient { connector: relay.clone(), target: target.clone(), cursor_file };
        let mut cursor = client.cursor_file.load().expect("cursor");
        let mut session = relay.connect(cursor).await.expect("reconnect");
        let frame = session.next().await.expect("gap");
        client.process(frame, &mut cursor, &mut *session).await.expect("gap");
        assert_eq!(target.told(), [Told::Missed]);
        assert_eq!(*acks.lock().expect("acks"), vec![12]);
        assert_eq!(client.cursor_file.load().expect("cursor"), 12);
    }

    // What each kind of delivery can have changed, and the branch a source passes on. Another
    // source's delivery names no change request or issue, so it is no event of the forge's.
    #[test]
    fn a_delivery_says_what_it_can_have_changed() {
        let events = |event: &str, subject: &str, fields: serde_json::Value| {
            let fields = serde_json::from_value(fields).expect("fields");
            forge_events(&Delivery { event: event.into(), fields, ..hint(1, subject) })
        };
        let of = |event| events(event, "cr/github.com/flotilla-org/flotilla/1", serde_json::json!({"action": "x", "head_ref": "work"}));
        let expected = |changed| [ForgeEvent { subject: github_cr(1), changed, head_branch: Some("work".into()) }];
        for event in ["check_run", "check_suite"] {
            assert_eq!(of(event), expected(ChangedPart::Checks), "{event}");
        }
        for event in ["pull_request_review", "pull_request_review_comment", "pull_request_review_thread", "issue_comment"] {
            assert_eq!(of(event), expected(ChangedPart::Reviews), "{event}");
        }
        for event in ["pull_request", "one of a later day"] {
            assert_eq!(of(event), expected(ChangedPart::Anything), "{event}");
        }
        assert_eq!(events("release", "release/dev", serde_json::json!({})), []);
    }

    // A connection says nothing of events by itself; one that never answered had none to lose.
    #[tokio::test(start_paused = true)]
    async fn a_connection_is_told_only_by_what_it_brings_and_its_end() {
        let target = Arc::new(MemoryTarget::default());
        let relay = MemoryRelay { horizon: 0, latest: 0, deliveries: Vec::new(), acks: Arc::default() };
        let dir = tempfile::tempdir().expect("tempdir");
        let cursor_file = CursorFile { path: dir.path().join("cursor"), install_id: "test".into() };
        let client = RelayClient { connector: Arc::new(relay), target: target.clone(), cursor_file };
        let running = tokio::spawn(client.run());
        tokio::time::sleep(Duration::from_millis(1)).await;
        running.abort();
        assert_eq!(target.told(), [Told::Disconnected], "the ready frame told nothing");
    }

    // GitHub owners and repositories are case-insensitive, so every casing of
    // one subject has one address.
    #[test]
    fn github_subjects_parse_to_one_address_per_subject() {
        assert_eq!(
            parse_hint_subject("cr/github.com/Codertocat/Hello-World/2"),
            parse_hint_subject("cr/github.com/codertocat/hello-world/2")
        );
        assert_eq!(
            parse_hint_subject("forge:github/repo:codertocat%2Fhello-world/cr:2"),
            parse_hint_subject("cr/github.com/codertocat/hello-world/2"),
            "canonical text is the same subject"
        );
        assert_eq!(
            parse_hint_subject("issue/github.com/codertocat/hello-world/1"),
            Address::issue(&flotilla_address::Forge::github(), "codertocat/hello-world", 1)
        );
    }

    #[test]
    fn malformed_and_non_github_subjects_are_refused() {
        for invalid in ["", "cr", "cr/github.com", "cr/github.com/a/b/x", "pr/github.com/a/b/1", "cr//a/b/1", "cr/github.com/a/b/007"] {
            assert!(parse_hint_subject(invalid).is_err(), "{invalid} should not parse");
        }
        assert!(parse_hint_subject("forge:lab/repo:a%2Fb/cr:1").is_err(), "hints name public GitHub only");
        assert!(parse_hint_subject("convoy:demo").is_err());
        assert!(parse_hint_subject("sandbox/sandbox123").is_err(), "other sources' subjects are not hints");
    }
}
