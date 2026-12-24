#![allow(dead_code)]

use std::{collections::BTreeMap, future::Future, time::Duration};

use chrono::{DateTime, Utc};
use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    canonicalize_repo_url,
    convoy::view::VesselReading,
    convoy_reads::ConvoyRead,
    convoy_records::{ConvoyNotes, ConvoyRecord, WorkFacts},
    promises::PromiseState,
    repo_key, CheckoutSpec, CloneSpec, ConvoyRepositorySpec, ConvoySpec, CrewSource, CrewSpec, DockerEnvironmentSpec, EnvironmentSpec,
    FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation, HostDirectEnvironmentSpec, InputMeta, Repository, RepositorySpec,
    VesselPhase, VesselRequirement, WorkflowSnapshot,
};
use flotilla_store::ensure_repository;
use tokio::{
    task::JoinHandle,
    time::{sleep, Instant},
};

#[bon::builder]
pub fn controller_meta(
    name: &str,
    #[builder(default)] labels: BTreeMap<String, String>,
    #[builder(default)] annotations: BTreeMap<String, String>,
    #[builder(default)] owner_references: Vec<flotilla_resources::OwnerReference>,
    #[builder(default)] finalizers: Vec<String>,
    deletion_timestamp: Option<DateTime<Utc>>,
) -> InputMeta {
    InputMeta::builder()
        .name(name.to_string())
        .labels(labels)
        .annotations(annotations)
        .owner_references(owner_references)
        .finalizers(finalizers)
        .maybe_deletion_timestamp(deletion_timestamp)
        .build()
}

pub fn meta(name: &str) -> InputMeta {
    controller_meta().name(name).call()
}

/// The convoy spec and frozen workflow of a convoy of project `namespace` on `repo_url` at
/// `git_ref`, whose workflow has one vessel `task` crewed by a tool, with its repository declared
/// at `home`.
pub async fn single_task_convoy(
    home: &EngineHome,
    namespace: &str,
    task: &str,
    repo_url: &str,
    git_ref: &str,
) -> (ConvoySpec, WorkflowSnapshot) {
    let canonical_repo = canonicalize_repo_url(repo_url).expect("repository URL should canonicalize");
    let repository_spec = RepositorySpec::remote(canonical_repo).expect("canonical repository identity should be valid");
    let repository_key = repository_spec.key();
    ensure_repository(&*home.keyed::<Repository>(), namespace, &repository_key, &repository_spec)
        .await
        .expect("repository create should succeed");
    let spec = ConvoySpec {
        started_by: None,
        title: None,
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
            repo_ref: repository_key,
            source_ref: git_ref.to_string(),
            target_ref: git_ref.to_string(),
            workspace_slug: repository_spec.leaf_slug(),
            subpaths: Vec::new(),
        }],
        r#ref: Some(git_ref.to_string()),
        project_ref: namespace.to_string(),
        adopted_checkout_refs: BTreeMap::new(),
        instruction: None,
        promises: Vec::new(),
        features: Default::default(),
    };
    let workflow = WorkflowSnapshot {
        cascade: None,
        stall_nudges: Default::default(),
        supervision: None,
        // This generic fixture has no exit. Tests that expect a dispatched
        // agent brief must declare one on their pinned workflow snapshot.
        exit: None,
        turn_delivery: Default::default(),
        vessels: vec![VesselRequirement {
            needs: Default::default(),
            name: task.to_string(),
            depends_on: Vec::new(),
            repository_refs: None,
            credential_refs: Default::default(),
            credential_scopes: Default::default(),
            credential_permissions: Default::default(),
            crew: vec![owing_tool("coder", "cargo test")],
        }],
    };
    (spec, workflow)
}

/// A tool crew `role` running `command`, owing a decision ledger: on the engine a convoy is
/// admitted only when it owes something.
pub fn owing_tool(role: &str, command: &str) -> CrewSpec {
    CrewSpec::builder()
        .role(role.to_string())
        .source(CrewSource::Tool { command: command.to_string() })
        .promises(vec![flotilla_resources::TemplatePromise::decision_ledger(role)])
        .build()
}

