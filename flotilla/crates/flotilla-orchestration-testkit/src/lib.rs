//! Standing-convoy behavior scenarios driven by an injected controller.
use async_trait::async_trait;
use chrono::Utc;
use flotilla_admission::convoy_ensure::{ConvoyEnsureAdmission, ConvoyEnsureReconciler, StandingConvoyBackingInspector};
use flotilla_admission::reconcilers::convoy_ensure::EnsureReads;
use flotilla_agent::brief_artifact::BriefArtifactWriter;
use flotilla_config::ConfigStore;
use flotilla_protocol::{CommandAction, HostName, NodeId};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::BRIEF_ARTIFACTS_ANNOTATION;
use flotilla_resources::{
    CheckoutSpec as ResourceCheckoutSpec, Clock, Convoy as ResourceConvoy, ConvoyEnsure, Host as ResourceHost, InputMeta, Project,
    ProjectSpec, Repository, RepositoryKey, RepositorySpec, ResourceObject, WorkflowTemplate,
};
use flotilla_store::kind_ports::ApplyMeta;
use std::{sync::Arc, time::Duration};

use std::collections::{BTreeMap, BTreeSet};

use chrono::TimeZone;
use flotilla_charter::ops_entry::PRESENTS_AS_ANNOTATION;
use flotilla_charter::ops_entry::SOURCE_ENTRY_PATH_ANNOTATION;
use flotilla_charter::ops_entry::SOURCE_REPOSITORY_ANNOTATION;
use flotilla_discovery_testkit::fake_discovery;
use flotilla_projections::ports::{StandingRoleReading, StandingRoles};
use flotilla_protocol::StandingRoleHold;
use flotilla_resources::attentions::{OpenAttention, Sender};
use flotilla_resources::controller_patches;
use flotilla_resources::ConvoyEnsureSpec;
use flotilla_resources::ConvoyPhase;
use flotilla_resources::ConvoyStatus;
use flotilla_resources::CrewSource;
use flotilla_resources::CrewSpec;
use flotilla_resources::EnvironmentSpec as ResourceEnvironmentSpec;
use flotilla_resources::FulfilmentKindSpec;
use flotilla_resources::FulfilmentRealisation;
use flotilla_resources::HarnessFacts;
use flotilla_resources::HostSpec;
use flotilla_resources::HostStatus;
use flotilla_resources::ProjectRepositoryRole;
use flotilla_resources::ProjectRepositorySpec;
use flotilla_resources::RepositoryStatus;
use flotilla_resources::Selector;
use flotilla_resources::VesselRequirement;
use flotilla_resources::WorkflowTemplateSpec;
use flotilla_resources::GENERATION_LABEL;
use flotilla_resources::PROJECT_LABEL;
use flotilla_resources::ROLE_LABEL;
use flotilla_store_testkit::VirtualClock;

#[path = "ensure_scenarios/admission.rs"]
mod admission;
pub use admission::*;

mod in_process;
/// The daemon the scenarios compose, which a scenario controller is composed over.
pub use flotilla_core::in_process::InProcessDaemon;
pub use in_process::InProcessDiscoveryExt;
mod vessels;
pub use vessels::{run_vessels, RunningVessels};
#[path = "ensure_scenarios/retry.rs"]
mod retry;
pub use retry::*;
#[path = "ensure_scenarios/teardown.rs"]
mod teardown;
pub use teardown::*;
#[path = "ensure_scenarios/addressing.rs"]
mod addressing;
pub use addressing::*;

/// Injects the controller crate at the composition boundary without a production cycle. Each
/// call composes the controller over `daemon`'s ports, as the runtime does.
#[async_trait]
pub trait EnsureScenarioController: Send + Sync {
    fn create(&self, daemon: &InProcessDaemon) -> Arc<dyn ConvoyEnsureReconciler>;
    async fn dependency_hash(
        &self,
        daemon: &InProcessDaemon,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
    ) -> Result<String, String>;
    async fn start(&self, daemon: &InProcessDaemon, namespace: &str, ensure: &ResourceObject<ConvoyEnsure>) -> Result<String, String>;
}

