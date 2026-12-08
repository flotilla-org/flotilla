//! The provider edge of charter reconciliation: the heads of the charter sources this host reads,
//! looked at again by fetching them, and an in-memory event each time one moves. Reconciliation
//! reads its sources only when woken; this is where the remote is polled.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Mutex,
};

use flotilla_resources::CharterSource;
use flotilla_vcs::vcs::Vcs;
use tokio::sync::broadcast;

use crate::charter_store::{GitRevisionedTree, LocalDirectoryTree, RevisionedTree, SOURCE_LIMITS};

/// What a charter source's revision is resolved from: a repository's branch, whatever path of it
/// is read, or a local directory.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Head {
    Branch { repo: String, branch: String },
    Directory { directory: String },
}

impl Head {
    pub fn of(source: &CharterSource) -> Self {
        match source {
            CharterSource::Repository { repo, branch, .. } => Head::Branch { repo: repo.to_string(), branch: branch.to_string() },
            CharterSource::LocalDirectory { directory } => Head::Directory { directory: directory.to_string() },
        }
    }

    async fn resolve(&self, cache: &Path, vcs: &dyn Vcs) -> Result<String, String> {
        match self {
            Head::Branch { repo, branch } => GitRevisionedTree { vcs, cache, repo, limits: SOURCE_LIMITS }.resolve(branch).await,
            Head::Directory { directory } => LocalDirectoryTree::new(directory.into()).resolve("").await,
        }
    }
}

impl std::fmt::Display for Head {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Head::Branch { repo, branch } => write!(f, "{repo}@{branch}"),
            Head::Directory { directory } => f.write_str(directory),
        }
    }
}

/// Moves not yet taken by a receiver; one that falls further behind is told it lagged.
const MOVED_CAPACITY: usize = 64;

#[derive(Default)]
struct Followed {
    /// Each head's revision as last observed; none until it has been, or after it failed.
    heads: BTreeMap<Head, Option<String>>,
    /// The heads read since the last [`CharterHeads::settle`].
    read: BTreeSet<Head>,
}

/// The heads of the charter sources this host's reconciliation reads.
pub struct CharterHeads {
    followed: Mutex<Followed>,
    moved: broadcast::Sender<Head>,
}

impl Default for CharterHeads {
    fn default() -> Self {
        Self { followed: Mutex::default(), moved: broadcast::channel(MOVED_CAPACITY).0 }
    }
}

impl CharterHeads {
    /// Reconciliation read `source`: its head is followed.
    pub fn read(&self, source: &CharterSource) {
        let head = Head::of(source);
        let mut followed = self.followed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        followed.heads.entry(head.clone()).or_default();
        followed.read.insert(head);
    }

    /// A pass of reconciliation read everything it reads: a head it did not read is no longer
    /// followed.
    pub fn settle(&self) {
        let mut followed = self.followed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let read = std::mem::take(&mut followed.read);
        followed.heads.retain(|head, _| read.contains(head));
    }

    /// Each head that moved, as [`CharterHeads::observe`] finds it.
    pub fn subscribe(&self) -> broadcast::Receiver<Head> {
        self.moved.subscribe()
    }

    /// Resolves each followed head once, telling each one whose revision is not the one last
    /// observed: a head observed for the first time, or again after a failure, is told too, since
    /// it may have moved after it was read. The heads that could not be observed, and why.
    pub async fn observe(&self, cache: &Path, vcs: &dyn Vcs) -> Vec<(Head, String)> {
        let heads = self.followed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).heads.keys().cloned().collect::<Vec<_>>();
        let mut failed = Vec::new();
        for head in heads {
            let observed = match head.resolve(cache, vcs).await {
                Ok(revision) => Some(revision),
                Err(error) => {
                    failed.push((head.clone(), error));
                    None
                }
            };
            let moved = {
                let mut followed = self.followed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                match followed.heads.get_mut(&head) {
                    Some(last) if *last != observed => {
                        *last = observed.clone();
                        observed.is_some()
                    }
                    _ => false,
                }
            };
            if moved {
                // No receiver is no one to wake.
                drop(self.moved.send(head));
            }
        }
        failed
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use flotilla_discovery_testkit::DiscoveryMockRunner;
    use flotilla_vcs::vcs::FlotillaVcs;

    use super::*;

    fn moved(receiver: &mut broadcast::Receiver<Head>) -> Vec<Head> {
        std::iter::from_fn(|| receiver.try_recv().ok()).collect()
    }

    // A followed head is told when it is first observed, then only when its revision moves; one
    // no pass reads any more is not looked at again.
    #[tokio::test]
    async fn a_followed_head_is_told_when_it_moves() {
        let charter = tempfile::tempdir().unwrap();
        std::fs::write(charter.path().join("project.yaml"), "name: a\n").unwrap();
        let cache = tempfile::tempdir().unwrap();
        let vcs = FlotillaVcs::object_cache(Arc::new(DiscoveryMockRunner::builder().build()));
        let source = CharterSource::LocalDirectory { directory: charter.path().display().to_string().into() };
        let head = Head::of(&source);
        let heads = CharterHeads::default();
        let mut receiver = heads.subscribe();
        heads.read(&source);
        heads.settle();

        assert!(heads.observe(cache.path(), &vcs).await.is_empty());
        assert_eq!(moved(&mut receiver), std::slice::from_ref(&head), "first observed");
        heads.observe(cache.path(), &vcs).await;
        assert_eq!(moved(&mut receiver), [], "unmoved");
        std::fs::write(charter.path().join("project.yaml"), "name: b\n").unwrap();
        heads.observe(cache.path(), &vcs).await;
        assert_eq!(moved(&mut receiver), std::slice::from_ref(&head), "moved");

        heads.settle();
        heads.observe(cache.path(), &vcs).await;
        std::fs::write(charter.path().join("project.yaml"), "name: c\n").unwrap();
        heads.observe(cache.path(), &vcs).await;
        assert_eq!(moved(&mut receiver), [], "unread since the last pass, so no longer followed");
    }

    // A head that cannot be observed says why, and is told once it can be again.
    #[tokio::test]
    async fn an_unobservable_head_is_told_once_it_can_be_observed() {
        let parent = tempfile::tempdir().unwrap();
        let charter = parent.path().join("charter");
        let cache = tempfile::tempdir().unwrap();
        let vcs = FlotillaVcs::object_cache(Arc::new(DiscoveryMockRunner::builder().build()));
        let source = CharterSource::LocalDirectory { directory: charter.display().to_string().into() };
        let heads = CharterHeads::default();
        let mut receiver = heads.subscribe();
        heads.read(&source);

        let failed = heads.observe(cache.path(), &vcs).await;
        assert_eq!(failed.iter().map(|(head, _)| head.clone()).collect::<Vec<_>>(), [Head::of(&source)]);
        assert_eq!(moved(&mut receiver), []);
        std::fs::create_dir(&charter).unwrap();
        std::fs::write(charter.join("project.yaml"), "name: a\n").unwrap();
        assert!(heads.observe(cache.path(), &vcs).await.is_empty());
        assert_eq!(moved(&mut receiver), [Head::of(&source)]);
    }
}
