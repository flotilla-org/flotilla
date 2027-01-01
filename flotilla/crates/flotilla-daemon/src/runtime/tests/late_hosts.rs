//! A host, or a tool on one, that does not answer as the daemon starts is used once it does (#5446).

use std::{borrow::Cow, os::unix::fs::PermissionsExt};

use flotilla_environment::environment::{EnvironmentInput, ProviderAdvertisement};
use flotilla_protocol::{Command, CommandAction};
use flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY;

use super::*;
use crate::{runtime::local_host::LocalHost, testkits::engine::admit_convoy};

const REMOTE: &str = "beaufort-id";

/// What the host and its network do now.
#[derive(Clone, Copy, PartialEq)]
enum Remote {
    /// Its SSH connections fail.
    Down,
    /// It answers, except that `claude`'s probe does not finish.
    SlowClaude,
    Up,
}

/// The process boundary: `ssh` runs its command in this machine's `home`, with only the programs of
/// `home/bin` beside the system's; `docker` is the daemon host's, and answers or does not finish.
struct Boundary {
    home: PathBuf,
    remote: std::sync::Mutex<Remote>,
    docker: std::sync::atomic::AtomicBool,
}

impl Boundary {
    fn new(home: PathBuf, remote: Remote) -> Arc<Self> {
        fs::create_dir_all(home.join("bin")).expect("bin");
        let state = home.join(".local/state/flotilla");
        fs::create_dir_all(&state).expect("state");
        fs::write(state.join("host-id"), format!("{REMOTE}\n")).expect("host id");
        let boundary = Self { home, remote: std::sync::Mutex::new(remote), docker: Default::default() };
        boundary.install("cleat");
        Arc::new(boundary)
    }

    fn install(&self, program: &str) {
        let path = self.home.join("bin").join(program);
        fs::write(&path, format!("#!/bin/sh\necho '{program} 1.0.0'\n")).expect("program");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("executable");
    }

    fn set(&self, remote: Remote) {
        *self.remote.lock().expect("remote") = remote;
    }

    /// The words that run `args`' remote command here.
    async fn remote(&self, args: &[&str]) -> Result<Vec<String>, String> {
        let command = args.last().expect("remote command").to_string();
        let now = *self.remote.lock().expect("remote");
        match now {
            Remote::Down => return Err("ssh: connect to host beaufort.example port 22: No route to host".into()),
            Remote::SlowClaude if command.contains("flotilla-binary-discovery") && command.contains("claude") => {
                std::future::pending::<()>().await
            }
            Remote::SlowClaude | Remote::Up => {}
        }
        let home = self.home.display();
        let mut words = vec!["-i".into(), format!("HOME={home}"), format!("PATH={home}/bin:/usr/bin:/bin")];
        let run = self.home.join("run");
        words.extend(run.is_dir().then(|| format!("XDG_RUNTIME_DIR={}", run.display())));
        words.extend(["sh".into(), "-c".into(), command]);
        Ok(words)
    }
}

#[async_trait]
impl CommandRunner for Boundary {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        match cmd {
            "ssh" => {
                let words = self.remote(args).await?;
                ProcessCommandRunner.run("env", &words.iter().map(String::as_str).collect::<Vec<_>>(), cwd, label).await
            }
            "docker" => Err("no Docker daemon".into()),
            _ => NoPrProcessRunner.run(cmd, args, cwd, label).await,
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        match (cmd, args) {
            ("ssh", _) => {
                let words = self.remote(args).await?;
                ProcessCommandRunner.run_output("env", &words.iter().map(String::as_str).collect::<Vec<_>>(), cwd, label).await
            }
            ("docker", ["--version"] | ["buildx", "version"]) => {
                if !self.docker.load(std::sync::atomic::Ordering::SeqCst) {
                    std::future::pending::<()>().await;
                }
                Ok(CommandOutput { stdout: "Docker version 27.0.0".into(), stderr: String::new(), exit_code: Some(0) })
            }
            ("docker", ["context", "inspect"]) => {
                let stdout = r#"[{"Name":"default","Endpoints":{"docker":{"Host":"unix:///var/run/docker.sock"}}}]"#.into();
                Ok(CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) })
            }
            ("docker", _) => Err("no Docker daemon".into()),
            _ => NoPrProcessRunner.run_output(cmd, args, cwd, label).await,
        }
    }

    async fn run_with_input(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        label: &ChannelLabel,
        input: Cow<'_, [u8]>,
    ) -> Result<String, String> {
        if cmd != "ssh" {
            return NoPrProcessRunner.run_with_input(cmd, args, cwd, label, input).await;
        }
        let words = self.remote(args).await?;
        ProcessCommandRunner.run_with_input("env", &words.iter().map(String::as_str).collect::<Vec<_>>(), cwd, label, input).await
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        self.run(cmd, args, Path::new("/"), &ChannelLabel::Default).await.is_ok()
    }
}