/// What standing-convoy reconciliation at `daemon` reads, from its read surface.
pub fn ensure_reads(daemon: &InProcessDaemon) -> EnsureReads {
    let reads = daemon.resource_reads();
    EnsureReads {
        ensures: reads.queried(),
        declared: flotilla_store::Followed::new(reads.listed()),
        projects: reads.keyed(),
        repositories: reads.keyed(),
        workflows: reads.keyed(),
        fulfilment_kinds: reads.keyed(),
        hosts: reads.queried(),
        convoys: reads.queried(),
        cascade: flotilla_store::CascadeSources { projects: reads.keyed(), designations: reads.keyed(), crew_defaults: reads.queried() },
        reached: reads.reached(),
    }
}

/// The admission `daemon` serves its controller, for a scenario that drives one pass directly.
pub fn admission(daemon: &InProcessDaemon) -> &dyn ConvoyEnsureAdmission {
    daemon
}

async fn assert_independent_placement_snapshots(factory: &dyn EnsureScenarioController, replica_before_admission: bool) {
    // The second origin declared the ensure first, so it stays the ensure's home once the first
    // origin's copy replicates to it: an ensure belongs to its earliest declaration.
    let declared_later = standing_epoch() + chrono::Duration::seconds(1);
    let (first, first_reads, _first_clock, _first_temp) = standing_ensure_fixture_at(factory, "feta", true, declared_later).await;
    let (second, second_reads, _second_clock, _second_temp) = standing_ensure_fixture_for(factory, "udder", true).await;
    for daemon in [&first, &second] {
        configure_standing_ensure_agent(daemon, Vec::new()).await;
    }
    let replicate = |from: &InProcessDaemon, to: &InProcessDaemon| {
        flotilla_provisioning_testkit::replicate_home(&from.decided_store(), from.node_id().as_str(), &to.decided_store());
    };

    // Exercise both simultaneous first admissions and an already-visible replica.
    first.reconcile_convoy_ensures_once("flotilla").await.expect("first admission");
    if replica_before_admission {
        replicate(&first, &second);
    }
    second.reconcile_convoy_ensures_once("flotilla").await.expect("second admission");
    replicate(&first, &second);
    replicate(&second, &first);
    // A remote reference may still be in flight when the first origin releases
    // its convoy. The second admission must retain its own frozen placement.
    let first_convoy = first_reads.listed::<ResourceConvoy>().local("flotilla").await.expect("first convoys").remove(0);
    flotilla_store::PreparedSnapshotGarbageCollector::new(first_reads.listed(), first_reads.listed(), first_reads.listed(), "flotilla")
        .collect(&first_convoy.metadata.name)
        .await
        .expect("collect first origin snapshots");
    let second_convoy = second_reads.listed::<ResourceConvoy>().local("flotilla").await.expect("second convoys").remove(0);
    assert_ne!(
        first_convoy.metadata.annotations[flotilla_resources::PLACEMENT_SNAPSHOT_ANNOTATION],
        second_convoy.metadata.annotations[flotilla_resources::PLACEMENT_SNAPSHOT_ANNOTATION],
        "origins must own distinct snapshot identities even when replicas are visible"
    );
    let snapshot = &second_convoy.metadata.annotations[flotilla_resources::PLACEMENT_SNAPSHOT_ANNOTATION];
    second_reads.keyed::<FulfilmentKind>().get("flotilla", snapshot).await.expect("second origin retains its placement");
}

/// Admits convoy `record` at `daemon`'s home with `role`'s identity in `project`; returns its launch.
async fn create_identity_convoy(daemon: &InProcessDaemon, record: &str, role: &str, project: &str) -> String {
    let labels = BTreeMap::from([
        (PROJECT_LABEL.to_string(), project.to_string()),
        (ROLE_LABEL.to_string(), role.to_string()),
        (GENERATION_LABEL.to_string(), "1".to_string()),
    ]);
    let spec = ConvoySpec::builder()
        .workflow_ref("review".to_string())
        .project_ref(project.to_string())
        .role(role.to_string())
        .generation(1)
        .build();
    let mut convoy = flotilla_engine_convoys_testkit::convoy("flotilla", record, spec, flotilla_engine_convoys_testkit::single_agent(role));
    convoy.metadata.labels = labels;
    flotilla_engine_convoys_testkit::launch(&daemon.convoy_engine_path(), convoy).await
}

