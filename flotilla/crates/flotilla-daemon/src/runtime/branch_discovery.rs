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
        let admission = &convoy.launch.admission;
        Self {
            branch: admission.r#ref.clone(),
            repositories: admission.repositories.iter().map(|repository| repository.repo_ref.clone()).collect(),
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
    let mut convoys = crew_changes::changes(Arc::clone(&reads)).ready_chunks(64);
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
        match changed.read(reads.as_ref()) {
            Ok(read) => searches.changed(&daemon, &namespace, changed, read).await,
            Err(error) => {
                warn!(%error, "branch discovery stopped: the convoys did not read");
                return;
            }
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
                            search(&daemon, &namespace, convoy, branch).await;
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

    /// Those of this home, as they read now; one it holds no longer is left out, and one that
    /// cannot be read has no branch to search.
    fn read(&self, reads: &dyn LifecycleReads) -> Result<Vec<ConvoyRead>, String> {
        let convoys = reads.convoys()?;
        let home = convoys.home();
        match self {
            Self::Every => Ok(convoy_reads::of(reads, convoys.at(home)?)?.convoys),
            Self::Named(names) => {
                let mut read = Vec::new();
                for name in names {
                    read.extend(convoy_reads::named(reads, name, Some(home))?.convoys);
                }
                Ok(read)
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

impl Searches {
    /// Searches the branch of each convoy in `read`, what `changed` names, that has not ended and
    /// whose last search was made for something else.
    async fn changed(&mut self, daemon: &InProcessDaemon, namespace: &str, changed: Changed, read: Vec<ConvoyRead>) {
        let open: HashMap<_, _> = read.iter().filter(|convoy| !convoy.is_over()).map(|convoy| (convoy.name(), convoy)).collect();
        let left = |name: &String| match &changed {
            Changed::Every => !open.contains_key(name.as_str()),
            Changed::Named(names) => names.contains(name) && !open.contains_key(name.as_str()),
        };
        self.searched.retain(|name, _| !left(name));
        self.producing_none.retain(|name, _| !left(name));
        for (name, convoy) in open {
            let branch = convoy.launch.admission.r#ref.as_ref().filter(|_| !convoy.launch.admission.repositories.is_empty());
            let produces = convoy
                .launch
                .subjects
                .iter()
                .any(|entry| entry.subject.kind == SubjectKind::ChangeRequest && entry.relationship == Relationship::Produces);
            match branch.filter(|_| convoy.phase == ConvoyPhase::Active && !produces) {
                Some(branch) => self.producing_none.insert(name.to_owned(), branch.clone()),
                None => self.producing_none.remove(name),
            };
            let now = Searched::of(convoy);
            if self.searched.get(name) == Some(&now) {
                continue;
            }
            self.searched.insert(name.to_owned(), now);
            if let Some(branch) = branch {
                search(daemon, namespace, name, branch).await;
            }
        }
    }
}

async fn search(daemon: &InProcessDaemon, namespace: &str, convoy: &str, branch: &str) {
    if let Err(error) = daemon.discover_convoy_branch_subjects(namespace, convoy, branch).await {
        // The convoy notes the failure; it is searched again when it or the records change.
        warn!(%convoy, %branch, %error, "a convoy's branch search failed");
    }
}
