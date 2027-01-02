//! The client against a stand-in producer on a Unix socket, with synthetic
//! events only (the repo is public).
#![cfg(unix)]

use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::header::CONNECTION;
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::map_response;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use conversation_events::{
    Event, Hello, Page, RunError, RunFinished, RunStarted, Snapshot, StateSnapshot, TextMessageContent, CONTRACT, STATUS,
};
use fearnought_client::{Connection, Endpoint, Moment, PostStatus, Route, Step, Subject, Tail, Update, Watch, MOST_PENDING};
use futures_util::stream::{self, StreamExt};
use rigging_http_wire::Encoding;
use serde::Deserialize;
use tender_types::api::{BindingEntry, Diagnostics, Instance, PeerState, PeerStatus, BINDINGS, DIAGNOSTICS};
use tender_types::{paths, BindingState, Fingerprint, Label, PublicKey, PublicationId, UnavailableReason};
use tokio::net::UnixListener;
use tokio::sync::{broadcast, watch};

const THREAD: &str = "t1";

fn content(seq: u64) -> Event {
    Event::TextMessageContent(TextMessageContent { thread_id: THREAD.into(), seq, message_id: "m1".into(), delta: format!("part {seq}") })
}

/// The producer's side of the protocol, with knobs for what a real one does
/// now and then: drop every stream, forget old `seq`s, replay a few twice.
struct Producer {
    events: Mutex<Vec<Event>>,
    /// The oldest `seq` a resume can still start after; older re-snapshots.
    buffered_from: Mutex<u64>,
    /// How many of the newest events a snapshot holds.
    page: usize,
    live: broadcast::Sender<Event>,
    /// Bumped to drop every open stream.
    cut: watch::Sender<u32>,
    /// Each stream request's query, in order.
    queries: Mutex<Vec<String>>,
    json_only: bool,
    /// A resume starts one event early, so the client must drop the repeat.
    overlap: bool,
    /// Streams start with their events, no hello.
    no_hello: bool,
    /// It has started again, and no feeder has declared the thread yet.
    undeclared: AtomicBool,
    /// Streams that have ended, by a cut or the client letting go.
    ended: AtomicUsize,
}

/// Counts its stream as ended when dropped.
struct Ending(Arc<Producer>);

impl Drop for Ending {
    fn drop(&mut self) {
        self.0.ended.fetch_add(1, Ordering::AcqRel);
    }
}

impl Producer {
    fn new(count: u64, page: usize) -> Arc<Producer> {
        Arc::new(Producer {
            events: Mutex::new((1..=count).map(content).collect()),
            buffered_from: Mutex::new(1),
            page,
            live: broadcast::channel(256).0,
            cut: watch::channel(0).0,
            queries: Mutex::default(),
            json_only: false,
            overlap: false,
            no_hello: false,
            undeclared: AtomicBool::new(false),
            ended: AtomicUsize::new(0),
        })
    }

    fn emit(&self, seq: u64) {
        self.events.lock().unwrap().push(content(seq));
        let _ = self.live.send(content(seq));
    }

    fn drop_streams(&self) {
        self.cut.send_modify(|n| *n += 1);
    }
}

#[derive(Deserialize)]
struct Params {
    after: Option<u64>,
    before: Option<u64>,
    limit: Option<usize>,
}

