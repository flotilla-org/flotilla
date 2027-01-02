//! Crews aboard drydock's Docker kind: a drydockd of this test's process over a stand-in for the
//! Docker Engine, whose containers each run a real vessel agent on this host.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{atomic::Ordering, Arc, Mutex},
    time::Duration,
};

use drydock::agent::stand_in::Gateway;
use drydock_host::{
    docker_engine::{
        stand_in::{Agents, End, Engine},
        DockerEngineModule,
    },
    module::{self, ByteStream, Credentials, Module, Network, Operations, Provider, ProvisionResult},
};
use drydock_protocol::{
    Capabilities, Environment, PrepareRequest, Prepared, ProviderConfiguration, ProvisionRequest, Reach, Readiness, WayIn,
};
use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::CrewMix;
use flotilla_protocol::table::Row;
use flotilla_resources::FulfilmentKind;

use crate::{
    drydockd::{drydockd_of, host_over, in_a_release, lab_kind, publishing, Ashore, Served},
    text,
    vessel_providers::{crew_told, ended, realised, replaced, told, MINUTE},
};

/// The module under test, its vessels' programs seeing this host's files at the test's own root.
struct OnThisHost(PathBuf);

struct Docker {
    provider: Arc<dyn Provider>,
    workspace: String,
}

#[async_trait::async_trait]
impl Module for OnThisHost {
    fn version(&self) -> &str {
        "test"
    }
    async fn configure(
        &self,
        name: &str,
        settings: &ProviderConfiguration,
        network: Arc<dyn Network>,
    ) -> module::Result<Arc<dyn Provider>> {
        let provider = DockerEngineModule::default().configure(name, settings, network).await?;
        Ok(Arc::new(Docker { provider, workspace: self.0.display().to_string() }))
    }
}

#[async_trait::async_trait]
impl Provider for Docker {
    fn operations(&self) -> Operations<'_> {
        self.provider.operations()
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities { host_filesystem: true, workspace_root: self.workspace.clone(), ..self.provider.capabilities() }
    }
    fn ways_in(&self) -> Vec<WayIn> {
        self.provider.ways_in()
    }
    fn readiness(&self, credentials: &Credentials) -> Readiness {
        self.provider.readiness(credentials)
    }
    async fn refresh_readiness(&self, credentials: &Credentials) {
        self.provider.refresh_readiness(credentials).await;
    }
    async fn prepare(&self, request: PrepareRequest, credentials: &Credentials) -> module::Result<Prepared> {
        self.provider.prepare(request, credentials).await
    }
    async fn provision(&self, request: ProvisionRequest, credentials: &Credentials) -> ProvisionResult {
        self.provider.provision(request, credentials).await
    }
    async fn list(&self, credentials: &Credentials) -> module::Result<Vec<Environment>> {
        self.provider.list(credentials).await
    }
    async fn inspect(&self, id: &str, credentials: &Credentials) -> module::Result<Environment> {
        self.provider.inspect(id, credentials).await
    }
    async fn destroy(&self, id: &str, credentials: &Credentials) -> module::Result<()> {
        self.provider.destroy(id, credentials).await
    }
    async fn reach(&self, id: &str, credentials: &Credentials) -> module::Result<Reach> {
        self.provider.reach(id, credentials).await
    }
    async fn relay(&self, id: &str, credentials: &Credentials) -> module::Result<ByteStream> {
        self.provider.relay(id, credentials).await
    }
}

/// The containers' agents, each kept once its container ran, and whether it runs.
struct Crews {
    root: PathBuf,
    agents: Mutex<BTreeMap<String, (Arc<Gateway>, bool)>>,
}

impl Agents for Crews {
    fn start(&self, id: &str) {
        let mut agents = self.agents.lock().expect("agents");
        let (agent, runs) = agents.entry(id.to_owned()).or_insert_with(|| (Ashore::agent(&self.root, id), true));
        if !std::mem::replace(runs, true) {
            agent.restart().expect("the agent runs again");
        }
    }
    fn end(&self, id: &str) {
        if let Some((agent, runs)) = self.agents.lock().expect("agents").get_mut(id) {
            agent.stop();
            *runs = false;
        }
    }
    fn socket(&self, id: &str) -> PathBuf {
        self.root.join(id).join("agent.sock")
    }
}

/// A drydockd of one instance over an engine.
struct Berths {
    ground: Ashore,
    engine: Engine,
    _serving: Served,
}

impl Berths {
    async fn open() -> Self {
        let ground = Ashore::new();
        let root = ground.path().to_owned();
        let crews = Crews { root: root.clone(), agents: Mutex::default() };
        let engine = Engine { agents: Some(Arc::new(crews)), ..Engine::default() };
        engine.serve(&root.join("engine.sock"));
        let module: Arc<dyn Module> = Arc::new(OnThisHost(root.join("workspace")));
        host_over(&root, [("docker_engine".to_owned(), module)].into()).await;
        let config = format!(
            "[providers.sandbox]\nmodule = \"docker_engine\"\nsettings = {{ endpoint = \"unix://{}\" }}\n",
            root.join("engine.sock").display()
        );
        let _serving = Served::at(root.join("drydock.sock"), drydockd_of(&root, &config).await);
        Self { ground, engine, _serving }
    }

