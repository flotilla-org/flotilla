use super::*;
use crate::environment_tools::EnvironmentToolProvisioner;
use crate::runtime::fearnought::FearnoughtServers;
use crate::runtime::purser::{testing::start_purser, Purser};
use crate::testkits::engine::{admit_convoy, engine};
use flotilla_provisioning::engine::controller::{Backing, BackingEvent};
use flotilla_resources::convoy_reads;

/// Admits standing convoy `name` running `workflow` at `placement` as its next launch on `daemon`'s engine, and
/// reads the launch back.
async fn launch_standing(
    daemon: &InProcessDaemon,
    name: &str,
    workflow: flotilla_resources::WorkflowSnapshot,
    placement: Option<PlacementDecision>,
) -> flotilla_resources::convoy_records::ConvoyRecord {
    engine(daemon);
    let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("standing".to_string()).build();
    let mut convoy = flotilla_engine_convoys_testkit::convoy(name, spec, workflow);
    convoy.admission_mut().expect("started").placement_decision = placement;
    let launch = admit_convoy(daemon, convoy).await;
    convoy_reads::held(daemon.lifecycle_reads().as_ref(), &launch).expect("launched convoy").launch
}

#[tokio::test(start_paused = true)]
async fn standing_backing_inspection_accepts_durable_pre_provisioning_failure() {
    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"standing-pre-provision-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let daemon = InProcessDaemon::new(
        Vec::new(),
        Arc::clone(&config),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
        HostName::new("dinghy"),
    )
    .await;
    let convoy = launch_standing(&daemon, "quartermaster", flotilla_engine_convoys_testkit::single_agent("coder"), None).await;
    engine_environments(&daemon);
    let state = ControllerRuntimeState::new(
        daemon,
        config,
        Arc::new(ProviderRegistry::new()),
        Some(DaemonHostPath::new("/tmp/flotilla.sock")),
        "host-test".to_string(),
        "host-direct-host-test".to_string(),
    );

    state.verify_backing_dead(&convoy).await.expect("provisioning never started, so no backing can be live");
}

#[tokio::test(start_paused = true)]
async fn standing_backing_inspection_accepts_local_absence_only_after_startup_observation() {
    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"standing-absent-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let daemon = InProcessDaemon::new(
        Vec::new(),
        Arc::clone(&config),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
        HostName::new("dinghy"),
    )
    .await;
    let convoy = launch_standing(
        &daemon,
        "quartermaster",
        flotilla_resources::WorkflowSnapshot {
            cascade: None,
            vessels: vec![VesselRequirement::builder()
                .name("work".to_string())
                .crew(vec![flotilla_engine_convoys_testkit::agent("coder")])
                .build()],
            exit: None,
            turn_delivery: Default::default(),
            stall_nudges: Default::default(),
            supervision: None,
        },
        Some(
            PlacementDecision::builder()
                .kind("docker".to_string())
                .target_host(PlacementTargetHost {
                    reference: CanonicalHostId::resolved("host-test"),
                    display_name: "host-test".to_string(),
                })
                .build(),
        ),
    )
    .await;
    // A launch that holds no environment: provisioning began and its backing is unaccounted for.
    engine(&daemon).vessels.request(&convoy.name, "work", "host-test");
    let mut registry = ProviderRegistry::new();
    let sibling: EnvironmentHandle = Arc::new(TestInteriorEnvironment {
        id: EnvironmentId::new("env-quartermaster-extra-work"),
        image: ImageId::new("contained-image"),
        runner: Arc::new(DiscoveryMockRunner::builder().build()),
        env_vars: HashMap::new(),
        destroyed: Arc::new(AtomicBool::new(false)),
    });
    registry.environment_providers.insert(
        "docker",
        ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, "docker"),
        Arc::new(AdoptionEnvironmentProvider { handles: vec![sibling] }),
    );
    engine_environments(&daemon);
    let state = Arc::new(ControllerRuntimeState::new(
        daemon,
        config,
        Arc::new(registry),
        Some(DaemonHostPath::new("/tmp/flotilla.sock")),
        "host-test".to_string(),
        "host-direct-host-test".to_string(),
    ));

    assert!(state.verify_backing_dead(&convoy).await.is_err(), "startup absence alone is not evidence");
    reconcile_provisioned_environments(&state, NAMESPACE).await.expect("complete local observation pass");
    state.verify_backing_dead(&convoy).await.expect("observed absence on the home host proves backing dead");

    let mut remote = convoy;
    remote.admission_mut().expect("started").placement_decision.as_mut().expect("placement").target_host.reference =
        CanonicalHostId::resolved("remote-host");
    assert!(state.verify_backing_dead(&remote).await.is_err(), "the local pass cannot prove absence on a remote host");
}

#[tokio::test(start_paused = true)]
async fn standing_backing_inspection_trusts_live_docker_over_failed_resource_phase() {
    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"standing-backing-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let daemon = InProcessDaemon::new(
        Vec::new(),
        Arc::clone(&config),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
        HostName::new("dinghy"),
    )
    .await;
    // A standing convoy's environments are those its vessels hold.
    let mut standing = Vec::new();
    for name in ["quartermaster", "purser"] {
        let convoy = launch_standing(
            &daemon,
            name,
            flotilla_resources::WorkflowSnapshot {
                cascade: None,
                vessels: vec![VesselRequirement::builder()
                    .name("work".to_string())
                    .crew(vec![flotilla_engine_convoys_testkit::agent("coder")])
                    .build()],
                exit: None,
                turn_delivery: Default::default(),
                stall_nudges: Default::default(),
                supervision: None,
            },
            None,
        )
        .await;
        standing.push(convoy);
    }
    let [convoy, unrealised]: [_; 2] = standing.try_into().expect("two convoys");
    let environments = engine_environments(&daemon);
    let spec = docker_environment_spec("host-test", BTreeSet::new());
    let vessels = &engine(&daemon).vessels;
    // A launch realised under its container, after a failed attempt on the daemon's side.
    let quartermaster = vessels.request(&convoy.name, "work", "host-test");
    environments.request("quartermaster-work", &spec, Some(&quartermaster));
    environments.retry("quartermaster-work", "provider registry unavailable");
    environments.ready("quartermaster-work", "test-interior", Default::default());
    // A launch whose only attempt failed before it was realised has no container identity.
    let purser = vessels.request(&unrealised.name, "work", "host-test");
    environments.request("purser-work", &spec, Some(&purser));
    environments.retry("purser-work", "provider registry unavailable");
    let handle: EnvironmentHandle = Arc::new(TestInteriorEnvironment {
        id: EnvironmentId::new("quartermaster-work"),
        image: ImageId::new("contained-image"),
        runner: Arc::new(DiscoveryMockRunner::builder().build()),
        env_vars: HashMap::new(),
        destroyed: Arc::new(AtomicBool::new(false)),
    });
    let mut registry = ProviderRegistry::new();
    registry.environment_providers.insert(
        "docker",
        ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, "docker"),
        Arc::new(AdoptionEnvironmentProvider { handles: vec![handle] }),
    );
    engine_environments(&daemon);
    let state = ControllerRuntimeState::new(
        daemon,
        config,
        Arc::new(registry),
        Some(DaemonHostPath::new("/tmp/flotilla.sock")),
        "host-test".to_string(),
        "host-direct-host-test".to_string(),
    );

    let refusal = state.verify_backing_dead(&convoy).await.expect_err("live Docker backing must hold standing teardown");

    assert!(refusal.contains("backing is live") && refusal.contains("test-interior"), "unexpected refusal: {refusal}");

    let refusal = state.verify_backing_dead(&unrealised).await.expect_err("missing container identity must hold standing teardown");
    assert!(refusal.contains("no Docker container identity"), "unexpected refusal: {refusal}");
}

