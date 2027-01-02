//! The surface WebSocket through the router and the TCP listener policy, over an in-memory
//! stream: no listener is bound.
use flotilla_resources::convoy_reads;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use axum::{
    body::{to_bytes, Body},
    http::{header, Request, StatusCode},
    Router,
};
use flotilla_core::in_process::InProcessDaemon;
use flotilla_protocol::{
    AgentHookTerminalRef, Command, CommandAction, EnvironmentId, HostName, QueryCursor, QueryId, Request as RpcRequest,
    Response as RpcResponse,
};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{AccessDelivery, ConvoySpec, InputMeta, Project};
use futures::{SinkExt, StreamExt};
use rigging_http_serve::{Authentication, Caller, TcpPolicy};
use serde_json::{json, Value};
use tokio::io::DuplexStream;
use tokio_tungstenite::{
    tungstenite::{self, client::IntoClientRequest, protocol::frame::coding::CloseCode, Message as Frame},
    WebSocketStream,
};
use tower::ServiceExt;

use super::{
    surface,
    table_tests::{delivery, engine_reads, project, EngineStore},
    CallerAuth, HttpRouter, ListenerOrigin, LoginStore,
};
use crate::testkits::engine::admit_convoy;

const HOST: &str = "surface.test";
const WAIT: Duration = Duration::from_secs(10);

fn router(reads: ResourceReads, store: &EngineStore) -> Router {
    HttpRouter::builder()
        .reads(reads)
        .table_store(Arc::clone(&store.service))
        .logins(Arc::new(LoginStore::new(Arc::new(flotilla_store_testkit::PausedClock::start()))))
        .build()
        .into_router()
}

/// One client connection, served by `router` as the TCP listener serves one: its Host policy
/// and the caller its authentication would yield.
struct Client {
    socket: WebSocketStream<DuplexStream>,
    cbor: bool,
}

async fn connect(router: &Router, caller: CallerAuth, protocols: &[&str]) -> Result<Client, tungstenite::Error> {
    connect_from(router, caller, false, None, protocols).await
}

/// As [`connect`], authenticated by cookie or not, with an `Origin` header or none.
async fn connect_from(
    router: &Router,
    caller: CallerAuth,
    uses_cookie: bool,
    origin: Option<&str>,
    protocols: &[&str],
) -> Result<Client, tungstenite::Error> {
    let (client, server) = tokio::io::duplex(1 << 16);
    let policy = TcpPolicy::new([HOST.to_owned()], move |_| Some(Authentication { caller: Caller::Custom(caller.clone()), uses_cookie }));
    tokio::spawn(policy.serve_connection(server, router.clone(), std::future::pending()));
    let mut request = format!("ws://{HOST}{}", surface::PATH).into_client_request()?;
    if !protocols.is_empty() {
        request.headers_mut().insert(header::SEC_WEBSOCKET_PROTOCOL, protocols.join(", ").parse().unwrap());
    }
    if let Some(origin) = origin {
        request.headers_mut().insert(header::ORIGIN, origin.parse().unwrap());
    }
    let (socket, response) = tokio_tungstenite::client_async(request, client).await?;
    let selected = response.headers().get(header::SEC_WEBSOCKET_PROTOCOL).and_then(|value| value.to_str().ok()).map(str::to_owned);
    let mut client = Client { socket, cbor: selected.as_deref() == Some(surface::CBOR) };
    assert_eq!(client.next().await["type"], "hello");
    Ok(client)
}

async fn user(router: &Router, protocol: &str) -> Client {
    connect(router, CallerAuth::Bearer, &[protocol]).await.expect("connect")
}

impl Client {
    async fn send(&mut self, message: Value) {
        let frame = if self.cbor {
            Frame::Binary(flotilla_cbor::to_vec(&message, &Default::default()).unwrap().into())
        } else {
            Frame::Text(message.to_string().into())
        };
        self.socket.send(frame).await.expect("send");
    }

    async fn send_raw(&mut self, frame: Frame) {
        self.socket.send(frame).await.expect("send");
    }

    /// The next message; a close or a silent connection fails the test.
    async fn next(&mut self) -> Value {
        self.next_within(WAIT).await
    }

    async fn next_within(&mut self, limit: Duration) -> Value {
        loop {
            let frame = tokio::time::timeout(limit, self.socket.next()).await.expect("a message in time").expect("open").expect("frame");
            return match frame {
                Frame::Binary(bytes) => flotilla_cbor::from_slice(&bytes, &rigging_http_wire::LIMITS).unwrap(),
                Frame::Text(text) => serde_json::from_str(&text).unwrap(),
                Frame::Ping(_) | Frame::Pong(_) => continue,
                other => panic!("expected a message, got {other:?}"),
            };
        }
    }

    /// Messages up to and including the first that `last` accepts.
    async fn until(&mut self, last: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let message = self.next().await;
            let done = last(&message);
            seen.push(message);
            if done {
                return seen;
            }
        }
    }

    /// A round trip: the server answers an unknown type in order, so every frame sent before it
    /// has been handled.
    async fn fence(&mut self) -> Vec<Value> {
        self.send(json!({"type": "fence", "id": "fence"})).await;
        let mut seen = self.until(|message| message["id"] == "fence").await;
        let answer = seen.pop().unwrap();
        assert_eq!(answer["code"], "unknown_type");
        seen
    }

    async fn close_code(&mut self) -> Option<CloseCode> {
        loop {
            match tokio::time::timeout(WAIT, self.socket.next()).await.expect("closed in time") {
                Some(Ok(Frame::Close(frame))) => return frame.map(|frame| frame.code),
                Some(Ok(_)) => continue,
                Some(Err(_)) | None => return None,
            }
        }
    }
}

fn of<'a>(messages: &'a [Value], id: &str) -> Vec<&'a Value> {
    messages.iter().filter(|message| message["id"] == id).collect()
}

fn types(messages: &[&Value]) -> Vec<String> {
    messages.iter().map(|message| message["type"].as_str().unwrap().to_owned()).collect()
}

fn subscribe(id: &str) -> Value {
    json!({"type": "subscribe", "id": id, "table": "projects", "namespace": "test", "columns": ["spec"]})
}

// The table subscriptions follow Project, which the engine's home takes creates and deletes of
// through its port (see `engine_reads`).
async fn create(reads: &ResourceReads, name: &str) {
    reads.keyed::<Project>().create("test", &InputMeta::builder().name(name.into()).build(), project("demo")).await.unwrap();
}

async fn delete(reads: &ResourceReads, name: &str) {
    reads.keyed::<Project>().delete("test", name).await.unwrap();
}

/// A subscriber's copy of its table, built only from the messages it received.
#[derive(Default)]
struct Mirror {
    keys: Vec<String>,
    rows: BTreeMap<String, Value>,
    synced: bool,
    sequence: u64,
}

