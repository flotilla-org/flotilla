use super::*;

pub(super) struct DeliveryProbePool {
    pub(super) inputs: StdMutex<Vec<String>>,
    pub(super) activities: Vec<ScreenActivity>,
    pub(super) observations: AtomicUsize,
    pub(super) deliveries: AtomicUsize,
    pub(super) lifecycle_changes: AtomicUsize,
    pub(super) retries: AtomicUsize,
    pub(super) screens: Vec<String>,
    pub(super) submission_error: bool,
    pub(super) working_after_delivery: bool,
    pub(super) recent_controller_input: AtomicBool,
    pub(super) controller_attached: AtomicBool,
    pub(super) draft: StdMutex<Option<String>>,
    pub(super) controller_refusals: AtomicUsize,
    pub(super) submission_attempts: AtomicUsize,
    pub(super) submission_attempted: tokio::sync::Notify,
}

impl DeliveryProbePool {
    pub(super) fn new(activities: Vec<ScreenActivity>) -> Self {
        assert!(!activities.is_empty(), "delivery probe needs at least one activity state");
        Self {
            inputs: StdMutex::new(Vec::new()),
            activities,
            observations: AtomicUsize::new(0),
            deliveries: AtomicUsize::new(0),
            lifecycle_changes: AtomicUsize::new(0),
            retries: AtomicUsize::new(0),
            screens: Vec::new(),
            submission_error: false,
            working_after_delivery: false,
            recent_controller_input: AtomicBool::new(false),
            controller_attached: AtomicBool::new(false),
            draft: StdMutex::new(None),
            controller_refusals: AtomicUsize::new(0),
            submission_attempts: AtomicUsize::new(0),
            submission_attempted: tokio::sync::Notify::new(),
        }
    }
}

#[async_trait]
impl TerminalPool for DeliveryProbePool {
    fn tracks_session_liveness(&self) -> bool {
        true
    }

    async fn list_sessions(&self) -> Result<Vec<ProviderTerminalSession>, String> {
        let observation = self.observations.fetch_add(1, Ordering::SeqCst);
        let screen_activity = self.activities.get(observation).copied().unwrap_or_else(|| *self.activities.last().expect("activity state"));
        Ok(vec![ProviderTerminalSession {
            session_name: "agent".to_string(),
            status: TerminalStatus::Running,
            working_directory: Some(ExecutionEnvironmentPath::new("/workspace")),
            screen_activity: Some(screen_activity),
            draft_set_aside: false,
        }])
    }

