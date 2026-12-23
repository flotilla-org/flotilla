use super::seed::past_unreadable;
use super::*;
use flotilla_provisioning_testkit::EngineReads;
use flotilla_resources::{definition_provenance::SEEDING_MANAGER, FulfilmentGrant, PlacementImageSource};
use flotilla_schema::KindCode;

// A kind whose host ref is this host's display name is this host's: it receives the host's facts.
// One whose display name is shared by two hosts is neither's, and does not block the others.
#[tokio::test(start_paused = true)]
async fn display_name_kind_host_refs_receive_this_hosts_facts() {
    let host_id = "b2aac222-host-id";
    let home = EngineReads::open_in(host_id, NAMESPACE);
    // This daemon's own Host, and two SSH hosts it owns that share a display name.
    let hosts = flotilla_provisioning::engine::hosts::EngineHosts::open(
        Arc::clone(&home.service),
        host_id.to_string(),
        Arc::new(flotilla_store_testkit::PausedClock::start()),
    )
    .expect("this home's hosts");
    let hosts: &dyn flotilla_resources::engine_records::KindRecords<Host> = &hosts;
    hosts
        .apply(
            host_id,
            None,
            &Default::default(),
            &Default::default(),
            &HostSpec { display_name: "udder".into(), connection: Default::default(), ..HostSpec::default() },
        )
        .await
        .expect("seed host");
    for name in ["collision-a", "collision-b"] {
        let connection = flotilla_resources::HostConnection::SshHost { owning_daemon: host_id.to_string(), destination: name.to_string() };
        hosts
            .apply(
                name,
                None,
                &Default::default(),
                &Default::default(),
                &HostSpec { display_name: "collision".into(), connection, ..HostSpec::default() },
            )
            .await
            .expect("seed ambiguous host");
    }
    let host_direct = |host_ref: &str| {
        FulfilmentKindSpec::builder()
            .host_ref(host_ref.into())
            .pool("cleat".into())
            .grants(BTreeSet::from([FulfilmentGrant::platform("linux".into())]))
            .realisation(FulfilmentRealisation::HostDirect)
            .build()
    };
    let legacy_kind = host_direct("udder");
    let kinds = home.keyed::<FulfilmentKind>();
    kinds.create(NAMESPACE, &empty_meta("direct-udder"), legacy_kind).await.expect("seed legacy kind");
    kinds.create(NAMESPACE, &empty_meta("a-collision"), host_direct("collision")).await.expect("seed ambiguous kind");
    let previous = BTreeMap::from([(
        "direct-udder".to_string(),
        FulfilmentFacts { observed_at: flotilla_resources::clock::now(), ..FulfilmentFacts::default() },
    )]);
    let runner = Arc::new(DiscoveryMockRunner::builder().build());
    let facts = observe_fulfilment_facts(
        &FulfilmentReads::of(&home, home.lifecycle()),
        NAMESPACE,
        host_id,
        &["cleat".to_string()],
        &previous,
        FulfilmentProbeContext {
            providers: &detection_registry(runner.clone()),
            images: None,
            runner: runner.as_ref(),
            env: &TestEnvVars::new([("FLOTILLA_PROBE_MODELS", "")]),
            scratch: Path::new("/tmp/flotilla-probe-test"),
            observation: &Default::default(),
            harnesses: &flotilla_agent::adapter::built_in_harnesses(&TestEnvVars::default()).collect::<Vec<_>>(),
            pinned_harnesses: &Default::default(),
            listings: &mut ProbeListings::default(),
        },
        &mut ModelProbeState::default(),
    )
    .await
    .expect("observe legacy kind");
    assert!(facts.contains_key("direct-udder"), "display-name kind must receive host facts");
    assert!(!facts.contains_key("a-collision"), "ambiguous kind must not block healthy facts");
}

