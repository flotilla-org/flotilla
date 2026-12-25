//! The engine's store, as everything above it uses it (#5081).
//!
//! What a home's store holds, reads and writes, and how it follows other homes, named without
//! saying what keeps it. Only the store crates below this one know that it is SQLite: no crate above
//! names `flotilla-schema-sqlite` or `rusqlite` in its production dependencies
//! (`ci/build-graph/check.py`).

use std::path::Path;

use flotilla_schema::KindRegistry;
pub use flotilla_schema_sqlite::{
    AboutCursor, AboutPage, Applied, CarriedEdges, CarriedEntry, ChangeId, Cursor, Hold, HoldTimer, InChange, Loaded, LogReads, Malformed,
    NeedsReceipts, Observed, Observer, Page, Read, Reader, ResourceId, Snapshot, Staged, Stamp, Store, StoreError, StoreGuard, StoreHandle,
    StreamResourceLimit, TableHeader, TableRead, WaitingFor, WalReading, Write, MAX_PAGE,
};

use crate::{drop_retired_tables, stream};

/// Opens the store at `path`, homed at `home` and holding `kinds`, creating it when there is none.
/// Tables no kind declares any more go first (shim `drop-convoy-quota-table`).
pub fn open(path: &Path, home: &str, kinds: KindRegistry) -> Result<stream::Service, StoreError> {
    if path.exists() {
        drop_retired_tables(&rusqlite::Connection::open(path)?)?;
    }
    stream::Service::open(path, home, kinds)
}

/// What an operator does about a store this build refuses for its shape. The store holds this
/// host's writes since the roll, so deleting it throws them away: the remedy is a build that opens it.
pub fn remedy(error: &StoreError) -> &'static str {
    use StoreError::{KindTableDrift, KindTableUnwritable, LegacyDictionarySchema, LegacyLogSchema};
    match error {
        LegacyDictionarySchema | LegacyLogSchema | KindTableDrift { .. } | KindTableUnwritable { .. } => {
            "; do not delete it: deleting it throws away every write since the roll; keep it, back it up, and install a generation that opens it"
        }
        _ => "",
    }
}
