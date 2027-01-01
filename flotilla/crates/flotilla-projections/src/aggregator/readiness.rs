//! What the Aggregator holds of the records a convoy's readiness is read from.

use flotilla_resources::lifecycle_reads::RecordChange;

use super::{held_launches::HeldLaunch, *};

pub(super) fn readiness_resources<T: Resource>(items: Vec<ReadResourceObject<T>>) -> BTreeMap<RepositorySourceKey, ReadResourceObject<T>> {
    items
        .into_iter()
        .map(|source| (repository_source_key(&source.object.metadata.namespace, &source.object.metadata.name, &source.provenance), source))
        .collect()
}

pub(super) fn apply_readiness_event<T: Resource>(
    resources: &mut BTreeMap<RepositorySourceKey, ReadResourceObject<T>>,
    event: ReadWatchEvent<T>,
) {
    match event {
        ReadWatchEvent::Added(source) | ReadWatchEvent::Modified(source) => {
            resources
                .insert(repository_source_key(&source.object.metadata.namespace, &source.object.metadata.name, &source.provenance), source);
        }
        ReadWatchEvent::Deleted { tombstone, provenance } => {
            resources.remove(&repository_source_key(&tombstone.namespace, &tombstone.name, &provenance));
        }
    }
}

/// The checkouts the engine holds for one convoy, by checkout name, or why they could not be read.
pub(super) type HeldCheckouts<'a> = Result<BTreeMap<&'a str, &'a HeldLaunch>, String>;

/// Waits for the engine's next checkout commit: what changed (a rescan where changes were
/// missed), none once the changes end; never returns where none are followed.
pub(super) async fn next_checkout_change(changes: &mut Option<tokio::sync::broadcast::Receiver<RecordChange>>) -> Option<RecordChange> {
    let Some(receiver) = changes.as_mut() else {
        return std::future::pending().await;
    };
    match receiver.recv().await {
        Ok(change) => Some(change),
        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => Some(RecordChange::Rescanned),
        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
            *changes = None;
            None
        }
    }
}
