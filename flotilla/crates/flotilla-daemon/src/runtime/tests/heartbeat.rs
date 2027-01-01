use super::*;
use crate::runtime::discovery::Probed;
use crate::runtime::health::{HeartbeatPublish, HostStatusPublish};
use crate::runtime::local_host::LocalHost;
use crate::runtime::tasks::{probe_on_changes, probed_records, LateLook, LocalFulfilmentProbe};
use crate::testkits::engine::{admit_convoy, engine};
use flotilla_admission::support::ensure_prepared_placement_snapshot;
use flotilla_provisioning_testkit::EngineReads;
use flotilla_resources::FulfilmentGrant;

#[tokio::test(start_paused = true)]
async fn heartbeat_publishes_ambient_claude_expiry_metadata_without_material() {
    let temp = TempDir::new().expect("tempdir");
    let home = temp.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).expect("create claude dir");
    std::fs::write(
            home.join(".claude/.credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-material","refreshToken":"sk-ant-ort01-material","expiresAt":1753000000000,"refreshTokenExpiresAt":1753900000000}}"#,
        )
        .expect("write ambient credentials");
    let config_base = temp.path().join("config");
    std::fs::create_dir_all(&config_base).expect("config directory");
    std::fs::write(config_base.join("daemon.toml"), "machine_id = \"ambient-claude-expiry-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let daemon = in_memory_daemon(Vec::new(), Arc::clone(&config)).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let credential_store = CredentialStore::new(
        crate::kind_reads::credential_reads(&daemon.resource_reads()),
        NAMESPACE,
        Arc::new(TestEnvVars::new([("HOME", home.display().to_string())])),
        EnvironmentBag::new(),
        Arc::new(ProcessCommandRunner),
        config.state_dir().as_path().to_path_buf(),
    );

    apply_host_heartbeat_with_credentials(
        &daemon,
        NAMESPACE,
        &manual_profile(&host_id, false),
        Some(&credential_store),
        &test_health_identity(),
        &RuntimeHealth::default(),
    )
    .await
    .expect("publish heartbeat");

    let host = daemon.resource_reads().keyed::<Host>().get(NAMESPACE, &host_id).await.expect("host resource");
    let status = host.status.expect("host status");
    let expiry = status.credential_expiry().expect("decode credential expiry capability");
    let ambient = expiry.get(flotilla_resources::AMBIENT_CLAUDE_CREDENTIAL_SCOPE).expect("ambient claude entry");
    assert_eq!(ambient.expires_at, chrono::DateTime::from_timestamp_millis(1_753_000_000_000));
    assert_eq!(ambient.refresh_expires_at, chrono::DateTime::from_timestamp_millis(1_753_900_000_000));
    let encoded = serde_json::to_string(&status).expect("serialize host status");
    assert!(!encoded.contains("sk-ant"), "credential material leaked into host status: {encoded}");
}

// The engine Host keeps only the architecture of a description, so once a heartbeat has stored it
// the stored inventory is empty. A daemon answers for its own host from its live inventory (#4563).
#[tokio::test(start_paused = true)]
async fn a_daemon_reports_its_own_inventory_after_its_heartbeat_is_stored() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"own-inventory-test\"\n").expect("daemon config");
    let (daemon, _pool) = crew_daemon(Arc::new(ConfigStore::with_base(temp.path()))).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    apply_host_heartbeat_with_credentials(
        &daemon,
        NAMESPACE,
        &manual_profile(&host_id, false),
        None,
        &test_health_identity(),
        &RuntimeHealth::default(),
    )
    .await
    .expect("publish heartbeat");
    let environment_id = daemon.local_host_summary().await.environment_id;

    let providers = daemon.get_host_providers_internal(&environment_id).await.expect("host providers");
    let names =
        |inventory: &flotilla_protocol::ToolInventory| inventory.binaries.iter().map(|binary| binary.name.clone()).collect::<Vec<_>>();
    assert!(providers.is_local);
    assert!(names(&providers.summary.inventory).contains(&"codex".to_string()), "{:?}", providers.summary.inventory);

    let status = daemon.get_host_status_internal(&environment_id).await.expect("host status");
    let summary = status.summary.expect("local host summary");
    assert!(names(&summary.inventory).contains(&"codex".to_string()), "{:?}", summary.inventory);
}

// A heartbeat describes this host from what the daemon holds: it asks no provider about a vessel.
#[tokio::test(start_paused = true)]
async fn a_heartbeat_asks_no_provider_about_the_running_vessels() {
    use flotilla_environment::environment::dummy::{DummyEnvironmentProvider, DummyVendorChange};
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"heartbeat-vessels-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let vendor = DummyEnvironmentProvider::cloud(Default::default());
    for vessel in ["env-one", "env-two", "env-three"] {
        let (mounts, environment) = (Vec::new(), Default::default());
        vendor.restore(DummyVendorChange::Provisioned { id: vessel.into(), image: "dummy/crew".into(), mounts, environment });
        let id = EnvironmentId::new(vessel);
        let handle = vendor.inspect(&id).await.expect("inspect").expect("a running vessel");
        daemon.register_provisioned_environment(id, handle, EnvironmentBag::new(), None).expect("register the vessel");
    }

    let before = vendor.counts().observed;
    apply_host_heartbeat(&daemon, NAMESPACE, &manual_profile(&host_id, false), &test_health_identity()).await.expect("heartbeat");
    assert_eq!(vendor.counts().observed, before);
}

#[tokio::test(start_paused = true)]
async fn a_running_fulfilment_probe_publishes_the_facts_of_each_kind_as_it_is_made() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"probe-task-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let profile = manual_profile(&host_id, false);
    ensure_host_exists(&*daemon.resource_reads().keyed::<Host>(), NAMESPACE, &host_id, "kiwi", &HostLimits::default())
        .await
        .expect("host registration");
    let make = async |kind_name: &str| {
        let kinds = daemon.resource_reads().keyed::<FulfilmentKind>();
        kinds.create(NAMESPACE, &empty_meta(kind_name), host_direct_kind_spec(&host_id, "linux")).await.expect("fulfilment kind");
    };
    make("host-direct-probe-task").await;
    let runtime_health = RuntimeHealth::default();
    apply_host_heartbeat_with_credentials(&daemon, NAMESPACE, &profile, None, &test_health_identity(), &runtime_health)
        .await
        .expect("first heartbeat");
    let hosts = daemon.resource_reads().listed::<Host>();
    assert!(hosts.get(NAMESPACE, &host_id).await.expect("host").status.expect("status").fulfilment_facts.is_empty());

    let task = spawn_local_fulfilment_probe_task(
        Arc::clone(&daemon),
        NAMESPACE.to_string(),
        LocalHost::fixed(detection_registry(daemon.discovery_runtime().runner.clone()), profile),
        None,
        temp.path().join("probe-cwd"),
        runtime_health.host_observations.clone(),
    );
    let known = async |kind_name: &'static str| {
        wait_until_with_timeout(Duration::from_secs(1), || {
            let hosts = hosts.clone();
            let host_id = host_id.clone();
            async move {
                hosts
                    .get(NAMESPACE, &host_id)
                    .await
                    .ok()
                    .and_then(|host| host.status)
                    .is_some_and(|status| status.fulfilment_facts.contains_key(kind_name))
            }
        })
        .await;
    };
    known("host-direct-probe-task").await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    make("host-direct-made-later").await;
    known("host-direct-made-later").await;
    task.abort();
    let _ = task.await;
    assert!(temp.path().join("probe-cwd").is_dir(), "image probes run in the probe directory, which the task creates");
}

