//! Load harness for the dummy fleet (#3206): today's control plane as a
//! `FleetTarget`. Each home is a full in-process daemon composed as `flotillad`
//! composes one (SQLite store, `DaemonRuntime` at production cadences, the
//! dummy fleet installed through the composition-root switch); several homes
//! replicate through their front doors, served on in-memory Bindings.
//!
//! `load_driver_smoke` runs a few convoys in CI. `load_baseline` is ignored by
//! default and measures a configured run:
//!
//! ```sh
//! FLOTILLA_LOAD_RUNNING=1000 FLOTILLA_LOAD_DAEMONS=1 FLOTILLA_LOAD_WINDOW_SECS=1800 \
//! FLOTILLA_LOAD_REPORT=/tmp/load-1000 \
//!   buck2 run -c flotilla.release=true //flotilla:flotilla-daemon-test-dummy_fleet_load -- load_baseline --ignored --nocapture
//! ```
//!
//! `FLOTILLA_LOAD_WARMUP_ENDED` defaults to the running count; `MAX_RAMP_SECS`
//! bounds warm-up too. `FLOTILLA_LOAD_DRAIN_SECS` (900) stops admissions then
//! waits for outcomes and cleanup. `FLOTILLA_LOAD_UNCHANGED_SECS` (600) bounds
//! progress independently of production stall timers. `FLOTILLA_LOAD_TIMELINE=true`
//! logs semantic changes and retains them in JSON; `FLOTILLA_LOAD_DUMP_UNFINISHED`
//! (true) prints the post-drain tail. Both Markdown and JSON retain tail ages.
//!
//! `FLOTILLA_LOAD_TRACE=1` records each write the store refused because a record its step read
//! moved, controller errors/restarts and slow Message
//! receipt timestamps, including the durable submission instant, to stderr.
//!
//! `FLOTILLA_LOAD_DIR` keeps the homes in that directory (a short path: their sockets are in it)
//! and starts over those already there, so one run fills a store and the next measures over it.
//! Of several homes only the first owns the dummy forge, and in-memory doors carry no branch
//! lookups to it, so set `FLOTILLA_LOAD_DISPATCH_HOMES=1`: the rest follow it, as a host with few
//! crews does. Give each run names of its own with `FLOTILLA_LOAD_NAMES`. `FLOTILLA_LOAD_CLIENTS=true` has
//! clients follow every home's queries and, every 15 s, read its `FLOTILLA_LOAD_TABLES`
//! (comma separated), and the process's memory is printed: in use, freed but held, resident.
//! `FLOTILLA_LOAD_ALLOCATIONS=1` runs under the subscriber `flotillad` installs, its log thrown
//! away, and prints what each operation allocated and the most it held at once, as `flotilla
//! allocations` does.
//!
//! `FLOTILLA_LOAD_EDGES` runs parts of flotillad that `[dummy_fleet]` replaces for real: any of
//! `session_logs`, `github`, `vessels` and `terminals`, separated by commas (see [`edges`]). It
//! holds for every run here, though only `load_edges` has its convoys on GitHub's change requests:
//! they stay open, and a convoy on one never completes as `load_baseline`'s must. `load_edges` measures what each adds, in about a minute:
//!
//! ```sh
//! buck2 run -c flotilla.release=true //flotilla:flotilla-daemon-test-dummy_fleet_load -- load_edges --ignored --nocapture
//! ```
//!
//! `load_relay` compares what flotillad asks of GitHub, and how soon it knows of a change, with
//! flotilla.work's relay and without it, in 25 minutes (see [`relay_costs`]).
//!
//! Each home seeds the designated fleet project its roles live under. Turn
//! delivery is timed from each engine Message's creation entry to the
//! AgentSession receipt edge about it, followed on the decided store's log.
//!
//! `FLOTILLA_LOAD_MAX_VESSELS` caps each home's vessels, which has its checks count the slots free;
//! set it above what the run holds.
//!
//! `FLOTILLA_LOAD_MAX_RESIDENT_GIB` stops admitting convoys once the process
//! holds that much memory, so a plan the host cannot hold reports how far it
//! got. Progress lines every 30 s survive a run the host kills.
//!
//! Dirty-run JSON includes the full tracked `git diff HEAD`; inspect it before
//! sharing a report, or run from a clean commit to omit the diff.
//!
//! This is its own test target: it reads the process's resident memory, which
//! other tests in a shared binary would distort.
//!
//! It measures real throughput, latency and memory on a multi-thread runtime, so every
//! wait, deadline and timestamp in it reads the real clock by design.

mod edge_costs;
mod edges;
mod relay_costs;

use edges::Installed;
use flotilla_resources::convoy_reads::ConvoyRead;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    future::Future,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use chrono::Utc;
use flotilla_config::{ConfigStore, DaemonConfig};
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon::{
    dummy_fleet::install_dummy_fleet,
    runtime::{DaemonRuntime, RuntimeOptions},
    server::{EnvironmentFrontDoor, HookEndpoint},
};
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_daemon_testkit::server::{spawn_in_memory_request_mesh_with_replication_metrics, InMemoryRequestMesh};
use flotilla_discovery_testkit::fake_discovery_with_host_directories;
use flotilla_dummy_fleet::{
    catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND},
    CrewScript, DummyFleet, DUMMY_AGENT_ADAPTER,
};
use flotilla_engine_messages::inbox_view::InboxView;
use flotilla_engine_store::stream::{Frame, Service};
use flotilla_load_driver::{ConvoyObservation, ConvoyState, FleetTarget, HomeSample, LoadPlan, TargetSample};
use flotilla_observation::forge_observation::NO_READY_FORGE_OBSERVER;
use flotilla_protocol::{commands::CommandValue, CommandAction, HostName, QueryCursor, QueryId};
use flotilla_provisioning::stored::{definition::FleetDesignationDefinition, project::ProjectDefinition};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    checkout_records::Launches,
    convoy_reads,
    crew_changes::{self, CrewChange},
    crew_sessions,
    lifecycle_reads::LifecycleReads,
    vessel_reads, ConvoyPhase, Host, Message, ReadWatchEvent, Repository,
};
use flotilla_schema::{Cause, CodeEnum, Kind as _, KindCode, KindSpec};
use flotilla_state_machines::machines::{agent_session::AgentSessionEdgeKind, message::MessageSpec};
use flotilla_store::keyed_table::{KeyedRead, KeyedTable, Selection};
use flotilla_store::load_metrics::{attributed, caller, callers, inherit, LatencyHistogram, ReplicationLoadMetrics};
use flotilla_test_support::TestDir;
use futures::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::task::AbortOnDropHandle;

const NAMESPACE: &str = "flotilla";

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

/// What each home's watches maintain: the driver's convoys by name, and the
/// latencies of turn delivery and of convoys replicated here.
#[derive(Default)]
struct HomeView {
    convoys: Mutex<HashMap<String, (String, ConvoyObservation)>>,
    /// Where each open convoy is: its phase and its crews' work phases.
    places: Mutex<HashMap<String, String>>,
    changes: Mutex<Vec<ConvoyObservation>>,
    observer_failure_sightings: AtomicU64,
    turn_delivery: LatencyHistogram,
    replication_lag: LatencyHistogram,
}

/// Admission instants of every home's convoys, by resource name; a replica's
/// arrival elsewhere is measured against them.
type Admissions = Arc<Mutex<HashMap<String, tokio::time::Instant>>>;

struct Home {
    daemon: Arc<InProcessDaemon>,
    fleet: Arc<DummyFleet>,
    runtime: DaemonRuntime,
    database: PathBuf,
    operator: Operator,
    /// Ends the environment sockets' connections when the home goes.
    _front_door: tokio::sync::watch::Sender<bool>,
    replication: Arc<ReplicationLoadMetrics>,
    view: Arc<HomeView>,
    _clients: Vec<AbortOnDropHandle<()>>,
    /// Last: what is outside the home ends once the home has let go of it.
    edges: Installed,
}

