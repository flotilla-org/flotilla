use super::*;
use crate::testkits::engine::runtime_checkouts;
use flotilla_admission::repository_inspection::{LocalCheckoutInspection, RepositoryInspection, RepositoryInspector};
use flotilla_resources::convoy_reads;
use flotilla_terminal::feed::{AgentSight, SessionSight};

/// Every inspected path is a checkout of `repository` on `main`, on host `host_ref`.
struct CheckoutOf {
    repository: RepositorySpec,
    host_ref: String,
}

#[async_trait::async_trait]
impl RepositoryInspector for CheckoutOf {
    async fn inspect_path(&self, path: &std::path::Path, _remote: Option<&str>) -> Result<RepositoryInspection, String> {
        Ok(RepositoryInspection {
            spec: self.repository.clone(),
            checkout: LocalCheckoutInspection::builder()
                .path(path.to_path_buf())
                .host_ref(self.host_ref.clone())
                .git_ref("main".to_string())
                .is_main(true)
                .build(),
            transport_url: self.repository.live_remote().map(str::to_string),
            replaces_prior_repository: false,
        })
    }
}

pub(super) async fn crew_provisioning_recovery_scenario() {
    async fn promise(daemon: &InProcessDaemon, context: CrewCommandContext, operation: flotilla_protocol::commands::CrewPromiseOperation) {
        let mut events = daemon.subscribe();
        let id = daemon.execute(Command::builder().action(CommandAction::CrewPromise { context, operation }).build()).await.unwrap();
        assert_eq!(wait_for_command_result(&mut events, id).await, CommandValue::Ok);
    }

    let temp = TempDir::new().expect("tempdir");
    let repo = TestGitRepo::init(temp.path().join("repo"))
        .with_initial_commit()
        .with_origin("git@github.com:flotilla-org/flotilla.git")
        .path()
        .to_path_buf();
    let config_path = temp.path().join("config");
    std::fs::create_dir_all(&config_path).expect("config dir");
    std::fs::write(config_path.join("daemon.toml"), "machine_id = \"dinghy-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_path));
    let (daemon, pool) = crew_daemon(Arc::clone(&config)).await;
    let local_registry = probe_local_provider_registry(&daemon, &config, None).await.expect("crew provider registry").0;
    assert!(local_registry.agent_adapters.get("codex").is_some());
    assert!(local_registry.agent_adapters.get("claude-code").is_some());
    let profile = build_local_profile(&daemon, &local_registry).await.expect("local profile");
    let surface = daemon.resource_reads();

    let provisioning = engine_startup(&daemon, NAMESPACE, &profile).await.expect("startup resources");
    // Its Codex crews run on a login this host holds, granted to their project.
    let login = temp.path().join("codex-a.json");
    super::launch_support::write_codex_login(&login, "access-one");
    super::launch_support::declare_codex_login(&daemon, "codex-a", &login).await;
    let grant = flotilla_resources::CredentialGrantSpec::builder()
        .selector(flotilla_resources::CredentialGrantSelector::builder().projects([NAMESPACE.to_string()].into()).build())
        .credentials(["codex-a".to_string()].into())
        .build();
    surface.keyed::<flotilla_resources::CredentialGrant>().create(NAMESPACE, &empty_meta("codex-a"), grant).await.expect("grant");
    let credentials = super::launch_support::host_credentials(&daemon, &config, temp.path());
    let health = RuntimeHealth::default();
    health.host_observations.record_provider_advertisements(profile.environment_providers.clone()).await;
    let identity = test_health_identity();
    super::super::health::apply_host_heartbeat_with_credentials(&daemon, NAMESPACE, &profile, Some(&credentials), &identity, &health)
        .await
        .expect("host heartbeat");
    let state = ControllerRuntimeState::new(
        Arc::clone(&daemon),
        Arc::clone(&config),
        local_registry,
        None,
        profile.host_id.clone(),
        profile.host_direct_environment_name(),
    );
    let state = Arc::new(state.with_credential_store(credentials));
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
            &empty_meta("crew-workflow"),
            WorkflowTemplateSpec::builder()
                .exit(flotilla_resources::ExitDeclaration::standard_table())
                .inputs(Vec::new())
                .vessels(vec![VesselRequirement::builder()
                    .name("implement".to_string())
                    .crew(vec![
                        CrewSpec::builder()
                            .role("coder".to_string())
                            .promises(vec![flotilla_resources::TemplatePromise::decision_ledger("coder")])
                            .source(CrewSource::Agent {
                                selector: Selector::for_capability("coding"),
                                prompt: Some("Implement issue 668 without leaking this full brief into the launch command.".to_string()),
                                brief_template: None,
                            })
                            .build(),
                        CrewSpec::builder()
                            .role("reviewer".to_string())
                            .source(CrewSource::Agent {
                                selector: Selector {
                                    capability: "review".to_string(),
                                    adapter: Some("codex".to_string()),
                                    model: None,
                                    shape: None,
                                },
                                prompt: Some("Review the coder's work.".to_string()),
                                brief_template: None,
                            })
                            .build(),
                        CrewSpec::builder()
                            .role("watcher".to_string())
                            .source(CrewSource::Tool { command: "cargo test --watch".to_string() })
                            .build(),
                    ])
                    .build()])
                .build(),
        )
        .await
        .expect("crew workflow");
    // This daemon's runner answers agent probes only, so the checkout's inspection is stood in.
    let repository = RepositorySpec::remote("https://github.com/flotilla-org/flotilla.git").expect("repository spec");
    let host_ref = daemon.local_host_id().expect("local host id").to_string();
    daemon.set_repository_inspector(Arc::new(CheckoutOf { repository: repository.clone(), host_ref })).await;
    // The project is on the repository the checkout is of.
    flotilla_store_testkit::fixtures::project_on_repository(
        (&*surface.keyed(), &*surface.keyed()),
        NAMESPACE,
        NAMESPACE,
        &repository,
        "main",
    )
    .await;

    let mut rx = daemon.subscribe();
    let create_id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyCreate {
                    name: "crew-convoy".to_string(),
                    workflow_ref: "crew-workflow".to_string(),
                    inputs: Vec::new(),
                    r#ref: Some("main".to_string()),
                    project_ref: NAMESPACE.to_string(),
                    placement_policy: Some(profile.host_direct_policy_name()),
                    adopted_checkout: Some(Box::new(repo.clone())),
                })
                .build(),
        )
        .await
        .expect("create crew convoy");
    let created = wait_for_command_result(&mut rx, create_id).await;

    let convoys = daemon.lifecycle_reads();
    let crew_record = convoy_record_name(&daemon, "crew-convoy");
    assert_eq!(created, created_launch(NAMESPACE, &crew_record));
    wait_until(|| {
        let convoys = convoys.clone();
        let crew_record = crew_record.clone();
        async move {
            matches!(
                convoy_reads::held(convoys.as_ref(), &crew_record).ok().as_ref(),
                Some(status)
                    if status.phase == ConvoyPhase::Active
                        && matches!(status.work.get("implement"), Some(task) if task.phase == WorkPhase::Running)
            )
        }
    })
    .await;

    let session_of = |daemon: &InProcessDaemon, role: &str| sessions_here(daemon).into_iter().find(|session| session.role() == role);
    // The work runs once its vessel is ready; its crews are seated after, the coder first.
    wait_until(|| {
        let seated = session_of(&daemon, "coder").is_some_and(|session| session.agent().is_some());
        async move { seated }
    })
    .await;
    let coder = session_of(&daemon, "coder").expect("coder session");
    let coder_name = coder.name().to_owned();
    let coder_id = coder.crew_id().expect("coder identity").to_owned();
    assert_eq!(coder.agent().map(|agent| agent.adapter.as_str()), Some("codex"));
    // The tool crew is seated beside the coder, its session ensured in the pool.
    wait_until(|| {
        let requested = session_of(&daemon, "watcher").is_some();
        let pool = Arc::clone(&pool);
        async move { requested && pool.ensured.lock().await.iter().any(|launch| launch.session_name.ends_with("-watcher")) }
    })
    .await;
    assert!(session_of(&daemon, "reviewer").is_none());
    let ensured = pool.ensured.lock().await;
    let coder_launch = ensured.iter().find(|launch| launch.session_name.ends_with("-coder")).expect("coder launch");
    assert!(coder_launch.command.contains("--dangerously-bypass-approvals-and-sandbox"));
    // #2821: the complete rendered brief now appears in the launch prompt.
    assert!(coder_launch.command.contains("without leaking this full brief"));
    assert!(coder_launch.command.contains("This is also at"));
    for (name, expected) in [
        ("FLOTILLA_CREW_ID", coder_id.as_str()),
        ("FLOTILLA_CONVOY", coder.convoy().expect("the coder's convoy")),
        ("FLOTILLA_VESSEL", coder.launch().vessel().expect("the coder's vessel")),
        ("FLOTILLA_CREW_ROLE", "coder"),
        ("FLOTILLA_NAMESPACE", NAMESPACE),
        ("FLOTILLA_TERMINAL_SESSION", coder_launch.session_name.as_str()),
        ("GIT_AUTHOR_NAME", "flotilla-crew"),
        ("GIT_AUTHOR_EMAIL", "flotilla-crew@flotilla.invalid"),
        ("GIT_COMMITTER_NAME", "flotilla-crew"),
        ("GIT_COMMITTER_EMAIL", "flotilla-crew@flotilla.invalid"),
    ] {
        assert!(coder_launch.env_vars.iter().any(|(key, value)| key == name && value == expected), "host-direct launch missing {name}");
    }
    assert!(
        !coder_launch.env_vars.iter().any(|(key, _)| matches!(key.as_str(), "GH_TOKEN" | "GITHUB_TOKEN_FILE" | "GIT_CONFIG_GLOBAL")),
        "ungranted host-direct crew must remain credential-less"
    );
    drop(ensured);

    let crew_context = CrewCommandContext { crew_id: Some(coder_id.clone()), ..Default::default() };
    let crew_list = daemon
        .execute_query(
            Command::builder().action(CommandAction::QueryCrewList { context: crew_context.clone() }).build(),
            uuid::Uuid::new_v4(),
        )
        .await
        .expect("crew list");
    let CommandValue::CrewList(crew_list) = crew_list else { panic!("expected crew list") };
    assert_eq!(
        crew_list.members.iter().map(|member| (member.role.as_str(), member.state.as_str())).collect::<Vec<_>>(),
        vec![("coder", "active"), ("reviewer", "latent"), ("watcher", "active")]
    );
    let initial_status = convoy_reads::held(convoys.as_ref(), &crew_record).expect("crew convoy");
    assert_eq!(initial_status.crew["implement"]["coder"].phase, flotilla_resources::CrewWorkPhase::Working);
    // The reviewer is latent above and has no terminal session yet, so the
    // convoy status has to agree rather than report a crew member that was
    // never launched as working.
    assert_eq!(initial_status.crew["implement"]["reviewer"].phase, flotilla_resources::CrewWorkPhase::Pending);
    // The view lists every crew member of the work; the tool crew owes nothing.
    assert!(initial_status.launch.promises.get("implement").and_then(|roles| roles.get("watcher")).is_none_or(Vec::is_empty));

    let ledger_name = flotilla_resources::address::record_name(
        &flotilla_resources::address::artifact_address(&crew_record, "coder", "decision-ledger", &crew_record).expect("artifact address"),
    )
    .expect("record name");
    surface
        .keyed::<flotilla_resources::Artifact>()
        .create(
            NAMESPACE,
            &empty_meta(&ledger_name),
            flotilla_resources::ArtifactSpec::builder()
                .convoy(crew_record.clone())
                .producer("coder".to_string())
                .kind("decision-ledger".to_string())
                .subject(crew_record.clone())
                .summary(BTreeMap::from([(
                    "comment_url".to_string(),
                    serde_json::json!("https://github.com/flotilla-org/flotilla/pull/1875#issuecomment-coder"),
                )]))
                .digest(flotilla_resources::artifact::blob_digest_of(b"ledger"))
                .size(1)
                .media_type("text/markdown".to_string())
                .expires_at(flotilla_resources::clock::now() + chrono::Duration::days(1))
                .build(),
        )
        .await
        .expect("publish coder ledger artifact");

    wait_until(|| {
        let convoys = convoys.clone();
        let crew_record = crew_record.clone();
        async move {
            convoy_reads::held(convoys.as_ref(), &crew_record)
                .ok()
                .is_some_and(|s| s.crew["implement"]["coder"].phase == flotilla_resources::CrewWorkPhase::Done)
        }
    })
    .await;
    assert_eq!(
        convoy_reads::held(convoys.as_ref(), &crew_record).unwrap().crew["implement"]["coder"].completion_authority,
        flotilla_resources::WorkCompletionAuthority::Promises
    );

    let mut rx = daemon.subscribe();
    let handoff_id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::CrewHandoff {
                    carries: Vec::new(),
                    reassign: Vec::new(),
                    context: crew_context.clone(),
                    target: "reviewer".to_string(),
                    message: "Review commit abc123".to_string(),
                })
                .build(),
        )
        .await
        .expect("handoff reviewer");
    assert_eq!(wait_for_command_result(&mut rx, handoff_id).await, CommandValue::Ok);
    wait_until(|| {
        let running = session_of(&daemon, "reviewer").is_some_and(|session| session.is_running());
        async move { running }
    })
    .await;
    let reviewer = session_of(&daemon, "reviewer").expect("reviewer session");
    let reviewer_id = reviewer.crew_id().expect("reviewer identity").to_owned();
    assert_eq!(reviewer.agent().map(|agent| agent.adapter.as_str()), Some("codex"));
    // It has shown that it takes input.
    daemon.crew_progress().working(reviewer.launch().name());
    pool.shown.show(reviewer.name(), SessionSight::of(AgentSight::Idle));
    wait_until(|| {
        let pool = Arc::clone(&pool);
        async move {
            pool.delivered
                .lock()
                .await
                .iter()
                .any(|(session, text, submit)| session.ends_with("-reviewer") && text.contains("Review commit abc123") && *submit)
        }
    })
    .await;

    pool.shown.show(reviewer.name(), SessionSight::of(AgentSight::Working));
    // The coder is done with its brief before it is handed anything more.
    super::engine_turns::finish_brief(&daemon, coder.launch().name()).await;
    // The reviewer declares a follow-up obligation and reassigns it with the hand-back, so the
    // reopened coder owes it and remains live across the daemon restart.
    promise(
        &daemon,
        CrewCommandContext { crew_id: Some(reviewer_id.clone()), ..Default::default() },
        flotilla_protocol::commands::CrewPromiseOperation::Promise { id: "recovery-work".into(), kind: "pr".into() },
    )
    .await;
    let mut rx = daemon.subscribe();
    let hand_back_id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::CrewHandoff {
                    carries: Vec::new(),
                    reassign: vec!["recovery-work".into()],
                    context: CrewCommandContext { crew_id: Some(reviewer_id.clone()), ..Default::default() },
                    target: "coder".to_string(),
                    message: "Address the review findings".to_string(),
                })
                .build(),
        )
        .await
        .expect("hand back to coder");
    assert_eq!(wait_for_command_result(&mut rx, hand_back_id).await, CommandValue::Ok);
    // Messages are the engine's: read them through the Message path's views.
    let messages = daemon.message_primitives();
    let surface = daemon.resource_reads();
    let coder_delivery_id = flotilla_engine_messages_testkit::views(&messages, &surface, NAMESPACE)
        .await
        .unwrap()
        .into_iter()
        .map(|message| message.object)
        .find(|message| message.spec.receiver.ends_with("/implement/coder") && message.spec.body.ends_with("Address the review findings"))
        .expect("running coder handoff should be accepted in its durable inbox")
        .metadata
        .name;
    pool.shown.show(&coder_name, SessionSight::of(AgentSight::Idle));
    wait_until(|| {
        let pool = Arc::clone(&pool);
        async move {
            pool.delivered
                .lock()
                .await
                .iter()
                .any(|(session, text, submit)| session.ends_with("-coder") && text.contains("Address the review findings") && *submit)
        }
    })
    .await;
    pool.shown.show(&coder_name, SessionSight::of(AgentSight::Working));
    wait_until_with_timeout(Duration::from_secs(5), || {
        let messages = Arc::clone(&messages);
        let surface = surface.clone();
        let coder_delivery_id = coder_delivery_id.clone();
        async move {
            flotilla_engine_messages_testkit::views(&messages, &surface, NAMESPACE)
                .await
                .ok()
                .and_then(|views| views.into_iter().find(|message| message.object.metadata.name == coder_delivery_id))
                .and_then(|message| message.object.status)
                .is_some_and(|status| status.phase.has_delivery_evidence())
        }
    })
    .await;
    wait_until(|| {
        let convoys = convoys.clone();
        let crew_record = crew_record.clone();
        async move {
            convoy_reads::held(convoys.as_ref(), &crew_record).ok().is_some_and(|status| {
                status.phase == ConvoyPhase::Active && status.work.get("implement").is_some_and(|work| work.phase == WorkPhase::Running)
            })
        }
    })
    .await;
    let reopened = convoy_reads::held(convoys.as_ref(), &crew_record).expect("reopened convoy");
    assert_eq!(reopened.crew["implement"]["coder"].phase, flotilla_resources::CrewWorkPhase::Working);
    // The hand-back moved only `recovery-work`: the reviewer still owes its own ledger, so it is
    // still working.
    assert_eq!(reopened.crew["implement"]["reviewer"].phase, flotilla_resources::CrewWorkPhase::Working);

    for handle in controller_handles {
        handle.abort();
        let _ = handle.await;
    }
    pool.remove_session(&coder_name).await;
    // A restart is a new process: the first daemon, and its Message path's homes, are gone
    // before the second opens the same stores.
    let stopped = Arc::downgrade(&daemon);
    drop((state, messages, rx, daemon, surface, convoys));
    wait_until_with_timeout(Duration::from_secs(5), || {
        let stopped = stopped.clone();
        async move { stopped.upgrade().is_none() }
    })
    .await;
    let (daemon, pool) = crew_daemon(Arc::clone(&config)).await;
    let surface = daemon.resource_reads();
    let convoys = daemon.lifecycle_reads();
    let host_ref = daemon.local_host_id().expect("local host id after restart").to_string();
    daemon.set_repository_inspector(Arc::new(CheckoutOf { repository: repository.clone(), host_ref })).await;
    let local_registry = probe_local_provider_registry(&daemon, &config, None).await.expect("crew provider registry after restart").0;
    let profile = build_local_profile(&daemon, &local_registry).await.expect("local profile after restart");
    // Composing provisioning serves the engine's terminal sessions; the controllers start later.
    let provisioning = engine_provisioning(&daemon).await;
    let surviving_sessions = sessions_here(&daemon)
        .into_iter()
        .filter(|session| session.name() != coder_name)
        .map(|session| {
            flotilla_terminal::TerminalSession::builder()
                .session_name(session.name().to_owned())
                .status(TerminalStatus::Running)
                .working_directory(ExecutionEnvironmentPath::new(session.terminal().expect("a terminal").launch.cwd.clone()))
                .build()
        })
        .collect();
    pool.add_sessions(surviving_sessions).await;
    let credentials = super::launch_support::host_credentials(&daemon, &config, temp.path());
    let state = Arc::new(
        ControllerRuntimeState::new(
            Arc::clone(&daemon),
            Arc::clone(&config),
            local_registry,
            None,
            profile.host_id.clone(),
            profile.host_direct_environment_name(),
        )
        .with_credential_store(credentials),
    );
    let controller_handles = spawn_controller_loops(
        Arc::clone(&state),
        &provisioning,
        NAMESPACE,
        ControllerSupervision::default(),
        RuntimeHealth::default(),
        Vec::new(),
    );
    wait_until(|| {
        let relaunched = session_of(&daemon, "coder").is_some_and(|coder| coder.is_running() && coder.crew_id() != Some(coder_id.as_str()));
        async move { relaunched }
    })
    .await;
    wait_until(|| {
        let convoys = convoys.clone();
        let crew_record = crew_record.clone();
        async move {
            convoy_reads::held(convoys.as_ref(), &crew_record).ok().is_some_and(|status| {
                status.phase == ConvoyPhase::Active
                    && status.work["implement"].phase == WorkPhase::Running
                    && status.crew["implement"]["coder"].phase == flotilla_resources::CrewWorkPhase::Working
            })
        }
    })
    .await;
    // The lost session stays observable as its launch's history: the launch before the revived
    // one ended lost.
    let reads = daemon.lifecycle_reads();
    let lost = reads
        .terminals(flotilla_resources::lifecycle_reads::TerminalsOnly::LAUNCH)
        .and_then(|terminals| terminals.every())
        .expect("terminal launches")
        .into_iter()
        .filter(|launch| launch.session_name() == coder_name)
        .filter(|launch| matches!(launch.reading, flotilla_protocol::LifecycleReading::Lost { .. }))
        .count();
    assert!(lost >= 1, "the coder's lost launch should be durably observable");
    let revived_coder_id = session_of(&daemon, "coder").expect("revived coder").crew_id().expect("revived identity").to_owned();
    let reviewer = session_of(&daemon, "reviewer").expect("reviewer session after restart");
    let reviewer_id = reviewer.crew_id().expect("revived reviewer identity").to_owned();
    let reviewer_name = reviewer.name().to_owned();
    daemon.crew_progress().working(&revived_coder_id);
    daemon.crew_progress().working(reviewer.launch().name());

    let ledgers = surface.listed::<flotilla_resources::Artifact>();
    let prior_ledger = ledgers.get(NAMESPACE, &ledger_name).await.expect("coder ledger");
    let mut revised_ledger = prior_ledger.spec.clone();
    revised_ledger.digest = flotilla_resources::artifact::blob_digest_of(b"test-ledger-revision");
    revised_ledger
        .summary
        .insert("comment_url".to_string(), serde_json::json!("https://github.com/flotilla-org/flotilla/pull/1875#issuecomment-recomplete"));
    ledgers
        .update(NAMESPACE, &empty_meta(&ledger_name), &prior_ledger.metadata.resource_version, revised_ledger)
        .await
        .expect("publish revised coder ledger");

    promise(
        &daemon,
        CrewCommandContext { crew_id: Some(revived_coder_id.clone()), ..Default::default() },
        flotilla_protocol::commands::CrewPromiseOperation::Retract {
            id: "recovery-work".into(),
            reason: "Recovery exercise needs no PR".into(),
        },
    )
    .await;
    let mut rx = daemon.subscribe();
    let return_to_reviewer_id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::CrewHandoff {
                    carries: Vec::new(),
                    reassign: Vec::new(),
                    context: CrewCommandContext { crew_id: Some(revived_coder_id), ..Default::default() },
                    target: "reviewer".to_string(),
                    message: "Please verify the fixes".to_string(),
                })
                .build(),
        )
        .await
        .expect("return to reviewer");
    assert_eq!(wait_for_command_result(&mut rx, return_to_reviewer_id).await, CommandValue::Ok);
    // The reviewer takes the turn up, which its work shows, and ends it: the convoy can land.
    pool.shown.show(&reviewer_name, SessionSight::of(AgentSight::Working));
    let messages = daemon.message_primitives();
    wait_until_with_timeout(Duration::from_secs(5), || {
        let (messages, surface) = (Arc::clone(&messages), surface.clone());
        async move {
            let views = flotilla_engine_messages_testkit::views(&messages, &surface, NAMESPACE).await.unwrap_or_default();
            let asked = views.into_iter().find(|message| message.object.spec.body == "Please verify the fixes");
            asked.and_then(|message| message.object.status).is_some_and(|status| status.phase.has_delivery_evidence())
        }
    })
    .await;
    pool.shown.show(&reviewer_name, SessionSight::of(AgentSight::Idle));

    // The engine holds the adopted checkout; its home's inspection records that its branch landed
    // with no change request.
    {
        use flotilla_resources::checkout_records::{CheckoutRecords as _, Inspection};
        let checkouts = runtime_checkouts(&daemon);
        let checkout = checkouts
            .checkouts
            .here()
            .expect("checkouts here")
            .into_iter()
            .find(|checkout| !checkout.reading.ended() && matches!(checkout.spec, flotilla_resources::CheckoutSpec::Observed(_)))
            .expect("adopted checkout");
        checkouts
            .checkouts
            .inspected(
                &checkout.name,
                Inspection {
                    landed: Some(true),
                    landed_details: vec!["no change request exists for branch".to_string()],
                    ..Default::default()
                },
            )
            .expect("record observed absence of a change request");
    }
    record_successful_empty_branch_scan(&daemon, &crew_record).await;
    // This recovery fixture's reviewer never publishes the ledger it owes, so only the operator's
    // forced completion ends its part.
    assert_eq!(
        daemon
            .crew()
            .complete(
                &CrewCommandContext { crew_id: Some(reviewer_id), ..Default::default() },
                Some("changes accepted".into()),
                None,
                Some(flotilla_protocol::PrincipalRef::implicit_for_namespace(NAMESPACE)),
            )
            .await
            .unwrap(),
        CommandValue::Ok
    );
    wait_until(|| {
        let convoys = convoys.clone();
        let crew_record = crew_record.clone();
        async move { convoy_reads::held(convoys.as_ref(), &crew_record).ok().is_some_and(|status| status.phase == ConvoyPhase::Landed) }
    })
    .await;
    let completed = convoy_reads::held(convoys.as_ref(), &crew_record).expect("completed convoy");
    assert_eq!(completed.work["implement"].phase, WorkPhase::Complete);
    // The crew that owed promises is done; the view derives the others' phases from their seats.
    assert_eq!(completed.crew["implement"]["coder"].phase, flotilla_resources::CrewWorkPhase::Done);

    surface
        .keyed::<WorkflowTemplate>()
        .create(
            NAMESPACE,
            &empty_meta("unknown-capability"),
            WorkflowTemplateSpec::builder()
                .exit(flotilla_resources::ExitDeclaration::standard_table())
                .inputs(Vec::new())
                .vessels(vec![VesselRequirement::builder()
                    .name("implement".to_string())
                    .crew(vec![CrewSpec::builder()
                        .role("architect".to_string())
                        .source(CrewSource::Agent { selector: Selector::for_capability("architect"), prompt: None, brief_template: None })
                        .build()])
                    .build()])
                .build(),
        )
        .await
        .expect("unknown capability workflow");
    let mut rx = daemon.subscribe();
    let create_id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyCreate {
                    name: "unknown-convoy".to_string(),
                    workflow_ref: "unknown-capability".to_string(),
                    inputs: Vec::new(),
                    r#ref: Some("main".to_string()),
                    project_ref: NAMESPACE.to_string(),
                    placement_policy: Some(profile.host_direct_policy_name()),
                    adopted_checkout: Some(Box::new(repo)),
                })
                .build(),
        )
        .await
        .expect("create unknown convoy");
    assert_eq!(
        wait_for_command_result(&mut rx, create_id).await,
        CommandValue::Error { message: "unknown agent capability `architect`".to_string() }
    );
    assert!(convoy_reads::held(convoys.as_ref(), "unknown-convoy").is_err(), "rejected convoy should not be persisted");

    for handle in controller_handles {
        handle.abort();
        let _ = handle.await;
    }
}