#[tokio::test(start_paused = true)]
async fn startup_registration_is_idempotent_and_discovers_existing_clone() {
    let temp = TempDir::new().expect("tempdir");
    let git_repo =
        TestGitRepo::init(temp.path().join("repo")).with_initial_commit().with_origin("git@github.com:flotilla-org/flotilla.git");
    let repo = git_repo.path().to_path_buf();

    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"startup-registration-idempotent-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    config.add_observation_root(&ExecutionEnvironmentPath::new(&repo)).expect("persist observation root");
    let daemon = in_memory_daemon(vec![repo.clone()], Arc::clone(&config)).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let profile = manual_profile(&host_id, false);

    register_startup(&daemon, NAMESPACE, &profile).await.expect("first startup registration should succeed");
    register_startup(&daemon, NAMESPACE, &profile).await.expect("second startup registration should succeed");

    let reads = daemon.resource_reads();
    let environments = engine_environments(&daemon);
    let kinds = reads.keyed::<FulfilmentKind>();

    assert!(reads.keyed::<Host>().get(NAMESPACE, &host_id).await.is_ok(), "host resource should exist");
    assert!(
        environments.environments.find(&format!("host-direct-{host_id}")).expect("read").is_some(),
        "host-direct environment should exist"
    );
    assert!(kinds.get(NAMESPACE, &format!("host-direct-{host_id}")).await.is_ok(), "host-direct kind should exist");

    let clone_name = format!(
        "clone-{}",
        clone_key(
            &flotilla_resources::canonicalize_repo_url("https://github.com/flotilla-org/flotilla.git").expect("canonical url"),
            &format!("host-direct-{host_id}")
        )
    );
    // Requested once, through the clone port, however often startup runs.
    let held = environments.reads.clones().expect("clones").get(&clone_name, None).expect("read").expect("discovered clone held");
    assert_eq!(flotilla_resources::clone_records::launched(&held.name), clone_name);
    assert_eq!(held.spec.url, "git@github.com:flotilla-org/flotilla.git");
    assert!(held.discovered, "startup discovery requests the clone as discovered");
}

fn host_direct_kind_spec(profile: &LocalProvisioningProfile, platform: &str) -> FulfilmentKindSpec {
    FulfilmentKindSpec {
        host_ref: profile.host_id.clone(),
        pool: profile.host_direct_pool.clone().expect("profile has a pool"),
        cost_class: Default::default(),
        grants: BTreeSet::from([
            FulfilmentGrant::platform(platform.to_string()),
            FulfilmentGrant::host_account_reach(),
            FulfilmentGrant::network("host".to_string()),
        ]),
        idle_suspend_grace_seconds: None,
        realisation: FulfilmentRealisation::HostDirect,
    }
}

fn docker_kind_spec(profile: &LocalProvisioningProfile) -> FulfilmentKindSpec {
    FulfilmentKindSpec {
        host_ref: profile.host_id.clone(),
        pool: profile.docker_pool.clone(),
        cost_class: Default::default(),
        grants: BTreeSet::from([FulfilmentGrant::platform("linux".to_string()), FulfilmentGrant::network("scoped".to_string())]),
        idle_suspend_grace_seconds: None,
        realisation: FulfilmentRealisation::DockerPerVessel { image: Some(PlacementImageSource::Literal("ubuntu:24.04".into())) },
    }
}

fn seeded_labels() -> BTreeMap<String, String> {
    BTreeMap::from([(MANAGED_BY_LABEL.to_string(), SEEDING_MANAGER.to_string())])
}

// Seeding writes this host's kinds directly, labelled as seeding's.
#[tokio::test(start_paused = true)]
async fn seeding_writes_host_direct_and_docker_kinds() {
    let home = EngineReads::open_in("host-test", NAMESPACE);
    let profile = manual_profile("host-test", true);
    let kinds = home.keyed::<FulfilmentKind>();
    ensure_default_kinds(&*kinds, NAMESPACE, &profile, "macos").await.expect("seed kinds");

    let direct = kinds.get(NAMESPACE, &profile.host_direct_policy_name()).await.expect("host-direct kind");
    assert_eq!(profile.host_direct_policy_name(), "host-direct-host-test");
    assert_eq!(direct.spec, host_direct_kind_spec(&profile, "macos"));
    assert_eq!(direct.metadata.labels, seeded_labels());
    let docker = kinds.get(NAMESPACE, &profile.docker_policy_name()).await.expect("docker kind");
    assert_eq!(profile.docker_policy_name(), "docker-on-host-test");
    assert_eq!(docker.spec, docker_kind_spec(&profile));
    assert_eq!(docker.metadata.labels, seeded_labels());
}

