use super::*;
use crate::runtime::{discovery::crew_pool_available, fearnought::FearnoughtServers, local_host::LocalHost};
use crate::testkits::engine::engine;
use flotilla_protocol::agent_choice::{FEARNOUGHT, FEARNOUGHT_GRANTED_BY, FEARNOUGHT_NEED};
use flotilla_resources::FulfilmentGrant;

#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn remote_rustc_wrapper_stages_once_in_a_private_directory() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let temp = tempfile::tempdir().expect("tempdir");
    let runner = ProcessCommandRunner;
    let path = super::stage_remote_rustc_wrapper(&runner, temp.path()).await.expect("stage remote wrapper");
    assert_eq!(path.parent().expect("wrapper parent").parent(), Some(temp.path()));
    assert_eq!(fs::metadata(path.parent().expect("wrapper parent")).expect("directory metadata").permissions().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(&path).expect("wrapper metadata").permissions().mode() & 0o777, 0o700);
    assert_eq!(fs::read_to_string(&path).expect("wrapper contents"), flotilla_environment::rust_build_limits::RUSTC_WRAPPER);

    let inode = fs::metadata(&path).expect("wrapper metadata").ino();
    let second = super::stage_remote_rustc_wrapper(&runner, temp.path()).await.expect("reuse remote wrapper");
    assert_eq!(second, path);
    assert_eq!(fs::metadata(&path).expect("wrapper metadata").ino(), inode, "unchanged wrapper should not be replaced");
}

