//! A daemon composed as `flotillad` composes one, for behaviour tests.
//!
//! [`TestDaemon`] writes a `daemon.toml` whose `[dummy_fleet]` section selects
//! the fakes, then starts the production composition through the
//! composition-root switch: the same controllers, startup restoration and
//! periodic tasks as `flotillad`. The only fakes are the dummy fleet's
//! environment vendors, forge, VCS, terminal pool and agent. Tests touch what
//! an operator, a crew or a vendor touches:
//!
//! - commands and resources, as an operator through the request dispatcher a
//!   socket client uses ([`TestDaemon::execute`], [`TestDaemon::get`],
//!   [`TestDaemon::apply`] and the waits);
//! - the environment vendor, through [`TestDaemon::vendor`];
//! - real forges, when `.forges(..)` installs the GitHub and Forgejo
//!   providers behind a test's transports;
//! - ntfy, when `.http(..)` stands in for the service `[[notify.ntfy]]` pushes are published to;
//! - the daemon process, through [`TestDaemon::restart`] over the same store,
//!   while vendor backings and running crews survive, or through [`TestDaemon::crash`], which ends
//!   it at once, partway through whatever it was doing;
//! - the network between two hosts, through [`TestDaemon::cut`] and [`TestDaemon::heal`];
//! - another daemon, through [`TestDaemon::link`], each calling and following the other through
//!   its front door as a Tender Binding of it serves it;
//! - the engine's tables, through [`TestDaemon::rows`], as an operator reads
//!   them over the main socket.
//!
//! Every test ends the same way, without asking: as a [`TestDaemon`] goes out of scope, its store is
//! opened again, and holds the records the daemon did (#5382).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use flotilla_client::{
    resource::{ResourceClient, ResourceGetRequest, ResourceListRequest, ResourceWatch, ResourceWatchRequest},
    SocketDaemon,
};
use flotilla_config::{ConfigStore, DaemonConfig};
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon::{
    dummy_fleet::{dummy_fleet_component, install_dummy_fleet},
    runtime::{engine_opener, DaemonRuntime, RuntimeOptions},
    server::{EnvironmentFrontDoor, HookEndpoint, MainHttp},
};
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_discovery_api::detectors::{parse_first_dotted_version, CommandDetector, EnvVarDetector};
use flotilla_discovery_testkit::{fake_discovery_with_host_directories, TestEnvVars};
use flotilla_engine_store::stream::Service;
use flotilla_schema::engine::EntryLog as _;
use tender_types::api::{Instance, PublicationEntry};

use super::{
    disk::{Disk, Ending, Held},
    dummy_crew::DummyCrewInstalled,
    fearnought::{claude_feeder, opencode_feeder, OnPath, PathProbe, ProbeAnswer},
    process::Process,
    tender::TestTender,
};
use flotilla_dummy_fleet::{
    catalog::{self, CrewMix, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FEEDER_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND},
    DummyFleet, DummyFleetSnapshot, DummyVendor, DUMMY_AGENT_ADAPTER, DUMMY_FLEET_ENV, DUMMY_TERMINAL_POOL,
};
use flotilla_forgejo_providers::factories::{change_request::ForgejoChangeRequestFactory, issue_tracker::ForgejoIssueProviderFactory};
use flotilla_github_providers::factories::{change_request::GitHubChangeRequestFactory, issue_tracker::GitHubIssueProviderFactory};
use flotilla_protocol::{
    commands::CommandValue,
    table::{Message as TableMessage, Row},
    versions::Versions,
    CommandAction, DaemonEvent, HostName, QueryCursor, QueryId, RepoSelector, ResultSet,
};
use flotilla_provider_runtime::{CommandRunner, HttpClient};
use flotilla_resources::{
    capabilities::CapabilityDeclarations,
    convoy_reads::{self, ConvoyRead},
    crew_changes::{self, CrewChange},
    Clock, FleetDesignation, FulfilmentKind, Host, K8sResourceObject, Repository, RepositoryKey, Resource, ResourceObject, SystemClock,
    FLEET_DESIGNATION_NAME,
};
use flotilla_schema::{
    reads::{attributed, CallerReads, ReadCounts, Written},
    Tokens,
};
use flotilla_store::load_metrics::StoreLoadSnapshot;
use flotilla_test_support::TestDir;
use flotilla_transport::traffic::Tracked;
use futures::{FutureExt, StreamExt};
use tokio::sync::watch;

/// The namespace every test daemon provisions in.
pub const NAMESPACE: &str = "flotilla";
/// Long runners' turns unless `.agent(..)` sets `long_runner_turns`.
const LONG_RUNNER_TURNS: u32 = 2;
/// How long a wait lasts before it fails, in virtual time: a scenario's real time is what its
/// work takes, so the bound is generous, and a wait the system can never satisfy reaches it as
/// soon as nothing nearer is due.
const WAIT: Duration = Duration::from_secs(10 * 60);
const HARNESS_RESYNC: Duration = Duration::from_secs(1);
/// The location the session-log store is named by, in the shipper's logs and `session_logs` rows.
pub const SESSION_LOG_STORE: &str = "memory://session-logs";
/// The location the archive store is named by, in the shipper's logs.
const ARCHIVE_STORE: &str = "memory://archive";

/// The test host's directory, its config and state among them. Its going ends the Fearnought
/// servers its vessels left running, as the host's going would.
struct HostDir(TestDir);

impl std::ops::Deref for HostDir {
    type Target = TestDir;

    fn deref(&self) -> &TestDir {
        &self.0
    }
}

impl Drop for HostDir {
    fn drop(&mut self) {
        super::fearnought::stop_servers(&self.0.path().join("config"));
    }
}

/// What a restart rebuilds the daemon from.
struct Composition {
    capabilities: Arc<CapabilityDeclarations>,
    host: HostName,
    clock: Arc<dyn Clock>,
    resync: Duration,
    forges: Option<ForgeTransport>,
    http: Option<Arc<dyn HttpClient>>,
    host_direct: bool,
    fearnought: bool,
    feeders: bool,
    fearnought_server: Option<std::path::PathBuf>,
    test_feeder_probe: Option<watch::Receiver<ProbeAnswer>>,
    claude_code: Option<watch::Receiver<ProbeAnswer>>,
    cleat: bool,
    opencode: bool,
    tender: Option<Arc<TestTender>>,
    /// The store session logs ship to, kept across restarts as a fleet store outlives a daemon.
    session_logs: Option<Arc<dyn object_store::ObjectStore>>,
    /// The store ended resources are archived to, kept across restarts likewise.
    archive: Option<Arc<dyn object_store::ObjectStore>>,
    older: Option<OlderBuild>,
}

/// A build older than this one, as the other side of its interfaces sees it.
#[derive(Clone, Copy)]
pub struct OlderBuild {
    /// The versions it speaks. It is sent, and sends, the names they have.
    pub versions: Versions,
    /// Names this build has and it does not: it closes a connection to its main socket that sends one.
    pub lacks: &'static [&'static str],
}

/// The transports the real forge providers reach their forges through:
/// Forgejo's HTTP requests and the host's `gh` and `git` commands.
pub struct ForgeTransport {
    pub http: Arc<dyn HttpClient>,
    pub commands: Arc<dyn CommandRunner>,
}

/// The daemon's sockets, served until this is dropped, as they are while its process runs.
struct FrontDoor {
    stopping: watch::Sender<bool>,
    environments: Box<EnvironmentFrontDoor>,
}

impl FrontDoor {
    /// Stop serving as flotillad's graceful stop does, what had reached the environment sockets
    /// answered first.
    async fn stop(self) {
        self.stopping.send_replace(true);
        self.environments.drained().await;
    }
}

pub struct TestDaemon {
    /// First, so that the check it ends with runs before anything below it goes.
    ending: Ending,
    process: Process,
    daemon: Arc<InProcessDaemon>,
    fleet: Arc<DummyFleet>,
    runtime: Option<DaemonRuntime>,
    front_door: FrontDoor,
    /// Closes the main socket's connections unanswered while set.
    unanswering: watch::Sender<bool>,
    /// The main socket's HTTP router, built before the runtime started, as flotillad builds it.
    main_http: MainHttp,
    operator: Operator,
    composition: Composition,
    dispatched: AtomicU64,
    dir: HostDir,
}

