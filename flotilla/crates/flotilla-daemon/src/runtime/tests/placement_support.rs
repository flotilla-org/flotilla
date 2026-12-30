use super::*;
use flotilla_resources::convoy_reads;

/// Sends everything `source`'s decided store holds of its own home to `target`'s, as its log
/// arrives at a peer.
pub(super) fn replicate_decided_store(source: &InProcessDaemon, target: &InProcessDaemon) {
    let from = source.decided_store();
    let to = target.decided_store();
    flotilla_provisioning_testkit::replicate_home(&from, source.node_id().as_str(), &to);
}

/// One round of each daemon's engine home to the other, as their followers receive them.
pub(super) async fn bridge_runtime_resource_stores(first: &InProcessDaemon, second: &InProcessDaemon) {
    follow_engine_home(first, second).await;
    follow_engine_home(second, first).await;
}

/// One round of `from`'s engine home after what `to` holds of it, as a peer's follower receives
/// it: the engine Convoys, clones and checkouts `from` decided reach `to`. As a production round,
/// it runs on a blocking thread, since it reads and writes the stores, and is served only once
/// the home's log has passed the follower's cursor; the bridge runs every few milliseconds beside
/// both daemons' controllers on the test's one runtime thread.
async fn follow_engine_home(from: &InProcessDaemon, to: &InProcessDaemon) {
    let (from, to) = (from.decided_store(), to.decided_store());
    tokio::task::spawn_blocking(move || {
        let home = from.home().to_owned();
        let after = to.last_sequence(&home).expect("the follower's cursor");
        if after >= from.last_sequence(&home).expect("the home's last sequence") {
            return;
        }
        let mut frames = Vec::new();
        from.serve(Some(after), flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now()), |frame| {
            frames.push(frame.to_vec());
            Ok(())
        })
        .expect("serve the engine home");
        to.with_store(|store| {
            flotilla_engine_store::stream::Follower::new(store).receive(&home, |sink| frames.iter().try_for_each(|frame| sink(frame)))
        })
        .expect("follow the engine home");
    })
    .await
    .expect("the engine home's round finishes");
}

/// Waits until `daemon` holds the provider advertisements of the Host `host_ref`, reading it again
/// on each change to a Host. The Host itself may arrive first, without a status.
async fn provider_advertisements_reach(daemon: &InProcessDaemon, host_ref: &str) {
    let hosts = daemon.resource_reads().listed::<Host>();
    // Opened before the first read, so a change after that read is not missed.
    let mut changes = hosts.record_changes(NAMESPACE).await.expect("watch Hosts");
    let advertised = async {
        loop {
            let status = match hosts.get_read(NAMESPACE, host_ref).await {
                Ok(host) => host.object.status,
                Err(ResourceError::NotFound { .. }) => None,
                Err(error) => panic!("read Host {host_ref}: {error}"),
            };
            if status.is_some_and(|status| status.capabilities.contains_key(flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY)) {
                return;
            }
            // A watch that missed changes says so: the next read covers them.
            let _ = changes.next().await.expect("the Host watch stays open");
        }
    };
    tokio::time::timeout(Duration::from_secs(10), advertised).await.expect("the Host's provider advertisements arrive");
}

