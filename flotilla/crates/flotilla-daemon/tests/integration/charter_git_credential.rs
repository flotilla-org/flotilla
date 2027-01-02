//! What flotillad fetches the fleet's charter with (#5540): a token minted by flotilla.work where
//! `[manifests] git_credential` says so, and the host's own Git login everywhere else.
//!
//! The daemon, the credential store and Git are real. GitHub is the fake forge's Git transport on
//! loopback, which serves a private repository to one login; flotilla.work is a stand-in at HTTP
//! that answers in the shapes recorded in `flotilla-credentials`. The host always holds a working
//! Git login of its own, so a fetch that tried it would be seen.
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use axum::{
    extract::{Request, State},
    middleware::{from_fn_with_state, Next},
    response::{IntoResponse, Response},
};
use base64::Engine;
use flotilla_daemon_testkit::daemon::{ForgeTransport, StoppedDaemon, TestDaemon, NAMESPACE};
use flotilla_fake_forge::{
    git::router,
    model::{FakeForge, SystemClock},
    ForgeSettings,
};
use flotilla_log_testkit::capture;
use flotilla_protocol::{CommandAction, CommandValue};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, HttpClient, ProcessCommandRunner};
use flotilla_resources::{CredentialSpec, Host, ManifestRootStatus, ResourceObject};
use serde_json::{json, Value};

const TOKEN: &str = "ghs_charterTokenOfTheApp";
const CONSUMER_TOKEN: &str = "rtk_theHostsRelayToken";
const HOST_PASSWORD: &str = "the-hosts-own-password";
/// Nothing listens here: the daemon's event relay connection is refused, and minting goes to the
/// stand-in.
const RELAY: &str = "http://127.0.0.1:1";
const CHARTER: &str = "https://github.com/acme/charter";

#[derive(Default, Clone, Copy, PartialEq)]
enum Relay {
    #[default]
    Mints,
    Refuses,
    /// It does not know the host's own relay token.
    RefusesToken,
    Unreachable,
    /// It takes the request and never answers.
    Silent,
}

#[derive(Default)]
struct World {
    relay: Mutex<Relay>,
    /// GitHub turns every sign-in away, repeating the password it was given.
    rejecting: Mutex<bool>,
    /// What each request to flotilla.work asked: its path, and its body where it has one.
    asked: Mutex<Vec<(String, Value)>>,
    /// The logins that reached a Git server, and whether the host's own header came with them.
    logins: Mutex<BTreeSet<String>>,
    /// Every command line run on the host.
    commands: Mutex<Vec<Vec<String>>>,
}

#[async_trait]
impl HttpClient for World {
    async fn execute(&self, request: reqwest::Request, _label: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
        let path = request.url().as_str().strip_prefix(&format!("{RELAY}/i/lab/")).expect("a request to flotilla.work").to_owned();
        let body = request.body().and_then(reqwest::Body::as_bytes).map_or(Value::Null, |body| serde_json::from_slice(body).expect("JSON"));
        self.asked.lock().expect("asked").push((path.clone(), body));
        let relay = *self.relay.lock().expect("relay");
        let (status, answer) = match relay {
            Relay::Unreachable => return Err("connection refused".into()),
            Relay::Silent => return std::future::pending().await,
            Relay::Refuses => (403, "installation 41 is not bound to install lab".to_owned()),
            Relay::RefusesToken => (401, "unauthorized".to_owned()),
            Relay::Mints if path.starts_with("github/installation") => (200, json!({"installation_id": 41, "account": "acme"}).to_string()),
            Relay::Mints => {
                let expires = flotilla_resources::clock::now() + chrono::Duration::hours(1);
                (200, json!({"token": TOKEN, "expires_at": expires, "repositories": ["charter"]}).to_string())
            }
        };
        http::Response::builder().status(status).body(answer.into()).map_err(|error| error.to_string())
    }
}