impl Mirror {
    /// Applies one subscription message, asserting the channel order: nothing about rows before
    /// the description, no change before the snapshot is complete, and sequences never going back.
    fn apply(&mut self, message: &Value) {
        let key = |row: &Value, keys: &[String]| Value::Array(keys.iter().map(|key| row[key].clone()).collect()).to_string();
        if let Some(sequence) = message.get("sequence").and_then(Value::as_u64) {
            assert!(sequence >= self.sequence, "sequence went back: {message}");
            self.sequence = sequence;
        }
        match message["type"].as_str().unwrap() {
            "resync" => {
                *self = Mirror::default();
            }
            "table" => {
                assert!(!self.synced, "a description inside a live stream: {message}");
                self.keys = serde_json::from_value(message["schema"]["primaryKey"].clone()).unwrap();
                self.rows.clear();
            }
            "rows" => {
                assert!(!self.keys.is_empty() && !self.synced, "rows outside a snapshot: {message}");
                for row in message["rows"].as_array().unwrap() {
                    self.rows.insert(key(row, &self.keys), row.clone());
                }
            }
            "synced" => {
                assert!(!self.keys.is_empty(), "synced before a description: {message}");
                self.synced = true;
            }
            "upsert" => {
                assert!(self.synced, "a change before its snapshot: {message}");
                self.rows.insert(Value::Array(message["key"].as_array().unwrap().clone()).to_string(), message["row"].clone());
            }
            "delete" => {
                assert!(self.synced, "a change before its snapshot: {message}");
                self.rows.remove(&Value::Array(message["key"].as_array().unwrap().clone()).to_string());
            }
            "progress" => assert!(self.synced, "progress before the snapshot: {message}"),
            "count" => {}
            other => panic!("not a table message: {other}"),
        }
    }

    fn names(&self) -> BTreeSet<String> {
        self.rows.values().map(|row| row["metadata.name"].as_str().unwrap().to_owned()).collect()
    }
}

// #3249: a subscription receives `table`, `rows`, `synced`, then each change in order, and both
// subprotocols carry equal content. Two clients on one router see the same source changes.
#[tokio::test]
async fn subscriptions_stream_snapshot_then_changes_alike_on_both_subprotocols() {
    let (reads, store) = engine_reads();
    create(&reads, "a").await;
    let router = router(reads.clone(), &store);
    let mut clients = [user(&router, surface::CBOR).await, user(&router, surface::JSON).await];
    let mut received = Vec::new();
    for client in &mut clients {
        client.send(subscribe("s")).await;
        received.push(client.until(|message| message["type"] == "synced").await);
    }
    create(&reads, "b").await;
    delete(&reads, "a").await;
    for (client, received) in clients.iter_mut().zip(&mut received) {
        received.extend(client.until(|message| message["type"] == "delete").await);
    }
    assert_eq!(received[0], received[1]);
    let messages: Vec<_> = received[0].iter().collect();
    assert_eq!(types(&messages), ["table", "rows", "synced", "upsert", "delete"]);
    let mut mirror = Mirror::default();
    for message in &messages {
        assert_eq!(message["id"], "s");
        mirror.apply(message);
    }
    assert_eq!(mirror.names(), BTreeSet::from(["b".to_owned()]));
}

// #3249: a cursor names the incarnation and the last sequence applied. A current one resumes
// with `synced` alone.
#[tokio::test]
async fn a_current_cursor_resumes_with_synced_alone() {
    let (reads, store) = engine_reads();
    create(&reads, "a").await;
    let router = router(reads.clone(), &store);
    let mut client = user(&router, surface::CBOR).await;
    client.send(subscribe("first")).await;
    let snapshot = client.until(|message| message["type"] == "synced").await;
    let incarnation = snapshot[0]["incarnation"].clone();
    create(&reads, "b").await;
    let current = client.until(|message| message["type"] == "upsert").await.pop().unwrap()["sequence"].clone();
    let mut request = subscribe("current");
    request["cursor"] = json!({"incarnation": incarnation, "sequence": current});
    client.send(request).await;
    let messages = client.until(|message| message["id"] == "current" && message["type"] == "synced").await;
    assert_eq!(types(&of(&messages, "current")), ["synced"]);
}

// #3249: an older sequence, the current sequence of another incarnation, or the current position
// of a subscription with other parameters gets `resync` and a fresh `table`, `rows`, `synced`.
#[tokio::test]
async fn cursors_resume_only_their_own_current_position() {
    let (reads, store) = engine_reads();
    create(&reads, "a").await;
    let router = router(reads.clone(), &store);
    let mut client = user(&router, surface::CBOR).await;
    client.send(subscribe("first")).await;
    let snapshot = client.until(|message| message["type"] == "synced").await;
    let incarnation = snapshot[0]["incarnation"].clone();
    let stale = snapshot.last().unwrap()["sequence"].clone();
    create(&reads, "b").await;
    let current = client.until(|message| message["type"] == "upsert").await.pop().unwrap()["sequence"].clone();
    let fresh = vec!["resync", "table", "rows", "synced"];
    for (id, incarnation, sequence, columns, expected) in [
        ("stale", incarnation.clone(), stale, json!(["spec"]), fresh.clone()),
        ("elsewhere", json!("another-incarnation"), current.clone(), json!(["spec"]), fresh.clone()),
        ("reshaped", incarnation, current, json!(["metadata.name"]), fresh),
    ] {
        let mut request = subscribe(id);
        request["columns"] = columns;
        request["cursor"] = json!({"incarnation": incarnation, "sequence": sequence});
        client.send(request).await;
        let messages = client.until(|message| message["id"] == id && message["type"] == "synced").await;
        assert_eq!(types(&of(&messages, id)), expected, "{id}");
    }
}

// #3108: a table's position counts the entries of the kinds its rows are read from, at every home.
// A write of another kind leaves a cursor current; a write of the table's kind at another home,
// arriving as that home's next entries, makes it stale.
#[tokio::test]
async fn a_cursor_moves_only_with_its_tables_kinds_at_any_home() {
    use flotilla_provisioning_testkit::other_home::{replicate_home_tail, OtherHome};
    use flotilla_resources::engine_records::KindRecords as _;
    let (reads, store) = engine_reads();
    let other = OtherHome::open("other");
    let repository = |name: &str| flotilla_resources::RepositorySpec::remote(format!("https://forge.example/o/{name}")).unwrap();
    let seen = repository("seen");
    other.repository(&seen.key().0, &seen).await;
    other.replicate_to(&store.service);
    create(&reads, "a").await;
    let router = router(reads.clone(), &store);
    let mut client = user(&router, surface::CBOR).await;
    client.send(subscribe("first")).await;
    let snapshot = client.until(|message| message["type"] == "synced").await;
    let cursor = json!({"incarnation": snapshot[0]["incarnation"], "sequence": snapshot.last().unwrap()["sequence"]});
    let another = repository("another");
    other.repository(&another.key().0, &another).await;
    replicate_home_tail(other.service(), other.home(), &store.service);
    assert_eq!(resumed(&mut client, "another-kind", &cursor).await, ["synced"]);
    let projects = flotilla_provisioning::engine::projects::EngineProjects::open(
        Arc::clone(other.service()),
        Arc::new(flotilla_store_testkit::PausedClock::start()),
    )
    .unwrap();
    projects.apply("remote", None, &BTreeMap::new(), &BTreeMap::new(), &project("demo")).await.unwrap();
    replicate_home_tail(other.service(), other.home(), &store.service);
    assert_eq!(resumed(&mut client, "table-kind", &cursor).await, ["resync", "table", "rows", "synced"]);
    // One with the position it was given is told what changed instead (#5913).
    let mut cursor = cursor;
    cursor["position"] = snapshot.last().unwrap()["position"].clone();
    assert!(cursor["position"].is_string());
    assert_eq!(resumed(&mut client, "from-position", &cursor).await, ["upsert", "synced"]);
}

