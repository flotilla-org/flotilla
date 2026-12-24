//! #4798: a Project follows one clone of its bootstrap repository on this host, whatever other
//! clones of that repository the host holds or later gains, before and after a restart. Refresh
//! reads that clone's default branch as last fetched, never its `HEAD` or working tree (#4293).

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_daemon_testkit::daemon::{ForgeTransport, TestDaemon};
use flotilla_discovery_testkit::init_git_repo_with_remote;
use flotilla_protocol::{commands::CommandValue, CommandAction};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, HttpClient, ProcessCommandRunner};
use flotilla_resources::{definition_provenance::BOOTSTRAP_COMMIT_ANNOTATION, Host, Project, Repository, RepositorySpec, WorkflowTemplate};

const OPS: &str = "https://github.com/acme/ops";
const APP: &str = "https://github.com/acme/app";

/// The host's commands: Git runs, and no other tool is installed. At the network boundary, `remote`
/// is what a remote asked for its `HEAD` answers, or none while no remote can be reached.
struct GitOnly {
    git: ProcessCommandRunner,
    remote: Option<&'static str>,
}

impl GitOnly {
    fn ls_remote(&self) -> Result<String, String> {
        self.remote.map(str::to_owned).ok_or_else(|| "the network is not available".into())
    }
}

#[async_trait]
impl CommandRunner for GitOnly {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        match cmd {
            "git" if args.contains(&"ls-remote") => self.ls_remote(),
            "git" => self.git.run(cmd, args, cwd, label).await,
            _ => Err(format!("{cmd} is not installed")),
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        match cmd {
            "git" if args.contains(&"ls-remote") => {
                self.ls_remote().map(|stdout| CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) })
            }
            "git" => self.git.run_output(cmd, args, cwd, label).await,
            _ => Err(format!("{cmd} is not installed")),
        }
    }

    async fn exists(&self, cmd: &str, _args: &[&str]) -> bool {
        cmd == "git"
    }
}

struct NoHttp;

#[async_trait]
impl HttpClient for NoHttp {
    async fn execute(&self, request: reqwest::Request, _label: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
        Err(format!("{} {} is not available", request.method(), request.url()))
    }
}

/// A daemon on a host whose remotes answer that their default branch is `main`.
async fn daemon() -> TestDaemon {
    daemon_reaching(Some("ref: refs/heads/main\tHEAD\n")).await
}

async fn daemon_reaching(remote: Option<&'static str>) -> TestDaemon {
    let commands = Arc::new(GitOnly { git: ProcessCommandRunner, remote });
    TestDaemon::builder().forges(ForgeTransport { http: Arc::new(NoHttp), commands }).start().await
}

/// A clone of the ops repository on this host.
struct Clone(PathBuf);

impl Clone {
    fn new(path: PathBuf) -> Self {
        init_git_repo_with_remote(&path, OPS);
        Self(path)
    }

    /// A second clone of this one at `path`, at its current commit, with the same remote.
    fn clone_to(&self, path: PathBuf) -> Self {
        let output = std::process::Command::new("git").arg("clone").arg("--quiet").arg(&self.0).arg(&path).output().expect("git clone");
        assert!(output.status.success(), "git clone: {}", String::from_utf8_lossy(&output.stderr));
        let clone = Self(path);
        clone.git(&["remote", "set-url", "origin", OPS]);
        clone
    }

    /// Commits `yaml` as the declaration on the remote's `main`, which this clone has fetched.
    fn declare(&self, yaml: &str) {
        self.commit(&[("project.yaml", yaml)]);
        self.fetched();
    }