#[tokio::test(start_paused = true)]
async fn heartbeat_does_not_wait_for_fulfilment_probe_and_publishes_later_facts() {
    struct GatedProbeRunner {
        entered: Arc<Notify>,
        release: Arc<Notify>,
    }

    #[async_trait]
    impl CommandRunner for GatedProbeRunner {
        async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
            false
        }
        async fn run(&self, _cmd: &str, _args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
            Err("unused".to_string())
        }

        async fn run_output(&self, cmd: &str, args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<CommandOutput, String> {
            if cmd == "rm" {
                Ok(CommandOutput { stdout: String::new(), stderr: String::new(), exit_code: Some(0) })
            } else if cmd == "env" && args.last() == Some(&"--version") && args.get(args.len() - 2) == Some(&"rustc") {
                self.entered.notify_one();
                self.release.notified().await;
                Ok(CommandOutput { stdout: "rustc 1.94.1".to_string(), stderr: String::new(), exit_code: Some(0) })
            } else {
                Err("tool unavailable".to_string())
            }
        }
    }

    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"async-facts-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let profile = manual_profile(&host_id, false);
    ensure_host_exists(&*daemon.resource_reads().keyed::<Host>(), NAMESPACE, &host_id, "kiwi", &HostLimits::default())
        .await
        .expect("host registration");
    daemon
        .resource_reads()
        .keyed::<FulfilmentKind>()
        .create(
            NAMESPACE,
            &empty_meta("host-direct-async-facts-test"),
            FulfilmentKindSpec::builder()
                .host_ref(host_id.clone())
                .pool("fake-terminals".to_string())
                .realisation(FulfilmentRealisation::HostDirect)
                .build(),
        )
        .await
        .expect("fulfilment kind");
    let health = test_health_identity();
    let runtime_health = RuntimeHealth::default();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let surface = daemon.resource_reads();
    let probe_host = host_id.clone();
    let probe_pools = profile.available_pools.clone();
    let probe_runner = Arc::new(GatedProbeRunner { entered: Arc::clone(&entered), release: Arc::clone(&release) });
    let cache_runner = probe_runner.clone();
    let probe = tokio::spawn(async move {
        observe_fulfilment_facts(
            &FulfilmentReads::of(&surface),
            NAMESPACE,
            &probe_host,
            &probe_pools,
            &BTreeMap::new(),
            FulfilmentProbeContext {
                providers: &detection_registry(probe_runner.clone()),
                images: None,
                capability_images: None,
                runner: probe_runner.as_ref(),
                env: &TestEnvVars::new([("FLOTILLA_PROBE_MODELS", "")]),
                scratch: Path::new("/tmp/flotilla-probe-test"),
                observation: &Default::default(),
                harnesses: &flotilla_agent::adapter::built_in_harnesses(&TestEnvVars::default()).collect::<Vec<_>>(),
                pinned_harnesses: &Default::default(),
                capabilities: &Default::default(),
                listings: &mut ProbeListings::default(),
            },
            &mut ModelProbeState::default(),
        )
        .await
        .expect("probe facts")
    });
    entered.notified().await;
    tokio::time::timeout(
        Duration::from_secs(2),
        apply_host_heartbeat_with_credentials(&daemon, NAMESPACE, &profile, None, &health, &runtime_health),
    )
    .await
    .expect("heartbeat must not wait for probe")
    .expect("publish heartbeat");
    let hosts = daemon.resource_reads().listed::<Host>();
    let status = hosts.get(NAMESPACE, &host_id).await.expect("host").status.expect("status");
    assert!(status.ready);
    assert_eq!(status.daemon_generation, health.generation);
    assert!(status.fulfilment_facts.is_empty());

    release.notify_one();
    let observed_facts = probe.await.expect("probe task");
    flotilla_store::apply_status_patch(
        &*hosts,
        NAMESPACE,
        &host_id,
        &HostStatusPatch::FulfilmentFacts { facts: observed_facts, model_probes: ModelProbeState::default() },
    )
    .await
    .expect("publish independently observed facts");
    apply_host_heartbeat_with_credentials(&daemon, NAMESPACE, &profile, None, &health, &runtime_health)
        .await
        .expect("heartbeat preserves independently observed facts");
    let status = hosts.get(NAMESPACE, &host_id).await.expect("host").status.expect("status");
    assert_eq!(status.fulfilment_facts["host-direct-async-facts-test"].toolchains["rustc"], "rustc 1.94.1");

    // The engine Host keeps no model probe state (`host_import.rs`); the probe's own count is
    // what a later probe reads.
    let mut model_probes = ModelProbeState { total_requests: 2, ..ModelProbeState::default() };

    // Recently cached observations retain independent availability, but neither
    // old verdict from another account can be republished as model evidence.
    let mut cached = status.fulfilment_facts.clone();
    let observation = cached.get_mut("host-direct-async-facts-test").expect("cached fact");
    observation.harnesses.insert(
        "claude-code".into(),
        flotilla_resources::HarnessFacts {
            version: "2.1.300".into(),
            models: [("yes", true), ("no", false)]
                .into_iter()
                .map(|(model, usable)| {
                    (model.into(), flotilla_resources::ModelFact { usable, source: flotilla_resources::ModelFactSource::Probe })
                })
                .collect(),
        },
    );
    for (model, usable) in [("yes", true), ("no", false)] {
        model_probes.entries.insert(
            model.into(),
            flotilla_resources::CachedModelProbe {
                observed_at: flotilla_resources::clock::now(),
                fact: Some(flotilla_resources::ModelFact { usable, source: flotilla_resources::ModelFactSource::Probe }),
            },
        );
    }
    let cached_facts = observe_fulfilment_facts(
        &FulfilmentReads::of(&daemon.resource_reads()),
        NAMESPACE,
        &host_id,
        &profile.available_pools,
        &cached,
        FulfilmentProbeContext {
            providers: &detection_registry(cache_runner.clone()),
            images: None,
            capability_images: None,
            runner: cache_runner.as_ref(),
            env: &TestEnvVars::default(),
            scratch: Path::new("/tmp/flotilla-probe-test"),
            observation: &Default::default(),
            harnesses: &flotilla_agent::adapter::built_in_harnesses(&TestEnvVars::default()).collect::<Vec<_>>(),
            pinned_harnesses: &Default::default(),
            capabilities: &Default::default(),
            listings: &mut ProbeListings::default(),
        },
        &mut model_probes,
    )
    .await
    .expect("reuse recent availability without another command");
    let clean = &cached_facts["host-direct-async-facts-test"];
    assert!(clean.harnesses["claude-code"].models.is_empty());
    assert_eq!(clean.harnesses["claude-code"].version, "2.1.300");
    assert_eq!(clean.toolchains, cached["host-direct-async-facts-test"].toolchains);
    assert_eq!(clean.crew_pool_missing, cached["host-direct-async-facts-test"].crew_pool_missing);
    assert_eq!(model_probes, ModelProbeState::default());

    let mut previous = status.fulfilment_facts;
    previous.get_mut("host-direct-async-facts-test").expect("prior fact").observed_at =
        flotilla_resources::clock::now() - chrono::Duration::minutes(10);
    let failing_runner = Arc::new(DiscoveryMockRunner::builder().build());
    let after_failure = observe_fulfilment_facts(
        &FulfilmentReads::of(&daemon.resource_reads()),
        NAMESPACE,
        &host_id,
        &profile.available_pools,
        &previous,
        FulfilmentProbeContext {
            providers: &detection_registry(failing_runner.clone()),
            images: None,
            capability_images: None,
            runner: failing_runner.as_ref(),
            env: &TestEnvVars::new([("FLOTILLA_PROBE_MODELS", "")]),
            scratch: Path::new("/tmp/flotilla-probe-test"),
            observation: &Default::default(),
            harnesses: &flotilla_agent::adapter::built_in_harnesses(&TestEnvVars::default()).collect::<Vec<_>>(),
            pinned_harnesses: &Default::default(),
            capabilities: &Default::default(),
            listings: &mut ProbeListings::default(),
        },
        &mut model_probes,
    )
    .await
    .expect("observation retains prior facts");
    // None of its commands answered, so what was found before stands (#6152).
    assert_eq!(after_failure["host-direct-async-facts-test"].toolchains["rustc"], "rustc 1.94.1");
    assert_eq!(model_probes, ModelProbeState::default());
}