#[tokio::test(start_paused = true)]
async fn kind_seeding_keeps_operator_grants_and_corrects_owned_drift() {
    let home = EngineReads::open_in("host-test", NAMESPACE);
    let profile = manual_profile("host-test", false);
    let operator_grants = BTreeSet::from([
        FulfilmentGrant::platform("windows".to_string()),
        FulfilmentGrant::network("host".to_string()),
        FulfilmentGrant::toolchain("rust".to_string()),
    ]);
    let kinds = home.keyed::<FulfilmentKind>();
    {
        ensure_default_kinds(&*kinds, NAMESPACE, &profile, "linux").await.expect("initial seeding should succeed");

        let seeded = kinds.get(NAMESPACE, &profile.host_direct_policy_name()).await.expect("seeded host-direct kind");
        kinds
            .update(
                NAMESPACE,
                &InputMeta::from(&seeded.metadata),
                &seeded.metadata.resource_version,
                FulfilmentKindSpec {
                    host_ref: "operator-edited-host".to_string(),
                    pool: "operator-edited-pool".to_string(),
                    cost_class: flotilla_resources::FulfilmentCostClass::Metered,
                    grants: operator_grants,
                    idle_suspend_grace_seconds: None,
                    realisation: FulfilmentRealisation::DockerPerVessel { image: None },
                },
            )
            .await
            .expect("operator kind apply should succeed");
    }

    ensure_default_kinds(&*kinds, NAMESPACE, &profile, "linux").await.expect("re-seeding should succeed");

    let reconciled = kinds.get(NAMESPACE, &profile.host_direct_policy_name()).await.expect("reconciled host-direct kind");
    assert_eq!(reconciled.spec.host_ref, profile.host_id, "seeding asserts its host");
    assert_eq!(Some(reconciled.spec.pool), profile.host_direct_pool, "seeding asserts the discovered terminal pool");
    assert_eq!(reconciled.spec.realisation, FulfilmentRealisation::HostDirect, "seeding asserts the realisation");
    assert_eq!(reconciled.spec.cost_class, flotilla_resources::FulfilmentCostClass::Metered, "the operator's cost class survives");
    assert_eq!(
        reconciled.spec.grants,
        BTreeSet::from([
            FulfilmentGrant::platform("linux".to_string()),
            FulfilmentGrant::network("host".to_string()),
            FulfilmentGrant::toolchain("rust".to_string()),
        ]),
        "operator grants survive while the platform is the host's"
    );
    assert_eq!(reconciled.metadata.labels, seeded_labels());

    ensure_default_kinds(&*kinds, NAMESPACE, &profile, "linux").await.expect("steady-state seeding should succeed");
    let steady = kinds.get(NAMESPACE, &profile.host_direct_policy_name()).await.expect("steady host-direct kind");
    assert_eq!(steady.metadata.resource_version, reconciled.metadata.resource_version, "steady seeding must not rewrite the kind");
}

#[tokio::test(start_paused = true)]
async fn kind_seeding_refreshes_platform_and_adopts_unlabelled_kinds() {
    let home = EngineReads::open_in("host-test", NAMESPACE);
    let profile = manual_profile("host-test", true);
    let kinds = home.keyed::<FulfilmentKind>();
    let mut stale_docker = docker_kind_spec(&profile);
    stale_docker.realisation =
        FulfilmentRealisation::DockerPerVessel { image: Some(PlacementImageSource::Literal("operator/image:1".into())) };
    stale_docker.grants.insert(FulfilmentGrant::gpu());
    kinds.create(NAMESPACE, &empty_meta(&profile.docker_policy_name()), stale_docker).await.expect("unlabelled docker kind");

    ensure_default_kinds(&*kinds, NAMESPACE, &profile, "macos").await.expect("seed on macos");
    ensure_default_kinds(&*kinds, NAMESPACE, &profile, "linux").await.expect("seed on linux");

    let direct = kinds.get(NAMESPACE, &profile.host_direct_policy_name()).await.expect("host-direct kind");
    assert_eq!(direct.spec, host_direct_kind_spec(&profile, "linux"), "the platform grant follows the host's platform");
    let docker = kinds.get(NAMESPACE, &profile.docker_policy_name()).await.expect("docker kind");
    let mut expected = docker_kind_spec(&profile);
    expected.grants.insert(FulfilmentGrant::gpu());
    assert_eq!(docker.spec, expected, "seeding owns the Docker realisation and keeps the operator's grant");
    assert_eq!(docker.metadata.labels, seeded_labels(), "seeding adopts the unlabelled kind");
}