    /// Commits `files` in this clone alone.
    fn commit(&self, files: &[(&str, &str)]) {
        for (file, contents) in files {
            std::fs::write(self.0.join(file), contents).expect("file");
        }
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "-m", "declare"]);
    }

    /// Records the clone's current commit as its last fetch of the remote's `main`, as a fetch does.
    fn fetched(&self) -> String {
        self.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn git(&self, args: &[&str]) -> String {
        let output = std::process::Command::new("git").arg("-C").arg(&self.0).args(args).output().expect("git");
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).expect("UTF-8").trim().to_owned()
    }

    fn target(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

/// Project `ops` with the ops repository and, when `app`, a second member.
fn declaration(app: bool) -> String {
    let app = if app { format!("  - alias: app\n    url: {APP}\n    roles: [code]\n") } else { String::new() };
    format!("name: ops\nmembers:\n  - alias: ops\n    url: {OPS}\n    roles: [code, ops]\n{app}")
}

async fn members(daemon: &TestDaemon) -> usize {
    daemon.get::<Project>("ops").await.expect("project ops").spec.repositories.len()
}

/// Refreshes `ops` once this host has recorded its bootstrap repository's default branch.
async fn refresh(daemon: &TestDaemon) -> CommandValue {
    daemon
        .wait::<Repository>("a default branch of the ops repository", |repository| {
            repository.spec.live_remote() == Some(OPS)
                && repository.status.as_ref().is_some_and(|status| status.default_branch.as_deref() == Some("main"))
        })
        .await;
    refresh_now(daemon).await
}

async fn refresh_now(daemon: &TestDaemon) -> CommandValue {
    daemon.execute(CommandAction::ProjectRefresh { name: "ops".into() }).await
}

/// An operational entry declaring workflow `name`, whose one vessel is `vessel`.
fn workflow(name: &str, vessel: &str) -> String {
    format!(
        "---\nkind: workflow_template\nname: {name}\n---\nvessels:\n  - name: {vessel}\n    crew:\n      - role: verify\n        command: cargo test\n"
    )
}

/// The workflows materialised for `ops`, each with its vessel.
async fn workflows(daemon: &TestDaemon) -> BTreeSet<(String, String)> {
    let templates = daemon.list::<WorkflowTemplate>().await;
    templates
        .into_iter()
        .filter_map(|template| Some((template.metadata.name.strip_prefix("ops--")?.to_owned(), template.spec.vessels[0].name.clone())))
        .collect()
}

fn named(workflows: &[(&str, &str)]) -> BTreeSet<(String, String)> {
    workflows.iter().map(|(name, vessel)| ((*name).to_owned(), (*vessel).to_owned())).collect()
}

fn moved_from(value: &CommandValue) -> Option<&str> {
    match value {
        CommandValue::ProjectRegistered { moved_from, .. } => moved_from.as_deref(),
        other => panic!("not a registration: {other:?}"),
    }
}

/// The real ops clone, `a-real`, holding a two-member declaration, and a stale clone, `z-stale`,
/// sorting after it and left at the one-member declaration before it.
fn clones(dir: &Path) -> (Clone, Clone) {
    let real = Clone::new(dir.join("a-real"));
    real.declare(&declaration(false));
    let stale = real.clone_to(dir.join("z-stale"));
    real.declare(&declaration(true));
    (real, stale)
}

// Behaviour (#4798): with a stale clone of the bootstrap repository also tracked on this host,
// refresh reads the clone the Project was registered from, while running and after a restart.
#[tokio::test(start_paused = true)]
async fn refresh_follows_the_registered_clone_across_a_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (real, stale) = clones(dir.path());
    let daemon = daemon().await;

    let registered = daemon.execute(CommandAction::ProjectRegister { target: real.target() }).await;
    assert_eq!(registered, CommandValue::ProjectRegistered { name: "ops".into(), members: 2, moved_from: None });
    let tracked = daemon.execute(CommandAction::TrackRepoPath { path: stale.0.clone() }).await;
    assert!(!matches!(tracked, CommandValue::Error { .. }), "{tracked:?}");

    let running = refresh(&daemon).await;
    assert!(matches!(running, CommandValue::ProjectRefreshed { members: 2, converged: false, .. }), "{running:?}");

    let daemon = daemon.restart().await;
    let restarted = refresh(&daemon).await;
    assert!(matches!(restarted, CommandValue::ProjectRefreshed { members: 2, converged: false, .. }), "{restarted:?}");
    assert_eq!(members(&daemon).await, 2);
}

