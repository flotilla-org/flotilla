//! A table read by its indexes: a host keeps its rows up by change, in order, and answers a read
//! from the index it names. No read, and no change, passes over the table.

use std::sync::Arc;

use flotilla_protocol::table::Row;
use flotilla_schema::TableSet;
use serde_json::Value;
use tokio::sync::broadcast;

/// What a [`KeyedTable`] is read by.
#[derive(Debug, Clone, Copy)]
pub struct KeyedShape {
    /// The columns each index is keyed by, the narrower first where two fit a read alike. The one
    /// keyed by none holds every row.
    pub indexes: &'static [&'static [&'static str]],
    /// The column that splits each index, and its values in the table's order.
    pub part: (&'static str, &'static [&'static str]),
    /// The order each index keeps its rows in, as a read's `sort`: the splitting column first.
    pub order: &'static str,
}

/// The rows of one index under one key, in one part.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Selection {
    /// The part, by its place in [`KeyedShape::part`].
    pub part: usize,
    /// The index, by its place in [`KeyedShape::indexes`].
    pub index: usize,
    /// A value for each column of the index.
    pub key: Vec<String>,
}

/// Rows to read: the first `take` of `selections` in the table's order, one selected twice read
/// once, from after the row whose values of that order are `after`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeyedRead {
    pub selections: Vec<Selection>,
    pub after: Option<Vec<Value>>,
    pub take: usize,
}

/// What one [`KeyedRead`] found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeyedRows {
    pub rows: Vec<Row>,
    /// How many rows its selections hold, one selected twice counted twice.
    pub count: u64,
}

/// One change of a [`KeyedTable`].
#[derive(Debug, Clone, PartialEq)]
pub enum KeyedChange {
    /// One row, as it was and as it is; absent on the side it did not exist.
    Row { sequence: u64, before: Option<Row>, after: Option<Row> },
    /// More than single rows may have changed: read again.
    Reset { sequence: u64 },
}

impl KeyedChange {
    pub fn sequence(&self) -> u64 {
        match self {
            Self::Row { sequence, .. } | Self::Reset { sequence } => *sequence,
        }
    }
}

#[async_trait::async_trait]
pub trait KeyedTable: Send + Sync {
    /// Its description: one table, the set's only one.
    fn description(&self) -> TableSet;
    fn shape(&self) -> KeyedShape;
    /// What each of `reads` finds, all as of one moment, and the last change they hold.
    async fn read(&self, reads: &[KeyedRead]) -> Result<(Vec<KeyedRows>, u64), String>;
    /// Its changes from now, in order.
    fn changes(&self) -> broadcast::Receiver<Arc<KeyedChange>>;
}