struct InProcessFleet {
    homes: Vec<Home>,
    /// Refuse dispatches once the process holds this much resident memory.
    memory_limit: Option<u64>,
    calls: Calls,
    _mesh: Option<InMemoryRequestMesh>,
    _clients: Vec<AbortOnDropHandle<()>>,
    /// None for homes kept after the run.
    _dir: Option<TestDir>,
}

/// The driver's calls into the target that have not returned, so a run past its
/// deadline names the call it waits on.
#[derive(Default)]
struct Calls {
    next: AtomicU64,
    open: Mutex<BTreeMap<u64, (String, std::time::Instant)>>,
}

struct Call<'a>(&'a Calls, u64);

impl Calls {
    fn begin(&self, what: String) -> Call<'_> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.open.lock().expect("calls").insert(id, (what, std::time::Instant::now()));
        Call(self, id)
    }

    fn describe(&self) -> Vec<String> {
        self.open.lock().expect("calls").values().map(|(what, at)| format!("{what} for {:.1}s", at.elapsed().as_secs_f64())).collect()
    }
}

impl Drop for Call<'_> {
    fn drop(&mut self) {
        self.0.open.lock().expect("calls").remove(&self.1);
    }
}

/// Fails a run that hangs where the driver's deadline cannot reach it (start-up,
/// or dropping the fleet and the runtime), naming the phase it hangs in.
struct Watchdog {
    phase: Arc<Mutex<&'static str>>,
    _running: std::sync::mpsc::Sender<()>,
}

impl Watchdog {
    fn start(limit: Duration) -> Self {
        let phase = Arc::new(Mutex::new("start"));
        let (running, stopped) = std::sync::mpsc::channel::<()>();
        let watched = Arc::clone(&phase);
        std::thread::spawn(move || {
            if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(limit) {
                eprintln!("still running after {limit:?}, in phase: {}", watched.lock().expect("phase"));
                std::process::abort();
            }
        });
        Self { phase, _running: running }
    }

    fn enter(&self, phase: &'static str) {
        *self.phase.lock().expect("phase") = phase;
    }

    /// Keeps watching past the test body, through the drops that follow it.
    fn outlive(self, phase: &'static str) {
        self.enter(phase);
        std::mem::forget(self);
    }
}

/// How long the report waits on each read it makes of a home.
const REPORT_READ: Duration = Duration::from_secs(10);

fn state_of(phase: ConvoyPhase) -> ConvoyState {
    match phase {
        ConvoyPhase::Landed => ConvoyState::Delivered,
        ConvoyPhase::Abandoned => ConvoyState::Abandoned,
        ConvoyPhase::Failed => ConvoyState::Failed,
        _ => ConvoyState::Open,
    }
}

async fn start_home(root: &std::path::Path, index: usize, dummy_fleet: &str, options: RuntimeOptions, admissions: Admissions) -> Home {
    let config_dir = root.join(format!("home-{index}"));
    std::fs::create_dir_all(&config_dir).expect("config dir");
    let cap = std::env::var("FLOTILLA_LOAD_MAX_VESSELS").map(|cap| format!("max_vessels = {cap}\n")).unwrap_or_default();
    let mut discovery = fake_discovery_with_host_directories(&config_dir);
    let edges = Installed::begin(&config_dir, &mut discovery);
    let settings = format!("machine_id = \"load-{index}\"\n{cap}\n[dummy_fleet]\n{dummy_fleet}\n{}", edges.configuration());
    std::fs::write(config_dir.join("daemon.toml"), settings).expect("daemon.toml");
    let config = Arc::new(ConfigStore::with_base(config_dir.clone()));
    let daemon_config: DaemonConfig = config.load_daemon_config().expect("daemon config");
    let fleet = install_dummy_fleet(&daemon_config, config.state_dir().as_path(), &mut discovery)
        .expect("dummy fleet state")
        .expect("dummy fleet configured");
    edges.install(&mut discovery).await;
    // The engine's decided store, which the daemon opens where flotillad opens it.
    let database = config.state_dir().as_path().join(flotilla_core::in_process::decided::ENGINE_STORE);
    let daemon = InProcessDaemon::new(vec![], Arc::clone(&config), discovery, HostName::new(format!("load-{index}"))).await;
    fleet.resume();
    // The crews reach the daemon through their environments' sockets and hook routes, as
    // flotillad's server serves them.
    let hooks = HookEndpoint::load(config.state_dir().as_path()).expect("hook key");
    let (front_door, shutdown) = tokio::sync::watch::channel(false);
    let directory = flotilla_protocol::DaemonHostPath::new(config_dir.join("env"));
    let environments = EnvironmentFrontDoor::for_daemon(&daemon, hooks.clone(), directory, shutdown);
    let options = RuntimeOptions {
        namespace: NAMESPACE.into(),
        environment_sockets: Some(environments.socket_service()),
        hook_endpoint: Some(hooks),
        ..edges.options(options)
    };
    let runtime = DaemonRuntime::start_with_options(Arc::clone(&daemon), config, None, options).await.expect("runtime");
    environments.install_blob_store(Arc::clone(&runtime.blob_store)).expect("blob store");
    let reads = daemon.resource_reads();
    let operator = Operator(Arc::clone(&daemon) as Arc<dyn DaemonHandle>);
    let view = Arc::new(HomeView::default());
    let mut clients = Vec::new();
    // What the harness reads to seed and observe the fleet counts for it, apart from the fleet's own work.
    attributed(caller("load harness"), async {
        seed(&reads, &operator, fleet.config(), &crews_of(index)).await;
        watch_convoys(daemon.lifecycle_reads(), Arc::clone(&view), admissions);
        watch_messages(&reads, Arc::clone(&view)).await;
        clients = edges.watch(&daemon, &operator).await;
    })
    .await;
    let primitives = daemon.message_primitives();
    watch_engine_messages(Arc::clone(primitives.service()), Arc::clone(&view));
    Home {
        daemon,
        fleet,
        runtime,
        database,
        operator,
        _front_door: front_door,
        replication: Arc::default(),
        view,
        _clients: clients,
        edges,
    }
}

/// The driver's commands, sent as an operator's `flotilla` sends them: a query answers at once,
/// a command once it has finished.
struct Operator(Arc<dyn DaemonHandle>);

impl Operator {
    async fn execute(&self, action: CommandAction) -> Result<CommandValue, String> {
        let command = flotilla_protocol::Command::builder().action(action).build();
        if command.action.is_query() {
            return self.0.execute_query(command, uuid::Uuid::new_v4()).await;
        }
        flotilla_client::wait_for_command(&*self.0, command, |_| {}).await
    }
}

/// The FulfilmentKind home `index`'s crews run on. Homes read one another's definitions, and a kind
/// names the host its crews run on, so each home declares one of its own.
fn crews_of(index: usize) -> String {
    match index {
        0 => DUMMY_FULFILMENT_KIND.to_owned(),
        _ => format!("{DUMMY_FULFILMENT_KIND}-{index}"),
    }
}

