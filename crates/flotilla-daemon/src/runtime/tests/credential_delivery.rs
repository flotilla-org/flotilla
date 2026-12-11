use super::*;
use crate::testkits::engine::{admit_convoy, engine, runtime_terminals};
use flotilla_crew::crew_capabilities::CardScope;
use flotilla_engine_messages::view::record_name;
use flotilla_resources::attentions::Subject;
use tokio_util::task::AbortOnDropHandle;

#[tokio::test(start_paused = true)]
async fn credential_refresh_attention_appears_and_clears_on_recovery() {
    let temp = tempfile::tempdir().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"credential-refresh-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    designate_fleet(&daemon).await;
    let surface = daemon.resource_reads();
    let engine = engine(&daemon);
    let status = ConvoyStatus {
        phase: ConvoyPhase::Active,
        workflow_snapshot: Some(flotilla_resources::WorkflowSnapshot {
            cascade: None,
            stall_nudges: Default::default(),
            supervision: None,
            exit: None,
            turn_delivery: Default::default(),
            vessels: vec![VesselRequirement::builder()
                .name("work".to_string())
                .credential_refs(BTreeSet::from(["github-app".to_string(), "forgejo".to_string()]))
                .crew(vec![flotilla_engine_convoys_testkit::agent("coder")])
                .build()],
        }),
        ..ConvoyStatus::default()
    };
    let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("test".to_string()).build();
    let convoy = flotilla_engine_convoys_testkit::launch(
        &daemon.convoy_engine_path(),
        flotilla_engine_convoys_testkit::convoy(NAMESPACE, "credential-convoy", spec, status),
    )
    .await;
    let launch = engine.vessels.request(&convoy, "work", daemon.local_host_id().expect("local host").as_str());
    engine_environments(&daemon).request(
        "standing-vessel",
        &EnvironmentSpec {
            host_direct: Some(HostDirectEnvironmentSpec { host_ref: "local".into(), repo_default_dir: "/tmp".into() }),
            ..Default::default()
        },
        Some(&launch),
    );
    engine.vessels.ready(&launch, "standing-vessel");
    let transient = CredentialRefreshError {
        environment_ref: "standing-vessel".to_string(),
        credential_name: Some("github-app".to_string()),
        message: "credential `github-app`: outage; expires in 180 seconds".to_string(),
        should_surface: false,
        first_failure_at: None,
    };
    let attentions = daemon.attentions();
    let open = || async { attentions.open(NAMESPACE, None, None).await.expect("open attentions") };
    // A person acknowledges every open attention: each is a Message pending at this home.
    let primitives = daemon.message_primitives();
    let acknowledge_all = || async {
        for (_, message) in primitives.person_messages(NAMESPACE).await.expect("messages") {
            primitives.acknowledge(NAMESPACE, &record_name(message.name()).expect("record")).await.expect("acknowledge attention");
        }
    };
    reconcile_credential_refresh_attention_in(
        &*daemon.attentions(),
        &*surface.queried::<Vessel>(),
        &*surface.keyed::<Convoy>(),
        NAMESPACE,
        &[transient],
    )
    .await
    .expect("ignore transient failure");
    assert!(open().await.is_empty());

    // When the vessel's current run of failures began, as the store reports it; a full fix ends it.
    let episode = std::cell::Cell::new(flotilla_resources::clock::now());
    let failure = |message: &str, should_surface| CredentialRefreshError {
        environment_ref: "standing-vessel".to_string(),
        credential_name: Some("github-app".to_string()),
        message: message.to_string(),
        should_surface,
        first_failure_at: Some(episode.get()),
    };
    reconcile_credential_refresh_attention_in(
        &*daemon.attentions(),
        &*surface.queried::<Vessel>(),
        &*surface.keyed::<Convoy>(),
        NAMESPACE,
        &[failure("outage; expires in 120 seconds", true)],
    )
    .await
    .expect("raise attention");
    let told = open().await;
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].subject, Subject::Vessel { convoy: convoy.clone(), vessel: "work".into() });
    assert!(told[0].reason.contains("expires in 120 seconds"));
    acknowledge_all().await;
    reconcile_credential_refresh_attention_in(
        &*daemon.attentions(),
        &*surface.queried::<Vessel>(),
        &*surface.keyed::<Convoy>(),
        NAMESPACE,
        &[failure("outage; expires in 60 seconds", true)],
    )
    .await
    .expect("the same credential keeps failing");
    assert!(open().await.is_empty(), "an acknowledged attention is not raised again while the same credentials fail");
    reconcile_credential_refresh_attention_in(
        &*daemon.attentions(),
        &*surface.queried::<Vessel>(),
        &*surface.keyed::<Convoy>(),
        NAMESPACE,
        &[],
    )
    .await
    .expect("recovery");
    // The next run of failures begins after what was told and acknowledged of the last.
    tokio::time::advance(Duration::from_secs(1)).await;
    episode.set(flotilla_resources::clock::now());
    reconcile_credential_refresh_attention_in(
        &*daemon.attentions(),
        &*surface.queried::<Vessel>(),
        &*surface.keyed::<Convoy>(),
        NAMESPACE,
        &[failure("outage; expires in 90 seconds", true)],
    )
    .await
    .expect("a new failure");
    assert_eq!(open().await.len(), 1, "a failure after recovery is told again");
    reconcile_credential_refresh_attention_in(
        &*daemon.attentions(),
        &*surface.queried::<Vessel>(),
        &*surface.keyed::<Convoy>(),
        NAMESPACE,
        &[failure("outage; expired 5 seconds ago", false)],
    )
    .await
    .expect("retain alert during retry");
    assert_eq!(open().await.len(), 1);
    reconcile_credential_refresh_attention_in(
        &*daemon.attentions(),
        &*surface.queried::<Vessel>(),
        &*surface.keyed::<Convoy>(),
        NAMESPACE,
        &[],
    )
    .await
    .expect("clear on recovery");
    // The next run of failures begins after what was told and acknowledged of the last.
    tokio::time::advance(Duration::from_secs(1)).await;
    episode.set(flotilla_resources::clock::now());
    assert!(open().await.is_empty());

    // Each change of the failing set is told: {github-app}, then {github-app, forgejo}, then {github-app}.
    let forgejo = CredentialRefreshError { credential_name: Some("forgejo".to_string()), ..failure("token refused", true) };
    for (failing, told) in
        [(vec![failure("outage", true)], 1), (vec![failure("outage", true), forgejo], 2), (vec![failure("outage", true)], 1)]
    {
        reconcile_credential_refresh_attention_in(
            &*daemon.attentions(),
            &*surface.queried::<Vessel>(),
            &*surface.keyed::<Convoy>(),
            NAMESPACE,
            &failing,
        )
        .await
        .expect("raise attention");
        let open = open().await;
        assert_eq!(open.len(), 1, "one attention per vessel");
        assert_eq!(open[0].reason.lines().count(), told, "{}", open[0].reason);
    }
    // A partial fix keeps an acknowledged attention; a full fix clears it; the next failure is told.
    let forgejo = CredentialRefreshError { credential_name: Some("forgejo".to_string()), ..failure("token refused", true) };
    reconcile_credential_refresh_attention_in(
        &*daemon.attentions(),
        &*surface.queried::<Vessel>(),
        &*surface.keyed::<Convoy>(),
        NAMESPACE,
        &[failure("outage", true), forgejo],
    )
    .await
    .expect("two fail");
    acknowledge_all().await;
    reconcile_credential_refresh_attention_in(
        &*daemon.attentions(),
        &*surface.queried::<Vessel>(),
        &*surface.keyed::<Convoy>(),
        NAMESPACE,
        &[failure("outage", true)],
    )
    .await
    .expect("partial fix");
    assert!(open().await.is_empty(), "a partial fix leaves the acknowledgement standing");
    reconcile_credential_refresh_attention_in(
        &*daemon.attentions(),
        &*surface.queried::<Vessel>(),
        &*surface.keyed::<Convoy>(),
        NAMESPACE,
        &[],
    )
    .await
    .expect("full fix");
    // The next run of failures begins after what was told and acknowledged of the last.
    tokio::time::advance(Duration::from_secs(1)).await;
    episode.set(flotilla_resources::clock::now());
    reconcile_credential_refresh_attention_in(
        &*daemon.attentions(),
        &*surface.queried::<Vessel>(),
        &*surface.keyed::<Convoy>(),
        NAMESPACE,
        &[failure("outage", true)],
    )
    .await
    .expect("fails again");
    assert_eq!(open().await.len(), 1, "after a full fix, a new failure is told");

    // Owner decision of 2026-11-02: a credential that starts failing while the attention is
    // acknowledged begins a new episode, and the person is told again.
    acknowledge_all().await;
    reconcile_credential_refresh_attention_in(
        &*daemon.attentions(),
        &*surface.queried::<Vessel>(),
        &*surface.keyed::<Convoy>(),
        NAMESPACE,
        &[failure("outage", true)],
    )
    .await
    .expect("still failing");
    assert!(open().await.is_empty(), "acknowledged while the same credential fails");
    let forgejo = CredentialRefreshError { credential_name: Some("forgejo".to_string()), ..failure("token refused", true) };
    let both = [failure("outage", true), forgejo];
    // It starts failing after the acknowledgement.
    tokio::time::advance(Duration::from_secs(1)).await;
    reconcile_credential_refresh_attention_in(
        &*daemon.attentions(),
        &*surface.queried::<Vessel>(),
        &*surface.keyed::<Convoy>(),
        NAMESPACE,
        &both,
    )
    .await
    .expect("another starts failing");
    let told = open().await;
    assert_eq!(told.len(), 1, "a newly failing credential is told again");
    assert_eq!(told[0].reason.lines().count(), 2, "{}", told[0].reason);
    acknowledge_all().await;
    reconcile_credential_refresh_attention_in(
        &*daemon.attentions(),
        &*surface.queried::<Vessel>(),
        &*surface.keyed::<Convoy>(),
        NAMESPACE,
        &both,
    )
    .await
    .expect("both still failing");
    assert!(open().await.is_empty(), "the new episode's acknowledgement stands while both fail");
}

