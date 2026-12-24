//! #4792: one ops repository holds several Projects, each declared by the `project.yaml` in a
//! directory of its own, registered and refreshed through the operator's commands on a
//! `TestDaemon` whose host runs real Git.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_charter::project_declaration::DECLARATION_FILE_ANNOTATION;
use flotilla_daemon_testkit::daemon::{ForgeTransport, TestDaemon};
use flotilla_discovery_testkit::init_git_repo_with_remote;
use flotilla_protocol::{commands::CommandValue, CommandAction};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, HttpClient, ProcessCommandRunner};
use flotilla_resources::{Project, Repository, WorkflowTemplate};

const OPS: &str = "https://github.com/acme/ops";

/// The host's commands: Git runs, without a network, and no other tool is installed.
struct GitOnly(ProcessCommandRunner);

#[async_trait]
impl CommandRunner for GitOnly {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        match cmd {
            "git" if args.contains(&"ls-remote") => Err("the network is not available".into()),
            "git" => self.0.run(cmd, args, cwd, label).await,
            _ => Err(format!("{cmd} is not installed")),
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        match cmd {
            "git" if args.contains(&"ls-remote") => Err("the network is not available".into()),
            "git" => self.0.run_output(cmd, args, cwd, label).await,
            _ => Err(format!("{cmd} is not installed")),
        }
    }

    async fn exists(&self, cmd: &str, _args: &[&str]) -> bool {
        cmd == "git"
    }
}

/// No forge answers over HTTP.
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

/// The ops repository's checkout, with `files` committed.
struct OpsRepository(PathBuf);

impl OpsRepository {
    fn new(root: &Path) -> Self {
        let path = root.join("ops");
        init_git_repo_with_remote(&path, OPS);
        Self(path)
    }

    fn commit(&self, files: &[(&str, &str)]) {
        for (file, contents) in files {
            let path = self.0.join(file);
            std::fs::create_dir_all(path.parent().expect("a file has a directory")).expect("directory");
            std::fs::write(path, contents).expect("file");
        }
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "-m", "declare"]);
        // Refresh reads the default branch as last fetched (#4293): here, this commit.
        self.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    }

    fn git(&self, args: &[&str]) {
        let output = std::process::Command::new("git").arg("-C").arg(&self.0).args(args).output().expect("git");
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    }

    fn target(&self, directory: &str) -> String {
        self.0.join(directory).to_string_lossy().into_owned()
    }
}

/// A declaration of project `name` whose one member is the ops repository itself.
fn declaration(name: &str, default_workflow: Option<&str>) -> String {
    let default = default_workflow.map(|workflow| format!("default_workflow: {workflow}\n")).unwrap_or_default();
    format!("name: {name}\n{default}members:\n  - alias: ops\n    url: {OPS}\n    roles: [code, ops]\n")
}

/// An operational entry declaring workflow `name`.
fn workflow(name: &str) -> String {
    format!("---\nkind: workflow_template\nname: {name}\n---\nvessels:\n  - name: work\n    crew:\n      - role: verify\n        command: cargo test\n")
}

/// Refreshes `project` once this host has recorded its repository's default branch.
async fn refresh(daemon: &TestDaemon, project: &str) -> CommandValue {
    daemon
        .wait::<Repository>("a default branch of the ops repository", |repository| {
            repository.spec.live_remote() == Some(OPS) && repository.status.as_ref().is_some_and(|status| status.default_branch.is_some())
        })
        .await;
    daemon.execute(CommandAction::ProjectRefresh { name: project.into() }).await
}

/// The workflows materialised for `project`, by their names in its entries.
async fn workflows(daemon: &TestDaemon, project: &str) -> BTreeSet<String> {
    let prefix = format!("{project}--");
    daemon
        .list::<WorkflowTemplate>()
        .await
        .into_iter()
        .filter_map(|template| template.metadata.name.strip_prefix(&prefix).map(str::to_owned))
        .collect()
}

