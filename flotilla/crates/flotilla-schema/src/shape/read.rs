//! The one reader: any format serde reads, walked along a shape into a [`Cell`].

use std::{fmt, mem};

use serde::{
    de::{
        value::{MapDeserializer, SeqDeserializer},
        DeserializeSeed, EnumAccess, Error, IgnoredAny, IntoDeserializer, MapAccess, SeqAccess, Unexpected, Visitor,
    },
    forward_to_deserialize_any, Deserialize, Deserializer,
};
use serde_json::Value;

use super::{Body, Cell, Choice, Field, Meaning, Missing, Payload, Refused, Shape, Shaped, Tagging, Variant};

/// Reads a value, ignoring what its shape does not name.
pub fn read<'de, T: Shaped, D: Deserializer<'de>>(deserializer: D) -> Result<T, D::Error> {
    let cell = walk(Seed::new(T::SHAPE, Unnamed::Ignored), deserializer)?;
    T::build(cell).map_err(D::Error::custom)
}

/// Reads a value's cell, keeping what its shape does not name: an unknown field after the known
/// ones, a value of an unknown variant whole.
pub fn read_cell<'de, D: Deserializer<'de>>(shape: &'static Shape, deserializer: D) -> Result<Cell, D::Error> {
    walk(Seed::new(shape, Unnamed::Kept), deserializer)
}

/// Reads the field `name` of a record or a variant, passing over the others unread.
/// [`Cell::Missing`] where it was not written, or the variant has none of that name.
pub fn read_field<'de, D: Deserializer<'de>>(shape: &'static Shape, name: &str, deserializer: D) -> Result<Cell, D::Error> {
    match shape.body {
        Body::Record(_) | Body::Choice(Choice { tagging: Tagging::Beside { .. }, .. }) => {
            walk(Seed { only: Some(name), ..Seed::new(shape, Unnamed::Ignored) }, deserializer)
        }
        _ => Err(D::Error::custom(format!("{} has no fields of its own", shape.name))),
    }
}

/// What becomes of a field or variant the shape does not name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unnamed {
    Ignored,
    Kept,
}

// Generic over the format alone. Not inlined, so that crates above share one copy of it.
#[inline(never)]
fn walk<'de, D: Deserializer<'de>>(seed: Seed<'_>, deserializer: D) -> Result<Cell, D::Error> {
    seed.deserialize(deserializer)
}

/// Reads one value of `body`.
#[derive(Clone, Copy)]
struct Seed<'n> {
    name: &'static str,
    body: Body,
    unnamed: Unnamed,
    /// The one field to read of a record; its cell stands for the whole.
    only: Option<&'n str>,
}

const TEXT: &Shape = &Shape { name: "a string", body: Body::Text, meaning: Meaning::Plain };
const ANY: &Shape = &Shape { name: "any value", body: Body::Any, meaning: Meaning::Plain };

impl Seed<'_> {
    fn new(shape: &Shape, unnamed: Unnamed) -> Self {
        Seed { name: shape.name, body: shape.body, unnamed, only: None }
    }

    fn part(&self, shape: &Shape) -> Self {
        Seed { only: None, ..Self::new(shape, self.unnamed) }
    }

    fn foreign(&self, cell: Cell) -> Option<Cell> {
        (self.unnamed == Unnamed::Kept).then_some(cell)
    }
}

impl<'de> DeserializeSeed<'de> for Seed<'_> {
    type Value = Cell;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Cell, D::Error> {
        match self.body {
            // A format that tells integers from floats refuses one for the other here only.
            Body::Float => deserializer.deserialize_f64(self),
            Body::Json => Value::deserialize(deserializer).map(Cell::Json),
            Body::Optional(_) => deserializer.deserialize_option(self),
            _ => deserializer.deserialize_any(self),
        }
    }
}