#[tokio::test(start_paused = true)]
async fn fresh_daemon_readopts_running_environment_from_shared_store_and_backing() {
    for (instance, extra_provider, succeeds) in
        [(None, false, true), (Some("docker"), true, true), (Some("absent"), false, false), (None, true, true)]
    {
        let temp = TempDir::new().expect("tempdir");
        let config_base = temp.path().join("config");
        fs::create_dir_all(&config_base).expect("config directory");
        fs::write(config_base.join("daemon.toml"), "machine_id = \"environment-readoption-test\"\n").expect("daemon config");
        let config = Arc::new(ConfigStore::with_base(config_base));
        let first = InProcessDaemon::new_with_resource_backend(
            Vec::new(),
            Arc::clone(&config),
            fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
            flotilla_protocol::HostName::new("udder"),
        )
        .await;
        let env_id = EnvironmentId::new("env-governor-govern");
        let handle: EnvironmentHandle = Arc::new(TestInteriorEnvironment {
            id: env_id.clone(),
            image: ImageId::new("contained-image"),
            runner: Arc::new(DiscoveryMockRunner::builder().build()),
            env_vars: HashMap::from([("HOME".to_string(), "/home/crew".to_string())]),
            destroyed: Arc::new(AtomicBool::new(false)),
        });
        // The environment is requested bound to `instance` where one is named.
        let host_ref = first.local_host_id().expect("local host identity").to_string();
        let mut spec = docker_environment_spec(&host_ref, BTreeSet::new());
        spec.provider_address = instance.map(|instance| {
            flotilla_address::Address::root(flotilla_address::Kind::Host, &host_ref)
                .and_then(|place| place.child(flotilla_address::Kind::Provider, instance))
                .expect("address")
        });
        engine_environments(&first).put_ready(env_id.as_str(), &spec, None, "test-interior", Default::default());
        first
            .register_provisioned_environment(env_id.clone(), Arc::clone(&handle), EnvironmentBag::new(), Some(pooled_registry()))
            .expect("initial provision registration");
        drop(first);

        let restarted = InProcessDaemon::new_with_resource_backend(
            Vec::new(),
            Arc::clone(&config),
            fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
            flotilla_protocol::HostName::new("udder"),
        )
        .await;
        assert!(restarted.environment_registry_for_environment(&env_id).is_none(), "fresh daemon starts without ephemeral registration");
        let mut registry = adoption_registry(vec![handle]);
        if extra_provider {
            Arc::get_mut(&mut registry).expect("unshared registry").environment_providers.insert(
                "other",
                ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, "other"),
                Arc::new(AdoptionEnvironmentProvider { handles: Vec::new() }),
            );
        }
        engine_environments(&restarted);
        let state = Arc::new(ControllerRuntimeState::new(
            Arc::clone(&restarted),
            config,
            registry,
            None,
            restarted.local_host_id().expect("local host identity").to_string(),
            "host-direct-test".to_string(),
        ));

        let result = reconcile_provisioned_environments(&state, NAMESPACE).await;
        if !succeeds {
            assert!(result.expect_err("missing or ambiguous instance must not adopt").contains("unavailable"));
            assert!(restarted.environment_registry_for_environment(&env_id).is_none());
            continue;
        }
        // The interior's agent never answers: the environment is adopted, and the pass says what
        // waits for its agent.
        let waiting = result.expect_err("the pass reports the agent that is not ready");
        assert!(waiting.contains("its agent is not ready"), "{waiting}");

        assert!(restarted.environment_registry_for_environment(&env_id).is_some(), "interior provider registry should be restored");
        assert!(
            restarted.command_runner_for_environment_ref(env_id.as_str()).is_some(),
            "environment runner should be restored for attach resolution"
        );
        assert!(state.provisioned_environments.lock().await.contains_key("test-interior"));
    }
}

/// A Docker provider whose container listing runs `during_listing` first, then lists no
/// container: what the pass reads after its live read happens while it lists.
struct ListingInterleaving {
    during_listing: Box<dyn Fn() + Send + Sync>,
}

#[async_trait]
impl flotilla_environment::environment::EnvironmentProvider for ListingInterleaving {
    flotilla_discovery_testkit::injected_environment_provider!();
    async fn prepare(
        &self,
        _spec: &flotilla_resources::EnvironmentSpec,
        _opts: &flotilla_environment::environment::PrepareOpts,
    ) -> Result<flotilla_environment::environment::PreparedEnvironment, flotilla_environment::environment::EnvironmentProvisionError> {
        Err("not used".into())
    }

    async fn provision(
        &self,
        _id: EnvironmentId,
        _image: &flotilla_environment::environment::PreparedEnvironment,
        _opts: flotilla_environment::environment::ProvisionOpts,
    ) -> Result<EnvironmentHandle, flotilla_environment::environment::EnvironmentProvisionError> {
        Err("not used".into())
    }

    async fn list(&self) -> Result<Vec<EnvironmentHandle>, String> {
        (self.during_listing)();
        Ok(Vec::new())
    }

    async fn destroy(&self, _container_id: &str) -> Result<(), String> {
        Err("not used".to_string())
    }
}

// d13: the periodic pass read the live environments, then listed the containers. An environment
// whose teardown began between the two had no container and was judged lost. Only a container
// gone while its environment is still wanted is a loss.
#[tokio::test(start_paused = true)]
async fn teardown_begun_while_the_pass_lists_containers_is_not_a_loss() {
    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"teardown-during-listing-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let daemon = InProcessDaemon::new(
        Vec::new(),
        Arc::clone(&config),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
        flotilla_protocol::HostName::new("udder"),
    )
    .await;
    let host_ref = daemon.local_host_id().expect("local host identity").to_string();
    let engine = engine(&daemon);
    let spec = docker_environment_spec(&host_ref, BTreeSet::new());
    // Its vessel is still wanted: a container gone is a loss.
    let wanted = engine.vessels.request("convoy-wanted", "work", &host_ref);
    engine.environments.put_ready("env-wanted", &spec, Some(&wanted), "wanted-container", Default::default());
    engine.vessels.ready(&wanted, "env-wanted");
    // Its vessel ends while the pass lists: its teardown has begun.
    let ending = engine.vessels.request("convoy-ending", "work", &host_ref);
    engine.environments.put_ready("env-ending", &spec, Some(&ending), "ending-container", Default::default());
    engine.vessels.ready(&ending, "env-ending");
    // It is released while the pass lists.
    engine.environments.put_ready("env-released", &spec, None, "released-container", Default::default());

    let mut registry = ProviderRegistry::new();
    register_host_adoption(&mut registry);
    let during = Arc::clone(&engine);
    registry.environment_providers.insert(
        "docker",
        ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, "docker"),
        Arc::new(ListingInterleaving {
            during_listing: Box::new(move || {
                during.vessels.step(&ending, flotilla_resources::vessel_records::VesselStep::Released);
                during.environments.finish("env-released", flotilla_provisioning_testkit::Ending::Released);
            }),
        }),
    );
    let state = Arc::new(ControllerRuntimeState::new(
        Arc::clone(&daemon),
        config,
        Arc::new(registry),
        None,
        host_ref,
        "host-direct-test".to_string(),
    ));

    reconcile_provisioned_environments(&state, NAMESPACE).await.expect("reconcile the pass");

    assert_eq!(
        observed_backings(&state),
        [BackingEvent {
            name: "env-wanted".to_string(),
            observed: Backing::Absent { reason: Some("Docker container wanted-container is gone".to_string()) },
        }],
        "only the environment still wanted is reported lost"
    );
}

