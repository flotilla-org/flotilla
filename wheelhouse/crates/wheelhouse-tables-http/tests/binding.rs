//! The provider reading another host's flotillad through a Tender Binding:
//! binnacle's fake tables stand in for flotillad, and a fake Tender serves
//! its change feed and, while the Binding is available, carries each
//! connection to the Binding's Local Endpoint to the fake, as a Binding
//! does. On Unix the endpoints are sockets; on Windows, named pipes.

#[path = "../../wheelhouse-tables/tests/support/mod.rs"]
mod support;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use binnacle_described::{Schema, Wire};
use binnacle_testkit::fake_tables::{Addr, FakeTable, FakeTables, Running, Step};
use serde_json::{json, Value as Json};
use support::*;
use tender_types::api::{self, BindingEntry, Diagnostics, Event, Instance, PeerState, PeerStatus};
use tender_types::{paths, BindingState, Fingerprint, Label, PublicKey, PublicationId, Route, UnavailableReason};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{broadcast, oneshot};
use wheelhouse_core::sidebar::{Action, HostEffect};
use wheelhouse_core::{EntityRef, Sidebar};
use wheelhouse_tables::{Answer, Standing, Subject, Ticket};
use wheelhouse_tables_http::{Binding, ServedProvider, Tender};

const PUBLICATION: &str = "tender/ab12:flotilla/http";

fn publication() -> PublicationId {
    PublicationId::new("tender/ab12", "flotilla/http")
}

fn available() -> Option<BindingState> {
    Some(BindingState::Available { route: Route { instance: Fingerprint("ab12".into()), via: None } })
}

