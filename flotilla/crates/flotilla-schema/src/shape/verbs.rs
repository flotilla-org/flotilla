//! The shapes of the verb route's types, which a command holds. Written by hand: `rigging-verbs`
//! depends on no crate of ours, so it cannot derive them. A field added there does not compile here
//! until it is described.

use rigging_verbs::wire::{Invocation, Invoked, Outcome, Status};
use serde_json::{Map, Value};

use super::{Body, Cell, Cells, Choice, Field, Fields, Meaning, Missing, Omit, Payload, Refused, Shape, Shaped, Tagging, Variant, View};

const fn field(name: &'static str, shape: &'static Shape, missing: Missing, omit: Omit) -> Field {
    Field { name, shape, missing, omit, flatten: false, meaning: None }
}

const fn required(name: &'static str, shape: &'static Shape) -> Field {
    field(name, shape, Missing::Refused, Omit::Never)
}

/// Left out when absent.
const fn optional(name: &'static str, shape: &'static Shape) -> Field {
    field(name, shape, Missing::Default, Omit::Absent)
}

/// A record's table, and its fields by their place in it.
macro_rules! record {
    ($ty:ident { $($position:literal $name:ident = $field:expr => $take:ident),* }) => {
        impl Fields for $ty {
            fn field(&self, index: usize) -> View<'_> {
                match index {
                    $($position => self.$name.view(),)*
                    _ => View::Missing,
                }
            }
        }

        impl Shaped for $ty {
            const SHAPE: &'static Shape = &Shape { name: stringify!($ty), body: Body::Record(&[$($field),*]), meaning: Meaning::Plain };
            fn view(&self) -> View<'_> {
                View::Record(self)
            }
            fn build(cell: Cell<'_>) -> Result<Self, Refused> {
                let mut cells = Cells::of_record(cell)?;
                Ok(Self { $($name: $take(&mut cells, stringify!($name))?),* })
            }
        }
    };
}

fn take<T: Shaped>(cells: &mut Cells<'_>, name: &'static str) -> Result<T, Refused> {
    cells.take(name)
}

fn take_or_default<T: Shaped + Default>(cells: &mut Cells<'_>, name: &'static str) -> Result<T, Refused> {
    cells.take_or(name, T::default)
}

record!(Invocation {
    0 invocation = required("invocation", String::SHAPE) => take,
    1 subjects = required("subjects", Vec::<String>::SHAPE) => take,
    2 params = field("params", Map::<String, Value>::SHAPE, Missing::Default, Omit::Never) => take_or_default
});

record!(Invoked {
    0 invocation = required("invocation", String::SHAPE) => take,
    1 outcomes = required("outcomes", Vec::<Outcome>::SHAPE) => take
});

record!(Outcome {
    0 subject = required("subject", String::SHAPE) => take,
    1 status = required("status", Status::SHAPE) => take,
    2 condition = optional("condition", Option::<String>::SHAPE) => take_or_default,
    3 reason = optional("reason", Option::<String>::SHAPE) => take_or_default,
    4 error = optional("error", Option::<String>::SHAPE) => take_or_default,
    5 result = optional("result", Option::<Value>::SHAPE) => take_or_default
});

const fn status(name: &'static str) -> Variant {
    Variant { name, payload: Payload::Nothing }
}

impl Fields for Status {
    fn field(&self, _: usize) -> View<'_> {
        View::Missing
    }
}

impl Shaped for Status {
    const SHAPE: &'static Shape = &Shape {
        name: "Status",
        body: Body::Choice(Choice {
            tagging: Tagging::Outside,
            variants: &[status("done"), status("not_applicable"), status("refused"), status("failed")],
        }),
        meaning: Meaning::Plain,
    };
    fn view(&self) -> View<'_> {
        let variant = match self {
            Self::Done => 0,
            Self::NotApplicable => 1,
            Self::Refused => 2,
            Self::Failed => 3,
        };
        View::Choice(variant, self)
    }
    fn build(cell: Cell<'_>) -> Result<Self, Refused> {
        match Cells::of_choice(cell)?.0 {
            0 => Ok(Self::Done),
            1 => Ok(Self::NotApplicable),
            2 => Ok(Self::Refused),
            3 => Ok(Self::Failed),
            _ => Err(Refused::new("no such variant")),
        }
    }
}
