//! Which identity each of flotillad's own GitHub reads is made with. Two projects of one daemon:
//! `granted`, whose repository is granted a `flotilla-work` credential, and `hosted`, which has no
//! grant. GitHub, `gh` and flotilla.work are stand-ins at the process and HTTP boundaries; the
//! providers, the credential store and admission are the daemon's own.
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use flotilla_daemon_testkit::daemon::{ForgeTransport, TestDaemon, NAMESPACE};
use flotilla_discovery_testkit::init_git_repo_with_remote;
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_log_testkit::capture;
use flotilla_protocol::{CommandAction, CommandValue, QueryId, QueryScope};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, HttpClient, ProcessCommandRunner};
use flotilla_resources::{
    ChangeRequest, CredentialConsumer, CredentialGrant, CredentialGrantSelector, CredentialGrantSpec, CredentialLifecycle,
    CredentialSource, CredentialSpec, CredentialSpecSpec, ObservedChecks, Project, ProjectRepositorySpec, ProjectSpec, Repository,
    RepositorySpec, ResourceObject,
};
use serde_json::{json, Value};

use crate::crew_away_from_home::{convoy_address, crew_on};

const CREDENTIAL: &str = "work-app";
pub(crate) const GRANTED: &str = "acme/app";
pub(crate) const HOSTED: &str = "other/site";
/// Nothing listens here: the daemon's own event relay connection, which these tests do not use, is
/// refused at once, and token requests go to the stand-in.
const RELAY: &str = "http://127.0.0.1:1";
const HOST: &str = "host gh login";

/// GitHub, and flotilla.work minting for it.
#[derive(Default)]
pub(crate) struct World {
    host_gh: Mutex<HostGh>,
    /// Whether the host's `gh` is signed in.
    signed_in: bool,
    /// Every `gh` call that reaches GitHub: the identity GitHub sees, and its arguments.
    calls: Mutex<Vec<(String, String)>>,
    /// The tokens minted, newest last; GitHub accepts those not `revoked`.
    minted: Mutex<Vec<String>>,
    revoked: Mutex<BTreeSet<String>>,
    /// The token requests flotilla.work received.
    requests: Mutex<Vec<Value>>,
    relay: Mutex<Relay>,
    /// The identity whose requests GitHub answers with its rate limit.
    limited: Mutex<Option<String>>,
    /// The checks of pull request 7 fail.
    red: AtomicBool,
}

/// How the host's own `gh` behaves as a program.
#[derive(Default, Clone, Copy, PartialEq)]
pub(crate) enum HostGh {
    #[default]
    Answers,
    /// Its version probe alone does not finish, as on a host too loaded to run it in time.
    StallsOnVersion,
    /// Its login check alone does not finish.
    StallsOnLogin,
    /// It is not installed.
    Absent,
}

