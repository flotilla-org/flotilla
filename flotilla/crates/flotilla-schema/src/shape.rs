//! A type described as data (#4539), with one reader and one writer that walk the description.
//!
//! [`Shaped`] gives a type a [`Shape`]: a constant table of its fields or variants, with their
//! names, what a missing one means and when one is left out. `#[derive(Shaped)]` writes that table
//! from the type and its serde attributes, and two small functions beside it: one that hands a
//! field over by position ([`Fields`]), and one that builds the value from [`Cell`]s in the same
//! order. Neither knows a format.
//!
//! [`read`] and [`write`] know the formats. They are generic over serde's `Deserializer` and
//! `Serializer` alone, never over the type, so a format compiles them once however many types
//! there are. Nothing here is `unsafe`.
//!
//! Between the two stands the [`Cell`]: a value as its description lays it out, one cell per
//! field, in order. A [`Document`] is a cell kept with its description, so one field can be read
//! or replaced without the Rust type, and what this build does not know is carried through.
//!
//! This is the nested shape a type has on the wire. [`crate::Describe`] is the other view of the
//! same types, flattened into tables.

mod build;
mod cell;
mod document;
mod leaf;
mod read;
mod write;

pub use build::{Cells, Refused};
pub use cell::{Cell, Entries, Fields, Items, View};
pub use document::Document;
pub use read::{read, read_cell, read_field};
pub use write::{write, Written};

/// A type that has a [`Shape`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no shape",
    note = "derive Shaped, or implement it by hand for a type written as text"
)]
pub trait Shaped: Sized {
    const SHAPE: &'static Shape;

    /// This value as its shape lays it out, borrowed.
    fn view(&self) -> View<'_>;

    /// The value a cell holds; the cell was read against [`Shaped::SHAPE`].
    fn build(cell: Cell) -> Result<Self, Refused>;
}

#[derive(Debug, Clone, Copy)]
pub struct Shape {
    pub name: &'static str,
    pub body: Body,
    pub meaning: Meaning,
}

/// How a value is laid out.
#[derive(Debug, Clone, Copy)]
pub enum Body {
    Bool,
    /// An integer of `bits` bits.
    Int {
        signed: bool,
        bits: u8,
    },
    Float,
    Text,
    /// Text, or sixteen bytes in a format that is not for people.
    Uuid,
    /// Any JSON document.
    Json,
    /// Anything at all, kept as it was read.
    Any,
    Optional(&'static Shape),
    List(&'static Shape),
    /// A fixed list, each place with a shape of its own.
    Tuple(&'static [&'static Shape]),
    /// Keyed by text.
    Map(&'static Shape),
    Record(&'static [Field]),
    Choice(Choice),
}

/// One field of a record.
#[derive(Debug, Clone, Copy)]
pub struct Field {
    /// Its name in every format for people.
    pub name: &'static str,
    /// Its stable number (`#[shape(number = 4)]`), for a format that writes no names. No format
    /// does yet, so a field needs none.
    pub number: Option<u32>,
    pub shape: &'static Shape,
    pub missing: Missing,
    pub omit: Omit,
    /// Its own fields stand among this record's.
    pub flatten: bool,
    /// What it means here, where that is more than its type says.
    pub meaning: Option<Meaning>,
}

impl Field {
    pub fn meaning(&self) -> Meaning {
        self.meaning.unwrap_or(self.shape.meaning)
    }
}

/// What a value is, beyond how it is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Meaning {
    /// What its [`Body`] says: a choice's codes, a list, a map and a record say it themselves.
    Plain,
    Time,
    /// A reference to a record of this kind; empty for an address of any kind.
    Reference(&'static str),
    /// A name many records share, of this interning domain.
    Name(&'static str),
    /// The key of a document held elsewhere.
    Held,
}

/// What it means that a field was not written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// The value is refused.
    Refused,
    /// The value stays absent.
    Absent,
    /// The type says what stands in for it.
    Default,
}

/// When a field is not written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Omit {
    Never,
    Absent,
    Empty,
    False,
}

/// A value that is one of several variants.
#[derive(Debug, Clone, Copy)]
pub struct Choice {
    pub tagging: Tagging,
    pub variants: &'static [Variant],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tagging {
    /// The name alone, or a map from the name to the payload.
    Outside,
    /// The name is a field beside the payload's own.
    Beside { tag: &'static str },
    /// The name and the payload are two fields.
    Apart { tag: &'static str, content: &'static str },
}

#[derive(Debug, Clone, Copy)]
pub struct Variant {
    pub name: &'static str,
    /// Its stable number, as [`Field::number`].
    pub number: Option<u32>,
    pub payload: Payload,
}

#[derive(Debug, Clone, Copy)]
pub enum Payload {
    Nothing,
    One(&'static Shape),
    Record(&'static [Field]),
}