// A table read wholly from the log resumes across a daemon restart.
#[tokio::test]
async fn a_cursor_from_before_a_restart_resumes_a_table_read_wholly_from_the_log() {
    let (reads, store) = engine_reads();
    create(&reads, "a").await;
    reads.keyed::<AccessDelivery>().create("test", &InputMeta::builder().name("a".into()).build(), delivery("demo")).await.unwrap();
    let served = router(reads.clone(), &store);
    let mut client = user(&served, surface::CBOR).await;
    let tables = [("deliveries", "access_delivery"), ("projects", "projects")];
    let mut cursors = Vec::new();
    for (id, table) in tables {
        client.send(json!({"type": "subscribe", "id": id, "table": table, "namespace": "test"})).await;
        let snapshot = client.until(|message| message["id"] == id && message["type"] == "synced").await;
        let snapshot = of(&snapshot, id);
        cursors.push(json!({"incarnation": snapshot[0]["incarnation"], "sequence": snapshot.last().unwrap()["sequence"]}));
    }
    drop((client, served, reads));
    let (reads, store) = store.restart("test");
    let restarted = router(reads, &store);
    let mut client = user(&restarted, surface::CBOR).await;
    let mut resumed = Vec::new();
    for ((id, table), cursor) in tables.into_iter().zip(cursors) {
        client.send(json!({"type": "subscribe", "id": id, "table": table, "namespace": "test", "cursor": cursor})).await;
        let messages = client.until(|message| message["id"] == id && message["type"] == "synced").await;
        resumed.push(types(&of(&messages, id)));
    }
    assert_eq!(resumed, [["synced"], ["synced"]]);
}

/// The message types a subscription `id` from `cursor` receives up to its `synced`.
async fn resumed(client: &mut Client, id: &str, cursor: &Value) -> Vec<String> {
    let mut request = subscribe(id);
    request["cursor"] = cursor.clone();
    client.send(request).await;
    let messages = client.until(|message| message["id"] == id && message["type"] == "synced").await;
    types(&of(&messages, id))
}

// #3249: `unsubscribe` ends a subscription and `cancel` ends any open request by its id; neither
// sends anything more for it. An id that names no open request is an error, and an id already
// open cannot be reused.
#[tokio::test]
async fn unsubscribe_and_cancel_end_requests_by_id() {
    let (reads, store) = engine_reads();
    let router = router(reads.clone(), &store);
    let mut client = user(&router, surface::JSON).await;
    for id in ["kept", "unsubscribed", "cancelled"] {
        client.send(subscribe(id)).await;
        client.until(|message| message["id"] == id && message["type"] == "synced").await;
    }
    client.send(subscribe("kept")).await;
    client.send(json!({"type": "unsubscribe", "id": "unsubscribed"})).await;
    client.send(json!({"type": "cancel", "id": "cancelled"})).await;
    client.send(json!({"type": "cancel", "id": "never"})).await;
    let answered = client.fence().await;
    assert_eq!(of(&answered, "kept")[0]["code"], "duplicate_id");
    assert_eq!(of(&answered, "never")[0]["code"], "not_found");
    create(&reads, "a").await;
    let changes = client.until(|message| message["id"] == "kept" && message["type"] == "upsert").await;
    client.send(json!({"type": "unsubscribe", "id": "unsubscribed"})).await;
    let after = client.fence().await;
    assert!(of(&changes, "unsubscribed").is_empty() && of(&changes, "cancelled").is_empty(), "{changes:?}");
    assert_eq!(of(&after, "unsubscribed")[0]["code"], "not_found");
}

// #3249: the upgrade admits users only, as the table routes do: anonymous callers get 401,
// environment and hook tokens 403. A client offering neither subprotocol is refused before the
// upgrade, and one offering both gets CBOR.
#[tokio::test]
async fn the_upgrade_admits_users_offering_a_surface_subprotocol() {
    let (reads, store) = engine_reads();
    let router = router(reads, &store);
    let status = |result: Result<Client, tungstenite::Error>| match result {
        Err(tungstenite::Error::Http(response)) => response.status(),
        Err(other) => panic!("{other}"),
        Ok(_) => StatusCode::SWITCHING_PROTOCOLS,
    };
    let hook = CallerAuth::Hook {
        terminal: AgentHookTerminalRef { namespace: "flotilla".into(), session_name: "crew".into() },
        generation: "1".into(),
    };
    let environment = CallerAuth::Environment { environment: EnvironmentId::new("env-work"), peer: None };
    for (caller, protocols, expected) in [
        (CallerAuth::Anonymous, vec![surface::CBOR], StatusCode::UNAUTHORIZED),
        (environment, vec![surface::CBOR], StatusCode::FORBIDDEN),
        (hook, vec![surface::JSON], StatusCode::FORBIDDEN),
        (CallerAuth::Bearer, vec![], StatusCode::NOT_ACCEPTABLE),
        (CallerAuth::Bearer, vec!["chat"], StatusCode::NOT_ACCEPTABLE),
        (CallerAuth::Socket(None), vec![surface::JSON], StatusCode::SWITCHING_PROTOCOLS),
    ] {
        assert_eq!(status(connect(&router, caller.clone(), &protocols).await), expected, "{caller:?} {protocols:?}");
    }
    let client = connect(&router, CallerAuth::Bearer, &[surface::JSON, surface::CBOR]).await.unwrap();
    assert!(client.cbor);
}

// A trusted host follows a table's watch on the surface but is refused its command observations,
// with the host named.
#[tokio::test]
async fn a_host_caller_watches_a_table_and_is_refused_a_command() {
    let (reads, store) = engine_reads();
    let router = router(reads, &store);
    let host = CallerAuth::Host(flotilla_protocol::CallerHost { name: "there".into(), instance: "there-instance".into() });
    let mut client = connect(&router, host, &[surface::JSON]).await.expect("a host is admitted");
    client.send(json!({"type": "subscribe", "id": "projects", "table": "projects", "namespace": "test"})).await;
    client.until(|message| message["type"] == "synced").await;
    client.send(json!({"type": "command", "id": "c", "command": "00000000-0000-0000-0000-000000000000"})).await;
    let refused = client.until(|message| message["type"] == "error").await.pop().unwrap();
    assert_eq!(refused["code"], "unauthorized");
    assert_eq!(refused["message"], "this route is not available to host:there");
    client.send(json!({"type": "wait_subscribe", "id": "w", "subscription": {"namespace": "test", "leaves": []}})).await;
    let refused = client.until(|message| message["type"] == "error").await.pop().unwrap();
    assert_eq!(refused["code"], "unauthorized");
}

// Review of #4298: browsers exempt WebSocket upgrades from CORS, so the TCP listener's Origin
// policy guards `/v1/surface` before the upgrade: a foreign `Origin` is refused, and so is a
// cookie-authenticated upgrade with no `Origin`; a same-origin one is admitted.
#[tokio::test]
async fn the_upgrade_refuses_foreign_and_missing_origins() {
    let (reads, store) = engine_reads();
    let router = router(reads, &store);
    let logins = LoginStore::new(Arc::new(flotilla_store_testkit::PausedClock::start()));
    let (session, _) = logins.redeem(&logins.mint_code().unwrap().code).unwrap().unwrap();
    let session = CallerAuth::Session(session);
    let same = format!("http://{HOST}");
    for (caller, cookie, origin, expected) in [
        (CallerAuth::Bearer, false, Some("http://elsewhere.test"), StatusCode::FORBIDDEN),
        (session.clone(), true, Some("http://elsewhere.test"), StatusCode::FORBIDDEN),
        (session.clone(), true, None, StatusCode::FORBIDDEN),
        (session, true, Some(same.as_str()), StatusCode::SWITCHING_PROTOCOLS),
    ] {
        let status = match connect_from(&router, caller, cookie, origin, &[surface::CBOR]).await {
            Err(tungstenite::Error::Http(response)) => response.status(),
            Err(other) => panic!("{other}"),
            Ok(_) => StatusCode::SWITCHING_PROTOCOLS,
        };
        assert_eq!(status, expected, "cookie {cookie}, origin {origin:?}");
    }
}