/// A daemon over `boundary`, with its controllers, driving the SSH host of its `hosts.toml`.
struct Running {
    daemon: Arc<InProcessDaemon>,
    runtime: DaemonRuntime,
    temp: TempDir,
}

const LISTED: &str = r#"
[hosts.beaufort]
hostname = "beaufort.example"
expected_host_name = "beaufort"
user = "crew"
ssh_host = true
supplies = [{ name = "tools", path = ["~/bin"] }]
"#;

impl Running {
    async fn start(remote: Remote) -> (Self, Arc<Boundary>) {
        Self::start_with(remote, RuntimeOptions::default()).await
    }

    async fn start_with(remote: Remote, options: RuntimeOptions) -> (Self, Arc<Boundary>) {
        let temp = TempDir::new().expect("tempdir");
        let base = temp.path().join("config");
        fs::create_dir_all(&base).expect("config");
        fs::write(base.join("daemon.toml"), "machine_id = \"late-hosts-test\"\n").expect("daemon config");
        fs::write(base.join("hosts.toml"), LISTED).expect("hosts");
        let boundary = Boundary::new(temp.path().join("ssh"), remote);
        (Self::over(temp, &boundary, options).await, boundary)
    }

    /// The daemon stopped, and started again with `hosts` as its `hosts.toml`.
    async fn restarted_with(self, boundary: &Arc<Boundary>, hosts: &str) -> Self {
        let Self { daemon, runtime, temp } = self;
        runtime.shutdown().await;
        drop(daemon);
        fs::write(temp.path().join("config/hosts.toml"), hosts).expect("hosts");
        Self::over(temp, boundary, RuntimeOptions::default()).await
    }

    /// Whether the SSH host's Host and its kind are held.
    async fn published(&self) -> (bool, bool) {
        let reads = self.daemon.resource_reads();
        let kind = flotilla_resources::host_direct_environment_name(REMOTE);
        let host = reads.keyed::<Host>().get(NAMESPACE, REMOTE).await.is_ok();
        (host, reads.keyed::<FulfilmentKind>().get(NAMESPACE, &kind).await.is_ok())
    }

    async fn over(temp: TempDir, boundary: &Arc<Boundary>, options: RuntimeOptions) -> Self {
        let config = Arc::new(ConfigStore::with_base(temp.path().join("config")));
        let mut discovery = git_process_discovery(false);
        discovery.runner = Arc::clone(boundary) as Arc<dyn CommandRunner>;
        let all = flotilla_discovery::FactoryRegistry::default_all();
        discovery.factories.terminal_pools = all.terminal_pools;
        discovery.factories.environment_providers = all.environment_providers;
        let mut detectors = flotilla_discovery::detectors::default_host_detectors();
        detectors.retain(|detector| matches!(detector.binary(), None | Some("cleat" | "claude" | "docker" | "docker-buildx")));
        discovery.host_detectors = Arc::new(detectors);
        let name = flotilla_protocol::HostName::new("late");
        let daemon = InProcessDaemon::new_with_resource_backend(Vec::new(), Arc::clone(&config), discovery, name).await;
        // An earlier run of the daemon asked for the SSH host's environment.
        let spec = EnvironmentSpec {
            provider_address: Some(format!("host:{REMOTE}/provider:host-direct").parse().expect("address")),
            host_direct: Some(HostDirectEnvironmentSpec { host_ref: REMOTE.into(), repo_default_dir: "/work".into() }),
            ..Default::default()
        };
        let service = daemon.decided_store();
        flotilla_provisioning_testkit::EnvironmentFixture::over(service.home(), service.store()).request(
            &flotilla_resources::host_direct_environment_name(REMOTE),
            &spec,
            None,
        );
        let runtime =
            DaemonRuntime::start_with_options(Arc::clone(&daemon), config, None, options).await.expect("startup waits for no host");
        Self { daemon, runtime, temp }
    }

