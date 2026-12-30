//! Snapshot parts read and written by name, shared by both state backends.
//!
//! A part's tables and columns are matched to this build's by name, through the descriptors'
//! aliases. A column the part does not name takes its declared default, or stays empty when it
//! may; a missing column that may not be empty refuses the snapshot. What this build does not
//! declare (a kind, a table or a column) is kept as [`Extras`] and written back into the next
//! snapshot as it was read.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_schema::{
    engine::{
        snapshot::{SnapshotDeleted, SnapshotDocument, SnapshotRecord, SnapshotTable},
        SnapshotPart, StateError, StateRecord,
    },
    Hash, KindCode, KindRegistry, Row, Rows, TableRole, Value,
};
use rigging_alloc::held::{nodes, HeapBytes};
use serde::{Deserialize, Serialize};

use crate::{effect::held, sql::KindSql};

/// What a snapshot held that this build does not declare, per log: kept and written back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Extras {
    /// Parts of kinds this build does not know, by kind, as read.
    #[serde(rename = "p", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parts: BTreeMap<String, flotilla_cbor::Bytes>,
    /// Per known kind, per record: its undeclared columns and tables.
    #[serde(rename = "k", default, skip_serializing_if = "BTreeMap::is_empty")]
    pub kinds: BTreeMap<KindCode, BTreeMap<String, RecordExtras>>,
}

/// One table's undeclared columns: their names, and each row's values for them by the row's key.
pub(crate) type TableExtras = (Vec<String>, BTreeMap<Vec<Value>, Vec<Value>>);

/// One record's undeclared columns and tables.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RecordExtras {
    /// Per declared table (by index): the undeclared columns' names, and each row's values for
    /// them, by the row's key.
    #[serde(rename = "c", default, skip_serializing_if = "BTreeMap::is_empty", with = "listed")]
    pub columns: BTreeMap<usize, TableExtras>,
    /// Undeclared tables: each header and its rows, flat as the part held them.
    #[serde(rename = "t", default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<(SnapshotTable, Vec<Vec<Value>>)>,
}

impl RecordExtras {
    /// What it holds, the block it is in among it.
    pub(super) fn holds(&self) -> usize {
        let columns = self.columns.values().map(|(names, rows)| {
            let held = rows.iter().map(|(key, values)| key.heap_bytes() + values.heap_bytes()).sum::<usize>();
            names.heap_bytes() + nodes::<Vec<Value>, Vec<Value>>(rows.len()) + held
        });
        let tables = self
            .tables
            .iter()
            .map(|(table, rows)| table.path.heap_bytes() + table.key.heap_bytes() + table.columns.heap_bytes() + rows.heap_bytes());
        let blocks = size_of::<Self>()
            + nodes::<usize, TableExtras>(self.columns.len())
            + self.tables.capacity() * size_of::<(SnapshotTable, Vec<Vec<Value>>)>();
        blocks + columns.sum::<usize>() + tables.sum::<usize>()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.columns.is_empty() && self.tables.is_empty()
    }

    /// Whether it holds a value this build would have to leave out of the record.
    pub(super) fn holds_values(&self) -> bool {
        self.columns.values().any(|(_, rows)| rows.values().flatten().any(|value| *value != Value::Null))
            || self.tables.iter().any(|(_, rows)| !rows.is_empty())
    }

    /// The documents its values name.
    pub(crate) fn documents(&self, into: &mut BTreeSet<Hash>) {
        let values = self
            .columns
            .values()
            .flat_map(|(_, rows)| rows.values().flatten())
            .chain(self.tables.iter().flat_map(|(_, rows)| rows.iter().flatten()));
        into.extend(values.filter_map(object));
    }

    /// Its column values only for rows `rows` still holds.
    fn retained(&self, rows: &Rows) -> RecordExtras {
        let columns = self
            .columns
            .iter()
            .filter_map(|(table, (names, values))| {
                let keys: BTreeSet<&Vec<Value>> = rows.tables.get(*table)?.iter().map(|row| &row.key).collect();
                let values: BTreeMap<_, _> =
                    values.iter().filter(|(key, _)| keys.contains(key)).map(|(k, v)| (k.clone(), v.clone())).collect();
                (!values.is_empty()).then(|| (*table, (names.clone(), values)))
            })
            .collect();
        RecordExtras { columns, tables: self.tables.clone() }
    }
}

/// Undeclared columns as lists, since CBOR map keys here are text: `[[table, names, [[key, values]]]]`.
mod listed {
    use std::collections::BTreeMap;