impl<'de> Visitor<'de> for Seed<'_> {
    type Value = Cell;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.body {
            Body::Record(_) => write!(f, "struct {}", self.name),
            Body::Choice(_) => write!(f, "enum {}", self.name),
            _ => f.write_str(self.name),
        }
    }

    fn visit_bool<E: Error>(self, value: bool) -> Result<Cell, E> {
        match self.body {
            Body::Bool | Body::Any => Ok(Cell::Bool(value)),
            _ => Err(E::invalid_type(Unexpected::Bool(value), &self)),
        }
    }

    fn visit_i64<E: Error>(self, value: i64) -> Result<Cell, E> {
        if let Ok(value) = u64::try_from(value) {
            return self.visit_u64(value);
        }
        match self.body {
            Body::Int { signed: true, bits } if value >= i64::MIN >> (64 - u32::from(bits)) => Ok(Cell::Int(value)),
            Body::Int { .. } => Err(E::invalid_value(Unexpected::Signed(value), &self)),
            Body::Float => Ok(Cell::Float(value as f64)),
            Body::Any => Ok(Cell::Int(value)),
            _ => Err(E::invalid_type(Unexpected::Signed(value), &self)),
        }
    }

    fn visit_u64<E: Error>(self, value: u64) -> Result<Cell, E> {
        match self.body {
            Body::Int { signed, bits } if value <= u64::MAX >> (64 - u32::from(bits) + u32::from(signed)) => Ok(Cell::Uint(value)),
            Body::Int { .. } => Err(E::invalid_value(Unexpected::Unsigned(value), &self)),
            Body::Float => Ok(Cell::Float(value as f64)),
            Body::Any => Ok(Cell::Uint(value)),
            _ => Err(E::invalid_type(Unexpected::Unsigned(value), &self)),
        }
    }

    fn visit_f64<E: Error>(self, value: f64) -> Result<Cell, E> {
        match self.body {
            Body::Float | Body::Any => Ok(Cell::Float(value)),
            _ => Err(E::invalid_type(Unexpected::Float(value), &self)),
        }
    }

    fn visit_str<E: Error>(self, text: &str) -> Result<Cell, E> {
        match self.body {
            Body::Choice(choice @ Choice { tagging: Tagging::Outside, .. }) => match position(&choice, text) {
                Ok((index, Variant { payload: Payload::Nothing, .. })) => Ok(Cell::Choice(index, Vec::new())),
                Ok(_) => Err(E::invalid_type(Unexpected::UnitVariant, &"a variant with a value")),
                Err(refused) => self.foreign(Cell::Text(text.to_owned())).ok_or_else(|| E::custom(refused)),
            },
            _ => self.visit_string(text.to_owned()),
        }
    }

    fn visit_string<E: Error>(self, text: String) -> Result<Cell, E> {
        match self.body {
            Body::Text | Body::Uuid | Body::Any => Ok(Cell::Text(text)),
            Body::Choice(Choice { tagging: Tagging::Outside, .. }) => self.visit_str(&text),
            _ => Err(E::invalid_type(Unexpected::Str(&text), &self)),
        }
    }

    fn visit_bytes<E: Error>(self, bytes: &[u8]) -> Result<Cell, E> {
        match self.body {
            Body::Uuid | Body::Any => Ok(Cell::Bytes(bytes.to_vec())),
            _ => Err(E::invalid_type(Unexpected::Bytes(bytes), &self)),
        }
    }

    fn visit_unit<E: Error>(self) -> Result<Cell, E> {
        match self.body {
            Body::Optional(_) | Body::Any => Ok(Cell::Null),
            _ => Err(E::invalid_type(Unexpected::Unit, &self)),
        }
    }

    fn visit_none<E: Error>(self) -> Result<Cell, E> {
        self.visit_unit()
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Cell, D::Error> {
        match self.body {
            Body::Optional(inner) => self.part(inner).deserialize(deserializer),
            _ => self.deserialize(deserializer),
        }
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Cell, A::Error> {
        let mut cells = Vec::new();
        match self.body {
            Body::List(item) => {
                while let Some(cell) = seq.next_element_seed(self.part(item))? {
                    cells.push(cell);
                }
            }
            Body::Any => {
                while let Some(cell) = seq.next_element_seed(self)? {
                    cells.push(cell);
                }
            }
            Body::Tuple(places) => {
                for (index, place) in places.iter().enumerate() {
                    cells.push(seq.next_element_seed(self.part(place))?.ok_or_else(|| A::Error::invalid_length(index, &self))?);
                }
            }
            _ => return Err(A::Error::invalid_type(Unexpected::Seq, &self)),
        }
        Ok(Cell::List(cells))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Cell, A::Error> {
        match self.body {
            Body::Map(value) => entries(self.part(value), map),
            Body::Any => entries(self, map),
            Body::Record(_) | Body::Choice(Choice { tagging: Tagging::Beside { .. }, .. }) => open(self, map),
            Body::Choice(choice @ Choice { tagging: Tagging::Apart { tag, content }, .. }) => apart(self, &choice, tag, content, map),
            Body::Choice(choice) => {
                let name = map.next_key::<String>()?.ok_or_else(|| A::Error::invalid_type(Unexpected::Map, &self))?;
                let (index, variant) = match position(&choice, &name) {
                    Ok(found) => found,
                    Err(refused) => {
                        let value = map.next_value_seed(self.part(ANY))?;
                        return self.foreign(Cell::Map(vec![(name, value)])).ok_or_else(|| A::Error::custom(refused));
                    }
                };
                let cells = map.next_value_seed(Content { seed: self, payload: variant.payload })?;
                match map.next_key::<IgnoredAny>()? {
                    Some(_) => Err(A::Error::custom("expected one variant, found more")),
                    None => Ok(Cell::Choice(index, cells)),
                }
            }
            _ => Err(A::Error::invalid_type(Unexpected::Map, &self)),
        }
    }

    // A format that has enums of its own; none we read does, but serde lets one.
    fn visit_enum<A: EnumAccess<'de>>(self, _: A) -> Result<Cell, A::Error> {
        Err(A::Error::invalid_type(Unexpected::Enum, &self))
    }
}

fn position(choice: &Choice, name: &str) -> Result<(usize, &'static Variant), Refused> {
    choice.variants.iter().enumerate().find(|(_, variant)| variant.name == name).ok_or_else(|| {
        let names = choice.variants.iter().map(|variant| format!("`{}`", variant.name)).collect::<Vec<_>>().join(", ");
        Refused::new(format!("unknown variant `{name}`, expected one of {names}"))
    })
}

fn entries<'de, A: MapAccess<'de>>(value: Seed<'_>, mut map: A) -> Result<Cell, A::Error> {
    let mut entries = Vec::new();
    while let Some(key) = map.next_key::<String>()? {
        entries.push((key, map.next_value_seed(value)?));
    }
    Ok(Cell::Map(entries))
}

/// A variant's payload standing alone, as the variant's cells.
struct Content<'n> {
    seed: Seed<'n>,
    payload: Payload,
}

