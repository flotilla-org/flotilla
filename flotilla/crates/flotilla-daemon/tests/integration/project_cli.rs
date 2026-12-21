//! Integration tests for ProjectAdd/ProjectApply and Project-backed convoy metadata.

use flotilla_store::kind_ports::ApplyMeta;
use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use async_trait::async_trait;
use flotilla_admission::repository_inspection::LocalCheckoutInspection;
use flotilla_admission::repository_inspection::ProjectDeclarationInspection;
use flotilla_admission::repository_inspection::RepositoryInspection;
use flotilla_admission::repository_inspection::RepositoryInspector;
use flotilla_charter::ops_entry::materialized_workflow_name;
use flotilla_charter::ops_entry::MATERIALIZED_PROJECT_ANNOTATION;
use flotilla_charter::ops_entry::SOURCE_COMMIT_ANNOTATION;
use flotilla_charter::ops_entry::SOURCE_REPOSITORY_ANNOTATION;
use flotilla_charter::ops_entry::VERIFICATION_PROJECT_ANNOTATION;
use flotilla_charter::project_declaration::BOOTSTRAP_COMMIT_ANNOTATION;
use flotilla_charter::project_declaration::BOOTSTRAP_PATH_ANNOTATION;
use flotilla_charter::project_declaration::BOOTSTRAP_REPOSITORY_ANNOTATION;
use flotilla_config::ConfigStore;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon::runtime::{DaemonRuntime, RuntimeOptions};
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_discovery_testkit::fake_discovery;
use flotilla_discovery_testkit::fake_discovery_on_host_os;
use flotilla_discovery_testkit::git_process_discovery;
use flotilla_discovery_testkit::init_git_repo_with_remote;
use flotilla_protocol::{
    commands::RepositoryIdentityChange, AgentOverride, Command, CommandAction, CommandValue, DaemonEvent, HostName, RepoSelector,
};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    CheckoutSpec, Convoy, ConvoyEnsure, InputMeta, IssueSource, ObservedCheckoutSpec, Project, ProjectRepositoryRole, ProjectSpec,
    Repository, RepositoryKey, RepositorySpec, RepositoryStatus, WorkflowTemplate, WorkflowTemplateSpec, MANAGED_BY_LABEL,
};

fn test_config(dir: PathBuf) -> Arc<ConfigStore> {
    std::fs::create_dir_all(&dir).expect("create config dir");
    std::fs::write(dir.join("daemon.toml"), "machine_id = \"test-project-cli\"\n").expect("write daemon config");
    Arc::new(ConfigStore::with_base(dir))
}

// Exercise aliased temp paths on Linux as well as macOS. TempDir owns both
// the physical directory and its alias, so ordinary cleanup removes them.
fn symlinked_fixture(tmp: &tempfile::TempDir) -> PathBuf {
    let physical = tmp.path().join("physical");
    std::fs::create_dir(&physical).expect("physical fixture directory");
    let alias = tmp.path().join("alias");
    symlink(&physical, &alias).expect("fixture directory symlink");
    alias
}

async fn start_daemon() -> (Arc<InProcessDaemon>, ResourceReads, Arc<ConfigStore>, DaemonRuntime, tempfile::TempDir) {
    start_daemon_in("flotilla").await
}

async fn start_daemon_in(namespace: &str) -> (Arc<InProcessDaemon>, ResourceReads, Arc<ConfigStore>, DaemonRuntime, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let config = test_config(tmp.path().join("config"));
    let daemon = InProcessDaemon::new(vec![], Arc::clone(&config), fake_discovery_on_host_os(false, "linux"), HostName::new("local")).await;
    let backend = daemon.resource_reads();
    let options = RuntimeOptions {
        namespace: namespace.to_string(),
        heartbeat_interval: Duration::from_secs(300),
        controller_resync_interval: Duration::from_secs(300),
        start_controllers: false,
        ..RuntimeOptions::default()
    };
    let runtime = DaemonRuntime::start_with_options(Arc::clone(&daemon), Arc::clone(&config), None, options).await.expect("runtime start");
    (daemon, backend, config, runtime, tmp)
}

#[derive(Clone)]
struct FixedInspector {
    spec: RepositorySpec,
    host_ref: String,
}

#[derive(Clone)]
struct MutableInspector {
    host_ref: String,
    spec: Arc<RwLock<RepositorySpec>>,
}

#[derive(Clone)]
struct DeclarationInspector {
    host_ref: String,
    bootstrap: RepositorySpec,
    commit: Arc<RwLock<String>>,
}

#[async_trait]
impl RepositoryInspector for DeclarationInspector {
    async fn inspect_path(&self, path: &Path, _remote: Option<&str>) -> Result<RepositoryInspection, String> {
        Ok(RepositoryInspection {
            spec: self.bootstrap.clone(),
            checkout: LocalCheckoutInspection {
                // Match GitRepositoryInspector: local checkout facts use physical paths.
                path: flotilla_paths::path_context::canonical_or_original(path),
                host_ref: self.host_ref.clone(),
                git_ref: "main".to_string(),
                is_main: true,
            },
            transport_url: None,
            replaces_prior_repository: false,
        })
    }

    async fn inspect_project_declaration(&self, path: &Path) -> Result<ProjectDeclarationInspection, String> {
        let repository = self.inspect_path(path, None).await?;
        let yaml = std::fs::read_to_string(path.join("project.yaml")).map_err(|error| error.to_string())?;
        let commit = self.commit.read().expect("commit lock should not be poisoned").clone();
        Ok(ProjectDeclarationInspection { repository, yaml, commit, directory: None })
    }

    async fn resolve_remote(&self, remote: &str) -> Result<RepositorySpec, String> {
        RepositorySpec::remote(flotilla_resources::canonicalize_repo_url(remote)?)
    }
}

/// A [`DeclarationInspector`] whose bootstrap repository holds each Project's `project.yaml` in
/// a directory of its own, named as the target's last component (#4792), as robert/ops does.
#[derive(Clone)]
struct DirectoryDeclarationInspector(DeclarationInspector);

#[async_trait]
impl RepositoryInspector for DirectoryDeclarationInspector {
    async fn inspect_path(&self, path: &Path, remote: Option<&str>) -> Result<RepositoryInspection, String> {
        self.0.inspect_path(path, remote).await
    }

    async fn inspect_project_declaration(&self, path: &Path) -> Result<ProjectDeclarationInspection, String> {
        let mut inspection = self.0.inspect_project_declaration(path).await?;
        inspection.directory = path.file_name().map(|name| name.to_string_lossy().into_owned());
        Ok(inspection)
    }

    async fn resolve_remote(&self, remote: &str) -> Result<RepositorySpec, String> {
        self.0.resolve_remote(remote).await
    }
}

#[async_trait]
impl RepositoryInspector for MutableInspector {
    async fn inspect_path(&self, path: &Path, _remote: Option<&str>) -> Result<RepositoryInspection, String> {
        Ok(RepositoryInspection {
            spec: self.spec.read().expect("repository identity lock should not be poisoned").clone(),
            checkout: LocalCheckoutInspection {
                path: path.to_path_buf(),
                host_ref: self.host_ref.clone(),
                git_ref: "main".to_string(),
                is_main: true,
            },
            transport_url: None,
            replaces_prior_repository: false,
        })
    }
}

#[async_trait]
impl RepositoryInspector for FixedInspector {
    async fn inspect_path(&self, path: &Path, _remote: Option<&str>) -> Result<RepositoryInspection, String> {
        Ok(RepositoryInspection {
            spec: self.spec.clone(),
            checkout: LocalCheckoutInspection {
                path: path.to_path_buf(),
                host_ref: self.host_ref.clone(),
                git_ref: "main".to_string(),
                is_main: true,
            },
            transport_url: None,
            replaces_prior_repository: false,
        })
    }
}

#[derive(Clone)]
struct FailingInspector;

#[async_trait]
impl RepositoryInspector for FailingInspector {
    async fn inspect_path(&self, path: &Path, _remote: Option<&str>) -> Result<RepositoryInspection, String> {
        Err(format!("cannot inspect {}", path.display()))
    }
}

#[derive(Clone)]
struct WorktreeInspector {
    spec: RepositorySpec,
    checkouts: Arc<RwLock<Vec<LocalCheckoutInspection>>>,
}

#[async_trait]
impl RepositoryInspector for WorktreeInspector {
    async fn inspect_path(&self, _path: &Path, _remote: Option<&str>) -> Result<RepositoryInspection, String> {
        Ok(RepositoryInspection {
            spec: self.spec.clone(),
            checkout: self.checkouts.read().expect("checkout inspection lock should not be poisoned")[0].clone(),
            transport_url: None,
            replaces_prior_repository: false,
        })
    }

    async fn inspect_checkouts(&self, _inspection: &RepositoryInspection) -> Result<Vec<LocalCheckoutInspection>, String> {
        Ok(self.checkouts.read().expect("checkout inspection lock should not be poisoned").clone())
    }
}

async fn track_repository(daemon: &Arc<InProcessDaemon>, tmp: &tempfile::TempDir, directory_name: &str, remote: &str) -> RepositoryKey {
    let repository_spec = RepositorySpec::remote(remote).expect("repository spec");
    let repository_key = repository_spec.key();
    daemon.set_repository_inspector(Arc::new(FixedInspector { spec: repository_spec, host_ref: "host-01".to_string() })).await;
    let checkout_path = tmp.path().join(directory_name);
    std::fs::create_dir(&checkout_path).expect("checkout dir");
    daemon.add_repo(&checkout_path).await.expect("track repo");
    repository_key
}

#[tokio::test(start_paused = true)]
async fn replicated_remote_declaration_resolution_preserves_existing_mirror_project_residue() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let config = test_config(tmp.path().join("config"));
    let canonical = "https://github.com/flotilla-org/flotilla";
    let mirror = "https://forgejo.lab/lab/flotilla";
    let declared =
        RepositorySpec::remote(mirror).expect("mirror repository").with_remotes([canonical, mirror]).expect("remote declaration");
    let canonical_key = declared.key();
    let mirror_spec = RepositorySpec::remote(mirror).expect("provisional mirror repository");
    let mirror_key = mirror_spec.key();

    let daemon = InProcessDaemon::new(vec![], Arc::clone(&config), fake_discovery(false), HostName::new("feta")).await;
    crate::engine(&daemon);
    let feta = daemon.resource_reads();
    // kiwi authors the declaration at its home; it reaches feta as kiwi's log does.
    let kiwi = flotilla_provisioning_testkit::other_home::OtherHome::open("kiwi-root");
    kiwi.repository(&canonical_key.to_string(), &declared).await;
    kiwi.replicate_to(&daemon.decided_store());

    feta.keyed::<Repository>()
        .create("flotilla", &InputMeta::builder().name(mirror_key.to_string()).build(), mirror_spec.clone())
        .await
        .expect("seed provisional mirror repository");
    feta.keyed::<Project>()
        .create(
            "flotilla",
            &InputMeta::builder()
                .name("flotilla-lab".to_string())
                .labels(BTreeMap::from([(MANAGED_BY_LABEL.to_string(), "whole-repository-project".to_string())]))
                .build(),
            ProjectSpec::builder()
                .display_name("flotilla".to_string())
                .default_workflow_ref("single-agent".to_string())
                .repositories(vec![flotilla_resources::ProjectRepositorySpec::builder().repo(mirror_key).build()])
                .build(),
        )
        .await
        .expect("seed retired mirror Project residue");

    daemon.set_repository_inspector(Arc::new(FixedInspector { spec: mirror_spec, host_ref: "feta".to_string() })).await;
    let checkout_path = tmp.path().join("mirror-checkout");
    std::fs::create_dir(&checkout_path).expect("mirror checkout dir");
    daemon.add_repo(&checkout_path).await.expect("track mirror checkout on feta");

    let repositories = feta.listed::<Repository>().local("flotilla").await.expect("list feta repositories");
    assert_eq!(repositories.len(), 2);
    let projects = feta.listed::<Project>().definitions("flotilla").await.expect("list feta Projects");
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].metadata.name, "flotilla-lab");
    assert_ne!(projects[0].spec.repositories[0].repo, canonical_key);
}

#[tokio::test(start_paused = true)]
async fn independently_observed_same_repository_remains_resolvable_after_replication() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let config = test_config(tmp.path().join("config"));
    let repository_spec = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("repository spec");
    let repository_key = repository_spec.key();
    let meta = InputMeta::builder().name(repository_key.to_string()).build();

    let daemon = InProcessDaemon::new(vec![], Arc::clone(&config), fake_discovery(false), HostName::new("feta")).await;
    crate::engine(&daemon);
    let feta = daemon.resource_reads();
    // kiwi observes the same repository at its home; it reaches feta as kiwi's log does.
    let kiwi = flotilla_provisioning_testkit::other_home::OtherHome::open("kiwi-root");
    kiwi.repository(&repository_key.to_string(), &repository_spec).await;
    kiwi.replicate_to(&daemon.decided_store());
    feta.keyed::<Repository>().create("flotilla", &meta, repository_spec.clone()).await.expect("observe repository on feta");

    daemon.set_repository_inspector(Arc::new(FixedInspector { spec: repository_spec, host_ref: "feta".to_string() })).await;
    let checkout_path = tmp.path().join("canonical-checkout");
    std::fs::create_dir(&checkout_path).expect("canonical checkout dir");
    daemon.add_repo(&checkout_path).await.expect("refresh independently observed repository on feta");

    let repositories = feta.listed::<Repository>().local("flotilla").await.expect("list feta repositories");
    assert_eq!(repositories.len(), 1);
    assert_eq!(repositories[0].metadata.name, repository_key.to_string());
}

async fn await_command_result(rx: &mut tokio::sync::broadcast::Receiver<DaemonEvent>, command_id: u64) -> CommandValue {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, rx.recv()).await.expect("timed out").expect("recv");
        if let DaemonEvent::CommandFinished { command_id: id, result, .. } = event {
            if id == command_id {
                return result;
            }
        }
    }
}

async fn execute_project_add(
    daemon: &Arc<InProcessDaemon>,
    rx: &mut tokio::sync::broadcast::Receiver<DaemonEvent>,
    target: String,
    name: Option<&str>,
    display_name: Option<&str>,
) -> CommandValue {
    let id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ProjectAdd {
                    target,
                    name: name.map(str::to_string),
                    display_name: display_name.map(str::to_string),
                    remote: None,
                })
                .build(),
        )
        .await
        .expect("execute");
    await_command_result(rx, id).await
}

async fn execute_project_command(
    daemon: &Arc<InProcessDaemon>,
    rx: &mut tokio::sync::broadcast::Receiver<DaemonEvent>,
    action: CommandAction,
) -> CommandValue {
    let id = daemon.execute(Command::builder().action(action).build()).await.expect("execute");
    await_command_result(rx, id).await
}

/// Registering refuses a `project.yaml` field this build does not declare, naming it; a refresh
/// rereads the registered declaration, perhaps for a later build, and registers it without it.
#[tokio::test(start_paused = true)]
async fn register_refuses_an_undeclared_project_yaml_field_and_refresh_reads_past_it() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let bootstrap = RepositorySpec::remote("https://github.com/example/bootstrap").expect("bootstrap spec");
    daemon
        .set_repository_inspector(Arc::new(DeclarationInspector {
            host_ref: daemon.local_host_id().expect("local host").to_string(),
            bootstrap,
            commit: Arc::new(RwLock::new("0123456789abcdef".to_string())),
        }))
        .await;
    let mut rx = daemon.subscribe();
    let declaration =
        "name: flotilla\nmembers:\n  - alias: flotilla\n    url: https://github.com/flotilla-org/flotilla\n    roles: [code]\n";
    let register = CommandAction::ProjectRegister { target: tmp.path().to_string_lossy().into_owned() };

    std::fs::write(tmp.path().join("project.yaml"), format!("default_workfow: govern\n{declaration}")).expect("write declaration");
    let refused = execute_project_command(&daemon, &mut rx, register.clone()).await;
    assert!(matches!(&refused, CommandValue::Error { message } if message.contains("unknown field `default_workfow`")), "{refused:?}");
    assert!(backend.keyed::<Project>().get("flotilla", "flotilla").await.is_err(), "nothing is registered");

    std::fs::write(tmp.path().join("project.yaml"), declaration).expect("write declaration");
    assert!(matches!(execute_project_command(&daemon, &mut rx, register).await, CommandValue::ProjectRegistered { .. }));
    std::fs::write(tmp.path().join("project.yaml"), format!("budget: 3\n{declaration}")).expect("a later build's field");
    let refreshed = execute_project_command(&daemon, &mut rx, CommandAction::ProjectRefresh { name: "flotilla".into() }).await;
    assert!(matches!(refreshed, CommandValue::ProjectRefreshed { .. }), "{refreshed:?}");
}

