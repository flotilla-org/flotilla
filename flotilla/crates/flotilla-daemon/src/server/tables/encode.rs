//! Table messages as bytes. A row is written from its cells straight into the message that carries
//! it, in the encoding its carrier takes: no value tree and no map of columns is made of it.
//!
//! What is written is what [`Encoding::encode`] writes of the same message, byte for byte: JSON maps
//! are in key order and its integers beyond ±(2^53 − 1) tagged; CBOR is deterministic.
use super::{
    live::table_bytes,
    login::without_logins,
    row::{Cells, Field, Shape},
    Query,
};
use base64::{display::Base64Display, engine::general_purpose::STANDARD};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use flotilla_protocol::table::Message;
use flotilla_schema::Timestamp;
use rigging_alloc::held::Claim;
use rigging_http_wire::{Encoding, LIMITS};
use serde_json::{Map, Value};
use std::{borrow::Cow, cmp::Ordering, io::Write, ops::Range};

/// About how many bytes of rows one message carries: a larger row is a message of its own.
pub(super) const BATCH: usize = 512 * 1024;
/// The largest integer a JSON reader is sure to read exactly.
const SAFE: u64 = (1 << 53) - 1;

/// How a read's messages travel.
#[derive(Clone, Debug)]
pub(crate) struct Carrier {
    pub encoding: Encoding,
    /// The request the messages answer, where the channel carries several.
    pub id: Option<Value>,
    /// Whether each JSON message is a line.
    pub lines: bool,
}

/// One message as it is sent: `head`, and then `rest`, which others may be sent too.
#[derive(Debug)]
pub(crate) struct Sent {
    pub head: Vec<u8>,
    pub rest: Bytes,
    /// Whether the rest of a first answer follows it at once, however slowly it is taken.
    pub opening: bool,
}

impl Sent {
    /// A message that no other shares a part of.
    pub(crate) fn whole(bytes: Vec<u8>, opening: bool) -> Self {
        Self { head: bytes, rest: Bytes::new(), opening }
    }

    /// Its bytes, one piece after another: a small message is one.
    pub(crate) fn pieces(self) -> impl Iterator<Item = Bytes> {
        let Self { mut head, mut rest, .. } = self;
        if rest.len() <= SMALL {
            head.extend_from_slice(&rest);
            rest = Bytes::new();
        }
        [Bytes::from(head), rest].into_iter().filter(|piece| !piece.is_empty())
    }

    #[cfg(test)]
    pub(crate) fn bytes(&self) -> Vec<u8> {
        [&self.head[..], &self.rest].concat()
    }
}