async fn events(State(p): State<Arc<Producer>>, Path(thread): Path<String>, Query(q): Query<Params>, headers: HeaderMap) -> Response {
    if thread != THREAD || p.undeclared.load(Ordering::Acquire) {
        return (StatusCode::NOT_FOUND, "no thread t2").into_response();
    }
    if let Some(before) = q.before {
        let all = p.events.lock().unwrap().clone();
        let older: Vec<Event> = all.into_iter().filter(|e| e.seq() < before).collect();
        let start = older.len().saturating_sub(q.limit.unwrap_or(10));
        let oldest_seq = older.get(start).map_or(0, Event::seq);
        let page = Page { events: older[start..].to_vec(), earlier_items: start as u64, oldest_seq };
        return Encoding::negotiate(&headers).unwrap().render(StatusCode::OK, page);
    }
    p.queries.lock().unwrap().push(q.after.map(|n| format!("after={n}")).unwrap_or_default());
    // Subscribed before reading what is there, so nothing falls between.
    let (live, mut cut) = (p.live.subscribe(), p.cut.subscribe());
    cut.mark_unchanged();
    let all = p.events.lock().unwrap().clone();
    let encoding = if p.json_only { Encoding::Json } else { Encoding::negotiate_sequence(&headers).unwrap() };
    let mut hello = Hello { contract: CONTRACT, thread_id: THREAD.into(), ..Hello::default() };
    let first: Vec<Event> = match q.after {
        Some(after) if after + 1 >= *p.buffered_from.lock().unwrap() => {
            let from = if p.overlap { after.saturating_sub(1) } else { after };
            all.into_iter().filter(|e| e.seq() > from).collect()
        }
        _ => {
            let start = all.len().saturating_sub(p.page);
            hello.snapshot = Some(Snapshot { earlier_items: start as u64, oldest_seq: all.get(start).map_or(0, Event::seq) });
            all[start..].to_vec()
        }
    };
    let sent = first.iter().map(Event::seq).max().unwrap_or(0);
    let head = stream::iter((!p.no_hello).then_some(Event::Hello(hello)).into_iter().chain(first));
    let ending = Ending(p.clone());
    let tail = stream::unfold((live, cut, ending), move |(mut live, mut cut, ending)| async move {
        loop {
            tokio::select! {
                event = live.recv() => match event {
                    Ok(event) if event.seq() <= sent => continue,
                    Ok(event) => return Some((event, (live, cut, ending))),
                    Err(_) => return None,
                },
                _ = cut.changed() => return None,
            }
        }
    });
    let body = head.chain(tail).map(move |event| Ok::<_, Infallible>(Bytes::from(encoding.encode_item(&event).unwrap())));
    ([("content-type", encoding.sequence_type())], Body::from_stream(body)).into_response()
}

async fn run(body: String) -> Response {
    if body.contains("second answer") {
        (StatusCode::CONFLICT, r#"{"error":"answered","by":"m7"}"#).into_response()
    } else {
        StatusCode::ACCEPTED.into_response()
    }
}

fn app(producer: Arc<Producer>) -> Router {
    Router::new().route("/threads/{id}/events", get(events)).route("/threads/{id}/run", post(run)).with_state(producer)
}

/// Serves `producer` until the test ends, on a socket in a directory of its own, which goes with
/// the returned guard.
fn serve(producer: Arc<Producer>) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("producer.sock");
    serve_at(socket.clone(), app(producer));
    (dir, socket)
}

fn serve_at(path: PathBuf, app: Router) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let (ready, listening) = mpsc::channel();
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async move {
            let listener = UnixListener::bind(&path).unwrap();
            ready.send(()).unwrap();
            axum::serve(listener, app).await.unwrap();
        });
    });
    listening.recv().unwrap();
}

/// A watch and everything it has delivered so far.
struct Watcher {
    watch: Watch,
    woken: mpsc::Receiver<()>,
    seen: Vec<Update>,
}

impl Watcher {
    fn open(endpoint: &Endpoint, subject: impl Into<Subject>) -> Watcher {
        let (wake, woken) = mpsc::channel();
        let wake = Mutex::new(wake);
        let watch = endpoint.watch(
            subject,
            Arc::new(move || {
                let _ = wake.lock().unwrap().send(());
            }),
        );
        Watcher { watch, woken, seen: vec![] }
    }

    /// Waits until `done` holds of everything delivered.
    fn until(&mut self, what: &str, done: impl Fn(&[Update]) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.seen.extend(self.watch.take());
            if done(&self.seen) {
                return;
            }
            let left = deadline.checked_duration_since(Instant::now()).unwrap_or_else(|| panic!("no {what}: {:#?}", self.seen));
            let _ = self.woken.recv_timeout(left);
        }
    }

    fn watch_endpoint(&self) -> Endpoint {
        self.watch.endpoint().clone()
    }

    fn seqs(&self) -> Vec<u64> {
        self.seen.iter().filter_map(|u| if let Update::Event(e) = u { Some(e.seq()) } else { None }).collect()
    }

    fn hellos(&self) -> Vec<&Hello> {
        self.seen.iter().filter_map(|u| if let Update::Hello(h) = u { Some(h) } else { None }).collect()
    }
}

fn has_seq(seq: u64) -> impl Fn(&[Update]) -> bool {
    move |seen| seen.iter().any(|u| matches!(u, Update::Event(e) if e.seq() == seq))
}