/// Records who signs in, ahead of the fake forge, which decides whether they may.
async fn sign_ins(State(world): State<Arc<World>>, request: Request, next: Next) -> Response {
    let basic = request.headers().get("authorization").and_then(|value| value.to_str().ok()?.strip_prefix("Basic ")).map(str::to_owned);
    if let Some(basic) = basic {
        let decoded = base64::engine::general_purpose::STANDARD.decode(basic).expect("base64");
        let decoded = String::from_utf8(decoded).expect("UTF-8");
        let (login, password) = decoded.split_once(':').expect("login:password");
        world.logins.lock().expect("logins").insert(login.to_owned());
        if *world.rejecting.lock().expect("rejecting") {
            let challenge = [("www-authenticate", "Basic realm=\"GitHub\""), ("content-type", "text/plain")];
            return (http::StatusCode::UNAUTHORIZED, challenge, format!("bad credentials {password}\n")).into_response();
        }
    }
    if request.headers().contains_key("x-host-login") {
        world.logins.lock().expect("logins").insert("the host's extra header".into());
    }
    next.run(request).await
}

/// The host's commands: Git runs with the host's own login in its home, and reaches each forge's
/// repositories at the Git server.
struct HostCommands {
    world: Arc<World>,
    home: PathBuf,
    /// Each forge's URL, and where its repositories are served.
    served: Vec<(&'static str, String)>,
}

impl HostCommands {
    fn command(&self, cmd: &str, args: &[&str]) -> Vec<String> {
        self.world.commands.lock().expect("commands").push([&[cmd], args].concat().into_iter().map(str::to_owned).collect());
        let home = self.home.display();
        let mut command =
            vec![format!("HOME={home}"), format!("GIT_CONFIG_GLOBAL={home}/.gitconfig"), "GIT_TERMINAL_PROMPT=0".into(), cmd.into()];
        command.extend(args.iter().map(|arg| {
            self.served.iter().fold((*arg).to_owned(), |arg, (forge, served)| {
                let server = served.rsplit_once('/').expect("a path").0;
                arg.replace(&format!("{forge}/"), &format!("{served}/")).replace(&format!("{forge}."), &format!("{server}."))
            })
        }));
        command
    }
}

#[async_trait]
impl CommandRunner for HostCommands {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        let output = self.run_output(cmd, args, cwd, label).await?;
        output.success().then_some(output.stdout).ok_or(output.stderr)
    }

    async fn run_with_timeout(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        label: &ChannelLabel,
        timeout: Duration,
    ) -> Result<String, String> {
        let command = self.command(cmd, args);
        let command = command.iter().map(String::as_str).collect::<Vec<_>>();
        ProcessCommandRunner.run_with_timeout("env", &command, cwd, label, timeout).await
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        if cmd == "gh" {
            return Err(flotilla_provider_runtime::program_missing("gh"));
        }
        let command = self.command(cmd, args);
        let command = command.iter().map(String::as_str).collect::<Vec<_>>();
        ProcessCommandRunner.run_output("env", &command, cwd, label).await
    }

    async fn run_to_file(&self, cmd: &str, args: &[&str], cwd: &Path, destination: &Path) -> Result<(), String> {
        let command = self.command(cmd, args);
        let command = command.iter().map(String::as_str).collect::<Vec<_>>();
        ProcessCommandRunner.run_to_file("env", &command, cwd, destination).await
    }

    async fn exists(&self, cmd: &str, _args: &[&str]) -> bool {
        cmd == "git"
    }
}

