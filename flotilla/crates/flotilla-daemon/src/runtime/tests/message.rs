use super::*;
use crate::runtime::primitives::{turn_key, type_turn, typed_together, Typed, Waited};
use flotilla_terminal::drafts::ComposerDrafts;

#[tokio::test(start_paused = true)]
async fn redelivery_refreshes_live_codex_crews_and_ignores_externally_managed_homes() {
    use std::os::unix::fs::PermissionsExt;

    // Owned Shared homes rotate on the host. Pushed and user-mounted homes
    // retain agent rotation, while explicit homes opt out. Exhaust all three
    // transport cases through the real host registry and environment manager.
    for transport in ["pushed", "shared", "user-mount"] {
        let shared = transport == "shared";
        let temp = TempDir::new().expect("tempdir");
        let config_base = temp.path().join("config");
        fs::create_dir_all(&config_base).expect("config directory");
        fs::write(config_base.join("daemon.toml"), "machine_id = \"codex-redelivery-test\"\n").expect("daemon config");
        let home = temp.path().join("home");
        let central = home.join(".config/flotilla/credentials/codex-central/auth.json");
        fs::create_dir_all(central.parent().expect("central credential directory")).expect("central credential directory");
        fs::write(&central, "{\"tokens\":{\"access_token\":\"access-token-one\"}}").expect("central auth");
        fs::set_permissions(&central, fs::Permissions::from_mode(0o600)).expect("protect central auth");
        let config = Arc::new(ConfigStore::with_base(config_base));
        let daemon = InProcessDaemon::new(
            Vec::new(),
            Arc::clone(&config),
            fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
            HostName::new("dinghy"),
        )
        .await;
        let material = Arc::new(test_agent_material_registry(Arc::new(TestEnvVars::new([
            ("HOME", home.display().to_string()),
            (FLOTILLA_SKILLS_DIR_ENV, write_test_skill_sources(temp.path()).display().to_string()),
        ]))));
        engine_environments(&daemon);
        let state = ControllerRuntimeState::new(
            Arc::clone(&daemon),
            config,
            Arc::new(ProviderRegistry::new()),
            None,
            "host-test".to_string(),
            "host-direct-host-test".to_string(),
        )
        .with_agent_material(Arc::clone(&material));
        let required = BTreeSet::from(["codex".to_string()]);
        let deliveries = material.prepare("work", &required, &BTreeMap::new()).await.expect("initial delivery");
        let codex_home = deliveries[0].mount.host_path.as_path().to_path_buf();

        for (name, env) in
            [("work", BTreeMap::new()), ("external-home", BTreeMap::from([("CODEX_HOME".to_string(), "/image/codex".to_string())]))]
        {
            let spec = EnvironmentSpec {
                docker: Some(flotilla_resources::DockerEnvironmentSpec {
                    image_build_ref: None,
                    host_ref: "host-test".to_string(),
                    image: "test".to_string(),
                    declared_agent_adapters: required.clone(),
                    required_agent_adapters: required.clone(),
                    pull_policy: Default::default(),
                    mounts: Vec::new(),
                    env,
                    devices: Vec::new(),
                }),
                ..Default::default()
            };
            engine_environments(&daemon).put_ready(name, &spec, None, &format!("container-{name}"), Default::default());
        }

        // The guest process boundary records the protected files call; the registry
        // and redelivery loop are real and must select only the managed vessel.
        struct GuestCredentialRunner(PathBuf);
        #[async_trait]
        impl CommandRunner for GuestCredentialRunner {
            async fn run(&self, _: &str, _: &[&str], _: &Path, _: &ChannelLabel) -> Result<String, String> {
                unreachable!()
            }
            async fn run_output(&self, _: &str, _: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
                unreachable!()
            }
            async fn exists(&self, _: &str, _: &[&str]) -> bool {
                false
            }
            async fn write_file_with_mode(&self, path: &Path, content: &str, mode: u32) -> Result<(), String> {
                assert_eq!(path, Path::new(flotilla_credentials::CONTAINER_CODEX_HOME).join("auth.json"));
                assert_eq!(mode, 0o400);
                fs::write(&self.0, content).unwrap();
                Ok(())
            }
        }
        let guest_auth = temp.path().join("guest-auth.json");
        let id = EnvironmentId::new("work");
        daemon
            .register_provisioned_environment(
                id.clone(),
                Arc::new(CodexTestEnvironment {
                    mounts: if transport == "pushed" {
                        Vec::new()
                    } else {
                        let mut mount = deliveries[0].mount.clone();
                        if transport == "user-mount" {
                            let source = temp.path().join("user-home");
                            fs::create_dir_all(&source).unwrap();
                            mount.host_path = DaemonHostPath::new(source);
                        }
                        vec![mount]
                    },
                    inner: TestInteriorEnvironment {
                        id,
                        image: ImageId::new("test"),
                        runner: Arc::new(GuestCredentialRunner(guest_auth.clone())),
                        env_vars: HashMap::new(),
                        destroyed: Arc::new(AtomicBool::new(false)),
                    },
                }),
                EnvironmentBag::new(),
                Some(pooled_registry()),
            )
            .unwrap();

        fs::write(&central, "{\"tokens\":{\"access_token\":\"access-token-two\"}}").expect("rotate central auth");
        redeliver_codex_credentials(&state).await.expect("redeliver the rotated credential");

        if shared {
            assert!(!guest_auth.exists(), "mounted homes must rotate on the host without a guest push");
        } else {
            assert!(fs::read_to_string(&guest_auth).unwrap().contains("access-token-two"));
        }
        let delivered = codex_home.join("auth.json");
        assert!(
            fs::read_to_string(&delivered).expect("delivered credential").contains("access-token-two"),
            "a live crew must be moved onto the refresher's current token"
        );
        assert_eq!(
            fs::metadata(&delivered).expect("delivered credential metadata").permissions().mode() & 0o777,
            0o400,
            "redelivery must keep the crew's copy read-only"
        );
        assert!(
            !home.join(".local/share/flotilla/agent-homes/external-home").exists(),
            "an externally managed CODEX_HOME is not ours to deliver into"
        );
    }
}

