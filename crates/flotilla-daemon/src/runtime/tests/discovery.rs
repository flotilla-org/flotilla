use super::*;
use crate::runtime::discovery::crew_pool_available;
use crate::testkits::engine::engine;
use crate::testkits::engine::session_request;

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
    assert_eq!(fs::read_to_string(&path).expect("wrapper contents"), super::RUSTC_LINKER_WRAPPER);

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

    for (host_id, runner, env_bag) in [
        (
            "bad-ssh-host",
            Arc::new(DiscoveryMockRunner::builder().build()) as Arc<dyn CommandRunner>,
            EnvironmentBag::new().with(EnvironmentAssertion::env_var("HOME", "/unreachable")),
        ),
        (
            "good-ssh-host",
            Arc::new(
                DiscoveryMockRunner::builder()
                    .on_run("mkdir", &["-p", good_repo_dir], Ok(String::new()))
                    .on_run(
                        "df",
                        &["-Pk", good_repo_dir],
                        Ok("Filesystem 1024-blocks Used Available Capacity Mounted on\nremote 1000 100 900 10% /\n".into()),
                    )
                    .build(),
            ) as Arc<dyn CommandRunner>,
            EnvironmentBag::new()
                .with(EnvironmentAssertion::env_var("HOME", good_home.display().to_string()))
                .with(EnvironmentAssertion::binary("cleat", "/usr/bin/cleat")),
        ),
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
    assert!(daemon.resource_reads().keyed::<FulfilmentKind>().get(NAMESPACE, "host-direct-good-ssh-host").await.is_ok());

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
    daemon.set_direct_environment_registry(&environment_id, Arc::new(registry)).expect("register SSH providers");
    let profile = SshHostProfile {
        provisioning: LocalProvisioningProfile {
            repo_default_dir: temp.path().join("ssh-repos").display().to_string(),
            display_name: "beaufort".to_string(),
            host_direct_pool: Some("cleat".to_string()),
            available_pools: vec!["cleat".to_string()],
            max_vessels: Some(2),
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
    // #3804: a tool's identity label selects its vessel for launch, observation,
    // attach and teardown. Unlabelled or empty identities cannot use the host pool.
    let terminal = TerminalControllerRuntime { state: Arc::clone(&state) };
    let sessions = daemon.resource_reads().listed::<TerminalSession>();
    let identity = flotilla_resources::TerminalSessionIdentity::builder()
        .vessel_ref("ssh-crew-work".to_string())
        .convoy("ssh-crew".to_string())
        .vessel("work".to_string())
        .role("shell".to_string())
        .vessel_index(0)
        .crew_index(0)
        .build();
    let spec = TerminalSessionSpec::builder()
        .env_ref(environment_id.to_string())
        .role("shell".to_string())
        .source(TerminalSessionSource::Tool { command: "sh".to_string() })
        .cwd(worktree_path.display().to_string())
        .pool("cleat".to_string())
        .build();
    // The tool's launch is held by its vessel.
    let mut request = session_request(&identity.name(), &spec);
    request.vessel = Some(identity.vessel_ref.clone());
    let launch = engine(&daemon).terminals.request(&request);
    let session = sessions.get(NAMESPACE, &identity.name()).await.expect("tool session");
    for label in [None, Some("")] {
        let mut unowned = session.clone();
        unowned.metadata.labels.remove(flotilla_resources::VESSEL_REF_LABEL);
        if let Some(label) = label {
            unowned.metadata.labels.insert(flotilla_resources::VESSEL_REF_LABEL.to_string(), label.to_string());
        }
        let error = terminal.ensure_session("unowned", &first_launch("unowned"), (&unowned).into(), &[]).await.expect_err("missing vessel");
        assert!(error.contains("requires a session vessel identity"), "{error}");
    }
    // An empty agent context must be refused even if metadata names a vessel.
    let mut unowned_agent = session.clone();
    unowned_agent.spec.source = TerminalSessionSource::Agent {
        selector: Selector { capability: "code".into(), adapter: None, model: None, shape: None },
        brief: flotilla_resources::TerminalBrief {
            path: "brief.md".into(),
            content: String::new(),
            artifact_digest: None,
            copies: Vec::new(),
        },
        context: Box::new(flotilla_resources::TerminalCrewContext {
            namespace: NAMESPACE.into(),
            convoy: "ssh-crew".into(),
            vessel_ref: String::new(),
        }),
    };
    let error = terminal
        .ensure_session("unowned-agent", &first_launch("unowned-agent"), (&unowned_agent).into(), &[])
        .await
        .expect_err("empty agent vessel");
    assert!(error.contains("requires a session vessel identity"), "{error}");
    let launched = terminal.ensure_session(&identity.name(), &launch, (&session).into(), &[]).await.expect("tool in vessel");
    let session_id = launched.session_id;
    assert_eq!(vessel_pool.0.ensured.lock().await.len(), 1);
    assert!(pool.ensured.lock().await.is_empty(), "host pool must not launch tool crews");
    assert_eq!(terminal.session_liveness(&session_id, (&session).into()).await.unwrap(), TerminalLiveness::Running);
    let paths = super::ssh_host_vessels::VesselPaths::new(
        &state.ssh_host[environment_id.as_str()].env_bag,
        &super::ssh_host_vessels::VesselKey::new(&environment_id, "ssh-crew-work"),
    )
    .unwrap();
    assert_eq!(agents.recorded(&paths).tool_pushes, 1);
    // Attach forwards the Cleat socket through this vessel's agent.
    let access = super::ssh_host_vessels::VesselSessions { state: Arc::downgrade(&state) };
    let attached = flotilla_core::in_process::SshHostVesselAccess::attach(
        &access,
        (&session).into(),
        &session_id,
        flotilla_protocol::commands::AttachMode::Shared,
    )
    .await
    .expect("vessel attach route")
    .expect("vessel attach");
    assert_eq!(attached, (paths.agent.join("attach.sock"), session_id.clone()));
    assert_eq!(agents.recorded(&paths).attach_forwards, [PathBuf::from("/vessel/cleat/vessel-daemon/socket")]);
    // #4468: through the attach path, --watch is `cleat watch`, a plain attach shares, only --take is exclusive.
    engine(&daemon).terminals.ready(&launch, &session_id, &Default::default());
    daemon.set_ssh_host_vessel_access(Arc::new(access));
    daemon.set_direct_environment_ssh_destination_for_test(&environment_id, "crew@beaufort.example".to_string()).expect("SSH destination");
    use flotilla_protocol::arg::Arg;
    let socket = paths.agent.join("attach.sock");
    for (mode, verb, seat) in [
        (flotilla_protocol::commands::AttachMode::Shared, "attach", None),
        (flotilla_protocol::commands::AttachMode::Watch, "watch", None),
        (flotilla_protocol::commands::AttachMode::Strict, "attach", Some("--strict")),
        (flotilla_protocol::commands::AttachMode::Take, "attach", Some("--take")),
    ] {
        let plan = flotilla_projections::projections_actions::ProjectionsActionPort::resolve_attach_with_context(
            daemon.as_ref(),
            &identity.name(),
            None,
            false,
            mode,
            None,
        )
        .await
        .expect("vessel attach plan")
        .plan;
        let mut expected = vec![
            Arg::Literal("cleat".into()),
            Arg::Literal(verb.into()),
            Arg::Literal("--socket".into()),
            Arg::Quoted(socket.display().to_string()),
            Arg::Literal("--no-create".into()),
        ];
        expected.extend(seat.map(|flag| Arg::Literal(flag.into())));
        expected.push(Arg::Quoted(session_id.clone()));
        assert_eq!(plan, flotilla_protocol::ResolvedAttachPlan::command(expected), "{mode:?}");
    }
    terminal.kill_session(&session_id, (&session).into()).await.expect("kill in vessel");
    assert_eq!(vessel_pool.0.killed.lock().await.as_slice(), std::slice::from_ref(&session_id));
    assert!(pool.killed.lock().await.is_empty(), "host pool must not kill tool crews");
    assert_eq!(terminal.session_liveness(&session_id, (&session).into()).await.unwrap(), TerminalLiveness::Stopped);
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
