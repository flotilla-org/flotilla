use super::*;
use crate::testkits::engine::{engine, request_session};
use flotilla_engine_convoys_testkit::{single_agent, EngineHome};
use flotilla_engine_messages_testkit::agent_session_request;
use flotilla_orchestration_testkit::InProcessDiscoveryExt;

#[test]
fn missing_tool_session_is_stopped_but_a_dead_generation_is_lost() {
    assert_eq!(terminal_liveness(false, TerminalSessionLiveness::Absent), TerminalLiveness::Stopped);
    assert_eq!(
        terminal_liveness(false, TerminalSessionLiveness::Lost("daemon generation is dead".into())),
        TerminalLiveness::Lost("daemon generation is dead".into())
    );
}

#[tokio::test(start_paused = true)]
async fn agent_launch_reads_grants_from_its_own_vessel_pin() {
    let home = EngineHome::open_in("host", NAMESPACE);
    let surface = home.reads().clone();
    let kinds = surface.keyed::<FulfilmentKind>();
    let broad = BTreeSet::from([flotilla_resources::FulfilmentGrant::host_account_reach()]);
    let restricted = BTreeSet::from([flotilla_resources::FulfilmentGrant::platform("linux".to_string())]);
    for (name, grants) in [("broad", broad.clone()), ("restricted", restricted.clone())] {
        kinds
            .create(
                NAMESPACE,
                &empty_meta(name),
                FulfilmentKindSpec {
                    host_ref: "host".to_string(),
                    pool: "test".to_string(),
                    cost_class: Default::default(),
                    grants,
                    idle_suspend_grace_seconds: None,
                    realisation: FulfilmentRealisation::HostDirect,
                },
            )
            .await
            .expect("fulfilment kind");
    }
    let decision = |kind: &str| {
        PlacementDecision::builder()
            .kind(kind.to_string())
            .target_host(PlacementTargetHost { reference: CanonicalHostId::resolved("host".to_string()), display_name: "host".to_string() })
            .build()
    };
    let pins = BTreeMap::from([
        ("work".to_string(), flotilla_resources::VesselPlacementPin { kind_ref: "snapshot-work".to_string(), decision: decision("broad") }),
        (
            "ops".to_string(),
            flotilla_resources::VesselPlacementPin { kind_ref: "snapshot-ops".to_string(), decision: decision("restricted") },
        ),
    ]);
    // Admitted with each vessel's pin and the convoy's own placement, as admission freezes them.
    let mut convoy = flotilla_engine_convoys_testkit::convoy(
        "demo",
        ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("workflow".to_string()).build(),
        single_agent("coder"),
    );
    convoy.admission_mut().expect("started").placement_decision = Some(decision("broad"));
    convoy.admission_mut().expect("started").vessel_placements = pins;
    let launch = home.convoys.launch(convoy).await;
    let vessel = home.engine.engine.vessels.request(&launch, "ops", "host");
    let context = flotilla_resources::TerminalCrewContext { namespace: NAMESPACE.to_string(), convoy: launch.clone(), vessel_ref: vessel };
    assert_eq!(
        fulfilment_grants_for_terminal(&crate::kind_reads::card_records(&surface), home.convoys.reads().as_ref(), &context).await,
        Some(restricted)
    );
}

#[tokio::test(start_paused = true)]
async fn contained_terminal_session_never_falls_back_from_the_requested_interior_pool() {
    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"interior-pool-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let discovery = fake_discovery_with_provider_set(FakeDiscoveryProviders::new());
    let daemon = InProcessDaemon::new(Vec::new(), Arc::clone(&config), discovery, flotilla_protocol::HostName::new("dinghy")).await;
    let env_id = EnvironmentId::new("contained-work");
    let handle: EnvironmentHandle = Arc::new(TestInteriorEnvironment {
        id: env_id.clone(),
        image: ImageId::new("contained-image"),
        runner: Arc::new(DiscoveryMockRunner::builder().build()),
        env_vars: HashMap::new(),
        destroyed: Arc::new(AtomicBool::new(false)),
    });
    daemon
        .register_provisioned_environment(env_id.clone(), handle, EnvironmentBag::new(), Some(pooled_registry()))
        .expect("register contained environment");
    engine_environments(&daemon);
    let runtime = TerminalControllerRuntime {
        state: Arc::new(ControllerRuntimeState::new(
            daemon,
            config,
            pooled_registry(),
            None,
            "host-test".to_string(),
            "host-direct-host-test".to_string(),
        )),
    };
    let spec = TerminalLaunchRequest {
        session: "terminal-contained-work-coder".into(),
        environment: env_id.to_string(),
        vessel: None,
        role: "coder".to_string(),
        pool: "cleat".to_string(),
        cwd: "/workspace".to_string(),
        env: Default::default(),
        source: TerminalLaunchSource::Tool { command: "sleep infinity".to_string() },
    };

    let error = runtime
        .ensure_session(&requested(&spec), &starting(&spec), &[])
        .await
        .expect_err("a missing interior cleat must fail instead of launching through passthrough");

    assert_eq!(error, "terminal pool cleat unavailable for environment contained-work");
}

#[tokio::test(start_paused = true)]
async fn contained_claude_launch_uses_granted_invocation_environment_without_ambient_config() {
    assert_contained_claude_invocation_home(LaunchObservationRecord::Present).await;
}