/// Lands convoy `name` at `daemon`'s home: an operator keeps its work, and it is delivered.
async fn land_convoy(daemon: &InProcessDaemon, name: &str) {
    let convoy = daemon.resource_reads().keyed::<ResourceConvoy>().get("flotilla", name).await.expect("convoy");
    let engine = convoy_engine(daemon);
    let scope = flotilla_resources::convoy::engine::VerdictScope { vessel: "work".to_string(), role: None };
    engine.keep_by_verdict(&convoy, &scope, "operator", "landed").await.expect("keep the work");
    engine.deliver(&convoy, "claim", &landed(&*engine)).await.expect("deliver");
}

/// Holds launch `name` of project `flotilla` as an unread message to its `role` seat does: ended,
/// it stays unretired while the message waits.
async fn hold_with_message(daemon: &InProcessDaemon, name: &str, role: &str) {
    let messages = daemon.message_primitives();
    let receiver = format!("flotilla/{name}/work/{role}");
    let intent =
        flotilla_engine_messages_testkit::intent("fleet/operator", &receiver, flotilla_resources::MessageRelation::Supervisor, "hold");
    messages.admit(&format!("hold-{role}-{}", name.replace('#', "-")), &intent).await.expect("the message admitted");
}

async fn seed_convoy_routing_row(
    daemon: &InProcessDaemon,
    record: &str,
    role: Option<&str>,
    project: &str,
    phase: flotilla_protocol::ConvoyPhase,
) {
    let resource =
        flotilla_protocol::ResourceRef::new("flotilla.work/v1", "Convoy", "flotilla", record).on_host(daemon.host_name().clone());
    let row = flotilla_protocol::ConvoyRow::builder()
        .home(daemon.host_name().clone())
        .resource(resource.clone())
        .maybe_address_role(role.map(str::to_string))
        .name(role.unwrap_or(record).to_string())
        .workflow_ref("review".to_string())
        .project_ref(project.to_string())
        .phase(phase)
        .build();
    daemon.aggregator_projection_state().await.write().await.local_rows.insert(resource, row);
}

/// Installs the engine `daemon` reads its environments, clones and checkouts from, on its decided
/// store, as the runtime's composition does; a scenario daemon is not composed by the runtime.
fn install_engine(daemon: &InProcessDaemon) {
    daemon.install_lifecycle_reads(engine(daemon).reads()).expect("install the engine's readings");
}

/// The standing role's holds open in `flotilla` at `daemon`'s home.
async fn open_holds(daemon: &InProcessDaemon) -> Vec<OpenAttention> {
    let open = daemon.attentions().open("flotilla", Some(Sender::Standing), None).await.expect("attentions");
    open.into_iter().filter(OpenAttention::is_hold).collect()
}

/// Every attention open in `flotilla` at `daemon`'s home.
async fn open_attentions(daemon: &InProcessDaemon) -> Vec<OpenAttention> {
    daemon.attentions().open("flotilla", None, None).await.expect("attentions")
}

/// A person acknowledges every message waiting for them at `daemon`'s home, and says how many.
async fn acknowledge_waiting(daemon: &InProcessDaemon) -> usize {
    let messages = daemon.message_primitives();
    let waiting = messages.person_messages("flotilla").await.expect("person messages");
    for (_, message) in &waiting {
        let record = flotilla_engine_messages::view::record_name(message.name()).expect("a message record");
        messages.acknowledge("flotilla", &record).await.expect("acknowledge");
    }
    waiting.len()
}