// #3249: frames are refused, not decoded, past the reader's limits. The CBOR profile's safe reader
// rejects duplicate keys, tags and trailing bytes, a frame of the other subprotocol's type is
// refused, and an unknown type is answered with `error`; after each the connection stays up. An
// oversized frame closes it.
#[tokio::test]
async fn malformed_frames_get_errors_and_oversized_frames_close() {
    let (reads, store) = engine_reads();
    let router = router(reads, &store);
    let mut client = user(&router, surface::CBOR).await;
    let valid = flotilla_cbor::to_vec(&json!({"type": "cancel", "id": "x"}), &Default::default()).unwrap();
    let duplicate = vec![0xa2, 0x64, b't', b'y', b'p', b'e', 0x61, b'a', 0x64, b't', b'y', b'p', b'e', 0x61, b'b'];
    let tagged = [vec![0xc1], valid.clone()].concat();
    let trailing = [valid.clone(), vec![0x00]].concat();
    for bytes in [duplicate, tagged, trailing] {
        client.send_raw(Frame::Binary(bytes.into())).await;
        assert_eq!(client.next().await["code"], "invalid_message");
    }
    client.send_raw(Frame::Text("{}".into())).await;
    assert_eq!(client.next().await["code"], "invalid_message");
    client.send(json!({"type": "cancel", "id": ["x"]})).await;
    assert_eq!(client.next().await["code"], "invalid_message");
    client.send(json!({"type": "teleport", "id": 7})).await;
    let unknown = client.next().await;
    assert_eq!((unknown["code"].as_str(), unknown["id"].as_u64()), (Some("unknown_type"), Some(7)));
    client.send_raw(Frame::Binary(valid.into())).await;
    assert_eq!(client.next().await["code"], "not_found");

    // The server may close before the whole frame is written.
    let _ = client.socket.send(Frame::Binary(vec![0; surface::FRAME_LIMIT + 1].into())).await;
    assert_eq!(client.close_code().await, Some(CloseCode::Size));
}

// Behaviour (#3249): whatever interleaving of subscribe, unsubscribe and source changes, every
// subscription sees its description, then its snapshot, then changes, with sequences never going
// back; and each live subscription's copy converges on the store. Operations draw from three
// names so creates, recreates and deletes collide.
#[hegel::test]
fn interleaved_subscriptions_and_changes_keep_each_channel_ordered(tc: hegel::TestCase) {
    use hegel::generators as gs;
    enum Op {
        Subscribe,
        Unsubscribe(usize),
        Toggle(String),
        Edit(String),
    }
    let names = || gs::sampled_from(vec!["a".to_owned(), "b".to_owned(), "c".to_owned()]);
    let ops: Vec<Op> = (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(10)))
        .map(|_| match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => Op::Subscribe,
            1 => Op::Unsubscribe(tc.draw(gs::integers::<usize>().max_value(4))),
            2 => Op::Toggle(tc.draw(names())),
            _ => Op::Edit(tc.draw(names())),
        })
        .collect();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap();
    runtime.block_on(async move {
        let (reads, store) = engine_reads();
        let projects = reads.keyed::<Project>();
        let listed = reads.listed::<Project>();
        let router = router(reads.clone(), &store);
        let mut client = user(&router, surface::CBOR).await;
        let mut mirrors: BTreeMap<String, Mirror> = BTreeMap::new();
        let mut live = Vec::new();
        let mut received = Vec::new();
        for (step, op) in ops.into_iter().enumerate() {
            match op {
                Op::Subscribe => {
                    let id = format!("s{step}");
                    client.send(json!({"type": "subscribe", "id": id, "table": "projects", "namespace": "test"})).await;
                    mirrors.insert(id.clone(), Mirror::default());
                    live.push(id);
                }
                Op::Unsubscribe(index) if !live.is_empty() => {
                    let id = live.remove(index % live.len());
                    client.send(json!({"type": "unsubscribe", "id": id})).await;
                }
                Op::Unsubscribe(_) => {}
                Op::Toggle(name) => match projects.get("test", &name).await {
                    Ok(_) => drop(projects.delete("test", &name).await.unwrap()),
                    Err(_) => create(&reads, &name).await,
                },
                Op::Edit(name) => {
                    if let Ok(current) = projects.get("test", &name).await {
                        let meta = InputMeta::builder().name(name.clone()).build();
                        projects.update("test", &meta, &current.metadata.resource_version, project(&format!("demo-{step}"))).await.unwrap();
                    }
                }
            }
            received.extend(client.fence().await);
        }
        create(&reads, "fence").await;
        let expected: BTreeSet<String> = listed.local("test").await.unwrap().into_iter().map(|project| project.metadata.name).collect();
        let converged = |mirrors: &BTreeMap<String, Mirror>| live.iter().all(|id| mirrors[id].names() == expected);
        let mut applied = 0;
        loop {
            for message in &received[applied..] {
                if let Some(mirror) = message["id"].as_str().and_then(|id| mirrors.get_mut(id)) {
                    mirror.apply(message);
                }
            }
            applied = received.len();
            if converged(&mirrors) {
                break;
            }
            received.push(client.next().await);
        }
    });
}

/// A daemon with its aggregator running and the HTTP command service installed.
struct Daemon {
    _temp: tempfile::TempDir,
    daemon: Arc<InProcessDaemon>,
    router: Router,
    _runtime: crate::runtime::DaemonRuntime,
}

impl Daemon {
    async fn start() -> Self {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"surface-test\"\n").unwrap();
        let config = Arc::new(flotilla_config::ConfigStore::with_base(temp.path()));
        let daemon = InProcessDaemon::new(
            vec![],
            Arc::clone(&config),
            flotilla_discovery_testkit::fake_discovery(false),
            HostName::new("surface-test"),
        )
        .await;
        let options = crate::runtime::RuntimeOptions {
            namespace: "flotilla".into(),
            heartbeat_interval: Duration::from_secs(300),
            controller_resync_interval: Duration::from_secs(300),
            start_controllers: false,
            ..crate::runtime::RuntimeOptions::default()
        };
        let runtime = crate::runtime::DaemonRuntime::start_with_options(Arc::clone(&daemon), config, None, options).await.expect("runtime");
        let remote = crate::server::build_remote_command_router(&daemon);
        let (shutdown, _) = tokio::sync::mpsc::unbounded_channel();
        let router =
            HttpRouter::for_daemon(Arc::clone(&daemon), Arc::new(LoginStore::new(daemon.clock_for_scenarios())), ListenerOrigin::default())
                .with_commands(remote, shutdown)
                .into_router();
        Self { _temp: temp, daemon, router, _runtime: runtime }
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .unwrap();
        request.extensions_mut().insert(CallerAuth::Bearer);
        let response = self.router.clone().oneshot(request).await.unwrap();
        assert!(response.status().is_success(), "{method} {path}: {}", response.status());
        serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap()
    }

    /// Admits a launch of convoy `name`, returning the launch.
    async fn convoy(&self, name: &str) -> String {
        let spec = ConvoySpec::builder().project_ref("flotilla".into()).workflow_ref("workflow".into()).build();
        let convoy = flotilla_engine_convoys_testkit::convoy(name, spec, flotilla_engine_convoys_testkit::single_agent("coder"));
        admit_convoy(&self.daemon, convoy).await
    }

    /// The framed protocol's result set for `query`, as `SubscribeQueries` replays it.
    async fn framed(&self, query: &QueryId) -> flotilla_protocol::ResultSet {
        let remote = crate::server::build_remote_command_router(&self.daemon);
        let dispatcher = crate::server::request_dispatch::RequestDispatcher::new(
            &self.daemon,
            &remote,
            self.daemon.agent_state_store(),
            uuid::Uuid::new_v4(),
            Default::default(),
        );
        let request = RpcRequest::SubscribeQueries { queries: vec![QueryCursor { query: query.clone(), since: None }] };
        let flotilla_protocol::Message::Response { response, .. } = dispatcher.dispatch(1, request).await else { panic!("response") };
        let flotilla_protocol::ResponseResult::Ok { response } = *response else { panic!("framed subscribe failed") };
        let RpcResponse::SubscribeQueries(events) = *response else { panic!("subscribe response") };
        events
            .into_iter()
            .find_map(|event| match event {
                flotilla_protocol::DaemonEvent::ResultSet(set) => Some(*set),
                _ => None,
            })
            .expect("a replayed result set")
    }
}