fn git(directory: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(directory)
        .output()
        .expect("git");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

/// A credential's declaration: what no fleet has before its charter is applied.
fn declaration(name: &str) -> String {
    let spec = json!({
        "consumer": {"adapter": "github-app", "installation_repository": "acme/app"},
        "source": {"kind": "flotilla-work"}, "lifecycle": "refreshable",
    });
    json!({"apiVersion": "flotilla.work/v1", "kind": "CredentialSpec", "metadata": {"name": name, "namespace": NAMESPACE}, "spec": spec})
        .to_string()
}

struct Fleet {
    world: Arc<World>,
    dir: tempfile::TempDir,
    server: std::net::SocketAddr,
}

impl Fleet {
    /// The charter's repository on GitHub, private to the App, and on a Forgejo and a GitHub the
    /// host itself can sign in to.
    async fn new() -> Self {
        // The daemon's event relay builds a TLS client of its own, as flotillad's `main` prepares.
        rigging_tls::install_default_provider();
        let dir = tempfile::tempdir().expect("tempdir");
        let work = dir.path().join("work/fleet");
        std::fs::create_dir_all(&work).expect("charter");
        git(&dir.path().join("work"), &["init", "-q", "-b", "main"]);
        let world = Arc::new(World::default());
        let forge = FakeForge::new("http://127.0.0.1", Arc::new(SystemClock));
        for (name, login, token) in [("app", "x-access-token", TOKEN), ("host", "host", HOST_PASSWORD)] {
            forge.add_forge(name, ForgeSettings { token: token.into(), login: login.into() }).expect("a forge");
            std::fs::create_dir_all(dir.path().join("git").join(name).join("acme")).expect("forge root");
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("listen");
        let server = listener.local_addr().expect("address");
        let served = router(Arc::new(forge), dir.path().join("git")).layer(from_fn_with_state(Arc::clone(&world), sign_ins));
        tokio::spawn(async move { axum::serve(listener, served).await });

        // Each way a host's Git can hold a login: a helper, a `.netrc` and a header.
        let home = dir.path().join("home");
        std::fs::create_dir(&home).expect("home");
        let helper = format!("!f() {{ echo username=host; echo password={HOST_PASSWORD}; }}; f");
        std::fs::write(
            home.join(".gitconfig"),
            format!("[credential]\n\thelper = \"{helper}\"\n[http]\n\textraHeader = \"X-Host-Login: 1\"\n"),
        )
        .expect("git config");
        std::fs::write(home.join(".netrc"), format!("machine 127.0.0.1 login host password {HOST_PASSWORD}\n")).expect("netrc");
        std::fs::write(dir.path().join("consumer"), format!("{CONSUMER_TOKEN}\n")).expect("consumer token");
        let fleet = Self { world, dir, server };
        fleet.commit("app-reads");
        fleet
    }

    /// Commits a declaration of `credential` to the charter and publishes it.
    fn commit(&self, credential: &str) {
        let work = self.dir.path().join("work");
        std::fs::write(work.join(format!("fleet/{credential}.json")), declaration(credential)).expect("document");
        git(&work, &["add", "."]);
        git(&work, &["commit", "-q", "-m", credential]);
        for forge in ["app", "host"] {
            let bare = self.dir.path().join("git").join(forge).join("acme/charter.git");
            let _ = std::fs::remove_dir_all(&bare);
            git(&work, &["clone", "-q", "--bare", ".", bare.to_str().expect("path")]);
        }
    }

    fn relay(&self, relay: Relay) {
        *self.world.relay.lock().expect("relay") = relay;
    }

    fn logins(&self) -> Vec<String> {
        std::mem::take(&mut *self.world.logins.lock().expect("logins")).into_iter().collect()
    }

    /// Binds `stopped`'s charter to `binding`, with `more` in `[manifests]`, and starts it.
    async fn bind(&self, stopped: StoppedDaemon, config: &Path, host: &str, more: &str, binding: &str) -> TestDaemon {
        let dir = self.dir.path().display();
        let manifests = format!(
            "[manifests]\ndir = \"{dir}/charter-cache\"\nsource = \"{CHARTER}\"\nreconciler_root = \"{host}\"\n{more}\n\
             [manifests.binding]\n{binding}\n"
        );
        let written = config.join("daemon.toml");
        let mut document = std::fs::read_to_string(&written).expect("daemon.toml").parse::<toml::Table>().expect("TOML");
        document.insert("manifests".into(), manifests.parse::<toml::Table>().expect("TOML")["manifests"].clone());
        std::fs::write(&written, toml::to_string(&document).expect("TOML")).expect("daemon.toml");
        stopped.start().await
    }

    /// A daemon whose GitHub serves the App's repositories, or the host's. It starts once without a
    /// charter, as a new host does to have the id its binding names.
    async fn start(&self, more: &str, binding: &str, github: &str) -> TestDaemon {
        let (server, dir) = (self.server, self.dir.path());
        let served =
            vec![("https://github.com", format!("http://{server}/{github}")), ("https://forge.example", format!("http://{server}/host"))];
        let consumer = dir.join("consumer");
        let daemon = TestDaemon::builder()
            .settings(&format!("[relay]\nendpoint = \"{RELAY}\"\ninstall_id = \"lab\"\nconsumer_token_file = \"{}\"\n", consumer.display()))
            .forges(ForgeTransport {
                http: Arc::clone(&self.world) as Arc<dyn HttpClient>,
                commands: Arc::new(HostCommands { world: Arc::clone(&self.world), home: dir.join("home"), served }),
            })
            .start()
            .await;
        let (host, config) = (host_id(&daemon).await, daemon.config_dir());
        self.bind(daemon.stop().await, &config, &host, more, binding).await
    }

    /// Every place `secret` could have been left: the host's command lines, and every file of the
    /// daemon's and of the charter's cache.
    fn holds(&self, daemon: &TestDaemon, secret: &str) -> Vec<String> {
        let commands = self.world.commands.lock().expect("commands").clone();
        let mut held = commands.into_iter().flatten().filter(|argument| argument.contains(secret)).collect::<Vec<_>>();
        let mut folders = vec![daemon.config_dir(), self.dir.path().join("charter-cache")];
        let mut files = BTreeSet::new();
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).expect("folder") {
                let entry = entry.expect("entry");
                let kind = entry.file_type().expect("file type");
                if kind.is_dir() {
                    folders.push(entry.path());
                } else if kind.is_file() {
                    files.insert(entry.file_name().to_string_lossy().into_owned());
                    let contents = std::fs::read(entry.path()).expect("file");
                    if contents.windows(secret.len()).any(|window| window == secret.as_bytes()) {
                        held.push(entry.path().display().to_string());
                    }
                }
            }
        }
        assert!(files.contains("config") && files.contains("HEAD"), "the cache was not looked at: {files:?}");
        held
    }

    /// The token files Git was told to read.
    fn token_files(&self) -> Vec<PathBuf> {
        let commands = self.world.commands.lock().expect("commands").clone();
        let helpers =
            commands.into_iter().flatten().filter_map(|argument| Some(argument.split_once("cat '")?.1.split_once('\'')?.0.into()));
        helpers.collect()
    }

    /// Checks that each token file made so far goes with its fetch, which may be under way still: how
    /// many there were.
    async fn token_files_are_removed(&self) -> usize {
        let files = self.token_files();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(files.iter().all(|file| !file.exists()), "token files outlived their fetches: {files:?}");
        files.len()
    }
}

