use std::borrow::Cow;

use chrono::{DateTime, Utc};
use serde_json::Value;

use super::Refused;

/// A value as its description lays it out: what every reader makes and every type is built from.
/// Its text and bytes are borrowed where they lie as they are, so a field can be handed over
/// without copying it.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell<'a> {
    /// Nothing was written.
    Missing,
    Null,
    Bool(bool),
    /// A negative integer; one that is not negative is [`Cell::Uint`].
    Int(i64),
    Uint(u64),
    Float(f64),
    Text(Cow<'a, str>),
    Bytes(Cow<'a, [u8]>),
    Json(Value),
    List(Vec<Cell<'a>>),
    Map(Vec<(Cell<'a>, Cell<'a>)>),
    /// One cell per field, in the description's order.
    Record(Vec<Cell<'a>>),
    /// A variant's position, and its fields' cells or its one value.
    Choice(usize, Vec<Cell<'a>>),
    /// After a record's or variant's own cells, what a reader that keeps it found and the
    /// description does not name.
    Unknown(Vec<(String, Cell<'a>)>),
}

/// A borrowed [`Cell`]: what every writer writes. The parts of a composite are asked for one at a
/// time, so writing a value copies none of it.
#[derive(Clone)]
pub enum View<'a> {
    Missing,
    Null,
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    Text(Cow<'a, str>),
    Bytes(&'a [u8]),
    Uuid(&'a uuid::Uuid),
    Time(&'a DateTime<Utc>),
    Json(&'a Value),
    List(&'a dyn Items),
    Map(&'a dyn Entries),
    Record(&'a dyn Fields),
    Choice(usize, &'a dyn Fields),
    /// A value no format can write, and why.
    Refused(&'static str),
}

/// A record's fields, or a variant's, by position.
pub trait Fields {
    fn field(&self, index: usize) -> View<'_>;

    /// What was read that the description does not name.
    fn unknown(&self) -> &[(String, Cell<'_>)] {
        &[]
    }
}

pub trait Items {
    fn len(&self) -> usize;
    /// Hands over each item until `each` says to stop.
    fn items(&self, each: &mut dyn FnMut(View<'_>) -> bool);
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

pub trait Entries {
    fn len(&self) -> usize;
    /// Hands over each entry until `each` says to stop.
    fn entries(&self, each: &mut dyn FnMut(View<'_>, View<'_>) -> bool);
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl<'a> Cell<'a> {
    pub fn into_text(self) -> Result<Cow<'a, str>, Refused> {
        match self {
            Cell::Text(text) => Ok(text),
            other => Err(Refused::found("a string", &other)),
        }
    }

    pub fn view(&self) -> View<'_> {
        match self {
            Cell::Missing | Cell::Unknown(_) => View::Missing,
            Cell::Null => View::Null,
            Cell::Bool(value) => View::Bool(*value),
            Cell::Int(value) => View::Int(*value),
            Cell::Uint(value) => View::Uint(*value),
            Cell::Float(value) => View::Float(*value),
            Cell::Text(text) => View::Text(Cow::Borrowed(text)),
            Cell::Bytes(bytes) => View::Bytes(bytes),
            Cell::Json(value) => View::Json(value),
            Cell::List(items) => View::List(items),
            Cell::Map(entries) => View::Map(entries),
            Cell::Record(cells) => View::Record(cells),
            Cell::Choice(variant, cells) => View::Choice(*variant, cells),
        }
    }

    pub(super) fn kind(&self) -> &'static str {
        match self {
            Cell::Missing | Cell::Unknown(_) => "nothing",
            Cell::Null => "null",
            Cell::Bool(_) => "a boolean",
            Cell::Int(_) | Cell::Uint(_) => "an integer",
            Cell::Float(_) => "a number",
            Cell::Text(_) => "text",
            Cell::Bytes(_) => "bytes",
            Cell::Json(_) => "a document",
            Cell::List(_) => "a list",
            Cell::Map(_) => "a map",
            Cell::Record(_) => "a record",
            Cell::Choice(..) => "a variant",
        }
    }
}

impl Fields for Vec<Cell<'_>> {
    fn field(&self, index: usize) -> View<'_> {
        self.get(index).map_or(View::Missing, Cell::view)
    }

    fn unknown(&self) -> &[(String, Cell<'_>)] {
        match self.last() {
            Some(Cell::Unknown(entries)) => entries,
            _ => &[],
        }
    }
}

impl Items for Vec<Cell<'_>> {
    fn len(&self) -> usize {
        Vec::len(self)
    }
    fn items(&self, each: &mut dyn FnMut(View<'_>) -> bool) {
        let _ = self.iter().all(|cell| each(cell.view()));
    }
}

impl Entries for Vec<(Cell<'_>, Cell<'_>)> {
    fn len(&self) -> usize {
        Vec::len(self)
    }
    fn entries(&self, each: &mut dyn FnMut(View<'_>, View<'_>) -> bool) {
        let _ = self.iter().all(|(key, value)| each(key.view(), value.view()));
    }
}