#[tokio::test(start_paused = true)]
async fn project_declarations_register_single_and_multi_member_projects_with_provenance() {
    let (daemon, backend, config, _runtime, tmp) = start_daemon().await;
    let bootstrap = RepositorySpec::remote("https://github.com/example/bootstrap").expect("bootstrap spec");
    let commit = Arc::new(RwLock::new("0123456789abcdef".to_string()));
    daemon
        .set_repository_inspector(Arc::new(DeclarationInspector {
            host_ref: daemon.local_host_id().expect("local host").to_string(),
            bootstrap: bootstrap.clone(),
            commit,
        }))
        .await;
    let mut rx = daemon.subscribe();

    std::fs::write(
        tmp.path().join("project.yaml"),
        "name: flotilla\nmembers:\n  - alias: flotilla\n    url: https://github.com/flotilla-org/flotilla\n    roles: [code, ops, knowledge]\n",
    )
    .expect("write declaration");
    assert_eq!(
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRegister { target: tmp.path().to_string_lossy().into_owned() },)
            .await,
        CommandValue::ProjectRegistered { name: "flotilla".to_string(), members: 1, moved_from: None }
    );
    let flotilla = backend.keyed::<Project>().get("flotilla", "flotilla").await.expect("flotilla project");
    // Issue #2484: only portable provenance may be replicated.
    assert!(!flotilla.metadata.annotations.contains_key(BOOTSTRAP_PATH_ANNOTATION));
    // The host-local observation root survives restart even when the bootstrap
    // repository is not itself a Project member. Roots are stored canonical
    // (macOS temp dirs resolve /var to /private/var).
    let canonical_tmp = tmp.path().canonicalize().expect("canonical tmp");
    assert!(config.load_observation_roots().expect("local roots").iter().any(|root| root.as_ref() == canonical_tmp));
    // #2719: an omitted default inherits; admission supplies the builtin fallback.
    assert!(flotilla.spec.default_workflow_ref.is_empty());
    assert_eq!(flotilla.spec.repositories[0].alias.as_deref(), Some("flotilla"));
    assert_eq!(
        flotilla.spec.repositories[0].roles,
        [ProjectRepositoryRole::Code, ProjectRepositoryRole::Ops, ProjectRepositoryRole::Knowledge,].into_iter().collect()
    );
    assert_eq!(flotilla.metadata.annotations.get(BOOTSTRAP_REPOSITORY_ANNOTATION), Some(&bootstrap.key().to_string()));
    assert_eq!(flotilla.metadata.annotations.get(BOOTSTRAP_COMMIT_ANNOTATION).map(String::as_str), Some("0123456789abcdef"));

    // One declaration backs one Project (#4792): the file declares another only once the first is gone.
    backend.keyed::<Project>().delete("flotilla", "flotilla").await.expect("delete the first project");
    std::fs::write(
        tmp.path().join("project.yaml"),
        "name: split\ndefault_workflow: single-agent\nmembers:\n  - alias: app\n    url: https://github.com/example/app\n    roles: [code]\n  - alias: operations\n    url: https://github.com/example/ops\n    roles: [ops]\n",
    )
    .expect("write declaration");
    assert_eq!(
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRegister { target: tmp.path().to_string_lossy().into_owned() },)
            .await,
        CommandValue::ProjectRegistered { name: "split".to_string(), members: 2, moved_from: None }
    );
    let split = backend.keyed::<Project>().get("flotilla", "split").await.expect("split project");
    assert_eq!(split.spec.default_workflow_ref, "single-agent");
    assert_eq!(
        split.spec.repositories.iter().map(|member| member.alias.as_deref()).collect::<Vec<_>>(),
        vec![Some("app"), Some("operations")]
    );
    for member in &split.spec.repositories {
        // A Repository keeps no bootstrap stamps on the engine: nothing reads them from it.
        let repository = backend.keyed::<Repository>().get("flotilla", &member.repo.to_string()).await.expect("member repository");
        assert!(!repository.metadata.annotations.contains_key(BOOTSTRAP_PATH_ANNOTATION));
    }
}

// An upgraded Project may have portable bootstrap identity (its declaring
// repository at a commit) but no observed bootstrap on this host. Never adopt a
// replicated legacy path; explain how to establish the host-local observation explicitly.
#[tokio::test(start_paused = true)]
async fn legacy_project_without_local_bootstrap_requires_reregistration() {
    let (daemon, backend, _config, _runtime, _tmp) = start_daemon().await;
    daemon.set_repository_inspector(Arc::new(FailingInspector)).await;
    let key = RepositorySpec::remote("https://github.com/example/bootstrap").expect("repository").key();
    backend
        .keyed::<Project>()
        .apply(
            "flotilla",
            ApplyMeta::of(
                &InputMeta::builder()
                    .name("legacy".to_string())
                    .annotations(BTreeMap::from([
                        (BOOTSTRAP_REPOSITORY_ANNOTATION.to_string(), key.to_string()),
                        (BOOTSTRAP_COMMIT_ANNOTATION.to_string(), "legacy-commit".to_string()),
                        (BOOTSTRAP_PATH_ANNOTATION.to_string(), "/another-host/bootstrap".to_string()),
                    ]))
                    .build(),
            ),
            ProjectSpec::builder().display_name("Legacy".to_string()).default_workflow_ref("single-agent".to_string()).build(),
        )
        .await
        .expect("legacy Project");
    let mut rx = daemon.subscribe();
    let result = execute_project_command(&daemon, &mut rx, CommandAction::ProjectRefresh { name: "legacy".to_string() }).await;
    assert!(matches!(result, CommandValue::Error { message }
        if message.contains("no local bootstrap checkout") && message.contains("flotilla project register /path/to/bootstrap")));
}

// Issue #2484: a selected ops checkout keeps its catalog identity even when
// detached HEAD and distinct remotes make fresh identity inspection ambiguous.
#[tokio::test(start_paused = true)]
async fn selected_detached_ops_checkout_loads_without_rederiving_identity() {
    let tmp = tempfile::tempdir().expect("fixture directory");
    let bootstrap = tmp.path().join("bootstrap");
    let ops = tmp.path().join("ops");
    init_git_repo_with_remote(&bootstrap, "https://github.com/example/bootstrap");
    init_git_repo_with_remote(&ops, "https://github.com/example/ops");
    let git = |path: &Path, args: &[&str]| {
        let result = std::process::Command::new("git").arg("-C").arg(path).args(args).output().expect("git fixture command");
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    };
    std::fs::write(bootstrap.join("project.yaml"),
        "name: detached-ops\nmembers:\n  - alias: app\n    url: https://github.com/example/bootstrap\n    roles: [code]\n  - alias: ops\n    url: https://github.com/example/ops\n    roles: [ops]\n").expect("declaration");
    git(&bootstrap, &["add", "project.yaml"]);
    git(&bootstrap, &["commit", "-m", "declare project"]);
    std::fs::write(ops.join("verify.md"), "---\nkind: verification_command\nname: test\n---\ncommand: cargo test --workspace\n")
        .expect("ops entry");
    git(&ops, &["add", "verify.md"]);
    git(&ops, &["commit", "-m", "declare verification"]);
    let daemon = Arc::new(
        InProcessDaemon::new(
            vec![ops.clone()],
            test_config(tmp.path().join("config")),
            git_process_discovery(false),
            HostName::new("local"),
        )
        .await,
    );
    // The engine's readings, which a running daemon always has: they hold no clone here.
    crate::engine(&daemon);
    git(&ops, &["remote", "add", "lab", "https://forgejo.example.org/example/ops"]);
    git(&ops, &["checkout", "--detach"]);
    let mut rx = daemon.subscribe();
    let result =
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRegister { target: bootstrap.to_string_lossy().into_owned() })
            .await;
    let backend = daemon.resource_reads();
    assert_eq!(result, CommandValue::ProjectRegistered { name: "detached-ops".into(), members: 2, moved_from: None });
    let key = RepositorySpec::remote("https://github.com/example/bootstrap").expect("repository").key();
    let repository = backend.keyed::<Repository>().get("flotilla", &key.to_string()).await.expect("code repository");
    assert_eq!(repository.spec.verification_commands().get("test").map(String::as_str), Some("cargo test --workspace"));
}

#[tokio::test(start_paused = true)]
async fn declaration_adoption_survives_whole_repository_project_reconciliation() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let checkout = tmp.path().join("flotilla");
    std::fs::create_dir(&checkout).expect("checkout dir");
    std::fs::write(
        checkout.join("project.yaml"),
        "name: flotilla\nmembers:\n  - alias: flotilla\n    url: https://github.com/flotilla-org/flotilla\n    roles: [code, ops, knowledge]\n",
    )
    .expect("write declaration");
    let commit = Arc::new(RwLock::new("declaration-commit".to_string()));
    daemon
        .set_repository_inspector(Arc::new(DeclarationInspector {
            host_ref: daemon.local_host_id().expect("local host").to_string(),
            bootstrap: RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("bootstrap spec"),
            commit,
        }))
        .await;
    daemon.add_repo(&checkout).await.expect("track bootstrap member");
    let mut rx = daemon.subscribe();
    assert_eq!(
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRegister { target: checkout.to_string_lossy().into_owned() },)
            .await,
        CommandValue::ProjectRegistered { name: "flotilla".to_string(), members: 1, moved_from: None }
    );
    let projects = backend.listed::<Project>();
    let registered = projects.get("flotilla", "flotilla").await.expect("registered project");
    let registered_repo = &registered.spec.repositories[0].repo;

    for result in [
        execute_project_add(&daemon, &mut rx, checkout.to_string_lossy().into_owned(), Some("flotilla"), None).await,
        execute_project_command(
            &daemon,
            &mut rx,
            CommandAction::ProjectApply {
                name: "flotilla".to_string(),
                spec_yaml: format!(
                    "display_name: overwritten\ndefault_workflow_ref: single-agent\nrepositories:\n  - repo: {registered_repo}\n"
                ),
            },
        )
        .await,
    ] {
        assert!(
            matches!(&result, CommandValue::Error { message } if message.contains("managed by a declaration") && message.contains("project refresh")),
            "unexpected command result: {result:?}"
        );
    }

    let reconciled = projects.get("flotilla", "flotilla").await.expect("reconciled project");
    assert_eq!(reconciled.metadata.resource_version, registered.metadata.resource_version);
    assert_eq!(reconciled.spec.repositories[0].alias.as_deref(), Some("flotilla"));
    assert_eq!(reconciled.spec.repositories[0].roles.len(), 3);
}

/// Writes Project `name` as manifest root `ops`'s reconciler applies it once it has taken the
/// project over: the manifest is its one origin, so it holds no bootstrap repository.
async fn manifest_project(daemon: &InProcessDaemon, backend: &ResourceReads, name: &str, charter: bool) -> ProjectSpec {
    use flotilla_resources::definitions::{stamp, DefinitionOrigin};
    use flotilla_resources::manifest_roots::RootDeclaration;
    let root = RootDeclaration { host: "local".into(), path: "/ops".into(), source: "ops".into(), binding: None, ops: false };
    daemon.manifest_roots().declare("flotilla", "ops", root).await.expect("the manifest root");
    let (labels, annotations) = stamp(&DefinitionOrigin::Manifest {
        root: "ops".into(),
        source: Some("ops".into()),
        path: Some(format!("projects/{name}.json")),
        revision: "first".into(),
        charter: None,
        materialized_project: None,
    });
    let charter = charter.then(|| flotilla_resources::CharterPointer::Inline { documents: Vec::new(), files: BTreeMap::new() });
    let spec = ProjectSpec::builder()
        .display_name(name.to_string())
        .default_workflow_ref("single-agent".to_string())
        .maybe_charter(charter)
        .build();
    backend
        .keyed::<Project>()
        .create("flotilla", &InputMeta::builder().name(name.to_string()).labels(labels).annotations(annotations).build(), spec)
        .await
        .expect("the manifest's Project")
        .spec
}

// A project a manifest declares is the manifest's: project apply refuses it as declared, though it
// holds no bootstrap repository, and leaves it as the manifest wrote it.
#[tokio::test(start_paused = true)]
async fn project_apply_refuses_a_project_a_manifest_declares() {
    let (daemon, backend, _config, _runtime, _tmp) = start_daemon().await;
    let declared = manifest_project(&daemon, &backend, "app", false).await;
    let mut rx = daemon.subscribe();
    let result = execute_project_command(
        &daemon,
        &mut rx,
        CommandAction::ProjectApply {
            name: "app".to_string(),
            spec_yaml: format!(
                "display_name: overwritten\ndefault_workflow_ref: single-agent\nrepositories:\n  - repo: {}\n",
                RepositorySpec::remote("https://github.com/example/app").expect("repository").key()
            ),
        },
    )
    .await;
    assert!(
        matches!(&result, CommandValue::Error { message } if message.contains("managed by a declaration")),
        "unexpected command result: {result:?}"
    );
    assert_eq!(backend.keyed::<Project>().get("flotilla", "app").await.expect("project").spec, declared);
}

// Refreshing a project a manifest took over reports it as its charter's, as before the takeover,
// rather than asking for a declaration it no longer names.
#[tokio::test(start_paused = true)]
async fn project_refresh_reports_a_project_a_manifest_declares_as_its_charters() {
    let (daemon, backend, _config, _runtime, _tmp) = start_daemon().await;
    daemon.set_repository_inspector(Arc::new(FailingInspector)).await;
    manifest_project(&daemon, &backend, "app", true).await;
    let mut rx = daemon.subscribe();
    let result = execute_project_command(&daemon, &mut rx, CommandAction::ProjectRefresh { name: "app".to_string() }).await;
    assert_eq!(
        result,
        CommandValue::ProjectRefreshed {
            name: "app".to_string(),
            members: 0,
            converged: false,
            changes: Vec::new(),
            operational_entries: vec!["project managed by registered charter".to_string()],
        }
    );
}

#[tokio::test(start_paused = true)]
async fn project_refresh_accepts_every_declared_lab_forge_url_for_an_observed_checkout() {
    use flotilla_resources::{Forge, ForgeKind, ForgeSpec};

    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let forge = ForgeSpec::builder()
        .forge_id("flotilla-lab".to_string())
        .kind(ForgeKind::Forgejo)
        .hosts(BTreeSet::from([
            "forgejo.lab.flotilla.work".to_string(),
            "manchego.lab.flotilla.work".to_string(),
            "forgejo-manchego".to_string(),
        ]))
        .https_url("https://forgejo.lab.flotilla.work".to_string())
        .git_ssh_host("manchego.lab.flotilla.work".to_string())
        .build();
    backend
        .keyed::<Forge>()
        .create("flotilla", &InputMeta::builder().name("flotilla-lab".to_string()).build(), forge)
        .await
        .expect("declare lab forge");
    // Registration through a filesystem alias must retain one bootstrap checkout.
    // This also exercises macOS-style aliased TMPDIR on Linux.
    let checkout = symlinked_fixture(&tmp).join("ghostty-ops");
    std::fs::create_dir(&checkout).expect("checkout dir");
    let observed = RepositorySpec::remote("https://manchego.lab.flotilla.work/robert/ghostty-ops.git").expect("observed repository");
    daemon
        .set_repository_inspector(Arc::new(DeclarationInspector {
            host_ref: daemon.local_host_id().expect("local host").to_string(),
            bootstrap: observed,
            commit: Arc::new(RwLock::new("declaration-commit".to_string())),
        }))
        .await;
    daemon.add_repo(&checkout).await.expect("track observed checkout");
    let observed_key = daemon.repository_key_for_path(&checkout).await.expect("tracked Repository key");
    let mut rx = daemon.subscribe();
    for (index, url) in [
        "https://forgejo.lab.flotilla.work/robert/ghostty-ops",
        "https://manchego.lab.flotilla.work/robert/ghostty-ops.git",
        "forgejo-manchego:robert/ghostty-ops.git",
        "git@forgejo.lab.flotilla.work:robert/ghostty-ops",
    ]
    .into_iter()
    .enumerate()
    {
        std::fs::write(
            checkout.join("project.yaml"),
            format!("name: ghostty\nmembers:\n  - alias: ops\n    url: {url}\n    roles: [code, ops]\n"),
        )
        .expect("write declaration");
        let result = if index == 0 {
            execute_project_command(&daemon, &mut rx, CommandAction::ProjectRegister { target: checkout.to_string_lossy().into_owned() })
                .await
        } else {
            execute_project_command(&daemon, &mut rx, CommandAction::ProjectRefresh { name: "ghostty".to_string() }).await
        };
        assert!(matches!(result, CommandValue::ProjectRegistered { .. } | CommandValue::ProjectRefreshed { .. }), "{result:?}");
        // Each spelling describes the same physical main checkout, so refresh
        // must never see two bootstrap candidates for the aliased directory.
        let checkouts = daemon.discovered_checkouts().all();
        assert_eq!(checkouts.len(), 1);
        let observed = &checkouts[0].spec;
        assert_eq!(Path::new(&observed.path), checkout.canonicalize().expect("physical checkout"));
        assert!(observed.is_main);
        let project = backend.keyed::<Project>().get("flotilla", "ghostty").await.expect("project");
        assert_eq!(project.spec.repositories.len(), 1);
        assert_eq!(project.spec.repositories[0].repo, observed_key);
        assert!(project.status.as_ref().and_then(|status| status.operational_entries.as_ref()).is_none_or(|condition| condition.ready));
    }
}