// A permission prompt after submission proves the turn was accepted;
// retrying would interrupt that new turn and duplicate its text.
#[tokio::test(start_paused = true)]
async fn hookless_submission_needing_permission_is_confirmed_without_retry() {
    let pool = HooklessComposerPool {
        inner: FakeTerminalPool::new(),
        submitted_screen: "Would you like to run the following command?\n› 1. Yes\n  2. No",
    };
    pool.inner
        .add_sessions(vec![ProviderTerminalSession::builder()
            .session_name("agent".into())
            .status(TerminalStatus::Running)
            .screen_activity(ScreenActivity::Stable)
            .build()])
        .await;
    pool.inner.set_captured_screen("agent", "› Ask Codex to do anything").await;
    let adapters = AgentAdapterRegistry::discover(
        &EnvironmentBag::new().with(EnvironmentAssertion::binary("codex", "/tools/codex")),
        Arc::new(DiscoveryMockRunner::builder().build()),
    );
    let outcome =
        submit_and_confirm(&pool, &ComposerDrafts::default(), adapters.get("codex").map(|a| &**a), "agent", "review wake", "turn:k")
            .await
            .expect("submit");
    assert_eq!(outcome, TerminalDeliveryOutcome::Confirmed);
    assert_eq!(pool.inner.delivered.lock().await.len(), 1);
}

