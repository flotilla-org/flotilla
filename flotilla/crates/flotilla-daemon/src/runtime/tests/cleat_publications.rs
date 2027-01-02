//! Cleat daemons are published through a real Tender daemon (#4401).
//!
//! Tender is a real subprocess and these watch its real sockets and files, work the runtime cannot
//! see, so the tests run in real time and their bounds are real seconds.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use flotilla_protocol::LifecycleReading;
use flotilla_resources::{
    lifecycle_reads::RecordChange,
    terminal_records::{TerminalLaunchFacts, TerminalProgram, TerminalRecord},
    ConditionValue,
};
use flotilla_schema::KindCode;
use flotilla_test_support::TestSocketDir;
use tender::daemon::{Daemon, Paths};
use tender_types::{paths::binding_path, Availability, Fingerprint, PublicationId, Scope};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::{broadcast, mpsc, watch, Notify},
    task::JoinHandle,
};

use super::front_door_publication::{designate, designated};
use crate::fleet_members::FleetMembers;
use crate::runtime::{
    cleat_publications::{carried, follow, CarriedDaemon, CleatPublisher, CleatSockets, Endpoint},
    health::RuntimeHealth,
    tender_link::{TenderControl, TENDER_CONDITION_TYPE},
};

const VESSEL: &str = "convoy-7-work#3";
const HOST: &str = "kiwi";
const HOST_DIRECT: &str = "host-direct";

/// A Tender instance of its own, on a runtime directory the test owns.
pub(super) struct TestTender {
    pub paths: Paths,
    daemon: Option<Daemon>,
}

impl TestTender {
    pub async fn start(root: &Path) -> Self {
        let paths = Paths { config: root.join("config"), state: root.join("state"), runtime: root.join("run") };
        let daemon = Daemon::start(paths.clone()).await.expect("tender starts");
        Self { paths, daemon: Some(daemon) }
    }

    /// Stop it and start Tender again on the same paths, under a new epoch.
    pub async fn restart(&mut self) {
        self.stop().await;
        self.daemon = Some(Daemon::start(self.paths.clone()).await.expect("tender starts again"));
    }

    pub async fn stop(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            daemon.shutdown().await;
        }
    }

    /// This instance's publication `id`, as its control API lists it, and the listing's epoch.
    pub async fn listed(&self, id: &PublicationId) -> (String, Option<tender_types::api::PublicationEntry>) {
        let listing = self.listing().await;
        (listing.epoch, listing.publications.into_iter().find(|entry| &entry.publication.id == id))
    }

    /// Every publication this instance lists.
    pub async fn publications(&self) -> Vec<tender_types::api::PublicationEntry> {
        self.listing().await.publications
    }

    async fn listing(&self) -> tender_types::api::PublicationList {
        self.get(tender_types::api::PUBLICATIONS).await
    }

    /// This instance's own scope, `tender/<fingerprint>`.
    pub async fn scope(&self) -> Scope {
        let instance: tender_types::api::Instance = self.get(tender_types::api::IDENTITY).await;
        Scope::instance(&instance.fingerprint)
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> T {
        let http = flotilla_provider_runtime::ReqwestHttpClient::local(&tender_types::paths::control_socket(&self.paths.runtime))
            .expect("control client");
        let request = reqwest::Request::new(reqwest::Method::GET, format!("http://tender{path}").parse().expect("url"));
        let response = flotilla_provider_runtime::HttpClient::execute(&http, request, &flotilla_provider_runtime::ChannelLabel::Default)
            .await
            .expect("tender answers");
        serde_json::from_slice(response.body()).expect("a control API answer")
    }
}

/// The members of a fleet whose one home is `tender`'s instance, so what is published to them is
/// bound there.
pub(super) async fn members_of(dir: &TestSocketDir, tender: &TestTender) -> FleetMembers {
    let daemon = designated(dir).await;
    designate(&daemon, vec![tender.scope().await.owner().expect("an instance").0]).await;
    FleetMembers::new(daemon)
}