#[derive(Default, Clone)]
pub(crate) enum Relay {
    #[default]
    Mints,
    Refuses(u16, &'static str),
    Unreachable,
    /// The App's installation lacks this permission.
    Lacks(&'static str),
}

impl World {
    fn set_relay(&self, relay: Relay) {
        *self.relay.lock().expect("relay") = relay;
    }

    fn set_host_gh(&self, host_gh: HostGh) {
        *self.host_gh.lock().expect("host gh") = host_gh;
    }

    /// Pull request 7's checks end, failed or not.
    pub(crate) fn end_checks(&self, red: bool) {
        self.red.store(red, Ordering::SeqCst);
    }

    fn revoke_minted(&self) {
        let minted = self.minted.lock().expect("minted").clone();
        self.revoked.lock().expect("revoked").extend(minted);
    }

    /// The identities that read `repository`, and forgets the calls so far.
    fn take_readers(&self, repository: &str) -> BTreeSet<String> {
        let mut calls = self.calls.lock().expect("calls");
        let (owner, name) = repository.split_once('/').expect("owner/name");
        let graphql = format!("repository(owner:\"{owner}\", name:\"{name}\")");
        let (named, rest) = std::mem::take(&mut *calls)
            .into_iter()
            .partition::<Vec<_>, _>(|(_, args)| args.contains(repository) || args.contains(&graphql));
        *calls = rest;
        named.into_iter().map(|(identity, _)| identity).collect()
    }

    fn gh(&self, args: &[&str], token: Option<&str>) -> Result<CommandOutput, String> {
        let answer = |stdout: String| CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) };
        let refused = |stdout: String, stderr: &str| CommandOutput { stdout, stderr: stderr.to_owned(), exit_code: Some(1) };
        if args == ["--version"] {
            return Ok(answer("gh version 2.49.0".into()));
        }
        let line = args.join(" ");
        let minted = self.minted.lock().expect("minted").clone();
        assert!(minted.iter().all(|token| !line.contains(token)), "a token among gh's arguments: {line}");
        if args.starts_with(&["auth", "status"]) {
            assert_eq!(token, None, "gh reports the host's own login");
            return Ok(if self.signed_in { answer(String::new()) } else { refused(String::new(), "not logged in to github.com") });
        }
        let identity = match token {
            Some(token) if minted.iter().any(|known| known == token) => CREDENTIAL,
            Some(token) => panic!("a token flotilla.work never minted: {token}"),
            None => HOST,
        };
        self.calls.lock().expect("calls").push((identity.into(), line.clone()));
        if token.is_some_and(|token| self.revoked.lock().expect("revoked").contains(token)) || (token.is_none() && !self.signed_in) {
            return Ok(refused(
                "HTTP/2.0 401 Unauthorized\r\n\r\n{\"message\":\"Bad credentials\"}".into(),
                "gh: Bad credentials (HTTP 401)",
            ));
        }
        // Private repositories: each is visible to its own reader alone.
        if (identity == HOST && line.contains("acme")) || (identity == CREDENTIAL && line.contains("other")) {
            return Ok(refused("HTTP/2.0 404 Not Found\r\n\r\n{\"message\":\"Not Found\"}".into(), "gh: Not Found (HTTP 404)"));
        }
        if self.limited.lock().expect("limited").as_deref() == Some(identity) {
            let limited = "HTTP/2.0 429 Too Many Requests\r\nRetry-After: 600\r\n\r\n{\"message\":\"secondary rate limit\"}";
            return Ok(refused(limited.into(), "gh: secondary rate limit (HTTP 429)"));
        }
        if args.last() == Some(&".default_branch") {
            return Ok(answer("main\n".into()));
        }
        let conclusion = if self.red.load(Ordering::SeqCst) { "FAILURE" } else { "SUCCESS" };
        let body = if args.contains(&"graphql") {
            graphql(conclusion)
        } else if line.contains("/issues?") {
            json!([{"number": 5, "title": "An issue", "state": "open", "updated_at": "2026-12-01T00:00:00Z"}])
        } else if line.contains("/pulls/7") {
            pull()
        } else if line.contains("/pulls?") && line.contains("head=") {
            // No branch a convoy asks for has a change request yet.
            json!([])
        } else if line.contains("/pulls?") {
            json!([pull()])
        } else if line.contains("/check-runs") {
            json!({"check_runs": [{"conclusion": conclusion.to_lowercase()}]})
        } else if line.contains("/status") {
            json!({"statuses": []})
        } else {
            return Ok(refused("HTTP/2.0 404 Not Found\r\n\r\n{}".into(), &format!("no answer for gh {line}")));
        };
        Ok(answer(format!("HTTP/2.0 200 OK\r\n\r\n{body}")))
    }
}

fn pull() -> Value {
    json!({
        "number": 7, "title": "The work", "head": {"ref": "work", "sha": "a".repeat(40)}, "base": {"ref": "main"},
        "body": "", "state": "open", "draft": false, "user": {"login": "crew"},
    })
}

fn graphql(conclusion: &str) -> Value {
    let none = json!({"nodes": [], "pageInfo": {"hasPreviousPage": false, "hasNextPage": false}});
    let check = json!({"databaseId": 1, "name": "test", "url": null, "conclusion": conclusion, "status": "COMPLETED"});
    json!({"data": {"rateLimit": {"cost": 1}, "repository": {"pr7": {
        "title": "The work", "state": "OPEN", "isDraft": false, "headRefOid": "a".repeat(40), "reviewDecision": "APPROVED",
        "mergeable": "MERGEABLE", "author": {"login": "crew"}, "reviewRequests": none, "comments": none, "reviews": none,
        "reviewThreads": none, "timelineItems": {"nodes": []},
        "commits": {"nodes": [{"commit": {"oid": "a".repeat(40), "committedDate": "2026-12-01T00:00:00Z", "pushedDate": null,
            "statusCheckRollup": {"contexts": {"nodes": [check], "pageInfo": {"hasNextPage": false, "endCursor": null}}}}}]},
    }}}})
}