/// A part of a message.
pub(super) enum Part<'a> {
    Null,
    Bool(bool),
    Number(u64),
    Text(&'a str),
    /// One value already written.
    Written(&'a [u8]),
}

impl Carrier {
    /// `query`'s columns in the order this carrier writes them.
    pub(super) fn arrange(&self, query: &mut Query) {
        let Query { shape, columns, .. } = query;
        columns.sort_by(|a, b| self.order(shape.name(usize::from(*a)), shape.name(usize::from(*b))));
    }

    fn order(&self, a: &str, b: &str) -> Ordering {
        order(self.encoding, a, b)
    }

    pub(super) fn writer(&self) -> Writer {
        let form = match self.encoding {
            Encoding::Json => Form::Json,
            Encoding::Cbor => Form::Cbor,
        };
        Writer { form, bytes: Vec::new() }
    }

    /// The request's id as it is written.
    fn written_id(&self) -> Result<Option<Vec<u8>>, String> {
        let mut writer = self.writer();
        self.id.as_ref().map(|id| writer.value(id).map(|()| writer.bytes)).transpose()
    }

    /// A message made of `parts`.
    pub(super) fn message(&self, parts: Vec<(&str, Part<'_>)>) -> Result<Vec<u8>, String> {
        let mut writer = self.writer();
        let id = self.written_id()?;
        let mut parts: Vec<(&str, Part<'_>)> = parts.into_iter().collect();
        parts.extend(id.as_deref().map(|id| ("id", Part::Written(id))));
        parts.sort_by(|(a, _), (b, _)| self.order(a, b));
        let size = |part: &Part<'_>| match part {
            Part::Written(bytes) => bytes.len(),
            Part::Text(text) => text.len(),
            _ => 0,
        };
        writer.bytes.reserve(64 + 32 * parts.len() + parts.iter().map(|(_, part)| size(part)).sum::<usize>());
        writer.open_map(parts.len());
        for (at, (name, part)) in parts.iter().enumerate() {
            writer.key(name, at == 0);
            writer.part(part);
        }
        writer.close_map();
        self.seal(writer.bytes)
    }

    /// `row`'s key, written apart.
    pub(super) fn key(&self, shape: &Shape, row: &dyn Cells) -> Result<Vec<u8>, String> {
        let mut writer = self.writer();
        writer.row_key(shape.keys(), row)?;
        Ok(writer.bytes)
    }

    /// The key whose columns hold `values`, written apart.
    pub(super) fn key_of(&self, values: &[&str]) -> Vec<u8> {
        let mut writer = self.writer();
        writer.open_array(values.len());
        for (at, value) in values.iter().enumerate() {
            writer.item(at == 0);
            writer.text(value);
        }
        writer.close_array();
        writer.bytes
    }

    /// `row`'s columns that `query` serves, written apart.
    pub(super) fn row(&self, query: &Query, row: &dyn Cells) -> Result<Vec<u8>, String> {
        let mut writer = self.writer();
        writer.row(&query.shape, &query.columns, row)?;
        Ok(writer.bytes)
    }

    /// The row whose key and columns were written apart, new or changed.
    pub(super) fn upsert(&self, key: &[u8], row: &[u8], sequence: u64) -> Result<Vec<u8>, String> {
        let parts = vec![
            ("type", Part::Text("upsert")),
            ("key", Part::Written(key)),
            ("row", Part::Written(row)),
            ("sequence", Part::Number(sequence)),
        ];
        self.message(parts)
    }

    /// The row whose key was written apart, gone.
    pub(super) fn delete(&self, key: &[u8], sequence: u64) -> Result<Vec<u8>, String> {
        self.message(vec![("type", Part::Text("delete")), ("key", Part::Written(key)), ("sequence", Part::Number(sequence))])
    }

    /// `message`, which holds no rows.
    pub(super) fn plain(&self, message: &Message) -> Result<Vec<u8>, String> {
        let mut value = serde_json::to_value(message).map_err(|error| error.to_string())?;
        if let (Some(id), Value::Object(map)) = (&self.id, &mut value) {
            map.insert("id".into(), id.clone());
        }
        self.encoding.encode(&value).and_then(|bytes| self.seal(bytes))
    }

    fn seal(&self, mut bytes: Vec<u8>) -> Result<Vec<u8>, String> {
        match self.encoding {
            // Written within the profile but for its size, which is refused as the encoder does.
            Encoding::Cbor if bytes.len() > LIMITS.max_message => {
                flotilla_cbor::check(&bytes, &LIMITS).map_err(|error| error.to_string())?;
            }
            Encoding::Json if self.lines => bytes.push(b'\n'),
            _ => {}
        }
        Ok(bytes)
    }
}

fn order(encoding: Encoding, a: &str, b: &str) -> Ordering {
    match encoding {
        Encoding::Json => a.cmp(b),
        // A shorter text's head is less, as deterministic CBOR orders keys.
        Encoding::Cbor => a.len().cmp(&b.len()).then_with(|| a.cmp(b)),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Json,
    /// JSON whose integers are all plain.
    Plain,
    Cbor,
}

/// Writes values one after another.
pub(super) struct Writer {
    form: Form,
    bytes: Vec<u8>,
}

impl Writer {
    fn part(&mut self, part: &Part<'_>) {
        match part {
            Part::Null => self.null(),
            Part::Bool(value) => self.bool(*value),
            Part::Number(value) => self.unsigned(*value),
            Part::Text(text) => self.text(text),
            Part::Written(bytes) => self.bytes.extend_from_slice(bytes),
        }
    }

    fn cbor(&self) -> bool {
        self.form == Form::Cbor
    }

    /// The head of a CBOR item of type `major`.
    fn head(&mut self, major: u8, value: u64) {
        let major = major << 5;
        match value {
            0..=23 => self.bytes.push(major | value as u8),
            24..=0xff => self.bytes.extend_from_slice(&[major | 24, value as u8]),
            0x100..=0xffff => {
                self.bytes.push(major | 25);
                self.bytes.extend_from_slice(&(value as u16).to_be_bytes());
            }
            0x1_0000..=0xffff_ffff => {
                self.bytes.push(major | 26);
                self.bytes.extend_from_slice(&(value as u32).to_be_bytes());
            }
            _ => {
                self.bytes.push(major | 27);
                self.bytes.extend_from_slice(&value.to_be_bytes());
            }
        }
    }

    /// JSON's own text for `value`, which holds no map with a key that is not text.
    fn json_of<T: serde::Serialize + ?Sized>(&mut self, value: &T) {
        serde_json::to_writer(&mut self.bytes, value).expect("a scalar is written to memory");
    }

    fn show(&mut self, value: impl std::fmt::Display) {
        write!(self.bytes, "{value}").expect("written to memory");
    }

    fn null(&mut self) {
        self.bytes.extend_from_slice(if self.cbor() { &[0xf6] } else { b"null" });
    }

    fn bool(&mut self, value: bool) {
        match self.cbor() {
            true => self.bytes.push(0xf4 + u8::from(value)),
            false => self.show(value),
        }
    }

    fn unsigned(&mut self, value: u64) {
        match self.form {
            Form::Cbor => self.head(0, value),
            Form::Json if value > SAFE => self.show(format_args!("{{\"u64\":\"{value}\"}}")),
            _ => self.show(value),
        }
    }

    fn signed(&mut self, value: i64) {
        match u64::try_from(value) {
            Ok(value) => self.unsigned(value),
            Err(_) => match self.form {
                Form::Cbor => self.head(1, !value as u64),
                Form::Json if value < -(SAFE as i64) => self.show(format_args!("{{\"i64\":\"{value}\"}}")),
                _ => self.show(value),
            },
        }
    }

    fn float(&mut self, value: f64) -> Result<(), String> {
        if !value.is_finite() {
            // JSON has none, and the rows wire is JSON-shaped in both encodings.
            self.null();
        } else if self.cbor() {
            self.bytes.extend(flotilla_cbor::to_vec(&value, &LIMITS).map_err(|error| error.to_string())?);
        } else {
            self.json_of(&value);
        }
        Ok(())
    }

    fn text(&mut self, text: &str) {
        if self.cbor() {
            self.head(3, text.len() as u64);
            self.bytes.extend_from_slice(text.as_bytes());
        } else {
            self.json_of(text);
        }
    }

    /// `time` as RFC 3339 text, as `to_rfc3339` gives it.
    fn time(&mut self, time: &DateTime<Utc>) {
        let mut text = [0; 48];
        let mut left = &mut text[..];
        write!(left, "{:?}+00:00", time.naive_utc()).expect("a time is shorter");
        let left = left.len();
        self.text(str::from_utf8(&text[..text.len() - left]).expect("digits and signs"));
    }

    fn base64(&mut self, bytes: &[u8]) {
        let text = Base64Display::new(bytes, &STANDARD);
        if self.cbor() {
            self.head(3, base64::encoded_len(bytes.len(), true).expect("a cell's length") as u64);
            self.show(text);
        } else {
            self.show(format_args!("\"{text}\""));
        }
    }

    fn open_map(&mut self, len: usize) {
        match self.cbor() {
            true => self.head(5, len as u64),
            false => self.bytes.push(b'{'),
        }
    }

    fn close_map(&mut self) {
        if !self.cbor() {
            self.bytes.push(b'}');
        }
    }

    fn open_array(&mut self, len: usize) {
        match self.cbor() {
            true => self.head(4, len as u64),
            false => self.bytes.push(b'['),
        }
    }

    fn close_array(&mut self) {
        if !self.cbor() {
            self.bytes.push(b']');
        }
    }

    /// Comes before each item of an array.
    fn item(&mut self, first: bool) {
        if !self.cbor() && !first {
            self.bytes.push(b',');
        }
    }

    fn key(&mut self, name: &str, first: bool) {
        self.item(first);
        self.text(name);
        if !self.cbor() {
            self.bytes.push(b':');
        }
    }

    fn value(&mut self, value: &Value) -> Result<(), String> {
        match value {
            Value::Null => self.null(),
            Value::Bool(value) => self.bool(*value),
            Value::Number(number) => match (number.as_u64(), number.as_i64()) {
                (Some(value), _) => self.unsigned(value),
                (_, Some(value)) => self.signed(value),
                _ => self.float(number.as_f64().unwrap_or(f64::NAN))?,
            },
            Value::String(text) => self.text(text),
            Value::Array(items) => {
                self.open_array(items.len());
                for (at, item) in items.iter().enumerate() {
                    self.item(at == 0);
                    self.value(item)?;
                }
                self.close_array();
            }
            Value::Object(entries) => self.entries(entries)?,
        }
        Ok(())
    }

    fn entries(&mut self, entries: &Map<String, Value>) -> Result<(), String> {
        let mut entries: Vec<(&String, &Value)> = entries.iter().collect();
        entries.sort_by(|(a, _), (b, _)| self.order(a, b));
        self.open_map(entries.len());
        for (at, (name, value)) in entries.into_iter().enumerate() {
            self.key(name, at == 0);
            self.value(value)?;
        }
        self.close_map();
        Ok(())
    }

    fn order(&self, a: &str, b: &str) -> Ordering {
        order(if self.cbor() { Encoding::Cbor } else { Encoding::Json }, a, b)
    }

    fn field(&mut self, field: &Field<'_>) -> Result<(), String> {
        match field {
            Field::Null => self.null(),
            Field::Bool(value) => self.bool(*value),
            Field::Int(value) => self.signed(*value),
            Field::Time(micros) => match Timestamp(*micros).to_datetime() {
                Some(time) => self.time(&time),
                None => self.null(),
            },
            Field::Text(text) => self.text(text),
            Field::Blob(bytes) => self.base64(bytes),
            Field::Document(bytes) => {
                flotilla_cbor::check(bytes, &flotilla_cbor::DEFAULT_LIMITS).map_err(|error| error.to_string())?;
                self.document(&mut Document(bytes));
            }
            Field::Json(value) => self.value(value)?,
        }
        Ok(())
    }

    /// `row`'s columns `columns`, as a map in that order.
    fn row(&mut self, shape: &Shape, columns: &[u16], row: &dyn Cells) -> Result<(), String> {
        self.open_map(columns.len());
        for (at, column) in columns.iter().enumerate() {
            let column = usize::from(*column);
            self.key(shape.name(column), at == 0);
            self.field(&row.field(shape.itself(column))?)?;
        }
        self.close_map();
        Ok(())
    }

    /// `row`'s key, as an array.
    fn row_key(&mut self, keys: Range<usize>, row: &dyn Cells) -> Result<(), String> {
        self.open_array(keys.len());
        for (at, column) in keys.enumerate() {
            self.item(at == 0);
            self.field(&row.field(column)?)?;
        }
        self.close_array();
        Ok(())
    }

    /// The next item of `from`, a checked CBOR document. JSON has no byte string, so one reads as
    /// base64 text, as a whole blob column does.
    fn document(&mut self, from: &mut Document<'_>) {
        let (major, minor, value) = from.head();
        match major {
            0 => self.unsigned(value),
            1 => match i64::try_from(value) {
                Ok(value) => self.signed(!value),
                // The profile's integers reach -2^64, below i64; text carries them exactly.
                Err(_) => self.text(&(-1 - i128::from(value)).to_string()),
            },
            2 => self.base64(from.take(value)),
            3 => self.text(&without_logins(from.text(value))),
            4 => {
                self.open_array(value as usize);
                for at in 0..value {
                    self.item(at == 0);
                    self.document(from);
                }
                self.close_array();
            }
            5 => {
                let mut entries: Vec<(Cow<'_, str>, Document<'_>)> = (0..value)
                    .map(|_| {
                        let (_, _, len) = from.head();
                        (without_logins(from.text(len)), from.next())
                    })
                    .collect();
                entries.sort_by(|(a, _), (b, _)| self.order(a, b));
                self.open_map(entries.len());
                for (at, (name, mut value)) in entries.into_iter().enumerate() {
                    self.key(&name, at == 0);
                    self.document(&mut value);
                }
                self.close_map();
            }
            _ => match minor {
                20 | 21 => self.bool(minor == 21),
                22 => self.null(),
                _ => self.float(float(minor, value)).expect("a finite number is written"),
            },
        }
    }
}

/// What is left of a CBOR document that [`flotilla_cbor::check`] took: definite lengths, no tags.
struct Document<'a>(&'a [u8]);

impl<'a> Document<'a> {
    fn take(&mut self, len: u64) -> &'a [u8] {
        let (taken, rest) = self.0.split_at(len as usize);
        self.0 = rest;
        taken
    }

    fn text(&mut self, len: u64) -> &'a str {
        std::str::from_utf8(self.take(len)).expect("checked text")
    }

    /// The next head: its major type, its low bits and its argument.
    fn head(&mut self) -> (u8, u8, u64) {
        let first = self.take(1)[0];
        let minor = first & 0x1f;
        let value = match minor {
            24..=27 => self.take(1 << (minor - 24)).iter().fold(0, |value, byte| value << 8 | u64::from(*byte)),
            _ => u64::from(minor),
        };
        (first >> 5, minor, value)
    }

    /// The next item, passed over.
    fn next(&mut self) -> Document<'a> {
        let start = self.0;
        self.pass();
        Document(&start[..start.len() - self.0.len()])
    }

    fn pass(&mut self) {
        let (major, _, value) = self.head();
        match major {
            2 | 3 => drop(self.take(value)),
            4 => (0..value).for_each(|_| self.pass()),
            5 => (0..value * 2).for_each(|_| self.pass()),
            _ => {}
        }
    }
}

