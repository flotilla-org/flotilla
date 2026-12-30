use std::{cmp, fmt, hash, str::FromStr};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::{
    Error, Grammar, Kind, Open, Qualifier,
    encoding::{decode_canonical, encode_into},
    text::{below, parts},
};

/// One `kind:value` segment of an address, holding the decoded value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Segment<'a> {
    kind: Kind<'a>,
    value: &'a str,
}

impl<'a> Segment<'a> {
    pub fn kind(self) -> Kind<'a> {
        self.kind
    }

    pub fn value(self) -> &'a str {
        self.value
    }
}

/// The name of a thing by its natural key.
///
/// The canonical text is computed once, when the address is built, and is its identity:
/// equality, ordering and hashing all use it, so ordering matches the byte order a stored prefix
/// scan sees. It is also the address's serde form.
///
/// The plain constructors, [`FromStr`] and serde check the format alone. Those taking a
/// [`Grammar`] check its rules too; a publisher with one wraps `Address` in a type of its own, so
/// that its addresses are only built that way.
#[derive(Clone)]
pub struct Address {
    text: String,
    /// The segments' decoded values. Their kinds are read from the text.
    values: Vec<String>,
    about: Option<String>,
}

impl Address {
    /// A one-segment address.
    pub fn root(kind: Kind<'_>, value: &str) -> Result<Self, Error> {
        Self::root_with(kind, value, &Open)
    }

    /// [`Address::root`] under `grammar`.
    pub fn root_with<G: Grammar>(kind: Kind<'_>, value: &str, grammar: &G) -> Result<Self, G::Error> {
        Self::empty().push(kind, value.to_owned(), grammar)
    }

    /// This address extended by one segment.
    pub fn child(&self, kind: Kind<'_>, value: &str) -> Result<Self, Error> {
        self.child_with(kind, value, &Open)
    }

    /// [`Address::child`] under `grammar`.
    pub fn child_with<G: Grammar>(&self, kind: Kind<'_>, value: &str, grammar: &G) -> Result<Self, G::Error> {
        self.clone().push(kind, value.to_owned(), grammar)
    }

    /// This address qualified by what it is about: `<address>/about:<subject>`. When the subject
    /// is itself an address, pass its canonical text.
    pub fn qualified(&self, subject: &str) -> Result<Self, Error> {
        self.qualified_with(subject, &Open)
    }

    /// [`Address::qualified`] under `grammar`, in the qualifier it writes.
    pub fn qualified_with<G: Grammar>(&self, subject: &str, grammar: &G) -> Result<Self, G::Error> {
        let subject = grammar.held_subject(subject).unwrap_or_else(|| subject.to_owned());
        self.clone().qualify(grammar.qualifier(), subject, grammar)
    }

    /// Parses canonical text under `grammar`. Any other spelling is refused, but for a qualifier
    /// or a subject the grammar holds as another ([`Grammar::held_as`], [`Grammar::held_subject`]).
    pub fn parse_with<G: Grammar>(text: &str, grammar: &G) -> Result<Self, G::Error> {
        let mut address = Self::empty();
        let mut respelled = false;
        for raw in text.split('/') {
            if address.about.is_some() {
                return Err(Error::QualifierNotLast.into());
            }
            let (token, encoded) = raw.split_once(':').ok_or_else(|| Error::MalformedSegment(raw.to_owned()))?;
            let value = decode_canonical(encoded)?;
            address = match Qualifier::read(token) {
                Some(read) => {
                    let held = grammar.held_as(read);
                    let subject = grammar.held_subject(&value);
                    respelled = held != read || subject.is_some();
                    address.qualify(held, subject.unwrap_or(value), grammar)?
                }
                None => address.push(Kind::read(token)?, value, grammar)?,
            };
        }
        grammar.check_whole(&address)?;
        debug_assert!(respelled || address.text == text, "{text} is read as {}", address.text);
        Ok(address)
    }

    /// No segments yet: only ever a step towards an address, never handed out.
    fn empty() -> Self {
        Self { text: String::new(), values: Vec::new(), about: None }
    }

    /// This address, unless it is still [`Address::empty`].
    fn begun(&self) -> Option<&Self> {
        (!self.values.is_empty()).then_some(self)
    }

    fn push<G: Grammar>(mut self, kind: Kind<'_>, value: String, grammar: &G) -> Result<Self, G::Error> {
        if self.about.is_some() {
            return Err(Error::QualifierNotLast.into());
        }
        grammar.may_follow(self.begun(), kind)?;
        not_empty(kind, &value)?;
        grammar.check_value(self.begun(), kind, &value)?;
        self.write(kind.as_str(), &value);
        self.values.push(value);
        Ok(self)
    }