// #1496: a replicated description must produce a HostSnapshot for live
// surfaces without a query or peer-summary message, including while offline.
// The engine Host carries only the description's architecture (`host_import.rs`), so that
// is what the remote home changes.
#[tokio::test(start_paused = true)]
async fn host_description_watch_publishes_offline_replica_updates() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"host-watch-observer\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let target = daemon.decided_store();
    let remote = flotilla_provisioning_testkit::other_home_for(&target, "remote-root");
    let environment_id = EnvironmentId::host(flotilla_protocol::qualified_path::HostId::new("remote-host"));
    let described = |arch: &str| HostStatus {
        description: Some(
            HostSummary::builder()
                .environment_id(environment_id.clone())
                .node(flotilla_protocol::NodeInfo::new(NodeId::new("remote-root"), "remote"))
                .system(flotilla_protocol::SystemInfo { arch: Some(arch.into()), ..Default::default() })
                .build(),
        ),
        heartbeat_at: Some(flotilla_resources::clock::now()),
        ..Default::default()
    };
    remote.host("remote-host", &HostSpec::default(), Some(&described("amd64"))).await;
    let mut events = daemon.subscribe();
    let projection = spawn_host_description_projection_task(Arc::clone(&daemon));
    remote.replicate_to(&target);
    let snapshot = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let flotilla_protocol::DaemonEvent::HostSnapshot(snapshot) = events.recv().await.expect("event") {
                if snapshot.environment_id == environment_id {
                    break snapshot;
                }
            }
        }
    })
    .await
    .expect("watch publishes replicated description");
    assert_eq!(snapshot.summary.system.arch.as_deref(), Some("amd64"));
    assert!(!snapshot.linked);
    remote.host("remote-host", &HostSpec::default(), Some(&described("arm64"))).await;
    remote.replicate_to(&target);
    let updated = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let flotilla_protocol::DaemonEvent::HostSnapshot(snapshot) = events.recv().await.expect("event") {
                if snapshot.environment_id == environment_id && snapshot.summary.system.arch.as_deref() == Some("arm64") {
                    break snapshot;
                }
            }
        }
    })
    .await
    .expect("watch publishes offline update");
    assert!(updated.seq > snapshot.seq);
    assert!(!updated.linked);
    projection.abort();
    let _ = projection.await;
}

#[tokio::test(start_paused = true)]
async fn heartbeat_task_updates_host_status_without_socket_server() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"heartbeat-no-socket-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(temp.path()));
    let daemon = in_memory_daemon(Vec::new(), Arc::clone(&config)).await;
    // Fleet health reads the engine's records.
    engine(&daemon);
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let profile = own_host_profile(&daemon, false);

    ensure_host_exists(&*daemon.resource_reads().keyed::<Host>(), NAMESPACE, &host_id, &profile.display_name, &HostLimits::default())
        .await
        .expect("host registration should succeed");
    let hosts = daemon.resource_reads().listed::<Host>();
    flotilla_store::apply_status_patch(
        &*hosts,
        NAMESPACE,
        &host_id,
        &flotilla_resources::HostStatusPatch::SleepInhibition {
            health: flotilla_protocol::SleepInhibitionHealth::Failed { consecutive_failures: 3, message: "polkit denied".to_string() },
            observed_at: flotilla_resources::clock::now(),
        },
    )
    .await
    .expect("seed sleep inhibition health");
    // The engine Host keeps what decisions read: generation, adapters and the conditions that
    // block readiness. Display fields and metrics (blob sync, memory, store figures, version,
    // fingerprint, disk figures) are dropped (`host_import.rs`).
    let heartbeat = spawn_heartbeat_task_with_credentials(
        Arc::clone(&daemon),
        NAMESPACE.to_string(),
        LocalHost::fixed(Arc::default(), profile),
        Arc::new(None),
        test_health_identity(),
        RuntimeHealth::default(),
        Duration::from_millis(20),
    );

    wait_until_with_timeout(Duration::from_secs(30), || {
        let hosts = hosts.clone();
        let host_id = host_id.clone();
        async move {
            hosts
                .get(NAMESPACE, &host_id)
                .await
                .ok()
                .and_then(|host| host.status)
                .is_some_and(|status| status.heartbeat_at.is_some() && status.daemon_generation.is_some())
        }
    })
    .await;
    let status = hosts.get(NAMESPACE, &host_id).await.expect("get host").status.expect("host status");
    assert!(!status.ready, "sleep inhibition failure should keep the host degraded");
    assert_eq!(status.agent_adapters().expect("valid agent adapter capability"), BTreeSet::new());
    assert_eq!(status.daemon_generation.as_deref(), Some("test-generation"));
    assert_eq!(status.conditions.len(), 1);
    assert_eq!(status.conditions[0].condition_type, flotilla_resources::SLEEP_INHIBITION_CONDITION_TYPE);
    assert!(status.conditions[0].message.contains("polkit denied"));
    let fleet = daemon.fleet_health_internal().await.expect("query fleet health");
    let local = fleet.hosts.iter().find(|host| host.is_local).expect("local fleet-health row");
    assert!(
        local.degraded_conditions.iter().any(|condition| condition.contains("SleepInhibition") && condition.contains("polkit denied")),
        "fleet health should expose the sleep-inhibition condition: {:?}",
        local.degraded_conditions
    );

    heartbeat.abort();
    let _ = heartbeat.await;
}

