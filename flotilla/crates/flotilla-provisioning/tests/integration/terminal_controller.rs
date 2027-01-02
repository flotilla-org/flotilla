//! The TerminalSession controller (#3108) over a decided store, with a recording terminal
//! provider: sessions are requested through the terminal port, held for a vessel's lease or their
//! environment, and followed by this home; the outcomes are read back through the port
//! and from the provider.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use flotilla_engine_store::stream::{CommitListener, Service};
use flotilla_protocol::LifecycleReading;
use flotilla_provisioning::terminal_orphans::reclaim_terminal_orphans;
use flotilla_provisioning::{
    engine::{
        controller::Controller,
        reads::StoreReads,
        terminal_actuator::{
            retry_on_adoption, AfterFailure, LaunchFailure, ScreenReading, Taken, TerminalActuator, TerminalFollower, TerminalLaunched,
            TerminalLiveness, TerminalProvider, TerminalSight,
        },
    },
    stored::decided_registry,
};
use flotilla_provisioning_testkit::{other_home::OtherHome, EngineFixture, TerminalsFixture};
use flotilla_resources::{
    environment_records::LaunchFacts,
    terminal_records::{TerminalLaunchFacts, TerminalLaunchRequest, TerminalLaunchSource, TerminalRecord, TerminalRecords},
    vessel_records::VesselStep,
    DockerEnvironmentSpec, EnvironmentSpec, HostDirectEnvironmentSpec, TerminalAttention, TerminalAttentionSource, TerminalAttentionState,
    TerminalOccupancy,
};
use flotilla_store_testkit::PausedClock;
use tokio::sync::Notify;

const HOME: &str = "home";
const ENVIRONMENT: &str = "host-direct-home";

/// What the provider was asked, in order, and what it answers.
#[derive(Default)]
struct Asked {
    /// Each launch started, by launch name.
    launches: Vec<String>,
    settled: Vec<String>,
    killed: Vec<String>,
    receipts_removed: Vec<String>,
    cleaned: Vec<String>,
    /// The launches whose hook state was dropped.
    forgotten: Vec<String>,
    /// Why a launch fails to start, when it does.
    launch_error: Option<LaunchFailure>,
    /// What a launch waits for, such as its environment's adoption.
    waits_for: Option<String>,
    /// What the pool says of the session; running when unset.
    liveness: Option<TerminalLiveness>,
    /// The code an agent's exit receipt holds, once it exited.
    exit_code: Option<i32>,
    /// Why the harness says its exit failed it.
    exit_failure: Option<String>,
    /// The code the agent exits with just before its session is next asked about.
    exits_when_asked: Option<i32>,
    /// Why the crew cannot reach the daemon.
    unreachable: Option<String>,
    /// Why the session cannot be reached to kill it, as when its environment was not adopted.
    unreachable_pool: Option<String>,
    /// The sessions the pool runs, by id.
    pool: Vec<String>,
}

#[derive(Default)]
struct RecordingProvider {
    asked: Mutex<Asked>,
}

impl RecordingProvider {
    fn asked(&self) -> std::sync::MutexGuard<'_, Asked> {
        self.asked.lock().expect("asked")
    }
}

#[async_trait]
impl TerminalProvider for RecordingProvider {
    async fn launch_waits_for(&self, _: &TerminalRecord) -> Result<Option<String>, String> {
        let asked = self.asked();
        Ok(asked.waits_for.clone())
    }

    async fn launch(&self, launch: &TerminalRecord) -> Result<TerminalLaunched, LaunchFailure> {
        let mut asked = self.asked();
        asked.launches.push(launch.name.clone());
        if let Some(error) = asked.launch_error.clone() {
            return Err(error);
        }
        Ok(TerminalLaunched {
            session_id: format!("pool-{}", launch.name),
            facts: TerminalLaunchFacts { endpoint: Some(("/run/cleat".into(), "cleatd".into())), ..TerminalLaunchFacts::default() },
        })
    }

    async fn liveness(&self, _: &TerminalRecord, _: &str) -> Result<TerminalLiveness, String> {
        let mut asked = self.asked();
        if let Some(code) = asked.exits_when_asked.take() {
            asked.exit_code = Some(code);
            asked.liveness = Some(TerminalLiveness::Stopped);
        }
        Ok(asked.liveness.clone().unwrap_or(TerminalLiveness::Running))
    }

    async fn exit_code(&self, _: &TerminalRecord) -> Result<Option<i32>, String> {
        Ok(self.asked().exit_code)
    }

    async fn exit_failure(&self, _: &TerminalRecord, _: &str, _: i32) -> Result<Option<String>, String> {
        Ok(self.asked().exit_failure.clone())
    }

    async fn daemon_reach(&self, _: &TerminalRecord) -> Result<Option<String>, String> {
        Ok(self.asked().unreachable.clone())
    }