fn unavailable(reason: UnavailableReason) -> Option<BindingState> {
    Some(BindingState::Unavailable { reason, route: None })
}

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// Tender as the provider sees it: its control API's change feed, and the
/// Binding of [`PUBLICATION`], whose state a test sets.
struct FakeTender {
    runtime: PathBuf,
    state: Arc<Mutex<Option<BindingState>>>,
    peer: Arc<Mutex<Option<PeerState>>>,
    events: broadcast::Sender<String>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeTender {
    /// Tender under its runtime `runtime`, carrying the Binding's
    /// connections to the fake at `flotillad`.
    fn start(runtime: PathBuf, flotillad: std::net::SocketAddr, state: Option<BindingState>) -> FakeTender {
        let control = paths::control_socket(&runtime);
        let binding = paths::binding_path(&runtime, &publication());
        let state = Arc::new(Mutex::new(state));
        let (events, _) = broadcast::channel(16);
        let (stop, stopped) = oneshot::channel();
        let (bound, listening) = channel();
        let peer = Arc::new(Mutex::new(None));
        let (shared, member, feed) = (state.clone(), peer.clone(), events.clone());
        let thread = std::thread::spawn(move || {
            let tokio = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            tokio.block_on(async move {
                let mut controls = listen(control);
                let mut bindings = listen(binding);
                bound.send(()).unwrap();
                let mut stopped = stopped;
                loop {
                    tokio::select! {
                        _ = &mut stopped => return,
                        Some(conn) = controls.recv() => {
                            let (state, peer, events) = (shared.clone(), member.clone(), feed.subscribe());
                            tokio::spawn(serve_control(conn, state, peer, events));
                        }
                        Some(mut conn) = bindings.recv() => {
                            // An unavailable Binding closes a connection at once, with no bytes.
                            if matches!(*shared.lock().unwrap(), Some(BindingState::Available { .. })) {
                                tokio::spawn(async move {
                                    let mut upstream = tokio::net::TcpStream::connect(flotillad).await.unwrap();
                                    let _ = tokio::io::copy_bidirectional(&mut conn, &mut upstream).await;
                                });
                            }
                        }
                    }
                }
            });
        });
        listening.recv().unwrap();
        FakeTender { runtime, state, peer, events, stop: Some(stop), thread: Some(thread) }
    }

    /// The Binding's state now, as the feed gives it.
    fn set(&self, state: Option<BindingState>) {
        *self.state.lock().unwrap() = state.clone();
        let _ = self.events.send(binding_event(state));
    }

    /// How the publication's instance stands as a member now.
    fn member(&self, state: PeerState) {
        *self.peer.lock().unwrap() = Some(state.clone());
        let _ = self.events.send(peer_event(state));
    }
}

impl Drop for FakeTender {
    fn drop(&mut self) {
        let _ = self.stop.take().unwrap().send(());
        let _ = self.thread.take().unwrap().join();
        if cfg!(unix) {
            let _ = std::fs::remove_dir_all(&self.runtime);
        }
    }
}

fn entry(state: BindingState) -> BindingEntry {
    BindingEntry {
        publication: publication(),
        label: Label("http".into()),
        display: String::new(),
        local_endpoint: PathBuf::new(),
        protection: None,
        unnamed: None,
        state,
    }
}

fn member(state: PeerState) -> PeerStatus {
    PeerStatus { fingerprint: Fingerprint("ab12".into()), name: "feta".into(), state }
}

fn binding_event(state: Option<BindingState>) -> String {
    let event = match state {
        Some(state) => Event::Binding { binding: entry(state) },
        None => Event::BindingRemoved { publication: publication() },
    };
    serde_json::to_string(&event).unwrap() + "\n"
}

fn peer_event(state: PeerState) -> String {
    serde_json::to_string(&Event::Peer { peer: member(state) }).unwrap() + "\n"
}

fn instance() -> Instance {
    Instance { key: PublicKey("ed25519 key".into()), fingerprint: Fingerprint("mac1".into()), peer_socket: PathBuf::from("/run/peer") }
}

/// `GET` of `/v1/identity`, `/v1/diagnostics` and `/v1/bindings`, which say what the opener asks,
/// and `GET /v1/events`: the epoch, the Binding if there is one, `current`,
/// then each change, as JSON Lines.
async fn serve_control(
    mut conn: Box<dyn Stream>,
    state: Arc<Mutex<Option<BindingState>>>,
    peer: Arc<Mutex<Option<PeerState>>>,
    mut events: broadcast::Receiver<String>,
) {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        if conn.read(&mut byte).await.unwrap_or(0) == 0 {
            return;
        }
        head.push(byte[0]);
    }
    // As Tender does, serve only the representations it has.
    let head = String::from_utf8_lossy(&head).to_lowercase();
    let asked = head.split(' ').nth(1).unwrap_or_default();
    let body = match asked {
        api::IDENTITY => Some(serde_json::to_string(&instance()).unwrap()),
        api::DIAGNOSTICS => {
            let peers = peer.lock().unwrap().clone().map(member).into_iter().collect();
            let diagnostics = Diagnostics { instance: instance(), publications: 0, trusted: 1, bindings: 1, peers, routes: vec![] };
            Some(serde_json::to_string(&diagnostics).unwrap())
        }
        api::BINDINGS => {
            let bindings: Vec<BindingEntry> = state.lock().unwrap().clone().map(entry).into_iter().collect();
            Some(serde_json::to_string(&bindings).unwrap())
        }
        _ => None,
    };
    if let Some(body) = body {
        let answer = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        let _ = conn.write_all(answer.as_bytes()).await;
        return;
    }
    let accepted = head.lines().find_map(|l| l.strip_prefix("accept:")).map_or("", str::trim);
    if !accepted
        .split(',')
        .any(|kind| matches!(kind.split(';').next().unwrap().trim(), "application/jsonl" | "application/cbor-seq" | "*/*"))
    {
        let body = r#"{"code":"unsupported_format","message":"no acceptable representation"}"#;
        let refusal = format!(
            "HTTP/1.1 406 Not Acceptable\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = conn.write_all(refusal.as_bytes()).await;
        return;
    }
    let line = |event: &Event| serde_json::to_string(event).unwrap() + "\n";
    let mut out = String::from("HTTP/1.1 200 OK\r\ncontent-type: application/jsonl\r\nconnection: close\r\n\r\n");
    out += &line(&Event::Epoch { epoch: "1".into() });
    // An event this Wheelhouse doesn't know, as a newer Tender may send,
    // changes nothing.
    out += "{\"event\":\"something_new\",\"detail\":1}\n";
    if let Some(member) = peer.lock().unwrap().clone() {
        out += &peer_event(member);
    }
    let now = state.lock().unwrap().clone();
    if now.is_some() {
        out += &binding_event(now);
    }
    out += &line(&Event::Current);
    if conn.write_all(out.as_bytes()).await.is_err() {
        return;
    }
    while let Ok(event) = events.recv().await {
        if conn.write_all(event.as_bytes()).await.is_err() {
            return;
        }
    }
}

/// Each connection to the Local Endpoint at `path`, as it comes.
#[cfg(unix)]
fn listen(path: PathBuf) -> tokio::sync::mpsc::UnboundedReceiver<Box<dyn Stream>> {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(&path);
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let (conns, accepted) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((conn, _)) = listener.accept().await {
            let _ = conns.send(Box::new(conn) as Box<dyn Stream>);
        }
    });
    accepted
}