#[tokio::test(start_paused = true)]
async fn kind_seeding_leaves_kind_managed_elsewhere_untouched() {
    let home = EngineReads::open_in("host-test", NAMESPACE);
    let profile = manual_profile("host-test", false);
    let kinds = home.keyed::<FulfilmentKind>();
    let mut manifest_spec = host_direct_kind_spec(&profile, "windows");
    manifest_spec.host_ref = "manifest-host".to_string();
    manifest_spec.pool = "manifest-pool".to_string();
    // Stamped as the manifest reconciler writes it.
    let mut meta = empty_meta_with_labels(
        &profile.host_direct_policy_name(),
        BTreeMap::from([(MANAGED_BY_LABEL.to_string(), "manifest".to_string())]),
    );
    {
        use flotilla_resources::definition_provenance::{
            MANIFEST_PATH_ANNOTATION, MANIFEST_RECONCILER_ROOT_ANNOTATION, MANIFEST_REVISION_ANNOTATION, MANIFEST_SOURCE_ANNOTATION,
        };
        meta.annotations.extend([
            (MANIFEST_RECONCILER_ROOT_ANNOTATION.to_string(), "host-test".to_string()),
            (MANIFEST_SOURCE_ANNOTATION.to_string(), "ops".to_string()),
            (MANIFEST_PATH_ANNOTATION.to_string(), "kinds.yaml".to_string()),
            (MANIFEST_REVISION_ANNOTATION.to_string(), "revision-1".to_string()),
        ]);
    }
    let manifest = kinds.create(NAMESPACE, &meta, manifest_spec.clone()).await.expect("manifest-managed kind should exist");

    ensure_default_kinds(&*kinds, NAMESPACE, &profile, "linux").await.expect("seeding should tolerate managed collision");

    let unchanged = kinds.get(NAMESPACE, &profile.host_direct_policy_name()).await.expect("manifest-managed kind should remain");
    assert_eq!(unchanged.spec, manifest_spec);
    assert_eq!(unchanged.metadata.resource_version, manifest.metadata.resource_version, "seeding must not rewrite a managed kind");
}

#[tokio::test(start_paused = true)]
async fn startup_registration_skips_repos_without_origin_and_gates_docker_kind() {
    let temp = TempDir::new().expect("tempdir");
    let git_repo = TestGitRepo::init(temp.path().join("repo-no-origin"));
    let repo = git_repo.path().to_path_buf();

    let config_base = temp.path().join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"startup-registration-no-origin-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    config.add_observation_root(&ExecutionEnvironmentPath::new(&repo)).expect("persist observation root");
    let daemon = in_memory_daemon(vec![repo.clone()], Arc::clone(&config)).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();

    register_startup(&daemon, NAMESPACE, &manual_profile(&host_id, false)).await.expect("startup registration should succeed");

    let reads = daemon.resource_reads();
    let kinds = reads.keyed::<FulfilmentKind>();
    assert!(
        daemon.lifecycle_reads().clones().expect("clones").here().expect("clone list").is_empty(),
        "repo without origin should not create a discovered clone"
    );
    assert!(
        kinds.get(NAMESPACE, &format!("docker-on-{host_id}")).await.is_err(),
        "docker kind should be absent when docker capability is false"
    );

    let temp2 = TempDir::new().expect("tempdir");
    let config2_base = temp2.path().join("config");
    fs::create_dir_all(&config2_base).expect("config directory");
    fs::write(config2_base.join("daemon.toml"), "machine_id = \"startup-registration-no-origin-test-2\"\n").expect("daemon config");
    let config2 = Arc::new(ConfigStore::with_base(config2_base));
    let daemon2 = in_memory_daemon(Vec::new(), Arc::clone(&config2)).await;
    let host_id2 = daemon2.local_host_id().expect("local host id").to_string();
    register_startup(&daemon2, NAMESPACE, &manual_profile(&host_id2, true))
        .await
        .expect("startup registration with docker capability should succeed");
    let kinds2 = daemon2.resource_reads().keyed::<FulfilmentKind>();
    assert!(
        kinds2.get(NAMESPACE, &format!("docker-on-{host_id2}")).await.is_ok(),
        "docker kind should be created when docker capability is true"
    );
}