    async fn ensure_session(
        &self,
        _session_name: &str,
        _command: &str,
        _cwd: &ExecutionEnvironmentPath,
        _env_vars: &TerminalEnvVars,
        _tags: &[TerminalSessionTag],
    ) -> Result<(), String> {
        self.lifecycle_changes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn kill_session(&self, _session_name: &str) -> Result<(), String> {
        self.lifecycle_changes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn capture_screen(&self, _: &str) -> Result<Option<String>, String> {
        if self.working_after_delivery && self.deliveries.load(Ordering::SeqCst) > 0 {
            return Ok(Some("• Working (1s • esc to interrupt)".into()));
        }
        let index = self.observations.load(Ordering::SeqCst).saturating_sub(1);
        Ok(self.screens.get(index).or_else(|| self.screens.last()).cloned())
    }

    async fn deliver(&self, _session_name: &str, text: &str) -> Result<(), String> {
        self.inputs.lock().expect("captured input log").push(text.to_string());
        self.deliveries.fetch_add(1, Ordering::SeqCst);
        if self.submission_error {
            Err("reply lost after PTY accepted input".into())
        } else {
            Ok(())
        }
    }

    // Process boundary fake: the daemon guard refuses before any PTY bytes.
    async fn guarded_deliver(&self, session: &str, text: &str, _key: &str) -> Result<flotilla_terminal::TerminalSubmission, String> {
        self.submission_attempts.fetch_add(1, Ordering::SeqCst);
        self.submission_attempted.notify_one();
        if self.controller_refusals.try_update(Ordering::SeqCst, Ordering::SeqCst, |left| left.checked_sub(1)).is_ok() {
            return Ok(flotilla_terminal::TerminalSubmission::Refused("controller input is not idle".into()));
        }
        self.deliver(session, text).await?;
        Ok(flotilla_terminal::TerminalSubmission::Submitted { keyed: false })
    }

    async fn operator_deliver(&self, session: &str, text: &str) -> Result<(), String> {
        self.deliver(session, text).await
    }
}

// This fake stands in for the external PTY and harness: submission starts
// a working turn, and the scenario explicitly ends it at the composer.
pub(super) struct HooklessComposerPool {
    pub(super) inner: FakeTerminalPool,
    pub(super) submitted_screen: &'static str,
}

#[async_trait]
impl TerminalPool for HooklessComposerPool {
    async fn list_sessions(&self) -> Result<Vec<ProviderTerminalSession>, String> {
        self.inner.list_sessions().await
    }

    async fn capture_screen(&self, id: &str) -> Result<Option<String>, String> {
        self.inner.capture_screen(id).await
    }

    async fn deliver(&self, id: &str, text: &str) -> Result<(), String> {
        self.inner.deliver(id, text).await?;
        self.inner.set_captured_screen(id, self.submitted_screen).await;
        Ok(())
    }

    async fn ensure_session(
        &self,
        _: &str,
        _: &str,
        _: &ExecutionEnvironmentPath,
        _: &TerminalEnvVars,
        _: &[TerminalSessionTag],
    ) -> Result<(), String> {
        unreachable!("scenario starts with a running crew")
    }

    async fn kill_session(&self, _: &str) -> Result<(), String> {
        unreachable!("scenario never tears down its crew")
    }
}

/// A pool that records each turn's key as cleat's keyed send does (cleat#411), holding keys a
/// previous daemon's turns were accepted under, by when.
pub(super) struct KeyedPool {
    pub(super) inner: FakeTerminalPool,
    pub(super) accepted: std::sync::Mutex<std::collections::BTreeMap<String, u64>>,
}

#[async_trait]
impl TerminalPool for KeyedPool {
    async fn list_sessions(&self) -> Result<Vec<ProviderTerminalSession>, String> {
        self.inner.list_sessions().await
    }

    async fn capture_screen(&self, id: &str) -> Result<Option<String>, String> {
        self.inner.capture_screen(id).await
    }

    async fn guarded_deliver(&self, id: &str, text: &str, key: &str) -> Result<flotilla_terminal::TerminalSubmission, String> {
        if let Some(at_unix_ms) = self.accepted.lock().expect("keys").get(key).copied() {
            return Ok(flotilla_terminal::TerminalSubmission::AlreadySubmitted { at_unix_ms });
        }
        self.inner.deliver(id, text).await?;
        let now = u64::try_from(flotilla_resources::clock::now().timestamp_millis()).expect("after the epoch");
        self.accepted.lock().expect("keys").insert(key.into(), now);
        Ok(flotilla_terminal::TerminalSubmission::Submitted { keyed: true })
    }

    async fn accepted(&self, _: &str, key: &str) -> Result<Option<u64>, String> {
        Ok(self.accepted.lock().expect("keys").get(key).copied())
    }

    async fn ensure_session(
        &self,
        _: &str,
        _: &str,
        _: &ExecutionEnvironmentPath,
        _: &TerminalEnvVars,
        _: &[TerminalSessionTag],
    ) -> Result<(), String> {
        unreachable!("scenario starts with a running crew")
    }

    async fn kill_session(&self, _: &str) -> Result<(), String> {
        unreachable!("scenario never tears down its crew")
    }
}

/// Reads crew session `name`'s screen as the terminal probe does, and records what it shows as
/// this home's observation of its launch, as of now.
pub(super) async fn refresh_message_test_attention(runtime: &TerminalControllerRuntime, name: &str) {
    let reads = runtime.state.daemon.lifecycle_reads();
    let terminals = reads.terminals(flotilla_resources::lifecycle_reads::TerminalsOnly::LAUNCH).expect("terminal sessions");
    let launch = terminals.get(name, None).expect("read launch").expect("attention holder");
    let mut observation =
        runtime.observe_attention(name, &launch, &Default::default()).await.expect("terminal observation").expect("observed attention");
    if let Some(attention) = &mut observation.attention {
        attention.as_of = flotilla_resources::clock::now();
    }
    terminals.observations().update(&launch.name, |held| {
        held.observe(observation.attention, None, observation.occupancy);
    });
}

// The vessel pool's process boundary exposes a Cleat endpoint; lifecycle behavior
// uses the shared in-memory terminal pool, with no subprocess or live host.
pub(super) struct AttachableToolPool(pub(super) FakeTerminalPool);

#[async_trait]
impl TerminalPool for AttachableToolPool {
    fn tracks_session_liveness(&self) -> bool {
        true
    }
    async fn list_sessions(&self) -> Result<Vec<ProviderTerminalSession>, String> {
        self.0.list_sessions().await
    }
    async fn ensure_session(
        &self,
        name: &str,
        command: &str,
        cwd: &ExecutionEnvironmentPath,
        env: &TerminalEnvVars,
        tags: &[TerminalSessionTag],
    ) -> Result<(), String> {
        self.0.ensure_session(name, command, cwd, env, tags).await
    }
    async fn kill_session(&self, name: &str) -> Result<(), String> {
        self.0.kill_session(name).await
    }
    async fn cleat_endpoint(&self, session: &str) -> Result<Option<flotilla_protocol::result_set::CleatEndpoint>, String> {
        Ok(Some(flotilla_protocol::result_set::CleatEndpoint {
            runtime_root: "/vessel/cleat".into(),
            daemon: "vessel-daemon".into(),
            session: session.into(),
        }))
    }
}

// Process-boundary stand-in for cleat: controller input closes an unverifiable
// fence, and only a matched composer selector plus quiet time can replace it.
// The scenario uses the real CleatTerminalPool parser and command construction.
pub(super) struct ControllerCleatRunner {
    pub(super) probe: Arc<DeliveryProbePool>,
    pub(super) recognizer_installed: AtomicBool,
    /// What this cleat keeps of the session's cleared drafts; None for one that cannot.
    pub(super) set_aside: Option<StdMutex<Vec<String>>>,
    /// No submission is answered while set, as none reaches a daemon that has stopped.
    pub(super) stopped_before_submission: AtomicBool,
}

impl ControllerCleatRunner {
    pub(super) fn new(probe: Arc<DeliveryProbePool>) -> Self {
        Self {
            probe,
            recognizer_installed: AtomicBool::new(false),
            set_aside: Some(StdMutex::default()),
            stopped_before_submission: AtomicBool::new(false),
        }
    }
}

#[async_trait]
impl CommandRunner for ControllerCleatRunner {
    async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
        panic!("unexpected command discovery in delivery scenario")
    }

    async fn run(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &std::path::Path,
        label: &flotilla_provider_runtime::ChannelLabel,
    ) -> Result<String, String> {
        let output = self.run_output(cmd, args, cwd, label).await?;
        if output.success() {
            Ok(output.stdout)
        } else {
            Err(output.stderr)
        }
    }

    async fn run_output(
        &self,
        _cmd: &str,
        args: &[&str],
        _cwd: &std::path::Path,
        _label: &flotilla_provider_runtime::ChannelLabel,
    ) -> Result<flotilla_provider_runtime::CommandOutput, String> {
        use flotilla_provider_runtime::CommandOutput;
        let start = args
            .iter()
            .position(|arg| {
                matches!(*arg, "list" | "capture" | "inspect" | "recognizer" | "send" | "clear-composer" | "restore-composer" | "wait")
            })
            .expect("cleat operation in controlled client envelope");
        let args = &args[start..];
        let quiet = !self.probe.recent_controller_input.load(Ordering::SeqCst);
        let refusal = |reason: &str| Ok(CommandOutput { stdout: String::new(), stderr: reason.into(), exit_code: Some(1) });
        let stdout = match args[0] {
            "list" => {
                self.probe.observations.fetch_add(1, Ordering::SeqCst);
                serde_json::json!([{"id":"agent","status":if self.probe.controller_attached.load(Ordering::SeqCst) {"Attached"} else {"Detached"},
                    "draft_set_aside": self.set_aside.as_ref().is_some_and(|held| !held.lock().unwrap().is_empty())}]).to_string()
            }
            "capture" => self.probe.capture_screen("agent").await?.unwrap_or_default(),
            "inspect" => {
                let draft = self.probe.draft.lock().unwrap().clone().unwrap_or_default();
                let recognizer = self
                    .recognizer_installed
                    .load(Ordering::SeqCst)
                    .then(|| serde_json::json!({"id":"codex","error":null,"observation":{"roles":[{"role":"composer","value":draft}]}}));
                serde_json::json!({"last_controller_input_at": if quiet {0} else {flotilla_resources::clock::now().timestamp_millis()}, "recognizer":recognizer})
                    .to_string()
            }
            "recognizer" => {
                assert_eq!(args, ["recognizer", "set", "agent", "codex"]);
                self.recognizer_installed.store(true, Ordering::SeqCst);
                String::new()
            }
            "clear-composer" => {
                let draft = args.iter().find_map(|arg| arg.strip_prefix("--draft=")).expect("exact draft guard, including leading hyphens");
                assert!(args.windows(2).any(|pair| pair == ["--controller-idle", "2m"]));
                if args.contains(&"--set-aside") && self.set_aside.is_none() {
                    let stderr = "error: unexpected argument '--set-aside' found\n".into();
                    return Ok(CommandOutput { stdout: String::new(), stderr, exit_code: Some(2) });
                }
                if !quiet || self.probe.draft.lock().unwrap().as_deref() != Some(draft) {
                    return refusal("not-matched: composer changed before clear");
                }
                if args.contains(&"--set-aside") {
                    self.set_aside.as_ref().expect("an option this cleat knows").lock().unwrap().push(draft.into());
                }
                *self.probe.draft.lock().unwrap() = None;
                String::new()
            }
            "restore-composer" => {
                let mut held = self.set_aside.as_ref().expect("a command this cleat knows").lock().unwrap();
                if !held.is_empty() {
                    if !quiet || self.probe.draft.lock().unwrap().is_some() {
                        return refusal("not-matched: composer holds a draft");
                    }
                    *self.probe.draft.lock().unwrap() = Some(std::mem::take(&mut *held).join("\n"));
                }
                String::new()
            }
            "wait" => String::new(),
            // Asks only whether a turn was typed under the key: this cleat accepted none before.
            "send" if args.contains(&"--paste") && args.contains(&"--key") => return refusal("not-matched: no such composer"),
            "send" if args.contains(&"--paste") => {
                // A restored draft: pasted behind the controller fence, never submitted.
                assert!(!args.contains(&"--submit"));
                assert!(args.windows(2).any(|pair| pair == ["--controller-idle", "2s"]));
                if !quiet {
                    return refusal("controller-active: recent input (controller.cause=quiet-time)");
                }
                self.probe.draft.lock().unwrap().get_or_insert_default().push_str(args.last().unwrap());
                String::new()
            }
            "send" => {
                self.probe.submission_attempts.fetch_add(1, Ordering::SeqCst);
                if self.stopped_before_submission.load(Ordering::SeqCst) {
                    std::future::pending::<()>().await;
                }
                if !quiet {
                    return refusal("controller-active: recent input (controller.cause=quiet-time)");
                }
                if !args.windows(2).any(|pair| pair == ["--if", "composer[value='']"])
                    || !args.windows(2).any(|pair| pair == ["--controller-idle", "2s"])
                {
                    return refusal("controller-active: unverifiable echo (controller.cause=fence-unverifiable)");
                }
                if self.probe.draft.lock().unwrap().is_some() {
                    return refusal("not-matched: composer holds a draft");
                }
                assert!(self.recognizer_installed.load(Ordering::SeqCst));
                self.probe.deliver("agent", args.last().unwrap()).await?;
                String::new()
            }
            other => panic!("unexpected cleat operation {other}"),
        };
        Ok(CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) })
    }
}

