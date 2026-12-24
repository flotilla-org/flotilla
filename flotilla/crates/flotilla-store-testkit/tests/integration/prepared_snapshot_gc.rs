use std::collections::BTreeMap;

use flotilla_protocol::NodeId;
use flotilla_provisioning_testkit::{EngineReads, ENGINE_NAMESPACE as NS};
use flotilla_resources::{
    Convoy, ConvoySpec, FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation, InputMeta, ObjectMeta, ReadResourceList,
    ReadResourceObject, ResourceError, ResourceObject, ResourceProvenance, WorkflowTemplate, WorkflowTemplateSpec, CONVOY_LABEL,
    PLACEMENT_SNAPSHOT_ANNOTATION, PLACEMENT_SNAPSHOT_KIND, PREPARED_SNAPSHOT_LABEL, WORKFLOW_SNAPSHOT_ANNOTATION, WORKFLOW_SNAPSHOT_KIND,
};
use flotilla_store::{PreparedSnapshotGarbageCollector, ViewSnapshot};

fn placement() -> FulfilmentKindSpec {
    FulfilmentKindSpec::builder().host_ref("remote".into()).pool("remote".into()).realisation(FulfilmentRealisation::HostDirect).build()
}

fn prepared_meta(name: &str, kind: &str) -> InputMeta {
    InputMeta::builder().name(name.to_string()).labels(BTreeMap::from([(PREPARED_SNAPSHOT_LABEL.to_string(), kind.to_string())])).build()
}

/// A snapshot of `kind` as admission writes it: labelled with its convoy.
fn owned_meta(name: &str, kind: &str, convoy: &str) -> InputMeta {
    let mut meta = prepared_meta(name, kind);
    meta.labels.insert(CONVOY_LABEL.to_string(), convoy.to_string());
    meta
}

fn workflow() -> WorkflowTemplateSpec {
    WorkflowTemplateSpec::builder().vessels(Vec::new()).build()
}

/// Convoy `name` running on the workflow and placement snapshots named, as `provenance` reads it.
fn convoy(name: &str, workflow_snapshot: &str, placement_snapshot: &str, provenance: ResourceProvenance) -> ReadResourceObject<Convoy> {
    let object = ResourceObject::<Convoy> {
        metadata: ObjectMeta {
            name: name.into(),
            namespace: NS.into(),
            resource_version: "1".into(),
            labels: BTreeMap::new(),
            annotations: BTreeMap::from([
                (WORKFLOW_SNAPSHOT_ANNOTATION.to_string(), workflow_snapshot.to_string()),
                (PLACEMENT_SNAPSHOT_ANNOTATION.to_string(), placement_snapshot.to_string()),
            ]),
            owner_references: Vec::new(),
            finalizers: Vec::new(),
            deletion_timestamp: None,
            creation_timestamp: flotilla_resources::clock::now(),
            merge: None,
        },
        spec: ConvoySpec::builder()
            .workflow_ref("logical-workflow".to_string())
            .placement_policy("logical-placement".to_string())
            .project_ref("flotilla".to_string())
            .build(),
        status: None,
    };
    ReadResourceObject { object, provenance }
}

/// The convoys `items`, as the collector reads them at home `author`.
fn convoys(items: Vec<ReadResourceObject<Convoy>>) -> ViewSnapshot {
    let mut snapshot = ViewSnapshot::new(Some(NodeId::new("author")));
    snapshot.insert(NS, ReadResourceList { items }).expect("convoys");
    snapshot
}

fn collector(engine: &EngineReads, convoys: &ViewSnapshot) -> PreparedSnapshotGarbageCollector {
    PreparedSnapshotGarbageCollector::new(convoys.listed(), engine.listed(), engine.listed(), NS)
}

