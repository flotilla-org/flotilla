//! The shapes of the types the standard library and our dependencies define.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
    hash::Hash,
    path::PathBuf,
};

use chrono::{DateTime, Utc};
use flotilla_address::{Address, Reference, Revision};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::{Body, Cell, Cells, Entries, Field, Fields, HasShape, Items, Meaning, Missing, Omit, Refused, Shape, Shaped, View};

macro_rules! integers {
    ($signed:literal: $($ty:ident as $wide:ident $view:ident),*) => {$(impl HasShape for $ty {
        const SHAPE: &'static Shape = &Shape { name: stringify!($ty), body: Body::Int { signed: $signed, bits: $ty::BITS as u8 }, meaning: Meaning::Plain };
}

impl Shaped for $ty {
        fn view(&self) -> View<'_> {
            View::$view(*self as $wide)
        }
        fn build(cell: Cell<'_>) -> Result<Self, Refused> {
            match cell {
                Cell::Uint(value) => value.try_into().ok(),
                Cell::Int(value) => value.try_into().ok(),
                _ => None,
            }
            .ok_or_else(|| Refused::new(concat!("invalid value, expected ", stringify!($ty))))
        }
    })*};
}
integers!(false: u8 as u64 Uint, u16 as u64 Uint, u32 as u64 Uint, u64 as u64 Uint, usize as u64 Uint);
integers!(true: i8 as i64 Int, i16 as i64 Int, i32 as i64 Int, i64 as i64 Int);

impl HasShape for bool {
    const SHAPE: &'static Shape = &Shape { name: "a boolean", body: Body::Bool, meaning: Meaning::Plain };
}

impl Shaped for bool {
    fn view(&self) -> View<'_> {
        View::Bool(*self)
    }
    fn build(cell: Cell<'_>) -> Result<Self, Refused> {
        match cell {
            Cell::Bool(value) => Ok(value),
            other => Err(Refused::found("a boolean", &other)),
        }
    }
}

impl HasShape for f64 {
    const SHAPE: &'static Shape = &Shape { name: "f64", body: Body::Float, meaning: Meaning::Plain };
}

impl Shaped for f64 {
    fn view(&self) -> View<'_> {
        View::Float(*self)
    }
    fn build(cell: Cell<'_>) -> Result<Self, Refused> {
        match cell {
            Cell::Float(value) => Ok(value),
            Cell::Uint(value) => Ok(value as f64),
            Cell::Int(value) => Ok(value as f64),
            other => Err(Refused::found("f64", &other)),
        }
    }
}

impl HasShape for String {
    const SHAPE: &'static Shape = &Shape { name: "a string", body: Body::Text, meaning: Meaning::Plain };
}

impl Shaped for String {
    fn view(&self) -> View<'_> {
        View::Text(Cow::Borrowed(self))
    }
    fn build(cell: Cell<'_>) -> Result<Self, Refused> {
        cell.into_text().map(Cow::into_owned)
    }
}

/// Gives a type written as text its shape: how it is shown, and how text becomes one.
#[macro_export]
macro_rules! shaped_as_text {
    ($ty:ty, $meaning:expr, $view:expr, $build:expr) => {
        impl $crate::shape::HasShape for $ty {
            const SHAPE: &'static $crate::shape::Shape =
                &$crate::shape::Shape { name: stringify!($ty), body: $crate::shape::Body::Text, meaning: $meaning };
        }

        impl $crate::shape::Shaped for $ty {
            fn view(&self) -> $crate::shape::View<'_> {
                fn text<'a>(value: &'a $ty, view: impl FnOnce(&'a $ty) -> ::std::borrow::Cow<'a, str>) -> $crate::shape::View<'a> {
                    $crate::shape::View::Text(view(value))
                }
                text(self, $view)
            }
            fn build(cell: $crate::shape::Cell<'_>) -> ::core::result::Result<Self, $crate::shape::Refused> {
                let text = cell.into_text()?;
                #[allow(clippy::redundant_closure_call)]
                ($build)(&text).map_err(|refused| $crate::shape::Refused::new(refused.to_string()))
            }
        }
    };
}

shaped_as_text!(Address, Meaning::Reference(""), |address| Cow::Owned(address.to_string()), |text: &str| text.parse::<Address>());
shaped_as_text!(Revision, Meaning::Plain, |revision| Cow::Borrowed(revision.as_str()), |text: &str| Revision::new(text));

impl Fields for Reference {
    fn field(&self, index: usize) -> View<'_> {
        match index {
            0 => self.address.view(),
            1 => self.revision.view(),
            _ => View::Missing,
        }
    }
}

