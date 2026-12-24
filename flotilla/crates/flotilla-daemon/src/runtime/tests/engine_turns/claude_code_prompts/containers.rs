//! A crew in a Docker container, whose agent may answer late, over the real Docker provider.

use flotilla_environment::environment::docker::{DockerAgentSettings, DockerEnvironmentProvider};

use super::*;
use crate::runtime::{tasks::spawn_provisioned_environment_reconciliation_task, tests::vessel_agent::memory::MemoryAgent};

/// The Docker CLI, a process boundary, of a host with one running container.
struct OneContainer {
    environment: &'static str,
    /// The host's side of the container's `/run/drydock`.
    run: PathBuf,
}

#[async_trait]
impl CommandRunner for OneContainer {
    async fn run(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<String, String> {
        match args {
            _ if cmd != "docker" => Err(format!("no {cmd} here")),
            ["ps", ..] => {
                let mounts = json!([{ "host_path": self.run, "environment_path": "/run/drydock", "mode": "rw" }]);
                Ok(format!("container container\t{}\timage\t{mounts}", self.environment))
            }
            ["inspect", "--format", "{{json .Config.Env}}", _] => Ok("[]".into()),
            ["inspect", _] => Ok(include_str!("../../../../../../flotilla-environment/src/environment/fixtures/oomd-exit137.json")
                .replace("exited", "running")),
            ["exec", ..] => Ok(String::new()),
            _ => Err(format!("unexpected subprocess: {cmd} {args:?}")),
        }
    }
    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        self.run(cmd, args, cwd, label).await.map(|stdout| CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) })
    }
    async fn exists(&self, _: &str, _: &[&str]) -> bool {
        false
    }
}

/// A crew's Docker container, whose agent outlives the daemons that reach it.
struct Container {
    root: TempDir,
    agent: Arc<MemoryAgent>,
    /// The crew's launch in it.
    launch: String,
    /// The running daemon's state, and its passes over its containers.
    daemon: Option<(Arc<ControllerRuntimeState>, tokio::task::JoinHandle<()>)>,
}

impl Container {
    const ENVIRONMENT: &'static str = "crew-container";

    /// Moves `crew` into a container, its daemon stopped.
    async fn holding(crew: &mut Playback) -> Self {
        let root = TempDir::new().expect("the agents' runtime root");
        let run = root.path().join("vessel/guest");
        for side in ["vessel/guest", "vessel/host"] {
            fs::create_dir_all(root.path().join(side)).expect("the agent's directories");
        }
        crew.stop_daemon().await;
        engine(&crew.crew.daemon).terminals.exited(&crew.crew.launch, "moved");
        create_ready_docker_environment(&crew.crew.daemon, Self::ENVIRONMENT, "container", BTreeSet::new()).await;
        crew.session = "next-agent";
        let launch = crew.launch_in(Self::ENVIRONMENT, crew.session);
        Self { root, agent: MemoryAgent::in_container(run), launch, daemon: None }
    }

    /// The daemon starts, as `restore` starts it: a first pass over its containers, then one each
    /// `interval`, and delivery.
    async fn start_daemon(&mut self, crew: &mut Playback, interval: Duration) {
        let agent = Arc::clone(&self.agent);
        let docker = OneContainer { environment: Self::ENVIRONMENT, run: self.root.path().join("vessel/guest") };
        let provider = DockerEnvironmentProvider::new(Arc::new(docker))
            .with_agent_settings(DockerAgentSettings { runtime_root: self.root.path().into(), executable: self.root.path().join("agent") })
            .with_agent_connector(Arc::new(move |_| agent.clone()));
        // The interior's providers, as the first pass's probe finds them.
        if crew.crew.daemon.environment_registry_for_environment(&EnvironmentId::new(Self::ENVIRONMENT)).is_none() {
            let [handle] = provider.list().await.expect("the inventory").try_into().unwrap_or_else(|_| panic!("one container"));
            let registry = Some(Arc::clone(&crew.crew.registry));
            crew.crew
                .daemon
                .register_provisioned_environment(EnvironmentId::new(Self::ENVIRONMENT), handle, EnvironmentBag::new(), registry)
                .expect("the container's providers");
        }
        let mut registry = ProviderRegistry::clone(&crew.crew.registry);
        let descriptor = ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, "docker");
        registry.environment_providers.insert("docker", descriptor, Arc::new(provider));
        let engine = &crew.crew;
        let state = ControllerRuntimeState::new(
            Arc::clone(&engine.daemon),
            Arc::clone(&engine.config),
            Arc::new(registry),
            None,
            engine.profile.host_id.clone(),
            engine.profile.host_direct_environment_name(),
        );
        let state = Arc::new(state.with_environment_tools(EnvironmentToolProvisioner::new(Vec::new())));
        let passes = spawn_provisioned_environment_reconciliation_task(Arc::clone(&state), NAMESPACE.into(), interval);
        self.daemon = Some((Arc::clone(&state), passes));
        let delivery = MessageDelivery::new(state, Arc::clone(&engine.primitives), NAMESPACE.into(), RuntimeHealth::default());
        crew.start(delivery).await;
    }

    async fn stop_daemon(&mut self, crew: &mut Playback) {
        let (state, passes) = self.daemon.take().expect("a running daemon");
        passes.abort();
        assert!(state.delivery_stop.settle(Duration::from_secs(10)).await, "delivery answers the stop");
        (&mut crew.delivery).await.expect("delivery ends at the stop");
    }

    /// Whether the agent serves flotillad in the container.
    fn serves_daemon(&self) -> bool {
        self.root.path().join("vessel/guest/flotillad.sock").exists()
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        if let Some((_, passes)) = &self.daemon {
            passes.abort();
        }
    }
}