    /// A daemon whose crews work on, and leave work nobody pushed if `unpushed`.
    async fn flotillad(&self, unpushed: bool) -> TestDaemon {
        let publishing = publishing(&self.ground.path().join("drydock.sock"));
        let vcs = if unpushed { "unpushed_rate = 1.0" } else { "" };
        let daemon = TestDaemon::builder().settings(&publishing).vcs(vcs).agent("turn_delay_ms = 86400000").cleat(true).start().await;
        daemon.apply::<FulfilmentKind>("sandboxes", lab_kind("sandbox")).await;
        daemon
    }

    /// The containers there are, and whether each runs.
    fn held(&self) -> Vec<(String, bool)> {
        let held = self.engine.containers.lock().expect("containers");
        let text = |value: &serde_json::Value| value.as_str().expect("text").to_owned();
        held.iter().map(|container| (text(&container["Id"]), container["State"]["Status"] == "running")).collect()
    }
}

/// Moves the clock on while a drydockd waits for an agent: a daemon that asked it something holds the
/// clock still until it answers.
fn clock_goes_on() -> tokio::task::JoinHandle<()> {
    let (tick, mut ticks) = tokio::sync::mpsc::channel(1);
    std::thread::spawn(move || {
        while tick.blocking_send(()).is_ok() {
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    tokio::spawn(async move {
        while ticks.recv().await.is_some() {
            tokio::time::advance(Duration::from_millis(100)).await;
        }
    })
}

/// A crew at work with its clone in its vessel: its convoy, and the vessel's environment.
async fn aboard(daemon: &TestDaemon) -> (String, String) {
    let convoy = daemon.dispatch(CrewMix::Coder, "sandboxes").await;
    at_work(daemon, &convoy).await;
    let environment = realised(daemon).await;
    (convoy, environment)
}

async fn at_work(daemon: &TestDaemon, convoy: &str) {
    let working = |row: &Row| text(row, "convoy") == convoy && text(row, "activity") == "Working";
    daemon.wait_row("its crew at work", "agent_session", "", working).await;
}

/// Longer than an ended vessel waits to be looked into, and a silent one is waited for.
const LOOKED: Duration = Duration::from_secs(4 * 60);

const HOLDS_WORK: &str = "holds work that exists nowhere else";
const NOT_KNOWN: &str = "not known";

fn stopped(id: &str) -> (String, bool) {
    (id.to_owned(), false)
}
fn running(id: &str) -> (String, bool) {
    (id.to_owned(), true)
}

// A clean one goes without a word, and one with unpushed work is kept stopped and its crew told of it
// once, over a restart too.
#[tokio::test(start_paused = true)]
async fn a_stopped_container_is_looked_into() {
    if !in_a_release("drydock_docker_vessels::a_stopped_container_is_looked_into") {
        return;
    }
    for unpushed in [false, true] {
        let berths = Berths::open().await;
        let mut daemon = berths.flotillad(unpushed).await;
        let (convoy, left) = aboard(&daemon).await;
        berths.engine.end("c0", End::Stopped);
        replaced(&daemon, &left).await;
        for restarted in [false, true] {
            let case = format!("unpushed {unpushed}, restarted {restarted}");
            tokio::time::sleep(LOOKED).await;
            let to_crew = crew_told(&daemon, &convoy, &left).await;
            if unpushed {
                assert!(matches!(to_crew.as_slice(), [one] if one.contains(HOLDS_WORK)), "{case}: {to_crew:?}");
                assert_eq!(berths.held(), [stopped("c0"), running("c1")], "{case}");
            } else {
                assert_eq!(to_crew, [""; 0], "{case}");
                assert_eq!(berths.held(), [running("c1")], "{case}");
            }
            assert_eq!(told(&daemon, &left).await, [""; 0], "{case}: no person is told");
            daemon = daemon.restart().await;
        }
        Ashore::sweep(&daemon).await;
    }
}

// Where the convoy is abandoned before anyone looked, a clean one goes as well, and a person is told once
// of one with unpushed work: no crew is left to tell.
#[tokio::test(start_paused = true)]
async fn an_abandoned_convoy_leaves_no_clean_container() {
    if !in_a_release("drydock_docker_vessels::an_abandoned_convoy_leaves_no_clean_container") {
        return;
    }
    for unpushed in [false, true] {
        let berths = Berths::open().await;
        let mut daemon = berths.flotillad(unpushed).await;
        let (convoy, left) = aboard(&daemon).await;
        berths.engine.end("c0", End::Stopped);
        daemon.wait_row("Lost", "environment", "", |row| text(row, "resource.name") == left && text(row, "ending") == "Lost").await;
        ended(&daemon, &convoy).await;
        for restarted in [false, true] {
            let case = format!("unpushed {unpushed}, restarted {restarted}");
            tokio::time::sleep(LOOKED).await;
            let asked = told(&daemon, &left).await;
            if unpushed {
                assert!(matches!(asked.as_slice(), [one] if one.contains(HOLDS_WORK)), "{case}: {asked:?}");
                assert_eq!(berths.held(), [stopped("c0")], "{case}");
            } else {
                assert_eq!(asked, [""; 0], "{case}");
                assert_eq!(berths.held(), [], "{case}");
            }
            daemon = daemon.restart().await;
        }
        Ashore::sweep(&daemon).await;
    }
}

// One whose look fails, or gets no answer, is kept stopped and told of once as not looked at; a look that
// gets its answer after a restart settles it.
#[tokio::test(start_paused = true)]
async fn a_container_nobody_can_look_into_is_kept_stopped() {
    if !in_a_release("drydock_docker_vessels::a_container_nobody_can_look_into_is_kept_stopped") {
        return;
    }
    for fails in [Some("start"), Some("exec"), None] {
        let case = fails.map_or("its agent is silent".to_owned(), |fails| format!("its {fails} fails"));
        let berths = Berths::open().await;
        let daemon = berths.flotillad(false).await;
        let (convoy, left) = aboard(&daemon).await;
        match fails {
            Some(fails) => berths.engine.fails.lock().expect("fails").insert(("c0", fails)),
            None => berths.engine.silent.lock().expect("silent").insert("c0"),
        };
        berths.engine.end("c0", End::Stopped);
        replaced(&daemon, &left).await;
        for _ in 0..2 {
            tokio::time::sleep(LOOKED).await;
            let to_crew = crew_told(&daemon, &convoy, &left).await;
            assert!(matches!(to_crew.as_slice(), [one] if one.contains(NOT_KNOWN)), "{case}: {to_crew:?}");
            assert_eq!(berths.held(), [stopped("c0"), running("c1")], "{case}");
        }
        berths.engine.fails.lock().expect("fails").clear();
        berths.engine.silent.lock().expect("silent").clear();
        let daemon = daemon.restart().await;
        tokio::time::sleep(LOOKED).await;
        assert_eq!(berths.held(), [running("c1")], "{case}: it is looked at");
        Ashore::sweep(&daemon).await;
    }
}

// A vessel that goes at any step of its agent being put in has its crew started again, and nothing is left
// of it.
#[tokio::test(start_paused = true)]
async fn a_container_that_goes_as_its_agent_is_put_in_is_replaced() {
    if !in_a_release("drydock_docker_vessels::a_container_that_goes_as_its_agent_is_put_in_is_replaced") {
        return;
    }
    const SOON: Duration = Duration::from_secs(2);
    let clock = clock_goes_on();
    let berths = Berths::open().await;
    let daemon = berths.flotillad(false).await;
    // Its start, its agent's directory, file, place and start, each process of these made and then run;
    // the streams to its agent; and, of all its agent says from then on, while it is set up and the
    // crew's checkout is made.
    for (end, steps) in [
        (End::Removed, &[0, 4, 7, 9, 40, 66][..]),
        (End::Removing(SOON), &[2, 7, 9, 40, 66]),
        (End::Killed(SOON), &[2, 4, 7, 9, 40, 66]),
        (End::Stopped, &[0, 7, 9, 40]),
    ] {
        for step in steps {
            let case = format!("{end:?} at step {step}");
            let made = berths.engine.made.load(Ordering::Relaxed);
            *berths.engine.ends.lock().expect("ends") = Some((*step, end));
            let convoy = daemon.dispatch(CrewMix::Coder, "sandboxes").await;
            let works = tokio::time::timeout(4 * MINUTE, async {
                at_work(&daemon, &convoy).await;
                // One killed as its crew came up is still said to run.
                tokio::time::sleep(2 * SOON).await;
                at_work(&daemon, &convoy).await;
            });
            assert!(works.await.is_ok(), "{case}: its crew is at work");
            assert!(berths.engine.ends.lock().expect("ends").is_none(), "{case}: the first went");
            let held = berths.held();
            // One that stopped before anything ran in it may be started again.
            let another = |id: &str| (end, *step) == (End::Stopped, 0) || id != format!("c{made}");
            assert!(matches!(held.as_slice(), [(id, true)] if another(id)), "{case}: {held:?}");
            ended(&daemon, &convoy).await;
            daemon.wait_logged("convoy", &convoy, "Retired").await;
        }
    }
    clock.abort();
    Ashore::sweep(&daemon).await;
}
