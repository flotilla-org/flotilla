//! One table row, read in place: each column's value borrowed from what holds it, and what a read
//! does with a row before anything is written — filter it, count it, order it.
use super::{compare_numbers, filter, Weigh};
use flotilla_protocol::table::Row;
use flotilla_schema::{ColumnDef, ColumnType, Described, Filterable, Table, Timestamp};
use rigging_alloc::held::HeapBytes;
use rigging_condition::{Checked, Condition, Lookup, Path, Timestamp as Instant, Type, Value as Operand};
use serde_json::{Number, Value};
use std::{
    borrow::Cow,
    cmp::Ordering,
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError, Weak},
};

/// A cell as the rows wire carries it, before it is written.
#[derive(Debug, Clone)]
pub(super) enum Field<'a> {
    Null,
    Bool(bool),
    Int(i64),
    /// Microseconds, written as RFC 3339 text.
    Time(i64),
    Text(Cow<'a, str>),
    /// Written as base64 text.
    Blob(Cow<'a, [u8]>),
    /// A CBOR document, written as the value it holds.
    Document(Cow<'a, [u8]>),
    /// A computed row's cell.
    Json(Cow<'a, Value>),
}

impl Field<'_> {
    /// Its text as a computed field joins it, or an address is read from it; none for null.
    pub(super) fn text(&self) -> Option<Cow<'_, str>> {
        match self {
            Field::Null => None,
            Field::Bool(value) => Some(Cow::Owned(i64::from(*value).to_string())),
            Field::Int(value) | Field::Time(value) => Some(Cow::Owned(value.to_string())),
            Field::Text(text) => Some(Cow::Borrowed(text)),
            Field::Blob(bytes) | Field::Document(bytes) => Some(String::from_utf8_lossy(bytes)),
            Field::Json(value) => match &**value {
                Value::Null => None,
                Value::String(text) => Some(Cow::Borrowed(text)),
                value => Some(Cow::Owned(value.to_string())),
            },
        }
    }

    /// As a value of condition type `ty`; none for null, which is absent.
    fn operand(&self, ty: &Type) -> Option<Operand> {
        match (ty, self) {
            (Type::Bool, Field::Bool(value)) => Some(Operand::Bool(*value)),
            (Type::Int, Field::Int(value)) => Some(Operand::Int(*value)),
            (Type::Number, Field::Int(value)) => Some(Operand::Number(*value as f64)),
            (Type::String | Type::Enum(_) | Type::Address, Field::Text(text)) => Some(Operand::String(text.to_string())),
            (Type::Timestamp, Field::Time(micros)) => Some(Operand::Timestamp(Instant::from_unix_micros(*micros)?)),
            (_, Field::Json(value)) => filter::cell(ty, value),
            _ => None,
        }
    }

    /// As a sort compares it. `ty` is its column's type.
    fn sorted(&self, ty: &ColumnType) -> SortValue {
        match self {
            Field::Null => SortValue::Null,
            Field::Bool(value) => SortValue::Bool(*value),
            Field::Int(value) => SortValue::Number((*value).into()),
            Field::Time(micros) => Timestamp(*micros).to_datetime().map_or(SortValue::Null, SortValue::Time),
            Field::Text(text) => SortValue::Text(text.as_ref().into()),
            Field::Json(value) => SortValue::of(value, ty),
            Field::Blob(_) | Field::Document(_) => SortValue::Null,
        }
    }

    /// The value itself, for what a client is told apart from its rows.
    pub(super) fn value(&self) -> Result<Value, String> {
        Ok(match self {
            Field::Json(value) => Value::clone(value),
            Field::Null => Value::Null,
            Field::Bool(value) => (*value).into(),
            Field::Int(value) => (*value).into(),
            Field::Text(text) => Value::String(text.to_string()),
            field => serde_json::from_str(&super::encode::plain_text(field)?).map_err(|error| error.to_string())?,
        })
    }
}

/// A sort value on its own: all that a read without an index to its order keeps of a row, beside
/// where the row is.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum SortValue {
    Null,
    Bool(bool),
    Number(Number),
    Text(Box<str>),
    Time(chrono::DateTime<chrono::Utc>),
}

