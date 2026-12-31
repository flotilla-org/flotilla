//! #4931: a crew can write to the tracker its convoy's issue comes from, when that tracker is a
//! GitHub repository its code token does not reach, with no widening of its code access.
//!
//! Each test admits a convoy for an issue, stands its crew on an environment of this host's own
//! processes, and drives credential delivery as crew operations do. The GitHub App's HTTP is
//! replayed; what the test reads back is what the vessel holds: its token files and its `gh`.

use std::borrow::Cow;

use super::*;
use crate::runtime::credentials::RuntimeWorkCredentialReconciler;
use crate::testkits::engine::{admit_convoy, engine};
use flotilla_engine_convoys_testkit::{agent, convoy};
use flotilla_protocol::{IssueRef, IssueSource, IssueState};
use tokio_util::task::AbortOnDropHandle;

const CREDENTIAL: &str = "github-app";

/// The installation token GitHub mints for the code repository, as the App's grant asks for it:
/// the repository, with the App's own permissions.
const CODE_MINT: &str = r#"
  - channel: http
    method: POST
    url: "https://api.github.com/app/installations/9876/access_tokens"
    request_body: '{"repositories":["flotilla"]}'
    status: 201
    response_body: '{"token":"code-one","expires_at":"2099-01-01T00:00:00Z","permissions":{"contents":"write","issues":"write","metadata":"read","pull_requests":"write"}}'
  - channel: http
    method: POST
    url: "https://api.github.com/graphql"
    request_headers:
      authorization: "Bearer code-one"
    status: 200
    response_body: '{"data":{"viewer":{"login":"flotilla-crew-rehearsal[bot]","databaseId":4987}}}'
"#;

/// The issues-only token for the wheelhouse tracker: that repository, with `issues: write` alone.
const TRACKER_MINT: &str = r#"
  - channel: http
    method: POST
    url: "https://api.github.com/app/installations/9876/access_tokens"
    request_body: '{"repositories":["wheelhouse"],"permissions":{"issues":"write"}}'
    status: 201
    response_body: '{"token":"issues-one","expires_at":"2099-01-01T00:00:00Z","permissions":{"issues":"write","metadata":"read"}}'
"#;

/// This host's process runner, with `gh` found at a stand-in: the real `gh` is the network
/// boundary, and this one prints the token it was handed.
struct StandInGh {
    gh: PathBuf,
}

#[async_trait]
impl CommandRunner for StandInGh {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        ProcessCommandRunner.run(cmd, args, cwd, label).await
    }
    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        if cmd == "sh" && args == ["-c", "command -v gh"] {
            return Ok(CommandOutput { stdout: self.gh.to_string_lossy().into_owned(), stderr: String::new(), exit_code: Some(0) });
        }
        ProcessCommandRunner.run_output(cmd, args, cwd, label).await
    }
    async fn run_with_input(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        label: &ChannelLabel,
        input: Cow<'_, [u8]>,
    ) -> Result<String, String> {
        ProcessCommandRunner.run_with_input(cmd, args, cwd, label, input).await
    }
    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        ProcessCommandRunner.exists(cmd, args).await
    }
    async fn path_exists(&self, path: &Path) -> Result<bool, String> {
        ProcessCommandRunner.path_exists(path).await
    }
    async fn writable_config_base(&self, preferred: Option<&Path>, fallback: &Path) -> Result<PathBuf, String> {
        ProcessCommandRunner.writable_config_base(preferred, fallback).await
    }
    async fn write_file(&self, path: &Path, content: &str) -> Result<(), String> {
        ProcessCommandRunner.write_file(path, content).await
    }
    async fn write_file_with_mode(&self, path: &Path, content: &str, mode: u32) -> Result<(), String> {
        ProcessCommandRunner.write_file_with_mode(path, content, mode).await
    }
}

/// A daemon delivering the GitHub App credential `github-app`, granted for flotilla-org/flotilla,
/// to the crews on `env-a`.
struct TrackerDelivery {
    temp: TempDir,
    daemon: Arc<InProcessDaemon>,
    state: Arc<ControllerRuntimeState>,
    store: Arc<CredentialStore>,
    session: Session,
    repository: RepositoryKey,
    _controller: AbortOnDropHandle<()>,
}