/// The host's `gh` and `git`; every GitHub remote is served from `upstream`.
struct HostCommands {
    world: Arc<World>,
    upstream: PathBuf,
}

#[async_trait]
impl CommandRunner for HostCommands {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        let output = self.run_output(cmd, args, cwd, label).await?;
        if output.success() {
            Ok(output.stdout)
        } else {
            Err(output.stderr)
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        if cmd == "gh" {
            let host_gh = *self.world.host_gh.lock().expect("host gh");
            match host_gh {
                HostGh::StallsOnVersion if args == ["--version"] => return std::future::pending().await,
                HostGh::StallsOnLogin if args.starts_with(&["auth", "status"]) => return std::future::pending().await,
                HostGh::Absent => return Err(std::io::Error::from_raw_os_error(libc::ENOENT).to_string()),
                _ => {}
            }
            return self.world.gh(args, None);
        }
        let upstream = self.upstream.display();
        // By environment, which the `git` a shell runs sees too.
        let mut served = vec!["GIT_CONFIG_COUNT=2".to_owned()];
        for (index, repository) in [GRANTED, HOSTED].into_iter().enumerate() {
            served.push(format!("GIT_CONFIG_KEY_{index}=url.{upstream}.insteadOf"));
            served.push(format!("GIT_CONFIG_VALUE_{index}=https://github.com/{repository}"));
        }
        let args = served.iter().map(String::as_str).chain([cmd]).chain(args.iter().copied()).collect::<Vec<_>>();
        ProcessCommandRunner.run_output("env", &args, cwd, label).await
    }

    async fn run_output_with_env(
        &self,
        cmd: &str,
        args: &[&str],
        _cwd: &Path,
        _label: &ChannelLabel,
        env: &[(&str, &str)],
    ) -> Result<CommandOutput, String> {
        assert_eq!(cmd, "gh", "only gh is given an environment");
        let [("GH_TOKEN", token)] = env else { panic!("gh's environment names other than its token") };
        self.world.gh(args, Some(token))
    }

    async fn exists(&self, cmd: &str, _args: &[&str]) -> bool {
        matches!(cmd, "gh" | "git")
    }
}

#[async_trait]
impl HttpClient for World {
    async fn execute(&self, request: reqwest::Request, _label: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
        let url = request.url().to_string();
        assert!(url.starts_with("http://127.0.0.1:") && url.contains("/i/lab/github/tokens"), "an unexpected request: {url}");
        let body: Value = serde_json::from_slice(request.body().and_then(reqwest::Body::as_bytes).expect("a body")).expect("JSON");
        self.requests.lock().expect("requests").push(body.clone());
        let relay = self.relay.lock().expect("relay").clone();
        let (status, answer) = match relay {
            Relay::Unreachable => return Err("timed out".into()),
            Relay::Refuses(status, message) => (status, json!({ "message": message })),
            Relay::Lacks(permission) if body["permissions"].get(permission).is_some() => {
                (422, json!({"message": "The permissions requested are not granted to this installation."}))
            }
            Relay::Mints | Relay::Lacks(_) => {
                let mut minted = self.minted.lock().expect("minted");
                let token = format!("ghs_minted{}", minted.len());
                minted.push(token.clone());
                let expires = flotilla_resources::clock::now() + chrono::Duration::hours(1);
                let repositories = body["repositories"].clone();
                (200, json!({"token": token, "expires_at": expires, "permissions": body["permissions"], "repositories": repositories}))
            }
        };
        http::Response::builder().status(status).body(answer.to_string().into()).map_err(|error| error.to_string())
    }
}

pub(crate) struct Projects {
    pub(crate) daemon: TestDaemon,
    pub(crate) world: Arc<World>,
    _dir: tempfile::TempDir,
}

