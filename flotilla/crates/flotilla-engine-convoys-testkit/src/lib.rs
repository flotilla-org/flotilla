//! The engine Convoy path for tests (#3108): a home's [`Convoys`] over a decided store, its
//! readers' records served through a read surface as Convoy and its old-shape writer as the
//! [`EngineConvoyPath`], the way the composition root installs them; and launches admitted on it
//! the way admission admits them.

use std::sync::Arc;

mod counted;
mod home;

pub use counted::KeyedGets;
use counted::{Meter, WithConvoys};
use flotilla_engine_convoys::{convoy_engine::ConvoyEngine, convoy_records::EngineConvoyRecords, convoys::Convoys};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    convoy::engine::{engine_name, set_notes, EngineConvoyPath, SettlementEvidence, VerdictScope},
    lifecycle_reads::LifecycleReads,
    Clock, Convoy, ConvoyPhase, ConvoySpec, ConvoyStatus, CrewSource, CrewSpec, ObjectMeta, ResourceObject, Selector, VesselRequirement,
    WorkflowSnapshot,
};
use flotilla_schema_sqlite::stream::Service;
use flotilla_store::ConvoyViews;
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
    /// write, so launches, vessels and terminals share a log) on `clock`, and serves its launches
    /// through `surface` as Convoy under `namespace`, composed with the vessels and terminals
    /// `reads` serves.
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
        // The views hear their changes from the store's log, on the test's runtime.
        drop(records.follow().expect("follow the convoy log"));
        let meter = Arc::new(Meter::default());
        let reads: Arc<dyn LifecycleReads> = Arc::new(WithConvoys::new(reads, Arc::clone(&records), Arc::clone(&meter)));
        flotilla_provisioning_testkit::serve(surface, Arc::new(ConvoyViews::new(namespace, Arc::clone(&reads))));
        let path: EngineConvoyPath = Arc::new(ConvoyEngine::new(Arc::clone(&convoys), surface.listed(), clock));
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

    /// The lifecycle reads the views compose with, with this home's convoys added.
    pub fn reads(&self) -> &Arc<dyn LifecycleReads> {
        &self.reads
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
    pub async fn launch(&self, convoy: ResourceObject<Convoy>) -> String {
        launch(&self.path, convoy).await
    }
}

/// Admits `convoy` on `path` as the next launch of what it is a launch of, the way admission
/// does: its spec, labels and annotations as they are and its status's workflow snapshot frozen.
/// The status's other fields this home notes are kept as its notes, and a status that ended
/// Failed or Abandoned ends the launch so. Returns the launch's name.
pub async fn launch(path: &EngineConvoyPath, mut convoy: ResourceObject<Convoy>) -> String {
    let engine = path;
    let of = engine_name(&convoy).expect("a convoy names what it is a launch of");
    let launch = engine.reserve(&of).await.expect("reserve a launch");
    convoy.metadata.name = launch.clone();
    engine.admit_reserved(&convoy, &[]).await.expect("admit the launch");
    if let Some(status) = &convoy.status {
        set_notes(path, &launch, status);
        match status.phase {
            ConvoyPhase::Failed => engine.fail(&convoy, "operator", "failed").await.expect("fail the launch"),
            ConvoyPhase::Abandoned => engine.abandon(&convoy, "operator", "abandoned").await.expect("abandon the launch"),
            _ => {}
        }
    }
    launch
}

/// Keeps the promises of every work of launch `convoy` at `path`'s home, as an operator's verdict
/// on each: it reads Landing.
pub async fn keep_all(path: &EngineConvoyPath, convoy: &ResourceObject<Convoy>) {
    let engine = path;
    let snapshot = convoy.status.as_ref().and_then(|status| status.workflow_snapshot.as_ref()).expect("a launch's frozen workflow");
    for vessel in &snapshot.vessels {
        let scope = VerdictScope { vessel: vessel.name.clone(), role: None };
        engine.keep_by_verdict(convoy, &scope, "operator", "kept").await.expect("keep the work");
    }
}

/// [`keep_all`], then delivers launch `convoy`: it reads Landed.
pub async fn land(path: &EngineConvoyPath, convoy: &ResourceObject<Convoy>) {
    keep_all(path, convoy).await;
    path.deliver(convoy, "claim", &SettlementEvidence::after(path.position().expect("position"))).await.expect("deliver the launch");
}

/// Convoy `name` in `namespace` as admission hands it to the engine: `spec`, and `status` with
/// its frozen workflow snapshot.
pub fn convoy(namespace: &str, name: &str, spec: ConvoySpec, status: ConvoyStatus) -> ResourceObject<Convoy> {
    ResourceObject {
        metadata: ObjectMeta {
            name: name.to_owned(),
            namespace: namespace.to_owned(),
            resource_version: String::new(),
            labels: Default::default(),
            annotations: Default::default(),
            owner_references: Vec::new(),
            finalizers: Vec::new(),
            deletion_timestamp: None,
            creation_timestamp: flotilla_resources::clock::now(),
            merge: None,
        },
        spec,
        status: Some(status),
    }
}

/// An agent seat for `role`, as a workflow declares one: on the engine a convoy owes its agent
/// seats' work, so a convoy needs one to be admitted.
pub fn agent(role: &str) -> CrewSpec {
    CrewSpec::builder()
        .role(role.to_owned())
        .source(CrewSource::Agent { selector: Selector::for_capability("code"), prompt: None, brief_template: None })
        .build()
}

/// A status whose frozen workflow has one vessel, `work`, crewed by an [`agent`] seat for `role`:
/// the least a convoy owes to be admitted.
pub fn single_agent(role: &str) -> ConvoyStatus {
    ConvoyStatus {
        workflow_snapshot: Some(WorkflowSnapshot {
            cascade: None,
            vessels: vec![VesselRequirement::builder().name("work".to_owned()).crew(vec![agent(role)]).build()],
            exit: None,
            turn_delivery: Default::default(),
            stall_nudges: Default::default(),
            supervision: None,
        }),
        ..ConvoyStatus::default()
    }
}
