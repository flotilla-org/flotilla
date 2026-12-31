use super::*;
use crate::server::environment_sockets::{EnvironmentSocketRegistry, EnvironmentSocketService};
use crate::testkits::engine::{engine, request_session};

pub(super) enum LaunchObservationRecord {
    Present,
    Missing,
    MissingEnvironment,
}

/// The binding of a requester's Claude subscription to `credential`, as admission opens it (#3907).
pub(super) fn pending_binding(
    convoy: &str,
    role: &str,
    credential: &str,
    account: &str,
    opened_at: flotilla_schema::Timestamp,
) -> flotilla_resources::account_access::PendingBinding {
    let access = ("claude-code", flotilla_agent::account_access::CLAUDE_SUBSCRIPTION);
    pending_binding_of(access, convoy, role, credential, account, opened_at)
}

/// As [`pending_binding`], of the access `item` declares.
pub(super) fn pending_binding_of(
    (item, access): (&str, &str),
    convoy: &str,
    role: &str,
    credential: &str,
    account: &str,
    opened_at: flotilla_schema::Timestamp,
) -> flotilla_resources::account_access::PendingBinding {
    use flotilla_resources::account_access::{
        binding_name, requester_address, AccessName, AccountBindingSpec, BindingState, CredentialName, EpochEntry, GrantName, GrantScope,
        Selection,
    };
    let access = AccessName(access.into());
    let mut epochs = flotilla_schema::Records::new();
    epochs.append(1, EpochEntry { epoch: "1".into(), observed_at: opened_at }).expect("epoch");
    let spec = AccountBindingSpec {
        requester: requester_address(Some("flotilla"), convoy, role).expect("requester"),
        item: item.into(),
        requirement: access.clone(),
        credential: CredentialName(credential.into()),
        account: Some(account.into()),
        grants: BTreeMap::from([(GrantName("claude-max-contained".into()), GrantScope { scope: "account".into() })]),
        selection: Selection::Pin { pinned_by: "test".into() },
        epochs,
        opened_at,
        state: flotilla_schema::State::new(BindingState::Open, opened_at),
    };
    flotilla_resources::account_access::PendingBinding { name: binding_name(convoy, role, &access), spec }
}

/// The binding of a requester's Codex access to `credential`, as admission opens it.
pub(super) fn pending_codex_binding(
    convoy: &str,
    role: &str,
    credential: &str,
    opened_at: flotilla_schema::Timestamp,
) -> flotilla_resources::account_access::PendingBinding {
    use flotilla_resources::account_access::{binding_name, AccessName};
    let mut pending = pending_binding(convoy, role, credential, "box-a@example.com", opened_at);
    pending.spec.requirement = AccessName(flotilla_agent::account_access::CODEX_LOGIN.into());
    pending.spec.item = "codex".into();
    pending.name = binding_name(convoy, role, &pending.spec.requirement);
    pending
}

/// Declares `credential` as the Codex login in `file`, which a new login is written to, and binds
/// the requester's Codex access to it, as admission does.
pub(super) async fn bind_codex_login(daemon: &InProcessDaemon, convoy: &str, role: &str, credential: &str, file: &Path) {
    write_codex_login(file, "access-one");
    declare_codex_login(daemon, credential, file).await;
    let now = flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
    daemon.account_records().open(NAMESPACE, vec![pending_codex_binding(convoy, role, credential, now)]).await.expect("Codex binding");
}

/// The credentials of a daemon whose login has a runtime directory under `root`, as a Linux host's
/// has.
pub(super) fn host_credentials(daemon: &InProcessDaemon, config: &ConfigStore, root: &Path) -> Arc<CredentialStore> {
    let runtime_dir = root.join("runtime");
    fs::create_dir_all(&runtime_dir).expect("runtime directory");
    Arc::new(CredentialStore::new(
        crate::kind_reads::credential_reads(&daemon.resource_reads()),
        NAMESPACE,
        Arc::new(TestEnvVars::new([("XDG_RUNTIME_DIR", runtime_dir.display().to_string())])),
        EnvironmentBag::new(),
        Arc::new(ProcessCommandRunner),
        config.state_dir().as_path().to_path_buf(),
    ))
}