/// The engine over `daemon`'s decided store: one per store, so a scenario's writes go through the
/// same lifecycles its readings serve, and a daemon restarted over the store reads the same one.
fn engine(daemon: &InProcessDaemon) -> Arc<flotilla_provisioning_testkit::EngineFixture> {
    type Engines =
        std::sync::Mutex<Vec<(std::sync::Weak<dyn std::any::Any + Send + Sync>, Arc<flotilla_provisioning_testkit::EngineFixture>)>>;
    static ENGINES: std::sync::OnceLock<Engines> = std::sync::OnceLock::new();
    let service = daemon.decided_store();
    let held: Arc<dyn std::any::Any + Send + Sync> = service.clone();
    let mut engines = ENGINES.get_or_init(Engines::default).lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    engines.retain(|(store, _)| store.strong_count() > 0);
    if let Some((_, engine)) = engines.iter().find(|(store, _)| std::ptr::addr_eq(store.as_ptr(), Arc::as_ptr(&held))) {
        return Arc::clone(engine);
    }
    let engine = Arc::new(flotilla_provisioning_testkit::EngineFixture::over(service.home(), service.store()));
    engines.push((Arc::downgrade(&held), Arc::clone(&engine)));
    engine
}

/// The stamps project operations put on a definition they materialise for `project` from
/// `repository`: the project, and the repository and commit read.
fn project_ops_stamps(project: &str, repository: &RepositoryKey) -> BTreeMap<String, String> {
    BTreeMap::from([
        (MATERIALIZED_PROJECT_ANNOTATION.to_string(), project.to_string()),
        (SOURCE_REPOSITORY_ANNOTATION.to_string(), repository.to_string()),
        (SOURCE_COMMIT_ANNOTATION.to_string(), "abc123".to_string()),
    ])
}

/// The other home `home` writing for `daemon`, opened on first use. On the engine a record is
/// written only at its home; one written there reaches `daemon` as that home's log would, once
/// [`replicate_other_home`] sends it.
fn other_home(daemon: &InProcessDaemon, home: &str) -> Arc<flotilla_provisioning_testkit::OtherHome> {
    flotilla_provisioning_testkit::other_home_for(&daemon.decided_store(), home)
}

/// Sends what the other home `home` holds to `daemon`, heard now.
fn replicate_other_home(daemon: &InProcessDaemon, home: &str) {
    other_home(daemon, home).replicate_to(&daemon.decided_store());
}

/// Writes `project` at the other home `home` with its stamps, and sends that home to `daemon`.
async fn project_at_other_home(daemon: &InProcessDaemon, home: &str, project: &ResourceObject<Project>) {
    other_home(daemon, home).project(&project.metadata.name, &project.metadata.labels, &project.metadata.annotations, &project.spec).await;
    replicate_other_home(daemon, home);
}

fn test_meta(name: &str) -> InputMeta {
    InputMeta::builder().name(name.to_string()).build()
}

async fn standing_ensure_fixture(
    factory: &dyn EnsureScenarioController,
) -> (Arc<InProcessDaemon>, ResourceReads, Arc<VirtualClock>, tempfile::TempDir) {
    standing_ensure_fixture_for(factory, "local", true).await
}

async fn standing_ensure_fixture_for(
    factory: &dyn EnsureScenarioController,
    host: &str,
    materialize_ensure: bool,
) -> (Arc<InProcessDaemon>, ResourceReads, Arc<VirtualClock>, tempfile::TempDir) {
    standing_ensure_fixture_at(factory, host, materialize_ensure, standing_epoch()).await
}

/// The instant a standing fixture's daemon starts at.
fn standing_epoch() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 15, 12, 0, 0).single().expect("timestamp")
}