/// A stand-in Cleat daemon: it greets each connection with its name, which is all the test asks
/// of the socket a Binding reaches.
pub(super) fn cleat_daemon(socket: &Path, greeting: &'static [u8]) -> JoinHandle<()> {
    std::fs::create_dir_all(socket.parent().expect("socket directory")).expect("cleat runtime");
    let listener = UnixListener::bind(socket).expect("cleat socket");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let _ = stream.write_all(greeting).await;
        }
    })
}

/// The socket Cleat daemon `default` is published at under `root`, linked to `generation` as Cleat
/// links it: a new link renamed over the last.
pub(super) fn default_socket(root: &Path, generation: &str) -> PathBuf {
    let next = root.join(".alias-next");
    std::os::unix::fs::symlink(generation, &next).expect("link");
    std::fs::rename(&next, root.join("default")).expect("publish the link");
    root.join("default").join("socket")
}

/// What connecting to `socket` reads before it closes; none when it cannot connect.
pub(super) async fn greeting(socket: &Path) -> Option<Vec<u8>> {
    let mut stream = UnixStream::connect(socket).await.ok()?;
    let mut read = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut read)).await;
    Some(read)
}

/// Waits until connecting to `socket` reads `expected`, trying again whenever anything changes in
/// Tender's runtime directory, where it keeps its Bindings; ten seconds bound the wait.
pub(super) async fn greets(runtime: &Path, socket: &Path, expected: &[u8]) {
    let (changed, mut changes) = mpsc::unbounded_channel();
    let mut watcher = rigging_watch::Watcher::new(move |_| {
        let _ = changed.send(());
    })
    .expect("watcher");
    watcher.watch_below(runtime).expect("watch Tender's runtime directory");
    let mut last = None;
    let reached = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            // A Mac tells of a socket being bound only in a directory watched itself. Where it is not
            // there yet, the runtime directory tells of it being made.
            drop(watcher.watch(&tender_types::paths::bindings_dir(runtime)));
            last = greeting(socket).await;
            if last.as_deref() == Some(expected) {
                return;
            }
            changes.recv().await;
        }
    })
    .await;
    assert!(reached.is_ok(), "{} read {last:?}, not {:?}", socket.display(), String::from_utf8_lossy(expected));
}

/// A running launch of vessel `VESSEL`, held by cleat daemon generation `daemon` under `root`.
pub(super) fn launch(number: u64, environment: &str, root: &Path, daemon: &str) -> TerminalRecord {
    TerminalRecord {
        name: format!("terminal-work-coder#{number}"),
        home: HOST.into(),
        environment: environment.into(),
        environment_home: HOST.into(),
        vessel: Some(VESSEL.into()),
        role: "coder".into(),
        pool: "cleat".into(),
        cwd: "/workspace".into(),
        program: TerminalProgram::Tool { command: "bash".into() },
        requested_at: flotilla_resources::clock::now(),
        since: flotilla_resources::clock::now(),
        reading: LifecycleReading::Ready { identity: format!("terminal-work-coder-{number}") },
        waiting: None,
        facts: Some(TerminalLaunchFacts { endpoint: Some((root.display().to_string(), daemon.into())), ..Default::default() }),
        agent_session: None,
    }
}

/// Host-direct daemons are their own sockets; any other is the socket its vessel's exposure
/// keeps on this machine, here a path the test chose.
struct Sockets {
    exposed: PathBuf,
}

#[async_trait]
impl CleatSockets for Sockets {
    async fn socket(&self, daemon: &CarriedDaemon) -> Result<PathBuf, String> {
        Ok(if daemon.environment == HOST_DIRECT { cleat_socket(daemon) } else { self.exposed.clone() })
    }
}

fn cleat_socket(daemon: &CarriedDaemon) -> PathBuf {
    match &daemon.endpoint {
        Endpoint::Cleat(endpoint) => endpoint.socket(),
        Endpoint::Fearnought => unreachable!("only Cleat daemons here"),
    }
}