#[cfg(windows)]
fn listen(path: PathBuf) -> tokio::sync::mpsc::UnboundedReceiver<Box<dyn Stream>> {
    use tokio::net::windows::named_pipe::ServerOptions;
    let mut server = ServerOptions::new().first_pipe_instance(true).create(&path).unwrap();
    let (conns, accepted) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while server.connect().await.is_ok() {
            let next = ServerOptions::new().create(&path).unwrap();
            let _ = conns.send(Box::new(std::mem::replace(&mut server, next)) as Box<dyn Stream>);
        }
    });
    accepted
}

/// Tender's runtime for one test: a short directory, as a Binding's socket
/// path must fit `sun_path`, or a pipe-name prefix on Windows.
fn tender_runtime(name: &str) -> PathBuf {
    match cfg!(windows) {
        true => PathBuf::from(format!(r"\\.\pipe\wh-tender-{}-{name}", std::process::id())),
        false => PathBuf::from(format!("/tmp/wh-t{}-{name}", std::process::id())),
    }
}

/// The listing flotillad gives, by hand, so a test can change it: an
/// extra kind with no subject or facet tables adds no watch.
fn listing(extra: bool) -> Vec<u8> {
    let mut kinds = vec![
        json!({"kind": "Project", "root": "projects", "tables": ["projects"], "subjects": ["projects"], "facets": ["projects"]}),
        json!({"kind": "Convoy", "root": "convoys", "tables": ["convoys"], "subjects": ["convoys"], "facets": ["convoys"]}),
        json!({"kind": "AgentSession", "tables": ["agent_session"], "subjects": ["agent_session"], "facets": ["agent_session"]}),
        json!({"kind": "TerminalSession", "tables": ["terminal_session"], "facets": ["terminal_session"]}),
    ];
    if extra {
        kinds.push(json!({"kind": "Process", "tables": ["process"]}));
    }
    serde_json::to_vec(&json!({ "kinds": kinds })).unwrap()
}

/// Where the fake listens: on TCP, the only way it listens on Windows.
#[allow(irrefutable_let_patterns)]
fn tcp(fake: &Running) -> std::net::SocketAddr {
    let Addr::Tcp(addr) = fake.addr() else { unreachable!("the fake listens on TCP") };
    *addr
}

/// Another host's flotillad, published through Tender, and the provider
/// reading it through the Binding.
struct Remote {
    fake: Running,
    tender: FakeTender,
    provider: ServedProvider,
    sidebar: Sidebar,
    woken: Receiver<()>,
}

impl Remote {
    fn serve(name: &str, state: Option<BindingState>, fake: impl FnOnce(FakeTables) -> FakeTables) -> Remote {
        let row = |json: Json| json.as_object().unwrap().iter().map(|(k, v)| (k.clone(), Wire::from_json(v))).collect();
        let table = |name: &str, rows: Vec<Json>| {
            FakeTable::new(name, Schema::from_json(&description(name)).unwrap()).with_rows(rows.into_iter().map(row).collect())
        };
        let tables = FakeTables::new()
            .table(table("projects", vec![project("wheelhouse", "Wheelhouse")]))
            .table(table("convoys", vec![convoy("c1", "wheelhouse", "coder", "Active")]))
            .table(table("agent_session", vec![session("s1", "c1", "coder", "Live")]))
            .table(table("terminal_session", vec![]));
        let fake = fake(tables).start().expect("the fake starts");
        let addr = tcp(&fake);
        let runtime = tender_runtime(name);
        let tender = FakeTender::start(runtime.clone(), addr, state);
        let binding = Binding::new(PUBLICATION, &runtime).unwrap();
        let (wake, woken) = channel();
        let wake = Mutex::new(wake);
        let provider = ServedProvider::through(
            binding,
            Box::new(move || {
                let _ = wake.lock().unwrap().send(());
            }),
        )
        .unwrap();
        Remote { fake, tender, provider, sidebar: Sidebar::new(TEMPLATE).unwrap(), woken }
    }