#[test]
fn docker_environment_metadata_decodes_non_empty_credential_scopes() {
    let repository = flotilla_resources::RepositoryKey("github.com-flotilla-org-flotilla".to_string());
    let expected = BTreeMap::from([("github-app".to_string(), BTreeSet::from([repository]))]);
    let spec = flotilla_resources::DockerEnvironmentSpec {
        image_build_ref: None,
        host_ref: "host-a".to_string(),
        image: "crew:latest".to_string(),
        declared_agent_adapters: BTreeSet::new(),
        required_agent_adapters: BTreeSet::new(),
        pull_policy: Default::default(),
        mounts: Vec::new(),
        env: BTreeMap::from([(CREDENTIAL_SCOPES_ENV.to_string(), serde_json::to_string(&expected).expect("encode credential scopes"))]),
    };

    assert_eq!(credential_scopes_from_environment(&spec).expect("decode credential scopes"), expected);
}

// #2577: misspelled mappings are diagnosed, while a valid Forge needs no checkout. Late
// declarations and config corrections clear them. The diagnosis is advisory: the heartbeat
// makes it, but the engine Host keeps only conditions that block readiness or forge
// observation (`host_import.rs`), so it is read where the heartbeat reads it.
// A host-direct vessel stands on its host's shared environment, which no one vessel holds: a
// credential failing there is told to that vessel's person.
#[tokio::test(start_paused = true)]
async fn credential_refresh_attention_reaches_a_vessel_on_a_shared_environment() {
    let temp = tempfile::tempdir().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"credential-shared-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    designate_fleet(&daemon).await;
    let surface = daemon.resource_reads();
    let engine = engine(&daemon);
    let status = ConvoyStatus {
        phase: ConvoyPhase::Active,
        workflow_snapshot: Some(flotilla_resources::WorkflowSnapshot {
            cascade: None,
            stall_nudges: Default::default(),
            supervision: None,
            exit: None,
            turn_delivery: Default::default(),
            vessels: vec![VesselRequirement::builder()
                .name("work".to_string())
                .credential_refs(BTreeSet::from(["github-app".to_string()]))
                .crew(vec![flotilla_engine_convoys_testkit::agent("coder")])
                .build()],
        }),
        ..ConvoyStatus::default()
    };
    let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("test".to_string()).build();
    let convoy = flotilla_engine_convoys_testkit::launch(
        &daemon.convoy_engine_path(),
        flotilla_engine_convoys_testkit::convoy(NAMESPACE, "shared-convoy", spec, status),
    )
    .await;
    let launch = engine.vessels.request(&convoy, "work", daemon.local_host_id().expect("local host").as_str());
    // As the host's seeding requests it: held for no vessel.
    engine_environments(&daemon).request(
        "host-direct-local",
        &EnvironmentSpec {
            host_direct: Some(HostDirectEnvironmentSpec { host_ref: "local".into(), repo_default_dir: "/tmp".into() }),
            ..Default::default()
        },
        None,
    );
    engine.vessels.ready(&launch, "host-direct-local");
    let failure = CredentialRefreshError {
        environment_ref: "host-direct-local".to_string(),
        credential_name: Some("github-app".to_string()),
        message: "credential `github-app`: revoked".to_string(),
        should_surface: true,
        first_failure_at: Some(flotilla_resources::clock::now()),
    };
    reconcile_credential_refresh_attention_in(
        &*daemon.attentions(),
        &*surface.queried::<Vessel>(),
        &*surface.keyed::<Convoy>(),
        NAMESPACE,
        &[failure],
    )
    .await
    .expect("raise attention");
    let told = daemon.attentions().open(NAMESPACE, None, None).await.expect("open attentions");
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].subject, Subject::Vessel { convoy, vessel: "work".into() });
}

#[tokio::test(start_paused = true)]
async fn daemon_forgejo_credential_mapping_heartbeat_lifecycle() {
    let temp = TempDir::new().expect("tempdir");
    credential_mapping_config(temp.path(), Some("lba"));
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    // Checkouts are the engine's; the test reads that none was made.
    engine(&daemon);
    let surface = daemon.resource_reads();
    declare_mapping_forge(&surface, NAMESPACE).await;
    let host_id = daemon.local_host_id().expect("host id").to_string();
    let profile = manual_profile(&host_id, false);
    apply_host_heartbeat(&daemon, NAMESPACE, &profile, &test_health_identity()).await.expect("heartbeat");
    let status = surface.keyed::<Host>().get(NAMESPACE, &host_id).await.expect("host").status.expect("status");
    assert!(status.ready, "an unresolved mapping must not block unrelated placement");
    let condition = daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.expect("misspelled mapping diagnosis");
    assert_eq!(condition.condition_type, "DaemonForgejoCredentials");
    assert_eq!(condition.reason, "UnresolvedForgeMappings");
    assert!(condition.message.contains("`lba`"));
    assert!(condition.message.contains(&format!("namespaces `{NAMESPACE}`")));
    assert!(!condition.blocks_readiness());

    credential_mapping_config(temp.path(), Some("lab"));
    apply_host_heartbeat(&daemon, NAMESPACE, &profile, &test_health_identity()).await.expect("corrected heartbeat");
    assert!(daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.is_none());
    assert!(surface.listed::<Checkout>().local(NAMESPACE).await.expect("checkouts").is_empty());

    surface.keyed::<Forge>().delete(NAMESPACE, "lab").await.expect("delete Forge");
    apply_host_heartbeat(&daemon, NAMESPACE, &profile, &test_health_identity()).await.expect("unresolved heartbeat");
    assert!(daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.is_some());
    declare_mapping_forge(&surface, NAMESPACE).await;
    apply_host_heartbeat(&daemon, NAMESPACE, &profile, &test_health_identity()).await.expect("late declaration heartbeat");
    assert!(daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.is_none());

    credential_mapping_config(temp.path(), Some("lba"));
    assert!(resolve_daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.expect("diagnosis").is_some());
    credential_mapping_config(temp.path(), None);
    assert!(resolve_daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.expect("removed mapping").is_none());
}

// Advisory diagnosis errors must not propagate into the heartbeat. The
// wrapper's Option result enforces that boundary even for malformed config.
#[tokio::test(start_paused = true)]
async fn daemon_forgejo_credential_mapping_errors_are_advisory_and_retry() {
    let temp = TempDir::new().expect("tempdir");
    credential_mapping_config(temp.path(), None);
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    fs::write(temp.path().join("daemon.toml"), "[credentials.forgejo\n").expect("malformed config");
    assert!(resolve_daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.is_err());
    assert!(daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.is_none());
    credential_mapping_config(temp.path(), Some("lba"));
    assert!(daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.is_some(), "later heartbeats retry the diagnosis");
}

// An unqualified host-local mapping can serve a source-addressed request whose Forge is
// declared at another home, with no local checkout. The engine keeps no namespaces, so the
// other home's declaration is the one outside this daemon's.
#[tokio::test(start_paused = true)]
async fn daemon_forgejo_credential_mapping_resolves_replica_in_another_namespace() {
    let temp = TempDir::new().expect("tempdir");
    credential_mapping_config(temp.path(), Some("lab"));
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    // Checkouts are the engine's; the test reads that none was made.
    engine(&daemon);
    assert!(daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.is_some());
    declare_mapping_forge_at_home(&daemon, "forge-authority").await;
    assert!(daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.is_none());
    assert!(daemon.resource_reads().listed::<Checkout>().local("other").await.expect("checkouts").is_empty());
}