// Advisory observation failures must not discard the inline card or prevent launch.
#[tokio::test(start_paused = true)]
async fn contained_claude_launch_keeps_inline_card_without_session_observation() {
    assert_contained_claude_invocation_home(LaunchObservationRecord::Missing).await;
}

// Capability context and endpoint reads are advisory: the assignment and delivered
// credentials must still reach the harness when those reads fail. The convoy itself is
// not advisory: its frozen crew is what vessel delivery delivers (#3964).
#[tokio::test(start_paused = true)]
async fn contained_claude_launch_survives_capability_context_read_failures() {
    assert_contained_claude_invocation_home(LaunchObservationRecord::MissingEnvironment).await;
}

#[tokio::test(start_paused = true)]
async fn starting_agent_replaces_a_pool_session_left_by_a_previous_daemon_runtime() {
    let temp = TempDir::new().expect("tempdir");
    let config_path = temp.path().join("config");
    std::fs::create_dir_all(&config_path).expect("config dir");
    std::fs::write(config_path.join("daemon.toml"), "machine_id = \"dinghy-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_path));
    let (daemon, pool) = crew_daemon_with_process_runner(Arc::clone(&config)).await;
    let current_socket = temp.path().join("current-daemon.sock");
    daemon.set_daemon_socket_path(current_socket.clone()).await;
    let local_registry = probe_local_provider_registry(&daemon, &config, None).await.expect("crew provider registry").0;
    let profile = build_local_profile(&daemon, &local_registry).await.expect("local profile");
    engine_environments(&daemon);
    let credentials = super::launch_support::host_credentials(&daemon, &config, temp.path());
    let state = Arc::new(
        ControllerRuntimeState::new(
            Arc::clone(&daemon),
            config,
            local_registry,
            None,
            profile.host_id.clone(),
            profile.host_direct_environment_name(),
        )
        .with_credential_store(credentials),
    );
    let session_name = "terminal-demo-implement-coder";
    pool.add_sessions(vec![flotilla_terminal::TerminalSession {
        session_name: session_name.to_string(),
        status: flotilla_protocol::TerminalStatus::Running,
        working_directory: Some(ExecutionEnvironmentPath::new("/repo")),
        screen_activity: None,
        draft_set_aside: false,
    }])
    .await;
    let runtime = TerminalControllerRuntime { state };
    let session_cwd = temp.path().join("session-cwd");
    std::fs::create_dir_all(&session_cwd).expect("session cwd");
    let durable_checkout = temp.path().join("durable-checkout");
    std::fs::create_dir_all(&durable_checkout).expect("durable checkout dir");
    // Production crew roots are Git checkouts. The exclusion guarantee
    // must also hold when replacing an adopted terminal after restart.
    for root in [&session_cwd, &durable_checkout] {
        assert!(ProcessCommand::new("git").args(["init", "-q"]).current_dir(root).status().expect("git init crew checkout").success());
    }
    let (convoy, vessel) = freeze_crew(&daemon, "demo", "coder", "codex", Vec::new()).await;
    super::launch_support::bind_codex_login(&daemon, &convoy, "coder", "codex-a", &temp.path().join("codex-a.json")).await;
    let spec = TerminalLaunchRequest {
        session: session_name.to_string(),
        environment: profile.host_direct_environment_name(),
        vessel: Some(vessel),
        role: "coder".to_string(),
        pool: "fake-terminals".to_string(),
        cwd: session_cwd.display().to_string(),
        env: BTreeMap::from([
            ("FLOTILLA_DAEMON_SOCKET".into(), "/unrelated-daemon.sock".into()),
            ("DECLARED_VALUE".into(), "hello declared crew".into()),
        ]),
        source: TerminalLaunchSource::Agent {
            capability: "coding".into(),
            adapter: None,
            model: None,
            brief: flotilla_resources::TerminalBrief {
                artifact_digest: None,
                path: ".flotilla/briefs/coder.md".to_string(),
                content: "Implement the issue.".to_string(),
                copies: vec![durable_checkout.display().to_string()],
            },
        },
    };

    let launched = runtime.ensure_session(&requested(&spec), &starting(&spec), &[]).await.expect("replace stale session");

    assert_eq!(pool.killed.lock().await.as_slice(), &[session_name.to_string()]);
    assert_eq!(pool.ensured.lock().await.len(), 1, "the fresh agent command must actually be launched");
    assert!(launched.facts.agent.is_some(), "the replacement launches its crew's harness afresh");
    // #2706: restored crews get the current daemon's declared socket and
    // session values, regardless of a stale inherited or supplied socket.
    let ensured = pool.ensured.lock().await;
    // #4173: a host-direct crew runs with its declared environment, no login shell.
    assert!(ensured[0].declared);
    assert!(ensured[0]
        .env_vars
        .iter()
        .any(|(key, value)| key == "FLOTILLA_DAEMON_SOCKET" && value == &current_socket.display().to_string()));
    assert!(ensured[0].env_vars.iter().any(|(key, value)| key == "DECLARED_VALUE" && value == "hello declared crew"));
    assert!(!ensured[0].env_vars.iter().any(|(_, value)| value == "/unrelated-daemon.sock"));
    drop(ensured);
    let copied = std::fs::read_to_string(durable_checkout.join(".flotilla/briefs/coder.md")).expect("durable brief copy");
    assert!(copied.starts_with("Implement the issue.\n"), "{copied}");

    runtime.cleanup_session_artifacts(&requested(&spec), &starting(&spec)).await.expect("cleanup generated briefs");
    assert!(!session_cwd.join(".flotilla/briefs/coder.md").exists(), "session brief should be removed");
    assert!(!durable_checkout.join(".flotilla/briefs/coder.md").exists(), "durable brief copy should be removed");
    assert!(!durable_checkout.join(".flotilla/briefs").exists(), "empty durable brief directory should be removed");
}

#[tokio::test(start_paused = true)]
async fn terminal_teardown_kills_a_persisted_session_after_runtime_restart() {
    let temp = TempDir::new().expect("tempdir");
    let config_path = temp.path().join("config");
    std::fs::create_dir_all(&config_path).expect("config dir");
    std::fs::write(config_path.join("daemon.toml"), "machine_id = \"dinghy-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_path));
    let (daemon, pool) = crew_daemon_with_process_runner(Arc::clone(&config)).await;
    let local_registry = probe_local_provider_registry(&daemon, &config, None).await.expect("crew provider registry").0;
    let profile = build_local_profile(&daemon, &local_registry).await.expect("local profile");
    engine_environments(&daemon);
    let runtime = TerminalControllerRuntime {
        state: Arc::new(ControllerRuntimeState::new(
            Arc::clone(&daemon),
            config,
            local_registry,
            None,
            profile.host_id.clone(),
            profile.host_direct_environment_name(),
        )),
    };
    let session_name = "terminal-demo-implement-coder";
    let spec = TerminalLaunchRequest {
        session: session_name.to_string(),
        environment: profile.host_direct_environment_name(),
        vessel: None,
        role: "coder".to_string(),
        pool: "fake-terminals".to_string(),
        cwd: "/repo".to_string(),
        env: Default::default(),
        source: TerminalLaunchSource::Tool { command: "cargo test".to_string() },
    };
    pool.add_sessions(vec![flotilla_terminal::TerminalSession::builder()
        .session_name(session_name.to_string())
        .status(TerminalStatus::Running)
        .working_directory(ExecutionEnvironmentPath::new("/repo"))
        .build()])
        .await;

    // Ending a running session is every convoy's routine teardown: nothing at WARN (d9).
    let (logging, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
    let _logging = tracing::dispatcher::set_default(&logging);
    runtime.kill_session(session_name, &requested(&spec)).await.expect("teardown should resolve the persisted session pool");

    assert_eq!(pool.killed.lock().await.as_slice(), &[session_name.to_string()]);
    assert!(!logs.text().contains("terminal session"), "routine teardown warned: {}", logs.text());
}

#[tokio::test(start_paused = true)]
async fn codex_interactive_prompt_is_observed_as_needing_input() {
    use flotilla_state_machines::machines::agent_session::Activity;

    let temp = TempDir::new().expect("tempdir");
    let config_path = temp.path().join("config");
    std::fs::create_dir_all(&config_path).expect("config dir");
    std::fs::write(config_path.join("daemon.toml"), "machine_id = \"dinghy-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_path));
    let (daemon, pool) = crew_daemon(Arc::clone(&config)).await;
    let local_registry = probe_local_provider_registry(&daemon, &config, None).await.expect("crew provider registry").0;
    let profile = build_local_profile(&daemon, &local_registry).await.expect("local profile");
    engine_environments(&daemon);
    let runtime = TerminalControllerRuntime {
        state: Arc::new(ControllerRuntimeState::new(
            Arc::clone(&daemon),
            config,
            local_registry,
            None,
            profile.host_id.clone(),
            profile.host_direct_environment_name(),
        )),
    };
    let session_name = "terminal-demo-work-coder";
    pool.add_sessions(vec![flotilla_terminal::TerminalSession {
        session_name: session_name.to_string(),
        status: TerminalStatus::Running,
        working_directory: Some(ExecutionEnvironmentPath::new("/workspace")),
        screen_activity: Some(ScreenActivity::Stable),
        draft_set_aside: false,
    }])
    .await;
    pool.set_captured_screen(
        session_name,
        "  Trust this folder? Codex can read, edit, and run files here,\n  subject to your permission settings.\n\n› 1. Trust and continue\n  2. Quit\n\n  enter continue · esc quit",
    )
    .await;
    let spec = TerminalLaunchRequest {
        session: "terminal-demo-implement-coder".into(),
        environment: profile.host_direct_environment_name(),
        vessel: Some("demo-work".to_string()),
        role: "coder".to_string(),
        pool: "fake-terminals".to_string(),
        cwd: "/workspace".to_string(),
        env: Default::default(),
        source: TerminalLaunchSource::Agent {
            capability: "coding".into(),
            adapter: None,
            model: None,
            brief: flotilla_resources::TerminalBrief {
                artifact_digest: None,
                path: ".flotilla/briefs/coder.md".to_string(),
                content: "Implement the issue.".to_string(),
                copies: Vec::new(),
            },
        },
    };
    // The adapter's screen reading is the agent's activity, recorded on the AgentSession the
    // session's launch names; the pool's screen motion is not.
    let service = daemon.decided_store();
    let primitives = daemon.message_primitives();
    let record = "codex-crew#1";
    primitives.sessions().ensure(record, agent_session_request(), flotilla_schema::Timestamp(0)).expect("session");
    let agent_activity = || {
        primitives
            .sessions()
            .get(record)
            .expect("the log reads")
            .and_then(|session| session.state().observation())
            .map(|observation| observation.activity)
    };
    // As the actuator hands the launch over: named for its agent session.
    let launch = TerminalRecord { agent_session: Some(record.to_owned()), ..requested(&spec) };
    // Crew attention reads the agent from its AgentSession (#3108): the screen read that
    // recorded it is what a reader of the running session sees.
    let reads = flotilla_core::in_process::DecidedAgentSessions::new(
        Arc::clone(&service),
        Arc::new(flotilla_store_testkit::PausedClock::start()),
        Arc::new(flotilla_resources::agent_activity::ProgressFacts::new(flotilla_resources::clock::now())),
    );
    let crew_attention = |observation: &flotilla_provisioning::engine::terminal_actuator::ScreenReading| {
        use flotilla_resources::agent_activity::AgentSessionReads as _;
        let observed = flotilla_resources::terminal_records::TerminalObservation {
            attention: observation.attention.clone(),
            screen_obstruction: observation.obstruction.clone(),
            ..Default::default()
        };
        let running = TerminalRecord { reading: LifecycleReading::Ready { identity: session_name.into() }, ..launch.clone() };
        let session = CrewSession::builder().launch(running).here(true).observation(observed).build();
        session.attention(reads.read(record, None).expect("read AgentSession").as_ref())
    };

    let observation = runtime
        .observe_attention(session_name, &launch, &Default::default())
        .await
        .expect("observe prompt")
        .expect("attention observation");
    assert_eq!(agent_activity(), Some(Activity::NeedsInput));
    assert_eq!(crew_attention(&observation), Some(flotilla_protocol::CrewAttention::NeedsInput));
    assert_eq!(observation.attention.expect("attention").state, TerminalAttentionState::NeedsInput);

    // #3724: a hook review is a prompt too, and Codex's hooks never report it.
    pool.set_captured_screen(session_name, include_str!("../../../../flotilla-agent/src/fixtures/codex-3724/review-events.txt")).await;
    let observation =
        runtime.observe_attention(session_name, &launch, &Default::default()).await.expect("observe hook review").expect("observation");
    assert_eq!(observation.obstruction, Some(flotilla_resources::ScreenObstruction::HookReview));
    assert_eq!(crew_attention(&observation), Some(flotilla_protocol::CrewAttention::NeedsInput));

    pool.set_captured_screen(session_name, "› Ask Codex to do anything\n\ngpt-5.6-sol high · /workspace").await;
    let observation = runtime
        .observe_attention(session_name, &launch, &Default::default())
        .await
        .expect("observe normal composer")
        .expect("attention observation");
    assert_eq!(observation.attention.expect("attention").state, TerminalAttentionState::Idle);
    assert_eq!(agent_activity(), Some(Activity::Idle));

    // #2560: stable pixels alone do not end a Codex turn. An interrupt
    // returning to the composer is a boundary even without a notify hook.
    pool.set_captured_screen(session_name, "• Working (2h 12m • esc to interrupt)\n\n› Ask Codex to do anything").await;
    let observation = runtime
        .observe_attention(session_name, &launch, &Default::default())
        .await
        .expect("observe quiet working turn")
        .expect("observation");
    assert_eq!(observation.attention.expect("attention").state, TerminalAttentionState::Working);
    assert_eq!(agent_activity(), Some(Activity::Working));
    pool.set_captured_screen(session_name, "■ Conversation interrupted\n\n› Ask Codex to do anything").await;
    let observation = runtime
        .observe_attention(session_name, &launch, &Default::default())
        .await
        .expect("observe interrupted prompt")
        .expect("observation");
    assert_eq!(observation.attention.expect("attention").state, TerminalAttentionState::Idle);
    assert_eq!(agent_activity(), Some(Activity::Idle));
    pool.set_captured_screen(session_name, "Loading unknown screen").await;
    let observation =
        runtime.observe_attention(session_name, &launch, &Default::default()).await.expect("observe unknown screen").expect("observation");
    assert_eq!(observation.attention.expect("attention").state, TerminalAttentionState::Unobservable);
    assert_eq!(agent_activity(), Some(Activity::Idle), "an unreadable screen shows no activity, so the last reading stands");

    pool.set_captured_screen(
        session_name,
        "codex_apps failed: HTTP 401 token_expired\nYour access token could not be refreshed. Please log out and sign in again.",
    )
    .await;
    let failure = runtime
        .observe_failure(session_name, &launch, &Default::default())
        .await
        .expect("observe auth failure")
        .expect("fatal auth failure");
    assert!(failure.contains("token_expired"));
    assert!(failure.contains("selected credential"), "the refusal must not guess which account supplied the credential: {failure}");
}

// Claude Code reports through its hooks, so its screen tells flotilla nothing and is not captured;
// Codex's is.
#[tokio::test(start_paused = true)]
async fn only_a_harness_whose_screen_is_read_has_it_captured() {
    let temp = TempDir::new().expect("tempdir");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"dinghy-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(temp.path()));
    let (daemon, pool) = crew_daemon(Arc::clone(&config)).await;
    let registry = probe_local_provider_registry(&daemon, &config, None).await.expect("crew provider registry").0;
    let profile = build_local_profile(&daemon, &registry).await.expect("local profile");
    let environment = profile.host_direct_environment_name();
    engine_environments(&daemon);
    let runtime = TerminalControllerRuntime {
        state: Arc::new(ControllerRuntimeState::new(
            Arc::clone(&daemon),
            config,
            registry,
            None,
            profile.host_id.clone(),
            environment.clone(),
        )),
    };
    let session = "terminal-demo-work-coder";
    pool.add_sessions(vec![flotilla_terminal::TerminalSession {
        session_name: session.into(),
        status: TerminalStatus::Running,
        working_directory: Some(ExecutionEnvironmentPath::new("/workspace")),
        screen_activity: Some(ScreenActivity::Stable),
        draft_set_aside: false,
    }])
    .await;
    pool.set_captured_screen(session, "› Ask Codex to do anything\n\ngpt-5.6-sol high · /workspace").await;
    for (harness, captures) in [("claude-code", 0), ("codex", 2)] {
        let launch = requested(&TerminalLaunchRequest {
            session: "terminal-demo-implement-coder".into(),
            environment: environment.clone(),
            vessel: Some("demo-work".into()),
            role: "coder".into(),
            pool: "fake-terminals".into(),
            cwd: "/workspace".into(),
            env: Default::default(),
            source: TerminalLaunchSource::Agent {
                capability: "coding".into(),
                adapter: Some(harness.into()),
                model: None,
                brief: flotilla_resources::TerminalBrief {
                    artifact_digest: None,
                    path: ".flotilla/briefs/coder.md".into(),
                    content: "Implement the issue.".into(),
                    copies: Vec::new(),
                },
            },
        });
        let captured = || pool.captures.load(std::sync::atomic::Ordering::Relaxed);
        let before = captured();
        let reading = runtime.observe_attention(session, &launch, &Default::default()).await.expect("read").expect("a session");
        assert_eq!(reading.attention.expect("attention").state, TerminalAttentionState::Idle, "{harness}");
        assert_eq!(runtime.observe_failure(session, &launch, &Default::default()).await.expect("read"), None);
        assert_eq!(captured() - before, captures, "{harness}");
    }
}

#[tokio::test(start_paused = true)]
async fn terminal_teardown_skips_a_session_absent_from_the_pool() {
    let temp = TempDir::new().expect("tempdir");
    let config_path = temp.path().join("config");
    std::fs::create_dir_all(&config_path).expect("config dir");
    std::fs::write(config_path.join("daemon.toml"), "machine_id = \"dinghy-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_path));
    let (daemon, pool) = crew_daemon_with_process_runner(Arc::clone(&config)).await;
    let local_registry = probe_local_provider_registry(&daemon, &config, None).await.expect("crew provider registry").0;
    let profile = build_local_profile(&daemon, &local_registry).await.expect("local profile");
    engine_environments(&daemon);
    let runtime = TerminalControllerRuntime {
        state: Arc::new(ControllerRuntimeState::new(
            Arc::clone(&daemon),
            config,
            local_registry,
            None,
            profile.host_id.clone(),
            profile.host_direct_environment_name(),
        )),
    };
    let spec = TerminalLaunchRequest {
        session: "terminal-demo-implement-coder".into(),
        environment: profile.host_direct_environment_name(),
        vessel: None,
        role: "coder".to_string(),
        pool: "fake-terminals".to_string(),
        cwd: "/repo".to_string(),
        env: Default::default(),
        source: TerminalLaunchSource::Tool { command: "cargo test".to_string() },
    };

    runtime.kill_session("terminal-demo-implement-coder", &requested(&spec)).await.expect("missing sessions should be idempotent");

    assert!(pool.killed.lock().await.is_empty(), "teardown must not invoke the pool for an already-gone session");
}

// Item 12: a convoy's end releases its checkout and its sessions together, so the checkout, and
// the exit receipt inside it, can be removed before the session's release reaches the receipt.
// Removing it then has nothing left to do; it is no error.
#[tokio::test(start_paused = true)]
async fn an_exit_receipt_whose_checkout_is_already_removed_is_removed() {
    let temp = TempDir::new().expect("tempdir");
    let config_path = temp.path().join("config");
    std::fs::create_dir_all(&config_path).expect("config dir");
    std::fs::write(config_path.join("daemon.toml"), "machine_id = \"dinghy-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_path));
    let (daemon, _pool) = crew_daemon_with_process_runner(Arc::clone(&config)).await;
    let local_registry = probe_local_provider_registry(&daemon, &config, None).await.expect("crew provider registry").0;
    let profile = build_local_profile(&daemon, &local_registry).await.expect("local profile");
    engine_environments(&daemon);
    let runtime = TerminalControllerRuntime {
        state: Arc::new(ControllerRuntimeState::new(
            Arc::clone(&daemon),
            config,
            local_registry,
            None,
            profile.host_id.clone(),
            profile.host_direct_environment_name(),
        )),
    };
    let checkout = temp.path().join("checkout");
    let receipt = checkout.join(flotilla_agent::process::exit_receipt("terminal-demo-implement-coder#1"));
    std::fs::create_dir_all(receipt.parent().expect("receipt directory")).expect("receipt directory");
    std::fs::write(&receipt, "0\n").expect("receipt");
    let spec = TerminalLaunchRequest {
        session: "terminal-demo-implement-coder".into(),
        environment: profile.host_direct_environment_name(),
        vessel: None,
        role: "coder".to_string(),
        pool: "fake-terminals".to_string(),
        cwd: checkout.display().to_string(),
        env: Default::default(),
        source: TerminalLaunchSource::Tool { command: "cargo test".to_string() },
    };

    runtime.remove_exit_receipt(&requested(&spec)).await.expect("a present receipt is removed");
    assert!(!receipt.exists());
    std::fs::remove_dir_all(&checkout).expect("the checkout's removal");
    runtime.remove_exit_receipt(&requested(&spec)).await.expect("a receipt removed with its checkout is no error");
}

// #3894: teardown never strands a typed engine turn. Teardown stops a turn not
// yet typed and waits, without blocking, while a typed one settles; the kill
// leaves it reserved, so the engine delivery adapter still records its receipt.
// A turn that never settles is aborted at the bound.
#[tokio::test(start_paused = true)]
async fn terminal_teardown_lets_a_typed_engine_turn_settle_for_its_receipt() {
    #[derive(Debug, Clone, Copy)]
    enum Turn {
        Untyped,
        Typed,
        Hung,
    }
    for turn in [Turn::Untyped, Turn::Typed, Turn::Hung] {
        let temp = TempDir::new().expect("tempdir");
        let config_path = temp.path().join("config");
        std::fs::create_dir_all(&config_path).expect("config dir");
        std::fs::write(config_path.join("daemon.toml"), "machine_id = \"dinghy-test\"\n").expect("daemon config");
        let config = Arc::new(ConfigStore::with_base(config_path));
        let (daemon, pool) = crew_daemon_with_process_runner(Arc::clone(&config)).await;
        let local_registry = probe_local_provider_registry(&daemon, &config, None).await.expect("crew provider registry").0;
        let profile = build_local_profile(&daemon, &local_registry).await.expect("local profile");
        engine_environments(&daemon);
        let runtime = TerminalControllerRuntime {
            state: Arc::new(ControllerRuntimeState::new(
                Arc::clone(&daemon),
                config,
                local_registry,
                None,
                profile.host_id.clone(),
                profile.host_direct_environment_name(),
            )),
        };
        let session_name = "terminal-demo-work-coder";
        let spec = TerminalLaunchRequest {
            session: session_name.to_string(),
            environment: profile.host_direct_environment_name(),
            vessel: None,
            role: "coder".to_string(),
            pool: "fake-terminals".to_string(),
            cwd: "/repo".to_string(),
            env: Default::default(),
            source: TerminalLaunchSource::Tool { command: "cargo test".to_string() },
        };
        pool.add_sessions(vec![flotilla_terminal::TerminalSession::builder()
            .session_name(session_name.to_string())
            .status(TerminalStatus::Running)
            .working_directory(ExecutionEnvironmentPath::new("/repo"))
            .build()])
            .await;
        let stop = tokio_util::sync::CancellationToken::new();
        let cancelled = stop.clone();
        // The adapter's turn: not yet typed until teardown cancels it,
        // confirming a typed submission, or hung inside one.
        let task = tokio::spawn(async move {
            match turn {
                Turn::Untyped => {
                    cancelled.cancelled().await;
                    Ok(TerminalDeliveryOutcome::Deferred("teardown stopped the turn before it was typed; no input sent".into()))
                }
                Turn::Typed => {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    Ok(TerminalDeliveryOutcome::Confirmed)
                }
                Turn::Hung => std::future::pending().await,
            }
        });
        runtime.state.terminal_deliveries.lock().expect("deliveries").insert(
            session_name.to_string(),
            PendingTerminalDelivery { task, engine_turn: super::terminal::EngineTurn::new(stop.clone()) },
        );

        // The finalizer's pass: wait, without blocking, while the turn settles; then kill.
        while runtime.teardown_pending(session_name).await {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        runtime.kill_session(session_name, &requested(&spec)).await.expect("teardown kills the session");

        assert!(stop.is_cancelled(), "{turn:?}: teardown stops a turn before it is typed");
        assert_eq!(pool.killed.lock().await.as_slice(), &[session_name.to_string()], "{turn:?}");
        let reserved = runtime.state.terminal_deliveries.lock().expect("deliveries").remove(session_name);
        match turn {
            Turn::Hung => assert!(reserved.is_none(), "a turn that never settles is aborted"),
            Turn::Untyped | Turn::Typed => {
                let reserved = reserved.expect("the settled turn stays reserved for the delivery adapter");
                assert!(reserved.task.is_finished(), "{turn:?}: the kill waits for the turn to settle");
                let outcome = reserved.task.await.expect("turn task");
                match turn {
                    Turn::Untyped => {
                        assert!(matches!(outcome, Ok(TerminalDeliveryOutcome::Deferred(_))))
                    }
                    _ => assert!(matches!(outcome, Ok(TerminalDeliveryOutcome::Confirmed))),
                }
            }
        }
    }
}

// #3247: while flotillad has a hook endpoint, a host-direct Claude Code crew launches with
// HTTP hooks to it and its terminal's hook token in the environment; without one it keeps
// command hooks and gets no token.
#[tokio::test(start_paused = true)]
async fn host_direct_claude_code_launches_with_http_hooks_while_flotillad_listens() {
    for endpoint in [Some(crate::server::HookEndpoint::listening_at("http://127.0.0.1:7878")), None] {
        let temp = TempDir::new().expect("tempdir");
        let config_path = temp.path().join("config");
        std::fs::create_dir_all(&config_path).expect("config dir");
        std::fs::write(config_path.join("daemon.toml"), "machine_id = \"dinghy-test\"\n").expect("daemon config");
        let config = Arc::new(ConfigStore::with_base(config_path));
        let (daemon, pool) = crew_daemon_with_process_runner(Arc::clone(&config)).await;
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).expect("home");
        daemon
            .replace_local_environment_bag_for_test(
                EnvironmentBag::new()
                    .with(EnvironmentAssertion::env_var("HOME", home.display().to_string()))
                    .with(EnvironmentAssertion::binary("git", "/usr/bin/git"))
                    .with(EnvironmentAssertion::binary("claude", "/tools/claude")),
            )
            .expect("crew environment bag");
        let local_registry = probe_local_provider_registry(&daemon, &config, None).await.expect("crew provider registry").0;
        let profile = build_local_profile(&daemon, &local_registry).await.expect("local profile");
        // #3907: even the daemon host's own Claude crew runs only in its bound home.
        daemon
            .resource_reads()
            .keyed::<CredentialSpec>()
            .create(
                NAMESPACE,
                &empty_meta("claude-max"),
                CredentialSpecSpec {
                    consumer: CredentialConsumer::ClaudeOauth { account_email: "test@example.com".into() },
                    source: CredentialSource::Env { name: "TEST_CLAUDE_TOKEN".into() },
                    lifecycle: CredentialLifecycle::Static,
                    placement: CredentialPlacementRequirements::default(),
                    authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
                },
            )
            .await
            .expect("Claude credential declaration");
        let (convoy, vessel) = freeze_crew(&daemon, "demo", "coder", "claude-code", Vec::new()).await;
        bind_account(&daemon, &convoy, "coder", "claude-max", "test@example.com").await;
        let state_dir = config.state_dir().as_path().to_path_buf();
        // The daemon's login has a runtime directory, as a Linux host's does.
        let runtime_dir = temp.path().join("runtime");
        std::fs::create_dir(&runtime_dir).expect("runtime directory");
        let credential_store = Arc::new(CredentialStore::new(
            crate::kind_reads::credential_reads(&daemon.resource_reads()),
            NAMESPACE,
            Arc::new(TestEnvVars::new([
                ("TEST_CLAUDE_TOKEN", "oauth-secret-material"),
                ("XDG_RUNTIME_DIR", &runtime_dir.display().to_string()),
            ])),
            EnvironmentBag::new(),
            Arc::new(ProcessCommandRunner),
            state_dir.clone(),
        ));
        engine_environments(&daemon);
        let state = Arc::new(
            ControllerRuntimeState::new(
                Arc::clone(&daemon),
                config,
                local_registry,
                None,
                profile.host_id.clone(),
                profile.host_direct_environment_name(),
            )
            .with_hook_endpoint(endpoint.clone())
            .with_credential_store(credential_store),
        );
        let session_cwd = temp.path().join("session-cwd");
        std::fs::create_dir_all(&session_cwd).expect("session cwd");
        assert!(ProcessCommand::new("git").args(["init", "-q"]).current_dir(&session_cwd).status().expect("git init").success());
        let session_name = "terminal-demo-work-coder";
        let spec = TerminalLaunchRequest {
            session: session_name.to_string(),
            environment: profile.host_direct_environment_name(),
            vessel: Some(vessel),
            role: "coder".to_string(),
            pool: "fake-terminals".to_string(),
            cwd: session_cwd.display().to_string(),
            // A declared environment claim never makes the daemon host's own session contained.
            env: BTreeMap::from([("FLOTILLA_ENVIRONMENT_ID".to_string(), "declared-claim".to_string())]),
            source: TerminalLaunchSource::Agent {
                capability: "code".to_string(),
                adapter: Some("claude-code".to_string()),
                model: None,
                brief: flotilla_resources::TerminalBrief {
                    artifact_digest: None,
                    path: ".flotilla/briefs/coder.md".to_string(),
                    content: "Implement the issue.".to_string(),
                    copies: Vec::new(),
                },
            },
        };
        request_session(&daemon, &spec);
        TerminalControllerRuntime { state }
            .ensure_session(&requested(&spec), &starting(&spec), &[])
            .await
            .expect("launch host-direct Claude Code");

        let ensured = pool.ensured.lock().await;
        let [launch] = ensured.as_slice() else { panic!("expected one launch") };
        let value = |name: &str| launch.env_vars.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
        let settings: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(session_cwd.join(flotilla_agent::adapter::CLAUDE_MANAGED_SETTINGS_PATH)).expect("settings overlay"),
        )
        .expect("parse settings");
        let stop = &settings["hooks"]["Stop"][0]["hooks"][0];
        match &endpoint {
            Some(endpoint) => {
                let expected =
                    endpoint.claude_code_launch(daemon.lifecycle_reads().as_ref(), NAMESPACE, session_name).await.expect("endpoint");
                assert_eq!(value(flotilla_agent::CLAUDE_CODE_HOOK_TOKEN_ENV), Some(expected.token));
                assert_eq!(stop["type"], "http");
                assert_eq!(stop["url"], "http://127.0.0.1:7878/v1/hooks/claude-code/stop");
            }
            None => {
                assert_eq!(value(flotilla_agent::CLAUDE_CODE_HOOK_TOKEN_ENV), None);
                assert_eq!(stop["command"], "flotilla hook claude-code stop");
            }
        }
        assert_eq!(settings["hooks"]["SessionStart"][0]["hooks"][0]["type"], "command");
        // #3655: the daemon host's own host-direct session stays uncontained:
        // it names no flotilla environment, leaves the host user's harness
        // configuration unwritten, keeps attribution, and takes no image
        // harness environment. #3907: its harness home is its bound home, under the daemon's
        // durable state directory, with the token in its material directory (#4012). Its
        // Claude Code, the host user's own install, never updates itself.
        for name in ["FLOTILLA_ENVIRONMENT_ID", "LANG", "CLAUDE_CODE_OAUTH_TOKEN"] {
            assert_eq!(value(name), None, "{name}");
        }
        assert_eq!(value("DISABLE_AUTOUPDATER").as_deref(), Some("1"));
        let requester = flotilla_resources::account_access::path_component(&convoy);
        let bound_home = state_dir.join(format!("agent-homes/requesters/{requester}/coder/claude"));
        assert_eq!(value("CLAUDE_CONFIG_DIR"), Some(bound_home.display().to_string()));
        assert!(bound_home.is_dir());
        let token = PathBuf::from(value(flotilla_agent::account_access::CLAUDE_OAUTH_TOKEN_FILE_ENV).expect("token file"));
        assert!(
            token.starts_with(&runtime_dir)
                && token.ends_with(format!("agent-material/requesters/{requester}/coder/claude/.flotilla-oauth-token"))
        );
        assert_eq!(std::fs::read_to_string(token).expect("delivered token"), "oauth-secret-material");
        assert!(settings.get("attribution").is_none());
        assert!(!home.join(".claude.json").exists(), "host-direct launch wrote the host user's Claude state");
    }
}

// #4173: Claude Code's shell is the session's declared one, else the bash its
// PATH finds; a place without bash still launches, leaving the choice to Claude.
#[tokio::test(start_paused = true)]
async fn claude_shell_is_declared_from_the_session_path() {
    use std::os::unix::fs::PermissionsExt;
    let runner = flotilla_provider_runtime::ProcessCommandRunner;
    let with_bash = tempfile::tempdir().expect("bin");
    let bash = with_bash.path().join("bash");
    std::fs::write(&bash, "#!/bin/sh\n").expect("bash");
    std::fs::set_permissions(&bash, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let without_bash = tempfile::tempdir().expect("empty bin");
    let shell = |environment: &[(String, String)]| {
        environment.iter().filter(|(key, _)| key == "CLAUDE_CODE_SHELL").map(|(_, value)| value.clone()).collect::<Vec<_>>()
    };

    let mut found = vec![("PATH".to_string(), with_bash.path().display().to_string())];
    super::terminal::declare_claude_shell(&runner, &mut found, "session").await;
    assert_eq!(shell(&found), [bash.display().to_string()]);

    let mut declared =
        vec![("PATH".to_string(), with_bash.path().display().to_string()), ("CLAUDE_CODE_SHELL".to_string(), "/bin/zsh".to_string())];
    super::terminal::declare_claude_shell(&runner, &mut declared, "session").await;
    assert_eq!(shell(&declared), ["/bin/zsh"], "a declared shell is kept");

    let mut missing = vec![("PATH".to_string(), without_bash.path().display().to_string())];
    super::terminal::declare_claude_shell(&runner, &mut missing, "session").await;
    assert!(shell(&missing).is_empty(), "no bash leaves the shell to Claude Code");
}

// A pass of the terminal check asks each pool for its sessions once, however many it looks at, and
// the next pass asks again: an earlier pass's listing does not serve it.
#[tokio::test(start_paused = true)]
async fn a_terminal_check_lists_each_pool_once_a_pass() {
    use flotilla_provisioning::engine::terminal_actuator::TerminalProbe;

    let temp = TempDir::new().expect("tempdir");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"dinghy-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(temp.path()));
    let (daemon, pool) = crew_daemon(Arc::clone(&config)).await;
    let registry = probe_local_provider_registry(&daemon, &config, None).await.expect("crew provider registry").0;
    let profile = build_local_profile(&daemon, &registry).await.expect("local profile");
    let environment = profile.host_direct_environment_name();
    let engine = engine(&daemon);
    let runtime = TerminalControllerRuntime {
        state: Arc::new(ControllerRuntimeState::new(
            Arc::clone(&daemon),
            config,
            registry,
            None,
            profile.host_id.clone(),
            environment.clone(),
        )),
    };
    let names = ["first", "second", "third"];
    let mut launches = Vec::new();
    for name in names {
        let launch = engine.terminals.request(&TerminalLaunchRequest {
            session: name.into(),
            environment: environment.clone(),
            vessel: None,
            role: "shell".into(),
            pool: "fake-terminals".into(),
            cwd: "/repo".into(),
            env: Default::default(),
            source: TerminalLaunchSource::Tool { command: "sh".into() },
        });
        engine.terminals.ready(&launch, name, &Default::default());
        launches.push(launch);
    }
    pool.add_sessions(
        names
            .map(|name| flotilla_terminal::TerminalSession::builder().session_name(name.into()).status(TerminalStatus::Running).build())
            .into(),
    )
    .await;
    let (backings, mut ended) = tokio::sync::mpsc::channel(8);
    let probe = TerminalProbe::new(Arc::new(runtime), Arc::clone(&engine.terminals.terminals) as _, backings);
    let listed = || pool.listings.load(std::sync::atomic::Ordering::Relaxed);

    let before = listed();
    assert!(probe.pass().await);
    assert_eq!(listed() - before, 1, "one listing serves every session of the pool");
    assert!(ended.try_recv().is_err(), "every session runs");

    pool.remove_session("second").await;
    assert!(probe.pass().await);
    assert_eq!(listed() - before, 2, "the next pass lists it again");
    assert_eq!(ended.try_recv().expect("the session that ended").name, launches[1]);
    assert!(ended.try_recv().is_err(), "the others run");
}