    /// Polls the provider into the core, as the host does when woken,
    /// until `done` holds.
    fn until(&mut self, what: &str, done: impl Fn(&Remote) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.sidebar.apply(1, PROVIDER, self.provider.poll()).unwrap();
            if done(self) {
                return;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if self.woken.recv_timeout(left).is_err() {
                panic!("no wake in time for {what}; status {:?}, shown {:?}", self.provider.status(), shown(&self.sidebar));
            }
        }
    }

    fn fleet(&self) -> bool {
        shown(&self.sidebar) == tree(&[(0, "project", "Wheelhouse"), (1, "convoy", "coder"), (2, "session", "coder")])
    }

    fn following(&self) -> bool {
        self.fleet() && self.provider.connected() && self.provider.status().is_none()
    }

    fn refused(&self) -> bool {
        !self.provider.connected() && self.provider.status().is_some_and(|s| s.starts_with("flotillad refused its "))
    }
}

/// The provider says `s` and isn't connected.
fn status(s: &'static str) -> impl Fn(&Remote) -> bool {
    move |r| r.provider.status().as_deref() == Some(s) && !r.provider.connected()
}

/// The provider dials the Binding's Local Endpoint and reads the fake
/// flotillad's tables through it, with nothing to say. What a person runs
/// from a row reaches the same flotillad.
#[test]
fn the_provider_reads_a_remote_flotillads_tables_through_its_binding() {
    let mut remote = Remote::serve("reads", available(), |fake| fake);
    remote.until("the fleet", Remote::following);
    let session = EntityRef::new(PROVIDER, "session", session_address("s1", "c1", "coder"));
    let recipe = remote.sidebar.subject_text(&session, "action.primary.recipe").expect("it attaches");
    assert!(recipe.starts_with(&format!("flotilla --daemon {PUBLICATION} attach ")), "{recipe}");
}

/// ...and stands as `standing`.
fn stands(standing: Standing, s: &'static str) -> impl Fn(&Remote) -> bool {
    move |r| r.provider.standing() == (standing, Some(s.to_owned())) && !r.provider.connected()
}

/// A person connecting is told which of two things is missing: a route to
/// the fleet's host, or its owner letting this machine in.
#[test]
fn no_route_and_not_let_in_are_told_apart() {
    let mut remote = Remote::serve("standing", None, |fake| fake);
    let unpaired = "waiting: no route to its host: this machine's Tender isn't paired with it";
    remote.until("not paired", stands(Standing::NoRoute, unpaired));
    remote.tender.member(PeerState::Unreachable { reason: "ssh feta: timed out".into() });
    remote.until("unreachable", stands(Standing::NoRoute, "waiting: no route to its host (ssh feta: timed out)"));
    let untrusted = "waiting: its host's Tender doesn't trust this machine's yet";
    remote.tender.member(PeerState::Unreachable { reason: "Denied".into() });
    remote.until("not trusted", stands(Standing::NotAdmitted, untrusted));
    // Trying again says nothing new until it succeeds.
    remote.tender.member(PeerState::Connecting);
    remote.tender.member(PeerState::Following { publications: 0 });
    remote.until("not let in", |r| {
        let (standing, says) = r.provider.standing();
        assert_eq!(standing, Standing::NotAdmitted, "{says:?}");
        says.as_deref() == Some("waiting: its host is reached, and hasn't let this machine in to it")
    });
    remote.tender.set(available());
    remote.until("the fleet", Remote::following);
    assert_eq!(remote.provider.standing(), (Standing::Clear, None));
}

/// A flotillad that doesn't know the caller refuses its listing: said, not
/// silently asked for again.
#[test]
fn a_flotillad_that_refuses_its_listing_hasnt_let_this_machine_in() {
    let refusal = br#"{"code":"forbidden","message":"instance mac1 is not of this fleet"}"#.to_vec();
    let mut remote = Remote::serve("unlisted", available(), |fake| fake.route("GET", "/tables", move |_| (403, refusal.clone())));
    let says = "flotillad refused this machine its tables (HTTP 403: instance mac1 is not of this fleet)";
    remote.until("the refusal", stands(Standing::NotAdmitted, says));
}