#[tokio::test(start_paused = true)]
async fn project_refresh_rebinds_alias_when_a_superseding_declaration_changes_its_url() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let commit = Arc::new(RwLock::new("commit-one".to_string()));
    daemon
        .set_repository_inspector(Arc::new(DeclarationInspector {
            host_ref: daemon.local_host_id().expect("local host").to_string(),
            bootstrap: RepositorySpec::remote("https://github.com/example/bootstrap").expect("bootstrap spec"),
            commit: Arc::clone(&commit),
        }))
        .await;
    let declaration_path = tmp.path().join("project.yaml");
    std::fs::write(
        &declaration_path,
        "name: demo\nmembers:\n  - alias: app\n    url: https://github.com/example/app-old\n    roles: [code]\n  - alias: ops\n    url: https://github.com/example/ops\n    roles: [ops]\n",
    )
    .expect("write declaration");
    let mut rx = daemon.subscribe();
    execute_project_command(&daemon, &mut rx, CommandAction::ProjectRegister { target: tmp.path().to_string_lossy().into_owned() }).await;
    let projects = backend.listed::<Project>();
    let original = projects.get("flotilla", "demo").await.expect("project");
    let old_app_key =
        original.spec.repositories.iter().find(|member| member.alias.as_deref() == Some("app")).expect("app member").repo.clone();
    let mut drifted = original.spec.clone();
    drifted.display_name = "hand edited".to_string();
    // Issue #2484: legacy metadata may name another host's bootstrap checkout;
    // refresh must use this host's observations and retire that annotation.
    let mut old_meta = InputMeta::from(&original.metadata);
    old_meta.annotations.insert(BOOTSTRAP_PATH_ANNOTATION.to_string(), "/another-host/bootstrap".to_string());
    projects.apply("flotilla", ApplyMeta::of(&old_meta), drifted.clone()).await.expect("introduce drift");

    *commit.write().expect("commit lock should not be poisoned") = "commit-two".to_string();
    std::fs::write(
        &declaration_path,
        "name: demo\ndefault_workflow: single-agent\nmembers:\n  - alias: app\n    url: https://github.com/example/app-renamed\n    roles: [code, knowledge]\n  - alias: ops\n    url: https://github.com/example/ops\n    roles: [ops]\n",
    )
    .expect("update declaration");
    assert_eq!(
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRefresh { name: "demo".to_string() }).await,
        CommandValue::ProjectRefreshed {
            name: "demo".to_string(),
            members: 2,
            converged: true,
            changes: vec!["Project/demo".to_string()],
            operational_entries: vec!["operational entries refused: an ops member has no local checkout on this host".to_string()],
        }
    );
    let refreshed = projects.get("flotilla", "demo").await.expect("refreshed project");
    assert!(!refreshed.metadata.annotations.contains_key(BOOTSTRAP_PATH_ANNOTATION));
    assert_eq!(refreshed.spec.display_name, "demo");
    assert_eq!(refreshed.spec.default_workflow_ref, "single-agent");
    let app = refreshed.spec.repositories.iter().find(|member| member.alias.as_deref() == Some("app")).expect("app member");
    let renamed = RepositorySpec::remote("https://github.com/example/app-renamed").expect("renamed repository");
    assert_eq!(app.repo, renamed.key(), "the current declaration is authoritative for its alias binding");
    assert_ne!(app.repo, old_app_key, "the superseded draft binding must not survive re-registration");
    assert!(app.roles.contains(&ProjectRepositoryRole::Knowledge));
    let app_repository = backend.keyed::<Repository>().get("flotilla", &app.repo.to_string()).await.expect("renamed app repository");
    assert_eq!(app_repository.spec.live_remote(), Some("https://github.com/example/app-renamed"));
    assert_eq!(app_repository.spec.forge().expect("live forge").repository, "example/app-renamed");
    assert_eq!(refreshed.metadata.annotations.get(BOOTSTRAP_COMMIT_ANNOTATION).map(String::as_str), Some("commit-two"));
    assert_eq!(
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRefresh { name: "demo".to_string() }).await,
        CommandValue::ProjectRefreshed {
            name: "demo".to_string(),
            members: 2,
            converged: false,
            changes: Vec::new(),
            operational_entries: vec!["operational entries refused: an ops member has no local checkout on this host".to_string()],
        }
    );
}

// The charter authoring lock is shared by every daemon in the process, so a test of its own namespace
// never waits on another test's runtime, whose real work the paused clock cannot see.
const NAMESPACE: &str = "ops-entries";

#[tokio::test(start_paused = true)]
async fn ops_entries_materialize_by_frontmatter_scope_with_provenance_and_converge_drift() {
    tokio::time::timeout(Duration::from_secs(30), ops_entries_materialization_scenario())
        .await
        .expect("ops-entry materialization and ensure reconciliation must complete within thirty seconds");
}

async fn ops_entries_materialization_scenario() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon_in(NAMESPACE).await;
    let ops_spec = RepositorySpec::remote("https://github.com/example/project-ops").expect("ops spec");
    let commit = Arc::new(RwLock::new("ops-commit".to_string()));
    daemon
        .set_repository_inspector(Arc::new(DeclarationInspector {
            host_ref: daemon.local_host_id().expect("local host").to_string(),
            bootstrap: ops_spec.clone(),
            commit,
        }))
        .await;
    std::fs::write(
        tmp.path().join("project.yaml"),
        "name: demo\nmembers:\n  - alias: app\n    url: https://github.com/example/app\n    roles: [code]\n  - alias: docs\n    url: https://github.com/example/docs\n    roles: [code]\n  - alias: operations\n    url: https://github.com/example/project-ops\n    roles: [ops]\n",
    )
    .expect("write declaration");
    let misleading_directory = tmp.path().join("verification-commands");
    std::fs::create_dir(&misleading_directory).expect("create misleading directory");
    std::fs::write(
        misleading_directory.join("this-is-a-workflow.md"),
        "---\nkind: workflow_template\nname: scoped\nrepos: [app]\n---\nroles:\n  - role: verify\n    command: cargo test\n",
    )
    .expect("write scoped workflow");
    std::fs::write(
        tmp.path().join("all-code.entry"),
        // A crew owes a promise to be admitted on the engine, so the tool crew keeps a decision ledger.
        "---\nkind: workflow_template\nname: all-code\n---\nvessels:\n  - name: work\n    crew:\n      - role: verify\n        command: cargo check\n        promises:\n          - kind: decision-ledger\n            owner: verify\n",
    )
    .expect("write default-scoped workflow");
    std::fs::write(
        tmp.path().join("test-command.entry"),
        "---\nkind: verification_command\nname: test\nrepos: [app]\n---\ncommand: cargo test --workspace\n",
    )
    .expect("write verification command");
    let ensure_path = tmp.path().join("quartermaster: named.entry");
    std::fs::write(
        &ensure_path,
        "---\nkind: ensure\nrole: quartermaster\nrepos: [operations]\n---\nworkflow: all-code\npresents-as: fleet\n",
    )
    .expect("write standing convoy ensure");

    let mut rx = daemon.subscribe();
    assert_eq!(
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRegister { target: tmp.path().to_string_lossy().into_owned() })
            .await,
        CommandValue::ProjectRegistered { name: "demo".to_string(), members: 3, moved_from: None }
    );
    let project = backend.keyed::<Project>().get(NAMESPACE, "demo").await.expect("project");
    let app = project.spec.repositories.iter().find(|member| member.alias.as_deref() == Some("app")).expect("app");
    let docs = project.spec.repositories.iter().find(|member| member.alias.as_deref() == Some("docs")).expect("docs");
    let operations = project.spec.repositories.iter().find(|member| member.alias.as_deref() == Some("operations")).expect("operations");
    let workflows = backend.listed::<WorkflowTemplate>();
    let scoped_name = materialized_workflow_name("demo", "scoped");
    let all_code_name = materialized_workflow_name("demo", "all-code");
    let scoped = workflows.get(NAMESPACE, &scoped_name).await.expect("scoped workflow");
    assert_eq!(scoped.spec.repository_refs.as_deref(), Some(std::slice::from_ref(&app.repo)));
    assert!(scoped.spec.vessels.is_empty());
    assert_eq!(scoped.metadata.annotations.get(SOURCE_REPOSITORY_ANNOTATION), Some(&ops_spec.key().to_string()));
    // Its change names the ops repository at its commit; the entry's path is not kept (#4024).
    assert_eq!(scoped.metadata.annotations.get(SOURCE_COMMIT_ANNOTATION).map(String::as_str), Some("ops-commit"));
    let all_code = workflows.get(NAMESPACE, &all_code_name).await.expect("default-scoped workflow");
    assert_eq!(all_code.spec.vessels[0].repository_refs.as_deref(), Some([app.repo.clone(), docs.repo.clone()].as_slice()));
    let app_repository = backend.keyed::<Repository>().get(NAMESPACE, &app.repo.to_string()).await.expect("app repository");
    let docs_repository = backend.keyed::<Repository>().get(NAMESPACE, &docs.repo.to_string()).await.expect("docs repository");
    assert_eq!(app_repository.spec.verification_commands().get("test").map(String::as_str), Some("cargo test --workspace"));
    assert!(docs_repository.spec.verification_commands().is_empty());
    let ensures = backend.listed::<ConvoyEnsure>();
    let ensure =
        ensures.definitions(NAMESPACE).await.expect("list ensures").into_iter().next().expect("materialized standing convoy ensure");
    let ensure_name = ensure.metadata.name.clone();
    assert_eq!(ensure.spec.project_ref, "demo");
    assert_eq!(ensure.spec.role, "quartermaster");
    assert_eq!(ensure.spec.workflow_ref, "all-code");
    assert_eq!(ensure.spec.repositories, vec![operations.repo.clone()]);
    assert!(ensure.spec.agent_overrides.is_empty());
    assert_eq!(ensure.metadata.annotations.get(SOURCE_COMMIT_ANNOTATION).map(String::as_str), Some("ops-commit"));
    assert_eq!(ensure.spec.presents_as.as_deref(), Some("fleet"));

    let repositories = backend.listed::<flotilla_resources::Repository>();
    for source in repositories.local(NAMESPACE).await.expect("list repositories") {
        repositories
            .set_status(
                NAMESPACE,
                &source.metadata.name,
                &source.metadata.resource_version,
                &flotilla_resources::RepositoryStatus { default_branch: Some("main".to_string()), ..Default::default() },
            )
            .await
            .expect("resolve repository default branch");
    }
    // Message delivery reads the fleet roles from the FleetDesignation record.
    backend
        .keyed::<flotilla_resources::FleetDesignation>()
        .create(
            NAMESPACE,
            &InputMeta::builder().name(flotilla_resources::FLEET_DESIGNATION_NAME.to_string()).build(),
            flotilla_resources::FleetDesignationSpec {
                fleet: Some("lab".into()),
                project: "demo".into(),
                image_cache: None,
                homes: Vec::new(),
                people: Vec::new(),
            },
        )
        .await
        .expect("designate the fleet");
    daemon.reconcile_convoy_ensures_once(NAMESPACE).await.expect("start ensured standing convoy");
    let ensured_convoy_ref = flotilla_projections::ports::StandingRoles::reading(&*daemon, NAMESPACE, "demo", "quartermaster")
        .await
        .expect("the standing role reads")
        .convoy_ref
        .expect("ensured convoy ref");
    let convoys = backend.listed::<flotilla_resources::Convoy>();
    convoys.get(NAMESPACE, &ensured_convoy_ref).await.expect("ensured standing convoy record");

    workflows
        .update(
            NAMESPACE,
            &InputMeta::from(&scoped.metadata),
            &scoped.metadata.resource_version,
            WorkflowTemplateSpec::builder().vessels(Vec::new()).build(),
        )
        .await
        .expect("drift workflow");
    std::fs::write(
        &ensure_path,
        "---\nkind: ensure\nrole: quartermaster\nrepos: [operations]\n---\nworkflow: all-code\npresents-as: fleet\nagents: [quartermaster=claude-code:claude-fable-5-1]\n",
    )
    .expect("declare agent override");
    assert_eq!(
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRefresh { name: "demo".to_string() }).await,
        CommandValue::ProjectRefreshed {
            name: "demo".to_string(),
            members: 3,
            converged: true,
            changes: vec![format!("ConvoyEnsure/{ensure_name}"), "WorkflowTemplate/scoped".to_string()],
            operational_entries: vec![
                "all-code.entry: WorkflowTemplate/all-code accepted".to_string(),
                format!("quartermaster: named.entry: ConvoyEnsure/{ensure_name} accepted"),
                "test-command.entry: verification command `test` accepted".to_string(),
                "verification-commands/this-is-a-workflow.md: WorkflowTemplate/scoped accepted".to_string(),
            ],
        }
    );
    assert_eq!(workflows.get(NAMESPACE, &scoped_name).await.expect("converged workflow").spec, scoped.spec);
    let expected_override = AgentOverride {
        capability: "quartermaster".to_string(),
        adapter: "claude-code".to_string(),
        model: Some("claude-fable-5-1".to_string()),
        shape: None,
    };
    assert_eq!(ensures.get(NAMESPACE, &ensure_name).await.expect("refreshed ensure").spec.agent_overrides, vec![expected_override]);

    std::fs::write(&ensure_path, "---\nkind: ensure\nrole: quartermaster\n---\nworkflow: all-code\nagents: ['quartermaster=']\n")
        .expect("declare invalid ensure");
    let refused = execute_project_command(&daemon, &mut rx, CommandAction::ProjectRefresh { name: "demo".into() }).await;
    assert!(matches!(refused, CommandValue::Error { .. }));
    let project = backend.keyed::<Project>().get(NAMESPACE, "demo").await.expect("project");
    let refusal = project.status.expect("status").declaration_refused.expect("visible refusal condition");
    assert!(refusal.message.contains("agent override must be"), "{}", refusal.message);
    assert_eq!(refusal.entry_path, "quartermaster: named.entry");
    ensures.get(NAMESPACE, &ensure_name).await.expect("last accepted ensure remains");
    // The standing role shows its project's refusal, read from the Project.
    let role =
        flotilla_projections::ports::StandingRoles::reading(&*daemon, NAMESPACE, "demo", "quartermaster").await.expect("the role reads");
    assert!(role
        .last_failure
        .is_some_and(|failure| failure.starts_with("DeclarationRefused:") && failure.contains("agent override must be")));
    let refused = |fleet: flotilla_protocol::FleetListResponse| {
        fleet
            .declaration_attention
            .iter()
            .any(|row| row.resource.name == "demo" && row.condition == flotilla_protocol::DeclarationAttentionKind::DeclarationRefused)
    };
    assert!(refused(daemon.fleet_list_internal().await.expect("fleet list")), "the refusal needs a person");

    std::fs::write(&ensure_path,
        "---\nkind: ensure\nrole: quartermaster\nrepos: [operations]\n---\nworkflow: all-code\npresents-as: fleet\nagents: [quartermaster=claude-code:claude-fable-5-1]\n")
        .expect("repair refused entry");
    assert!(matches!(
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRefresh { name: "demo".into() }).await,
        CommandValue::ProjectRefreshed { .. }
    ));
    assert!(backend
        .keyed::<Project>()
        .get(NAMESPACE, "demo")
        .await
        .expect("repaired project")
        .status
        .expect("status")
        .declaration_refused
        .is_none());
    ensures.get(NAMESPACE, &ensure_name).await.expect("retained ensure");
    let role =
        flotilla_projections::ports::StandingRoles::reading(&*daemon, NAMESPACE, "demo", "quartermaster").await.expect("the role reads");
    assert!(!role.last_failure.is_some_and(|failure| failure.starts_with("DeclarationRefused:")), "the repair clears the role's refusal");
    assert!(!refused(daemon.fleet_list_internal().await.expect("fleet list")), "a repaired declaration needs no one");

    std::fs::remove_file(ensure_path).expect("remove ensure entry");
    assert_eq!(
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRefresh { name: "demo".to_string() }).await,
        CommandValue::ProjectRefreshed {
            name: "demo".to_string(),
            members: 3,
            converged: true,
            changes: vec![format!("deleted ConvoyEnsure/{ensure_name}"),],
            operational_entries: vec![
                "all-code.entry: WorkflowTemplate/all-code accepted".to_string(),
                "test-command.entry: verification command `test` accepted".to_string(),
                "verification-commands/this-is-a-workflow.md: WorkflowTemplate/scoped accepted".to_string(),
            ],
        }
    );
    assert!(matches!(ensures.get(NAMESPACE, &ensure_name).await, Err(flotilla_resources::ResourceError::NotFound { .. })));
    // A convoy ends on the engine and is never deleted: the torn-down standing convoy reads Abandoned.
    let ended = convoys.get(NAMESPACE, &ensured_convoy_ref).await.expect("the ended standing convoy");
    assert_eq!(
        ended.status.map(|status| status.phase),
        Some(flotilla_resources::ConvoyPhase::Abandoned),
        "removing the ops entry must tear down its live standing convoy"
    );

    std::fs::remove_file(misleading_directory.join("this-is-a-workflow.md")).expect("remove workflow entry");
    assert_eq!(
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRefresh { name: "demo".to_string() }).await,
        CommandValue::ProjectRefreshed {
            name: "demo".to_string(),
            members: 3,
            converged: true,
            changes: vec!["deleted WorkflowTemplate/scoped".to_string()],
            operational_entries: vec![
                "all-code.entry: WorkflowTemplate/all-code accepted".to_string(),
                "test-command.entry: verification command `test` accepted".to_string(),
            ],
        }
    );
    assert!(matches!(
        backend.keyed::<WorkflowTemplate>().get(NAMESPACE, &scoped_name).await,
        Err(flotilla_resources::ResourceError::NotFound { .. })
    ));

    std::fs::remove_file(tmp.path().join("test-command.entry")).expect("remove verification entry");
    std::fs::write(
        tmp.path().join("project.yaml"),
        "name: demo\nmembers:\n  - alias: app\n    url: https://github.com/example/app\n    roles: [knowledge]\n  - alias: docs\n    url: https://github.com/example/docs\n    roles: [code]\n  - alias: operations\n    url: https://github.com/example/project-ops\n    roles: [ops]\n",
    )
    .expect("remove app code role");
    let result = execute_project_command(&daemon, &mut rx, CommandAction::ProjectRefresh { name: "demo".to_string() }).await;
    assert!(
        matches!(&result, CommandValue::ProjectRefreshed { changes, .. }
            if changes.iter().any(|change| change == &format!("Repository/{} verification commands", app.repo))),
        "unexpected command result: {result:?}"
    );
    let released = backend.keyed::<Repository>().get(NAMESPACE, &app.repo.to_string()).await.expect("released repository");
    assert!(released.spec.verification_commands().is_empty());
    assert!(!released.metadata.annotations.contains_key(VERIFICATION_PROJECT_ANNOTATION));
}