pub(super) fn publication() -> PublicationId {
    PublicationId::new(format!("vessel/{VESSEL}"), "cleat/default")
}

/// A launch of a session in no vessel, held like [`launch`].
fn standalone(number: u64, root: &Path, daemon: &str) -> TerminalRecord {
    TerminalRecord { vessel: None, ..launch(number, HOST_DIRECT, root, daemon) }
}

fn tender_condition(health: &RuntimeHealth) -> Option<flotilla_resources::HostCondition> {
    health.failures.lock().unwrap().get(TENDER_CONDITION_TYPE).cloned()
}

// A host-direct vessel's daemon is published at `vessel/<Vessel name>`, `cleat/<daemon>`, and the
// Binding path any client computes from that identity reaches the daemon. Its vessel ending here
// withdraws it, and a Tender restart, which withdraws every API publication, is answered by
// publishing again under the new epoch.
#[tokio::test]
async fn a_vessels_cleat_daemon_is_published_until_its_vessel_ends_here() {
    let dir = TestSocketDir::new();
    let mut tender = TestTender::start(&dir.path().join("t")).await;
    let root = dir.path().join("cleat");
    let _daemon = cleat_daemon(&root.join("default@1").join("socket"), b"cleat default@1");
    let socket = default_socket(&root, "default@1");
    let health = RuntimeHealth::default();
    let publisher = CleatPublisher::new(Ok(tender.paths.runtime.clone()), HOST, members_of(&dir, &tender).await, health.clone());
    let sockets = Sockets { exposed: dir.path().join("unused") };
    let id = publication();
    let binding = binding_path(&tender.paths.runtime, &id);

    let running = carried([launch(1, HOST_DIRECT, &root, "default@1")], HOST);
    let scope = tender.scope().await;
    assert_eq!(running.iter().map(|daemon| daemon.id(&scope)).collect::<Vec<_>>(), [publication()]);
    publisher.pass(&running, None, &sockets).await;
    let (epoch, entry) = tender.listed(&id).await;
    let entry = entry.expect("published");
    assert_eq!(entry.publication.label.0, "cleat");
    assert_eq!(entry.endpoint.as_deref(), Some(socket.as_path()));
    greets(&tender.paths.runtime, &binding, b"cleat default@1").await;
    assert!(tender_condition(&health).is_none(), "a reachable Tender raises no condition");

    tender.restart().await;
    let (restarted, entry) = tender.listed(&id).await;
    assert_ne!(restarted, epoch, "a restart is a new epoch");
    assert!(entry.is_none_or(|entry| entry.publication.availability == Availability::Withdrawn), "a restart withdraws it");
    publisher.pass(&running, None, &sockets).await;
    let (_, entry) = tender.listed(&id).await;
    assert_eq!(entry.expect("published again").publication.availability, Availability::Available);
    greets(&tender.paths.runtime, &binding, b"cleat default@1").await;

    // A launch here that does not read (#5339) may be the one it carries: it stays.
    let unread = flotilla_provisioning_testkit::unreadable::unreadable(KindCode::new("zz"), "terminal-work-coder#1", HOST, &[]);
    publisher.pass(&[], Some(&unread), &sockets).await;
    greets(&tender.paths.runtime, &binding, b"cleat default@1").await;

    publisher.pass(&[], None, &sockets).await;
    let (_, entry) = tender.listed(&id).await;
    assert!(entry.as_ref().is_none_or(|entry| entry.publication.availability == Availability::Withdrawn), "{entry:?}");
    greets(&tender.paths.runtime, &binding, b"").await;
    tender.stop().await;
}

