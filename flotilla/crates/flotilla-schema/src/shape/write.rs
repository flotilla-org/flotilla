//! The one writer: a view walked along its shape, in any format serde writes.

use rigging_old_names::spoken;
use serde::{
    ser::{Error, SerializeMap, SerializeSeq},
    Serialize, Serializer,
};
use serde_json::Value;

use super::{Body, Choice, Fields, Omit, Payload, Shape, Shaped, Tagging, View};

pub fn write<T: Shaped, S: Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
    write_view(Written::new(T::SHAPE, value.view()), serializer)
}

/// A view beside its shape, which any serde format can write.
#[derive(Clone)]
pub struct Written<'a> {
    body: Body,
    view: View<'a>,
}

impl<'a> Written<'a> {
    pub fn new(shape: &Shape, view: View<'a>) -> Self {
        Self { body: shape.body, view }
    }
}

impl Serialize for Written<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        write_view(self.clone(), serializer)
    }
}

// Generic over the format alone. Not inlined, so that crates above share one copy of it.
#[inline(never)]
fn write_view<S: Serializer>(written: Written<'_>, serializer: S) -> Result<S::Ok, S::Error> {
    let mut body = written.body;
    while let Body::Optional(inner) = body {
        body = inner.body;
    }
    match written.view {
        View::Missing | View::Null => serializer.serialize_none(),
        View::Bool(value) => serializer.serialize_bool(value),
        View::Int(value) => serializer.serialize_i64(value),
        View::Uint(value) => serializer.serialize_u64(value),
        View::Float(value) => serializer.serialize_f64(value),
        View::Text(text) => serializer.serialize_str(&text),
        View::Bytes(bytes) => serializer.serialize_bytes(bytes),
        View::Uuid(id) => id.serialize(serializer),
        View::Time(time) => time.serialize(serializer),
        View::Json(value) => value.serialize(serializer),
        View::List(items) => {
            let mut list = serializer.serialize_seq(Some(items.len()))?;
            let (mut result, mut index) = (Ok(()), 0);
            items.items(&mut |view| {
                let body = match body {
                    Body::List(item) | Body::Set(item) => item.body,
                    Body::Tuple(places) => places.get(index).map_or(Body::Any, |place| place.body),
                    _ => Body::Any,
                };
                index += 1;
                result = list.serialize_element(&Written { body, view });
                result.is_ok()
            });
            result?;
            list.end()
        }
        View::Map(entries) => {
            let (keys, body) = if let Body::Map(key, value) = body { (key.body, value.body) } else { (Body::Any, Body::Any) };
            let mut map = serializer.serialize_map(Some(entries.len()))?;
            let mut result = Ok(());
            entries.entries(&mut |key, value| {
                result = map.serialize_entry(&Written { body: keys, view: key }, &Written { body, view: value });
                result.is_ok()
            });
            result?;
            map.end()
        }
        View::Record(_) => write_record(&Written { body, view: written.view }, serializer),
        View::Choice(index, _) => {
            let Body::Choice(Choice { tagging, variants }) = body else { return Err(S::Error::custom("a variant of no choice")) };
            if tagging == Tagging::Outside && matches!(variants[index].payload, Payload::Nothing) {
                serializer.serialize_str(spoken(variants[index].name, variants[index].was))
            } else {
                write_record(&Written { body, view: written.view }, serializer)
            }
        }
        View::Refused(reason) => Err(S::Error::custom(reason)),
    }
}

fn write_record<S: Serializer>(written: &Written<'_>, serializer: S) -> Result<S::Ok, S::Error> {
    let mut count = 0;
    parts(written, &mut |_, _| {
        count += 1;
        true
    })
    .map_err(S::Error::custom)?;
    let mut map = serializer.serialize_map(Some(count))?;
    let mut result = Ok(());
    parts(written, &mut |name, value| {
        result = map.serialize_entry(name, &value);
        result.is_ok()
    })
    .map_err(S::Error::custom)?;
    result?;
    map.end()
}

type Part<'p> = dyn FnMut(&str, Written<'_>) -> bool + 'p;

/// Hands `each` the names and values a record or a variant writes, its tag and flattened fields
/// among them, until `each` says to stop.
fn parts(written: &Written<'_>, each: &mut Part<'_>) -> Result<bool, &'static str> {
    match (&written.view, written.body) {
        (View::Record(record), Body::Record(fields)) => fields_of(*record, fields, each),
        (View::Choice(index, value), Body::Choice(Choice { tagging, variants })) => {
            let variant = &variants[*index];
            let called = spoken(variant.name, variant.was);
            let name = Written { body: Body::Text, view: View::Text(called.into()) };
            match tagging {
                Tagging::Beside { tag } => {
                    if !each(tag, name) {
                        return Ok(false);
                    }
                    match variant.payload {
                        Payload::Nothing => unknown(*value, each),
                        Payload::Record(fields) => fields_of(*value, fields, each),
                        Payload::One(shape) => Ok(parts(&Written::new(shape, value.field(0)), each)? && unknown(*value, each)?),
                    }
                }
                Tagging::Apart { tag, content } => Ok(each(tag, name)
                    && payload(variant.payload, *value).is_none_or(|value| each(content, value))
                    && unknown(*value, each)?),
                Tagging::Outside => Ok(payload(variant.payload, *value).is_none_or(|value| each(called, value))),
            }
        }
        (View::Json(Value::Object(map)), _) => {
            Ok(map.iter().all(|(name, value)| each(name, Written { body: Body::Json, view: View::Json(value) })))
        }
        (View::Refused(reason), _) => Err(reason),
        _ => Err("cannot write a value that is not a map beside its tag or among another's fields"),
    }
}

fn payload(payload: Payload, value: &dyn Fields) -> Option<Written<'_>> {
    match payload {
        Payload::Nothing => None,
        Payload::One(shape) => Some(Written::new(shape, value.field(0))),
        Payload::Record(fields) => Some(Written { body: Body::Record(fields), view: View::Record(value) }),
    }
}

fn fields_of(record: &dyn Fields, fields: &'static [super::Field], each: &mut Part<'_>) -> Result<bool, &'static str> {
    for (index, field) in fields.iter().enumerate() {
        let view = record.field(index);
        let omitted = match (&view, field.omit) {
            (View::Missing, _) | (View::Null, Omit::Absent) | (View::Bool(false), Omit::False) => true,
            (View::Text(text), Omit::Empty) => text.is_empty(),
            (View::List(items), Omit::Empty) => items.is_empty(),
            (View::Map(entries), Omit::Empty) => entries.is_empty(),
            _ => false,
        };
        let written = Written::new(field.shape, view);
        if !omitted && !(if field.flatten { parts(&written, each)? } else { each(spoken(field.name, field.was), written) }) {
            return Ok(false);
        }
    }
    unknown(record, each)
}

fn unknown(record: &dyn Fields, each: &mut Part<'_>) -> Result<bool, &'static str> {
    Ok(record.unknown().iter().all(|(name, cell)| each(name, Written { body: Body::Any, view: cell.view() })))
}