#[tokio::test(start_paused = true)]
async fn a_replica_project_is_refused_a_refresh_naming_its_home() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let ops_spec = RepositorySpec::remote("https://github.com/example/project-ops").expect("ops spec");
    daemon
        .set_repository_inspector(Arc::new(DeclarationInspector {
            host_ref: daemon.local_host_id().expect("local host").to_string(),
            bootstrap: ops_spec.clone(),
            commit: Arc::new(RwLock::new("replica-commit".to_string())),
        }))
        .await;
    std::fs::write(
        tmp.path().join("project.yaml"),
        "name: replicated\nmembers:\n  - alias: app\n    url: https://github.com/example/app\n    roles: [code]\n  - alias: operations\n    url: https://github.com/example/project-ops\n    roles: [ops]\n",
    )
    .expect("write declaration");
    std::fs::write(
        tmp.path().join("replicated.entry"),
        "---\nkind: workflow_template\nname: replica-authored\n---\nvessels:\n  - name: work\n    crew:\n      - role: verify\n        command: cargo test\n",
    )
    .expect("write operational entry");

    // The Project is written at its own home and arrives here as that home's log does.
    let authority = flotilla_provisioning_testkit::other_home::OtherHome::open("project-home");
    let mut annotations = BTreeMap::new();
    annotations.insert(BOOTSTRAP_REPOSITORY_ANNOTATION.to_string(), ops_spec.key().to_string());
    annotations.insert(BOOTSTRAP_COMMIT_ANNOTATION.to_string(), "replica-commit".to_string());
    annotations.insert(BOOTSTRAP_PATH_ANNOTATION.to_string(), tmp.path().to_string_lossy().into_owned());
    let app = RepositorySpec::remote("https://github.com/example/app").expect("app spec");
    let spec = ProjectSpec::builder()
        .display_name("replicated".to_string())
        .default_workflow_ref("single-agent".to_string())
        .repositories(vec![
            flotilla_resources::ProjectRepositorySpec {
                charter_store: None,
                repo: app.key(),
                alias: Some("app".to_string()),
                roles: [ProjectRepositoryRole::Code].into_iter().collect(),
                subpath: None,
                subpaths: Vec::new(),
                default_branch: None,
            },
            flotilla_resources::ProjectRepositorySpec {
                charter_store: None,
                repo: ops_spec.key(),
                alias: Some("operations".to_string()),
                roles: [ProjectRepositoryRole::Ops].into_iter().collect(),
                subpath: None,
                subpaths: Vec::new(),
                default_branch: None,
            },
        ])
        .build();
    // Its declaration names the ops repository at its commit, as its home holds it.
    authority.repository(&ops_spec.key().to_string(), &ops_spec).await;
    authority.project("replicated", &BTreeMap::new(), &annotations, &spec).await;
    authority.replicate_to(&daemon.decided_store());

    let mut rx = daemon.subscribe();
    // Refreshing is its home's: here, where it is a replica, it is refused naming that home.
    let result = execute_project_command(&daemon, &mut rx, CommandAction::ProjectRefresh { name: "replicated".to_string() }).await;
    assert!(matches!(&result, CommandValue::Error { message } if message.contains("project-home")), "{result:?}");
    assert!(
        matches!(
            backend.keyed::<Project>().get_read("flotilla", "replicated").await,
            Ok(flotilla_resources::ReadResourceObject { provenance: flotilla_resources::ResourceProvenance::Replica { .. }, .. })
        ),
        "refreshing a replica must not establish local Project authorship"
    );
    assert!(matches!(
        backend.keyed::<WorkflowTemplate>().get("flotilla", "replica-authored").await,
        Err(flotilla_resources::ResourceError::NotFound { .. })
    ));
    assert!(backend.listed::<ConvoyEnsure>().local("flotilla").await.expect("list ensures").is_empty());

    let register =
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRegister { target: tmp.path().to_string_lossy().into_owned() })
            .await;
    assert!(
        matches!(&register, CommandValue::Error { message } if message.contains("homed by another root") && message.contains("at its home")),
        "replica-only registration should identify the Project's remote home: {register:?}"
    );
    assert!(
        matches!(
            backend.keyed::<Project>().get_read("flotilla", "replicated").await,
            Ok(flotilla_resources::ReadResourceObject { provenance: flotilla_resources::ResourceProvenance::Replica { .. }, .. })
        ),
        "registration at a replica root must not establish local Project authorship"
    );
}

#[tokio::test(start_paused = true)]
async fn project_materialized_workflow_coexists_with_a_global_template_of_the_same_short_name() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let ops_spec = RepositorySpec::remote("https://github.com/example/project-ops").expect("ops spec");
    daemon
        .set_repository_inspector(Arc::new(DeclarationInspector {
            host_ref: daemon.local_host_id().expect("local host").to_string(),
            bootstrap: ops_spec,
            commit: Arc::new(RwLock::new("ops-commit".to_string())),
        }))
        .await;
    std::fs::write(
        tmp.path().join("project.yaml"),
        "name: demo\nmembers:\n  - alias: app\n    url: https://github.com/example/project-ops\n    roles: [code, ops]\n",
    )
    .expect("write declaration");
    std::fs::write(
        tmp.path().join("collision.entry"),
        "---\nkind: workflow_template\nname: existing\n---\nvessels:\n  - name: work\n    crew:\n      - role: verify\n        command: cargo test\n",
    )
    .expect("write workflow entry");
    let hand_applied = WorkflowTemplateSpec::builder().vessels(Vec::new()).build();
    let workflows = backend.listed::<WorkflowTemplate>();
    workflows
        .create("flotilla", &InputMeta::builder().name("existing".to_string()).build(), hand_applied.clone())
        .await
        .expect("hand apply workflow");

    let mut rx = daemon.subscribe();
    let result =
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRegister { target: tmp.path().to_string_lossy().into_owned() })
            .await;
    assert!(matches!(&result, CommandValue::ProjectRegistered { name, .. } if name == "demo"), "unexpected command result: {result:?}");
    let preserved = workflows.get("flotilla", "existing").await.expect("hand-applied workflow remains");
    assert_eq!(preserved.spec, hand_applied);
    assert!(!preserved.metadata.annotations.contains_key(MATERIALIZED_PROJECT_ANNOTATION));
    let materialized = workflows.get("flotilla", &materialized_workflow_name("demo", "existing")).await.expect("project workflow");
    assert_eq!(materialized.metadata.annotations.get(MATERIALIZED_PROJECT_ANNOTATION).map(String::as_str), Some("demo"));
}

#[tokio::test(start_paused = true)]
async fn ops_entry_rejects_a_verification_command_targeting_a_non_code_member() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let ops_spec = RepositorySpec::remote("https://github.com/example/project-ops").expect("ops spec");
    daemon
        .set_repository_inspector(Arc::new(DeclarationInspector {
            host_ref: daemon.local_host_id().expect("local host").to_string(),
            bootstrap: ops_spec,
            commit: Arc::new(RwLock::new("ops-commit".to_string())),
        }))
        .await;
    std::fs::write(
        tmp.path().join("project.yaml"),
        "name: demo\nmembers:\n  - alias: app\n    url: https://github.com/example/app\n    roles: [code]\n  - alias: operations\n    url: https://github.com/example/project-ops\n    roles: [ops]\n",
    )
    .expect("write declaration");
    std::fs::write(
        tmp.path().join("invalid-command.entry"),
        "---\nkind: verification_command\nname: test\nrepos: [operations]\n---\ncommand: cargo test --workspace\n",
    )
    .expect("write verification command");

    let mut rx = daemon.subscribe();
    let result =
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRegister { target: tmp.path().to_string_lossy().into_owned() })
            .await;
    assert!(
        matches!(&result, CommandValue::Error { message }
            if message.contains("invalid-command.entry")
                && message.contains("repository alias `operations`")
                && message.contains("without the code role")),
        "unexpected command result: {result:?}"
    );
    let project = backend.keyed::<Project>().get("flotilla", "demo").await.expect("project remains inspectable after refusal");
    let condition = project.status.expect("project status").operational_entries.expect("operational entry condition");
    assert!(!condition.ready);
    assert!(condition.message.contains("invalid-command.entry"));
}

#[tokio::test(start_paused = true)]
async fn ops_entry_rejects_an_ensure_whose_workflow_has_an_exit() {
    let (daemon, _backend, _config, _runtime, tmp) = start_daemon().await;
    let ops_spec = RepositorySpec::remote("https://github.com/example/project-ops").expect("ops spec");
    daemon
        .set_repository_inspector(Arc::new(DeclarationInspector {
            host_ref: daemon.local_host_id().expect("local host").to_string(),
            bootstrap: ops_spec,
            commit: Arc::new(RwLock::new("ops-commit".to_string())),
        }))
        .await;
    std::fs::write(
        tmp.path().join("project.yaml"),
        "name: demo\nmembers:\n  - alias: app\n    url: https://github.com/example/project-ops\n    roles: [code, ops]\n",
    )
    .expect("write declaration");
    std::fs::write(
        tmp.path().join("invalid-ensure.entry"),
        "---\nkind: ensure\nrole: finite-work\nrepos: [app]\n---\nworkflow: single-agent\n",
    )
    .expect("write ensure entry");

    let mut rx = daemon.subscribe();
    let result =
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRegister { target: tmp.path().to_string_lossy().into_owned() })
            .await;

    assert!(
        matches!(&result, CommandValue::Error { message }
            if message.contains("invalid-ensure.entry")
                && message.contains("single-agent")
                && message.contains("exit declaration")),
        "unexpected command result: {result:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn tracking_repo_does_not_materialize_whole_repo_project() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    track_repository(&daemon, &tmp, "tracked", "https://github.com/org/tracked.git").await;
    assert!(backend.listed::<Project>().local("flotilla").await.expect("project list").is_empty());
}

#[tokio::test(start_paused = true)]
async fn tracked_repo_labels_materialized_project_without_overwriting_user_fields() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let config = test_config(tmp.path().join("config"));
    let checkout_path = tmp.path().join("tracked");
    init_git_repo_with_remote(&checkout_path, "https://github.com/org/tracked.git");
    let repository_spec = RepositorySpec::remote("https://github.com/org/tracked.git").expect("repository spec");
    let repository_key = repository_spec.key();
    let daemon = InProcessDaemon::new(vec![checkout_path.clone()], config, git_process_discovery(false), HostName::new("local")).await;
    let backend = daemon.resource_reads();
    crate::engine(&daemon);
    daemon.set_repository_inspector(Arc::new(FixedInspector { spec: repository_spec, host_ref: "host-01".to_string() })).await;

    let projects = backend.listed::<Project>();
    let user_spec = ProjectSpec::builder()
        .display_name("My Tracked Repository".to_string())
        .default_workflow_ref("single-agent".to_string())
        .issue_source_bindings(vec![IssueSource { service: "https://linear.app".to_string(), scope: "TRACK".to_string() }.into()])
        .repositories(vec![flotilla_resources::ProjectRepositorySpec {
            charter_store: None,
            repo: repository_key,
            alias: None,
            roles: Default::default(),
            subpath: None,
            subpaths: Vec::new(),
            default_branch: Some("release".to_string()),
        }])
        .build();
    projects
        .apply(
            "flotilla",
            ApplyMeta::of(
                &InputMeta::builder()
                    .name("tracked".to_string())
                    .labels(BTreeMap::from([("example.com/preserved".to_string(), "true".to_string())]))
                    .build(),
            ),
            user_spec.clone(),
        )
        .await
        .expect("stale whole-repository Project should be created");

    let reconciled = projects.get("flotilla", "tracked").await.expect("tracked Project should remain");
    daemon.add_repo(&checkout_path).await.expect("track repository");
    let unchanged = projects.get("flotilla", "tracked").await.expect("tracked Project should remain");
    assert_eq!(unchanged.metadata.resource_version, reconciled.metadata.resource_version);
    assert_eq!(unchanged.spec, user_spec);
}