// Behaviour (#4811): a session launched in one generation stays reachable at its publication's
// Binding once a Cleat update moves it to the next. Nothing is published again: the publication is
// the daemon's name, not the generation. A flotillad that starts after the move publishes the same.
#[tokio::test]
async fn a_session_stays_reachable_when_cleat_moves_it_to_a_new_generation() {
    let dir = TestSocketDir::new();
    let mut tender = TestTender::start(&dir.path().join("t")).await;
    let root = dir.path().join("cleat");
    let _first = cleat_daemon(&root.join("default@1").join("socket"), b"first");
    let _second = cleat_daemon(&root.join("default@2").join("socket"), b"second");
    let socket = default_socket(&root, "default@1");
    let members = members_of(&dir, &tender).await;
    let publisher = CleatPublisher::new(Ok(tender.paths.runtime.clone()), HOST, members.clone(), RuntimeHealth::default());
    let sockets = Sockets { exposed: dir.path().join("unused") };
    let binding = binding_path(&tender.paths.runtime, &publication());
    let running = carried([launch(1, HOST_DIRECT, &root, "default@1")], HOST);
    publisher.pass(&running, None, &sockets).await;
    greets(&tender.paths.runtime, &binding, b"first").await;

    default_socket(&root, "default@2");
    assert_eq!(greeting(&binding).await.as_deref(), Some(b"second".as_slice()), "with no pass since the move");

    tender.restart().await;
    let restarted = CleatPublisher::new(Ok(tender.paths.runtime.clone()), HOST, members, RuntimeHealth::default());
    restarted.pass(&running, None, &sockets).await;
    let (_, entry) = tender.listed(&publication()).await;
    assert_eq!(entry.expect("published").endpoint, Some(socket));
    greets(&tender.paths.runtime, &binding, b"second").await;
    tender.stop().await;
}

// A vessel in another environment is published from the socket its exposure keeps, by its newest
// launch's environment.
#[tokio::test]
async fn the_newest_launchs_environment_names_the_socket() {
    let dir = TestSocketDir::new();
    let mut tender = TestTender::start(&dir.path().join("t")).await;
    let root = dir.path().join("cleat");
    let exposed = dir.path().join("exposed.sock");
    let _exposure = cleat_daemon(&exposed, b"exposed");
    let publisher = CleatPublisher::new(Ok(tender.paths.runtime.clone()), HOST, members_of(&dir, &tender).await, RuntimeHealth::default());
    let sockets = Sockets { exposed: exposed.clone() };
    let binding = binding_path(&tender.paths.runtime, &publication());
    let launches = [launch(3, "vessel-env", &root, "default"), launch(2, HOST_DIRECT, &root, "default")];
    publisher.pass(&carried(launches, HOST), None, &sockets).await;
    let (_, entry) = tender.listed(&publication()).await;
    assert_eq!(entry.expect("published").endpoint, Some(exposed));
    greets(&tender.paths.runtime, &binding, b"exposed").await;
    tender.stop().await;
}

// With no Tender instance reachable nothing is published and the host's diagnostics say why;
// the vessel is untouched. Once one answers, the condition clears and the daemon is published.
#[tokio::test]
async fn without_tender_the_host_says_why_and_publishes_once_it_answers() {
    let dir = TestSocketDir::new();
    let root = dir.path().join("cleat");
    let _daemon = cleat_daemon(&root.join("default@1").join("socket"), b"cleat");
    default_socket(&root, "default@1");
    let health = RuntimeHealth::default();
    let runtime = dir.path().join("t").join("run");
    let daemon = designated(&dir).await;
    let members = FleetMembers::new(Arc::clone(&daemon));
    let publisher = CleatPublisher::new(Ok(runtime.clone()), HOST, members.clone(), health.clone());
    let sockets = Sockets { exposed: dir.path().join("unused") };
    let running = carried([launch(1, HOST_DIRECT, &root, "default@1")], HOST);

    publisher.pass(&running, None, &sockets).await;
    let condition = tender_condition(&health).expect("an unreachable Tender is a condition");
    assert_eq!(condition.value, ConditionValue::False);
    assert!(!condition.blocks_readiness && !condition.blocks_forge_observation, "it is diagnostic: {condition:?}");
    assert!(condition.message.starts_with("no Tender instance reachable"), "{}", condition.message);

    let no_directory = CleatPublisher::new(Err("XDG_RUNTIME_DIR is not this user's".into()), HOST, members, health.clone());
    no_directory.pass(&running, None, &sockets).await;
    assert!(tender_condition(&health).expect("still a condition").message.contains("XDG_RUNTIME_DIR"));

    let mut tender = TestTender::start(&dir.path().join("t")).await;
    designate(&daemon, vec![tender.scope().await.owner().expect("an instance").0]).await;
    publisher.pass(&running, None, &sockets).await;
    assert!(tender_condition(&health).is_none(), "an answering Tender clears it");
    greets(&runtime, &binding_path(&runtime, &publication()), b"cleat").await;
    tender.stop().await;
}