// A host with `fearnought` on its PATH grants its host-direct kind `tool:fearnought`, so
// admission places a role fed to Fearnought there; once the host loses it, seeding withdraws
// the grant, as it owns the platform's.
#[tokio::test(start_paused = true)]
async fn seeding_grants_fearnought_while_the_host_has_it() {
    let home = EngineReads::open_in("host-test", NAMESPACE);
    let kinds = home.keyed::<FulfilmentKind>();
    let grant = FulfilmentGrant(flotilla_protocol::agent_choice::FEARNOUGHT_NEED.to_owned());
    let with = LocalProvisioningProfile { fearnought: true, ..manual_profile("host-test", false) };
    ensure_default_kinds(&*kinds, NAMESPACE, &with, "linux").await.expect("seed kinds");
    let direct = kinds.get(NAMESPACE, &with.host_direct_policy_name()).await.expect("host-direct kind");
    assert!(direct.spec.grants.contains(&grant), "{:?}", direct.spec.grants);

    let without = LocalProvisioningProfile { fearnought: false, ..with };
    ensure_default_kinds(&*kinds, NAMESPACE, &without, "linux").await.expect("seed kinds again");
    let direct = kinds.get(NAMESPACE, &without.host_direct_policy_name()).await.expect("host-direct kind");
    assert!(!direct.spec.grants.contains(&grant), "{:?}", direct.spec.grants);
}

/// Reads of an engine that holds one ManifestRoot, which does not read.
struct UnreadRoot(flotilla_resources::unreadable::UnreadableRecord);

impl LifecycleReads for UnreadRoot {
    fn home(&self) -> Result<&str, String> {
        Ok(&self.0.home)
    }

    fn try_reading(
        &self,
        _: flotilla_resources::lifecycle_reads::ProvisioningKind,
        _: &str,
        _: Option<&str>,
    ) -> Result<Option<flotilla_protocol::LifecycleReading>, String> {
        Ok(None)
    }

    fn unreadable(&self, kinds: &[KindCode]) -> Result<Vec<flotilla_resources::unreadable::UnreadableRecord>, String> {
        Ok(kinds.contains(&self.0.code).then(|| self.0.clone()).into_iter().collect())
    }
}

// Behaviour (#5339): the start goes on past a record its step needs that does not read, and stops
// at every other failure of that step.
#[test]
fn the_start_goes_on_only_past_an_unreadable_record_of_the_steps_own_kinds() {
    let root_code = flotilla_provisioning::engine::manifest_root::code();
    let root = flotilla_resources::unreadable::UnreadableRecord {
        code: root_code,
        kind: "ManifestRoot".into(),
        name: "manifest-old".into(),
        home: "home".into(),
        reason: "column state: unknown code \"zz\"".into(),
        column: Some("state".into()),
        value: Some("zz".into()),
        created_at: None,
        texts: Default::default(),
        sets: Default::default(),
    };
    let refusal = format!("retire: {root}");
    let reads = UnreadRoot(root);
    let after = |kinds: &[KindCode], error: &str| past_unreadable(&reads, kinds, "retire", Err(error.to_owned()));
    assert_eq!(after(&[root_code], &refusal), Ok(()));
    assert_eq!(
        after(&own_kinds(&flotilla_resources::lifecycle_reads::NoLifecycleReads), &refusal),
        Err(refusal.clone()),
        "a kind the step may not go on without"
    );
    assert_eq!(after(&[root_code], "the store is full"), Err("the store is full".to_owned()));
}