impl<'de> DeserializeSeed<'de> for Content<'_> {
    type Value = Vec<Cell>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Vec<Cell>, D::Error> {
        match self.payload {
            Payload::Nothing => match self.seed.part(ANY).deserialize(deserializer)? {
                Cell::Null => Ok(Vec::new()),
                _ => Err(D::Error::custom("expected a variant without a value")),
            },
            Payload::One(shape) => Ok(vec![self.seed.part(shape).deserialize(deserializer)?]),
            Payload::Record(fields) => match (Seed { body: Body::Record(fields), only: None, ..self.seed }).deserialize(deserializer)? {
                Cell::Record(cells) => Ok(cells),
                other => Err(D::Error::custom(Refused::found("a record", &other))),
            },
        }
    }
}

/// A choice whose name and payload are two fields, in either order.
fn apart<'de, A: MapAccess<'de>>(
    seed: Seed<'_>,
    choice: &Choice,
    tag: &'static str,
    content: &'static str,
    mut map: A,
) -> Result<Cell, A::Error> {
    let (mut name, mut cells, mut early, mut unknown) = (None::<String>, None, None, Vec::new());
    while let Some(key) = map.next_key::<String>()? {
        if key == tag {
            if name.replace(map.next_value()?).is_some() {
                return Err(A::Error::duplicate_field(tag));
            }
        } else if key == content {
            if cells.is_some() || early.is_some() {
                return Err(A::Error::duplicate_field(content));
            }
            match name.as_deref().and_then(|name| position(choice, name).ok()) {
                Some((_, variant)) => cells = Some(map.next_value_seed(Content { seed, payload: variant.payload })?),
                None => early = Some(map.next_value_seed(seed.part(ANY))?),
            }
        } else if seed.unnamed == Unnamed::Kept {
            unknown.push((key, map.next_value_seed(seed.part(ANY))?));
        } else {
            map.next_value::<IgnoredAny>()?;
        }
    }
    let name = name.ok_or_else(|| A::Error::missing_field(tag))?;
    let (index, variant) = match position(choice, &name) {
        Ok(found) => found,
        Err(refused) => {
            let whole = [Some((tag.to_owned(), Cell::Text(name))), early.map(|cell| (content.to_owned(), cell))];
            let whole = whole.into_iter().flatten().chain(unknown).collect();
            return seed.foreign(Cell::Map(whole)).ok_or_else(|| A::Error::custom(refused));
        }
    };
    let mut cells = match (cells, early) {
        (Some(cells), _) => cells,
        (None, Some(cell)) => Content { seed, payload: variant.payload }.deserialize(cell).map_err(A::Error::custom)?,
        (None, None) => match variant.payload {
            Payload::Nothing => Vec::new(),
            Payload::One(Shape { body: Body::Optional(_), .. }) => vec![Cell::Null],
            _ => return Err(A::Error::missing_field(content)),
        },
    };
    if !unknown.is_empty() {
        cells.push(Cell::Unknown(unknown));
    }
    Ok(Cell::Choice(index, cells))
}