// Nothing but events drives the publisher: a launch here changing publishes its daemon, a Tender
// that starts afresh has it published again, and the launch ending withdraws it.
#[tokio::test]
async fn launch_changes_and_a_restarted_tender_drive_the_publications() {
    let dir = TestSocketDir::new();
    let mut tender = TestTender::start(&dir.path().join("t")).await;
    let root = dir.path().join("cleat");
    let _daemon = cleat_daemon(&root.join("default@1").join("socket"), b"cleat");
    default_socket(&root, "default@1");
    let publisher = CleatPublisher::new(Ok(tender.paths.runtime.clone()), HOST, members_of(&dir, &tender).await, RuntimeHealth::default());
    let sockets = Sockets { exposed: dir.path().join("unused") };
    let launches = Arc::new(Mutex::new(Vec::new()));
    let (changed, changes) = broadcast::channel(16);
    let (_feeders_changed, feeder_changes) = broadcast::channel(16);
    let (_registered, registrations) = watch::channel(());
    let read = Arc::clone(&launches);
    let following = async move {
        let launches = move || Ok((carried(read.lock().unwrap().clone(), HOST), None));
        follow(&publisher, HOST, launches, changes, feeder_changes, registrations, &sockets).await;
    };
    let binding = binding_path(&tender.paths.runtime, &publication());
    let change = |home: &str| RecordChange::Changed { name: "terminal-work-coder#1".into(), home: home.into() };
    let script = async {
        *launches.lock().unwrap() = vec![launch(1, HOST_DIRECT, &root, "default@1")];
        changed.send(change("elsewhere")).expect("followed");
        changed.send(change(HOST)).expect("followed");
        greets(&tender.paths.runtime, &binding, b"cleat").await;

        tender.restart().await;
        greets(&tender.paths.runtime, &binding, b"cleat").await;
        let (_, entry) = tender.listed(&publication()).await;
        assert_eq!(entry.expect("published again").publication.availability, Availability::Available);

        launches.lock().unwrap().clear();
        changed.send(change(HOST)).expect("followed");
        greets(&tender.paths.runtime, &binding, b"").await;
        tender.stop().await;
    };
    tokio::select! {
        () = following => panic!("the publisher stopped following"),
        () = script => {}
    }
}

// The daemon of this host's sessions in no vessel is published under this instance's own scope,
// named for the host, beside a vessel's publication of the same daemon; the sessions ending
// withdraws it.
#[tokio::test]
async fn sessions_in_no_vessel_are_published_under_the_hosts_own_scope() {
    let dir = TestSocketDir::new();
    let mut tender = TestTender::start(&dir.path().join("t")).await;
    let root = dir.path().join("cleat");
    let _daemon = cleat_daemon(&root.join("default@1").join("socket"), b"host cleat");
    default_socket(&root, "default@1");
    let publisher = CleatPublisher::new(Ok(tender.paths.runtime.clone()), HOST, members_of(&dir, &tender).await, RuntimeHealth::default());
    let sockets = Sockets { exposed: dir.path().join("unused") };
    let own = PublicationId { scope: tender.scope().await, name: format!("cleat/{HOST}/default") };

    publisher.pass(&carried([standalone(1, &root, "default@1"), launch(2, HOST_DIRECT, &root, "default@1")], HOST), None, &sockets).await;
    greets(&tender.paths.runtime, &binding_path(&tender.paths.runtime, &own), b"host cleat").await;
    greets(&tender.paths.runtime, &binding_path(&tender.paths.runtime, &publication()), b"host cleat").await;

    publisher.pass(&carried([launch(2, HOST_DIRECT, &root, "default@1")], HOST), None, &sockets).await;
    let (_, entry) = tender.listed(&own).await;
    assert!(entry.as_ref().is_none_or(|entry| entry.publication.availability == Availability::Withdrawn), "{entry:?}");
    let (_, entry) = tender.listed(&publication()).await;
    assert_eq!(entry.expect("the vessel's stays").publication.availability, Availability::Available);
    tender.stop().await;
}