    fn qualify<G: Grammar>(mut self, qualifier: Qualifier, subject: String, grammar: &G) -> Result<Self, G::Error> {
        if self.about.is_some() {
            return Err(Error::QualifierNotLast.into());
        }
        grammar.may_qualify(self.begun(), qualifier)?;
        not_empty(self.begun().ok_or(Error::QualifiesNothing)?.kind(), &subject)?;
        self.write(qualifier.as_str(), &subject);
        self.about = Some(subject);
        Ok(self)
    }

    fn write(&mut self, token: &str, value: &str) {
        if !self.text.is_empty() {
            self.text.push('/');
        }
        self.text.push_str(token);
        self.text.push(':');
        encode_into(value, &mut self.text);
    }

    /// The segments in order, a qualifier left out.
    pub fn segments(&self) -> Vec<Segment<'_>> {
        // The values come first in the zip, so it ends before reading a qualifier as a kind.
        let kinds = parts(&self.text).map(|(token, _)| Kind::read(token).expect("a checked kind"));
        self.values.iter().zip(kinds).map(|(value, kind)| Segment { kind, value }).collect()
    }

    /// The kind of the last segment: what this address names.
    pub fn kind(&self) -> Kind<'_> {
        let token = parts(&self.text).nth(self.values.len() - 1).expect("an address has at least one segment").0;
        Kind::read(token).expect("a checked kind")
    }

    /// The value of the last segment.
    pub fn name(&self) -> &str {
        self.values.last().expect("an address has at least one segment")
    }

    /// The value of the first segment of `kind`, if the address has one.
    pub fn get(&self, kind: Kind<'_>) -> Option<&str> {
        let position = parts(&self.text).take(self.values.len()).position(|(token, _)| token == kind.as_str())?;
        Some(&self.values[position])
    }

    /// What the address's qualifier says it is about, decoded.
    pub fn about(&self) -> Option<&str> {
        self.about.as_deref()
    }

    /// The canonical text.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The bytes it has on the heap, spare room included.
    pub fn heap_bytes(&self) -> usize {
        let values = self.values.capacity() * size_of::<String>() + self.values.iter().map(String::capacity).sum::<usize>();
        self.text.capacity() + values + self.about.as_ref().map_or(0, String::capacity)
    }

    /// The address one segment up, or `None` at a root. A qualifier goes with the segment it
    /// qualifies.
    pub fn parent(&self) -> Option<Self> {
        let count = self.values.len().checked_sub(1).filter(|count| *count > 0)?;
        // No canonical value holds a bare `/`, so the parent's text ends at the `/` before the
        // last segment, itself before any qualifier's.
        let (end, _) = self.text.match_indices('/').nth(count - 1)?;
        Some(Self { text: self.text[..end].to_owned(), values: self.values[..count].to_vec(), about: None })
    }

    /// Whether this address is `prefix` or lies under it, on segment boundaries:
    /// `…/convoy:demo2` is not under `…/convoy:demo`.
    pub fn is_under(&self, prefix: &Address) -> bool {
        below(&self.text, &prefix.text).is_some()
    }

    /// Byte-wise bounds `[low, high)` that select, in canonical text, exactly the addresses
    /// strictly under this one. Together with equality to this address they give the stored
    /// prefix query `= P OR (>= P/ AND < P0)`, sound because `0` is the byte after `/` and no
    /// canonical value contains a bare `/`.
    pub fn descendant_bounds(&self) -> (String, String) {
        (format!("{}/", self.text), format!("{}0", self.text))
    }
}

fn not_empty(kind: Kind<'_>, value: &str) -> Result<(), Error> {
    if value.is_empty() {
        return Err(Error::InvalidValue { kind: kind.to_string(), value: String::new(), reason: "a segment value is non-empty" });
    }
    Ok(())
}

impl FromStr for Address {
    type Err = Error;

    /// Parses canonical text, checking the format alone.
    fn from_str(text: &str) -> Result<Self, Error> {
        Self::parse_with(text, &Open)
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Address({})", self.text)
    }
}

impl PartialEq for Address {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl Eq for Address {}

impl hash::Hash for Address {
    fn hash<H: hash::Hasher>(&self, state: &mut H) {
        self.text.hash(state);
    }
}

impl PartialOrd for Address {
    fn partial_cmp(&self, other: &Self) -> Option<cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Address {
    fn cmp(&self, other: &Self) -> cmp::Ordering {
        self.text.cmp(&other.text)
    }
}

impl Serialize for Address {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text)
    }
}

impl<'de> Deserialize<'de> for Address {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?.parse().map_err(de::Error::custom)
    }
}