pub(super) async fn remote_shared_clone_placement_reaches_running(docker: bool) {
    let temp = TempDir::new().expect("tempdir");
    let kiwi_config_path = temp.path().join("kiwi-config");
    let feta_config_path = temp.path().join("feta-config");
    fs::create_dir_all(&kiwi_config_path).expect("kiwi config");
    fs::create_dir_all(&feta_config_path).expect("feta config");
    fs::write(kiwi_config_path.join("daemon.toml"), "machine_id = \"kiwi-root\"\n").expect("kiwi daemon config");
    fs::write(feta_config_path.join("daemon.toml"), "machine_id = \"feta-root\"\n").expect("feta daemon config");
    let kiwi_config = Arc::new(ConfigStore::with_base(kiwi_config_path));
    let feta_config = Arc::new(ConfigStore::with_base(feta_config_path));
    let kiwi = in_memory_daemon(Vec::new(), Arc::clone(&kiwi_config)).await;
    let feta = in_memory_daemon(Vec::new(), Arc::clone(&feta_config)).await;
    let kiwi_host_ref = kiwi.local_host_id().expect("kiwi Host identity").to_string();
    let feta_host_ref = feta.local_host_id().expect("feta Host identity").to_string();
    assert_ne!(kiwi_host_ref, feta_host_ref);

    let kiwi_profile = LocalProvisioningProfile {
        repo_default_dir: temp.path().join("kiwi-repos").display().to_string(),
        ..manual_profile(&kiwi_host_ref, false)
    };
    let mut feta_profile = LocalProvisioningProfile {
        display_name: "feta".to_string(),
        repo_default_dir: temp.path().join("feta-repos").display().to_string(),
        ..manual_profile(&feta_host_ref, docker)
    };
    // Feta advertises its container provider by the name its registry holds it under.
    for provider in &mut feta_profile.environment_providers {
        if provider.kind.as_ref().is_some_and(|kind| kind.class == flotilla_protocol::provider::EnvironmentClass::Container) {
            provider.instance = "docker".to_string();
        }
    }
    fs::create_dir_all(&kiwi_profile.repo_default_dir).expect("kiwi repo root");
    fs::create_dir_all(&feta_profile.repo_default_dir).expect("feta repo root");
    let kiwi_provisioning = engine_startup(&kiwi, NAMESPACE, &kiwi_profile).await.expect("register kiwi resources");
    let feta_provisioning = engine_startup(&feta, NAMESPACE, &feta_profile).await.expect("register feta resources");
    assert_eq!(
        feta.decided_store().last_sequence(kiwi.node_id().as_str()).expect("feta's cursor on kiwi"),
        0,
        "the placement host must begin holding nothing of kiwi's"
    );

    let kiwi_state = Arc::new(ControllerRuntimeState::new(
        Arc::clone(&kiwi),
        Arc::clone(&kiwi_config),
        pooled_registry(),
        None,
        kiwi_host_ref.clone(),
        kiwi_profile.host_direct_environment_name(),
    ));
    let feta_registry = if docker {
        let home = temp.path().join("container-home").display().to_string();
        pooled_registry_with_environment(move |id| {
            Arc::new(TestInteriorEnvironment {
                id,
                image: ImageId::new("test-image"),
                runner: Arc::new(ProcessCommandRunner),
                env_vars: HashMap::from([("HOME".to_string(), home)]),
                destroyed: Arc::new(AtomicBool::new(false)),
            }) as EnvironmentHandle
        })
    } else {
        pooled_registry()
    };
    let feta_state = Arc::new(
        ControllerRuntimeState::new(
            Arc::clone(&feta),
            Arc::clone(&feta_config),
            feta_registry,
            docker.then(|| DaemonHostPath::new(temp.path().join("flotilla.sock"))),
            feta_host_ref.clone(),
            feta_profile.host_direct_environment_name(),
        )
        .with_environment_tools(fixed_environment_tools(temp.path())),
    );
    let mut controller_handles = spawn_controller_loops(
        kiwi_state,
        &kiwi_provisioning,
        NAMESPACE,
        ControllerSupervision::default(),
        RuntimeHealth::default(),
        Vec::new(),
    );
    controller_handles.extend(spawn_controller_loops(
        feta_state,
        &feta_provisioning,
        NAMESPACE,
        ControllerSupervision::default(),
        RuntimeHealth::default(),
        Vec::new(),
    ));
    let bridge = tokio::spawn({
        let kiwi = Arc::clone(&kiwi);
        let feta = Arc::clone(&feta);
        async move {
            loop {
                bridge_runtime_resource_stores(&kiwi, &feta).await;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    });

    let source = TestGitRepo::init(temp.path().join("source")).with_initial_commit();
    let repo_url = format!("file://{}", source.path().display());
    let repository_spec = RepositorySpec::remote(&repo_url).expect("test repository spec");
    flotilla_store::ensure_repository(&*kiwi.resource_reads().keyed::<Repository>(), NAMESPACE, &repository_spec.key(), &repository_spec)
        .await
        .expect("repository create should succeed");
    // A file remote has no forge to name its default branch: the project names it.
    kiwi.resource_reads()
        .keyed::<flotilla_resources::Project>()
        .create(
            NAMESPACE,
            &empty_meta("remote-placement"),
            flotilla_resources::ProjectSpec::builder()
                .display_name("Remote placement".to_string())
                .repositories(vec![flotilla_resources::ProjectRepositorySpec::builder()
                    .repo(repository_spec.key())
                    .default_branch("main".to_string())
                    .build()])
                .build(),
        )
        .await
        .expect("create project");
    let workflow_name = if docker { "remote-docker" } else { "remote-host-direct" };
    kiwi.resource_reads()
        .keyed::<WorkflowTemplate>()
        .create(
            NAMESPACE,
            &empty_meta(workflow_name),
            WorkflowTemplateSpec::builder()
                .exit(flotilla_resources::ExitDeclaration::standard_table())
                .inputs(Vec::new())
                .vessels(vec![VesselRequirement::builder()
                    .name("work".to_string())
                    .crew(vec![CrewSpec::builder()
                        .role("coder".to_string())
                        .promises(vec![flotilla_resources::TemplatePromise::decision_ledger("coder")])
                        .source(CrewSource::Tool { command: "true".to_string() })
                        .build()])
                    .build()])
                .build(),
        )
        .await
        .expect("create workflow");
    let policy_name = if docker { "remote-docker-feta" } else { "remote-host-direct-feta" };
    let kind = FulfilmentKindSpec::builder()
        .host_ref(feta_host_ref.clone())
        .pool("fake-terminals".to_string())
        .realisation(if docker {
            FulfilmentRealisation::DockerPerVessel { image: Some(flotilla_resources::PlacementImageSource::Literal("test-image".into())) }
        } else {
            FulfilmentRealisation::HostDirect
        })
        .build();
    kiwi.resource_reads()
        .keyed::<FulfilmentKind>()
        .create(NAMESPACE, &empty_meta(policy_name), kind)
        .await
        .expect("create remote fulfilment kind");
    // The kind is a decided record homed at kiwi: it reaches feta as kiwi's log does.
    replicate_decided_store(&kiwi, &feta);
    // Both hosts publish their advertisements; admission at kiwi reads feta's from its replica.
    apply_host_heartbeat(&kiwi, NAMESPACE, &kiwi_profile, &test_health_identity()).await.expect("kiwi heartbeat");
    apply_host_heartbeat(&feta, NAMESPACE, &feta_profile, &test_health_identity()).await.expect("feta heartbeat");
    provider_advertisements_reach(&kiwi, &feta_host_ref).await;
    // Admission places the work on feta: the only host the policy names.
    let mut rx = kiwi.subscribe();
    let create_id = kiwi
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyCreate {
                    name: "remote-placement".to_string(),
                    workflow_ref: workflow_name.to_string(),
                    inputs: Vec::new(),
                    r#ref: Some("remote-placement".to_string()),
                    project_ref: "remote-placement".to_string(),
                    placement_policy: Some(policy_name.to_string()),
                    adopted_checkout: None,
                })
                .build(),
        )
        .await
        .expect("convoy create command should start");
    let created = wait_for_command_result(&mut rx, create_id).await;
    assert!(matches!(created, CommandValue::ConvoyCreated { .. }), "{created:?}");
    let convoy_name = convoy_record_name(&kiwi, "remote-placement");
    assert_eq!(created, created_launch("remote-placement", &convoy_name));
    let convoys = kiwi.lifecycle_reads();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let running = convoy_reads::held(convoys.as_ref(), &convoy_name).ok().is_some_and(|status| {
            status.phase == ConvoyPhase::Active && status.work.get("work").is_some_and(|work| work.phase == WorkPhase::Running)
        });
        if running {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            let kiwi_convoy = convoy_reads::held(convoys.as_ref(), &convoy_name).expect("kiwi Convoy");
            let kiwi_vessels = flotilla_resources::vessel_reads::listed(kiwi.lifecycle_reads().as_ref(), []).expect("kiwi Vessels");
            let feta_vessels = flotilla_resources::vessel_reads::listed(feta.lifecycle_reads().as_ref(), []).expect("feta Vessels");
            let feta_clones = feta.lifecycle_reads().clones().and_then(|clones| clones.here());
            let feta_checkouts = feta.lifecycle_reads().checkouts().and_then(|checkouts| checkouts.here());
            let feta_terminals = sessions_here(&feta);
            let feta_environments = feta.lifecycle_reads().environments().and_then(|environments| environments.live());
            panic!(
                "remote placement did not reach Running: convoy={kiwi_convoy:?} kiwi_vessels={kiwi_vessels:?} \
                     feta_vessels={feta_vessels:?} feta_clones={feta_clones:?} feta_checkouts={feta_checkouts:?} \
                     feta_terminals={feta_terminals:?} feta_environments={feta_environments:?}"
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // The work's launch is requested at the placement host, which actuates it.
    let feta_launch = feta
        .lifecycle_reads()
        .vessels()
        .and_then(|vessels| vessels.of_convoy(&convoy_name))
        .expect("feta launches")
        .into_iter()
        .find(|launch| !launch.reading.ended())
        .expect("feta's launch of the work");
    assert!(feta_launch.reading.is_ready(), "{feta_launch:?}");
    assert_eq!(feta_launch.host, feta_host_ref);
    // The admitting side requests no launch of its own for remote work (#3108): it has no
    // Vessel to fail, only the placement host's replicated launch.
    let kiwi_reads = kiwi.lifecycle_reads();
    let kiwi_vessels = kiwi_reads.vessels().expect("kiwi vessels");
    assert!(
        kiwi_vessels.at(kiwi_vessels.home()).expect("kiwi's launches").iter().all(|launch| launch.convoy != convoy_name),
        "the admitting side must not attempt remote actuation"
    );
    assert!(
        kiwi.lifecycle_reads()
            .environments()
            .and_then(|environments| environments.get(&feta_profile.host_direct_environment_name(), None))
            .expect("read kiwi's environments")
            .is_none(),
        "the placement host's Environment must remain host-local"
    );
    // The work's checkout is feta's, ready there, and only there.
    let ready_checkouts = feta.lifecycle_reads().checkouts().and_then(|checkouts| checkouts.here()).expect("feta's checkouts");
    assert_eq!(ready_checkouts.iter().filter(|checkout| checkout.reading.is_ready()).count(), 1, "{ready_checkouts:?}");
    let kiwi_checkouts = kiwi.lifecycle_reads().checkouts().and_then(|checkouts| checkouts.here()).expect("kiwi's checkouts");
    assert!(kiwi_checkouts.is_empty(), "the placement host's checkout is not kiwi's: {kiwi_checkouts:?}");

    bridge.abort();
    for handle in controller_handles {
        handle.abort();
    }
}