/// A provisioned environment's socket, found only once its handle is registered.
struct Registering {
    registered: AtomicBool,
    asked: Notify,
}

#[async_trait]
impl CleatSockets for Registering {
    async fn socket(&self, daemon: &CarriedDaemon) -> Result<PathBuf, String> {
        self.asked.notify_one();
        if self.registered.load(Ordering::SeqCst) {
            Ok(cleat_socket(daemon))
        } else {
            Err("environment handle not registered yet".into())
        }
    }
}

// After a restart the first pass can come before a vessel's environment handle is registered
// again, and finds no socket for it; the registration wakes a pass that publishes it.
#[tokio::test]
async fn an_environment_registered_after_the_first_pass_has_its_vessel_published() {
    let dir = TestSocketDir::new();
    let mut tender = TestTender::start(&dir.path().join("t")).await;
    let root = dir.path().join("cleat");
    let _daemon = cleat_daemon(&root.join("default@1").join("socket"), b"cleat");
    default_socket(&root, "default@1");
    let publisher = CleatPublisher::new(Ok(tender.paths.runtime.clone()), HOST, members_of(&dir, &tender).await, RuntimeHealth::default());
    let sockets = Registering { registered: AtomicBool::new(false), asked: Notify::new() };
    let launches = vec![launch(1, "vessel-env", &root, "default@1")];
    let (_changed, changes) = broadcast::channel(16);
    let (_feeders_changed, feeder_changes) = broadcast::channel(16);
    let (registered, registrations) = watch::channel(());
    let following =
        follow(&publisher, HOST, move || Ok((carried(launches.clone(), HOST), None)), changes, feeder_changes, registrations, &sockets);
    let script = async {
        sockets.asked.notified().await;
        let (_, entry) = tender.listed(&publication()).await;
        assert!(entry.is_none(), "nothing is published without a socket: {entry:?}");

        sockets.registered.store(true, Ordering::SeqCst);
        registered.send_replace(());
        greets(&tender.paths.runtime, &binding_path(&tender.paths.runtime, &publication()), b"cleat").await;
        tender.stop().await;
    };
    tokio::select! {
        () = following => panic!("the publisher stopped following"),
        () = script => {}
    }
}

/// Stands in for a Tender older than changing an audience in place (#5546), and so than naming what
/// a publication needs (#5692), at a runtime directory
/// of its own: it carries the control API of `newer` without that call and without the audience
/// each publication asked for.
pub(super) fn older_tender(newer: &TestTender, runtime: &Path) -> JoinHandle<()> {
    use axum::{extract::State, routing, Json, Router};
    use tender_types::api::{self, Instance, PublicationList, PublishEndpoint};
    let control = || Arc::new(TenderControl::open(&newer.paths.runtime).expect("control"));
    type Newer = State<Arc<TenderControl>>;
    let router = Router::new()
        .route(api::IDENTITY, routing::get(async |State(newer): Newer| Json::<Instance>(newer.identity().await.expect("identity"))))
        .route(
            api::PUBLICATIONS,
            routing::get(async |State(newer): Newer| {
                let mut listing = newer.publications().await.expect("listing");
                listing.publications.iter_mut().for_each(|entry| {
                    entry.requested_audience = None;
                    entry.needs_caller = false;
                });
                Json::<PublicationList>(listing)
            }),
        )
        .route(
            api::PUBLISH,
            routing::post(async |State(newer): Newer, Json(request): Json<PublishEndpoint>| {
                Json(newer.publish(&request).await.expect("published"))
            }),
        )
        .route(
            api::WITHDRAW,
            routing::post(async |State(newer): Newer, Json(id): Json<PublicationId>| {
                newer.withdraw(&id).await.expect("withdrawn");
                Json(())
            }),
        )
        .with_state(control());
    let socket = tender_types::paths::control_socket(runtime);
    std::fs::create_dir_all(socket.parent().expect("runtime directory")).expect("runtime directory");
    let listener = UnixListener::bind(socket).expect("control socket");
    tokio::spawn(async move { axum::serve(listener, router).await.expect("served") })
}