// Behaviour (real test item 5): a credential declared after the host's heartbeat published is
// judged at once, not an interval later, so a dispatch right after the declaration finds it held.
#[tokio::test(start_paused = true)]
async fn a_credential_declared_after_a_heartbeat_is_held_without_waiting_for_the_next() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"heartbeat-declaration-wake-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(temp.path()));
    let daemon = in_memory_daemon(Vec::new(), Arc::clone(&config)).await;
    engine(&daemon);
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let profile = own_host_profile(&daemon, false);
    let credential_store = Arc::new(CredentialStore::new(
        crate::kind_reads::credential_reads(&daemon.resource_reads()),
        NAMESPACE,
        Arc::new(TestEnvVars::new([("TEST_FORGE_TOKEN", "token".to_string())])),
        EnvironmentBag::new(),
        Arc::new(ProcessCommandRunner),
        config.state_dir().as_path().to_path_buf(),
    ));
    // Only the first tick falls inside the test: every later publish is a wake.
    let heartbeat = spawn_heartbeat_task_with_credentials(
        Arc::clone(&daemon),
        NAMESPACE.to_string(),
        LocalHost::fixed(Arc::default(), profile),
        Arc::new(Some(credential_store)),
        test_health_identity(),
        RuntimeHealth::default(),
        Duration::from_secs(3600),
    );
    let hosts = daemon.resource_reads().listed::<Host>();
    let held = |hosts: Arc<dyn KindListed<Host>>, host_id: String| async move {
        hosts.get(NAMESPACE, &host_id).await.ok().and_then(|host| host.status).and_then(|status| status.held_credentials().ok())
    };
    wait_until_with_timeout(Duration::from_secs(30), || {
        let reading = held(hosts.clone(), host_id.clone());
        async move { reading.await.is_some() }
    })
    .await;
    assert_eq!(held(hosts.clone(), host_id.clone()).await, Some(BTreeSet::new()), "nothing is declared at the first heartbeat");

    daemon
        .resource_reads()
        .keyed::<CredentialSpec>()
        .create(
            NAMESPACE,
            &empty_meta("lab-forge"),
            CredentialSpecSpec {
                consumer: CredentialConsumer::GitHttpToken { host: "forge.test".into(), username: "crew".into() },
                source: CredentialSource::Env { name: "TEST_FORGE_TOKEN".into() },
                lifecycle: CredentialLifecycle::Static,
                placement: CredentialPlacementRequirements::default(),
                authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
            },
        )
        .await
        .expect("credential declaration");

    let declared = BTreeSet::from(["lab-forge".to_string()]);
    let judged = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if held(hosts.clone(), host_id.clone()).await.as_ref() == Some(&declared) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(judged.is_ok(), "the host holds the new declaration before its next heartbeat interval");

    heartbeat.abort();
    let _ = heartbeat.await;
}

// Subprocess boundary stand-in: unresolved provider selection must not invoke a
// command against a guessed endpoint, including scratch creation.
struct UnselectedProbeRunner;

#[async_trait]
impl CommandRunner for UnselectedProbeRunner {
    async fn run(&self, _: &str, _: &[&str], _: &Path, _: &ChannelLabel) -> Result<String, String> {
        panic!("unselected provider must not launch a process")
    }
    async fn run_output(&self, _: &str, _: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
        panic!("unselected provider must not launch a process")
    }
    async fn exists(&self, _: &str, _: &[&str]) -> bool {
        panic!("unselected provider must not discover an endpoint")
    }
}

// Missing or ambiguous providers publish fresh unknown facts rather than omit a
// kind or reuse stale affirmative evidence. Every combination of both runtime
// kinds, zero and two matching instances, present/absent prior facts and pool
// availability.
#[tokio::test(start_paused = true)]
async fn unresolved_fulfilment_provider_publishes_unknown() {
    use flotilla_environment::environment::{command_provider, EnvironmentInput};
    for docker in [false, true] {
        for ambiguous in [false, true] {
            for prior in [false, true] {
                for pool in [false, true] {
                    let surface = EngineReads::open_in("host", NAMESPACE);
                    ensure_host_exists(&*surface.keyed::<Host>(), NAMESPACE, "host", "test", &HostLimits::default()).await.expect("host");
                    let realisation = if docker {
                        FulfilmentRealisation::DockerPerVessel { image: Some("crew:test".into()) }
                    } else {
                        FulfilmentRealisation::HostDirect
                    };
                    surface
                        .keyed::<FulfilmentKind>()
                        .create(
                            NAMESPACE,
                            &empty_meta("kind"),
                            FulfilmentKindSpec::builder().host_ref("host".into()).pool("pool".into()).realisation(realisation).build(),
                        )
                        .await
                        .expect("kind");
                    let runner = Arc::new(UnselectedProbeRunner);
                    let mut providers = ProviderRegistry::new();
                    let provider_kind = if docker { EnvironmentInput::Docker } else { EnvironmentInput::HostDirect };
                    if ambiguous {
                        for instance in ["cache-a", "cache-b"] {
                            providers.environment_providers.insert(
                                instance,
                                ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, instance),
                                command_provider(provider_kind, runner.clone()),
                            );
                        }
                    }
                    let prior_time = flotilla_resources::clock::now() - chrono::Duration::minutes(1);
                    let previous = if prior {
                        BTreeMap::from([(
                            "kind".into(),
                            FulfilmentFacts {
                                image: docker.then(|| "crew:test".to_string().into()),
                                image_present: Some(true),
                                observed_at: prior_time,
                                ..Default::default()
                            },
                        )])
                    } else {
                        BTreeMap::new()
                    };
                    let pools = if pool { vec!["pool".into()] } else { Vec::new() };
                    let mut model_probes = ModelProbeState::default();
                    let observed = observe_fulfilment_facts(
                        &FulfilmentReads::of(&surface),
                        NAMESPACE,
                        "host",
                        &pools,
                        &previous,
                        FulfilmentProbeContext {
                            providers: &providers,
                            images: None,
                            capability_images: None,
                            runner: runner.as_ref(),
                            env: &TestEnvVars::default(),
                            scratch: Path::new("/tmp/probe"),
                            observation: &Default::default(),
                            harnesses: &flotilla_agent::adapter::built_in_harnesses(&TestEnvVars::default()).collect::<Vec<_>>(),
                            pinned_harnesses: &Default::default(),
                            capabilities: &Default::default(),
                            listings: &mut ProbeListings::default(),
                        },
                        &mut model_probes,
                    )
                    .await
                    .expect("observation");
                    assert_eq!(observed.len(), 1);
                    let facts = observed.get("kind").expect("unknown facts remain visible");
                    assert_eq!(facts.image.as_ref().map(|image| image.image_ref.as_str()), docker.then_some("crew:test"));
                    assert_eq!(facts.image_present, None);
                    assert!(facts.harnesses.is_empty() && facts.toolchains.is_empty());
                    assert!(facts.observed_at > prior_time);
                    assert_eq!(facts.crew_pool_missing, Some(!pool));
                    assert_eq!(model_probes.total_requests, 0);
                }
            }
        }
    }
}