// Behaviour (#4798): registering from a second clone is the act of moving the Project to it, and
// the reply says so; refresh then follows that clone, and registering from the followed clone
// again, by its path or by the repository's slug among several clones, moves nothing.
#[tokio::test(start_paused = true)]
async fn registering_from_a_second_clone_moves_the_project_and_says_so() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (real, stale) = clones(dir.path());
    let daemon = daemon().await;

    let registered = daemon.execute(CommandAction::ProjectRegister { target: real.target() }).await;
    assert_eq!(moved_from(&registered), None, "{registered:?}");

    let moved = daemon.execute(CommandAction::ProjectRegister { target: stale.target() }).await;
    let real_path = std::fs::canonicalize(&real.0).expect("real clone");
    assert_eq!(moved_from(&moved), Some(real_path.to_str().expect("UTF-8 path")), "{moved:?}");
    assert_eq!(members(&daemon).await, 1);
    let daemon = daemon.restart().await;
    let refreshed = refresh(&daemon).await;
    assert!(matches!(refreshed, CommandValue::ProjectRefreshed { members: 1, converged: false, .. }), "{refreshed:?}");

    let again = daemon.execute(CommandAction::ProjectRegister { target: stale.target() }).await;
    assert_eq!(moved_from(&again), None, "{again:?}");
    // Its repository's slug names the clone the Project follows, among the two tracked.
    let tracked = daemon.execute(CommandAction::TrackRepoPath { path: real.0.clone() }).await;
    assert!(!matches!(tracked, CommandValue::Error { .. }), "{tracked:?}");
    let by_slug = daemon.execute(CommandAction::ProjectRegister { target: "acme/ops".into() }).await;
    assert_eq!(moved_from(&by_slug), None, "{by_slug:?}");
    assert_eq!(members(&daemon).await, 1);
}

// Behaviour (#4798): when the followed clone is gone, refresh refuses, naming it, and changes
// nothing, though another clone of the repository is still tracked.
#[tokio::test(start_paused = true)]
async fn refresh_refuses_when_the_followed_clone_is_missing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (real, stale) = clones(dir.path());
    let daemon = daemon().await;
    daemon.execute(CommandAction::ProjectRegister { target: stale.target() }).await;
    let tracked = daemon.execute(CommandAction::TrackRepoPath { path: real.0.clone() }).await;
    assert!(!matches!(tracked, CommandValue::Error { .. }), "{tracked:?}");
    let stale_path = std::fs::canonicalize(&stale.0).expect("stale clone");

    std::fs::rename(&stale.0, dir.path().join("moved-away")).expect("move the followed clone away");
    let refused = refresh(&daemon).await;
    let missing = format!("follows clone {} of bootstrap repository", stale_path.display());
    assert!(
        matches!(&refused, CommandValue::Error { message } if message.contains(&missing) && message.contains("which is missing")),
        "{refused:?}"
    );
    assert_eq!(members(&daemon).await, 1, "the Project is not moved to the other clone");
}

// Behaviour (#4798): a Project registered before the host recorded the clone it follows refuses
// to choose between several main clones of its repository, naming them, the same before and
// after a restart, and follows the one it is registered from again.
#[tokio::test(start_paused = true)]
async fn an_unrecorded_project_refuses_several_clones_until_registered_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (real, stale) = clones(dir.path());
    let daemon = daemon().await;
    daemon.execute(CommandAction::ProjectRegister { target: real.target() }).await;
    let tracked = daemon.execute(CommandAction::TrackRepoPath { path: stale.0.clone() }).await;
    assert!(!matches!(tracked, CommandValue::Error { .. }), "{tracked:?}");
    // As on a host whose daemon registered the Project before it kept this record.
    std::fs::remove_file(daemon.config_dir().join("project-bootstraps.toml")).expect("forget the followed clone");

    let names = |message: &str| {
        message.contains("no recorded clone")
            && [&real.0, &stale.0].iter().all(|clone| message.contains(&std::fs::canonicalize(clone).expect("clone").display().to_string()))
    };
    let running = refresh(&daemon).await;
    assert!(matches!(&running, CommandValue::Error { message } if names(message)), "{running:?}");
    let daemon = daemon.restart().await;
    let restarted = refresh(&daemon).await;
    assert!(matches!(&restarted, CommandValue::Error { message } if names(message)), "{restarted:?}");
    assert_eq!(members(&daemon).await, 2);

    daemon.execute(CommandAction::ProjectRegister { target: real.target() }).await;
    let refreshed = refresh(&daemon).await;
    assert!(matches!(refreshed, CommandValue::ProjectRefreshed { members: 2, converged: false, .. }), "{refreshed:?}");
}

