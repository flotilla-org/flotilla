//! What a lifecycle port tells its readers of its records' changes: the stored kinds its records
//! are read from, followed in the decided log at every home and told as [`RecordChange`]s, both to
//! the port's subscribers and through cursors over the views' change index.

use rigging_alloc::held::{self, Claim};
use std::sync::Arc;

use flotilla_engine_store::follow::Followed;
use flotilla_engine_store::stream::Service;
use flotilla_resources::lifecycle_reads::{ChangeCursor, RecordChange};
use flotilla_schema::{reads::operation, KindCode};
use tracing::Instrument;

use super::{kind_cursor::KindCursor, reads::StoreReads, watch::EngineWatch};

/// How many changes a follower of the records each crew has its own of may fall behind by. A follower
/// that lags reads them all afresh, and as sixty convoys start at once the slowest is this far behind.
pub const EACH_CREW: usize = 256;

/// How many changes a follower of the records crews share, clones and image builds, may fall behind
/// by: a write of one is rare, and few are written at once.
pub const SHARED: usize = 32;

/// The changes of the records one port reads from `codes`, each a write of one of them.
pub struct RecordFeed {
    codes: Vec<KindCode>,
    change: fn(Followed) -> RecordChange,
    changes: tokio::sync::broadcast::Sender<RecordChange>,
    _held: Claim,
}

/// A followed write as the record it names: the written name at its home.
pub fn written(followed: Followed) -> RecordChange {
    match followed {
        Followed::Changed(identity) => RecordChange::Changed { name: identity.name, home: identity.home },
        Followed::Rescan(_) => RecordChange::Rescanned,
    }
}

impl RecordFeed {
    /// The feed of the records read from `codes`, each write telling the name written, whose
    /// followers may fall `behind` changes behind.
    pub fn new(codes: impl IntoIterator<Item = KindCode>, behind: usize) -> Self {
        Self::telling(codes, behind, written)
    }

    /// [`RecordFeed::new`], with each write told as `change`.
    pub fn telling(codes: impl IntoIterator<Item = KindCode>, behind: usize, change: fn(Followed) -> RecordChange) -> Self {
        let (changes, _held) = held::made("record changes being told", || tokio::sync::broadcast::channel(behind).0);
        Self { codes: codes.into_iter().collect(), change, changes, _held }
    }

    /// The stored kinds the records are read from: a log entry of any other kind changes none.
    pub fn codes(&self) -> Vec<KindCode> {
        self.codes.clone()
    }

    /// The changes from now on, as the records are written or replicated here, once
    /// [`RecordFeed::follow`] follows them.
    pub fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        self.changes.subscribe()
    }

    /// Follows the kinds in `service`'s log, at every home, telling [`RecordFeed::changes`] of
    /// each write. It runs at the store's commits.
    pub fn follow(&self, service: Arc<Service>) -> Result<tokio::task::JoinHandle<()>, String> {
        let mut watch = EngineWatch::start(service, self.codes.iter().copied()).map_err(|error| error.to_string())?;
        let (change, changes) = (self.change, self.changes.clone());
        let following = async move {
            loop {
                watch.woken().await;
                // No follower is no reason to stop: one may subscribe later.
                watch.take().into_iter().map(change).for_each(|change| drop(changes.send(change)));
            }
        };
        Ok(tokio::spawn(following.instrument(operation("record feed"))))
    }

    /// A cursor over the kinds' changes from where `reads`' views stand now; none where the log
    /// cannot be followed from here, and its readers read afresh.
    pub fn cursor(&self, reads: &StoreReads) -> Option<Box<dyn ChangeCursor<RecordChange>>> {
        match KindCursor::start(reads, self.codes.iter().copied(), self.change) {
            Ok(cursor) => Some(Box::new(cursor)),
            Err(error) => {
                tracing::warn!(%error, "the log could not be followed from here; readers read afresh");
                None
            }
        }
    }
}