#[tokio::test(start_paused = true)]
async fn mirror_and_canonical_roots_preserve_the_existing_mirror_project() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let fixture = symlinked_fixture(&tmp);
    let mirror_root = fixture.join("mirror-root");
    let github_root = fixture.join("github-root");
    let canonical_url = "https://github.com/flotilla-org/flotilla";
    let mirror_url = "https://forgejo.lab/lab/flotilla";
    init_git_repo_with_remote(&mirror_root, mirror_url);
    init_git_repo_with_remote(&github_root, canonical_url);
    let config = test_config(tmp.path().join("config"));
    let daemon = InProcessDaemon::new(vec![], Arc::clone(&config), git_process_discovery(false), HostName::new("local")).await;
    let backend = daemon.resource_reads();
    // The engine's readings, which a running daemon always has: they hold no clone here.
    crate::engine(&daemon);

    let canonical = RepositorySpec::remote(mirror_url)
        .expect("mirror observation")
        .with_remotes([canonical_url, mirror_url])
        .expect("canonical declaration");
    let mirror = RepositorySpec::remote(mirror_url).expect("old mirror repository");
    let fork = RepositorySpec::remote("https://forgejo.lab/forks/zellij")
        .expect("fork repository")
        .with_upstream("https://github.com/zellij-org/zellij", flotilla_resources::RepositoryRelation::Fork)
        .expect("fork provenance");
    let repositories = backend.listed::<Repository>();
    for spec in [&canonical, &mirror, &fork] {
        repositories
            .create("flotilla", &InputMeta::builder().name(spec.key().to_string()).build(), spec.clone())
            .await
            .expect("seed repository");
    }
    backend
        .keyed::<Project>()
        .create(
            "flotilla",
            &InputMeta::builder()
                .name("flotilla-lab".to_string())
                .labels(BTreeMap::from([(MANAGED_BY_LABEL.to_string(), "whole-repository-project".to_string())]))
                .build(),
            ProjectSpec::builder()
                .display_name("flotilla-lab".to_string())
                .default_workflow_ref("single-agent".to_string())
                .repositories(vec![flotilla_resources::ProjectRepositorySpec::builder().repo(mirror.key()).build()])
                .build(),
        )
        .await
        .expect("old mirror project");
    let resolved_mirror = daemon.inspect_repository_path(&mirror_root, None).await.expect("resolve mirror");
    assert_eq!(resolved_mirror.spec.key(), canonical.key());
    assert_eq!(resolved_mirror.spec.live_remote(), Some(mirror_url));
    let mut events = daemon.subscribe();
    for path in [&mirror_root, &github_root] {
        let physical = std::fs::canonicalize(path).expect("physical checkout");
        let command_id = daemon
            .execute(Command::builder().action(CommandAction::TrackRepoPath { path: path.clone() }).build())
            .await
            .expect("track root");
        let result = await_command_result(&mut events, command_id).await;
        assert!(
            matches!(&result, CommandValue::RepoTracked { path, resolved_from: None, .. } if *path == physical),
            "unexpected tracking result: {result:?}"
        );
    }

    let projects = backend.listed::<Project>().definitions("flotilla").await.expect("project list");
    assert_eq!(
        projects.len(),
        1,
        "remaining projects: {:?}",
        projects.iter().map(|project| (&project.metadata.name, &project.spec.repositories)).collect::<Vec<_>>()
    );
    assert_eq!(projects[0].spec.repositories[0].repo, mirror.key());
    assert_eq!(projects[0].metadata.name, "flotilla-lab");
    let repository_items = repositories.local("flotilla").await.expect("repository list");
    assert_eq!(repository_items.len(), 3, "existing repository records remain durable");
    assert!(repositories.get("flotilla", &mirror.key().to_string()).await.is_ok(), "provisional mirror repository remains referenced");
    assert!(repositories.get("flotilla", &fork.key().to_string()).await.expect("fork remains").spec.is_fork());
    assert_eq!(daemon.repository_key_for_path(&mirror_root).await, Some(canonical.key()));
    assert_eq!(daemon.repository_key_for_path(&github_root).await, Some(canonical.key()));

    let configured = daemon.inspect_repository_path(&mirror_root, None).await.expect("live order may differ from stable identity");
    assert_eq!(configured.spec.key(), canonical.key());
    assert_eq!(configured.spec.live_remote(), Some(mirror_url));
}

#[tokio::test(start_paused = true)]
async fn tracked_repo_labels_matching_unlabelled_project_once() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let config = test_config(tmp.path().join("config"));
    let checkout_path = tmp.path().join("tracked");
    std::fs::create_dir(&checkout_path).expect("checkout dir");
    let repository_spec = RepositorySpec::remote("https://github.com/org/tracked.git").expect("repository spec");
    let repository_key = repository_spec.key();
    let daemon = InProcessDaemon::new(vec![checkout_path.clone()], config, fake_discovery(false), HostName::new("local")).await;
    let backend = daemon.resource_reads();
    crate::engine(&daemon);
    daemon.set_repository_inspector(Arc::new(FixedInspector { spec: repository_spec.clone(), host_ref: "host-01".to_string() })).await;

    let projects = backend.listed::<Project>();
    projects
        .create(
            "flotilla",
            &InputMeta::builder().name("tracked".to_string()).build(),
            ProjectSpec::builder()
                .display_name("tracked".to_string())
                .default_workflow_ref("single-agent".to_string())
                .repositories(vec![flotilla_resources::ProjectRepositorySpec {
                    charter_store: None,
                    repo: repository_key,
                    alias: None,
                    roles: Default::default(),
                    subpath: None,
                    subpaths: Vec::new(),
                    default_branch: None,
                }])
                .build(),
        )
        .await
        .expect("matching unlabelled Project should be created");
    let unlabelled = projects.get("flotilla", "tracked").await.expect("Project should exist");

    daemon.add_repo(&checkout_path).await.expect("track repository");
    let unchanged = projects.get("flotilla", "tracked").await.expect("Project should remain");
    assert_eq!(unchanged.metadata.resource_version, unlabelled.metadata.resource_version);
    assert!(!unchanged.metadata.labels.contains_key(MANAGED_BY_LABEL));
}

#[tokio::test(start_paused = true)]
async fn retracking_path_after_remote_appears_does_not_materialize_a_project() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let mut rx = daemon.subscribe();
    let checkout_path = symlinked_fixture(&tmp).join("andamento");
    std::fs::create_dir(&checkout_path).expect("checkout dir");
    let physical_path = std::fs::canonicalize(&checkout_path).expect("physical checkout");
    let local_spec = RepositorySpec::local("host-01", checkout_path.join(".git").to_string_lossy()).expect("local repository spec");
    let local_key = local_spec.key();
    let inspected_spec = Arc::new(RwLock::new(local_spec));
    daemon
        .set_repository_inspector(Arc::new(MutableInspector {
            spec: Arc::clone(&inspected_spec),
            host_ref: daemon.local_host_id().expect("local Host").to_string(),
        }))
        .await;

    let first_id = daemon
        .execute(Command::builder().action(CommandAction::TrackRepoPath { path: checkout_path.clone() }).build())
        .await
        .expect("initial repo add");
    assert!(matches!(await_command_result(&mut rx, first_id).await, CommandValue::RepoTracked { .. }));

    let remote_spec = RepositorySpec::remote("https://github.com/flotilla-org/andamento").expect("remote repository spec");
    let remote_key = remote_spec.key();
    backend
        .keyed::<Repository>()
        .create("flotilla", &InputMeta::builder().name(remote_key.to_string()).build(), remote_spec.clone())
        .await
        .expect("stale remote repository generation");
    backend
        .keyed::<Project>()
        .create(
            "flotilla",
            &InputMeta::builder().name("github-com-flotilla-org-andamento".to_string()).build(),
            ProjectSpec::builder()
                .display_name("andamento".to_string())
                .default_workflow_ref("single-agent".to_string())
                .repositories(vec![flotilla_resources::ProjectRepositorySpec::builder().repo(remote_key.clone()).build()])
                .build(),
        )
        .await
        .expect("stale disambiguated project twin");
    *inspected_spec.write().expect("repository identity lock should not be poisoned") = remote_spec;
    let second_id = daemon
        .execute(Command::builder().action(CommandAction::TrackRepoPath { path: checkout_path.clone() }).build())
        .await
        .expect("repo add after remote appears");
    assert_eq!(
        await_command_result(&mut rx, second_id).await,
        CommandValue::RepoTracked {
            path: physical_path,
            resolved_from: None,
            identity_change: Some(RepositoryIdentityChange {
                previous_display: "local".to_string(),
                current_display: "https://github.com/flotilla-org/andamento".to_string(),
            }),
        }
    );

    let projects = backend.listed::<Project>().definitions("flotilla").await.expect("project list");
    assert_eq!(projects.len(), 1, "identity refresh must not create another Project");
    assert_eq!(projects[0].metadata.name, "github-com-flotilla-org-andamento");
    assert_eq!(projects[0].spec.repositories[0].repo, remote_key);
    let repositories = backend.listed::<Repository>().local("flotilla").await.expect("repository list");
    assert_eq!(repositories.len(), 1, "superseded repository identities should be garbage-collected");
    assert_eq!(repositories[0].metadata.name, remote_key.to_string());
    assert!(backend.keyed::<Repository>().get("flotilla", &local_key.to_string()).await.is_err());

    let repository = backend.keyed::<Repository>().get("flotilla", &remote_key.to_string()).await.expect("remote repository");
    backend
        .keyed::<Repository>()
        .set_status(
            "flotilla",
            &repository.metadata.name,
            &repository.metadata.resource_version,
            &RepositoryStatus { default_branch: Some("main".to_string()), ..Default::default() },
        )
        .await
        .expect("repository status update");
    let convoy_id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyCreate {
                    name: "identity-migrated".into(),
                    workflow_ref: "scratch".into(),
                    // Admission freezes the workflow, so its declared input is given up front.
                    inputs: vec![("topic".into(), "identity-migrated".into())],
                    r#ref: None,
                    project_ref: "github-com-flotilla-org-andamento".into(),
                    placement_policy: None,
                    adopted_checkout: None,
                })
                .build(),
        )
        .await
        .expect("convoy create");
    let created = await_command_result(&mut rx, convoy_id).await;
    let CommandValue::ConvoyCreated { name } = created else { panic!("convoy create: {created:?}") };
    // Creation reports the launch it admitted under the migrated project, by its address.
    let address = name.parse::<flotilla_address::Address>().expect("launch address");
    assert_eq!(address.parent().map(|project| project.to_string()).as_deref(), Some("project:github-com-flotilla-org-andamento"));
    assert_eq!(address.kind(), flotilla_address::Kind::Convoy);
}

#[tokio::test(start_paused = true)]
async fn tracking_after_custom_project_identity_change_does_not_modify_the_explicit_project() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let mut rx = daemon.subscribe();
    let checkout_path = tmp.path().join("custom-repo");
    std::fs::create_dir(&checkout_path).expect("checkout dir");
    let local_spec = RepositorySpec::local("host-01", checkout_path.join(".git").to_string_lossy()).expect("local repository spec");
    let inspected_spec = Arc::new(RwLock::new(local_spec));
    daemon
        .set_repository_inspector(Arc::new(MutableInspector {
            spec: Arc::clone(&inspected_spec),
            host_ref: daemon.local_host_id().expect("local Host").to_string(),
        }))
        .await;

    assert_eq!(
        execute_project_add(
            &daemon,
            &mut rx,
            checkout_path.to_string_lossy().into_owned(),
            Some("my-custom-project"),
            Some("My Custom Project"),
        )
        .await,
        CommandValue::ProjectAdded { name: "my-custom-project".into() }
    );

    let remote_spec = RepositorySpec::remote("https://github.com/flotilla-org/custom-repo").expect("remote repository spec");
    let remote_key = remote_spec.key();
    *inspected_spec.write().expect("repository identity lock should not be poisoned") = remote_spec;
    let track_id = daemon
        .execute(Command::builder().action(CommandAction::TrackRepoPath { path: checkout_path }).build())
        .await
        .expect("track repo after remote appears");
    assert!(matches!(await_command_result(&mut rx, track_id).await, CommandValue::RepoTracked { .. }));

    let projects = backend.listed::<Project>().local("flotilla").await.expect("project list");
    assert_eq!(projects.len(), 1, "identity migration must not create a generated twin for a custom-named project");
    assert_eq!(projects[0].metadata.name, "my-custom-project");
    assert_eq!(projects[0].spec.display_name, "My Custom Project");
    assert_ne!(projects[0].spec.repositories[0].repo, remote_key);
}

#[tokio::test(start_paused = true)]
async fn identity_change_preserves_existing_project_without_ambient_migration() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let mut rx = daemon.subscribe();
    let checkout_path = tmp.path().join("z-local-name");
    std::fs::create_dir(&checkout_path).expect("checkout dir");
    let local_spec = RepositorySpec::local("host-01", checkout_path.join(".git").to_string_lossy()).expect("local repository spec");
    let inspected_spec = Arc::new(RwLock::new(local_spec));
    daemon
        .set_repository_inspector(Arc::new(MutableInspector {
            spec: Arc::clone(&inspected_spec),
            host_ref: daemon.local_host_id().expect("local Host").to_string(),
        }))
        .await;
    let add_id = daemon
        .execute(Command::builder().action(CommandAction::TrackRepoPath { path: checkout_path.clone() }).build())
        .await
        .expect("initial repo add");
    assert!(matches!(await_command_result(&mut rx, add_id).await, CommandValue::RepoTracked { .. }));

    let remote_spec = RepositorySpec::remote("https://github.com/flotilla-org/a-remote-name").expect("remote repository spec");
    let remote_key = remote_spec.key();
    backend
        .keyed::<Repository>()
        .create("flotilla", &InputMeta::builder().name(remote_key.to_string()).build(), remote_spec.clone())
        .await
        .expect("pre-existing remote repository");
    backend
        .keyed::<Project>()
        .create(
            "flotilla",
            &InputMeta::builder().name("a-remote-name".to_string()).build(),
            ProjectSpec::builder()
                .display_name("a-remote-name".to_string())
                .default_workflow_ref("single-agent".to_string())
                .repositories(vec![flotilla_resources::ProjectRepositorySpec::builder().repo(remote_key.clone()).build()])
                .build(),
        )
        .await
        .expect("pre-existing remote project twin");

    *inspected_spec.write().expect("repository identity lock should not be poisoned") = remote_spec;
    let second_id = daemon
        .execute(Command::builder().action(CommandAction::TrackRepoPath { path: checkout_path }).build())
        .await
        .expect("repo add after remote appears");
    assert!(matches!(await_command_result(&mut rx, second_id).await, CommandValue::RepoTracked { .. }));

    let projects = backend.listed::<Project>().definitions("flotilla").await.expect("project list");
    assert_eq!(projects.len(), 1, "identity refresh must not create or remove Projects");
    assert_eq!(projects[0].metadata.name, "a-remote-name");
    assert_eq!(projects[0].spec.display_name, "a-remote-name");
    assert_eq!(projects[0].spec.repositories[0].repo, remote_key);
}

#[tokio::test(start_paused = true)]
async fn refresh_surfaces_repository_identity_change_without_materializing_a_project() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let mut rx = daemon.subscribe();
    let checkout_path = symlinked_fixture(&tmp).join("refreshed");
    std::fs::create_dir(&checkout_path).expect("checkout dir");
    let physical_path = std::fs::canonicalize(&checkout_path).expect("physical checkout");
    let inspected_spec = Arc::new(RwLock::new(
        RepositorySpec::local("host-01", checkout_path.join(".git").to_string_lossy()).expect("local repository spec"),
    ));
    daemon
        .set_repository_inspector(Arc::new(MutableInspector {
            spec: Arc::clone(&inspected_spec),
            host_ref: daemon.local_host_id().expect("local Host").to_string(),
        }))
        .await;
    let add_id = daemon
        .execute(Command::builder().action(CommandAction::TrackRepoPath { path: checkout_path.clone() }).build())
        .await
        .expect("initial repo add");
    assert!(matches!(await_command_result(&mut rx, add_id).await, CommandValue::RepoTracked { .. }));

    let remote_spec = RepositorySpec::remote("https://github.com/flotilla-org/refreshed").expect("remote repository spec");
    let remote_key = remote_spec.key();
    *inspected_spec.write().expect("repository identity lock should not be poisoned") = remote_spec;
    let refresh_id = daemon
        .execute(Command::builder().action(CommandAction::Refresh { repo: Some(RepoSelector::Path(checkout_path.clone())) }).build())
        .await
        .expect("refresh command");

    assert_eq!(
        await_command_result(&mut rx, refresh_id).await,
        CommandValue::Refreshed {
            repository_count: 1,
            repos: vec![physical_path],
            identity_changes: vec![RepositoryIdentityChange {
                previous_display: "local".to_string(),
                current_display: "https://github.com/flotilla-org/refreshed".to_string(),
            }],
        }
    );
    assert!(backend.listed::<Project>().local("flotilla").await.expect("project list").is_empty());
    assert!(backend.keyed::<Repository>().get("flotilla", &remote_key.to_string()).await.is_ok());
}