/// The number whose bits CBOR holds in 2, 4 or 8 bytes, as `minor` says.
fn float(minor: u8, bits: u64) -> f64 {
    match minor {
        25 => {
            let (sign, exponent, fraction) = (bits >> 15, (bits >> 10 & 0x1f) as i32, (bits & 0x3ff) as f64);
            let size = match exponent {
                0 => fraction * 2f64.powi(-24),
                31 if fraction == 0.0 => f64::INFINITY,
                31 => f64::NAN,
                _ => (1024.0 + fraction) * 2f64.powi(exponent - 25),
            };
            if sign == 1 {
                -size
            } else {
                size
            }
        }
        26 => f64::from(f32::from_bits(bits as u32)),
        _ => f64::from_bits(bits),
    }
}

/// `field`'s value as JSON text.
pub(super) fn plain_text(field: &Field<'_>) -> Result<Box<str>, String> {
    let mut writer = Writer { form: Form::Plain, bytes: Vec::new() };
    writer.field(field)?;
    String::from_utf8(writer.bytes).map(String::into_boxed_str).map_err(|error| error.to_string())
}

/// The most bytes that cost less to copy than to send apart.
const SMALL: usize = 8 * 1024;

/// The rows after which a message is given room for the rest.
const ROOM_AFTER: usize = 16;

