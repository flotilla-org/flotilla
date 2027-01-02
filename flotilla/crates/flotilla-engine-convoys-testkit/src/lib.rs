//! The engine Convoy path for tests (#3108): a home's [`Convoys`] over a decided store, its
//! records served through lifecycle reads and its writer as the [`EngineConvoyPath`], the way the
//! composition root installs them; and launches admitted on it the way admission admits them.

use std::sync::Arc;

mod counted;
mod home;

pub use counted::KeyedGets;
use counted::{Meter, WithConvoys};
use flotilla_engine_convoys::{convoy_engine::ConvoyEngine, convoy_records::EngineConvoyRecords, convoys::Convoys};
use flotilla_engine_store::stream::Service;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    convoy::engine::{split_launch, EngineConvoyPath, OpenStanding, SettlementEvidence, VerdictScope},
    convoy_reads::{self, ConvoyRead},
    convoy_records::{ConvoyNotes, ConvoyRecord},
    lifecycle_reads::LifecycleReads,
    AdmissionDocument, Clock, ConvoySpec, CrewSource, CrewSpec, DeclaredRole, Selector, StandingConfiguration, VesselRequirement,
    WorkflowSnapshot,
};
pub use home::EngineHome;

/// One home's engine Convoy path; a decided store it opened lives as long as this value.
pub struct EngineConvoysHome {
    convoys: Arc<Convoys>,
    reads: Arc<dyn LifecycleReads>,
    records: Arc<EngineConvoyRecords>,
    meter: Arc<Meter>,
    path: EngineConvoyPath,
    _dir: Option<tempfile::TempDir>,
}

impl EngineConvoysHome {
    /// Opens the Convoy path over decided store `service` (the one a test's other engine paths
    /// write, so launches, vessels and terminals share a log) on `clock`, its launches read
    /// beside the vessels and terminals `reads` serves; it reads the forges `surface` lists in
    /// `namespace`.
    pub fn over(
        service: &Arc<Service>,
        namespace: &str,
        surface: &ResourceReads,
        clock: Arc<dyn Clock>,
        reads: Arc<dyn LifecycleReads>,
    ) -> Self {
        let home = service.home().to_owned();
        // The daemon declares this as it opens its store; a test's store is opened by kits that
        // know nothing of convoys, so it is declared here, before any of its snapshots is served.
        flotilla_engine_convoys::convoys::declare_carried(service);
        let convoys = Arc::new(Convoys::open(&home, service).expect("engine Convoy home"));
        let stalls = flotilla_engine_messages::awaiting::OpenAwaiting::open(service).expect("the open AwaitingReply records");
        let records =
            EngineConvoyRecords::new(&home, Arc::clone(service), Arc::clone(convoys.memory()), stalls).expect("the convoys' records");
        let records = Arc::new(records);
        // The records hear their changes from the store's log, on the test's runtime.
        drop(records.follow().expect("follow the convoy log"));
        let meter = Arc::new(Meter::default());
        let reads: Arc<dyn LifecycleReads> = Arc::new(WithConvoys::new(reads, Arc::clone(&records), Arc::clone(&meter)));
        let path: EngineConvoyPath = Arc::new(ConvoyEngine::new(Arc::clone(&convoys), surface.listed(), namespace, clock));
        Self { convoys, reads, records, meter, path, _dir: None }
    }

    /// The keyed gets made through [`Self::reads`] so far, for read-cost tests.
    pub fn keyed_gets(&self) -> KeyedGets {
        self.meter.gets()
    }

    /// The convoy listings made through [`Self::reads`] so far, for read-cost tests.
    pub fn convoy_listings(&self) -> u64 {
        self.meter.convoy_listings()
    }

    /// The reads of vessels' held sessions made through [`Self::reads`] so far, one vessel or
    /// several at once, for read-cost tests.
    pub fn held_session_reads(&self) -> u64 {
        self.meter.held_session_reads()
    }

    /// The lifecycle reads this home was opened over, with this home's convoys added.
    pub fn reads(&self) -> &Arc<dyn LifecycleReads> {
        &self.reads
    }

    /// From now, a vessel of convoy `name` does not read: a read of its vessels is refused.
    pub fn refuse_vessels_of(&self, name: &str) {
        *self.meter.unread_crew.lock().expect("the unread crew") = Some(name.to_owned());
    }

    /// `reads` with this home's convoys added, as [`Self::reads`] adds them.
    pub fn serving(&self, reads: Arc<dyn LifecycleReads>) -> Arc<dyn LifecycleReads> {
        Arc::new(WithConvoys::new(reads, Arc::clone(&self.records), Arc::clone(&self.meter)))
    }

    /// [`Self::over`] a new decided store at `home`, which lives as long as the value.
    pub fn open(home: &str, namespace: &str, surface: &ResourceReads, clock: Arc<dyn Clock>, reads: Arc<dyn LifecycleReads>) -> Self {
        let dir = tempfile::tempdir().expect("decided store directory");
        let opened = Self::open_in(dir.path(), home, namespace, surface, clock, reads);
        Self { _dir: Some(dir), ..opened }
    }

