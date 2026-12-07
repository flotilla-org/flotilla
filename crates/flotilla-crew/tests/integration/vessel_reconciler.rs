use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use async_trait::async_trait;
use common::{
    create_docker_kind, create_host_direct_kind, create_kind, create_ready_checkout, create_ready_clone, create_ready_docker_environment,
    create_ready_host_direct_environment, meta, owing_tool, single_task_convoy, DockerKindFixture, ReadyCheckoutFixture,
};
use flotilla_crew::reconcilers::vessel::{VesselPlanning, VesselPlanningReads, WorktreeMetadataResolver};
use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_protocol::LifecycleReading;
use flotilla_protocol::{CanonicalHostId, IssueRef, IssueSource, IssueState, PlacementDecision, PlacementTargetHost};
use flotilla_resources::{
    canonicalize_repo_url, clone_key, interactive_single_workflow_spec, Artifact, ArtifactSpec, BoundChangeRequest, CheckoutSpec,
    CheckoutWorktreeSpec, ClaimExit, ConvoyIssue, ConvoyRepositorySpec, ConvoySpec, ConvoyStatus, CrewSource, CrewSpec,
    DockerEnvironmentSpec, DockerImagePullPolicy, EnvironmentSpec, ExitDeclaration, FulfilmentKindSpec, FulfilmentRealisation,
    IssueSnapshot, ObservedCheckoutSpec, Repository, RepositorySpec, Selector, Stance, Vessel, VesselRequirement, WorkflowSnapshot,
    CONVOY_LABEL, CREW_ORDINAL_LABEL, ROLE_LABEL, VESSEL_LABEL, VESSEL_ORDINAL_LABEL, VESSEL_REF_LABEL,
};
use flotilla_resources::{ResourceObject, BRIEF_ARTIFACTS_ANNOTATION, PLACEMENT_SNAPSHOT_ANNOTATION};
use flotilla_store::{ensure_repository, CascadeCatalog};
use flotilla_vcs::vcs::WorktreeMetadata;
use rstest::rstest;
use tokio::time::Duration;

use crate::common;
use flotilla_provisioning_testkit::{Ending, EngineFixture};
use flotilla_resources::checkout_records::{latest_launches, CheckoutHolder, CheckoutRecord, CheckoutRecords as _};
use flotilla_resources::terminal_records::{TerminalLaunchRequest, TerminalLaunchSource, TerminalRecord, TerminalRecords as _};
use flotilla_resources::vessel_planning::{VesselPlan, VesselPlanner as _};
use flotilla_resources::vessel_records::{VesselRecords as _, VesselStep};

const NAMESPACE: &str = "flotilla";
const REPO_URL: &str = "https://github.com/flotilla-org/flotilla.git";
const GIT_REF: &str = "feat/task-provisioning";
const HOST_REF: &str = "01HXYZ";

// Process/VCS boundary fake: deliberately use a resolved admin name that is
// different from the target basename; the controller must not guess Git names.
struct TestWorktreeMetadata(Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>);
#[async_trait]
impl WorktreeMetadataResolver for TestWorktreeMetadata {
    async fn worktree_metadata(&self, env_ref: &str, target: &str) -> Result<WorktreeMetadata, String> {
        if target == ADOPTED_WORKTREE {
            let common_dir = std::path::PathBuf::from(ADOPTED_MAIN_GIT);
            return Ok(WorktreeMetadata { admin_dir: common_dir.join("worktrees/flotilla-existing"), common_dir });
        }
        let checkout = self
            .0
            .checkouts()?
            .here()?
            .into_iter()
            .find(|checkout| checkout.spec.target_path() == Some(target) && checkout.spec.env_ref() == Some(env_ref))
            .expect("fixture checkout");
        let CheckoutSpec::Worktree(spec) = checkout.spec else { panic!("worktree fixture") };
        let clone = self.0.clones()?.get(&spec.clone_ref, None)?.ok_or_else(|| format!("no clone {}", spec.clone_ref))?;
        let common_dir = std::path::PathBuf::from(clone.spec.path).join(".git");
        let name = std::path::Path::new(target).file_name().expect("target name").to_string_lossy();
        let admin_dir = common_dir.join("worktrees").join(format!("resolved-{name}"));
        Ok(WorktreeMetadata { common_dir, admin_dir })
    }
    async fn owner(&self, _env_ref: &str, _target: &str) -> Result<flotilla_resources::EnvironmentUser, String> {
        Ok(WORKTREE_OWNER)
    }
}

/// An adopted host worktree, its main repository's Git directory, and their owner.
const ADOPTED_WORKTREE: &str = "/Users/alice/dev/flotilla-existing";
const ADOPTED_MAIN_GIT: &str = "/Users/alice/dev/flotilla/.git";
const WORKTREE_OWNER: flotilla_resources::EnvironmentUser = flotilla_resources::EnvironmentUser { uid: 501, gid: 20 };

/// The engine at a home where vessels are planned: its convoys admitted as admission admits
/// them, the definitions the planner reads, and the lifecycle records a test drives.
fn open_home() -> EngineHome {
    EngineHome::open_in("home", NAMESPACE)
}

/// The lifecycle records at `home`, which the planner reads and a test drives.
fn engine(home: &EngineHome) -> &EngineFixture {
    &home.engine.engine
}

/// Admits convoy `name` at `home` with `spec` and `status`, its placement snapshotted on
/// fulfilment kind `kind`, as admission does; returns the launch.
async fn admit(home: &EngineHome, name: &str, spec: ConvoySpec, status: ConvoyStatus, kind: &str) -> String {
    admit_annotated(home, name, spec, status, &[(PLACEMENT_SNAPSHOT_ANNOTATION, kind)]).await
}

/// [`admit`] with the admission's `annotations`.
async fn admit_annotated(home: &EngineHome, name: &str, spec: ConvoySpec, status: ConvoyStatus, annotations: &[(&str, &str)]) -> String {
    let mut convoy = flotilla_engine_convoys_testkit::convoy(NAMESPACE, name, spec, status);
    for (key, value) in annotations {
        convoy.metadata.annotations.insert((*key).to_owned(), (*value).to_owned());
    }
    home.convoys.launch(convoy).await
}

/// Admits [`single_task_convoy`]'s convoy `name`, with one vessel `task`, placed on `kind`;
/// returns the launch.
async fn admit_single_task(home: &EngineHome, name: &str, task: &str, kind: &str) -> String {
    let (spec, status) = single_task_convoy(home, NAMESPACE, task, REPO_URL, GIT_REF).await;
    admit(home, name, spec, status, kind).await
}

/// [`single_task_convoy`]'s convoy, its spec adopting `checkouts` by repository.
async fn adopting(
    home: &EngineHome,
    task: &str,
    checkouts: BTreeMap<flotilla_resources::RepositoryKey, String>,
) -> (ConvoySpec, ConvoyStatus) {
    let (mut spec, status) = single_task_convoy(home, NAMESPACE, task, REPO_URL, GIT_REF).await;
    spec.adopted_checkout_refs = checkouts;
    (spec, status)
}

/// The managed checkout of convoy launch `convoy` at `home` placed on this host, of its one
/// repository, or of `repository` (its workspace slug) among several.
async fn managed_checkout(home: &EngineHome, convoy: &str, repository: Option<&str>) -> String {
    use flotilla_resources::checkout_path::{checkout_name, checkout_placement_scope};
    let scope = checkout_placement_scope(&home.convoy(convoy).await, Some(HOST_REF));
    checkout_name(convoy, repository.unwrap_or_default(), repository.is_some(), scope.as_deref())
}

/// The managed checkouts of the flotilla and cleat repositories of convoy launch `convoy` at `home`.
async fn multi_checkouts(home: &EngineHome, convoy: &str) -> [String; 2] {
    [managed_checkout(home, convoy, Some("flotilla")).await, managed_checkout(home, convoy, Some("cleat")).await]
}

/// The path component convoy launch `launch`'s managed checkouts are made under.
fn slug(launch: &str) -> String {
    flotilla_resources::checkout_path::checkout_path_component(launch)
}

/// The repository [`single_task_convoy`] names.
fn repo_ref() -> flotilla_resources::RepositoryKey {
    RepositorySpec::remote(canonicalize_repo_url(REPO_URL).expect("repo canonicalization")).expect("repository").key()
}

/// What launch `vessel` requested of the engine: its environment, held for it.
fn requested_environment(engine: &EngineFixture, vessel: &str) -> Option<flotilla_resources::environment_records::EnvironmentRecord> {
    let requested = flotilla_resources::environment_records::EnvironmentRecords::find(
        engine.environments.environments.as_ref(),
        &launch_environment(vessel),
    )
    .expect("environment read")?;
    assert_eq!(requested.vessel.as_deref(), Some(vessel), "the environment is held for its vessel");
    Some(requested)
}

/// The environment launch `launch` requests for itself.
fn launch_environment(launch: &str) -> String {
    format!("env-{}", launch.replace('#', "-"))
}

/// Launch of `work` of convoy launch `convoy`, requested at `home`'s engine, read as the vessel
/// the reconciler plans.
async fn launch_workspace(home: &EngineHome, convoy: &str, work: &str) -> ResourceObject<Vessel> {
    let launch = engine(home).vessels.request(convoy, work, HOST_REF);
    read_vessel(home, &launch).await
}

/// Launch `launch` read as a vessel, joined with its convoy and what the engine holds for it.
async fn read_vessel(home: &EngineHome, launch: &str) -> ResourceObject<Vessel> {
    home.keyed::<Vessel>().get(NAMESPACE, launch).await.expect("vessel view")
}

/// The cause of launch `launch`'s failure: a try it retries while what it needs may yet arrive, or
/// its give-up when that has failed for good.
fn failure(engine: &EngineFixture, launch: &str) -> String {
    match reading(engine, launch) {
        LifecycleReading::Retrying { cause, .. } | LifecycleReading::GaveUp { cause } => cause,
        other => panic!("expected a failure, read {other:?}"),
    }
}

/// The reading of launch `launch`.
fn reading(engine: &EngineFixture, launch: &str) -> LifecycleReading {
    engine.vessels.vessels.get(launch, None).expect("vessel read").expect("vessel launch").reading
}

/// The container recipe of what `vessel` requested of the engine.
fn requested_docker(engine: &EngineFixture, vessel: &str) -> Option<DockerEnvironmentSpec> {
    requested_environment(engine, vessel).and_then(|environment| environment.spec.docker)
}

/// The clones `engine` holds, each requested by a vessel or put there by the test.
fn requested_clones(engine: &EngineFixture) -> Vec<flotilla_resources::clone_records::CloneRecord> {
    flotilla_resources::clone_records::CloneRecords::here(engine.clones.clones.as_ref()).expect("clones read")
}

/// The checkouts `engine` holds, each its latest launch, by checkout name: what vessels requested
/// of it, or the test put there.
fn requested_checkouts(engine: &EngineFixture) -> BTreeMap<String, CheckoutRecord> {
    latest_launches(engine.checkouts.checkouts.here().expect("checkouts read"))
}

/// The vessel planner under test, reading the engine's records from `engine`.
struct TestVessels<'a> {
    planning: Arc<VesselPlanning>,
    engine: &'a EngineFixture,
}

impl TestVessels<'_> {
    /// One pass over `vessel` as its home runs it: its plan, the edge its Vessel controller writes
    /// for that plan (whose writing the provisioning tests cover), and, once it is ready, the plan
    /// its realisation observes, which seats its crews.
    async fn prepare(&self, vessel: &ResourceObject<Vessel>) -> Result<VesselPlan, String> {
        let launch = &vessel.metadata.name;
        let plan = self.planning.plan(launch).await?;
        let ready = matches!(reading(self.engine, launch), LifecycleReading::Ready { .. });
        let step = match &plan {
            VesselPlan::Ready { environment, .. } if !ready => Some(VesselStep::Realised { environment: environment.clone() }),
            VesselPlan::Lost { reason } if ready => Some(VesselStep::Lost { reason: reason.clone() }),
            VesselPlan::Failed { cause, .. } if ready => Some(VesselStep::Broke { reason: cause.clone() }),
            VesselPlan::Lost { reason } => Some(VesselStep::Failed { cause: reason.clone(), retryable: true }),
            VesselPlan::Failed { cause, retryable } => Some(VesselStep::Failed { cause: cause.clone(), retryable: *retryable }),
            VesselPlan::Waiting { .. } | VesselPlan::Ready { .. } => None,
        };
        if let Some(step) = step {
            self.engine.vessels.step(launch, step);
        }
        if matches!(reading(self.engine, launch), LifecycleReading::Ready { .. }) {
            // A crew that cannot be seated breaks it at its next pass, as its observation would.
            self.planning.plan(launch).await?;
        }
        Ok(plan)
    }
}

/// What the planner at `home` reads, as the composition root hands it.
fn planning_reads(home: &EngineHome) -> VesselPlanningReads {
    VesselPlanningReads {
        vessels: home.keyed(),
        convoys: home.keyed(),
        repositories: home.keyed(),
        kinds: home.keyed(),
        artifacts: home.keyed(),
        receivers: flotilla_messaging::ReceiverCatalog { convoys: home.listed(), terminals: home.listed() },
        cascade: CascadeCatalog { projects: home.listed(), designations: home.keyed(), crew_defaults: home.listed() },
    }
}

/// The planner under test at `home`.
fn test_vessel_reconciler(home: &EngineHome) -> TestVessels<'_> {
    let planning = Arc::new(
        VesselPlanning::new(
            planning_reads(home),
            NAMESPACE,
            Arc::clone(&home.engine.ports.accounts),
            Arc::clone(&home.engine.ports.repositories),
        )
        .with_worktree_metadata(Arc::new(TestWorktreeMetadata(home.engine.lifecycle())))
        .with_lifecycle_reads(home.engine.lifecycle())
        .with_federated_dependencies(CanonicalHostId::resolved(HOST_REF)),
    );
    TestVessels { planning, engine: engine(home) }
}