const REPOSITORY: &str = "kind = \"repository\"\nrepo = \"https://github.com/acme/charter\"\nbranch = \"main\"\npath = \"fleet\"";
const SETTING: &str = "git_credential = \"flotilla-work\"";

pub(super) async fn host_id(daemon: &TestDaemon) -> String {
    daemon.wait("this host", |_: &ResourceObject<Host>| true).await.metadata.name
}

/// The charter's root as `flotilla manifest status` reads it.
async fn status(daemon: &TestDaemon) -> ManifestRootStatus {
    let read = daemon.resources().manifest_roots(NAMESPACE.into(), None).await.expect("manifest roots");
    // A daemon that has just started may not have declared it yet.
    let object = read.records.into_iter().find_map(|record| record.object).unwrap_or_default();
    serde_json::from_value(object["status"].clone()).unwrap_or_default()
}

/// Waits for the charter's root to be as `done` says.
pub(super) async fn wait_status(daemon: &TestDaemon, what: &str, done: impl Fn(&ManifestRootStatus) -> bool) -> ManifestRootStatus {
    for _ in 0..240 {
        let read = status(daemon).await;
        if done(&read) {
            return read;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("{what}: {:?}", status(daemon).await);
}

async fn applied(daemon: &TestDaemon, credential: &str) -> ResourceObject<CredentialSpec> {
    daemon.wait("the charter's document", |spec: &ResourceObject<CredentialSpec>| spec.metadata.name == credential).await
}

// Behaviour (#5540): a home whose store holds no credential and no grant fetches its private
// charter with a token minted for that repository alone, read-only, and picks up a later commit.
// The host's own Git login is never tried, and the token is left nowhere.
#[tokio::test(start_paused = true)]
async fn a_private_charter_is_fetched_with_a_minted_token() {
    let (dispatch, logs) = capture(tracing::Level::TRACE);
    let _logging = tracing::dispatcher::set_default(&dispatch);
    let fleet = Fleet::new().await;
    let daemon = fleet.start(SETTING, REPOSITORY, "app").await;
    // Where the documentation says the id to bind the charter to is, `machine_id` being the host's name.
    let id = std::fs::read_to_string(daemon.config_dir().join(daemon.host_name().as_str()).join("host-id")).expect("host-id");
    assert_eq!(id.trim(), host_id(&daemon).await);
    applied(&daemon, "app-reads").await;
    let first = wait_status(&daemon, "applied", |status| status.applied_revision.is_some()).await;
    assert_eq!(first.source_error, None);

    fleet.commit("site-reads");
    applied(&daemon, "site-reads").await;
    assert_ne!(wait_status(&daemon, "applied", |status| status.applied_revision != first.applied_revision).await.applied_revision, None);

    assert_eq!(fleet.logins(), ["x-access-token"], "who signed in to GitHub");
    let asked = fleet.world.asked.lock().expect("asked").clone();
    let mint = json!({"installation_id": 41, "repositories": ["charter"], "permissions": {"contents": "read", "metadata": "read"}});
    let expected = [("github/installation?repository=acme%2Fcharter".to_owned(), Value::Null), ("github/tokens".to_owned(), mint)];
    assert_eq!(asked, expected, "one token, held between fetches");

    assert_eq!(fleet.holds(&daemon, TOKEN), Vec::<String>::new());
    assert!(!logs.text().contains(TOKEN), "a token was logged");
    assert!(fleet.token_files_are_removed().await > 0, "no token file was made");
}

// Behaviour (#5540): while the charter cannot be fetched, the status and fleet health say whether
// flotilla.work refused, whether it could not be reached, or whether GitHub turned the token away;
// what was applied stays; the host's own login is never tried; and no failure holds the token, even
// where GitHub's answer repeats it.
#[tokio::test(start_paused = true)]
async fn a_charter_that_cannot_be_fetched_names_the_cause_and_keeps_what_was_applied() {
    const CREDENTIAL: &str = "the charter's `flotilla-work` credential";
    let cases: [(Option<Relay>, &str, &str); 5] = [
        (Some(Relay::Refuses), "refused: flotilla.work at", "could not be checked"),
        // The installation may be sound: it is this host's token that was not taken.
        (Some(Relay::RefusesToken), "did not accept this host's relay token (HTTP 401 Unauthorized)", "no installation"),
        (Some(Relay::Unreachable), "could not be checked: flotilla.work at", "credential refused"),
        (Some(Relay::Silent), "could not be checked: no token within", "credential refused"),
        // flotilla.work mints, and GitHub does not take it: its answer is told to the first to fetch,
        // and that the token is refused to any other until the next is minted.
        (None, "GitHub", "could not be checked"),
    ];
    for (relay, says, never) in cases {
        let (dispatch, logs) = capture(tracing::Level::TRACE);
        let _logging = tracing::dispatcher::set_default(&dispatch);
        let fleet = Fleet::new().await;
        let daemon = fleet.start(SETTING, REPOSITORY, "app").await;
        let before = applied(&daemon, "app-reads").await;
        let revision = wait_status(&daemon, "applied", |status| status.applied_revision.is_some()).await.applied_revision;
        // A restart holds no token, so the next fetch needs one.
        let stopped = daemon.stop().await;
        match relay {
            Some(relay) => fleet.relay(relay),
            None => *fleet.world.rejecting.lock().expect("rejecting") = true,
        }
        fleet.logins();
        fleet.commit("site-reads");
        let daemon = stopped.start().await;

        let told = |error: &String| match relay {
            Some(_) => error.contains(says),
            None => error.contains("bad credentials <token>") || error.contains("refused: GitHub no longer accepts its token"),
        };
        let failed = wait_status(&daemon, says, |status| status.source_error.as_ref().is_some_and(told)).await;
        let error = failed.source_error.expect("a cause");
        assert!(error.contains(CREDENTIAL) && !error.contains(never) && !error.contains(TOKEN), "{error}");
        assert_eq!(error.contains("`[relay] consumer_token_file`"), relay == Some(Relay::RefusesToken), "{error}");
        assert!(!error.contains(CONSUMER_TOKEN) && !logs.text().contains(CONSUMER_TOKEN), "{says}: the relay token was told");
        assert_eq!(failed.applied_revision, revision, "the last applied revision stays");
        let CommandValue::FleetHealth(health) = daemon.execute(CommandAction::QueryFleetHealth {}).await else { panic!("fleet health") };
        let conditions = health.hosts.iter().flat_map(|host| host.degraded_conditions.clone()).collect::<Vec<_>>();
        assert!(conditions.iter().any(|condition| condition.contains(CREDENTIAL)), "{conditions:?}");
        // What was applied stands, so the charter is not refused.
        assert!(health.hosts.iter().all(|host| host.charter_refusals.is_empty()), "{:?}", health.hosts);
        assert!(health.hosts.iter().any(|host| host.charters_not_fetched.iter().any(|error| error.contains(CREDENTIAL))));

        // Long enough for a fallback to have been tried, and for retries.
        tokio::time::sleep(Duration::from_secs(120)).await;
        let after = daemon.get::<CredentialSpec>("app-reads").await.expect("what was applied");
        assert_eq!(after.metadata.resource_version, before.metadata.resource_version);
        assert!(daemon.get::<CredentialSpec>("site-reads").await.is_none(), "nothing was fetched");
        let expected: &[&str] = if relay.is_none() { &["x-access-token"] } else { &[] };
        assert_eq!(fleet.logins(), expected, "who signed in to GitHub");
        assert_eq!(fleet.holds(&daemon, TOKEN), Vec::<String>::new(), "{says}");
        assert!(!logs.text().contains(TOKEN), "{says}: a token was logged");
        assert_eq!(logs.text().contains("bad credentials <token>"), relay.is_none(), "{says}: what GitHub answered is logged");
        fleet.token_files_are_removed().await;

        // It recovers by itself.
        fleet.relay(Relay::Mints);
        *fleet.world.rejecting.lock().expect("rejecting") = false;
        applied(&daemon, "site-reads").await;
        wait_status(&daemon, "recovered", |status| status.source_error.is_none()).await;
    }
}

// Behaviour (#5540): a host that does not set `git_credential` fetches its charter exactly as
// before, with its own login: from GitHub and from a Forgejo, and with `[relay]` configured, which
// is not asked for anything. The command line is written out because it is the promise to these hosts.
#[tokio::test(start_paused = true)]
async fn a_host_without_the_setting_fetches_with_its_own_login_as_before() {
    for repo in [CHARTER, "https://forge.example/acme/charter.git"] {
        let fleet = Fleet::new().await;
        let daemon = fleet.start("", &REPOSITORY.replace(CHARTER, repo), "host").await;
        applied(&daemon, "app-reads").await;
        fleet.commit("site-reads");
        applied(&daemon, "site-reads").await;

        assert_eq!(fleet.logins(), ["host", "the host's extra header"], "{repo}: the host's own login and settings");
        assert_eq!(fleet.world.asked.lock().expect("asked").len(), 0, "{repo}: nothing is minted");
        let commands = fleet.world.commands.lock().expect("commands").clone();
        let fetches = commands.into_iter().filter(|command| command.iter().any(|part| part == "fetch")).collect::<BTreeSet<_>>();
        let before = format!(
            "git -c http.lowSpeedLimit=1 -c http.lowSpeedTime=60 fetch --depth=1 --no-tags --no-auto-maintenance -- {repo} refs/heads/main"
        );
        assert_eq!(fetches.into_iter().map(|command| command.join(" ")).collect::<Vec<_>>(), [before]);
    }
}

// Behaviour (#5540): moving the binding from a local directory to the repository, with the same
// `source`, keeps what was applied, and a restart afterwards changes nothing.
#[tokio::test(start_paused = true)]
async fn a_binding_moved_from_a_directory_to_the_repository_keeps_what_it_applied() {
    let fleet = Fleet::new().await;
    let directory = format!("kind = \"local_directory\"\ndirectory = \"{}/work/fleet\"", fleet.dir.path().display());
    let daemon = fleet.start("", &directory, "app").await;
    let before = applied(&daemon, "app-reads").await;
    let local = wait_status(&daemon, "applied", |status| status.applied_revision.is_some()).await.applied_revision;

    let (host, config) = (host_id(&daemon).await, daemon.config_dir());
    let daemon = fleet.bind(daemon.stop().await, &config, &host, SETTING, REPOSITORY).await;
    let fetched = wait_status(&daemon, "fetched", |status| status.applied_revision.is_some() && status.applied_revision != local).await;

    // Updated in place: the same record, which now names the commit it was read at.
    let moved = daemon.get::<CredentialSpec>("app-reads").await.expect("what was applied");
    assert_eq!((moved.metadata.creation_timestamp, &moved.spec), (before.metadata.creation_timestamp, &before.spec));
    let daemon = daemon.restart().await;
    fleet.logins();
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert_eq!(fleet.logins(), ["x-access-token"], "it fetched again");
    let restarted = status(&daemon).await;
    assert_eq!((restarted.applied_revision, restarted.source_error), (fetched.applied_revision, None));
    assert_eq!(restarted.documents.keys().collect::<Vec<_>>(), fetched.documents.keys().collect::<Vec<_>>());
    let after = daemon.get::<CredentialSpec>("app-reads").await.expect("what was applied");
    assert_eq!(after.metadata.resource_version, moved.metadata.resource_version, "a restart changes nothing");
}