#[bon::bon]
impl TestDaemon {
    /// Start a daemon whose `daemon.toml` enables the dummy fleet with these
    /// sections, then seed the dummy catalog and wait until its kinds can admit; one that shares
    /// another's Tender takes the catalog from it instead.
    #[builder(start_fn = builder, finish_fn = start)]
    pub async fn start_daemon(
        /// `[dummy_fleet.agent]`, such as `stall_rate = 1.0`.
        #[builder(default)]
        agent: &str,
        /// `[dummy_fleet.environment]`, such as `failure_rate = 1.0`.
        #[builder(default)]
        environment: &str,
        /// `[dummy_fleet.change_request]`.
        #[builder(default)]
        change_request: &str,
        /// `[dummy_fleet.terminal]`, such as `refusal_rate = 0.3`.
        #[builder(default)]
        terminal: &str,
        /// `[dummy_fleet.vcs]`, such as `dirty_rate = 1.0`.
        #[builder(default)]
        vcs: &str,
        /// The rest of `daemon.toml`, such as `host_name`.
        #[builder(default)]
        settings: &str,
        /// The controllers' resync interval; the harness's is short, so
        /// scenarios observe seeded kinds and changes within a virtual second.
        #[builder(default = HARNESS_RESYNC)]
        resync: Duration,
        /// What is declared of the capabilities work can need, as `stdlib/capabilities.yaml` says
        /// it; the release's own unless given.
        capabilities: Option<&str>,
        /// Install the GitHub and Forgejo providers behind these transports,
        /// as on a host with `gh` and forge credentials. The dummy fleet makes
        /// them read-only, as it does on such a host.
        forges: Option<ForgeTransport>,
        /// The HTTP client `[[notify.ntfy]]` pushes are published through: a stand-in for ntfy.
        http: Option<Arc<dyn HttpClient>>,
        /// Run the dummy fleet's terminal pool, agent and VCS on the host itself, so crews can be
        /// placed on its host-direct kind. Such a host has no container vendor.
        #[builder(default)]
        host_direct: bool,
        /// Put Fearnought's server and test feeder on the host's PATH, built from the commit the
        /// workspace locks, so its host-direct vessels can run feeders.
        #[builder(default)]
        fearnought: bool,
        /// With `fearnought`, put its feeders there too; the fleet release installs the server alone.
        #[builder(default = true)]
        feeders: bool,
        /// With `fearnought`, the server put there in place of the built one.
        fearnought_server: Option<std::path::PathBuf>,
        /// With `fearnought`, what the probe for the test feeder answers.
        test_feeder_probe: Option<watch::Receiver<ProbeAnswer>>,
        /// Probe the host's PATH for Claude Code, whose roles can be placed there once it is found;
        /// nothing runs it.
        claude_code: Option<watch::Receiver<ProbeAnswer>>,
        /// Put cleat on the host's PATH, which nothing runs: a vessel given the host's tools needs it there.
        #[builder(default)]
        cleat: bool,
        /// With `fearnought`, put OpenCode on the host's PATH, its feeder a stand-in.
        #[builder(default)]
        opencode: bool,
        /// Run the account's Tender beside the daemon, which publishes its endpoints there.
        #[builder(default)]
        tender: bool,
        /// Share this daemon's Tender, as a second flotillad of the same account does. It joins that
        /// daemon's fleet: it follows the other's front door from its start, so it takes the catalog
        /// from there and applies none of its own, and has started once it holds the designation.
        tender_of: Option<&TestDaemon>,
        /// Share this daemon's dummy forge, as hosts whose crews push to one repository share its
        /// forge: either's crews' change requests are observed by both.
        forge_of: Option<&TestDaemon>,
        /// Ship crews' session logs to an in-memory store, read back with
        /// [`TestDaemon::session_log`], as a host with a `[[blob_stores]]` store ships them.
        #[builder(default)]
        session_log_store: bool,
        /// Ship them to this store instead, as hosts whose `[[blob_stores]]` name one store do: the
        /// daemon's object store service, which a test may stand in for.
        session_logs_in: Option<Arc<dyn object_store::ObjectStore>>,
        /// Archive ended resources to an in-memory store a week after they end, then remove them
        /// here, as a host with a `[[blob_stores]]` store does.
        #[builder(default)]
        archive_store: bool,
        /// Run as this older build until [`StoppedDaemon::update`].
        older: Option<OlderBuild>,
    ) -> Self {
        assert_virtual_time();
        let dir = HostDir(TestDir::new().expect("tempdir"));
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&config_dir).expect("config dir");
        std::fs::write(config_dir.join("daemon.toml"), daemon_toml(settings, agent, environment, change_request, terminal, vcs))
            .expect("daemon.toml");
        let config = Arc::new(ConfigStore::with_base(config_dir.clone()));
        let daemon_config: DaemonConfig = config.load_daemon_config().expect("daemon config");
        let composition = Composition {
            host: HostName::new(daemon_config.host_name.as_deref().expect("a host name")),
            // The wall clock as the runtime measures it: the test's virtual time.
            clock: Arc::new(SystemClock),
            resync,
            capabilities: match capabilities {
                Some(document) => Arc::new(CapabilityDeclarations::parse(document).expect("capability declarations")),
                None => CapabilityDeclarations::shipped(),
            },
            forges,
            http,
            host_direct,
            fearnought,
            feeders,
            fearnought_server,
            test_feeder_probe,
            claude_code,
            cleat,
            opencode,
            tender: match tender_of {
                Some(daemon) => Some(Arc::clone(daemon.composition.tender.as_ref().expect("a TestDaemon started with Tender"))),
                None => tender.then(|| Arc::new(TestTender::start(&dir.path().join("t")))),
            },
            session_logs: session_logs_in.or_else(|| {
                session_log_store.then(|| Arc::new(object_store::memory::InMemory::new()) as Arc<dyn object_store::ObjectStore>)
            }),
            archive: archive_store.then(|| Arc::new(object_store::memory::InMemory::new()) as Arc<dyn object_store::ObjectStore>),
            older,
        };
        let mut discovery = discovery(&dir, &composition);
        let fleet = install_dummy_fleet(&daemon_config, config.state_dir().as_path(), &mut discovery)
            .expect("dummy fleet state")
            .expect("dummy fleet configured");
        if let Some(other) = forge_of {
            fleet.share_forge_of(&other.fleet);
        }
        prefer_fleet_pool(&mut discovery, &composition);
        fleet.resume();
        let (process, daemon, runtime, front_door, unanswering, main_http) = compose(&composition, config, discovery, &dir).await;
        let operator = Operator::connect(&daemon, &main_http).await;
        let started = Self {
            ending: Ending::of(&daemon, dir.path().join("config")),
            process,
            daemon,
            fleet,
            runtime: Some(runtime),
            front_door,
            unanswering,
            main_http,
            operator,
            composition,
            dispatched: AtomicU64::new(0),
            dir,
        };
        match tender_of {
            // A catalog applied here too would race the other's arriving: a document whose record
            // has arrived is the other home's to write, and a daemon sharing its Tender, a local
            // caller there, may not write it for its operator.
            Some(_) => {
                started.wait("the fleet's designation", |_: &ResourceObject<FleetDesignation>| true).await;
            }
            None => started.seed().await,
        }
        started
    }
}

/// Fails unless the test runs on virtual time: tokio's paused time, on the one thread of a
/// current-thread runtime, where the clock moves only when nothing can run. Paused time stands
/// still across real work, which shows it.
fn assert_virtual_time() {
    let flavor = tokio::runtime::Handle::current().runtime_flavor();
    let before = tokio::time::Instant::now();
    // Real time must pass for the probe: it is the real clock that paused time stands still against.
    std::thread::sleep(Duration::from_millis(1));
    let paused = tokio::time::Instant::now() == before;
    assert!(
        flavor == tokio::runtime::RuntimeFlavor::CurrentThread && paused,
        "a TestDaemon runs on virtual time: start its test with #[tokio::test(start_paused = true)]"
    );
}

/// `daemon.toml`: `settings`, with the harness's host name and the dummy fleet's
/// `lab` fleet unless it names them, then the dummy fleet's sections.
fn daemon_toml(settings: &str, agent: &str, environment: &str, change_request: &str, terminal: &str, vcs: &str) -> String {
    let table = |section: &str, lines: &str| -> toml::Table { lines.parse().unwrap_or_else(|error| panic!("{section}: {error}")) };
    let mut document = table("settings", settings);
    let host = document.get("host_name").and_then(toml::Value::as_str).unwrap_or("dummy-load").to_string();
    document.entry("host_name").or_insert_with(|| host.clone().into());
    document.entry("machine_id").or_insert_with(|| host.into());
    document.entry("fleet").or_insert_with(|| "lab".into());
    let mut agent = table("agent", agent);
    agent.entry("long_runner_turns").or_insert_with(|| i64::from(LONG_RUNNER_TURNS).into());
    let mut dummy_fleet = toml::Table::new();
    dummy_fleet.insert("agent".into(), agent.into());
    dummy_fleet.insert("environment".into(), table("environment", environment).into());
    dummy_fleet.insert("change_request".into(), table("change_request", change_request).into());
    dummy_fleet.insert("terminal".into(), table("terminal", terminal).into());
    dummy_fleet.insert("vcs".into(), table("vcs", vcs).into());
    document.insert("dummy_fleet".into(), dummy_fleet.into());
    toml::to_string(&document).expect("daemon.toml")
}

/// Cadences shorter than a host's, so scenarios observe seeded kinds and changes within a few
/// virtual seconds. Each pass is real work, so a scenario's real time grows with its virtual time
/// over the shortest of them.
fn harness_options(resync: Duration) -> RuntimeOptions {
    RuntimeOptions {
        namespace: NAMESPACE.into(),
        heartbeat_interval: Duration::from_secs(5),
        controller_resync_interval: resync,
        ..RuntimeOptions::default()
    }
}

/// The skill supply an installed generation carries (`FLOTILLA_SKILLS_DIR`), which a crew whose
/// harness keeps a home needs to launch: its pinned source is flotilla's, whose one skill is the one
/// a conversation's prompt names.
fn skill_supply(dir: &HostDir) -> std::path::PathBuf {
    let skills = dir.path().join("generation/skills");
    let (repository, revision, path) = ("flotilla-org/flotilla", "1".repeat(40), "skills/flotilla-commands");
    let skill = skills.join("flotilla").join(path);
    std::fs::create_dir_all(&skill).expect("skill supply directory");
    std::fs::write(skill.join("SKILL.md"), "---\nname: flotilla-commands\n---\n").expect("a skill");
    let entry = serde_json::json!({ "source": "flotilla", "repository": repository, "revision": revision, "name": "flotilla-commands", "path": path });
    std::fs::write(skills.join(".flotilla-skill-catalog.json"), serde_json::json!([entry]).to_string()).expect("skill catalogue");
    let source =
        serde_json::json!({ "name": "flotilla", "repository": format!("https://github.com/{repository}.git"), "revision": revision });
    let manifest = serde_json::json!({ "schema_version": 5, "sources": [source] });
    std::fs::write(skills.join(".flotilla-sources.json"), manifest.to_string()).expect("skill supply manifest");
    skills
}

