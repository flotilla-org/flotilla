//! A kind's declared indexes over rows held in memory: the keys a record takes in each, and where a
//! query's arguments fall.

use std::{cmp::Ordering, collections::BTreeMap, sync::Arc};

use flotilla_schema::{held_code, Cell, Code, ColumnType, Condition, Hash, Identity, KindCode, KindRegistry, Row, Rows, TableSet, Value};

use crate::engine_state::{kind_code, CodeColumns, Flat, FlatRow, PackedCell};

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
    predicate: Vec<(Column, Option<Vec<Code>>)>,
    /// It orders by one integer column.
    integer: bool,
}

impl Plan {
    /// Whether the index has the row whose cells `cell` reads.
    fn holds<'r>(&self, cell: impl Fn(Column) -> Cell<'r>) -> bool {
        self.predicate.iter().all(|(column, codes)| match (cell(*column), codes) {
            (Cell::Null, _) => false,
            (_, None) => true,
            (Cell::Code(tag), Some(codes)) => codes.iter().any(|code| code.tag() == tag),
            // Rows not yet packed hold a code as its text.
            (Cell::Text(text), Some(codes)) => codes.iter().any(|code| *code == text),
            (_, Some(_)) => false,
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
        written(index, values, &mut |bytes| key.extend_from_slice(bytes));
        IndexKey(Arc::from(key))
    }

    /// How the key compares with every key of index `index` that begins with `values`: equal when it
    /// is one of them. Nothing is built to compare with.
    pub(crate) fn against<'v>(&self, index: usize, values: &[Cell<'v>]) -> Ordering {
        let (mut rest, mut order) = (&self.0[..], Ordering::Equal);
        written(index, values.iter().copied(), &mut |bytes| {
            if order.is_eq() {
                let (own, after) = rest.split_at(bytes.len().min(rest.len()));
                order = own.cmp(bytes);
                rest = after;
            }
        });
        order
    }

    /// What it holds, for the first of those that share it.
    pub(crate) fn bytes(&self) -> usize {
        // The two counts of references, and the bytes, to a whole number of words.
        (2 * size_of::<usize>() + self.0.len()).next_multiple_of(align_of::<usize>())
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

/// Hands `write` the bytes of a key of index `index` holding `values`, in order.
fn written<'v>(index: usize, values: impl IntoIterator<Item = Cell<'v>>, write: &mut impl FnMut(&[u8])) {
    write(&u16::try_from(index).expect("a kind has under 65,536 indexes").to_be_bytes());
    for value in values {
        // A code is keyed as the text it stands for, so a key's values are the store's.
        let tag = if let Cell::Code(_) = value { Cell::Text("").tag() } else { value.tag() };
        write(&[tag]);
        match value {
            Cell::Null => {}
            // The sign bit turned over, so negative integers come first.
            Cell::Int(value) => write(&(value ^ i64::MIN).to_be_bytes()),
            Cell::Text(text) | Cell::Str(text) => ended(text.as_bytes(), write),
            Cell::Code(tag) => ended(held_code(tag).as_str().as_bytes(), write),
            Cell::Blob(bytes) => ended(bytes, write),
            Cell::Ref(named) => {
                for part in [named.kind.as_str(), named.name, named.home] {
                    ended(part.as_bytes(), write);
                }
            }
            Cell::Object(hash) => write(&hash.0),
        }
    }
}

/// Writes `bytes` with an end that sorts before any byte more: a zero in them is followed by 255,
/// and the end is two zeros.
fn ended(bytes: &[u8], write: &mut impl FnMut(&[u8])) {
    for (at, part) in bytes.split(|byte| *byte == 0).enumerate() {
        if at > 0 {
            write(&[0, u8::MAX]);
        }
        write(part);
    }
    write(&[0, 0]);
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
pub struct Plans {
    indexes: BTreeMap<KindCode, Vec<Plan>>,
    codes: BTreeMap<KindCode, KindCodes>,
}

/// Where a kind's records hold codes, and which of them its state may be.
#[derive(Debug)]
struct KindCodes {
    columns: CodeColumns,
    /// The root row's state: its label's column, and the codes this build declares.
    state: Option<(usize, Vec<u64>)>,
}

impl Plans {
    pub fn of(kinds: &KindRegistry) -> Self {
        Self {
            indexes: kinds.iter().map(|set| (set.code, plans(set))).collect(),
            codes: kinds.iter().map(|set| (set.code, KindCodes { columns: CodeColumns::of(set), state: state(set) })).collect(),
        }
    }

    /// Which columns of `kind`'s tables hold codes.
    pub(crate) fn code_columns(&self, kind: KindCode) -> Option<&CodeColumns> {
        self.codes.get(&kind).map(|codes| &codes.columns)
    }

    /// Whether the state of `record`, of `kind`, is no code this build declares.
    pub(crate) fn undeclared(&self, kind: KindCode, record: &Flat) -> bool {
        let state = self.codes.get(&kind).and_then(|codes| codes.state.as_ref());
        state.is_some_and(|(at, declared)| match record.rows(0).next().and_then(|row| row.value(*at)) {
            Some(Cell::Code(tag)) => !declared.contains(&tag),
            Some(Cell::Null) | None => false,
            Some(_) => true,
        })
    }

    /// The keys `rows`, a record of `kind`, takes in its kind's indexes.
    pub fn keys(&self, kind: KindCode, rows: &Rows) -> Keys {
        let Some(plans) = self.indexes.get(&kind) else { return Arc::from(Vec::new()) };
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
        for (at, plan) in self.indexes.get(&kind).into_iter().flatten().enumerate() {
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
        let plans = self.indexes.get(&kind)?;
        let named = || plans.iter().enumerate().filter(|(_, plan)| plan.name == name);
        named().find(|(_, plan)| plan.table == 0).or_else(|| named().next())
    }
}

/// The state of `set`'s root row: its label's column, and the codes it may be.
fn state(set: &TableSet) -> Option<(usize, Vec<u64>)> {
    set.edge_state().map(|(field, codes)| (field.columns.start, codes.into_iter().map(Code::tag).collect()))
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
                    Condition::In { codes, .. } => (column, Some(codes.clone())),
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