impl TrackerDelivery {
    async fn new(machine: &str, interactions: &[&str]) -> Self {
        let temp = TempDir::new().expect("tempdir");
        let config_base = temp.path().join("config");
        fs::create_dir_all(&config_base).expect("config directory");
        fs::write(config_base.join("daemon.toml"), format!("machine_id = \"{machine}\"\n")).expect("daemon config");
        let config = Arc::new(ConfigStore::with_base(config_base));
        let daemon = InProcessDaemon::new(
            Vec::new(),
            Arc::clone(&config),
            fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
            HostName::new("test-host"),
        )
        .await;
        let surface = daemon.resource_reads();
        let repository = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("GitHub repository");
        let key = repository.key();
        surface.keyed::<Repository>().create(NAMESPACE, &empty_meta(&key.to_string()), repository).await.expect("repository");
        let app_id = temp.path().join("app-id");
        let private_key = temp.path().join("app.pem");
        fs::write(&app_id, "12345").expect("App id");
        // A throwaway key pair, never registered with an App: the replayed HTTP checks no signature.
        fs::write(&private_key, flotilla_credentials_testkit::GITHUB_APP_TEST_PRIVATE_KEY).expect("App key");
        surface
            .keyed::<CredentialSpec>()
            .create(
                NAMESPACE,
                &empty_meta(CREDENTIAL),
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
            .expect("credential declaration");
        let gh = temp.path().join("stand-in-gh");
        fs::write(&gh, "#!/bin/sh\nprintf '%s' \"$GH_TOKEN\"\n").expect("stand-in gh");
        std::fs::set_permissions(&gh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).expect("stand-in gh mode");
        let runner: Arc<dyn CommandRunner> = Arc::new(StandInGh { gh });
        let session = Session::replaying_from_str(&format!("interactions:{}", interactions.concat()), Masks::new());
        let store = Arc::new(CredentialStore::new_with_http(
            crate::kind_reads::credential_reads(&surface),
            NAMESPACE,
            Arc::new(TestEnvVars::new([("HOME", temp.path().to_string_lossy().into_owned())])),
            EnvironmentBag::new(),
            Arc::clone(&runner),
            Arc::new(ReplayHttpClient::new(session.clone())),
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
            .with_credential_store(Arc::clone(&store)),
        );
        let id = EnvironmentId::new("env-a");
        daemon
            .register_provisioned_environment(
                id.clone(),
                Arc::new(TestInteriorEnvironment {
                    id,
                    image: ImageId::new("test-image"),
                    runner,
                    env_vars: HashMap::new(),
                    destroyed: Arc::new(AtomicBool::new(false)),
                }),
                EnvironmentBag::new(),
                Some(pooled_registry()),
            )
            .expect("register test environment");
        engine_environments(&daemon);
        let mut delivery = CredentialDelivery::new(Arc::clone(&state)).expect("a credential store");
        delivery.start().await.expect("nothing to deliver");
        let controller = AbortOnDropHandle::new(tokio::spawn(delivery.run(state.controller_metrics.for_kind("CredentialDelivery"))));
        Self { temp, daemon, state, store, session, repository: key, _controller: controller }
    }

    /// Admits a convoy dispatched for issue `number` of `tracker` (`owner/name` on github.com), its
    /// crew running on `env-a` with `github-app` scoped to flotilla-org/flotilla.
    async fn dispatch(&self, name: &str, tracker: &str, number: u64) {
        self.dispatch_permitted(name, tracker, number, BTreeMap::new()).await;
    }

    /// [`Self::dispatch`] of a crew admitted with `permissions` on its credential.
    async fn dispatch_permitted(&self, name: &str, tracker: &str, number: u64, permissions: BTreeMap<String, BTreeMap<String, String>>) {
        // As dispatch carries it: the issue as the tracker answered, its subject derived from it.
        let issue = flotilla_resources::ConvoyIssue {
            reference: IssueRef {
                source: IssueSource { service: "https://github.com".into(), scope: tracker.into() },
                id: number.to_string(),
            },
            repository_ref: None,
            snapshot: flotilla_resources::IssueSnapshot {
                title: format!("issue {number}"),
                body: None,
                state: IssueState::Open,
                labels: Vec::new(),
                as_of: flotilla_resources::clock::now(),
            },
        };
        let requirement = VesselRequirement::builder()
            .name("work".to_string())
            .credential_refs(BTreeSet::from([CREDENTIAL.to_string()]))
            .credential_scopes(BTreeMap::from([(CREDENTIAL.to_string(), BTreeSet::from([self.repository.clone()]))]))
            .credential_permissions(permissions)
            .crew(vec![agent("coder")])
            .build();
        let spec = ConvoySpec::builder()
            .project_ref(NAMESPACE.into())
            .workflow_ref("test".to_string())
            .build()
            .with_subjects(vec![issue], None)
            .expect("subjects");
        let launch = admit_convoy(&self.daemon, convoy(name, spec, credential_work(requirement))).await;
        let fixture = engine(&self.daemon);
        let host = self.daemon.local_host_id().expect("local host").to_string();
        let vessel = fixture.vessels.request(&launch, "work", &host);
        fixture.vessels.ready(&vessel, "env-a");
        create_credential_test_session(&fixture.terminals, &format!("{name}-session"), &vessel, "env-a");
    }

    /// Delivers `env-a` as a crew handoff does, once the grant watch holds the grants.
    async fn deliver(&self) {
        let reconciler = RuntimeWorkCredentialReconciler { state: Arc::downgrade(&self.state) };
        tokio::time::timeout(Duration::from_secs(30), async {
            while let Err(error) = flotilla_crew::ports::WorkCredentialReconciler::reconcile(&reconciler, NAMESPACE, "env-a").await {
                tracing::debug!(%error, "delivery not yet possible");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("env-a is delivered");
    }

    fn credential_file(&self, name: &str) -> PathBuf {
        self.temp.path().join("credentials").join(CREDENTIAL).join(name)
    }

    /// What the crew's `gh` hands the real `gh`, called with `arguments`.
    fn gh_token(&self, arguments: &[&str]) -> String {
        let output = ProcessCommand::new("sh")
            .arg(self.credential_file("gh"))
            .args(arguments)
            .env("GITHUB_TOKEN_FILE", self.credential_file("token"))
            .env_remove("GH_REPO")
            .output()
            .expect("run the crew's gh");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    async fn card(&self) -> Vec<flotilla_capability_contract::CredentialCapability> {
        flotilla_capability_contract::SessionCapabilitySource::credentials(&*self.store, "env-a", &BTreeSet::from([CREDENTIAL.to_string()]))
            .await
            .expect("delivered capabilities")
    }
}

// A crew dispatched for a wheelhouse issue holds its code token, unchanged, and beside it an
// issues-only token for flotilla-org/wheelhouse: the mint names that repository and asks for
// `issues: write` alone. Its `gh` uses that token for calls naming the tracker, and the code token
// for every other; Git has the code token only.
#[tokio::test(start_paused = true)]
async fn a_crew_for_another_repositorys_issue_holds_an_issues_only_token_for_it() {
    let fixture = TrackerDelivery::new("issue-tracker-wheelhouse", &[CODE_MINT, TRACKER_MINT]).await;
    fixture.dispatch("placeholder-reasons-918", "flotilla-org/wheelhouse", 918).await;
    fixture.deliver().await;
    tokio::time::timeout(Duration::from_secs(30), async {
        while !fixture.credential_file("issues-repositories").exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the refresh pass mints the issues-only token");
    fixture.session.assert_complete();

    assert_eq!(fs::read_to_string(fixture.credential_file("token")).expect("code token"), "code-one");
    assert_eq!(fs::read_to_string(fixture.credential_file("issues-token")).expect("issues token"), "issues-one");
    assert_eq!(fixture.gh_token(&["issue", "comment", "918", "-R", "flotilla-org/wheelhouse", "--body", "done"]), "issues-one");
    assert_eq!(fixture.gh_token(&["api", "repos/flotilla-org/wheelhouse/issues/918/labels", "-f", "labels[]=enhancement"]), "issues-one");
    assert_eq!(fixture.gh_token(&["pr", "create", "--title", "fix"]), "code-one", "the checkout's own repository");
    assert_eq!(fixture.gh_token(&["issue", "comment", "4931", "-R", "flotilla-org/flotilla", "--body", "done"]), "code-one");
    let gitconfig = fs::read_to_string(fixture.temp.path().join("credentials/gitconfig")).expect("gitconfig");
    assert!(!gitconfig.contains("issues-token"), "Git never reads the issues-only token: {gitconfig}");

    let card = fixture.card().await;
    let names = card.iter().map(|credential| credential.name.as_str()).collect::<Vec<_>>();
    assert_eq!(names, [CREDENTIAL, "github-app#issues"]);
    assert_eq!(card[0].repositories, ["flotilla"], "the code token's reach is unchanged");
    assert_eq!(card[1].repositories, ["wheelhouse"]);
    assert_eq!(
        card[1].permissions,
        Some(BTreeMap::from([("issues".to_string(), "write".to_string()), ("metadata".to_string(), "read".to_string())]))
    );
}

// #5468: a crew admitted to read, for a wheelhouse issue, holds a code token and an issues-only
// token which both only read, and is told so.
#[tokio::test(start_paused = true)]
async fn a_crew_that_only_reads_holds_no_token_that_writes() {
    let code = CODE_MINT
        .replace(
            r#""repositories":["flotilla"]}'"#,
            r#""repositories":["flotilla"],"permissions":{"contents":"read","issues":"read","metadata":"read"}}'"#,
        )
        .replace(
            r#"{"contents":"write","issues":"write","metadata":"read","pull_requests":"write"}"#,
            r#"{"contents":"read","issues":"read","metadata":"read"}"#,
        );
    let tracker = TRACKER_MINT.replace(r#""issues":"write""#, r#""issues":"read""#);
    let fixture = TrackerDelivery::new("issue-tracker-reader", &[&code, &tracker]).await;
    let reads = ["contents", "issues", "metadata"].map(|name| (name.to_string(), "read".to_string()));
    let permissions = BTreeMap::from([(CREDENTIAL.to_string(), BTreeMap::from(reads))]);
    fixture.dispatch_permitted("reader-918", "flotilla-org/wheelhouse", 918, permissions).await;
    fixture.deliver().await;
    tokio::time::timeout(Duration::from_secs(30), async {
        while !fixture.credential_file("issues-repositories").exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the refresh pass mints the issues-only token");
    fixture.session.assert_complete();
    let card = flotilla_capability_contract::credential_card(&fixture.card().await);
    assert!(card.contains("Your access to GitHub is read-only"), "{card}");
}

// A crew for an issue of the repository its code token already reaches is delivered exactly as
// before: one mint, one token, and its `gh` uses the code token for the tracker too. An issues-only
// token minted for that tracker before a restart, while the code token did not reach it, is
// removed rather than left for the wrapper to route to.
#[tokio::test(start_paused = true)]
async fn a_crew_for_its_own_repositorys_issue_gets_nothing_extra() {
    let fixture = TrackerDelivery::new("issue-tracker-flotilla", &[CODE_MINT]).await;
    fs::create_dir_all(fixture.credential_file("")).expect("credential directory");
    fs::write(fixture.credential_file("issues-token"), "stale-issues").expect("stale issues token");
    fs::write(fixture.credential_file("issues-repositories"), "flotilla-org/flotilla\n").expect("stale trackers");
    fixture.dispatch("issue-scoped-tokens-4931", "flotilla-org/flotilla", 4931).await;
    fixture.deliver().await;
    // Passes enough for a second mint to have been tried.
    tokio::time::sleep(Duration::from_secs(120)).await;
    fixture.deliver().await;
    fixture.session.assert_complete();

    assert!(!fixture.credential_file("issues-token").exists());
    assert!(!fixture.credential_file("issues-repositories").exists());
    assert_eq!(fixture.gh_token(&["issue", "comment", "4931", "-R", "flotilla-org/flotilla", "--body", "done"]), "code-one");
    let names = fixture.card().await.into_iter().map(|credential| credential.name).collect::<Vec<_>>();
    assert_eq!(names, [CREDENTIAL]);
}

// An issues-only token GitHub refuses leaves the code token standing, and is tried again at its
// backoff, not at the next pass: a refused mint does not spin against GitHub. The retry mints it.
#[tokio::test(start_paused = true)]
async fn a_refused_issues_only_token_is_retried_at_its_backoff() {
    const REFUSED: &str = r#"
  - channel: http
    method: POST
    url: "https://api.github.com/app/installations/9876/access_tokens"
    request_body: '{"repositories":["wheelhouse"],"permissions":{"issues":"write"}}'
    status: 422
    response_body: '{"message":"There is at least one repository that does not exist or is not accessible to the parent installation."}'
"#;
    let fixture = TrackerDelivery::new("issue-tracker-refused", &[CODE_MINT, REFUSED, TRACKER_MINT]).await;
    fixture.dispatch("placeholder-reasons-918", "flotilla-org/wheelhouse", 918).await;
    fixture.deliver().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.store.github_app_refresh_failures().await.is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the refused mint is a failing refresh");
    let failures = fixture.store.github_app_refresh_failures().await;
    assert_eq!(failures[0].credential_name.as_deref(), Some(CREDENTIAL), "told as its credential's");
    let retry = fixture.store.next_github_app_refresh_at().await.expect("a retry is scheduled");
    assert!(retry >= flotilla_resources::clock::now() + chrono::Duration::seconds(20), "the retry waits for its backoff: {retry}");
    assert!(!fixture.credential_file("issues-token").exists());
    assert_eq!(fixture.gh_token(&["issue", "comment", "918", "-R", "flotilla-org/wheelhouse", "--body", "done"]), "code-one");

    tokio::time::timeout(Duration::from_secs(120), async {
        while !fixture.credential_file("issues-repositories").exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the retry mints the issues-only token");
    fixture.session.assert_complete();
    assert_eq!(fixture.gh_token(&["issue", "comment", "918", "-R", "flotilla-org/wheelhouse", "--body", "done"]), "issues-one");
    assert!(fixture.store.github_app_refresh_failures().await.is_empty());
}

// #5445: a container's shells commit as its crews do: by the bot of the App whose credential the
// vessel holds, which here is not the lab's.
#[tokio::test(start_paused = true)]
async fn a_containers_own_environment_names_the_bot_of_its_app() {
    let fixture = TrackerDelivery::new("container-identity", &[CODE_MINT]).await;
    let runner: Arc<dyn CommandRunner> = Arc::new(StandInGh { gh: fixture.temp.path().join("stand-in-gh") });
    let home = fixture.temp.path().join("container-home").display().to_string();
    let inside = Arc::clone(&runner);
    let registry = pooled_registry_with_environment(move |id| {
        Arc::new(TestInteriorEnvironment {
            id,
            image: ImageId::new("test-image"),
            runner: inside,
            env_vars: HashMap::from([("HOME".to_string(), home)]),
            destroyed: Arc::new(AtomicBool::new(false)),
        }) as EnvironmentHandle
    });
    let config = Arc::new(ConfigStore::with_base(fixture.temp.path().join("config")));
    let state = Arc::new(
        ControllerRuntimeState::new(
            Arc::clone(&fixture.daemon),
            Arc::clone(&config),
            registry,
            Some(DaemonHostPath::new(fixture.temp.path().join("flotilla.sock"))),
            "test-host".to_string(),
            "host-direct-test".to_string(),
        )
        .with_environment_tools(fixed_environment_tools(fixture.temp.path()))
        .with_credential_store(Arc::clone(&fixture.store)),
    );
    let mut spec = docker_environment_spec("test-host", BTreeSet::new()).docker.expect("docker");
    spec.env = BTreeMap::from([
        (CREDENTIAL_REFS_ENV.to_string(), serde_json::json!([CREDENTIAL]).to_string()),
        (CREDENTIAL_SCOPES_ENV.to_string(), serde_json::json!({ CREDENTIAL: [fixture.repository] }).to_string()),
    ]);
    DockerControllerRuntime { state }.provision_docker("contained", &spec).await.expect("provision");
    fixture.session.assert_complete();

    let staged = runner.writable_config_base(None, config.state_dir().as_path()).await.expect("base").join("agent-environment");
    let shown = ProcessCommand::new("sh")
        .args(["-c", ". \"$1\"; echo \"$GIT_AUTHOR_NAME $GIT_COMMITTER_EMAIL\"", "sh"])
        .arg(&staged)
        .output()
        .expect("source the staged environment");
    assert_eq!(
        String::from_utf8_lossy(&shown.stdout).trim(),
        "flotilla-crew-rehearsal[bot] 4987+flotilla-crew-rehearsal[bot]@users.noreply.github.com"
    );
}

/// A frozen workflow whose one vessel is `requirement`.
fn credential_work(requirement: VesselRequirement) -> flotilla_resources::WorkflowSnapshot {
    flotilla_resources::WorkflowSnapshot {
        cascade: None,
        stall_nudges: Default::default(),
        supervision: None,
        exit: None,
        turn_delivery: Default::default(),
        vessels: vec![requirement],
    }
}
