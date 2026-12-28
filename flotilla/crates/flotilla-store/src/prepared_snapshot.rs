use std::{collections::BTreeSet, sync::Arc};

use flotilla_resources::{
    convoy_records::{ConvoyListing, UnreadableLaunch},
    lifecycle_reads::LifecycleReads,
    unreadable::no_launch,
    *,
};

use crate::kind_ports::KindListed;

#[derive(Clone)]
pub struct PreparedSnapshotGarbageCollector {
    convoys: Arc<dyn LifecycleReads>,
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
        convoys: Arc<dyn LifecycleReads>,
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
        let convoys = self.convoys.convoys().map_err(ResourceError::other)?;
        let mut workflow_refs = BTreeSet::new();
        let mut placement_refs = BTreeSet::new();
        let ConvoyListing { records, mut unreadable } = convoys.every().map_err(ResourceError::other)?;
        unreadable.retain(|launch| launch.home != convoys.home() || launch.name != releasing);
        for launch in records {
            if launch.home == convoys.home() && launch.name == releasing {
                continue;
            }
            workflow_refs.extend(launch.workflow_ref);
            let Some(admission) = launch.admission else { continue };
            workflow_refs.extend(admission.workflow_template.clone());
            placement_refs.extend(admission.placement_policy.clone());
            placement_refs.extend(admission.placement_snapshot.clone());
            placement_refs.extend(admission.vessel_placements.values().map(|pin| pin.kind_ref.clone()));
        }
        Ok(PreparedSnapshotGcResult {
            workflows_deleted: self.release(&*self.workflows, WORKFLOW_SNAPSHOT_KIND, &workflow_refs, &unreadable, releasing).await?,
            placements_deleted: self.release(&*self.placements, PLACEMENT_SNAPSHOT_KIND, &placement_refs, &unreadable, releasing).await?,
        })
    }

    /// Deletes `releasing`'s prepared snapshots of `kind` among `snapshots` that are not `referenced`.
    async fn release<R: Resource>(
        &self,
        snapshots: &dyn KindListed<R>,
        kind: &str,
        referenced: &BTreeSet<String>,
        unreadable: &[UnreadableLaunch],
        releasing: &str,
    ) -> Result<usize, ResourceError> {
        let mut deleted = 0;
        for snapshot in snapshots.local(&self.namespace).await? {
            if is_prepared_snapshot(&snapshot.metadata.labels, kind)
                && snapshot.metadata.labels.get(CONVOY_LABEL).is_some_and(|owner| owner == releasing)
                && !referenced.contains(&snapshot.metadata.name)
            {
                no_launch(unreadable).map_err(ResourceError::other)?;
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