#[tokio::test(start_paused = true)]
async fn identity_migration_marks_repository_retained_by_engine_checkout() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let mut rx = daemon.subscribe();
    let checkout_path = tmp.path().join("retained");
    std::fs::create_dir(&checkout_path).expect("checkout dir");
    let local_spec = RepositorySpec::local("host-01", checkout_path.join(".git").to_string_lossy()).expect("local repository spec");
    let local_key = local_spec.key();
    let inspected_spec = Arc::new(RwLock::new(local_spec));
    daemon
        .set_repository_inspector(Arc::new(MutableInspector {
            spec: Arc::clone(&inspected_spec),
            host_ref: daemon.local_host_id().expect("local Host").to_string(),
        }))
        .await;
    let add_id = daemon
        .execute(Command::builder().action(CommandAction::TrackRepoPath { path: checkout_path.clone() }).build())
        .await
        .expect("initial repo add");
    assert!(matches!(await_command_result(&mut rx, add_id).await, CommandValue::RepoTracked { .. }));
    // The engine holds a checkout of the old repository: it retains that repository.
    flotilla_daemon_testkit::engine::runtime_checkouts(&daemon).put_ready(
        "durable-old-checkout",
        &CheckoutSpec::Observed(ObservedCheckoutSpec {
            r#ref: "main".to_string(),
            path: checkout_path.to_string_lossy().into_owned(),
            repo_ref: local_key.clone(),
            host_ref: "host-01".to_string(),
            is_main: true,
        }),
        None,
    );

    let remote_spec = RepositorySpec::remote("https://github.com/flotilla-org/retained").expect("remote repository spec");
    let remote_key = remote_spec.key();
    *inspected_spec.write().expect("repository identity lock should not be poisoned") = remote_spec;
    let second_id = daemon
        .execute(Command::builder().action(CommandAction::TrackRepoPath { path: checkout_path }).build())
        .await
        .expect("repo add after remote appears");
    assert!(matches!(await_command_result(&mut rx, second_id).await, CommandValue::RepoTracked { .. }));

    let retained = backend.keyed::<Repository>().get("flotilla", &local_key.to_string()).await.expect("retained old repository");
    assert_eq!(retained.metadata.annotations.get("flotilla.work/superseded-by"), Some(&remote_key.to_string()));
}

#[tokio::test(start_paused = true)]
async fn tracking_repo_fails_when_its_project_cannot_be_materialized() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    daemon.set_repository_inspector(Arc::new(FailingInspector)).await;
    let checkout_path = tmp.path().join("uninspectable");
    std::fs::create_dir(&checkout_path).expect("checkout dir");

    let error = daemon.add_repo(&checkout_path).await.expect_err("tracking should fail");

    assert!(error.contains("cannot inspect"));
    assert!(!daemon.tracked_repo_paths().await.contains(&checkout_path));
    assert!(backend.listed::<Project>().local("flotilla").await.expect("project list").is_empty());
}

#[tokio::test(start_paused = true)]
async fn daemon_start_and_restart_do_not_backfill_projects() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let config = test_config(tmp.path().join("config"));
    let checkout_path = tmp.path().join("backfilled");
    std::fs::create_dir(&checkout_path).expect("checkout dir");
    let daemon = InProcessDaemon::new(vec![checkout_path], Arc::clone(&config), fake_discovery(false), HostName::new("local")).await;
    let backend = daemon.resource_reads();
    let repository_spec = RepositorySpec::remote("https://github.com/org/backfilled.git").expect("repository spec");
    daemon.set_repository_inspector(Arc::new(FixedInspector { spec: repository_spec, host_ref: "host-01".to_string() })).await;
    let options = RuntimeOptions {
        namespace: "flotilla".to_string(),
        heartbeat_interval: Duration::from_secs(300),
        controller_resync_interval: Duration::from_secs(300),
        start_controllers: false,
        ..RuntimeOptions::default()
    };

    let runtime =
        DaemonRuntime::start_with_options(Arc::clone(&daemon), Arc::clone(&config), None, options.clone()).await.expect("runtime start");

    let projects = backend.listed::<Project>();
    assert!(projects.local("flotilla").await.expect("project list").is_empty());
    drop(runtime);
    drop(daemon);

    // A restart composes a new daemon over the same stores, as a restarted flotillad does.
    let daemon =
        InProcessDaemon::new(vec![tmp.path().join("backfilled")], Arc::clone(&config), fake_discovery(false), HostName::new("local")).await;
    let repository_spec = RepositorySpec::remote("https://github.com/org/backfilled.git").expect("repository spec");
    daemon.set_repository_inspector(Arc::new(FixedInspector { spec: repository_spec, host_ref: "host-01".to_string() })).await;
    let _restarted = DaemonRuntime::start_with_options(Arc::clone(&daemon), config, None, options).await.expect("runtime restart");

    let projects = daemon.resource_reads().listed::<Project>();
    assert!(projects.local("flotilla").await.expect("project list").is_empty());
}

#[tokio::test(start_paused = true)]
async fn daemon_restart_does_not_create_project_while_preserving_applied_project() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let config = test_config(tmp.path().join("config"));
    let checkout_path = tmp.path().join("flotilla");
    std::fs::create_dir(&checkout_path).expect("checkout dir");
    let daemon =
        InProcessDaemon::new(vec![checkout_path.clone()], Arc::clone(&config), fake_discovery(false), HostName::new("local")).await;
    let backend = daemon.resource_reads();
    let local_spec = RepositorySpec::local("host-01", checkout_path.join(".git").to_string_lossy()).expect("local repository spec");
    let local_key = local_spec.key();
    let inspected_spec = Arc::new(RwLock::new(local_spec));
    daemon
        .set_repository_inspector(Arc::new(MutableInspector {
            spec: Arc::clone(&inspected_spec),
            host_ref: daemon.local_host_id().expect("local Host").to_string(),
        }))
        .await;
    let options = RuntimeOptions {
        namespace: "flotilla".to_string(),
        heartbeat_interval: Duration::from_secs(300),
        controller_resync_interval: Duration::from_secs(300),
        start_controllers: false,
        ..RuntimeOptions::default()
    };
    let runtime =
        DaemonRuntime::start_with_options(Arc::clone(&daemon), Arc::clone(&config), None, options.clone()).await.expect("runtime start");

    let projects = backend.listed::<Project>();
    assert!(projects.local("flotilla").await.expect("project list").is_empty());
    let second_key = RepositoryKey("second-repository".to_string());
    let mut rx = daemon.subscribe();
    let apply_id = daemon
        .execute(Command::builder()
    .action(CommandAction::ProjectApply {
                name: "presentation".into(),
                spec_yaml: format!(
                    "display_name: Presentation\ndefault_workflow_ref: single-agent\nrepositories:\n  - repo: {local_key}\n  - repo: {second_key}\n"
                ),
            })
    .build())
        .await
        .expect("apply execute");
    assert_eq!(await_command_result(&mut rx, apply_id).await, CommandValue::ProjectApplied { name: "presentation".into() });

    let remote_spec = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("remote repository spec");
    let remote_key = remote_spec.key();
    *inspected_spec.write().expect("repository identity lock should not be poisoned") = remote_spec;
    let host_ref = daemon.local_host_id().expect("local Host").to_string();
    drop(runtime);
    drop(daemon);

    // A restart composes a new daemon over the same stores, as a restarted flotillad does.
    let daemon = InProcessDaemon::new(vec![checkout_path], Arc::clone(&config), fake_discovery(false), HostName::new("local")).await;
    daemon.set_repository_inspector(Arc::new(MutableInspector { spec: Arc::clone(&inspected_spec), host_ref })).await;
    let _restarted = DaemonRuntime::start_with_options(Arc::clone(&daemon), config, None, options)
        .await
        .expect("runtime should restart after project overlap");
    let projects = daemon.resource_reads().listed::<Project>();

    let presentation = projects.get("flotilla", "presentation").await.expect("overlapping applied project should survive restart");
    assert_eq!(
        presentation.spec.repositories.iter().map(|repository| &repository.repo).collect::<BTreeSet<_>>(),
        BTreeSet::from([&local_key, &second_key])
    );
    assert_ne!(local_key, remote_key);
}

#[tokio::test(start_paused = true)]
async fn daemon_start_skips_a_tracked_repo_that_cannot_be_backfilled() {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let config = test_config(tmp.path().join("config"));
    let checkout_path = tmp.path().join("uninspectable");
    std::fs::create_dir(&checkout_path).expect("checkout dir");
    let daemon = InProcessDaemon::new(vec![checkout_path], Arc::clone(&config), fake_discovery(false), HostName::new("local")).await;
    let backend = daemon.resource_reads();
    daemon.set_repository_inspector(Arc::new(FailingInspector)).await;

    let _runtime =
        DaemonRuntime::start_with_options(daemon, config, None, RuntimeOptions { start_controllers: false, ..RuntimeOptions::default() })
            .await
            .expect("runtime should skip the uninspectable repository");

    assert!(backend.listed::<Project>().local("flotilla").await.expect("project list").is_empty());
}

#[tokio::test(start_paused = true)]
async fn tracking_repo_does_not_widen_project_name_or_overwrite_custom_project() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let projects = backend.listed::<Project>();
    let custom_spec = flotilla_resources::ProjectSpec {
        image: None,
        charter: None,
        role_definitions: BTreeMap::new(),
        charter_prose: BTreeMap::new(),
        parent: None,
        platform_matrix: Vec::new(),
        role_needs: Default::default(),
        skills: BTreeMap::new(),
        display_name: "Shared product".to_string(),
        default_workflow_ref: "custom-workflow".to_string(),
        supervision: None,
        issue_source_bindings: Vec::new(),
        dispatch_policy: None,
        repositories: vec![flotilla_resources::ProjectRepositorySpec {
            charter_store: None,
            repo: RepositoryKey("other-repository".to_string()),
            alias: None,
            roles: Default::default(),
            subpath: None,
            subpaths: Vec::new(),
            default_branch: None,
        }],
    };
    projects
        .create("flotilla", &InputMeta::builder().name("shared".to_string()).build(), custom_spec.clone())
        .await
        .expect("custom project create");
    track_repository(&daemon, &tmp, "shared", "https://github.com/org-b/shared.git").await;

    assert_eq!(projects.get("flotilla", "shared").await.expect("custom project").spec, custom_spec);
    assert_eq!(projects.local("flotilla").await.expect("project list").len(), 1);
}

#[tokio::test(start_paused = true)]
async fn tracking_repo_does_not_use_naming_cascade_when_slug_candidates_collide() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let projects = backend.listed::<Project>();
    for (name, repo_ref) in [("shared", "first-repository"), ("github-com-org-b-shared", "second-repository")] {
        projects
            .create(
                "flotilla",
                &InputMeta::builder().name(name.to_string()).build(),
                flotilla_resources::ProjectSpec {
                    image: None,
                    charter: None,
                    role_definitions: BTreeMap::new(),
                    charter_prose: BTreeMap::new(),
                    parent: None,
                    platform_matrix: Vec::new(),
                    role_needs: Default::default(),
                    skills: BTreeMap::new(),
                    display_name: name.to_string(),
                    default_workflow_ref: "custom-workflow".to_string(),
                    supervision: None,
                    issue_source_bindings: Vec::new(),
                    dispatch_policy: None,
                    repositories: vec![flotilla_resources::ProjectRepositorySpec {
                        charter_store: None,
                        repo: RepositoryKey(repo_ref.to_string()),
                        alias: None,
                        roles: Default::default(),
                        subpath: None,
                        subpaths: Vec::new(),
                        default_branch: None,
                    }],
                },
            )
            .await
            .expect("occupied project create");
    }
    track_repository(&daemon, &tmp, "shared", "https://github.com/org-b/shared.git").await;
    assert_eq!(projects.local("flotilla").await.expect("project list").len(), 2);
}

#[tokio::test(start_paused = true)]
async fn project_add_untracked_path_ensures_repository_checkout_and_whole_repo_project() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let repository_spec = RepositorySpec::remote("https://github.com/org/repo.git").expect("repository spec");
    let repository_key = repository_spec.key();
    daemon.set_repository_inspector(Arc::new(FixedInspector { spec: repository_spec.clone(), host_ref: "host-01".to_string() })).await;
    let checkout_path = tmp.path().join("repo");
    std::fs::create_dir(&checkout_path).expect("checkout dir");
    let mut rx = daemon.subscribe();

    let result =
        execute_project_add(&daemon, &mut rx, checkout_path.to_string_lossy().into_owned(), Some("my-project"), Some("My Project")).await;

    assert_eq!(result, CommandValue::ProjectAdded { name: "my-project".into() });
    let repository = backend.keyed::<Repository>().get("flotilla", &repository_key.to_string()).await.expect("repository should exist");
    assert_eq!(repository.spec, repository_spec);
    repository.spec.verify_key(&repository_key).expect("repository key should verify");
    assert_eq!(daemon.discovered_checkouts().all().len(), 1);
    let project = backend.keyed::<Project>().get("flotilla", "my-project").await.expect("project should exist");
    assert_eq!(project.spec.display_name, "My Project");
    // #2719: generated Projects leave workflow choice to the cascade.
    assert!(project.spec.default_workflow_ref.is_empty());
    assert_eq!(
        project.spec.repositories.as_slice(),
        [flotilla_resources::ProjectRepositorySpec {
            charter_store: None,
            repo: repository_key,
            alias: None,
            roles: Default::default(),
            subpath: None,
            subpaths: Vec::new(),
            default_branch: None,
        }]
    );
}

async fn project_checkout_set_with_store_history(tmp: &tempfile::TempDir, with_history: bool) -> Vec<CheckoutSpec> {
    let config = test_config(tmp.path().join(if with_history { "history-config" } else { "cold-config" }));
    let daemon = InProcessDaemon::new(vec![], Arc::clone(&config), fake_discovery(false), HostName::new("local")).await;
    let backend = daemon.resource_reads();
    let options = RuntimeOptions {
        namespace: "flotilla".to_string(),
        heartbeat_interval: Duration::from_secs(300),
        controller_resync_interval: Duration::from_secs(300),
        start_controllers: false,
        ..RuntimeOptions::default()
    };
    let _runtime = DaemonRuntime::start_with_options(Arc::clone(&daemon), config, None, options).await.expect("runtime start");
    let spec = RepositorySpec::remote("https://github.com/org/view-only.git").expect("repository spec");
    let key = spec.key();
    let main_path = tmp.path().join("view-only");
    let worktree_path = tmp.path().join("view-only.feature");
    std::fs::create_dir_all(&main_path).expect("main checkout");
    std::fs::create_dir_all(&worktree_path).expect("worktree checkout");
    let checkouts = Arc::new(RwLock::new(vec![
        LocalCheckoutInspection { path: main_path.clone(), host_ref: "host-01".to_string(), git_ref: "main".to_string(), is_main: true },
        LocalCheckoutInspection { path: worktree_path, host_ref: "host-01".to_string(), git_ref: "feature".to_string(), is_main: false },
    ]));
    daemon.set_repository_inspector(Arc::new(WorktreeInspector { spec: spec.clone(), checkouts })).await;

    if with_history {
        backend
            .keyed::<Repository>()
            .create("flotilla", &InputMeta::builder().name(key.to_string()).build(), spec)
            .await
            .expect("historical repository");
        backend
            .keyed::<Project>()
            .create(
                "flotilla",
                &InputMeta::builder().name("view-only".to_string()).build(),
                ProjectSpec::builder()
                    .display_name("view-only".to_string())
                    .default_workflow_ref("single-agent".to_string())
                    .repositories(vec![flotilla_resources::ProjectRepositorySpec::builder().repo(key).build()])
                    .build(),
            )
            .await
            .expect("historical project");
    }

    let mut rx = daemon.subscribe();
    assert_eq!(
        execute_project_add(&daemon, &mut rx, main_path.to_string_lossy().into_owned(), None, None).await,
        CommandValue::ProjectAdded { name: "view-only".into() }
    );
    assert!(daemon.tracked_repo_paths().await.is_empty(), "project materialization must not depend on Plane-A tracking");
    let mut specs =
        daemon.discovered_checkouts().all().into_iter().map(|checkout| CheckoutSpec::Observed(checkout.spec)).collect::<Vec<_>>();
    specs.sort_by_key(|spec| spec.target_path().map(str::to_string));
    specs
}