/// The host's discovery: its directories under `dir`, its skill supply, the dummy fleet's markers
/// when it runs crews host-direct, and the real forge providers behind its forges.
fn discovery(dir: &HostDir, composition: &Composition) -> flotilla_discovery::DiscoveryRuntime {
    let mut discovery = fake_discovery_with_host_directories(dir.path());
    discovery.capabilities = Arc::clone(&composition.capabilities);
    if composition.fearnought {
        let detectors = Arc::get_mut(&mut discovery.host_detectors).expect("unshared detectors");
        let late = composition.test_feeder_probe.clone();
        let claude_feeder = composition.claude_code.as_ref().map(|_| claude_feeder(dir.path()));
        let opencode_feeder = composition.opencode.then(|| opencode_feeder(dir.path()));
        let server = composition.fearnought_server.clone();
        detectors.push(Box::new(OnPath { feeders: composition.feeders, late: late.is_some(), claude_feeder, opencode_feeder, server }));
        detectors.extend(late.map(|answer| Box::new(PathProbe::test_feeder(answer)) as _));
    }
    if composition.cleat {
        Arc::get_mut(&mut discovery.host_detectors).expect("unshared detectors").push(Box::new(PathProbe::cleat()));
    }
    if let Some(answer) = composition.claude_code.clone() {
        Arc::get_mut(&mut discovery.host_detectors).expect("unshared detectors").push(Box::new(PathProbe::claude(answer)));
    }
    if composition.opencode {
        Arc::get_mut(&mut discovery.host_detectors).expect("unshared detectors").push(Box::new(PathProbe::opencode()));
    }
    let mut env = vec![
        ("FLOTILLA_PROBE_MODELS", String::new()),
        ("HOME", dir.path().display().to_string()),
        ("FLOTILLA_SKILLS_DIR", skill_supply(dir).display().to_string()),
    ];
    if composition.host_direct {
        env.extend([(DUMMY_FLEET_ENV, "1".to_string()), ("FLOTILLA_ENVIRONMENT_ID", "host".to_string())]);
    }
    discovery.env = Arc::new(TestEnvVars::new(env));
    if composition.host_direct {
        let detectors = Arc::get_mut(&mut discovery.host_detectors).expect("unshared detectors");
        detectors.extend([DUMMY_FLEET_ENV, "FLOTILLA_ENVIRONMENT_ID", "HOME"].map(|key| Box::new(EnvVarDetector::new(key)) as Box<_>));
        discovery.runner =
            Arc::new(DummyCrewInstalled { host: Arc::clone(&discovery.runner), claude_code: composition.claude_code.is_some() });
    }
    let Some(forges) = composition.forges.as_ref() else { return discovery };
    discovery.runner = Arc::clone(&forges.commands);
    discovery.http = Arc::clone(&forges.http);
    // The host's `gh` answers for its own login.
    discovery.observation_credentials = Default::default();
    let detectors = Arc::get_mut(&mut discovery.host_detectors).expect("unshared detectors");
    detectors.push(Box::new(CommandDetector::new("gh", &["--version"], parse_first_dotted_version)));
    let factories = &mut discovery.factories;
    factories.change_requests =
        vec![Box::new(GitHubChangeRequestFactory::default()), Box::new(ForgejoChangeRequestFactory::new(Arc::clone(&forges.http)))];
    factories.issue_trackers =
        vec![Box::new(GitHubIssueProviderFactory::default()), Box::new(ForgejoIssueProviderFactory::new(Arc::clone(&forges.http)))];
    discovery
}

/// A host running the fleet's crews itself prefers the fleet's terminal pool, as a host prefers
/// cleat: its host-direct kind is seeded with the host's first pool.
fn prefer_fleet_pool(discovery: &mut flotilla_discovery::DiscoveryRuntime, composition: &Composition) {
    if !composition.host_direct {
        return;
    }
    let pools = &mut discovery.factories.terminal_pools;
    if let Some(position) = pools.iter().position(|factory| factory.descriptor().implementation == DUMMY_TERMINAL_POOL) {
        let pool = pools.remove(position);
        pools.insert(0, pool);
    }
}

/// Waits until what a stopped daemon was doing on a blocking thread has run out, as the end of its
/// process does, then ends its writes to `store`: a task it left running, which the end of a
/// process would have ended, writes nothing to the file the next daemon opens.
async fn run_out(store: &Service) {
    // The clock moves only once nothing runs, on a blocking thread either.
    tokio::time::sleep(Duration::from_millis(1)).await;
    store.with_reader(|store| Ok(store.log().close()?)).expect("the store closes");
}

/// The daemon and its runtime, serving its environment sockets and hook routes as `flotillad`'s
/// server does; the sender ends those sockets' connections.
async fn compose(
    composition: &Composition,
    config: Arc<ConfigStore>,
    mut discovery: flotilla_discovery::DiscoveryRuntime,
    dir: &HostDir,
) -> (Process, Arc<InProcessDaemon>, DaemonRuntime, FrontDoor, watch::Sender<bool>, MainHttp) {
    let process = Process::start(&mut discovery.factories);
    let engine = engine_opener(&config);
    let state_dir = config.state_dir();
    let daemon = InProcessDaemon::new_composed(
        vec![],
        Arc::clone(&config),
        discovery,
        composition.host.clone(),
        Arc::clone(&composition.clock),
        engine,
    )
    .await
    .expect("compose the daemon");
    if let Some(older) = composition.older {
        daemon.speak(older.versions);
    }
    let hooks = HookEndpoint::load(state_dir.as_path()).expect("hook key");
    let (shutdown, shutdown_rx) = watch::channel(false);
    let (unanswering, unanswering_rx) = watch::channel(false);
    let directory = flotilla_protocol::DaemonHostPath::new(dir.path().join("env"));
    let front_door = EnvironmentFrontDoor::for_daemon(&daemon, hooks.clone(), directory, shutdown_rx);
    // Built before the runtime installs the engine's ports, as flotillad's server builds it.
    let main_http = MainHttp::for_daemon(&daemon, hooks.clone());
    let options = RuntimeOptions {
        environment_sockets: Some(front_door.socket_service()),
        hook_endpoint: Some(hooks),
        tender_runtime: composition.tender.as_ref().map(|tender| Ok(tender.runtime.clone())),
        session_log_stores: composition.session_logs.as_ref().map(|store| vec![(SESSION_LOG_STORE.to_owned(), Arc::clone(store))]),
        archive_store: composition.archive.as_ref().map(|store| (ARCHIVE_STORE.to_owned(), Arc::clone(store))),
        push_http: composition.http.clone().map(flotilla_daemon::runtime::PushHttp),
        ..harness_options(composition.resync)
    };
    // With Tender beside it, the daemon serves its main socket, which its front door publishes
    // there; running crews host-direct, it serves the socket their launches name. The sender
    // ends it with the environment sockets.
    let main_socket = (composition.tender.is_some() || composition.host_direct).then(|| {
        let path = dir.path().join("flotilla.sock");
        // A restart binds afresh where the stopped daemon's socket was, as flotillad does.
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).expect("main socket");
        let (serving, http, mut ended) = (Arc::clone(&daemon), main_http.clone(), shutdown.subscribe());
        let lacks = composition.older.map_or(&[][..], |older| older.lacks);
        let runtime = composition.tender.as_ref().map(|tender| tender.runtime.clone()).ok_or_else(|| "no Tender runs here".to_owned());
        tokio::spawn(async move {
            tokio::select! {
                () = super::front_door::serve_socket(listener, serving, http, runtime, unanswering_rx, lacks) => {}
                _ = ended.changed() => {}
            }
        });
        path
    });
    let runtime = DaemonRuntime::start_with_options(Arc::clone(&daemon), config, main_socket, options)
        .await
        .unwrap_or_else(|error| panic!("runtime: {error:?}"));
    front_door.install_blob_store(Arc::clone(&runtime.blob_store)).expect("install the blob store");
    main_http.install_blob_store(Arc::clone(&runtime.blob_store)).expect("install the main socket's blob store");
    (process, daemon, runtime, FrontDoor { stopping: shutdown, environments: Box::new(front_door) }, unanswering, main_http)
}

impl TestDaemon {
    /// The session log of `harness`'s `thread` as the store holds it, each generation whole and
    /// checked; the daemon must have been started with a session-log store.
    pub async fn session_log(
        &self,
        harness: &str,
        thread: &str,
    ) -> Result<Vec<flotilla_session_log_shipper::Generation>, flotilla_session_log_shipper::ReadError> {
        let store = self.composition.session_logs.as_ref().expect("a TestDaemon started with a session-log store");
        let thread = flotilla_agent_connector::ThreadId::new(thread).expect("a thread id");
        let key = flotilla_session_log_shipper::StreamKey::new(harness, thread).expect("a stream key");
        flotilla_session_log_shipper::read(store.as_ref(), &key).await
    }

    /// The live publications in the account's Tender, as its control API lists them; the daemon
    /// must have been started with one.
    pub async fn publications(&self) -> Vec<PublicationEntry> {
        self.composition.tender.as_ref().expect("a TestDaemon started with Tender").publications().await
    }

    /// The runtime directory of the account's Tender, as a command run on this host finds it; the
    /// daemon must have been started with one.
    pub fn tender_runtime(&self) -> std::path::PathBuf {
        self.composition.tender.as_ref().expect("a TestDaemon started with Tender").runtime.clone()
    }

    /// Make `a`'s and `b`'s Tender instances each a Trusted Group member of the other's, with a
    /// route there, and list each among the homes of the other's designation, as an operator joins
    /// two hosts, and wait until each holds an available Binding of the other's front door.
    pub async fn trust(a: &TestDaemon, b: &TestDaemon) {
        let (a_name, b_name) = (a.host_name().to_string(), b.host_name().to_string());
        let tender = |daemon: &TestDaemon| Arc::clone(daemon.composition.tender.as_ref().expect("a TestDaemon started with Tender"));
        let (a_instance, b_instance) = (tender(a).identity().await, tender(b).identity().await);
        a.list_home(&b_instance).await;
        b.list_home(&a_instance).await;
        let (a, b) = (tender(a), tender(b));
        a.trust(&b_instance, b_name.as_str()).await;
        b.trust(&a_instance, a_name.as_str()).await;
        a.bound_to_front_door_of(&b_instance).await;
        b.bound_to_front_door_of(&a_instance).await;
    }