impl Projects {
    async fn start(signed_in: bool, relay: Relay) -> Self {
        Self::start_with_gh(signed_in, relay, HostGh::Answers).await
    }

    async fn start_with_gh(signed_in: bool, relay: Relay, host_gh: HostGh) -> Self {
        Self::start_with_events_from(RELAY, signed_in, relay, host_gh).await
    }

    /// [`Self::start_with_gh`], the daemon's event relay at `endpoint`.
    pub(crate) async fn start_with_events_from(endpoint: &str, signed_in: bool, relay: Relay, host_gh: HostGh) -> Self {
        // The daemon's event relay builds a TLS client of its own, as flotillad's `main` prepares.
        rigging_tls::install_default_provider();
        let dir = tempfile::tempdir().expect("tempdir");
        let consumer = dir.path().join("relay-token");
        std::fs::write(&consumer, "consumer\n").expect("consumer token");
        let upstream = dir.path().join("upstream");
        init_git_repo_with_remote(&upstream, "https://github.com/acme/app");
        let world = Arc::new(World { signed_in, relay: Mutex::new(relay), host_gh: Mutex::new(host_gh), ..World::default() });
        let settings = format!(
            "host_name = \"reader\"\n\n[relay]\nendpoint = \"{endpoint}\"\ninstall_id = \"lab\"\nconsumer_token_file = \"{}\"\n",
            consumer.display()
        );
        let daemon = TestDaemon::builder()
            .settings(&settings)
            .forges(ForgeTransport {
                http: Arc::clone(&world) as Arc<dyn HttpClient>,
                commands: Arc::new(HostCommands { world: Arc::clone(&world), upstream }),
            })
            .start()
            .await;
        let consumer = CredentialConsumer::GithubApp {
            actor_login: None,
            installation_id: Some(41),
            installation_repository: None,
            permissions: None,
        };
        let credential = CredentialSpecSpec::builder()
            .consumer(consumer)
            .source(CredentialSource::FlotillaWork)
            .lifecycle(CredentialLifecycle::Refreshable)
            .build();
        daemon.apply::<CredentialSpec>(CREDENTIAL, credential).await;
        let grant = CredentialGrantSpec::builder()
            .selector(CredentialGrantSelector::builder().projects(BTreeSet::from(["granted".into()])).build())
            .credentials(BTreeSet::from([CREDENTIAL.into()]))
            .build();
        daemon.apply::<CredentialGrant>("granted-reads", grant).await;
        // The projects come first: a repository is read only once its project says how.
        for (name, repository) in [("granted", GRANTED), ("hosted", HOSTED)] {
            let repository = remote(repository);
            let project = ProjectSpec::builder()
                .display_name(name.into())
                .default_workflow_ref(CrewMix::Coder.workflow_name().into())
                .repositories(vec![ProjectRepositorySpec::builder().repo(repository.key()).build()])
                .build();
            daemon.apply::<Project>(name, project).await;
            daemon.apply::<Repository>(&repository.key().to_string(), repository).await;
        }
        Self { daemon, world, _dir: dir }
    }

    pub(crate) async fn default_branch(&self, repository: &str) {
        let key = remote(repository).key().to_string();
        self.daemon
            .wait("a default branch", |repository: &ResourceObject<Repository>| {
                repository.metadata.name == key
                    && repository.status.as_ref().and_then(|status| status.default_branch.as_deref()) == Some("main")
            })
            .await;
    }

    /// Starts a convoy of `project`, on `change_request` or a branch of its own.
    async fn convoy(&self, name: &str, project: &str, change_request: Option<&str>) -> CommandValue {
        self.convoy_of(CrewMix::Coder.workflow_name(), name, project, change_request).await
    }

    /// [`Self::convoy`], of `workflow`.
    pub(crate) async fn convoy_of(&self, workflow: &str, name: &str, project: &str, change_request: Option<&str>) -> CommandValue {
        let mut start = catalog::dispatch(name, workflow, DUMMY_FULFILMENT_KIND);
        let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
        intent.project_ref = project.into();
        if change_request.is_some() {
            intent.branch = None;
            intent.change_request = change_request.map(str::to_owned);
        }
        self.daemon.execute(start).await
    }

