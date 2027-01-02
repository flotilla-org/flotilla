//! The engine's store, as everything above it uses it (#5081).
//!
//! What a home's store holds, reads and writes, and how it follows other homes, named without
//! saying what keeps it. Only the store crates below this one know that it is SQLite: no crate above
//! names `flotilla-schema-sqlite` or `rusqlite` in its production dependencies
//! (`ci/boundaries/check.py`).

use std::{io, path::Path};

use flotilla_schema::{
    engine::{DurableError, EntryLog, LogError},
    KindRegistry,
};
use flotilla_schema_sqlite::{moving::settle as settle_store, SqliteLog};
pub use flotilla_schema_sqlite::{
    AboutCursor, AboutPage, Applied, CarriedEdges, CarriedEntry, ChangeId, Cursor, Earlier, Hold, HoldTimer, InChange, Kept, Loaded,
    LogCell, LogCheck, LogOrder, LogReads, LogRow, LogRows, LogSince, Malformed, MemoryHeld, MemoryReading, MemoryRow, NeedsReceipts, Page, Positions, Read, Reader,
    Rebuilt, Replayed, ResourceId, Snapshot, Stamp, Store, StoreError, StoreGuard, StoreHandle, StreamResourceLimit, TableHeader,
    TableRead, Touched, WaitingFor, WalReading, Write, MAX_PAGE,
};

/// A host's store moved from the kind tables an earlier build kept: shim `engine-store-move`.
pub use flotilla_schema_sqlite::moving::{copy as rehearse_move, Difference, MoveError, MoveStep, Moved, MovedLog, OnStep};

use crate::stream;

/// The store's file in a daemon's state directory.
pub const FILE: &str = "engine.sqlite";
/// The file earlier builds kept the store in. Once moved it holds a marker they refuse to open
/// (shim `engine-store-move`).
pub const EARLIER_FILE: &str = "decided.sqlite";

/// Opens the store at `path`, homed at `home` and holding `kinds`, creating it when there is none.
pub fn open(path: &Path, home: &str, kinds: KindRegistry) -> Result<stream::Service, StoreError> {
    stream::Service::open(path, home, kinds)
}

/// The store at `path` as `home` reads it, nothing created and every write refused
/// ([`LogError::ReadOnly`]).
pub fn load(path: &Path, home: &str, kinds: KindRegistry) -> Result<stream::Service, StoreError> {
    Ok(stream::Service::over(Store::inspect_as(path, home, kinds)?))
}

/// The homes whose logs the store at `path` holds and never heard from another host: a host's own
/// log is the one it writes and does not hear.
pub fn unheard_homes(path: &Path) -> Result<Vec<String>, StoreError> {
    let logs = SqliteLog::inspect(path)?.logs()?;
    Ok(logs.into_iter().filter(|log| log.heard_at.is_none()).map(|log| log.name).collect())
}

/// Moves the store an earlier build kept in `state_dir` to [`FILE`], once: none when there is
/// nothing to move. `available` says the bytes free where a path is.
pub fn settle(state_dir: &Path, kinds: &KindRegistry, available: &dyn Fn(&Path) -> io::Result<u64>) -> Result<Option<Moved>, MoveError> {
    let mut told = |step: MoveStep| tracing::info!(step = step.describe(), "moving the engine's store to its log");
    settle_store(&state_dir.join(EARLIER_FILE), &state_dir.join(FILE), kinds, available, &mut told)
}

/// What an operator does about a store this build refuses for what it holds. The store holds this
/// host's writes, so deleting it throws them away: the remedy for another build's is a build that
/// opens it.
pub fn remedy(error: &StoreError) -> &'static str {
    use StoreError::{Durable, KindTableDrift, LegacyDictionarySchema, LegacyLogSchema, Log};
    match error {
        LegacyDictionarySchema
        | LegacyLogSchema
        | KindTableDrift { .. }
        | Log(LogError::Format { .. })
        | Durable(DurableError::Start { .. } | DurableError::Log(LogError::Format { .. })) => {
            "; do not delete it: deleting it throws away every write it holds; keep it, back it up, and install a generation that opens it"
        }
        Log(LogError::Unreadable(_)) | Durable(DurableError::Log(LogError::Unreadable(_))) => {
            "; do not delete it: deleting it throws away every write it holds; keep it, and back it up before trying to repair it"
        }
        _ => "",
    }
}
