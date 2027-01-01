//! Branch discovery: each convoy homed here has its branch searched for the change request it
//! produces, from the change request records the forge observers write. A convoy is searched
//! when it is first seen, when its branch, repositories or phase change, and, while it is active
//! and produces none, whenever those records change. A search reads records only; its outcome is
//! the convoy's, which notes the scan or why it failed.

use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

use flotilla_core::in_process::InProcessDaemon;
use flotilla_protocol::{Relationship, RepositoryKey, SubjectKind};
use flotilla_resources::{
    convoy_reads::{self, ConvoyRead},
    convoy_records::ListedConvoy,
    crew_changes::{self, CrewChange},
    lifecycle_reads::LifecycleReads,
    ConvoyPhase,
};
use futures::{stream::BoxStream, StreamExt};
use tracing::warn;

/// What a convoy's search was made for: a change to any of it searches again.
#[derive(Debug, PartialEq, Eq)]
struct Searched {
    branch: Option<String>,
    repositories: Vec<RepositoryKey>,
    phase: ConvoyPhase,
}

impl Searched {
    fn of(convoy: &ConvoyRead) -> Self {
        Self {
            branch: convoy.launch.branch().map(str::to_owned),
            repositories: convoy.launch.repositories().iter().map(|repository| repository.repo_ref.clone()).collect(),
            phase: convoy.phase,
        }
    }
}

/// The convoys homed here that have not ended, as they were last read.
#[derive(Default)]
struct Searches {
    searched: HashMap<String, Searched>,
    /// The branches of the active ones that produce no change request: each change to the records
    /// searches them again.
    producing_none: HashMap<String, String>,
}

/// Searches the branches of the convoys homed here as they and the change request records change,
/// until the daemon stops.
pub(super) async fn discover_branches(daemon: Arc<InProcessDaemon>, namespace: String) {
    let reads = daemon.lifecycle_reads();
    // Both are followed before the convoys are listed, so a change between the two is not missed.
    let mut convoys = crew_changes::recorded_changes(Arc::clone(&reads)).ready_chunks(64);
    let mut records = match daemon.change_request_record_changes().await {
        Ok(changes) => Some(changes),
        Err(error) => {
            warn!(%error, "branch discovery does not follow the change request records; convoys are searched only as they change");
            None
        }
    };
    let mut searches = Searches::default();
    let mut changed = Changed::Every;
    loop {
        if let Err(error) = searches.changed(&daemon, &namespace, reads.as_ref(), changed).await {
            warn!(%error, "branch discovery stopped: the convoys did not read");
            return;
        }
        changed = loop {
            tokio::select! {
                changes = convoys.next() => match changes {
                    Some(changes) => break Changed::of(changes),
                    None => return,
                },
                tick = next_change(&mut records) => match tick {
                    Some(()) => {
                        for (convoy, branch) in &searches.producing_none {
                            match convoy_reads::here(reads.as_ref(), convoy) {
                                Ok(Some(read)) => search(&daemon, &namespace, &read, branch).await,
                                Ok(None) => {}
                                Err(error) => warn!(%convoy, %branch, %error, "a convoy's branch search failed"),
                            }
                        }
                    }
                    None => {
                        warn!("the change request records' follow ended; convoys are searched only as they change");
                        records = None;
                    }
                },
            }
        };
    }
}

/// The convoys to read again.
enum Changed {
    Every,
    Named(BTreeSet<String>),
}

impl Changed {
    fn of(changes: Vec<CrewChange>) -> Self {
        if changes.contains(&CrewChange::Every) {
            return Self::Every;
        }
        Self::Named(changes.iter().filter_map(CrewChange::convoy).map(str::to_owned).collect())
    }

    /// Those of this home that have not ended, as their records alone say.
    fn open(&self, reads: &dyn LifecycleReads) -> Result<BTreeSet<String>, String> {
        let convoys = reads.convoys()?;
        let copies = match self {
            Self::Every => convoys.unretired()?,
            Self::Named(names) => names.iter().map(|name| convoys.copies(name)).collect::<Result<Vec<_>, _>>()?.concat(),
        };
        let open = |copy: &ListedConvoy| copy.home == convoys.home() && copy.read.as_ref().is_none_or(|record| record.open);
        Ok(copies.into_iter().filter(open).map(|copy| copy.name).collect())
    }
}

async fn next_change(records: &mut Option<BoxStream<'static, ()>>) -> Option<()> {
    match records.as_mut() {
        Some(changes) => changes.next().await,
        None => std::future::pending().await,
    }
}

impl Searches {
    /// Searches the branch of each convoy `changed` names that has not ended and whose last search
    /// was made for something else. Each is read once, just before its search; one that cannot be
    /// read has no branch to search.
    async fn changed(
        &mut self,
        daemon: &InProcessDaemon,
        namespace: &str,
        reads: &dyn LifecycleReads,
        changed: Changed,
    ) -> Result<(), String> {
        let open = changed.open(reads)?;
        let left = |name: &String| match &changed {
            Changed::Every => !open.contains(name),
            Changed::Named(names) => names.contains(name) && !open.contains(name),
        };
        self.searched.retain(|name, _| !left(name));
        self.producing_none.retain(|name, _| !left(name));
        let home = reads.convoys()?.home();
        for name in &open {
            let read = convoy_reads::named(reads, name, Some(home))?.convoys.pop();
            let Some(convoy) = read.filter(|convoy| !convoy.is_over()) else {
                self.searched.remove(name);
                self.producing_none.remove(name);
                continue;
            };
            let branch = convoy.launch.branch().filter(|_| !convoy.launch.repositories().is_empty());
            let produces = convoy
                .launch
                .subjects
                .iter()
                .any(|entry| entry.subject.kind == SubjectKind::ChangeRequest && entry.relationship == Relationship::Produces);
            match branch.filter(|_| convoy.phase == ConvoyPhase::Active && !produces) {
                Some(branch) => self.producing_none.insert(name.to_owned(), branch.to_owned()),
                None => self.producing_none.remove(name),
            };
            let now = Searched::of(&convoy);
            if self.searched.get(name) == Some(&now) {
                continue;
            }
            self.searched.insert(name.to_owned(), now);
            if let Some(branch) = branch {
                search(daemon, namespace, &convoy, branch).await;
            }
        }
        Ok(())
    }
}

async fn search(daemon: &InProcessDaemon, namespace: &str, convoy: &ConvoyRead, branch: &str) {
    if let Err(error) = daemon.discover_branch_subjects_of(namespace, convoy, branch).await {
        // The convoy notes the failure; it is searched again when it or the records change.
        warn!(convoy = %convoy.name(), %branch, %error, "a convoy's branch search failed");
    }
}
