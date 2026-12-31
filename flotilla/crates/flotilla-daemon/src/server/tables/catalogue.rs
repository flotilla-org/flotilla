//! The table of the tables: what each is called and holds, and the tables its rows name.

use flotilla_core::in_process::memory_tables::MemoryTable;
use flotilla_protocol::table::Row;
use flotilla_schema::{ColumnType, Described, Layout, TableSet};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Value};
use tokio::{runtime::Handle, sync::watch};

use super::{Catalog, Failure, TableSource};

pub(super) const TABLES: &str = "tables";

/// A table's name in a path: an unreserved character stands for itself.
const NAME: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

/// The columns beside the key, each with its type, whether every row has it, and its title.
const COLUMNS: &[(&str, ColumnType, bool, &str)] = &[
    ("title", ColumnType::Text, true, "Title"),
    ("description", ColumnType::Text, false, "Description"),
    ("kind", ColumnType::Text, true, "Kind"),
    ("link", ColumnType::Text, true, "Link"),
    ("foreignKeys", ColumnType::Cbor, true, "Links to"),
];

pub(super) fn description() -> TableSet {
    let mut layout = Layout::description(TABLES);
    layout.key(|layout| {
        layout.column("name", ColumnType::Text, true);
        layout.property("title", json!("Name"));
    });
    for (name, ty, required, title) in COLUMNS {
        layout.column(name, ty.clone(), *required);
        layout.property("title", json!(title));
        if *name == "foreignKeys" {
            layout.property("type", json!("array"));
        }
    }
    let mut set = layout.finish();
    set.kind = "Table".into();
    set.tables[0].described.extend([
        Described::Titled { title: "Tables", holds: "Every table that can be read here, and what each holds." },
        Described::Role { column: "title", role: "caption" },
    ]);
    set
}

/// The entry of each table `kinds` lists, as its own description gives it.
pub(super) async fn entries(catalog: &Catalog, kinds: &[Value]) -> Result<Vec<Row>, Failure> {
    let mut entries = Vec::new();
    for kind in kinds {
        for name in kind["tables"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let mut schema = TableSource::open(name.to_owned(), catalog)?.describe().await?.schema;
            let mut entry = Row::from([
                ("name".to_owned(), json!(name)),
                ("kind".to_owned(), kind["kind"].clone()),
                ("link".to_owned(), json!(format!("/tables/{}", utf8_percent_encode(name, NAME)))),
            ]);
            for field in ["title", "description", "foreignKeys"] {
                if let Some(value) = schema.get_mut(field) {
                    entry.insert(field.to_owned(), value.take());
                }
            }
            entries.push(entry);
        }
    }
    Ok(entries)
}

/// The entries `/tables` lists, as a table.
pub(super) struct Tables {
    catalog: Catalog,
    /// Never sent on: what a daemon serves is settled as it starts.
    changes: watch::Sender<u64>,
}

impl Tables {
    pub(super) fn new(catalog: Catalog) -> Self {
        Self { catalog, changes: watch::Sender::default() }
    }
}

impl MemoryTable for Tables {
    fn description(&self) -> TableSet {
        description()
    }

    /// Read off the runtime, as every memory table's rows are.
    fn rows(&self) -> Result<(Vec<Row>, u64), String> {
        let listed = Handle::current().block_on(TableSource::listed(&self.catalog)).map_err(|failure| failure.to_string())?;
        // A starting daemon only adds tables, so how many there are orders two readings of them.
        let count = listed.tables.len() as u64;
        Ok((listed.tables, count))
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
}