// #4002: grants come from observation. A host-direct kind stored with a GUI
// session grant, as kinds were derived before, loses it once its host's probe
// sees no display; a host whose probe observes one is granted it.
#[tokio::test(start_paused = true)]
async fn headless_host_is_not_granted_a_gui_session() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"headless-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    ensure_host_exists(&*daemon.resource_reads().keyed::<Host>(), NAMESPACE, &host_id, "b1", &HostLimits::default())
        .await
        .expect("host registration");
    let mut stored = host_direct_kind_spec(&host_id, "linux");
    stored.grants.insert(FulfilmentGrant::gui_session());
    let kinds = daemon.resource_reads().listed::<FulfilmentKind>();
    kinds.create(NAMESPACE, &empty_meta("host-direct-b1"), stored).await.expect("stored kind");
    let runner = Arc::new(DiscoveryMockRunner::builder().build());
    for (display, granted) in [(None, false), (Some(":0"), true)] {
        let env = TestEnvVars::new(display.map(|display| ("DISPLAY", display.to_string())));
        observe_fulfilment_facts(
            &FulfilmentReads::of(&daemon.resource_reads()),
            NAMESPACE,
            &host_id,
            &["fake-terminals".to_string()],
            &BTreeMap::new(),
            FulfilmentProbeContext {
                providers: &detection_registry(runner.clone()),
                images: None,
                capability_images: None,
                runner: runner.as_ref(),
                env: &env,
                scratch: Path::new("/tmp/flotilla-probe-test"),
                observation: &Default::default(),
                harnesses: &flotilla_agent::adapter::built_in_harnesses(&TestEnvVars::default()).collect::<Vec<_>>(),
                pinned_harnesses: &Default::default(),
                capabilities: &Default::default(),
                listings: &mut ProbeListings::default(),
            },
            &mut ModelProbeState::default(),
        )
        .await
        .expect("observe the host");
        let kind = kinds.get(NAMESPACE, "host-direct-b1").await.expect("kind");
        assert_eq!(kind.spec.grants.contains(&FulfilmentGrant::gui_session()), granted, "display {display:?}: {:?}", kind.spec.grants);
        assert!(kind.spec.grants.contains(&FulfilmentGrant::host_account_reach()));
    }
}

// #4093: a host whose crews are given the pinned harnesses (an SSH host) reports each at
// its pin, though it has no `claude` or `codex` of its own on PATH.
#[tokio::test(start_paused = true)]
async fn a_host_given_pinned_harnesses_reports_their_pins_without_installing_them() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"pinned-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    ensure_host_exists(&*daemon.resource_reads().keyed::<Host>(), NAMESPACE, &host_id, "b1", &HostLimits::default())
        .await
        .expect("host registration");
    let kinds = daemon.resource_reads().listed::<FulfilmentKind>();
    kinds.create(NAMESPACE, &empty_meta("host-direct-b1"), host_direct_kind_spec(&host_id, "linux")).await.expect("stored kind");
    let runner = Arc::new(DiscoveryMockRunner::builder().build());
    let pins = flotilla_resources::stdlib::stdlib_harness_pins().clone();
    assert!(pins.contains_key("claude-code") && pins.contains_key("codex"), "{pins:?}");
    for (pinned, expected) in [(BTreeMap::new(), BTreeMap::new()), (pins.clone(), pins.clone())] {
        let facts = observe_fulfilment_facts(
            &FulfilmentReads::of(&daemon.resource_reads()),
            NAMESPACE,
            &host_id,
            &["fake-terminals".to_string()],
            &BTreeMap::new(),
            FulfilmentProbeContext {
                providers: &detection_registry(runner.clone()),
                images: None,
                capability_images: None,
                runner: runner.as_ref(),
                env: &TestEnvVars::default(),
                scratch: Path::new("/tmp/flotilla-probe-test"),
                observation: &Default::default(),
                harnesses: &flotilla_agent::adapter::built_in_harnesses(&TestEnvVars::default()).collect::<Vec<_>>(),
                pinned_harnesses: &pinned,
                capabilities: &Default::default(),
                listings: &mut ProbeListings::default(),
            },
            &mut ModelProbeState::default(),
        )
        .await
        .expect("observe the host");
        let reported = facts["host-direct-b1"]
            .harnesses
            .iter()
            .map(|(adapter, harness)| (adapter.clone(), harness.version.clone()))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(reported, expected);
    }
}

// Behaviour: what a host's probe publishes of a capped kind does not depend on what the host
// holds, so its passes read no vessel or convoy, before or after a convoy is placed there.
#[tokio::test(start_paused = true)]
async fn a_capped_hosts_probe_reads_no_vessel_or_convoy() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"docker-cap-test\"\nmax_vessels = 2\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    engine(&daemon);
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    ensure_host_exists(
        &*daemon.resource_reads().keyed::<Host>(),
        NAMESPACE,
        &host_id,
        "feta",
        &HostLimits { max_vessels: Some(2), ..Default::default() },
    )
    .await
    .expect("host registration");
    daemon
        .resource_reads()
        .keyed::<FulfilmentKind>()
        .create(
            NAMESPACE,
            &empty_meta("docker-feta"),
            FulfilmentKindSpec::builder()
                .host_ref(host_id.clone())
                .pool("cleat".to_string())
                .grants(BTreeSet::from([FulfilmentGrant::platform("linux".to_string()), FulfilmentGrant::network("scoped".to_string())]))
                .realisation(FulfilmentRealisation::DockerPerVessel {
                    image: Some(flotilla_resources::PlacementImageSource::Literal("crew:test".into())),
                })
                .build(),
        )
        .await
        .expect("Docker kind");
    let runner = Arc::new(DiscoveryMockRunner::builder().build());
    let listings = tokio::sync::Mutex::new(ProbeListings::default());
    let observe = |previous: BTreeMap<String, FulfilmentFacts>| {
        let listings = &listings;
        let surface = daemon.resource_reads();
        let host_id = host_id.clone();
        let runner = runner.clone();
        async move {
            observe_fulfilment_facts(
                &FulfilmentReads::of(&surface),
                NAMESPACE,
                &host_id,
                &["cleat".to_string()],
                &previous,
                FulfilmentProbeContext {
                    providers: &detection_registry(runner.clone()),
                    images: None,
                    capability_images: None,
                    runner: runner.as_ref(),
                    env: &TestEnvVars::default(),
                    scratch: Path::new("/tmp/flotilla-probe-test"),
                    observation: &Default::default(),
                    harnesses: &flotilla_agent::adapter::built_in_harnesses(&TestEnvVars::default()).collect::<Vec<_>>(),
                    pinned_harnesses: &Default::default(),
                    capabilities: &Default::default(),
                    listings: &mut *listings.lock().await,
                },
                &mut ModelProbeState::default(),
            )
            .await
            .expect("observe the host")
        }
    };
    let unread = |reads: &BTreeMap<_, _>| !reads.contains_key("Vessel") && !reads.contains_key("Convoy");
    let (first, reads) = flotilla_store::load_metrics::measure(observe(BTreeMap::new())).await;
    assert_eq!(first["docker-feta"].crew_pool_missing, Some(false));
    assert!(unread(&reads), "{reads:?}");

    // A host-direct convoy admitted to the same host holds one of its slots.
    let decision = flotilla_protocol::PlacementDecision {
        provider_instance: None,
        provider_workspace_root: None,
        provider_storage_host: None,
        provider_capture: None,
        kind: format!("host-direct-{host_id}"),
        target_host: flotilla_protocol::PlacementTargetHost {
            reference: flotilla_protocol::CanonicalHostId::resolved(host_id.clone()),
            display_name: "feta".to_string(),
        },
        minimal_alternatives: Vec::new(),
        escalation_reason: None,
        refused_candidates: Vec::new(),
        viable_not_selected: Vec::new(),
        allocation: None,
    };
    let mut convoy = flotilla_engine_convoys_testkit::convoy(
        "host-direct-work",
        flotilla_resources::ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("missing".to_string()).build(),
        flotilla_engine_convoys_testkit::single_agent("coder"),
    );
    convoy.admission_mut().expect("started").placement_decision = Some(decision);
    admit_convoy(&daemon, convoy).await;
    let (reused, reads) = flotilla_store::load_metrics::measure(observe(first.clone())).await;
    assert_eq!(reused, first, "the recent probe is reused, and publishes nothing new");
    assert!(unread(&reads), "{reads:?}");
}