// #2577: startup manifests must finish a pass before absence is diagnosed;
// their late Forge declarations satisfy the mapping without a checkout.
#[tokio::test(start_paused = true)]
async fn daemon_forgejo_credential_mapping_waits_for_manifest_pass() {
    let temp = TempDir::new().expect("tempdir");
    credential_mapping_config(temp.path(), Some("lab"));
    let mut config = fs::read_to_string(temp.path().join("daemon.toml")).expect("config");
    config.push_str("[manifests]\ndir = \"/test/manifests\"\nsource = \"test-source\"\nreconciler_root = \"credential-mapping-test\"\n");
    fs::write(temp.path().join("daemon.toml"), config).expect("manifest config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let surface = daemon.resource_reads();
    assert!(resolve_daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.expect("pending source").is_none());
    let roots = daemon.manifest_roots();
    let root = materialize_manifest_root(&*roots, NAMESPACE, Path::new("/test/manifests"), "test-source", "credential-mapping-test", None)
        .await
        .expect("manifest root");
    assert!(resolve_daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.expect("pending pass").is_none());
    let pass = flotilla_resources::manifest_roots::PassReport {
        revision: "r1".into(),
        complete: true,
        documents: Default::default(),
        at: flotilla_resources::clock::now(),
    };
    roots.record_pass(NAMESPACE, &root.name, pass).await.expect("completed empty pass");
    assert!(resolve_daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.expect("settled source").is_some());
    declare_mapping_forge(&surface, NAMESPACE).await;
    assert!(resolve_daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.expect("late declaration").is_none());
}

// #2577: an unrelated replica cursor cannot establish Forge absence. The
// Forge snapshot can be empty or contain the declaration after startup.
#[tokio::test(start_paused = true)]
async fn daemon_forgejo_credential_mapping_waits_for_forge_replication() {
    let temp = TempDir::new().expect("tempdir");
    credential_mapping_config(temp.path(), Some("lab"));
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
    let peer_id = NodeId::new("forge-authority");
    let peer = NodeInfo::new(peer_id.clone(), "authority");
    daemon.set_configured_peers(vec![peer.clone()]).await;
    daemon
        .publish_peer_summary(
            HostSummary::builder()
                .environment_id(EnvironmentId::host(flotilla_protocol::qualified_path::HostId::new("authority-host")))
                .host_name(flotilla_protocol::HostName::new("authority"))
                .node(peer.clone())
                .system(flotilla_protocol::SystemInfo::default())
                .providers(Vec::new())
                .build(),
        )
        .await;
    daemon.publish_peer_connection_status(&peer, PeerConnectionState::Connected).await;
    assert!(resolve_daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.expect("pending Forge replication").is_none());
    // The authority's decided log arrives, holding no Forge: its absence is settled.
    let target = daemon.decided_store();
    flotilla_provisioning_testkit::other_home_for(&target, peer_id.as_str()).replicate_to(&target);
    assert!(resolve_daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.expect("settled absence").is_some());
    // The declaration itself is a decided record: it arrives as the authority's log does.
    declare_mapping_forge_at_home(&daemon, "forge-authority").await;
    assert!(resolve_daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.expect("replicated declaration").is_none());
}

// #2577: source-addressed requests can use declarations made at another home. Exercise
// config removal/correction and declaration arrival/deletion
// in generated order, checking the invariant after every step.
// Each case starts a daemon on virtual time; hegel charges that whole scenario to generation
// time on the wall clock, which is not a generation-cost oracle. Keep the other health checks.
#[hegel::test(suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn daemon_forgejo_credential_mapping_sequences(tc: hegel::TestCase) {
    use hegel::generators as gs;
    // Empty map, typo, valid key, declaration present/absent, duplicate ops.
    let operations = (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(12)))
        .map(|_| tc.draw(gs::integers::<usize>().min_value(0).max_value(5)))
        .collect::<Vec<_>>();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    runtime.block_on(async {
        let temp = TempDir::new().expect("tempdir");
        credential_mapping_config(temp.path(), None);
        let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp.path()))).await;
        let surface = daemon.resource_reads();
        let mut key = None;
        let mut declared = false;
        let mut other_declared = false;
        for op in operations {
            match op {
                0 => key = None,
                1 => key = Some("lba"),
                2 => key = Some("lab"),
                // One Forge owns an issue service across homes: a declaration here and one at
                // another home are never both present.
                3 if !declared && !other_declared => {
                    declare_mapping_forge(&surface, NAMESPACE).await;
                    declared = true;
                }
                4 if declared => {
                    surface.keyed::<Forge>().delete(NAMESPACE, "lab").await.expect("delete Forge");
                    declared = false;
                }
                5 if !other_declared && !declared => {
                    declare_mapping_forge_at_home(&daemon, "forge-authority").await;
                    other_declared = true;
                }
                _ => {}
            }
            credential_mapping_config(temp.path(), key);
            let diagnosis = resolve_daemon_forgejo_credential_condition(&daemon, NAMESPACE).await.expect("diagnosis");
            let resolves = key == Some("lab") && (declared || other_declared);
            assert_eq!(diagnosis.is_some(), key.is_some() && !resolves);
        }
    });
}

#[tokio::test(start_paused = true)]
async fn agent_environment_is_staged_at_the_runner_writable_config_base() {
    let runner = PersistentPathRecordingRunner::default();

    let path = stage_agent_environment(&runner, Path::new("/host/state"), "export CODEX_HOME='/mounted/codex'\n")
        .await
        .expect("stage agent environment");

    assert_eq!(path, Path::new("/home/crew/flotilla/agent-environment"));
    assert_eq!(
        runner.writes.lock().expect("writes lock").as_slice(),
        &[(PathBuf::from("/home/crew/flotilla/agent-environment"), "export CODEX_HOME='/mounted/codex'\n".to_string())]
    );
    assert!(!path.starts_with("/run/flotilla"));
}