#[tokio::test(start_paused = true)]
async fn landed_convoy_does_not_recreate_a_missing_checkout() {
    let home = &open_home();
    let lease_engine = engine(home);
    let convoy = admit_single_task(home, "convoy-landed", "implement", "policy-landed").await;
    flotilla_engine_convoys_testkit::land(&home.convoys.path(), &home.convoy(&convoy).await).await;
    create_host_direct_kind(home, NAMESPACE, "policy-landed", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/tmp/convoy-landed");
    let vessel = launch_workspace(home, &convoy, "implement").await;

    let reconciler = test_vessel_reconciler(home);
    // Planned again, as each wake of its controller plans it, it still waits for its release.
    for _ in 0..2 {
        let plan = reconciler.prepare(&vessel).await.expect("landed vessel dependencies");
        assert!(matches!(plan, VesselPlan::Waiting { ref held, .. } if held.is_empty()), "{plan:?}");
    }
    assert!(requested_checkouts(lease_engine).is_empty(), "landed convoy requested its checkout");
}

// A convoy the engine ends while its vessel is provisioning holds no new checkout: the vessel
// waits to be released by its requester and never fails, so it fails no work.
#[tokio::test(start_paused = true)]
async fn a_convoy_ending_during_provisioning_leaves_its_vessel_unfailed() {
    let home = &open_home();
    let lease_engine = engine(home);
    let convoy = admit_single_task(home, "convoy-ending", "implement", "policy-ending").await;
    create_host_direct_kind(home, NAMESPACE, "policy-ending", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/tmp/convoy-ending");
    let vessel = launch_workspace(home, &convoy, "implement").await;
    flotilla_engine_convoys_testkit::land(&home.convoys.path(), &home.convoy(&convoy).await).await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&vessel).await.expect("prepare");
    assert!(requested_checkouts(lease_engine).is_empty(), "an ended convoy holds no new checkout");
    assert_eq!(reading(lease_engine, &vessel.metadata.name), LifecycleReading::InProgress, "the vessel waits for its release");
}

#[tokio::test(start_paused = true)]
async fn repositoryless_vessel_runs_tools_without_provisioning_a_checkout() {
    let home = &open_home();
    let lease_engine = engine(home);
    let spec = ConvoySpec {
        continuation: None,
        subjects: Vec::new(),
        role: String::new(),
        generation: 1,
        workflow_ref: "scratch".to_string(),
        dispatching_principal_ref: Default::default(),
        inputs: BTreeMap::new(),
        placement_policy: None,
        repositories: Vec::new(),
        r#ref: None,
        project_ref: NAMESPACE.to_string(),
        adopted_checkout_refs: BTreeMap::new(),
        issues: Vec::new(),
        change_request: None,
        instruction: None,
        promises: Vec::new(),
    };
    let status = ConvoyStatus {
        workflow_snapshot: Some(WorkflowSnapshot {
            cascade: None,
            stall_nudges: Default::default(),
            supervision: None,
            exit: None,
            turn_delivery: Default::default(),
            vessels: vec![VesselRequirement {
                needs: Default::default(),
                name: "work".to_string(),
                depends_on: Vec::new(),
                repository_refs: None,
                credential_refs: Default::default(),
                credential_scopes: Default::default(),
                credential_permissions: Default::default(),
                crew: vec![owing_tool("shell", "bash")],
            }],
        }),
        ..Default::default()
    };
    let convoy = admit(home, "convoy-scratch", spec, status, "policy-scratch").await;
    create_host_direct_kind(home, NAMESPACE, "policy-scratch", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    let vessel = launch_workspace(home, &convoy, "work").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&vessel).await.expect("deps should load");

    assert!(requested_checkouts(lease_engine).is_empty(), "a repositoryless vessel requests no checkout");
    assert!(requested_clones(lease_engine).is_empty(), "a repositoryless vessel requests no clone");
    assert!(requested_terminals(lease_engine).iter().any(|terminal| {
        terminal.cwd == "/Users/alice/dev/flotilla-repos"
            && matches!(&terminal.source, TerminalLaunchSource::Tool { command } if command == "bash")
    }));
}

#[tokio::test(start_paused = true)]
async fn host_direct_placement_is_not_refused_by_template_stance() {
    let home = &open_home();
    let lease_engine = engine(home);
    let convoy = admit_single_task(home, "convoy-contained", "implement", "policy-host").await;
    create_host_direct_kind(home, NAMESPACE, "policy-host", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    let workspace = launch_workspace(home, &convoy, "implement").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("deps should load");

    let reading = reading(lease_engine, &workspace.metadata.name);
    assert!(
        !matches!(reading, LifecycleReading::Retrying { .. } | LifecycleReading::Failed { .. } | LifecycleReading::GaveUp { .. }),
        "{reading:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn ready_vessel_records_requested_and_effective_stance() {
    let home = &open_home();
    let lease_engine = engine(home);
    let convoy = admit_single_task(home, "convoy-stance", "implement", "policy-stance").await;
    create_host_direct_kind(home, NAMESPACE, "policy-stance", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    let clone_name =
        format!("clone-{}", clone_key(&canonicalize_repo_url(REPO_URL).expect("repo canonicalization"), &host_direct_env_name()));
    create_ready_clone(&lease_engine.clones, &clone_name, REPO_URL, &host_direct_env_name(), "/tmp/clone");
    let checkout_path = "/Users/alice/dev/flotilla-repos/workspace-stance";
    create_ready_checkout(
        &lease_engine.checkouts,
        &convoy,
        ReadyCheckoutFixture::builder()
            .name(managed_checkout(home, &convoy, None).await)
            .env_ref(host_direct_env_name())
            .git_ref(GIT_REF.to_string())
            .path(checkout_path.to_string())
            .maybe_worktree(Some(worktree_checkout_spec(&host_direct_env_name(), GIT_REF, checkout_path, &clone_name)))
            .build(),
    );
    let workspace = launch_workspace(home, &convoy, "implement").await;
    create_running_terminal(lease_engine, &workspace.metadata.name, &host_direct_env_name(), "coder", "cargo test", checkout_path, "cleat")
        .await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("deps should load");

    assert!(matches!(reading(lease_engine, &workspace.metadata.name), LifecycleReading::Ready { .. }));
    let status = read_vessel(home, &workspace.metadata.name).await.status.expect("vessel status");
    assert_eq!(
        (status.configured_limits, status.requested_stance, status.effective_stance),
        (None, Some(Stance::Trusted), Some(Stance::Trusted))
    );
}

#[tokio::test(start_paused = true)]
async fn sequential_vessels_share_a_convoy_owned_worktree_checkout() {
    let home = &open_home();
    let lease_engine = engine(home);
    let (mut spec, mut status) = single_task_convoy(home, NAMESPACE, "implement", REPO_URL, GIT_REF).await;
    status.workflow_snapshot.as_mut().expect("workflow snapshot").vessels.push(VesselRequirement {
        needs: Default::default(),
        name: "review".to_string(),
        depends_on: vec!["implement".to_string()],
        repository_refs: None,
        credential_refs: Default::default(),
        credential_scopes: Default::default(),
        credential_permissions: Default::default(),
        crew: Vec::new(),
    });
    spec.change_request = Some(BoundChangeRequest {
        id: "1071".to_string(),
        repository_ref: spec.repositories[0].repo_ref.clone(),
        title: "Existing PR".to_string(),
    });
    let convoy = admit(home, "convoy-shared", spec, status, "policy-shared").await;
    create_host_direct_kind(home, NAMESPACE, "policy-shared", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    let clone_name =
        format!("clone-{}", clone_key(&canonicalize_repo_url(REPO_URL).expect("repo canonicalization"), &host_direct_env_name()));
    create_ready_clone(&lease_engine.clones, &clone_name, REPO_URL, &host_direct_env_name(), "/tmp/clone");
    let implement = launch_workspace(home, &convoy, "implement").await;
    let review = launch_workspace(home, &convoy, "review").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&implement).await.expect("implement dependencies");
    let requested = requested_checkouts(lease_engine);
    let checkout_name = managed_checkout(home, &convoy, None).await;
    let checkout = requested.get(&checkout_name).expect("first vessel should request the shared checkout");
    assert_eq!(checkout.holder, Some(CheckoutHolder::Convoy(convoy.clone())), "held for the convoy's launch, not the vessel");
    assert_eq!(requested.len(), 1);
    let launch = checkout.name.clone();
    lease_engine.checkouts.ready(&launch, None);

    reconciler.prepare(&review).await.expect("review dependencies");
    assert_eq!(
        requested_checkouts(lease_engine).get(&checkout_name).map(|record| record.name.as_str()),
        Some(launch.as_str()),
        "later vessels should reuse the convoy checkout"
    );

    // A removed worktree is lost; the next vessel pass requests the checkout's next launch.
    lease_engine.checkouts.finish(&launch, Ending::Lost(""));
    reconciler.prepare(&review).await.expect("gone checkout dependencies");
    let next = requested_checkouts(lease_engine).remove(&checkout_name).expect("requested again");
    assert_ne!(next.name, launch, "a lost checkout is requested as its next launch");
    assert!(!next.ended());
}

#[tokio::test(start_paused = true)]
async fn unrelated_convoys_with_the_same_branch_use_distinct_worktree_paths() {
    let home = &open_home();
    let lease_engine = engine(home);
    let one = admit_single_task(home, "convoy-one", "implement", "policy-shared-branch").await;
    let two = admit_single_task(home, "convoy-two", "implement", "policy-shared-branch").await;
    create_host_direct_kind(home, NAMESPACE, "policy-shared-branch", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    let clone_name =
        format!("clone-{}", clone_key(&canonicalize_repo_url(REPO_URL).expect("repo canonicalization"), &host_direct_env_name()));
    create_ready_clone(&lease_engine.clones, &clone_name, REPO_URL, &host_direct_env_name(), "/tmp/clone");
    let first = launch_workspace(home, &one, "implement").await;
    let second = launch_workspace(home, &two, "implement").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&first).await.expect("first dependencies");
    reconciler.prepare(&second).await.expect("second dependencies");
    let requested = requested_checkouts(lease_engine);
    let (one_checkout, two_checkout) = (managed_checkout(home, &one, None).await, managed_checkout(home, &two, None).await);
    let checkout_path = |checkout: &str| {
        requested.get(checkout).and_then(|record| record.path().map(str::to_string)).expect("convoy should request a checkout")
    };
    let first_path = checkout_path(&one_checkout);
    let second_path = checkout_path(&two_checkout);

    assert_eq!(first_path, format!("/Users/alice/dev/flotilla-repos/{}/flotilla.feat-task-provisioning", slug(&one)));
    assert_eq!(second_path, format!("/Users/alice/dev/flotilla-repos/{}/flotilla.feat-task-provisioning", slug(&two)));
    assert_ne!(first_path, second_path);
}

#[tokio::test(start_paused = true)]
async fn multi_repository_vessel_provisions_every_checkout_and_runs_crew_at_workspace_root() {
    let home = &open_home();
    let lease_engine = engine(home);
    let repository_specs = [
        RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("flotilla repository"),
        RepositorySpec::remote("https://github.com/flotilla-org/cleat").expect("cleat repository"),
    ];
    for repository in &repository_specs {
        ensure_repository(&*home.keyed::<Repository>(), NAMESPACE, &repository.key(), repository).await.expect("repository should create");
    }
    let spec = ConvoySpec {
        continuation: None,
        subjects: Vec::new(),
        role: String::new(),
        generation: 1,
        workflow_ref: "wf".to_string(),
        dispatching_principal_ref: Default::default(),
        inputs: BTreeMap::new(),
        placement_policy: None,
        repositories: vec![
            ConvoyRepositorySpec {
                url: "https://github.com/flotilla-org/cleat".to_string(),
                repo_ref: repository_specs[1].key(),
                source_ref: "main".to_string(),
                target_ref: "main".to_string(),
                workspace_slug: "cleat".to_string(),
                subpaths: Vec::new(),
            },
            ConvoyRepositorySpec {
                url: "https://github.com/flotilla-org/flotilla".to_string(),
                repo_ref: repository_specs[0].key(),
                source_ref: "main".to_string(),
                target_ref: "main".to_string(),
                workspace_slug: "flotilla".to_string(),
                subpaths: Vec::new(),
            },
        ],
        r#ref: Some("feature/multi".to_string()),
        project_ref: "flotilla-suite".to_string(),
        adopted_checkout_refs: BTreeMap::new(),
        issues: vec![
            ConvoyIssue {
                reference: IssueRef {
                    source: IssueSource { service: "https://github.com".into(), scope: "flotilla-org/flotilla".into() },
                    id: "732".into(),
                },
                repository_ref: Some(repository_specs[0].key()),
                snapshot: IssueSnapshot {
                    title: "Start convoy from an issue".into(),
                    body: Some("Persist this exact issue body.".into()),
                    state: IssueState::Open,
                    labels: vec!["enhancement".into()],
                    as_of: "2026-07-18T09:30:00Z".parse().expect("timestamp"),
                },
            },
            ConvoyIssue {
                reference: IssueRef {
                    source: IssueSource { service: "https://github.com".into(), scope: "flotilla-org/cleat".into() },
                    id: "733".into(),
                },
                repository_ref: None,
                snapshot: IssueSnapshot {
                    title: "Fix shared workflow setup".into(),
                    body: Some("This issue applies across the checked-out repositories.".into()),
                    state: IssueState::Open,
                    labels: vec!["enhancement".into()],
                    as_of: "2026-07-18T09:31:00Z".parse().expect("timestamp"),
                },
            },
        ],
        change_request: None,
        instruction: Some("Keep the public seam stable.".into()),
        promises: Vec::new(),
    };
    let status = ConvoyStatus {
        workflow_snapshot: Some(WorkflowSnapshot {
            cascade: None,
            stall_nudges: Default::default(),
            supervision: None,
            exit: None,
            turn_delivery: Default::default(),
            vessels: vec![VesselRequirement {
                needs: Default::default(),
                name: "implement".to_string(),
                depends_on: Vec::new(),
                repository_refs: None,
                credential_refs: Default::default(),
                credential_scopes: Default::default(),
                credential_permissions: Default::default(),
                crew: vec![CrewSpec::builder()
                    .role("coder".to_string())
                    .source(CrewSource::Agent {
                        selector: Selector::for_capability("coding"),
                        prompt: Some("Work across both repositories.".to_string()),
                        brief_template: None,
                    })
                    .build()],
            }],
        }),
        ..Default::default()
    };
    let convoy = admit(home, "convoy-multi", spec, status, "policy-multi").await;
    create_host_direct_kind(home, NAMESPACE, "policy-multi", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    for (repository, url) in [
        (&repository_specs[0], "https://github.com/flotilla-org/flotilla"),
        (&repository_specs[1], "https://github.com/flotilla-org/cleat"),
    ] {
        let clone_name = format!(
            "clone-{}",
            clone_key(
                match repository.identity() {
                    flotilla_resources::RepositoryIdentity::Remote { canonical_remote } => canonical_remote,
                    flotilla_resources::RepositoryIdentity::Forge { .. } =>
                        repository.live_remote().expect("forge Repository has a remote"),
                    flotilla_resources::RepositoryIdentity::Local { .. } => panic!("expected remote repository"),
                },
                &host_direct_env_name()
            )
        );
        create_ready_clone(&lease_engine.clones, &clone_name, url, &host_direct_env_name(), &format!("/clones/{}", repository.leaf_slug()));
    }
    let vessel = launch_workspace(home, &convoy, "implement").await;
    let reconciler = test_vessel_reconciler(home);
    let workspace = format!("/Users/alice/dev/flotilla-repos/{}/feature-multi", slug(&convoy));

    reconciler.prepare(&vessel).await.expect("deps should load");
    let requested = requested_checkouts(lease_engine);
    assert_eq!(
        requested.values().map(|record| record.path().expect("managed checkout path")).collect::<BTreeSet<_>>(),
        BTreeSet::from([format!("{workspace}/cleat").as_str(), format!("{workspace}/flotilla").as_str()])
    );
    for record in requested.values() {
        lease_engine.checkouts.ready(&record.name, None);
    }

    let current = read_vessel(home, &vessel.metadata.name).await;
    reconciler.prepare(&current).await.expect("deps should reload");
    assert!(requested_terminals(lease_engine).iter().any(|terminal| {
        matches!(
            terminal,
            TerminalRecord { cwd, source, .. }
                if *cwd == workspace
                    && matches!(source, TerminalLaunchSource::Agent { brief, .. }
                        if brief.path == ".flotilla/briefs/coder.md"
                            && brief.copies == [format!("{workspace}/cleat"), format!("{workspace}/flotilla")]
                            && brief.content.contains("https://github.com` / `flotilla-org/flotilla` / `732")
                            && brief.content.contains("https://github.com` / `flotilla-org/cleat` / `733")
                            && brief.content.contains("Snapshot as of `2026-07-18T09:30:00+00:00`")
                            && brief.content.contains("Persist this exact issue body.")
                            && brief.content.contains("This issue applies across the checked-out repositories.")
                            && brief.content.contains("Keep the public seam stable."))
        )
    }));

    let coder = requested_terminal(lease_engine, "coder").expect("coder requested");
    lease_engine.terminals.ready(&coder.name, "session-coder", &Default::default());
    let current = read_vessel(home, &vessel.metadata.name).await;
    reconciler.prepare(&current).await.expect("deps should reload");
    assert!(matches!(reading(lease_engine, &vessel.metadata.name), LifecycleReading::Ready { .. }));
    let status = read_vessel(home, &vessel.metadata.name).await.status.expect("vessel status");
    assert_eq!(status.checkout_refs.len(), 2);
}

/// A convoy over the flotilla and cleat `repositories`, declared at `home`, adopting `adopted`,
/// with one vessel `implement`.
async fn multi_repository_convoy(
    home: &EngineHome,
    repositories: &[RepositorySpec],
    adopted: BTreeMap<flotilla_resources::RepositoryKey, String>,
) -> (ConvoySpec, ConvoyStatus) {
    for repository in repositories {
        ensure_repository(&*home.keyed::<Repository>(), NAMESPACE, &repository.key(), repository).await.expect("repository should create");
    }
    let spec = ConvoySpec {
        continuation: None,
        subjects: Vec::new(),
        role: String::new(),
        generation: 1,
        workflow_ref: "wf".to_string(),
        dispatching_principal_ref: Default::default(),
        inputs: BTreeMap::new(),
        placement_policy: None,
        repositories: vec![
            ConvoyRepositorySpec {
                url: "https://github.com/flotilla-org/flotilla".to_string(),
                repo_ref: repositories[0].key(),
                source_ref: "main".to_string(),
                target_ref: "main".to_string(),
                workspace_slug: "flotilla".to_string(),
                subpaths: Vec::new(),
            },
            ConvoyRepositorySpec {
                url: "https://github.com/flotilla-org/cleat".to_string(),
                repo_ref: repositories[1].key(),
                source_ref: "main".to_string(),
                target_ref: "main".to_string(),
                workspace_slug: "cleat".to_string(),
                subpaths: Vec::new(),
            },
        ],
        r#ref: Some("feature/multi".to_string()),
        project_ref: "flotilla-suite".to_string(),
        adopted_checkout_refs: adopted,
        issues: Vec::new(),
        change_request: None,
        instruction: None,
        promises: Vec::new(),
    };
    let status = ConvoyStatus {
        workflow_snapshot: Some(WorkflowSnapshot {
            cascade: None,
            stall_nudges: Default::default(),
            supervision: None,
            exit: None,
            turn_delivery: Default::default(),
            vessels: vec![VesselRequirement {
                needs: Default::default(),
                name: "implement".to_string(),
                depends_on: Vec::new(),
                repository_refs: None,
                credential_refs: Default::default(),
                credential_scopes: Default::default(),
                credential_permissions: Default::default(),
                crew: vec![owing_tool("coder", "cargo test")],
            }],
        }),
        ..Default::default()
    };
    (spec, status)
}

#[tokio::test(start_paused = true)]
async fn multi_repository_docker_mounts_the_workspace_and_each_git_common_dir() {
    let home = &open_home();
    let lease_engine = engine(home);
    let repositories = [
        RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("flotilla repository"),
        RepositorySpec::remote("https://github.com/flotilla-org/cleat").expect("cleat repository"),
    ];
    // The convoy as admission hands it to the engine at `home`, its repositories declared there.
    async fn admit_at(
        home: &EngineHome,
        repositories: &[RepositorySpec],
        adopted: BTreeMap<flotilla_resources::RepositoryKey, String>,
    ) -> String {
        let (spec, status) = multi_repository_convoy(home, repositories, adopted).await;
        create_docker_kind(
            home,
            NAMESPACE,
            DockerKindFixture::builder()
                .name("policy-multi-docker".to_string())
                .host_ref(HOST_REF.to_string())
                .pool("cleat".to_string())
                .image("ghcr.io/flotilla/dev:latest".to_string())
                .build(),
        )
        .await;
        admit(home, "convoy-multi-docker", spec, status, "policy-multi-docker").await
    }
    let convoy = admit_at(home, &repositories, BTreeMap::new()).await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");

    // Each engine below holds both repositories' clones, which the checkouts name.
    let put_clones = |engine: &EngineFixture| {
        for slug in ["flotilla", "cleat"] {
            create_ready_clone(
                &engine.clones,
                &format!("clone-{slug}"),
                &format!("https://github.com/flotilla-org/{slug}"),
                &host_direct_env_name(),
                &format!("/Users/alice/dev/flotilla-repos/{slug}"),
            );
        }
    };
    // ... and both repositories' checkouts, held for the convoy and realised.
    let put_checkouts = |engine: &EngineFixture, convoy: &str, names: [String; 2]| {
        for ((repository, slug), name) in [(&repositories[0], "flotilla"), (&repositories[1], "cleat")].into_iter().zip(names) {
            let path = format!("/Users/alice/dev/flotilla-repos/workspace-multi-docker/{slug}");
            create_ready_checkout(
                &engine.checkouts,
                convoy,
                ReadyCheckoutFixture::builder()
                    .name(name)
                    .env_ref(host_direct_env_name())
                    .git_ref("feature/multi".to_string())
                    .path(path.clone())
                    .worktree(CheckoutWorktreeSpec {
                        repo_ref: repository.key(),
                        env_ref: host_direct_env_name(),
                        r#ref: "feature/multi".to_string(),
                        base_ref: Some("main".to_string()),
                        target_path: path,
                        clone_ref: format!("clone-{slug}"),
                    })
                    .build(),
            );
        }
    };
    put_clones(lease_engine);
    put_checkouts(lease_engine, &convoy, multi_checkouts(home, &convoy).await);
    let vessel = launch_workspace(home, &convoy, "implement").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&vessel).await.expect("deps should load");
    let docker = requested_docker(lease_engine, &vessel.metadata.name).expect("docker environment should be created");
    let mounts = docker.mounts.as_slice();
    assert_eq!(mounts.len(), 11);
    assert_eq!(mounts[0].source_path, format!("/Users/alice/dev/flotilla-repos/{}/feature-multi", slug(&convoy)));
    assert_eq!(mounts[0].target_path, "/workspace");
    assert_eq!(mounts[1].source_path, "/Users/alice/dev/flotilla-repos/cleat/.git");
    assert_eq!(mounts[1].target_path, "/Users/alice/dev/flotilla-repos/cleat/.git");
    for (clone, slice) in [("cleat", &mounts[1..6]), ("flotilla", &mounts[6..11])] {
        let common = format!("/Users/alice/dev/flotilla-repos/{clone}/.git");
        assert_eq!(slice[0].source_path, common);
        assert_eq!(slice[0].mode, flotilla_resources::EnvironmentMountMode::Rw);
        for (mount, name) in slice[1..].iter().zip(["config", "hooks", "worktrees"]) {
            assert_eq!(mount.source_path, format!("{common}/{name}"));
            assert_eq!(mount.target_path, mount.source_path);
            assert_eq!(mount.mode, flotilla_resources::EnvironmentMountMode::Ro);
        }
    }

    // #2682: writable exceptions are exactly the vessel's resolved admins;
    // all current and future siblings inherit the read-only parent.
    for slice in mounts[1..].as_chunks::<5>().0 {
        assert_eq!(slice[4].mode, flotilla_resources::EnvironmentMountMode::Rw);
        assert!(slice[4].source_path.starts_with(&format!("{}/worktrees/resolved-", slice[0].source_path)));
        assert_eq!(slice[4].target_path, slice[4].source_path);
    }

    // Removing or adding an own-admin overlay requires environment recreation;
    // no crew may be launched using the stale membership's writable grants.
    let docker = docker.clone();
    // A fleet roll leaves legacy mounts on a Ready vessel with running crews.
    // Report recreation without changing that phase or interrupting its session.
    // Each environment below is a fresh home's: an ended launch is never launched again.
    let mut legacy = docker.clone();
    legacy.mounts.retain(|mount| !mount.source_path.contains("/worktrees"));
    let legacy_home = &open_home();
    let legacy_engine = engine(legacy_home);
    let convoy = admit_at(legacy_home, &repositories, BTreeMap::new()).await;
    create_ready_host_direct_environment(&legacy_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    put_clones(legacy_engine);
    put_checkouts(legacy_engine, &convoy, multi_checkouts(legacy_home, &convoy).await);
    let reconciler = test_vessel_reconciler(legacy_home);
    let running = legacy_engine.vessels.request(&convoy, "implement", HOST_REF);
    let environment = create_ready_docker_environment(&legacy_engine.environments, &launch_environment(&running), legacy);
    legacy_engine.vessels.ready(&running, &environment.name);
    create_running_terminal(legacy_engine, &running, &environment.name, "coder", "codex", "/workspace", "cleat").await;
    let session = requested_terminal(legacy_engine, "coder").expect("running crew");
    let before = reading(legacy_engine, &running);
    let running = read_vessel(legacy_home, &running).await;
    reconciler.prepare(&running).await.expect("legacy rollout");
    assert_eq!(requested_terminals(legacy_engine), vec![session.clone()], "rollout must not interrupt or launch crews");
    // The recreation it waits for is no longer written to the vessel's status (#3108): the launch stays as it was.
    assert_eq!(reading(legacy_engine, &running.metadata.name), before);

    let mut stale = docker.clone();
    stale.mounts.pop();
    let stale_home = &open_home();
    let stale_engine = engine(stale_home);
    let convoy = admit_at(stale_home, &repositories, BTreeMap::new()).await;
    create_ready_host_direct_environment(&stale_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    put_clones(stale_engine);
    put_checkouts(stale_engine, &convoy, multi_checkouts(stale_home, &convoy).await);
    let reconciler = test_vessel_reconciler(stale_home);
    let stale_vessel = stale_engine.vessels.request(&convoy, "implement", HOST_REF);
    create_ready_docker_environment(&stale_engine.environments, &launch_environment(&stale_vessel), stale);
    let stale_vessel = read_vessel(stale_home, &stale_vessel).await;
    reconciler.prepare(&stale_vessel).await.expect("stale environment");
    assert!(requested_terminals(stale_engine).is_empty(), "stale overlays must not launch crews");
    // Waiting to recreate the environment is no longer written to the vessel's status (#3108): it stays unrealised.
    assert_eq!(reading(stale_engine, &stale_vessel.metadata.name), LifecycleReading::InProgress);
    let mut reordered = docker;
    reordered.mounts.reverse();
    reordered.mounts.push(flotilla_resources::EnvironmentMount {
        source_path: "/policy/cache".into(),
        target_path: "/cache".into(),
        mode: flotilla_resources::EnvironmentMountMode::Rw,
    });
    let reordered_home = &open_home();
    let reordered_engine = engine(reordered_home);
    let convoy = admit_at(reordered_home, &repositories, BTreeMap::new()).await;
    create_ready_host_direct_environment(&reordered_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    put_clones(reordered_engine);
    put_checkouts(reordered_engine, &convoy, multi_checkouts(reordered_home, &convoy).await);
    let reconciler = test_vessel_reconciler(reordered_home);
    let reordered_vessel = reordered_engine.vessels.request(&convoy, "implement", HOST_REF);
    create_ready_docker_environment(&reordered_engine.environments, &launch_environment(&reordered_vessel), reordered);
    let reordered_vessel = read_vessel(reordered_home, &reordered_vessel).await;
    reconciler.prepare(&reordered_vessel).await.expect("matching membership");
    assert!(!requested_terminals(reordered_engine).is_empty(), "matching overlays allow crew launch");

    // A convoy that adopts a checkout for one of its repositories cannot run a multi-repository vessel.
    let mixed_home = &open_home();
    let mixed_engine = engine(mixed_home);
    let convoy = admit_at(
        mixed_home,
        &repositories,
        BTreeMap::from([(repositories[0].key(), "checkout-workspace-multi-docker-flotilla".to_string())]),
    )
    .await;
    let reconciler = test_vessel_reconciler(mixed_home);
    let mixed = mixed_engine.vessels.request(&convoy, "implement", HOST_REF);
    let mixed = read_vessel(mixed_home, &mixed).await;
    reconciler.prepare(&mixed).await.expect("mixed deps should load");
    assert_eq!(failure(mixed_engine, &mixed.metadata.name), "adopted checkouts are not supported for multi-repository vessel workspaces");
}

#[tokio::test(start_paused = true)]
async fn vessel_repository_scope_narrows_a_multi_repository_convoy() {
    let home = &open_home();
    let lease_engine = engine(home);
    let flotilla = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("flotilla repository");
    let cleat = RepositorySpec::remote("https://github.com/flotilla-org/cleat").expect("cleat repository");
    // The convoy as admission hands it to the engine at `home`, its repositories declared there.
    async fn admit_at(
        home: &EngineHome,
        (flotilla, cleat): (&RepositorySpec, &RepositorySpec),
        adopted: BTreeMap<flotilla_resources::RepositoryKey, String>,
    ) -> String {
        for repository in [flotilla, cleat] {
            ensure_repository(&*home.keyed::<Repository>(), NAMESPACE, &repository.key(), repository)
                .await
                .expect("repository should create");
        }
        let spec = ConvoySpec {
            continuation: None,
            subjects: Vec::new(),
            role: String::new(),
            generation: 1,
            workflow_ref: "wf".to_string(),
            dispatching_principal_ref: Default::default(),
            inputs: BTreeMap::new(),
            placement_policy: None,
            repositories: vec![
                ConvoyRepositorySpec {
                    url: "https://github.com/flotilla-org/cleat".to_string(),
                    repo_ref: cleat.key(),
                    source_ref: "main".to_string(),
                    target_ref: "main".to_string(),
                    workspace_slug: "cleat".to_string(),
                    subpaths: Vec::new(),
                },
                ConvoyRepositorySpec {
                    url: "https://github.com/flotilla-org/flotilla".to_string(),
                    repo_ref: flotilla.key(),
                    source_ref: "main".to_string(),
                    target_ref: "main".to_string(),
                    workspace_slug: "flotilla".to_string(),
                    subpaths: Vec::new(),
                },
            ],
            r#ref: Some("feature/scoped".to_string()),
            project_ref: "flotilla-suite".to_string(),
            adopted_checkout_refs: adopted,
            issues: Vec::new(),
            change_request: None,
            instruction: None,
            promises: Vec::new(),
        };
        let status = ConvoyStatus {
            workflow_snapshot: Some(WorkflowSnapshot {
                cascade: None,
                stall_nudges: Default::default(),
                supervision: None,
                exit: None,
                turn_delivery: Default::default(),
                vessels: vec![VesselRequirement {
                    needs: Default::default(),
                    name: "implement".to_string(),
                    depends_on: Vec::new(),
                    repository_refs: Some(vec![cleat.key()]),
                    credential_refs: Default::default(),
                    credential_scopes: Default::default(),
                    credential_permissions: Default::default(),
                    crew: vec![owing_tool("coder", "cargo test")],
                }],
            }),
            ..Default::default()
        };
        create_host_direct_kind(home, NAMESPACE, "policy-scoped", HOST_REF, "cleat").await;
        admit(home, "convoy-scoped", spec, status, "policy-scoped").await
    }
    let convoy = admit_at(home, (&flotilla, &cleat), BTreeMap::new()).await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    let vessel = launch_workspace(home, &convoy, "implement").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&vessel).await.expect("deps should load");
    let clone = requested_clones(lease_engine).into_iter().next().expect("scoped repository clone should be requested").spec;
    assert_eq!(clone.path, "/Users/alice/dev/flotilla-repos/cleat");
    let requested = requested_checkouts(lease_engine);
    let scoped = managed_checkout(home, &convoy, Some("cleat")).await;
    assert_eq!(requested.keys().collect::<Vec<_>>(), [&scoped], "only the scoped checkout is requested");
    let checkout = &requested[&scoped].spec;
    assert_eq!(checkout.repo_ref(), &cleat.key());
    let target = format!("/Users/alice/dev/flotilla-repos/{}/feature-scoped/cleat", slug(&convoy));
    assert_eq!(checkout.target_path(), Some(target.as_str()));

    // A convoy adopting a checkout for the scoped repository runs its next launch in it.
    let adopted_home = &open_home();
    let adopted_engine = engine(adopted_home);
    create_ready_host_direct_environment(&adopted_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    let adopted_path = "/Users/alice/dev/cleat-existing";
    adopted_engine.checkouts.put_ready(
        "adopted-cleat-scoped",
        &CheckoutSpec::Observed(ObservedCheckoutSpec {
            r#ref: "feature/scoped".to_string(),
            path: adopted_path.to_string(),
            repo_ref: cleat.key(),
            host_ref: HOST_REF.to_string(),
            is_main: false,
        }),
        None,
    );
    let convoy = admit_at(adopted_home, (&flotilla, &cleat), BTreeMap::from([(cleat.key(), "adopted-cleat-scoped".to_string())])).await;
    let adopted_vessel = adopted_engine.vessels.request(&convoy, "implement", HOST_REF);
    let adopted_vessel = read_vessel(adopted_home, &adopted_vessel).await;
    assert_eq!(adopted_vessel.spec.adopted_checkout_refs, BTreeMap::from([(cleat.key(), "adopted-cleat-scoped".to_string())]));

    let checkouts = requested_checkouts(adopted_engine);
    let reconciler = test_vessel_reconciler(adopted_home);
    reconciler.prepare(&adopted_vessel).await.expect("adopted deps should load");
    assert_eq!(requested_checkouts(adopted_engine), checkouts, "an adopted checkout requests no checkout");
    assert!(requested_clones(adopted_engine).is_empty(), "an adopted checkout requests no clone");
    assert!(matches!(reading(adopted_engine, &adopted_vessel.metadata.name), LifecycleReading::Ready { .. }));
}

#[tokio::test(start_paused = true)]
async fn contained_requirement_runs_in_contained_docker_placement() {
    let home = &open_home();
    let lease_engine = engine(home);
    let convoy = admit_single_task(home, "convoy-docker-stance", "implement", "kind-docker-stance").await;
    create_docker_kind(
        home,
        NAMESPACE,
        DockerKindFixture::builder()
            .name("kind-docker-stance".to_string())
            .host_ref(HOST_REF.to_string())
            .pool("cleat".to_string())
            .image("ghcr.io/flotilla/dev:latest".to_string())
            .build(),
    )
    .await;
    let workspace = launch_workspace(home, &convoy, "implement").await;
    let launch = workspace.metadata.name.clone();
    create_ready_host_worktree(home, &convoy, &launch).await;
    let environment_ref = launch_environment(&launch);
    create_ready_docker_environment(&lease_engine.environments, &environment_ref, docker_worktree_environment(&launch, Default::default()));
    create_running_terminal(lease_engine, &launch, &environment_ref, "coder", "cargo test", "/workspace", "cleat").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("deps should load");

    assert!(matches!(reading(lease_engine, &launch), LifecycleReading::Ready { .. }));
    let status = read_vessel(home, &launch).await.status.expect("vessel status");
    assert_eq!((status.requested_stance, status.effective_stance), (Some(Stance::Contained), Some(Stance::Contained)));
    assert_eq!(status.image_ref.as_deref(), Some("ghcr.io/flotilla/dev:latest"));
    assert_eq!(status.local_image_id.as_deref(), Some("sha256:test-image"));
}

// The created environment takes the constant pull policy and is pinned to the
// provider instance admission froze into the placement decision.
#[tokio::test(start_paused = true)]
async fn docker_kind_environment_uses_constant_pull_policy_and_decided_instance() {
    let home = &open_home();
    let (spec, mut status) = single_task_convoy(home, NAMESPACE, "implement", REPO_URL, GIT_REF).await;
    status.placement_decision = Some(PlacementDecision {
        provider_instance: Some("rootless".to_string()),
        provider_workspace_root: None,
        provider_storage_host: None,
        provider_capture: None,
        minimal_alternatives: Vec::new(),
        escalation_reason: None,
        kind: "kind-decided".to_string(),
        target_host: PlacementTargetHost { reference: CanonicalHostId::resolved(HOST_REF), display_name: HOST_REF.to_string() },
        refused_candidates: Vec::new(),
        viable_not_selected: Vec::new(),
        allocation: None,
    });
    let convoy = admit(home, "convoy-decided", spec, status, "kind-decided").await;
    create_docker_kind(
        home,
        NAMESPACE,
        DockerKindFixture::builder()
            .name("kind-decided".to_string())
            .host_ref(HOST_REF.to_string())
            .pool("cleat".to_string())
            .image("flotilla-dev-env:latest".to_string())
            .build(),
    )
    .await;
    let vessel = launch_workspace(home, &convoy, "implement").await;
    create_ready_host_worktree(home, &convoy, &vessel.metadata.name).await;

    let environment = created_docker_environment(home, &vessel).await;
    assert_eq!(environment, ("rootless".to_string(), "flotilla-dev-env:latest".to_string(), DockerImagePullPolicy::Always));
}

// #4165: a cloud vessel clones into a directory of its own below its provider's
// workspace root, since vessels on the host's filesystem (drydock's `local`)
// share that root. One already cloned at the root itself keeps its checkout
// there, and its crew runs where the checkout is recorded. Its checkout carries
// the grants covering its repository (#4218).
#[tokio::test(start_paused = true)]
async fn a_cloud_vessel_clones_below_the_workspace_root_and_crews_run_at_the_recorded_checkout() {
    let home = &open_home();
    let lease_engine = engine(home);
    let (spec, mut status) = single_task_convoy(home, NAMESPACE, "implement", REPO_URL, GIT_REF).await;
    // #4218: the vessel holds a grant for this repository and one for another.
    let repository = spec.repositories[0].repo_ref.clone();
    let other = flotilla_resources::RepositoryKey("other".to_string());
    let requirement = &mut status.workflow_snapshot.as_mut().expect("workflow snapshot").vessels[0];
    requirement.credential_refs = BTreeSet::from(["lab-forge".to_string(), "other-forge".to_string()]);
    requirement.credential_scopes = BTreeMap::from([
        ("lab-forge".to_string(), BTreeSet::from([repository.clone(), other.clone()])),
        ("other-forge".to_string(), BTreeSet::from([other.clone()])),
    ]);
    status.placement_decision = Some(PlacementDecision {
        provider_instance: Some("local".to_string()),
        provider_workspace_root: Some("/vessels".to_string()),
        provider_storage_host: None,
        provider_capture: None,
        minimal_alternatives: Vec::new(),
        escalation_reason: None,
        kind: "kind-cloud".to_string(),
        target_host: PlacementTargetHost { reference: CanonicalHostId::resolved(HOST_REF), display_name: HOST_REF.to_string() },
        refused_candidates: Vec::new(),
        viable_not_selected: Vec::new(),
        allocation: None,
    });
    let convoy = admit(home, "convoy-cloud", spec, status, "kind-cloud").await;
    let image = format!("crew@sha256:{}", "a".repeat(64));
    create_kind(
        home,
        NAMESPACE,
        "kind-cloud",
        FulfilmentKindSpec::builder()
            .host_ref(String::new())
            .pool("cleat".to_string())
            .realisation(drydock_realisation(Some(image.clone().into())))
            .build(),
    )
    .await;
    let vessel = launch_workspace(home, &convoy, "implement").await;
    let launch = vessel.metadata.name.clone();
    lease_engine.environments.put_ready(
        &launch_environment(&launch),
        &EnvironmentSpec {
            provider_address: Some("account:local/provider:local".parse().expect("address")),
            cloud_sandbox: Some(flotilla_resources::CloudSandboxEnvironmentSpec {
                image: image.clone(),
                image_build_ref: None,
                size: drydock_size(),
                lifetime_cap_seconds: None,
                mounts: Vec::new(),
                user: None,
                probe_needs: Default::default(),
                env: Default::default(),
                capture: None,
            }),
            ..Default::default()
        },
        Some(&launch),
        "sandbox-workspace-cloud",
        flotilla_resources::environment_records::LaunchFacts {
            image_ref: Some(image),
            local_image_id: Some(format!("sha256:{}", "a".repeat(64))),
            ..Default::default()
        },
    );

    let reconciler = test_vessel_reconciler(home);
    let reconcile = |vessel| {
        let reconciler = &reconciler;
        async move {
            reconciler.prepare(vessel).await.expect("deps should load");
        }
    };
    reconcile(&vessel).await;
    let requested = requested_checkouts(lease_engine);
    let (name, checkout) = requested
        .iter()
        .find_map(|(name, record)| match &record.spec {
            CheckoutSpec::FreshClone(spec) => Some((name.clone(), spec.clone())),
            _ => None,
        })
        .expect("a fresh clone should be requested");
    assert_eq!(checkout.target_path, format!("/vessels/{}", launch.replace('#', "-")));
    // The clone's grants are its holder convoy's to supply (#4218): the daemon's holder inputs
    // give a fresh clone the grants of the vessel whose environment it is cloned into.
    let _ = (repository, other);

    // The checkout was recorded at the root itself, by an earlier layout: that launch is the one
    // the engine holds now.
    lease_engine.checkouts.finish(&requested[&name].name, Ending::Released);
    create_ready_checkout(
        &lease_engine.checkouts,
        &convoy,
        ReadyCheckoutFixture::builder()
            .name(name)
            .env_ref(launch_environment(&launch))
            .git_ref(GIT_REF.to_string())
            .path("/vessels".to_string())
            .fresh_clone(flotilla_resources::FreshCloneCheckoutSpec { target_path: "/vessels".to_string(), ..checkout })
            .build(),
    );
    reconcile(&vessel).await;
    let cwd =
        requested_terminals(lease_engine).into_iter().map(|terminal| terminal.cwd).next().expect("a terminal session should be requested");
    assert_eq!(cwd, "/vessels");
}

fn drydock_size() -> flotilla_resources::CloudSandboxSize {
    flotilla_resources::CloudSandboxSize { cpus: 2, memory_bytes: 4 << 30, disk_bytes: None }
}

fn drydock_realisation(image: Option<flotilla_resources::PlacementImageSource>) -> FulfilmentRealisation {
    let drydock = flotilla_resources::PublicationId { scope: "drydock:lab".into(), name: "drydock/api".into() };
    FulfilmentRealisation::Drydock { drydock, provider: "feta-docker".into(), image, size: drydock_size() }
}

/// The vessel of convoy `convoy`, admitted with `spec` and `status` on a drydock kind whose
/// provider stores on `storage_host`; an adopted checkout is [`ADOPTED_WORKTREE`], ready here.
async fn drydock_vessel(
    home: &EngineHome,
    convoy: &str,
    (spec, mut status): (ConvoySpec, ConvoyStatus),
    storage_host: &str,
) -> ResourceObject<Vessel> {
    let lease_engine = engine(home);
    status.placement_decision = Some(PlacementDecision {
        provider_instance: Some("feta-docker".to_string()),
        provider_workspace_root: Some("/workspace".to_string()),
        provider_storage_host: Some(storage_host.to_string()),
        provider_capture: None,
        minimal_alternatives: Vec::new(),
        escalation_reason: None,
        kind: "kind-drydock".to_string(),
        target_host: PlacementTargetHost { reference: CanonicalHostId::resolved(HOST_REF), display_name: HOST_REF.to_string() },
        refused_candidates: Vec::new(),
        viable_not_selected: Vec::new(),
        allocation: None,
    });
    let adopted = spec.adopted_checkout_refs.iter().next().map(|(repo_ref, checkout)| (repo_ref.clone(), checkout.clone()));
    let mut annotations = vec![(PLACEMENT_SNAPSHOT_ANNOTATION, "kind-drydock".to_string())];
    if let Some((repo_ref, _)) = &adopted {
        let worktree = ObservedCheckoutSpec {
            r#ref: GIT_REF.to_string(),
            path: ADOPTED_WORKTREE.to_string(),
            repo_ref: repo_ref.clone(),
            host_ref: HOST_REF.to_string(),
            is_main: false,
        };
        annotations.push((flotilla_resources::ADOPTED_CHECKOUT_ANNOTATION, serde_json::to_string(&worktree).expect("adopted checkout")));
    }
    let annotations = annotations.iter().map(|(key, value)| (*key, value.as_str())).collect::<Vec<_>>();
    let convoy = admit_annotated(home, convoy, spec, status, &annotations).await;
    let image = format!("crew@sha256:{}", "a".repeat(64));
    let kind = FulfilmentKindSpec::builder()
        .host_ref(String::new())
        .pool("cleat".to_string())
        .realisation(drydock_realisation(Some(image.into())))
        .build();
    create_kind(home, NAMESPACE, "kind-drydock", kind).await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    if let Some((_, checkout)) = &adopted {
        create_ready_adopted_checkout(lease_engine, checkout, ADOPTED_WORKTREE);
    }
    launch_workspace(home, &convoy, "implement").await
}

/// Plans `vessel` again, as its next wake does.
async fn replan(home: &EngineHome, vessel: &ResourceObject<Vessel>) {
    let current = read_vessel(home, &vessel.metadata.name).await;
    test_vessel_reconciler(home).prepare(&current).await.expect("deps should load");
}

/// The path of the checkout `vessel` clones in itself, if it clones one.
fn cloned_path(engine: &EngineFixture) -> Option<String> {
    requested_checkouts(engine).into_values().find_map(|checkout| match checkout.spec {
        CheckoutSpec::FreshClone(spec) => Some(spec.target_path),
        _ => None,
    })
}

fn at_its_own_path(path: &str, mode: flotilla_resources::EnvironmentMountMode) -> flotilla_resources::EnvironmentMount {
    flotilla_resources::EnvironmentMount { source_path: path.to_string(), target_path: path.to_string(), mode }
}

// A multi-repository drydock vessel whose provider stores on its placement host works in
// checkouts made there as for a Docker vessel, mounted each at its own path with its main
// repository's Git directory, and runs as their owner.
#[tokio::test(start_paused = true)]
async fn a_drydock_vessel_on_its_providers_storage_host_mounts_host_checkouts() {
    use flotilla_resources::EnvironmentMountMode::{Ro, Rw};
    let home = &open_home();
    let lease_engine = engine(home);
    let repositories = [
        RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("flotilla repository"),
        RepositorySpec::remote("https://github.com/flotilla-org/cleat").expect("cleat repository"),
    ];
    let convoy = multi_repository_convoy(home, &repositories, BTreeMap::new()).await;
    let vessel = drydock_vessel(home, "convoy-multi-drydock", convoy, HOST_REF).await;
    replan(home, &vessel).await;
    let workspace = format!("/Users/alice/dev/flotilla-repos/{}/feature-multi", slug(&vessel.spec.convoy_ref));
    let requested = requested_checkouts(lease_engine);
    let targets = requested
        .values()
        .map(|checkout| match &checkout.spec {
            CheckoutSpec::Worktree(spec) if spec.env_ref == host_direct_env_name() => spec.target_path.clone(),
            other => panic!("a host worktree: {other:?}"),
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(targets, BTreeSet::from([format!("{workspace}/cleat"), format!("{workspace}/flotilla")]));
    assert!(requested_environment(lease_engine, &vessel.metadata.name).is_none(), "its checkouts come first");

    for checkout in requested.values() {
        lease_engine.checkouts.ready(&checkout.name, None);
    }
    replan(home, &vessel).await;
    let environment = requested_environment(lease_engine, &vessel.metadata.name).expect("a drydock environment");
    let drydock = environment.spec.cloud_sandbox.expect("a drydock environment");
    let mut expected = vec![at_its_own_path(&workspace, Rw)];
    for clone in ["cleat", "flotilla"] {
        let common = format!("/Users/alice/dev/flotilla-repos/{clone}/.git");
        expected.push(at_its_own_path(&common, Rw));
        expected.extend(["config", "hooks", "worktrees"].map(|name| at_its_own_path(&format!("{common}/{name}"), Ro)));
        expected.push(at_its_own_path(&format!("{common}/worktrees/resolved-{clone}"), Rw));
    }
    assert_eq!(drydock.mounts, expected);
    assert_eq!(drydock.user, Some(WORKTREE_OWNER));
    assert!(cloned_path(lease_engine).is_none());
}

// A drydock vessel adopting a host worktree on its provider's storage host mounts that worktree
// and its main repository's Git directory, each at its own path, and runs as the worktree's
// owner. It clones nothing.
#[tokio::test(start_paused = true)]
async fn a_drydock_vessel_mounts_its_adopted_worktree_where_its_provider_stores_on_that_host() {
    use flotilla_resources::EnvironmentMountMode::{Ro, Rw};
    let home = &open_home();
    let adopted = BTreeMap::from([(repo_ref(), "adopted-checkout-convoy-mounted".to_string())]);
    let vessel = drydock_vessel(home, "convoy-mounted", adopting(home, "implement", adopted).await, HOST_REF).await;
    replan(home, &vessel).await;
    let environment = requested_environment(engine(home), &vessel.metadata.name).expect("a drydock environment");
    let drydock = environment.spec.cloud_sandbox.expect("a drydock environment");
    let mut expected = vec![at_its_own_path(ADOPTED_WORKTREE, Rw), at_its_own_path(ADOPTED_MAIN_GIT, Rw)];
    expected.extend(["config", "hooks", "worktrees"].map(|name| at_its_own_path(&format!("{ADOPTED_MAIN_GIT}/{name}"), Ro)));
    expected.push(at_its_own_path(&format!("{ADOPTED_MAIN_GIT}/worktrees/flotilla-existing"), Rw));
    assert_eq!(drydock.mounts, expected);
    assert_eq!(drydock.user, Some(WORKTREE_OWNER));
    assert_eq!(drydock.size, drydock_size());
    assert!(cloned_path(engine(home)).is_none());
}

/// Marks `vessel`'s requested drydock environment ready, its provider having mounted `mounted`.
fn drydock_environment_ready(engine: &EngineFixture, vessel: &ResourceObject<Vessel>, mounted: Vec<String>) {
    let environment = requested_environment(engine, &vessel.metadata.name).expect("a drydock environment");
    let image = environment.spec.cloud_sandbox.as_ref().expect("a drydock environment").image.clone();
    let descriptor = flotilla_resources::EnvironmentProviderDescriptor {
        instance: "feta-docker".to_string(),
        kind: flotilla_protocol::provider::ProviderKind::new(flotilla_protocol::provider::EnvironmentClass::CloudSandbox, "docker_engine"),
        image_digest: image.clone(),
        host_version: "1".to_string(),
        module_version: None,
        capabilities: Default::default(),
        agent_connection: None,
        mounted,
    };
    engine.environments.ready(
        &environment.name,
        "sandbox",
        flotilla_resources::environment_records::LaunchFacts {
            image_ref: Some(image),
            local_image_id: Some(format!("sha256:{}", "a".repeat(64))),
            provider_descriptor: Some(descriptor),
            ..Default::default()
        },
    );
}

// A drydock vessel whose provider stores on another host clones in the vessel, even the
// repository its convoy adopted a host worktree of: it mounts nothing and runs as its agent does.
#[tokio::test(start_paused = true)]
async fn a_drydock_vessel_whose_provider_stores_elsewhere_clones() {
    let home = &open_home();
    let adopted = BTreeMap::from([(repo_ref(), "adopted-checkout-convoy-cloned".to_string())]);
    let vessel = drydock_vessel(home, "convoy-cloned", adopting(home, "implement", adopted).await, "elsewhere").await;
    replan(home, &vessel).await;
    let environment = requested_environment(engine(home), &vessel.metadata.name).expect("a drydock environment");
    let drydock = environment.spec.cloud_sandbox.clone().expect("a drydock environment");
    assert!(drydock.mounts.is_empty() && drydock.user.is_none(), "{drydock:?}");
    drydock_environment_ready(engine(home), &vessel, Vec::new());
    replan(home, &vessel).await;
    assert_eq!(cloned_path(engine(home)), Some(format!("/workspace/{}", vessel.metadata.name.replace('#', "-"))));
}

// A drydock vessel whose provider made its environment without the host checkouts it asked to
// mount, as when it cannot run as their owner, clones in the vessel instead.
#[tokio::test(start_paused = true)]
async fn a_drydock_vessel_whose_provider_did_not_mount_its_checkouts_clones() {
    let home = &open_home();
    let lease_engine = engine(home);
    let vessel = drydock_vessel(home, "convoy-unmounted", adopting(home, "implement", BTreeMap::new()).await, HOST_REF).await;
    replan(home, &vessel).await;
    for checkout in requested_checkouts(lease_engine).values() {
        lease_engine.checkouts.ready(&checkout.name, None);
    }
    replan(home, &vessel).await;
    let environment = requested_environment(lease_engine, &vessel.metadata.name).expect("a drydock environment");
    assert!(!environment.spec.cloud_sandbox.expect("a drydock environment").mounts.is_empty(), "it asks to mount its checkout");
    drydock_environment_ready(lease_engine, &vessel, Vec::new());
    replan(home, &vessel).await;
    assert_eq!(cloned_path(lease_engine), Some(format!("/workspace/{}", vessel.metadata.name.replace('#', "-"))));
}

// Discovery offers the canary adapter only where a vessel's environment enables it.
#[rstest]
#[case::canary("fleet-canary", Some("1"))]
#[case::ordinary("claude-code", None)]
#[tokio::test(start_paused = true)]
async fn docker_environment_enables_the_adapters_its_crew_requires(#[case] adapter: &str, #[case] enabled: Option<&str>) {
    let home = &open_home();
    let lease_engine = engine(home);
    let (spec, mut status) = single_task_convoy(home, NAMESPACE, "implement", REPO_URL, GIT_REF).await;
    status.workflow_snapshot.as_mut().expect("workflow snapshot").vessels[0].crew = vec![CrewSpec::builder()
        .role("probe".to_string())
        .source(CrewSource::Agent {
            selector: Selector { adapter: Some(adapter.to_string()), ..Selector::for_capability("code") },
            prompt: None,
            brief_template: None,
        })
        .build()];
    let convoy = admit(home, "convoy-adapter", spec, status, "kind-adapter").await;
    create_docker_kind(
        home,
        NAMESPACE,
        DockerKindFixture::builder()
            .name("kind-adapter".to_string())
            .host_ref(HOST_REF.to_string())
            .pool("cleat".to_string())
            .image("flotilla-dev-env:latest".to_string())
            .build(),
    )
    .await;
    let vessel = launch_workspace(home, &convoy, "implement").await;
    create_ready_host_worktree(home, &convoy, &vessel.metadata.name).await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&vessel).await.expect("deps should load");
    let docker = requested_docker(lease_engine, &vessel.metadata.name).expect("docker environment should be created");
    assert_eq!(docker.required_agent_adapters, BTreeSet::from([adapter.to_string()]));
    assert_eq!(docker.env.get("FLOTILLA_FLEET_CANARY").map(String::as_str), enabled);
}

/// The provider instance, image and pull policy of the container environment `vessel` requests.
async fn created_docker_environment(home: &EngineHome, vessel: &ResourceObject<Vessel>) -> (String, String, DockerImagePullPolicy) {
    let lease_engine = engine(home);
    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(vessel).await.expect("deps should load");
    let environment = requested_environment(lease_engine, &vessel.metadata.name).expect("docker environment should be created");
    // The provider instance is the provider its address names on the host.
    let instance = environment
        .spec
        .provider_address
        .as_ref()
        .and_then(|address| address.to_string().rsplit_once("/provider:").map(|(_, provider)| provider.to_owned()))
        .unwrap_or_default();
    let docker = environment.spec.docker.expect("docker environment");
    (instance, docker.image, docker.pull_policy)
}

#[tokio::test(start_paused = true)]
async fn missing_fulfilment_kind_marks_workspace_failed() {
    let home = &open_home();
    let lease_engine = engine(home);
    let convoy = admit_single_task(home, "convoy-a", "implement", "kind-missing").await;
    let workspace = launch_workspace(home, &convoy, "implement").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("deps should load");

    assert!(failure(lease_engine, &workspace.metadata.name).contains("fulfilment kind kind-missing not found"));
}

#[tokio::test(start_paused = true)]
async fn reuses_existing_clone_by_deterministic_name() {
    let home = &open_home();
    let lease_engine = engine(home);
    let convoy = admit_single_task(home, "convoy-b", "implement", "policy-a").await;
    create_host_direct_kind(home, NAMESPACE, "policy-a", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");

    let canonical_repo = canonicalize_repo_url(REPO_URL).expect("repo canonicalization");
    let clone_name = format!("clone-{}", clone_key(&canonical_repo, &host_direct_env_name()));
    let launch =
        create_ready_clone(&lease_engine.clones, &clone_name, REPO_URL, &host_direct_env_name(), "/Users/alice/dev/flotilla-repos/clone");
    let workspace = launch_workspace(home, &convoy, "implement").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("deps should load");

    assert_eq!(requested_clones(lease_engine).len(), 1, "the ready clone is reused, not requested again");
    assert!(requested_checkouts(lease_engine).values().any(|record| matches!(
        &record.spec,
        CheckoutSpec::Worktree(worktree) if worktree.clone_ref == launch && worktree.base_ref.as_deref() == Some(GIT_REF)
    )));
}

#[tokio::test(start_paused = true)]
// Contained worktrees receive tracking defaults while the shared config and hooks stay read-only.
async fn docker_worktree_waits_for_checkout_before_creating_environment() {
    let home = &open_home();
    let lease_engine = engine(home);
    let convoy = admit_single_task(home, "convoy-c", "implement", "policy-worktree").await;
    create_docker_kind(
        home,
        NAMESPACE,
        DockerKindFixture::builder()
            .name("policy-worktree".to_string())
            .host_ref(HOST_REF.to_string())
            .pool("cleat".to_string())
            .image("ghcr.io/flotilla/dev:latest".to_string())
            .build(),
    )
    .await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");

    let canonical_repo = canonicalize_repo_url(REPO_URL).expect("repo canonicalization");
    let clone_name = format!("clone-{}", clone_key(&canonical_repo, &host_direct_env_name()));
    create_ready_clone(&lease_engine.clones, &clone_name, REPO_URL, &host_direct_env_name(), "/Users/alice/dev/flotilla-repos/clone");
    let workspace = launch_workspace(home, &convoy, "implement").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("deps should load");
    let requested = requested_checkouts(lease_engine);
    let checkout_name = managed_checkout(home, &convoy, None).await;
    assert!(requested.contains_key(&checkout_name), "the checkout is requested first");
    assert!(requested_environment(lease_engine, &workspace.metadata.name).is_none());

    // An earlier layout made it at another path: its launch is realised there.
    lease_engine.checkouts.finish(&requested[&checkout_name].name, Ending::Released);
    create_ready_checkout(
        &lease_engine.checkouts,
        &convoy,
        ReadyCheckoutFixture::builder()
            .name(checkout_name.clone())
            .env_ref(host_direct_env_name())
            .git_ref(GIT_REF.to_string())
            .path("/Users/alice/dev/flotilla-repos/github-com-flotilla-org-flotilla.workspace-c".to_string())
            .maybe_worktree(Some(worktree_checkout_spec(
                &host_direct_env_name(),
                GIT_REF,
                "/Users/alice/dev/flotilla-repos/github-com-flotilla-org-flotilla.workspace-c",
                &clone_name,
            )))
            .build(),
    );
    let current = read_vessel(home, &workspace.metadata.name).await;
    reconciler.prepare(&current).await.expect("deps should reload");
    let requested = requested_docker(lease_engine, &workspace.metadata.name);

    assert!(matches!(
            &requested,
            Some(docker)
                if docker.mounts.as_slice() == [
                    flotilla_resources::EnvironmentMount {
                        source_path: "/Users/alice/dev/flotilla-repos/github-com-flotilla-org-flotilla.workspace-c".to_string(),
                        target_path: "/workspace".to_string(),
                        mode: flotilla_resources::EnvironmentMountMode::Rw,
                    },
                    flotilla_resources::EnvironmentMount {
                        source_path: "/Users/alice/dev/flotilla-repos/clone/.git".to_string(),
                        target_path: "/Users/alice/dev/flotilla-repos/clone/.git".to_string(),
                        mode: flotilla_resources::EnvironmentMountMode::Rw,
                    },
                    flotilla_resources::EnvironmentMount {
                        source_path: "/Users/alice/dev/flotilla-repos/clone/.git/config".to_string(),
                        target_path: "/Users/alice/dev/flotilla-repos/clone/.git/config".to_string(),
                        mode: flotilla_resources::EnvironmentMountMode::Ro,
                    },
                    flotilla_resources::EnvironmentMount {
                        source_path: "/Users/alice/dev/flotilla-repos/clone/.git/hooks".to_string(),
                        target_path: "/Users/alice/dev/flotilla-repos/clone/.git/hooks".to_string(),
                        mode: flotilla_resources::EnvironmentMountMode::Ro,
                    },
                    flotilla_resources::EnvironmentMount {
                        source_path: "/Users/alice/dev/flotilla-repos/clone/.git/worktrees".to_string(),
                        target_path: "/Users/alice/dev/flotilla-repos/clone/.git/worktrees".to_string(),
                        mode: flotilla_resources::EnvironmentMountMode::Ro,
                    },
                    flotilla_resources::EnvironmentMount {
                        source_path: "/Users/alice/dev/flotilla-repos/clone/.git/worktrees/resolved-github-com-flotilla-org-flotilla.workspace-c".to_string(),
                        target_path: "/Users/alice/dev/flotilla-repos/clone/.git/worktrees/resolved-github-com-flotilla-org-flotilla.workspace-c".to_string(),
                        mode: flotilla_resources::EnvironmentMountMode::Rw,
                    },
                ]
    ));

    #[cfg(unix)]
    let docker = requested.as_ref().expect("contained environment");
    #[cfg(unix)]
    assert_contained_tracking(&docker.env);
}

#[cfg(unix)]
fn assert_contained_tracking(env: &BTreeMap<String, String>) {
    use std::{
        fs,
        os::unix::fs::{MetadataExt, PermissionsExt},
        path::{Path, PathBuf},
        process::Command,
    };

    // Restore permissions before TempDir drops, including when an assertion panics.
    struct RestoreDirectories(Vec<(PathBuf, fs::Permissions)>);
    impl Drop for RestoreDirectories {
        fn drop(&mut self) {
            for (path, permissions) in &self.0 {
                // Cleanup must preserve the original assertion failure.
                let _ = fs::set_permissions(path, permissions.clone());
            }
        }
    }

    // Real Git is required here: tracking writes and lock/rename are the process boundary behind #2516.
    let temp = tempfile::tempdir().expect("Git fixture");
    let root = temp.path();
    let git = |cwd: &Path, args: &[&str], contained: bool| {
        let mut command = Command::new("git");
        command
            .current_dir(cwd)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com");
        if contained {
            command.envs(env);
        }
        let output = command.output().expect("run Git");
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).expect("Git UTF-8 output")
    };
    git(root, &["init", "--bare", "remote"], false);
    git(root, &["clone", "remote", "clone"], false);
    let clone = root.join("clone");
    git(&clone, &["commit", "--allow-empty", "-m", "base"], false);
    git(&clone, &["worktree", "add", "-b", GIT_REF, "../work"], false);
    let work = root.join("work");
    let config = clone.join(".git/config");
    let hooks = clone.join(".git/hooks");
    let hook = hooks.join("protected");
    fs::write(&hook, "host hook").expect("host hook");
    let original_config = fs::read(&config).expect("shared config");
    let _restore_directories = RestoreDirectories(
        [clone.join(".git"), hooks.clone()]
            .into_iter()
            .map(|path| {
                let permissions = fs::metadata(&path).expect("original directory permissions").permissions();
                (path, permissions)
            })
            .collect(),
    );
    // Directory permissions model the mount's lock/rename refusal; the existing
    // reconciliation assertion separately verifies the actual read-only overlays.
    for path in [&config, &hook] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o444)).expect("protect file");
    }
    for path in [clone.join(".git"), hooks.clone()] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o555)).expect("protect directory");
    }
    // A newly created file has the test process's effective uid. Root can bypass
    // permission bits, so its protection coverage comes from the read-only mount
    // contract above; tracking and unchanged-content checks still run below.
    if fs::metadata(&config).expect("fixture owner").uid() != 0 {
        assert!(fs::write(&config, "changed").is_err(), "shared config is unwritable");
        assert!(fs::write(&hook, "changed").is_err(), "shared hook is unwritable");
        assert!(fs::write(hooks.join("new-hook"), "changed").is_err(), "new hooks are refused");
    }

    // The chosen equivalent to push -u is provisioned tracking plus plain push,
    // including the first publication of a branch that does not exist remotely.
    git(&work, &["push"], true);
    assert_eq!(git(&work, &["rev-parse", "--abbrev-ref", "@{upstream}"], true).trim(), format!("origin/{GIT_REF}"));
    git(&work, &["commit", "--allow-empty", "-m", "crew change"], true);
    git(&work, &["push"], true);
    git(root, &["clone", "--branch", GIT_REF, "remote", "peer"], false);
    let peer = root.join("peer");
    git(&peer, &["commit", "--allow-empty", "-m", "peer change"], false);
    git(&peer, &["push"], false);
    git(&work, &["pull", "--ff-only"], true);
    assert_eq!(git(&work, &["rev-parse", "HEAD"], true), git(&peer, &["rev-parse", "HEAD"], false));
    assert_eq!(fs::read(&config).expect("read protected config"), original_config);
    assert_eq!(fs::read_to_string(&hook).expect("read protected hook"), "host hook");
}

#[tokio::test(start_paused = true)]
async fn docker_worktree_rejects_an_adopted_checkout_without_shared_clone_metadata() {
    let home = &open_home();
    let lease_engine = engine(home);
    let (spec, status) =
        adopting(home, "implement", BTreeMap::from([(repo_ref(), "adopted-checkout-convoy-adopted-docker".to_string())])).await;
    let convoy = admit(home, "convoy-adopted-docker", spec, status, "policy-adopted-docker").await;
    create_docker_kind(
        home,
        NAMESPACE,
        DockerKindFixture::builder()
            .name("policy-adopted-docker".to_string())
            .host_ref(HOST_REF.to_string())
            .pool("cleat".to_string())
            .image("ghcr.io/flotilla/dev:latest".to_string())
            .build(),
    )
    .await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    create_ready_adopted_checkout(lease_engine, "adopted-checkout-convoy-adopted-docker", "/Users/alice/dev/flotilla-existing");
    let workspace = launch_workspace(home, &convoy, "implement").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("dependencies should resolve to a vessel failure");

    assert!(failure(lease_engine, &workspace.metadata.name)
        .contains("requires checkout adopted-checkout-convoy-adopted-docker to be a managed worktree"));
}

#[tokio::test(start_paused = true)]
async fn docker_worktree_reports_missing_shared_clone_metadata_as_a_vessel_failure() {
    let home = &open_home();
    let lease_engine = engine(home);
    let convoy = admit_single_task(home, "convoy-missing-clone", "implement", "policy-missing-clone").await;
    create_docker_kind(
        home,
        NAMESPACE,
        DockerKindFixture::builder()
            .name("policy-missing-clone".to_string())
            .host_ref(HOST_REF.to_string())
            .pool("cleat".to_string())
            .image("ghcr.io/flotilla/dev:latest".to_string())
            .build(),
    )
    .await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    create_ready_checkout(
        &lease_engine.checkouts,
        &convoy,
        ReadyCheckoutFixture::builder()
            .name(managed_checkout(home, &convoy, None).await)
            .env_ref(host_direct_env_name())
            .git_ref(GIT_REF.to_string())
            .path("/Users/alice/dev/flotilla-repos/convoy-missing-clone/flotilla.feat-task-provisioning".to_string())
            .maybe_worktree(Some(worktree_checkout_spec(
                &host_direct_env_name(),
                GIT_REF,
                "/Users/alice/dev/flotilla-repos/convoy-missing-clone/flotilla.feat-task-provisioning",
                "clone-missing",
            )))
            .build(),
    );
    let workspace = launch_workspace(home, &convoy, "implement").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("dependencies should resolve to a vessel failure");

    let checkout = managed_checkout(home, &convoy, None).await;
    assert!(failure(lease_engine, &workspace.metadata.name).contains(&format!("{checkout} refers to missing clone clone-missing")));
}

#[rstest]
#[case::host_direct(
    FulfilmentRealisation::HostDirect,
    "/Users/alice/dev/flotilla-repos/github-com-flotilla-org-flotilla.workspace-host",
    "/Users/alice/dev/flotilla-repos/github-com-flotilla-org-flotilla.workspace-host",
    None
)]
#[case::docker_worktree(
    FulfilmentRealisation::DockerPerVessel { image: Some("ghcr.io/flotilla/dev:latest".into()) },
    "/Users/alice/dev/flotilla-repos/github-com-flotilla-org-flotilla.workspace-docker-worktree",
    "/workspace",
    Some(docker_worktree_environment("workspace-docker-worktree", BTreeSet::from(["codex".to_string()]))),
)]
#[tokio::test(start_paused = true)]
async fn terminal_sessions_use_strategy_specific_cwd(
    #[case] realisation: FulfilmentRealisation,
    #[case] checkout_path: &str,
    #[case] expected_cwd: &str,
    #[case] docker_env: Option<DockerEnvironmentSpec>,
) {
    assert_terminal_cwd_for_strategy(realisation, checkout_path, expected_cwd, docker_env).await;
}