/// Reads a record, or a choice whose name stands beside its payload's fields.
fn open<'de, A: MapAccess<'de>>(seed: Seed<'_>, mut map: A) -> Result<Cell, A::Error> {
    let mut open = Open { seed, levels: Vec::with_capacity(2), early: Vec::new(), unknown: Vec::new() };
    open.enter(seed.name, seed.body).map_err(A::Error::custom)?;
    while let Some(place) = map.next_key_seed(Key(&mut open))? {
        match place {
            Place::Field(level, index, field) => {
                let cell = map.next_value_seed(seed.part(field.shape))?;
                open.levels[level].cells[index] = cell;
            }
            Place::Tag(level) => {
                let name = map.next_value_seed(seed.part(TEXT))?;
                open.name(level, name).map_err(A::Error::custom)?;
            }
            Place::Early(key) => {
                let cell = map.next_value_seed(seed.part(ANY))?;
                open.early.push((key, cell));
            }
            Place::Unknown(key) => {
                let cell = map.next_value_seed(seed.part(ANY))?;
                open.unknown.push((key, cell));
            }
            Place::Ignored => {
                map.next_value::<IgnoredAny>()?;
            }
        }
    }
    open.close().map_err(A::Error::custom)
}

/// The record being read. Several descriptions can share one map: a record's own fields and those
/// of the one flattened into it, a variant's name and its payload's. Each is a level, and a key
/// belongs to the first level that names it. Nothing here depends on the format.
struct Open<'n> {
    seed: Seed<'n>,
    levels: Vec<Level>,
    /// What was read before the name that says whose it is.
    early: Vec<(String, Cell)>,
    unknown: Vec<(String, Cell)>,
}

struct Level {
    name: &'static str,
    part: Part,
    cells: Vec<Cell>,
    /// Where the next field is looked for first: writers keep the description's order.
    next: usize,
}

