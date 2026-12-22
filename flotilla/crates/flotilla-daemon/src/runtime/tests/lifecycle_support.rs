use super::*;

#[derive(Clone, Copy)]
pub(super) enum CompletionAction {
    Retain,
    /// The work completes naming a merged change request: the convoy lands and is torn down.
    Land,
    /// An operator abandons the convoy while its work is still running.
    AbandonLive,
}

pub(super) struct NoPrProcessRunner;

pub(super) struct Stage4aGitRunner {
    pub(super) inner: Arc<dyn CommandRunner>,
    pub(super) upstream: PathBuf,
}

impl Stage4aGitRunner {
    pub(super) fn local_transport_args(&self, cmd: &str, args: &[&str]) -> Option<Vec<String>> {
        if cmd != "git" {
            return None;
        }
        let mut command_start = if matches!(args, ["-C", _, ..]) { 2 } else { 0 };
        if args.get(command_start).is_some_and(|arg| arg.starts_with("--git-dir=")) {
            command_start += 1;
        }
        let remote_index = command_start
            + match &args[command_start..] {
                ["ls-remote", "--heads" | "--refs", "origin", ..] => 2,
                ["ls-remote", "--symref", _, "HEAD"] => 2,
                ["fetch", "origin", ..] => 1,
                _ => return None,
            };
        let mut local = args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        local[remote_index] = self.upstream.to_string_lossy().into_owned();
        Some(local)
    }

    /// Git naming a remote URL this runner does not route locally would reach the network.
    fn refuse_network(cmd: &str, args: &[&str]) -> Result<(), String> {
        let remote = |arg: &&&str| ["https://", "http://", "ssh://", "git://", "git@"].iter().any(|scheme| arg.starts_with(scheme));
        match args.iter().find(remote) {
            Some(url) if cmd == "git" => Err(format!("test git runner refuses to reach {url}: git {}", args.join(" "))),
            _ => Ok(()),
        }
    }
}

// Git transport boundary: retain the declared GitHub identity, but enforce
// branch/ref behavior against a real local repository instead of the network.
#[async_trait]
impl CommandRunner for Stage4aGitRunner {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        match self.local_transport_args(cmd, args) {
            Some(local) => ProcessCommandRunner.run(cmd, &local.iter().map(String::as_str).collect::<Vec<_>>(), cwd, label).await,
            None => {
                Self::refuse_network(cmd, args)?;
                self.inner.run(cmd, args, cwd, label).await
            }
        }
    }
    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        match self.local_transport_args(cmd, args) {
            Some(local) => ProcessCommandRunner.run_output(cmd, &local.iter().map(String::as_str).collect::<Vec<_>>(), cwd, label).await,
            None => {
                Self::refuse_network(cmd, args)?;
                self.inner.run_output(cmd, args, cwd, label).await
            }
        }
    }
    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        self.inner.exists(cmd, args).await
    }
    // An archiving removal writes its archive's manifest through the runner, on the local disk.
    async fn write_file(&self, path: &Path, content: &str) -> Result<(), String> {
        ProcessCommandRunner.write_file(path, content).await
    }
}

#[async_trait]
impl CommandRunner for NoPrProcessRunner {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        if cmd == "gh" && args.ends_with(&["--jq", ".default_branch"]) {
            // The forge names its default branch.
            Ok("main\n".to_string())
        } else if cmd == "gh" {
            Ok("[]".to_string())
        } else {
            ProcessCommandRunner.run(cmd, args, cwd, label).await
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        if cmd == "gh" {
            Ok(CommandOutput { stdout: "[]".to_string(), stderr: String::new(), exit_code: Some(0) })
        } else {
            ProcessCommandRunner.run_output(cmd, args, cwd, label).await
        }
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        ProcessCommandRunner.exists(cmd, args).await
    }
}

