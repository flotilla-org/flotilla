//! A kind's declared indexes over rows held in memory: the keys a record takes in each, and where a
//! query's arguments fall.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_schema::{code_value, ColumnType, Condition, Hash, Identity, KindCode, KindRegistry, Row, Rows, TableSet, Value};

use crate::engine_state::{kind_code, Cell, Flat, FlatRow};

/// Where a column of an index lies in its table's rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    Key(usize),
    Value(usize),
}

impl Column {
    fn of(self, row: &Row) -> &Value {
        match self {
            Column::Key(at) => &row.key[at],
            Column::Value(at) => &row.values[at],
        }
    }

    /// The cell of a packed row; a column the row lacks reads as null.
    fn at(self, row: FlatRow<'_>) -> Cell<'_> {
        match self {
            Column::Key(at) => row.key(at),
            Column::Value(at) => row.value(at),
        }
        .unwrap_or(Cell::Null)
    }
}

/// One declared index: its table and columns, `eq` then `order`, and its partial predicate.
#[derive(Debug)]
pub struct Plan {
    pub name: String,
    table: usize,
    columns: Vec<Column>,
    /// How many of `columns` are its `eq` columns.
    pub eq: usize,
    /// Each column holds one of its values, or is present when none are named.
    predicate: Vec<(Column, Option<Vec<Value>>)>,
    /// It orders by one integer column.
    integer: bool,
}

impl Plan {
    /// Whether the index has the row whose cells `cell` reads.
    fn holds<'r>(&self, cell: impl Fn(Column) -> Cell<'r>) -> bool {
        self.predicate.iter().all(|(column, codes)| match (cell(*column), codes) {
            (Cell::Null, _) => false,
            (_, None) => true,
            (value, Some(codes)) => codes.iter().any(|code| value == *code),
        })
    }

    /// Whether it orders by one integer column, so its keys page by their value.
    pub fn integer_order(&self) -> bool {
        self.integer
    }

    /// The columns after its `eq` columns.
    pub fn order(&self) -> usize {
        self.columns.len() - self.eq
    }
}

/// One record's keys in its kind's indexes: which index, and the key.
pub type Keys = Arc<[(usize, Vec<Value>)]>;

/// A record's key in one of its kind's indexes, as bytes the record and the index share: which
/// index, then each value's tag and bytes, written so that keys order as their values do
/// ([`Value`]'s order) and a key begins with another's bytes exactly when its values begin with the
/// other's.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct IndexKey(Arc<[u8]>);

impl IndexKey {
    pub(crate) fn of<'v>(index: usize, values: impl IntoIterator<Item = Cell<'v>>) -> IndexKey {
        let mut key = Vec::with_capacity(64);
        key.extend_from_slice(&u16::try_from(index).expect("a kind has under 65,536 indexes").to_be_bytes());
        for value in values {
            key.push(value.tag());
            match value {
                Cell::Null => {}
                // The sign bit turned over, so negative integers come first.
                Cell::Int(value) => key.extend_from_slice(&(value ^ i64::MIN).to_be_bytes()),
                Cell::Text(text) | Cell::Str(text) => ended(&mut key, text.as_bytes()),
                Cell::Blob(bytes) => ended(&mut key, bytes),
                Cell::Ref(named) => {
                    for part in [named.kind.as_str(), named.name, named.home] {
                        ended(&mut key, part.as_bytes());
                    }
                }
                Cell::Object(hash) => key.extend_from_slice(&hash.0),
            }
        }
        IndexKey(Arc::from(key))
    }

    pub(crate) fn starts_with(&self, other: &IndexKey) -> bool {
        self.0.starts_with(&other.0)
    }

    /// Its values.
    pub(crate) fn values(&self) -> Vec<Value> {
        let mut rest = &self.0[2..];
        let mut values = Vec::new();
        while let Some((tag, after)) = rest.split_first() {
            rest = after;
            values.push(match tag {
                0 => Value::Null,
                1 => Value::Int(i64::from_be_bytes(taken(&mut rest)) ^ i64::MIN),
                2 => Value::Text(text(&mut rest)),
                3 => Value::Blob(unended(&mut rest)),
                4 => Value::Str(text(&mut rest)),
                5 => {
                    let kind = kind_code(&unended(&mut rest));
                    Value::Ref(Identity { kind, name: text(&mut rest), home: text(&mut rest) })
                }
                6 => Value::Object(Hash(taken(&mut rest))),
                tag => unreachable!("no key is written with tag {tag}"),
            });
        }
        values
    }
}