impl SortValue {
    pub(super) fn of(value: &Value, ty: &ColumnType) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(value) => Self::Bool(*value),
            Value::Number(value) => Self::Number(value.clone()),
            Value::String(text) => {
                let time = (*ty == ColumnType::Timestamp).then(|| chrono::DateTime::parse_from_rfc3339(text).ok()).flatten();
                time.map_or_else(|| Self::Text(text.as_str().into()), |time| Self::Time(time.to_utc()))
            }
            Value::Array(_) | Value::Object(_) => Self::Text(value.to_string().into()),
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Self::Null => 0,
            Self::Bool(_) => 1,
            Self::Number(_) => 2,
            Self::Time(_) => 3,
            Self::Text(_) => 4,
        }
    }

    pub(super) fn compare(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Bool(a), Self::Bool(b)) => a.cmp(b),
            (Self::Number(a), Self::Number(b)) => compare_numbers(a, b),
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
            (Self::Time(a), Self::Time(b)) => a.cmp(b),
            _ => self.rank().cmp(&other.rank()),
        }
    }
}

/// A row read a column at a time, each column named by its place in the table: its key's, then the
/// others'.
pub(super) trait Cells {
    /// The cell as its source holds it.
    fn held(&self, at: usize) -> Result<Field<'_>, String>;

    /// The cell as callers are served it. Conditions, sorts, cursors and summaries read this one, so
    /// none of them tells what it leaves out.
    fn field(&self, at: usize) -> Result<Field<'_>, String> {
        self.held(at).map(Field::served)
    }
}

/// Where a row is among those a read visits: its record's id there, and its place among the record's
/// rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    pub record: i64,
    pub row: u32,
}

/// A table as its reads use it, shared by every read of it open at once.
pub(crate) struct Shape {
    pub(crate) table: Table,
    pub(crate) fields: Filterable,
    places: HashMap<String, usize>,
    /// Columns under the names they had before, each with the place of the column it is now. Their
    /// own places follow the table's.
    former: Vec<(ColumnDef, usize)>,
    /// How the engine's store holds each column, for a table of its records.
    pub(super) plan: Option<super::decided::Plan>,
}

/// What a name a read gives is, in a table.
pub(super) enum Called {
    /// The column at this place.
    Now(usize),
    /// The column at this place, which is there under the name it had before.
    Before(usize),
    /// A column the table had.
    Removed,
    Unknown,
}

static SHAPES: Mutex<Vec<Weak<Shape>>> = Mutex::new(Vec::new());

impl Shape {
    /// `table`, its rows read from the store as `plan` says; the one an open read already holds,
    /// where there is one.
    pub(super) fn of(table: Table, plan: Option<super::decided::Plan>) -> Arc<Self> {
        let mut shapes = SHAPES.lock().unwrap_or_else(PoisonError::into_inner);
        shapes.retain(|shape| shape.strong_count() > 0);
        let same = |shape: &Arc<Shape>| shape.table == table && shape.plan == plan;
        if let Some(shape) = shapes.iter().filter_map(Weak::upgrade).find(same) {
            return shape;
        }
        let mut places = HashMap::new();
        for (at, column) in table.key.iter().chain(&table.columns).enumerate() {
            places.entry(column.name.clone()).or_insert(at);
        }
        let mut former = Vec::new();
        for mark in &table.described {
            let Described::Renamed { column, was } = mark else { continue };
            let Some(at) = places.get(*column).copied() else { continue };
            let mut old = table.key.iter().chain(&table.columns).nth(at).expect("a column's place").clone();
            old.name = was.name.to_owned();
            former.push((old, at));
        }
        let shape = Arc::new(Self { former, fields: filter::fields(&table), places, table, plan });
        shapes.push(Arc::downgrade(&shape));
        shape
    }

    /// Whether it is a kind's log, read from the logs and not from the records held.
    pub(super) fn is_log(&self) -> bool {
        super::is_log(&self.table.name)
    }

    pub(super) fn place(&self, column: &str) -> Option<usize> {
        self.places.get(column).copied()
    }

