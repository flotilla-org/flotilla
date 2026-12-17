//! #4798: a Project follows one clone of its bootstrap repository on this host, whatever other
//! clones of that repository the host holds or later gains, before and after a restart.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_daemon_testkit::daemon::{ForgeTransport, TestDaemon};
use flotilla_discovery_testkit::init_git_repo_with_remote;
use flotilla_protocol::{commands::CommandValue, CommandAction};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, HttpClient, ProcessCommandRunner};
use flotilla_resources::Project;

const OPS: &str = "https://github.com/acme/ops";
const APP: &str = "https://github.com/acme/app";

struct GitOnly(ProcessCommandRunner);

#[async_trait]
impl CommandRunner for GitOnly {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        match cmd {
            "git" => self.0.run(cmd, args, cwd, label).await,
            _ => Err(format!("{cmd} is not installed")),
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        match cmd {
            "git" => self.0.run_output(cmd, args, cwd, label).await,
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

async fn daemon() -> TestDaemon {
    let commands = Arc::new(GitOnly(ProcessCommandRunner));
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

    fn declare(&self, yaml: &str) {
        std::fs::write(self.0.join("project.yaml"), yaml).expect("project.yaml");
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "-m", "declare"]);
    }

    fn git(&self, args: &[&str]) {
        let output = std::process::Command::new("git").arg("-C").arg(&self.0).args(args).output().expect("git");
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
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

async fn refresh(daemon: &TestDaemon) -> CommandValue {
    daemon.execute(CommandAction::ProjectRefresh { name: "ops".into() }).await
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