// #4002: an unknown observation is not one. A host-direct kind keeps its GUI
// grant when no environment provider can probe its host.
#[tokio::test(start_paused = true)]
async fn unknown_observation_keeps_a_gui_grant() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"unknown-gui-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    ensure_host_exists(&*daemon.resource_reads().keyed::<Host>(), NAMESPACE, &host_id, "kiwi", &HostLimits::default())
        .await
        .expect("host registration");
    let mut observed = host_direct_kind_spec(&host_id, "macos");
    observed.grants.insert(FulfilmentGrant::gui_session());
    let kinds = daemon.resource_reads().listed::<FulfilmentKind>();
    kinds.create(NAMESPACE, &empty_meta("host-direct-kiwi"), observed).await.expect("kind with an observed GUI");
    let runner = Arc::new(DiscoveryMockRunner::builder().build());
    let facts = observe_fulfilment_facts(
        &FulfilmentReads::of(&daemon.resource_reads()),
        NAMESPACE,
        &host_id,
        &["fake-terminals".to_string()],
        &BTreeMap::new(),
        FulfilmentProbeContext {
            providers: &flotilla_discovery::registry::ProviderRegistry::new(),
            images: None,
            capability_images: None,
            runner: runner.as_ref(),
            env: &TestEnvVars::default(),
            scratch: Path::new("/tmp/flotilla-probe-test"),
            observation: &Default::default(),
            harnesses: &flotilla_agent::adapter::built_in_harnesses(&TestEnvVars::default()).collect::<Vec<_>>(),
            pinned_harnesses: &Default::default(),
            capabilities: &Default::default(),
            listings: &mut ProbeListings::default(),
        },
        &mut ModelProbeState::default(),
    )
    .await
    .expect("observe without a provider");
    assert!(!facts["host-direct-kiwi"].gui_session_logged_in, "the published fact is unknown");
    let kind = kinds.get(NAMESPACE, "host-direct-kiwi").await.expect("kind");
    assert!(kind.spec.grants.contains(&FulfilmentGrant::gui_session()), "{:?}", kind.spec.grants);
}

/// What `tick` cost: its output, its reads of Hosts by kind, and the entries this home's log
/// gained while it ran. The port's reads are its calls; a stored kind's are the records decoded
/// from the store: one for each a read of the port returns.
async fn host_tick_cost<F: std::future::Future>(daemon: &InProcessDaemon, tick: F) -> (F::Output, HostReads, u64) {
    let store = daemon.decided_store();
    let logged = || store.last_sequence(store.home()).expect("this home's sequence");
    let before = logged();
    // The Hosts' views read every earlier write first, so their catching up is not counted.
    daemon.resource_reads().listed::<Host>().local(NAMESPACE).await.expect("hosts");
    let (output, reads) = flotilla_store::load_metrics::measure(tick).await;
    let host_reads = reads
        .into_iter()
        .filter(|(kind, _)| kind.starts_with("Host"))
        .map(|(kind, counts)| {
            let reads = if kind.ends_with(" port") { counts.keyed + counts.index + counts.whole_kind } else { counts.decoded };
            (kind, reads)
        })
        .filter(|(_, reads)| *reads > 0)
        .collect();
    (output, HostReads(host_reads), logged() - before)
}

/// Reads of the Host kinds, by kind: the port's, and the store's of each record kind.
#[derive(Debug)]
struct HostReads(BTreeMap<String, u64>);

impl HostReads {
    /// Whether nothing was read more than once: a read of the port decodes each record it returns.
    fn once(&self) -> bool {
        self.0.values().all(|reads| *reads <= 1)
    }
}

// Behaviour: a heartbeat tick that finds nothing changed since the tick before reads the Hosts
// once and writes nothing.
#[tokio::test(start_paused = true)]
async fn an_idle_heartbeat_reads_the_hosts_once_and_writes_nothing() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"idle-heartbeat-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let profile = manual_profile(&host_id, false);
    let (health, runtime_health) = (test_health_identity(), RuntimeHealth::default());
    let heartbeat = || apply_host_heartbeat_with_credentials(&daemon, NAMESPACE, &profile, None, &health, &runtime_health);
    let ((), _, written) = host_tick_cost(&daemon, async { heartbeat().await.expect("first heartbeat") }).await;
    assert!(written > 0, "the first heartbeat registers the Host and writes its observation");

    let ((), reads, written) = host_tick_cost(&daemon, async { heartbeat().await.expect("idle heartbeat") }).await;
    assert!(reads.once(), "an idle heartbeat read the Hosts more than once: {reads:?}");
    assert_eq!(written, 0, "an idle heartbeat wrote");
}

/// Counts the heartbeat's publishes, passing each on to the store.
#[derive(Default)]
struct CountedPublish(std::sync::atomic::AtomicUsize);

#[async_trait]
impl HostStatusPublish for CountedPublish {
    async fn publish(
        &self,
        hosts: &dyn KindKeyed<Host>,
        namespace: &str,
        name: &str,
        patch: &flotilla_resources::HostStatusPatch,
    ) -> Result<(), flotilla_resources::ResourceError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        flotilla_store::observe_status(hosts, namespace, name, patch).await
    }
}

/// Keeps each capability map the heartbeat publishes, passing each patch on to the store.
#[derive(Default)]
struct RecordedPublish(std::sync::Mutex<Vec<std::collections::BTreeMap<String, serde_json::Value>>>);

#[async_trait]
impl HostStatusPublish for RecordedPublish {
    async fn publish(
        &self,
        hosts: &dyn KindKeyed<Host>,
        namespace: &str,
        name: &str,
        patch: &flotilla_resources::HostStatusPatch,
    ) -> Result<(), flotilla_resources::ResourceError> {
        if let flotilla_resources::HostStatusPatch::Heartbeat { capabilities, .. } = patch {
            self.0.lock().expect("published").push(capabilities.clone());
        }
        flotilla_store::observe_status(hosts, namespace, name, patch).await
    }
}

// Behaviour: the heartbeat publishes environment providers only once this process has probed
// them, never the profile's in their place.
#[tokio::test(start_paused = true)]
async fn environment_providers_are_published_only_once_probed() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"unprobed-providers-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let profile = manual_profile(&host_id, true);
    assert!(!profile.environment_providers.is_empty(), "the profile names providers");
    let published = Arc::new(RecordedPublish::default());
    let runtime_health = RuntimeHealth { heartbeat_publish: HeartbeatPublish(published.clone()), ..RuntimeHealth::default() };
    let health = test_health_identity();
    let providers = || {
        published.0.lock().expect("published").last().expect("a publish").get(flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY).cloned()
    };

    apply_host_heartbeat_with_credentials(&daemon, NAMESPACE, &profile, None, &health, &runtime_health).await.expect("heartbeat");
    assert_eq!(providers(), None, "nothing probed, nothing published");

    runtime_health.host_observations.record_provider_advertisements(profile.environment_providers.clone()).await;
    apply_host_heartbeat_with_credentials(&daemon, NAMESPACE, &profile, None, &health, &runtime_health).await.expect("heartbeat");
    assert_eq!(providers(), Some(serde_json::json!(profile.environment_providers)), "the probed providers are published");
}