#[test]
fn a_watcher_joins_at_the_newest_page_and_follows_in_either_encoding() {
    for json_only in [false, true] {
        let mut producer = Producer::new(30, 5);
        Arc::get_mut(&mut producer).unwrap().json_only = json_only;
        let (_dir, socket) = serve(producer.clone());
        let endpoint = Endpoint::open(&Route::Local(socket)).unwrap();
        let mut watcher = Watcher::open(&endpoint, THREAD);
        watcher.until("snapshot", has_seq(30));
        let snapshot = watcher.hellos()[0].snapshot.clone().unwrap();
        assert_eq!((snapshot.earlier_items, snapshot.oldest_seq), (25, 26));
        producer.emit(31);
        producer.emit(32);
        watcher.until("live events", has_seq(32));
        assert_eq!(watcher.seqs(), (26..=32).collect::<Vec<_>>(), "json only: {json_only}");
        assert!(watcher.seen.contains(&Update::Connection(Connection::Open)));
    }
}

#[test]
fn a_dropped_stream_resumes_after_its_last_seq_without_repeats() {
    let mut producer = Producer::new(10, 10);
    Arc::get_mut(&mut producer).unwrap().overlap = true;
    let (_dir, socket) = serve(producer.clone());
    let endpoint = Endpoint::open(&Route::Local(socket)).unwrap();
    let mut watcher = Watcher::open(&endpoint, THREAD);
    watcher.until("snapshot", has_seq(10));
    producer.drop_streams();
    watcher.until("a retry", |seen| seen.iter().any(|u| matches!(u, Update::Connection(Connection::Retrying { .. }))));
    producer.emit(11);
    watcher.until("the event after the drop", has_seq(11));
    assert_eq!(watcher.seqs(), (1..=11).collect::<Vec<_>>());
    assert_eq!(*producer.queries.lock().unwrap(), ["", "after=10"]);
    assert!(watcher.hellos()[1].snapshot.is_none());
}

#[test]
fn a_resume_from_an_evicted_seq_starts_over_with_a_snapshot() {
    let producer = Producer::new(10, 4);
    let (_dir, socket) = serve(producer.clone());
    let endpoint = Endpoint::open(&Route::Local(socket)).unwrap();
    let mut watcher = Watcher::open(&endpoint, THREAD);
    watcher.until("snapshot", has_seq(10));
    for seq in 11..=20 {
        producer.events.lock().unwrap().push(content(seq));
    }
    *producer.buffered_from.lock().unwrap() = 15;
    producer.drop_streams();
    watcher.until("the second snapshot", |seen| seen.iter().filter(|u| matches!(u, Update::Hello(_))).count() == 2);
    watcher.until("its events", has_seq(20));
    let snapshot = watcher.hellos()[1].snapshot.clone().expect("a fresh snapshot, marked as one");
    assert_eq!((snapshot.earlier_items, snapshot.oldest_seq), (16, 17));
    assert_eq!(watcher.seqs(), [7, 8, 9, 10, 17, 18, 19, 20]);
}

#[test]
fn older_items_come_back_a_page_at_a_time() {
    let producer = Producer::new(30, 5);
    let (_dir, socket) = serve(producer);
    let endpoint = Endpoint::open(&Route::Local(socket)).unwrap();
    let mut watcher = Watcher::open(&endpoint, THREAD);
    watcher.until("snapshot", has_seq(30));
    watcher.watch.older(26, 10, Duration::ZERO);
    watcher.until("a page", |seen| seen.iter().any(|u| matches!(u, Update::Page(_))));
    let page = watcher.seen.iter().find_map(|u| if let Update::Page(p) = u { Some(p.clone()) } else { None }).unwrap().unwrap();
    assert_eq!(page.events.iter().map(Event::seq).collect::<Vec<_>>(), (16..=25).collect::<Vec<_>>());
    assert_eq!((page.earlier_items, page.oldest_seq), (15, 16));
}

#[test]
fn a_thread_the_producer_does_not_have_fails_for_good() {
    let producer = Producer::new(3, 3);
    let (_dir, socket) = serve(producer.clone());
    let endpoint = Endpoint::open(&Route::Local(socket)).unwrap();
    let mut watcher = Watcher::open(&endpoint, "t2");
    watcher.until("failure", |seen| seen.iter().any(|u| matches!(u, Update::Connection(Connection::Failed(_)))));
    assert_eq!(watcher.seen, [Update::Connection(Connection::Failed("no thread t2".into()))]);
}