/// Declares `credential` as the Codex login in `file`.
pub(super) async fn declare_codex_login(daemon: &InProcessDaemon, credential: &str, file: &Path) {
    let spec = CredentialSpecSpec {
        consumer: CredentialConsumer::CodexOauth { account_email: "box-a@example.com".into() },
        source: CredentialSource::File { path: file.display().to_string().into() },
        lifecycle: CredentialLifecycle::Refreshable,
        placement: CredentialPlacementRequirements::default(),
        authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
    };
    let credentials = daemon.resource_reads().keyed::<CredentialSpec>();
    credentials.create(NAMESPACE, &empty_meta(credential), spec).await.expect("Codex login declaration");
}

/// Writes `file` as `codex login` leaves it, live for eight hours. `access` names the login.
pub(super) fn write_codex_login(file: &Path, access: &str) {
    let claims = serde_json::json!({ "exp": (flotilla_resources::clock::now() + chrono::Duration::hours(8)).timestamp(), "sub": access });
    let token =
        format!("header.{}.signature", base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, claims.to_string()));
    let login = serde_json::json!({ "tokens": { "access_token": token, "refresh_token": "the-refresh-token" } });
    fs::create_dir_all(file.parent().expect("login directory")).expect("login directory");
    fs::write(file, login.to_string()).expect("Codex login");
}

/// The login a crew's `auth.json` holds, as [`write_codex_login`] named it. It is never one with
/// a refresh token.
pub(super) fn codex_login_held(auth: &str) -> String {
    let login: serde_json::Value = serde_json::from_str(auth).expect("auth.json");
    assert_eq!(login["tokens"]["refresh_token"], "", "a crew never holds the refresh token");
    let token = login["tokens"]["access_token"].as_str().expect("an access token");
    let claims = token.split('.').nth(1).expect("its claims");
    let claims = base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, claims).expect("base64");
    serde_json::from_slice::<serde_json::Value>(&claims).expect("claims")["sub"].as_str().expect("its name").to_owned()
}

/// Bind a requester's Claude subscription to `credential` at this daemon, as admission does (#3907).
pub(super) async fn bind_account(daemon: &InProcessDaemon, convoy: &str, role: &str, credential: &str, account: &str) {
    let now = flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
    daemon.account_records().open(NAMESPACE, vec![pending_binding(convoy, role, credential, account, now)]).await.expect("account binding");
}

/// As [`bind_account`], but the binding is opened at another home, `ahead` later on that home's
/// clock than this host's, and arrives here as that home's replica.
pub(super) async fn bind_account_from_home(
    daemon: &InProcessDaemon,
    home: &str,
    convoy: &str,
    role: &str,
    credential: &str,
    ahead: chrono::Duration,
) {
    use flotilla_resources::account_access::AccountRecords;
    let target = daemon.decided_store();
    let other = flotilla_provisioning_testkit::other_home_for(&target, home);
    let accounts = flotilla_provisioning::engine::account::EngineAccounts::open(
        Arc::clone(other.service()),
        Arc::new(flotilla_store_testkit::PausedClock::start()),
    )
    .expect("other home accounts");
    let opened_at = flotilla_schema::Timestamp::from_datetime(&(flotilla_resources::clock::now() + ahead));
    accounts
        .open(NAMESPACE, vec![pending_binding(convoy, role, credential, "box-a@example.com", opened_at)])
        .await
        .expect("account binding at its home");
    other.replicate_to(&target);
}