    use flotilla_schema::Value;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    type Columns = BTreeMap<usize, super::TableExtras>;
    type Listed = Vec<(u64, Vec<String>, Vec<(Vec<Value>, Vec<Value>)>)>;

    pub fn serialize<S: Serializer>(columns: &Columns, serializer: S) -> Result<S::Ok, S::Error> {
        let listed: Listed = columns
            .iter()
            .map(|(table, (names, rows))| {
                (*table as u64, names.clone(), rows.iter().map(|(key, values)| (key.clone(), values.clone())).collect())
            })
            .collect();
        listed.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Columns, D::Error> {
        let listed = Listed::deserialize(deserializer)?;
        Ok(listed
            .into_iter()
            .map(|(table, names, rows)| (usize::try_from(table).unwrap_or(usize::MAX), (names, rows.into_iter().collect())))
            .collect())
    }
}

fn object(value: &Value) -> Option<Hash> {
    match value {
        Value::Object(hash) => Some(*hash),
        _ => None,
    }
}

/// The documents `rows` name.
pub(crate) fn row_documents(rows: &Rows, into: &mut BTreeSet<Hash>) {
    into.extend(rows.tables.iter().flatten().flat_map(|row| row.key.iter().chain(&row.values)).filter_map(object));
}

/// A record in its row form, as parts are read and written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Held {
    pub record: StateRecord,
    /// Whether an entry or the snapshot read marked it unread: what `u` is written as.
    pub marked: bool,
    pub extras: RecordExtras,
}

impl Held {
    /// The record as readers see it: unread when marked, or when its kind is closed and the
    /// snapshot held a value of it this build leaves out.
    pub(crate) fn seen(self, closed: bool) -> StateRecord {
        StateRecord { unread: self.marked || closed && self.extras.holds_values(), ..self.record }
    }
}

/// One kind's state read from a part: its records by name, each as its reader keeps it, and the
/// deleted ones.
pub(crate) struct ReadPart<T> {
    pub records: BTreeMap<String, T>,
    pub deleted: BTreeMap<String, u64>,
}

/// Every known kind's tables, to read and write parts.
pub(crate) struct Codec {
    kinds: Arc<BTreeMap<KindCode, KindSql>>,
    retired: BTreeSet<KindCode>,
}

impl Codec {
    pub(crate) fn new(kinds: &KindRegistry) -> Codec {
        Codec { kinds: Arc::new(kinds.iter().map(|set| (set.code, KindSql::render(set))).collect()), retired: kinds.retired().clone() }
    }

    /// Every known kind's tables.
    pub(crate) fn tables(&self) -> &Arc<BTreeMap<KindCode, KindSql>> {
        &self.kinds
    }

    pub(crate) fn knows(&self, kind: &str) -> Option<KindCode> {
        self.kinds.keys().find(|code| code.as_str() == kind).copied()
    }

    /// Whether this build has retired `kind`: what is held of it is dropped as it is read.
    pub(crate) fn retired(&self, kind: &str) -> bool {
        self.retired.iter().any(|code| code.as_str() == kind)
    }

    /// What kind `kind` is called, when this build knows it.
    pub(crate) fn name(&self, kind: KindCode) -> Option<&str> {
        self.kinds.get(&kind).map(|sql| sql.kind.as_str())
    }

    /// How many tables `kind` has.
    pub(crate) fn table_count(&self, kind: KindCode) -> usize {
        self.kinds.get(&kind).map_or(0, |sql| sql.tables.len())
    }

    pub(crate) fn closed(&self, kind: KindCode) -> bool {
        self.kinds.get(&kind).is_some_and(|sql| sql.unread.is_some())
    }