#[tokio::test(start_paused = true)]
async fn view_only_project_rebuilds_the_same_checkout_set_on_an_empty_store() {
    let tmp = tempfile::TempDir::new().expect("tempdir");

    let cold = project_checkout_set_with_store_history(&tmp, false).await;
    let historical = project_checkout_set_with_store_history(&tmp, true).await;

    assert_eq!(cold, historical);
    assert_eq!(cold.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn repeated_project_materialization_updates_and_retracts_worktree_observations() {
    let (daemon, _backend, _config, _runtime, tmp) = start_daemon().await;
    let spec = RepositorySpec::remote("https://github.com/org/reconciled.git").expect("repository spec");
    let main_path = tmp.path().join("reconciled");
    let worktree_path = tmp.path().join("reconciled.feature");
    std::fs::create_dir_all(&main_path).expect("main checkout");
    std::fs::create_dir_all(&worktree_path).expect("worktree checkout");
    let checkouts = Arc::new(RwLock::new(vec![
        LocalCheckoutInspection { path: main_path.clone(), host_ref: "host-01".to_string(), git_ref: "main".to_string(), is_main: true },
        LocalCheckoutInspection {
            path: worktree_path.clone(),
            host_ref: "host-01".to_string(),
            git_ref: "feature".to_string(),
            is_main: false,
        },
    ]));
    daemon.set_repository_inspector(Arc::new(WorktreeInspector { spec, checkouts: Arc::clone(&checkouts) })).await;
    let mut rx = daemon.subscribe();

    execute_project_add(&daemon, &mut rx, main_path.to_string_lossy().into_owned(), None, None).await;
    checkouts.write().expect("checkout inspection lock should not be poisoned")[1].git_ref = "renamed-feature".to_string();
    execute_project_add(&daemon, &mut rx, main_path.to_string_lossy().into_owned(), None, None).await;

    let after_update = daemon.discovered_checkouts().all();
    assert_eq!(after_update.len(), 2);
    assert!(after_update
        .iter()
        .any(|checkout| checkout.spec.path == worktree_path.to_string_lossy() && checkout.spec.r#ref == "renamed-feature"));

    checkouts.write().expect("checkout inspection lock should not be poisoned").pop();
    execute_project_add(&daemon, &mut rx, main_path.to_string_lossy().into_owned(), None, None).await;

    let after_removal = daemon.discovered_checkouts().all();
    assert_eq!(after_removal.len(), 1);
    assert_eq!(after_removal[0].spec.path, main_path.to_string_lossy());
}

#[tokio::test(start_paused = true)]
async fn project_add_catalog_slug_needs_no_local_checkout() {
    let (daemon, backend, _config, _runtime, _tmp) = start_daemon().await;
    let spec = RepositorySpec::remote("https://github.com/org/catalog-only.git").expect("repository spec");
    let key = spec.key();
    backend
        .keyed::<Repository>()
        .create("flotilla", &InputMeta::builder().name(key.to_string()).build(), spec)
        .await
        .expect("repository create");
    let mut rx = daemon.subscribe();

    let result = execute_project_add(&daemon, &mut rx, "catalog-only".to_string(), None, None).await;

    assert_eq!(result, CommandValue::ProjectAdded { name: "catalog-only".into() });
    assert!(daemon.discovered_checkouts().all().is_empty());
    let project = backend.keyed::<Project>().get("flotilla", "catalog-only").await.expect("project should exist");
    assert_eq!(project.spec.repositories[0].repo, key);
}

#[tokio::test(start_paused = true)]
async fn concurrent_project_adds_of_one_identity_converge_on_one_verified_repository() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    let spec = RepositorySpec::remote("https://github.com/org/shared.git").expect("repository spec");
    let key = spec.key();
    daemon.set_repository_inspector(Arc::new(FixedInspector { spec: spec.clone(), host_ref: "host-01".to_string() })).await;
    let first = tmp.path().join("first");
    let second = tmp.path().join("second");
    std::fs::create_dir(&first).expect("first checkout");
    std::fs::create_dir(&second).expect("second checkout");
    let mut first_rx = daemon.subscribe();
    let mut second_rx = daemon.subscribe();
    let command = |target: &Path, name: &str| {
        Command::builder()
            .action(CommandAction::ProjectAdd {
                target: target.to_string_lossy().into_owned(),
                name: Some(name.to_string()),
                display_name: None,
                remote: None,
            })
            .build()
    };

    let (first_id, second_id) = tokio::join!(daemon.execute(command(&first, "first")), daemon.execute(command(&second, "second")));
    let first_id = first_id.expect("first execute");
    let second_id = second_id.expect("second execute");

    assert_eq!(await_command_result(&mut first_rx, first_id).await, CommandValue::ProjectAdded { name: "first".into() });
    assert_eq!(await_command_result(&mut second_rx, second_id).await, CommandValue::ProjectAdded { name: "second".into() });
    let repositories = backend.listed::<Repository>().local("flotilla").await.expect("repository list");
    assert_eq!(repositories.len(), 1);
    repositories[0].spec.verify_key(&key).expect("repository identity should verify");
}

#[tokio::test(start_paused = true)]
async fn repeated_project_add_preserves_user_edits_to_materialized_project() {
    let (daemon, backend, _config, _runtime, _tmp) = start_daemon().await;
    let spec = RepositorySpec::remote("https://github.com/org/repo.git").expect("repository spec");
    let key = spec.key();
    backend
        .keyed::<Repository>()
        .create("flotilla", &InputMeta::builder().name(key.to_string()).build(), spec)
        .await
        .expect("repository create");
    let mut rx = daemon.subscribe();
    assert_eq!(
        execute_project_add(&daemon, &mut rx, "repo".to_string(), Some("core"), None).await,
        CommandValue::ProjectAdded { name: "core".into() }
    );
    let projects = backend.listed::<Project>();
    let original = projects.get("flotilla", "core").await.expect("project");
    let mut evolved = original.spec.clone();
    evolved.display_name = "Evolved".to_string();
    evolved.default_workflow_ref = "governor-refined".to_string();
    evolved.issue_source_bindings = vec![IssueSource { service: "linear".to_string(), scope: "FLOT".to_string() }.into()];
    projects
        .update("flotilla", &InputMeta::builder().name("core".to_string()).build(), &original.metadata.resource_version, evolved.clone())
        .await
        .expect("evolve project");

    assert_eq!(
        execute_project_add(&daemon, &mut rx, "repo".to_string(), Some("core"), None).await,
        CommandValue::ProjectAdded { name: "core".into() }
    );
    let reconciled = projects.get("flotilla", "core").await.expect("project");
    assert_eq!(reconciled.spec, evolved);
    assert_eq!(reconciled.metadata.labels.get(MANAGED_BY_LABEL).map(String::as_str), Some("whole-repository-project"));
    assert!(matches!(
        execute_project_add(&daemon, &mut rx, "repo".to_string(), Some("core"), Some("Contradiction")).await,
        CommandValue::Error { message } if message.contains("project apply")
    ));
}

#[tokio::test(start_paused = true)]
async fn project_apply_normalizes_typed_multi_repo_definition() {
    let (daemon, backend, _config, _runtime, _tmp) = start_daemon().await;
    let mut rx = daemon.subscribe();
    let yaml = r#"
display_name: Cross-Project Demo
default_workflow_ref: single-agent
repositories:
  - repo: b
    subpath: ./services/api
  - repo: a
"#;

    let id = daemon
        .execute(Command::builder().action(CommandAction::ProjectApply { name: "cross".into(), spec_yaml: yaml.into() }).build())
        .await
        .expect("execute");

    assert_eq!(await_command_result(&mut rx, id).await, CommandValue::ProjectApplied { name: "cross".into() });
    let project = backend.keyed::<Project>().get("flotilla", "cross").await.expect("project should exist");
    assert_eq!(project.spec.repositories[0].repo, RepositoryKey("a".to_string()));
    assert_eq!(project.spec.repositories[1].subpath.as_deref(), Some("services/api"));
}

#[tokio::test(start_paused = true)]
async fn project_apply_preserves_existing_metadata() {
    let (daemon, backend, _config, _runtime, _tmp) = start_daemon().await;
    let projects = backend.listed::<Project>();
    projects
        .create(
            "flotilla",
            &InputMeta::builder()
                .name("labelled".to_string())
                .labels(BTreeMap::from([
                    (MANAGED_BY_LABEL.to_string(), "whole-repository-project".to_string()),
                    ("example.com/preserved".to_string(), "true".to_string()),
                ]))
                .annotations(BTreeMap::from([("example.com/note".to_string(), "keep".to_string())]))
                .build(),
            ProjectSpec::builder()
                .display_name("Before".to_string())
                .default_workflow_ref("single-agent".to_string())
                .repositories(vec![flotilla_resources::ProjectRepositorySpec {
                    charter_store: None,
                    repo: RepositoryKey("repository".to_string()),
                    alias: None,
                    roles: Default::default(),
                    subpath: None,
                    subpaths: Vec::new(),
                    default_branch: None,
                }])
                .build(),
        )
        .await
        .expect("labelled Project should be created");
    let mut rx = daemon.subscribe();
    let yaml = r#"
display_name: After
default_workflow_ref: single-agent
issue_source_bindings:
  - source:
      service: https://linear.app
      scope: KEEP
    alias: keep
repositories:
  - repo: repository
"#;

    let id = daemon
        .execute(Command::builder().action(CommandAction::ProjectApply { name: "labelled".into(), spec_yaml: yaml.into() }).build())
        .await
        .expect("execute");

    assert_eq!(await_command_result(&mut rx, id).await, CommandValue::ProjectApplied { name: "labelled".into() });
    let project = projects.get("flotilla", "labelled").await.expect("Project should remain");
    assert_eq!(project.spec.display_name, "After");
    // The writer's provenance is kept; other labels and annotations are not stamps a Project keeps.
    assert_eq!(project.metadata.labels.get(MANAGED_BY_LABEL).map(String::as_str), Some("whole-repository-project"));
}

#[tokio::test(start_paused = true)]
async fn convoy_create_carries_project_ref() {
    let (daemon, backend, _config, _runtime, _tmp) = start_daemon().await;
    let mut rx = daemon.subscribe();
    let repository_spec = RepositorySpec::remote("https://github.com/org/linked-repo.git").expect("repository spec");
    let repository_key = repository_spec.key();
    let repository = backend
        .keyed::<Repository>()
        .create("flotilla", &InputMeta::builder().name(repository_key.to_string()).build(), repository_spec)
        .await
        .expect("repository create");
    backend
        .keyed::<Repository>()
        .set_status(
            "flotilla",
            &repository.metadata.name,
            &repository.metadata.resource_version,
            &RepositoryStatus { default_branch: Some("main".to_string()), ..Default::default() },
        )
        .await
        .expect("repository status update");
    assert_eq!(
        execute_project_add(&daemon, &mut rx, "linked-repo".to_string(), Some("my-project"), None).await,
        CommandValue::ProjectAdded { name: "my-project".into() }
    );
    let id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyCreate {
                    name: "linked".into(),
                    workflow_ref: "scratch".into(),
                    // Admission freezes the workflow, so its declared input is given up front.
                    inputs: vec![("topic".into(), "linked".into())],
                    r#ref: None,
                    project_ref: "my-project".into(),
                    placement_policy: None,
                    adopted_checkout: None,
                })
                .build(),
        )
        .await
        .expect("execute");
    let created = await_command_result(&mut rx, id).await;
    let convoy = backend
        .listed::<Convoy>()
        .newest_labelled("flotilla", &BTreeMap::from([(flotilla_resources::ROLE_LABEL.to_string(), "linked".to_string())]))
        .await
        .expect("read convoys")
        .expect("convoy")
        .object;
    // Creation reports the launch it admitted, by its address in the linked project.
    let address =
        flotilla_resources::convoy::engine::launch_address(&"project:my-project".parse().expect("project"), &convoy.metadata.name)
            .expect("launch address");
    assert_eq!(created, CommandValue::ConvoyCreated { name: address.to_string() });
    assert_eq!(convoy.spec.project_ref, "my-project");
    assert_eq!(convoy.spec.repositories.len(), 1);
    assert_eq!(convoy.spec.repositories[0].source_ref, "main");
    assert_eq!(convoy.spec.repositories[0].target_ref, "main");
}

#[tokio::test(start_paused = true)]
async fn unresolved_replicated_project_refs_store_but_block_convoy_admission() {
    let (daemon, backend, _config, _runtime, _tmp) = start_daemon().await;
    let mut rx = daemon.subscribe();
    let apply_id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ProjectApply {
                    name: "waiting".into(),
                    spec_yaml: "display_name: Waiting\ndefault_workflow_ref: single-agent\nrepositories:\n  - repo: missing\n".into(),
                })
                .build(),
        )
        .await
        .expect("apply execute");
    assert_eq!(await_command_result(&mut rx, apply_id).await, CommandValue::ProjectApplied { name: "waiting".into() });
    assert!(backend.keyed::<Project>().get("flotilla", "waiting").await.is_ok(), "definition should persist before its referent");

    let convoy_id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyCreate {
                    name: "blocked".into(),
                    workflow_ref: "scratch".into(),
                    inputs: Vec::new(),
                    r#ref: None,
                    project_ref: "waiting".into(),
                    placement_policy: None,
                    adopted_checkout: None,
                })
                .build(),
        )
        .await
        .expect("convoy execute");
    assert!(matches!(
        await_command_result(&mut rx, convoy_id).await,
        CommandValue::Error { message } if message.contains("project waiting is not ready") && message.contains("missing")
    ));
}

#[tokio::test(start_paused = true)]
async fn project_apply_rejects_invalid_or_incomplete_definitions() {
    let (daemon, _backend, _config, _runtime, _tmp) = start_daemon().await;
    let mut rx = daemon.subscribe();
    for spec_yaml in [
        "this is: not {valid yaml structure for: a project",
        "repositories:\n  - repo: a\n",
        "display_name: Empty repos\ndefault_workflow_ref: wf\nrepositories: []\n",
    ] {
        let id = daemon
            .execute(Command::builder().action(CommandAction::ProjectApply { name: "broken".into(), spec_yaml: spec_yaml.into() }).build())
            .await
            .expect("execute");
        assert!(matches!(await_command_result(&mut rx, id).await, CommandValue::Error { .. }));
    }
    // #2719: an omitted workflow inherits, while required identity remains local.
    let id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ProjectApply {
                    name: "inherits".into(),
                    spec_yaml: "display_name: Inherits workflow\nrepositories:\n  - repo: a\n".into(),
                })
                .build(),
        )
        .await
        .expect("apply sparse project");
    assert_eq!(await_command_result(&mut rx, id).await, CommandValue::ProjectApplied { name: "inherits".into() });
}

/// Stands in for fetching a branch and reading its `.flotilla/image/`
/// through the VCS seam: every branch carries a project layer whose fragment
/// names the branch.
#[derive(Clone, Default)]
struct LayerInspector {
    reads: Arc<Mutex<Vec<flotilla_resources::CharterSource>>>,
}

#[async_trait]
impl RepositoryInspector for LayerInspector {
    async fn inspect_path(&self, path: &Path, _remote: Option<&str>) -> Result<RepositoryInspection, String> {
        Err(format!("unexpected inspection of {}", path.display()))
    }

    async fn image_layer_snapshot(
        &self,
        source: &flotilla_resources::CharterSource,
    ) -> Result<Option<flotilla_charter::charter_store::LayerDirectorySnapshot>, String> {
        self.reads.lock().expect("reads").push(source.clone());
        let flotilla_resources::CharterSource::Repository { branch, .. } = source else { return Err("not a repository".into()) };
        Ok(Some(flotilla_charter::charter_store::LayerDirectorySnapshot {
            revision: format!("{branch}-head"),
            files: BTreeMap::from([
                ("layer.yaml".to_string(), b"name: demo-native\nversion: 1.0\ntier: project\nprobe: demo --version\n".to_vec()),
                ("Dockerfile.fragment".to_string(), format!("FROM ${{BASE}}\nRUN echo {branch}\n").into_bytes()),
            ]),
        }))
    }
}