// Acceptance (#3964): a Docker crew's access layer runs on the real launch path before
// its harness starts. Its frozen skills are fetched on the controller and pushed into the
// home its binding delivers into (#3663), and the harness launches with exactly that home.
#[tokio::test(start_paused = true)]
async fn contained_claude_crew_launches_in_the_home_its_skills_were_pushed_into() {
    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"claude-skills-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let daemon = in_memory_daemon(Vec::new(), Arc::clone(&config)).await;
    let surface = daemon.resource_reads();
    surface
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
        .expect("credential declaration");
    let env_id = EnvironmentId::new("contained-claude");
    let mut spec = docker_environment_spec("host-test", BTreeSet::from(["claude-code".into()]));
    spec.docker.as_mut().expect("docker").required_agent_adapters = BTreeSet::from(["claude-code".into()]);
    engine_environments(&daemon).request(env_id.as_str(), &spec, None);
    let source = LocalSkillSource::new(temp.path(), "research");
    let (convoy, vessel) = freeze_crew(&daemon, "demo", "coder", "claude-code", vec![source.selected.clone()]).await;
    bind_account(&daemon, &convoy, "coder", "claude-max", "test@example.com").await;

    let home = flotilla_resources::account_access::requester_home(Path::new("/home/crew/flotilla"), &convoy, "coder", "claude");
    let runner: Arc<dyn CommandRunner> =
        Arc::new(CredentialInteriorRunner(DiscoveryMockRunner::builder().tool_exists("claude", true).build()));
    let bag = EnvironmentBag::new()
        .with(EnvironmentAssertion::env_var("FLOTILLA_ENVIRONMENT_ID", env_id.to_string()))
        .with(EnvironmentAssertion::binary("claude", "/usr/local/bin/claude"))
        .with(EnvironmentAssertion::binary("git", "/usr/bin/git"));
    let pool = Arc::new(FakeTerminalPool::new());
    let mut contained_registry = ProviderRegistry::new();
    contained_registry.agent_adapters = AgentAdapterRegistry::discover(&bag, Arc::clone(&runner));
    contained_registry.terminal_pools.insert(
        "fake-terminals",
        ProviderDescriptor::named(ProviderCategory::TerminalPool, "fake-terminals"),
        pool.clone(),
    );
    let cache = Arc::new(ContentCache::default());
    let handle: EnvironmentHandle = Arc::new(CachedInterior {
        inner: TestInteriorEnvironment {
            id: env_id.clone(),
            image: ImageId::new("contained-image"),
            runner: Arc::clone(&runner),
            env_vars: HashMap::from([("HOME".to_string(), "/home/crew".to_string())]),
            destroyed: Arc::new(AtomicBool::new(false)),
        },
        cache: Arc::clone(&cache),
        forwards: Arc::default(),
    });
    daemon
        .register_provisioned_environment(env_id.clone(), Arc::clone(&handle), bag.clone(), Some(Arc::new(contained_registry)))
        .expect("register");
    let credential_store = Arc::new(CredentialStore::new(
        crate::kind_reads::credential_reads(&surface),
        NAMESPACE,
        Arc::new(TestEnvVars::new([("TEST_CLAUDE_TOKEN", "oauth-secret-material")])),
        bag,
        Arc::clone(&runner),
        config.state_dir().as_path().to_path_buf(),
    ));
    let agent_material = Arc::new(test_agent_material_registry(Arc::new(TestEnvVars::new([(
        FLOTILLA_SKILLS_DIR_ENV,
        source.supply.display().to_string(),
    )]))));
    engine_environments(&daemon);
    let state = Arc::new(
        ControllerRuntimeState::new(
            Arc::clone(&daemon),
            Arc::clone(&config),
            Arc::new(ProviderRegistry::new()),
            None,
            "host-test".to_string(),
            "host-direct-host-test".to_string(),
        )
        .with_credential_store(credential_store)
        .with_agent_material(agent_material)
        .with_skill_trees(LocalSkillSource::trees(temp.path())),
    );
    state
        .provisioned_environments
        .lock()
        .await
        .insert(handle.backing_id().to_string(), super::super::environments::ActiveProvisionedEnvironment { handle });
    let spec = flotilla_resources::TerminalSessionSpec {
        env_ref: env_id.to_string(),
        role: "coder".to_string(),
        source: TerminalSessionSource::Agent {
            selector: Selector { capability: "code".to_string(), adapter: Some("claude-code".to_string()), model: None, shape: None },
            brief: flotilla_resources::TerminalBrief {
                artifact_digest: None,
                path: ".flotilla/briefs/coder.md".to_string(),
                content: "Implement the issue.".to_string(),
                copies: Vec::new(),
            },
            context: Box::new(flotilla_resources::TerminalCrewContext {
                namespace: NAMESPACE.to_string(),
                convoy: convoy.clone(),
                vessel_ref: vessel.clone(),
            }),
        },
        cwd: temp.path().display().to_string(),
        env: BTreeMap::new(),
        pool: "fake-terminals".to_string(),
    };

    TerminalControllerRuntime { state: Arc::clone(&state) }
        .ensure_session("terminal-demo-work-coder", &first_launch("terminal-demo-work-coder"), (&spec).into(), &[])
        .await
        .expect("launch");

    let ensured = pool.ensured.lock().await;
    let [launch] = ensured.as_slice() else { panic!("expected one launch") };
    let launched_home = launch.env_vars.iter().find(|(name, _)| name == "CLAUDE_CONFIG_DIR").map(|(_, home)| PathBuf::from(home));
    assert_eq!(launched_home.as_ref(), Some(&home), "launch uses the home the access layer delivered");
    assert_eq!(
        cache.linked_files(home.join("skills")),
        Some(vec![".flotilla-sources.json".to_string(), "research/SKILL.md".to_string()]),
        "the crew's frozen skills are pushed into the agent's cache and linked from that same home"
    );
    // Contract 4: the access's status shows the same home and each need's mechanism.
    let deliveries = flotilla_projections::read_projections::access_delivery_evidence(
        &*surface.listed::<flotilla_resources::AccessDelivery>(),
        state.daemon.lifecycle_reads().as_ref(),
        NAMESPACE,
        &convoy,
    )
    .await
    .expect("deliveries");
    let [delivery] = deliveries.as_slice() else { panic!("one access delivered: {deliveries:?}") };
    assert_eq!(Path::new(&delivery.home), home);
    let mechanisms = delivery.needs.iter().map(|need| (need.need.as_str(), need.mechanism.as_str())).collect::<BTreeMap<_, _>>();
    assert_eq!(mechanisms.get("home"), Some(&"agent-push"));
    assert_eq!(mechanisms.get("skills"), Some(&"agent-push"));
    // #3980: a place whose provider reports no agent connection shows none.
    assert_eq!(delivery.agent_connection, None);
}

#[tokio::test(start_paused = true)]
async fn codex_adapter_delivers_the_central_credential_in_a_writable_codex_home() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"codex-material-test\"\n").expect("daemon config");
    let home = temp.path().join("home");
    let skill_sources = write_test_skill_sources(temp.path());
    let central = home.join(".config/flotilla/credentials/codex-central/auth.json");
    fs::create_dir_all(central.parent().expect("central credential directory")).expect("central credential directory");
    fs::write(&central, "{\"tokens\":{\"access_token\":\"access-token-one\"}}").expect("central auth");
    fs::set_permissions(&central, fs::Permissions::from_mode(0o600)).expect("protect central auth");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let discovery = fake_discovery_with_provider_set(FakeDiscoveryProviders::new());
    let daemon = InProcessDaemon::new(
        Vec::new(),
        Arc::clone(&config),
        discovery,
        flotilla_protocol::HostName::new("dinghy"),
        std::sync::Arc::new(crate::peer::HostPeerOverlay::default()),
    )
    .await;
    let provider = Arc::new(CapturingFailingEnvironmentProvider { create_opts: Mutex::new(None), prepared_auth: Mutex::new(None) });
    let mut local_registry = ProviderRegistry::new();
    local_registry.environment_providers.insert(
        "docker",
        flotilla_discovery_api::ProviderDescriptor::named(flotilla_discovery_api::ProviderCategory::EnvironmentProvider, "docker"),
        Arc::clone(&provider) as Arc<dyn EnvironmentProvider>,
    );
    let credential_store = Arc::new(CredentialStore::new(
        crate::kind_reads::credential_reads(&daemon.resource_reads()),
        NAMESPACE,
        Arc::new(TestEnvVars::new([("HOME", home.display().to_string())])),
        EnvironmentBag::new(),
        Arc::new(ProcessCommandRunner),
        config.state_dir().as_path().to_path_buf(),
    ));
    let agent_material = Arc::new(test_agent_material_registry(Arc::new(TestEnvVars::new([
        ("HOME", home.display().to_string()),
        (FLOTILLA_SKILLS_DIR_ENV, skill_sources.display().to_string()),
    ]))));
    engine_environments(&daemon);
    let state = Arc::new(
        ControllerRuntimeState::new(
            daemon,
            Arc::clone(&config),
            Arc::new(local_registry),
            Some(DaemonHostPath::new("/tmp/flotilla.sock")),
            "host-test".to_string(),
            "host-direct-host-test".to_string(),
        )
        .with_environment_tools(fixed_environment_tools(config.state_dir().as_path().to_path_buf()))
        .with_credential_store(credential_store)
        .with_agent_material(agent_material),
    );
    let spec = flotilla_resources::DockerEnvironmentSpec {
        image_build_ref: None,
        host_ref: "host-test".to_string(),
        image: "contained-image".to_string(),
        declared_agent_adapters: BTreeSet::from(["codex".to_string()]),
        required_agent_adapters: BTreeSet::from(["codex".to_string()]),
        pull_policy: Default::default(),
        mounts: Vec::new(),
        env: BTreeMap::new(),
    };

    let error = DockerControllerRuntime { state: Arc::clone(&state) }
        .provision_docker("contained-work", &spec)
        .await
        .expect_err("capture provider should stop provision");

    assert_eq!(error.to_string(), "stop after capturing create options");
    let opts = provider.create_opts.lock().await.take().expect("captured create options");
    // Docker keeps the writable Codex home on the host throughout the session.
    let mount = opts
        .provisioned_mounts
        .iter()
        .find(|mount| mount.environment_path.as_path() == Path::new(CONTAINER_CODEX_HOME))
        .expect("Codex home must be a host mount");
    assert_eq!(mount.host_path.as_path(), home.join(".local/share/flotilla/agent-homes/contained-work/codex"));
    assert_eq!(mount.mode, flotilla_environment::environment::ProvisionedMountMode::Rw);
    assert!(
        opts.tools.iter().flat_map(|tool| &tool.assets).all(|asset| asset.environment_path.as_path() != Path::new(CONTAINER_CODEX_HOME)),
        "a mounted Codex home must not also be pushed"
    );
    let mut expected_tokens = vec![("CODEX_HOME".to_string(), CONTAINER_CODEX_HOME.to_string())];
    expected_tokens.extend(crew_git_identity_environment());
    assert_eq!(opts.tokens, expected_tokens);

    // Explicit mounts must not replace, contain, or hide managed agent material.
    // Exhaust the exact target, an ancestor, and a descendant at the provider seam.
    for target in [
        CONTAINER_CODEX_HOME.to_string(),
        "/tmp".to_string(),
        format!("{CONTAINER_CODEX_HOME}/auth.json"),
        format!("{CONTAINER_CODEX_HOME}/."),
        format!("/tmp/../{CONTAINER_CODEX_HOME}"),
    ] {
        let mut conflicting = spec.clone();
        conflicting.mounts.push(flotilla_resources::EnvironmentMount {
            source_path: home.display().to_string(),
            target_path: target.clone(),
            mode: flotilla_resources::EnvironmentMountMode::Rw,
        });
        let error = DockerControllerRuntime { state: Arc::clone(&state) }
            .provision_docker("contained-conflicting-mount", &conflicting)
            .await
            .expect_err("managed material is reserved");
        let expected = if target.contains("/../") {
            format!("mount target {target} must not contain parent traversal")
        } else {
            format!("mount target {} overlaps reserved agent material at {CONTAINER_CODEX_HOME}", Path::new(&target).display())
        };
        assert_eq!(error.to_string(), expected);
        assert!(provider.create_opts.lock().await.is_none(), "conflicts must fail before provider provisioning");
    }

    let mut preconfigured = spec;
    preconfigured.env.insert("CODEX_HOME".to_string(), "/image/codex".to_string());
    DockerControllerRuntime { state }
        .provision_docker("contained-preconfigured", &preconfigured)
        .await
        .expect_err("capture provider should stop provision");
    let opts = provider.create_opts.lock().await.take().expect("captured preconfigured create options");
    let mut expected_tokens = vec![("CODEX_HOME".to_string(), "/image/codex".to_string())];
    expected_tokens.extend(crew_git_identity_environment());
    assert_eq!(opts.tokens, expected_tokens);
    assert!(
        opts.provisioned_mounts.iter().all(|mount| mount.environment_path.as_path() != Path::new(CONTAINER_CODEX_HOME)),
        "a placement-provided CODEX_HOME must not be overwritten with a delivered Codex home"
    );
}