#[test]
fn a_thread_that_was_read_is_waited_for_while_the_producer_lacks_it() {
    let producer = Producer::new(3, 3);
    let (_dir, socket) = serve(producer.clone());
    let endpoint = Endpoint::open(&Route::Local(socket)).unwrap();
    let mut watcher = Watcher::open(&endpoint, THREAD);
    watcher.until("snapshot", has_seq(3));
    producer.undeclared.store(true, Ordering::Release);
    producer.drop_streams();
    let refused = |u: &Update| matches!(u, Update::Connection(Connection::Retrying { why, .. }) if why.starts_with("no thread"));
    watcher.until("a refusal", |seen| seen.iter().any(refused));
    producer.undeclared.store(false, Ordering::Release);
    producer.emit(4);
    watcher.until("the event after it is declared", has_seq(4));
}

#[test]
fn a_stream_with_no_hello_fails_for_good() {
    let mut producer = Producer::new(3, 3);
    Arc::get_mut(&mut producer).unwrap().no_hello = true;
    let (_dir, socket) = serve(producer.clone());
    let endpoint = Endpoint::open(&Route::Local(socket)).unwrap();
    let mut watcher = Watcher::open(&endpoint, THREAD);
    watcher.until("failure", |seen| seen.iter().any(|u| matches!(u, Update::Connection(Connection::Failed(_)))));
    assert_eq!(watcher.seen, [Update::Connection(Connection::Failed("TextMessageContent before the hello".into()))]);
}

#[test]
fn a_host_that_stops_taking_catches_up_from_a_snapshot() {
    let producer = Producer::new(10, 10);
    let (_dir, socket) = serve(producer.clone());
    let endpoint = Endpoint::open(&Route::Local(socket)).unwrap();
    let mut watcher = Watcher::open(&endpoint, THREAD);
    watcher.until("snapshot", has_seq(10));
    // More than the watch holds, sent while the host doesn't look.
    let last = 10 + 2 * MOST_PENDING as u64;
    for seq in 11..=last {
        producer.events.lock().unwrap().push(content(seq));
    }
    producer.drop_streams();
    let deadline = Instant::now() + Duration::from_secs(5);
    while producer.ended.load(Ordering::Acquire) < 2 {
        assert!(Instant::now() < deadline, "the watch never let its stream go");
        thread::sleep(Duration::from_millis(5));
    }
    watcher.until("a fresh snapshot", |seen| seen.iter().filter(|u| matches!(u, Update::Hello(_))).count() == 3);
    watcher.until("its events", has_seq(last));
    let snapshots: Vec<bool> = watcher.hellos().iter().map(|h| h.snapshot.is_some()).collect();
    assert_eq!(snapshots, [true, false, true]);
    let held: Vec<u64> = (1..=10 + MOST_PENDING as u64).chain(last - 9..=last).collect();
    assert_eq!(watcher.seqs(), held);
    assert_eq!(*producer.queries.lock().unwrap(), ["", "after=10", ""]);
}

#[test]
fn a_snapshot_larger_than_the_watch_holds_reaches_a_slow_host() {
    let last = 3 * MOST_PENDING as u64;
    let producer = Producer::new(last, last as usize);
    let (_dir, socket) = serve(producer.clone());
    let endpoint = Endpoint::open(&Route::Local(socket)).unwrap();
    let mut watcher = Watcher::open(&endpoint, THREAD);
    // A host that takes in batches, slower than the snapshot comes but well
    // within the time a watch gives it.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !has_seq(last)(&watcher.seen) {
        assert!(Instant::now() < deadline, "the snapshot never arrived whole");
        thread::sleep(Duration::from_millis(250));
        watcher.seen.extend(watcher.watch.take());
    }
    assert_eq!(watcher.seqs(), (1..=last).collect::<Vec<_>>());
    assert_eq!(*producer.queries.lock().unwrap(), [""]);
}

#[test]
fn a_producer_that_is_not_there_yet_is_retried() {
    let dir = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::open(&Route::Local(dir.path().join("nobody.sock"))).unwrap();
    let mut watcher = Watcher::open(&endpoint, THREAD);
    watcher.until("two retries", |seen| seen.iter().filter(|u| matches!(u, Update::Connection(Connection::Retrying { .. }))).count() >= 2);
}