    async fn host(&self, name: &str) -> Option<HostStatus> {
        self.daemon.resource_reads().keyed::<Host>().get(NAMESPACE, name).await.ok()?.status
    }

    /// Whether the SSH host is ready for crews and runs the Claude Code adapter; none while it is
    /// not known.
    async fn remote(&self) -> Option<(bool, bool)> {
        let status = self.host(REMOTE).await?;
        let adapters = status.agent_adapters().expect("adapters");
        Some((status.ready, adapters.contains("claude-code")))
    }

    async fn environment_ready(&self, name: &str) -> bool {
        let reads = self.daemon.lifecycle_reads();
        let environments = reads.environments().expect("environments");
        let environment = environments.find(name).expect("read");
        environment.is_some_and(|environment| environment_readiness(&environment).is_ready())
    }

    async fn until(&self, what: (bool, bool)) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
        while self.remote().await != Some(what) {
            let last = self.host(REMOTE).await.map(|status| (status.ready, status.agent_adapters(), status.conditions));
            assert!(tokio::time::Instant::now() < deadline, "the SSH host never became {what:?}; last: {last:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

// Behaviour (#5446, #3606): an SSH host that is down as the daemon starts takes crews once it is
// back: it is registered and observed, and its environment, which an earlier run asked for and which
// failed without it, is made ready.
#[tokio::test(start_paused = true)]
async fn an_ssh_host_down_at_the_start_is_used_once_it_is_back() {
    let (running, boundary) = Running::start(Remote::Down).await;
    boundary.install("claude");
    let environment = flotilla_resources::host_direct_environment_name(REMOTE);
    tokio::time::sleep(Duration::from_secs(300)).await;
    assert_eq!(running.remote().await, None, "nothing is known of a host that has not answered");
    let reads = running.daemon.lifecycle_reads();
    let failed = reads.environments().expect("environments").find(&environment).expect("read").expect("the environment");
    assert!(matches!(failed.reading, LifecycleReading::Exhausted { .. }), "its failure is shown: {:?}", failed.reading);

    boundary.set(Remote::Up);
    running.until((true, true)).await;
    wait_until_with_timeout(Duration::from_secs(300), || running.environment_ready(&environment)).await;
    running.runtime.shutdown().await;
}

// Behaviour: the agents of an SSH host's vessels removed while this daemon, or the host, was
// down are retired once the host is taken up, and one removed later as its last session goes. A
// vessel a session still names keeps its agent.
#[tokio::test(start_paused = true)]
async fn a_removed_vessels_agent_on_an_ssh_host_is_retired_as_the_vessel_goes() {
    use flotilla_provisioning::stored::terminal_session::TerminalSession;
    use flotilla_provisioning_testkit::terminals::TerminalsFixture;
    use flotilla_schema::{Kind, NewChange, Timestamp};
    use flotilla_state_machines::Resource;

    let sockets = TempDir::new().expect("tempdir");
    let options = RuntimeOptions {
        environment_sockets: Some(super::vessel_support::held_socket_service(sockets.path())),
        ..RuntimeOptions::default()
    };
    let (running, boundary) = Running::start_with(Remote::Down, options).await;
    let environment = EnvironmentId::new(flotilla_resources::host_direct_environment_name(REMOTE));
    let run = boundary.home.join("run");
    let bag = flotilla_discovery_api::EnvironmentBag::new()
        .with(flotilla_discovery_api::EnvironmentAssertion::env_var("HOME", boundary.home.to_string_lossy()))
        .with(flotilla_discovery_api::EnvironmentAssertion::env_var("XDG_RUNTIME_DIR", run.to_string_lossy()));
    let marked = |vessel: &str| {
        let key = super::ssh_host_vessels::VesselKey::new(&environment, vessel);
        let paths = super::ssh_host_vessels::VesselPaths::new(&bag, &key).expect("paths");
        fs::create_dir_all(&paths.state).expect("vessel");
        let marker = serde_json::json!({ "environment": key.environment, "vessel": key.vessel });
        fs::write(paths.state.join("vessel.json"), marker.to_string()).expect("marker");
        paths.state
    };
    let (gone, held) = (marked("vessel-gone"), marked("vessel-held"));
    fs::create_dir_all(&run).expect("runtime directory");
    let service = running.daemon.decided_store();
    let sessions = TerminalsFixture::over_service(&service);
    let launch = sessions.request(&TerminalsFixture::agent("vessel-held", "coder", environment.as_str()));

    boundary.set(Remote::Up);
    wait_until_with_timeout(Duration::from_secs(300), || async { !gone.exists() }).await;
    assert!(held.exists(), "its session still names it");

    let ended = tokio::time::Instant::now();
    service
        .with_store(|store| {
            let home = store.home().to_owned();
            let mut write = store.write()?;
            let id = write.resolve(Resource::<TerminalSession>::CODE, &launch, &home)?.expect("the session");
            let loaded = write.load::<Resource<TerminalSession>>(id)?.expect("the session");
            write.delete::<Resource<TerminalSession>>(loaded.stamp(), &NewChange::new("test", Timestamp(1)))?;
            write.commit()
        })
        .expect("delete");
    wait_until_with_timeout(Duration::from_secs(300), || async { !held.exists() }).await;
    assert!(ended.elapsed() < Duration::from_secs(20), "told of it, not at the next heartbeat");
    running.runtime.shutdown().await;
}

// Behaviour (#5446): a tool of an SSH host whose startup probe did not finish is used once it answers.
#[tokio::test(start_paused = true)]
async fn a_tool_of_an_ssh_host_that_answers_late_is_used() {
    let (running, boundary) = Running::start(Remote::SlowClaude).await;
    boundary.install("claude");
    running.until((true, false)).await;
    boundary.set(Remote::Up);
    running.until((true, true)).await;
    running.runtime.shutdown().await;
}

// Behaviour (#5446): a tool installed on an SSH host is found by refreshing the host, and not before.
#[tokio::test(start_paused = true)]
async fn refreshing_the_host_finds_a_tool_installed_on_an_ssh_host() {
    let (running, boundary) = Running::start(Remote::Up).await;
    running.until((true, false)).await;
    boundary.install("claude");
    tokio::time::sleep(Duration::from_secs(300)).await;
    assert_eq!(running.remote().await, Some((true, false)), "absent was an answer");

    running.daemon.execute(Command::builder().action(CommandAction::Refresh { repo: None }).build()).await.expect("refresh");
    running.until((true, true)).await;
    running.runtime.shutdown().await;
}

// Behaviour (#5446): the daemon's own Docker, whose startup probe did not finish, is offered to
// crews, with its image cache, once it answers.
#[tokio::test(start_paused = true)]
async fn a_docker_that_answers_late_is_offered_to_crews() {
    let (running, boundary) = Running::start(Remote::Down).await;
    let id = running.daemon.local_host_id().expect("host ID").to_string();
    let docker = || async {
        let status = running.host(&id).await.expect("the daemon's host");
        let providers = status.capabilities.get(ENVIRONMENT_PROVIDERS_CAPABILITY).cloned().expect("providers");
        let providers = serde_json::from_value::<Vec<ProviderAdvertisement>>(providers).expect("advertisements");
        providers.iter().any(|provider| provider.instance == "docker")
    };
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert!(!docker().await, "it has not answered");

    boundary.docker.store(true, std::sync::atomic::Ordering::SeqCst);
    wait_until_with_timeout(Duration::from_secs(300), docker).await;
    running.runtime.shutdown().await;
}

// Behaviour (#5446): the controllers launch into, and build images with, what this host gains after
// they start.
#[tokio::test(start_paused = true)]
async fn controllers_reach_the_docker_activated_since_the_start() {
    let temp = TempDir::new().expect("tempdir");
    let config = Arc::new(ConfigStore::with_base(temp.path()));
    let daemon = in_memory_daemon(Vec::new(), Arc::clone(&config)).await;
    let profile = own_host_profile(&daemon, false);
    let startup = Arc::new(ProviderRegistry::new());
    let host = LocalHost::published(Arc::clone(&startup), profile.clone(), None);
    let state = ControllerRuntimeState::new(daemon, config, startup, None, "local".into(), "env".into()).with_local_host(host.subscribe());
    let address = "host:local/provider:docker".parse().expect("address");
    assert!(state.environment_providers().get(&address).is_err());
    let builder = state.images_once(|images| images.builder.clone());

    let runner = Arc::new(DiscoveryMockRunner::builder().build());
    let registry = flotilla_discovery::registry::command_provider_registry(&[EnvironmentInput::Docker], runner);
    let images = Some(flotilla_environment::environment::docker_image::HostImages::dummy());
    host.send_replace(Arc::new(LocalHost { registry: Arc::new(registry), profile, images }));
    state.environment_providers().get(&address).expect("the provider found since the start");
    tokio::time::timeout(Duration::from_secs(1), builder).await.expect("the builder found since the start");
}

// Behaviour (#6084): an SSH host taken out of hosts.toml loses, at the next start, the records the
// daemon published as it answered; put back, it is published again and takes crews as before.
#[tokio::test(start_paused = true)]
async fn an_ssh_host_taken_out_of_hosts_toml_is_retired_until_it_is_put_back() {
    let (running, boundary) = Running::start(Remote::Up).await;
    running.until((true, false)).await;
    assert_eq!(running.published().await, (true, true));

    let running = running.restarted_with(&boundary, "").await;
    assert_eq!(running.published().await, (false, false));
    tokio::time::sleep(Duration::from_secs(300)).await;
    assert_eq!(running.published().await, (false, false), "nothing publishes it again");

    let running = running.restarted_with(&boundary, LISTED).await;
    running.until((true, false)).await;
    assert_eq!(running.published().await, (true, true));
    running.runtime.shutdown().await;
}

// Behaviour (#6084): a host still in hosts.toml that is down at the start keeps its records.
#[tokio::test(start_paused = true)]
async fn a_listed_ssh_host_that_is_down_is_not_retired() {
    let (running, boundary) = Running::start(Remote::Up).await;
    running.until((true, false)).await;
    boundary.set(Remote::Down);
    let running = running.restarted_with(&boundary, LISTED).await;
    tokio::time::sleep(Duration::from_secs(300)).await;
    assert_eq!(running.published().await, (true, true));
    running.runtime.shutdown().await;
}

// Behaviour (#6084): a machine that answers under a listed host's name with an ID of its own takes
// that host's place: the one it replaced is retired once it has answered, and not before.
#[tokio::test(start_paused = true)]
async fn a_host_another_machine_replaced_is_retired_once_that_one_answers() {
    let (running, boundary) = Running::start(Remote::Up).await;
    running.until((true, false)).await;
    boundary.set(Remote::Down);
    fs::write(boundary.home.join(".local/state/flotilla/host-id"), "beaufort-two\n").expect("host id");
    let running = running.restarted_with(&boundary, LISTED).await;
    assert_eq!(running.published().await, (true, true));
    boundary.set(Remote::Up);
    wait_until_with_timeout(Duration::from_secs(300), || async { running.published().await == (false, false) }).await;
    assert!(running.host("beaufort-two").await.is_some());
    running.runtime.shutdown().await;
}

// Behaviour (#6084): a host put back while a convoy is still placed on it, closed meanwhile, is open
// again once it answers.
#[tokio::test(start_paused = true)]
async fn an_ssh_host_put_back_under_its_crew_is_open_again() {
    let (running, boundary) = Running::start(Remote::Up).await;
    running.until((true, false)).await;
    let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("work".to_string()).build();
    let mut convoy = flotilla_engine_convoys_testkit::convoy("work", spec, flotilla_engine_convoys_testkit::single_agent("coder"));
    convoy.admission_mut().expect("started").placement_decision = Some(flotilla_protocol::PlacementDecision {
        provider_instance: None,
        provider_workspace_root: None,
        provider_storage_host: None,
        provider_capture: None,
        kind: flotilla_resources::host_direct_environment_name(REMOTE),
        target_host: flotilla_protocol::PlacementTargetHost {
            reference: flotilla_protocol::CanonicalHostId::resolved(REMOTE),
            display_name: "beaufort".into(),
        },
        minimal_alternatives: Vec::new(),
        escalation_reason: None,
        refused_candidates: Vec::new(),
        viable_not_selected: Vec::new(),
        allocation: None,
    });
    admit_convoy(&running.daemon, convoy).await;

    let running = running.restarted_with(&boundary, "").await;
    assert_eq!(running.published().await, (true, false));
    let closed = running.host(REMOTE).await.expect("its status");
    assert!(!closed.ready && closed.crews_closed().is_some_and(|why| why.contains("taken out")), "{:?}", closed.conditions);

    let running = running.restarted_with(&boundary, LISTED).await;
    running.until((true, false)).await;
    assert_eq!(running.published().await, (true, true));
    assert_eq!(running.host(REMOTE).await.expect("its status").crews_closed(), None);
    running.runtime.shutdown().await;
}