async fn create_ready_host_worktree(home: &EngineHome, convoy: &str, workspace_name: &str) {
    let lease_engine = engine(home);
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    let canonical_repo = canonicalize_repo_url(REPO_URL).expect("repo canonicalization");
    let clone_name = format!("clone-{}", clone_key(&canonical_repo, &host_direct_env_name()));
    create_ready_clone(&lease_engine.clones, &clone_name, REPO_URL, &host_direct_env_name(), "/Users/alice/dev/flotilla-repos/clone");
    let path = format!("/Users/alice/dev/flotilla-repos/github-com-flotilla-org-flotilla.{workspace_name}");
    create_ready_checkout(
        &lease_engine.checkouts,
        convoy,
        ReadyCheckoutFixture::builder()
            .name(managed_checkout(home, convoy, None).await)
            .env_ref(host_direct_env_name())
            .git_ref(GIT_REF.to_string())
            .path(path.clone())
            .maybe_worktree(Some(worktree_checkout_spec(&host_direct_env_name(), GIT_REF, &path, &clone_name)))
            .build(),
    );
}

fn docker_worktree_environment(workspace_name: &str, required_agent_adapters: BTreeSet<String>) -> DockerEnvironmentSpec {
    let mount = |source: String, target: &str, mode| flotilla_resources::EnvironmentMount {
        target_path: if target.is_empty() { source.clone() } else { target.to_string() },
        source_path: source,
        mode,
    };
    let clone = "/Users/alice/dev/flotilla-repos/clone/.git";
    DockerEnvironmentSpec {
        image_build_ref: None,
        host_ref: HOST_REF.to_string(),
        image: "ghcr.io/flotilla/dev:latest".to_string(),
        declared_agent_adapters: Default::default(),
        required_agent_adapters,
        pull_policy: Default::default(),
        mounts: vec![
            mount(
                format!("/Users/alice/dev/flotilla-repos/github-com-flotilla-org-flotilla.{workspace_name}"),
                "/workspace",
                flotilla_resources::EnvironmentMountMode::Rw,
            ),
            mount(clone.to_string(), "", flotilla_resources::EnvironmentMountMode::Rw),
            mount(format!("{clone}/config"), "", flotilla_resources::EnvironmentMountMode::Ro),
            mount(format!("{clone}/hooks"), "", flotilla_resources::EnvironmentMountMode::Ro),
            mount(format!("{clone}/worktrees"), "", flotilla_resources::EnvironmentMountMode::Ro),
            mount(
                format!("{clone}/worktrees/resolved-github-com-flotilla-org-flotilla.{workspace_name}"),
                "",
                flotilla_resources::EnvironmentMountMode::Rw,
            ),
        ],
        env: Default::default(),
    }
}