/// The rows of one message, written as they are read, in the buffer they are sent from.
pub(super) struct Batch {
    rows: Writer,
    count: usize,
    /// How many rows there are to write at most, where that is known.
    left: usize,
}

/// A message of rows, written but for what comes before them, which names the request it answers. A
/// copy shares what is written.
#[derive(Debug, Clone)]
pub(super) struct Written {
    /// How many rows it has.
    pub count: usize,
    said: RowsSaid,
    /// The rows and what follows them.
    rest: Bytes,
}

/// Written rows, claimed once however many are being sent them.
struct Claimed {
    bytes: Vec<u8>,
    _held: Claim,
}

impl AsRef<[u8]> for Claimed {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

/// What a message of rows says beside them.
#[derive(Debug, Clone)]
pub(super) struct RowsSaid {
    pub sequence: u64,
    pub partial: bool,
    /// Where the next page starts.
    pub cursor: Option<String>,
}

impl RowsSaid {
    /// Each part of the message but its request's id, in the order `carrier` writes them, `rows` none.
    fn parts(&self, carrier: &Carrier) -> [(&'static str, Option<Part<'_>>); 5] {
        let mut parts = [
            ("type", Some(Part::Text("rows"))),
            ("rows", None),
            ("sequence", Some(Part::Number(self.sequence))),
            ("partial", Some(Part::Bool(self.partial))),
            ("cursor", Some(self.cursor.as_deref().map_or(Part::Null, Part::Text))),
        ];
        parts.sort_by(|(a, _), (b, _)| carrier.order(a, b));
        parts
    }
}

impl Written {
    /// The message as it answers `carrier`'s request.
    pub(super) fn sent(self, carrier: &Carrier) -> Result<Sent, String> {
        let Self { count, said, rest } = self;
        let mut writer = carrier.writer();
        let mut id = carrier.written_id()?;
        let parts = said.parts(carrier);
        writer.open_map(parts.len() + usize::from(id.is_some()));
        let mut first = true;
        for (name, part) in &parts {
            // In either order it comes before the rows.
            if carrier.order("id", name).is_lt() {
                if let Some(id) = id.take() {
                    writer.key("id", std::mem::take(&mut first));
                    writer.part(&Part::Written(&id));
                }
            }
            writer.key(name, std::mem::take(&mut first));
            match part {
                Some(part) => writer.part(part),
                None => {
                    writer.open_array(count);
                    break;
                }
            }
        }
        let head = writer.bytes;
        if carrier.encoding == Encoding::Cbor && head.len() + rest.len() > LIMITS.max_message {
            flotilla_cbor::check(&[&head[..], &rest].concat(), &LIMITS).map_err(|error| error.to_string())?;
        }
        Ok(Sent { head, rest, opening: true })
    }
}

impl Batch {
    /// A message of some of `left` rows, where it is known how many there are: 0 where it is not.
    pub(super) fn new(carrier: &Carrier, left: usize) -> Self {
        Self { rows: carrier.writer(), count: 0, left }
    }