#[tokio::test(start_paused = true)]
async fn bad_ssh_host_does_not_block_daemon_startup_or_other_hosts() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"ssh-resilience-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(temp.path()));
    let daemon = in_memory_daemon(Vec::new(), Arc::clone(&config)).await;
    let good_home = temp.path().join("good-home");
    let good_repo_dir = good_home.join(DEFAULT_REPO_DIR_SUFFIX);
    let good_repo_dir = good_repo_dir.to_str().expect("UTF-8 test path");

    let good = |programs: &[&str]| {
        let runner = DiscoveryMockRunner::builder()
            .on_run("mkdir", &["-p", good_repo_dir], Ok(String::new()))
            .on_run(
                "df",
                &["-Pk", good_repo_dir],
                Ok("Filesystem 1024-blocks Used Available Capacity Mounted on\nremote 1000 100 900 10% /\n".into()),
            )
            .build();
        let bag = EnvironmentBag::new()
            .with(EnvironmentAssertion::env_var("HOME", good_home.display().to_string()))
            .with(EnvironmentAssertion::binary("cleat", "/usr/bin/cleat"));
        let bag = programs.iter().fold(bag, |bag, program| bag.with(EnvironmentAssertion::binary(*program, format!("/usr/bin/{program}"))));
        (Arc::new(runner) as Arc<dyn CommandRunner>, bag)
    };
    let (good_runner, good_bag) = good(&[FEARNOUGHT]);
    let (fed_runner, fed_bag) = good(&FEARNOUGHT_GRANTED_BY);
    for (host_id, runner, env_bag) in [
        (
            "bad-ssh-host",
            Arc::new(DiscoveryMockRunner::builder().build()) as Arc<dyn CommandRunner>,
            EnvironmentBag::new().with(EnvironmentAssertion::env_var("HOME", "/unreachable")),
        ),
        ("good-ssh-host", good_runner, good_bag),
        ("fed-ssh-host", fed_runner, fed_bag),
    ] {
        let environment_id = EnvironmentId::new(format!("host-direct-{host_id}"));
        daemon
            .register_direct_environment_for_test(
                environment_id.clone(),
                runner,
                env_bag,
                Some(flotilla_protocol::qualified_path::HostId::new(host_id)),
            )
            .expect("register direct environment");
        daemon.set_direct_environment_ssh_destination_for_test(&environment_id, format!("crew@{host_id}")).expect("set SSH destination");
    }

    // This host passes discovery but registration must reject its collision
    // with the daemon's own Host identity.
    let local_id = daemon.local_host_id().expect("local host identity").to_string();
    let collision_environment_id = EnvironmentId::new(format!("host-direct-{local_id}"));
    daemon
        .register_direct_environment_for_test(
            collision_environment_id.clone(),
            Arc::new(DiscoveryMockRunner::builder().build()),
            EnvironmentBag::new()
                .with(EnvironmentAssertion::env_var("HOME", "/colliding-host"))
                .with(EnvironmentAssertion::binary("cleat", "/usr/bin/cleat")),
            Some(flotilla_protocol::qualified_path::HostId::new(&local_id)),
        )
        .expect("register colliding direct environment");
    daemon
        .set_direct_environment_ssh_destination_for_test(&collision_environment_id, "crew@colliding-host".to_string())
        .expect("set colliding SSH destination");

    let runtime = DaemonRuntime::start_with_options(
        Arc::clone(&daemon),
        config,
        None,
        RuntimeOptions {
            heartbeat_interval: Duration::from_secs(300),
            controller_resync_interval: Duration::from_secs(300),
            start_controllers: false,
            ..RuntimeOptions::default()
        },
    )
    .await
    .expect("bad SSH preflight must not abort daemon startup");

    let hosts = daemon.resource_reads().listed::<Host>();
    let local = hosts.get(NAMESPACE, &local_id).await.expect("local host remains registered");
    assert!(local.spec.connection.is_daemon(), "colliding SSH host must not overwrite the daemon Host");
    assert!(local.status.expect("local heartbeat").ready);
    assert!(hosts.get(NAMESPACE, "bad-ssh-host").await.is_err(), "host without a persistent terminal pool must be skipped");
    let good = hosts.get(NAMESPACE, "good-ssh-host").await.expect("other SSH host remains registered");
    assert!(good.status.expect("other SSH observation").ready);
    // As the daemon's own host does, an SSH host takes roles fed to Fearnought only where the
    // feeders are beside the server.
    let grant = FulfilmentGrant(FEARNOUGHT_NEED.to_owned());
    for (kind, granted) in [("host-direct-good-ssh-host", false), ("host-direct-fed-ssh-host", true)] {
        let kind = daemon.resource_reads().keyed::<FulfilmentKind>().get(NAMESPACE, kind).await.expect("the host's own kind");
        assert_eq!(kind.spec.grants.contains(&grant), granted, "{kind:?}");
    }

    runtime.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn ssh_host_provisions_clone_and_worktree_through_its_runner() {
    // The host's home holds each vessel's cleat runtime, a socket directory (SUN_LEN).
    let temp = flotilla_test_support::TestSocketDir::new();
    let source = TestGitRepo::init(temp.path().join("source")).with_initial_commit();
    let config_dir = temp.path().join("config");
    fs::create_dir_all(&config_dir).expect("config directory");
    fs::write(config_dir.join("daemon.toml"), "machine_id = \"ssh-host-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_dir));
    let daemon = in_memory_daemon(Vec::new(), Arc::clone(&config)).await;
    let local_host_id = daemon.local_host_id().expect("local host ID").to_string();
    let host_id = "ssh-test-host";
    let environment_id = EnvironmentId::new(format!("host-direct-{host_id}"));
    // #3792: vessel agents live in a short runtime directory.
    let runtime_dir = flotilla_test_support::TestSocketDir::new();
    let commands = Arc::new(StdMutex::new(Vec::new()));
    let runner: Arc<dyn CommandRunner> = Arc::new(SshProvisioningRecordingRunner { commands: Arc::clone(&commands) });
    daemon
        .register_direct_environment_for_test(
            environment_id.clone(),
            Arc::clone(&runner),
            EnvironmentBag::new()
                .with(EnvironmentAssertion::env_var("HOME", temp.path().display().to_string()))
                .with(EnvironmentAssertion::binary("git", "/usr/bin/git")),
            Some(flotilla_protocol::qualified_path::HostId::new(host_id)),
        )
        .expect("register SSH environment");
    let pool = Arc::new(FakeTerminalPool::new());
    let mut registry = ProviderRegistry::new();
    registry.terminal_pools.insert(
        "cleat",
        ProviderDescriptor::named(ProviderCategory::TerminalPool, "cleat"),
        Arc::clone(&pool) as Arc<dyn TerminalPool>,
    );
    registry.environment_providers.insert(
        "host-direct",
        ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, "host-direct"),
        Arc::new(flotilla_environment::environment::host_direct::HostDirectEnvironmentProvider::new(
            Arc::clone(&runner),
            std::collections::HashMap::new(),
        )) as Arc<dyn EnvironmentProvider>,
    );
    daemon.environment_manager().set_direct_environment_registry(&environment_id, Arc::new(registry)).expect("register SSH providers");
    let profile = SshHostProfile {
        provisioning: LocalProvisioningProfile {
            repo_default_dir: temp.path().join("ssh-repos").display().to_string(),
            display_name: "beaufort".to_string(),
            host_direct_pool: Some("cleat".to_string()),
            available_pools: vec!["cleat".to_string()],
            limits: HostLimits { max_vessels: Some(2), units: BTreeMap::from([("test:thing".into(), 3)]) },
            ..manual_profile(host_id, false)
        },
        environment_id: environment_id.clone(),
        destination: "crew@beaufort.example".to_string(),
        env_bag: EnvironmentBag::new()
            .with(EnvironmentAssertion::env_var("HOME", temp.path().display().to_string()))
            .with(EnvironmentAssertion::env_var("XDG_RUNTIME_DIR", runtime_dir.path().display().to_string()))
            .with(EnvironmentAssertion::env_var("PATH", "/usr/bin:/bin"))
            .with(EnvironmentAssertion::env_var("FLOTILLA_PROBE_MODELS", ""))
            .with(EnvironmentAssertion::binary("git", "/usr/bin/git")),
        runner,
        host_environment: Default::default(),
        accounts: Default::default(),
        single_tenant: false,
        fulfilment_facts: Arc::new(RwLock::new(BTreeMap::new())),
        vessel_agent: Err("the test's vessel agents run on the host runner".into()),
    };
    register_ssh_host_resources(
        &*daemon.resource_reads().keyed::<Host>(),
        &*daemon.resource_reads().keyed::<FulfilmentKind>(),
        engine_environments(&daemon).reads.clone(),
        NAMESPACE,
        &local_host_id,
        &profile,
    )
    .await
    .expect("register SSH resources");
    profile.fulfilment_facts.write().await.insert(
        "host-direct-ssh-test-host".into(),
        flotilla_resources::FulfilmentFacts { observed_at: flotilla_resources::clock::now(), ..Default::default() },
    );
    let claude_dir = temp.path().join(".claude");
    std::fs::create_dir_all(&claude_dir).expect("create remote Claude dir");
    std::fs::write(claude_dir.join(".credentials.json"), r#"{"claudeAiOauth":{"expiresAt":1756000000000}}"#)
        .expect("write remote credential metadata");
    apply_ssh_host_observation(&daemon, NAMESPACE, &profile, None, None).await.expect("publish SSH observation");
    let host = daemon.resource_reads().keyed::<Host>().get(NAMESPACE, host_id).await.expect("SSH Host");
    // #3793: the owning daemon declares the configured cap. Free slots are a judgement on the
    // engine, counted afresh by admission, so the Host carries none (`host_import.rs`).
    assert_eq!(host.spec.max_vessels, Some(2));
    assert_eq!(host.spec.units, BTreeMap::from([("test:thing".to_string(), 3)]));
    let status = host.status.expect("SSH status");
    assert!(status.fulfilment_facts.contains_key("host-direct-ssh-test-host"));
    assert!(status.ready);
    assert!(status.credential_expiry().expect("SSH credential expiry").contains_key(flotilla_resources::AMBIENT_CLAUDE_CREDENTIAL_SCOPE));
    let kinds = daemon.resource_reads().listed::<FulfilmentKind>();
    let kind = kinds.get(NAMESPACE, "host-direct-ssh-test-host").await.expect("SSH kind");
    assert_eq!(kind.metadata.labels.get(MANAGED_BY_LABEL).map(String::as_str), Some("seeding"));
    let mut changed = kind.spec.clone();
    changed.grants.insert(flotilla_resources::FulfilmentGrant::toolchain("rust".to_string()));
    kinds
        .update(NAMESPACE, &InputMeta::from(&kind.metadata), &kind.metadata.resource_version, changed.clone())
        .await
        .expect("edit SSH kind while the daemon runs");
    apply_ssh_host_observation(&daemon, NAMESPACE, &profile, None, None).await.expect("refresh SSH observation");
    let kind = kinds.get(NAMESPACE, "host-direct-ssh-test-host").await.expect("refreshed SSH kind");
    assert_eq!(kind.spec, changed, "the operator's grant survives the SSH refresh");
    let mut unreachable = profile.clone();
    unreachable.runner = Arc::new(DiscoveryMockRunner::builder().on_run("rustc", &["--version"], Ok("rustc 9".into())).build());
    apply_ssh_host_observation(&daemon, NAMESPACE, &unreachable, None, None).await.expect("publish unreachable SSH observation");
    let unreachable_status =
        daemon.resource_reads().keyed::<Host>().get(NAMESPACE, host_id).await.expect("SSH Host").status.expect("unreachable SSH status");
    assert!(!unreachable_status.ready);
    assert!(unreachable_status.fulfilment_facts.is_empty(), "unreachable SSH host must not retain or probe facts");
    apply_ssh_host_observation(&daemon, NAMESPACE, &profile, None, None).await.expect("restore SSH observation");
    let vessel_pool = Arc::new(AttachableToolPool(FakeTerminalPool::new()));
    let mut vessel_registry = ProviderRegistry::new();
    vessel_registry.terminal_pools.insert(
        "cleat",
        ProviderDescriptor::named(ProviderCategory::TerminalPool, "cleat"),
        vessel_pool.clone() as Arc<dyn TerminalPool>,
    );
    let agents = RunnerVesselAgents::new(Arc::new(ProcessCommandRunner), Arc::new(vessel_registry));
    let state = Arc::new(
        ControllerRuntimeState::new(
            Arc::clone(&daemon),
            config,
            pooled_registry(),
            None,
            local_host_id.clone(),
            format!("host-direct-{local_host_id}"),
        )
        .with_ssh_host(vec![profile])
        .with_ssh_host_vessels(Some(vessels_over(agents.clone(), temp.path())))
        .with_environment_tools(EnvironmentToolProvisioner::new(Vec::new())),
    );
    // The SSH host's host-direct Environment resolves to the provider in the
    // SSH environment's registry, not the owner's.
    let environments_engine = engine_environments(&daemon);
    let environment = EnvironmentRecords::find(environments_engine.environments.as_ref(), environment_id.as_str())
        .expect("read")
        .expect("SSH host-direct Environment");
    assert_eq!(
        environment.spec.provider_address.as_ref().expect("new SSH environments write an address").to_string(),
        format!("host:{host_id}/provider:host-direct")
    );
    let environments = DockerControllerRuntime { state: Arc::clone(&state) };
    // A request naming its host by a display alias, with no provider address. Resolving the
    // alias must preserve the SSH place authority and instance.
    environments_engine.request(
        "legacy-ssh-alias",
        &EnvironmentSpec {
            host_direct: Some(HostDirectEnvironmentSpec { host_ref: "beaufort".into(), repo_default_dir: "/work".into() }),
            ..Default::default()
        },
        None,
    );
    let selected = environments.provider_for_environment("legacy-ssh-alias").await.expect("SSH alias provider");
    let expected = environments.provider_for_environment(environment_id.as_str()).await.expect("SSH provider");
    assert!(Arc::ptr_eq(&selected, &expected), "alias and canonical place must retain the same instance");

    environments
        .provision_environment(environment_id.as_str(), &environment.spec)
        .await
        .expect("host-direct Environment provisions on the SSH host");
    let clone_runtime = RoutingCloneRuntime { state: Arc::clone(&state) };
    let clone_path = temp.path().join("ssh-repos/base");
    clone_runtime
        .clone_and_inspect_in(
            environment_id.as_str(),
            source.path().to_str().expect("source path"),
            clone_path.to_str().expect("clone path"),
        )
        .await
        .expect("clone over SSH runner");
    let checkout_runtime = RoutingCheckoutRuntime { state: Arc::clone(&state), change_requests: None };
    let worktree_path = temp.path().join("ssh-repos/work");
    checkout_runtime
        .create_worktree_in(
            environment_id.as_str(),
            clone_path.to_str().expect("clone path"),
            "feature/ssh-crew",
            Some("main"),
            worktree_path.to_str().expect("worktree path"),
            "flotilla-managed: ssh-crew/work",
        )
        .await
        .expect("worktree over SSH runner");
    assert!(worktree_path.join(".git").exists());
    {
        let commands = commands.lock().expect("command log");
        assert!(commands.iter().any(|command| command == "git"));
    }
    // #3804: a tool's launch names its vessel, which selects it for launch, observation and
    // teardown. A launch held for no vessel cannot use the host pool, whatever it runs.
    let terminal = TerminalControllerRuntime { state: Arc::clone(&state) };
    let request = TerminalLaunchRequest {
        session: flotilla_resources::terminal_session_name("ssh-crew-work", "shell"),
        environment: environment_id.to_string(),
        vessel: Some("ssh-crew-work".to_string()),
        role: "shell".to_string(),
        pool: "cleat".to_string(),
        cwd: worktree_path.display().to_string(),
        env: BTreeMap::new(),
        source: TerminalLaunchSource::Tool { command: "sh".to_string() },
    };
    let brief = TerminalBrief { path: "brief.md".into(), content: String::new(), artifact_digest: None, copies: Vec::new() };
    let agent = TerminalLaunchSource::Agent { capability: "code".into(), adapter: None, model: None, brief };
    for source in [request.source.clone(), agent] {
        let unowned = TerminalLaunchRequest { vessel: None, source, ..request.clone() };
        let error = terminal.ensure_session(&requested(&unowned), &[]).await.expect_err("missing vessel");
        assert!(error.contains("requires a session vessel identity"), "{error}");
    }
    let launch = engine(&daemon).terminals.request(&request);
    let session = engine(&daemon).terminals.record(&launch);
    let launched = terminal.ensure_session(&session, &[]).await.expect("tool in vessel");
    let session_id = launched.session_id;
    assert_eq!(vessel_pool.0.ensured.lock().await.len(), 1);
    assert!(pool.ensured.lock().await.is_empty(), "host pool must not launch tool crews");
    assert_eq!(terminal.session_liveness(&session_id, &session).await.unwrap(), TerminalLiveness::Running);
    let paths = super::ssh_host_vessels::VesselPaths::new(
        &state.ssh_host.get(environment_id.as_str()).expect("SSH host").env_bag,
        &super::ssh_host_vessels::VesselKey::new(&environment_id, "ssh-crew-work"),
    )
    .unwrap();
    assert_eq!(agents.recorded(&paths).tool_pushes, 1);
    terminal.kill_session(&session_id, &session).await.expect("kill in vessel");
    assert_eq!(vessel_pool.0.killed.lock().await.as_slice(), std::slice::from_ref(&session_id));
    assert!(pool.killed.lock().await.is_empty(), "host pool must not kill tool crews");
    assert_eq!(terminal.session_liveness(&session_id, &session).await.unwrap(), TerminalLiveness::Stopped);
    environments.cleanup(environment_id.as_str()).await.expect("host-direct Environment is released on the SSH host");
}

use flotilla_orchestration_testkit::InProcessDiscoveryExt;

use super::ssh_host_vessels::{HostPlatform, SshHostVessels, SshVesselAgents};
use super::vessel_support::{vessels_over, RunnerVesselAgents};

// #3792: a host this controller cannot run vessel agents on is refused at
// placement with the reason: no agent reach, no runtime directory, a platform
// whose tools this generation lacks, or no agent build. A platform never
// probed successfully (an SSH blip) is diagnostic only.
#[tokio::test(start_paused = true)]
async fn ssh_host_without_vessel_agents_is_refused_at_placement() {
    let system = if cfg!(target_os = "macos") { "Darwin" } else { "Linux" };
    assert_eq!(HostPlatform::from_uname(system, std::env::consts::ARCH), HostPlatform::controller());
    let controller_uname = "Linux x86_64\n";
    let state = TempDir::new().expect("state");
    let build = state.path().join("drydock-agent");
    fs::write(&build, b"agent").expect("agent build");
    let found = build.clone();
    let vessels = SshHostVessels::new(
        Arc::new(SshVesselAgents::with_agent_build(Box::new(move |_| Ok(found.clone())))),
        vessel_support::held_socket_service(state.path()),
        state.path().join("vessels"),
    );
    let reach = flotilla_drydock::host::SshAgentReach {
        address: "b1.example".into(),
        port: 22,
        user: "crew".into(),
        host_key: "ssh-ed25519 AAAA".into(),
        identity_file: state.path().join("key"),
    };
    let profile = |id: &str, uname: Option<&str>, runtime: bool, reach: Result<_, String>| SshHostProfile {
        provisioning: manual_profile(id, false),
        environment_id: EnvironmentId::new(format!("host-direct-{id}")),
        destination: format!("crew@{id}"),
        env_bag: if runtime {
            EnvironmentBag::new().with(EnvironmentAssertion::env_var("XDG_RUNTIME_DIR", "/run/user/1000"))
        } else {
            EnvironmentBag::new()
        }
        .with(EnvironmentAssertion::env_var("HOME", "/home/crew")),
        runner: Arc::new(match uname {
            Some(uname) => DiscoveryMockRunner::builder().on_run("uname", &["-s", "-m"], Ok(uname.into())).build(),
            None => DiscoveryMockRunner::builder().build(),
        }),
        host_environment: Default::default(),
        accounts: Default::default(),
        single_tenant: false,
        fulfilment_facts: Arc::new(RwLock::new(BTreeMap::new())),
        vessel_agent: reach,
    };
    let now = flotilla_resources::clock::now();
    let refused = |conditions: Vec<flotilla_resources::HostCondition>, ready: bool| {
        let status = flotilla_resources::HostStatus { ready, heartbeat_at: Some(now), conditions, ..Default::default() };
        flotilla_admission::support::unready_placement_refusal("host-direct-b1", "b1", Some(&status), now)
    };

    let (conditions, ready) =
        super::discovery::ssh_host_vessel_conditions(Some(&vessels), &profile("b1", Some(controller_uname), true, Ok(reach.clone()))).await;
    assert!(ready, "{conditions:?}");
    assert!(conditions.is_empty());

    let (conditions, ready) =
        super::discovery::ssh_host_vessel_conditions(Some(&vessels), &profile("b2", Some("Linux riscv64\n"), true, Ok(reach.clone())))
            .await;
    assert!(!ready);
    let refusal = refused(conditions, ready).expect("refused");
    assert!(refusal.contains("NoPlatformBuild") && refusal.contains("linux-riscv64"), "{refusal}");

    let missing = Err("hosts.toml [hosts.b3.vessel_agent] is not set".to_string());
    let (conditions, ready) =
        super::discovery::ssh_host_vessel_conditions(Some(&vessels), &profile("b3", Some(controller_uname), false, missing)).await;
    assert!(!ready);
    let reasons = conditions.iter().map(|condition| condition.reason.clone()).collect::<Vec<_>>();
    assert_eq!(reasons, ["MissingReach", "NoRuntimeDirectory"]);
    assert!(refused(conditions, ready).expect("refused").contains("vessel_agent"));

    let (conditions, ready) =
        super::discovery::ssh_host_vessel_conditions(Some(&vessels), &profile("b4", None, true, Ok(reach.clone()))).await;
    assert!(ready);
    assert!(matches!(conditions.as_slice(), [condition] if condition.reason == "PlatformUnknown" && !condition.blocks_readiness()));

    let no_build = SshHostVessels::new(
        Arc::new(SshVesselAgents::with_agent_build(Box::new(|_| Err("install drydock-agent beside flotillad".into())))),
        vessel_support::held_socket_service(state.path()),
        state.path().join("vessels"),
    );
    let (conditions, ready) =
        super::discovery::ssh_host_vessel_conditions(Some(&no_build), &profile("b5", Some(controller_uname), true, Ok(reach))).await;
    assert!(!ready);
    assert!(matches!(conditions.as_slice(), [condition] if condition.reason == "NoAgentBuild"), "{conditions:?}");
}

// Exhaust all capability combinations: only self-contained per-vessel runtimes
// may supply a missing host pool. A present host pool always remains usable.
#[test]
fn crew_pool_availability_follows_runtime_ownership() {
    let cases = [
        (false, false, false, false),
        (false, false, true, false),
        (false, true, false, true),
        (false, true, true, false),
        (true, false, false, true),
        (true, false, true, true),
        (true, true, false, true),
        (true, true, true, true),
    ];
    for (host_has_pool, per_vessel, receives_host_tools, expected) in cases {
        assert_eq!(
            crew_pool_available(host_has_pool, per_vessel, receives_host_tools),
            expected,
            "host pool={host_has_pool}, per-vessel={per_vessel}, receives host tools={receives_host_tools}",
        );
    }
}

/// The process boundary of a loaded host with `fearnought`: the probes for `cleat` and `claude` do
/// not finish until `answering`.
struct LateTools {
    inner: NoPrProcessRunner,
    answering: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl CommandRunner for LateTools {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        self.inner.run(cmd, args, cwd, label).await
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        let found = match (cmd, args) {
            ("sh", [_, _, "flotilla-binary-discovery", FEARNOUGHT]) => {
                return Ok(CommandOutput { stdout: "/tools/fearnought".into(), stderr: String::new(), exit_code: Some(0) })
            }
            ("cleat", ["--version"]) => "cleat 1.0.0",
            ("sh", [_, _, "flotilla-binary-discovery", "claude"]) => "/tools/claude",
            _ => return self.inner.run_output(cmd, args, cwd, label).await,
        };
        if !self.answering.load(std::sync::atomic::Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        Ok(CommandOutput { stdout: found.into(), stderr: String::new(), exit_code: Some(0) })
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        self.inner.exists(cmd, args).await
    }
}

// Behaviour (#4378): the terminal pool and agent adapter of tools whose startup probes did not
// finish are activated once they answer: the host then runs crews on itself, says so in its status
// and drops the regression it reported, with no restart.
#[tokio::test(start_paused = true)]
async fn tools_whose_probes_answer_late_are_activated_without_a_restart() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"late-tools-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(temp.path()));
    let tools = Arc::new(LateTools { inner: NoPrProcessRunner, answering: Default::default() });
    let mut discovery = git_process_discovery(false);
    discovery.runner = Arc::clone(&tools) as Arc<dyn CommandRunner>;
    let all = flotilla_discovery::FactoryRegistry::default_all();
    discovery.factories.terminal_pools = all.terminal_pools;
    discovery.factories.ai_utilities = all.ai_utilities;
    let mut detectors = flotilla_discovery::detectors::default_host_detectors();
    detectors.retain(|detector| matches!(detector.binary(), Some("cleat" | "claude")));
    discovery.host_detectors = Arc::new(detectors);
    let daemon =
        InProcessDaemon::new_with_resource_backend(Vec::new(), Arc::clone(&config), discovery, flotilla_protocol::HostName::new("late"))
            .await;
    let host_id = daemon.local_host_id().expect("local host ID").to_string();
    let hosts = daemon.resource_reads().listed::<Host>();
    // The generation before this one had the adapter.
    let before =
        LocalProvisioningProfile { available_agent_adapters: BTreeSet::from(["claude-code".into()]), ..own_host_profile(&daemon, false) };
    ensure_host_exists(&*daemon.resource_reads().keyed::<Host>(), NAMESPACE, &host_id, &before.display_name, &HostLimits::default())
        .await
        .expect("host");
    apply_host_heartbeat(&daemon, NAMESPACE, &before, &test_health_identity()).await.expect("the earlier generation's heartbeat");

    let runtime = DaemonRuntime::start_with_options(
        Arc::clone(&daemon),
        config,
        None,
        RuntimeOptions { start_controllers: false, ..RuntimeOptions::default() },
    )
    .await
    .expect("startup does not wait for the probes");
    let kind = format!("host-direct-{host_id}");
    let kinds = daemon.resource_reads().keyed::<FulfilmentKind>();
    let state = || async {
        let status = hosts.get(NAMESPACE, &host_id).await.expect("host").status.expect("status");
        let regressed = status.conditions.iter().any(|condition| condition.condition_type == "CapabilityRegression");
        let summary = daemon.local_host_description().await;
        let reported = ["cleat", "claude"].map(|tool| summary.providers.iter().any(|provider| provider.implementation == tool));
        (status.agent_adapters().expect("adapters"), kinds.get(NAMESPACE, &kind).await.is_ok(), reported, regressed)
    };
    assert_eq!(state().await, (BTreeSet::new(), false, [false; 2], true));

    tools.answering.store(true, std::sync::atomic::Ordering::SeqCst);
    wait_until_with_timeout(Duration::from_secs(60), || async {
        state().await == (BTreeSet::from(["claude-code".to_string()]), true, [true; 2], false)
    })
    .await;
    runtime.shutdown().await;
}

// Behaviour (#4378): the controllers launch this host's own crews with the providers detection has
// activated since the start.
#[tokio::test(start_paused = true)]
async fn controllers_use_the_providers_activated_since_the_start() {
    let temp = TempDir::new().expect("tempdir");
    let config = Arc::new(ConfigStore::with_base(temp.path()));
    let daemon = in_memory_daemon(Vec::new(), Arc::clone(&config)).await;
    let profile = own_host_profile(&daemon, false);
    let startup = Arc::new(ProviderRegistry::new());
    let host = LocalHost::published(Arc::clone(&startup), profile.clone(), None);
    let state = ControllerRuntimeState::new(daemon, config, startup, None, "local".into(), "env".into()).with_local_host(host.subscribe());
    let runtime = TerminalControllerRuntime { state: Arc::new(state) };
    let gained = pooled_registry();
    host.send_replace(Arc::new(LocalHost { registry: Arc::clone(&gained), profile, images: None }));
    assert!(Arc::ptr_eq(&runtime.registry_for_env("env").expect("this host's registry"), &gained));
}

// Behaviour (#5462): a feeder waits until its harness's adapter is among this host's providers, not
// only until the probe for its program has answered, and is tried again as it arrives there.
#[tokio::test(start_paused = true)]
async fn a_feeder_waits_for_its_adapter_beyond_its_probes_answer() {
    use flotilla_provisioning::engine::{
        feeder_actuator::FeederProvider as _,
        terminal_actuator::{AfterFailure, LaunchFailure},
    };
    let temp = TempDir::new().expect("tempdir");
    let config = Arc::new(ConfigStore::with_base(temp.path()));
    let tools = Arc::new(LateTools { inner: NoPrProcessRunner, answering: Default::default() });
    let mut discovery = git_process_discovery(false);
    discovery.runner = Arc::clone(&tools) as Arc<dyn CommandRunner>;
    let mut detectors = flotilla_discovery::detectors::default_host_detectors();
    detectors.retain(|detector| matches!(detector.binary(), Some(FEARNOUGHT | "claude")));
    discovery.host_detectors = Arc::new(detectors);
    let name = flotilla_protocol::HostName::new("late");
    let daemon = InProcessDaemon::new_with_resource_backend(Vec::new(), Arc::clone(&config), discovery, name).await;
    let mut facts = daemon.environment_manager().local_facts();
    let profile = own_host_profile(&daemon, false);
    let startup = Arc::new(ProviderRegistry::new());
    let host = LocalHost::published(Arc::clone(&startup), profile.clone(), None);
    let state = ControllerRuntimeState::new(daemon, config, startup, None, "local".into(), "env".into()).with_local_host(host.subscribe());
    let servers = Arc::new(FearnoughtServers::new(Arc::new(state), Arc::new(DiscoveryMockRunner::builder().build())));
    let (rechecks, mut rechecked) = tokio::sync::mpsc::channel(4);
    let retry = tokio::spawn(servers.retry_on_take_up(rechecks));
    let feeder = super::environments::feeder_record("env", "claude-code", "sdk");
    let waits = async |when: &str| {
        let waiting = servers.launch(&feeder).await.expect_err(when);
        assert!(matches!(waiting, LaunchFailure { next: AfterFailure::Wait, .. }), "{when}: {waiting:?}");
    };

    waits("the probe has not answered").await;
    tools.answering.store(true, std::sync::atomic::Ordering::SeqCst);
    facts.changed().await.expect("the probe answers");
    waits("the adapter is not among the providers yet").await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(rechecked.try_recv().is_err(), "nothing to try again for yet");

    let found = EnvironmentBag::new().with(EnvironmentAssertion::binary("claude", "/tools/claude"));
    let mut registry = ProviderRegistry::new();
    registry.agent_adapters = AgentAdapterRegistry::discover(&found, Arc::new(ProcessCommandRunner));
    host.send_replace(Arc::new(LocalHost { registry: Arc::new(registry), profile, images: None }));
    let again = tokio::time::timeout(Duration::from_secs(60), rechecked.recv()).await.expect("tried again");
    assert_eq!(again, Some(feeder.name));
    retry.abort();
}