/// Admit a launch of convoy `convoy` with one crew aboard work `work` in its workflow snapshot, as
/// admission does, and request the work's launch on this daemon's host: the crew's frozen skills
/// are what its access layer delivers. Returns the convoy's launch and the work's, which the
/// crew's sessions name.
pub(super) async fn freeze_crew(
    daemon: &InProcessDaemon,
    convoy: &str,
    role: &str,
    adapter: &str,
    skills: Vec<flotilla_resources::SkillCatalogEntry>,
) -> (String, String) {
    let crew = CrewSpec::builder()
        .role(role.to_string())
        .skills(flotilla_resources::ResolvedSkills { selected: skills, provenance: Vec::new() })
        .source(CrewSource::Agent {
            selector: Selector { capability: "code".into(), adapter: Some(adapter.into()), model: None, shape: None },
            prompt: None,
            brief_template: None,
        })
        .build();
    let status = flotilla_resources::WorkflowSnapshot {
        cascade: None,
        vessels: vec![VesselRequirement::builder().name("work".to_string()).crew(vec![crew]).build()],
        exit: None,
        turn_delivery: Default::default(),
        stall_nudges: Default::default(),
        supervision: None,
    };
    let engine = engine(daemon);
    let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).build();
    let convoy = flotilla_engine_convoys_testkit::launch(
        &daemon.convoy_engine_path(),
        flotilla_engine_convoys_testkit::convoy(convoy, spec, status),
    )
    .await;
    let vessel = engine.vessels.request(&convoy, "work", daemon.local_host_id().expect("local host").as_str());
    (convoy, vessel)
}

/// A frozen selection of `name` from the generation's `mattpocock-skills` source.
/// The token assignment a bound Claude launch runs with.
pub(super) fn claude_token_prefix(dir: &str) -> String {
    format!("CLAUDE_CODE_OAUTH_TOKEN=\"$(cat -- '{dir}/.flotilla-oauth-token')\" ")
}

