//! One stored value read in place: borrowed from the record or the row that holds it.

use crate::{
    code::Code,
    codec::EncodeError,
    time::Timestamp,
    value::{Hash, Identity, KindCode, Value},
    Address,
};

/// A record's name, borrowed: [`Identity`] without its strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RecordName<'a> {
    pub kind: KindCode,
    pub name: &'a str,
    pub home: &'a str,
}

impl RecordName<'_> {
    pub fn identity(self) -> Identity {
        Identity { kind: self.kind, name: self.name.to_owned(), home: self.home.to_owned() }
    }
}

impl<'a> From<&'a Identity> for RecordName<'a> {
    fn from(identity: &'a Identity) -> RecordName<'a> {
        RecordName { kind: identity.kind, name: &identity.name, home: &identity.home }
    }
}

/// One cell of a row: a [`Value`] without its strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cell<'a> {
    Null,
    Int(i64),
    Text(&'a str),
    Blob(&'a [u8]),
    Str(&'a str),
    Ref(RecordName<'a>),
    Object(Hash),
    /// A code column's code, as [`Code::tag`]: its [`Value`] is the code's text.
    Code(u64),
}

impl<'a> From<&'a Value> for Cell<'a> {
    fn from(value: &'a Value) -> Cell<'a> {
        match value {
            Value::Null => Cell::Null,
            Value::Int(value) => Cell::Int(*value),
            Value::Text(text) => Cell::Text(text),
            Value::Blob(bytes) => Cell::Blob(bytes),
            Value::Str(text) => Cell::Str(text),
            Value::Ref(identity) => Cell::Ref(identity.into()),
            Value::Object(hash) => Cell::Object(*hash),
        }
    }
}

impl From<Cell<'_>> for Value {
    fn from(cell: Cell<'_>) -> Value {
        match cell {
            Cell::Null => Value::Null,
            Cell::Int(value) => Value::Int(value),
            Cell::Text(text) => Value::Text(text.to_owned()),
            Cell::Blob(bytes) => Value::Blob(bytes.to_owned()),
            Cell::Str(text) => Value::Str(text.to_owned()),
            Cell::Ref(named) => Value::Ref(named.identity()),
            Cell::Object(hash) => Value::Object(hash),
            Cell::Code(tag) => Value::Text(held_code(tag).as_str().to_owned()),
        }
    }
}

impl PartialEq<Value> for Cell<'_> {
    fn eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Cell::Code(tag), Value::Text(text)) => Code::parse(text).is_ok_and(|code| code.tag() == *tag),
            _ => *self == Cell::from(other),
        }
    }
}

/// The code a [`Cell::Code`] holds.
pub fn held_code(tag: u64) -> Code {
    Code::from_tag(tag).expect("a code cell holds a code's tag")
}

/// A single-column value as the cell it is stored as, borrowed from it: what an index lookup
/// compares with the index's keys.
pub trait AsCell {
    fn as_cell(&self) -> Result<Cell<'_>, EncodeError>;
}

macro_rules! int_cell {
    ($($ty:ty),*) => {$(
        impl AsCell for $ty {
            fn as_cell(&self) -> Result<Cell<'_>, EncodeError> {
                Ok(Cell::Int(i64::from(*self)))
            }
        }
    )*};
}

int_cell!(i8, i16, i32, i64, u8, u16, u32, bool);

impl AsCell for u64 {
    fn as_cell(&self) -> Result<Cell<'_>, EncodeError> {
        i64::try_from(*self).map(Cell::Int).map_err(|_| EncodeError::OutOfRange { column: String::new(), value: *self })
    }
}

impl AsCell for Timestamp {
    fn as_cell(&self) -> Result<Cell<'_>, EncodeError> {
        Ok(Cell::Int(self.micros()))
    }
}

impl AsCell for String {
    fn as_cell(&self) -> Result<Cell<'_>, EncodeError> {
        Ok(Cell::Text(self))
    }
}

impl AsCell for crate::Text {
    fn as_cell(&self) -> Result<Cell<'_>, EncodeError> {
        Ok(Cell::Text(self))
    }
}

impl AsCell for Vec<u8> {
    fn as_cell(&self) -> Result<Cell<'_>, EncodeError> {
        Ok(Cell::Blob(self))
    }
}

impl AsCell for Address {
    fn as_cell(&self) -> Result<Cell<'_>, EncodeError> {
        Ok(Cell::Str(self.as_str()))
    }
}

impl AsCell for Identity {
    fn as_cell(&self) -> Result<Cell<'_>, EncodeError> {
        Ok(Cell::Ref(self.into()))
    }
}