/// [`standing_ensure_fixture_for`], its daemon started, and its ensure declared, at `now`.
async fn standing_ensure_fixture_at(
    factory: &dyn EnsureScenarioController,
    host: &str,
    materialize_ensure: bool,
    now: chrono::DateTime<Utc>,
) -> (Arc<InProcessDaemon>, ResourceReads, Arc<VirtualClock>, tempfile::TempDir) {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("daemon.toml"), format!("machine_id = \"standing-{host}\"\n")).expect("daemon config");
    let clock = Arc::new(VirtualClock::new(now));
    let daemon = start_daemon(temp.path(), host, clock.clone()).await;
    let reads = daemon.resource_reads();
    flotilla_engine_messages_testkit::designate_fleet(&reads, "flotilla").await;
    daemon.install_convoy_ensure_reconciler(factory.create(&daemon)).await;
    let repository_spec = RepositorySpec::remote("https://github.com/acme/standing").expect("repository spec");
    let repository_key = repository_spec.key();
    reads
        .keyed::<Repository>()
        .create("flotilla", &test_meta(&repository_key.to_string()), repository_spec.clone())
        .await
        .expect("repository");
    create_host_direct_placement(&daemon, &format!("host-direct-{host}-vessels"), &format!("{host}-vessels")).await;
    create_standing_agent_placement(&daemon).await;
    if materialize_ensure {
        reads
            .keyed::<Project>()
            .create(
                "flotilla",
                &test_meta("standing-project"),
                ProjectSpec::builder()
                    .display_name("Standing Project".to_string())
                    .default_workflow_ref("quartermaster".to_string())
                    .repositories(vec![ProjectRepositorySpec {
                        charter_store: None,
                        repo: repository_key.clone(),
                        alias: Some("app".to_string()),
                        roles: BTreeSet::from([ProjectRepositoryRole::Code]),
                        subpath: None,
                        default_branch: Some("main".to_string()),
                    }])
                    .build(),
            )
            .await
            .expect("project");
    }
    reads
        .keyed::<WorkflowTemplate>()
        .create(
            "flotilla",
            &InputMeta::builder()
                .name(flotilla_charter::ops_entry::materialized_workflow_name("standing-project", "quartermaster"))
                .annotations(project_ops_stamps("standing-project", &repository_key))
                .build(),
            WorkflowTemplateSpec::builder()
                .vessels(vec![VesselRequirement::builder()
                    .name("work".to_string())
                    .repository_refs(vec![repository_key.clone()])
                    .crew(vec![governor()])
                    .build()])
                .build(),
        )
        .await
        .expect("standing workflow");
    if materialize_ensure {
        reads
            .keyed::<ConvoyEnsure>()
            .create(
                "flotilla",
                &InputMeta::builder()
                    .name("quartermaster".to_string())
                    .annotations(BTreeMap::from([
                        (MATERIALIZED_PROJECT_ANNOTATION.to_string(), "standing-project".to_string()),
                        (SOURCE_REPOSITORY_ANNOTATION.to_string(), repository_key.to_string()),
                        (SOURCE_COMMIT_ANNOTATION.to_string(), "abc123".to_string()),
                        (SOURCE_ENTRY_PATH_ANNOTATION.to_string(), "ops/quartermaster.md".to_string()),
                    ]))
                    .build(),
                ConvoyEnsureSpec {
                    project_ref: "standing-project".to_string(),
                    role: "quartermaster".to_string(),
                    driver_ref: None,
                    workflow_ref: "quartermaster".to_string(),
                    placement_policy: Some("standing-agent".to_string()),
                    escalation_reason: None,
                    repositories: vec![repository_key],
                    presents_as: Some("fleet".to_string()),
                    agent_overrides: Vec::new(),
                },
            )
            .await
            .expect("ensure declaration");
    }
    (daemon, reads, clock, temp)
}

/// A scenario daemon named `host` over the store in `dir`, on `clock`, reading the engine over its
/// decided store; a daemon started again over the same `dir` reads what the first one wrote.
async fn start_daemon(dir: &std::path::Path, host: &str, clock: Arc<VirtualClock>) -> Arc<InProcessDaemon> {
    let daemon = InProcessDaemon::new_with_resource_backend_and_clock(
        Vec::new(),
        Arc::new(ConfigStore::with_base(dir)),
        fake_discovery(false),
        HostName::new(host),
        clock,
        std::sync::Arc::new(flotilla_discovery_testkit::HostPeerOverlay::default()),
    )
    .await;
    install_engine(&daemon);
    daemon
}