    /// Adds `row`, or leaves it, answering false, where the message is full without it.
    pub(super) fn push(&mut self, shape: &Shape, query: &Query, row: &dyn Cells) -> Result<bool, String> {
        let before = self.rows.bytes.len();
        self.rows.item(self.count == 0);
        self.rows.row(shape, &query.columns, row)?;
        if self.count > 0 && self.rows.bytes.len() > BATCH {
            self.rows.bytes.truncate(before);
            return Ok(false);
        }
        self.count += 1;
        if self.count == ROOM_AFTER && self.left > ROOM_AFTER {
            // The rest are taken to be about as long: what is written is not moved as it grows.
            let whole = self.rows.bytes.len() / ROOM_AFTER * self.left;
            let room = (whole + whole / 8).min(BATCH + BATCH / 64);
            self.rows.bytes.reserve_exact(room.saturating_sub(self.rows.bytes.len()));
        }
        Ok(true)
    }

    /// The message, which says `said` beside its rows.
    pub(super) fn end(self, carrier: &Carrier, said: RowsSaid) -> Written {
        let Self { rows: mut writer, count, .. } = self;
        writer.close_array();
        for (name, part) in said.parts(carrier).iter().skip_while(|(_, part)| part.is_some()).skip(1) {
            writer.key(name, false);
            writer.part(part.as_ref().expect("the rows come once"));
        }
        writer.close_map();
        let mut bytes = writer.bytes;
        if carrier.encoding == Encoding::Json && carrier.lines {
            bytes.push(b'\n');
        }
        // It may wait long for a slow client.
        if bytes.capacity() - bytes.len() > bytes.len() / 4 {
            bytes.shrink_to_fit();
        }
        let held = table_bytes(bytes.capacity());
        Written { count, said, rest: Bytes::from_owner(Claimed { bytes, _held: held }) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{generators as gs, TestCase};
    use serde_json::json;

    fn drawn(tc: &TestCase, depth: usize) -> Value {
        let text = |tc: &TestCase| tc.draw(gs::text().max_size(6));
        match tc.draw(gs::integers::<u8>().min_value(0).max_value(if depth == 0 { 6 } else { 8 })) {
            0 => Value::Null,
            1 => json!(tc.draw(gs::booleans())),
            2 => json!(tc.draw(gs::integers::<i64>())),
            3 => json!(tc.draw(gs::integers::<u64>())),
            4 => json!(tc.draw(gs::floats::<f64>().allow_nan(false).allow_infinity(false))),
            5 => json!(f64::from(tc.draw(gs::integers::<i16>())) / 8.0),
            6 => json!(text(tc)),
            7 => (0..tc.draw(gs::integers::<usize>().min_value(0).max_value(30))).map(|_| drawn(tc, 0)).collect(),
            _ => Value::Object(
                (0..tc.draw(gs::integers::<usize>().min_value(0).max_value(4))).map(|_| (text(tc), drawn(tc, depth - 1))).collect(),
            ),
        }
    }

    // Behaviour (#5730): a value written in place, from itself or from the CBOR document holding it,
    // is byte for byte what the shared encoder writes of its tree, on both carriers.
    #[hegel::test]
    fn values_and_documents_are_written_as_the_shared_encoder_writes_them(tc: TestCase) {
        let value = drawn(&tc, 3);
        let document = flotilla_cbor::to_vec(&value, &LIMITS).expect("a document");
        for encoding in [Encoding::Json, Encoding::Cbor] {
            let expected = encoding.encode(&value).expect("encoded");
            let carrier = Carrier { encoding, id: None, lines: false };
            for field in [Field::Json(Cow::Borrowed(&value)), Field::Document(document.as_slice().into())] {
                let mut writer = carrier.writer();
                writer.field(&field).expect("written");
                assert_eq!(writer.bytes, expected, "{encoding:?} of {value}: {}", String::from_utf8_lossy(&writer.bytes));
            }
        }
    }

    // Behaviour (#6231): a time written in place is the text `to_rfc3339` gives, whatever its year and
    // however much of a second it has.
    #[hegel::test]
    fn times_are_written_as_rfc_3339(tc: TestCase) {
        let unit = tc.draw(gs::sampled_from(vec![1, 1_000, 1_000_000, 86_400_000_000]));
        let time = Timestamp(tc.draw(gs::integers::<i64>()) / unit * unit);
        let Some(text) = time.to_datetime().map(|time| time.to_rfc3339()) else { return };
        for encoding in [Encoding::Json, Encoding::Cbor] {
            let mut writer = Carrier { encoding, id: None, lines: false }.writer();
            writer.field(&Field::Time(time.0)).expect("written");
            assert_eq!(writer.bytes, encoding.encode(&json!(text)).expect("encoded"));
        }
    }

    // Behaviour (#5730): each scalar cell is written as its JSON form is, blobs as base64 and times
    // as RFC 3339 text, and byte strings inside a document as base64.
    #[test]
    fn cells_are_written_as_their_json_form() {
        #[derive(serde::Serialize)]
        struct Held {
            opaque: flotilla_cbor::Bytes,
            small: i128,
        }
        let held = flotilla_cbor::to_vec(&Held { opaque: flotilla_cbor::Bytes(vec![0, 1, 2, 255]), small: -(1 << 64) }, &LIMITS).unwrap();
        let cells = [
            (Field::Null, Value::Null),
            (Field::Bool(true), json!(true)),
            (Field::Int(i64::MIN), json!(i64::MIN)),
            (Field::Int(1 << 53), json!(1u64 << 53)),
            (Field::Time(1_700_000_000_000_001), json!("2023-11-14T22:13:20.000001+00:00")),
            (Field::Time(i64::MAX), Value::Null),
            (Field::Text("a\"\u{7f}é\n".into()), json!("a\"\u{7f}é\n")),
            (Field::Blob(vec![0, 1, 2, 255].into()), json!("AAEC/w==")),
            (Field::Document(held.into()), json!({"opaque": "AAEC/w==", "small": "-18446744073709551616"})),
        ];
        for (field, value) in cells {
            assert_eq!(field.value().unwrap(), value);
            for encoding in [Encoding::Json, Encoding::Cbor] {
                let mut writer = Carrier { encoding, id: None, lines: false }.writer();
                writer.field(&field).unwrap();
                assert_eq!(writer.bytes, encoding.encode(&value).unwrap(), "{field:?}");
            }
        }
    }
}