pub async fn create_kind(reads: &ResourceReads, namespace: &str, name: &str, spec: FulfilmentKindSpec) {
    reads.keyed::<FulfilmentKind>().create(namespace, &meta(name), spec).await.expect("fulfilment kind create should succeed");
}

pub async fn create_host_direct_kind(reads: &ResourceReads, namespace: &str, name: &str, host_ref: &str, pool: &str) {
    create_kind(
        reads,
        namespace,
        name,
        FulfilmentKindSpec::builder()
            .host_ref(host_ref.to_string())
            .pool(pool.to_string())
            .realisation(FulfilmentRealisation::HostDirect)
            .build(),
    )
    .await;
}

#[derive(bon::Builder)]
pub struct DockerKindFixture {
    pub name: String,
    pub host_ref: String,
    pub pool: String,
    pub image: String,
}

pub async fn create_docker_kind(reads: &ResourceReads, namespace: &str, fixture: DockerKindFixture) {
    create_kind(
        reads,
        namespace,
        &fixture.name,
        FulfilmentKindSpec::builder()
            .host_ref(fixture.host_ref)
            .pool(fixture.pool)
            .realisation(FulfilmentRealisation::DockerPerVessel { image: Some(fixture.image.into()) })
            .build(),
    )
    .await;
}

/// This host's direct environment, ready under its root, held by the engine `environments` serve.
pub fn create_ready_host_direct_environment(
    environments: &flotilla_provisioning_testkit::EnvironmentFixture,
    host_ref: &str,
    repo_default_dir: &str,
) -> flotilla_resources::environment_records::EnvironmentRecord {
    let name = format!("host-direct-{host_ref}");
    let spec = EnvironmentSpec {
        cloud_sandbox: None,
        provider_address: None,
        host_direct: Some(HostDirectEnvironmentSpec { host_ref: host_ref.to_string(), repo_default_dir: repo_default_dir.to_string() }),
        docker: None,
    };
    environments.put_ready(&name, &spec, None, repo_default_dir, Default::default());
    flotilla_resources::environment_records::EnvironmentRecords::find(environments.environments.as_ref(), &name)
        .expect("environment read")
        .expect("environment held")
}

/// A ready container environment `name`, launched from `docker`'s image, held by the engine
/// `environments` serve.
pub fn create_ready_docker_environment(
    environments: &flotilla_provisioning_testkit::EnvironmentFixture,
    name: &str,
    docker: DockerEnvironmentSpec,
) -> flotilla_resources::environment_records::EnvironmentRecord {
    let facts = flotilla_resources::environment_records::LaunchFacts {
        image_ref: Some(docker.image.clone()),
        local_image_id: Some("sha256:test-image".to_string()),
        ..Default::default()
    };
    let spec = EnvironmentSpec { cloud_sandbox: None, provider_address: None, host_direct: None, docker: Some(docker) };
    environments.put_ready(name, &spec, None, &format!("container-{name}"), facts);
    flotilla_resources::environment_records::EnvironmentRecords::find(environments.environments.as_ref(), name)
        .expect("environment read")
        .expect("environment held")
}

/// A ready clone `name` of `repo_url` in `env_ref` at `path`, held by the engine `clones` serve;
/// returns its launch.
pub fn create_ready_clone(
    clones: &flotilla_provisioning_testkit::CloneFixture,
    name: &str,
    repo_url: &str,
    env_ref: &str,
    path: &str,
) -> String {
    clones.put_named_ready(
        name,
        &CloneSpec {
            repo_ref: flotilla_resources::RepositoryKey(repo_key(&canonicalize_repo_url(repo_url).expect("repo URL should canonicalize"))),
            url: repo_url.to_string(),
            env_ref: env_ref.to_string(),
            path: path.to_string(),
        },
        Some("main"),
    )
}

#[derive(bon::Builder)]
pub struct ReadyCheckoutFixture {
    pub name: String,
    pub env_ref: String,
    pub git_ref: String,
    pub path: String,
    pub worktree: Option<flotilla_resources::CheckoutWorktreeSpec>,
    pub fresh_clone: Option<flotilla_resources::FreshCloneCheckoutSpec>,
}