#[tokio::test(start_paused = true)]
async fn environment_readoption_marks_missing_container_lost() {
    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"dead-environment-readoption-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let daemon = InProcessDaemon::new(
        Vec::new(),
        Arc::clone(&config),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
        flotilla_protocol::HostName::new("udder"),
    )
    .await;
    let env_id = EnvironmentId::new("env-dead");
    create_ready_docker_environment(&daemon, env_id.as_str(), "missing-container", BTreeSet::new()).await;
    engine_environments(&daemon);
    let state = Arc::new(ControllerRuntimeState::new(
        Arc::clone(&daemon),
        config,
        adoption_registry(Vec::new()),
        None,
        daemon.local_host_id().expect("local host identity").to_string(),
        "host-direct-test".to_string(),
    ));

    reconcile_provisioned_environments(&state, NAMESPACE).await.expect("reconcile missing backing");

    // The probe tells the Environment controller the backing is absent, and why; the controller
    // ends the launch Lost with that reason.
    assert_eq!(
        observed_backings(&state),
        [BackingEvent {
            name: env_id.to_string(),
            observed: Backing::Absent { reason: Some("Docker container missing-container is gone".to_string()) },
        }]
    );
    assert!(daemon.environment_registry_for_environment(&env_id).is_none());

    // A look that its end overtook finds its agent silent after it was forgotten. The next look
    // forgets it again, and asks for no more.
    engine_environments(&daemon).lose(env_id.as_str(), "its container is gone");
    state.agent_silent(&env_id, "its vessel is gone");
    let looked = super::super::environments::look_at_environments(&state, NAMESPACE, Some(&env_id)).await;
    assert_eq!(looked.again, BTreeSet::new());
    assert_eq!(state.agent_links.silent(env_id.as_str()), None);
}

#[tokio::test(start_paused = true)]
async fn transient_environment_liveness_error_remains_ready_for_retry() {
    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"transient-environment-readoption-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let daemon = InProcessDaemon::new(
        Vec::new(),
        Arc::clone(&config),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
        flotilla_protocol::HostName::new("udder"),
    )
    .await;
    let env_id = EnvironmentId::new("env-transient");
    create_ready_docker_environment(&daemon, env_id.as_str(), "uncertain-container", BTreeSet::new()).await;
    let handle: EnvironmentHandle =
        Arc::new(TestUncertainEnvironment { id: env_id.clone(), status_error: "Docker daemon temporarily unavailable".to_string() });
    engine_environments(&daemon);
    let state = Arc::new(ControllerRuntimeState::new(
        Arc::clone(&daemon),
        config,
        adoption_registry(vec![handle]),
        None,
        daemon.local_host_id().expect("local host identity").to_string(),
        "host-direct-test".to_string(),
    ));

    let error = reconcile_provisioned_environments(&state, NAMESPACE).await.expect_err("uncertain liveness should request a retry");

    assert!(error.contains("temporarily unavailable") && error.contains("will retry"));
    assert_eq!(observed_backings(&state), [], "an uncertain probe tells the Environment controller nothing");
    let environment = engine_environments(&daemon).environments.find(env_id.as_str()).expect("read").expect("environment record");
    assert!(environment.reading.is_ready());
    assert!(daemon.environment_registry_for_environment(&env_id).is_none());
}

// A restarted daemon takes up a running container that seems to lack an agent adapter it declares, as
// it does its sibling: the container runs, so its crew does. One another host owns is left alone.
#[tokio::test(start_paused = true)]
async fn a_running_container_that_seems_to_lack_a_declared_adapter_is_taken_up() {
    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"lacking-adapter-readoption-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let daemon = InProcessDaemon::new(
        Vec::new(),
        Arc::clone(&config),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
        flotilla_protocol::HostName::new("udder"),
    )
    .await;
    let lacking_id = EnvironmentId::new("env-lacking");
    let good_id = EnvironmentId::new("env-good");
    let orphaned_id = EnvironmentId::new("env-orphaned");
    create_ready_docker_environment(&daemon, lacking_id.as_str(), "test-interior", BTreeSet::from(["missing-adapter".to_string()])).await;
    create_ready_docker_environment(&daemon, good_id.as_str(), "test-interior", BTreeSet::new()).await;
    engine_environments(&daemon).put_ready(
        orphaned_id.as_str(),
        &docker_environment_spec("deleted-host", BTreeSet::new()),
        None,
        "orphaned-container",
        flotilla_resources::environment_records::LaunchFacts {
            image_ref: Some("contained-image".to_string()),
            local_image_id: Some("sha256:contained".to_string()),
            ..Default::default()
        },
    );
    let handle = |id: EnvironmentId| {
        Arc::new(TestInteriorEnvironment {
            id,
            image: ImageId::new("contained-image"),
            runner: Arc::new(DiscoveryMockRunner::builder().build()),
            env_vars: HashMap::new(),
            destroyed: Arc::new(AtomicBool::new(false)),
        }) as EnvironmentHandle
    };
    engine_environments(&daemon);
    let state = Arc::new(ControllerRuntimeState::new(
        Arc::clone(&daemon),
        config,
        adoption_registry(vec![handle(lacking_id.clone()), handle(good_id.clone())]),
        None,
        daemon.local_host_id().expect("local host identity").to_string(),
        "host-direct-test".to_string(),
    ));

    // The pass reports only that their agents are not ready yet.
    let reported = reconcile_provisioned_environments(&state, NAMESPACE).await.expect_err("their agents wait");
    assert!(!reported.contains("adoption incomplete"), "{reported}");

    assert_eq!(observed_backings(&state), [], "no environment is reported ended");
    assert!(daemon.environment_registry_for_environment(&lacking_id).is_some());
    assert!(daemon.environment_registry_for_environment(&good_id).is_some());
    assert!(daemon.environment_registry_for_environment(&orphaned_id).is_none());
}

/// A vessel's commands, of which the one that finds `codex` never ends while `hangs`. Stands in for the container's
/// process boundary.
struct HangingCodex {
    inner: DiscoveryMockRunner,
    hangs: AtomicBool,
}

#[async_trait]
impl CommandRunner for HangingCodex {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        self.run_output(cmd, args, cwd, label).await?.into_result(cmd)
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        if args.last() == Some(&"codex") && self.hangs.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        self.inner.run_output(cmd, args, cwd, label).await
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        self.inner.exists(cmd, args).await
    }
}