    /// Cut the network between `a` and `b`, which [`trust`](Self::trust) joined: what crosses it
    /// breaks, until [`heal`](Self::heal). Tender still relays the two through a host both reach,
    /// so a host is alone only once every way to it is cut. Returns once neither host's Tender
    /// has a direct route to the other's.
    pub async fn cut(a: &TestDaemon, b: &TestDaemon) {
        Self::carry(a, b, false).await;
    }

    /// Heal the network between `a` and `b`, returning once each host's Tender has a
    /// direct route to the other's again.
    pub async fn heal(a: &TestDaemon, b: &TestDaemon) {
        Self::carry(a, b, true).await;
    }

    async fn carry(a: &TestDaemon, b: &TestDaemon, up: bool) {
        let (a, b) = (a.account_tender(), b.account_tender());
        let (a_instance, b_instance) = (a.identity().await, b.identity().await);
        a.route(&b_instance, up);
        b.route(&a_instance, up);
        a.reaches_directly(&b_instance, up).await;
        b.reaches_directly(&a_instance, up).await;
    }

    /// List `home` among the homes of this daemon's designation, beside those it lists.
    async fn list_home(&self, home: &Instance) {
        let mut designation = self.get::<FleetDesignation>(FLEET_DESIGNATION_NAME).await.expect("the seeded designation").spec;
        if !designation.homes.contains(&home.fingerprint.0) {
            designation.homes.push(home.fingerprint.0.clone());
            self.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation).await;
        }
    }

    /// The account's Tender, as an operator reaches it with `tender` on this host: its identity,
    /// its Trusted Group and its Bindings. The daemon must have been started with one.
    pub fn account_tender(&self) -> &TestTender {
        self.composition.tender.as_ref().expect("a TestDaemon started with Tender")
    }

    /// The daemon's main socket, which its front door publishes.
    pub fn main_socket(&self) -> std::path::PathBuf {
        self.dir.path().join("flotilla.sock")
    }

    /// The home this daemon is: its node id, as another home names it.
    pub fn home(&self) -> String {
        self.daemon.node_id().to_string()
    }

    /// How this daemon names `home` to a person.
    pub async fn home_named(&self, home: &str) -> String {
        self.daemon.home_named(home).await
    }

    /// Make `call` at `home` through its front door, as the daemon does for a command whose home
    /// that is: what came of it, and the progress the home streamed before it.
    pub async fn call_home(
        &self,
        home: &str,
        call: flotilla_protocol::call::CommandCall,
    ) -> (flotilla_core::owner_calls::Called, Vec<flotilla_protocol::call::CallEvent>) {
        let calls = self.daemon.owner_calls().expect("the way to other homes is installed");
        let mut progress = Vec::new();
        let called = calls.call(home, call, &mut |event| progress.push(event)).await;
        (called, progress)
    }

    /// Restart the daemon over the same store, as a process restart does.
    /// Vendor backings and crew processes survive; the new daemon adopts them.
    pub async fn restart(self) -> Self {
        self.stop().await.start().await
    }

    /// Stop the daemon, as a process restart's first half does, leaving its store in the
    /// directory for an operator's command to read while no daemon holds it.
    pub async fn stop(self) -> StoppedDaemon {
        let Self { ending, process, daemon, fleet, runtime, front_door, operator, composition, dispatched, dir, .. } = self;
        ending.not_yet();
        drop(operator);
        front_door.stop().await;
        let node = daemon.node_id().clone();
        if let Some(runtime) = runtime {
            runtime.shutdown().await;
        }
        let store = daemon.decided_store();
        drop(daemon);
        process.end();
        fleet.vendor().end_forwards();
        run_out(&store).await;
        StoppedDaemon { fleet, composition, dispatched, dir, node }
    }

    /// End the daemon where it is, as SIGKILL ends its process (#5382): nothing it was doing goes
    /// on, and nothing is flushed, closed or told. The dummy fleet runs on, as containers, crews'
    /// sessions and the forge outlive flotillad, so what is missing afterwards the daemon lost.
    ///
    /// It is simulated within the test's process. The daemon's files are copied as they are at this
    /// moment ([`Disk`]), then its tasks are aborted, its sockets closed and its calls to the fleet cut
    /// off ([`Process`]). What still runs on a blocking thread runs out over the old files, which the
    /// copy then replaces, so nothing it writes reaches the next daemon. A real kill would show more: files other than the store half
    /// written, a commit cut short (`engine_crash` in `flotilla-schema-sqlite` does that), and
    /// locks and process-wide memory that the operating system clears. [`Linked`] daemons cannot
    /// crash: the link holds them.
    pub async fn crash(self) -> StoppedDaemon {
        let config = self.config_dir();
        let disk = Disk::copy(&self.daemon.decided_store(), &config);
        let Self { ending, process, daemon, fleet, runtime, front_door, unanswering, main_http, operator, composition, dispatched, dir } =
            self;
        process.end();
        fleet.vendor().end_forwards();
        ending.not_yet();
        let node = daemon.node_id().clone();
        drop((front_door, runtime, operator, unanswering, main_http, daemon));
        // The clock moves only once nothing runs, on a blocking thread either: whatever the daemon
        // was still doing there has by then run out over the old files.
        tokio::time::sleep(Duration::from_millis(1)).await;
        disk.put_back(&config);
        StoppedDaemon { fleet, composition, dispatched, dir, node }
    }

    /// Close every new connection to this daemon's main socket unanswered until
    /// [`answer_again`](Self::answer_again), as an unhealthy flotillad looks to its callers: its
    /// front door stays published, and what the daemon does on its own carries on. A caller left
    /// waiting instead would hold paused time still, since a request relayed through Tender holds
    /// the runtime busy until it is answered.
    pub fn stop_answering(&self) {
        self.unanswering.send_replace(true);
    }

    /// Answer the main socket's connections again.
    pub fn answer_again(&self) {
        self.unanswering.send_replace(false);
    }

    /// Serve this daemon's main socket at `socket`, as `flotillad` serves the operator's process,
    /// for a command run with `--socket`. Dropping the returned guard stops serving it.
    pub fn serve_socket(&self, socket: &std::path::Path) -> MainSocket {
        let listener = tokio::net::UnixListener::bind(socket).unwrap_or_else(|error| panic!("bind {}: {error}", socket.display()));
        let http = self.main_http.clone();
        MainSocket(socket.to_path_buf(), tokio::spawn(super::front_door::serve_http(listener, http)))
    }

    /// The host this daemon is.
    pub fn host_name(&self) -> &HostName {
        &self.composition.host
    }

    /// The directory that holds the daemon's configuration and its state, as `--config-dir` and
    /// `--state-dir` name it.
    pub fn config_dir(&self) -> std::path::PathBuf {
        self.dir.path().join("config")
    }

    /// Restart the daemon's process, as `flotillad` exiting and starting again does. The dummy
    /// fleet runs in that process, so it ends with it: its crews stop where they are. The fleet
    /// the new process opens restores, from its state file, what outlives a real process: the
    /// vendors' backings, the sessions with their crews, the checkouts and the forge.
    pub async fn restart_process(self) -> Self {
        let Self { ending, process, daemon, fleet, runtime, front_door, operator, composition, dispatched, dir, .. } = self;
        ending.not_yet();
        drop(operator);
        let node = daemon.node_id().clone();
        front_door.stop().await;
        // The fleet stops with the runtime, as flotillad's graceful stop stops it.
        if let Some(mut runtime) = runtime {
            runtime.stop_with_runtime(dummy_fleet_component(&fleet));
            runtime.shutdown().await;
        } else {
            fleet.stop();
        }
        // Observations change nothing at the vendor, so its state file does not count them.
        let ended = DummyFleetSnapshot { environments_observed: 0, ..fleet.snapshot() };
        let store = daemon.decided_store();
        drop(daemon);
        process.end();
        drop(fleet);
        run_out(&store).await;
        let config = Arc::new(ConfigStore::with_base(dir.path().join("config")));
        let daemon_config: DaemonConfig = config.load_daemon_config().expect("daemon config");
        let mut discovery = discovery(&dir, &composition);
        let fleet = install_dummy_fleet(&daemon_config, config.state_dir().as_path(), &mut discovery)
            .expect("dummy fleet state")
            .expect("dummy fleet configured");
        assert_eq!(fleet.snapshot(), ended, "a graceful stop leaves every change the fleet recorded in its state file");
        prefer_fleet_pool(&mut discovery, &composition);
        fleet.resume();
        let (process, daemon, runtime, front_door, unanswering, main_http) = compose(&composition, config, discovery, &dir).await;
        assert_eq!(daemon.node_id(), &node, "restart preserves the daemon's identity");
        let operator = Operator::connect(&daemon, &main_http).await;
        let ending = Ending::of(&daemon, dir.path().join("config"));
        Self {
            ending,
            process,
            daemon,
            fleet,
            runtime: Some(runtime),
            front_door,
            unanswering,
            main_http,
            operator,
            composition,
            dispatched,
            dir,
        }
    }

    /// Execute `action` as an operator: through the request dispatcher, as the
    /// CLI's commands do. A refusal or failure is a [`CommandValue::Error`].
    pub async fn execute(&self, action: CommandAction) -> CommandValue {
        let value = self.operator.execute(action, None).await;
        value
    }

    /// [`TestDaemon::execute`] at the host whose home is `home`, as `flotilla host NAME ...` sends
    /// a command, in `repository` when one is given.
    pub async fn execute_at(&self, home: &str, repository: Option<&RepositoryKey>, action: CommandAction) -> CommandValue {
        let command = flotilla_protocol::Command::builder()
            .node_id(flotilla_protocol::NodeId::new(home))
            .action(action)
            .maybe_context_repo(repository.cloned().map(RepoSelector::Repository))
            .build();
        self.operator.execute_command(command).await
    }

    /// The tokens of what the operator's commands wrote: each home's furthest position their
    /// commits moved it to. A read that must see those writes asks for them.
    pub fn written(&self) -> Tokens {
        self.operator.written.tokens()
    }

    /// Resolves once the views this daemon's reads are answered from hold every write `tokens`
    /// name, as a read asking for them waits.
    pub async fn at_least(&self, tokens: &Tokens) {
        self.daemon.reached().at_least(tokens).await
    }

    /// What the operator's requests read here, and the writes refused them, by kind.
    pub fn operator_reads(&self) -> ReadCounts {
        self.operator.reads.snapshot()
    }

    /// The engine reads controller loop `kind`'s passes have made since this daemon started.
    pub fn loop_reads(&self, kind: &str) -> ReadCounts {
        let runtime = self.runtime.as_ref().expect("a running daemon");
        runtime.controller_metrics.for_kind(kind).reads.snapshot()
    }

    /// The decided store's load: its lock's holds by caller, the operator's as [`OPERATOR`].
    pub fn store_load(&self) -> StoreLoadSnapshot {
        self.daemon.decided_store_metrics().snapshot()
    }

    /// Hold the decided store's lock, as a long write does, until the hold is released: every
    /// write waits for it, having read what it writes under. It is held on a thread of its own.
    pub fn hold_store(&self) -> StoreHold {
        let service = self.daemon.decided_store();
        let store = service.store();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let (held, holding) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let _ = service.with_store(|_| {
                let _ = held.send(());
                // A sender dropped is a release too.
                let _ = released.recv();
                Ok(())
            });
        });
        holding.recv().expect("the store's lock is held");
        StoreHold { store, release: Some(release), thread: Some(thread) }
    }

    /// Deliver a harness hook event, as `flotilla hook` does from inside a crew's terminal.
    pub async fn agent_hook(&self, event: flotilla_protocol::AgentHookEvent) {
        self.operator.client.send_agent_hook(event).await.expect("the daemon accepts the hook event");
    }

    /// [`TestDaemon::execute`] in `repository`, as the CLI sends a command
    /// with its `context_repo`.
    pub async fn execute_in(&self, repository: &RepositoryKey, action: CommandAction) -> CommandValue {
        self.operator.execute(action, Some(RepoSelector::Repository(repository.clone()))).await
    }

    /// Dispatch a convoy of `mix` onto the fulfilment kind `kind`, and return
    /// the convoy's resource name.
    pub async fn dispatch(&self, mix: CrewMix, kind: &str) -> String {
        let role = self.request_convoy(mix, kind).await;
        self.convoy_of(&role).launch.name
    }

    /// Request a convoy of `mix` onto the fulfilment kind `kind` in the Fleet
    /// project, as `flotilla convoy ROLE create --project fleet` does, and
    /// return its role.
    pub async fn request_convoy(&self, mix: CrewMix, kind: &str) -> String {
        let role = format!("{}-{}", mix.workflow_name(), self.dispatched.fetch_add(1, Ordering::Relaxed));
        let created = self.execute(catalog::dispatch(&role, mix.workflow_name(), kind)).await;
        assert!(matches!(created, CommandValue::ConvoyStarted { .. }), "dispatch {role}: {created:?}");
        role
    }

    /// Every record this daemon holds, of its own home and of each home it follows, retired ones too.
    pub fn records(&self) -> Held {
        Held::of(&self.daemon.decided_store())
    }

    /// The convoys this daemon holds that have not retired, at every home it follows.
    pub fn convoys(&self) -> Vec<ConvoyRead> {
        convoy_reads::listed(self.daemon.lifecycle_reads().as_ref()).expect("the convoys read").convoys
    }

    /// Convoy `name`, retired or not.
    pub fn convoy(&self, name: &str) -> Option<ConvoyRead> {
        convoy_reads::get(self.daemon.lifecycle_reads().as_ref(), name).unwrap_or_else(|message| panic!("read convoy {name}: {message}"))
    }

    /// The convoy listed for `role`.
    pub fn convoy_of(&self, role: &str) -> ConvoyRead {
        self.convoys().into_iter().find(|convoy| convoy.role() == role).unwrap_or_else(|| panic!("no convoy {role}"))
    }

    /// Every convoy this daemon lists or its log names: one that ended and retired has left
    /// [`Self::convoys`], and reads with how it ended. Launches of one name at two homes are both here.
    pub async fn every_convoy(&self) -> Vec<ConvoyRead> {
        self.convoys_by_name().await.into_values().flatten().collect()
    }

    /// [`Self::every_convoy`], by launch name.
    async fn convoys_by_name(&self) -> BTreeMap<String, Vec<ConvoyRead>> {
        let log = self.rows("convoy.log", "").await;
        // A launch another home held before this daemon followed it arrives without its log.
        let mut names: BTreeSet<String> = self.convoys().into_iter().map(|convoy| convoy.launch.name).collect();
        names.extend(log.iter().filter_map(|entry| entry.get("name")?.as_str()).map(str::to_owned));
        names.into_iter().map(|name| (name.clone(), self.convoys_named(&name))).collect()
    }

    /// Launch `name` at every home that holds one, retired or not.
    fn convoys_named(&self, name: &str) -> Vec<ConvoyRead> {
        convoy_reads::named(self.daemon.lifecycle_reads().as_ref(), name, None).expect("the convoys read").convoys
    }

    /// Wait until some convoy ([`Self::every_convoy`]) satisfies `done`, and return it. It tries
    /// them again at each change that may read a convoy differently, having read again the convoys
    /// that change names, and at each change the fleet records, and fails with every convoy's last
    /// state.
    pub fn wait_convoy<'a>(&'a self, what: &'a str, done: impl Fn(&ConvoyRead) -> bool + 'a) -> Wait<'a, ConvoyRead> {
        Wait::new(async move |deadline| {
            let mut changes = self.changes().convoys();
            let mut convoys = self.convoys_by_name().await;
            loop {
                let reached = convoys.iter().find(|(_, launches)| launches.iter().any(&done)).map(|(name, _)| name.clone());
                if let Some(name) = reached {
                    // Returned only as it reads now.
                    let mut launches = self.convoys_named(&name);
                    if let Some(found) = launches.iter().position(&done) {
                        return launches.swap_remove(found);
                    }
                    convoys.insert(name, launches);
                    continue;
                }
                let Some(changed) = changes.next(deadline).await else {
                    let last: Vec<_> = convoys.values().flatten().collect();
                    panic!("no convoy reached {what}; last states: {last:#?}; fleet: {:?}", self.counts());
                };
                // One change naming no convoy may be of any.
                match changed.iter().map(CrewChange::convoy).collect::<Option<BTreeSet<&str>>>() {
                    Some(names) => convoys.extend(names.into_iter().map(|name| (name.to_owned(), self.convoys_named(name)))),
                    None => convoys = self.convoys_by_name().await,
                }
            }
        })
    }

    /// [`Self::wait_convoy`] for launch `name` alone: no other convoy is read, however many there are.
    pub fn wait_convoy_named<'a>(&'a self, name: &'a str, what: &'a str, done: impl Fn(&ConvoyRead) -> bool + 'a) -> Wait<'a, ConvoyRead> {
        Wait::new(async move |deadline| {
            let mut changes = self.changes().convoys();
            loop {
                let mut launches = self.convoys_named(name);
                if let Some(found) = launches.iter().position(&done) {
                    return launches.swap_remove(found);
                }
                // A change naming no convoy may be of this one, and `done` may read what the fleet records.
                loop {
                    let Some(changed) = changes.next(deadline).await else {
                        panic!("convoy {name} never reached {what}; last state: {launches:#?}; fleet: {:?}", self.counts());
                    };
                    if changed.is_empty() || changed.iter().any(|change| change.convoy().is_none_or(|convoy| convoy == name)) {
                        break;
                    }
                }
            }
        })
    }

    /// The `T` named `name`, as `flotilla get` reads it.
    pub async fn get<T: Resource>(&self, name: &str) -> Option<ResourceObject<T>> {
        let request = ResourceGetRequest::builder().kind(T::API_PATHS.kind.into()).name(name.into()).namespace(NAMESPACE.into()).build();
        let read = self.operator.resources.get(request).await;
        match read {
            Ok(read) => read.records.into_iter().find_map(|record| record.object).map(decode),
            Err(message) if message.contains("not found") => None,
            Err(message) => panic!("get {} {name}: {message}", T::API_PATHS.kind),
        }
    }

    /// Every `T`, as `flotilla get` lists them: with the replicas of every
    /// followed home's.
    pub async fn list<T: Resource>(&self) -> Vec<ResourceObject<T>> {
        let request =
            ResourceListRequest::builder().kind(T::API_PATHS.kind.into()).namespace(NAMESPACE.into()).include_replicas(true).build();
        let read = self.operator.resources.list(request).await;
        let read = read.unwrap_or_else(|message| panic!("list {}: {message}", T::API_PATHS.kind));
        read.records.into_iter().filter_map(|record| record.object).map(decode).collect()
    }

    /// The operator's resource client, as `flotilla watch` uses it.
    pub fn resources(&self) -> &ResourceClient {
        &self.operator.resources
    }

    /// Create or update the `T` named `name`, as `flotilla apply` does.
    pub async fn apply<T: Resource>(&self, name: &str, spec: T::Spec) {
        let document = serde_json::json!({
            "apiVersion": format!("{}/{}", T::API_PATHS.group, T::API_PATHS.version),
            "kind": T::API_PATHS.kind,
            "metadata": { "name": name, "namespace": NAMESPACE },
            "spec": spec,
        });
        let applied = self.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
        assert!(matches!(applied, CommandValue::ResourceObject(_)), "apply {} {name}: {applied:?}", T::API_PATHS.kind);
    }

    /// Wait until some `T` satisfies `done`, and return the first that does. It reads every `T`
    /// ([`Self::list`]), then tries each state a
    /// watch of them streams, and each one's last state again at every change the fleet records
    /// (`done` may read [`Self::counts`]). It fails with every `T`'s last state.
    pub fn wait<'a, T: Resource>(&'a self, what: &'a str, done: impl Fn(&ResourceObject<T>) -> bool + 'a) -> Wait<'a, ResourceObject<T>> {
        Wait::new(async move |deadline| {
            let mut recorded = self.fleet.changes();
            let mut watch = watch_kind::<T>(&self.operator.resources).await;
            // Each `T` by name, as last read.
            let mut last = BTreeMap::new();
            for item in self.list::<T>().await {
                last.insert(item.metadata.name.clone(), item);
            }
            loop {
                if let Some(found) = last.iter().find_map(|(name, item)| done(item).then(|| name.clone())) {
                    return last.remove(&found).expect("the found state");
                }
                let streamed = async {
                    match watch.as_mut() {
                        Some(watch) => watch.next().await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    changed = recorded.changed() => if changed.is_err() {
                        panic!("the fleet ended while waiting for a {} to reach {what}", T::API_PATHS.kind);
                    },
                    streamed = streamed => match streamed {
                        Ok(Some(envelope)) => {
                            for item in envelope.records.into_iter().filter_map(|record| record.object).map(decode::<T>) {
                                // A state that passes is found, though a later one in the same
                                // envelope moves on from it.
                                if done(&item) {
                                    return item;
                                }
                                last.insert(item.metadata.name.clone(), item);
                            }
                        }
                        // An ended watch opens again, and every `T` is read anew.
                        Ok(None) | Err(_) => {
                            watch = watch_kind::<T>(&self.operator.resources).await;
                            for item in self.list::<T>().await {
                                last.insert(item.metadata.name.clone(), item);
                            }
                        }
                    },
                    () = tokio::time::sleep_until(deadline) => {
                        let states: Vec<_> = last.values().collect();
                        panic!("no {} reached {what}; last states: {}; fleet: {:?}", T::API_PATHS.kind, shown(&states), self.counts());
                    }
                }
            }
        })
    }

    /// Wait until the `T` named `name` is gone.
    pub fn wait_gone<'a, T: Resource>(&'a self, name: &'a str) -> Wait<'a, ()> {
        Wait::new(async move |deadline| {
            let mut changes = self.changes().kind::<T>().await;
            loop {
                let Some(last) = self.get::<T>(name).await else { return };
                if changes.next(deadline).await.is_none() {
                    panic!("{} {name} was never removed; last state: {}", T::API_PATHS.kind, shown(&last));
                }
            }
        })
    }

    /// Wait until the client query `query` has a result set that satisfies
    /// `done`, subscribing to it as a client does. The wait fails with the
    /// last result set.
    pub fn wait_query<'a>(&'a self, query: QueryId, done: impl Fn(&ResultSet) -> bool + 'a) -> Wait<'a, ResultSet> {
        Wait::new(async move |deadline| {
            let mut events = self.operator.client.subscribe();
            let mut last = self.result_set(&query).await;
            loop {
                if let Some(result) = last.take_if(|result| done(result)) {
                    return result;
                }
                let next = match tokio::time::timeout_at(deadline, events.recv()).await {
                    Ok(next) => next,
                    Err(_) => panic!("no {query:?} result set satisfied the wait; last: {}", shown(&last)),
                };
                // A delta carries only what changed, and a lag loses changes: read the whole set
                // again, as a client that resubscribes does.
                let reread = match next {
                    Ok(DaemonEvent::ResultSet(result)) if result.query() == query => {
                        last = Some(*result);
                        false
                    }
                    Ok(DaemonEvent::ResultDelta(delta)) => delta.query() == query,
                    Ok(_) => false,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => true,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => panic!("the daemon closed while waiting on {query:?}"),
                };
                if reread {
                    last = self.result_set(&query).await.or(last);
                }
            }
        })
    }

    /// The client query `query`'s whole result set, subscribing to it as a client does.
    async fn result_set(&self, query: &QueryId) -> Option<ResultSet> {
        let cursors = [QueryCursor { query: query.clone(), since: None }];
        let current = self.operator.client.subscribe_queries(uuid::Uuid::new_v4(), &cursors).await.expect("subscribe");
        current.into_iter().rev().find_map(|event| match event {
            DaemonEvent::ResultSet(result) if result.query() == *query => Some(*result),
            _ => None,
        })
    }

    /// Link `a` and `b`: each calls the other and follows its log through the other's front door,
    /// served as a Tender Binding of it serves it. Dropping the [`Linked`] unlinks them.
    pub async fn link(a: &TestDaemon, b: &TestDaemon) -> Linked {
        let topology = super::server::spawn_in_memory_request_topology_stateful(Arc::clone(&a.daemon), Arc::clone(&b.daemon))
            .await
            .expect("front doors");
        Linked { topology }
    }

    /// The rows of the table `table` that satisfy `condition` (the tables
    /// API's `where`, none when empty), as an operator reads them with `curl
    /// --unix-socket` from `/tables/{table}/rows`: every home's this daemon
    /// holds, for an engine kind.
    pub async fn rows(&self, table: &str, condition: &str) -> Vec<Row> {
        let mut target = format!("/tables/{table}/rows?limit=10000");
        if !condition.is_empty() {
            target.push_str("&where=");
            target.push_str(&flotilla_address::encode(condition));
        }
        let (status, body) = local_get(&self.main_http, &target).await;
        assert_eq!(status, 200, "GET {target}: {}", String::from_utf8_lossy(&body));
        let mut rows = Vec::new();
        for line in body.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
            match serde_json::from_slice::<TableMessage>(line).unwrap_or_else(|error| panic!("GET {target}: {error}")) {
                TableMessage::Rows { rows: page, partial, .. } => {
                    assert!(!partial, "GET {target}: more than one page");
                    rows.extend(page);
                }
                TableMessage::Resync { reason } => panic!("GET {target}: resync: {reason}"),
                _ => {}
            }
        }
        rows
    }

    /// A watch of the table `table`, as an operator streams it from
    /// `/tables/{table}/rows?watch=true`.
    pub async fn watch_table(&self, table: &str) -> TableWatch {
        self.watch_table_as(table, &[]).await
    }

    /// [`Self::watch_table`] with more of the tables API's parameters, such as `where` and `count`.
    pub async fn watch_table_as(&self, table: &str, params: &[(&str, &str)]) -> TableWatch {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let (client, server) = tokio::net::UnixStream::pair().expect("socket pair");
        let mut client = Tracked::new(client);
        let serving = tokio::spawn(super::front_door::serve_http_stream(server, self.main_http.clone()));
        let params: String = params.iter().map(|(name, value)| format!("&{name}={}", flotilla_address::encode(value))).collect();
        let request = format!(
            "GET /tables/{table}/rows?namespace={NAMESPACE}&limit=10000&watch=true{params} HTTP/1.1\r\nHost: flotilla.local\r\nAccept: application/x-ndjson\r\n\r\n"
        );
        client.write_all(request.as_bytes()).await.expect("send request");
        let mut body = tokio::io::BufReader::new(client);
        let mut head = String::new();
        loop {
            let mut line = String::new();
            tokio::time::timeout(WAIT, body.read_line(&mut line)).await.expect("response head in time").expect("read response head");
            if line == "\r\n" || line.is_empty() {
                break;
            }
            head.push_str(&line.to_ascii_lowercase());
        }
        assert!(head.starts_with("http/1.1 200"), "GET /tables/{table}/rows?watch=true: {head}");
        let chunked = head.lines().any(|line| line.starts_with("transfer-encoding:") && line.contains("chunked"));
        TableWatch { body, chunked, buffer: Vec::new(), serving }
    }

    /// Wait until some row of `table` satisfying `condition` also satisfies
    /// `done`, and return it. It reads again at each change the table's watch streams and each
    /// change the fleet records, and fails with the table's last rows.
    pub fn wait_row<'a>(&'a self, what: &'a str, table: &'a str, condition: &'a str, done: impl Fn(&Row) -> bool + 'a) -> Wait<'a, Row> {
        Wait::new(async move |deadline| {
            let mut changes = self.changes().table(table).await;
            loop {
                let mut rows = self.rows(table, condition).await;
                if let Some(found) = rows.iter().position(&done) {
                    return rows.swap_remove(found);
                }
                if changes.next(deadline).await.is_none() {
                    panic!("no {table} row reached {what}; last rows where {condition:?}: {}; fleet: {:?}", shown(&rows), self.counts());
                }
            }
        })
    }

    /// Wait until some row of engine table `table` satisfying `held` has reached
    /// `state`, read from the kind's log rather than its current rows: the fleet
    /// can move a record past a state between two reads. Returns the row as it
    /// now is. It reads again at each change the table's watch streams, as each entry its log
    /// gains changes its rows, and fails with the held rows and the log's last entries.
    pub fn wait_reached<'a>(&'a self, what: &'a str, table: &'a str, state: &'a str, held: impl Fn(&Row) -> bool + 'a) -> Wait<'a, Row> {
        let name = |row: &Row| row.get("resource.name").or_else(|| row.get("name")).and_then(serde_json::Value::as_str).map(str::to_owned);
        Wait::new(async move |deadline| {
            let mut changes = self.changes().table(table).await;
            loop {
                let mut rows: Vec<Row> = self.rows(table, "").await.into_iter().filter(&held).collect();
                let log = self.rows(&format!("{table}.log"), "").await;
                let reached = |row: &Row| {
                    log.iter().any(|entry| name(entry) == name(row) && entry.get("to").and_then(serde_json::Value::as_str) == Some(state))
                };
                if let Some(found) = rows.iter().position(reached) {
                    return rows.swap_remove(found);
                }
                if changes.next(deadline).await.is_none() {
                    let last = &log[log.len().saturating_sub(20)..];
                    panic!(
                        "no {table} row reached {what}; held rows: {}; last log entries: {}; fleet: {:?}",
                        shown(&rows),
                        shown(last),
                        self.counts()
                    );
                }
            }
        })
    }

    /// Wait until the log of engine table `table` holds record `name`'s move into `state`. A
    /// record that has retired is no row of its table any more, so only its log says so. It
    /// reads again at each change the table's watch streams.
    pub fn wait_logged<'a>(&'a self, table: &'a str, name: &'a str, state: &'a str) -> Wait<'a, ()> {
        let text = |entry: &Row, field: &str| entry.get(field).and_then(serde_json::Value::as_str).map(str::to_owned);
        Wait::new(async move |deadline| {
            let mut changes = self.changes().table(table).await;
            loop {
                let log = self.rows(&format!("{table}.log"), "").await;
                let entries: Vec<&Row> = log.iter().filter(|entry| text(entry, "name").as_deref() == Some(name)).collect();
                if entries.iter().any(|entry| text(entry, "to").as_deref() == Some(state)) {
                    return;
                }
                if changes.next(deadline).await.is_none() {
                    panic!("{table} {name} reached no {state}; its log entries: {}; fleet: {:?}", shown(&entries), self.counts());
                }
            }
        })
    }

    /// What wakes a wait: the changes the fleet records, and those of what the wait reads.
    fn changes(&self) -> ChangesBuilder<'_> {
        ChangesBuilder { daemon: self }
    }

    /// The environment vendors: what a test does as the vendor is all the
    /// daemon learns of it.
    pub fn vendor(&self) -> &DummyVendor {
        self.fleet.vendor()
    }

    /// Re-run the checks of the change request `role`'s crew in convoy `convoy` opened, as a
    /// person does on the dummy forge. False when it opened none.
    pub fn rerun_checks(&self, convoy: &str, role: &str) -> bool {
        self.fleet.rerun_checks(convoy, role)
    }

    /// End the process of `role`'s crew in convoy `convoy`, as a crashed harness's ends. False
    /// when no such crew runs.
    pub fn end_crew(&self, convoy: &str, role: &str) -> bool {
        self.fleet.end_crew(convoy, role)
    }

    /// Lose the session of `role`'s crew in convoy `convoy` from its pool, as a cleat daemon that
    /// no longer has it does. False when no such crew runs.
    pub fn lose_crew(&self, convoy: &str, role: &str) -> bool {
        self.fleet.lose_crew(convoy, role)
    }

    /// What the fakes counted.
    pub fn counts(&self) -> DummyFleetSnapshot {
        self.fleet.snapshot()
    }

    /// The first refusals the crews' commands met, as the fleet kept them.
    pub fn command_error_samples(&self) -> Vec<String> {
        self.fleet.command_error_samples()
    }

    /// The dummy catalog, applied as an operator applies one: a Fleet project
    /// and its designation, which lists this host as the fleet's one home, the
    /// forge, repository, kinds and workflows.
    async fn seed(&self) {
        let host = self.list::<Host>().await.into_iter().next().expect("local host").metadata.name;
        let config = self.fleet.config();
        let home = match &self.composition.tender {
            Some(tender) => tender.identity().await.fingerprint.0,
            None => catalog::NO_TENDER_HOME.to_owned(),
        };
        // The documents an operator applies to a real daemon (`dummy-fleet-catalog`).
        let documents = catalog::documents(
            &config.forge_service_url,
            &host,
            config.agent.long_runner_turns,
            self.daemon.fleet_name().unwrap_or("lab"),
            &[home],
        )
        .expect("dummy catalog");
        for catalog::CatalogDocument { kind, name, document } in documents {
            let applied = self.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
            assert!(matches!(applied, CommandValue::ResourceObject(_)), "apply {kind} {name}: {applied:?}");
        }
        self.apply::<FulfilmentKind>(DUMMY_CLOUD_FULFILMENT_KIND, catalog::cloud_fulfilment_kind()).await;
        let key = catalog::repository(&catalog::forge(&config.forge_service_url)).expect("dummy repository").key().to_string();
        let resolved = |repository: &ResourceObject<Repository>| {
            repository.metadata.name == key && repository.status.as_ref().is_some_and(|status| status.default_branch.is_some())
        };
        self.wait("a resolved default branch", resolved).await;
        if self.composition.host_direct {
            // A host running the fleet's crews itself has no container vendor; its host-direct
            // kind admits once its host observes the crew pool there.
            let pooled = |host: &ResourceObject<Host>| {
                host.status.as_ref().is_some_and(|status| {
                    status
                        .fulfilment_facts
                        .iter()
                        .any(|(kind, facts)| kind.starts_with("host-direct-") && facts.crew_pool_missing == Some(false))
                })
            };
            self.wait("the host-direct kind's crew pool", pooled).await;
            return;
        }
        // Admission places a literal image only once its host has probed the image's harnesses.
        let probed = |host: &ResourceObject<Host>| {
            host.status.as_ref().is_some_and(|status| {
                [DUMMY_FULFILMENT_KIND, DUMMY_FEEDER_FULFILMENT_KIND]
                    .iter()
                    .all(|kind| status.fulfilment_facts.get(*kind).is_some_and(|facts| facts.harnesses.contains_key(DUMMY_AGENT_ADAPTER)))
            })
        };
        self.wait("the dummy kinds' harness", probed).await;
    }
}