/// Writes `bytes` with an end that sorts before any byte more: a zero in them is followed by 255,
/// and the end is two zeros.
fn ended(key: &mut Vec<u8>, bytes: &[u8]) {
    for byte in bytes {
        key.push(*byte);
        if *byte == 0 {
            key.push(u8::MAX);
        }
    }
    key.extend_from_slice(&[0, 0]);
}

/// Takes what [`ended`] wrote off the front of `rest`.
fn unended(rest: &mut &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    loop {
        let (byte, after) = rest.split_first().expect("a key's bytes have an end");
        *rest = after;
        if *byte == 0 {
            let (next, after) = rest.split_first().expect("a key's zero is followed by a byte");
            *rest = after;
            if *next == 0 {
                return bytes;
            }
        }
        bytes.push(*byte);
    }
}

fn text(rest: &mut &[u8]) -> String {
    String::from_utf8(unended(rest)).expect("written from text")
}

fn taken<const N: usize>(rest: &mut &[u8]) -> [u8; N] {
    let (taken, after) = rest.split_first_chunk().expect("a key holds its values whole");
    *rest = after;
    *taken
}

/// Every registered kind's declared indexes.
#[derive(Debug, Default)]
pub struct Plans(BTreeMap<KindCode, Vec<Plan>>);

impl Plans {
    pub fn of(kinds: &KindRegistry) -> Self {
        Self(kinds.iter().map(|set| (set.code, plans(set))).collect())
    }

    /// The keys `rows`, a record of `kind`, takes in its kind's indexes.
    pub fn keys(&self, kind: KindCode, rows: &Rows) -> Keys {
        let Some(plans) = self.0.get(&kind) else { return Arc::from(Vec::new()) };
        let mut keys = Vec::new();
        for (at, plan) in plans.iter().enumerate() {
            for row in rows.tables.get(plan.table).into_iter().flatten() {
                let key = (at, plan.columns.iter().map(|column| column.of(row).clone()).collect::<Vec<_>>());
                if plan.holds(|column| column.of(row).into()) && !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        Arc::from(keys)
    }

    /// [`Plans::keys`] of a packed record.
    pub(crate) fn packed(&self, kind: KindCode, record: &Flat) -> Box<[IndexKey]> {
        let mut keys = Vec::new();
        for (at, plan) in self.0.get(&kind).into_iter().flatten().enumerate() {
            for row in record.rows(plan.table).filter(|row| plan.holds(|column| column.at(*row))) {
                let key = IndexKey::of(at, plan.columns.iter().map(|column| column.at(row)));
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        keys.into_boxed_slice()
    }

    /// The index named `name` of `kind`: a root index before a nested one of the same name.
    pub fn find(&self, kind: KindCode, name: &str) -> Option<(usize, &Plan)> {
        let plans = self.0.get(&kind)?;
        let named = || plans.iter().enumerate().filter(|(_, plan)| plan.name == name);
        named().find(|(_, plan)| plan.table == 0).or_else(|| named().next())
    }
}

/// `set`'s declared indexes, each column placed in its table's rows.
fn plans(set: &TableSet) -> Vec<Plan> {
    let mut plans = Vec::new();
    for index in &set.indexes {
        let Some(table) = set.tables.iter().position(|table| table.name == index.table) else { continue };
        let place = |name: &str| -> Option<Column> {
            let described = &set.tables[table];
            let key = described.key.iter().position(|column| column.name == name).map(Column::Key);
            key.or_else(|| described.columns.iter().position(|column| column.name == name).map(Column::Value))
        };
        let Some(columns) = index.columns().map(place).collect::<Option<Vec<_>>>() else { continue };
        let predicate = index
            .predicate
            .iter()
            .map(|condition| {
                let column = place(condition.column())?;
                Some(match condition {
                    Condition::In { codes, .. } => (column, Some(codes.iter().map(|code| code_value(*code)).collect())),
                    Condition::NotNull { .. } => (column, None),
                })
            })
            .collect::<Option<Vec<_>>>();
        let Some(predicate) = predicate else { continue };
        let described = &set.tables[table];
        let integer = matches!(index.order.as_slice(), [order] if described.key.iter().chain(&described.columns)
            .any(|column| column.name == *order && !column.nullable && column.ty == ColumnType::Integer));
        plans.push(Plan { name: index.name.clone(), table, columns, eq: index.eq.len(), predicate, integer });
    }
    plans
}