    async fn settle_turn(&self, session_id: &str) {
        self.asked().settled.push(session_id.into());
    }

    async fn kill(&self, _: &TerminalRecord, session_id: &str) -> Result<(), String> {
        let mut asked = self.asked();
        asked.killed.push(session_id.into());
        if let Some(unreachable) = asked.unreachable_pool.clone() {
            return Err(unreachable);
        }
        asked.pool.retain(|session| session != session_id);
        Ok(())
    }

    async fn remove_exit_receipt(&self, launch: &TerminalRecord) -> Result<(), String> {
        self.asked().receipts_removed.push(launch.name.clone());
        Ok(())
    }

    async fn cleanup_artifacts(&self, launch: &TerminalRecord) -> Result<(), String> {
        self.asked().cleaned.push(launch.name.clone());
        Ok(())
    }

    fn forget(&self, name: &str) {
        self.asked().forgotten.push(name.to_owned());
    }

    async fn pool_sessions(&self, _: &TerminalRecord) -> Result<Vec<String>, String> {
        Ok(self.asked().pool.clone())
    }
}

struct World {
    _directory: tempfile::TempDir,
    provider: Arc<RecordingProvider>,
    /// The vessel leases sessions are held for, and the environments they run in.
    vessels: EngineFixture,
    terminals: TerminalsFixture,
    /// What this home takes in of its terminals, told by hand.
    follower: TerminalFollower<RecordingProvider>,
    /// This home's taking an environment up.
    adopted: tokio::sync::watch::Sender<()>,
    /// Says that there may be room.
    room: tokio::sync::mpsc::Sender<()>,
    service: Arc<Service>,
    commits: Arc<Notify>,
    _listener: Arc<CommitListener>,
}

fn host_direct() -> EnvironmentSpec {
    EnvironmentSpec {
        host_direct: Some(HostDirectEnvironmentSpec { host_ref: HOME.into(), repo_default_dir: "/work".into() }),
        ..EnvironmentSpec::default()
    }
}

/// A container, whose teardown ends the processes run in it.
fn docker() -> EnvironmentSpec {
    EnvironmentSpec {
        docker: Some(DockerEnvironmentSpec {
            host_ref: HOME.into(),
            image: "crew:pinned".into(),
            image_build_ref: None,
            declared_agent_adapters: Default::default(),
            required_agent_adapters: Default::default(),
            pull_policy: Default::default(),
            mounts: vec![],
            env: Default::default(),
            devices: Vec::new(),
        }),
        ..EnvironmentSpec::default()
    }
}

fn tool(session: &str) -> TerminalLaunchRequest {
    TerminalLaunchRequest {
        session: session.into(),
        environment: ENVIRONMENT.into(),
        vessel: None,
        role: "shell".into(),
        pool: "cleat".into(),
        cwd: "/work".into(),
        env: Default::default(),
        source: TerminalLaunchSource::Tool { command: "bash".into() },
    }
}

/// A screen that shows nothing.
fn blank() -> ScreenReading {
    ScreenReading { output_changed_at: None, attention: None, obstruction: None, occupancy: TerminalOccupancy::default(), failure: None }
}

impl World {
    /// This home is told `sight` of `launch`.
    async fn sees(&self, launch: &str, sight: TerminalSight) -> Taken {
        self.follower.take(&self.terminals.record(launch), sight).await
    }

    /// A decided store with its TerminalSession controller started over `provider`, and this
    /// host's direct environment requested, realised when `ready`.
    fn start(provider: RecordingProvider, ready: bool) -> Self {
        Self::start_in(provider, ready, &host_direct())
    }

    /// As [`World::start`], with the environment sessions run in made from `environment`.
    fn start_in(provider: RecordingProvider, ready: bool, environment: &EnvironmentSpec) -> Self {
        Self::over(tempfile::tempdir().expect("directory"), provider, ready, environment)
    }