#[tokio::test(start_paused = true)]
async fn codex_credential_and_agent_material_conflict_before_container_creation() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"codex-material-conflict-test\"\n").expect("daemon config");
    let home = temp.path().join("home");
    let skills = home.join(".codex/skills/pr-shepherd");
    fs::create_dir_all(&skills).expect("skill directory");
    fs::write(skills.join("SKILL.md"), "# PR shepherd\n").expect("skill definition");
    let central = home.join(".config/flotilla/credentials/codex-central/auth.json");
    fs::create_dir_all(central.parent().expect("central credential directory")).expect("central credential directory");
    fs::write(&central, "{\"tokens\":{\"access_token\":\"access-token-one\"}}").expect("central auth");
    fs::set_permissions(&central, fs::Permissions::from_mode(0o600)).expect("protect central auth");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let discovery = fake_discovery_with_provider_set(FakeDiscoveryProviders::new());
    let daemon = InProcessDaemon::new(
        Vec::new(),
        Arc::clone(&config),
        discovery,
        flotilla_protocol::HostName::new("dinghy"),
        std::sync::Arc::new(crate::peer::HostPeerOverlay::default()),
    )
    .await;
    daemon
        .resource_reads()
        .keyed::<CredentialSpec>()
        .create(
            NAMESPACE,
            &InputMeta::builder().name("openai".to_string()).build(),
            CredentialSpecSpec {
                consumer: CredentialConsumer::Codex,
                source: CredentialSource::Env { name: "TEST_CODEX_TOKEN".into() },
                lifecycle: CredentialLifecycle::Static,
                placement: CredentialPlacementRequirements::default(),
                authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
            },
        )
        .await
        .expect("create Codex credential");
    let provider = Arc::new(CapturingFailingEnvironmentProvider { create_opts: Mutex::new(None), prepared_auth: Mutex::new(None) });
    let mut local_registry = ProviderRegistry::new();
    local_registry.environment_providers.insert(
        "docker",
        flotilla_discovery_api::ProviderDescriptor::named(flotilla_discovery_api::ProviderCategory::EnvironmentProvider, "docker"),
        Arc::clone(&provider) as Arc<dyn EnvironmentProvider>,
    );
    let env = Arc::new(TestEnvVars::new([("HOME", home.display().to_string()), ("TEST_CODEX_TOKEN", "secret".to_string())]));
    let credential_store = Arc::new(CredentialStore::new(
        crate::kind_reads::credential_reads(&daemon.resource_reads()),
        NAMESPACE,
        env.clone(),
        EnvironmentBag::new(),
        Arc::new(ProcessCommandRunner),
        config.state_dir().as_path().to_path_buf(),
    ));
    let agent_material = Arc::new(test_agent_material_registry(env));
    engine_environments(&daemon);
    let state = Arc::new(
        ControllerRuntimeState::new(
            daemon,
            Arc::clone(&config),
            Arc::new(local_registry),
            Some(DaemonHostPath::new("/tmp/flotilla.sock")),
            "host-test".to_string(),
            "host-direct-host-test".to_string(),
        )
        .with_environment_tools(fixed_environment_tools(config.state_dir().as_path().to_path_buf()))
        .with_credential_store(credential_store)
        .with_agent_material(agent_material),
    );
    let spec = flotilla_resources::DockerEnvironmentSpec {
        image_build_ref: None,
        host_ref: "host-test".to_string(),
        image: "contained-image".to_string(),
        declared_agent_adapters: BTreeSet::from(["codex".to_string()]),
        required_agent_adapters: BTreeSet::from(["codex".to_string()]),
        pull_policy: Default::default(),
        mounts: Vec::new(),
        env: BTreeMap::from([(
            CREDENTIAL_REFS_ENV.to_string(),
            serde_json::to_string(&BTreeSet::from(["openai".to_string()])).expect("encode credential refs"),
        )]),
    };

    let error = DockerControllerRuntime { state }
        .provision_docker("contained-work", &spec)
        .await
        .expect_err("two Codex-home contributors must conflict")
        .to_string();

    assert!(error.contains("CODEX_HOME"), "error must name the target key: {error}");
    assert!(error.contains("agent-material/codex codex-central"), "error must name agent material: {error}");
    assert!(error.contains("credential/codex openai"), "error must name the credential: {error}");
    assert!(provider.create_opts.lock().await.is_none(), "conflicting config must fail before creating a container");
}

#[tokio::test(start_paused = true)]
async fn an_unprovisioned_central_codex_credential_fails_before_registry_preflight() {
    let temp = TempDir::new().expect("tempdir");
    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"codex-central-missing-test\"\n").expect("daemon config");
    let home = temp.path().join("home");
    let skill_sources = write_test_skill_sources(temp.path());
    let config = Arc::new(ConfigStore::with_base(config_base));
    let discovery = fake_discovery_with_provider_set(FakeDiscoveryProviders::new());
    let daemon = InProcessDaemon::new(
        Vec::new(),
        Arc::clone(&config),
        discovery,
        flotilla_protocol::HostName::new("dinghy"),
        std::sync::Arc::new(crate::peer::HostPeerOverlay::default()),
    )
    .await;
    daemon
        .resource_reads()
        .keyed::<CredentialSpec>()
        .create(
            NAMESPACE,
            &InputMeta::builder().name("private-registry".to_string()).build(),
            CredentialSpecSpec {
                consumer: CredentialConsumer::DockerRegistry { registry: "registry.example".into(), username: "crew".into() },
                source: CredentialSource::Env { name: "TEST_REGISTRY_TOKEN".into() },
                lifecycle: CredentialLifecycle::Static,
                placement: CredentialPlacementRequirements::default(),
                authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
            },
        )
        .await
        .expect("create registry credential");
    let provider = Arc::new(CapturingFailingEnvironmentProvider { create_opts: Mutex::new(None), prepared_auth: Mutex::new(None) });
    let mut local_registry = ProviderRegistry::new();
    local_registry.environment_providers.insert(
        "docker",
        flotilla_discovery_api::ProviderDescriptor::named(flotilla_discovery_api::ProviderCategory::EnvironmentProvider, "docker"),
        Arc::clone(&provider) as Arc<dyn EnvironmentProvider>,
    );
    let registry_runner = Arc::new(RejectingRegistryRunner::default());
    let credential_store = Arc::new(CredentialStore::new(
        crate::kind_reads::credential_reads(&daemon.resource_reads()),
        NAMESPACE,
        Arc::new(TestEnvVars::new([("HOME", home.display().to_string()), ("TEST_REGISTRY_TOKEN", "registry-secret".to_string())])),
        EnvironmentBag::new(),
        registry_runner.clone(),
        config.state_dir().as_path().to_path_buf(),
    ));
    let agent_material = Arc::new(test_agent_material_registry(Arc::new(TestEnvVars::new([
        ("HOME", home.display().to_string()),
        (FLOTILLA_SKILLS_DIR_ENV, skill_sources.display().to_string()),
    ]))));
    engine_environments(&daemon);
    let state = Arc::new(
        ControllerRuntimeState::new(
            daemon,
            Arc::clone(&config),
            Arc::new(local_registry),
            Some(DaemonHostPath::new("/tmp/flotilla.sock")),
            "host-test".to_string(),
            "host-direct-host-test".to_string(),
        )
        .with_environment_tools(fixed_environment_tools(config.state_dir().as_path().to_path_buf()))
        .with_credential_store(credential_store)
        .with_agent_material(agent_material),
    );
    let spec = flotilla_resources::DockerEnvironmentSpec {
        image_build_ref: None,
        host_ref: "host-test".to_string(),
        image: "registry.example/crew:latest".to_string(),
        declared_agent_adapters: BTreeSet::from(["codex".to_string()]),
        required_agent_adapters: BTreeSet::from(["codex".to_string()]),
        pull_policy: Default::default(),
        mounts: Vec::new(),
        env: BTreeMap::from([(
            CREDENTIAL_REFS_ENV.to_string(),
            serde_json::to_string(&BTreeSet::from(["private-registry".to_string()])).expect("encode credential refs"),
        )]),
    };

    let error = DockerControllerRuntime { state }
        .provision_docker("unprovisioned-environment", &spec)
        .await
        .expect_err("a host with no central Codex login cannot provision a Codex crew");

    assert!(error.to_string().contains("codex-central/auth.json"), "the failure must name the central path: {error}");
    assert!(error.to_string().contains("not provisioned"), "the failure must say the host lacks the credential: {error}");
    assert_eq!(registry_runner.calls.load(Ordering::SeqCst), 0, "registry login and pull must not run before material is available");
    assert!(provider.create_opts.lock().await.is_none(), "provider create must not run without agent material");
    assert!(
        !config.state_dir().as_path().join("credential-runtime").exists(),
        "a failed provision must not leave a credential cache on disk"
    );
}

