//! What the picker starts, against flotillad as its own tests run it: its
//! tables and verbs over its main socket, its providers fakes.
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use binnacle_described_http::Endpoint;
use flotilla_daemon_testkit::daemon::{MainSocket, TestDaemon};
use flotilla_daemon_testkit::front_door::invoke_verb;
use serde_json::{json, Map, Value as Json};
use tokio::io::{copy_bidirectional, AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Notify;
use wheelhouse_core::lifecycle::{Home, Outcome};
use wheelhouse_core::picker::{Choices, ConvoyStart};
use wheelhouse_core::presentation::PlacementNode;
use wheelhouse_core::sidebar::{Action, HostEffect, Workspace};
use wheelhouse_core::{tab_workspace_id, Sidebar, WorkspaceId};
use wheelhouse_tables::{Subject, Ticket};
use wheelhouse_tables_http::ServedProvider;

const TEMPLATE: &str = include_str!("../../../data/sidebar/daily-driver.kdl");
const PROVIDER: &str = "fleet";
const TITLE: &str = "Hello there";

const BRIEF: &str = "Say hello";
/// Vessels that take a while to fail.
const FAILING: &str = "realise_delay_ms = 20000\nfailure_rate = 1.0";
/// Vessels that take a while to be ready.
const READY: &str = "realise_delay_ms = 20000";

/// Vessels that are still being made when the test is over.
const SLOW: &str = "realise_delay_ms = 2000000";
const AWAY: &str = "Can't reach the fleet. Still trying.";

/// Wheelhouse as its host runs it, reading a daemon.
struct Desk {
    daemon: TestDaemon,
    socket: PathBuf,
    provider: ServedProvider,
    woken: Arc<Mutex<Receiver<()>>>,
    sidebar: Sidebar,
    open: Vec<(WorkspaceId, String)>,
    now: u64,
    /// What each read of how a crew ended came to.
    read: Vec<Option<String>>,
    _serving: MainSocket,
    _dir: tempfile::TempDir,
}

impl Desk {
    async fn new(environment: &str) -> Desk {
        let daemon = TestDaemon::builder().environment(environment).start().await;
        let dir = tempfile::Builder::new().prefix("wh-").tempdir_in("/tmp").unwrap();
        let socket = dir.path().join("flotilla.sock");
        let serving = daemon.serve_socket(&socket);
        let (provider, woken) = reading(&socket);
        let mut desk = Desk {
            daemon,
            socket,
            provider,
            woken,
            sidebar: Sidebar::new(TEMPLATE).unwrap(),
            open: vec![],
            now: 1,
            read: vec![],
            _serving: serving,
            _dir: dir,
        };
        desk.until("the fleet", |desk| desk.provider.connected()).await;
        desk
    }

    /// Runs Wheelhouse and the daemon until `done` holds.
    async fn until(&mut self, what: &str, done: impl Fn(&Desk) -> bool) {
        for _ in 0..3_000 {
            self.turn();
            if done(self) {
                return;
            }
            // What is read comes in real time, which the daemon's clock waits for.
            let woken = self.woken.clone();
            let _ = tokio::task::spawn_blocking(move || woken.lock().unwrap().recv_timeout(Duration::from_millis(5))).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("waited in vain for {what}; shown {:#?}", rows(&self.sidebar));
    }

    /// What its host does each frame.
    fn turn(&mut self) {
        self.now += 1;
        let patches = self.provider.poll();
        self.sidebar.apply(self.now, PROVIDER, patches).unwrap();
        self.sidebar.set_provider_stale(PROVIDER, !self.provider.connected());
        for read in self.provider.states() {
            self.read.push(read.state.clone());
            match read.answered {
                true => self.sidebar.complete_outcome(read.ticket.request, read.state.as_deref(), read.message.as_deref()),
                false => self.sidebar.outcome_unasked(read.ticket.request),
            }
        }
        let effects = self.sidebar.follow_finished(self.now);
        self.apply(effects);
    }

    fn apply(&mut self, effects: Vec<HostEffect>) {
        for effect in effects {
            match effect {
                HostEffect::ReadOutcome { request_id, entity } => {
                    let subject = Subject { kind: entity.kind.clone(), address: entity.id.clone() };
                    self.provider.read_state(Ticket { window: 0, request: request_id }, &subject);
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    fn observe(&mut self) {
        let workspaces = self.open.iter().enumerate();
        let workspaces =
            workspaces.map(|(position, (id, name))| Workspace { id: *id, position, name: name.clone(), selected: position == 0 });
        self.sidebar.observe(workspaces.collect(), vec![]);
    }

    /// Presses + in the fleet's project.
    fn plus(&mut self) -> WorkspaceId {
        let id = tab_workspace_id(7);
        let home = Home { group: None, project: Some("project:fleet".into()) };
        self.sidebar.dispatch(Action::NewWorkspace { workspace: id, name: Some("New…".into()), home }).unwrap();
        self.open.push((id, "New…".into()));
        self.observe();
        id
    }

    /// Starts a task in the `+` workspace, which the daemon takes.
    async fn start(&mut self, workspace: WorkspaceId) {
        let choices = [("title", TITLE), ("placement", "dummy-crews"), ("harness=code", "dummy")];
        let start = ConvoyStart {
            project: "fleet".into(),
            workflow: "task".into(),
            brief: BRIEF.into(),
            choices: Choices::new(choices.map(|(key, value)| (key.to_owned(), vec![value.to_owned()]))),
            ..ConvoyStart::default()
        };
        let effects = self.sidebar.dispatch(Action::StartConvoy { workspace, start, stays: false }).unwrap();
        let [HostEffect::RunCommand { argv }] = &effects[..] else { panic!("expected the start: {effects:?}") };
        self.run(argv).await;
        self.sidebar.convoy_start_accepted(workspace);
    }

    /// Runs the daemon until the convoy's record has retired, by its log.
    async fn retired(&self) {
        for _ in 0..600 {
            let log = self.daemon.rows("convoy.log", "").await;
            if log.iter().any(|entry| entry.get("to").and_then(Json::as_str) == Some("Retired")) {
                return;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        panic!("its record never retired");
    }

    /// Wheelhouse closed and started again on what it saved.
    async fn restart(&mut self) {
        let mut sidebar = Sidebar::new(TEMPLATE).unwrap();
        for name in self.sidebar.record_names() {
            sidebar.import_record(&name, &self.sidebar.export_record(&name).unwrap()).unwrap();
        }
        self.sidebar = sidebar;
        (self.provider, self.woken) = reading(&self.socket);
        self.read.clear();
        self.sidebar.set_provider_stale(PROVIDER, true);
        self.observe();
        self.until("the fleet again", |desk| desk.provider.connected()).await;
    }

    /// What `workspace` says of its start.
    fn says(&self, workspace: WorkspaceId) -> (String, String) {
        let shown = self.sidebar.start_shown(workspace).expect("it shows its start");
        assert_eq!(shown.message, BRIEF);
        (shown.heading, shown.detail)
    }

    /// `flotilla convoy start`, as its command line sends it.
    async fn run(&self, argv: &[String]) {
        let mut params = Map::new();
        let mut subject = String::new();
        for (flag, value) in argv.iter().filter_map(|word| word.strip_prefix("--")?.split_once('=')) {
            match flag {
                "project" => subject = format!("project:{value}"),
                "instruction" => drop(params.insert("brief".into(), json!(value))),
                "fulfilment" => drop(params.insert("placement".into(), json!(value))),
                flag => drop(params.insert(flag.into(), json!(value))),
            }
        }
        let (status, answer) = invoke_verb(&self.socket, "convoy.start", &subject, Json::Object(params)).await;
        assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &json!("done")), "{answer}");
    }
}

/// What comes of the first read by address through a [`Gate`].
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    /// Its connection drops before it is answered.
    Dropped,
    /// What stands between says that flotilla isn't there.
    Refused,
}

/// A socket before the daemon's. The first read by address takes it down
/// where there is a fault to come, as [`Gate::close`] does, and every
/// connection with it, until it is mended.
struct Gate {
    path: PathBuf,
    down: Arc<AtomicBool>,
    cut: Arc<Notify>,
}

impl Gate {
    fn close(&self) {
        self.down.store(true, SeqCst);
        self.cut.notify_waiters();
    }

    fn before(socket: &Path, fault: Option<Fault>) -> Gate {
        let path = socket.with_file_name("gate.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let down = Arc::new(AtomicBool::new(false));
        let cut = Arc::new(Notify::new());
        let (gate, socket) = (Gate { path, down: down.clone(), cut: cut.clone() }, socket.to_owned());
        tokio::spawn(async move {
            let mut failed = fault.is_none();
            loop {
                let (mut from, _) = listener.accept().await.unwrap();
                let mut head = vec![0; 16 << 10];
                let read = from.read(&mut head).await.unwrap_or(0);
                if !failed && String::from_utf8_lossy(&head[..read]).contains("where=address") {
                    failed = true;
                    down.store(true, SeqCst);
                    cut.notify_waiters();
                }
                if down.load(SeqCst) {
                    if fault == Some(Fault::Refused) {
                        let _ = from.write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\n\r\n").await;
                    }
                    continue;
                }
                let (cut, mut to) = (cut.clone(), UnixStream::connect(&socket).await.unwrap());
                tokio::spawn(async move {
                    to.write_all(&head[..read]).await.unwrap();
                    tokio::select! {
                        _ = copy_bidirectional(&mut from, &mut to) => {}
                        _ = cut.notified() => {}
                    }
                });
            }
        });
        gate
    }
}

/// The provider that reads the daemon at `socket`, and what it is woken by.
fn reading(socket: &Path) -> (ServedProvider, Arc<Mutex<Receiver<()>>>) {
    let (wake, woken) = channel();
    let wake = Mutex::new(wake);
    let wake = Box::new(move || {
        let _ = wake.lock().unwrap().send(());
    });
    (ServedProvider::start(Endpoint::Unix(socket.to_owned()), wake).unwrap(), Arc::new(Mutex::new(woken)))
}

/// Every crew's row, with how it says its crew ended.
fn rows(sidebar: &Sidebar) -> Vec<(String, Option<Outcome>)> {
    fn walk(nodes: &[std::rc::Rc<PlacementNode>], out: &mut Vec<(String, Option<Outcome>)>) {
        for node in nodes {
            if node.entity.kind == "convoy" {
                out.push((node.label.clone(), node.outcome));
            }
            walk(&node.children, out);
        }
    }
    let mut out = vec![];
    sidebar.snapshot().surface.sections.iter().for_each(|section| walk(&section.nodes, &mut out));
    out
}

/// Its vessel can't be made: flotilla took the start, and it failed. Its
/// workspace says so, and why, for as long as the person leaves it.
#[tokio::test(start_paused = true)]
async fn a_start_that_fails_as_its_vessel_is_made_reads_as_failed() {
    let mut desk = Desk::new(FAILING).await;
    let workspace = desk.plus();
    desk.start(workspace).await;
    assert_eq!(rows(&desk.sidebar), [(TITLE.to_owned(), None)], "it is the convoy's before its fleet lists it");
    desk.until("its sandbox", |desk| desk.says(workspace).1.starts_with("Making its sandbox ready on ")).await;
    desk.until("its end", |desk| desk.says(workspace).0 != "Starting" && !desk.read.is_empty()).await;
    desk.turn();

    let failed = [(TITLE.to_owned(), Some(Outcome::Failed))];
    assert_eq!(desk.read, [Some("Failed".to_owned())], "its address still says how it ended");
    let (heading, why) = desk.says(workspace);
    assert_eq!((heading.as_str(), rows(&desk.sidebar)), ("This failed", failed.to_vec()));
    assert!(!why.is_empty() && !why.contains("gives no reason"), "{why}");

    // The inbox's row: what failed, then why.
    let inbox = desk.daemon.rows("inbox", "").await;
    let titles: Vec<&str> = inbox.iter().filter_map(|row| row.get("title")?.as_str()).collect();
    let why_there = titles.iter().find_map(|title| title.strip_prefix("Hello there failed: ")).unwrap_or_else(|| panic!("{titles:?}"));
    assert!(why_there.starts_with("dummy environment "), "{why_there}");

    desk.retired().await;
    desk.until("a turn", |_| true).await;
    assert_eq!((desk.says(workspace).1, rows(&desk.sidebar)), (why.clone(), failed.to_vec()), "once retired");
    desk.restart().await;
    desk.until("how it ended, read again", |desk| !desk.read.is_empty()).await;
    assert_eq!(desk.read, [Some("Failed".to_owned())]);
    assert_eq!((desk.says(workspace).1, rows(&desk.sidebar)), (why, failed.to_vec()), "once restarted");
}

/// Wheelhouse wasn't reading as it failed, nor until its record had retired.
#[tokio::test(start_paused = true)]
async fn a_start_that_fails_unwatched_reads_as_failed() {
    let mut desk = Desk::new(FAILING).await;
    let workspace = desk.plus();
    desk.start(workspace).await;
    desk.retired().await;
    desk.restart().await;
    desk.until("how it ended", |desk| rows(&desk.sidebar) == [(TITLE.to_owned(), Some(Outcome::Failed))]).await;
    let (heading, why) = desk.says(workspace);
    assert_eq!(heading, "This failed");
    assert!(!why.contains("gives no reason"), "{why}");
}

/// The connection goes while flotilla is asked how a start went. That is no
/// answer: it isn't over until flotilla, asked again once it is back, says so.
#[tokio::test(start_paused = true)]
async fn a_start_that_couldnt_be_asked_about_isnt_over() {
    for fault in [Fault::Dropped, Fault::Refused] {
        let mut desk = Desk::new(FAILING).await;
        let gate = Gate::before(&desk.socket, Some(fault));
        (desk.provider, desk.woken) = reading(&gate.path);
        desk.until("the fleet through the gate", |desk| desk.provider.connected()).await;
        let workspace = desk.plus();
        desk.start(workspace).await;
        desk.until("the read that fails", |_| gate.down.load(SeqCst)).await;
        desk.until("the fleet to go", |desk| !desk.provider.connected()).await;
        for _ in 0..100 {
            desk.until("a turn", |_| true).await;
            tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(3))).await.unwrap();
            assert_eq!(desk.says(workspace), ("Starting".to_owned(), AWAY.to_owned()));
            assert!(desk.sidebar.dispatch(Action::RetryStart { workspace }).is_err(), "it may yet be running");
        }
        gate.down.store(false, SeqCst);
        desk.until("how it went", |desk| desk.says(workspace).0 == "This failed").await;
        assert_eq!(rows(&desk.sidebar), [(TITLE.to_owned(), Some(Outcome::Failed))]);
    }
}

/// The connection goes while its sandbox is made: its workspace says so, and
/// what is happening once flotilla can be reached again.
#[tokio::test(start_paused = true)]
async fn a_start_says_its_fleet_is_out_of_reach_until_it_is_back() {
    let mut desk = Desk::new(SLOW).await;
    let gate = Gate::before(&desk.socket, None);
    (desk.provider, desk.woken) = reading(&gate.path);
    desk.until("the fleet through the gate", |desk| desk.provider.connected()).await;
    let workspace = desk.plus();
    desk.start(workspace).await;
    desk.until("its sandbox", |desk| desk.says(workspace).1.starts_with("Making its sandbox ready on ")).await;
    let before = desk.says(workspace);

    gate.close();
    desk.until("the fleet to go", |desk| !desk.provider.connected()).await;
    assert_eq!(desk.says(workspace), ("Starting".to_owned(), AWAY.to_owned()));
    gate.down.store(false, SeqCst);
    desk.until("the fleet again", |desk| desk.provider.connected()).await;
    assert_eq!(desk.says(workspace), before);
}

/// From + to an agent at work, in one workspace.
#[tokio::test(start_paused = true)]
async fn a_start_becomes_ready_in_its_workspace() {
    let mut desk = Desk::new(READY).await;
    let workspace = desk.plus();
    desk.start(workspace).await;
    let convoy = desk.sidebar.workspace_subject(workspace);
    desk.until("its sandbox", |desk| desk.says(workspace).1.starts_with("Making its sandbox ready on ")).await;
    desk.until("its agent", |desk| !desk.sidebar.has_start(workspace)).await;
    assert_eq!(desk.sidebar.workspace_subject(workspace), convoy);
    assert_eq!(rows(&desk.sidebar), [(TITLE.to_owned(), None)]);
    let saved = desk.sidebar.export_record(&format!("workspace/{workspace}")).unwrap();
    assert!(!saved.contains(BRIEF), "the message goes once its agent is up: {saved}");
}