/// A standing convoy's obligation is its agent seats' lifetime duties, so its governor is an
/// agent, placed where a harness is (#3108: the engine refuses a convoy that owes nothing). This
/// is the `standing-agent` kind such an ensure places onto, at `daemon`.
async fn create_standing_agent_placement(daemon: &InProcessDaemon) {
    let facts = BTreeMap::from([(
        "standing-agent".into(),
        flotilla_resources::FulfilmentFacts {
            harnesses: BTreeMap::from([("codex".into(), HarnessFacts { version: "0.160.0".into(), models: BTreeMap::new() })]),
            ..Default::default()
        },
    )]);
    create_docker_placement(daemon, "standing-agent", "standing-agent-host", BTreeSet::new(), facts).await;
}

struct VerifiedDeadBacking;

#[async_trait]
impl StandingConvoyBackingInspector for VerifiedDeadBacking {
    async fn verify_backing_dead(&self, _convoy: &ResourceObject<ResourceConvoy>) -> Result<(), String> {
        Ok(())
    }
}

struct RecordlessBacking;

#[async_trait]
impl StandingConvoyBackingInspector for RecordlessBacking {
    async fn verify_backing_dead(&self, _convoy: &ResourceObject<ResourceConvoy>) -> Result<(), String> {
        Err("no backing environment evidence is available".to_string())
    }
}

/// The engine's Convoy path at `daemon`'s home.
fn convoy_engine(daemon: &InProcessDaemon) -> Arc<dyn flotilla_resources::convoy::engine::EngineConvoys> {
    daemon.convoy_engine_path()
}

/// Settlement's evidence for a convoy an operator lands: none of it read, from the log as it is.
fn landed(engine: &dyn flotilla_resources::convoy::engine::EngineConvoys) -> flotilla_resources::convoy::engine::SettlementEvidence {
    flotilla_resources::convoy::engine::SettlementEvidence::after(engine.position().expect("position"))
}

/// Admits convoy `name` at `daemon`'s home as admission would, its one agent seat owing the
/// work of vessel `work`, and ends it as `phase` says when that is Failed or Abandoned. Returns
/// its launch's name: on the engine an operator's convoy is a launch (#3108).
async fn launch_convoy(daemon: &InProcessDaemon, name: &str, spec: ConvoySpec, phase: ConvoyPhase) -> String {
    let status = ConvoyStatus { phase, ..flotilla_engine_convoys_testkit::single_agent("governor") };
    flotilla_engine_convoys_testkit::launch(
        &daemon.convoy_engine_path(),
        flotilla_engine_convoys_testkit::convoy("flotilla", name, spec, status),
    )
    .await
}

/// Ends generation `name` Failed at `daemon`'s home now, as its work failing would. Status is
/// derived on the engine (#3108), so the failure is the engine's edge, not a status write.
async fn fail_generation(daemon: &InProcessDaemon, name: &str, reason: &str) {
    let convoy = daemon.resource_reads().keyed::<ResourceConvoy>().get("flotilla", name).await.expect("generation");
    convoy_engine(daemon).fail(&convoy, "operator", reason).await.expect("fail generation");
}

/// An operator abandons generation `name` at `daemon`'s home: on the engine a convoy ends and is
/// never deleted (#3108), so this is what reaping a live generation is.
async fn abandon_generation(daemon: &InProcessDaemon, name: &str) {
    let convoy = daemon.resource_reads().keyed::<ResourceConvoy>().get("flotilla", name).await.expect("generation");
    convoy_engine(daemon).abandon(&convoy, "operator", "operator reap").await.expect("abandon generation");
}

/// The fixture's standing role, `quartermaster` of `standing-project`, as `daemon` reads it from
/// its generations, their attention and its project (#3108): the ensure stores none of it.
async fn quartermaster(daemon: &InProcessDaemon) -> StandingRoleReading {
    StandingRoles::reading(daemon, "flotilla", "standing-project", "quartermaster").await.expect("the standing role reads")
}