/// What `request`'s launch starts with.
pub(super) fn starting(request: &TerminalLaunchRequest) -> TerminalStart {
    let brief = match &request.source {
        TerminalLaunchSource::Tool { .. } => None,
        TerminalLaunchSource::Agent { brief, .. } => Some(brief.clone()),
    };
    TerminalStart { env: request.env.clone(), brief }
}

/// `request`'s launch as its controller is handed it to start: its session's first.
pub(super) fn requested(request: &TerminalLaunchRequest) -> TerminalRecord {
    let name = first_launch(&request.session);
    let now = flotilla_resources::clock::now();
    TerminalRecord {
        home: "host-test".into(),
        environment: request.environment.clone(),
        environment_home: "host-test".into(),
        vessel: request.vessel.clone(),
        role: request.role.clone(),
        pool: request.pool.clone(),
        cwd: request.cwd.clone(),
        agent_session: matches!(request.source, TerminalLaunchSource::Agent { .. }).then(|| name.clone()),
        program: match &request.source {
            TerminalLaunchSource::Tool { command } => TerminalProgram::Tool { command: command.clone() },
            TerminalLaunchSource::Agent { capability, adapter, model, .. } => {
                TerminalProgram::Agent { capability: capability.clone(), adapter: adapter.clone(), model: model.clone() }
            }
        },
        requested_at: now,
        since: now,
        reading: flotilla_protocol::LifecycleReading::InProgress,
        facts: None,
        name,
    }
}

/// The terminal sessions `daemon` holds, as they read.
pub(super) fn sessions_here(daemon: &InProcessDaemon) -> Vec<CrewSession> {
    let sessions = crew_sessions::listed(daemon.lifecycle_reads().as_ref()).expect("terminal sessions");
    sessions.into_iter().filter(|session| session.here()).collect()
}

/// The name of session `session`'s first launch: a crew's id is its launch name (#3108).
pub(super) fn first_launch(session: &str) -> String {
    format!("{session}#1")
}