// Behaviour (#5546): what is published follows the fleet's members, and is withdrawn while they are
// nobody. Tender changes the audience of a live publication in place, at its generation, and says
// what was asked for, so a flotillad that starts again leaves it. An older Tender has it published
// again instead, at a new generation: at each change, and once for a flotillad that starts again,
// which cannot tell whom it was for, but not at any other pass.
#[tokio::test]
async fn publications_follow_the_fleets_members_under_a_tender_of_either_age() {
    for in_place in [true, false] {
        let dir = TestSocketDir::new();
        let mut tender = TestTender::start(&dir.path().join("t")).await;
        let runtime = if in_place { tender.paths.runtime.clone() } else { dir.path().join("old") };
        let _older = (!in_place).then(|| older_tender(&tender, &runtime));
        let root = dir.path().join("cleat");
        let _daemon = cleat_daemon(&root.join("default@1").join("socket"), b"cleat");
        default_socket(&root, "default@1");
        let daemon = designated(&dir).await;
        let members = FleetMembers::new(Arc::clone(&daemon));
        let start = || CleatPublisher::new(Ok(runtime.clone()), HOST, members.clone(), RuntimeHealth::default());
        let sockets = Sockets { exposed: dir.path().join("unused") };
        let running = carried([launch(1, HOST_DIRECT, &root, "default@1")], HOST);
        let own = tender.scope().await.owner().expect("an instance").0;
        let live = async || {
            let (_, entry) = tender.listed(&publication()).await;
            entry.filter(|entry| entry.publication.availability == Availability::Available)
        };
        let asked = |homes: &[&str]| Some(homes.iter().map(|home| Fingerprint((*home).to_owned())).collect::<BTreeSet<_>>());
        let another = "a".repeat(64);

        designate(&daemon, Vec::new()).await;
        let publisher = start();
        publisher.pass(&running, None, &sockets).await;
        assert!(live().await.is_none(), "published while the fleet lists nobody");

        designate(&daemon, vec![own.clone()]).await;
        publisher.pass(&running, None, &sockets).await;
        let first = live().await.expect("published");
        assert_eq!(first.requested_audience, asked(&[&own]));
        publisher.pass(&running, None, &sockets).await;
        assert_eq!(live().await, Some(first.clone()), "a pass with nothing changed");

        // The launch here is not read, nor could its socket be: the publication follows all the same.
        designate(&daemon, vec![own.clone(), another.clone()]).await;
        publisher.pass(&[], Some(&"a launch does not read"), &sockets).await;
        let second = live().await.expect("still published");
        assert_eq!((&second.requested_audience, &second.endpoint), (&asked(&[&own, &another]), &first.endpoint));
        assert_eq!(second.publication.generation == first.publication.generation, in_place);

        let publisher = start();
        publisher.pass(&running, None, &sockets).await;
        let third = live().await.expect("still published");
        assert_eq!(third.requested_audience, second.requested_audience);
        assert_eq!(third.publication.generation == second.publication.generation, in_place);
        publisher.pass(&running, None, &sockets).await;
        assert_eq!(live().await, Some(third), "a pass with nothing changed");

        designate(&daemon, Vec::new()).await;
        publisher.pass(&running, None, &sockets).await;
        assert!(live().await.is_none(), "published while the fleet lists nobody");
        tender.stop().await;
    }
}