/// A daemon that was stopped over its store: [`TestDaemon::stop`] without the restart's second half.
pub struct StoppedDaemon {
    fleet: Arc<DummyFleet>,
    composition: Composition,
    dispatched: AtomicU64,
    dir: HostDir,
    node: flotilla_protocol::NodeId,
}

impl StoppedDaemon {
    /// The environment vendors, which run on while the daemon does not.
    pub fn vendor(&self) -> &DummyVendor {
        self.fleet.vendor()
    }

    /// Put this build in the place of the older one the daemon ran as, as a fleet update does.
    pub fn update(mut self) -> Self {
        self.composition.older = None;
        self
    }

    /// Start the daemon again over the same store, as a process restart does.
    pub async fn start(self) -> TestDaemon {
        let Self { fleet, composition, dispatched, dir, node } = self;
        let config = Arc::new(ConfigStore::with_base(dir.path().join("config")));
        let mut discovery = discovery(&dir, &composition);
        fleet.install(&mut discovery);
        prefer_fleet_pool(&mut discovery, &composition);
        let (process, daemon, runtime, front_door, unanswering, main_http) = compose(&composition, config, discovery, &dir).await;
        assert_eq!(daemon.node_id(), &node, "restart preserves the daemon's identity");
        let operator = Operator::connect(&daemon, &main_http).await;
        let ending = Ending::of(&daemon, dir.path().join("config"));
        TestDaemon {
            ending,
            process,
            daemon,
            fleet,
            runtime: Some(runtime),
            front_door,
            unanswering,
            main_http,
            operator,
            composition,
            dispatched,
            dir,
        }
    }
}