    async fn started(&self, name: &str, project: &str) {
        self.default_branch(if project == "granted" { GRANTED } else { HOSTED }).await;
        let started = self.convoy(name, project, None).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{project}: {started:?}");
    }

    /// Starts task `name` of `project`, promising `promises` besides its report, and answers with
    /// its record's name.
    async fn task(&self, name: &str, project: &str, promises: &[&str]) -> String {
        self.default_branch(if project == "granted" { GRANTED } else { HOSTED }).await;
        let directory = tempfile::Builder::new().prefix("gr-").tempdir_in("/tmp").expect("socket directory");
        let socket = directory.path().join("flotilla.sock");
        let _serving = self.daemon.serve_socket(&socket);
        let mut params = crate::crew_away_from_home::task(name, "reporter ask=Hold-on?");
        params["placement"] = json!(DUMMY_FULFILMENT_KIND);
        if !promises.is_empty() {
            params["promises"] = json!(promises.join(","));
        }
        let subject = format!("project:{project}");
        let (status, answer) = flotilla_daemon_testkit::front_door::invoke_verb(&socket, "convoy.start", &subject, params).await;
        assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &json!("done")), "convoy.start: {answer}");
        self.daemon.convoys().into_iter().find(|convoy| convoy.role() == name).expect("the task").launch.name
    }

    /// What convoy `name`'s one vessel is admitted with: its credentials, and what each may do.
    fn admitted(&self, name: &str) -> (BTreeSet<String>, Value) {
        let convoy = self.daemon.convoy(name).expect("the convoy");
        let vessel = &convoy.launch.workflow().vessels[0];
        (vessel.credential_refs.clone(), json!(vessel.credential_permissions))
    }

    async fn refused(&self, name: &str, project: &str) -> String {
        match self.convoy(name, project, None).await {
            CommandValue::Error { message } => message,
            started => panic!("{project} was not refused: {started:?}"),
        }
    }
}

fn remote(repository: &str) -> RepositorySpec {
    RepositorySpec::remote(format!("https://github.com/{repository}")).expect("a GitHub repository")
}

fn only(identity: &str) -> BTreeSet<String> {
    BTreeSet::from([identity.to_owned()])
}

// Behaviour: with a valid host login beside it, every read of a granted project's repository is
// made with a token minted from its credential, and every read of another's as the host login.
#[tokio::test(start_paused = true)]
async fn each_project_is_read_with_its_own_credential() {
    let (dispatch, logs) = capture(tracing::Level::DEBUG);
    let _logging = tracing::dispatcher::set_default(&dispatch);
    let projects = Projects::start(true, Relay::Mints).await;
    for (project, repository) in [("granted", GRANTED), ("hosted", HOSTED)] {
        projects.default_branch(repository).await;
        let query = QueryId::Issues { scope: QueryScope::new(NAMESPACE, project), search: None, label: None };
        projects.daemon.wait_query(query, |set| set.rows.as_issues().is_some_and(|rows| rows.len() == 1)).await;
        let started = projects.convoy(&format!("on-{project}"), project, Some("7")).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{project}: {started:?}");
        projects
            .daemon
            .wait("its checks and reviews", |request: &ResourceObject<ChangeRequest>| {
                request.spec.scope == repository
                    && request
                        .status
                        .as_ref()
                        .is_some_and(|status| status.checks.value == Some(ObservedChecks::Pass) && status.review_decision.value.is_some())
            })
            .await;
    }
    assert_eq!(projects.world.take_readers(GRANTED), only(CREDENTIAL));
    assert_eq!(projects.world.take_readers(HOSTED), only(HOST));

    let requests = projects.world.requests.lock().expect("requests").clone();
    let reads = json!({
        "checks": "read", "contents": "read", "issues": "read", "metadata": "read", "pull_requests": "read", "statuses": "read",
    });
    let expected = json!({"installation_id": 41, "repositories": ["app"], "permissions": reads});
    assert_eq!(requests, [expected], "one token, which only reads, and only the project's repository");

    let CommandValue::FleetHealth(health) = projects.daemon.execute(CommandAction::QueryFleetHealth {}).await else {
        panic!("fleet health")
    };
    let identities = health.forge_budgets.iter().map(|row| row.identity.clone()).collect::<BTreeSet<_>>();
    assert_eq!(identities, BTreeSet::from([HOST.to_owned(), format!("credential `{CREDENTIAL}`")]));
    let minted = projects.world.minted.lock().expect("minted").clone();
    let logged = logs.text();
    assert!(minted.iter().all(|token| !logged.contains(token.as_str())), "a token was logged");
}