// #3249: a named query's table carries the content of its framed result set: the same rows at
// the same sequence, under its row type's description. The framed rows are the oracle here,
// read through `SubscribeQueries` on a connection of their own.
#[tokio::test]
async fn named_query_tables_carry_the_framed_result_set() {
    let daemon = Daemon::start().await;
    daemon.convoy("first").await;
    let query = QueryId::Convoys { scope: None };
    let mut client = user(&daemon.router, surface::JSON).await;
    client.send(json!({"type": "subscribe", "id": "q", "query": query})).await;
    let mut mirror = Mirror::default();
    for message in client.until(|message| message["type"] == "synced").await {
        mirror.apply(&message);
    }
    daemon.convoy("second").await;
    loop {
        let framed = daemon.framed(&query).await;
        // A sequence's changes arrive as several messages carrying it: when both convoys land
        // after the snapshot in one sequence, the mirror holds that sequence after its first
        // upsert but holds all of it only after its last.
        if framed.seq == mirror.sequence && framed.rows.len() == 2 && mirror.rows.len() == 2 {
            let names: BTreeSet<_> = framed.rows.as_convoys().unwrap().iter().map(|row| row.name.clone()).collect();
            let carried: BTreeSet<_> = mirror.rows.values().map(|row| row["name"].as_str().unwrap().to_owned()).collect();
            assert_eq!(carried, names);
            let root = &framed.rows.table_set().tables[0].name;
            let shredded = framed.rows.tables(root).remove(root).unwrap();
            assert_eq!(mirror.rows.len(), shredded.len());
            for row in shredded {
                let carried = mirror.rows.values().find(|carried| carried["resource_name"] == row["resource_name"]).unwrap();
                for (column, value) in carried.as_object().unwrap() {
                    assert_eq!(row.get(column).unwrap_or(&Value::Null), value, "{column}");
                }
            }
            break;
        }
        mirror.apply(&client.next().await);
    }
}

fn issues() -> QueryId {
    QueryId::Issues { scope: flotilla_protocol::QueryScope::new("flotilla", "demo"), search: None, label: None }
}

// #3249: connection-owned state lives on the socket: a named query held by a connection is
// released from the aggregator when it closes, and `fetch_more` is refused for a query the
// connection does not hold. The aggregator's demand is watched, not polled.
#[tokio::test(start_paused = true)]
async fn closing_the_connection_releases_its_named_queries() {
    let daemon = Daemon::start().await;
    let query = issues();
    let mut client = user(&daemon.router, surface::CBOR).await;
    client.send(json!({"type": "fetch_more", "id": "early", "query": query})).await;
    assert_eq!(client.next().await["code"], "invalid_request");
    client.send(json!({"type": "subscribe", "id": "q", "query": query})).await;
    client.until(|message| message["type"] == "synced").await;
    let mut demand = daemon.daemon.aggregator_projection_state().await.subscribe_demand();
    assert!(demand.borrow().contains_key(&query));
    drop(client);
    tokio::time::timeout(WAIT, demand.wait_for(|demand| !demand.contains_key(&query))).await.expect("released on close").unwrap();
}

// Review of #4298: a GET of an issues query returns its rows with no subscription holding it;
// the read takes the query's demand and releases it when it ends.
#[tokio::test(start_paused = true)]
async fn a_get_reads_an_issues_query_no_subscription_holds() {
    let daemon = Daemon::start().await;
    let query = issues();
    let encoded: String = serde_json::to_string(&query).unwrap().bytes().map(|byte| format!("%{byte:02X}")).collect();
    let mut request = Request::builder()
        .uri(format!("/tables/issue_row/rows?query={encoded}"))
        .header(header::ACCEPT, "application/jsonl")
        .body(Body::empty())
        .unwrap();
    request.extensions_mut().insert(CallerAuth::Bearer);
    let response = daemon.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let messages: Vec<Value> =
        body.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()).map(|line| serde_json::from_slice(line).unwrap()).collect();
    assert_eq!(messages[0]["type"], "table");
    let rows: usize =
        messages.iter().filter(|message| message["type"] == "rows").map(|message| message["rows"].as_array().unwrap().len()).sum();
    let mut demand = daemon.daemon.aggregator_projection_state().await.subscribe_demand();
    tokio::time::timeout(WAIT, demand.wait_for(|demand| !demand.contains_key(&query))).await.expect("released after the read").unwrap();
    assert_eq!(rows, daemon.framed(&query).await.rows.len());
}

// Review of #4298: a named-query cursor binds to the materialisation it was read from. A current
// cursor resumes with `synced`. Once an issues query's last subscriber has left and it is
// materialised again, its sequence restarts and its incarnation changes, so a cursor from the
// earlier materialisation gets `resync` at whatever sequence it names.
#[tokio::test(start_paused = true)]
async fn named_query_cursors_resume_only_their_own_materialisation() {
    let daemon = Daemon::start().await;
    let mut client = user(&daemon.router, surface::JSON).await;
    let convoys = QueryId::Convoys { scope: None };
    client.send(json!({"type": "subscribe", "id": "convoys", "query": convoys})).await;
    let snapshot = client.until(|message| message["type"] == "synced").await;
    let cursor = json!({"incarnation": snapshot[0]["incarnation"], "sequence": snapshot.last().unwrap()["sequence"]});
    client.send(json!({"type": "subscribe", "id": "current", "query": convoys, "cursor": cursor})).await;
    let resumed = client.until(|message| message["id"] == "current" && message["type"] == "synced").await;
    assert_eq!(types(&of(&resumed, "current")), ["synced"]);

    let query = issues();
    client.send(json!({"type": "subscribe", "id": "held", "query": query})).await;
    let first = client.until(|message| message["id"] == "held" && message["type"] == "synced").await;
    let earlier = of(&first, "held")[0]["incarnation"].clone();
    let mut demand = daemon.daemon.aggregator_projection_state().await.subscribe_demand();
    client.send(json!({"type": "unsubscribe", "id": "held"})).await;
    tokio::time::timeout(WAIT, demand.wait_for(|demand| !demand.contains_key(&query))).await.expect("released").unwrap();
    client.send(json!({"type": "subscribe", "id": "again", "query": query})).await;
    let again = client.until(|message| message["id"] == "again" && message["type"] == "synced").await;
    let again = of(&again, "again");
    assert_ne!(again[0]["incarnation"], earlier);
    let cursor = json!({"incarnation": earlier, "sequence": again.last().unwrap()["sequence"]});
    client.send(json!({"type": "subscribe", "id": "old", "query": query, "cursor": cursor})).await;
    let old = client.until(|message| message["id"] == "old" && message["type"] == "synced").await;
    assert_eq!(types(&of(&old, "old")), ["resync", "table", "rows", "synced"]);
}