// #2487: the actual work-credential pass can stall after environment adoption
// while fleet health remains available, then stage the live crew's material.
#[tokio::test(start_paused = true)]
async fn slow_work_credential_phase_keeps_heartbeat_available_and_completes() {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"slow-credentials-test\"\n").expect("daemon identity");
    let config = Arc::new(ConfigStore::with_base(temp.path()));
    let daemon = in_memory_daemon(Vec::new(), config.clone()).await;
    let env_id = EnvironmentId::new("env-work");
    let status = ConvoyStatus {
        phase: ConvoyPhase::Active,
        workflow_snapshot: Some(flotilla_resources::WorkflowSnapshot {
            cascade: None,
            stall_nudges: Default::default(),
            supervision: None,
            exit: None,
            turn_delivery: Default::default(),
            vessels: vec![VesselRequirement::builder()
                .name("work".to_string())
                .credential_refs(BTreeSet::from(["work-token".to_string()]))
                .crew(vec![flotilla_engine_convoys_testkit::agent("coder")])
                .build()],
        }),
        ..ConvoyStatus::default()
    };
    let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("test".to_string()).build();
    let convoy = flotilla_engine_convoys_testkit::launch(
        &daemon.convoy_engine_path(),
        flotilla_engine_convoys_testkit::convoy(NAMESPACE, "credential-work", spec, status),
    )
    .await;
    // The work's launch and its live crew, running before this start as the last run's controller left them.
    // Written on its decided store before the runtime starts, as the runtime's engine finds them.
    let vessels = flotilla_provisioning_testkit::VesselsFixture::over_service(&daemon.decided_store());
    let vessel = vessels.request(&convoy, "work", daemon.local_host_id().expect("local host").as_str());
    vessels.ready(&vessel, env_id.as_str());
    create_credential_test_session(&runtime_terminals(&daemon), "live-crew", &vessel, env_id.as_str());
    let runtime = DaemonRuntime::start_with_options(
        daemon.clone(),
        config.clone(),
        None,
        RuntimeOptions { start_controllers: false, ..RuntimeOptions::default() },
    )
    .await
    .expect("publish initial heartbeat");
    // #2220: runtime installs the ensure controller even when background
    // loops are disabled, so explicit daemon entry points still delegate.
    assert!(daemon.reconcile_convoy_ensures_once(NAMESPACE).await.expect("installed ensure controller").is_empty());
    let surface = daemon.resource_reads();
    surface
        .keyed::<CredentialSpec>()
        .create(
            NAMESPACE,
            &empty_meta("work-token"),
            CredentialSpecSpec {
                consumer: CredentialConsumer::Claude,
                source: CredentialSource::Env { name: "TEST_WORK_TOKEN".into() },
                lifecycle: CredentialLifecycle::Issued,
                placement: CredentialPlacementRequirements::default(),
                authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
            },
        )
        .await
        .expect("credential declaration");
    let runner = Arc::new(GatedCredentialPreflight::new());
    let store = Arc::new(CredentialStore::new(
        crate::kind_reads::credential_reads(&surface),
        NAMESPACE,
        Arc::new(TestEnvVars::new([("TEST_WORK_TOKEN", "fake-test-token")])),
        EnvironmentBag::new(),
        runner.clone(),
        temp.path().to_path_buf(),
    ));
    daemon
        .register_provisioned_environment(
            env_id.clone(),
            Arc::new(TestInteriorEnvironment {
                id: env_id.clone(),
                image: ImageId::new("test-image"),
                runner: runner.clone(),
                env_vars: HashMap::new(),
                destroyed: Arc::new(AtomicBool::new(false)),
            }),
            EnvironmentBag::new(),
            Some(pooled_registry()),
        )
        .expect("adopt test environment");
    let state = Arc::new(
        ControllerRuntimeState::new(daemon.clone(), config, pooled_registry(), None, "test-host".into(), "host-direct-test".into())
            .with_credential_store(store.clone()),
    );
    let mut delivery = CredentialDelivery::new(state).expect("a credential store");
    let log = tempfile::NamedTempFile::new().expect("timing log");
    let subscriber = tracing_subscriber::fmt().json().with_ansi(false).with_writer(log.reopen().expect("writer")).finish();
    // The test uses Tokio's current-thread runtime, so the scoped dispatcher
    // covers both the spawned phase and its cancellation/drop path.
    let _logging = tracing::dispatcher::set_default(&flotilla_log_testkit::dispatch(subscriber));
    let phase_started = tokio::time::Instant::now();
    let task = tokio::spawn(async move { phase("reconcile_work_credentials", delivery.start()).await });
    tokio::time::timeout(Duration::from_secs(1), runner.entered.notified()).await.expect("work credential preflight starts");
    tokio::time::advance(Duration::from_millis(38_650)).await;
    assert!(!task.is_finished(), "credential preflight is still pending");
    let health = daemon.fleet_health_internal().await.expect("fleet health while staging is blocked");
    assert!(health.hosts.iter().any(|host| host.is_local && host.heartbeat_at.is_some()));
    let before_deadline = fs::read_to_string(log.path()).expect("phase log");
    assert!(!before_deadline.contains("daemon startup phase remains pending"), "no early warning");
    // Reach the phase deadline without depending on earlier virtual-time steps.
    tokio::time::advance(PENDING_WARNING_THRESHOLD.saturating_sub(phase_started.elapsed())).await;
    tokio::task::yield_now().await;
    assert!(!task.is_finished(), "warning leaves preflight pending");
    let health = daemon.fleet_health_internal().await.expect("fleet health after warning");
    assert!(health.hosts.iter().any(|host| host.is_local && host.heartbeat_at.is_some()));
    runner.release.add_permits(1);
    task.await.expect("reconciliation task").expect("credential staging completes");
    assert_eq!(store.tracked_work_deliveries().await.get(env_id.as_str()), Some(&BTreeSet::from(["work-token".to_string()])));
    tokio::time::advance(Duration::from_secs(120)).await;
    let records = fs::read_to_string(log.path()).expect("phase log");
    let warnings = records
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("JSON"))
        .filter(|record| record["fields"]["phase"] == "reconcile_work_credentials" && record["level"] == "WARN")
        .collect::<Vec<_>>();
    assert_eq!(warnings.len(), 1, "one warning, with no stale timer after completion");
    assert_eq!(warnings[0]["fields"]["elapsed_ms"], 60_000);
    let finish = records
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("JSON"))
        .find(|record| record["fields"]["phase"] == "reconcile_work_credentials" && record["fields"]["status"] == "completed")
        .unwrap_or_else(|| panic!("credential phase timing absent from log: {records}"));
    assert!(finish["fields"]["duration_ms"].as_f64().expect("duration") >= 38_650.0);
    runtime.shutdown().await;
}

