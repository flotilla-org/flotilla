use std::collections::BTreeMap;

use flotilla_provisioning_testkit::{EngineReads, ENGINE_NAMESPACE as NS};
use flotilla_resources::{
    FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation, InputMeta, ResourceError, WorkflowTemplate, WorkflowTemplateSpec,
    CONVOY_LABEL, PLACEMENT_SNAPSHOT_KIND, PREPARED_SNAPSHOT_LABEL, WORKFLOW_SNAPSHOT_KIND,
};
use flotilla_store::{PreparedSnapshotGarbageCollector, PreparedSnapshotGcResult, PreparedSnapshots};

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

fn collector(engine: &EngineReads) -> PreparedSnapshotGarbageCollector {
    PreparedSnapshotGarbageCollector::new(engine.keyed(), engine.keyed(), NS)
}

fn named(workflow: &str, placement: &str) -> PreparedSnapshots {
    PreparedSnapshots { workflows: [workflow.to_owned()].into(), placements: [placement.to_owned()].into() }
}

// Behaviour: a convoy's release deletes the snapshots named that are its own, by their label: never
// another convoy's, nor one no convoy's label owns. One already
// gone is passed over, and nothing else of either kind is read.
#[tokio::test(start_paused = true)]
async fn a_release_deletes_only_its_convoys_own_snapshots_and_reads_no_other() {
    let engine = EngineReads::open("author");
    let (ending_workflow, admitting_workflow, unowned) =
        ("workflow-snapshot-012345abcdef", "workflow-snapshot-fedcba543210", "workflow-snapshot-aaaaaaaaaaaa");
    let (ending_placement, admitting_placement) = ("placement-snapshot-012345abcdef", "placement-snapshot-fedcba543210");
    let workflows = engine.keyed::<WorkflowTemplate>();
    let placements = engine.keyed::<FulfilmentKind>();
    for (name, convoy) in [(ending_workflow, "ending#1"), (admitting_workflow, "admitting#1")] {
        workflows.create(NS, &owned_meta(name, WORKFLOW_SNAPSHOT_KIND, convoy), workflow()).await.expect("a convoy's workflow");
    }
    workflows.create(NS, &prepared_meta(unowned, WORKFLOW_SNAPSHOT_KIND), workflow()).await.expect("a previous generation's workflow");
    for (name, convoy) in [(ending_placement, "ending#1"), (admitting_placement, "admitting#1")] {
        placements.create(NS, &owned_meta(name, PLACEMENT_SNAPSHOT_KIND, convoy), placement()).await.expect("a convoy's placement");
    }
    let collector = collector(&engine);

    let not_its_own = collector.release("ending#1", &named(admitting_workflow, admitting_placement)).await.expect("another's");
    assert_eq!(not_its_own, PreparedSnapshotGcResult::default());
    collector.release("ending#1", &named(unowned, "gone")).await.expect("an unowned one, and one already gone");
    workflows.get(NS, admitting_workflow).await.expect("the admitting convoy keeps its workflow");
    placements.get(NS, admitting_placement).await.expect("the admitting convoy keeps its placement");
    workflows.get(NS, unowned).await.expect("an unowned snapshot is left to the operator");

    let own = named(ending_workflow, ending_placement);
    let (released, counts) = flotilla_schema::reads::measure(collector.release("ending#1", &own)).await;
    assert_eq!(released.expect("the ending convoy's teardown"), PreparedSnapshotGcResult { workflows_deleted: 1, placements_deleted: 1 });
    let whole: Vec<_> = counts.iter().filter(|(_, kind)| kind.whole_kind > 0).collect();
    assert!(whole.is_empty(), "no kind is read whole: {whole:?}");
    assert!(matches!(workflows.get(NS, ending_workflow).await, Err(ResourceError::NotFound { .. })));
    assert_eq!(collector.release("ending#1", &own).await.expect("again"), PreparedSnapshotGcResult::default());
}