async fn fail_ensured_generation(daemon: &InProcessDaemon) -> String {
    let convoy_ref = quartermaster(daemon).await.convoy_ref.expect("live generation");
    fail_generation(daemon, &convoy_ref, "placement failed").await;
    convoy_ref
}

async fn fail_latest_ensured_generation(daemon: &InProcessDaemon, clock: &VirtualClock) -> String {
    let convoy = daemon
        .resource_reads()
        .listed::<ResourceConvoy>()
        .local("flotilla")
        .await
        .expect("generations")
        .into_iter()
        .max_by_key(|convoy| convoy.spec.generation)
        .expect("latest generation");
    // It fails as soon as it was admitted, which the engine's view gives as its start.
    clock.set(convoy.status.as_ref().and_then(|status| status.started_at).expect("an admitted generation's start"));
    fail_generation(daemon, &convoy.metadata.name, "placement failed").await;
    convoy.metadata.name
}

/// Sets the standing ensure's agent overrides; the fixture already placed its governor agent.
async fn configure_standing_ensure_agent(daemon: &InProcessDaemon, overrides: Vec<flotilla_protocol::AgentOverride>) {
    let ensures = daemon.resource_reads().keyed::<ConvoyEnsure>();
    let mut ensure = ensures.get("flotilla", "quartermaster").await.expect("standing ensure");
    ensure.spec.agent_overrides = overrides;
    ensures
        .update("flotilla", &InputMeta::from(&ensure.metadata), &ensure.metadata.resource_version, ensure.spec)
        .await
        .expect("update standing ensure");
}

/// The standing workflow's governor: an agent seat on a codex harness.
fn governor() -> CrewSpec {
    CrewSpec::builder()
        .role("governor".to_string())
        .source(CrewSource::Agent {
            selector: Selector { capability: "governor".to_string(), adapter: Some("codex".to_string()), model: None, shape: None },
            prompt: None,
            brief_template: None,
        })
        .build()
}

async fn admitted_standing_workflow(daemon: &InProcessDaemon) -> WorkflowTemplateSpec {
    daemon.reconcile_convoy_ensures_once("flotilla").await.expect("admit standing convoy");
    let reads = daemon.resource_reads();
    let convoy = reads
        .listed::<ResourceConvoy>()
        .local("flotilla")
        .await
        .expect("list admitted convoys")
        .into_iter()
        .next()
        .expect("admitted convoy");
    let snapshot = convoy.metadata.annotations.get(flotilla_resources::WORKFLOW_SNAPSHOT_ANNOTATION).expect("workflow snapshot annotation");
    reads.keyed::<WorkflowTemplate>().get("flotilla", snapshot).await.expect("workflow snapshot").spec
}

#[derive(Default)]
struct RecordingBriefArtifacts {
    writes: tokio::sync::Mutex<Vec<(String, String, Vec<u8>)>>,
}

#[async_trait]
impl BriefArtifactWriter for RecordingBriefArtifacts {
    async fn put_brief(
        &self,
        _namespace: &str,
        convoy: &str,
        role: &str,
        subject: &str,
        content: &[u8],
        _charter_commit: Option<&str>,
    ) -> Result<String, String> {
        assert_eq!(subject, convoy);
        self.writes.lock().await.push((convoy.to_string(), role.to_string(), content.to_vec()));
        Ok(format!("{:x}", Sha256::digest(content)))
    }
}

async fn set_ensure_driver(reads: &ResourceReads, driver_ref: &str) {
    let ensures = reads.keyed::<ConvoyEnsure>();
    let ensure = ensures.get("flotilla", "quartermaster").await.expect("ensure");
    let mut spec = ensure.spec;
    spec.driver_ref = Some(driver_ref.to_string());
    ensures
        .update("flotilla", &InputMeta::from(&ensure.metadata), &ensure.metadata.resource_version, spec)
        .await
        .expect("set ensure driver");
}