// Glue: `image check` reaches the daemon as a command, reads the primary
// repository's layer directory at the ref through the repository inspector,
// creates the composition's ImageBuild on this host, and the build is then
// readable by name for the CLI's wait loop. Without `--agent`, the harness
// adapters come from the project's default workflow.
#[tokio::test(start_paused = true)]
async fn image_check_command_reads_the_ref_and_reports_its_build() {
    use flotilla_protocol::image_check::{ImageBuildReportPhase, ImageCheckAgentSource, ImageCheckRequest};
    use flotilla_resources::{ImageLayer, ImageLayerSource, ImageLayerSpec, ImageLayerTier};

    let (daemon, backend, _config, _runtime, _tmp) = start_daemon().await;
    let inspector = LayerInspector::default();
    daemon.set_repository_inspector(Arc::new(inspector.clone())).await;
    let host = daemon.local_host_id().expect("local host").to_string();
    // The build's architecture is the host's own: the runtime's startup heartbeat publishes it
    // before `start_daemon` returns, and the heartbeats after it publish the same one.

    let repository = RepositorySpec::remote("https://github.com/example/demo").expect("repository");
    backend
        .keyed::<Repository>()
        .create("flotilla", &InputMeta::builder().name(repository.key().0.clone()).build(), repository.clone())
        .await
        .expect("repo");
    let mut project = ProjectSpec::builder().display_name("Demo".into()).build();
    project.repositories = vec![flotilla_resources::ProjectRepositorySpec::builder()
        .repo(repository.key())
        .roles([ProjectRepositoryRole::Code].into())
        .build()];
    // The daemon applies the shipped stdlib at startup, so the test's layers
    // are installation definitions (shadowing stdlib layers of the same name)
    // and the project names its base beside the stdlib's.
    project.image = Some(flotilla_resources::ImageSelection { base: Some("base".into()), layers: Vec::new() });
    let meta = InputMeta::builder()
        .name("demo".into())
        .annotations(BTreeMap::from([
            (flotilla_resources::definition_provenance::BOOTSTRAP_REPOSITORY_ANNOTATION.to_string(), repository.key().to_string()),
            (BOOTSTRAP_COMMIT_ANNOTATION.to_string(), "demo-commit".to_string()),
        ]))
        .build();
    backend.keyed::<Project>().create("flotilla", &meta, project).await.expect("project");
    let layer = |name: &str, tier: ImageLayerTier, provides: &[&str]| {
        ImageLayerSpec::builder()
            .name(name.into())
            .version("1.0".into())
            .tier(tier)
            .source(ImageLayerSource::Installation)
            .maybe_from((tier == ImageLayerTier::Base).then(|| format!("ubuntu@sha256:{}", "1".repeat(64))))
            .fragment("FROM ${BASE}\nRUN true\n".into())
            .probe("true".into())
            .provides(provides.iter().map(|provide| provide.to_string()).collect())
            .build()
    };
    for spec in [
        layer("base", ImageLayerTier::Base, &[]),
        layer("crew-utilities", ImageLayerTier::AgentRuntime, &["crew:utilities"]),
        layer("harness-codex", ImageLayerTier::AgentRuntime, &["harness:codex"]),
        layer("harness-claude", ImageLayerTier::AgentRuntime, &["harness:claude"]),
    ] {
        backend
            .keyed::<ImageLayer>()
            .apply("flotilla", ApplyMeta::of(&InputMeta::builder().name(spec.resource_name()).build()), spec.into())
            .await
            .expect("layer");
    }

    let mut rx = daemon.subscribe();
    let request = ImageCheckRequest::builder().project("demo".into()).git_ref("feature/x".into()).agents(vec!["codex".into()]).build();
    let CommandValue::ImageCheck(report) = execute_project_command(&daemon, &mut rx, CommandAction::ImageCheck { request }).await else {
        panic!("expected an image check report")
    };
    assert_eq!(
        inspector.reads.lock().expect("reads").last(),
        Some(&flotilla_resources::CharterSource::Repository {
            repo: "https://github.com/example/demo".into(),
            branch: "feature/x".into(),
            path: ".flotilla/image".into()
        })
    );
    assert_eq!((report.project_layer.as_deref(), report.agents_from), (Some("demo-native@1.0"), ImageCheckAgentSource::Requested));
    let build = report.build.expect("build");
    assert_eq!((build.builder_host.as_str(), build.phase), (host.as_str(), ImageBuildReportPhase::Queued));
    assert_eq!(
        build.layers.iter().map(|layer| layer.layer.as_str()).collect::<Vec<_>>(),
        ["base", "demo-native", "crew-utilities", "harness-codex"]
    );

    let queried = daemon
        .execute_query(Command::builder().action(CommandAction::QueryImageBuild { name: build.name.clone() }).build(), uuid::Uuid::new_v4())
        .await
        .expect("query");
    assert!(
        matches!(&queried, CommandValue::ImageBuild(read) if read.name == build.name && read.identity == build.identity),
        "{queried:?}"
    );

    let request = ImageCheckRequest::builder().project("demo".into()).git_ref("feature/x".into()).build();
    let CommandValue::ImageCheck(defaulted) = execute_project_command(&daemon, &mut rx, CommandAction::ImageCheck { request }).await else {
        panic!("expected an image check report")
    };
    assert_eq!(defaulted.agents_from, ImageCheckAgentSource::DefaultWorkflow);
    // The built-in default workflow's agent roles resolve to codex, so the
    // composition, and with it the build, is the one `--agent codex` made.
    assert_eq!(defaulted.agents, ["codex"]);
    assert!(defaulted.reused);
    assert_eq!(defaulted.build.expect("build").name, build.name);
}

// #4847 D5: a Project moved onto another repository leaves its standing role's ensure and
// workflow template on the old key until its operational entries are materialized again. The
// role reports the drift, naming both; a roll refuses to admit onto the old key and says what to
// do; once a refresh materializes the entries onto the new repository, the roll moves the role
// onto it in its one convoy (#4957).
#[tokio::test(start_paused = true)]
async fn a_project_moved_onto_another_repository_drifts_its_standing_role_until_rolled_onto_it() {
    tokio::time::timeout(Duration::from_secs(30), moved_project_scenario())
        .await
        .expect("the moved project's standing role must roll within thirty seconds");
}

async fn moved_project_scenario() {
    const NAMESPACE: &str = "moved-project";
    let (daemon, backend, _config, _runtime, tmp) = start_daemon_in(NAMESPACE).await;
    let ops_spec = RepositorySpec::remote("https://github.com/example/moved-ops").expect("ops spec");
    daemon
        .set_repository_inspector(Arc::new(DeclarationInspector {
            host_ref: daemon.local_host_id().expect("local host").to_string(),
            bootstrap: ops_spec.clone(),
            commit: Arc::new(RwLock::new("ops-commit".to_string())),
        }))
        .await;
    let declaration = |url: &str| {
        format!("name: demo\nmembers:\n  - alias: app\n    url: {url}\n    roles: [code]\n  - alias: operations\n    url: https://github.com/example/moved-ops\n    roles: [ops]\n")
    };
    std::fs::write(tmp.path().join("project.yaml"), declaration("https://github.com/example/app")).expect("write declaration");
    std::fs::write(
        tmp.path().join("govern.entry"),
        "---\nkind: workflow_template\nname: govern\nrepos: [app]\n---\nvessels:\n  - name: work\n    crew:\n      - role: verify\n        command: cargo check\n        promises:\n          - kind: decision-ledger\n            owner: verify\n",
    )
    .expect("write workflow");
    std::fs::write(tmp.path().join("governor.entry"), "---\nkind: ensure\nrole: governor\nrepos: [app]\n---\nworkflow: govern\n")
        .expect("write ensure");
    let mut rx = daemon.subscribe();
    let registered =
        execute_project_command(&daemon, &mut rx, CommandAction::ProjectRegister { target: tmp.path().to_string_lossy().into_owned() })
            .await;
    assert!(matches!(registered, CommandValue::ProjectRegistered { .. }), "{registered:?}");
    let resolve_default_branches = || async {
        let repositories = backend.listed::<Repository>();
        for source in repositories.local(NAMESPACE).await.expect("list repositories") {
            if source.status.as_ref().and_then(|status| status.default_branch.as_ref()).is_none() {
                repositories
                    .set_status(
                        NAMESPACE,
                        &source.metadata.name,
                        &source.metadata.resource_version,
                        &RepositoryStatus { default_branch: Some("main".to_string()), ..Default::default() },
                    )
                    .await
                    .expect("resolve repository default branch");
            }
        }
    };
    resolve_default_branches().await;
    backend
        .keyed::<flotilla_resources::FleetDesignation>()
        .create(
            NAMESPACE,
            &InputMeta::builder().name(flotilla_resources::FLEET_DESIGNATION_NAME.to_string()).build(),
            flotilla_resources::FleetDesignationSpec {
                fleet: Some("lab".into()),
                project: "demo".into(),
                image_cache: None,
                homes: Vec::new(),
                people: Vec::new(),
            },
        )
        .await
        .expect("designate the fleet");
    daemon.reconcile_convoy_ensures_once(NAMESPACE).await.expect("admit the standing role");
    let role = || async {
        flotilla_projections::ports::StandingRoles::reading(&*daemon, NAMESPACE, "demo", "governor").await.expect("the standing role reads")
    };
    let first = role().await.convoy_ref.expect("the role's convoy");
    assert!(role().await.last_failure.is_none(), "{:?}", role().await.last_failure);
    let ensure_name =
        backend.listed::<ConvoyEnsure>().definitions(NAMESPACE).await.expect("ensures").into_iter().next().expect("ensure").metadata.name;
    let old_key = RepositorySpec::remote("https://github.com/example/app").expect("old").key();
    let new_key = RepositorySpec::remote("https://github.com/example/tree").expect("new").key();

    // The Project moves onto the tree, as a registration whose entries could not be read here leaves it.
    let projects = backend.keyed::<Project>();
    let project = projects.get(NAMESPACE, "demo").await.expect("project");
    let mut moved = project.spec.clone();
    moved.repositories.iter_mut().find(|member| member.repo == old_key).expect("app member").repo = new_key.clone();
    backend
        .keyed::<Repository>()
        .create(
            NAMESPACE,
            &InputMeta::builder().name(new_key.to_string()).build(),
            RepositorySpec::remote("https://github.com/example/tree").expect("tree"),
        )
        .await
        .expect("the tree's repository");
    resolve_default_branches().await;
    backend
        .listed::<Project>()
        .apply(NAMESPACE, ApplyMeta::of(&InputMeta::from(&project.metadata)), moved)
        .await
        .expect("move the project");

    let drift = role().await.last_failure.expect("the moved project's role drifts");
    assert!(drift.starts_with("ConfigDrift: "), "{drift}");
    assert!(drift.contains(&format!("repository {old_key} is no longer a member of project demo")), "{drift}");
    assert!(drift.contains(&format!("workflow template demo--govern names repository {old_key}")), "{drift}");
    let refused = daemon.roll_convoy_ensure(NAMESPACE, &ensure_name).await.expect_err("no roll onto the old key");
    assert!(refused.contains("refresh project demo"), "{refused}");

    std::fs::write(tmp.path().join("project.yaml"), declaration("https://github.com/example/tree")).expect("move the declaration");
    let refreshed = execute_project_command(&daemon, &mut rx, CommandAction::ProjectRefresh { name: "demo".into() }).await;
    assert!(matches!(refreshed, CommandValue::ProjectRefreshed { .. }), "{refreshed:?}");
    let drift = role().await.last_failure.expect("the role still runs its old configuration");
    assert!(drift.contains(&format!("repository added: {new_key}")) && !drift.contains("no longer a member"), "{drift}");
    // The roll applies the configuration to the role's one convoy, relaunching its crew there (#4957).
    let rolled = daemon.roll_convoy_ensure(NAMESPACE, &ensure_name).await.expect("roll onto the tree");
    assert!(rolled.contains(&format!("relaunched convoy {first} in place as launch ")), "{rolled}");
    assert!(rolled.contains(&format!("repository added: {new_key}")), "the roll says what changed: {rolled}");
    let second = role().await.convoy_ref.expect("the role's convoy");
    assert_eq!(second, first, "{rolled}");
    let convoy = backend.listed::<Convoy>().get(NAMESPACE, &second).await.expect("the rolled convoy");
    assert_eq!(convoy.spec.repositories.iter().map(|repository| &repository.repo_ref).collect::<Vec<_>>(), [&new_key]);
    assert!(role().await.last_failure.is_none(), "{:?}", role().await.last_failure);
}

/// #4847 D1/D2: the stage-1 manifests (each Project binding the one tree once, at its subpaths,
/// with its old repositories as added issue sources) register as written, after the Project's
/// older manifest of one repository per member, and resolve their issue sources.
#[tokio::test(start_paused = true)]
async fn the_stage_one_manifests_register_on_the_tree_at_their_subpaths_with_their_old_issue_sources() {
    let (daemon, backend, _config, _runtime, tmp) = start_daemon().await;
    daemon
        .set_repository_inspector(Arc::new(DirectoryDeclarationInspector(DeclarationInspector {
            host_ref: daemon.local_host_id().expect("local host").to_string(),
            bootstrap: RepositorySpec::remote("https://forgejo.lab.flotilla.work/robert/ops").expect("bootstrap spec"),
            commit: Arc::new(RwLock::new("0123456789abcdef".to_string())),
        })))
        .await;
    let mut rx = daemon.subscribe();
    let register = |directory: &Path| CommandAction::ProjectRegister { target: directory.to_string_lossy().into_owned() };
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/stage1-manifests");

    // Today's shape first: the flotilla Project's members each name their own repository.
    let flotilla = tmp.path().join("flotilla");
    std::fs::create_dir_all(&flotilla).expect("project directory");
    std::fs::write(
        flotilla.join("project.yaml"),
        "name: flotilla\nmembers:\n  - alias: flotilla\n    url: https://github.com/flotilla-org/flotilla\n    roles: [code, knowledge]\n  - alias: drydock\n    url: https://github.com/flotilla-org/drydock\n    roles: [code]\n",
    )
    .expect("older declaration");
    let registered = execute_project_command(&daemon, &mut rx, register(&flotilla)).await;
    assert!(matches!(registered, CommandValue::ProjectRegistered { members: 2, .. }), "{registered:?}");

    let tree = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("tree").key();
    let github = |scope: &str| IssueSource { service: "https://github.com".into(), scope: scope.into() };
    // Each Project: its subpaths of the tree, and the GitHub issue sources it resolves, by alias.
    type Expected<'a> = (&'a str, &'a [&'a str], Vec<(IssueSource, &'a str)>);
    let expected: [Expected; 4] = [
        (
            "flotilla",
            &["drydock", "fearnought", "flotilla", "rigging"],
            vec![
                (github("flotilla-org/flotilla"), "flotilla"),
                (github("flotilla-org/drydock"), "drydock"),
                (github("flotilla-org/rigging"), "rigging"),
                (github("flotilla-org/fearnought"), "fearnought"),
            ],
        ),
        (
            "porthole",
            &["jackstay", "luchs", "porthole", "spyglass"],
            vec![
                (github("flotilla-org/porthole"), "porthole"),
                (github("flotilla-org/jackstay"), "jackstay"),
                (github("flotilla-org/luchs"), "luchs"),
                (github("flotilla-org/spyglass"), "spyglass"),
            ],
        ),
        (
            "wheelhouse",
            &["binnacle", "cleat", "fearnought", "wheelhouse"],
            vec![
                (github("flotilla-org/wheelhouse"), "wheelhouse"),
                (github("flotilla-org/cleat"), "cleat"),
                (github("flotilla-org/binnacle"), "binnacle"),
                (github("flotilla-org/fearnought"), "fearnought"),
            ],
        ),
        ("katzensteg", &["katzensteg"], vec![(github("flotilla-org/pi"), "pi"), (github("flotilla-org/katzensteg"), "katzensteg")]),
    ];
    for (name, subpaths, sources) in expected {
        let directory = tmp.path().join(name);
        std::fs::create_dir_all(&directory).expect("project directory");
        std::fs::copy(fixtures.join(name).join("project.yaml"), directory.join("project.yaml")).expect("stage-1 manifest");
        let registered = execute_project_command(&daemon, &mut rx, register(&directory)).await;
        assert!(
            matches!(&registered, CommandValue::ProjectRegistered { name: registered, .. } if registered == name),
            "{name}: {registered:?}"
        );

        let project = backend.keyed::<Project>().get("flotilla", name).await.expect("registered project");
        let on_tree = project.spec.repositories.iter().filter(|member| member.repo == tree).collect::<Vec<_>>();
        assert_eq!(on_tree.len(), 1, "{name} lists the tree once");
        assert_eq!(on_tree[0].alias.as_deref(), Some(name));
        assert_eq!(on_tree[0].all_subpaths(), subpaths.iter().map(|subpath| subpath.to_string()).collect::<Vec<_>>(), "{name}");
        // One subpath is written where an older build reads it; several where it does not.
        assert_eq!(on_tree[0].subpath.is_some(), subpaths.len() == 1, "{name}");

        let mut inventory = BTreeMap::new();
        for member in &project.spec.repositories {
            let repository = backend.keyed::<Repository>().get("flotilla", &member.repo.to_string()).await;
            inventory.insert(member.repo.to_string(), repository);
        }
        let flotilla_resources::IssueSourceResolution::Available { bindings } =
            flotilla_resources::resolve_project_issue_sources_from_inventory(&inventory, &project.spec)
        else {
            panic!("{name} resolves its issue sources")
        };
        let resolved = bindings
            .iter()
            .filter(|binding| binding.source.service == "https://github.com")
            .map(|binding| (binding.source.clone(), binding.alias.as_str()))
            .collect::<BTreeSet<_>>();
        assert_eq!(resolved, sources.into_iter().collect::<BTreeSet<_>>(), "{name}'s issue sources");
    }
    let flotilla = backend.keyed::<Project>().get("flotilla", "flotilla").await.expect("flotilla");
    assert!(
        flotilla.spec.repositories.iter().all(|member| member.alias.as_deref() != Some("drydock")),
        "the flotilla Project moved onto the tree: {:?}",
        flotilla.spec.repositories
    );
}