// Written by hand: `flotilla-address` depends on no crate of ours, so it cannot derive this.
impl HasShape for Reference {
    const SHAPE: &'static Shape = &Shape {
        name: "Reference",
        body: Body::Record(&[required("address", Address::SHAPE), required("revision", Revision::SHAPE)]),
        meaning: Meaning::Plain,
    };
}

impl Shaped for Reference {
    fn view(&self) -> View<'_> {
        View::Record(self)
    }
    fn build(cell: Cell<'_>) -> Result<Self, Refused> {
        let mut cells = Cells::of_record(cell)?;
        Ok(Self { address: cells.take("address")?, revision: cells.take("revision")? })
    }
}

const fn required(name: &'static str, shape: &'static Shape) -> Field {
    Field { name, shape, missing: Missing::Refused, omit: Omit::Never, flatten: false, meaning: None }
}

impl HasShape for PathBuf {
    const SHAPE: &'static Shape = &Shape { name: "path string", body: Body::Text, meaning: Meaning::Plain };
}

impl Shaped for PathBuf {
    fn view(&self) -> View<'_> {
        self.to_str().map_or(View::Refused("path contains invalid UTF-8 characters"), |path| View::Text(Cow::Borrowed(path)))
    }
    fn build(cell: Cell<'_>) -> Result<Self, Refused> {
        String::build(cell).map(PathBuf::from)
    }
}

impl HasShape for DateTime<Utc> {
    const SHAPE: &'static Shape = &Shape { name: "a time", body: Body::Time, meaning: Meaning::Plain };
}

impl Shaped for DateTime<Utc> {
    fn view(&self) -> View<'_> {
        View::Time(self)
    }
    fn build(cell: Cell<'_>) -> Result<Self, Refused> {
        cell.into_text()?.parse().map_err(|error: chrono::ParseError| Refused::new(error.to_string()))
    }
}

impl HasShape for Uuid {
    const SHAPE: &'static Shape = &Shape { name: "UUID", body: Body::Uuid, meaning: Meaning::Plain };
}

impl Shaped for Uuid {
    fn view(&self) -> View<'_> {
        View::Uuid(self)
    }
    fn build(cell: Cell<'_>) -> Result<Self, Refused> {
        match &cell {
            Cell::Text(text) => Uuid::parse_str(text),
            Cell::Bytes(bytes) => Uuid::from_slice(bytes),
            other => return Err(Refused::found("UUID", other)),
        }
        .map_err(|error| Refused::new(format!("UUID parsing failed: {error}")))
    }
}

impl HasShape for Value {
    const SHAPE: &'static Shape = &Shape { name: "any valid JSON value", body: Body::Json, meaning: Meaning::Plain };
}

impl Shaped for Value {
    fn view(&self) -> View<'_> {
        View::Json(self)
    }
    fn build(cell: Cell<'_>) -> Result<Self, Refused> {
        match cell {
            Cell::Json(value) => Ok(value),
            Cell::Null => Ok(Value::Null),
            other => Err(Refused::found("a document", &other)),
        }
    }
}

impl Entries for Map<String, Value> {
    fn len(&self) -> usize {
        Map::len(self)
    }
    fn entries(&self, each: &mut dyn FnMut(View<'_>, View<'_>) -> bool) {
        let _ = self.iter().all(|(key, value)| each(View::Text(Cow::Borrowed(key)), View::Json(value)));
    }
}

impl HasShape for Map<String, Value> {
    const SHAPE: &'static Shape = &Shape { name: "a map", body: Body::Map(String::SHAPE, Value::SHAPE), meaning: Meaning::Plain };
}

impl Shaped for Map<String, Value> {
    fn view(&self) -> View<'_> {
        View::Map(self)
    }
    fn build(cell: Cell<'_>) -> Result<Self, Refused> {
        entries(cell)?.into_iter().map(|(key, value)| Ok((String::build(key)?, Value::build(value)?))).collect()
    }
}

impl<T: HasShape> HasShape for Box<T> {
    const SHAPE: &'static Shape = T::SHAPE;
}

impl<T: Shaped> Shaped for Box<T> {
    fn view(&self) -> View<'_> {
        T::view(self)
    }
    fn build(cell: Cell<'_>) -> Result<Self, Refused> {
        T::build(cell).map(Box::new)
    }
}

impl<T: HasShape> HasShape for Option<T> {
    const SHAPE: &'static Shape = &Shape { name: "an option", body: Body::Optional(T::SHAPE), meaning: T::SHAPE.meaning };
}