// Behaviour (#4293): in a clone whose `HEAD` lags its fetched default branch, refresh materialises
// the members, image and operational entries of the fetched commit and records that commit. A
// commit the clone never pushed, and its uncommitted files, change nothing.
#[tokio::test(start_paused = true)]
async fn refresh_reads_the_fetched_default_branch_and_not_the_clones_head() {
    let dir = tempfile::tempdir().expect("tempdir");
    let clone = Clone::new(dir.path().join("ops"));
    clone.commit(&[
        ("project.yaml", &declaration(false)),
        ("governor.md", &workflow("governor", "september")),
        ("old.md", &workflow("old", "work")),
    ]);
    let behind = clone.fetched();
    let daemon = daemon().await;
    let registered = daemon.execute(CommandAction::ProjectRegister { target: clone.target() }).await;
    assert!(matches!(registered, CommandValue::ProjectRegistered { members: 1, .. }), "{registered:?}");
    assert_eq!(workflows(&daemon).await, named(&[("governor", "september"), ("old", "work")]));

    // The remote's `main` moves on and is fetched; the clone's own branch stays behind.
    std::fs::remove_file(clone.0.join("old.md")).expect("remove an entry");
    let current = format!("{}image:\n  layers: [rust]\n", declaration(true));
    clone.commit(&[("project.yaml", &current), ("governor.md", &workflow("governor", "november"))]);
    let fetched = clone.fetched();
    clone.git(&["reset", "--quiet", "--hard", &behind]);
    let holds_the_fetched_commit = async |daemon: &TestDaemon| {
        let project = daemon.get::<Project>("ops").await.expect("project ops");
        assert_eq!(project.spec.repositories.len(), 2);
        assert_eq!(project.spec.image.expect("image selection").layers, ["rust"]);
        assert_eq!(project.metadata.annotations[BOOTSTRAP_COMMIT_ANNOTATION], fetched);
        assert_eq!(workflows(daemon).await, named(&[("governor", "november")]));
    };
    let refreshed = refresh(&daemon).await;
    assert!(matches!(refreshed, CommandValue::ProjectRefreshed { members: 2, converged: true, .. }), "{refreshed:?}");
    holds_the_fetched_commit(&daemon).await;

    // An unmerged commit and an uncommitted edit of the clone.
    clone.commit(&[("project.yaml", "name: elsewhere\nmembers: []\n"), ("unmerged.md", &workflow("unmerged", "work"))]);
    std::fs::write(clone.0.join("governor.md"), workflow("governor", "uncommitted")).expect("edit");
    let again = refresh(&daemon).await;
    assert!(matches!(again, CommandValue::ProjectRefreshed { members: 2, converged: false, .. }), "{again:?}");
    holds_the_fetched_commit(&daemon).await;
}

// Behaviour (#4293): while the default branch's head is unknown, because the clone has not fetched
// it or the repository's default branch is itself unknown, refresh refuses, naming the repository,
// and leaves the Project as it was.
#[tokio::test(start_paused = true)]
async fn refresh_refuses_while_the_default_branch_head_is_unknown() {
    for branch in ["main", "develop"] {
        let dir = tempfile::tempdir().expect("tempdir");
        let clone = Clone::new(dir.path().join("ops"));
        clone.git(&["checkout", "--quiet", "-B", branch]);
        clone.commit(&[("project.yaml", &declaration(false))]);
        // A clone on `develop` shows no trunk to take for the default branch.
        let daemon = if branch == "main" { daemon().await } else { daemon_reaching(None).await };
        daemon.execute(CommandAction::ProjectRegister { target: clone.target() }).await;
        let before = daemon.get::<Project>("ops").await.expect("project ops");
        clone.commit(&[("project.yaml", &declaration(true))]);

        let refused = if branch == "main" { refresh(&daemon).await } else { refresh_now(&daemon).await };
        assert!(matches!(&refused, CommandValue::Error { message } if message.contains(OPS)), "{branch}: {refused:?}");
        let after = daemon.get::<Project>("ops").await.expect("project ops");
        assert_eq!((after.spec, after.metadata.annotations), (before.spec, before.metadata.annotations), "{branch}");
    }
}