// A tool that gave no answer as its running vessel was taken up is unknown, and keeps the crew's
// sessions from nothing. Each pass asks for it again, and once it answers the crew has it, beside
// what it had, with no restart.
#[tokio::test(start_paused = true)]
async fn a_tool_that_had_not_answered_is_added_by_the_pass_after_it_does() {
    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"late-tool-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let pool = Arc::new(flotilla_discovery_testkit::FakeTerminalPool::always_running());
    let mut discovery = fake_discovery_with_provider_set(FakeDiscoveryProviders::new().with_terminal_pool(pool));
    discovery.host_detectors = Arc::new(flotilla_discovery::detectors::default_host_detectors());
    let daemon = InProcessDaemon::new(Vec::new(), Arc::clone(&config), discovery, HostName::new("udder")).await;
    let env_id = EnvironmentId::new("env-late-tool");
    create_ready_docker_environment(&daemon, env_id.as_str(), "test-interior", BTreeSet::new()).await;
    let codex = Arc::new(HangingCodex {
        inner: DiscoveryMockRunner::builder()
            .on_run("sh", &["-c", "command -v \"$1\"", "flotilla-binary-discovery", "codex"], Ok("/tools/codex".into()))
            .build(),
        hangs: AtomicBool::new(true),
    });
    let handle = Arc::new(TestInteriorEnvironment {
        id: env_id.clone(),
        image: ImageId::new("contained-image"),
        runner: Arc::clone(&codex) as Arc<dyn CommandRunner>,
        env_vars: HashMap::new(),
        destroyed: Arc::new(AtomicBool::new(false)),
    }) as EnvironmentHandle;
    let state = Arc::new(ControllerRuntimeState::new(
        Arc::clone(&daemon),
        config,
        adoption_registry(vec![handle]),
        None,
        daemon.local_host_id().expect("local host identity").to_string(),
        "host-direct-test".to_string(),
    ));
    let held = || {
        let registry = daemon.environment_registry_for_environment(&env_id).expect("taken up");
        let known = daemon.environment_manager().provisioned_environment(&env_id).expect("taken up");
        (registry.terminal_pools.len(), registry.agent_adapters.ids().count(), known.env_bag.is_unanswered("codex"))
    };

    // Each pass reports only that the vessel's agent is not ready.
    for _ in 0..2 {
        let _ = reconcile_provisioned_environments(&state, NAMESPACE).await;
        assert_eq!(held(), (1, 0, true), "its sessions, and Codex not known yet");
    }
    codex.hangs.store(false, Ordering::SeqCst);
    let _ = reconcile_provisioned_environments(&state, NAMESPACE).await;
    assert_eq!(held(), (1, 1, false), "Codex beside its sessions");
}

// An environment its provider tells of, as one whose agent its supervision restored, is looked at on
// the signal.
#[tokio::test(start_paused = true)]
async fn a_restored_agent_reconciles_its_environment_on_the_signal() {
    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"agent-readiness-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let daemon = InProcessDaemon::new(
        Vec::new(),
        Arc::clone(&config),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
        flotilla_protocol::HostName::new("udder"),
    )
    .await;
    let env_id = EnvironmentId::new("env-restored");
    create_ready_docker_environment(&daemon, env_id.as_str(), "test-interior", BTreeSet::new()).await;
    let handle = Arc::new(TestInteriorEnvironment {
        id: env_id.clone(),
        image: ImageId::new("contained-image"),
        runner: Arc::new(DiscoveryMockRunner::builder().build()),
        env_vars: HashMap::new(),
        destroyed: Arc::new(AtomicBool::new(false)),
    }) as EnvironmentHandle;
    let (changes, _) = tokio::sync::broadcast::channel(4);
    let state = Arc::new(ControllerRuntimeState::new(
        Arc::clone(&daemon),
        config,
        supervising_registry(vec![handle], changes.clone()),
        None,
        daemon.local_host_id().expect("local host identity").to_string(),
        "host-direct-test".to_string(),
    ));
    let mut registered = state.environment_registered.subscribe();
    let task = super::super::tasks::spawn_provisioned_environment_reconciliation_task(Arc::clone(&state), NAMESPACE.into());
    tokio::task::yield_now().await;
    changes.send(Some(env_id.clone())).expect("the task listens");
    let started = tokio::time::Instant::now();
    registered.changed().await.expect("registered");
    assert!(started.elapsed() < Duration::from_secs(1), "the environment waited for a retry");
    assert!(daemon.environment_registry_for_environment(&env_id).is_some());
    task.abort();
}

/// A launch of `harness` in `shape` aboard a vessel in `environment`.
pub(super) fn feeder_record(environment: &str, harness: &str, shape: &str) -> flotilla_resources::feeder_records::FeederRecord {
    flotilla_resources::feeder_records::FeederRecord {
        name: format!("feeder-vessel-{harness}#1"),
        home: "local".into(),
        environment: environment.into(),
        environment_home: "local".into(),
        vessel: "vessel".into(),
        cwd: "/workspace".into(),
        agent_session: None,
        harness: harness.into(),
        model: None,
        shape: shape.into(),
        brief: flotilla_resources::TerminalBrief {
            path: "AGENTS.md".into(),
            content: "the brief".into(),
            artifact_digest: None,
            copies: Vec::new(),
        },
        requested_at: flotilla_resources::clock::now(),
        since: flotilla_resources::clock::now(),
        reading: flotilla_protocol::LifecycleReading::InProgress,
        waiting: None,
        agent: None,
    }
}

// A feeder of any harness launched aboard a vessel this daemon has yet to take up waits, which is no
// launch that failed, and is tried again as the vessel is taken up.
#[tokio::test(start_paused = true)]
async fn a_feeder_of_any_harness_waits_for_its_vessel_to_be_taken_up() {
    use flotilla_provisioning::engine::{
        feeder_actuator::FeederProvider as _,
        terminal_actuator::{AfterFailure, LaunchFailure},
    };
    let temp = TempDir::new().expect("tempdir");
    let config = Arc::new(ConfigStore::with_base(temp.path()));
    let daemon = in_memory_daemon(Vec::new(), Arc::clone(&config)).await;
    let registry = Arc::new(ProviderRegistry::new());
    let state = Arc::new(ControllerRuntimeState::new(daemon, config, registry, None, "local".into(), "host-direct-test".into()));
    let servers = Arc::new(FearnoughtServers::new(Arc::clone(&state), Arc::new(DiscoveryMockRunner::builder().build())));
    let (rechecks, mut rechecked) = tokio::sync::mpsc::channel(4);
    let retry = tokio::spawn(servers.retry_on_take_up(rechecks));
    let env_id = EnvironmentId::new("env-late");
    let mut waiting = Vec::new();
    for (harness, shape) in [("claude-code", "sdk"), ("codex", "app-server")] {
        let feeder = feeder_record(env_id.as_str(), harness, shape);
        let refused = servers.launch(&feeder).await.expect_err("its vessel is not taken up");
        assert!(matches!(refused, LaunchFailure { next: AfterFailure::Wait, .. }), "{harness}: {refused:?}");
        waiting.push(feeder.name);
    }
    tokio::task::yield_now().await;
    let handle = Arc::new(TestInteriorEnvironment {
        id: env_id.clone(),
        image: ImageId::new("contained-image"),
        runner: Arc::new(DiscoveryMockRunner::builder().build()),
        env_vars: HashMap::new(),
        destroyed: Arc::new(AtomicBool::new(false)),
    }) as EnvironmentHandle;
    state.register_provisioned_environment("backing".into(), handle).await;
    for launch in waiting {
        assert_eq!(rechecked.recv().await, Some(launch));
    }
    retry.abort();
}

