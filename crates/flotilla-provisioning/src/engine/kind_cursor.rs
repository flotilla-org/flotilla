//! A cursor over some kinds' changes at every home (#4662): what changed since a position is
//! read from the views' change index, never from the log.

use std::collections::BTreeMap;

use flotilla_engine_store::{follow::Followed, views::ViewCursor};
use flotilla_resources::lifecycle_reads::{CursorSince, Told};
use flotilla_schema::KindCode;

/// A [`ChangeCursor`](flotilla_resources::lifecycle_reads::ChangeCursor) over some kinds at every
/// home the views hold.
pub struct KindCursor<C> {
    followed: ViewCursor,
    change: fn(Followed) -> C,
}

impl<C> KindCursor<C> {
    /// Follows `kinds` from where the views stand now, each followed write told as `change`.
    pub fn start(
        reads: &super::reads::StoreReads,
        kinds: impl IntoIterator<Item = KindCode>,
        change: fn(Followed) -> C,
    ) -> Result<Self, String> {
        let views = reads.views().map_err(|error| error.to_string())?;
        Ok(Self { followed: ViewCursor::start(views, kinds).map_err(|error| error.to_string())?, change })
    }
}

impl<C: Send> flotilla_resources::lifecycle_reads::ChangeCursor<C> for KindCursor<C> {
    fn pass(&mut self) -> Result<Vec<C>, String> {
        let (_, followed) = self.followed.pass().map_err(|error| error.to_string())?;
        Ok(followed.into_iter().map(self.change).collect())
    }

    fn position(&self) -> u64 {
        self.followed.position()
    }

    fn read_through(&self) -> BTreeMap<String, u64> {
        self.followed.read_through()
    }

    fn since(&self, at: &BTreeMap<String, u64>) -> Result<CursorSince, String> {
        let (_, since) = self.followed.since(at).map_err(|error| error.to_string())?;
        Ok(match since {
            Ok(since) => CursorSince::Changed {
                written: since.changed.into_iter().map(|identity| (identity.name, identity.home)).collect(),
                through: since.through,
            },
            Err(reason) => CursorSince::Expired(reason),
        })
    }

    fn told(&self) -> Option<Told> {
        let counted = self.followed.counted();
        Some(Told::new(move || counted.current()))
    }
}
