//! Branch discovery: each convoy homed here has its branch searched for the change request it
//! produces, from the change request records the forge observers write. A convoy is searched
//! when it is first seen, when its branch, repositories or phase change, and, while it is active
//! and produces none, whenever those records change. A search reads records only; its outcome is
//! the convoy's, which notes the scan or why it failed.

use std::{collections::HashMap, sync::Arc};

use flotilla_core::in_process::InProcessDaemon;
use flotilla_protocol::{Relationship, RepositoryKey, SubjectKind};
use flotilla_resources::{Convoy, ConvoyPhase, ReadResourceObject, ReadWatchEvent, ResourceError, ResourceObject, ResourceProvenance};
use flotilla_store::{kind_ports::KindListed, ListedViewSource};
use futures::{stream::BoxStream, StreamExt};
use tracing::warn;

/// What a convoy's search was made for: a change to any of it searches again.
#[derive(Debug, PartialEq, Eq)]
struct Searched {
    branch: Option<String>,
    repositories: Vec<RepositoryKey>,
    phase: Option<ConvoyPhase>,
}

impl Searched {
    fn of(convoy: &ResourceObject<Convoy>) -> Self {
        Self {
            branch: convoy.spec.r#ref.clone(),
            repositories: convoy.spec.repositories.iter().map(|repository| repository.repo_ref.clone()).collect(),
            phase: convoy.status.as_ref().map(|status| status.phase),
        }
    }
}

/// Searches the branches of the convoys homed here as they and the change request records change,
/// until the daemon stops.
pub(super) async fn discover_branches(daemon: Arc<InProcessDaemon>, namespace: String) {
    let convoys = daemon.resource_reads().listed::<Convoy>();
    let view = ListedViewSource::new(Arc::clone(&convoys), &namespace);
    // Subscribed before the convoys are listed, so a record written between the two is not missed.
    let mut records = match daemon.change_request_record_changes().await {
        Ok(changes) => Some(changes),
        Err(error) => {
            warn!(%error, "branch discovery does not follow the change request records; convoys are searched only as they change");
            None
        }
    };
    let mut searched = HashMap::new();
    loop {
        let (listed, mut events) = match flotilla_store::recover_view(&view).await {
            Ok(view) => view,
            Err(error) => {
                warn!(%error, "branch discovery stopped: the convoys did not read");
                return;
            }
        };
        for convoy in listed.items {
            changed(&daemon, &namespace, &mut searched, &convoy).await;
        }
        loop {
            tokio::select! {
                event = events.next() => match event {
                    Some(Ok(ReadWatchEvent::Added(convoy) | ReadWatchEvent::Modified(convoy))) => {
                        changed(&daemon, &namespace, &mut searched, &convoy).await;
                    }
                    Some(Ok(ReadWatchEvent::Deleted(convoy))) => {
                        searched.remove(&convoy.object.metadata.name);
                    }
                    Some(Ok(ReadWatchEvent::DeletedByName { tombstone, .. })) => {
                        searched.remove(&tombstone.name);
                    }
                    Some(Err(ResourceError::WatchExpired { .. })) => break,
                    Some(Err(error)) => {
                        warn!(%error, "branch discovery stopped: the convoy watch failed");
                        return;
                    }
                    None => return,
                },
                tick = next_change(&mut records) => match tick {
                    Some(()) => records_changed(&daemon, &*convoys, &namespace).await,
                    None => {
                        warn!("the change request records' follow ended; convoys are searched only as they change");
                        records = None;
                    }
                },
            }
        }
    }
}

async fn next_change(records: &mut Option<BoxStream<'static, ()>>) -> Option<()> {
    match records.as_mut() {
        Some(changes) => changes.next().await,
        None => std::future::pending().await,
    }
}

/// Searches `convoy`'s branch when it is homed here, has not ended, and what its last search was
/// made for has changed.
async fn changed(daemon: &InProcessDaemon, namespace: &str, searched: &mut HashMap<String, Searched>, convoy: &ReadResourceObject<Convoy>) {
    if !matches!(convoy.provenance, ResourceProvenance::Local) {
        return;
    }
    let object = &convoy.object;
    let name = &object.metadata.name;
    if object.metadata.deletion_timestamp.is_some() || object.status.as_ref().is_some_and(|status| status.phase.is_terminal()) {
        searched.remove(name);
        return;
    }
    let now = Searched::of(object);
    if searched.get(name) == Some(&now) {
        return;
    }
    searched.insert(name.clone(), now);
    search(daemon, namespace, object).await;
}

/// Searches again the branch of each active convoy homed here that produces no change request.
async fn records_changed(daemon: &InProcessDaemon, convoys: &dyn KindListed<Convoy>, namespace: &str) {
    let listed = match convoys.listed(namespace).await {
        Ok(listed) => listed,
        Err(error) => {
            warn!(%error, "the convoys did not read; branches are not searched again for this change");
            return;
        }
    };
    for convoy in listed {
        let produces = convoy.object.status.as_ref().filter(|status| status.phase == ConvoyPhase::Active).map(|status| {
            status
                .subjects
                .iter()
                .any(|entry| entry.subject.kind == SubjectKind::ChangeRequest && entry.relationship == Relationship::Produces)
        });
        if matches!(convoy.provenance, ResourceProvenance::Local) && produces == Some(false) {
            search(daemon, namespace, &convoy.object).await;
        }
    }
}

async fn search(daemon: &InProcessDaemon, namespace: &str, convoy: &ResourceObject<Convoy>) {
    let Some(branch) = convoy.spec.r#ref.as_deref() else { return };
    if convoy.spec.repositories.is_empty() {
        return;
    }
    if let Err(error) = daemon.discover_convoy_branch_subjects(namespace, &convoy.metadata.name, branch).await {
        // The convoy notes the failure; it is searched again when it or the records change.
        warn!(convoy = %convoy.metadata.name, %branch, %error, "a convoy's branch search failed");
    }
}