// Behaviour (#5546): a publication an earlier build made for the whole Trusted Group is taken to the
// fleet's members in place, its open streams with it.
#[tokio::test]
async fn a_publication_to_the_whole_trusted_group_is_narrowed_in_place() {
    let dir = TestSocketDir::new();
    let mut tender = TestTender::start(&dir.path().join("t")).await;
    let root = dir.path().join("cleat");
    let _daemon = cleat_daemon(&root.join("default@1").join("socket"), b"cleat");
    let socket = default_socket(&root, "default@1");
    let request = tender_types::api::PublishEndpoint {
        id: publication(),
        label: tender_types::Label("cleat".into()),
        display: String::new(),
        endpoint: socket,
        audience: None,
        needs_caller: false,
    };
    let earlier = TenderControl::open(&tender.paths.runtime).expect("control").publish(&request).await.expect("published");
    let daemon = designated(&dir).await;
    let publisher =
        CleatPublisher::new(Ok(tender.paths.runtime.clone()), HOST, FleetMembers::new(Arc::clone(&daemon)), RuntimeHealth::default());
    let sockets = Sockets { exposed: dir.path().join("unused") };
    publisher.pass(&carried([launch(1, HOST_DIRECT, &root, "default@1")], HOST), None, &sockets).await;
    let (_, entry) = tender.listed(&publication()).await;
    let entry = entry.expect("published").publication;
    assert_eq!((entry.generation, entry.availability), (earlier.generation, Availability::Available));
    assert!(entry.audience.is_empty(), "the one home listed is not this instance: {entry:?}");
    tender.stop().await;
}

/// Never answers, as a vessel's machine that is gone.
struct Unanswering {
    asked: Notify,
}

#[async_trait]
impl CleatSockets for Unanswering {
    async fn socket(&self, _: &CarriedDaemon) -> Result<PathBuf, String> {
        self.asked.notify_one();
        std::future::pending().await
    }
}

// Behaviour (#5546): someone taken out of the fleet loses what is published at once, though the
// publisher is waiting on a vessel that does not answer for its socket.
#[tokio::test]
async fn a_change_to_the_members_does_not_wait_for_a_vessels_socket() {
    let dir = TestSocketDir::new();
    let mut tender = TestTender::start(&dir.path().join("t")).await;
    let root = dir.path().join("cleat");
    let _daemon = cleat_daemon(&root.join("default@1").join("socket"), b"cleat");
    default_socket(&root, "default@1");
    let own = tender.scope().await.owner().expect("an instance").0;
    let daemon = designated(&dir).await;
    designate(&daemon, vec![own.clone()]).await;
    let publisher =
        CleatPublisher::new(Ok(tender.paths.runtime.clone()), HOST, FleetMembers::new(Arc::clone(&daemon)), RuntimeHealth::default());
    let running = vec![launch(1, HOST_DIRECT, &root, "default@1")];
    publisher.pass(&carried(running.clone(), HOST), None, &Sockets { exposed: dir.path().join("unused") }).await;
    let binding = binding_path(&tender.paths.runtime, &publication());
    greets(&tender.paths.runtime, &binding, b"cleat").await;

    let sockets = Unanswering { asked: Notify::new() };
    let (_changed, changes) = broadcast::channel(16);
    let (_feeders_changed, feeder_changes) = broadcast::channel(16);
    let (_registered, registrations) = watch::channel(());
    let following =
        follow(&publisher, HOST, move || Ok((carried(running.clone(), HOST), None)), changes, feeder_changes, registrations, &sockets);
    let script = async {
        sockets.asked.notified().await;
        designate(&daemon, vec!["a".repeat(64)]).await;
        greets(&tender.paths.runtime, &binding, b"").await;
    };
    tokio::select! {
        () = following => panic!("the publisher stopped following"),
        () = script => {}
    }
    tender.stop().await;
}
