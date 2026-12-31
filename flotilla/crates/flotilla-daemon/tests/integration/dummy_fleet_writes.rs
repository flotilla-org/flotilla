//! A `[dummy_fleet]` daemon run over copied stores, which name real forges,
//! repositories and issue sources, never writes to any of them.

use std::{
    collections::BTreeSet,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use flotilla_daemon_testkit::daemon::{ForgeTransport, TestDaemon, NAMESPACE};
use flotilla_fake_forge::recorded::ManualClock;
use flotilla_fake_forge::{FakeForge, ForgeSettings, InProcessClient, NewIssue, NewPull, RepoRef};
use flotilla_protocol::{commands::CommandValue, CommandAction, IssueSource, QueryId, QueryScope};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, HttpClient};
use flotilla_resources::{
    CredentialConsumer, CredentialLifecycle, CredentialSource, CredentialSpec, CredentialSpecSpec, Forge, ForgeKind, ForgeSpec,
    IssueSourceBindingSpec, Project, ProjectRepositorySpec, ProjectSpec, Repository, RepositoryKey, RepositorySpec,
};

pub(crate) const LAB_TOKEN: &str = "lab-daemon-token";

/// Every request that reached a real forge, by transport.
#[derive(Default)]
pub(crate) struct Outbound {
    reads: Mutex<Vec<String>>,
    writes: Mutex<Vec<String>>,
}

impl Outbound {
    fn record(&self, write: bool, request: String) {
        let log = if write { &self.writes } else { &self.reads };
        log.lock().expect("outbound log").push(request);
    }

    fn writes(&self) -> Vec<String> {
        self.writes.lock().expect("outbound log").clone()
    }
}

/// The Forgejo forge, served by the strict fake behind an HTTP stand-in.
pub(crate) struct ForgeHttp {
    pub(crate) outbound: Arc<Outbound>,
    pub(crate) forge: InProcessClient,
}

#[async_trait]
impl HttpClient for ForgeHttp {
    async fn execute(&self, request: reqwest::Request, label: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
        let write = !matches!(*request.method(), reqwest::Method::GET | reqwest::Method::HEAD | reqwest::Method::OPTIONS);
        self.outbound.record(write, format!("{} {}", request.method(), request.url()));
        self.forge.execute(request, label).await
    }
}

/// The host's `gh` and `git`: reads answer, writes are recorded.
pub(crate) struct ForgeCommands {
    pub(crate) outbound: Arc<Outbound>,
}

impl ForgeCommands {
    /// `git ls-remote --symref URL HEAD` as Git answers it behind the credential helpers on its
    /// command line: the helper the daemon's identity for URL's forge installs lets it through,
    /// and the refusal helper stops it with the reason it wrote.
    fn ls_remote(args: &[&str]) -> Result<String, String> {
        let url = args.iter().position(|arg| *arg == "--symref").and_then(|at| args.get(at + 1)).ok_or("ls-remote names no URL")?;
        let helper = args.iter().rev().filter_map(|arg| arg.strip_prefix("credential.")).find_map(|option| {
            let (scope, helper) = option.split_once(".helper=")?;
            (url.starts_with(scope) && !helper.is_empty()).then_some(helper)
        });
        match helper {
            Some(helper) if helper.contains("quit=1") => {
                Err(format!("could not read Username for `{url}`: the daemon's identity is refused"))
            }
            _ => Ok("ref: refs/heads/main\tHEAD\n".into()),
        }
    }

    fn is_write(cmd: &str, args: &[&str]) -> bool {
        match (cmd, args) {
            ("git", ["push", ..]) => true,
            ("gh", ["api", rest @ ..]) => {
                rest.iter().any(|arg| matches!(*arg, "-X" | "--method" | "-f" | "-F" | "--field" | "--raw-field" | "--input"))
            }
            ("gh", ["--version"] | ["auth", "status", ..]) => false,
            ("gh", [_, "view" | "list" | "status" | "checks", ..]) => false,
            ("gh", _) => true,
            _ => false,
        }
    }
}

