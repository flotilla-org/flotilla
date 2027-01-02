//! A closed store as a later build of its home would have left it: entries appended to its log,
//! which this build's next start applies as it does every other. What they hold need not be
//! anything this build can decode.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use flotilla_schema::{
    engine::{Batch, Entry, EntryLog, PageLimit},
    whole_log_topic, Cause, Change, ChangeHeader, ColumnType, Effect, Event, Hash, KindRegistry, Named, TableSet, Timestamp, Value,
};
use flotilla_schema_sqlite::{Snapshot, Store, MAX_PAGE};

/// A column's value as a test writes it.
#[derive(Clone, Copy)]
pub enum Cell<'a> {
    Null,
    Int(i64),
    /// Text, held as the column holds it.
    Text(&'a str),
    /// The document of this hash, which the store holds or [`LaterBuild::respell`] wrote.
    Document(Hash),
    /// When the store was last written.
    LastWrite,
}

/// A closed store's records, and what a later build writes of them. A record is as the store was
/// opened: open it again to write one twice.
pub struct LaterBuild {
    registry: KindRegistry,
    store: Store,
    /// The documents it writes that the store does not hold yet.
    documents: BTreeMap<Hash, Vec<u8>>,
}

impl LaterBuild {
    /// The store in `file`, which no other process has open, to write as a later build of `registry`.
    pub fn over(file: &Path, registry: KindRegistry) -> Self {
        Self { store: Store::open(file, "a-later-build", registry.clone()).expect("open the store"), registry, documents: BTreeMap::new() }
    }

    /// The store in `file` to read alone, a daemon running over it or not.
    pub fn reading(file: &Path, registry: KindRegistry) -> Self {
        Self { store: Store::inspect(file, registry.clone()).expect("read the store"), registry, documents: BTreeMap::new() }
    }

    fn set(&self, table: &str) -> &TableSet {
        self.registry.iter().find(|set| set.tables[0].name == table).unwrap_or_else(|| panic!("no kind is stored in {table}"))
    }

    /// Every record of the kind stored in `table`, of every home, the first made first.
    pub fn records(&mut self, table: &str) -> Vec<Snapshot> {
        let code = self.set(table).code;
        let homes = self.store.held_homes();
        let mut read = self.store.read().expect("read");
        let mut records = Vec::new();
        for home in homes {
            let mut after = None;
            loop {
                let page = read.identity_page(&home, code, after, MAX_PAGE).expect("identities");
                let Some(last) = page.last() else { break };
                after = Some(*last);
                records.extend(page.into_iter().filter_map(|id| read.load_snapshot(id).expect("the record")));
            }
        }
        records.sort_by_key(|record| record.created_at.map(|at| at.0));
        records
    }

    /// The one record named `name` stored in `table`.
    pub fn record(&mut self, table: &str, name: &str) -> Snapshot {
        let mut named = self.records(table).into_iter().filter(|record| record.name == name);
        let record = named.next().unwrap_or_else(|| panic!("no {table} is named {name}"));
        assert!(named.next().is_none(), "one {table} is named {name}");
        record
    }

    /// `record`'s own column `column`.
    pub fn column(&self, table: &str, record: &Snapshot, column: &str) -> Value {
        let at = self.set(table).tables[0].columns.iter().position(|held| held.name == column).expect("the column");
        record.rows.tables[0][0].values[at].clone()
    }

    fn cell(&self, ty: &ColumnType, cell: Cell<'_>) -> Value {
        match (cell, ty) {
            (Cell::Null, _) => Value::Null,
            (Cell::Int(value), _) => Value::Int(value),
            (Cell::Text(text), ColumnType::Interned(_)) => Value::Str(text.to_owned()),
            (Cell::Text(text), _) => Value::Text(text.to_owned()),
            (Cell::Document(hash), _) => Value::Object(hash),
            (Cell::LastWrite, _) => Value::Int(self.last_write().0),
        }
    }

    fn last_write(&self) -> Timestamp {
        let log = self.store.log();
        let mut last = Timestamp(0);
        for info in log.logs().expect("the logs") {
            let mut from = info.floor;
            loop {
                let page = log.read(&info.name, from, PageLimit::default()).expect("entries");
                let Some(end) = page.entries.last() else { break };
                from = end.position() + 1;
                for logged in &page.entries {
                    if let Entry::Change(change) = &logged.entry {
                        last = last.max(change.at);
                    }
                }
            }
        }
        last
    }