// Credential attention reads only the convoys it may raise or clear an attention for, each by
// its name: with no vessel failing and none open, it reads no convoy, live or ended.
#[tokio::test(start_paused = true)]
async fn credential_attention_reads_only_the_convoys_it_may_tell() {
    use flotilla_engine_convoys_testkit::{land, single_agent, EngineHome};
    let home = EngineHome::open_in("home", "flotilla");
    let surface = home.reads().clone();
    // 300 landed launches and 10 live ones.
    for index in 0..310 {
        let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("workflow".into()).build();
        let launch = home.admit(&format!("history-{index}"), spec, single_agent("coder")).await;
        if index < 300 {
            land(&home.convoys.path(), &home.convoy(&launch).await).await;
        }
    }

    let failure = CredentialRefreshError {
        environment_ref: "missing".into(),
        credential_name: Some("github-app".into()),
        message: "unavailable".into(),
        should_surface: true,
        first_failure_at: None,
    };
    // The engine's attentions read no convoy either.
    flotilla_engine_messages_testkit::designate_fleet(&surface, "flotilla").await;
    let reads = Arc::new(flotilla_store::load_metrics::CallerReads::default());
    attributed(
        Arc::clone(&reads),
        super::super::credentials::reconcile_credential_refresh_attention_in(
            home.messages.primitives().as_ref(),
            &*surface.queried::<Vessel>(),
            &*surface.keyed::<Convoy>(),
            "flotilla",
            &[failure],
        ),
    )
    .await
    .expect("attention");
    let counts = reads.snapshot();
    assert_eq!(counts.get("Convoy port").map_or(0, |convoys| convoys.keyed + convoys.rows), 0, "no convoy is read: {counts:?}");
}

/// Counts each session's card readings and delivers nothing.
#[derive(Default)]
struct CountedCards(std::sync::Mutex<BTreeMap<String, u32>>);

impl CountedCards {
    fn readings(&self, session: &str) -> u32 {
        self.0.lock().expect("readings").get(session).copied().unwrap_or_default()
    }

    /// `session`'s readings once more than `after` were made and none more for a second: the
    /// passes the controller's watches woke as they opened have ended.
    async fn settled(&self, session: &str, after: u32) -> u32 {
        tokio::time::timeout(Duration::from_secs(20), async {
            let mut last = self.readings(session);
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let now = self.readings(session);
                if now > after && now == last {
                    return now;
                }
                last = now;
            }
        })
        .await
        .expect("the controller's first passes end")
    }
}

#[async_trait]
impl flotilla_capability_contract::SessionCapabilitySource for CountedCards {
    async fn credentials(&self, _: &str, _: &BTreeSet<String>) -> Result<Vec<flotilla_capability_contract::CredentialCapability>, String> {
        Ok(Vec::new())
    }

    async fn endpoints(&self, _: &str, session: &str) -> Result<BTreeMap<String, String>, String> {
        *self.0.lock().expect("readings").entry(session.to_owned()).or_default() += 1;
        Ok(BTreeMap::new())
    }
}

/// The fulfilment kind the first crew of [`RunningCards`] was placed by.
const CARDS_KIND: &str = "cards-kind";
/// The fulfilment kind the second crew of [`RunningCards`] was placed by.
const OTHER_CARDS_KIND: &str = "cards-kind-other";

/// The fulfilment kind [`CARDS_KIND`] or [`OTHER_CARDS_KIND`] is, on `host`.
fn cards_kind(host: &str) -> FulfilmentKindSpec {
    FulfilmentKindSpec {
        host_ref: host.to_owned(),
        pool: "test".to_string(),
        cost_class: Default::default(),
        grants: BTreeSet::from([flotilla_resources::FulfilmentGrant("network:scoped".to_string())]),
        idle_suspend_grace_seconds: None,
        realisation: FulfilmentRealisation::HostDirect,
    }
}

/// The credential delivery controller running over two crews, `cards-session-0` and
/// `cards-session-1`, each in a convoy and environment of its own, placed by [`CARDS_KIND`] and
/// [`OTHER_CARDS_KIND`]. The first convoy's coder is bound to an account, and its Docker
/// environment runs the image of `build`, launched and not yet built. Each card was read once
/// before the controller started.
struct RunningCards {
    daemon: Arc<InProcessDaemon>,
    source: Arc<CountedCards>,
    convoys: Vec<String>,
    build: String,
    _controller: AbortOnDropHandle<()>,
    _temp: TempDir,
}

/// Admits convoy `cards-{n}` as admission does: its placement snapshot of `kind`, then the convoy
/// placed by `kind`, its vessel, environment and running coder session `cards-session-{n}`. The
/// first convoy's environment runs the image of `build`. Returns the launch and the snapshot.
async fn admit_card_crew(daemon: &Arc<InProcessDaemon>, n: usize, kind: &str, build: &str) -> (String, String) {
    let fixture = engine(daemon);
    let host = daemon.local_host_id().expect("local host").to_string();
    let name = format!("cards-{n}");
    let snapshot = format!("placement-snapshot-cards-{n}");
    flotilla_admission::support::ensure_prepared_placement_snapshot(
        &*daemon.resource_reads().keyed::<FulfilmentKind>(),
        NAMESPACE,
        &snapshot,
        &name,
        &cards_kind(&host),
    )
    .await
    .expect("placement snapshot");
    let status = ConvoyStatus {
        phase: ConvoyPhase::Active,
        placement_decision: Some(
            PlacementDecision::builder()
                .kind(kind.to_string())
                .target_host(PlacementTargetHost { reference: CanonicalHostId::resolved(host.clone()), display_name: host.clone() })
                .build(),
        ),
        workflow_snapshot: Some(flotilla_resources::WorkflowSnapshot {
            cascade: None,
            stall_nudges: Default::default(),
            supervision: None,
            exit: None,
            turn_delivery: Default::default(),
            vessels: vec![VesselRequirement::builder()
                .name("work".to_string())
                .crew(vec![flotilla_engine_convoys_testkit::agent("coder")])
                .build()],
        }),
        ..ConvoyStatus::default()
    };
    let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("test".to_string()).build();
    let launch = admit_convoy(daemon, flotilla_engine_convoys_testkit::convoy(NAMESPACE, &name, spec, status)).await;
    let vessel = fixture.vessels.request(&launch, "work", &host);
    let environment = format!("cards-env-{n}");
    let spec = if n == 0 {
        let mut spec = docker_environment_spec(&host, BTreeSet::new());
        spec.docker.as_mut().expect("docker").image_build_ref = Some(build.to_owned());
        spec
    } else {
        EnvironmentSpec {
            host_direct: Some(HostDirectEnvironmentSpec { host_ref: "local".into(), repo_default_dir: "/tmp".into() }),
            ..Default::default()
        }
    };
    engine_environments(daemon).request(&environment, &spec, Some(&vessel));
    fixture.vessels.ready(&vessel, &environment);
    create_credential_test_session(&fixture.terminals, &format!("cards-session-{n}"), &vessel, &environment);
    (launch, snapshot)
}

impl RunningCards {
    async fn start() -> Self {
        let temp = TempDir::new().expect("tempdir");
        fs::write(temp.path().join("daemon.toml"), "machine_id = \"capability-cards-test\"\n").expect("daemon config");
        let config = Arc::new(ConfigStore::with_base(temp.path()));
        let daemon = in_memory_daemon(Vec::new(), Arc::clone(&config)).await;
        designate_fleet(&daemon).await;
        let fixture = engine(&daemon);
        let host = daemon.local_host_id().expect("local host").to_string();
        for kind in [CARDS_KIND, OTHER_CARDS_KIND] {
            daemon
                .resource_reads()
                .keyed::<FulfilmentKind>()
                .create(NAMESPACE, &empty_meta(kind), cards_kind(&host))
                .await
                .expect("fulfilment kind");
        }
        fixture.image_builds.host("builder", "amd64");
        let build = fixture.image_builds.put(&flotilla_provisioning_testkit::image_build_spec());
        let mut convoys = Vec::new();
        for (n, kind) in [CARDS_KIND, OTHER_CARDS_KIND].into_iter().enumerate() {
            convoys.push(admit_card_crew(&daemon, n, kind, &build).await.0);
        }
        bind_account(&daemon, &convoys[0], "coder", "claude-max", "a@example.com").await;
        let source = Arc::new(CountedCards::default());
        daemon.set_session_capability_source(Arc::clone(&source) as Arc<dyn flotilla_capability_contract::SessionCapabilitySource>).await;
        daemon.refresh_capability_cards(NAMESPACE, &CardScope::every()).await.expect("the cards' first reading");
        let store = Arc::new(CredentialStore::new(
            crate::kind_reads::credential_reads(&daemon.resource_reads()),
            NAMESPACE,
            Arc::new(TestEnvVars::default()),
            EnvironmentBag::new(),
            Arc::new(ProcessCommandRunner),
            temp.path().to_path_buf(),
        ));
        let state = Arc::new(
            ControllerRuntimeState::new(
                Arc::clone(&daemon),
                config,
                pooled_registry(),
                None,
                "test-host".to_string(),
                "host-direct-test".to_string(),
            )
            .with_credential_store(store),
        );
        let mut delivery = CredentialDelivery::new(Arc::clone(&state)).expect("a credential store");
        delivery.start().await.expect("nothing to deliver");
        let controller = AbortOnDropHandle::new(tokio::spawn(delivery.run(state.controller_metrics.for_kind("CredentialDelivery"))));
        Self { daemon, source, convoys, build, _controller: controller, _temp: temp }
    }