// #3765 S1/S6: cloud Unknown must not abort a sibling's loss detection.
// #4353: an ending its provider states no cause for is a loss that says so, except that a vessel
// recorded suspended, even during the look, is kept.
// The in-memory provider represents the remote API boundary; durable status
// transitions run through the real runtime and the engine's records.
#[tokio::test(start_paused = true)]
async fn cloud_unknown_does_not_abort_gone_sibling() {
    use flotilla_environment::environment::{GoneCause, ObservationState, ProviderObservation, UnknownReason};
    const SUSPENDED_DURING_THE_LOOK: &str = "h-suspended-during-the-look";
    /// What happens while the handle is observed.
    type Look = Box<dyn Fn() + Send + Sync>;
    struct CloudHandle {
        id: EnvironmentId,
        state: ObservationState,
        suspends: bool,
        look: Look,
    }
    let suspended = || flotilla_resources::VesselPower {
        state: flotilla_resources::VesselPowerState::Suspended,
        since: flotilla_resources::clock::now(),
    };
    struct UnusedPower;
    #[async_trait]
    impl flotilla_environment::environment::power::VesselPower for UnusedPower {
        async fn activity(&self) -> Result<flotilla_environment::environment::power::Activity, String> {
            panic!("a look at a vessel asks for no activity")
        }
        async fn suspend(&self) -> Result<(), String> {
            panic!("a look at a vessel suspends nothing")
        }
        async fn resume(&self) -> Result<(), String> {
            panic!("a look at a vessel resumes nothing")
        }
    }
    #[async_trait]
    impl ProvisionedEnvironment for CloudHandle {
        flotilla_discovery_testkit::injected_environment_handle!();
        fn id(&self) -> &EnvironmentId {
            &self.id
        }
        fn image(&self) -> &ImageId {
            static IMAGE: std::sync::LazyLock<ImageId> = std::sync::LazyLock::new(|| ImageId::new("cloud"));
            &IMAGE
        }
        async fn detect_readiness(&self) -> flotilla_environment::environment::ProviderReadiness {
            flotilla_environment::environment::ProviderReadiness::Ready
        }
        fn health_message(&self) -> Option<String> {
            Some("degraded: injected failure".into())
        }
        async fn observe(&self) -> ProviderObservation {
            (self.look)();
            ProviderObservation::new(self.state.clone())
        }
        fn power(&self) -> Option<Arc<dyn flotilla_environment::environment::power::VesselPower>> {
            self.suspends.then(|| Arc::new(UnusedPower) as _)
        }
        async fn env_vars(&self) -> Result<HashMap<String, String>, VesselError> {
            Ok(Default::default())
        }
        fn runner(&self) -> Arc<dyn CommandRunner> {
            Arc::new(DiscoveryMockRunner::builder().build())
        }
        async fn destroy(&self) -> Result<(), String> {
            panic!("liveness must never destroy backing")
        }
    }
    let temp = TempDir::new().unwrap();
    fs::create_dir_all(temp.path().join("config")).unwrap();
    fs::write(temp.path().join("config/daemon.toml"), r#"machine_id = "cloud-liveness-test""#).unwrap();
    let config = Arc::new(ConfigStore::with_base(temp.path().join("config")));
    let daemon = InProcessDaemon::new(
        Vec::new(),
        config.clone(),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
        HostName::new("controller"),
    )
    .await;
    let address: flotilla_address::Address = "account:cloud/provider:cloud".parse().unwrap();
    let handles: Vec<EnvironmentHandle> = [
        ("a-unknown", ObservationState::Unknown { reason: UnknownReason::GuestUnresponsive }, false),
        ("b-gone", ObservationState::Gone { cause: Some(GoneCause::LifetimeCapReached) }, false),
        ("c-stale", ObservationState::Running, false),
        ("d-gone-unexplained", ObservationState::Gone { cause: None }, true),
        ("e-stopped-unexplained", ObservationState::Stopped { cause: None }, false),
        ("f-suspended", ObservationState::Stopped { cause: None }, true),
        ("g-halted-unexplained", ObservationState::Stopped { cause: None }, true),
        (SUSPENDED_DURING_THE_LOOK, ObservationState::Stopped { cause: None }, true),
    ]
    .map(|(name, state, suspends)| {
        let environments = (name == SUSPENDED_DURING_THE_LOOK).then(|| engine_environments(&daemon));
        let look: Look = Box::new(move || {
            if let Some(environments) = &environments {
                environments.environments.record_power(name, &suspended()).unwrap();
            }
        });
        Arc::new(CloudHandle { id: EnvironmentId::new(name), state, suspends, look }) as EnvironmentHandle
    })
    .into();
    engine_environments(&daemon);
    let mut state = ControllerRuntimeState::new(
        daemon.clone(),
        config,
        Arc::new(ProviderRegistry::new()),
        None,
        daemon.local_host_id().unwrap().to_string(),
        "direct".into(),
    );
    state.environment_providers.insert(address.clone(), Arc::new(AdoptionEnvironmentProvider { handles: handles.clone() })).unwrap();
    let state = Arc::new(state);
    let environments = engine_environments(&daemon);
    for handle in &handles {
        let spec: flotilla_resources::EnvironmentSpec = serde_json::from_value(serde_json::json!({
            "provider_address": address.to_string(), "cloud_sandbox": {
                "image": "cloud", "size": {"cpus":1,"memory_bytes":1024,"disk_bytes":1024}, "env": {} }
        }))
        .unwrap();
        environments.put_ready(handle.id().as_str(), &spec, None, handle.backing_id(), Default::default());
        state
            .provisioned_environments
            .lock()
            .await
            .insert(handle.id().to_string(), ActiveProvisionedEnvironment { handle: handle.clone() });
    }
    environments.environments.record_power("f-suspended", &suspended()).unwrap();
    let error = reconcile_provisioned_environments(&state, NAMESPACE).await.unwrap_err();
    assert!(error.contains("unknown"), "{error}");
    // Only the ended sandboxes are reported absent to the Environment controller: the unknown ones
    // wait for a retry, and the degraded one is logged, never recorded.
    let lost = |name: &str, reason: &str| BackingEvent { name: name.into(), observed: Backing::Absent { reason: Some(reason.into()) } };
    let mut observed = observed_backings(&state);
    observed.sort_by(|one, other| one.name.cmp(&other.name));
    assert_eq!(
        observed,
        [
            lost("b-gone", "environment b-gone is gone: LifetimeCapReached"),
            lost("d-gone-unexplained", "environment d-gone-unexplained is gone: cause unknown, its provider stated none"),
            lost("e-stopped-unexplained", "environment e-stopped-unexplained stopped: cause unknown, its provider stated none"),
            lost("g-halted-unexplained", "environment g-halted-unexplained stopped: cause unknown, its provider stated none"),
        ]
    );
    for name in ["a-unknown", "c-stale", "f-suspended", SUSPENDED_DURING_THE_LOOK] {
        assert!(environments.environments.find(name).unwrap().unwrap().reading.is_ready(), "{name} stays ready");
    }
}

// Behaviour (C): at startup, before the Environment controller runs, adoption finds every
// backing its vendor no longer holds lost at once, however many there are; none waits out
// the adoption timeout.
#[tokio::test(start_paused = true)]
async fn startup_adoption_reports_every_absent_backing_lost_at_once() {
    use crate::runtime::environments::ENVIRONMENT_ADOPTION_TIMEOUT;
    let temp = TempDir::new().unwrap();
    fs::create_dir_all(temp.path().join("config")).unwrap();
    fs::write(temp.path().join("config/daemon.toml"), r#"machine_id = "absent-backings-test""#).unwrap();
    let config = Arc::new(ConfigStore::with_base(temp.path().join("config")));
    let daemon = InProcessDaemon::new(
        Vec::new(),
        config.clone(),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
        HostName::new("controller"),
    )
    .await;
    let address: flotilla_address::Address = "account:cloud/provider:cloud".parse().unwrap();
    engine_environments(&daemon);
    let mut state = ControllerRuntimeState::new(
        daemon.clone(),
        config,
        Arc::new(ProviderRegistry::new()),
        None,
        daemon.local_host_id().unwrap().to_string(),
        "direct".into(),
    );
    // The vendor holds none of them.
    state.environment_providers.insert(address.clone(), Arc::new(AdoptionEnvironmentProvider { handles: Vec::new() })).unwrap();
    let state = Arc::new(state);
    let environments = engine_environments(&daemon);
    let spec: flotilla_resources::EnvironmentSpec = serde_json::from_value(serde_json::json!({
        "provider_address": address.to_string(), "cloud_sandbox": {
            "image": "cloud", "size": {"cpus":1,"memory_bytes":1024,"disk_bytes":1024}, "env": {} }
    }))
    .unwrap();
    let names = (0..200).map(|index| format!("env-{index:03}")).collect::<Vec<_>>();
    for name in &names {
        environments.put_ready(name, &spec, None, &format!("backing-{name}"), Default::default());
    }
    tokio::time::timeout(ENVIRONMENT_ADOPTION_TIMEOUT / 4, reconcile_provisioned_environments(&state, NAMESPACE))
        .await
        .expect("adoption judges absent backings without waiting")
        .expect("absent backings are an observation, not an error");
    let mut lost = observed_backings(&state)
        .into_iter()
        .filter(|event| matches!(event.observed, Backing::Absent { .. }))
        .map(|event| event.name)
        .collect::<Vec<_>>();
    lost.sort();
    assert_eq!(lost, names, "every absent backing is reported lost");
}

// #3780: bound active cloud work, admit queued siblings in order as slots free,
// and cancel timed-out jobs without letting Unknown/slow jobs abort siblings.
// The jobs stand in for provider/SSH IO; the actual production scheduler runs.
#[tokio::test(start_paused = true)]
async fn cloud_scheduler_bounds_refills_and_cancels_without_starving_siblings() {
    use crate::runtime::environments::{start_cloud_reconciliations, CLOUD_RECONCILIATION_LIMIT, ENVIRONMENT_ADOPTION_TIMEOUT};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    };
    struct Active {
        count: Arc<AtomicUsize>,
        cancelled: Arc<AtomicUsize>,
        completed: bool,
    }
    impl Drop for Active {
        fn drop(&mut self) {
            self.count.fetch_sub(1, Ordering::SeqCst);
            if !self.completed {
                self.cancelled.fetch_add(1, Ordering::SeqCst);
            }
        }
    }
    let count = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let cancelled = Arc::new(AtomicUsize::new(0));
    let (started, mut starts) = tokio::sync::mpsc::unbounded_channel();
    async fn next_start(starts: &mut tokio::sync::mpsc::UnboundedReceiver<usize>) -> usize {
        tokio::time::timeout(Duration::from_secs(1), starts.recv()).await.unwrap().unwrap()
    }
    let healthy_and_gone = Arc::new(Mutex::new(Vec::new()));
    let release_unknown = Arc::new(tokio::sync::Notify::new());
    let jobs = (0..CLOUD_RECONCILIATION_LIMIT + 3)
        .map(|id| {
            let (count, peak, cancelled, started, healthy_and_gone, release_unknown) =
                (count.clone(), peak.clone(), cancelled.clone(), started.clone(), healthy_and_gone.clone(), release_unknown.clone());
            (id.to_string(), async move {
                let mut guard = Active { count: count.clone(), cancelled, completed: false };
                peak.fetch_max(count.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                started.send(id).unwrap();
                if id == CLOUD_RECONCILIATION_LIMIT - 1 {
                    release_unknown.notified().await;
                    guard.completed = true;
                    Err("Unknown: provider unresponsive".into())
                } else if id == CLOUD_RECONCILIATION_LIMIT || id == CLOUD_RECONCILIATION_LIMIT + 1 {
                    healthy_and_gone.lock().unwrap().push(id);
                    guard.completed = true;
                    Ok(())
                } else {
                    std::future::pending().await
                }
            })
        })
        .collect();
    drop(started);
    let mut batch = start_cloud_reconciliations(jobs, |_, _| {});
    for id in 0..CLOUD_RECONCILIATION_LIMIT {
        assert_eq!(next_start(&mut starts).await, id);
    }
    // Let runnable jobs settle before asserting that queued work stays queued.
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(starts.try_recv().is_err());
    assert_eq!(count.load(Ordering::SeqCst), CLOUD_RECONCILIATION_LIMIT);
    // One Unknown completion must refill repeatedly: healthy and Gone jobs
    // queued behind blocked peers finish before any timeout or peer release.
    release_unknown.notify_one();
    for id in CLOUD_RECONCILIATION_LIMIT..CLOUD_RECONCILIATION_LIMIT + 3 {
        assert_eq!(next_start(&mut starts).await, id);
    }
    let last_admitted = tokio::time::Instant::now();
    assert_eq!(*healthy_and_gone.lock().unwrap(), vec![CLOUD_RECONCILIATION_LIMIT, CLOUD_RECONCILIATION_LIMIT + 1]);
    assert_eq!(peak.load(Ordering::SeqCst), CLOUD_RECONCILIATION_LIMIT);
    assert_eq!(cancelled.load(Ordering::SeqCst), 0);
    tokio::time::advance(ENVIRONMENT_ADOPTION_TIMEOUT).await;
    let errors = batch.join_next().await.unwrap().unwrap().unwrap_err();
    assert!(errors.contains("Unknown: provider unresponsive"));
    assert_eq!(errors.matches("timed out").count(), CLOUD_RECONCILIATION_LIMIT);
    assert_eq!(cancelled.load(Ordering::SeqCst), CLOUD_RECONCILIATION_LIMIT);
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert_eq!(last_admitted.elapsed(), ENVIRONMENT_ADOPTION_TIMEOUT);
    assert!(batch.join_next().await.is_none());
}

// A restarted flotillad readopts a running Docker vessel and serves its agent forward
// again, so the crews already aboard resume delivering hooks over HTTP.
#[tokio::test(start_paused = true)]
async fn docker_readoption_restores_the_daemon_forward() {
    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"daemon-forward-readoption-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let daemon = InProcessDaemon::new(
        Vec::new(),
        Arc::clone(&config),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
        flotilla_protocol::HostName::new("udder"),
    )
    .await;
    let env_id = EnvironmentId::new("env-forwarded");
    create_ready_docker_environment(&daemon, env_id.as_str(), "test-interior", BTreeSet::new()).await;
    let forwards = Arc::default();
    let handle: EnvironmentHandle = Arc::new(CachedInterior {
        inner: TestInteriorEnvironment {
            id: env_id.clone(),
            image: ImageId::new("contained-image"),
            runner: Arc::new(DiscoveryMockRunner::builder().build()),
            env_vars: HashMap::new(),
            destroyed: Arc::new(AtomicBool::new(false)),
        },
        cache: Arc::default(),
        forwards: Arc::clone(&forwards),
        mounts: Vec::new(),
        sent: Arc::default(),
    });
    engine_environments(&daemon);
    let state = Arc::new(
        ControllerRuntimeState::new(
            Arc::clone(&daemon),
            config,
            adoption_registry(vec![handle]),
            None,
            daemon.local_host_id().expect("local host identity").to_string(),
            "host-direct-test".to_string(),
        )
        .with_environment_tools(EnvironmentToolProvisioner::new(Vec::new())),
    );

    reconcile_provisioned_environments(&state, NAMESPACE).await.expect("readopt the running vessel");

    assert!(daemon.environment_registry_for_environment(&env_id).is_some());
    let sockets = state.environment_sockets.as_ref().expect("socket server");
    let host = sockets.prepare_agent_forward(env_id).await.expect("forwarded socket");
    let guest = PathBuf::from(flotilla_environment::environment::CONTAINED_DAEMON_FORWARD_SOCKET);
    let expected = (guest, Some(flotilla_environment::environment::CONTAINED_DAEMON_FORWARD_TCP), host.as_path().to_path_buf());
    assert_eq!(*forwards.lock().expect("forwards"), [expected]);
}

// #5626: a restarted flotillad publishes its release's tools once, where the containers that
// mount them see them, and sends them only to a container made before that mount existed. One
// made by a release with fewer directories is sent nothing either: it cannot write beside them.
#[tokio::test(start_paused = true)]
async fn readoption_sends_tools_only_to_a_container_that_does_not_mount_them() {
    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"mounted-tools-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let daemon = InProcessDaemon::new(
        Vec::new(),
        Arc::clone(&config),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
        flotilla_protocol::HostName::new("udder"),
    )
    .await;
    let published = temp.path().join("environment-tools/fleet");
    let directories = ["tools", "bin", "lib", "share/terminfo"];
    let guest = |directory: &str| Path::new("/opt/flotilla").join(directory);
    let vessels = [("mounts-all", 4), ("mounts-fewer", 3), ("made-before", 0)].map(|(name, mounts)| {
        let mount = |directory: &&str| {
            ProvisionedMount::new(published.join(directory), guest(directory), flotilla_environment::environment::ProvisionedMountMode::Ro)
        };
        Arc::new(CachedInterior {
            inner: TestInteriorEnvironment {
                id: EnvironmentId::new(name),
                image: ImageId::new("contained-image"),
                runner: Arc::new(DiscoveryMockRunner::builder().build()),
                env_vars: HashMap::new(),
                destroyed: Arc::new(AtomicBool::new(false)),
            },
            cache: Arc::default(),
            forwards: Arc::default(),
            mounts: directories[..mounts].iter().map(mount).collect(),
            sent: Arc::default(),
        })
    });
    for vessel in &vessels {
        create_ready_docker_environment(&daemon, vessel.id().as_str(), "test-interior", BTreeSet::new()).await;
    }
    engine_environments(&daemon);
    let state = Arc::new(
        ControllerRuntimeState::new(
            Arc::clone(&daemon),
            config,
            adoption_registry(vessels.iter().map(|vessel| Arc::clone(vessel) as EnvironmentHandle).collect()),
            None,
            daemon.local_host_id().expect("local host identity").to_string(),
            "host-direct-test".to_string(),
        )
        .with_environment_tools(fixed_environment_tools(temp.path())),
    );

    reconcile_provisioned_environments(&state, NAMESPACE).await.expect("readopt the running vessels");

    assert!(fs::read(published.join("bin/flotilla")).is_ok(), "the release's tools are published where vessels mount them");
    let sent = vessels.each_ref().map(|vessel| vessel.sent.lock().expect("sent").clone());
    assert_eq!(sent, [vec![], vec![], directories.map(guest).to_vec()]);
}