    pub(crate) fn kinds(&self) -> impl Iterator<Item = KindCode> + '_ {
        self.kinds.keys().copied()
    }

    /// This build's tables of `kind`, as a part names them.
    pub(crate) fn headers(sql: &KindSql) -> Vec<SnapshotTable> {
        sql.headers().into_iter().map(|header| SnapshotTable { path: header.path, key: header.key, columns: header.columns }).collect()
    }

    /// Reads `part`, of a kind this build knows, by name, keeping each record as `keep` makes it.
    pub(crate) fn read<T>(
        &self,
        log: &str,
        kind: KindCode,
        part: &SnapshotPart,
        keep: impl Fn(Held) -> T,
    ) -> Result<ReadPart<T>, StateError> {
        let refuse = |reason: String| StateError::Snapshot { log: log.to_owned(), kind: part.kind.clone(), reason };
        let document = SnapshotDocument::decode(&part.body).map_err(|error| refuse(error.to_string()))?;
        if document.kind != part.kind {
            return Err(refuse(format!("the part holds kind {}", document.kind)));
        }
        let sql = self.kinds.get(&kind).ok_or_else(|| refuse("not a kind this build knows".into()))?;
        let plans = document.tables.iter().map(|table| plan(sql, table)).collect::<Vec<_>>();
        let mut records = BTreeMap::new();
        for record in document.records {
            if record.r.len() != document.tables.len() {
                return Err(refuse(format!("record {} has {} tables of {}", record.n, record.r.len(), document.tables.len())));
            }
            let mut rows = Rows::with_tables(sql.tables.len());
            let mut extras = RecordExtras::default();
            for ((table, plan), table_rows) in document.tables.iter().zip(&plans).zip(record.r) {
                let width = table.key.len() + table.columns.len();
                if table_rows.iter().any(|row| row.len() != width) {
                    return Err(refuse(format!("record {}: a row of table {:?} is not {width} values", record.n, table.path)));
                }
                let Some(plan) = plan else {
                    if !table_rows.is_empty() {
                        extras.tables.push((table.clone(), table_rows));
                    }
                    continue;
                };
                for row in table_rows {
                    let (key, values) = row.split_at(table.key.len());
                    let key: Vec<Value> =
                        sql.tables[plan.table].columns.iter().zip(&plan.key).map(|(column, at)| held(column, &key[*at])).collect();
                    let mut data = Vec::with_capacity(plan.columns.len());
                    for (column, at) in sql.tables[plan.table].data().iter().zip(&plan.columns) {
                        data.push(match at {
                            Some(at) => held(column, &values[*at]),
                            None => match column.default() {
                                Some(default) => Value::Int(default),
                                None if column.may_lack() => Value::Null,
                                None => {
                                    return Err(refuse(format!(
                                        "record {}: column {} is missing and may not be empty",
                                        record.n, column.name
                                    )))
                                }
                            },
                        });
                    }
                    if !plan.unknown.is_empty() {
                        let entry = extras
                            .columns
                            .entry(plan.table)
                            .or_insert_with(|| (plan.unknown.iter().map(|at| table.columns[*at].clone()).collect(), BTreeMap::new()));
                        entry.1.insert(key.clone(), plan.unknown.iter().map(|at| values[*at].clone()).collect());
                    }
                    rows.tables[plan.table].push(Row { key, values: data });
                }
            }
            if rows.tables[0].len() != 1 {
                return Err(refuse(format!("record {} has {} root rows", record.n, rows.tables[0].len())));
            }
            rows.sort();
            let held = Held {
                record: StateRecord {
                    kind,
                    name: record.n.clone(),
                    position: record.s,
                    created: record.c,
                    why: record.w,
                    rows,
                    unread: false,
                },
                marked: record.u,
                extras,
            };
            records.insert(record.n, keep(held));
        }
        let deleted = document.deleted.into_iter().map(|deleted| (deleted.n, deleted.s)).collect();
        Ok(ReadPart { records, deleted })
    }

    /// Writes `kind`'s records and deleted records as a part.
    pub(crate) fn write<'n>(
        &self,
        kind: KindCode,
        records: impl IntoIterator<Item = Held>,
        deleted: impl IntoIterator<Item = (&'n str, u64)>,
    ) -> Result<SnapshotPart, StateError> {
        let sql = self.kinds.get(&kind).ok_or_else(|| StateError::storage(format!("kind {kind} is not known")))?;
        let mut tables = Codec::headers(sql);
        let declared = tables.len();
        let records: Vec<Held> = records.into_iter().collect();
        let extras: Vec<RecordExtras> = records.iter().map(|held| held.extras.retained(&held.record.rows)).collect();
        // Undeclared columns, per declared table, in the order first met.
        let mut extra_columns: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for extra in &extras {
            for (table, (names, _)) in &extra.columns {
                let known = extra_columns.entry(*table).or_default();
                for name in names {
                    if !known.contains(name) && !tables[*table].columns.contains(name) {
                        known.push(name.clone());
                    }
                }
            }
            for (header, _) in &extra.tables {
                if !tables.contains(header) {
                    tables.push(header.clone());
                }
            }
        }
        for (table, names) in &extra_columns {
            tables[*table].columns.extend(names.iter().cloned());
        }
        let mut document = SnapshotDocument::new(kind.as_str(), tables.clone());
        for (held, extra) in records.into_iter().zip(&extras) {
            let record = held.record;
            let mut r: Vec<Vec<Vec<Value>>> = Vec::with_capacity(tables.len());
            for (table, rows) in record.rows.tables.into_iter().enumerate().take(declared) {
                let names = extra_columns.get(&table).map(Vec::as_slice).unwrap_or_default();
                let found = extra.columns.get(&table);
                let mut sorted = rows;
                sorted.sort_by(|left, right| left.key.cmp(&right.key));
                r.push(
                    sorted
                        .into_iter()
                        .map(|row| {
                            let more = names.iter().map(|name| {
                                let value = found.and_then(|(held_names, values)| {
                                    let at = held_names.iter().position(|held| held == name)?;
                                    values.get(&row.key)?.get(at).cloned()
                                });
                                value.unwrap_or(Value::Null)
                            });
                            let more: Vec<Value> = more.collect();
                            row.key.into_iter().chain(row.values).chain(more).collect()
                        })
                        .collect(),
                );
            }
            for header in &tables[declared..] {
                r.push(extra.tables.iter().find(|(held, _)| held == header).map(|(_, rows)| rows.clone()).unwrap_or_default());
            }
            document.records.push(SnapshotRecord {
                n: record.name,
                s: record.position,
                c: record.created,
                w: record.why,
                r,
                u: held.marked,
            });
        }
        document.records.sort_by(|left, right| left.n.cmp(&right.n));
        document.deleted = deleted.into_iter().map(|(n, s)| SnapshotDeleted { n: n.to_owned(), s }).collect();
        document.deleted.sort();
        let body = document.encode().map_err(StateError::storage)?;
        Ok(SnapshotPart { kind: kind.as_str().to_owned(), body })
    }
}