    /// The body of the open capability Message to convoy `n`'s coder that names `text`.
    async fn card_naming(&self, n: usize, text: &str) -> String {
        let receiver = flotilla_resources::crew_role_address(NAMESPACE, &self.convoys[n], "work", "coder");
        let primitives = self.daemon.message_primitives();
        let inbox = primitives.inbox_for(NAMESPACE, &receiver).await.expect("the coder's inbox");
        let capabilities = primitives.roles(NAMESPACE).await.expect("fleet roles").system_sender("system:capabilities");
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let open = primitives.open_in(&inbox).expect("the coder's messages");
                if let Some(body) = open.into_iter().find_map(|(_, message)| {
                    let body = flotilla_engine_messages::view::body_text(message.spec().body.value());
                    (Some(&message.spec().sender) == capabilities.as_ref() && body.contains(text)).then_some(body)
                }) {
                    return body;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("a capability Message naming {text} reaches convoy {n}'s coder"))
    }
}

// Behaviour: rebinding a convoy's account refreshes that convoy's running crew's card, with no
// other event, and no other convoy's.
#[tokio::test(start_paused = true)]
async fn a_rebind_reaches_a_running_sessions_card_with_no_other_event() {
    let cards = RunningCards::start().await;
    let other = cards.source.settled("cards-session-1", 1).await;
    let now = flotilla_schema::Timestamp::from_datetime(&(flotilla_resources::clock::now() + chrono::Duration::seconds(1)));
    let reopened = super::launch_support::pending_binding(&cards.convoys[0], "coder", "claude-b", "b@example.com", now);
    cards.daemon.account_records().rebind(NAMESPACE, reopened, None, now).await.expect("rebind");

    let card = cards.card_naming(0, "credential `claude-b` (account b@example.com)").await;
    assert!(!card.contains("claude-max"), "{card}");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(cards.source.readings("cards-session-1"), other, "the other convoy's card is not read again");
}

// Behaviour: a change to the grants of the fulfilment kind a crew was placed by reaches its
// running card, with no other event, and no card of a crew placed by another kind.
#[tokio::test(start_paused = true)]
async fn a_fulfilment_kinds_grants_reach_a_running_sessions_card_with_no_other_event() {
    let cards = RunningCards::start().await;
    cards.source.settled("cards-session-0", 1).await;
    let other = cards.source.settled("cards-session-1", 1).await;
    let kinds = cards.daemon.resource_reads().listed::<FulfilmentKind>();
    let kind = kinds.get(NAMESPACE, CARDS_KIND).await.expect("fulfilment kind");
    let mut spec = kind.spec.clone();
    spec.grants.insert(flotilla_resources::FulfilmentGrant("network:host".to_string()));
    kinds.update(NAMESPACE, &InputMeta::from(&kind.metadata), &kind.metadata.resource_version, spec).await.expect("grant host networking");

    cards.card_naming(0, "You can use host networking and its available egress.").await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(cards.source.readings("cards-session-1"), other, "a card of another kind is not read again");
}

// Behaviour: admitting a convoy and tearing it down, which write and delete its placement
// snapshot, read only that convoy's card: the running crews of the other convoys are not read
// again. (d11 finding 2: each admission and teardown re-read every card, one after another.)
#[tokio::test(start_paused = true)]
async fn admitting_and_tearing_down_a_convoy_reads_only_its_cards() {
    let cards = RunningCards::start().await;
    let first = cards.source.settled("cards-session-0", 1).await;
    let second = cards.source.settled("cards-session-1", 1).await;

    let (_, snapshot) = admit_card_crew(&cards.daemon, 2, CARDS_KIND, &cards.build).await;
    let admitted = cards.source.settled("cards-session-2", 0).await;
    // Its release, at teardown, deletes its placement snapshot.
    cards.daemon.resource_reads().keyed::<FulfilmentKind>().delete(NAMESPACE, &snapshot).await.expect("release the placement snapshot");
    tokio::time::sleep(Duration::from_secs(2)).await;

    assert!(admitted >= 1, "the admitted convoy's card is read");
    assert_eq!(cards.source.readings("cards-session-0"), first, "another convoy's card is not read again");
    assert_eq!(cards.source.readings("cards-session-1"), second, "another convoy's card is not read again");
}

// Behaviour: an image build becoming built reaches the running card of a crew on its image, with
// no other event: the card lists the image's verified tools. A crew on no image is not read again.
#[tokio::test(start_paused = true)]
async fn a_built_image_reaches_a_running_sessions_card_with_no_other_event() {
    let cards = RunningCards::start().await;
    cards.source.settled("cards-session-0", 1).await;
    let other = cards.source.settled("cards-session-1", 1).await;
    engine(&cards.daemon).image_builds.finish(&cards.build, flotilla_provisioning_testkit::Ending::Ready("sha256:built"));

    cards.card_naming(0, "Verified tools and runtimes: tool:verified.").await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(cards.source.readings("cards-session-1"), other, "a card on no image is not read again");
}

// Behaviour: the build of an image no crew runs reaches no card: its launch and its becoming built
// read no running crew's card again, neither the one on another image nor the one on none.
#[tokio::test(start_paused = true)]
async fn an_unrelated_images_build_reads_no_card() {
    let cards = RunningCards::start().await;
    let first = cards.source.settled("cards-session-0", 1).await;
    let second = cards.source.settled("cards-session-1", 1).await;
    let builds = &engine(&cards.daemon).image_builds;
    let mut spec = flotilla_provisioning_testkit::image_build_spec();
    spec.layers[0].version = "2".into();
    spec.identity = flotilla_resources::image_identity(&spec.layers);
    let unrelated = builds.put(&spec);
    assert_ne!(unrelated, cards.build, "a build of another image");
    builds.finish(&unrelated, flotilla_provisioning_testkit::Ending::Ready("sha256:unrelated"));
    tokio::time::sleep(Duration::from_secs(2)).await;

    assert_eq!(cards.source.readings("cards-session-0"), first, "a card on another image is not read again");
    assert_eq!(cards.source.readings("cards-session-1"), second, "a card on no image is not read again");
}

// Behaviour: a launch whose card could not be rendered gets its card at the next credential pass,
// whatever woke it: here a binding of the other convoy's crew.
#[tokio::test(start_paused = true)]
async fn a_launch_whose_card_failed_gets_it_at_the_next_pass() {
    let cards = RunningCards::start().await;
    cards.source.settled("cards-session-1", 1).await;
    // What a launch does when its card does not render: it marks the card to try again, and
    // observes the advisory card its brief carries.
    cards.daemon.retry_capability_card(NAMESPACE, "cards-session-0");
    cards
        .daemon
        .observe_launch_capability_card(NAMESPACE, "cards-session-0", "Capabilities are currently unavailable.")
        .await
        .expect("the launch observes its card");
    let read = cards.source.settled("cards-session-0", 0).await;

    bind_account(&cards.daemon, &cards.convoys[1], "coder", "claude-max", "a@example.com").await;

    tokio::time::timeout(Duration::from_secs(10), async {
        while cards.source.readings("cards-session-0") == read {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the failed launch's card is read at the next pass");
    cards.card_naming(0, "credential `claude-max` (account a@example.com)").await;
}

// Behaviour: a convoy's change after admission refreshes no card, and reads no card's convoy: what
// a card reads of its convoy is frozen at admission. The change here is a subject linked through
// the Convoy path, after the crew's launch rendered its card.
#[tokio::test(start_paused = true)]
async fn a_convoy_change_refreshes_no_card() {
    let cards = RunningCards::start().await;
    cards.source.settled("cards-session-0", 1).await;
    cards
        .daemon
        .observe_launch_capability_card(NAMESPACE, "cards-session-0", "the card the launch rendered")
        .await
        .expect("the launch observes its card");
    let read = cards.source.settled("cards-session-0", 0).await;

    let convoy = cards.daemon.resource_reads().keyed::<Convoy>().get(NAMESPACE, &cards.convoys[0]).await.expect("convoy");
    let subject = flotilla_protocol::Subject {
        kind: flotilla_protocol::SubjectKind::ChangeRequest,
        source: flotilla_protocol::IssueSource { service: "github.com".into(), scope: "flotilla-org/flotilla".into() },
        id: "1".into(),
    };
    let path = cards.daemon.convoy_engine_path();
    path.link(&convoy, &subject, flotilla_resources::SubjectDiscoverySource::Operator, "operator").await.expect("link a subject");
    let linked = cards.daemon.resource_reads().keyed::<Convoy>().get(NAMESPACE, &cards.convoys[0]).await.expect("convoy");
    assert_ne!(linked.metadata.resource_version, convoy.metadata.resource_version, "the convoy changed");

    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(cards.source.readings("cards-session-0"), read, "no card of the changed convoy is read again");
}