// #4163: a cloud backing whose provider gives no descriptor fails its provision
// before the vessel layer, and the backing this provision created is destroyed.
// A cloud sandbox takes its provider's path even beside a Docker input, never
// the Docker path, which would record it Ready as a local backing.
#[tokio::test(start_paused = true)]
async fn cloud_backing_without_a_descriptor_is_discarded() {
    let image = format!("example.test/crew@sha256:{}", "a".repeat(64));
    let docker = flotilla_resources::DockerEnvironmentSpec {
        host_ref: String::new(),
        image: image.clone(),
        image_build_ref: None,
        declared_agent_adapters: Default::default(),
        required_agent_adapters: Default::default(),
        pull_policy: Default::default(),
        mounts: Vec::new(),
        env: Default::default(),
        devices: Vec::new(),
    };
    for docker in [None, Some(docker)] {
        let spec = flotilla_resources::EnvironmentSpec {
            provider_address: Some("account:cloud/provider:cloud".parse().unwrap()),
            cloud_sandbox: Some(flotilla_resources::CloudSandboxEnvironmentSpec {
                devices: Vec::new(),
                probe_needs: Default::default(),
                image: image.clone(),
                image_build_ref: None,
                size: flotilla_resources::CloudSandboxSize { cpus: 1, memory_bytes: 1024, disk_bytes: Some(1024) },
                lifetime_cap_seconds: None,
                mounts: Vec::new(),
                user: None,
                env: Default::default(),
                capture: None,
            }),
            docker,
            ..Default::default()
        };
        undescribed_cloud_backing_is_discarded(spec).await;
    }
}