#[test]
fn a_post_is_accepted_or_fails_with_the_producers_reason() {
    let (_dir, socket) = serve(Producer::new(0, 0));
    let endpoint = Endpoint::open(&Route::Local(socket)).unwrap();
    let settle = |body: &str| {
        let post = endpoint.post("/threads/t1/run", body.as_bytes().to_vec());
        let deadline = Instant::now() + Duration::from_secs(5);
        while post.status() == PostStatus::Sending && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        post.status()
    };
    assert_eq!(settle(r#"{"messages":[]}"#), PostStatus::Accepted);
    assert_eq!(settle(r#"{"resume":"second answer"}"#), PostStatus::Failed(r#"{"error":"answered","by":"m7"}"#.into()));
}

#[test]
fn watches_and_posts_of_one_endpoint_share_it_while_it_is_in_use() {
    let (_dir, socket) = serve(Producer::new(3, 3));
    let local = Route::Local(socket);
    let first = Endpoint::shared(&local).unwrap();
    let second = Endpoint::shared(&local).unwrap();
    assert!(first.same(&second));
    let mut watcher = Watcher::open(&second, THREAD);
    drop((first, second));
    // The watch keeps it: a third use gets the same one.
    assert!(Endpoint::shared(&local).unwrap().same(&watcher.watch_endpoint()));
    watcher.until("snapshot", has_seq(3));
}

fn settle(post: fearnought_client::Post) -> PostStatus {
    let deadline = Instant::now() + Duration::from_secs(5);
    while post.status() == PostStatus::Sending && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    post.status()
}

/// Tender as a client sees it: its control API, and `producer` at the Local Endpoint of the
/// Binding of [`publication`], which stands as `state` says.
struct FakeTender {
    runtime: tempfile::TempDir,
    state: Arc<Mutex<BindingState>>,
}

fn publication() -> PublicationId {
    PublicationId::new("tender/ab12", "agent-view/fearnought")
}

fn available() -> BindingState {
    BindingState::Available { route: tender_types::Route { instance: Fingerprint("ab12".into()), via: None } }
}

impl FakeTender {
    fn start(producer: Arc<Producer>) -> FakeTender {
        let runtime = tempfile::tempdir().unwrap();
        let state = Arc::new(Mutex::new(available()));
        let shared = state.clone();
        let bindings = move || async move {
            Json(vec![BindingEntry {
                publication: publication(),
                label: Label("agent-view".into()),
                display: String::new(),
                local_endpoint: PathBuf::new(),
                state: shared.lock().unwrap().clone(),
                protection: None,
                unnamed: None,
            }])
        };
        let diagnostics = Diagnostics {
            instance: Instance { key: PublicKey("key".into()), fingerprint: Fingerprint("ff00".into()), peer_socket: PathBuf::new() },
            publications: 0,
            trusted: 1,
            bindings: 1,
            peers: vec![PeerStatus {
                fingerprint: Fingerprint("ab12".into()),
                name: "feta".into(),
                state: PeerState::Following { publications: 1 },
            }],
            routes: vec![],
        };
        let control = Router::new().route(BINDINGS, get(bindings)).route(DIAGNOSTICS, get(|| async move { Json(diagnostics) }));
        serve_at(paths::control_socket(runtime.path()), control);
        // A Binding that closes takes its connections with it, so none is left here for another request.
        let closing = map_response(|answer: Response| async move { ([(CONNECTION, "close")], answer) });
        serve_at(paths::binding_path(runtime.path(), &publication()), app(producer).layer(closing));
        FakeTender { runtime, state }
    }

    fn route(&self) -> Route {
        Route::Publication { tender: self.runtime.path().to_owned(), publication: publication() }
    }
}

// A producer on another host is followed by the name it is published under. While that is closed
// a watch and a post say so, and the watch goes on from where it was once it opens.
#[test]
fn a_published_producer_is_followed_and_says_why_when_it_is_closed() {
    let producer = Producer::new(10, 10);
    let tender = FakeTender::start(producer.clone());
    let endpoint = Endpoint::shared(&tender.route()).unwrap();
    assert!(Endpoint::shared(&tender.route()).unwrap().same(&endpoint));
    let mut watcher = Watcher::open(&endpoint, THREAD);
    watcher.until("snapshot", has_seq(10));
    assert_eq!(settle(endpoint.post("/threads/t1/run", br#"{"messages":[]}"#.to_vec())), PostStatus::Accepted);

    *tender.state.lock().unwrap() = BindingState::Unavailable { reason: UnavailableReason::Withdrawn, route: None };
    producer.drop_streams();
    let closed = |why: &str| why.contains("could not open a connection: tender/ab12:agent-view/fearnought is withdrawn");
    watcher.until("two retries saying why", |seen| {
        seen.iter().filter(|u| matches!(u, Update::Connection(Connection::Retrying { why, .. }) if closed(why))).count() >= 2
    });
    let PostStatus::Failed(why) = settle(endpoint.post("/threads/t1/run", b"{}".to_vec())) else { panic!("a post to nowhere") };
    assert!(closed(&why), "{why}");

    producer.emit(11);
    *tender.state.lock().unwrap() = available();
    watcher.until("the event while it was closed", has_seq(11));
    assert_eq!(watcher.seqs(), (1..=11).collect::<Vec<_>>());
}

// With no Tender here a publication can't be reached, and that is what is said.
#[test]
fn a_publication_with_no_tender_says_so() {
    let runtime = tempfile::tempdir().unwrap();
    let route = Route::Publication { tender: runtime.path().to_owned(), publication: publication() };
    let why = Endpoint::open(&route).unwrap().threads().unwrap_err();
    assert!(why.contains("no Tender runs"), "{why}");
}

/// `turns` turns of a thread from `seq` on, each ending idle, then one that
/// goes on.
fn running(mut seq: u64, turns: u64) -> Vec<Event> {
    let mut next = || {
        seq += 1;
        seq - 1
    };
    let status = |seq, value: &str| {
        Event::StateSnapshot(StateSnapshot { seq, key: Some(STATUS.into()), snapshot: value.into(), ..StateSnapshot::default() })
    };
    let mut events = vec![];
    for turn in 0..=turns {
        events.push(Event::RunStarted(RunStarted { seq: next(), ..RunStarted::default() }));
        events.push(status(next(), "running"));
        if turn < turns {
            events.push(Event::RunFinished(RunFinished { seq: next(), ..RunFinished::default() }));
            events.push(status(next(), "idle"));
        }
    }
    events
}

// A producer that starts over restates its thread's past, whose moments are
// not where the thread stands: a wait sees only the one it is at now, and
// each event comes once.
#[test]
fn a_tail_across_a_restart_never_stands_at_a_moment_long_past() {
    let mut producer = Producer::new(0, 100);
    Arc::get_mut(&mut producer).unwrap().events = Mutex::new(running(1, 1));
    let (_dir, socket) = serve(producer.clone());
    let endpoint = Endpoint::open(&Route::Local(socket)).unwrap();
    let mut tail = Tail::open(&endpoint, THREAD, 100).unwrap();
    assert_eq!(tail.standing().unwrap().moment(), Moment::Running);
    while tail.next(None).unwrap() != Step::Opened {}

    *producer.events.lock().unwrap() = running(1000, 3);
    *producer.buffered_from.lock().unwrap() = 1000;
    producer.drop_streams();
    let last = producer.events.lock().unwrap().last().unwrap().seq();
    let (mut seqs, mut stood) = (vec![], vec![]);
    while seqs.last() != Some(&last) {
        if let Step::Event(event) = tail.next(None).unwrap() {
            seqs.push(event.seq());
            stood.extend(tail.standing().map(|standing| standing.moment()));
        }
    }
    assert_eq!(seqs, (1000..=last).collect::<Vec<_>>());
    assert_eq!(stood, [Moment::Running]);
}

/// An ended session's address, with the escapes flotilla writes in one.
const SESSION: &str = "host:h1/convoy:fix%231/role:coder/session:fix-coder%2342";

/// What flotillad's route answers next.
#[derive(Clone)]
enum Answer {
    /// The stream from a snapshot of the newest two events, or past `after`, then its end.
    Whole,
    /// The same, its end not kept.
    CutShort,
    /// As far as the event `seq`, then lost: in the middle of an event, or with a broken body.
    Lost {
        seq: u64,
        mid_event: bool,
    },
    Refused(u16, &'static str),
}

/// flotillad's side of `GET /v1/conversations/{session}/events` (`flotilla/docs/conversations.md`).
struct Flotillad {
    /// Taken in turn by streams; the last stays.
    answers: Mutex<Vec<Answer>>,
    /// Given to pages before this.
    renumbered_from: u64,
    queries: Mutex<Vec<String>>,
}

const SAID: &str = "As flotillad says it.";

fn refused(headers: &HeaderMap, status: u16, code: &str) -> Response {
    Encoding::for_errors(headers).error_code(StatusCode::from_u16(status).unwrap(), code, SAID)
}

async fn session_events(
    State(f): State<Arc<Flotillad>>,
    Path(session): Path<String>,
    Query(q): Query<Params>,
    headers: HeaderMap,
) -> Response {
    assert_eq!(session, SESSION);
    let all: Vec<Event> = (1..=6).map(content).collect();
    if let Some(before) = q.before {
        f.queries.lock().unwrap().push(format!("before={before}"));
        if before >= f.renumbered_from {
            return refused(&headers, 500, "renumbered");
        }
        let events = all.into_iter().filter(|event| event.seq() < before).collect();
        return Encoding::negotiate(&headers).unwrap().render(StatusCode::OK, Page { events, earlier_items: 0, oldest_seq: 1 });
    }
    f.queries.lock().unwrap().push(q.after.map(|n| format!("after={n}")).unwrap_or_default());
    let answer = {
        let mut answers = f.answers.lock().unwrap();
        if answers.len() > 1 {
            answers.remove(0)
        } else {
            answers[0].clone()
        }
    };
    if let Answer::Refused(status, code) = answer {
        return refused(&headers, status, code);
    }
    let encoding = Encoding::negotiate_sequence(&headers).unwrap();
    let snapshot = q.after.is_none().then_some(Snapshot { earlier_items: 4, oldest_seq: 5 });
    let mut events = vec![Event::Hello(Hello { contract: CONTRACT, snapshot, ..Hello::default() })];
    events.extend(all.into_iter().filter(|event| event.seq() > q.after.unwrap_or(4)));
    let mut parts: Vec<Result<Bytes, std::io::Error>> = vec![];
    let mut send = |event: &Event| parts.push(Ok(encoding.encode_item(event).unwrap().into()));
    match answer {
        Answer::Lost { seq, mid_event } => {
            events.iter().filter(|event| event.seq() <= seq).for_each(&mut send);
            parts.push(if mid_event {
                Ok(encoding.encode_item(&content(seq + 1)).unwrap()[..5].to_vec().into())
            } else {
                Err(std::io::Error::other("fallen behind"))
            });
        }
        _ => events.iter().for_each(&mut send),
    }
    if matches!(answer, Answer::CutShort) {
        let error = RunError { seq: 7, message: "Not saved.".into(), code: Some("log_not_closed".into()), ..RunError::default() };
        parts.push(Ok(encoding.encode_item(&Event::RunError(error)).unwrap().into()));
    }
    ([("content-type", encoding.sequence_type())], Body::from_stream(stream::iter(parts).then(after_the_rest))).into_response()
}

/// A body that breaks at once takes what came before it along.
async fn after_the_rest(part: Result<Bytes, std::io::Error>) -> Result<Bytes, std::io::Error> {
    if part.is_err() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    part
}

fn flotillad(answers: Vec<Answer>, renumbered_from: u64) -> (tempfile::TempDir, Endpoint, Arc<Flotillad>) {
    let served = Arc::new(Flotillad { answers: Mutex::new(answers), renumbered_from, queries: Mutex::default() });
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("flotilla.sock");
    serve_at(socket.clone(), Router::new().route("/v1/conversations/{session}/events", get(session_events)).with_state(served.clone()));
    (dir, Endpoint::open(&Route::Local(socket)).unwrap(), served)
}

fn session() -> Subject {
    Subject::Session(SESSION.to_owned())
}

fn is_finished(update: &Update) -> bool {
    matches!(update, Update::Connection(Connection::Finished { .. }))
}

/// Long enough for a watch that would ask again to have done so.
const AGAIN: Duration = Duration::from_millis(600);

#[test]
fn a_session_whose_stream_closes_is_finished_and_not_asked_for_again() {
    for (answer, cut_short, last) in [(Answer::Whole, false, 6), (Answer::CutShort, true, 7)] {
        let (_dir, endpoint, served) = flotillad(vec![answer], u64::MAX);
        let mut watcher = Watcher::open(&endpoint, session());
        watcher.until("its end", |seen| seen.iter().any(is_finished));
        assert_eq!(watcher.seqs(), (5..=last).collect::<Vec<_>>());
        assert_eq!(watcher.seen.last(), Some(&Update::Connection(Connection::Finished { cut_short })));
        watcher.watch.older(5, 10, Duration::ZERO);
        watcher.until("an older page", |seen| seen.iter().any(|u| matches!(u, Update::Page(Ok(page)) if page.events.len() == 4)));
        thread::sleep(AGAIN);
        assert_eq!(*served.queries.lock().unwrap(), ["", "before=5"]);
    }
}

#[test]
fn a_session_whose_stream_is_lost_goes_on_from_its_last_event() {
    for mid_event in [false, true] {
        let (_dir, endpoint, served) = flotillad(vec![Answer::Lost { seq: 5, mid_event }, Answer::Whole], u64::MAX);
        let mut watcher = Watcher::open(&endpoint, session());
        watcher.until("its end", |seen| seen.iter().any(is_finished));
        assert_eq!(watcher.seqs(), [5, 6]);
        assert_eq!(*served.queries.lock().unwrap(), ["", "after=5"], "mid event: {mid_event}");
    }
}

// Many of flotillad's refusals that stand are a 5xx, and one that passes is a 404.
#[test]
fn a_sessions_refusal_is_asked_again_by_its_code_and_says_why() {
    for (status, code) in [(404, "no_conversation"), (503, "unavailable")] {
        let (_dir, endpoint, _) = flotillad(vec![Answer::Refused(status, code), Answer::Whole], u64::MAX);
        let mut watcher = Watcher::open(&endpoint, session());
        watcher.until("its end", |seen| seen.iter().any(is_finished));
        assert_eq!(watcher.seen[0], Update::Connection(Connection::Retrying { attempt: 1, why: SAID.into() }), "{code}");
    }
    let final_ones = [
        (404, "unknown_session"),
        (501, "not_served"),
        (500, "not_saved"),
        (500, "unreadable"),
        (500, "renumbered"),
        (401, "unauthorized"),
    ];
    for (status, code) in final_ones {
        // At first, and once some of it has been read.
        for read in [vec![], vec![Answer::Lost { seq: 5, mid_event: false }]] {
            let asked = read.len() + 1;
            let (_dir, endpoint, served) = flotillad([read, vec![Answer::Refused(status, code)]].concat(), u64::MAX);
            let mut watcher = Watcher::open(&endpoint, session());
            watcher.until("its refusal", |seen| seen.last() == Some(&Update::Connection(Connection::Failed(SAID.into()))));
            thread::sleep(AGAIN);
            assert_eq!(served.queries.lock().unwrap().len(), asked, "{code}");
        }
    }
}

#[test]
fn a_page_refused_as_renumbered_starts_the_session_over_from_a_snapshot() {
    let (_dir, endpoint, served) = flotillad(vec![Answer::Whole], 100);
    let mut watcher = Watcher::open(&endpoint, session());
    watcher.until("its end", |seen| seen.iter().any(is_finished));
    // As the first `seq` it had while it ran.
    watcher.watch.older(1000, 10, Duration::ZERO);
    watcher.until("its end again", |seen| seen.iter().filter(|u| is_finished(u)).count() == 2);
    assert!(watcher.seen.contains(&Update::Page(Err(SAID.into()))));
    assert!(watcher.hellos()[1].snapshot.is_some());
    thread::sleep(AGAIN);
    assert_eq!(*served.queries.lock().unwrap(), ["", "before=1000", ""]);
}

#[test]
fn an_ended_sessions_newest_page_and_tail_come_from_its_stream() {
    let (_dir, endpoint, served) = flotillad(vec![Answer::Whole], 100);
    let seqs = |page: &Page| page.events.iter().map(Event::seq).collect::<Vec<_>>();
    let page = endpoint.page(session(), None, 10).unwrap();
    assert_eq!((seqs(&page), page.earlier_items, page.oldest_seq), (vec![5, 6], 4, 5));
    let page = endpoint.page(session(), None, 60).unwrap();
    assert_eq!((seqs(&page), page.earlier_items), ((1..=6).collect(), 0), "more than a snapshot holds");
    let mut tail = Tail::open(&endpoint, session(), 10).unwrap();
    assert_eq!(tail.next(None).unwrap(), Step::Opened);
    assert_eq!(tail.next(None).unwrap(), Step::Finished { cut_short: false });
    assert!(tail.finished());
    assert!(!served.queries.lock().unwrap().iter().any(|query| query.starts_with("before=9")));
    let (_dir, endpoint, _) = flotillad(vec![Answer::Refused(500, "not_saved")], 100);
    assert_eq!(endpoint.page(session(), None, 10), Err(SAID.to_owned()));
}