// #3249: `wait_subscribe` answers with `wait_fired` when its leaf becomes true, and the fire ends
// the request; a wait cancelled before its leaf turns true never fires.
#[tokio::test]
async fn waits_fire_once_and_cancelled_waits_do_not() {
    use flotilla_protocol::{Leaf, LeafAddress, LeafOperator};
    let daemon = Daemon::start().await;
    let watched = daemon.convoy("watched").await;
    let leaf = Leaf {
        address: LeafAddress::Convoy { name: watched.clone() },
        field_path: ".status.phase".into(),
        operator: LeafOperator::Equal,
        literal: "Failed".into(),
    };
    let subscription = json!({"namespace": "flotilla", "leaves": [leaf]});
    let mut client = user(&daemon.router, surface::CBOR).await;
    for id in ["cancelled", "w"] {
        client.send(json!({"type": "wait_subscribe", "id": id, "subscription": subscription})).await;
    }
    client.send(json!({"type": "cancel", "id": "cancelled"})).await;
    assert!(client.fence().await.is_empty());
    let current = convoy_reads::held(daemon.daemon.lifecycle_reads().as_ref(), &watched).unwrap();
    let engine = daemon.daemon.convoy_engine_path();
    engine.fail(&current.launch, "failed").await.unwrap();
    let mut received = client.until(|message| message["type"] == "wait_fired").await;
    let fired = received.last().unwrap().clone();
    assert_eq!((fired["id"].as_str(), fired["value"].as_str()), (Some("w"), Some("Failed")));
    assert_eq!(fired["leaf"], serde_json::to_value(&leaf).unwrap());
    client.send(json!({"type": "cancel", "id": "w"})).await;
    received.extend(client.fence().await);
    assert!(of(&received, "cancelled").is_empty(), "{received:?}");
    assert_eq!(of(&received, "w").last().unwrap()["code"], "not_found");
}

// #3249: a consumer that stops reading is closed with 1013 once its queue of 1,024 frames is full,
// rather than buffered without bound or slowing the producers; it resumes by cursor. The client
// stops reading after its subscriptions sync. 30 creates under 200 subscriptions make 6,000 change
// frames; the creates are paced, so the writer drains each into the 64 KiB transport until it is
// full and the write blocks, and the rest fill the queue behind it. The client reads again only to
// find the close. Time is paused: the write limit and the client's wait are virtual, so neither can
// run out while a loaded test host is slow to get there.
#[tokio::test(start_paused = true)]
async fn a_consumer_that_falls_behind_is_closed_with_1013() {
    let (reads, store) = engine_reads();
    let router = router(reads.clone(), &store);
    let mut client = user(&router, surface::CBOR).await;
    for index in 0..200 {
        client.send(subscribe(&format!("s{index}"))).await;
    }
    let mut synced = 0;
    while synced < 200 {
        synced += usize::from(client.next().await["type"] == "synced");
    }
    for index in 0..30 {
        create(&reads, &format!("c{index}")).await;
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(client.close_code().await, Some(CloseCode::Again));
}

// Review of #4298: a client that stops reading cannot hold the connection open. A frame that
// cannot be written within the write limit closes it, releasing what it holds; under paused time.
#[tokio::test(start_paused = true)]
async fn a_client_that_never_reads_is_dropped() {
    let (reads, store) = engine_reads();
    let router = router(reads.clone(), &store);
    // Few, large frames: the socket's buffer fills long before the send queue would overflow.
    for index in 0..300 {
        create(&reads, &format!("c{index}")).await;
    }
    let mut client = user(&router, surface::CBOR).await;
    for index in 0..10 {
        client.send(json!({"type": "subscribe", "id": format!("s{index}"), "table": "projects", "namespace": "test"})).await;
    }
    tokio::time::sleep(surface::WRITE_LIMIT * 2).await;
    let probe = client.socket.send(Frame::Text("{}".into())).await;
    assert!(probe.is_err(), "the server still reads from a client that never reads");
}

// #6224: a pong and a message are written by different hands. One the client is slow to take is sent
// whole before a message follows it, wherever the stream fills: each message still arrives as it was.
#[tokio::test(start_paused = true)]
async fn a_pong_half_taken_is_finished_before_a_message_follows() {
    let (reads, store) = engine_reads();
    let router = router(reads, &store);
    for pad in 0..16 {
        let client = user(&router, surface::JSON).await;
        let (mut asks, mut answers) = client.socket.split();
        // Each answer is shorter than a pong, so most often it is a pong the full stream cuts.
        let rounds = 600;
        let asking = async {
            for round in 0..rounds {
                asks.send(Frame::Ping(vec![b'p'; 125].into())).await.expect("ping");
                let id = format!("{round}{}", "x".repeat(if round == 0 { pad * 11 } else { 0 }));
                asks.send(Frame::Text(json!({"type": "cancel", "id": id}).to_string().into())).await.expect("ask");
            }
        };
        let reading = async {
            // The clock moves once the server can write no more.
            tokio::time::sleep(Duration::from_secs(1)).await;
            let mut round = 0;
            while round < rounds {
                match answers.next().await.expect("open").expect("frame") {
                    Frame::Text(text) => {
                        let answer: Value = serde_json::from_str(&text).expect("a whole message");
                        assert_eq!(answer["code"], "not_found");
                        assert!(answer["id"].as_str().expect("its id").starts_with(&round.to_string()), "{answer}");
                        round += 1;
                    }
                    Frame::Pong(bytes) => assert_eq!(bytes.len(), 125),
                    other => panic!("not asked for: {other:?}"),
                }
            }
        };
        tokio::join!(asking, reading);
    }
}

// #5730: a first answer of many messages waits for a client that reads slowly, rather than closing it
// or gathering what it has not read. What was written meanwhile, more than the queue would hold, is
// told once it is through, each record as it ends.
#[tokio::test(start_paused = true)]
async fn a_client_that_reads_slowly_gets_the_whole_first_answer_and_what_changed_during_it() {
    use flotilla_schema::{Kind, KindRegistry, NewChange, Timestamp};
    #[derive(flotilla_schema::Stored, Clone)]
    #[store(kind = "SlowSample", code = "sw")]
    struct SlowSample {
        number: i64,
        text: String,
    }
    const RECORDS: usize = 40;
    let directory = tempfile::tempdir().unwrap();
    let mut kinds = KindRegistry::new();
    kinds.register::<SlowSample>().unwrap();
    let path = directory.path().join("slow.db");
    let service = Arc::new(flotilla_engine_store::stream::Service::open(&path, "home", kinds).unwrap());
    let change = NewChange::new("test", Timestamp(1));
    let write = |numbers: std::ops::Range<i64>| {
        service
            .with_store(|store| {
                let mut write = store.write()?;
                for number in numbers {
                    let name = format!("r{:02}", number as usize % RECORDS);
                    let sample = SlowSample { number, text: "x".repeat(100_000) };
                    match write.resolve(SlowSample::CODE, &name, "home")? {
                        Some(id) => {
                            let current = write.load::<SlowSample>(id)?.expect("held");
                            write.update(&current, &sample, &change)?;
                        }
                        None => drop(write.insert(&name, &sample, &change)?),
                    }
                }
                write.commit()
            })
            .unwrap();
    };
    write(0..40);
    let router = HttpRouter::builder()
        .reads(ResourceReads::new())
        .table_store(Arc::clone(&service))
        .logins(Arc::new(LoginStore::new(Arc::new(flotilla_store_testkit::PausedClock::start()))))
        .build()
        .into_router();
    let mut client = user(&router, surface::JSON).await;
    client.send(json!({"type": "subscribe", "id": "slow", "table": "slow_sample", "columns": ["number", "text"]})).await;
    let mut mirror = Mirror::default();
    let mut batches = 0;
    while !mirror.synced {
        tokio::time::sleep(surface::WRITE_LIMIT / 4).await;
        let message = client.next().await;
        batches += usize::from(message["type"] == "rows");
        mirror.apply(&message);
        if batches == 1 {
            write(40..80);
            batches += 1;
        }
    }
    assert!(batches > 5, "{batches} messages of rows");
    assert_eq!(mirror.rows.len(), RECORDS, "every row of the first answer arrived");
    for _ in 0..1_000 {
        if mirror.rows.values().all(|row| row["number"].as_i64().unwrap() >= 40) {
            break;
        }
        mirror.apply(&client.next().await);
    }
    let numbers: BTreeSet<i64> = mirror.rows.values().map(|row| row["number"].as_i64().unwrap()).collect();
    assert_eq!(numbers, (40..80).collect());
}

// #3249: a subscription with nothing to report still hears from the server at least every 15
// seconds, under paused time.
#[tokio::test(start_paused = true)]
async fn quiet_subscriptions_send_progress_at_least_every_15_seconds() {
    let (reads, store) = engine_reads();
    let router = router(reads, &store);
    let mut client = user(&router, surface::CBOR).await;
    client.send(subscribe("quiet")).await;
    client.until(|message| message["type"] == "synced").await;
    for _ in 0..3 {
        let since = tokio::time::Instant::now();
        let message = client.next_within(Duration::from_secs(16)).await;
        assert_eq!((message["type"].as_str(), message["id"].as_str()), (Some("progress"), Some("quiet")));
        assert!(since.elapsed() <= Duration::from_secs(15), "{:?}", since.elapsed());
    }
}

// #3249: a connection may follow a command started over plain HTTP, receiving its steps as
// `command_step` and its outcome as `command_outcome`, in the shapes `/v1/commands/{id}` returns.
#[tokio::test]
async fn commands_started_over_http_report_progress_on_the_socket() {
    let daemon = Daemon::start().await;
    let command = Command::builder()
        .action(CommandAction::ResourceWatch {
            namespace: "flotilla".into(),
            kind: "project".into(),
            name: None,
            include_replicas: false,
            cursor: None,
        })
        .build();
    let accepted = daemon.call("POST", "/v1/commands", Some(serde_json::to_value(command).unwrap())).await;
    let id = accepted["id"].as_str().unwrap().to_owned();
    let mut client = user(&daemon.router, surface::CBOR).await;
    client.send(json!({"type": "command", "id": "c", "command": "00000000-0000-0000-0000-000000000000"})).await;
    assert_eq!(client.next().await["code"], "not_found");
    client.send(json!({"type": "command", "id": "c", "command": id})).await;
    let step = client.next().await;
    assert_eq!((step["type"].as_str(), step["id"].as_str()), (Some("command_step"), Some("c")));
    let record = daemon.call("GET", &format!("/v1/commands/{id}"), None).await;
    assert_eq!(step["step"], record["steps"][0]);
    daemon.call("DELETE", &format!("/v1/commands/{id}"), None).await;
    let outcome = client.until(|message| message["type"] == "command_outcome").await.pop().unwrap();
    let record = daemon.call("GET", &format!("/v1/commands/{id}"), None).await;
    for field in ["state", "outcome", "progress_truncated", "observation_error"] {
        assert_eq!(outcome[field], record[field], "{field}");
    }
    assert_eq!(outcome["state"], "finished");
}

/// A table of the host's own whose reads fail while `broken`.
struct Fragile {
    broken: std::sync::atomic::AtomicBool,
    changes: tokio::sync::watch::Sender<u64>,
}

impl flotilla_core::in_process::memory_tables::MemoryTable for Fragile {
    fn description(&self) -> flotilla_schema::TableSet {
        let mut layout = flotilla_schema::Layout::description("fragile");
        layout.key(|layout| layout.column("name", flotilla_schema::ColumnType::Text, true));
        layout.finish()
    }
    fn rows(&self) -> Result<(Vec<flotilla_protocol::table::Row>, u64), String> {
        if self.broken.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("the table cannot be read".into());
        }
        Ok((vec![flotilla_protocol::table::Row::from([("name".into(), json!("only"))])], *self.changes.borrow()))
    }
    fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }
}

