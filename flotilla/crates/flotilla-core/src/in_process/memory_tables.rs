//! Tables a host serves from its own memory: neither stored nor replicated, and empty again when
//! its daemon restarts.

use flotilla_protocol::table::Row;
use flotilla_schema::TableSet;
use tokio::sync::watch;

/// One table read from this host's memory.
pub trait MemoryTable: Send + Sync {
    /// Its description: one table, the set's only one.
    fn description(&self) -> TableSet;
    /// Its rows now, and how many times it had changed when they were read.
    fn rows(&self) -> (Vec<Row>, u64);
    /// How many times it has changed, moving on with each change.
    fn changes(&self) -> watch::Receiver<u64>;
}