/// Apply the dummy catalog as an operator applies it to a real daemon: the
/// documents `dummy-fleet-catalog` writes, through the resource-apply command.
async fn seed(reads: &ResourceReads, port: &Operator, config: &flotilla_config::dummy_fleet::DummyFleetConfig, crews: &str) {
    let host = reads.listed::<Host>().local(NAMESPACE).await.expect("hosts").into_iter().next().expect("local host");
    let mut documents = catalog::documents(
        &config.forge_service_url,
        &host.metadata.name,
        config.agent.long_runner_turns,
        "lab",
        &[catalog::NO_TENDER_HOME.to_owned()],
    )
    .expect("dummy catalog");
    let (workflow, mut governor) =
        catalog::standing_governor(&config.forge_service_url, CrewScript::Supervisor).expect("standing governor");
    governor.placement_policy = Some(crews.to_owned());
    documents.push(workflow);
    for catalog::CatalogDocument { kind, name, mut document } in documents {
        if name == DUMMY_FULFILMENT_KIND {
            document["metadata"]["name"] = crews.into();
        }
        let applied = port.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
        assert!(matches!(applied, Ok(CommandValue::ResourceObject(_))), "apply {kind} {name}: {applied:?}");
    }
    let declared = port.execute(catalog::declare_roles(catalog::FLEET_PROJECT, vec![governor])).await;
    assert!(matches!(declared, Ok(CommandValue::StandingRolesDeclared { .. })), "declare the governor: {declared:?}");
    let repository = catalog::repository(&catalog::forge(&config.forge_service_url)).expect("dummy repository");
    let repositories = reads.keyed::<Repository>();
    tokio::time::timeout(Duration::from_secs(60), async {
        while repositories
            .get(NAMESPACE, &repository.key().to_string())
            .await
            .ok()
            .and_then(|repository| repository.status?.default_branch)
            .is_none()
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the dummy forge resolves the default branch");
    // Admission places a literal image only once its host has probed the image's harnesses.
    let hosts = reads.keyed::<Host>();
    tokio::time::timeout(Duration::from_secs(60), async {
        while !hosts
            .get(NAMESPACE, &host.metadata.name)
            .await
            .ok()
            .and_then(|host| host.status)
            .is_some_and(|status| status.fulfilment_facts.get(crews).is_some_and(|facts| facts.harnesses.contains_key(DUMMY_AGENT_ADAPTER)))
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the dummy kind's harness is observed");
}

/// What people keep open on a home: a client following its queries, and one reading its tables
/// over its HTTP every 15 s.
fn clients(root: &std::path::Path, index: usize, home: &Home) -> Vec<AbortOnDropHandle<()>> {
    let socket = root.join(format!("home-{index}")).join("clients.sock");
    let _ = std::fs::remove_file(&socket);
    let listener = tokio::net::UnixListener::bind(&socket).expect("the clients' socket");
    let http = flotilla_daemon::server::MainHttp::for_daemon(&home.daemon, HookEndpoint::default());
    let served = tokio::spawn(flotilla_daemon_testkit::front_door::serve_http(listener, http));
    let daemon = Arc::clone(&home.daemon);
    let following = tokio::spawn(async move {
        let client = uuid::Uuid::new_v4();
        let _subscription = daemon.query_subscription(client);
        let cursors = [QueryId::Convoys { scope: None }, QueryId::Independents { scope: None }, QueryId::Checkouts { scope: None }]
            .map(|query| QueryCursor { query, since: None });
        let mut events = daemon.subscribe();
        drop(daemon.subscribe_queries(client, &cursors).await.expect("the client's queries"));
        while !matches!(events.recv().await, Err(tokio::sync::broadcast::error::RecvError::Closed)) {}
    });
    let tables = env_or("FLOTILLA_LOAD_TABLES", "convoy,convoys,vessel,message,agent_session,terminal_session".to_owned());
    let reading = tokio::spawn(async move {
        let began = tokio::time::Instant::now();
        let mut ticker = tokio::time::interval(Duration::from_secs(15));
        loop {
            ticker.tick().await;
            if index == 0 {
                println!("{}", memory(began.elapsed()));
            }
            for table in tables.split(',').filter(|table| !table.is_empty()) {
                let asked = tokio::time::Instant::now();
                let rows = read_http(&socket, &format!("/tables/{table}/rows")).await;
                let status = rows.lines().next().unwrap_or_default();
                println!("table home={index} {table} bytes={} in {:?}: {status}", rows.len(), asked.elapsed());
            }
        }
    });
    [served, following, reading].map(AbortOnDropHandle::new).into()
}

/// Runs `measured` on the threads flotillad runs on.
fn as_flotillad(measured: impl Future<Output = ()>) {
    flotilla_daemon::threads::runtime().expect("flotillad's runtime").block_on(measured);
}

/// What this process, every home of it, has allocated, holds freed and has resident: the figures
/// flotillad reports as `flotilla_heap_in_use_bytes`, `flotilla_heap_free_bytes` and
/// `flotilla_memory_resident_bytes`; and how many threads it has.
fn memory(at: Duration) -> String {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let of = |field| status.lines().find_map(|line| line.strip_prefix(field)).unwrap_or_default().trim();
    let heap = flotilla_heap::heap()
        .map(|heap| format!(" in_use={} MB free={} MB", heap.in_use / 1_000_000, heap.free / 1_000_000))
        .unwrap_or_default();
    format!("memory t={}s{heap} resident={} threads={}", at.as_secs(), of("VmRSS:"), of("Threads:"))
}

/// The answer to one HTTP GET of `target`, its head included.
async fn read_http(socket: &std::path::Path, target: &str) -> String {
    let mut stream = tokio::net::UnixStream::connect(socket).await.expect("the home's HTTP");
    let request = format!("GET {target} HTTP/1.1\r\nHost: flotilla.local\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.expect("request");
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.expect("answer");
    String::from_utf8_lossy(&answer).into_owned()
}

/// Track the driver's local convoys, and time replicas arriving from other homes.
fn watch_convoys(reads: Arc<dyn LifecycleReads>, view: Arc<HomeView>, admissions: Admissions) {
    let mut changes = crew_changes::changes(Arc::clone(&reads));
    tokio::spawn(inherit(async move {
        let mut replicated = HashSet::new();
        while let Some(change) = changes.next().await {
            // One that ended and retired is read by name, with how it ended.
            let changed = match (&change, change.convoy()) {
                (CrewChange::Every, _) => convoy_reads::listed(reads.as_ref()).map(|read| read.convoys),
                (_, Some(name)) => convoy_reads::get(reads.as_ref(), name).map(|convoy| convoy.into_iter().collect()),
                _ => continue,
            };
            for convoy in changed.expect("the changed convoys") {
                if convoy.here {
                    if let Some(stalled) = convoy.stalled() {
                        if stalled.evidence.contains(NO_READY_FORGE_OBSERVER) {
                            view.observer_failure_sightings.fetch_add(1, Ordering::Relaxed);
                            println!("observer_failure convoy={} evidence={}", convoy.launch.name, stalled.evidence);
                        }
                    }
                    admissions.lock().expect("admissions").entry(convoy.launch.name.clone()).or_insert_with(tokio::time::Instant::now);
                    let state = state_of(convoy.phase);
                    // An ended convoy's progress says why it ended, for an unexpected end's report.
                    let ending = if state.ended() {
                        let (message, disposition) = (convoy.message(), convoy.disposition());
                        format!(" message={message:?} disposition={disposition:?} work={:?} crew={:?}", convoy.work, convoy.crew)
                    } else {
                        String::new()
                    };
                    let observation = ConvoyObservation {
                        name: convoy.role().to_owned(),
                        state,
                        progress: format!("resource={} {}{ending}", convoy.launch.name, place_of(&convoy)),
                        stall: convoy.stalled().map(|stall| stall.evidence.clone()),
                        expects_stall: false,
                        expected_end: ConvoyState::Delivered,
                    };
                    if state == ConvoyState::Failed {
                        println!("convoy_failed {} {}", observation.name, observation.progress);
                    }
                    {
                        let mut convoys = view.convoys.lock().expect("convoys");
                        if convoys.get(convoy.role()).is_none_or(|(_, previous)| *previous != observation) {
                            view.changes.lock().expect("changes").push(observation.clone());
                        }
                        convoys.insert(convoy.role().to_owned(), (convoy.launch.name.clone(), observation));
                    }
                    let mut places = view.places.lock().expect("places");
                    if state.ended() {
                        places.remove(convoy.role());
                    } else {
                        places.insert(convoy.role().to_owned(), place_of(&convoy));
                    }
                } else if replicated.insert(convoy.launch.name.clone()) {
                    if let Some(admitted) = admissions.lock().expect("admissions").get(&convoy.launch.name) {
                        view.replication_lag.record(admitted.elapsed());
                    }
                }
            }
        }
    }));
}

/// Time each Message from creation until its receipt is recorded.
async fn watch_messages(reads: &ResourceReads, view: Arc<HomeView>) {
    let mut events = reads.listed::<Message>().watch(NAMESPACE).await.expect("message watch");
    tokio::spawn(inherit(async move {
        let mut delivered = HashSet::new();
        while let Some(event) = events.next().await {
            let Ok(ReadWatchEvent::Added(source) | ReadWatchEvent::Modified(source)) = event else { continue };
            let message = source.object;
            let Some(receipt) = message.status.as_ref().and_then(|status| status.resolved_receiver.as_ref()) else { continue };
            if delivered.insert(message.metadata.name.clone()) {
                let latency = receipt.delivered_at - message.metadata.creation_timestamp;
                view.turn_delivery.record(latency.to_std().unwrap_or_default());
                if latency >= chrono::Duration::seconds(5) {
                    tracing::info!(name = %message.metadata.name, receiver = %message.spec.receiver,
                        created_at = %message.metadata.creation_timestamp, submitted_at = ?message.status.as_ref().and_then(|s| s.submission.as_ref()).map(|s| s.started_at),
                        delivered_at = %receipt.delivered_at, latency_ms = latency.num_milliseconds(), "load slow message receipt");
                }
            }
        }
    }));
}

/// Time each engine Message from its creation entry to the
/// AgentSession receipt edge about it, following the decided store's log as a
/// peer does, so the measurement never lists the replica.
fn watch_engine_messages(service: Arc<Service>, view: Arc<HomeView>) {
    const MESSAGE: KindCode = <MessageSpec as KindSpec>::CODE;
    let receive = AgentSessionEdgeKind::Receive.code();
    tokio::spawn(async move {
        let mut cursor = None;
        // A message never received (an abandoned convoy's) stays here for the
        // rest of the run: bounded by the messages one run creates.
        let mut created = HashMap::new();
        loop {
            let round = tokio::task::spawn_blocking({
                let service = Arc::clone(&service);
                move || {
                    let mut frames = Vec::new();
                    let now = flotilla_schema::Timestamp::from_datetime(&Utc::now());
                    let next = service.serve(cursor, now, |bytes| {
                        frames.push(Frame::decode(bytes)?);
                        Ok(())
                    })?;
                    Ok::<_, flotilla_engine_store::store::StoreError>((next, frames))
                }
            })
            .await
            .map_err(|error| error.to_string())
            .and_then(|round| round.map_err(|error| error.to_string()));
            // A failed round is retried from the same cursor; a run whose log
            // never reads records no samples, which `load_baseline` refuses.
            let (next, frames) = match round {
                Ok(round) => round,
                Err(error) => {
                    tracing::warn!(%error, "load engine log round failed");
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    continue;
                }
            };
            cursor = Some(next);
            // A round sends each entry's change before it: the change holds the entry's time.
            let mut times = std::collections::HashMap::new();
            for frame in frames {
                let event = match frame {
                    Frame::Reason(change) => {
                        times.insert((change.home, change.seq), change.at);
                        continue;
                    }
                    Frame::Change(event) => event,
                    _ => continue,
                };
                let Some(&written) = times.get(&(event.home.clone(), event.change)) else { continue };
                match (&event.cause, &event.about) {
                    (Cause::Create, _) if event.kind == MESSAGE => {
                        created.insert(event.identity(), written);
                    }
                    (Cause::Edge { edge, .. }, Some(message)) if *edge == receive => {
                        if let Some(at) = created.remove(message) {
                            let micros = written.since(at).max(0);
                            view.turn_delivery.record(Duration::from_micros(micros as u64));
                            if micros >= 5_000_000 {
                                tracing::info!(name = %message.name, latency_ms = micros / 1000, "load slow engine message receipt");
                            }
                        }
                    }
                    _ => {}
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    });
}

fn place_of(convoy: &ConvoyRead) -> String {
    let mut place = format!("{:?}", convoy.phase);
    if convoy.stalled().is_some() {
        place.push_str(" · stalled");
    }
    let crews =
        convoy.crew.values().flat_map(|roles| roles.iter().map(|(role, work)| format!("{role} {:?}", work.phase))).collect::<Vec<_>>();
    if !crews.is_empty() {
        place.push_str(" · ");
        place.push_str(&crews.join(", "));
    }
    place
}

fn resident_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse::<u64>().ok().map(|kib| kib * 1024)
}

fn database_bytes(database: &std::path::Path) -> Option<u64> {
    let size = |path: PathBuf| std::fs::metadata(path).map(|metadata| metadata.len()).unwrap_or(0);
    let wal = PathBuf::from(format!("{}-wal", database.display()));
    database.exists().then(|| size(database.to_path_buf()) + size(wal))
}

impl InProcessFleet {
    /// `options` are each home's runtime options; the namespace is the fleet's.
    async fn start(homes: usize, dummy_fleet: &str, options: RuntimeOptions) -> Self {
        let kept = std::env::var_os("FLOTILLA_LOAD_DIR").map(PathBuf::from);
        let dir = kept.is_none().then(|| TestDir::new().expect("tempdir"));
        let root = kept.unwrap_or_else(|| dir.as_ref().expect("a directory of its own").path().to_path_buf());
        let admissions = Admissions::default();
        let mut started = Vec::with_capacity(homes);
        for index in 0..homes {
            started.push(start_home(&root, index, dummy_fleet, options.clone(), Arc::clone(&admissions)).await);
        }
        let mesh = if homes > 1 {
            let daemons = started.iter().map(|home| Arc::clone(&home.daemon)).collect();
            let metrics = started.iter().map(|home| Arc::clone(&home.replication)).collect();
            Some(spawn_in_memory_request_mesh_with_replication_metrics(daemons, metrics).await.expect("request mesh"))
        } else {
            None
        };
        let memory_limit = std::env::var("FLOTILLA_LOAD_MAX_RESIDENT_GIB")
            .ok()
            .and_then(|gib| gib.parse::<u64>().ok())
            .map(|gib| gib * 1024 * 1024 * 1024);
        let clients = match env_or("FLOTILLA_LOAD_CLIENTS", false) {
            true => started.iter().enumerate().flat_map(|(index, home)| clients(&root, index, home)).collect(),
            false => Vec::new(),
        };
        Self { homes: started, memory_limit, calls: Calls::default(), _mesh: mesh, _clients: clients, _dir: dir }
    }

    /// What is still open when a run outlives its deadline: the target calls in
    /// flight, each unsettled convoy's place and the provider artifacts it holds,
    /// the messages not yet received and what each controller loop is doing.
    async fn stuck_report(&self) -> String {
        let mut lines = vec![format!("target calls in flight: {:?}", self.calls.describe())];
        for (index, home) in self.homes.iter().enumerate() {
            lines.push(format!("home {index}: {:?}", home.fleet.snapshot()));
            let open = home
                .view
                .convoys
                .lock()
                .expect("convoys")
                .iter()
                .filter(|(_, (_, observation))| !observation.state.ended())
                .map(|(role, (resource, observation))| (role.clone(), resource.clone(), observation.clone()))
                .collect::<Vec<_>>();
            for (role, resource, observation) in open {
                lines.push(format!(
                    "  open {role}: {} stall={:?} holds {:?}",
                    observation.progress,
                    observation.stall,
                    home.fleet.remaining_for(&resource)
                ));
            }
            let messages = home.daemon.resource_reads().listed::<Message>();
            match tokio::time::timeout(REPORT_READ, messages.local(NAMESPACE)).await {
                Ok(Ok(list)) => {
                    let mut unreceived = BTreeMap::<String, u64>::new();
                    for message in &list {
                        if message.status.as_ref().is_none_or(|status| status.resolved_receiver.is_none()) {
                            *unreceived.entry(message.spec.receiver.to_string()).or_default() += 1;
                        }
                    }
                    lines.push(format!("  messages: {} listed; not received, by receiver: {unreceived:?}", list.len()));
                }
                Ok(Err(error)) => lines.push(format!("  messages unreadable: {error}")),
                Err(_) => lines.push(format!("  messages: the list did not answer within {REPORT_READ:?}")),
            }
            let snapshots = home.runtime.controller_metrics.snapshot();
            for (kind, activity) in home.runtime.controller_metrics.activity() {
                let Some(loop_) = snapshots.get(&kind) else { continue };
                lines.push(format!(
                    "  controller {kind}: wakes={} enqueued={} coalesced={} requeues={} failures={} parked={} queue_peak={} last_wake={:?} busy_for={:?}",
                    loop_.wakes,
                    loop_.enqueued,
                    loop_.enqueued_coalesced,
                    loop_.requeues,
                    loop_.failures,
                    loop_.parked,
                    loop_.queue_peak,
                    activity.last_wake,
                    activity.busy_for
                ));
            }
        }
        lines.join("\n")
    }
}

#[async_trait]
impl FleetTarget for InProcessFleet {
    /// The first `FLOTILLA_LOAD_DISPATCH_HOMES` homes, all by default; the rest only follow them.
    fn homes(&self) -> usize {
        env_or("FLOTILLA_LOAD_DISPATCH_HOMES", self.homes.len()).min(self.homes.len())
    }

    async fn dispatch(&self, index: usize, name: &str, mix: CrewMix) -> Result<(), String> {
        // Stop admitting before the process outgrows the host, so a run that
        // cannot reach its plan reports how far it got.
        if let (Some(limit), Some(resident)) = (self.memory_limit, resident_bytes()) {
            if resident >= limit {
                return Err(format!("resident memory limit reached ({} MiB)", limit / (1024 * 1024)));
            }
        }
        let _call = self.calls.begin(format!("dispatch {name}"));
        let home = &self.homes[index];
        match home.operator.execute(catalog::dispatch(name, mix.workflow_name(), &crews_of(index))).await? {
            CommandValue::ConvoyStarted { .. } => Ok(()),
            CommandValue::Error { message } => Err(message),
            other => Err(format!("unexpected admission result {other:?}")),
        }
    }

    async fn convoys(&self, home: usize) -> Result<Vec<ConvoyObservation>, String> {
        let convoys = self.homes[home].view.convoys.lock().expect("convoys");
        let mut observations = std::mem::take(&mut *self.homes[home].view.changes.lock().expect("changes"));
        observations.extend(convoys.values().map(|(_, observation)| observation.clone()));
        Ok(observations)
    }

    async fn abandon(&self, home: usize, name: &str, reason: &str) -> Result<(), String> {
        let _call = self.calls.begin(format!("abandon {name}"));
        let home = &self.homes[home];
        let resource = home.view.convoys.lock().expect("convoys").get(name).map(|(resource, _)| resource.clone());
        let resource = resource.ok_or_else(|| format!("convoy {name} is not known"))?;
        let action = CommandAction::ConvoyAbandon { namespace: Some(NAMESPACE.into()), name: resource, reason: reason.into() };
        match home.operator.execute(action).await? {
            CommandValue::Error { message } => Err(message),
            _ => Ok(()),
        }
    }

    async fn open_breakdown(&self) -> Result<std::collections::BTreeMap<String, u64>, String> {
        let mut breakdown = std::collections::BTreeMap::new();
        for home in &self.homes {
            for place in home.view.places.lock().expect("places").values() {
                *breakdown.entry(place.clone()).or_default() += 1;
            }
        }
        Ok(breakdown)
    }

    async fn audit(&self) -> Result<Vec<String>, String> {
        let _call = self.calls.begin("audit".into());
        let mut errors = Vec::new();
        for home in &self.homes {
            let snapshot = home.fleet.snapshot();
            if snapshot.command_errors != 0 {
                errors.push(format!("crew command errors: {} {:?}", snapshot.command_errors, home.fleet.command_error_samples()));
            }
            let ended = home
                .view
                .convoys
                .lock()
                .expect("convoys")
                .values()
                .filter(|(_, o)| o.state.ended())
                .map(|(resource, observation)| {
                    // Progress evidence is retired at the terminal observation;
                    // the final audit still checks for a later terminal stall.
                    if let Some(stall) = &observation.stall {
                        errors.push(format!("{resource}: terminal convoy retains a stall: {stall}"));
                    }
                    resource.clone()
                })
                .collect::<HashSet<_>>();
            for convoy in &ended {
                errors.extend(home.fleet.remaining_for(convoy).into_iter().map(|artifact| format!("{convoy}: {artifact}")));
            }
            let lifecycle = home.daemon.lifecycle_reads();
            for vessel in vessel_reads::listed(lifecycle.as_ref(), [])?.into_iter().filter(|vessel| vessel.here) {
                if ended.contains(&vessel.launch.convoy) {
                    errors.push(format!("{}: vessel {} remains", vessel.launch.convoy, vessel.name()));
                }
            }
            for terminal in crew_sessions::listed(lifecycle.as_ref())?.into_iter().filter(|terminal| terminal.here()) {
                if let Some(convoy) = terminal.convoy().filter(|convoy| ended.contains(*convoy)) {
                    errors.push(format!(
                        "{convoy}: session {} remains: {:?} {:?}",
                        terminal.name(),
                        terminal.state(),
                        terminal.terminal().expect("a terminal").launch
                    ));
                }
            }
            // A checkout launch held for an ended convoy that has not ended itself remains.
            for checkout in lifecycle.checkouts()?.launches(Launches::Live)? {
                if let Some(convoy) = checkout.convoy().filter(|convoy| ended.contains(*convoy) && !checkout.reading.ended()) {
                    errors.push(format!("{convoy}: checkout {} remains: reading={:?}", checkout.name, checkout.reading));
                }
            }
        }
        Ok(errors)
    }

    async fn sample(&self) -> Result<TargetSample, String> {
        let homes = self
            .homes
            .iter()
            .map(|home| HomeSample {
                decided_store: Some(home.daemon.decided_store_metrics().snapshot()),
                controllers: home.runtime.controller_metrics.snapshot(),
                replication: home.replication.snapshot(),
                replication_lag: home.view.replication_lag.snapshot(),
                views_lag: home.daemon.views_metrics().snapshot(),
                turn_delivery: home.view.turn_delivery.snapshot(),
                database_bytes: database_bytes(&home.database),
            })
            .collect();
        Ok(TargetSample { homes, resident_bytes: resident_bytes(), reads: callers() })
    }
}

fn env_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|value| value.parse().ok()).unwrap_or(default)
}

fn load_long_runner_turns() -> u32 {
    env_or("FLOTILLA_LOAD_LONG_RUNNER_TURNS", 5)
}

fn catalog_forge_url() -> String {
    flotilla_config::dummy_fleet::DEFAULT_DUMMY_FORGE_SERVICE_URL.to_string()
}

fn dummy_fleet_settings(long_runner_turns: u32) -> String {
    format!(
        "[dummy_fleet.agent]\nturn_delay_ms = {}\nlong_runner_turns = {}\n[dummy_fleet.change_request]\nmerge_after_ms = {}\n",
        env_or("FLOTILLA_LOAD_TURN_DELAY_MS", 1_500u64),
        long_runner_turns,
        env_or("FLOTILLA_LOAD_MERGE_AFTER_MS", 0u64)
    )
}

fn smoke_plan() -> LoadPlan {
    LoadPlan {
        running: 10,
        // Open the window once a convoy has landed, so turns are flowing in it
        // however long admission takes on a loaded runner.
        warmup_ended: 1,
        drain: Duration::from_secs(180),
        ramp_per_second: 20.0,
        dispatch_concurrency: 6,
        // The first `running` dispatches cover every mix, and the first
        // replacement (dispatch 10, slot 2 of 4) is a coder-reviewer, whose
        // handoff turns flow through the window wherever it opens. A turn takes
        // its 1.5s delay plus the 1s delivery confirmation.
        mix: vec![(CrewMix::Coder, 1), (CrewMix::LongRunner, 1), (CrewMix::CoderReviewer, 1), (CrewMix::CoderSupervisor, 1)],
        window: Duration::from_secs(6),
        max_ramp: Duration::from_secs(60),
        convoy_deadline: Duration::from_secs(120),
        tick: Duration::from_millis(200),
        series_every: Duration::from_secs(5),
        ..LoadPlan::default()
    }
}

// Behaviour (#3206): the driver keeps convoys of every mix running against the
// current control plane through the dummy fleet, and each delivers.
#[test]
fn load_driver_smoke() {
    as_flotillad(load_driver_smoke_run());
}

async fn load_driver_smoke_run() {
    // One long-runner task; the integration scenarios exchange several.
    // Production heartbeat and controller resync; the dummy kind, seeded after
    // startup, is probed on the next short pass rather than the production one.
    let watchdog = Watchdog::start(Duration::from_secs(600));
    let options = RuntimeOptions { fulfilment_probe_interval: Duration::from_millis(200), ..RuntimeOptions::default() };
    let fleet = InProcessFleet::start(1, &dummy_fleet_settings(1), options).await;
    let plan = smoke_plan();
    watchdog.enter("run");
    // The plan bounds the run (ramp, window, drain); past that, report what is still open.
    let deadline = plan.max_ramp + plan.window + plan.drain + Duration::from_secs(90);
    // The run stays alive while the report is taken: dropping it would release what it holds.
    let run = flotilla_load_driver::run(&fleet, &plan);
    tokio::pin!(run);
    let report = match tokio::time::timeout(deadline, &mut run).await {
        Ok(report) => report.expect("load report"),
        Err(_) => panic!("the load run outlived {deadline:?}:\n{}", fleet.stuck_report().await),
    };
    watchdog.outlive("assertions, then dropping the fleet and the runtime");
    eprintln!("{}", report.markdown());
    // Every engine read the fleet made counts for the caller that made it: none is left unnamed.
    let unattributed = callers().remove(flotilla_schema::reads::UNATTRIBUTED).unwrap_or_default();
    assert!(unattributed.values().all(|counts| *counts == Default::default()), "reads no caller named: {unattributed:?}");
    if !report.unfinished.is_empty() {
        eprintln!("convoys unfinished after the drain:\n{}", fleet.stuck_report().await);
    }
    assert!(report.ramp.reached, "{:?}", report.ramp);
    assert_eq!(report.dispatch.errors, 0, "{:?}", report.dispatch.error_samples);
    assert!(report.correctness_errors.is_empty(), "{:?}", report.correctness_errors);
    assert_eq!(report.total.delivered, report.dispatch.admitted, "every admitted convoy delivers");
    for mix in CrewMix::ALL {
        assert!(report.total.by_mix.get(&format!("{mix:?}")).is_some_and(|outcome| outcome.delivered > 0), "{mix:?}: {:?}", report.total);
    }
    assert_eq!((report.window.failed, report.window.abandoned), (0, 0), "{:?}", report.window);
    let home = &report.home_metrics[0];
    // Convoys, their launches and their crews' sessions are written to the decided store (#3108).
    assert!(home.decided_store.as_ref().is_some_and(|store| store.write_execution.count > 0), "the store records writes");
    assert!(home.controllers.contains_key("Convoy"), "controller loops report: {:?}", home.controllers.keys().collect::<Vec<_>>());
    assert!(home.turn_delivery.count > 0, "turns are delivered and receipted");
}

/// Runs under the subscriber `flotillad` installs, its log thrown away, which counts what each
/// operation allocates.
fn count_operations() {
    let traces = flotilla_tracing::SdkTracerProvider::builder().build();
    tracing::subscriber::set_global_default(flotilla_daemon::cli::subscriber(
        "debug,h2=info,hyper=info,reqwest=info,rustls=info".into(),
        &traces,
        std::io::sink,
    ))
    .expect("the daemon's subscriber");
}

/// With `FLOTILLA_LOAD_TRACE`, writes the log `RUST_LOG` names to stderr, by default what slows a run.
fn trace_if_asked() {
    if std::env::var_os("FLOTILLA_LOAD_TRACE").is_some() {
        tracing_subscriber::fmt()
            .with_env_filter(env_or("RUST_LOG", "flotilla_daemon::runtime::message=warn,flotilla_daemon::runtime::terminal=warn,flotilla_daemon::supervisor=warn,flotilla_engine_store=info,dummy_fleet_load=info".to_owned()))
            .with_ansi(false)
            .with_writer(std::io::stderr)
            .try_init()
            .expect("load tracing");
    }
}

// Measures one configured run; see the module documentation.
#[test]
#[ignore = "load measurement: run explicitly with FLOTILLA_LOAD_* settings"]
fn load_baseline() {
    as_flotillad(load_baseline_run());
}

async fn load_baseline_run() {
    trace_if_asked();
    let allocations = std::env::var_os("FLOTILLA_LOAD_ALLOCATIONS").is_some();
    if allocations {
        count_operations();
    }
    let homes = env_or("FLOTILLA_LOAD_DAEMONS", 1usize);
    // Production heartbeat, controller resync and probe cadences.
    let fleet = InProcessFleet::start(homes, &dummy_fleet_settings(load_long_runner_turns()), RuntimeOptions::default()).await;
    let plan = LoadPlan {
        names: env_or("FLOTILLA_LOAD_NAMES", "load".to_owned()),
        running: env_or("FLOTILLA_LOAD_RUNNING", 100),
        ramp_per_second: env_or("FLOTILLA_LOAD_RAMP_PER_SECOND", 20.0),
        dispatch_concurrency: env_or("FLOTILLA_LOAD_DISPATCH_CONCURRENCY", 16),
        window: Duration::from_secs(env_or("FLOTILLA_LOAD_WINDOW_SECS", 1800)),
        warmup_ended: env_or("FLOTILLA_LOAD_WARMUP_ENDED", env_or("FLOTILLA_LOAD_RUNNING", 100)),
        drain: Duration::from_secs(env_or("FLOTILLA_LOAD_DRAIN_SECS", 900)),
        unchanged_bound: Duration::from_secs(env_or("FLOTILLA_LOAD_UNCHANGED_SECS", 600)),
        timeline: env_or("FLOTILLA_LOAD_TIMELINE", false),
        dump_unfinished: env_or("FLOTILLA_LOAD_DUMP_UNFINISHED", true),
        max_ramp: Duration::from_secs(env_or("FLOTILLA_LOAD_MAX_RAMP_SECS", 900)),
        convoy_deadline: Duration::from_secs(env_or("FLOTILLA_LOAD_DEADLINE_SECS", 1800)),
        tick: Duration::from_millis(env_or("FLOTILLA_LOAD_TICK_MS", 500)),
        series_every: Duration::from_secs(env_or("FLOTILLA_LOAD_SERIES_SECS", 15)),
        ..LoadPlan::default()
    };
    // Capture source identity before the run, so a later checkout change does
    // not relabel a measurement. Preserve dirty patches in the JSON report.
    // Deliberate harness/build identity tooling: the Git boundary permits this
    // test target to invoke Git directly, rather than going through VCS adapters.
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git").args(args).output().expect("source identity");
        assert!(output.status.success(), "git source identity failed");
        String::from_utf8(output.stdout).expect("git UTF-8").trim().to_string()
    };
    let revision = git(&["rev-parse", "HEAD"]);
    let source_diff = git(&["diff", "HEAD"]);
    let source_status = git(&["status", "--porcelain"]);
    let started = Utc::now();
    let load_start = std::fs::read_to_string("/proc/loadavg").unwrap_or_else(|_| "unavailable".into());
    let fleet = Arc::new(fleet);
    // Progress survives a run the host kills: open convoys, memory and store size.
    let progress = {
        let fleet = Arc::clone(&fleet);
        tokio::spawn(async move {
            let began = tokio::time::Instant::now();
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                let open = fleet.homes.iter().map(|home| home.view.places.lock().expect("places").len()).sum::<usize>();
                let database = fleet.homes.iter().filter_map(|home| database_bytes(&home.database)).sum::<u64>();
                for (index, home) in fleet.homes.iter().enumerate() {
                    let source = flotilla_protocol::IssueSource { service: catalog_forge_url(), scope: catalog::DUMMY_REPOSITORY.into() };
                    let reads = home.daemon.resource_reads();
                    let ownership = home.daemon.forge_ownership();
                    let owner = flotilla_observation::forge_observation::source_owner(&ownership, NAMESPACE, &source).await;
                    println!("observer home={index} owner={owner:?}");
                    let hosts = reads.listed::<Host>().local(NAMESPACE).await.expect("liveness hosts");
                    for host in hosts {
                        if let Some(status) = host.status {
                            println!(
                                "liveness t={:.0}s home={index} ready={} heartbeat_age_ms={:?} conditions={:?}",
                                began.elapsed().as_secs_f64(),
                                status.ready,
                                status.heartbeat_at.map(|at| (Utc::now() - at).num_milliseconds()),
                                status.conditions,
                            );
                        }
                    }
                }
                println!(
                    "progress t={:.0}s open={open} resident={} MiB database={} MiB",
                    began.elapsed().as_secs_f64(),
                    resident_bytes().unwrap_or(0) / (1024 * 1024),
                    database / (1024 * 1024)
                );
            }
        })
    };
    let mut report = flotilla_load_driver::run(&*fleet, &plan).await.expect("load report");
    progress.abort();
    if allocations {
        println!("{}", flotilla_cli::frontend::allocations::ranking(&flotilla_tracing::allocations::report(), usize::MAX));
    }
    report.metadata.insert("started_utc".into(), started.to_string());
    report.metadata.insert("commit".into(), revision);
    report.metadata.insert("source_status".into(), source_status);
    report.metadata.insert("source_diff".into(), source_diff);
    report.metadata.insert("dummy_fleet".into(), dummy_fleet_settings(load_long_runner_turns()));
    report.metadata.insert(
        "turn_delivery_definition".into(),
        "engine Message creation entry -> AgentSession Receive edge about it (decided store log)".into(),
    );
    report.metadata.insert("effective_dummy_config".into(), format!("{:?}", fleet.homes[0].fleet.config()));
    report.metadata.insert("host_load_start".into(), load_start.trim().into());
    report
        .metadata
        .insert("host_load_end".into(), std::fs::read_to_string("/proc/loadavg").unwrap_or_else(|_| "unavailable".into()).trim().into());
    report.metadata.insert("trace".into(), std::env::var_os("FLOTILLA_LOAD_TRACE").is_some().to_string());
    report.metadata.insert("report_prefix".into(), std::env::var("FLOTILLA_LOAD_REPORT").unwrap_or_default());
    report.metadata.insert("max_resident_bytes".into(), format!("{:?}", fleet.memory_limit));
    let observer_failures: u64 = fleet.homes.iter().map(|home| home.view.observer_failure_sightings.load(Ordering::Relaxed)).sum();
    println!("observer_failure_sightings={observer_failures}");
    let markdown = report.markdown();
    println!("{markdown}");
    if let Ok(prefix) = std::env::var("FLOTILLA_LOAD_REPORT") {
        std::fs::write(format!("{prefix}.md"), format!("Run started {started}.\n\n{markdown}")).expect("markdown report");
        std::fs::write(format!("{prefix}.json"), serde_json::to_string_pretty(&report).expect("json")).expect("json report");
    }
    assert!(report.correctness_errors.is_empty(), "{:?}", report.correctness_errors);
    assert_eq!(report.total.delivered, report.dispatch.admitted, "every admitted convoy delivers");
    assert_eq!(report.dispatch.errors, 0, "{:?}", report.dispatch);
    assert_eq!(report.total.failed + report.total.abandoned, 0, "all load scripts should deliver: {:?}", report.total);
    for home in &report.home_metrics {
        assert!(home.turn_delivery.count > 0, "the engine log reader recorded no turn delivery");
    }
    assert_eq!(observer_failures, 0, "load produced no-ready-forge-observer stall evidence; see observer_failure lines");
}

// Compare the receiver stage of a pass on one production dummy-fleet home. A
// single explicit address should cost only its convoy and crew, regardless of
// retained fleet history. Ignored because this starts a full fleet.
#[test]
#[ignore = "receiver decode measurement: starts the dummy fleet"]
fn receiver_snapshot_decode_measurement() {
    as_flotillad(receiver_snapshot_decode_measurement_run());
}

async fn receiver_snapshot_decode_measurement_run() {
    use flotilla_messaging::MessageReceiverSnapshot;
    use flotilla_store::load_metrics::CallerReads;

    let fleet = InProcessFleet::start(1, &dummy_fleet_settings(load_long_runner_turns()), RuntimeOptions::default()).await;
    // This probe reads active crew records. Reuse the small fleet settings
    // while deliberately leaving its tail open.
    let plan = LoadPlan { drain: Duration::ZERO, window: Duration::from_secs(25), ..smoke_plan() };
    let report = flotilla_load_driver::run(&fleet, &plan).await.expect("load report");
    assert!(report.ramp.reached, "{:?}", report.ramp);
    assert!(report.window.delivered >= 3, "{:?}", report.window);
    // The receiver reads count under their own caller, apart from controller traffic.
    let sessions = fleet.homes[0].daemon.lifecycle_reads();
    let crew = crew_sessions::listed(sessions.as_ref()).expect("terminals").into_iter().find(|session| session.convoy().is_some());
    let crew = crew.expect("crew terminal");
    let (convoy, work) = (crew.convoy().expect("its convoy"), crew.work().expect("its work"));
    let address = format!("{NAMESPACE}/{convoy}/{work}/{}", crew.role());
    let full = Arc::new(CallerReads::default());
    attributed(Arc::clone(&full), async { MessageReceiverSnapshot::load(sessions.as_ref()) }).await.expect("full snapshot");
    let targeted = Arc::new(CallerReads::default());
    attributed(Arc::clone(&targeted), async { MessageReceiverSnapshot::load_for_addresses(sessions.as_ref(), &[address]) })
        .await
        .expect("scoped snapshot");
    let rows = |reads: &CallerReads| -> u64 {
        let reads = reads.snapshot();
        reads.get("Convoy").map_or(0, |counts| counts.rows)
    };
    eprintln!("receiver stage per pass: before rows={}; after rows={}", rows(&full), rows(&targeted));
    // The one convoy addressed, read by its key twice: as a receiver, and to find its vessels.
    let convoys = targeted.snapshot().get("Convoy").copied().unwrap_or_default();
    assert_eq!((convoys.keyed, convoys.index, convoys.whole_kind), (2, 0, 0), "by key alone: {:?}", targeted.snapshot());
    assert_eq!(rows(&targeted), 2, "one convoy: {:?}", targeted.snapshot());
    assert!(rows(&full) > rows(&targeted));
}

/// Watches `table` over `http`, reading what it is sent and keeping none of it.
#[cfg(unix)]
async fn watch_table(http: flotilla_daemon::server::MainHttp, table: String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut client, mut server) = tokio::net::UnixStream::pair().expect("socket pair");
    let _serving = AbortOnDropHandle::new(tokio::spawn(async move {
        let first = server.read_u8().await.expect("a request");
        http.serve(server, first, flotilla_daemon::server::MainSocketCaller::Local).await
    }));
    let request =
        format!("GET /tables/{table}/rows?limit=10000&watch=true HTTP/1.1\r\nHost: flotilla.local\r\nAccept: application/x-ndjson\r\n\r\n");
    client.write_all(request.as_bytes()).await.expect("ask");
    let (mut buffer, mut read) = (vec![0; 1 << 16], 0);
    loop {
        let more = client.read(&mut buffer).await.expect("read");
        assert!(more > 0, "the watch of {table} ended after {read} bytes");
        read += more;
        println!("watched {table}: {read} bytes");
    }
}

/// Prints what each part says it holds, what of the rest no part claims, and what one reading of
/// that costs. The recording's own tables are a part, and no part of the daemon.
#[cfg(unix)]
fn said_to_be_held() {
    const READINGS: u32 = 1_000;
    let (began, before) = (Instant::now(), rigging_alloc::thread().expect("counted").sum());
    (0..READINGS).for_each(|_| drop(rigging_alloc::held::report()));
    let (took, made) = (began.elapsed() / READINGS, rigging_alloc::thread().expect("counted").sum().since(&before));
    let report = flotilla_tracing::held::report(None);
    print!("{}", flotilla_cli::frontend::memory::listing(&report));
    let recording = report.parts.iter().find(|part| part.part == rigging_alloc::sampling::PART).map_or(0, |part| part.bytes);
    let (held, unclaimed) = (report.total.expect("counted") - recording, report.unclaimed.expect("counted"));
    println!("without the recording: {held} bytes, {unclaimed} unclaimed, {:.1}%", 100.0 * unclaimed as f64 / held as f64);
    println!(
        "one reading: {took:?}, {} allocations, {} bytes",
        made.allocations / u64::from(READINGS),
        made.allocated_bytes / u64::from(READINGS)
    );
}

#[cfg(unix)]
fn now_nanos() -> i64 {
    Utc::now().timestamp_nanos_opt().expect("now")
}

/// Starts recording which code allocates, as `flotilla allocations` does: a stack about every
/// `FLOTILLA_LOAD_EVERY` bytes.
#[cfg(unix)]
fn record_held() {
    assert!(flotilla_tracing::pprof::start(env_or("FLOTILLA_LOAD_EVERY", 4096), now_nanos()), "the only recording");
}

/// Ends the recording, and writes `report`: a line for each stack whose blocks are still held, with
/// its bytes, its blocks and its calls, innermost first.
#[cfg(unix)]
fn write_held(report: String) {
    let mut profile = flotilla_tracing::pprof::stop(now_nanos()).expect("the recording");
    flotilla_cli::frontend::allocations::name_calls(&mut profile, None).expect("this program's symbols");
    let functions: HashMap<u64, &str> = profile.function.iter().map(|function| (function.id, profile.string(function.name))).collect();
    let locations: HashMap<u64, String> = profile
        .location
        .iter()
        .map(|location| {
            let calls = location.line.iter().map(|line| format!("{}:{}", functions[&line.function_id], line.line));
            (location.id, calls.collect::<Vec<_>>().join("|"))
        })
        .collect();
    let mut lines = String::new();
    for sample in profile.sample.iter().filter(|sample| sample.value[3] > 0) {
        let calls = sample.location_id.iter().map(|id| locations[id].as_str()).collect::<Vec<_>>().join("|");
        lines.push_str(&format!("{}\t{}\t{calls}\n", sample.value[3], sample.value[2]));
    }
    std::fs::write(&report, lines).expect("the report");
    println!("held {} MB in {report}", profile.totals().1 / 1_000_000);
}

/// What a daemon holds once it has started over a filled store and settled: what its parts say
/// (`flotilla memory`), and each stack whose blocks are still held, with its bytes and blocks. Fill
/// `FLOTILLA_LOAD_DIR` with `load_baseline` first. `FLOTILLA_LOAD_HELD_SECS` is how long it settles, `FLOTILLA_LOAD_REPORT` the file written,
/// `FLOTILLA_LOAD_WATCH` a table a client watches meanwhile.
#[cfg(unix)]
#[test]
#[ignore = "measurement: run over a store load_baseline has filled"]
fn held_at_rest() {
    as_flotillad(held_at_rest_run());
}

#[cfg(unix)]
async fn held_at_rest_run() {
    let before = memory(Duration::ZERO);
    record_held();
    let traces = flotilla_tracing::SdkTracerProvider::builder().build();
    tracing::subscriber::set_global_default(flotilla_daemon::cli::subscriber("info".into(), &traces, std::io::sink)).expect("subscriber");
    let homes = env_or("FLOTILLA_LOAD_DAEMONS", 1usize);
    let fleet = InProcessFleet::start(homes, &dummy_fleet_settings(load_long_runner_turns()), RuntimeOptions::default()).await;
    let _watching = std::env::var("FLOTILLA_LOAD_WATCH").ok().map(|table| {
        let http = flotilla_daemon::server::MainHttp::for_daemon(&fleet.homes[0].daemon, HookEndpoint::default());
        AbortOnDropHandle::new(tokio::spawn(watch_table(http, table)))
    });
    let settle = env_or("FLOTILLA_LOAD_HELD_SECS", 90);
    let began = tokio::time::Instant::now();
    for _ in 0..settle / 15 {
        tokio::time::sleep(Duration::from_secs(15)).await;
        println!("{}", memory(began.elapsed()));
    }
    let live = rigging_alloc::process().sum();
    println!("before the fleet: {before}\ncounted: {live:?}");
    said_to_be_held();
    write_held(env_or("FLOTILLA_LOAD_REPORT", "held.tsv".to_owned()));
    drop(fleet);
}

/// What the inbox table's reads cost over a filled store, in time and allocations: the first read
/// of a table just opened, then pages of it. Fill `FLOTILLA_LOAD_DIR` with `load_baseline` first.
#[test]
#[ignore = "measurement: run over a store load_baseline has filled"]
fn inbox_reads() {
    as_flotillad(inbox_reads_run());
}

async fn inbox_reads_run() {
    let fleet = InProcessFleet::start(1, &dummy_fleet_settings(load_long_runner_turns()), RuntimeOptions::default()).await;
    let daemon = &fleet.homes[0].daemon;
    let opened = || {
        let kinds = vec![FleetDesignationDefinition::CODE, ProjectDefinition::CODE];
        InboxView::new(daemon.message_primitives(), NAMESPACE.to_owned(), kinds)
    };
    let whole = |take: usize| {
        let shape = opened().shape();
        let index = shape.indexes.iter().position(|columns| columns.is_empty()).expect("the index of every row");
        let selections = (0..shape.part.1.len()).map(|part| Selection { part, index, key: Vec::new() }).collect();
        KeyedRead { selections, after: None, take }
    };
    // The median of `times` reads: what one took on this thread.
    let measured = |what: &str, times: usize, table: &dyn Fn() -> Arc<InboxView>, read: KeyedRead| {
        let mut costs = Vec::new();
        for _ in 0..times {
            let (table, reads) = (table(), [read.clone()]);
            let began = std::time::Instant::now();
            let (found, allocated) = rigging_alloc::counted(|| futures::executor::block_on(table.read(&reads)).expect("the inbox"));
            costs.push((began.elapsed(), allocated.allocations, allocated.allocated_bytes, found.0[0].rows.len(), found.0[0].count));
        }
        costs.sort();
        let (took, blocks, bytes, rows, count) = costs[times / 2];
        println!("{what}: {rows} rows of {count} in {took:?}, {blocks} allocations, {bytes} bytes");
    };
    measured("first read", 5, &opened, whole(0));
    let table = opened();
    let held = || Arc::clone(&table);
    measured("no rows", 21, &held, whole(0));
    measured("a page of 50", 21, &held, whole(50));
    measured("a page of 200", 21, &held, whole(200));
    measured("every row", 5, &held, whole(usize::MAX));
}
