//! How many times what a convoy, a vessel or its crew reads from has changed: the count the tables read from
//! those records move by.

use std::sync::{Arc, OnceLock};

use flotilla_resources::{crew_changes, lifecycle_reads::LifecycleReads};
use flotilla_schema::reads::{attributed, caller};
use futures::StreamExt;
use tokio::{sync::watch, task::AbortHandle};

/// Counts the changes `crew_changes` tells of, once followed.
#[derive(Default)]
pub(super) struct CrewChangesCount {
    count: Arc<watch::Sender<u64>>,
    following: OnceLock<AbortHandle>,
}

impl CrewChangesCount {
    /// Counts each change to what `reads` hold from now on, until this is dropped.
    pub(super) fn follow(&self, reads: Arc<dyn LifecycleReads>) {
        self.following.get_or_init(|| {
            let mut followed = crew_changes::changes(reads).ready_chunks(256);
            let count = Arc::clone(&self.count);
            tokio::spawn(attributed(caller("convoy, vessel and crew tables"), async move {
                while followed.next().await.is_some() {
                    count.send_modify(|count| *count += 1);
                }
            }))
            .abort_handle()
        });
    }

    pub(super) fn now(&self) -> u64 {
        *self.count.borrow()
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<u64> {
        self.count.subscribe()
    }
}

impl Drop for CrewChangesCount {
    fn drop(&mut self) {
        if let Some(following) = self.following.get() {
            following.abort();
        }
    }
}