/// A daemon's main socket, served until dropped.
pub struct MainSocket(std::path::PathBuf, tokio::task::JoinHandle<()>);

impl Drop for MainSocket {
    fn drop(&mut self) {
        self.1.abort();
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Two linked daemons; dropping it unlinks them.
pub struct Linked {
    topology: super::server::InMemoryRequestTopology,
}

impl Linked {
    /// Hold back, at the second daemon [`TestDaemon::link`] was given, what `home` commits from
    /// now on: its change stream's rounds are fetched but not installed until [`Linked::release`].
    pub fn hold(&self, home: &str) {
        self.topology.follower_stream_holds.hold(home);
    }

    pub fn release(&self, home: &str) {
        self.topology.follower_stream_holds.release(home);
    }
}

/// The decided store's lock, held by [`TestDaemon::hold_store`] until released or dropped.
pub struct StoreHold {
    store: Arc<flotilla_engine_store::store::StoreHandle>,
    release: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl StoreHold {
    /// Let the lock go once `writers` wait for it at once, as the store tells each arriving:
    /// what the runtime runs meanwhile reaches the lock and waits there.
    pub async fn release_once_waiting(self, writers: u64) {
        self.store.waiting_for(writers).await;
    }
}

impl Drop for StoreHold {
    fn drop(&mut self) {
        drop(self.release.take());
        if let Some(thread) = self.thread.take() {
            thread.join().expect("the store's holder");
        }
    }
}

/// A table watch over the daemon's local HTTP surface; dropping it disconnects.
pub struct TableWatch {
    body: tokio::io::BufReader<Tracked<tokio::net::UnixStream>>,
    chunked: bool,
    /// Bytes read past the last whole message.
    buffer: Vec<u8>,
    serving: tokio::task::JoinHandle<()>,
}

impl Drop for TableWatch {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

impl TableWatch {
    /// The next message, within the usual wait.
    pub async fn next(&mut self) -> TableMessage {
        let next = tokio::time::timeout(WAIT, self.read()).await.expect("a table message in time");
        next.expect("the table watch ended")
    }

    /// The next message; none once the watch ends.
    async fn read(&mut self) -> Option<TableMessage> {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt};
        loop {
            if let Some(end) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=end).collect();
                if line.len() > 1 {
                    return Some(serde_json::from_slice(&line).unwrap_or_else(|error| panic!("table message: {error}")));
                }
                continue;
            }
            let mut data = Vec::new();
            if self.chunked {
                let mut size = String::new();
                if self.body.read_line(&mut size).await.ok()? == 0 {
                    return None;
                }
                let size = usize::from_str_radix(size.split(';').next().unwrap_or_default().trim(), 16).expect("chunk size");
                if size == 0 {
                    return None;
                }
                data.resize(size + 2, 0);
                self.body.read_exact(&mut data).await.ok()?;
                data.truncate(size);
            } else if self.body.read_until(b'\n', &mut data).await.ok()? == 0 {
                return None;
            }
            self.buffer.extend(data);
        }
    }
}

/// Opens what wakes a wait: each change the fleet records, and, once opened, each change to what
/// the wait reads, as the daemon publishes it.
struct ChangesBuilder<'a> {
    daemon: &'a TestDaemon,
}