/// A checkout the engine holds ready for convoy launch `convoy`, as a vessel's earlier request
/// left it: its latest launch, realised at its target path.
pub fn create_ready_checkout(
    checkouts: &flotilla_provisioning_testkit::CheckoutFixture,
    convoy: &str,
    fixture: ReadyCheckoutFixture,
) -> flotilla_resources::checkout_records::CheckoutRecord {
    let spec = match (fixture.worktree, fixture.fresh_clone) {
        (Some(worktree), None) => CheckoutSpec::Worktree(worktree),
        (None, Some(fresh_clone)) => CheckoutSpec::FreshClone(fresh_clone),
        (None, None) => panic!("ready checkout fixture must provide a checkout strategy"),
        (Some(_), Some(_)) => panic!("ready checkout fixture must provide exactly one checkout strategy"),
    };
    assert_eq!(spec.target_path(), Some(fixture.path.as_str()), "a checkout is realised at its target path");
    let holder = flotilla_resources::checkout_records::CheckoutHolder::Convoy(convoy.to_owned());
    let launch = checkouts.put_ready(&fixture.name, &spec, Some(&holder));
    checkouts.record(&launch)
}

/// `launch` as its home reads it while each of its works' vessels is ready and its eager seats
/// work, with `notes` of it.
pub fn running(launch: ConvoyRecord, notes: ConvoyNotes) -> ConvoyRead {
    let ready =
        WorkFacts { reading: VesselReading::At(VesselPhase::Ready), ready_at: None, started_at: None, finished_at: None, message: None };
    let vessels = &launch.admission.workflow_snapshot.vessels;
    let works = vessels.iter().map(|vessel| (vessel.name.clone(), ready.clone())).collect();
    let working = vessels
        .iter()
        .flat_map(|vessel| vessel.eagerly_started_roles().into_iter().map(|role| (vessel.name.clone(), role.to_string())))
        .collect();
    ConvoyRead::derived(launch, &works, &working, Some(notes), true)
}

/// `launch` with every promise of every seat kept.
pub fn kept(mut launch: ConvoyRecord) -> ConvoyRecord {
    for promise in launch.promises.values_mut().flat_map(BTreeMap::values_mut).flatten() {
        promise.state = PromiseState::Kept;
    }
    launch
}

#[derive(Default)]
pub struct ControllerLoopHarness {
    handles: Vec<JoinHandle<()>>,
}

impl ControllerLoopHarness {
    pub fn spawn<F>(&mut self, future: F)
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.handles.push(tokio::spawn(async move {
            let _ = future.await;
        }));
    }

    /// Aborts `handle` with the harness's loops.
    #[allow(dead_code)]
    pub fn hold(&mut self, handle: JoinHandle<()>) {
        self.handles.push(handle);
    }

    pub async fn wait_until<F, Fut>(&self, timeout: Duration, condition: F)
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = bool>,
    {
        wait_until(timeout, condition).await;
    }

    pub async fn shutdown(mut self) {
        for handle in self.handles.drain(..) {
            handle.abort();
            let _ = handle.await;
        }
    }
}

impl Drop for ControllerLoopHarness {
    fn drop(&mut self) {
        for handle in self.handles.drain(..) {
            handle.abort();
        }
    }
}

#[allow(dead_code)]
pub async fn wait_until<F, Fut>(timeout: Duration, mut condition: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition().await {
            return;
        }
        sleep(Duration::from_millis(20)).await;
    }
    panic!("condition was not satisfied within {:?}", timeout);
}

/// The record name the observer writes for a stored `(service, scope, number)`
/// change request spelling that needs no Forge directory.
pub fn cr_name(service: &str, scope: &str, number: u64) -> String {
    flotilla_resources::address::record_name(
        &flotilla_resources::address::stored_change_request_address(service, scope, number, &[]).expect("change request address"),
    )
    .expect("record name")
}

/// The engine's Messages at a home of its own, for a reader that reads no message. The home lives
/// as long as the process.
pub fn detached_messages() -> flotilla_crew::ports::MessagePath {
    let home: &'static EngineHome = Box::leak(Box::new(EngineHome::open("detached")));
    home.messages.messages()
}