    /// [`Self::over`] a new decided store at `home` in `dir`, which the caller keeps: the
    /// [`path`](Self::path) keeps the store open after this value is dropped.
    pub fn open_in(
        dir: &std::path::Path,
        home: &str,
        namespace: &str,
        surface: &ResourceReads,
        clock: Arc<dyn Clock>,
        reads: Arc<dyn LifecycleReads>,
    ) -> Self {
        let registry = flotilla_engine_store::registry().expect("engine kind registry");
        let service = Arc::new(Service::open(&dir.join("decided.sqlite"), home, registry).expect("decided store"));
        Self::over(&service, namespace, surface, clock, reads)
    }

    /// The path, as the crew and admission take it.
    pub fn path(&self) -> EngineConvoyPath {
        Arc::clone(&self.path)
    }

    /// The engine's convoys at this home.
    pub fn convoys(&self) -> &Arc<Convoys> {
        &self.convoys
    }

    /// Admits `convoy` on this home's path; see [`launch`].
    pub async fn launch(&self, convoy: ConvoyRecord) -> String {
        launch(&self.path, ConvoyRecord { home: self.convoys.home().to_owned(), ..convoy }).await
    }

    /// Launch `launch` as this home reads it now, with the crew its vessels and sessions show.
    pub fn convoy(&self, launch: &str) -> ConvoyRead {
        convoy_reads::held(self.reads.as_ref(), launch).expect("read the launch")
    }

    /// This home's convoys that have not retired, as it reads them.
    pub fn listed(&self) -> Vec<ConvoyRead> {
        let records = self.reads.convoys().expect("this home's convoys");
        let here = records.at(records.home()).expect("list the launches");
        convoy_reads::of(self.reads.as_ref(), here).expect("read the launches").convoys
    }

    /// Changes this home's notes on launch `launch`.
    pub fn note(&self, launch: &str, change: impl FnOnce(&mut ConvoyNotes)) {
        self.path.memory().update(launch, change);
    }
}

/// Opens standing role `role` of `project` on `path`, as its declaration does, running workflow
/// `standing` over no repositories: its crew has not started (#5633). Returns the convoy's name.
pub async fn open_role(path: &EngineConvoyPath, project: &str, role: &str) -> String {
    let configuration = StandingConfiguration::builder().workflow_ref("standing".to_owned()).repositories(Vec::new()).build();
    let declared = DeclaredRole::builder().role(role.to_owned()).configuration(configuration).build();
    path.open_standing(&OpenStanding { project: project.to_owned(), declared }).await.expect("open the role's convoy")
}

/// Admits `convoy` on `path` as the next launch of what it is a launch of, the way admission
/// does. Returns the launch's name.
pub async fn launch(path: &EngineConvoyPath, mut convoy: ConvoyRecord) -> String {
    let launch = path.reserve(&convoy.launch_of).await.expect("reserve a launch");
    convoy.name = launch.clone();
    path.admit_reserved(&convoy, &[]).await.expect("admit the launch");
    launch
}

/// Keeps the promises of every work of launch `convoy` at `path`'s home, as an operator's verdict
/// on each: it reads Landing.
pub async fn keep_all(path: &EngineConvoyPath, convoy: &ConvoyRecord) {
    for vessel in &convoy.workflow().vessels {
        let scope = VerdictScope { vessel: vessel.name.clone(), role: None };
        path.keep_by_verdict(convoy, &scope, "kept").await.expect("keep the work");
    }
}

/// [`keep_all`], then delivers launch `convoy`: it reads Landed.
pub async fn land(path: &EngineConvoyPath, convoy: &ConvoyRecord) {
    keep_all(path, convoy).await;
    path.deliver(convoy, "claim", &SettlementEvidence::after(path.position().expect("position"))).await.expect("deliver the launch");
}

/// Convoy `name` as admission hands it to the engine: `spec`, with `workflow` frozen. `name` may
/// name the launch; one that does not is its first.
pub fn convoy(name: &str, spec: ConvoySpec, workflow: WorkflowSnapshot) -> ConvoyRecord {
    let launch = if split_launch(name).is_some() { name.to_owned() } else { format!("{name}#1") };
    let admission = AdmissionDocument::of(name, &spec, workflow);
    ConvoyRecord::admitting(&launch, "", spec, admission, flotilla_resources::clock::now()).expect("a convoy names its launch")
}

/// An agent seat for `role`, as a workflow declares one: on the engine a convoy owes its agent
/// seats' work, so a convoy needs one to be admitted.
pub fn agent(role: &str) -> CrewSpec {
    CrewSpec::builder()
        .role(role.to_owned())
        .source(CrewSource::Agent { selector: Selector::for_capability("code"), prompt: None, brief_template: None })
        .build()
}

/// A frozen workflow of one vessel, `work`, crewed by an [`agent`] seat for `role`: the least a
/// convoy owes to be admitted.
pub fn single_agent(role: &str) -> WorkflowSnapshot {
    workflow(vec![VesselRequirement::builder().name("work".to_owned()).crew(vec![agent(role)]).build()])
}

/// A frozen workflow of `vessels`, everything else as a workflow that names nothing.
pub fn workflow(vessels: Vec<VesselRequirement>) -> WorkflowSnapshot {
    WorkflowSnapshot {
        cascade: None,
        vessels,
        exit: None,
        turn_delivery: Default::default(),
        stall_nudges: Default::default(),
        supervision: None,
    }
}