impl<'a> ChangesBuilder<'a> {
    /// And each change to a `T`, as `flotilla watch` streams them.
    async fn kind<T: Resource>(self) -> Changes<'a, ()> {
        let resources = self.daemon.operator.resources.clone();
        let watched = watch_kind::<T>(&resources).await;
        let wakes = futures::stream::unfold((resources, watched), |(resources, mut watched)| async move {
            loop {
                let Some(watch) = watched.as_mut() else {
                    // An ended watch opens again, and its opening reads anew what changed between.
                    watched = Some(watch_kind::<T>(&resources).await?);
                    return Some(((), (resources, watched)));
                };
                match watch.next().await {
                    Ok(Some(_)) => return Some(((), (resources, watched))),
                    Ok(None) | Err(_) => watched = None,
                }
            }
        });
        self.with(wakes.boxed())
    }

    /// And each change that may read a convoy differently.
    fn convoys(self) -> Changes<'a, CrewChange> {
        let changes = crew_changes::changes(self.daemon.daemon.lifecycle_reads());
        self.with(changes)
    }

    /// And each change to the rows of `table`, as its watch streams them.
    async fn table(self, table: &str) -> Changes<'a, ()> {
        let watch = self.daemon.watch_table(table).await;
        let wakes = futures::stream::unfold(watch, |mut watch| async move { watch.read().await.map(|_| ((), watch)) });
        self.with(wakes.boxed())
    }

    fn with<T>(self, read: futures::stream::BoxStream<'a, T>) -> Changes<'a, T> {
        Changes { fleet: self.daemon.fleet.changes(), read }
    }
}

