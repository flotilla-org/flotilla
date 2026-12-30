//! The engine's storage interfaces (#5081), free of any backend's types.
//!
//! - [`EntryLog`]: each host's log, as numbered entries. A batch is appended at the position the
//!   writer expects and under its term; entries are read a page at a time from a position, and a
//!   reader can wait for more. Each log also keeps snapshots of the state its entries build, each
//!   in parts, and the documents its entries name, stored once and read only when needed.
//! - [`EngineState`]: the state the entries build, per log, with a snapshot of it in the
//!   [`snapshot`] document format. Daemons hold it in memory; a SQLite backend keeps it in tables.
//!
//! A log holds positions of two sorts: a [`Entry::Change`] (who wrote, when and from what) and an
//! [`Entry::Event`] about one record. Both number from the same sequence, so the next position is
//! one more than the highest entry or snapshot.

mod durable;
mod log;
pub mod snapshot;
mod state;

pub use durable::{
    keep_snapshot_documents, replay_logs, save_snapshot, start_logs, Clock, Durable, DurableError, DurableOptions, Running, Saved, Started,
};
pub use log::{
    about_text, AppendListener, Batch, DraftPart, Entry, EntryLog, FullCopy, History, LogError, LogInfo, LogStep, LogWrite, Logged, Page,
    PageLimit, Queued, ReadPart, SavedSnapshot, SnapshotDraft, SnapshotInfo, SnapshotPart, SnapshotRefusal, What, Written,
};
pub use state::{DocumentSource, EngineState, StateError, StateRecord, Why};
