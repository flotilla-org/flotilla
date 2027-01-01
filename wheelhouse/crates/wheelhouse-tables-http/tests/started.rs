//! What the picker starts, against flotillad as its own tests run it: its
//! tables and verbs over its main socket, its providers fakes.
#![cfg(unix)]

use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use binnacle_described_http::Endpoint;
use flotilla_daemon_testkit::daemon::{MainSocket, TestDaemon};
use flotilla_daemon_testkit::front_door::invoke_verb;
use serde_json::{json, Map, Value as Json};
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

/// Wheelhouse as its host runs it, reading a daemon whose vessels take a
/// while to fail.
struct Desk {
    _daemon: TestDaemon,
    socket: std::path::PathBuf,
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
    async fn new() -> Desk {
        let daemon = TestDaemon::builder().environment("realise_delay_ms = 20000\nfailure_rate = 1.0").start().await;
        let dir = tempfile::Builder::new().prefix("wh-").tempdir_in("/tmp").unwrap();
        let socket = dir.path().join("flotilla.sock");
        let serving = daemon.serve_socket(&socket);
        let (provider, woken) = reading(&socket);
        let mut desk = Desk {
            _daemon: daemon,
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
            self.sidebar.complete_outcome(read.ticket.request, read.state.as_deref());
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
                HostEffect::CloseWorkspace { workspace, .. } => {
                    self.open.retain(|(id, _)| *id != workspace);
                    self.observe();
                }
                HostEffect::Materialize { request_id, .. } => {
                    let id = tab_workspace_id(8);
                    self.sidebar.complete(request_id, Ok(Some(id)));
                    self.open.push((id, TITLE.into()));
                    self.observe();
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

    /// Starts a task in the picker of `workspace`, which the daemon takes.
    async fn start(&mut self, workspace: WorkspaceId) {
        let choices = [("title", TITLE), ("placement", "dummy-crews"), ("harness=code", "dummy")];
        let start = ConvoyStart {
            project: "fleet".into(),
            workflow: "task".into(),
            brief: "Say hello".into(),
            choices: Choices::new(choices.map(|(key, value)| (key.to_owned(), vec![value.to_owned()]))),
            ..ConvoyStart::default()
        };
        let effects = self.sidebar.dispatch(Action::StartConvoy { workspace, start, stays: false }).unwrap();
        let [HostEffect::RunCommand { argv }] = &effects[..] else { panic!("expected the start: {effects:?}") };
        self.run(argv).await;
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

    /// The one open workspace's words where its terminal would be.
    fn words(&self) -> (String, String) {
        let [(workspace, _)] = self.open[..] else { panic!("one workspace: {:?}", self.open) };
        let wait = self.sidebar.slot_wait(workspace, "primary").unwrap();
        (wait.title().unwrap_or_default().to_owned(), wait.detail().unwrap_or_default())
    }
}

/// The provider that reads the daemon at `socket`, and what it is woken by.
fn reading(socket: &std::path::Path) -> (ServedProvider, Arc<Mutex<Receiver<()>>>) {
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

/// Its vessel can't be made: flotilla took the start, and it failed.
#[tokio::test(start_paused = true)]
async fn a_start_that_fails_as_its_vessel_is_made_reads_as_failed() {
    let mut desk = Desk::new().await;
    let workspace = desk.plus();
    desk.start(workspace).await;
    desk.until("the convoy", |desk| desk.sidebar.started_convoy_published(workspace)).await;
    let effects = desk.sidebar.dispatch(Action::AdoptStartedConvoy { workspace, stays: false }).unwrap();
    desk.apply(effects);
    assert_eq!(rows(&desk.sidebar), [(TITLE.to_owned(), None)]);
    desk.until("its end", |desk| rows(&desk.sidebar).iter().any(|(_, outcome)| outcome.is_some())).await;
    // Long enough for its record to retire.
    for _ in 0..50 {
        desk.until("a turn", |_| true).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert_eq!(desk.read, [Some("Failed".to_owned())], "its address still says how it ended");
    assert_eq!(rows(&desk.sidebar), [(TITLE.to_owned(), Some(Outcome::Failed))]);
    assert_eq!(desk.words().0, "This crew failed");
}