#[async_trait]
impl CommandRunner for ForgeCommands {
    async fn run(&self, cmd: &str, args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
        let write = Self::is_write(cmd, args);
        if cmd == "gh" || write {
            self.outbound.record(write, format!("{cmd} {}", args.join(" ")));
        }
        match (cmd, args) {
            ("git", ["--version"]) => Ok("git version 2.43.0".into()),
            ("gh", ["--version"]) => Ok("gh version 2.49.0".into()),
            ("gh", ["auth", "status", ..]) => Ok("Logged in to github.com".into()),
            ("git", args) if args.contains(&"ls-remote") => Self::ls_remote(args),
            ("gh", ["api", "--include", endpoint]) if endpoint.starts_with("repos/acme/app/issues?") => Ok(format!(
                "HTTP/2.0 200 OK\n\n{}",
                serde_json::json!([{"number": 7, "title": "Real issue", "state": "open", "updated_at": "2026-12-01T00:00:00Z"}])
            )),
            ("gh", ["api", "--include", "repos/acme/app/issues/7"]) => Ok(format!(
                "HTTP/2.0 200 OK\n\n{}",
                serde_json::json!({
                    "number": 7,
                    "title": "Real issue",
                    "body": "The last line is lost when a file has no newline at its end.",
                    "state": "open",
                    "updated_at": flotilla_resources::clock::now().to_rfc3339(),
                })
            )),
            ("gh", ["api", "--include", endpoint]) if endpoint.starts_with("repos/acme/app/pulls/") => Ok(format!(
                "HTTP/2.0 200 OK\n\n{}",
                serde_json::json!({"number": 7, "title": "Real work", "head": {"ref": "feature"}, "base": {"ref": "main"}, "body": "Notes", "state": "open"})
            )),
            ("gh", ["api", "--include", endpoint]) if endpoint.contains("/pulls?head=") => Ok("HTTP/2.0 200 OK\n\n[]".into()),
            _ if write => Ok(String::new()),
            _ => Err(format!("{cmd} {args:?} is not available")),
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        self.run(cmd, args, cwd, label).await.map(|stdout| CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) })
    }

    async fn exists(&self, cmd: &str, _args: &[&str]) -> bool {
        matches!(cmd, "gh" | "git")
    }
}

/// A `[dummy_fleet]` daemon whose stores name a real GitHub repository and a
/// Forgejo repository on the strict fake forge, with the real providers for
/// both installed behind recording transports.
async fn copied_store_daemon(token: &Path) -> (TestDaemon, Arc<Outbound>, Vec<RepositoryKey>) {
    let fake = Arc::new(FakeForge::new("https://lab.example", Arc::new(ManualClock::new(flotilla_resources::clock::now()))));
    fake.add_forge("lab", ForgeSettings { token: LAB_TOKEN.into(), login: "daemon".into() }).expect("lab forge");
    let lab_repo = RepoRef::new("lab", "acme", "app");
    fake.seed_repository(&lab_repo, "main").expect("lab repository");
    let pull =
        NewPull { head: "feature".into(), base: "main".into(), title: "Real work".into(), body: "Notes".into(), user: None, draft: false };
    let number = fake.create_pull(&lab_repo, pull).expect("lab pull request").number;
    assert_eq!(number, 1);
    let issue = NewIssue { title: "Lab issue".into(), body: String::new(), labels: Vec::new(), assignees: Vec::new(), user: None };
    assert_eq!(fake.create_issue(&lab_repo, issue).expect("lab issue").number, 2);

    let outbound = Arc::new(Outbound::default());
    let forges = ForgeTransport {
        http: Arc::new(ForgeHttp { outbound: Arc::clone(&outbound), forge: InProcessClient::new(Arc::clone(&fake)) }),
        commands: Arc::new(ForgeCommands { outbound: Arc::clone(&outbound) }),
    };
    let daemon = TestDaemon::builder()
        .settings("host_name = \"rehearsal\"\n\n[credentials.forgejo]\nlab = \"lab-daemon\"\n")
        .forges(forges)
        .start()
        .await;

    let github = ForgeSpec::builder()
        .forge_id("github".into())
        .kind(ForgeKind::Github)
        .hosts(BTreeSet::from(["github.com".into()]))
        .https_url("https://github.com".into())
        .git_ssh_host("github.com".into())
        .build();
    let lab = ForgeSpec::builder()
        .forge_id("lab".into())
        .kind(ForgeKind::Forgejo)
        .hosts(BTreeSet::from(["lab.example".into()]))
        .https_url(fake.service_url("lab"))
        .git_ssh_host("lab.example".into())
        .build();
    let mut repositories = Vec::new();
    let mut sources = Vec::new();
    for forge in [github, lab] {
        daemon.apply::<Forge>(&forge.forge_id.clone(), forge.clone()).await;
        let spec =
            RepositorySpec::remote(format!("{}/acme/app", forge.https_url)).expect("remote").on_forge(&forge).expect("Forge identity");
        daemon.apply::<Repository>(&spec.key().to_string(), spec.clone()).await;
        repositories.push(spec.key());
        let source = IssueSource { service: forge.https_url.clone(), scope: "acme/app".into() };
        sources.push(IssueSourceBindingSpec { alias: Some(forge.forge_id.clone()), ..source.into() });
    }
    let credential = CredentialSpecSpec::builder()
        .consumer(CredentialConsumer::Forgejo { forge_ref: "lab".into(), username: "daemon".into() })
        .source(CredentialSource::File { path: token.to_string_lossy().into_owned().into() })
        .lifecycle(CredentialLifecycle::Static)
        .build();
    daemon.apply::<CredentialSpec>("lab-daemon", credential).await;
    let project = ProjectSpec::builder()
        .display_name("App".into())
        .default_workflow_ref("single-agent".into())
        .repositories(repositories.iter().map(|key| ProjectRepositorySpec::builder().repo(key.clone()).build()).collect())
        .issue_source_bindings(sources)
        .build();
    daemon.apply::<Project>("app", project).await;
    (daemon, outbound, repositories)
}

