//! Several fields read in one pass, at any depth, without the values that hold them.

use std::fmt;

use serde::{
    de::{DeserializeSeed, Error, IgnoredAny, MapAccess, SeqAccess, Visitor},
    Deserializer,
};

use super::{
    read::{duplicate, missing, walk, Seed, Unnamed, TEXT},
    Body, Cell, Field, Missing, Refused, Shape,
};

/// What is given each value found: which path it lies at, the key of the innermost map on the way
/// to it, and the value, borrowed where its bytes lie as they are.
pub type Found<'f, 'de> = &'f mut dyn FnMut(usize, Option<&str>, Cell<'de>);

/// Fields to read together, each a path of names: `ensure_admission.role`. A path passes through an
/// option, a list and a map without a name of its own, so `vessels.name` is every vessel's name.
///
/// The names are checked against the shape here, before anything is read, and once: a path is a
/// constant of the program. Resolving and matching them know no format; only the walk below does.
#[derive(Debug, Clone, Copy)]
pub struct Paths<'p> {
    shape: &'static Shape,
    paths: &'p [&'p str],
}

impl<'p> Paths<'p> {
    /// Refuses a path that names no field, one that goes through a variant or a value not described,
    /// and one that lies within another.
    pub fn new(shape: &'static Shape, paths: &'p [&'p str]) -> Result<Self, Refused> {
        if paths.len() > u64::BITS as usize {
            return Err(Refused::new("at most 64 paths are read together"));
        }
        for (at, path) in paths.iter().enumerate() {
            let mut holder = shape;
            for name in path.split('.') {
                let holds = inner(holder);
                let Body::Record(fields) = holds.body else {
                    return Err(Refused::new(format!("`{path}`: {} is not a record", holds.name)));
                };
                let field = named(fields, name).ok_or_else(|| Refused::new(format!("`{path}`: {} has no field `{name}`", holds.name)))?;
                holder = field.shape;
            }
            let within = |other: &&str| path.strip_prefix(*other).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
            if let Some((_, other)) = paths.iter().enumerate().find(|(other, path)| *other != at && within(path)) {
                return Err(Refused::new(format!("`{path}` lies within `{other}`")));
            }
        }
        Ok(Self { shape, paths })
    }

    /// Hands each value to `found` as it is met, which is the order it was written in, and passes
    /// over the rest. A field that may be left out and was is not handed over; one that must be
    /// written and was not refuses the whole, where what holds it was written.
    ///
    /// Nothing is allocated for the values on the way.
    pub fn read<'de, D: Deserializer<'de>>(self, deserializer: D, found: Found<'_, 'de>) -> Result<(), D::Error> {
        self.seed(found).deserialize(deserializer)
    }

    /// [`Paths::read`], for a format that takes a seed.
    pub fn seed<'a, 'de>(self, found: Found<'a, 'de>) -> impl DeserializeSeed<'de, Value = ()> + use<'a, 'p, 'de> {
        let wanted = u64::MAX.checked_shr(u64::BITS - self.paths.len() as u32).unwrap_or(0);
        Pick { shape: self.shape, paths: self.paths, depth: 0, wanted, key: None, found }
    }
}

/// What a path's next name is looked for in: the value within an option, a list or a map.
fn inner(mut shape: &'static Shape) -> &'static Shape {
    while let Body::Optional(holds) | Body::List(holds) | Body::Set(holds) | Body::Map(_, holds) = shape.body {
        shape = holds;
    }
    shape
}

/// The field `name` of these, or of the record flattened among them.
fn named(fields: &'static [Field], name: &str) -> Option<&'static Field> {
    fields.iter().find(|field| !field.flatten && field.name == name).or_else(|| {
        fields.iter().filter(|field| field.flatten).find_map(|field| match field.shape.body {
            Body::Record(fields) => named(fields, name),
            _ => None,
        })
    })
}

/// Reads what of a value lies on the paths.
struct Pick<'p, 'f, 'de> {
    shape: &'static Shape,
    paths: &'p [&'p str],
    /// How many names of each path are behind this value.
    depth: usize,
    /// A bit for each path that leads here.
    wanted: u64,
    key: Option<&'f str>,
    found: Found<'f, 'de>,
}

impl<'p, 'de> Pick<'p, '_, 'de> {
    fn part<'s>(&'s mut self, shape: &'static Shape) -> Pick<'p, 's, 'de> {
        Pick { shape, paths: self.paths, depth: self.depth, wanted: self.wanted, key: self.key, found: &mut *self.found }
    }