// A new turn may retain its idle composer and active redraws briefly after
// submission. Working evidence within the grace window confirms it once.
#[tokio::test(start_paused = true)]
async fn hookless_submission_waits_for_delayed_working_evidence_with_composer_visible() {
    let pool = Arc::new(HooklessComposerPool { inner: FakeTerminalPool::new(), submitted_screen: "› Ask Codex to do anything" });
    pool.inner
        .add_sessions(vec![ProviderTerminalSession::builder()
            .session_name("agent".into())
            .status(TerminalStatus::Running)
            .screen_activity(ScreenActivity::Active)
            .build()])
        .await;
    pool.inner.set_captured_screen("agent", "› Ask Codex to do anything").await;
    let adapters = AgentAdapterRegistry::discover(
        &EnvironmentBag::new().with(EnvironmentAssertion::binary("codex", "/tools/codex")),
        Arc::new(DiscoveryMockRunner::builder().build()),
    );
    let adapter = adapters.get("codex").expect("adapter").clone();
    let submit_pool = pool.clone();
    let submit = tokio::spawn(async move {
        submit_and_confirm(&*submit_pool, &ComposerDrafts::default(), Some(&*adapter), "agent", "review wake", "turn:k").await
    });
    tokio::task::yield_now().await;
    assert_eq!(pool.inner.delivered.lock().await.len(), 1);
    tokio::time::advance(Duration::from_millis(1900)).await;
    assert!(!submit.is_finished());
    assert_eq!(pool.inner.delivered.lock().await.len(), 1);
    pool.inner.set_captured_screen("agent", "• Working (1s • esc to interrupt)\n› Ask Codex to do anything").await;
    tokio::time::advance(Duration::from_millis(100)).await;
    assert_eq!(submit.await.expect("task").expect("delivery"), TerminalDeliveryOutcome::Confirmed);
    assert_eq!(pool.inner.delivered.lock().await.len(), 1);
}

