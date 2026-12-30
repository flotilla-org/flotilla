//! The rules of every listing: each is keyset-paged and limited.

use flotilla_schema::{Cell, KindCode, Value};

use crate::{error::StoreError, record::ResourceId};

/// The most rows (resource ids or log entries) one listing returns; a larger limit is
/// lowered to it, so one call's work and memory stay bounded whatever the caller asks for.
pub const MAX_PAGE: u32 = 10_000;

/// A position in one index query's results: after the row with these order values and id.
///
/// Only the store makes cursors, and a cursor names its kind, index and `eq` arguments: passing
/// it to any other query is refused as `CursorMismatch`, so a cursor cannot move one query to a
/// position in another. The id is this store's, so a cursor is meaningful only in the store that
/// made it, while it is open.
#[derive(Debug, Clone, PartialEq)]
pub struct Cursor {
    kind: KindCode,
    index: &'static str,
    eq: Vec<Value>,
    /// The row's key in the index: its `eq` columns, then its order columns.
    key: Vec<Value>,
    id: ResourceId,
}

impl Cursor {
    pub(crate) fn after(kind: KindCode, index: &'static str, eq: &[Cell<'_>], key: Vec<Value>, id: i64) -> Cursor {
        Cursor { kind, index, eq: eq.iter().map(|cell| Value::from(*cell)).collect(), key, id: ResourceId(id) }
    }

    /// The key and id it is after, for the query it was made by.
    pub(crate) fn place(&self, kind: KindCode, index: &str, eq: &[Cell<'_>]) -> Result<(Vec<Value>, i64), StoreError> {
        match self.kind == kind && self.index == index && eq.iter().eq(&self.eq) {
            true => Ok((self.key.clone(), self.id.0)),
            false => Err(StoreError::CursorMismatch { index: index.to_owned() }),
        }
    }
}

/// One page of resource ids. `next` is present only when more rows follow: pass it back as
/// `after` for the next page. Index pages continue with a [`Cursor`], the startup scan with the
/// last id.
#[derive(Debug, Clone, PartialEq)]
pub struct Page<C = Cursor> {
    pub ids: Vec<ResourceId>,
    pub next: Option<C>,
}

/// The one limit rule of every listing (`page`, `scan`, `changes`, `changes_since`, `about`): 0 is
/// refused, and a limit above [`MAX_PAGE`] is lowered to it.
pub(crate) fn page_limit(limit: u32) -> Result<u32, StoreError> {
    if limit == 0 {
        return Err(StoreError::ZeroLimit);
    }
    Ok(limit.min(MAX_PAGE))
}