impl<T: Shaped> Shaped for Option<T> {
    fn view(&self) -> View<'_> {
        self.as_ref().map_or(View::Null, T::view)
    }
    fn build(cell: Cell<'_>) -> Result<Self, Refused> {
        match cell {
            Cell::Missing | Cell::Null => Ok(None),
            cell => T::build(cell).map(Some),
        }
    }
}

macro_rules! lists {
    ($($list:ident $([$bound:ident])? is $body:ident),*) => {$(
        impl<T: Shaped $(+ $bound)?> Items for $list<T> {
            fn len(&self) -> usize {
                $list::len(self)
            }
            fn items(&self, each: &mut dyn FnMut(View<'_>) -> bool) {
                let _ = self.iter().all(|value| each(value.view()));
            }
        }

        impl<T: HasShape $(+ $bound)?> HasShape for $list<T> {
            const SHAPE: &'static Shape = &Shape { name: "a sequence", body: Body::$body(T::SHAPE), meaning: T::SHAPE.meaning };
        }

        impl<T: Shaped $(+ $bound)?> Shaped for $list<T> {
            fn view(&self) -> View<'_> {
                View::List(self)
            }
            fn build(cell: Cell<'_>) -> Result<Self, Refused> {
                let value = |(index, cell)| T::build(cell).map_err(|refused: Refused| refused.at(&format!("{index}")));
                items(cell)?.into_iter().enumerate().map(value).collect()
            }
        }
    )*};
}
lists!(Vec is List, BTreeSet[Ord] is Set);

impl<A: Shaped, B: Shaped> Items for (A, B) {
    fn len(&self) -> usize {
        2
    }
    fn items(&self, each: &mut dyn FnMut(View<'_>) -> bool) {
        let _ = each(self.0.view()) && each(self.1.view());
    }
}

impl<A: HasShape, B: HasShape> HasShape for (A, B) {
    const SHAPE: &'static Shape = &Shape { name: "a tuple of size 2", body: Body::Tuple(&[A::SHAPE, B::SHAPE]), meaning: Meaning::Plain };
}

impl<A: Shaped, B: Shaped> Shaped for (A, B) {
    fn view(&self) -> View<'_> {
        View::List(self)
    }
    fn build(cell: Cell<'_>) -> Result<Self, Refused> {
        let mut cells = Cells::new(items(cell)?);
        Ok((cells.take("0")?, cells.take("1")?))
    }
}

macro_rules! maps {
    ($($map:ident [$($bound:ident),*]),*) => {$(
        impl<K: Shaped $(+ $bound)*, V: Shaped> Entries for $map<K, V> {
            fn len(&self) -> usize {
                $map::len(self)
            }
            fn entries(&self, each: &mut dyn FnMut(View<'_>, View<'_>) -> bool) {
                let _ = self.iter().all(|(key, value)| each(key.view(), value.view()));
            }
        }

        impl<K: HasShape $(+ $bound)*, V: HasShape> HasShape for $map<K, V> {
            const SHAPE: &'static Shape = {
                assert!(K::SHAPE.body.is_name(), "a map is keyed by what every format writes as text");
                &Shape { name: "a map", body: Body::Map(K::SHAPE, V::SHAPE), meaning: K::SHAPE.meaning }
            };
        }

        impl<K: Shaped $(+ $bound)*, V: Shaped> Shaped for $map<K, V> {
            fn view(&self) -> View<'_> {
                View::Map(self)
            }
            fn build(cell: Cell<'_>) -> Result<Self, Refused> {
                let entry = |(key, cell): (Cell<'_>, Cell<'_>)| {
                    let value = V::build(cell).map_err(|refused| refused.at(if let Cell::Text(key) = &key { key } else { "a key" }))?;
                    Ok((K::build(key)?, value))
                };
                entries(cell)?.into_iter().map(entry).collect()
            }
        }
    )*};
}
maps!(BTreeMap[Ord], HashMap[Eq, Hash]);

fn items(cell: Cell<'_>) -> Result<Vec<Cell<'_>>, Refused> {
    match cell {
        Cell::List(cells) => Ok(cells),
        other => Err(Refused::found("a sequence", &other)),
    }
}

fn entries(cell: Cell<'_>) -> Result<Vec<(Cell<'_>, Cell<'_>)>, Refused> {
    match cell {
        Cell::Map(entries) => Ok(entries),
        other => Err(Refused::found("a map", &other)),
    }
}