pub(super) async fn assert_contained_claude_invocation_home(observation: LaunchObservationRecord) {
    let temp = TempDir::new().expect("tempdir");
    let config = Arc::new(ConfigStore::with_base(temp.path().join("config")));
    fs::create_dir_all(config.base_path()).expect("config directory");
    fs::write(config.base_path().join("daemon.toml"), "machine_id = \"contained-claude-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::clone(&config)).await;
    let reads = daemon.resource_reads();
    reads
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
        .expect("Claude credential declaration");
    // One launch holds another fleet's GitHub App credential, the others none.
    let app = matches!(observation, LaunchObservationRecord::Present);
    let repository = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("GitHub repository");
    let key = repository.key();
    reads.keyed::<Repository>().create(NAMESPACE, &empty_meta(&key.to_string()), repository).await.expect("repository");
    let app_id = temp.path().join("app-id");
    let private_key = temp.path().join("app.pem");
    fs::write(&app_id, "12345").expect("App id");
    fs::write(&private_key, flotilla_credentials_testkit::GITHUB_APP_TEST_PRIVATE_KEY).expect("App key");
    reads
        .keyed::<CredentialSpec>()
        .create(
            NAMESPACE,
            &empty_meta("github-app"),
            CredentialSpecSpec {
                consumer: CredentialConsumer::GithubApp {
                    actor_login: None,
                    installation_id: Some(9876),
                    installation_repository: None,
                    permissions: None,
                },
                source: CredentialSource::GithubApp {
                    app_id_path: app_id.to_string_lossy().into_owned().into(),
                    private_key_path: private_key.to_string_lossy().into_owned().into(),
                },
                lifecycle: CredentialLifecycle::Refreshable,
                placement: CredentialPlacementRequirements::default(),
                authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
            },
        )
        .await
        .expect("GitHub App credential declaration");
    let github = Session::replaying_from_str(
        r#"
interactions:
  - channel: http
    method: POST
    url: "https://api.github.com/app/installations/9876/access_tokens"
    status: 201
    response_body: '{"token":"code-one","expires_at":"2099-01-01T00:00:00Z"}'
  - channel: http
    method: POST
    url: "https://api.github.com/graphql"
    status: 200
    response_body: '{"data":{"viewer":{"login":"flotilla-crew-rehearsal[bot]","databaseId":4987}}}'
"#,
        Masks::new(),
    );
    // Managed launch cards read durable context, just as the live command does.
    let (convoy, vessel) = freeze_crew(&daemon, "demo", "coder", "claude-code", Vec::new()).await;

    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let env_id = EnvironmentId::new("contained-claude");
    if !matches!(observation, LaunchObservationRecord::MissingEnvironment) {
        let mut spec = docker_environment_spec("host-test", BTreeSet::from(["claude-code".into()]));
        spec.docker.as_mut().expect("docker").required_agent_adapters = BTreeSet::from(["claude-code".into()]);
        engine_environments(&daemon).request(env_id.as_str(), &spec, None);
    }
    // #3907: the requester's bound home, keyed by convoy and role.
    let crew_config_dir = flotilla_resources::account_access::requester_home(Path::new("/home/crew/flotilla"), &convoy, "coder", "claude");
    let runner: Arc<dyn CommandRunner> = Arc::new(CredentialInteriorRunner(
        DiscoveryMockRunner::builder()
            .tool_exists("claude", true)
            .on_run("sh", &["-c", "printf '%s' \"$PATH\""], Ok("/usr/bin".into()))
            .on_run("mkdir", &["-p", &crew_config_dir.to_string_lossy()], Ok(String::new()))
            .build(),
    ));
    let bag = EnvironmentBag::new()
        .with(EnvironmentAssertion::env_var("FLOTILLA_ENVIRONMENT_ID", env_id.to_string()))
        .with(EnvironmentAssertion::binary("claude", "/usr/local/bin/claude"))
        .with(EnvironmentAssertion::binary("git", "/usr/bin/git"));
    assert!(bag.find_env_var("CLAUDE_CONFIG_DIR").is_none(), "the contained discovery environment must reproduce udder");
    let pool = Arc::new(FakeTerminalPool::new());
    let mut contained_registry = ProviderRegistry::new();
    contained_registry.agent_adapters = AgentAdapterRegistry::discover(&bag, Arc::clone(&runner));
    contained_registry.terminal_pools.insert(
        "fake-terminals",
        ProviderDescriptor::named(ProviderCategory::TerminalPool, "fake-terminals"),
        pool.clone(),
    );
    let contained_registry = Arc::new(contained_registry);
    let forwards = Arc::default();
    let handle: EnvironmentHandle = Arc::new(CachedInterior {
        inner: TestInteriorEnvironment {
            id: env_id.clone(),
            image: ImageId::new("contained-image"),
            runner: Arc::clone(&runner),
            env_vars: HashMap::from([("HOME".to_string(), "/home/crew".to_string())]),
            destroyed: Arc::new(AtomicBool::new(false)),
        },
        cache: Arc::default(),
        forwards: Arc::clone(&forwards),
        mounts: Vec::new(),
        sent: Arc::default(),
    });
    daemon
        .register_provisioned_environment(env_id.clone(), Arc::clone(&handle), bag.clone(), Some(Arc::clone(&contained_registry)))
        .expect("register contained environment");

    let credential_store = Arc::new(CredentialStore::new_with_http(
        crate::kind_reads::credential_reads(&reads),
        NAMESPACE,
        Arc::new(TestEnvVars::new([("TEST_CLAUDE_TOKEN", "oauth-secret-material")])),
        bag,
        Arc::clone(&runner),
        Arc::new(ReplayHttpClient::new(github)),
        config.state_dir().as_path().to_path_buf(),
    ));
    let sockets = EnvironmentSocketService::new(
        Arc::new(tokio::sync::Mutex::new(EnvironmentSocketRegistry::new())),
        flotilla_protocol::DaemonHostPath::new(temp.path().join("sockets")),
        |listener, _, _| {
            tokio::spawn(async move {
                let _listener = listener;
                std::future::pending::<()>().await
            })
        },
    );
    let hooks = crate::server::HookEndpoint::listening_at("http://127.0.0.1:7878");
    engine_environments(&daemon);
    let state = Arc::new(
        ControllerRuntimeState::new(
            Arc::clone(&daemon),
            config,
            Arc::new(ProviderRegistry::new()),
            None,
            "host-test".to_string(),
            "host-direct-host-test".to_string(),
        )
        .with_credential_store(credential_store)
        .with_agent_material(Arc::new(AgentMaterialRegistry::new(Arc::new(TestEnvVars::new([] as [(&str, &str); 0])))))
        .with_environment_sockets(Some(sockets.clone()))
        .with_hook_endpoint(Some(hooks.clone())),
    );
    state
        .provisioned_environments
        .lock()
        .await
        .insert(handle.backing_id().to_string(), super::super::environments::ActiveProvisionedEnvironment { handle });
    let spec = TerminalLaunchRequest {
        session: "terminal-demo-work-coder".into(),
        environment: env_id.to_string(),
        vessel: Some(vessel.clone()),
        role: "coder".to_string(),
        pool: "fake-terminals".to_string(),
        cwd: workspace.display().to_string(),
        env: BTreeMap::from([
            ("DECLARED_VALUE".into(), "hello declared crew".into()),
            ("CLAUDE_CODE_OAUTH_TOKEN".into(), "superseded-spec-token".into()),
            ("GIT_AUTHOR_NAME".into(), "declared".into()),
        ]),
        source: TerminalLaunchSource::Agent {
            capability: "code".to_string(),
            adapter: Some("claude-code".to_string()),
            model: None,
            brief: flotilla_resources::TerminalBrief {
                artifact_digest: None,
                path: ".flotilla/briefs/coder.md".to_string(),
                content: "Implement the issue.".to_string(),
                copies: Vec::new(),
            },
        },
    };
    let launch_name = match observation {
        LaunchObservationRecord::Present => request_session(&daemon, &spec),
        _ => first_launch("terminal-demo-work-coder"),
    };
    bind_account(&daemon, &convoy, "coder", "claude-max", "test@example.com").await;
    let tag = |key: &str, value: String| flotilla_terminal::TerminalSessionTag { key: key.into(), value };
    let scopes = serde_json::json!({ "github-app": [key] }).to_string();
    let tags = match app {
        true => vec![tag(CREDENTIAL_REF_SESSION_TAG, "github-app".into()), tag(CREDENTIAL_SCOPES_SESSION_TAG, scopes)],
        false => Vec::new(),
    };

    let launched = TerminalControllerRuntime { state }
        .ensure_session(&TerminalRecord { name: launch_name.clone(), ..requested(&spec) }, &starting(&spec), &tags)
        .await
        .expect("launch contained Claude with its granted credential");

    let ensured = pool.ensured.lock().await;
    let [launch] = ensured.as_slice() else {
        panic!("expected exactly one contained Claude launch");
    };
    // #4173: a Docker vessel's crew runs with its declared environment, no login shell.
    assert!(launch.declared);
    // #2706: session declarations survive, and granted credentials override conflicts.
    assert!(launch.env_vars.iter().any(|(name, value)| name == "DECLARED_VALUE" && value == "hello declared crew"));
    assert!(!launch.env_vars.iter().any(|(_, value)| value == "superseded-spec-token"));
    // A Docker vessel's Claude Code posts its hooks through the agent's forward to the
    // vessel's own forwarded socket. Without a terminal to bind a token to, or a Docker
    // environment to forward into, it keeps command hooks.
    let value = |name: &str| launch.env_vars.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
    let recorded = forwards.lock().expect("forwards").clone();
    match observation {
        LaunchObservationRecord::Present => {
            let expected = hooks
                .vessel_claude_code_launch(
                    "http://127.0.0.1:15080",
                    daemon.lifecycle_reads().as_ref(),
                    NAMESPACE,
                    "terminal-demo-work-coder",
                )
                .await
                .expect("token");
            assert_eq!(value(flotilla_agent::CLAUDE_CODE_HOOK_URL_ENV), Some(expected.base_url));
            assert_eq!(value(flotilla_agent::CLAUDE_CODE_HOOK_TOKEN_ENV), Some(expected.token));
        }
        LaunchObservationRecord::Missing | LaunchObservationRecord::MissingEnvironment => {
            assert_eq!(value(flotilla_agent::CLAUDE_CODE_HOOK_TOKEN_ENV), None, "the overlay keeps command hooks");
        }
    }
    if matches!(observation, LaunchObservationRecord::MissingEnvironment) {
        assert!(recorded.is_empty(), "no Docker environment, no forward");
    } else {
        let host = sockets.prepare_agent_forward(env_id.clone()).await.expect("forwarded socket");
        let guest = PathBuf::from(flotilla_environment::environment::CONTAINED_DAEMON_FORWARD_SOCKET);
        assert_eq!(
            recorded,
            [(guest, Some(flotilla_environment::environment::CONTAINED_DAEMON_FORWARD_TCP), host.as_path().to_path_buf())]
        );
    }
    // #3907: the token reaches the process only from the plan's token file, read as it starts.
    assert!(
        !launch.env_vars.iter().any(|(name, _)| name == "CLAUDE_CODE_OAUTH_TOKEN"),
        "the session environment carries no token; the plan's file is the only source"
    );
    // #4012: the token lies in the requester's material directory, outside its home.
    let material = flotilla_resources::account_access::requester_material(Path::new("/home/crew/flotilla"), &convoy, "coder", "claude");
    let material = material.to_str().expect("a path in UTF-8");
    assert!(launch.env_vars.iter().any(|(name, value)| name == flotilla_agent::account_access::CLAUDE_OAUTH_TOKEN_FILE_ENV
        && value == &format!("{material}/.flotilla-oauth-token")));
    assert!(launch.command.contains(&claude_token_prefix(material)), "{}", launch.command);
    assert!(
        launch.env_vars.iter().any(|(name, value)| name == "CLAUDE_CONFIG_DIR" && value == crew_config_dir.display().to_string().as_str()),
        "the contained Claude process must receive the config directory owned by its adapter"
    );
    // The first turn includes the assignment and its capability card, never token material.
    assert!(launch.command.contains("Implement the issue."));
    assert!(launch.command.contains("## Your capabilities"));
    if matches!(observation, LaunchObservationRecord::MissingEnvironment) {
        assert!(launch.command.contains("Capabilities are currently unavailable"));
        assert!(launch.command.contains("flotilla crew capabilities"));
    } else {
        assert!(launch.command.contains("Account for `claude:subscription`: credential `claude-max` (account test@example.com)"));
    }
    assert!(!launch.command.contains("oauth-secret-material"));
    assert!(!launch.command.contains("superseded-spec-token"));
    assert_eq!(launch.initial_size, Some(CREW_SESSION_SIZE));
    // A crew's id is its launch name (#3108).
    assert!(launched.facts.agent.is_some(), "the contained launch resolves its crew's harness");
    // #5445: its commits are by the App's own bot, or by no account, whatever the session declares.
    let (author, email) = match app {
        true => ("flotilla-crew-rehearsal[bot]", "4987+flotilla-crew-rehearsal[bot]@users.noreply.github.com"),
        false => ("flotilla-crew", "flotilla-crew@flotilla.invalid"),
    };
    for (name, expected) in [
        ("FLOTILLA_CREW_ID", launch_name.as_str()),
        ("FLOTILLA_CONVOY", convoy.as_str()),
        ("FLOTILLA_VESSEL", vessel.as_str()),
        ("FLOTILLA_CREW_ROLE", "coder"),
        ("FLOTILLA_NAMESPACE", NAMESPACE),
        ("FLOTILLA_TERMINAL_SESSION", "terminal-demo-work-coder"),
        ("GIT_AUTHOR_NAME", author),
        ("GIT_AUTHOR_EMAIL", email),
        ("GIT_COMMITTER_NAME", author),
        ("GIT_COMMITTER_EMAIL", email),
    ] {
        assert_eq!(value(name).as_deref(), Some(expected), "contained launch's {name}");
    }
}