pub(super) async fn run_stage4a_flow_reaches_running_and_completes_convoy(
    daemon: Arc<InProcessDaemon>,
    config: Arc<ConfigStore>,
    repo_default_dir: PathBuf,
    completion_action: CompletionAction,
) {
    std::fs::create_dir_all(&repo_default_dir).expect("repo default dir");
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
    let mut controller_handles = spawn_controller_loops(
        Arc::clone(&state),
        &provisioning,
        NAMESPACE,
        ControllerSupervision::default(),
        RuntimeHealth::default(),
        Vec::new(),
    );
    // The convoys' change request demand, as the runtime keeps it beside its controllers.
    let observation_daemon = Arc::clone(&daemon);
    controller_handles.push(tokio::spawn(attributed(caller("change request demands"), async move {
        observation_daemon.watch_change_request_convoy_demands(NAMESPACE).await;
    })));
    // Startup realises the host's environment before work arrives. Nothing holds a host-direct
    // environment, so its realisation wakes no vessel: one placed before it waits for the resync.
    let host_environment = profile.host_direct_environment_name();
    let ready_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !daemon
        .lifecycle_reads()
        .environments()
        .and_then(|environments| environments.find(&host_environment))
        .expect("host environment")
        .is_some_and(|environment| environment.reading.is_ready())
    {
        assert!(tokio::time::Instant::now() < ready_deadline, "the host environment {host_environment} was never realised");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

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
                        .source(CrewSource::Tool { command: "bash -lc 'echo stage4a'".to_string() })
                        .build()])
                    .build()])
                .build(),
        )
        .await
        .expect("workflow template create should succeed");
    let repository_spec = RepositorySpec::remote("https://github.com/flotilla-org/flotilla.git").expect("repository spec");
    flotilla_store_testkit::fixtures::project_on_repository(
        (&*surface.keyed(), &*surface.keyed()),
        NAMESPACE,
        NAMESPACE,
        &repository_spec,
        "main",
    )
    .await;
    let mut rx = daemon.subscribe();
    let create_id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyCreate {
                    name: "convoy-a".to_string(),
                    workflow_ref: "wf-a".to_string(),
                    inputs: Vec::new(),
                    r#ref: Some("stage4a-work".to_string()),
                    project_ref: NAMESPACE.to_string(),
                    placement_policy: Some(format!("host-direct-{host_id}")),
                    adopted_checkout: None,
                })
                .build(),
        )
        .await
        .expect("convoy create command should start");
    let created = wait_for_command_result(&mut rx, create_id).await;
    let convoy_name = convoy_record_name(&surface, "convoy-a").await;
    assert_eq!(created, created_launch(NAMESPACE, &convoy_name));

    let convoys = surface.listed::<Convoy>();
    let run_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if matches!(
            convoys.get(NAMESPACE, &convoy_name).await.ok().and_then(|convoy| convoy.status).as_ref(),
            Some(status)
                if status.phase == ConvoyPhase::Active
                    && matches!(status.work.get("implement"), Some(task) if task.phase == WorkPhase::Running)
        ) {
            break;
        }
        if tokio::time::Instant::now() >= run_deadline {
            let convoy = convoys.get(NAMESPACE, &convoy_name).await.expect("convoy should exist");
            let workspace = surface.listed::<Vessel>().local(NAMESPACE).await.expect("workspace list should succeed");
            panic!("convoy did not reach running state: convoy={convoy:?} vessels={workspace:?}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let host = surface.keyed::<Host>().get(NAMESPACE, &host_id).await.expect("host should exist after startup");
    assert!(host.status.is_some(), "startup heartbeat should publish host status");

    let workspaces = surface.listed::<Vessel>();
    // The work's vessel is its launch, named for it.
    let launch = daemon
        .lifecycle_reads()
        .vessels()
        .and_then(|vessels| vessels.of_convoy(&convoy_name))
        .expect("convoy launches")
        .into_iter()
        .find(|launch| launch.work() == "implement" && !launch.reading.ended())
        .expect("the work's launch")
        .name;
    let idle_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut previous_idle_sample = None;
    loop {
        let workspace = workspaces.get(NAMESPACE, &launch).await.expect("steady workspace should remain");
        let sample = (workspace.metadata.resource_version, workspace.status.expect("steady workspace status").ready_at);
        if previous_idle_sample.as_ref() == Some(&sample) {
            break;
        }
        assert!(tokio::time::Instant::now() < idle_deadline, "resource store did not reach an idle fixed point");
        previous_idle_sample = Some(sample);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    if matches!(completion_action, CompletionAction::AbandonLive) {
        // An abandon ends the convoy; what it held is released.
        let holder = flotilla_resources::convoy::engine::checkout_holder(&convoys.get(NAMESPACE, &convoy_name).await.expect("convoy"))
            .expect("held for its launch");
        let reads = daemon.lifecycle_reads();
        assert!(
            reads
                .checkouts()
                .and_then(|checkouts| checkouts.held(&holder))
                .expect("held checkouts")
                .iter()
                .any(|checkout| !checkout.reading.ended()),
            "the running convoy holds a live checkout"
        );
        let abandon_id = daemon
            .execute(
                Command::builder()
                    .action(CommandAction::ConvoyAbandon {
                        namespace: Some(NAMESPACE.to_string()),
                        name: format!("convoy-a@{NAMESPACE}"),
                        reason: "the operator ends it".into(),
                    })
                    .build(),
            )
            .await
            .expect("convoy abandon command should start");
        assert_eq!(
            wait_for_command_result(&mut rx, abandon_id).await,
            CommandValue::ConvoyAbandoned { name: format!("convoy-a@{NAMESPACE}") }
        );
        wait_until(|| {
            let convoys = convoys.clone();
            let convoy_name = convoy_name.clone();
            let terminals = surface.listed::<TerminalSession>();
            let vessel_released = reads
                .vessels()
                .and_then(|vessels| vessels.get(&launch, None))
                .is_ok_and(|record| record.is_some_and(|record| record.reading.ended()));
            let checkouts_released = reads
                .checkouts()
                .and_then(|checkouts| checkouts.held(&holder))
                .is_ok_and(|held| !held.is_empty() && held.iter().all(|checkout| checkout.reading.ended()));
            async move {
                let abandoned = convoys
                    .get(NAMESPACE, &convoy_name)
                    .await
                    .ok()
                    .and_then(|convoy| convoy.status)
                    .is_some_and(|status| status.phase == ConvoyPhase::Abandoned);
                let sessions_stopped = terminals.local(NAMESPACE).await.is_ok_and(|list| {
                    list.iter().all(|session| {
                        session.status.as_ref().is_some_and(|status| status.phase == flotilla_resources::TerminalSessionPhase::Stopped)
                    })
                });
                abandoned && vessel_released && checkouts_released && sessions_stopped
            }
        })
        .await;
        for handle in controller_handles {
            handle.abort();
            let _ = handle.await;
        }
        return;
    }

    let teardown_checkout_path = if matches!(completion_action, CompletionAction::Land) {
        // The convoy's checkout, held for the launch its record names.
        let convoy = convoys.get(NAMESPACE, &convoy_name).await.expect("convoy");
        let holder = flotilla_resources::convoy::engine::checkout_holder(&convoy).expect("held for its launch");
        let checkout = daemon
            .lifecycle_reads()
            .checkouts()
            .and_then(|checkouts| checkouts.held(&holder))
            .expect("held checkouts")
            .into_iter()
            .find(|checkout| !checkout.reading.ended())
            .expect("convoy checkout should exist");
        let checkout_path = checkout.ready_path().expect("checkout should be ready under its path").to_owned();
        // Merged into main, and pushed: origin holds the branch at its head.
        for args in [
            ["update-ref", "refs/remotes/origin/main", "HEAD"].as_slice(),
            ["update-ref", "refs/remotes/origin/stage4a-work", "HEAD"].as_slice(),
        ] {
            let status = ProcessCommand::new("git").arg("-C").arg(&checkout_path).args(args).status().expect("prepare pushed state");
            assert!(status.success());
        }
        Some(checkout_path)
    } else {
        None
    };

    record_successful_empty_branch_scan(&daemon, &convoy_name).await;
    daemon
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyWorkForceComplete {
                    convoy: format!("convoy-a@{NAMESPACE}"),
                    work: "implement".to_string(),
                    message: Some(match completion_action {
                        CompletionAction::Land => "https://github.com/flotilla-org/flotilla/pull/884".to_string(),
                        CompletionAction::Retain | CompletionAction::AbandonLive => "done".to_string(),
                    }),
                })
                .build(),
        )
        .await
        .expect("convoy completion command should succeed");
    if matches!(completion_action, CompletionAction::Land) {
        publish_merged_change_request(&surface, 884, "test-host").await;
    }

    wait_until(|| {
        let convoys = convoys.clone();
        let convoy_name = convoy_name.clone();
        async move {
            matches!(
                convoys.get(NAMESPACE, &convoy_name).await.ok().and_then(|convoy| convoy.status).as_ref(),
                Some(status)
                    if status.phase == ConvoyPhase::Landed
                        && matches!(status.work.get("implement"), Some(task) if task.phase == WorkPhase::Complete)
            )
        }
    })
    .await;

    if let Some(checkout_path) = teardown_checkout_path {
        // A released launch stays as history (#3108): the vessel is gone once its launch ends.
        let reads = daemon.lifecycle_reads();
        wait_until(|| {
            let convoys = convoys.clone();
            let checkout_path = checkout_path.clone();
            let convoy_name = convoy_name.clone();
            let released = reads
                .vessels()
                .and_then(|vessels| vessels.get(&launch, None))
                .is_ok_and(|record| record.is_some_and(|record| record.reading.ended()));
            async move {
                convoys
                    .get(NAMESPACE, &convoy_name)
                    .await
                    .ok()
                    .and_then(|convoy| convoy.status)
                    .is_some_and(|status| status.phase == ConvoyPhase::Landed)
                    && released
                    && !Path::new(&checkout_path).exists()
            }
        })
        .await;
    }

    if matches!(completion_action, CompletionAction::Land) {
        wait_until(|| {
            let terminals = surface.listed::<TerminalSession>();
            // Ended launches stay as history: each session's newest launch is released.
            async move {
                terminals.local(NAMESPACE).await.is_ok_and(|list| {
                    list.iter().all(|session| {
                        session.status.as_ref().is_some_and(|status| status.phase == flotilla_resources::TerminalSessionPhase::Stopped)
                    })
                })
            }
        })
        .await;
    }

    for handle in controller_handles {
        handle.abort();
        let _ = handle.await;
    }
}

