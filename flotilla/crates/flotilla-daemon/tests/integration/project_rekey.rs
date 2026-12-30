//! #4809: Projects homed on two hosts share member Repositories first recorded under their remote
//! identity. Once their forge is declared, registering a Project at its home moves that Project's
//! members onto the forge identity there, writes nothing another home holds, and leaves each shared
//! old record as it is while another home's Project still names it. A registration refused writes
//! nothing it planned.

use flotilla_resources::convoy_reads::ConvoyRead;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use flotilla_daemon_testkit::daemon::{ForgeTransport, TestDaemon, NAMESPACE};
use flotilla_discovery_testkit::init_git_repo_with_remote;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, CommandAction, ConvoyAutoAttach, ConvoyStartIntent};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, HttpClient, ProcessCommandRunner};
use flotilla_resources::{
    definition_provenance::SUPERSEDED_BY_ANNOTATION, Forge, ForgeKind, ForgeSpec, Project, Repository, RepositoryKey, RepositorySpec,
    Resource, ResourceObject,
};
use flotilla_schema::Value;

use crate::{later_build::stored, unreadable_checkouts::broken_in};

const OPS: &str = "https://github.com/robert/ops";
const FEARNOUGHT: &str = "https://github.com/flotilla-org/fearnought";
const DRYDOCK: &str = "https://github.com/flotilla-org/drydock";

/// The host's commands: Git runs, and `gh` is signed in and answers only a repository's default branch, `main`,
/// as GitHub does for each of these repositories. No other tool is installed.
struct GitAndBranches(ProcessCommandRunner);

impl GitAndBranches {
    fn default_branch(args: &[&str]) -> Result<String, String> {
        match args {
            ["api", endpoint, "--jq", ".default_branch"] if endpoint.starts_with("repos/") => Ok("main\n".into()),
            ["auth", "status", ..] => Ok(String::new()),
            _ => Err(format!("gh {} is not answered here", args.join(" "))),
        }
    }
}