// Behaviour: a change in what the providers advertise is published at once, not at the next heartbeat.
#[tokio::test(start_paused = true)]
async fn changed_providers_are_published_without_waiting_for_a_heartbeat() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"changed-providers-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let profile = manual_profile(&host_id, true);
    let providers = profile.environment_providers.clone();
    let published = Arc::new(RecordedPublish::default());
    let runtime_health = RuntimeHealth { heartbeat_publish: HeartbeatPublish(published.clone()), ..RuntimeHealth::default() };
    let count = || published.0.lock().expect("published").len();
    let heartbeat = spawn_heartbeat_task_with_credentials(
        Arc::clone(&daemon),
        NAMESPACE.to_string(),
        LocalHost::fixed(Arc::default(), profile),
        Arc::new(None),
        test_health_identity(),
        runtime_health.clone(),
        Duration::from_secs(24 * 60 * 60),
    );
    wait_until_with_timeout(Duration::from_secs(30), || async { count() == 1 }).await;
    runtime_health.host_observations.record_provider_advertisements(providers.clone()).await;
    wait_until_with_timeout(Duration::from_secs(30), || async { count() == 2 }).await;
    let told = published.0.lock().expect("published")[1].get(flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY).cloned();
    assert_eq!(told, Some(serde_json::json!(providers)));
    heartbeat.abort();
}

// Behaviour: heartbeat ticks that observe what was last published make no patch and publish
// nothing, though the store would also write nothing for them.
#[tokio::test(start_paused = true)]
async fn unchanged_heartbeats_publish_nothing() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"unchanged-heartbeat-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let profile = manual_profile(&host_id, false);
    let publishes = Arc::new(CountedPublish::default());
    let runtime_health = RuntimeHealth { heartbeat_publish: HeartbeatPublish(publishes.clone()), ..RuntimeHealth::default() };
    let health = test_health_identity();
    let count = || publishes.0.load(std::sync::atomic::Ordering::SeqCst);
    apply_host_heartbeat_with_credentials(&daemon, NAMESPACE, &profile, None, &health, &runtime_health).await.expect("first heartbeat");
    assert_eq!(count(), 1, "the first heartbeat publishes");
    for tick in 0..5 {
        apply_host_heartbeat_with_credentials(&daemon, NAMESPACE, &profile, None, &health, &runtime_health)
            .await
            .expect("unchanged heartbeat");
        assert_eq!(count(), 1, "unchanged tick {tick} published");
    }
}

// Behaviour: free disk crossing the admission floor publishes the Host's judgement once, and the
// ticks after it, observing the same side of the floor, publish nothing.
#[tokio::test(start_paused = true)]
async fn a_floor_crossing_publishes_once() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"floor-crossing-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let profile = manual_profile(&host_id, false);
    let (health, runtime_health) = (test_health_identity(), RuntimeHealth::default());
    let heartbeat = || apply_host_heartbeat_with_credentials(&daemon, NAMESPACE, &profile, None, &health, &runtime_health);
    let below = || async {
        daemon.resource_reads().keyed::<Host>().get(NAMESPACE, &host_id).await.expect("host").status.expect("status").below_free_space_floor
    };
    // The discovery fixture reads 100 GiB free, above the default 20 GiB floor.
    heartbeat().await.expect("first heartbeat");
    assert_eq!(below().await, Some(false));

    fs::write(temp.path().join("daemon.toml"), "machine_id = \"floor-crossing-test\"\n[admission]\nfree_space_floor_gib = 200\n")
        .expect("raise the floor");
    let ((), _, written) = host_tick_cost(&daemon, async { heartbeat().await.expect("crossing heartbeat") }).await;
    assert!(written > 0, "the crossing was not published");
    assert_eq!(below().await, Some(true));

    for _ in 0..2 {
        let ((), reads, written) = host_tick_cost(&daemon, async { heartbeat().await.expect("heartbeat below the floor") }).await;
        assert_eq!(written, 0, "a tick still below the floor published again");
        assert!(reads.once(), "a tick reads its own Host once: {reads:?}");
    }
}

/// A fleet tier that refuses every request.
struct UnreachableFleet;

#[async_trait]
impl crate::blobs::BlobStore for UnreachableFleet {
    async fn put(&self, _: &[u8]) -> Result<crate::blobs::BlobDigest, String> {
        Err("fleet unreachable".into())
    }
    async fn get(&self, _: &crate::blobs::BlobDigest) -> Result<Option<Vec<u8>>, String> {
        Err("fleet unreachable".into())
    }
    async fn has(&self, _: &crate::blobs::BlobDigest) -> Result<bool, String> {
        Err("fleet unreachable".into())
    }
    async fn delete(&self, _: &crate::blobs::BlobDigest) -> Result<(), String> {
        Err("fleet unreachable".into())
    }
}

// Behaviour: the answering daemon's own fleet row shows its free disk, version, uptime and blob
// sync as read in memory now, none of which the stored Host carries.
#[tokio::test(start_paused = true)]
async fn the_local_fleet_row_reads_its_figures_in_memory() {
    use crate::blobs::BlobStore as _;
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"local-row-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    engine(&daemon);
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let blobs =
        Arc::new(crate::blobs::TieredBlobStore::new(&temp.path().join("blobs"), vec![("fleet".into(), Arc::new(UnreachableFleet))]));
    blobs.put(b"written while the fleet is away").await.expect("local-first put");
    blobs.sync_once().await.expect("sync pass");
    let started_at = flotilla_resources::clock::now() - chrono::Duration::minutes(5);
    daemon
        .install_local_host_identity(flotilla_core::in_process::local_host::LocalHostIdentity {
            version: "local-row-version".into(),
            started_at,
            blob_sync: Some(blobs),
        })
        .expect("install identity");
    apply_host_heartbeat_with_credentials(
        &daemon,
        NAMESPACE,
        &manual_profile(&host_id, false),
        None,
        &test_health_identity(),
        &RuntimeHealth::default(),
    )
    .await
    .expect("heartbeat");

    let fleet = daemon.fleet_health_internal().await.expect("fleet health");
    let local = fleet.hosts.iter().find(|host| host.is_local).expect("local fleet row");
    assert_eq!(local.disk_free_bytes, Some(100 * 1024 * 1024 * 1024));
    assert_eq!(local.daemon_version.as_deref(), Some("local-row-version"));
    assert!(local.daemon_uptime_seconds.is_some_and(|uptime| uptime >= 300), "{:?}", local.daemon_uptime_seconds);
    let sync = local.blob_sync.as_ref().expect("blob sync");
    assert_eq!(sync.pending_count, 1);
    assert!(sync.last_error.as_deref().is_some_and(|error| error.contains("fleet unreachable")), "{sync:?}");
    let hosts = daemon.list_hosts_internal().await.expect("host list");
    let environment = hosts.hosts.iter().find(|host| host.is_local).and_then(|host| host.environment_id.clone()).expect("local host");
    let status = daemon.get_host_status_internal(&environment).await.expect("host status");
    assert_eq!(status.blob_sync, local.blob_sync);
}