    /// As [`World::start_in`], over the store in `directory`.
    fn over(directory: tempfile::TempDir, provider: RecordingProvider, ready: bool, environment: &EnvironmentSpec) -> Self {
        let service =
            Arc::new(Service::open(&directory.path().join("decided.sqlite"), HOME, decided_registry().expect("registry")).expect("store"));
        let commits = Arc::new(Notify::new());
        let listener: Arc<CommitListener> = {
            let commits = Arc::clone(&commits);
            Arc::new(move |_: &flotilla_engine_store::stream::Committed<'_>| commits.notify_waiters())
        };
        service.on_commit(Arc::downgrade(&listener));
        let vessels = EngineFixture::over(HOME, service.store());
        vessels.environments.request(ENVIRONMENT, environment, None);
        if ready {
            vessels.environments.ready(ENVIRONMENT, "/work", LaunchFacts::default());
        }
        let terminals = TerminalsFixture::over(HOME, service.store());
        let provider = Arc::new(provider);
        let records = Arc::clone(&terminals.terminals) as Arc<dyn TerminalRecords>;
        let actuator = TerminalActuator::new(
            Arc::clone(&provider),
            Arc::clone(&records),
            StoreReads::new(service.store()),
            HOME,
            terminals.staged.clone(),
        );
        let awaited = actuator.awaited_briefs();
        let controller = Controller::start(
            Arc::clone(&terminals.lifecycles),
            Arc::new(actuator),
            Arc::new(PausedClock::start()),
            Arc::clone(&service),
            &flotilla_provisioning::engine::controller::DoorChanges::default(),
        )
        .expect("controller");
        let (room, room_events) = tokio::sync::mpsc::channel(1);
        let controller = controller.hearing_room(room_events);
        let (backings, backing_events) = tokio::sync::mpsc::channel(8);
        let (rechecks, recheck_events) = tokio::sync::mpsc::channel(8);
        tokio::spawn(controller.run_with(backing_events, recheck_events));
        let (adopted, adoptions) = tokio::sync::watch::channel(());
        let adoptions = Box::pin(futures::stream::unfold(adoptions, |mut adoptions| async move {
            adoptions.changed().await.ok().map(|()| ((), adoptions))
        }));
        tokio::spawn(retry_on_adoption(Arc::clone(&provider), Arc::clone(&records), awaited, adoptions, rechecks));
        let follower = TerminalFollower::new(Arc::clone(&provider), records, backings);
        Self { _directory: directory, provider, vessels, terminals, follower, adopted, room, service, commits, _listener: listener }
    }

    /// A crew's agent session for a launch of work `work`, its lease held here; the session and
    /// the launch.
    fn agent(&self, work: &str) -> (String, String) {
        let lease = self.vessels.vessels.request("c1", work, HOME);
        (self.terminals.request(&TerminalsFixture::agent(&lease, "lead", ENVIRONMENT)), lease)
    }

    fn reading(&self, launch: &str) -> LifecycleReading {
        self.terminals.record(launch).reading
    }

    fn ready(&self, launch: &str) -> bool {
        matches!(self.reading(launch), LifecycleReading::Ready { .. })
    }

    /// Waits for `holds`, rechecked at each commit and every 50ms.
    async fn until(&self, what: &str, holds: impl Fn(&Self) -> bool) {
        let wait = async {
            loop {
                let committed = self.commits.notified();
                tokio::pin!(committed);
                committed.as_mut().enable();
                if holds(self) {
                    return;
                }
                let _ = tokio::time::timeout(Duration::from_millis(50), committed).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), wait).await.unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    }

    /// An agent session for `vessel`, launched and realised, and its lease.
    async fn running_agent(&self, vessel: &str) -> (String, String) {
        let (launch, lease) = self.agent(vessel);
        self.until("ready", |world| world.ready(&launch)).await;
        (launch, lease)
    }
}

// Behaviour: a session waits, unstarted, while its environment is not realised; once it is, the
// session starts once, realised as its pool session with what the launch was given recorded.
#[tokio::test(start_paused = true)]
async fn a_session_waits_for_its_environment_then_starts_once() {
    let world = World::start(RecordingProvider::default(), false);
    let launch = world.terminals.request(&tool("shell"));
    assert_eq!(world.reading(&launch), LifecycleReading::InProgress);
    assert!(world.provider.asked().launches.is_empty(), "unstarted while its environment is not realised");
    world.vessels.environments.ready(ENVIRONMENT, "/work", LaunchFacts::default());
    world.until("ready", |world| world.ready(&launch)).await;
    assert_eq!(world.provider.asked().launches, vec![launch.clone()]);
    let record = world.terminals.record(&launch);
    let expected = format!("pool-{launch}");
    assert_eq!(record.session_id(), Some(expected.as_str()));
    assert_eq!(record.facts.and_then(|facts| facts.endpoint), Some(("/run/cleat".into(), "cleatd".into())));
}

// Behaviour: a brief artifact put on another host waits, untried, until its writer records the
// body's upload; that record's arrival starts the session, once.
#[tokio::test(start_paused = true)]
async fn a_session_waits_untried_for_its_brief_artifacts_upload_then_starts() {
    let world = World::start(RecordingProvider::default(), true);
    let writer = OtherHome::open("writer");
    let mut brief = flotilla_resources::ArtifactSpec::builder()
        .convoy("c1".to_owned())
        .producer("lead".to_owned())
        .kind("brief".to_owned())
        .subject("c1".to_owned())
        .digest("sha256:brief".to_owned())
        .size(11)
        .media_type("text/markdown".to_owned())
        .expires_at(flotilla_resources::clock::now() + chrono::Duration::days(1))
        .build();
    writer.artifact("brief-c1-lead", &brief).await;
    writer.replicate_to(&world.service);
    let lease = world.vessels.vessels.request("c1", "v1", HOME);
    let mut request = TerminalsFixture::agent(&lease, "lead", ENVIRONMENT);
    let TerminalLaunchSource::Agent { brief: launch_brief, .. } = &mut request.source else { unreachable!("an agent") };
    launch_brief.artifact_digest = Some("sha256:brief".into());
    let launch = world.terminals.request(&request);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(world.provider.asked().launches.is_empty(), "not tried while its brief's body is not uploaded");
    assert_eq!(world.reading(&launch), LifecycleReading::InProgress, "waiting spends no try");
    brief.uploaded = Some(flotilla_resources::clock::now());
    writer.artifact("brief-c1-lead", &brief).await;
    writer.replicate_to(&world.service);
    world.until("ready", |world| world.ready(&launch)).await;
    assert_eq!(world.provider.asked().launches, vec![launch]);
}

// Behaviour (#5736): a crew's session is not tried while its convoy does not read, whatever of the
// convoy does: what launches it reads more of the convoy, and a launch refused there gives up for good.
#[tokio::test(start_paused = true)]
async fn a_session_waits_untried_while_its_convoy_does_not_read() {
    use flotilla_schema_sqlite_testkit::later_build::{Cell, LaterBuild};
    let registry = || decided_registry().expect("registry");
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("decided.sqlite");
    let (read, unread) = {
        let service = Service::open(&path, HOME, registry()).expect("store");
        let convoys = flotilla_provisioning_testkit::CheckoutFixture::over(HOME, service.store());
        (convoys.open_convoy("read"), convoys.open_convoy("unread"))
    };
    let mut later = LaterBuild::over(&path, registry());
    let convoy = later.record("convoy", &unread);
    later.write("convoy", &convoy, &[("priority", Cell::Int(-1))]);
    drop(later);

    let world = World::over(directory, RecordingProvider::default(), true, &host_direct());
    let agent = |convoy: &str| {
        let lease = world.vessels.vessels.request(convoy, "v1", HOME);
        world.terminals.request(&TerminalsFixture::agent(&lease, "lead", ENVIRONMENT))
    };
    let (waiting, started) = (agent(&unread), agent(&read));
    world.until("the other's session", |world| world.ready(&started)).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(world.provider.asked().launches, [started]);
    assert_eq!(world.reading(&waiting), LifecycleReading::InProgress, "waiting spends no try");
}

// Behaviour (#5736): nor while its environment does not read, though its state says it is realised.
#[tokio::test(start_paused = true)]
async fn a_session_waits_untried_while_its_environment_does_not_read() {
    use flotilla_schema_sqlite_testkit::later_build::{Cell, LaterBuild};
    let registry = || decided_registry().expect("registry");
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("decided.sqlite");
    {
        let service = Service::open(&path, HOME, registry()).expect("store");
        let fixture = EngineFixture::over(HOME, service.store());
        fixture.environments.request("later", &host_direct(), None);
        fixture.environments.ready("later", "/work", LaunchFacts::default());
    }
    let mut later = LaterBuild::over(&path, registry());
    let environment = later.record("environment", "later");
    later.write("environment", &environment, &[("provider", Cell::Text("a later form"))]);
    drop(later);

    let world = World::over(directory, RecordingProvider::default(), false, &host_direct());
    let launch = world.terminals.request(&TerminalLaunchRequest { environment: "later".into(), ..tool("shell") });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(world.provider.asked().launches.is_empty(), "not tried");
    assert_eq!(world.reading(&launch), LifecycleReading::InProgress, "waiting spends no try");
}

// Behaviour: a launch or its facts lacking a part every build stores is refused as unreadable, never
// read with the part empty: an empty command would be started.
#[tokio::test(start_paused = true)]
async fn a_launch_lacking_a_part_it_always_has_is_refused() {
    use flotilla_resources::terminal_records::AgentLaunch;
    use flotilla_schema_sqlite_testkit::later_build::{Cell, LaterBuild};
    let registry = || decided_registry().expect("registry");
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("decided.sqlite");
    let (commandless, stanceless, daemonless) = {
        let service = Service::open(&path, HOME, registry()).expect("store");
        let terminals = TerminalsFixture::over(HOME, service.store());
        let ready = |role: &str, facts: TerminalLaunchFacts| {
            let launch = terminals.request(&TerminalsFixture::agent("v1", role, ENVIRONMENT));
            terminals.ready(&launch, role, &facts);
            launch
        };
        let agent = AgentLaunch { adapter: "codex".into(), model: None, stance: "ask".into(), home: None, version: None };
        (
            terminals.request(&tool("shell")),
            ready("lead", TerminalLaunchFacts { agent: Some(agent), ..Default::default() }),
            ready("mate", TerminalLaunchFacts { endpoint: Some(("/run/cleat".into(), "d1".into())), ..Default::default() }),
        )
    };
    let mut later = LaterBuild::over(&path, registry());
    for (table, launch, column) in [
        ("terminal_session", &commandless, "source_command"),
        ("terminal_launch_facts", &stanceless, "agent_stance"),
        ("terminal_launch_facts", &daemonless, "endpoint_daemon"),
    ] {
        let record = later.record(table, launch);
        later.write(table, &record, &[(column, Cell::Null)]);
    }
    drop(later);

    let service = Service::open(&path, HOME, registry()).expect("store");
    let terminals = TerminalsFixture::over(HOME, service.store());
    let read: Vec<_> = [commandless, stanceless, daemonless].iter().map(|launch| terminals.terminals.get(launch, None)).collect();
    assert!(read.iter().all(|read| read.as_ref().is_err_and(|error| error.contains("cannot read it"))), "{read:#?}");
}

const UNREGISTERED: &str = "environment host-direct-home is not registered on this host yet";

// Behaviour: a launch that reaches its pool before its environment is registered here, as after a
// restart before the environment's adoption, stays requested, with no failure counted, rather
// than giving up. Taking an environment up here does not try it again while its registration is
// missing, and starts it once it is back.
#[tokio::test(start_paused = true)]
async fn a_launch_waiting_for_its_environments_adoption_starts_once_it_is_registered() {
    let world = World::start(RecordingProvider::default(), true);
    world.provider.asked().launch_error = Some(LaunchFailure::waits(UNREGISTERED));
    let (launch, _lease) = world.agent("v1");
    world.until("tried", |world| !world.provider.asked().launches.is_empty()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(world.reading(&launch), LifecycleReading::InProgress, "a wait is no failure");
    {
        let mut asked = world.provider.asked();
        asked.launch_error = None;
        asked.waits_for = Some(UNREGISTERED.into());
    }
    world.adopted.send_replace(());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(world.provider.asked().launches, vec![launch.clone()], "not tried again while unregistered");
    world.provider.asked().waits_for = None;
    world.adopted.send_replace(());
    world.until("ready", |world| world.ready(&launch)).await;
    assert_eq!(world.provider.asked().launches, vec![launch.clone(), launch]);
}

// Behaviour (#6196): a launch waiting on what may not tell when it arrives, as a store that does not
// answer, counts no failure however often it is tried, and is tried again after the time it gives.
#[tokio::test(start_paused = true)]
async fn a_launch_waiting_on_what_tells_nothing_is_tried_again_in_time_and_counts_no_failure() {
    let world = World::start(RecordingProvider::default(), true);
    let hour = Duration::from_secs(3600);
    let waits = LaunchFailure { message: "the store does not answer".into(), next: AfterFailure::WaitOrRetry(hour) };
    world.provider.asked().launch_error = Some(waits);
    let (launch, _lease) = world.agent("v1");
    // More than the kind's failure limit.
    for tries in 1..=8 {
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(world.provider.asked().launches.len(), tries, "one try an hour");
        assert_eq!(world.reading(&launch), LifecycleReading::InProgress, "a wait is no failure");
        tokio::time::sleep(hour - Duration::from_secs(60)).await;
    }
    world.provider.asked().launch_error = None;
    world.until("ready", |world| world.ready(&launch)).await;
}

// Behaviour (#6196): a launch that waits says on what, also once a try of it has failed.
#[tokio::test(start_paused = true)]
async fn a_launch_says_what_it_waits_on_also_after_a_failed_try() {
    let world = World::start(RecordingProvider::default(), true);
    world.provider.asked().launch_error = Some(LaunchFailure::failed("the store is busy"));
    let (launch, _lease) = world.agent("v1");
    world.until("retrying", |world| matches!(world.reading(&launch), LifecycleReading::Retrying { failures: 1, .. })).await;
    let away = "the store does not answer";
    world.provider.asked().launch_error = Some(LaunchFailure::waits(away));
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(world.terminals.record(&launch).waiting.as_deref(), Some(away));
}

// Behaviour: a launch waiting for its environment's adoption is released when its vessel ends, as
// when the restart lost the environment and the vessel's next launch replaces it: it does not
// stay listed beside its successor's session.
#[tokio::test(start_paused = true)]
async fn a_launch_waiting_for_its_environment_is_released_with_its_vessel() {
    let world = World::start(RecordingProvider::default(), true);
    world.provider.asked().launch_error = Some(LaunchFailure::waits(UNREGISTERED));
    let (launch, lease) = world.agent("v1");
    world.until("tried", |world| !world.provider.asked().launches.is_empty()).await;
    world.vessels.vessels.ready(&lease, "vessel-v1");
    world.vessels.vessels.step(&lease, VesselStep::Lost { reason: "its environment disappeared".into() });
    world.until("released", |world| world.reading(&launch) == LifecycleReading::Released).await;
}

// Behaviour: a launch that failed on nothing that will announce its arrival, as when this home's
// store refused a write, is a counted try, made again on the kind's backoff with no event.
#[tokio::test(start_paused = true)]
async fn a_launch_that_failed_for_now_is_tried_again_unasked() {
    let world = World::start(RecordingProvider::default(), true);
    world.provider.asked().launch_error = Some(LaunchFailure::failed("the store is busy"));
    let (launch, _lease) = world.agent("v1");
    world.until("retrying", |world| matches!(world.reading(&launch), LifecycleReading::Retrying { failures: 1, .. })).await;
    world.provider.asked().launch_error = None;
    world.until("ready", |world| world.ready(&launch)).await;
    assert_eq!(world.provider.asked().launches, vec![launch.clone(), launch]);
}

// Behaviour: a launch that meets a full disk, whichever way it failed, is no failed try however often
// it is tried. It is tried again as its controller hears of room, and not before, and starts once there is.
#[tokio::test(start_paused = true)]
async fn a_launch_that_meets_a_full_disk_goes_on_once_there_is_room() {
    let full = "failed to start session: write hosting epoch: No space left on device (os error 28)";
    for failure in [LaunchFailure::refused(full), LaunchFailure::failed(full)] {
        let world = World::start(RecordingProvider::default(), true);
        world.provider.asked().launch_error = Some(failure);
        let (launch, _lease) = world.agent("v1");
        // Far more than the kind's failure limit.
        for tries in 1..=8 {
            world.until("tried", |world| world.provider.asked().launches.len() >= tries).await;
            tokio::time::sleep(Duration::from_secs(600)).await;
            assert_eq!(world.provider.asked().launches.len(), tries, "not tried on time");
            assert_eq!(world.reading(&launch), LifecycleReading::InProgress, "no room is no failure");
            if tries < 8 {
                world.room.send(()).await.expect("controller");
            }
        }
        world.provider.asked().launch_error = None;
        world.room.send(()).await.expect("controller");
        world.until("ready", |world| world.ready(&launch)).await;
    }
}

// Behaviour: a launch that cannot start gives up at once, tried once; its holder renews it.
#[tokio::test(start_paused = true)]
async fn a_launch_that_cannot_start_gives_up() {
    let world = World::start(RecordingProvider::default(), true);
    world.provider.asked().launch_error = Some(LaunchFailure::refused("terminal pool cleat unavailable"));
    let (launch, _lease) = world.agent("v1");
    world.until("gave up", |world| matches!(world.reading(&launch), LifecycleReading::GaveUp { .. })).await;
    assert_eq!(world.provider.asked().launches, vec![launch]);
}

// Behaviour: an agent whose exit receipt is written ends exited, read as stopped for a resume, and
// what was observed of it is forgotten.
#[tokio::test(start_paused = true)]
async fn an_exited_agent_ends_awaiting_its_resume() {
    let world = World::start(RecordingProvider::default(), true);
    let (launch, _lease) = world.running_agent("v1").await;
    world.provider.asked().exit_code = Some(0);
    assert_eq!(world.sees(&launch, TerminalSight::Unseen).await, Taken::Settled);
    world.until("ended", |world| matches!(world.reading(&launch), LifecycleReading::Lost { .. })).await;
    assert!(world.terminals.record(&launch).exited());
    assert!(world.terminals.terminals.observations().get(&launch).is_none());
}

// Behaviour: an agent whose harness says its exit failed it ends failed, not awaiting a resume.
#[tokio::test(start_paused = true)]
async fn a_harness_failure_on_exit_fails_the_launch() {
    let world = World::start(RecordingProvider::default(), true);
    let (launch, _lease) = world.running_agent("v1").await;
    {
        let mut asked = world.provider.asked();
        asked.exit_code = Some(1);
        asked.exit_failure = Some("credential refused".into());
    }
    assert_eq!(world.sees(&launch, TerminalSight::Unseen).await, Taken::Settled);
    world.until("failed", |world| matches!(world.reading(&launch), LifecycleReading::Failed { .. })).await;
}

// Behaviour (#6027): an agent that exits after its receipt was looked for, and before its session was, ends
// with the code it left all the same.
#[tokio::test(start_paused = true)]
async fn an_exit_while_it_is_looked_for_keeps_its_code() {
    let world = World::start(RecordingProvider::default(), true);
    let (launch, _lease) = world.running_agent("v1").await;
    {
        let mut asked = world.provider.asked();
        asked.exits_when_asked = Some(1);
        asked.exit_failure = Some("credential refused".into());
    }
    assert_eq!(world.sees(&launch, TerminalSight::Unseen).await, Taken::Settled);
    world.until("failed", |world| matches!(world.reading(&launch), LifecycleReading::Failed { .. })).await;
}

// Behaviour: an agent whose screen shows its harness refused its credential fails, though its
// session still runs.
#[tokio::test(start_paused = true)]
async fn a_refused_credential_on_screen_fails_a_running_agent() {
    let world = World::start(RecordingProvider::default(), true);
    let (launch, _lease) = world.running_agent("v1").await;
    let refused = ScreenReading { failure: Some("credential `anthropic` was refused".into()), ..blank() };
    assert_eq!(world.sees(&launch, TerminalSight::Seen(refused)).await, Taken::Settled);
    world.until("failed", |world| matches!(world.reading(&launch), LifecycleReading::Failed { .. })).await;
}

// Behaviour: a pool that cannot be asked is no evidence the session is gone: the launch holds,
// not started again. A pool that says the session is gone ends it lost, not exited, and what its
// hooks reported is dropped then: no release follows.
#[tokio::test(start_paused = true)]
async fn an_unanswering_pool_holds_and_a_gone_session_is_lost() {
    let world = World::start(RecordingProvider::default(), true);
    let (launch, _lease) = world.running_agent("v1").await;
    world.provider.asked().liveness = Some(TerminalLiveness::Unavailable("cleat socket refused".into()));
    assert_eq!(world.sees(&launch, TerminalSight::Unseen).await, Taken::Again, "to be asked again");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(world.ready(&launch), "held while the pool cannot be asked");
    assert!(world.provider.asked().forgotten.is_empty(), "it may still report");
    assert_eq!(world.provider.asked().launches.len(), 1);
    world.provider.asked().liveness = Some(TerminalLiveness::Lost("session gone from the pool".into()));
    assert_eq!(world.sees(&launch, TerminalSight::Unseen).await, Taken::Settled);
    world.until("lost", |world| matches!(world.reading(&launch), LifecycleReading::Lost { .. })).await;
    assert!(!world.terminals.record(&launch).exited());
    world.until("its hook state dropped", |world| world.provider.asked().forgotten == [launch.clone()]).await;
}

// Behaviour: once a running launch's terminal cannot be seen, what was last seen of its screen is not
// read as what it shows, and why its crew cannot reach the daemon is recorded, in memory. It holds,
// to be looked at again; seen again, it reads as its screen does.
#[tokio::test(start_paused = true)]
async fn a_terminal_that_is_not_seen_reads_unobservable_until_it_is() {
    let world = World::start(RecordingProvider::default(), true);
    let (launch, _lease) = world.running_agent("v1").await;
    let idle = || {
        let attention = TerminalAttention {
            state: TerminalAttentionState::Idle,
            as_of: flotilla_resources::clock::now(),
            source: TerminalAttentionSource::Screen,
        };
        TerminalSight::Seen(ScreenReading { attention: Some(attention), occupancy: TerminalOccupancy::Occupied, ..blank() })
    };
    let observed = || {
        let observation = world.terminals.terminals.observations().get(&launch).expect("observed");
        (observation.attention.expect("attention").state, observation.occupancy, observation.daemon_unreachable)
    };
    assert_eq!(world.sees(&launch, idle()).await, Taken::Settled);
    assert_eq!(observed(), (TerminalAttentionState::Idle, TerminalOccupancy::Occupied, None));

    world.provider.asked().unreachable = Some("no route to the daemon".into());
    assert_eq!(world.sees(&launch, TerminalSight::Unseen).await, Taken::Again);
    assert_eq!(observed(), (TerminalAttentionState::Unobservable, TerminalOccupancy::Unknown, Some("no route to the daemon".into())));
    assert!(world.ready(&launch));

    tokio::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(world.sees(&launch, idle()).await, Taken::Settled);
    assert_eq!(observed(), (TerminalAttentionState::Idle, TerminalOccupancy::Occupied, None));
}

// Behaviour: a crew's session whose vessel lease this store does not read (its replica missing or
// behind) keeps running: a lease that does not read has not ended. A lease's end releases it
// (`an_ended_lease_releases_its_session`).
#[tokio::test(start_paused = true)]
async fn a_session_whose_lease_is_not_read_keeps_running() {
    let world = World::start(RecordingProvider::default(), true);
    let launch = world.terminals.request(&TerminalsFixture::agent("unread#1", "lead", ENVIRONMENT));
    world.until("ready", |world| world.ready(&launch)).await;
    // Another session realised after: the controller has passed this one since.
    world.running_agent("v2").await;
    assert!(world.ready(&launch), "running while its lease is not read");
    assert!(world.provider.asked().killed.is_empty());
}

// Behaviour: once its vessel's lease ends, a crew's session is released: a turn already typed
// settles, then the process is killed and its exit receipt and harness files removed.
#[tokio::test(start_paused = true)]
async fn an_ended_lease_releases_its_session() {
    let world = World::start(RecordingProvider::default(), true);
    let (launch, lease) = world.running_agent("v1").await;
    world.vessels.vessels.ready(&lease, "vessel-v1");
    world.vessels.vessels.step(&lease, VesselStep::Lost { reason: "its environment disappeared".into() });
    world.until("released", |world| world.reading(&launch) == LifecycleReading::Released).await;
    let asked = world.provider.asked();
    let session = format!("pool-{launch}");
    assert_eq!(asked.settled, vec![session.clone()]);
    assert_eq!(asked.killed, vec![session]);
    assert_eq!(asked.receipts_removed, vec![launch.clone()]);
    assert_eq!(asked.cleaned, vec![launch]);
}

// Behaviour: an ended container took its sessions with it: they are released without asking
// its gone runtime anything.
#[tokio::test(start_paused = true)]
async fn an_ended_environment_releases_its_sessions_without_provider_work() {
    let world = World::start_in(RecordingProvider::default(), true, &docker());
    let (launch, _lease) = world.running_agent("v1").await;
    world.vessels.environments.lose(ENVIRONMENT, "container removed");
    world.until("released", |world| world.reading(&launch) == LifecycleReading::Released).await;
    let asked = world.provider.asked();
    assert!(asked.killed.is_empty() && asked.cleaned.is_empty() && asked.receipts_removed.is_empty());
}

// Behaviour (item 12): a host-direct environment's end stops none of its processes, so its
// sessions are still killed and cleaned when they are released.
#[tokio::test(start_paused = true)]
async fn an_ended_host_direct_environments_sessions_are_still_killed() {
    let world = World::start(RecordingProvider::default(), true);
    let (launch, _lease) = world.running_agent("v1").await;
    world.vessels.environments.lose(ENVIRONMENT, "host-direct environment ended");
    world.until("released", |world| world.reading(&launch) == LifecycleReading::Released).await;
    let asked = world.provider.asked();
    assert_eq!(asked.killed, vec![format!("pool-{launch}")]);
    assert_eq!(asked.cleaned, vec![launch]);
}

// Behaviour: a session whose kill fails stays releasing and is tried again on its own until the
// kill goes through; only then is it released.
#[tokio::test(start_paused = true)]
async fn a_session_whose_kill_fails_is_kept_until_it_is_killed() {
    let world = World::start(RecordingProvider::default(), true);
    let (launch, lease) = world.running_agent("v1").await;
    world.provider.asked().unreachable_pool = Some("cleat socket refused".into());
    world.vessels.vessels.ready(&lease, "vessel-v1");
    world.vessels.vessels.step(&lease, VesselStep::Released);
    world.until("a kill tried", |world| !world.provider.asked().killed.is_empty()).await;
    assert_ne!(world.reading(&launch), LifecycleReading::Released, "kept while its kill fails");
    world.provider.asked().unreachable_pool = None;
    world.until("released", |world| world.reading(&launch) == LifecycleReading::Released).await;
    assert!(world.provider.asked().cleaned.contains(&launch));
}

// Behaviour: what a pool still runs under a session's name is killed as its launch ends, and at the
// start where it ended before. A session that is not one of this home's launches is left, and so is
// one whose session is launched again.
#[tokio::test(start_paused = true)]
async fn what_runs_under_an_ended_sessions_name_is_killed_as_it_ends() {
    for started_after in [false, true] {
        let world = World::start(RecordingProvider::default(), true);
        let _following = world.terminals.terminals.follow(Arc::clone(&world.service)).expect("follow");
        let sweep = || {
            let records = Arc::clone(&world.terminals.terminals) as Arc<dyn TerminalRecords>;
            let failed = |error: &str| panic!("{error}");
            tokio::spawn(reclaim_terminal_orphans(records, Arc::clone(&world.provider), futures::stream::pending(), failed))
        };
        let running = (!started_after).then(sweep);
        let (launch, lease) = world.running_agent("v1").await;
        let session = world.terminals.record(&launch).session_name().to_owned();
        world.provider.asked().pool = vec![session.clone(), "someone-elses".into()];
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
        assert!(world.provider.asked().killed.is_empty(), "it runs");

        world.vessels.vessels.ready(&lease, "vessel-v1");
        world.vessels.vessels.step(&lease, VesselStep::Released);
        world.until("released", |world| world.reading(&launch) == LifecycleReading::Released).await;
        let running = running.unwrap_or_else(sweep);
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        assert_eq!(world.provider.asked().killed, [format!("pool-{launch}"), session], "started after: {started_after}");
        running.abort();
    }
}
