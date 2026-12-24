use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_resources::*;

use crate::kind_ports::KindListed;

#[derive(Clone)]
pub struct PreparedSnapshotGarbageCollector {
    convoys: Arc<dyn KindListed<Convoy>>,
    workflows: Arc<dyn KindListed<WorkflowTemplate>>,
    placements: Arc<dyn KindListed<FulfilmentKind>>,
    namespace: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PreparedSnapshotGcResult {
    pub workflows_deleted: usize,
    pub placements_deleted: usize,
}

impl PreparedSnapshotGarbageCollector {
    pub fn new(
        convoys: Arc<dyn KindListed<Convoy>>,
        workflows: Arc<dyn KindListed<WorkflowTemplate>>,
        placements: Arc<dyn KindListed<FulfilmentKind>>,
        namespace: impl Into<String>,
    ) -> Self {
        Self { convoys, workflows, placements, namespace: namespace.into() }
    }

    /// Release `releasing`'s own prepared snapshots, workflow and placement, that no other convoy
    /// references. A snapshot is its convoy's, by its label, to release: admission writes it before
    /// it admits the convoy, so no other convoy's release may judge it unreferenced. One with no
    /// owner's label is never released here. Refused, naming it, while another convoy that does not
    /// read (#5339) may reference one to be released.
    ///
    /// The releasing convoy may still be listed: a refused admission's launch or an ended convoy
    /// retains no claim on its snapshots.
    pub async fn collect(&self, releasing: &str) -> Result<PreparedSnapshotGcResult, ResourceError> {
        let convoys = self.convoys.sources(&self.namespace).await?;
        let mut workflow_refs = BTreeSet::new();
        let mut placement_refs = BTreeSet::new();
        let mut unread = Vec::new();
        for source in convoys {
            if matches!(source.provenance, ResourceProvenance::Local) && source.object.metadata.name == releasing {
                continue;
            }
            let convoy = source.object;
            if unreadable::unreadable_reason(&convoy).is_some() {
                unread.push(convoy);
                continue;
            }
            workflow_refs.insert(convoy.spec.workflow_ref);
            if let Some(snapshot) = convoy.metadata.annotations.get(WORKFLOW_SNAPSHOT_ANNOTATION) {
                workflow_refs.insert(snapshot.clone());
            }
            if let Some(policy) = convoy.spec.placement_policy {
                placement_refs.insert(policy);
            }
            if let Some(snapshot) = convoy.metadata.annotations.get(PLACEMENT_SNAPSHOT_ANNOTATION) {
                placement_refs.insert(snapshot.clone());
            }
            if let Some(encoded) = convoy.metadata.annotations.get(crate::VESSEL_PLACEMENTS_ANNOTATION) {
                if let Ok(pins) = serde_json::from_str::<BTreeMap<String, crate::VesselPlacementPin>>(encoded) {
                    placement_refs.extend(pins.into_values().map(|pin| pin.kind_ref));
                }
            }
        }
        Ok(PreparedSnapshotGcResult {
            workflows_deleted: self.release(&*self.workflows, WORKFLOW_SNAPSHOT_KIND, &workflow_refs, &unread, releasing).await?,
            placements_deleted: self.release(&*self.placements, PLACEMENT_SNAPSHOT_KIND, &placement_refs, &unread, releasing).await?,
        })
    }

    /// Deletes `releasing`'s prepared snapshots of `kind` among `snapshots` that are not `referenced`.
    async fn release<R: Resource>(
        &self,
        snapshots: &dyn KindListed<R>,
        kind: &str,
        referenced: &BTreeSet<String>,
        unread: &[ResourceObject<Convoy>],
        releasing: &str,
    ) -> Result<usize, ResourceError> {
        let mut deleted = 0;
        for snapshot in snapshots.local(&self.namespace).await? {
            if is_prepared_snapshot(&snapshot.metadata.labels, kind)
                && snapshot.metadata.labels.get(CONVOY_LABEL).is_some_and(|owner| owner == releasing)
                && !referenced.contains(&snapshot.metadata.name)
            {
                unreadable::no_convoy(unread).map_err(ResourceError::other)?;
                match snapshots.delete(&self.namespace, &snapshot.metadata.name).await {
                    Ok(_) => deleted += 1,
                    Err(ResourceError::NotFound { .. }) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(deleted)
    }
}