// Another home's convoy keeps the snapshots it runs on, though this home's convoy of that name is
// being released; once it is gone they are released.
#[tokio::test(start_paused = true)]
async fn replicated_convoy_keeps_an_authored_snapshot_alive() {
    let engine = EngineReads::open("author");
    let (workflow_name, placement_name) = ("workflow-snapshot-012345abcdef", "placement-snapshot-012345abcdef");
    engine
        .keyed::<WorkflowTemplate>()
        .create(NS, &owned_meta(workflow_name, WORKFLOW_SNAPSHOT_KIND, "remote-convoy"), workflow())
        .await
        .expect("author workflow snapshot");
    engine
        .keyed::<FulfilmentKind>()
        .create(NS, &owned_meta(placement_name, PLACEMENT_SNAPSHOT_KIND, "remote-convoy"), placement())
        .await
        .expect("author placement snapshot");
    let remote = ResourceProvenance::Replica { origin_root: NodeId::new("remote"), last_synced_at: flotilla_resources::clock::now() };
    let both = convoys(vec![
        convoy("remote-convoy", workflow_name, placement_name, ResourceProvenance::Local),
        convoy("remote-convoy", workflow_name, placement_name, remote),
    ]);
    let retained = collector(&engine, &both).collect("remote-convoy").await.expect("collect while the local convoy is released");
    assert_eq!((retained.workflows_deleted, retained.placements_deleted), (0, 0));

    let local_only = convoys(vec![convoy("remote-convoy", workflow_name, placement_name, ResourceProvenance::Local)]);
    let collected = collector(&engine, &local_only).collect("remote-convoy").await.expect("collect after the remote release");
    assert_eq!((collected.workflows_deleted, collected.placements_deleted), (1, 1));
}

// Admission writes a convoy's workflow and placement snapshots before it admits the convoy, each
// its own though another convoy has the same workflow: another convoy's release meanwhile leaves
// them to their own convoy. A snapshot no convoy's label owns, as the previous generation wrote
// workflow snapshots, is never released.
#[tokio::test(start_paused = true)]
async fn a_snapshot_written_before_its_convoy_is_released_only_by_that_convoy() {
    let engine = EngineReads::open("author");
    let (ending_workflow, admitting_workflow, unowned) =
        ("workflow-snapshot-012345abcdef", "workflow-snapshot-fedcba543210", "workflow-snapshot-aaaaaaaaaaaa");
    let (ending_placement, admitting_placement) = ("placement-snapshot-012345abcdef", "placement-snapshot-fedcba543210");
    let workflows = engine.keyed::<WorkflowTemplate>();
    let placements = engine.keyed::<FulfilmentKind>();
    for (name, convoy) in [(ending_workflow, "ending"), (admitting_workflow, "admitting")] {
        workflows.create(NS, &owned_meta(name, WORKFLOW_SNAPSHOT_KIND, convoy), workflow()).await.expect("a convoy's workflow");
    }
    workflows.create(NS, &prepared_meta(unowned, WORKFLOW_SNAPSHOT_KIND), workflow()).await.expect("a previous generation's workflow");
    for (name, convoy) in [(ending_placement, "ending"), (admitting_placement, "admitting")] {
        placements.create(NS, &owned_meta(name, PLACEMENT_SNAPSHOT_KIND, convoy), placement()).await.expect("a convoy's placement");
    }
    let held = convoys(vec![convoy("ending", ending_workflow, ending_placement, ResourceProvenance::Local)]);
    let collector = collector(&engine, &held);

    let released = collector.collect("ending").await.expect("the ending convoy's teardown");
    assert_eq!((released.workflows_deleted, released.placements_deleted), (1, 1));
    workflows.get(NS, admitting_workflow).await.expect("the admitting convoy keeps its workflow");
    placements.get(NS, admitting_placement).await.expect("the admitting convoy keeps its placement");

    let released = collector.collect("admitting").await.expect("the admitting convoy's release");
    assert_eq!((released.workflows_deleted, released.placements_deleted), (1, 1));
    assert!(matches!(workflows.get(NS, admitting_workflow).await, Err(ResourceError::NotFound { .. })));
    workflows.get(NS, unowned).await.expect("an unowned snapshot is left to the operator");
}