async fn undescribed_cloud_backing_is_discarded(spec: flotilla_resources::EnvironmentSpec) {
    let temp = TempDir::new().unwrap();
    fs::create_dir_all(temp.path().join("config")).unwrap();
    fs::write(temp.path().join("config/daemon.toml"), r#"machine_id = "cloud-descriptor-test""#).unwrap();
    let config = Arc::new(ConfigStore::with_base(temp.path().join("config")));
    let daemon = InProcessDaemon::new(
        Vec::new(),
        config.clone(),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
        HostName::new("controller"),
    )
    .await;
    let destroyed = Arc::new(AtomicBool::new(false));
    let handle: EnvironmentHandle = Arc::new(TestInteriorEnvironment {
        id: EnvironmentId::new("undescribed"),
        image: ImageId::new(format!("example.test/crew@sha256:{}", "a".repeat(64))),
        runner: Arc::new(DiscoveryMockRunner::builder().build()),
        env_vars: HashMap::new(),
        destroyed: Arc::clone(&destroyed),
    });
    let address = spec.provider_address.clone().unwrap();
    engine_environments(&daemon);
    let mut state = ControllerRuntimeState::new(
        daemon.clone(),
        config,
        Arc::new(ProviderRegistry::new()),
        None,
        daemon.local_host_id().unwrap().to_string(),
        "direct".into(),
    );
    state
        .environment_providers
        .insert(address.clone(), Arc::new(TestInteriorEnvironmentProvider { handle: tokio::sync::Mutex::new(Some(handle)) }))
        .unwrap();
    // A cloud sandbox beside a Docker input is refused at request, so it can never take the
    // Docker path; the cloud sandbox alone takes its provider's.
    if spec.docker.is_some() {
        let refusal = engine_environments(&daemon).environments.request("undescribed", &spec, None).expect_err("two backings");
        assert!(refusal.contains("exactly one of docker, host_direct and cloud_sandbox"), "{refusal}");
        return;
    }
    engine_environments(&daemon).request("undescribed", &spec, None);
    let error =
        DockerControllerRuntime { state: Arc::new(state) }.provision_environment("undescribed", &spec).await.expect_err("no descriptor");
    assert!(
        matches!(&error, flotilla_environment::environment::EnvironmentProvisionError::Failed(message) if message.contains("no provider descriptor")),
        "{error:?}"
    );
    assert!(destroyed.load(Ordering::SeqCst), "the backing this provision created is destroyed");
}

/// A vessel's agent over this host whose writable base does not exist yet, as a cloud vessel's
/// does right after provision, before its vessel layer; it records the environment it is given.
struct FreshVesselAgent {
    files: flotilla_environment::environment::vessel_ops::RunnerVesselAgent,
    base: PathBuf,
    environment: Arc<StdMutex<BTreeMap<String, String>>>,
}

#[async_trait]
impl flotilla_environment::environment::VesselAgent for FreshVesselAgent {
    async fn ready(&self) -> Result<(), VesselError> {
        Ok(())
    }
    async fn forward_socket(&self, guest: &Path) -> Result<PathBuf, VesselError> {
        self.files.forward_socket(guest).await
    }
    async fn push_tools(&self, tools: &[flotilla_environment::environment::EnvironmentTool]) -> Result<(), VesselError> {
        self.files.push_tools(tools).await
    }
    async fn extend_environment(&self, environment: BTreeMap<String, String>) -> Result<(), VesselError> {
        self.environment.lock().expect("environment").extend(environment);
        Ok(())
    }
    fn commands(&self) -> Arc<dyn CommandRunner> {
        self.files.commands()
    }
    async fn writable_base(&self) -> Result<PathBuf, VesselError> {
        Ok(self.base.clone())
    }
    async fn stat(&self, path: &Path) -> Result<Option<flotilla_environment::environment::EntryKind>, VesselError> {
        self.files.stat(path).await
    }
    async fn create_dir(&self, path: &Path, mode: u32) -> Result<(), VesselError> {
        self.files.create_dir(path, mode).await
    }
    async fn read(&self, path: &Path, limit: u64) -> Result<Option<Vec<u8>>, VesselError> {
        self.files.read(path, limit).await
    }
    async fn write(&self, path: &Path, bytes: Vec<u8>, mode: u32) -> Result<(), VesselError> {
        self.files.write(path, bytes, mode).await
    }
    async fn symlink(&self, path: &Path, target: &Path) -> Result<(), VesselError> {
        self.files.symlink(path, target).await
    }
}

/// A cloud backing whose provider captures its egress, with a fresh vessel's agent.
struct CapturableVessel {
    inner: TestInteriorEnvironment,
    agent: Arc<FreshVesselAgent>,
}

#[async_trait]
impl ProvisionedEnvironment for CapturableVessel {
    flotilla_discovery_testkit::injected_environment_handle!(agent);

    fn agent(&self) -> Arc<dyn flotilla_environment::environment::VesselAgent> {
        self.agent.clone()
    }
    async fn capture_egress(&self, _capture: &flotilla_environment::environment::EgressCapture) -> Result<(), VesselError> {
        Ok(())
    }
    fn id(&self) -> &EnvironmentId {
        self.inner.id()
    }
    fn image(&self) -> &ImageId {
        self.inner.image()
    }
    fn container_name(&self) -> Option<&str> {
        self.inner.container_name()
    }
    fn provisioned_mounts(&self) -> Vec<ProvisionedMount> {
        Vec::new()
    }
    async fn observe(&self) -> flotilla_environment::environment::ProviderObservation {
        self.inner.observe().await
    }
    async fn env_vars(&self) -> Result<HashMap<String, String>, VesselError> {
        self.inner.env_vars().await
    }
    fn runner(&self) -> Arc<dyn CommandRunner> {
        self.inner.runner()
    }
    async fn destroy(&self) -> Result<(), String> {
        self.inner.destroy().await
    }
}

// Behaviour: a captured vessel is captured right after provision, before its vessel layer has
// made its writable base; capture makes it, writes the proxy's CA there and joins it to the
// vessel's own roots, and points the vessel's tools at both.
#[tokio::test(start_paused = true)]
async fn a_vessel_captured_before_its_writable_base_exists_trusts_the_proxy() {
    let temp = TempDir::new().unwrap();
    fs::create_dir_all(temp.path().join("config")).unwrap();
    fs::write(temp.path().join("config/daemon.toml"), r#"machine_id = "capture-test""#).unwrap();
    let config = Arc::new(ConfigStore::with_base(temp.path().join("config")));
    let daemon = InProcessDaemon::new(
        Vec::new(),
        config.clone(),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
        HostName::new("controller"),
    )
    .await;
    let base = temp.path().join("vessel").join("flotilla-config");
    let environment = Arc::new(StdMutex::new(BTreeMap::new()));
    let runner: Arc<dyn CommandRunner> = Arc::new(ProcessCommandRunner);
    let handle: EnvironmentHandle = Arc::new(CapturableVessel {
        inner: TestInteriorEnvironment {
            id: EnvironmentId::new("captured"),
            image: ImageId::new(format!("example.test/crew@sha256:{}", "a".repeat(64))),
            runner: runner.clone(),
            env_vars: HashMap::new(),
            destroyed: Arc::new(AtomicBool::new(false)),
        },
        agent: Arc::new(FreshVesselAgent {
            files: flotilla_environment::environment::vessel_ops::RunnerVesselAgent(runner),
            base: base.clone(),
            environment: environment.clone(),
        }),
    });
    let (purser, fixed) = Purser::fixed("controller");
    let (_running, endpoints) = start_purser(temp.path(), "purser").await;
    fixed.lock().expect("fixed endpoints").insert("fleet".into(), endpoints);
    let spec = flotilla_resources::EnvironmentSpec {
        provider_address: Some("account:cloud/provider:cloud".parse().unwrap()),
        cloud_sandbox: Some(flotilla_resources::CloudSandboxEnvironmentSpec {
            devices: Vec::new(),
            probe_needs: Default::default(),
            image: format!("example.test/crew@sha256:{}", "a".repeat(64)),
            image_build_ref: None,
            size: flotilla_resources::CloudSandboxSize { cpus: 1, memory_bytes: 1024, disk_bytes: Some(1024) },
            lifetime_cap_seconds: None,
            mounts: Vec::new(),
            user: None,
            env: Default::default(),
            capture: Some("fleet".into()),
        }),
        ..Default::default()
    };
    engine_environments(&daemon);
    let mut state = ControllerRuntimeState::new(
        daemon.clone(),
        config,
        Arc::new(ProviderRegistry::new()),
        None,
        daemon.local_host_id().unwrap().to_string(),
        "direct".into(),
    )
    .with_purser(purser);
    state
        .environment_providers
        .insert(
            spec.provider_address.clone().unwrap(),
            Arc::new(TestInteriorEnvironmentProvider { handle: tokio::sync::Mutex::new(Some(handle)) }),
        )
        .unwrap();
    engine_environments(&daemon).request("captured", &spec, None);
    assert!(!base.exists());

    // This backing gives no descriptor, so its provision fails only after capture.
    let error =
        DockerControllerRuntime { state: Arc::new(state) }.provision_environment("captured", &spec).await.expect_err("no descriptor");

    assert!(format!("{error:?}").contains("no provider descriptor"), "capture failed first: {error:?}");
    let directory = base.join("purser");
    let ca = fs::read_to_string(directory.join("ca.pem")).expect("the proxy's CA");
    let bundle = fs::read_to_string(directory.join("trust.pem")).expect("the trust bundle");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(fs::metadata(&directory).unwrap().permissions().mode() & 0o777, 0o700);
    assert!(ca.contains("BEGIN CERTIFICATE"), "{ca}");
    assert!(bundle.ends_with(&ca), "the bundle ends with the proxy's CA");
    let environment = environment.lock().expect("environment").clone();
    assert_eq!(environment.get("SSL_CERT_FILE").map(PathBuf::from), Some(directory.join("trust.pem")));
    assert_eq!(environment.get("NODE_EXTRA_CA_CERTS").map(PathBuf::from), Some(directory.join("ca.pem")));
}

// Behaviour (#5638): what waited for a silent agent is told once as it answers again. An agent that
// kept answering is no news: its vessel's unmade checkouts are not tried again at every look.
#[tokio::test]
async fn an_agent_returns_only_after_it_was_silent() {
    let temp = tempfile::tempdir().expect("tempdir");
    let config = Arc::new(ConfigStore::with_base(temp.path()));
    let discovery = fake_discovery_with_provider_set(FakeDiscoveryProviders::new());
    let daemon = InProcessDaemon::new(Vec::new(), Arc::clone(&config), discovery, HostName::new("dinghy")).await;
    let registry = Arc::new(ProviderRegistry::new());
    let state = ControllerRuntimeState::new(daemon, config, registry, None, "host-test".into(), "host-direct-host-test".into());
    let mut returned = state.agents_returned.subscribe();
    let vessel = EnvironmentId::new("env-coder");
    state.agent_answers(&vessel);
    state.agent_answers(&vessel);
    assert!(returned.try_recv().is_err(), "it was never silent");
    state.agent_silent(&vessel, "no hello");
    state.agent_answers(&vessel);
    state.agent_answers(&vessel);
    assert_eq!(returned.try_recv().ok(), Some(vessel));
    assert!(returned.try_recv().is_err(), "told once");
}