#[async_trait]
impl CommandRunner for GitAndBranches {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        match cmd {
            "git" => self.0.run(cmd, args, cwd, label).await,
            "gh" => Self::default_branch(args),
            _ => Err(format!("{cmd} is not installed")),
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        match cmd {
            "git" => self.0.run_output(cmd, args, cwd, label).await,
            "gh" => Ok(match Self::default_branch(args) {
                Ok(stdout) => CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) },
                Err(stderr) => CommandOutput { stdout: String::new(), stderr, exit_code: Some(1) },
            }),
            _ => Err(format!("{cmd} is not installed")),
        }
    }

    async fn exists(&self, cmd: &str, _args: &[&str]) -> bool {
        matches!(cmd, "git" | "gh")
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

async fn host(name: &str) -> TestDaemon {
    let commands = Arc::new(GitAndBranches(ProcessCommandRunner));
    TestDaemon::builder()
        .settings(&format!("host_name = \"{name}\"\n"))
        .tender(true)
        .forges(ForgeTransport { http: Arc::new(NoHttp), commands })
        .start()
        .await
}

fn git(path: &Path, args: &[&str]) {
    let output = std::process::Command::new("git").arg("-C").arg(path).args(args).output().expect("git");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

/// A host's clone of the ops repository, holding the flotilla and wheelhouse declarations each in
/// its own directory, as robert/ops does.
struct Ops(PathBuf);

impl Ops {
    fn new(path: PathBuf) -> Self {
        init_git_repo_with_remote(&path, OPS);
        let ops = Self(path);
        ops.commit(&[("flotilla/project.yaml", &declaration("flotilla")), ("wheelhouse/project.yaml", &declaration("wheelhouse"))]);
        ops
    }

    fn commit(&self, files: &[(&str, &str)]) {
        for (file, contents) in files {
            let path = self.0.join(file);
            std::fs::create_dir_all(path.parent().expect("a file has a directory")).expect("directory");
            std::fs::write(path, contents).expect("file");
        }
        git(&self.0, &["add", "--all"]);
        git(&self.0, &["commit", "--quiet", "-m", "declare"]);
        // Refresh reads the default branch as last fetched (#4293): here, this commit.
        git(&self.0, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    }

    fn target(&self, directory: &str) -> String {
        self.0.join(directory).to_string_lossy().into_owned()
    }
}

/// Project `name`, whose members are the ops repository and the shared fearnought and drydock.
fn declaration(name: &str) -> String {
    format!(
        "name: {name}\nmembers:\n  - alias: ops\n    url: {OPS}\n    roles: [code, ops]\n  - alias: fearnought\n    url: {FEARNOUGHT}\n    roles: [code]\n  - alias: drydock\n    url: {DRYDOCK}\n    roles: [code]\n"
    )
}

fn github() -> ForgeSpec {
    ForgeSpec::builder()
        .forge_id("github".into())
        .kind(ForgeKind::Github)
        .hosts(std::collections::BTreeSet::from(["github.com".into()]))
        .https_url("https://github.com".into())
        .git_ssh_host("github.com".into())
        .build()
}

/// `url`'s Repository key as it was first recorded, under its remote identity.
fn remote_key(url: &str) -> RepositoryKey {
    RepositorySpec::remote(url).expect("remote").key()
}

/// `url`'s Repository key on the GitHub forge.
fn forge_key(url: &str) -> RepositoryKey {
    RepositorySpec::remote(url).expect("remote").on_forge(&github()).expect("forge identity").key()
}

fn remote_keys() -> BTreeMap<String, RepositoryKey> {
    [("drydock", DRYDOCK), ("fearnought", FEARNOUGHT), ("ops", OPS)]
        .into_iter()
        .map(|(alias, url)| (alias.into(), remote_key(url)))
        .collect()
}

fn forge_keys() -> BTreeMap<String, RepositoryKey> {
    [("drydock", DRYDOCK), ("fearnought", FEARNOUGHT), ("ops", OPS)]
        .into_iter()
        .map(|(alias, url)| (alias.into(), forge_key(url)))
        .collect()
}

/// Project `name`'s members as `daemon` reads them, by alias.
async fn members(daemon: &TestDaemon, name: &str) -> BTreeMap<String, RepositoryKey> {
    let project = daemon.get::<Project>(name).await.unwrap_or_else(|| panic!("project {name}"));
    project.spec.repositories.into_iter().map(|member| (member.alias.expect("a declared member has an alias"), member.repo)).collect()
}

async fn register(daemon: &TestDaemon, ops: &Ops, directory: &str) -> CommandValue {
    daemon.execute(CommandAction::ProjectRegister { target: ops.target(directory) }).await
}

fn registered(value: &CommandValue, name: &str) {
    assert_eq!(*value, CommandValue::ProjectRegistered { name: name.into(), members: 3, moved_from: None }, "register {name}");
}

/// `a` and `b` each holding what the other has written.
async fn settle(a: &TestDaemon, b: &TestDaemon) {
    a.at_least(&b.written()).await;
    b.at_least(&a.written()).await;
}

/// Applies `document`'s `kind` named `name` at `daemon` with `annotations`, as `flotilla apply`
/// applies a document.
async fn apply_annotated<T: Resource>(daemon: &TestDaemon, name: &str, annotations: BTreeMap<String, String>, spec: &T::Spec) {
    let document = serde_json::json!({
        "apiVersion": format!("{}/{}", T::API_PATHS.group, T::API_PATHS.version),
        "kind": T::API_PATHS.kind,
        "metadata": { "name": name, "namespace": NAMESPACE, "annotations": annotations },
        "spec": spec,
    });
    let applied = daemon.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(matches!(applied, CommandValue::ResourceObject(_)), "apply {} {name}: {applied:?}", T::API_PATHS.kind);
}

/// The fleet before its roll: feta, the flotilla Project's home, and kiwi, wheelhouse's, each
/// with its own ops clone, linked, and each Project registered at its home while the member
/// Repositories were recorded under their remote identities. A convoy of flotilla's holds live
/// checkouts of its members under those old keys. Then the GitHub forge is declared.
struct Fleet {
    feta: TestDaemon,
    kiwi: TestDaemon,
    feta_ops: Ops,
    kiwi_ops: Ops,
    _dir: tempfile::TempDir,
}

async fn fleet() -> Fleet {
    let dir = tempfile::tempdir().expect("tempdir");
    let feta_ops = Ops::new(dir.path().join("feta").join("ops"));
    let kiwi_ops = Ops::new(dir.path().join("kiwi").join("ops"));
    let feta = host("feta").await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let kiwi = host("kiwi").await;
    TestDaemon::trust(&feta, &kiwi).await;
    settle(&feta, &kiwi).await;
    registered(&register(&feta, &feta_ops, "flotilla").await, "flotilla");
    registered(&register(&kiwi, &kiwi_ops, "wheelhouse").await, "wheelhouse");
    settle(&feta, &kiwi).await;
    assert_eq!(members(&feta, "flotilla").await, remote_keys());
    assert_eq!(members(&feta, "wheelhouse").await, remote_keys());
    // A convoy of flotilla's, at work: its vessel's checkouts of the members are live under the
    // keys they had then.
    let start = ConvoyStartIntent::builder()
        .project_ref("flotilla".into())
        .name("work".into())
        .branch("dummy/work".into())
        .workflow_ref(CrewMix::Coder.workflow_name().into())
        .placement_policy(DUMMY_FULFILMENT_KIND.into())
        .auto_attach(ConvoyAutoAttach::Never)
        .build();
    let started = feta.execute(CommandAction::ConvoyStart { intent: Box::new(start) }).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let drydock = remote_key(DRYDOCK).to_string();
    feta.wait_row("a live checkout of drydock under its old key", "checkout", "", |row| row["repository"] == drydock.as_str()).await;
    feta.apply::<Forge>("github", github()).await;
    settle(&feta, &kiwi).await;
    Fleet { feta, kiwi, feta_ops, kiwi_ops, _dir: dir }
}

/// `daemon`'s own record of Repository `key`, as it reads it.
async fn repository(daemon: &TestDaemon, key: &RepositoryKey) -> Option<ResourceObject<Repository>> {
    daemon.get::<Repository>(&key.to_string()).await
}

fn superseded_by(repository: &ResourceObject<Repository>) -> Option<&str> {
    repository.metadata.annotations.get(SUPERSEDED_BY_ANNOTATION).map(String::as_str)
}

/// Both Projects name the forge identities at either home, and each home holds a record of each
/// forge identity and keeps its record of each old key, whose checkouts are live, marked superseded
/// by that forge identity.
async fn converged(fleet: &Fleet) {
    settle(&fleet.feta, &fleet.kiwi).await;
    for daemon in [&fleet.feta, &fleet.kiwi] {
        assert_eq!(members(daemon, "flotilla").await, forge_keys(), "flotilla at {}", daemon.host_name());
        assert_eq!(members(daemon, "wheelhouse").await, forge_keys(), "wheelhouse at {}", daemon.host_name());
        for url in [OPS, FEARNOUGHT, DRYDOCK] {
            let old = repository(daemon, &remote_key(url)).await.unwrap_or_else(|| panic!("{url}'s old record at {}", daemon.host_name()));
            assert_eq!(superseded_by(&old), Some(forge_key(url).to_string().as_str()), "{url} at {}", daemon.host_name());
            assert!(repository(daemon, &forge_key(url)).await.is_some(), "{url}'s forge identity at {}", daemon.host_name());
        }
    }
}

// Behaviour (#4809): with fearnought and drydock recorded under their remote identities and shared
// by flotilla (homed at feta) and wheelhouse (homed at kiwi), registering flotilla at feta moves
// flotilla onto the forge identities without writing wheelhouse, and keeps each old record
// wheelhouse still names as it was. Registering wheelhouse at kiwi then moves it, and once each
// home has registered again both Projects and the old records have converged.
#[tokio::test(start_paused = true)]
async fn registering_each_project_at_its_home_moves_shared_members_without_writing_another_homes_project() {
    let fleet = fleet().await;
    let wheelhouse = fleet.kiwi.get::<Project>("wheelhouse").await.expect("wheelhouse");

    registered(&register(&fleet.feta, &fleet.feta_ops, "flotilla").await, "flotilla");
    settle(&fleet.feta, &fleet.kiwi).await;
    assert_eq!(members(&fleet.feta, "flotilla").await, forge_keys());
    let unwritten = fleet.kiwi.get::<Project>("wheelhouse").await.expect("wheelhouse");
    assert_eq!(unwritten.metadata.resource_version, wheelhouse.metadata.resource_version, "wheelhouse is not written at feta");
    assert_eq!(members(&fleet.feta, "wheelhouse").await, remote_keys());
    for url in [OPS, FEARNOUGHT, DRYDOCK] {
        let old = repository(&fleet.feta, &remote_key(url)).await.expect("the old record wheelhouse names is kept");
        assert_eq!(superseded_by(&old), None, "{url}: not superseded while wheelhouse names it");
    }

    registered(&register(&fleet.kiwi, &fleet.kiwi_ops, "wheelhouse").await, "wheelhouse");
    settle(&fleet.feta, &fleet.kiwi).await;
    assert_eq!(members(&fleet.kiwi, "wheelhouse").await, forge_keys());
    // feta retires its own old records once it registers again and no Project names them.
    registered(&register(&fleet.feta, &fleet.feta_ops, "flotilla").await, "flotilla");
    converged(&fleet).await;
}

// Behaviour (flotilla-org/flotilla#5825): a checkout that does not read may still be live, so the old
// record of its repository is kept and marked, as for one that reads, and the registration goes on.
#[tokio::test(start_paused = true)]
async fn an_old_record_whose_one_checkout_does_not_read_is_kept() {
    let Fleet { feta, kiwi, feta_ops, kiwi_ops, _dir } = fleet().await;
    let dir = feta.config_dir();
    let stopped = feta.stop().await;
    let drydock = Value::Str(remote_key(DRYDOCK).to_string());
    let mut held = stored(&dir);
    let checkouts = held.records("checkout");
    let of_drydock: Vec<_> = checkouts.iter().filter(|checkout| held.column("checkout", checkout, "repository") == drydock).collect();
    let [checkout] = of_drydock[..] else { panic!("one checkout of drydock: {of_drydock:?}") };
    drop(held);
    broken_in(&dir, &checkout.name);
    let fleet = Fleet { feta: stopped.start().await, kiwi, feta_ops, kiwi_ops, _dir };

    registered(&register(&fleet.kiwi, &fleet.kiwi_ops, "wheelhouse").await, "wheelhouse");
    settle(&fleet.feta, &fleet.kiwi).await;
    registered(&register(&fleet.feta, &fleet.feta_ops, "flotilla").await, "flotilla");
    settle(&fleet.feta, &fleet.kiwi).await;
    let old = repository(&fleet.feta, &remote_key(DRYDOCK)).await.expect("drydock's old record is kept");
    assert_eq!(superseded_by(&old), Some(forge_key(DRYDOCK).to_string().as_str()));
}

// Behaviour (#4809): the fleet as the failed registration left it. flotilla, at feta, already names
// the forge identities, feta's old drydock record is marked superseded and its old fearnought record
// is unchanged, kiwi holds its own record of fearnought's forge identity, and wheelhouse, at kiwi,
// still names the old keys. Registering flotilla at feta and then wheelhouse at kiwi both succeed,
// and leave both Projects on the forge identities.
#[tokio::test(start_paused = true)]
async fn a_half_moved_fleet_converges_when_each_home_registers_its_project() {
    let fleet = fleet().await;
    // feta's half of the failed run: flotilla moved, drydock's old record superseded.
    let mut flotilla = fleet.feta.get::<Project>("flotilla").await.expect("flotilla");
    for member in &mut flotilla.spec.repositories {
        let alias = member.alias.as_deref().expect("alias");
        if alias != "ops" {
            member.repo = forge_keys()[alias].clone();
        }
    }
    apply_annotated::<Project>(&fleet.feta, "flotilla", flotilla.metadata.annotations.clone(), &flotilla.spec).await;
    for url in [FEARNOUGHT, DRYDOCK] {
        let spec = RepositorySpec::remote(url).expect("remote").on_forge(&github()).expect("forge identity");
        fleet.feta.apply::<Repository>(&forge_key(url).to_string(), spec).await;
    }
    let drydock = repository(&fleet.feta, &remote_key(DRYDOCK)).await.expect("drydock's old record");
    let superseded = BTreeMap::from([(SUPERSEDED_BY_ANNOTATION.to_owned(), forge_key(DRYDOCK).to_string())]);
    apply_annotated::<Repository>(&fleet.feta, &remote_key(DRYDOCK).to_string(), superseded, &drydock.spec).await;
    // kiwi's local record of fearnought's forge identity.
    let fearnought = RepositorySpec::remote(FEARNOUGHT).expect("remote").on_forge(&github()).expect("forge identity");
    fleet.kiwi.apply::<Repository>(&forge_key(FEARNOUGHT).to_string(), fearnought).await;
    settle(&fleet.feta, &fleet.kiwi).await;
    assert_eq!(members(&fleet.kiwi, "wheelhouse").await, remote_keys());

    registered(&register(&fleet.feta, &fleet.feta_ops, "flotilla").await, "flotilla");
    settle(&fleet.feta, &fleet.kiwi).await;
    assert_eq!(members(&fleet.kiwi, "wheelhouse").await, remote_keys(), "wheelhouse moves only at kiwi");
    registered(&register(&fleet.kiwi, &fleet.kiwi_ops, "wheelhouse").await, "wheelhouse");
    // feta retires its own old records only once no Project it holds names them.
    settle(&fleet.feta, &fleet.kiwi).await;
    let refreshed = fleet.feta.execute(CommandAction::ProjectRefresh { name: "flotilla".into() }).await;
    assert!(matches!(refreshed, CommandValue::ProjectRefreshed { .. }), "{refreshed:?}");
    converged(&fleet).await;
}

/// Every `T` `daemon` holds, every home's: each record's name, version, annotations and spec.
async fn held<T: Resource>(daemon: &TestDaemon) -> Vec<String> {
    let mut held: Vec<String> = daemon
        .list::<T>()
        .await
        .into_iter()
        .map(|record| {
            let spec = serde_json::to_string(&record.spec).expect("spec");
            // When a replica was read is not part of the record.
            let mut annotations = record.metadata.annotations;
            annotations.remove("flotilla.work/last-synced-at");
            format!("{} {} {annotations:?} {spec}", record.metadata.name, record.metadata.resource_version)
        })
        .collect();
    held.sort();
    held
}

// Behaviour (#4809): a registration refused writes nothing it planned. kiwi holds a declaration of
// flotilla, which is homed at feta; registering it at kiwi is refused, and kiwi's Projects and
// Repositories, which moving the ops repository onto its forge identity would rewrite, are as they
// were.
#[tokio::test(start_paused = true)]
async fn a_refused_registration_writes_nothing() {
    let fleet = fleet().await;
    fleet.kiwi_ops.commit(&[("elsewhere/project.yaml", &declaration("flotilla"))]);
    let projects = held::<Project>(&fleet.kiwi).await;
    let repositories = held::<Repository>(&fleet.kiwi).await;

    let refused = register(&fleet.kiwi, &fleet.kiwi_ops, "elsewhere").await;
    assert!(
        matches!(&refused, CommandValue::Error { message } if message.contains("project flotilla is homed by another root")),
        "{refused:?}"
    );
    settle(&fleet.feta, &fleet.kiwi).await;
    assert_eq!(held::<Project>(&fleet.kiwi).await, projects, "no Project is written");
    assert_eq!(held::<Repository>(&fleet.kiwi).await, repositories, "no Repository is written");
}

/// The `T`s `daemon` holds as their home: no replica of another home's.
async fn own<T: Resource>(daemon: &TestDaemon) -> Vec<String> {
    let mut own: Vec<String> = daemon
        .list::<T>()
        .await
        .into_iter()
        .filter(|record| !record.metadata.annotations.contains_key("flotilla.work/origin-root"))
        .map(|record| format!("{} {}", record.metadata.name, record.metadata.resource_version))
        .collect();
    own.sort();
    own
}

// Behaviour (#4809, review): standing-convoy admission moves a member onto its forge identity at
// the ensure's home only. wheelhouse's standing ensure at kiwi names fearnought, shared with
// flotilla at feta, whose convoy's workflow snapshot at feta names it too; the ensure's next
// generation is admitted at kiwi, and neither flotilla nor any WorkflowTemplate feta holds is
// written.
#[tokio::test(start_paused = true)]
async fn a_standing_ensure_is_admitted_at_its_home_without_writing_another_homes_records() {
    use flotilla_charter::ops_entry::{MATERIALIZED_PROJECT_ANNOTATION, SOURCE_COMMIT_ANNOTATION, SOURCE_REPOSITORY_ANNOTATION};
    use flotilla_resources::{ConvoyEnsure, ConvoyEnsureSpec, WorkflowTemplate};

    let fleet = fleet().await;
    let mut standing = CrewMix::Coder.workflow(2);
    standing.exit = None;
    fleet.kiwi.apply::<WorkflowTemplate>("wheelhouse-standing", standing).await;
    settle(&fleet.feta, &fleet.kiwi).await;
    let flotilla = fleet.feta.get::<Project>("flotilla").await.expect("flotilla");
    let feta_templates = own::<WorkflowTemplate>(&fleet.feta).await;
    assert!(feta_templates.iter().any(|template| template.starts_with("workflow-snapshot-")), "feta holds its convoy's snapshot");

    let ensure = ConvoyEnsureSpec::builder()
        .project_ref("wheelhouse".into())
        .role("governor".into())
        .workflow_ref("wheelhouse-standing".into())
        .placement_policy(DUMMY_FULFILMENT_KIND.into())
        .repositories(vec![remote_key(FEARNOUGHT)])
        .build();
    let stamps = BTreeMap::from([
        (MATERIALIZED_PROJECT_ANNOTATION.to_owned(), "wheelhouse".to_owned()),
        (SOURCE_REPOSITORY_ANNOTATION.to_owned(), remote_key(OPS).to_string()),
        (SOURCE_COMMIT_ANNOTATION.to_owned(), "fixture".to_owned()),
    ]);
    apply_annotated::<ConvoyEnsure>(&fleet.kiwi, "wheelhouse-governor", stamps, &ensure).await;
    fleet
        .kiwi
        .wait_convoy("the standing governor admitted at kiwi", |convoy: &ConvoyRead| {
            convoy.launch.ensured_from() == Some("wheelhouse-governor")
        })
        .await;
    settle(&fleet.feta, &fleet.kiwi).await;
    let ensure = fleet.kiwi.get::<ConvoyEnsure>("wheelhouse-governor").await.expect("the ensure");
    assert_eq!(ensure.spec.repositories, vec![forge_key(FEARNOUGHT)], "the ensure moves at its home");
    assert_eq!(members(&fleet.kiwi, "wheelhouse").await["fearnought"], forge_key(FEARNOUGHT), "so does its Project");
    let unwritten = fleet.feta.get::<Project>("flotilla").await.expect("flotilla");
    assert_eq!(unwritten.metadata.resource_version, flotilla.metadata.resource_version, "flotilla is not written at kiwi");
    assert_eq!(own::<WorkflowTemplate>(&fleet.feta).await, feta_templates, "no WorkflowTemplate feta holds is written");
}