// Behaviour: a host with no `gh` login reads a granted project, and says the login is missing only
// to the project that needs it.
#[tokio::test(start_paused = true)]
async fn a_granted_project_needs_no_host_login() {
    let projects = Projects::start(false, Relay::Mints).await;
    projects.default_branch(GRANTED).await;
    projects.started("granted-work", "granted").await;
    let refused = projects.refused("hosted-work", "hosted").await;
    assert!(refused.contains("missing") && !refused.contains(CREDENTIAL), "{refused}");
    assert_eq!(projects.world.take_readers(GRANTED), only(CREDENTIAL));
}

// Behaviour: a granted project whose credential cannot read is refused in that credential's name,
// saying which it was; it is never read as the host login, and the other project is not affected.
#[tokio::test(start_paused = true)]
async fn a_credential_that_cannot_read_refuses_its_own_project_alone() {
    let cases: [(Relay, &[&str], &[&str]); 4] = [
        (Relay::Refuses(403, "no binding for this installation"), &["refused", "no binding"], &["could not be checked", "missing"]),
        (Relay::Unreachable, &["could not be checked", "unreachable"], &["refused", "missing"]),
        (Relay::Refuses(503, "minter unavailable"), &["could not be checked"], &["missing"]),
        (Relay::Lacks("statuses"), &["lacks read permission for `statuses`"], &["`checks`", "`issues`"]),
    ];
    for (relay, says, never) in cases {
        let projects = Projects::start(true, relay).await;
        projects.started("hosted-work", "hosted").await;
        // Both repositories' default branches have been asked for by now.
        let refused = projects.refused("granted-work", "granted").await;
        for part in [&[CREDENTIAL], says].concat() {
            assert!(refused.contains(part), "says {part}: {refused}");
        }
        for part in never {
            assert!(!refused.contains(part), "does not say {part}: {refused}");
        }
        assert_eq!(projects.world.take_readers(GRANTED), BTreeSet::new(), "never read as another identity");
        // The host's Git can reach the repository, and does not answer for its credential.
        let granted = projects.daemon.get::<Repository>(&remote(GRANTED).key().to_string()).await.expect("the repository");
        assert_eq!(granted.status.and_then(|status| status.default_branch), None);
    }
}

// Behaviour: a credential revoked while in use stops its project's reads with its name, and the
// project reads again once a token can be minted.
#[tokio::test(start_paused = true)]
async fn a_revoked_credential_stops_its_projects_reads_until_it_mints_again() {
    let projects = Projects::start(true, Relay::Mints).await;
    projects.started("before", "granted").await;
    projects.world.take_readers(GRANTED);

    projects.world.set_relay(Relay::Refuses(403, "no binding for this installation"));
    projects.world.revoke_minted();
    // Past a poll of the repository, whose 401 gives the token up.
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    let refused = projects.refused("during", "granted").await;
    assert!(refused.contains(CREDENTIAL) && refused.contains("refused"), "{refused}");
    projects.started("hosted-work", "hosted").await;
    assert_eq!(projects.world.take_readers(GRANTED), only(CREDENTIAL));

    projects.world.set_relay(Relay::Mints);
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    projects.started("after", "granted").await;
}

// Behaviour: GitHub's limit on one credential holds back that credential's reads alone.
#[tokio::test(start_paused = true)]
async fn a_rate_limited_credential_leaves_the_host_login_reading() {
    let projects = Projects::start(true, Relay::Mints).await;
    projects.default_branch(GRANTED).await;
    *projects.world.limited.lock().expect("limited") = Some(CREDENTIAL.into());
    let CommandValue::Error { message: limited } = projects.convoy("granted-work", "granted", Some("7")).await else {
        panic!("a limited credential reads nothing")
    };
    assert!(limited.contains(&format!("identity=credential `{CREDENTIAL}`")), "{limited}");
    projects.started("hosted-work", "hosted").await;
}