/// Who this machine is, from its Tender, for the fleet's owner.
#[test]
fn this_machines_identity_comes_from_its_tender() {
    let fake = FakeTables::new().start().expect("the fake starts");
    let runtime = tender_runtime("identity");
    let _tender = FakeTender::start(runtime.clone(), tcp(&fake), None);
    let (wake, woken) = channel();
    let wake = Mutex::new(wake);
    let mut tender = Tender::follow(&runtime, Box::new(move || wake.lock().unwrap().send(()).unwrap_or(()))).unwrap();
    while tender.identity().is_none() {
        woken.recv_timeout(Duration::from_secs(30)).expect("a wake with the identity");
        tender.poll();
    }
    assert!(tender.answering());
    assert_eq!(tender.identity(), Some(&instance()));
}

/// A Binding that isn't following says how it stands on the subscription,
/// which has nothing of the fleet, until it follows.
#[test]
fn a_binding_not_following_shows_its_state_until_it_follows() {
    let mut remote = Remote::serve("waits", None, |fake| fake);
    remote.until("no Binding", status("waiting: no route to its host: this machine's Tender isn't paired with it"));
    remote.tender.set(unavailable(UnavailableReason::RouteUnavailable));
    remote.until("no route", status("waiting: no route to its host"));
    remote.tender.set(Some(BindingState::Revoked));
    remote.until("revoked", status("failed: the publication no longer admits this machine"));
    assert!(shown(&remote.sidebar).is_empty());
    remote.tender.set(available());
    remote.until("the fleet", Remote::following);
}

/// A Binding that stops following leaves the provider unconnected, though
/// its open watches go on, until it follows again.
#[test]
fn a_binding_that_stops_following_leaves_the_provider_unconnected() {
    let mut remote = Remote::serve("stops", available(), |fake| fake);
    remote.until("the fleet", Remote::following);
    remote.tender.set(unavailable(UnavailableReason::RouteUnavailable));
    remote.until("no route", status("waiting: no route to its host"));
    assert!(remote.fleet(), "the rows it has stay");
    remote.tender.set(available());
    remote.until("the fleet", Remote::following);
}

/// Tender going away is waiting too, and the Binding following again
/// once it is back.
#[test]
fn tender_not_answering_is_waiting_for_it() {
    let mut remote = Remote::serve("tender", available(), |fake| fake);
    remote.until("the fleet", Remote::following);
    let addr = tcp(&remote.fake);
    let runtime = remote.tender.runtime.clone();
    drop(std::mem::replace(&mut remote.tender, FakeTender::start(tender_runtime("tender-gone"), addr, None)));
    remote.until("Tender gone", |r| r.provider.status().is_some_and(|s| s.starts_with("waiting: Tender isn't answering here")));
    remote.tender = FakeTender::start(runtime, addr, available());
    remote.until("Tender back", Remote::following);
}

/// A table flotillad refused (here a 403 for the first watch) is opened
/// again by the palette's Retry, without starting the provider again.
#[test]
fn a_refused_table_is_opened_again_by_a_retry() {
    let mut remote = Remote::serve("retry", available(), |fake| fake.failing(403));
    remote.until("the refusal", Remote::refused);
    remote.provider.retry();
    remote.until("the fleet", Remote::following);
}

/// ...when the Binding comes back.
#[test]
fn a_refused_table_is_opened_again_when_the_binding_comes_back() {
    let mut remote = Remote::serve("rebound", available(), |fake| fake.failing(403));
    remote.until("the refusal", Remote::refused);
    remote.tender.set(unavailable(UnavailableReason::PublisherUnavailable));
    remote.until("the publisher gone", |r| r.provider.status().as_deref() == Some("waiting: its flotillad isn't answering Tender"));
    remote.tender.set(available());
    remote.until("the fleet", Remote::following);
}

/// ...and when the listing changes, here read again as the streams come
/// back after ending.
#[test]
fn a_refused_table_is_opened_again_when_the_listing_changes() {
    let changed = Arc::new(AtomicBool::new(false));
    let listed = changed.clone();
    let mut remote = Remote::serve("relisted", available(), |fake| {
        fake.failing(403).route("GET", "/tables", move |_| (200, listing(listed.load(Ordering::SeqCst))))
    });
    remote.until("the refusal", Remote::refused);
    changed.store(true, Ordering::SeqCst);
    remote.fake.push(Step::End);
    remote.until("the fleet", Remote::following);
}

