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
pub use rigging_old_names::Was;
pub use write::{write, Written};

use rigging_old_names::{Kind, OldName};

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
    fn build(cell: Cell<'_>) -> Result<Self, Refused>;
}

#[derive(Debug, Clone, Copy)]
pub struct Shape {
    pub name: &'static str,
    pub body: Body,
    /// What its innermost value means; see [`Meaning`].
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
    /// An instant. Text in RFC 3339 in the formats there are; each may choose.
    Time,
    /// Any JSON document.
    Json,
    /// Anything at all, kept as it was read.
    Any,
    Optional(&'static Shape),
    List(&'static Shape),
    /// A list that holds each item once, in no order that says anything.
    Set(&'static Shape),
    /// A fixed list, each place with a shape of its own.
    Tuple(&'static [&'static Shape]),
    /// Its keys, which every format writes as text, and its values.
    Map(&'static Shape, &'static Shape),
    Record(&'static [Field]),
    Choice(Choice),
}

/// One field of a record.
#[derive(Debug, Clone, Copy)]
pub struct Field {
    /// Its name in every format for people.
    pub name: &'static str,
    /// The names it had before, still read, and written to a side that knows no later one.
    pub was: &'static [Was],
    pub shape: &'static Shape,
    pub missing: Missing,
    pub omit: Omit,
    /// Its own fields stand among this record's.
    pub flatten: bool,
    /// What it means here, where that is more than its type says.
    pub meaning: Option<Meaning>,
}

impl Field {
    /// What its innermost value means.
    pub fn meaning(&self) -> Meaning {
        self.meaning.unwrap_or(self.shape.meaning)
    }

    /// Whether `name` is this field's, or was.
    fn called(&self, name: &str) -> bool {
        !self.flatten && (self.name == name || self.was.iter().any(|was| was.name == name))
    }
}

/// What a value is, beyond how it is written.
///
/// It belongs to the innermost value, and what stands around that passes it on: a newtype, an
/// option, a list and a set have the meaning of what they hold, a map that of its keys. So
/// `#[shape(intern = "nm")]` on a set of names says it of each name. A map's values say their own.
#[derive(Debug, Clone, Copy)]
pub enum Meaning {
    /// What its [`Body`] says: a time, a choice's codes and a record say it themselves.
    Plain,
    /// A reference to a record of this kind; empty for an address of any kind.
    Reference(&'static str),
    /// A name many records share, of this interning domain.
    Name(&'static str),
    /// The key of a document held elsewhere, and what is found there.
    Held { shape: &'static Shape, format: Format },
}

/// How a document held elsewhere is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Json,
    Cbor,
}

impl Meaning {
    /// This meaning, given to a value of `body`. Only text has room for one, so on anything else
    /// it is refused while the constant is made, rather than lost.
    pub const fn on(self, mut body: Body) -> Self {
        loop {
            body = match body {
                Body::Optional(inner) | Body::List(inner) | Body::Set(inner) | Body::Map(inner, _) => inner.body,
                Body::Text => return self,
                _ => panic!("`reference`, `intern` and `held` say what text means"),
            };
        }
    }
}

impl Body {
    /// Whether every format writes it as text, so that it can be a map's key.
    const fn is_name(&self) -> bool {
        match self {
            Body::Text | Body::Time => true,
            Body::Choice(Choice { tagging: Tagging::Outside, variants }) => {
                let mut at = 0;
                while at < variants.len() {
                    if !matches!(variants[at].payload, Payload::Nothing) {
                        return false;
                    }
                    at += 1;
                }
                true
            }
            _ => false,
        }
    }

    /// Whether a field of its own, of one of its variants or of a value flattened into it has this name.
    fn names(&self, name: &str) -> bool {
        match self {
            Body::Record(fields) => {
                fields.iter().any(|field| if field.flatten { field.shape.body.names(name) } else { field.name == name })
            }
            Body::Choice(choice) => choice.variants.iter().any(|variant| match variant.payload {
                Payload::Nothing => false,
                Payload::One(shape) => shape.body.names(name),
                Payload::Record(fields) => Body::Record(fields).names(name),
            }),
            _ => false,
        }
    }

    fn old_names(&self, of: &str, found: &mut Vec<OldName>) {
        match self {
            Body::Optional(inner) | Body::List(inner) | Body::Set(inner) => inner.body.old_names(inner.name, found),
            Body::Map(key, value) => [key, value].iter().for_each(|shape| shape.body.old_names(shape.name, found)),
            Body::Tuple(places) => places.iter().for_each(|shape| shape.body.old_names(shape.name, found)),
            Body::Record(fields) => {
                for field in *fields {
                    found.extend(OldName::each(Kind::Field, of, field.name, field.was));
                    field.shape.body.old_names(field.shape.name, found);
                }
            }
            Body::Choice(choice) => {
                for variant in choice.variants {
                    found.extend(OldName::each(Kind::Variant, of, variant.name, variant.was));
                    match variant.payload {
                        Payload::Nothing => {}
                        Payload::One(shape) => shape.body.old_names(shape.name, found),
                        Payload::Record(fields) => Body::Record(fields).old_names(variant.name, found),
                    }
                }
            }
            Body::Bool | Body::Int { .. } | Body::Float | Body::Text | Body::Uuid | Body::Time | Body::Json | Body::Any => {}
        }
    }
}

impl Shape {
    /// The old names still read anywhere in this shape, each once.
    pub fn old_names(&self) -> Vec<OldName> {
        let mut found = Vec::new();
        self.body.old_names(self.name, &mut found);
        let mut each: Vec<OldName> = Vec::new();
        found.into_iter().for_each(|name| {
            if !each.contains(&name) {
                each.push(name);
            }
        });
        each
    }

    /// Refuses a name that no field has: a slip in the name, not a field that was not written.
    fn expect(&self, name: &str) -> Result<(), Refused> {
        if self.body.names(name) {
            Ok(())
        } else {
            Err(Refused::new(format!("{} has no field `{name}`", self.name)))
        }
    }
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
    /// The names it had before, as a [`Field`]'s.
    pub was: &'static [Was],
    pub payload: Payload,
}

#[derive(Debug, Clone, Copy)]
pub enum Payload {
    Nothing,
    One(&'static Shape),
    Record(&'static [Field]),
}