    /// Writes `cells` into `record`'s own row, whatever they hold. A field, or a state with its
    /// data, is written whole, as every build writes one.
    pub fn write(&mut self, table: &str, record: &Snapshot, cells: &[(&str, Cell<'_>)]) {
        let set = self.set(table);
        let root = &set.tables[0];
        let mut values = record.rows.tables[0][0].values.clone();
        let mut written = BTreeSet::new();
        for (name, cell) in cells {
            let at = root.columns.iter().position(|column| column.name == *name).unwrap_or_else(|| panic!("{table} has no {name}"));
            values[at] = self.cell(&root.columns[at].ty, *cell);
            let field = root.fields.iter().find(|field| field.columns.contains(&at)).expect("the column's field");
            written.insert(field.datum_of.clone().unwrap_or_else(|| field.name.clone()));
        }
        let changes = written.into_iter().map(|name| {
            let label = root.fields.iter().find(|field| field.name == name).expect("the field");
            let columns = root.fields.iter().filter(|field| field.name == name || field.datum_of.as_ref() == Some(&name));
            let held = columns.flat_map(|field| field.columns.clone()).filter(|at| values[*at] != Value::Null);
            let named: Named = held.map(|at| (root.columns[at].name.clone(), values[at].clone())).collect();
            match label.state {
                true => Change::State { row: Vec::new(), field: name, values: named },
                false => Change::Set { row: Vec::new(), field: name, values: named },
            }
        });
        let changes = changes.collect();
        self.append(record, Cause::Edit, changes);
    }

    /// Writes `to` for each `from` in the document `record` holds in `column`. They are of one length,
    /// so the document reads as it did whatever it is encoded as.
    pub fn respell(&mut self, table: &str, record: &Snapshot, column: &str, from: &str, to: &str) {
        assert_eq!(from.len(), to.len(), "`{from}` and `{to}` are of one length");
        let Value::Object(held) = self.column(table, record, column) else { panic!("{table}'s {column} holds no document") };
        let mut bytes = self.store.log().documents(&[held]).expect("the documents").remove(&held).expect("the document");
        let at: Vec<_> = (0..=bytes.len().saturating_sub(from.len())).filter(|at| bytes[*at..].starts_with(from.as_bytes())).collect();
        assert!(!at.is_empty(), "{table}'s {column} holds no `{from}`");
        for at in at {
            bytes[at..at + to.len()].copy_from_slice(to.as_bytes());
        }
        let hash = Hash::of(&bytes);
        self.documents.insert(hash, bytes);
        self.write(table, record, &[(column, Cell::Document(hash))]);
    }

    /// Removes every row of `record`'s collection stored in `table`.
    pub fn empty(&mut self, record: &Snapshot, table: &str) {
        let set = self.registry.get(record.kind).expect("the kind");
        let at = set.tables.iter().position(|held| held.name == table).unwrap_or_else(|| panic!("no table {table}"));
        let (rows, held) = (&record.rows.tables[at], &set.tables[at]);
        let changes = rows.iter().map(|row| Change::Remove {
            row: Vec::new(),
            collection: held.field.clone(),
            key: held.key.iter().zip(&row.key).map(|(column, value)| (column.name.clone(), value.clone())).collect(),
        });
        let changes = changes.collect();
        self.append(record, Cause::Edit, changes);
    }

    /// Takes a snapshot of every log, as the build that wrote it would.
    pub fn snapshot(&self) {
        self.store.snapshot_now().expect("a snapshot");
    }

    pub fn delete(&mut self, record: &Snapshot) {
        self.append(record, Cause::Delete, Vec::new());
    }

    fn append(&mut self, record: &Snapshot, cause: Cause, changes: Vec<Change>) {
        let at = self.last_write();
        let log = std::sync::Arc::clone(self.store.log());
        let next = log.info(&record.home).expect("the log").expect("the record's log").next;
        let named: Vec<Hash> = changes
            .iter()
            .filter_map(|change| match change {
                Change::Set { values, .. } | Change::State { values, .. } => Some(values),
                _ => None,
            })
            .flat_map(|values| values.values())
            .filter_map(|value| match value {
                Value::Object(hash) => Some(*hash),
                _ => None,
            })
            .collect();
        let mut objects = log.documents(&named).expect("the documents");
        objects.extend(named.iter().filter_map(|hash| Some((*hash, self.documents.get(hash)?.clone()))));
        let change = ChangeHeader {
            home: record.home.clone(),
            seq: next,
            writer: "a later build".into(),
            at,
            items: Vec::new(),
            by: flotilla_schema::By::Nobody,
        };
        let event = Event {
            topic: whole_log_topic(),
            kind: record.kind,
            name: record.name.clone(),
            home: record.home.clone(),
            home_seq: next + 1,
            prev_seq: record.version,
            cause,
            change: next,
            about: None,
            arguments: None,
            effect: Effect { changes, objects, ..Effect::default() },
        };
        let entries = vec![Entry::Change(change), Entry::Event(event)];
        log.append(Batch { log: record.home.clone(), expected: next, term: u64::MAX, entries }).expect("the entries are taken");
    }
}

/// `event` as a build that spells the text of its rows as `spell` does would have written it.
pub fn spelled(event: &Event, spell: impl Fn(&str) -> String) -> Event {
    let mut event = event.clone();
    let spell_all = |named: &mut Named| {
        for value in named.values_mut() {
            if let Value::Str(text) | Value::Text(text) = value {
                *text = spell(text);
            }
        }
    };
    for change in &mut event.effect.changes {
        match change {
            Change::Set { values, .. } | Change::State { values, .. } | Change::Append { values, .. } => spell_all(values),
            Change::Put { key, values, .. } => {
                spell_all(key);
                spell_all(values);
            }
            Change::Remove { key, .. } => spell_all(key),
        }
    }
    event
}
