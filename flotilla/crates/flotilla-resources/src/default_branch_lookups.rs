//! What this home's lookups of its repositories' default branches came to, where they read none
//! (#5570): local facts held in memory, never stored or replicated. A lookup that reads a branch
//! writes it on the repository's record.

use std::{collections::BTreeMap, sync::Arc};

use futures::{stream::BoxStream, StreamExt};
use tokio::sync::watch;

/// The lookups that failed, shared by the Repository controller that writes them and the
/// admission that reads them. A repository held here with neither a default branch on its record
/// nor a failure here is still being looked up: the controller looks each up as it starts, and as
/// its record changes.
#[derive(Clone, Debug)]
pub struct DefaultBranchLookups {
    failed: Arc<watch::Sender<BTreeMap<String, Failed>>>,
}

#[derive(Debug, PartialEq, Eq)]
struct Failed {
    /// The version of the repository's record that was looked up.
    version: u64,
    reason: String,
}

impl Default for DefaultBranchLookups {
    fn default() -> Self {
        Self { failed: Arc::new(watch::Sender::new(BTreeMap::new())) }
    }
}

impl DefaultBranchLookups {
    /// The lookup of repository `name`, its record at `version`, read no branch, for `reason`.
    pub fn failed(&self, name: &str, version: u64, reason: String) {
        let failure = Failed { version, reason };
        self.failed.send_if_modified(|failed| {
            let changed = failed.get(name) != Some(&failure);
            if changed {
                failed.insert(name.to_owned(), failure);
            }
            changed
        });
    }

    /// Repository `name` is being looked up again, has a branch, or is no longer held.
    pub fn clear(&self, name: &str) {
        self.failed.send_if_modified(|failed| failed.remove(name).is_some());
    }

    /// Why the lookup of repository `name`, its record at `version`, failed; none while it runs. A
    /// failure at another version says nothing: the record's change has it looked up again.
    pub fn failure(&self, name: &str, version: &str) -> Option<String> {
        let failed = self.failed.borrow();
        failed.get(name).filter(|failure| failure.version.to_string() == version).map(|failure| failure.reason.clone())
    }

    /// Ticks as a lookup fails or is cleared, from now on.
    pub fn changes(&self) -> BoxStream<'static, ()> {
        let changed = |mut failed: watch::Receiver<_>| async move { failed.changed().await.ok().map(|()| ((), failed)) };
        futures::stream::unfold(self.failed.subscribe(), changed).boxed()
    }
}

#[cfg(test)]
mod tests {
    use futures::{FutureExt, StreamExt};

    use super::DefaultBranchLookups;

    // Behaviour (#5570): a failure is told once and is the looked-up version's alone, until it is cleared.
    #[test]
    fn a_failure_is_of_the_version_looked_up() {
        let lookups = DefaultBranchLookups::default();
        let mut changes = lookups.changes();
        lookups.failed("repo", 3, "no credential".into());
        assert_eq!(changes.next().now_or_never(), Some(Some(())));
        lookups.failed("repo", 3, "no credential".into());
        assert_eq!(changes.next().now_or_never(), None, "the same failure is told once");
        assert_eq!(lookups.failure("repo", "3").as_deref(), Some("no credential"));
        assert_eq!(lookups.failure("repo", "4"), None, "a changed record is looked up again");
        lookups.clear("repo");
        assert_eq!(lookups.failure("repo", "3"), None);
    }
}