    /// Each path that leads here, and its next name. A path that ends here has none.
    fn next(&self) -> impl Iterator<Item = (usize, Option<&'p str>)> + use<'p> {
        let (paths, depth, mut left) = (self.paths, self.depth, self.wanted);
        std::iter::from_fn(move || {
            let at = (left != 0).then(|| left.trailing_zeros() as usize)?;
            left &= left - 1;
            Some((at, paths[at].split('.').nth(depth)))
        })
    }
}

// Generic over the format alone, as the reader of one whole value is.
#[inline(never)]
fn pick<'de, D: Deserializer<'de>>(pick: Pick<'_, '_, 'de>, deserializer: D) -> Result<(), D::Error> {
    if let Some((path, None)) = pick.next().next() {
        let cell = walk(Seed::new(pick.shape, Unnamed::Ignored), deserializer)?;
        (pick.found)(path, pick.key, cell);
        return Ok(());
    }
    match pick.shape.body {
        Body::Optional(_) => deserializer.deserialize_option(pick),
        _ => deserializer.deserialize_any(pick),
    }
}

impl<'de> DeserializeSeed<'de> for Pick<'_, '_, 'de> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        pick(self, deserializer)
    }
}

impl<'de> Visitor<'de> for Pick<'_, '_, 'de> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.shape.name)
    }

    fn visit_none<E: Error>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_unit<E: Error>(self) -> Result<(), E> {
        match self.shape.body {
            Body::Optional(_) => Ok(()),
            _ => Err(E::invalid_type(serde::de::Unexpected::Unit, &self)),
        }
    }

    fn visit_some<D: Deserializer<'de>>(mut self, deserializer: D) -> Result<(), D::Error> {
        match self.shape.body {
            Body::Optional(holds) => pick(self.part(holds), deserializer),
            _ => pick(self, deserializer),
        }
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<(), A::Error> {
        let (Body::List(item) | Body::Set(item)) = self.shape.body else {
            return Err(A::Error::invalid_type(serde::de::Unexpected::Seq, &self));
        };
        while seq.next_element_seed(self.part(item))?.is_some() {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<(), A::Error> {
        match self.shape.body {
            Body::Map(_, value) => {
                while let Some(key) = map.next_key_seed(Seed::new(TEXT, Unnamed::Ignored))? {
                    let key = key.into_text().map_err(A::Error::custom)?;
                    map.next_value_seed(Pick { key: Some(&key), ..self.part(value) })?;
                }
                Ok(())
            }
            Body::Record(fields) => {
                let mut seen = 0;
                while let Some(here) = map.next_key_seed(Name(&self))? {
                    // The paths that go this way share the name, so one field answers for them all.
                    let field = (here != 0).then(|| self.paths[here.trailing_zeros() as usize].split('.').nth(self.depth));
                    let Some(field) = field.flatten().and_then(|name| named(fields, name)) else {
                        map.next_value::<IgnoredAny>()?;
                        continue;
                    };
                    if seen & here != 0 {
                        return Err(A::Error::custom(duplicate(field.name)));
                    }
                    seen |= here;
                    let depth = self.depth + 1;
                    map.next_value_seed(Pick { depth, wanted: here, ..self.part(field.shape) })?;
                }
                let left = self.next().filter(|(at, _)| seen & (1 << at) == 0);
                for field in left.filter_map(|(_, name)| named(fields, name?)) {
                    if field.missing == Missing::Refused {
                        return Err(A::Error::custom(missing(field.name)));
                    }
                }
                Ok(())
            }
            _ => Err(A::Error::invalid_type(serde::de::Unexpected::Map, &self)),
        }
    }
}

/// A key of a record: a bit for each path it is the next name of.
struct Name<'n, 'p, 'f, 'de>(&'n Pick<'p, 'f, 'de>);

impl<'de> DeserializeSeed<'de> for Name<'_, '_, '_, 'de> {
    type Value = u64;
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<u64, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl<'de> Visitor<'de> for Name<'_, '_, '_, 'de> {
    type Value = u64;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a field name")
    }
    fn visit_str<E: Error>(self, key: &str) -> Result<u64, E> {
        Ok(self.0.next().filter(|(_, name)| *name == Some(key)).fold(0, |bits, (at, _)| bits | 1 << at))
    }
}