async fn placement_kind(daemon: &InProcessDaemon, name: &str, host_ref: &str) -> ResourceObject<FulfilmentKind> {
    daemon
        .resource_reads()
        .keyed::<FulfilmentKind>()
        .create(
            "flotilla",
            &test_meta(name),
            FulfilmentKindSpec::builder()
                .host_ref(host_ref.to_string())
                .pool("fake-terminals".to_string())
                .realisation(FulfilmentRealisation::HostDirect)
                .build(),
        )
        .await
        .expect("fulfilment kind")
}

/// A ready host with room for vessels, advertising the fixture providers and `facts`. Its
/// heartbeat, and when its home was last heard, stay fresh however far a scenario advances its
/// virtual clock.
async fn create_placement_host(
    daemon: &InProcessDaemon,
    host_ref: &str,
    capabilities: BTreeMap<String, serde_json::Value>,
    facts: BTreeMap<String, flotilla_resources::FulfilmentFacts>,
) {
    let fresh_until = flotilla_resources::clock::now() + ChronoDuration::days(365);
    let spec = HostSpec { display_name: host_ref.to_string(), connection: Default::default(), ..HostSpec::default() };
    let mut capabilities = capabilities;
    capabilities.insert(
        flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY.into(),
        serde_json::json!(flotilla_discovery_testkit::environment::ready_placement_advertisements()),
    );
    let status = HostStatus {
        capabilities,
        fulfilment_facts: facts,
        heartbeat_at: Some(fresh_until),
        ready: true,
        disk_free_bytes: Some(100 * 1024 * 1024 * 1024),
        admission_free_space_floor_bytes: Some(20 * 1024 * 1024 * 1024),
        ..HostStatus::default()
    };
    // Another host's Host is written at that host's home and heard here, as its daemon publishes it.
    flotilla_provisioning_testkit::put_host_at_its_home_heard(&daemon.decided_store(), host_ref, &spec, Some(&status), fresh_until).await;
}

/// Registers the host-direct kind standing convoys place onto.
async fn create_host_direct_placement(daemon: &InProcessDaemon, kind_name: &str, host_ref: &str) {
    create_placement_host(daemon, host_ref, BTreeMap::new(), BTreeMap::new()).await;
    placement_kind(daemon, kind_name, host_ref).await;
}

async fn create_docker_placement(
    daemon: &InProcessDaemon,
    kind_name: &str,
    host_ref: &str,
    held_credentials: BTreeSet<String>,
    facts: BTreeMap<String, flotilla_resources::FulfilmentFacts>,
) {
    create_placement_host(
        daemon,
        host_ref,
        BTreeMap::from([
            (flotilla_resources::HELD_CREDENTIALS_CAPABILITY.to_string(), serde_json::json!(held_credentials)),
            ("docker".to_string(), serde_json::json!(true)),
            ("os".to_string(), serde_json::json!("linux")),
        ]),
        facts,
    )
    .await;
    daemon
        .resource_reads()
        .keyed::<FulfilmentKind>()
        .create(
            "flotilla",
            &test_meta(kind_name),
            FulfilmentKindSpec::builder()
                .host_ref(host_ref.to_string())
                .pool("fake-terminals".to_string())
                .grants(BTreeSet::from([
                    flotilla_resources::FulfilmentGrant::platform("linux".to_string()),
                    flotilla_resources::FulfilmentGrant::network("scoped".to_string()),
                ]))
                .realisation(FulfilmentRealisation::DockerPerVessel {
                    image: Some(flotilla_resources::PlacementImageSource::Literal("crew:latest".into())),
                })
                .build(),
        )
        .await
        .expect("kind create");
}

use chrono::Duration as ChronoDuration;
use flotilla_charter::ops_entry::{MATERIALIZED_PROJECT_ANNOTATION, SOURCE_COMMIT_ANNOTATION};
use flotilla_protocol::PrincipalRef;
use flotilla_resources::{ConvoySpec, FulfilmentKind};
use flotilla_store::apply_status_patch as apply_resource_status_patch;
use sha2::{Digest, Sha256};

use flotilla_admission::convoy_admission::refuse_live_convoy_in;