pub(super) async fn record_successful_empty_branch_scan(daemon: &InProcessDaemon, convoy: &str) {
    flotilla_store::note_convoy(
        &daemon.convoy_engine_path(),
        &*daemon.resource_reads().keyed::<Convoy>(),
        NAMESPACE,
        convoy,
        &flotilla_resources::ConvoyStatusPatch::RecordBranchSubjectScan { at: flotilla_resources::clock::now() },
    )
    .await
    .expect("record empty branch discovery for test provider");
}

/// What creation reports for `launch` admitted in `project`: the launch's address.
pub(super) fn created_launch(project: &str, launch: &str) -> CommandValue {
    let project = flotilla_address::Address::project(project).expect("project address");
    CommandValue::ConvoyCreated {
        name: flotilla_resources::convoy::engine::launch_address(&project, launch).expect("launch address").to_string(),
    }
}

pub(super) async fn convoy_record_name(surface: &ResourceReads, role: &str) -> String {
    surface
        .listed::<Convoy>()
        .newest_labelled(NAMESPACE, &BTreeMap::from([(flotilla_resources::ROLE_LABEL.to_string(), role.to_string())]))
        .await
        .expect("list convoy by role")
        .unwrap_or_else(|| panic!("convoy role {role}"))
        .object
        .metadata
        .name
}