// Behaviour (#4293): a bootstrap repository with no remote has nothing to fetch, so refresh reads
// its own default branch, whatever branch is checked out.
#[tokio::test(start_paused = true)]
async fn refresh_reads_the_default_branch_of_a_repository_without_a_remote() {
    let dir = tempfile::tempdir().expect("tempdir");
    let clone = Clone::new(dir.path().join("ops"));
    clone.git(&["remote", "remove", "origin"]);
    clone.commit(&[("project.yaml", &declaration(true))]);
    let daemon = daemon().await;
    daemon.execute(CommandAction::ProjectRegister { target: clone.target() }).await;
    daemon
        .wait::<Repository>("a default branch of the local repository", |repository| {
            repository.spec.live_remote().is_none()
                && repository.status.as_ref().is_some_and(|status| status.default_branch.as_deref() == Some("main"))
        })
        .await;
    clone.git(&["checkout", "--quiet", "-b", "unmerged"]);
    clone.commit(&[("project.yaml", &declaration(false))]);
    let refreshed = refresh_now(&daemon).await;
    assert!(matches!(refreshed, CommandValue::ProjectRefreshed { members: 2, converged: false, .. }), "{refreshed:?}");
}

// Behaviour (#4293): between refreshes, reconciling a Project's bound charter rereads its declaring
// repository's entries at the commit the Project records: neither the clone's `HEAD`, behind it, nor
// a later fetch, ahead of it, changes them.
#[tokio::test(start_paused = true)]
async fn reconciling_a_bound_charter_keeps_the_entries_of_the_recorded_commit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let clone = Clone::new(dir.path().join("ops"));
    let charter = dir.path().join("charter");
    std::fs::create_dir(&charter).expect("charter directory");
    std::fs::write(charter.join("zulu.md"), workflow("zulu", "first")).expect("charter entry");
    let daemon = daemon().await;
    let host = daemon.list::<Host>().await.remove(0).metadata.name;
    let bound = format!(
        "{}  - alias: charter\n    url: {APP}\n    roles: [ops]\n    charter_store:\n      host: {host}\n      source: {{kind: local_directory, directory: '{}'}}\n",
        declaration(false),
        charter.display()
    );
    clone.commit(&[("project.yaml", &bound), ("governor.md", &workflow("governor", "september"))]);
    let behind = clone.fetched();
    let registered = daemon.execute(CommandAction::ProjectRegister { target: clone.target() }).await;
    assert!(matches!(registered, CommandValue::ProjectRegistered { members: 2, .. }), "{registered:?}");
    clone.commit(&[("governor.md", &workflow("governor", "november"))]);
    clone.fetched();
    clone.git(&["reset", "--quiet", "--hard", &behind]);
    let refreshed = refresh(&daemon).await;
    assert!(matches!(refreshed, CommandValue::ProjectRefreshed { .. }), "{refreshed:?}");
    assert_eq!(workflows(&daemon).await, named(&[("governor", "november"), ("zulu", "first")]), "{refreshed:?}");

    // The remote moves on again, and is fetched but not refreshed.
    clone.commit(&[("governor.md", &workflow("governor", "december"))]);
    clone.fetched();
    clone.git(&["reset", "--quiet", "--hard", &behind]);
    // Another Repository's record is a change bound charters are reconciled at: the pass takes the
    // charter's new entry after those of the declaring repository.
    std::fs::write(charter.join("zulu.md"), workflow("zulu", "second")).expect("charter entry");
    let other = RepositorySpec::remote("https://github.com/acme/other").expect("repository");
    daemon.apply::<Repository>(&other.key().to_string(), other).await;
    daemon
        .wait::<WorkflowTemplate>("the charter's new entry", |template| {
            template.metadata.name == "ops--zulu" && template.spec.vessels[0].name == "second"
        })
        .await;
    assert_eq!(workflows(&daemon).await, named(&[("governor", "november"), ("zulu", "second")]));
}
