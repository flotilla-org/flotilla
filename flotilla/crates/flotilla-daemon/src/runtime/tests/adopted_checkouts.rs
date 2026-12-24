use super::*;
use flotilla_resources::convoy_reads;

#[tokio::test(start_paused = true)]
async fn sqlite_adopted_checkout_flow_reaches_running_and_preserves_checkout_on_complete() {
    let temp = TempDir::new().expect("tempdir");
    let repo_default_dir = temp.path().join("flotilla-repos");
    std::fs::create_dir_all(&repo_default_dir).expect("repo default dir");
    let git_repo =
        TestGitRepo::init(temp.path().join("repo")).with_initial_commit().with_origin("git@github.com:flotilla-org/flotilla.git");
    let repo = git_repo.path().to_path_buf();
    let config_base = temp.path().join("config");
    std::fs::create_dir_all(&config_base).expect("config directory");
    std::fs::write(config_base.join("daemon.toml"), "machine_id = \"sqlite-adopted-checkout-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    config.add_observation_root(&ExecutionEnvironmentPath::new(&repo)).expect("persist observation root");
    let daemon = sqlite_daemon(vec![repo.clone()], Arc::clone(&config)).await;
    let host_id = daemon.local_host_id().expect("local host id").to_string();
    let profile = LocalProvisioningProfile { repo_default_dir: repo_default_dir.display().to_string(), ..manual_profile(&host_id, false) };
    let surface = daemon.resource_reads();

    let provisioning = engine_startup(&daemon, NAMESPACE, &profile).await.expect("startup registration should succeed");
    apply_host_heartbeat(&daemon, NAMESPACE, &profile, &test_health_identity()).await.expect("host heartbeat should succeed");

    let state = Arc::new(ControllerRuntimeState::new(
        Arc::clone(&daemon),
        Arc::clone(&config),
        pooled_registry(),
        None,
        profile.host_id.clone(),
        profile.host_direct_environment_name(),
    ));
    let controller_handles = spawn_controller_loops(
        Arc::clone(&state),
        &provisioning,
        NAMESPACE,
        ControllerSupervision::default(),
        RuntimeHealth::default(),
        Vec::new(),
    );

    surface
        .keyed::<WorkflowTemplate>()
        .create(
            NAMESPACE,
            &empty_meta("wf-a"),
            WorkflowTemplateSpec::builder()
                .exit(flotilla_resources::ExitDeclaration::standard_table())
                .inputs(Vec::new())
                .vessels(vec![VesselRequirement::builder()
                    .name("implement".to_string())
                    .crew(vec![CrewSpec::builder()
                        .role("coder".to_string())
                        .promises(vec![flotilla_resources::TemplatePromise::decision_ledger("coder")])
                        .source(CrewSource::Tool { command: "bash -lc 'echo adopted-stage4a'".to_string() })
                        .build()])
                    .build()])
                .build(),
        )
        .await
        .expect("workflow template create should succeed");
    // The project is on the repository the checkout is of.
    let inspection = daemon.inspect_repository_path(&repo, None).await.expect("inspect the checkout");
    flotilla_store_testkit::fixtures::project_on_repository(
        (&*surface.keyed(), &*surface.keyed()),
        NAMESPACE,
        NAMESPACE,
        &inspection.spec,
        "main",
    )
    .await;

    let mut rx = daemon.subscribe();
    // Subscribed before the create, so the landing of the checkout cannot be missed.
    let mut held_changes = daemon.lifecycle_reads().checkouts().expect("checkouts").changes();
    let create_id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyCreate {
                    name: "convoy-adopted".to_string(),
                    workflow_ref: "wf-a".to_string(),
                    inputs: Vec::new(),
                    r#ref: None,
                    project_ref: NAMESPACE.to_string(),
                    placement_policy: Some(format!("host-direct-{host_id}")),
                    adopted_checkout: Some(Box::new(repo.clone())),
                })
                .build(),
        )
        .await
        .expect("convoy create command should start");
    let created = wait_for_command_result(&mut rx, create_id).await;
    assert_eq!(created, created_launch(NAMESPACE, &convoy_record_name(&daemon, "convoy-adopted")));

    // The checkouts the engine holds here, and the ones this host observes.
    let checkout_count = || async {
        let reads = daemon.lifecycle_reads();
        let held = reads.checkouts().expect("checkouts").here().expect("held here").len();
        let observed = daemon.discovered_checkouts().all().len();
        (held, observed)
    };
    // The first convoy's own checkout is held asynchronously, after its create returns; the
    // baseline is taken once its record has landed, so only a duplicate's write can move the count.
    loop {
        if checkout_count().await.0 == 1 {
            break;
        }
        match held_changes.recv().await {
            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(closed) => panic!("the checkout changes ended before the first convoy's checkout landed: {closed}"),
        }
    }
    let checkout_count_before = checkout_count().await;
    let duplicate_id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyCreate {
                    name: "convoy-adopted".to_string(),
                    workflow_ref: "wf-a".to_string(),
                    inputs: Vec::new(),
                    r#ref: None,
                    project_ref: NAMESPACE.to_string(),
                    placement_policy: Some(format!("host-direct-{host_id}")),
                    adopted_checkout: Some(Box::new(repo.clone())),
                })
                .build(),
        )
        .await
        .expect("duplicate convoy create command should start");
    // The live launch's generation is its home sequence (decision 147), whatever number that is.
    let CommandValue::Error { message } = wait_for_command_result(&mut rx, duplicate_id).await else { panic!("a duplicate is refused") };
    assert!(message.starts_with("live convoy convoy-adopted@flotilla generation ") && message.ends_with(" already exists"), "{message}");
    assert_eq!(checkout_count().await, checkout_count_before, "a rejected duplicate must not persist an orphan adopted checkout");

    let convoys = daemon.lifecycle_reads();
    let adopted_record = convoy_record_name(&daemon, "convoy-adopted");
    wait_for_convoy(convoys.as_ref(), &adopted_record, "running", |status| {
        status.phase == ConvoyPhase::Active && matches!(status.work.get("implement"), Some(task) if task.phase == WorkPhase::Running)
    })
    .await;

    record_successful_empty_branch_scan(&daemon, &adopted_record).await;
    let complete_id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyWorkForceComplete {
                    convoy: format!("convoy-adopted@{NAMESPACE}"),
                    work: "implement".to_string(),
                    message: Some("done".to_string()),
                })
                .build(),
        )
        .await
        .expect("convoy completion command should start");
    assert_eq!(wait_for_command_result(&mut rx, complete_id).await, CommandValue::Ok);

    wait_for_convoy(convoys.as_ref(), &adopted_record, "landed", |status| {
        status.phase == ConvoyPhase::Landed && matches!(status.work.get("implement"), Some(task) if task.phase == WorkPhase::Complete)
    })
    .await;

    // The adopted checkout is the engine's, held for the convoy; it is seen, and landing never
    // removes it (#3108).
    let convoy = convoy_reads::held(convoys.as_ref(), &adopted_record).expect("landed convoy");
    let holder = flotilla_resources::convoy::engine::checkout_holder(&convoy);
    let held = daemon.lifecycle_reads().checkouts().expect("checkouts").held(&holder).expect("held checkouts");
    assert_eq!(held.len(), 1, "{held:?}");
    assert!(
        matches!(&held[0].spec, CheckoutSpec::Observed(spec) if std::path::Path::new(&spec.path) == repo.canonicalize().expect("repo"))
    );
    assert!(repo.join(".git").exists(), "adopted checkout should remain after completion");

    for handle in controller_handles {
        handle.abort();
        let _ = handle.await;
    }
}