#[tokio::test(start_paused = true)]
async fn child_failure_propagates_to_workspace_failure() {
    let home = &open_home();
    let lease_engine = engine(home);
    let convoy = admit_single_task(home, "convoy-f", "implement", "policy-f").await;
    create_host_direct_kind(home, NAMESPACE, "policy-f", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");

    let canonical_repo = canonicalize_repo_url(REPO_URL).expect("repo canonicalization");
    let clone_name = format!("clone-{}", clone_key(&canonical_repo, &host_direct_env_name()));
    create_ready_clone(&lease_engine.clones, &clone_name, REPO_URL, &host_direct_env_name(), "/Users/alice/dev/flotilla-repos/clone");
    create_ready_checkout(
        &lease_engine.checkouts,
        &convoy,
        ReadyCheckoutFixture::builder()
            .name(managed_checkout(home, &convoy, None).await)
            .env_ref(host_direct_env_name())
            .git_ref(GIT_REF.to_string())
            .path("/Users/alice/dev/flotilla-repos/github-com-flotilla-org-flotilla.workspace-f".to_string())
            .maybe_worktree(Some(worktree_checkout_spec(
                &host_direct_env_name(),
                GIT_REF,
                "/Users/alice/dev/flotilla-repos/github-com-flotilla-org-flotilla.workspace-f",
                "clone-placeholder",
            )))
            .build(),
    );
    let workspace = launch_workspace(home, &convoy, "implement").await;
    let session = format!("terminal-{}-coder", workspace.metadata.name);
    let stopped = lease_engine.terminals.request(&flotilla_resources::terminal_records::TerminalLaunchRequest {
        session: session.clone(),
        environment: host_direct_env_name(),
        vessel: Some(workspace.metadata.name.clone()),
        role: "coder".to_string(),
        pool: "cleat".to_string(),
        cwd: "/workspace".to_string(),
        env: Default::default(),
        source: flotilla_resources::terminal_records::TerminalLaunchSource::Tool { command: "cargo test".to_string() },
    });
    lease_engine.terminals.ready(&stopped, &format!("session-{session}"), &Default::default());
    lease_engine.terminals.failed(&stopped, "boom");

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("deps should load");

    assert_eq!(failure(lease_engine, &workspace.metadata.name), "boom");
}

#[tokio::test(start_paused = true)]
async fn adopted_checkout_ref_reuses_checkout_without_creating_clone_or_checkout() {
    let home = &open_home();
    let lease_engine = engine(home);
    let (spec, status) = adopting(home, "implement", BTreeMap::from([(repo_ref(), "adopted-checkout-convoy-adopted".to_string())])).await;
    let convoy = admit(home, "convoy-adopted", spec, status, "policy-adopted").await;
    create_host_direct_kind(home, NAMESPACE, "policy-adopted", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    create_ready_adopted_checkout(lease_engine, "adopted-checkout-convoy-adopted", "/Users/alice/dev/flotilla-existing");
    let workspace = launch_workspace(home, &convoy, "implement").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("deps should load");

    assert_eq!(requested_checkouts(lease_engine).len(), 1, "an adopted checkout requests no checkout");
    assert!(requested_clones(lease_engine).is_empty(), "an adopted checkout requests no clone");
    assert!(requested_terminals(lease_engine).iter().any(|terminal| {
        terminal.environment == host_direct_env_name() && terminal.pool == "cleat" && terminal.cwd == "/Users/alice/dev/flotilla-existing"
    }));

    let adopted = requested_checkouts(lease_engine).remove("adopted-checkout-convoy-adopted").expect("adopted checkout");
    lease_engine.checkouts.finish(&adopted.name, Ending::Lost(""));
    reconciler.prepare(&workspace).await.expect("gone checkout");
    let reading = reading(lease_engine, &workspace.metadata.name);
    assert!(reading.reason().is_some_and(|reason| reason.contains("adopted checkout") && reason.contains("gone")), "{reading:?}");
}

#[tokio::test(start_paused = true)]
async fn first_agent_is_provisioned_with_a_durable_crew_brief_while_later_agents_remain_latent() {
    let home = &open_home();
    let lease_engine = engine(home);
    let repo_ref = repo_ref();
    let (spec, mut status) =
        adopting(home, "implement", BTreeMap::from([(repo_ref.clone(), "adopted-checkout-convoy-crew".to_string())])).await;
    status.workflow_snapshot.as_mut().expect("workflow snapshot").exit = Some(ExitDeclaration::Claim(ClaimExit));
    status.workflow_snapshot.as_mut().expect("workflow snapshot").vessels[0].crew = vec![
        CrewSpec::builder()
            .role("coder".to_string())
            .source(CrewSource::Agent {
                selector: Selector::for_capability("coding"),
                prompt: Some("Implement issue 668.".to_string()),
                brief_template: None,
            })
            .build(),
        CrewSpec::builder()
            .role("reviewer".to_string())
            .source(CrewSource::Agent {
                selector: Selector::for_capability("review"),
                prompt: Some("Review the coder's work.".to_string()),
                brief_template: None,
            })
            .build(),
    ];
    status.workflow_snapshot.as_mut().expect("workflow snapshot").vessels[0].credential_scopes =
        BTreeMap::from([("github-app".to_string(), BTreeSet::from([repo_ref.clone()]))]);
    let convoy = admit(home, "convoy-crew", spec, status, "policy-crew").await;
    create_host_direct_kind(home, NAMESPACE, "policy-crew", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    create_ready_adopted_checkout(lease_engine, "adopted-checkout-convoy-crew", "/Users/alice/dev/flotilla-existing");
    let workspace = launch_workspace(home, &convoy, "implement").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("deps");

    let coder = requested_terminal(lease_engine, "coder").expect("coder session requested");
    let TerminalLaunchSource::Agent { capability, brief, .. } = &coder.source else {
        panic!("expected structured agent launch");
    };
    assert_eq!(capability, "coding");
    assert_eq!(brief.path, ".flotilla/briefs/coder.md");
    assert!(brief.content.contains(&format!("You are `coder` in convoy `{convoy}`")), "{}", brief.content);
    assert!(brief.content.contains("- `coder`: active"));
    assert!(brief.content.contains("- `reviewer`: latent"));
    assert!(brief.content.contains("flotilla crew reviewer handoff --message"));
    assert!(brief.content.contains("flotilla crew submit"));
    assert!(brief.content.contains("- Minted credential repository scope:"));
    assert!(brief.content.contains(&format!("  - `github-app`:\n    - `{repo_ref}` — {REPO_URL}")));
    assert!(brief.content.contains("park the verified commit"));
    assert!(brief.content.contains("## Assignment\n\nImplement issue 668.\n"));
    assert_eq!(coder.vessel.as_deref(), Some(workspace.metadata.name.as_str()));
    assert!(requested_terminal(lease_engine, "reviewer").is_none(), "a latent reviewer is not requested");
}

#[tokio::test(start_paused = true)]
async fn vessel_waits_for_admission_brief_envelope_then_pins_its_digest() {
    let home = &open_home();
    let lease_engine = engine(home);
    let (spec, mut status) = adopting(home, "implement", BTreeMap::from([(repo_ref(), "adopted-artifact".to_string())])).await;
    status.workflow_snapshot.as_mut().expect("workflow snapshot").vessels[0].crew = vec![CrewSpec::builder()
        .role("coder".to_string())
        .source(CrewSource::Agent {
            selector: Selector::for_capability("coding"),
            prompt: Some("Implement this task.".to_string()),
            brief_template: None,
        })
        .build()];
    let annotations = [(PLACEMENT_SNAPSHOT_ANNOTATION, "policy-artifact"), (BRIEF_ARTIFACTS_ANNOTATION, "true")];
    let convoy = admit_annotated(home, "convoy-artifact", spec, status, &annotations).await;
    create_host_direct_kind(home, NAMESPACE, "policy-artifact", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    create_ready_adopted_checkout(lease_engine, "adopted-artifact", "/Users/alice/dev/flotilla-existing");
    let vessel = launch_workspace(home, &convoy, "implement").await;
    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&vessel).await.expect("wait for artifact");
    assert!(requested_terminals(lease_engine).is_empty(), "no session before its brief envelope");

    let name = flotilla_resources::address::record_name(
        &flotilla_resources::address::artifact_address(&convoy, "coder", "brief", &convoy).expect("artifact address"),
    )
    .expect("record name");
    let digest = "a".repeat(64);
    home.keyed::<Artifact>()
        .create(
            NAMESPACE,
            &meta(&name),
            ArtifactSpec::builder()
                .convoy(convoy.clone())
                .producer("coder".to_string())
                .kind("brief".to_string())
                .subject(convoy.clone())
                .digest(digest.clone())
                .size(12)
                .media_type("text/markdown".to_string())
                .expires_at(flotilla_resources::clock::now() + chrono::Duration::days(3650))
                .build(),
        )
        .await
        .expect("replicated brief envelope");
    reconciler.prepare(&vessel).await.expect("artifact available");
    let coder = requested_terminal(lease_engine, "coder").expect("session requested from brief artifact");
    let TerminalLaunchSource::Agent { brief, .. } = &coder.source else { panic!("agent session") };
    assert_eq!(brief.path, ".flotilla/briefs/coder.md");
    assert_eq!(brief.artifact_digest.as_deref(), Some(digest.as_str()));
    assert!(brief.content.is_empty());
}

#[tokio::test(start_paused = true)]
async fn repo_level_brief_template_override_changes_one_block_for_that_repo_convoy() {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_path = temp.path().join("repo");
    let override_dir = repo_path.join(".flotilla/brief-templates");
    std::fs::create_dir_all(&override_dir).expect("override dir");
    std::fs::write(
        override_dir.join("crew.md"),
        "{% block delivery %}Repo-local delivery gate: stop after the fixture proves the override.{% endblock %}",
    )
    .expect("override file");

    let home = &open_home();
    let lease_engine = engine(home);
    let (spec, mut status) =
        adopting(home, "implement", BTreeMap::from([(repo_ref(), "adopted-checkout-convoy-repo-override".to_string())])).await;
    status.workflow_snapshot.as_mut().expect("workflow snapshot").exit = Some(ExitDeclaration::Claim(ClaimExit));
    status.workflow_snapshot.as_mut().expect("workflow snapshot").vessels[0].crew = vec![CrewSpec::builder()
        .role("coder".to_string())
        .source(CrewSource::Agent { selector: Selector::for_capability("coding"), prompt: None, brief_template: None })
        .build()];
    let convoy = admit(home, "convoy-repo-override", spec, status, "policy-repo-override").await;
    create_host_direct_kind(home, NAMESPACE, "policy-repo-override", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    create_ready_adopted_checkout(
        lease_engine,
        "adopted-checkout-convoy-repo-override",
        repo_path.to_str().expect("repo path should be utf-8"),
    );
    let workspace = launch_workspace(home, &convoy, "implement").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("deps");

    let coder = requested_terminal(lease_engine, "coder").expect("coder session requested");
    let TerminalLaunchSource::Agent { brief, .. } = &coder.source else {
        panic!("expected agent source");
    };
    assert!(brief.content.contains("Repo-local delivery gate: stop after the fixture proves the override."));
    assert!(brief.content.contains("## Assignment\n\nNo assignment was provided with this dispatch."));
    assert!(!brief.content.contains("For assignments that change a repository"));
}

#[tokio::test(start_paused = true)]
async fn issue_carrying_convoy_without_prompt_assigns_the_issue_in_the_brief() {
    let home = &open_home();
    let lease_engine = engine(home);
    let repository_spec = RepositorySpec::remote("https://github.com/flotilla-org/flotilla").expect("repository");
    let repository_key = repository_spec.key();
    ensure_repository(&*home.keyed::<Repository>(), NAMESPACE, &repository_key, &repository_spec).await.expect("repository create");
    let spec = ConvoySpec {
        continuation: None,
        subjects: Vec::new(),
        role: String::new(),
        generation: 1,
        workflow_ref: "wf".to_string(),
        dispatching_principal_ref: Default::default(),
        inputs: BTreeMap::new(),
        placement_policy: None,
        repositories: vec![ConvoyRepositorySpec {
            url: "https://github.com/flotilla-org/flotilla".to_string(),
            repo_ref: repository_key.clone(),
            source_ref: "main".to_string(),
            target_ref: "main".to_string(),
            workspace_slug: "flotilla".to_string(),
            subpaths: Vec::new(),
        }],
        r#ref: Some("feat/issue-brief".to_string()),
        project_ref: NAMESPACE.to_string(),
        adopted_checkout_refs: BTreeMap::from([(repository_key.clone(), "adopted-checkout-issue-brief".to_string())]),
        issues: vec![ConvoyIssue {
            reference: IssueRef {
                source: IssueSource { service: "https://github.com".into(), scope: "flotilla-org/flotilla".into() },
                id: "811".into(),
            },
            repository_ref: Some(repository_key.clone()),
            snapshot: IssueSnapshot {
                title: "Attention signal".into(),
                body: Some("The issue body is the contract.".into()),
                state: IssueState::Open,
                labels: vec!["enhancement".into()],
                as_of: "2026-07-22T09:30:00Z".parse().expect("timestamp"),
            },
        }],
        change_request: None,
        instruction: None,
        promises: Vec::new(),
    };
    let status = ConvoyStatus {
        workflow_snapshot: Some(WorkflowSnapshot {
            cascade: None,
            stall_nudges: Default::default(),
            supervision: None,
            exit: None,
            turn_delivery: Default::default(),
            vessels: interactive_single_workflow_spec().vessels,
        }),
        ..Default::default()
    };
    let convoy = admit(home, "convoy-issue-brief", spec, status, "policy-issue-brief").await;
    create_host_direct_kind(home, NAMESPACE, "policy-issue-brief", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    create_ready_adopted_checkout(lease_engine, "adopted-checkout-issue-brief", "/Users/alice/dev/flotilla-existing");
    let workspace = launch_workspace(home, &convoy, "work").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("deps");

    let coder = requested_terminal(lease_engine, "coder").expect("coder session requested");
    let TerminalLaunchSource::Agent { brief, .. } = &coder.source else {
        panic!("expected structured agent launch");
    };
    assert!(brief.content.contains("## Assignment\n\nYour assignment is the issue snapshot section below."));
    assert!(brief.content.contains("For interactive sessions, keep the user-facing loop tight"));
    assert!(brief.content.contains("## Issue snapshot"));
    assert!(brief.content.contains("The issue body is the contract."));
    assert!(!brief.content.contains("No assignment was provided"));
}

#[tokio::test(start_paused = true)]
async fn observed_checkout_at_managed_name_marks_workspace_failed() {
    let home = &open_home();
    let lease_engine = engine(home);
    let convoy = admit_single_task(home, "convoy-observed", "implement", "policy-observed").await;
    create_host_direct_kind(home, NAMESPACE, "policy-observed", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");

    let canonical_repo = canonicalize_repo_url(REPO_URL).expect("repo canonicalization");
    let clone_name = format!("clone-{}", clone_key(&canonical_repo, &host_direct_env_name()));
    create_ready_clone(&lease_engine.clones, &clone_name, REPO_URL, &host_direct_env_name(), "/Users/alice/dev/flotilla-repos/clone");
    let checkout = managed_checkout(home, &convoy, None).await;
    create_ready_adopted_checkout(lease_engine, &checkout, "/Users/alice/dev/flotilla-existing");
    let workspace = launch_workspace(home, &convoy, "implement").await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("deps should load");

    assert_eq!(failure(lease_engine, &workspace.metadata.name), format!("checkout {checkout} is adopted"));
}

// Deleted run_finalizer_preserves_checkout, run_finalizer_preserves_adopted_checkout and
// run_finalizer_ignores_missing_children_and_cleans_partial_workspace: a vessel is now a read view with no finalizer (#3108).
// Deleted completed_convoy_does_not_repeat_vessel_delete_while_its_finalizer_is_pending: a convoy no longer deletes its vessels; their launches are released at their home (#3108).

#[tokio::test(start_paused = true)]
async fn terminal_session_request_names_its_vessel_and_credential_scopes() {
    let home = &open_home();
    let lease_engine = engine(home);
    let convoy = create_convoy_with_labeled_processes(home, "convoy-labels", REPO_URL, GIT_REF, "policy-labels").await;
    create_host_direct_kind(home, NAMESPACE, "policy-labels", HOST_REF, "cleat").await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");

    let canonical_repo = canonicalize_repo_url(REPO_URL).expect("repo canonicalization");
    let clone_name = format!("clone-{}", clone_key(&canonical_repo, &host_direct_env_name()));
    create_ready_clone(&lease_engine.clones, &clone_name, REPO_URL, &host_direct_env_name(), "/Users/alice/dev/flotilla-repos/clone");
    create_ready_checkout(
        &lease_engine.checkouts,
        &convoy,
        ReadyCheckoutFixture::builder()
            .name(managed_checkout(home, &convoy, None).await)
            .env_ref(host_direct_env_name())
            .git_ref(GIT_REF.to_string())
            .path("/Users/alice/dev/flotilla-repos/github-com-flotilla-org-flotilla.workspace-labels".to_string())
            .maybe_worktree(Some(worktree_checkout_spec(
                &host_direct_env_name(),
                GIT_REF,
                "/Users/alice/dev/flotilla-repos/github-com-flotilla-org-flotilla.workspace-labels",
                "clone-placeholder",
            )))
            .build(),
    );
    let workspace = launch_workspace(home, &convoy, "review").await;
    create_running_terminal(
        lease_engine,
        &workspace.metadata.name,
        &host_direct_env_name(),
        "build",
        "cargo check",
        "/Users/alice/dev/flotilla-repos/github-com-flotilla-org-flotilla.workspace-labels",
        "cleat",
    )
    .await;

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("deps should load");

    let terminal = requested_terminal(lease_engine, "test").expect("terminal session should be requested");
    assert_eq!(terminal.vessel.as_deref(), Some(workspace.metadata.name.as_str()));
    // Its credentials are delivered at launch from its vessel's requirement.
    let requirement = flotilla_crew::reconcilers::vessel::vessel_requirement(
        &*home.keyed::<Vessel>(),
        &*home.keyed::<flotilla_resources::Convoy>(),
        NAMESPACE,
        &workspace.metadata.name,
    )
    .await
    .expect("requirement");
    assert_eq!(
        requirement.credential_scopes,
        BTreeMap::from([("github-app".to_string(), BTreeSet::from([RepositorySpec::remote(REPO_URL).expect("repository spec").key()]),)])
    );
}

async fn assert_terminal_cwd_for_strategy(
    realisation: FulfilmentRealisation,
    checkout_path: &str,
    expected_cwd: &str,
    docker_env: Option<DockerEnvironmentSpec>,
) {
    let home = &open_home();
    let lease_engine = engine(home);
    let convoy = admit_single_task(home, "convoy-cwd", "implement", "kind-cwd").await;
    create_kind(
        home,
        NAMESPACE,
        "kind-cwd",
        FulfilmentKindSpec::builder().host_ref(HOST_REF.to_string()).pool("cleat".to_string()).realisation(realisation).build(),
    )
    .await;
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");

    let canonical_repo = canonicalize_repo_url(REPO_URL).expect("repo canonicalization");
    let clone_name = format!("clone-{}", clone_key(&canonical_repo, &host_direct_env_name()));
    create_ready_clone(&lease_engine.clones, &clone_name, REPO_URL, &host_direct_env_name(), "/Users/alice/dev/flotilla-repos/clone");
    create_ready_checkout(
        &lease_engine.checkouts,
        &convoy,
        ReadyCheckoutFixture::builder()
            .name(managed_checkout(home, &convoy, None).await)
            .env_ref(host_direct_env_name())
            .git_ref(GIT_REF.to_string())
            .path(checkout_path.to_string())
            .maybe_worktree(Some(worktree_checkout_spec(&host_direct_env_name(), GIT_REF, checkout_path, &clone_name)))
            .build(),
    );
    let workspace = launch_workspace(home, &convoy, "implement").await;
    if let Some(docker) = docker_env {
        create_ready_docker_environment(&lease_engine.environments, &launch_environment(&workspace.metadata.name), docker);
    }

    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&workspace).await.expect("deps should load");

    let terminal = requested_terminals(lease_engine).into_iter().next().expect("terminal session should be requested");
    assert_eq!(terminal.cwd, expected_cwd);
}

fn host_direct_env_name() -> String {
    format!("host-direct-{HOST_REF}")
}

fn worktree_checkout_spec(env_ref: &str, git_ref: &str, target_path: &str, clone_ref: &str) -> CheckoutWorktreeSpec {
    CheckoutWorktreeSpec {
        repo_ref: flotilla_resources::RepositoryKey(flotilla_resources::repo_key(
            &canonicalize_repo_url(REPO_URL).expect("repo canonicalization"),
        )),
        env_ref: env_ref.to_string(),
        r#ref: git_ref.to_string(),
        base_ref: None,
        target_path: target_path.to_string(),
        clone_ref: clone_ref.to_string(),
    }
}

/// Admits convoy `name` at `home`, placed on `kind`, whose second work runs labelled tool crews;
/// returns the launch.
async fn create_convoy_with_labeled_processes(home: &EngineHome, name: &str, repo_url: &str, git_ref: &str, kind: &str) -> String {
    let repository_spec = RepositorySpec::remote(repo_url).expect("repository URL should be canonical");
    let repository_key = repository_spec.key();
    ensure_repository(&*home.keyed::<Repository>(), NAMESPACE, &repository_key, &repository_spec)
        .await
        .expect("repository create should succeed");
    let spec = ConvoySpec {
        continuation: None,
        subjects: Vec::new(),
        role: String::new(),
        generation: 1,
        workflow_ref: "wf".to_string(),
        dispatching_principal_ref: Default::default(),
        inputs: Default::default(),
        placement_policy: None,
        repositories: vec![ConvoyRepositorySpec {
            url: repo_url.to_string(),
            repo_ref: repository_key.clone(),
            source_ref: git_ref.to_string(),
            target_ref: "landing-target".to_string(),
            workspace_slug: repository_spec.leaf_slug(),
            subpaths: Vec::new(),
        }],
        r#ref: Some(git_ref.to_string()),
        project_ref: NAMESPACE.to_string(),
        adopted_checkout_refs: BTreeMap::new(),
        issues: Vec::new(),
        change_request: None,
        instruction: None,
        promises: Vec::new(),
    };
    let status = ConvoyStatus {
        workflow_snapshot: Some(WorkflowSnapshot {
            cascade: None,
            stall_nudges: Default::default(),
            supervision: None,
            exit: None,
            turn_delivery: Default::default(),
            vessels: vec![
                VesselRequirement {
                    needs: Default::default(),
                    name: "implement".to_string(),
                    depends_on: Vec::new(),
                    repository_refs: None,
                    credential_refs: Default::default(),
                    credential_scopes: Default::default(),
                    credential_permissions: Default::default(),
                    crew: vec![owing_tool("coder", "cargo fmt --check")],
                },
                VesselRequirement {
                    needs: Default::default(),
                    name: "review".to_string(),
                    depends_on: vec!["implement".to_string()],
                    repository_refs: None,
                    credential_refs: BTreeSet::from(["github-app".to_string()]),
                    credential_scopes: BTreeMap::from([("github-app".to_string(), BTreeSet::from([repository_key]))]),
                    credential_permissions: Default::default(),
                    crew: vec![
                        CrewSpec::builder()
                            .role("build".to_string())
                            .source(CrewSource::Tool { command: "cargo check".to_string() })
                            .build(),
                        CrewSpec::builder()
                            .role("test".to_string())
                            .source(CrewSource::Tool { command: "cargo test".to_string() })
                            .labels(BTreeMap::from([
                                ("service".to_string(), "api".to_string()),
                                ("team".to_string(), "platform".to_string()),
                                (CONVOY_LABEL.to_string(), "wrong-convoy".to_string()),
                                (VESSEL_LABEL.to_string(), "wrong-task".to_string()),
                                (VESSEL_REF_LABEL.to_string(), "wrong-workspace".to_string()),
                                (ROLE_LABEL.to_string(), "wrong-role".to_string()),
                                (VESSEL_ORDINAL_LABEL.to_string(), "999".to_string()),
                                (CREW_ORDINAL_LABEL.to_string(), "999".to_string()),
                            ]))
                            .build(),
                    ],
                },
            ],
        }),
        ..Default::default()
    };
    admit(home, name, spec, status, kind).await
}

/// The tool session for `role` of launch `vessel` the engine holds running in `env_ref`.
async fn create_running_terminal(engine: &EngineFixture, vessel: &str, env_ref: &str, role: &str, command: &str, cwd: &str, pool: &str) {
    let name = format!("terminal-{vessel}-{role}");
    let launch = engine.terminals.request(&TerminalLaunchRequest {
        session: name.clone(),
        environment: env_ref.to_string(),
        vessel: Some(vessel.to_string()),
        role: role.to_string(),
        pool: pool.to_string(),
        cwd: cwd.to_string(),
        env: Default::default(),
        source: TerminalLaunchSource::Tool { command: command.to_string() },
    });
    engine.terminals.ready(&launch, &format!("session-{name}"), &Default::default());
}

/// The terminal sessions `engine` holds, each launch requested of it.
fn requested_terminals(engine: &EngineFixture) -> Vec<TerminalRecord> {
    engine.terminals.terminals.at("home").expect("terminals read")
}

/// The launch requested of `engine` for `role`, the first if several.
fn requested_terminal(engine: &EngineFixture, role: &str) -> Option<TerminalRecord> {
    requested_terminals(engine).into_iter().find(|record| record.role == role)
}

/// An adopted checkout the engine holds ready at `path`, as adoption left it, held for no convoy.
fn create_ready_adopted_checkout(engine: &EngineFixture, name: &str, path: &str) {
    engine.checkouts.put_ready(
        name,
        &CheckoutSpec::Observed(ObservedCheckoutSpec {
            r#ref: GIT_REF.to_string(),
            path: path.to_string(),
            repo_ref: RepositorySpec::remote(REPO_URL).expect("repository URL").key(),
            host_ref: HOST_REF.to_string(),
            is_main: false,
        }),
        None,
    );
}

// ADR 0062: a composed placement's Environment names the per-identity
// ImageBuild (the Environment reconciler supplies the digest) and declares the
// harnesses its roles use; the vessel reads the digest from its Environment once Ready.
// The composed identity is no longer recorded in the vessel's status (#3108).
#[tokio::test(start_paused = true)]
async fn composed_placement_names_its_image_build_then_reads_its_digest() {
    use flotilla_resources::PlacementImageSource;
    let home = &open_home();
    let lease_engine = engine(home);
    let spec = flotilla_provisioning_testkit::image_build_spec();
    let identity = spec.identity.clone();
    // Admission demands the build before the vessel names it.
    lease_engine.image_builds.host("builder", "amd64");
    let image_build_ref = lease_engine.image_builds.demand(&spec);
    let digest = format!("registry.test/crew@sha256:{}", "d".repeat(64));
    let built = PlacementImageSource::Built { identity, image_build_ref: image_build_ref.clone() };
    let kind = FulfilmentKindSpec::builder()
        .host_ref(HOST_REF.to_string())
        .pool("cleat".to_string())
        .realisation(FulfilmentRealisation::DockerPerVessel { image: Some(built) })
        .build();

    let convoy = admit_single_task(home, "convoy-composed", "implement", "kind-composed").await;
    create_kind(home, NAMESPACE, "kind-composed", kind.clone()).await;
    create_ready_host_worktree(home, &convoy, "vessel-composed").await;
    let vessel = launch_workspace(home, &convoy, "implement").await;
    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&vessel).await.expect("deps should load");
    let environment = requested_docker(lease_engine, &vessel.metadata.name).expect("composed placement creates its Environment");
    assert_eq!(environment.image_build_ref.as_deref(), Some(image_build_ref.as_str()));
    assert!(environment.image.is_empty(), "the Environment reconciler supplies the build's digest");
    assert_eq!(environment.declared_agent_adapters, environment.required_agent_adapters);
    assert_eq!(reading(lease_engine, &vessel.metadata.name), LifecycleReading::InProgress);

    let home = &open_home();
    let lease_engine = engine(home);
    lease_engine.image_builds.host("builder", "amd64");
    lease_engine.image_builds.demand(&spec);
    let convoy = admit_single_task(home, "convoy-composed", "implement", "kind-composed").await;
    create_kind(home, NAMESPACE, "kind-composed", kind).await;
    create_ready_host_worktree(home, &convoy, "vessel-composed").await;
    let vessel = launch_workspace(home, &convoy, "implement").await;
    let environment_ref = launch_environment(&vessel.metadata.name);
    create_ready_docker_environment(
        &lease_engine.environments,
        &environment_ref,
        DockerEnvironmentSpec { image: digest.clone(), image_build_ref: Some(image_build_ref), ..environment },
    );
    create_running_terminal(lease_engine, &vessel.metadata.name, &environment_ref, "coder", "cargo test", "/workspace", "cleat").await;
    let reconciler = test_vessel_reconciler(home);
    reconciler.prepare(&vessel).await.expect("deps should load");
    assert!(matches!(reading(lease_engine, &vessel.metadata.name), LifecycleReading::Ready { .. }));
    let status = read_vessel(home, &vessel.metadata.name).await.status.expect("vessel status");
    assert_eq!(status.image_ref.as_deref(), Some(digest.as_str()));
}

// #3108 writer (b): with periodic resync off, a vessel reaches Ready from wakes alone, never
// failing a try. Its launch's request starts its controller's planning, which requests its
// checkout; the checkout's realisation wakes it to Ready, and its readiness seats its crew.
// Local: the convoy is admitted here. Remote: the convoy is admitted at another home and arrives
// by replication.
#[rstest]
#[case::local(false)]
#[case::placed_remotely(true)]
#[tokio::test(start_paused = true)]
async fn a_vessel_reaches_ready_from_wakes_alone(#[case] remote: bool) {
    use flotilla_resources::vessel_records::VesselLaunchRequest;

    // A decided store whose commits are followed, as the runtime's is: each kind's changes reach
    // its readers and wakes only through its follower.
    let home = &open_home();
    let service = home.service();
    let lease_engine = engine(home);
    let _followers = [
        lease_engine.environments.environments.follow(Arc::clone(service)).expect("follow environments"),
        lease_engine.checkouts.checkouts.follow(Arc::clone(service)).expect("follow checkouts"),
        lease_engine.terminals.terminals.follow(Arc::clone(service)).expect("follow terminals"),
        lease_engine.vessels.vessels.follow(Arc::clone(service)).expect("follow vessels"),
    ];
    // The convoy and its fulfilment kind, replicated here from their home when it is another.
    let elsewhere = remote.then(|| EngineHome::open_in("kiwi", NAMESPACE));
    let admitting = elsewhere.as_ref().unwrap_or(home);
    let convoy = admit_single_task(admitting, "convoy-woken", "implement", "policy-woken").await;
    create_host_direct_kind(admitting, NAMESPACE, "policy-woken", HOST_REF, "cleat").await;
    if let Some(elsewhere) = &elsewhere {
        // The repository is read where the vessel is realised.
        let repository = RepositorySpec::remote(canonicalize_repo_url(REPO_URL).expect("canonical")).expect("repository");
        ensure_repository(&*home.keyed::<Repository>(), NAMESPACE, &repository.key(), &repository).await.expect("repository");
        elsewhere.replicate_to(home);
    }
    create_ready_host_direct_environment(&lease_engine.environments, HOST_REF, "/Users/alice/dev/flotilla-repos");
    let clone_name =
        format!("clone-{}", clone_key(&canonicalize_repo_url(REPO_URL).expect("repo canonicalization"), &host_direct_env_name()));
    create_ready_clone(&lease_engine.clones, &clone_name, REPO_URL, &host_direct_env_name(), "/tmp/clone");

    // The Vessel controller over the planner, told of its convoy's changes by the runtime's
    // rechecks; its realisation seats the crews. No periodic resync within the test.
    let accounts = Arc::clone(&home.engine.ports.accounts);
    let planning = Arc::new(
        VesselPlanning::new(planning_reads(home), NAMESPACE, Arc::clone(&accounts), Arc::clone(&home.engine.ports.repositories))
            .with_worktree_metadata(Arc::new(TestWorktreeMetadata(home.engine.lifecycle())))
            .with_lifecycle_reads(home.engine.lifecycle())
            // A convoy homed elsewhere is read from its copy here, as the runtime's planner reads it.
            .with_federated_dependencies(CanonicalHostId::resolved(HOST_REF)),
    );
    let wake = flotilla_crew::reconcilers::vessel::ConvoyVesselWake::new(
        NAMESPACE,
        home.engine.lifecycle(),
        Arc::new(flotilla_provisioning::engine::artifacts::EngineArtifactChanges::new(Arc::clone(service))),
        accounts,
    );
    let (rechecks, recheck_events) = tokio::sync::mpsc::channel(64);
    let controller = flotilla_provisioning::engine::controller::Controller::start(
        Arc::clone(&lease_engine.vessels.lifecycles),
        Arc::new(flotilla_provisioning::engine::vessel_actuator::VesselActuator::new(Arc::clone(&planning) as _)),
        Arc::new(flotilla_store_testkit::PausedClock::start()),
        Arc::clone(service),
        &flotilla_provisioning::engine::controller::DoorChanges::default(),
    )
    .expect("vessel controller");
    let (_unobserved, backings) = tokio::sync::mpsc::channel(1);
    let running = tokio::spawn(controller.run_with(backings, recheck_events));
    let rechecking = tokio::spawn(wake.recheck(NAMESPACE.to_owned(), rechecks));
    let harness = common::ControllerLoopHarness::default();

    // The launch, as the vessel requester requests it for the placed work.
    let launch = lease_engine.vessels.request_for(&VesselLaunchRequest {
        convoy: convoy.clone(),
        convoy_home: admitting.engine.home().to_owned(),
        work: "implement".to_owned(),
        host: HOST_REF.to_owned(),
    });
    let session = || requested_terminals(lease_engine).into_iter().find(|terminal| terminal.vessel.as_deref() == Some(launch.as_str()));

    // Its request starts its planning, which requests its checkout; the checkout's realisation
    // wakes it to Ready, and its readiness seats its crew.
    let checkout = || requested_checkouts(lease_engine).into_values().find(|checkout| !checkout.is_ready());
    harness.wait_until(Duration::from_secs(5), || async { checkout().is_some() }).await;
    assert!(session().is_none(), "a vessel waiting for its checkout requests no terminal session");
    assert!(matches!(reading(lease_engine, &launch), LifecycleReading::InProgress), "{:?}", reading(lease_engine, &launch));
    lease_engine.checkouts.ready(&checkout().expect("requested checkout").name, None);
    harness.wait_until(Duration::from_secs(5), || async { matches!(reading(lease_engine, &launch), LifecycleReading::Ready { .. }) }).await;
    harness.wait_until(Duration::from_secs(5), || async { session().is_some() }).await;
    harness.shutdown().await;
    running.abort();
    rechecking.abort();
}

/// The plan at `home` for the launch of `work` of convoy `convoy`, which is homed at `convoy_home`.
async fn plan_launch(home: &EngineHome, convoy: &str, convoy_home: &str, work: &str) -> VesselPlan {
    use flotilla_resources::vessel_records::VesselLaunchRequest;
    let launch = engine(home).vessels.request_for(&VesselLaunchRequest {
        convoy: convoy.to_owned(),
        convoy_home: convoy_home.to_owned(),
        work: work.to_owned(),
        host: HOST_REF.to_owned(),
    });
    test_vessel_reconciler(home).planning.plan(&launch).await.expect("a plan")
}

fn waiting_for(plan: &VesselPlan) -> Option<&str> {
    match plan {
        VesselPlan::Waiting { reason, .. } => Some(reason),
        _ => None,
    }
}

// Behaviour (#4058): a vessel placed here whose convoy has not replicated yet waits for it, and
// plans on once the convoy arrives with its snapshot. It does not fail.
#[tokio::test(start_paused = true)]
async fn a_placed_vessel_waits_for_a_convoy_that_has_not_replicated() {
    let home = &open_home();
    let elsewhere = EngineHome::open_in("kiwi", NAMESPACE);
    let convoy = admit_single_task(&elsewhere, "convoy-lagging", "implement", "policy-lagging").await;
    create_host_direct_kind(&elsewhere, NAMESPACE, "policy-lagging", HOST_REF, "cleat").await;
    let repository = RepositorySpec::remote(canonicalize_repo_url(REPO_URL).expect("canonical")).expect("repository");
    ensure_repository(&*home.keyed::<Repository>(), NAMESPACE, &repository.key(), &repository).await.expect("repository");
    create_ready_host_direct_environment(&engine(home).environments, HOST_REF, "/Users/alice/dev/flotilla-repos");

    let before = plan_launch(home, &convoy, "kiwi", "implement").await;
    assert_eq!(waiting_for(&before), Some("its convoy"), "{before:?}");

    elsewhere.replicate_to(home);
    let after = plan_launch(home, &convoy, "kiwi", "implement").await;
    assert!(!matches!(after, VesselPlan::Failed { .. }), "{after:?}");
    assert_ne!(waiting_for(&after), Some("its convoy"), "{after:?}");
}