// Behaviour (#4378): a `gh` whose startup probe never finished is unknown, not missing: a start on a
// change request, which needs it, is refused saying so, and goes ahead once it answers, with no
// restart.
#[tokio::test(start_paused = true)]
async fn a_gh_that_answers_late_is_used_without_a_restart() {
    let projects = Projects::start_with_gh(true, Relay::Mints, HostGh::StallsOnVersion).await;
    projects.default_branch(HOSTED).await;
    let CommandValue::Error { message: refused } = projects.convoy("early", "hosted", Some("7")).await else {
        panic!("a change request is not read without gh")
    };
    assert!(refused.contains("no answer yet from the probe for gh") && !refused.contains("MissingBinary"), "{refused}");
    projects.world.set_host_gh(HostGh::Answers);
    // Past the longest wait between two probes.
    tokio::time::sleep(Duration::from_secs(60)).await;
    let started = projects.convoy("late", "hosted", Some("7")).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
}

// Behaviour (#4181): a check of the host's login that does not finish is no evidence that the login
// is missing, so it refuses no start.
#[tokio::test(start_paused = true)]
async fn a_login_check_that_does_not_finish_refuses_no_start() {
    let projects = Projects::start_with_gh(true, Relay::Mints, HostGh::StallsOnLogin).await;
    projects.started("unchecked", "hosted").await;
}

// Behaviour (#4378): a tool installed while the daemon runs is found by refreshing the host.
#[tokio::test(start_paused = true)]
async fn refreshing_the_host_finds_a_tool_installed_since_the_start() {
    let projects = Projects::start_with_gh(true, Relay::Mints, HostGh::Absent).await;
    projects.default_branch(HOSTED).await;
    projects.world.set_host_gh(HostGh::Answers);
    // Nothing looks again on its own: absent was an answer.
    tokio::time::sleep(Duration::from_secs(120)).await;
    let CommandValue::Error { message: refused } = projects.convoy("early", "hosted", Some("7")).await else {
        panic!("a change request is not read without gh")
    };
    assert!(refused.contains("MissingBinary(\"gh\")"), "{refused}");
    let refreshed = projects.daemon.execute(CommandAction::Refresh { repo: None }).await;
    assert!(matches!(refreshed, CommandValue::Refreshed { .. }), "{refreshed:?}");
    let started = projects.convoy("late", "hosted", Some("7")).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
}

// Behaviour (#5468): a task crew of a project granted a GitHub credential is admitted to read that
// project's GitHub and to write nothing there, though the grant sets no limit. The same grant still
// gives a coder, and a task that promises a pull request, all it grants.
#[tokio::test(start_paused = true)]
async fn a_task_crew_reads_github_and_cannot_write() {
    let projects = Projects::start(true, Relay::Mints).await;
    let reads = json!({ CREDENTIAL: {
        "checks": "read", "contents": "read", "issues": "read", "metadata": "read", "pull_requests": "read", "statuses": "read",
    }});
    let reading = projects.task("reading", "granted", &[]).await;
    assert_eq!(projects.admitted(&reading), (only(CREDENTIAL), reads));

    let delivering = projects.task("delivering", "granted", &["pr:fix"]).await;
    assert_eq!(projects.admitted(&delivering), (only(CREDENTIAL), json!({})), "a promised pull request is written");
    projects.started("coding", "granted").await;
    let coding = projects.daemon.convoys().into_iter().find(|convoy| convoy.role() == "coding").expect("the coder's convoy");
    assert_eq!(projects.admitted(&coding.launch.name), (only(CREDENTIAL), json!({})), "a coder writes");
}

// Behaviour (#5468): a task crew no grant covers is told that it has no access to GitHub, and what
// to do when its work needs some.
#[tokio::test(start_paused = true)]
async fn a_task_crew_without_a_grant_is_told_it_has_no_github_access() {
    let projects = Projects::start(true, Relay::Mints).await;
    let convoy = projects.task("asking", "hosted", &[]).await;
    let crew = crew_on(&projects.daemon, &convoy, "worker").await;
    let card = crew.done("convoy.capabilities", &convoy_address(&convoy), json!({})).await.to_string();
    assert!(card.contains("You have no access to GitHub") && card.contains("--reason access"), "{card}");
}