impl Extras {
    /// The documents its values name.
    pub(crate) fn documents(&self, into: &mut BTreeSet<Hash>) {
        for records in self.kinds.values() {
            for extras in records.values() {
                extras.documents(into);
            }
        }
    }

    /// `record`'s extras of `kind`.
    pub(crate) fn of(&self, kind: KindCode, record: &str) -> RecordExtras {
        self.kinds.get(&kind).and_then(|records| records.get(record)).cloned().unwrap_or_default()
    }

    /// Keeps `extras` as `record`'s, or forgets the record's when empty.
    pub(crate) fn set(&mut self, kind: KindCode, record: &str, extras: RecordExtras) {
        match extras.is_empty() {
            true => {
                if let Some(records) = self.kinds.get_mut(&kind) {
                    records.remove(record);
                    if records.is_empty() {
                        self.kinds.remove(&kind);
                    }
                }
            }
            false => {
                self.kinds.entry(kind).or_default().insert(record.to_owned(), extras);
            }
        }
    }

    /// The parts of kinds this build does not know, as read.
    pub(crate) fn unknown_parts(&self) -> impl Iterator<Item = SnapshotPart> + '_ {
        self.parts.iter().map(|(kind, body)| SnapshotPart { kind: kind.clone(), body: body.0.clone() })
    }
}

/// How one of a part's tables maps onto this build's: `None` for a table this build does not declare.
struct Plan {
    table: usize,
    /// For each of this build's key columns, where the part's row holds it.
    key: Vec<usize>,
    /// For each of this build's data columns, where the part's row holds it, if it does.
    columns: Vec<Option<usize>>,
    /// The part's columns this build does not declare.
    unknown: Vec<usize>,
}

fn plan(sql: &KindSql, header: &SnapshotTable) -> Option<Plan> {
    let mut table = Some(0);
    for field in &header.path {
        table = table
            .and_then(|parent| sql.child(parent, field, &[TableRole::Child, TableRole::Records, TableRole::History, TableRole::State]));
    }
    let table = table?;
    let target = &sql.tables[table];
    let keys = &target.columns[..target.key_len];
    if header.key.len() != keys.len() {
        return None;
    }
    let key =
        keys.iter().map(|column| header.key.iter().position(|name| target.current(name) == column.name)).collect::<Option<Vec<_>>>()?;
    let columns: Vec<Option<usize>> =
        target.data().iter().map(|column| header.columns.iter().position(|name| target.current(name) == column.name)).collect();
    let unknown = (0..header.columns.len()).filter(|at| !columns.contains(&Some(*at))).collect();
    Some(Plan { table, key, columns, unknown })
}
