//! A cursor over some kinds' changes at every home (#4662): what changed since a position is
//! read from the views' change index, never from the log.

use std::collections::BTreeMap;

use flotilla_engine_store::{follow::Followed, views::ViewCursor};
use flotilla_resources::lifecycle_reads::{CursorSince, Told};
use flotilla_schema::KindCode;

use super::resume::WrittenSince;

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

    /// The resources of its kinds written since `at`, by identity, and each home's watermark they
    /// were read through; leaves the cursor where it is.
    pub fn written_since(&self, at: &BTreeMap<String, u64>) -> Result<WrittenSince, String> {
        let (_, since) = self.followed.since(at).map_err(|error| error.to_string())?;
        Ok(since.map(|since| (since.changed, since.through)))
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
        Ok(match self.written_since(at)? {
            Ok((changed, through)) => {
                CursorSince::Changed { written: changed.into_iter().map(|identity| (identity.name, identity.home)).collect(), through }
            }
            Err(reason) => CursorSince::Expired(reason),
        })
    }

    fn told(&self) -> Option<Told> {
        let counted = self.followed.counted();
        Some(Told::new(move || counted.current()))
    }
}
