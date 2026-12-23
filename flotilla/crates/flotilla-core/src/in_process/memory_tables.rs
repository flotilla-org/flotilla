//! Tables a host reads whole from its memory, whose count of changes starts again when its daemon
//! restarts: neither stored nor replicated as tables.

use flotilla_protocol::table::Row;
use flotilla_schema::TableSet;
use tokio::sync::watch;

/// One table read from this host's memory.
pub trait MemoryTable: Send + Sync {
    /// Its description: one table, the set's only one.
    fn description(&self) -> TableSet;
    /// Its rows now, and how many times it had changed when they were read.
    fn rows(&self) -> Result<(Vec<Row>, u64), String>;
    /// How many times it has changed, moving on with each change.
    fn changes(&self) -> watch::Receiver<u64>;
}