/// The same listing again leaves a refused table as it is.
#[test]
fn a_listing_read_again_unchanged_leaves_a_refused_table() {
    let mut remote = Remote::serve("unchanged", available(), |fake| fake.failing(403).route("GET", "/tables", |_| (200, listing(false))));
    remote.until("the refusal", Remote::refused);
    let before = remote.fake.requests().iter().filter(|r| r.path() == "/tables").count();
    remote.fake.push(Step::End);
    let deadline = Instant::now() + Duration::from_secs(30);
    while remote.fake.requests().iter().filter(|r| r.path() == "/tables").count() == before {
        assert!(Instant::now() < deadline, "the listing read again");
        remote.sidebar.apply(1, PROVIDER, remote.provider.poll()).unwrap();
        let _ = remote.woken.recv_timeout(Duration::from_millis(50));
    }
    // Long enough for the listing to come and a reopened watch to be served.
    let settled = Instant::now() + Duration::from_secs(1);
    while Instant::now() < settled {
        let _ = remote.woken.recv_timeout(Duration::from_millis(50));
        remote.sidebar.apply(1, PROVIDER, remote.provider.poll()).unwrap();
    }
    assert!(remote.refused());
}

const ABANDON: &str = "/verbs/convoy.abandon";
const FAILED: &str = "project:wheelhouse/convoy:c1";

fn convoys(phase: &str) -> Step {
    let row = convoy("c1", "wheelhouse", "coder", phase);
    let row = row.as_object().unwrap().iter().map(|(name, value)| (name.clone(), Wire::from_json(value))).collect();
    Step::Upsert { table: "convoys".into(), row }
}

/// The verb route's answer: `outcome`, of the convoy.
fn outcome(outcome: Json) -> (u16, Vec<u8>) {
    let mut whole = json!({"subject": FAILED});
    whole.as_object_mut().unwrap().extend(outcome.as_object().unwrap().clone());
    (200, serde_json::to_vec(&json!({"invocation": "i", "outcomes": [whole]})).unwrap())
}

impl Remote {
    /// A fleet whose convoy has failed, answering each abandon with `answer`.
    fn failed(name: &str, answer: impl Fn() -> (u16, Vec<u8>) + Send + Sync + 'static) -> Remote {
        let mut remote = Remote::serve(name, available(), |fake| fake.route("POST", ABANDON, move |_| answer()));
        remote.until("the fleet", Remote::following);
        remote.fake.push(convoys("Failed"));
        remote.until("the failure", |r| find(&r.sidebar, "convoy", "coder").is_some_and(|node| node.dismissible));
        remote
    }

    /// Dismisses the convoy, running what the core asks as the host does.
    fn dismiss(&mut self) {
        let entity = EntityRef::new(PROVIDER, "convoy", FAILED);
        let effects = self.sidebar.dispatch(Action::DismissConvoy { entity }).unwrap();
        let [HostEffect::InvokeVerb { request_id, entity, verb, reason }] = &effects[..] else { panic!("{effects:?}") };
        let subject = Subject { kind: entity.kind.clone(), address: entity.id.clone() };
        self.provider.run(Ticket { window: 7, request: *request_id }, verb, subject, reason);
    }

    /// What came of it, once the core has it.
    fn answer(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.sidebar.apply(1, PROVIDER, self.provider.poll()).unwrap();
            if let [Answer { ticket, outcome }] = &self.provider.answers()[..] {
                assert_eq!(ticket.window, 7);
                assert!(self.sidebar.complete(ticket.request, outcome.clone().map(|()| None)));
                return outcome.clone();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            self.woken.recv_timeout(left).expect("the fleet's answer");
        }
    }

    fn said(&self) -> Vec<String> {
        self.sidebar.snapshot().errors.into_iter().map(|error| error.message).collect()
    }

    fn asked(&self) -> Vec<Json> {
        let posts = self.fake.requests().into_iter().filter(|r| r.method == "POST" && r.path() == ABANDON);
        posts.map(|r| serde_json::from_slice(&r.body).unwrap()).collect()
    }
}

/// Dismiss needs nothing on this machine but the connection its tables are
/// read on: the fleet is asked there, and the convoy leaves when its row
/// says it is abandoned.
#[test]
fn a_dismissal_reaches_the_fleet_over_the_binding() {
    let mut remote = Remote::failed("dismiss", || outcome(json!({"status": "done"})));
    remote.dismiss();
    remote.until("the request", |r| !r.asked().is_empty());
    remote.fake.push(convoys("Abandoned"));
    assert_eq!(remote.answer(), Ok(()));
    remote.until("it leaves", |r| !r.fleet());
    let asked = remote.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!((&asked[0]["subjects"], &asked[0]["params"]), (&json!([FAILED]), &json!({"reason": "Dismissed from Wheelhouse"})));
    assert!(remote.said().is_empty());
}

