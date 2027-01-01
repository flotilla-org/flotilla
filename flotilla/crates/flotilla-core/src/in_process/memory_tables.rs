//! Tables a host reads whole from its memory, whose count of changes starts again when its daemon
//! restarts: neither stored nor replicated as tables.

use flotilla_address::Address;
use flotilla_protocol::table::Row;
use flotilla_schema::{ColumnType, Described, Layout, TableSet};
use serde_json::json;
use tokio::sync::watch;

/// What a card calls the subject of `table` at `address`: the first of its caption columns with a value.
pub fn caption(table: &dyn MemoryTable, address: &Address) -> Result<Option<String>, String> {
    let Some(row) = table.subject(address)? else { return Ok(None) };
    let described = table.description().tables.swap_remove(0).described;
    let mut captions = described.iter().filter_map(|described| match described {
        Described::Role { column, role: "caption" } => row.get(*column).and_then(serde_json::Value::as_str),
        _ => None,
    });
    Ok(captions.find(|caption| !caption.trim().is_empty()).map(str::to_owned))
}

/// One table read from this host's memory.
pub trait MemoryTable: Send + Sync {
    /// Its description: one table, the set's only one.
    fn description(&self) -> TableSet;
    /// Its rows now, and how many times it had changed when they were read.
    fn rows(&self) -> Result<(Vec<Row>, u64), String>;
    /// The row of the subject at `address`, one its rows leave out included.
    fn subject(&self, address: &Address) -> Result<Option<Row>, String> {
        Ok(subject_row(self.rows()?.0, address))
    }
    /// How many times it has changed, moving on with each change.
    fn changes(&self) -> watch::Receiver<u64>;
}

/// A column beside the key: its name, its type, whether every row has it, and its title.
pub(super) type Column = (&'static str, ColumnType, bool, &'static str);

/// Declares a column holding an enum, as the enum describes itself.
pub(super) type State = (&'static str, fn(&mut Layout, &str, bool));

/// The layout of table `name`, keyed by the text column `key` and with `columns` beside it, those
/// `addresses` names holding addresses and each of `states` its enum's values.
pub(super) fn layout(name: &'static str, key: &'static str, columns: &[Column], addresses: &[&str], states: &[State]) -> Layout {
    let mut layout = Layout::description(name);
    layout.key(|layout| {
        layout.column(key, ColumnType::Text, true);
        layout.property("title", json!("Name"));
    });
    for (name, ty, required, title) in columns {
        match states.iter().find(|(state, _)| state == name) {
            Some((_, describe)) => describe(&mut layout, name, *required),
            None => layout.column(name, ty.clone(), *required),
        }
        layout.property("title", json!(title));
        if addresses.contains(name) {
            layout.address();
        }
    }
    layout
}

/// The one of `rows` whose own address is `address`.
pub(super) fn subject_row(rows: Vec<Row>, address: &Address) -> Option<Row> {
    rows.into_iter().find(|row| row.get("address").and_then(serde_json::Value::as_str) == Some(address.as_str()))
}