// Behaviour: a fulfilment probe tick that observes the facts it published before reads the Hosts
// once and writes nothing.
#[tokio::test(start_paused = true)]
async fn an_idle_fulfilment_probe_reads_the_hosts_once_and_writes_nothing() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"idle-probe-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let profile = manual_profile(&host_id, false);
    let runtime_health = RuntimeHealth::default();
    apply_host_heartbeat_with_credentials(&daemon, NAMESPACE, &profile, None, &test_health_identity(), &runtime_health)
        .await
        .expect("heartbeat");
    daemon
        .resource_reads()
        .keyed::<FulfilmentKind>()
        .create(NAMESPACE, &empty_meta("host-direct-idle-probe"), host_direct_kind_spec(&host_id, "linux"))
        .await
        .expect("fulfilment kind");
    let probe = LocalFulfilmentProbe::new(
        Arc::clone(&daemon),
        NAMESPACE.to_string(),
        LocalHost::fixed(detection_registry(daemon.discovery_runtime().runner.clone()), profile),
        None,
        temp.path().join("probe-cwd"),
        runtime_health.host_observations.clone(),
    );
    let (_, _, written) = host_tick_cost(&daemon, probe.tick()).await;
    assert!(written > 0, "the first probe publishes the kind's facts");
    let status = daemon.resource_reads().keyed::<Host>().get(NAMESPACE, &host_id).await.expect("host").status.expect("status");
    assert!(status.fulfilment_facts.contains_key("host-direct-idle-probe"), "{:?}", status.fulfilment_facts);

    let (_, reads, written) = host_tick_cost(&daemon, probe.tick()).await;
    assert!(reads.once(), "an idle probe read the Hosts more than once: {reads:?}");
    assert_eq!(written, 0, "an idle probe wrote");
}

// Behaviour: a kind written or removed has the fulfilment probes look again; the placement snapshot
// admission writes for each convoy, which no probe reads, does not.
#[tokio::test(start_paused = true)]
async fn a_convoys_placement_snapshot_wakes_no_fulfilment_probe() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"probed-kinds-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let kinds = daemon.resource_reads().keyed::<FulfilmentKind>();
    let spec = host_direct_kind_spec("host", "linux");
    let mut changes = probed_records(&daemon, NAMESPACE).await;
    let mut told = async || tokio::time::timeout(Duration::from_secs(60), changes.next()).await.is_ok();

    ensure_prepared_placement_snapshot(&*kinds, NAMESPACE, "a-snapshot", "a-convoy", &spec).await.expect("snapshot");
    assert!(!told().await, "a snapshot written");
    kinds.delete(NAMESPACE, "a-snapshot").await.expect("released");
    assert!(!told().await, "a snapshot removed");
    kinds.create(NAMESPACE, &empty_meta("a-kind"), spec).await.expect("kind");
    assert!(told().await, "a kind written");
    kinds.delete(NAMESPACE, "a-kind").await.expect("removed");
    assert!(told().await, "a kind removed");
}

// Behaviour: however many environments end, one look a grace covers what they made late, and the
// last to end is looked for a whole grace after it.
#[tokio::test(start_paused = true)]
async fn environments_ending_all_the_time_are_looked_for_once_a_grace() {
    let start = tokio::time::Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let mut late = LateLook::default();
    let mut looks = Vec::new();
    for second in 0..4000 {
        if late.due.is_some_and(|due| due <= at(second)) {
            late.looked(at(second));
            looks.push(second);
        }
        if second < 1000 {
            late.ended(at(second));
        }
    }
    assert_eq!(looks, [600, 1199, 1599]);
}

// Behaviour: a fulfilment probe looks again as it is told of a change, on a backoff while something
// gave no answer, and once what it saw of the host stands no longer; and at no other time.
#[tokio::test(start_paused = true)]
async fn a_fulfilment_probe_looks_again_only_for_a_reason() {
    let (change, changes) = tokio::sync::mpsc::unbounded_channel();
    let changes = futures::stream::unfold(changes, |mut changes| async move { changes.recv().await.map(|()| ((), changes)) }).boxed();
    let (passed, mut passes) = tokio::sync::mpsc::unbounded_channel();
    let leaves = Arc::new(std::sync::Mutex::new(Probed::default()));
    let leaving = Arc::clone(&leaves);
    let task = tokio::spawn(async move {
        probe_on_changes("a probe", changes, || {
            passed.send(()).expect("read");
            std::future::ready(leaving.lock().expect("probed").clone())
        })
        .await;
    });
    let mut within = async |seconds| {
        tokio::time::sleep(Duration::from_secs(seconds)).await;
        std::iter::from_fn(|| passes.try_recv().ok()).count()
    };
    let leave = |unsettled, stands: Option<i64>| {
        let stands_until = stands.map(|seconds| flotilla_resources::clock::now() + chrono::Duration::seconds(seconds));
        *leaves.lock().expect("probed") = Probed { unsettled, unanswered: false, stands_until };
        change.send(()).expect("followed");
    };
    assert_eq!(within(24 * 3600).await, 1, "nothing changed");
    leave(false, Some(300));
    assert_eq!(within(299).await, 1);
    *leaves.lock().expect("probed") = Probed::default();
    assert_eq!((within(2).await, within(24 * 3600).await), (1, 0), "what it saw stood for 300 s");
    leave(true, None);
    let (soon, later) = (within(60).await, within(3600).await);
    assert!((3..=6).contains(&soon), "{soon}");
    assert!((10..=16).contains(&later), "the backoff grows to five minutes: {later}");
    drop(change);
    task.await.expect("it ends with its changes");
}

/// A Docker that answers nothing, and what it was asked.
#[derive(Default)]
struct UnansweringDocker(std::sync::Mutex<Vec<Vec<String>>>);

#[async_trait]
impl CommandRunner for UnansweringDocker {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        self.run_output(cmd, args, cwd, label).await.map(|output| output.stdout)
    }
    async fn run_output(&self, _: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
        self.0.lock().expect("asked").push(args.iter().map(|arg| (*arg).to_owned()).collect());
        Err("no answer".into())
    }
    async fn exists(&self, _: &str, _: &[&str]) -> bool {
        false
    }
}

// Behaviour: the fulfilment probe's first pass has Docker look for the observation containers this
// host's earlier runs left, before it starts one, and a pass that gets no answer is followed by
// another look.
#[tokio::test(start_paused = true)]
async fn a_fulfilment_probe_first_clears_what_this_hosts_earlier_runs_left() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"clearing-probe-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let docker = Arc::new(UnansweringDocker::default());
    let probe = LocalFulfilmentProbe::new(
        Arc::clone(&daemon),
        NAMESPACE.to_string(),
        LocalHost::fixed(detection_registry(docker.clone()), manual_profile(&host_id, false)),
        None,
        temp.path().join("probe-cwd"),
        RuntimeHealth::default().host_observations.clone(),
    );
    let its_own = format!("label=flotilla.observation.owner={host_id}");
    for passes in 1..=2 {
        assert!(probe.tick().await.unsettled, "Docker gave no answer");
        let asked = docker.0.lock().expect("asked").clone();
        assert!(asked[0].contains(&its_own), "{asked:?}");
        assert_eq!(asked.iter().filter(|args| args.contains(&its_own)).count(), passes, "{asked:?}");
    }
}

fn host_direct_kind_spec(host_id: &str, platform: &str) -> FulfilmentKindSpec {
    FulfilmentKindSpec::builder()
        .host_ref(host_id.to_string())
        .pool("fake-terminals".to_string())
        .grants(BTreeSet::from([
            FulfilmentGrant::platform(platform.to_string()),
            FulfilmentGrant::host_account_reach(),
            FulfilmentGrant::network("host".to_string()),
        ]))
        .realisation(FulfilmentRealisation::HostDirect)
        .build()
}