/// A fleet that says it is done and leaves the convoy Failed, as flotillad
/// does with a run that has already ended, is not taken at its word, until
/// the convoy does leave.
#[test]
fn a_dismissal_that_changes_nothing_says_so_until_the_convoy_leaves() {
    let mut remote = Remote::failed("unmoved", || outcome(json!({"status": "done"})));
    remote.dismiss();
    assert_eq!(remote.answer(), Ok(()));
    assert_eq!(remote.said(), ["the fleet says it is dismissed, but it is still failed"]);
    remote.fake.push(convoys("Abandoned"));
    remote.until("it leaves", |r| !r.fleet());
    assert!(remote.said().is_empty());
}

/// Every way the fleet can say no reaches the person, with its reason.
#[test]
fn a_dismissal_the_fleet_does_not_do_says_why() {
    let refusal = serde_json::to_vec(&json!({"code": "forbidden", "message": "robin may not abandon it"})).unwrap();
    let cases = [
        (outcome(json!({"status": "refused", "reason": "not yours"})), "not yours"),
        (outcome(json!({"status": "failed", "error": "its home is down"})), "its home is down"),
        (outcome(json!({"status": "not_applicable", "condition": ".status.phase != Landed"})), ".status.phase != Landed"),
        ((403, refusal), "the server answered 403: robin may not abandon it"),
        ((404, b"no".to_vec()), "the server answered 404"),
        ((200, br#"{"invocation":"i","outcomes":[]}"#.to_vec()), "no outcome"),
        ((200, b"<html>".to_vec()), "the server answered 200"),
    ];
    let next = Arc::new(Mutex::new(cases[0].0.clone()));
    let answer = next.clone();
    let mut remote = Remote::failed("refused", move || answer.lock().unwrap().clone());
    for (answer, why) in cases {
        *next.lock().unwrap() = answer;
        remote.dismiss();
        assert_eq!(remote.answer(), Err(why.to_owned()));
        assert_eq!(remote.said(), [format!("not dismissed: {why}")]);
    }
}

/// A run the fleet carries on past its route's deadline is followed to its
/// outcome.
#[test]
fn a_dismissal_carried_on_as_a_command_is_followed() {
    let reads = Arc::new(Mutex::new(0));
    let mut remote = Remote::serve("followed", available(), |fake| {
        fake.route("POST", ABANDON, |_| (202, br#"{"invocation":"i","command":"cmd-1"}"#.to_vec())).route(
            "GET",
            "/v1/commands/cmd-1",
            move |_| {
                let mut reads = reads.lock().unwrap();
                *reads += 1;
                match *reads {
                    1 => (200, br#"{"invocation":"i","outcomes":[]}"#.to_vec()),
                    _ => outcome(json!({"status": "failed", "error": "it was held"})),
                }
            },
        )
    });
    remote.until("the fleet", Remote::following);
    remote.fake.push(convoys("Failed"));
    remote.until("the failure", |r| find(&r.sidebar, "convoy", "coder").is_some_and(|node| node.dismissible));
    remote.dismiss();
    assert_eq!(remote.answer(), Err("it was held".to_owned()));
}

/// With no way to the fleet, the person hears so at once, and nothing is
/// kept to be sent later. One under way as the subscription closes ends too.
#[test]
fn a_dismissal_with_no_way_to_the_fleet_says_so() {
    let mut remote = Remote::failed("unreached", || (503, Vec::new()));
    remote.dismiss();
    remote.provider.end_runs();
    assert_eq!(remote.answer(), Err("its subscription closed before the fleet answered".to_owned()));
    remote.tender.set(unavailable(UnavailableReason::RouteUnavailable));
    remote.until("no route", status("waiting: no route to its host"));
    remote.dismiss();
    assert_eq!(remote.answer(), Err("the fleet can't be reached (waiting: no route to its host)".to_owned()));
    remote.tender.set(available());
    remote.until("the fleet back", |r| r.provider.connected());
    let asked = remote.asked();
    assert!(asked.iter().all(|a| a["invocation"] == asked[0]["invocation"]), "only the first dismissal, and its retries: {asked:?}");
}