/// A table of the host's own with a row per store at one address.
struct PerStore(tokio::sync::watch::Sender<u64>);

const SHARED_ADDRESS: &str = "project:flotilla/convoy:shared";

impl flotilla_core::in_process::memory_tables::MemoryTable for PerStore {
    fn description(&self) -> flotilla_schema::TableSet {
        let mut layout = flotilla_schema::Layout::description("per_store");
        layout.key(|layout| {
            layout.column("address", flotilla_schema::ColumnType::Text, true);
            layout.address();
            layout.column("store", flotilla_schema::ColumnType::Text, true);
        });
        layout.finish()
    }
    fn rows(&self) -> Result<(Vec<flotilla_protocol::table::Row>, u64), String> {
        let row =
            |store: &str| flotilla_protocol::table::Row::from([("address".into(), json!(SHARED_ADDRESS)), ("store".into(), json!(store))]);
        Ok((vec![row("first"), row("second")], *self.0.borrow()))
    }
    fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.0.subscribe()
    }
}

// Behaviour: a read of one address answers with every row a table lists there.
#[tokio::test]
async fn a_read_of_one_address_keeps_every_row_listed_there() {
    let daemon = Daemon::start().await;
    daemon.daemon.install_memory_table(Arc::new(PerStore(tokio::sync::watch::Sender::new(1))));
    for (also, stores) in [("", &["first", "second"][..]), ("%20%26%26%20store%20%3D%3D%20%22second%22", &["second"])] {
        let path = format!("/tables/per_store/rows?where=address%20%3D%3D%20%22{SHARED_ADDRESS}%22{also}");
        let mut request = Request::builder().uri(path).body(Body::empty()).unwrap();
        request.extensions_mut().insert(CallerAuth::Bearer);
        let response = daemon.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let read: Vec<String> = (body.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()))
            .map(|line| serde_json::from_slice::<Value>(line).unwrap())
            .flat_map(|message| message["rows"].as_array().cloned().unwrap_or_default())
            .map(|row| row["store"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(read, stores);
    }
}

// Behaviour: a subscription whose source fails for good is ended aloud, after the
// `resync` that says why, while the connection and its other subscriptions live on; the client may
// then subscribe again.
#[tokio::test]
async fn a_subscription_whose_source_fails_is_told_it_ended() {
    let daemon = Daemon::start().await;
    let table = Arc::new(Fragile { broken: false.into(), changes: tokio::sync::watch::Sender::new(1) });
    daemon.daemon.install_memory_table(table.clone());
    let mut client = user(&daemon.router, surface::CBOR).await;
    let request = |id: &str, table: &str| json!({"type": "subscribe", "id": id, "table": table, "columns": ["name"]});
    client.send(request("s", "fragile")).await;
    client.until(|message| message["type"] == "synced").await;
    table.broken.store(true, std::sync::atomic::Ordering::SeqCst);
    table.changes.send_replace(2);
    let ending = client.until(|message| message["type"] == "ended").await;
    assert!(ending.iter().all(|message| message["id"] == "s"));
    assert_eq!(ending[ending.len() - 2]["type"], "resync");
    table.broken.store(false, std::sync::atomic::Ordering::SeqCst);
    client.send(request("again", "fragile")).await;
    let messages = client.until(|message| message["type"] == "synced").await;
    assert_eq!(types(&of(&messages, "again")), ["table", "rows", "synced"]);
}

// Behaviour: `bind` gives a subscription's conditions the variables that
// `bind.<variable>` gives a read's, so it holds only the rows the bound condition keeps; the same
// condition unbound is refused.
#[tokio::test]
async fn a_subscription_binds_a_variable_as_a_read_does() {
    let daemon = Daemon::start().await;
    daemon.convoy("first").await;
    daemon.convoy("second").await;
    let mut client = user(&daemon.router, surface::CBOR).await;
    let request = |id: &str| json!({"type": "subscribe", "id": id, "table": "convoys", "namespace": "flotilla"});
    client.send(request("all")).await;
    let all = client.until(|message| message["type"] == "synced").await;
    let address = all.iter().find(|message| message["type"] == "rows").unwrap()["rows"][0]["address"].clone();
    let mut bound = request("bound");
    bound["where"] = json!(["address == row.subject"]);
    client.send(bound.clone()).await;
    let refused = client.until(|message| message["id"] == "bound").await.pop().unwrap();
    assert_eq!(refused["code"], "invalid_filter");
    bound["bind"] = json!({"row.subject": address});
    client.send(bound).await;
    let messages = client.until(|message| message["id"] == "bound" && message["type"] == "synced").await;
    let rows: Vec<_> = of(&messages, "bound").into_iter().filter(|message| message["type"] == "rows").collect();
    assert_eq!(rows[0]["rows"].as_array().unwrap().iter().map(|row| &row["address"]).collect::<Vec<_>>(), [&address]);
}

// Review of #4298: a request's id is free again once it ends, so a connection issuing many short
// requests never accumulates them; at most `OPEN_LIMIT` requests are open at once, and one more is
// refused with `too_many_requests` while the connection stays up.
#[tokio::test]
async fn ended_requests_free_their_ids_and_open_requests_are_bounded() {
    let (reads, store) = engine_reads();
    let router = router(reads, &store);
    let mut client = user(&router, surface::CBOR).await;
    let query = QueryId::Convoys { scope: None };
    for round in 0..surface::OPEN_LIMIT + 8 {
        let id = if round % 2 == 0 { "reused".to_owned() } else { format!("fresh-{round}") };
        client.send(json!({"type": "fetch_more", "id": id, "query": query})).await;
        assert_eq!(client.next().await["code"], "unavailable", "round {round}");
    }
    for index in 0..surface::OPEN_LIMIT {
        client.send(subscribe(&format!("s{index}"))).await;
    }
    client.send(subscribe("one-more")).await;
    let refused = client.until(|message| message["id"] == "one-more").await.pop().unwrap();
    assert_eq!(refused["code"], "too_many_requests");
    client.send(json!({"type": "cancel", "id": "s0"})).await;
    client.send(subscribe("one-more")).await;
    client.until(|message| message["id"] == "one-more" && message["type"] == "synced").await;
}

// #4363: a named query's table keeps the summary contract the other sources do
// (`tables/summary_tests.rs`): `count` is the rows read, `total` a read of the `scope` alone, and
// each field's values those of a read with the `where` clauses that do not mention only it.
#[hegel::test(test_cases = 5)]
fn named_query_summaries_match_fresh_reads(tc: hegel::TestCase) {
    use crate::server::tables::summary_tests::{check_read, clauses, rows, Field};
    use hegel::generators as gs;
    // Convoys are admitted on the engine, so their phase is admission's; the workflow varies.
    const FIELDS: &[Field] = &[
        Field { column: "phase", spelling: "phase", literals: &[r#""pending""#, r#""active""#, r#""landed""#], has: false },
        Field { column: "workflow_ref", spelling: "workflow_ref", literals: &[r#""w1""#, r#""w2""#], has: false },
        Field { column: "name", spelling: "name", literals: &[r#""r0""#, r#""r1""#], has: false },
    ];
    let convoys: Vec<usize> =
        (0..tc.draw(gs::integers::<usize>().max_value(6))).map(|_| tc.draw(gs::integers::<usize>().max_value(1))).collect();
    let (scope, wheres) = (clauses(&tc, FIELDS, 2), clauses(&tc, FIELDS, 3));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap();
    runtime.block_on(async move {
        let daemon = Daemon::start().await;
        for (index, workflow) in convoys.iter().enumerate() {
            let spec = ConvoySpec::builder().project_ref("flotilla".into()).workflow_ref(format!("w{}", workflow + 1)).build();
            let convoy =
                flotilla_engine_convoys_testkit::convoy(&format!("r{index}"), spec, flotilla_engine_convoys_testkit::single_agent("coder"));
            admit_convoy(&daemon.daemon, convoy).await;
        }
        let table = QueryId::Convoys { scope: None }.table_set().tables[0].name.clone();
        let read = |params: Vec<(String, String)>| {
            let (router, table) = (daemon.router.clone(), table.clone());
            async move {
                let query = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(&params).finish();
                let mut request = Request::builder()
                    .uri(format!("/tables/{table}/rows?{query}"))
                    .header(header::ACCEPT, "application/x-ndjson")
                    .body(Body::empty())
                    .unwrap();
                request.extensions_mut().insert(CallerAuth::Bearer);
                let response = router.oneshot(request).await.unwrap();
                assert_eq!(response.status(), StatusCode::OK, "{params:?}");
                let bytes = to_bytes(response.into_body(), 1 << 24).await.unwrap();
                bytes
                    .split(|byte| *byte == b'\n')
                    .filter(|line| !line.is_empty())
                    .map(|line| serde_json::from_slice::<flotilla_protocol::table::Message>(line).unwrap())
                    .collect::<Vec<_>>()
            }
        };
        // The aggregator settles on the admitted convoys before the reads compare; a row names its
        // launch, `r0#n`.
        let expected: BTreeSet<(String, String)> =
            convoys.iter().enumerate().map(|(index, workflow)| (format!("r{index}"), format!("w{}", workflow + 1))).collect();
        let mut held = Vec::new();
        let settled = tokio::time::timeout(WAIT, async {
            loop {
                held = rows(&read(vec![]).await);
                let names: BTreeSet<(String, String)> = held
                    .iter()
                    .map(|row| {
                        let cell = |column: &str| row[column].as_str().unwrap_or_default().to_owned();
                        let name = cell("name");
                        (name.split_once('#').map_or(name.clone(), |(plain, _)| plain.to_owned()), cell("workflow_ref"))
                    })
                    .collect();
                if names == expected {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(settled.is_ok(), "the query holds the written convoys {expected:?}: {held:?}");
        check_read(read, &[], &scope, &wheres, &["phase", "workflow_ref", "name"]).await;
    });
}