#[tokio::test(start_paused = true)]
async fn a_dummy_fleet_daemon_never_writes_to_the_forges_its_stores_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let token = dir.path().join("lab-token");
    std::fs::write(&token, format!("{LAB_TOKEN}\n")).expect("token");
    let (daemon, outbound, repositories) = copied_store_daemon(&token).await;
    let (github, lab) = (&repositories[0], &repositories[1]);
    for (repository, id) in [(github, "7"), (lab, "1")] {
        for action in [
            CommandAction::LinkIssuesToChangeRequest { change_request_id: id.into(), issue_ids: vec!["10".into()] },
            CommandAction::CloseChangeRequest { id: id.into() },
            CommandAction::MergeChangeRequest { id: id.into(), confirmed: true },
        ] {
            let result = daemon.execute_in(repository, action.clone()).await;
            assert!(
                matches!(&result, CommandValue::Error { message } if message.contains("dummy fleet refuses writes")),
                "{action:?} on {repository}: {result:?}"
            );
        }
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(outbound.writes(), Vec::<String>::new());
}

// #4707: an issues query row's page is its source's Forge root and the issue's path, for a GitHub
// and a Forgejo issue; the forge's own report of the URL is not read.
#[tokio::test(start_paused = true)]
async fn an_issue_rows_url_is_its_forges_root_and_the_issues_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let token = dir.path().join("lab-token");
    std::fs::write(&token, format!("{LAB_TOKEN}\n")).expect("token");
    let (daemon, _, _) = copied_store_daemon(&token).await;
    let query = QueryId::Issues { scope: QueryScope::new(NAMESPACE, "app"), search: None, label: None };
    let set = daemon.wait_query(query, |set| set.rows.as_issues().is_some_and(|rows| rows.len() == 2)).await;
    let urls: BTreeSet<_> = set.rows.as_issues().expect("issue rows").iter().map(|row| row.web_url.clone()).collect();
    assert_eq!(
        urls,
        BTreeSet::from([
            Some("https://github.com/acme/app/issues/7".to_owned()),
            Some("https://lab.example/lab/acme/app/issues/2".to_owned()),
        ])
    );
}

// #4414: a Repository whose forge has no daemon identity cannot learn its default branch; declaring
// that identity wakes the Repository on its forge.
#[tokio::test(start_paused = true)]
async fn declaring_a_forges_daemon_identity_wakes_the_repository_on_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let token = dir.path().join("daemon-token");
    std::fs::write(&token, format!("{LAB_TOKEN}\n")).expect("token");
    let fake = Arc::new(FakeForge::new("https://lab.example", Arc::new(ManualClock::new(flotilla_resources::clock::now()))));
    fake.add_forge("lab", ForgeSettings { token: LAB_TOKEN.into(), login: "daemon".into() }).expect("forge");
    fake.seed_repository(&RepoRef::new("lab", "acme", "app"), "main").expect("repository");
    let outbound = Arc::new(Outbound::default());
    let forges = ForgeTransport {
        http: Arc::new(ForgeHttp { outbound: Arc::clone(&outbound), forge: InProcessClient::new(Arc::clone(&fake)) }),
        commands: Arc::new(ForgeCommands { outbound }),
    };
    let daemon = TestDaemon::builder()
        .settings("host_name = \"rehearsal\"\n\n[credentials.forgejo]\nlab = \"lab-daemon\"\n")
        .forges(forges)
        // No resync within the test, so only the wake can make the Repository look again.
        .resync(Duration::from_secs(24 * 60 * 60))
        .start()
        .await;
    let lab = ForgeSpec::builder()
        .forge_id("lab".into())
        .kind(ForgeKind::Forgejo)
        .hosts(BTreeSet::from(["lab.example".into()]))
        .https_url(fake.service_url("lab"))
        .git_ssh_host("lab.example".into())
        .build();
    daemon.apply::<Forge>("lab", lab.clone()).await;
    let spec = RepositorySpec::remote(format!("{}/acme/app", lab.https_url)).expect("remote").on_forge(&lab).expect("identity");
    let key = spec.key().to_string();
    daemon.apply::<Repository>(&key, spec).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    let learned = |repository: &flotilla_resources::ResourceObject<Repository>| {
        repository.metadata.name == key && repository.status.as_ref().is_some_and(|status| status.default_branch.is_some())
    };
    assert!(!learned(&daemon.get::<Repository>(&key).await.expect("repository")), "no identity yet");

    let identity = CredentialSpecSpec::builder()
        .consumer(CredentialConsumer::Forgejo { forge_ref: "lab".into(), username: "daemon".into() })
        .source(CredentialSource::File { path: token.to_string_lossy().into_owned().into() })
        .lifecycle(CredentialLifecycle::Static)
        .build();
    daemon.apply::<CredentialSpec>("lab-daemon", identity).await;
    daemon.wait("lab's default branch", learned).await;
}