// #2705: isolated redraws and short Working/Idle runs, each with and without a
// submission error, through the real Codex adapter and terminal-pool boundary.
// No flicker permits a second write; only a full stable second confirms the
// queued submission.
#[tokio::test(start_paused = true)]
async fn flickering_codex_confirmation_never_resends() {
    for run_length in 1..=3usize {
        for accepted_then_error in [false, true] {
            let mut pool = DeliveryProbePool::new(vec![ScreenActivity::Stable]);
            pool.submission_error = accepted_then_error;
            pool.screens.push("› Ask Codex to do anything".into());
            for index in 0..24 {
                pool.screens.push(if (index / run_length).is_multiple_of(2) {
                    "• Working (10m • esc to interrupt)\n› Ask Codex to do anything".into()
                } else {
                    "› Ask Codex to do anything".into()
                });
            }
            let adapters = AgentAdapterRegistry::discover(
                &EnvironmentBag::new().with(EnvironmentAssertion::binary("codex", "/tools/codex")),
                Arc::new(DiscoveryMockRunner::builder().build()),
            );
            let outcome = submit_and_confirm(
                &pool,
                &ComposerDrafts::default(),
                adapters.get("codex").map(|adapter| &**adapter),
                "agent",
                "wake",
                "turn:k",
            )
            .await
            .expect("uncertain submission");
            let failure =
                if accepted_then_error { TerminalDeliveryFailure::WriteUnanswered } else { TerminalDeliveryFailure::SubmissionUnconfirmed };
            assert_eq!(outcome, TerminalDeliveryOutcome::Unconfirmed(failure));
            assert_eq!(pool.deliveries.load(Ordering::SeqCst), 1);
            assert_eq!(pool.retries.load(Ordering::SeqCst), 0);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn accepted_but_unconfirmed_delivery_is_never_retyped() {
    let pool = DeliveryProbePool::new(vec![ScreenActivity::Stable]);

    let outcome =
        submit_and_confirm(&pool, &ComposerDrafts::default(), None, "agent", "stuck handoff", "turn:k").await.expect("delivery outcome");

    assert_eq!(outcome, TerminalDeliveryOutcome::Unconfirmed(TerminalDeliveryFailure::SubmissionUnconfirmed));
    assert_eq!(pool.deliveries.load(Ordering::SeqCst), 1);
    assert_eq!(pool.retries.load(Ordering::SeqCst), 0);
}

// Behaviour (cleat#411): a turn the pool already accepted under its key is not typed again, but
// held from when it was accepted; one accepted so long ago that its hold ran out was judged lost
// and is retyped once, under a key naming when it was first accepted. Run 4 R4-5: either repeat is
// logged at info, naming the turn's message and its session, though the pool writes nothing for it.
// One whose agent's hooks tell what it takes up may still wait, however old (#5496): it is not retyped.
// Nor is one judged lost that carries a message replaced since, which would be given again (#5921).
#[tokio::test(start_paused = true)]
async fn a_keyed_turn_is_typed_once_unless_it_was_judged_lost() {
    let now = flotilla_resources::clock::now();
    let ms = |at: chrono::DateTime<chrono::Utc>| u64::try_from(at.timestamp_millis()).expect("after the epoch");
    let recent = ms(now - chrono::Duration::minutes(1));
    let lapsed = ms(now - flotilla_resources::delivery_hold::DELIVERY_HOLD_FOR - chrono::Duration::minutes(1));
    let messages = vec!["message-review".to_string()];
    let key = turn_key(&messages);
    let turns = [(recent, false, true, false), (lapsed, false, true, true), (lapsed, true, true, false), (lapsed, false, false, false)];
    for (accepted_at, hooked, all_wait, retyped) in turns {
        let (logging, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
        let _logging = tracing::dispatcher::set_default(&logging);
        let pool = KeyedPool { inner: FakeTerminalPool::new(), accepted: std::sync::Mutex::new([(key.clone(), accepted_at)].into()) };
        pool.inner
            .add_sessions(vec![ProviderTerminalSession::builder()
                .session_name("agent".into())
                .status(TerminalStatus::Running)
                .screen_activity(ScreenActivity::Stable)
                .build()])
            .await;
        let turn = Typed { text: "review", messages: &messages, prompt: None, hold_over: false, hooked, all_wait };
        let outcome = type_turn(&pool, &ComposerDrafts::default(), None, "agent", turn, now).await.expect("an outcome");
        let written = pool.inner.delivered.lock().await.len();
        let logged = logs.text();
        if !all_wait {
            assert_eq!((written, outcome), (0, TerminalDeliveryOutcome::Lost), "{logged}");
            continue;
        }
        let repeat =
            logged.lines().find(|line| line.contains("a keyed turn repeat")).unwrap_or_else(|| panic!("no repeat logged: {logged}"));
        assert!(repeat.contains("INFO") && repeat.contains("session=agent") && repeat.contains("message-review"), "{repeat}");
        if retyped {
            assert_eq!(written, 1, "a lapsed turn is retyped once");
            assert!(pool.accepted.lock().unwrap().contains_key(&format!("{key}@{lapsed}")), "under its first acceptance");
            assert_ne!(outcome, TerminalDeliveryOutcome::AlreadyTyped { at_unix_ms: lapsed });
            assert!(repeat.contains("judged lost"), "{repeat}");
        } else {
            assert_eq!(written, 0, "a turn typed before is not typed again");
            assert_eq!(outcome, TerminalDeliveryOutcome::AlreadyTyped { at_unix_ms: accepted_at });
            assert!(repeat.contains("wrote nothing now"), "{repeat}");
        }
    }
}

// Behaviour (#5921): one judged lost that was typed again since is known by that, though it carries a
// message replaced since: it is held, and what waits of it is not typed beside it.
#[tokio::test(start_paused = true)]
async fn a_turn_typed_again_before_one_of_its_messages_ended_is_held() {
    let now = flotilla_resources::clock::now();
    let ms = |at: chrono::DateTime<chrono::Utc>| u64::try_from(at.timestamp_millis()).expect("after the epoch");
    let recent = ms(now - chrono::Duration::minutes(1));
    let lapsed = ms(now - flotilla_resources::delivery_hold::DELIVERY_HOLD_FOR - chrono::Duration::minutes(1));
    let messages = vec!["kept".to_string(), "replaced".to_string()];
    let key = turn_key(&messages);
    let accepted = [(format!("{key}@{lapsed}"), recent), (key, lapsed)];
    let pool = KeyedPool { inner: FakeTerminalPool::new(), accepted: std::sync::Mutex::new(accepted.into()) };
    let turn = Typed { text: "both", messages: &messages, prompt: None, hold_over: false, hooked: false, all_wait: false };
    let outcome = type_turn(&pool, &ComposerDrafts::default(), None, "agent", turn, now).await.expect("an outcome");
    assert_eq!(outcome, TerminalDeliveryOutcome::AlreadyTyped { at_unix_ms: recent });
    assert_eq!(pool.inner.delivered.lock().await.len(), 0);
}

// Behaviour (#5921): the pool is asked for the turns that may have been typed of the messages that waited
// together. Of `first`, `second`, `third` and `fourth`, sent a second apart, each case names those
// that wait still, those that ended and when, and those withheld; the turns typed and when; and which
// turn is found.
#[tokio::test]
async fn a_turn_is_found_by_all_it_carried() {
    let names = ["first", "second", "third", "fourth"].map(str::to_owned);
    let sent = |index: usize| chrono::DateTime::<chrono::Utc>::from_timestamp(100 + index as i64, 0).expect("a time");
    let (waits, withheld) = ((None, true), (None, false));
    let ended = |at: usize| (Some(sent(at)), false);
    let cases = [
        ("one was replaced", vec![waits, ended(9), waits], vec![(vec![0, 1, 2], 1)], false, Some(vec![0, 1, 2])),
        ("one ended before the turn was typed", vec![waits, ended(1), waits], vec![(vec![0, 2], 1)], false, Some(vec![0, 2])),
        ("one is withheld", vec![waits, withheld, waits, waits], vec![(vec![0, 2], 1)], false, Some(vec![0, 2])),
        ("one is withheld now that was typed", vec![waits, withheld, waits], vec![(vec![0, 1, 2], 1)], false, Some(vec![0, 1, 2])),
        ("typed again without the one that ended", vec![waits, ended(9)], vec![(vec![0, 1], 1), (vec![0], 2)], false, Some(vec![0])),
        ("typed alone before", vec![waits, ended(9)], vec![(vec![0, 1], 2), (vec![0], 1)], false, Some(vec![0, 1])),
        ("all wait, and no transcript shows it", vec![waits, waits], vec![(vec![0, 1], 1)], true, None),
        ("one ended, and no transcript shows it", vec![waits, ended(9)], vec![(vec![0, 1], 1)], true, Some(vec![0, 1])),
        ("none was typed", vec![waits, ended(9), waits], vec![], false, None),
    ];
    for (case, messages, typed, ended, found) in cases {
        let key = |turn: &[usize]| turn_key(&turn.iter().map(|index| names[*index].clone()).collect::<Vec<_>>());
        let accepted = typed.iter().map(|(turn, at)| (key(turn), *at)).collect();
        let pool = KeyedPool { inner: FakeTerminalPool::new(), accepted: std::sync::Mutex::new(accepted) };
        let waited = |(index, (until, waits)): (usize, (Option<_>, bool))| Waited { sent: sent(index), until, waits };
        let messages: Vec<_> = messages.into_iter().enumerate().map(waited).collect();
        assert_eq!(typed_together(&pool, "agent", &names, &messages, None, ended).await, Ok(found), "{case}");
    }
}

// Environment boundary fixture: retain the same interior runner while exposing
// the provider's realized mounts to the production environment manager.
struct CodexTestEnvironment {
    inner: TestInteriorEnvironment,
    mounts: Vec<ProvisionedMount>,
}
#[async_trait]
impl ProvisionedEnvironment for CodexTestEnvironment {
    flotilla_discovery_testkit::injected_environment_handle!();
    fn id(&self) -> &EnvironmentId {
        self.inner.id()
    }
    fn image(&self) -> &ImageId {
        self.inner.image()
    }
    fn provisioned_mounts(&self) -> Vec<ProvisionedMount> {
        self.mounts.clone()
    }
    fn runner(&self) -> Arc<dyn CommandRunner> {
        self.inner.runner()
    }
    async fn observe(&self) -> flotilla_environment::environment::ProviderObservation {
        self.inner.observe().await
    }
    async fn env_vars(&self) -> Result<HashMap<String, String>, VesselError> {
        self.inner.env_vars().await
    }
    async fn destroy(&self) -> Result<(), String> {
        self.inner.destroy().await
    }
}