// A roll starts the daemon while a container's agent does not answer, before or after its session is
// identified; or the agent goes away while the daemon runs. Once it answers, the next pass over the
// containers, or its supervision's signal, has the waiting messages typed at once, and only once.
#[tokio::test(start_paused = true)]
async fn messages_wait_for_a_containers_agent_and_are_then_typed_once() {
    const INTERVAL: Duration = Duration::from_secs(10 * 60);
    for (slow_at_start, identified) in [(true, false), (true, true), (false, true)] {
        let case = format!("slow at the start {slow_at_start}, identified {identified}");
        let mut crew = Playback::of("idle").await;
        let mut container = Container::holding(&mut crew).await;
        if identified {
            crew.play_through("SessionStart").await;
        }
        if slow_at_start {
            container.agent.stop();
            crew.send_unseen(&["first", "second"]).await;
            container.start_daemon(&mut crew, INTERVAL).await;
            assert!(!container.serves_daemon(), "{case}");
        } else {
            container.start_daemon(&mut crew, INTERVAL).await;
            container.agent.stop();
            crew.send_unseen(&["first", "second"]).await;
        }
        tokio::time::sleep(HOLD).await;
        crew.assert_waiting(&["first", "second"], &case).await;
        container.agent.restart();
        // Supervision looks for a lost agent at most a minute apart; one yet to answer waits for a pass.
        let taken_up = if slow_at_start { INTERVAL - HOLD } else { Duration::from_secs(61) };
        tokio::time::sleep(taken_up).await;
        assert!(container.serves_daemon(), "{case}");
        crew.assert_taken_up(&["first", "second"], &case).await;
        tokio::time::sleep(INTERVAL * 2).await;
        assert_eq!(crew.typed().await.len(), 1, "{case}: no later pass types them again");
    }
}

// A launch takes a message up and ends while no daemon runs, and the next one starts in the same
// container before its agent answers. What the first took is not known until then, so the next waits.
#[tokio::test(start_paused = true)]
async fn a_launch_beside_an_ended_ones_unread_transcript_is_not_typed_what_that_took_up() {
    const INTERVAL: Duration = Duration::from_secs(10 * 60);
    let mut crew = Playback::of("absorbed_mid_turn").await;
    let mut container = Container::holding(&mut crew).await;
    container.start_daemon(&mut crew, INTERVAL).await;
    crew.play_through("PreToolUse").await;
    crew.send("taken-up", "Waiting message 1.").await;
    crew.play_through("enqueue").await;
    container.stop_daemon(&mut crew).await;
    crew.play_through("attachment").await;
    engine(&crew.crew.daemon).terminals.exited(&container.launch, "killed");
    tokio::time::sleep(Duration::from_secs(1)).await;
    container.agent.stop();
    container.start_daemon(&mut crew, INTERVAL).await;
    let next = crew.launch_in(Container::ENVIRONMENT, crew.session);
    tokio::time::sleep(HOLD).await;
    assert_eq!(crew.typed().await.len(), 1, "the next launch is not typed it");
    assert_eq!(crew.crew.phase("taken-up").await, Some(MessagePhase::Deliverable), "it waits");

    container.agent.restart();
    tokio::time::sleep(INTERVAL).await;
    assert_eq!(crew.received_by("taken-up").await, Some(container.launch.clone()));
    crew.crew.send("later", "principal:operator", MessageRelation::Supervisor, "Another message.").await;
    crew.settle().await;
    let typed = crew.typed().await;
    assert_eq!(typed.len(), 2, "{typed:?}");
    assert!(typed[1].contains("Another message.") && !typed[1].contains("Waiting"), "to {next}: {typed:?}");
}