fn names(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

async fn declaration_file(daemon: &TestDaemon, project: &str) -> Option<String> {
    daemon.get::<Project>(project).await.expect("project").metadata.annotations.get(DECLARATION_FILE_ANNOTATION).cloned()
}

// Behaviour (#4792): two Projects declared in their own directories of one repository register and
// refresh each from its own `project.yaml`, each reading its operational entries from its own
// directory, across a restart; a second Project from a declaration already backing one is refused.
#[tokio::test(start_paused = true)]
async fn projects_declared_in_directories_of_one_repository_converge_each_from_its_own() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ops = OpsRepository::new(dir.path());
    ops.commit(&[
        ("a/project.yaml", &declaration("a", None)),
        ("a/alpha.md", &workflow("alpha")),
        ("b/project.yaml", &declaration("b", None)),
        ("b/beta.md", &workflow("beta")),
    ]);
    let daemon = daemon().await;

    for (project, directory) in [("a", "a"), ("b", "b")] {
        let registered = daemon.execute(CommandAction::ProjectRegister { target: ops.target(directory) }).await;
        assert_eq!(registered, CommandValue::ProjectRegistered { name: project.into(), members: 1, moved_from: None });
    }
    assert_eq!(declaration_file(&daemon, "a").await.as_deref(), Some("a/project.yaml"));
    assert_eq!(declaration_file(&daemon, "b").await.as_deref(), Some("b/project.yaml"));
    assert_eq!(workflows(&daemon, "a").await, names(&["alpha"]));
    assert_eq!(workflows(&daemon, "b").await, names(&["beta"]));

    // Each refresh reads its own declaration and its own directory's entries.
    ops.commit(&[("a/project.yaml", &declaration("a", Some("alpha"))), ("b/gamma.md", &workflow("gamma"))]);
    for project in ["a", "b"] {
        let refreshed = refresh(&daemon, project).await;
        assert!(matches!(refreshed, CommandValue::ProjectRefreshed { .. }), "refresh {project}: {refreshed:?}");
    }
    assert_eq!(daemon.get::<Project>("a").await.expect("a").spec.default_workflow_ref, "alpha");
    assert_eq!(daemon.get::<Project>("b").await.expect("b").spec.default_workflow_ref, "");
    assert_eq!(workflows(&daemon, "a").await, names(&["alpha"]));
    assert_eq!(workflows(&daemon, "b").await, names(&["beta", "gamma"]));

    // A declaration backs one Project: renamed, it cannot register a second from the same file.
    ops.commit(&[("a/project.yaml", &declaration("c", None))]);
    let refused = daemon.execute(CommandAction::ProjectRegister { target: ops.target("a") }).await;
    assert!(
        matches!(&refused, CommandValue::Error { message } if message.contains("a/project.yaml") && message.contains("already backs project `a`")),
        "{refused:?}"
    );
    assert!(daemon.get::<Project>("c").await.is_none(), "nothing is registered from a held declaration");
    // And the renamed file no longer declares the Project registered from it.
    let renamed = refresh(&daemon, "a").await;
    assert!(
        matches!(&renamed, CommandValue::Error { message } if message.contains("a/project.yaml now declares project `c` instead of `a`")),
        "{renamed:?}"
    );

    // The directory is held with the Project, not only in this process.
    let daemon = daemon.restart().await;
    assert_eq!(declaration_file(&daemon, "a").await.as_deref(), Some("a/project.yaml"));
    assert_eq!(declaration_file(&daemon, "b").await.as_deref(), Some("b/project.yaml"));
}

// Behaviour (#4792): a declaration at the repository's root registers and refreshes as before,
// stamped `project.yaml`, reading every operational entry of the repository.
#[tokio::test(start_paused = true)]
async fn a_root_declaration_registers_and_refreshes_as_before() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ops = OpsRepository::new(dir.path());
    ops.commit(&[("project.yaml", &declaration("root", None)), ("alpha.md", &workflow("alpha")), ("nested/beta.md", &workflow("beta"))]);
    let daemon = daemon().await;

    let registered = daemon.execute(CommandAction::ProjectRegister { target: ops.target("") }).await;
    assert_eq!(registered, CommandValue::ProjectRegistered { name: "root".into(), members: 1, moved_from: None });
    assert_eq!(declaration_file(&daemon, "root").await.as_deref(), Some("project.yaml"));
    assert_eq!(workflows(&daemon, "root").await, names(&["alpha", "beta"]));

    ops.commit(&[("project.yaml", &declaration("root", Some("alpha")))]);
    let refreshed = refresh(&daemon, "root").await;
    assert!(matches!(refreshed, CommandValue::ProjectRefreshed { .. }), "{refreshed:?}");
    assert_eq!(daemon.get::<Project>("root").await.expect("root").spec.default_workflow_ref, "alpha");
}
