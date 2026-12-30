use std::{collections::BTreeSet, sync::Arc};

use flotilla_resources::*;

use crate::kind_ports::KindKeyed;

/// The names of the prepared snapshots admission wrote for one convoy.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PreparedSnapshots {
    pub workflows: BTreeSet<String>,
    pub placements: BTreeSet<String>,
}

impl PreparedSnapshots {
    /// Those `admission` runs its convoy by.
    pub fn of(admission: &AdmissionDocument) -> Self {
        Self {
            workflows: admission.workflow_template.iter().cloned().collect(),
            placements: admission
                .placement_snapshot
                .iter()
                .chain(admission.vessel_placements.values().map(|pin| &pin.kind_ref))
                .cloned()
                .collect(),
        }
    }

    /// These and `other`, but for those `kept`.
    pub fn with(mut self, other: Self, kept: &Self) -> Self {
        self.workflows.extend(other.workflows);
        self.placements.extend(other.placements);
        self.workflows.retain(|name| !kept.workflows.contains(name));
        self.placements.retain(|name| !kept.placements.contains(name));
        self
    }
}

/// Releases a convoy's prepared snapshots, each read and deleted by its name.
#[derive(Clone)]
pub struct PreparedSnapshotGarbageCollector {
    workflows: Arc<dyn KindKeyed<WorkflowTemplate>>,
    placements: Arc<dyn KindKeyed<FulfilmentKind>>,
    namespace: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PreparedSnapshotGcResult {
    pub workflows_deleted: usize,
    pub placements_deleted: usize,
}

impl PreparedSnapshotGarbageCollector {
    pub fn new(
        workflows: Arc<dyn KindKeyed<WorkflowTemplate>>,
        placements: Arc<dyn KindKeyed<FulfilmentKind>>,
        namespace: impl Into<String>,
    ) -> Self {
        Self { workflows, placements, namespace: namespace.into() }
    }

    /// Deletes those of `snapshots` that are `convoy`'s own, by their label. No other convoy runs
    /// by one: its name is made from its convoy's. One already gone is passed over, and so is one
    /// this build cannot decode, which does not say whose it is.
    pub async fn release(&self, convoy: &str, snapshots: &PreparedSnapshots) -> Result<PreparedSnapshotGcResult, ResourceError> {
        Ok(PreparedSnapshotGcResult {
            workflows_deleted: self.release_each(&*self.workflows, WORKFLOW_SNAPSHOT_KIND, &snapshots.workflows, convoy).await?,
            placements_deleted: self.release_each(&*self.placements, PLACEMENT_SNAPSHOT_KIND, &snapshots.placements, convoy).await?,
        })
    }

    async fn release_each<R: Resource>(
        &self,
        snapshots: &dyn KindKeyed<R>,
        kind: &str,
        names: &BTreeSet<String>,
        convoy: &str,
    ) -> Result<usize, ResourceError> {
        let mut deleted = 0;
        for name in names {
            let labels = match snapshots.get(&self.namespace, name).await {
                Ok(snapshot) => snapshot.metadata.labels,
                Err(ResourceError::NotFound { .. }) => continue,
                Err(error) => match snapshots.unreadable().await?.iter().any(|held| held.name == *name) {
                    true => continue,
                    false => return Err(error),
                },
            };
            if !is_prepared_snapshot(&labels, kind) || labels.get(CONVOY_LABEL).is_none_or(|owner| owner != convoy) {
                continue;
            }
            match snapshots.delete(&self.namespace, name).await {
                Ok(_) => deleted += 1,
                Err(ResourceError::NotFound { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(deleted)
    }
}