enum Part {
    Record(&'static [Field]),
    Choice(Choice, &'static str, Option<usize>),
    /// A document with a variant's name beside its own entries, or a variant nothing here names.
    Document,
}

enum Place {
    Field(usize, usize, &'static Field),
    Tag(usize),
    Early(String),
    Unknown(String),
    Ignored,
}

struct Key<'o, 'n>(&'o mut Open<'n>);

impl<'de> DeserializeSeed<'de> for Key<'_, '_> {
    type Value = Place;
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Place, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl<'de> Visitor<'de> for Key<'_, '_> {
    type Value = Place;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a field name")
    }
    fn visit_str<E: Error>(self, key: &str) -> Result<Place, E> {
        self.0.place(key).map_err(E::custom)
    }
}

impl Open<'_> {
    fn enter(&mut self, name: &'static str, body: Body) -> Result<(), Refused> {
        let level = |part, cells| Level { name, part, cells: vec![Cell::Missing; cells], next: 0 };
        match body {
            Body::Record(fields) => {
                self.levels.push(level(Part::Record(fields), fields.len()));
                fields.iter().find(|field| field.flatten).map_or(Ok(()), |field| self.enter(field.shape.name, field.shape.body))
            }
            Body::Choice(choice @ Choice { tagging: Tagging::Beside { tag }, .. }) => {
                self.levels.push(level(Part::Choice(choice, tag, None), 0));
                Ok(())
            }
            Body::Json => {
                self.levels.push(level(Part::Document, 0));
                Ok(())
            }
            _ => Err(Refused::new(format!("{name} has no fields to stand beside a tag or among another's"))),
        }
    }

    fn place(&mut self, key: &str) -> Result<Place, Refused> {
        for (at, level) in self.levels.iter_mut().enumerate() {
            match &level.part {
                Part::Record(fields) => {
                    let named = |index: &usize| fields.get(*index).is_some_and(|field| !field.flatten && field.name == key);
                    let Some(index) = Some(level.next).filter(named).or_else(|| (0..fields.len()).find(named)) else { continue };
                    if level.cells[index] != Cell::Missing {
                        return Err(duplicate(key));
                    }
                    level.next = index + 1;
                    let unwanted = self.seed.only.is_some_and(|only| only != key);
                    return Ok(if unwanted { Place::Ignored } else { Place::Field(at, index, &fields[index]) });
                }
                Part::Choice(_, tag, chosen) if *tag == key => {
                    return if chosen.is_some() { Err(duplicate(key)) } else { Ok(Place::Tag(at)) };
                }
                Part::Choice(_, _, None) => return Ok(Place::Early(key.to_owned())),
                Part::Choice(..) => {}
                Part::Document => return Ok(Place::Unknown(key.to_owned())),
            }
        }
        Ok(if self.seed.unnamed == Unnamed::Kept { Place::Unknown(key.to_owned()) } else { Place::Ignored })
    }

    /// The choice at `level` is the variant `name`: its payload's fields may follow.
    fn name(&mut self, level: usize, name: Cell) -> Result<(), Refused> {
        let Cell::Text(name) = name else { return Err(Refused::found("a variant's name", &name)) };
        let Part::Choice(choice, tag, chosen) = &mut self.levels[level].part else { return Ok(()) };
        let (index, variant) = match position(choice, &name) {
            Ok(found) => found,
            Err(refused) if self.seed.unnamed == Unnamed::Ignored => return Err(refused),
            Err(_) => {
                self.unknown.push(((*tag).to_owned(), Cell::Text(name)));
                self.levels[level].part = Part::Document;
                return Ok(());
            }
        };
        *chosen = Some(index);
        match variant.payload {
            Payload::Nothing => Ok(()),
            Payload::Record(fields) => self.enter(variant.name, Body::Record(fields)),
            Payload::One(shape) => self.enter(shape.name, shape.body),
        }
    }

    /// Gives what was read too early its place. A name found among it can place more, so this
    /// passes over it once for each name.
    fn settle(&mut self) -> Result<(), Refused> {
        let mut named = true;
        while mem::take(&mut named) {
            for (key, cell) in mem::take(&mut self.early) {
                match self.place(&key)? {
                    Place::Field(level, index, field) => {
                        let cell = self.seed.part(field.shape).deserialize(cell).map_err(|refused| refused.at(field.name))?;
                        self.levels[level].cells[index] = cell;
                    }
                    Place::Tag(level) => {
                        self.name(level, cell)?;
                        named = true;
                    }
                    Place::Early(key) => self.early.push((key, cell)),
                    Place::Unknown(key) => self.unknown.push((key, cell)),
                    Place::Ignored => {}
                }
            }
        }
        Ok(())
    }

    fn close(mut self) -> Result<Cell, Refused> {
        self.settle()?;
        if self.seed.only.is_some() {
            // Only the wanted field was read, at whichever level has it.
            let read = self.levels.into_iter().flat_map(|level| level.cells).find(|cell| *cell != Cell::Missing);
            return Ok(read.unwrap_or(Cell::Missing));
        }
        let mut inner = None;
        let mut unknown = mem::take(&mut self.unknown);
        for level in self.levels.into_iter().rev() {
            inner = Some(match level.part {
                Part::Document if self.seed.unnamed == Unnamed::Kept && level.name == self.seed.name => Cell::Map(mem::take(&mut unknown)),
                Part::Document => {
                    let map = mem::take(&mut unknown).into_iter().map(|(key, cell)| Ok((key, Value::deserialize(cell)?)));
                    Cell::Json(Value::Object(map.collect::<Result<_, Refused>>()?))
                }
                Part::Record(fields) => {
                    let mut cells = level.cells;
                    for (field, cell) in fields.iter().zip(&mut cells) {
                        if field.flatten {
                            *cell = inner.take().unwrap_or(Cell::Missing);
                        } else if *cell == Cell::Missing && field.missing == Missing::Refused {
                            return Err(Refused::new(format!("missing field `{}`", field.name)));
                        }
                    }
                    Cell::Record(cells)
                }
                Part::Choice(_, tag, None) => return Err(Refused::new(format!("missing field `{tag}`"))),
                Part::Choice(choice, _, Some(index)) => match (choice.variants[index].payload, inner.take()) {
                    (Payload::Record(_), Some(Cell::Record(cells))) => Cell::Choice(index, cells),
                    (_, inner) => Cell::Choice(index, inner.into_iter().collect()),
                },
            });
        }
        let mut cell = inner.unwrap_or(Cell::Missing);
        if let (false, Cell::Record(cells) | Cell::Choice(_, cells)) = (unknown.is_empty(), &mut cell) {
            cells.push(Cell::Unknown(unknown));
        }
        Ok(cell)
    }
}

fn duplicate(key: &str) -> Refused {
    Refused::new(format!("duplicate field `{key}`"))
}

/// A cell read as [`Body::Any`], read again now that its shape is known.
impl<'de> Deserializer<'de> for Cell {
    type Error = Refused;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Refused> {
        match self {
            Cell::Missing | Cell::Null | Cell::Unknown(_) => visitor.visit_unit(),
            Cell::Bool(value) => visitor.visit_bool(value),
            Cell::Int(value) => visitor.visit_i64(value),
            Cell::Uint(value) => visitor.visit_u64(value),
            Cell::Float(value) => visitor.visit_f64(value),
            Cell::Text(text) => visitor.visit_string(text),
            Cell::Bytes(bytes) => visitor.visit_byte_buf(bytes),
            Cell::Json(value) => value.deserialize_any(visitor).map_err(Refused::custom),
            Cell::List(cells) | Cell::Record(cells) | Cell::Choice(_, cells) => visitor.visit_seq(SeqDeserializer::new(cells.into_iter())),
            Cell::Map(entries) => visitor.visit_map(MapDeserializer::new(entries.into_iter())),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Refused> {
        match self {
            Cell::Missing | Cell::Null => visitor.visit_none(),
            cell => visitor.visit_some(cell),
        }
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf unit unit_struct
        newtype_struct seq tuple tuple_struct map struct enum identifier ignored_any
    }
}

impl IntoDeserializer<'_, Refused> for Cell {
    type Deserializer = Cell;
    fn into_deserializer(self) -> Cell {
        self
    }
}