/// A watch of every `T`, as `flotilla watch` opens one; none when the daemon refuses it.
async fn watch_kind<T: Resource>(resources: &ResourceClient) -> Option<ResourceWatch> {
    let request = ResourceWatchRequest::builder().kind(T::API_PATHS.kind.into()).namespace(NAMESPACE.into()).include_replicas(true).build();
    resources.watch(request).await.ok()
}

/// The changes a wait wakes at: those the fleet records, and each `T` of what the wait reads.
struct Changes<'a, T> {
    fleet: watch::Receiver<u64>,
    read: futures::stream::BoxStream<'a, T>,
}

impl<T> Changes<'_, T> {
    /// Waits for the next change, taking every other already made with it: those of what the wait
    /// reads, none when only the fleet recorded one. `None` when the virtual `deadline` comes first.
    async fn next(&mut self, deadline: tokio::time::Instant) -> Option<Vec<T>> {
        let Self { fleet, read } = self;
        let mut changed = Vec::new();
        let recorded = async {
            if fleet.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            () = recorded => {}
            Some(change) = read.next() => changed.push(change),
            () = tokio::time::sleep_until(deadline) => return None,
        }
        while let Some(Some(change)) = read.next().now_or_never() {
            changed.push(change);
        }
        fleet.mark_unchanged();
        Some(changed)
    }
}

fn shown(value: &(impl serde::Serialize + ?Sized)) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|error| format!("<{error}>"))
}

/// A resource as the wire carries it, in its `apiVersion`/`kind` form.
fn decode<T: Resource>(object: serde_json::Value) -> ResourceObject<T> {
    let object: K8sResourceObject<T> =
        serde_json::from_value(object).unwrap_or_else(|error| panic!("decode {}: {error}", T::API_PATHS.kind));
    ResourceObject { metadata: object.metadata.into(), spec: object.spec, status: object.status }
}

/// A wait. Awaiting it returns what it waited for, or panics with the last
/// state it saw.
type WaitFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + 'a>>;

pub struct Wait<'a, T> {
    run: Box<dyn FnOnce(tokio::time::Instant) -> WaitFuture<'a, T> + 'a>,
}

impl<'a, T: 'a> Wait<'a, T> {
    fn new(run: impl AsyncFnOnce(tokio::time::Instant) -> T + 'a) -> Self {
        Self { run: Box::new(move |deadline| Box::pin(run(deadline))) }
    }
}

impl<'a, T: 'a> std::future::IntoFuture for Wait<'a, T> {
    type Output = T;
    type IntoFuture = WaitFuture<'a, T>;

    fn into_future(self) -> Self::IntoFuture {
        (self.run)(tokio::time::Instant::now() + WAIT)
    }
}

/// The caller the operator's requests are counted for, here and in the store's holds.
pub const OPERATOR: &str = "test operator";

/// The operator's connection: a framed client session served by the
/// daemon's request dispatcher, as its socket serves one a
/// process of the operator's.
struct Operator {
    client: Arc<SocketDaemon>,
    resources: ResourceClient,
    _shutdown: watch::Sender<bool>,
    session: tokio::task::JoinHandle<()>,
    /// What the session's requests read, and the writes refused them, by kind.
    reads: Arc<CallerReads>,
    /// The tokens of the commits the session's requests made.
    written: Written,
}

impl Drop for Operator {
    fn drop(&mut self) {
        self.session.abort();
    }
}

impl Operator {
    async fn connect(daemon: &Arc<InProcessDaemon>, http: &MainHttp) -> Self {
        let (client_session, server_session) = flotilla_transport::message::message_session_pair();
        let (shutdown, _) = watch::channel(false);
        // The session is served as the operator's own caller, so what its requests read and
        // write, and the work they spawn, is told apart from the daemon's other callers.
        let (reads, written) = (Arc::new(CallerReads::named(OPERATOR)), Written::new());
        let serving = written.collecting(super::front_door::serve_session(server_session, Arc::clone(daemon), http.commands()));
        let session = tokio::spawn(attributed(Arc::clone(&reads), serving));
        let client = SocketDaemon::from_session_stateful(client_session).await.expect("client handshake");
        let resources = ResourceClient::new(Arc::clone(&client) as Arc<dyn DaemonHandle>);
        Self { client, resources, _shutdown: shutdown, session, reads, written }
    }

    /// Send `action` and return its value, as `flotilla` does for each command.
    async fn execute(&self, action: CommandAction, repository: Option<RepoSelector>) -> CommandValue {
        self.execute_command(flotilla_protocol::Command::builder().action(action).maybe_context_repo(repository).build()).await
    }

    /// Send `command` and return its value.
    async fn execute_command(&self, command: flotilla_protocol::Command) -> CommandValue {
        if command.action.is_query() {
            return self
                .client
                .execute_query(command, uuid::Uuid::new_v4())
                .await
                .unwrap_or_else(|message| CommandValue::Error { message });
        }
        let mut events = self.client.subscribe();
        let id = match self.client.execute(command).await {
            Ok(id) => id,
            Err(message) => return CommandValue::Error { message },
        };
        tokio::time::timeout(WAIT, async {
            loop {
                match events.recv().await {
                    Ok(DaemonEvent::CommandFinished { command_id, result, .. }) if command_id == id => return result,
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => panic!("the daemon closed before command {id} finished"),
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("command {id} never finished"))
    }
}

/// One GET over a connection served by `http`, the daemon's own main socket router, as the main
/// socket serves the operator's process: the status and the de-chunked body.
async fn local_get(http: &MainHttp, target: &str) -> (u16, Vec<u8>) {
    local_get_as(http, target, "application/x-ndjson").await
}

/// [`local_get`], accepting `accept`.
async fn local_get_as(http: &MainHttp, target: &str, accept: &str) -> (u16, Vec<u8>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (client, server) = tokio::net::UnixStream::pair().expect("socket pair");
    let mut client = Tracked::new(client);
    let serving = tokio::spawn(super::front_door::serve_http_stream(server, http.clone()));
    let request = format!("GET {target} HTTP/1.1\r\nHost: flotilla.local\r\nAccept: {accept}\r\nConnection: close\r\n\r\n");
    client.write_all(request.as_bytes()).await.expect("send request");
    let mut response = Vec::new();
    tokio::time::timeout(WAIT, client.read_to_end(&mut response)).await.expect("response in time").expect("read response");
    serving.abort();
    let split = response.windows(4).position(|window| window == b"\r\n\r\n").expect("response head");
    let head = String::from_utf8_lossy(&response[..split]).to_ascii_lowercase();
    let mut body = response[split + 4..].to_vec();
    let status = head.split_whitespace().nth(1).and_then(|code| code.parse().ok()).expect("status code");
    if head.lines().any(|line| line.starts_with("transfer-encoding:") && line.contains("chunked")) {
        let mut chunked = body.as_slice();
        let mut plain = Vec::new();
        loop {
            let end = chunked.windows(2).position(|window| window == b"\r\n").expect("chunk size");
            let size =
                String::from_utf8_lossy(&chunked[..end]).split(';').next().map(str::trim).map(|size| usize::from_str_radix(size, 16));
            let size = size.expect("chunk size").expect("chunk size");
            chunked = &chunked[end + 2..];
            if size == 0 {
                break;
            }
            plain.extend_from_slice(&chunked[..size]);
            chunked = &chunked[size + 2..];
        }
        body = plain;
    }
    (status, body)
}
