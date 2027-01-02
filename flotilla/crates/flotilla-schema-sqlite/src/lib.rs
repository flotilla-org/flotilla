//! The decided store: a host's records for `flotilla-schema`'s kinds, held in memory and kept by the
//! engine log (#5081), whose file, `engine.sqlite`, is the only thing on disk.
//!
//! A write goes through [`Write`]. It is made on a draft of the state, which nothing else sees, and
//! [`Write::commit`] puts its entries in the log and flushes them before readers see any of it, in
//! the order the writes were made; writes waiting at the same time share one flush. Every write is
//! owner-checked: only resources homed at this store's home are written here. A whole value is
//! written only to create a resource (`insert`) and for spec edits (`update`); states and `records`
//! and `history` rows move only through [`Write::apply_edge`].
//!
//! Every write takes the next position of its home's log and appends one entry there (#3392 G8): an
//! [`Event`](flotilla_schema::Event) recording its cause and its named field-level changes, after the
//! change that says who wrote and when. A local write's effect is applied by the code
//! [`Write::apply`] runs for another home's events, so a store's log replays into another store. An
//! update that changes no row takes no position. A delete keeps the resource's entries; an expunge's
//! are removed once every snapshot kept is past it, leaving the expunge itself.
//!
//! [`Store::open`] restores each log's newest usable snapshot and applies the entries after it; it
//! refuses a log it can rebuild neither from a snapshot nor from its beginning. A snapshot of a log
//! is taken by the log written since its last, away from the writer; two are kept, and a new one is
//! read back and compared before the oldest goes. A log holding a kind this build does not know
//! keeps the last it has.
//!
//! [`Read`] is a consistent view as of the last write done when it began, and holds nothing the
//! writer waits for: records and index queries are answered from memory, and an entry's or a
//! frozen document's bytes are read from the file when asked for. Reads are by key or declared index;
//! [`Read::page`] and [`Read::scan`] page, both with a required limit.
//!
//! [`moving`] carries a host's earlier store, one table per kind in `decided.sqlite`, across on the
//! first start. [`SqliteState`] keeps those kind tables as the engine state's second backend, in a
//! file of its own; only the shared contract tests run on it.

/// The tests' allocator counts, as flotillad's does.
#[cfg(test)]
#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

mod ddl;
pub use ddl::{
    code_field, code_literal, quote_ident, render_ddl, render_ddl_with, render_indexes, render_views, ConditionSql, DdlMode, GuardSql,
    IndexPredicateSql, CODES_DDL, LOG_EDGE_FIELD, LOG_LABEL_FIELD, VIEW_SUFFIX,
};

mod cache;
mod checks;
mod effect;
mod effects;
mod error;
mod handle;
mod index;
mod line;
mod log_rows;
pub use log_rows::{LogCell, LogRow, LogRows};
mod memory;
mod moment;
pub mod moving;
pub mod nodes;
pub use memory::{Lowered, Lowering};
pub use moment::{Moment, Packed};
mod query;
mod record;
mod shared;
mod since;
pub use since::{Rebuilt, Touched};
mod sql;
mod store;
mod table_store;

mod engine_state;
pub use engine_state::{
    Earlier, FlatRow as MemoryRow, MemoryHeld, MemoryReading, MemoryState, SqliteHeld, SqliteReading, SqliteState, STATE_HOME,
};
mod entry_log;
pub use entry_log::{SqliteLog, ENGINE_LOG_DDL, ENGINE_LOG_FORMAT};

pub mod stream;

pub use error::{Malformed, StoreError, StreamResourceLimit};
pub use handle::{Hold, HoldTimer, Kept, Reader, StoreGuard, StoreHandle, WaitingFor};
pub use index::{Keys, Plan, Plans};
pub use line::{LogCheck, Replayed, StoreOptions};
pub use query::{Cursor, Page, MAX_PAGE};
pub use record::{
    AboutCursor, AboutPage, Applied, CarriedEdges, CarriedEntry, ChangeId, InChange, Loaded, NeedsReceipts, ResourceId, Snapshot, Stamp,
    TableHeader,
};
pub use shared::schema_ddl;
pub use store::{LogReads, Read, Store, Write, MAX_CHANGES_PAGE_BYTES};

mod table_read;
pub use table_read::{LogOrder, LogSince, Positions, TableRead};

pub use rigging_sqlite::file::{SharedOptions, WalCheckpoints, WalPolicy, WalReading};