    /// The column a read may call `name`: one of the table's, or one under the name it had before.
    pub(super) fn called(&self, name: &str) -> Called {
        if let Some(at) = self.place(name) {
            return Called::Now(at);
        }
        if let Some(at) = self.former.iter().position(|(column, _)| column.name == name) {
            return Called::Before(self.len() + at);
        }
        let removed = self.table.described.iter().any(|mark| matches!(mark, Described::Removed(was) if was.name == name));
        if removed {
            Called::Removed
        } else {
            Called::Unknown
        }
    }

    /// The table's own column that the one at `at` is.
    pub(super) fn itself(&self, at: usize) -> usize {
        at.checked_sub(self.len()).map_or(at, |former| self.former[former].1)
    }

    pub(super) fn column(&self, at: usize) -> &ColumnDef {
        let keys = self.table.key.len();
        if at < keys {
            &self.table.key[at]
        } else if at < self.len() {
            &self.table.columns[at - keys]
        } else {
            &self.former[at - self.len()].0
        }
    }

    pub(super) fn name(&self, at: usize) -> &str {
        &self.column(at).name
    }

    pub(super) fn len(&self) -> usize {
        self.table.key.len() + self.table.columns.len()
    }

    /// The columns of its key.
    pub(super) fn keys(&self) -> std::ops::Range<usize> {
        0..self.table.key.len()
    }
}

impl std::fmt::Debug for Shape {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Shape").field(&self.table.name).finish()
    }
}

/// A row computed as named values, read as a table's.
pub(super) struct Named<'a> {
    pub row: &'a Row,
    pub shape: &'a Shape,
}

impl Cells for Named<'_> {
    fn held(&self, at: usize) -> Result<Field<'_>, String> {
        Ok(self.row.get(self.shape.name(at)).map_or(Field::Null, |value| Field::Json(Cow::Borrowed(value))))
    }
}

/// A row as a condition reads it.
struct Conditioned<'a> {
    row: &'a dyn Cells,
    shape: &'a Shape,
}

impl rigging_condition::Row for Conditioned<'_> {
    fn get(&self, path: &Path) -> Lookup<'_> {
        let fields = &self.shape.fields;
        let (Some(at), Some(field)) = (fields.column(path).and_then(|column| self.shape.place(column)), fields.schema().field(path)) else {
            return Lookup::Absent;
        };
        // A cell that does not read has no value here; writing the row refuses it aloud.
        match self.row.field(at).ok().and_then(|cell| cell.operand(&field.ty)) {
            Some(value) => Lookup::Present(Cow::Owned(value)),
            None => Lookup::Absent,
        }
    }
}

/// Whether `condition` keeps `row`: only a true condition does (§4.5).
pub(super) fn keeps(condition: &Checked<Condition>, shape: &Shape, row: &dyn Cells) -> bool {
    condition.evaluate(&Conditioned { row, shape }).is_true()
}

/// `row`'s value of column `at` as a sort compares it.
pub(super) fn sort_value(shape: &Shape, row: &dyn Cells, at: usize) -> Result<SortValue, String> {
    Ok(row.field(at)?.sorted(&shape.column(at).ty))
}

/// What one row adds to a read's summary: taken out again when the row goes.
#[derive(Debug, Clone, PartialEq, Eq, Default, HeapBytes)]
pub(super) struct Contribution {
    /// Whether it matches the scope and every `where`.
    pub all: bool,
    /// Each requested field it counts for, by its place among them, with its value's JSON text.
    pub values: Vec<(u16, Box<str>)>,
}

impl super::Tally {
    /// Counts what a row in the scope adds, in or out.
    pub(super) fn count(&mut self, row: &Contribution, way: Weigh) {
        way.step(&mut self.total);
        if row.all {
            way.step(&mut self.count);
        }
        for (field, text) in &row.values {
            self.count_value(usize::from(*field), text, way);
        }
    }

    pub(super) fn count_value(&mut self, field: usize, text: &str, way: Weigh) {
        let counts = &mut self.values[field].1;
        if let Some(held) = counts.get_mut(text) {
            way.step(held);
            if *held == 0 {
                counts.remove(text);
            }
        } else if way == Weigh::In {
            counts.insert(text.into(), 1);
        }
    }
}
