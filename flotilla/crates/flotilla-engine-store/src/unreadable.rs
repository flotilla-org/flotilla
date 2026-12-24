//! A record this build cannot decode, kept as its rows (#5339): known to be there and unreadable,
//! never absent. Worked out at each load and each entry, and never stored or sent: whether a
//! record reads depends on the build reading it.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_schema::{ChangeHeader, CreatedAt, DecodeError, Identity, Kind, Row, Rows, TableSet, Value};
use flotilla_schema_sqlite::{Loaded, ResourceId, StoreError, Write};

use crate::views::Found;

/// A record held as rows because this build cannot decode them. The next entry is applied to the
/// rows and decoded again, so it reads as soon as it can.
#[derive(Clone, Debug)]
pub struct Unreadable {
    pub identity: Identity,
    /// Its kind's name, as a person reads it.
    pub kind: String,
    pub version: u64,
    pub created_at: CreatedAt,
    pub cause: Option<Arc<ChangeHeader>>,
    /// The first part that did not decode.
    pub reason: DecodeError,
    /// Its text columns that do read, by name.
    pub texts: BTreeMap<String, String>,
    /// Each set of texts it holds in a child table, by field.
    pub sets: BTreeMap<String, BTreeSet<String>>,
    pub(crate) rows: Rows,
    pub(crate) arrival: u64,
    /// Its keys in its kind's declared indexes, which read the rows: a query that would have
    /// selected the record finds it.
    pub(crate) keys: Arc<[(usize, Vec<Value>)]>,
    /// Whether its home wrote a part this build does not declare, which outlasts its decoding.
    pub(crate) unread: bool,
}

impl Unreadable {
    /// The refusal of a read that needs it.
    pub fn error(&self) -> StoreError {
        StoreError::Unreadable { kind: self.kind.clone(), identity: Box::new(self.identity.clone()), reason: Box::new(self.reason.clone()) }
    }

    /// Column `name` of its own row, as stored: `K` is its kind. What did not decode is still here,
    /// so a reader compares a value and never takes one for what it stands for.
    pub fn column<K: Kind>(&self, name: &str) -> Option<&Value> {
        let at = K::table_set().tables[0].columns.iter().position(|column| column.name == name)?;
        self.rows.tables.first()?.first()?.values.get(at)
    }

    /// Text column `name` of its own row, interned or not; none where it is null.
    pub fn text<K: Kind>(&self, name: &str) -> Option<&str> {
        text_of(self.column::<K>(name)?)
    }

    /// The rows of its child table for field `field`.
    pub fn children<K: Kind>(&self, field: &str) -> &[Row] {
        let at = K::table_set().tables.iter().position(|table| table.parent == Some(0) && table.field == field);
        at.and_then(|at| self.rows.tables.get(at)).map_or(&[], Vec::as_slice)
    }

    /// The bytes of its frozen column `name`.
    pub fn frozen<K: Kind>(&self, name: &str) -> Option<&[u8]> {
        match self.column::<K>(name)? {
            Value::Object(hash) => self.rows.objects.get(hash).map(Vec::as_slice),
            _ => None,
        }
    }
}

fn text_of(value: &Value) -> Option<&str> {
    match value {
        Value::Text(text) | Value::Str(text) => Some(text),
        Value::Ref(referred) => Some(&referred.name),
        _ => None,
    }
}

/// The text columns of `rows`' own row in `set`, a reference as the name it holds, without the one `reason` names, which is not
/// known.
pub(crate) fn texts(set: &TableSet, rows: &Rows, reason: &DecodeError) -> BTreeMap<String, String> {
    let Some(row) = rows.tables.first().and_then(|table| table.first()) else { return BTreeMap::new() };
    let columns = set.tables[0].columns.iter().zip(&row.values);
    columns
        .filter(|(column, _)| reason.column() != Some(column.name.as_str()))
        .filter_map(|(column, value)| Some((column.name.clone(), text_of(value)?.to_owned())))
        .collect()
}

/// The texts of each child table of `rows` in `set` that holds one text a row, by its field.
pub(crate) fn sets(set: &TableSet, rows: &Rows) -> BTreeMap<String, BTreeSet<String>> {
    let children = set.tables.iter().zip(&rows.tables).filter(|(table, _)| table.parent == Some(0));
    children
        .map(|(table, rows)| {
            let texts = rows.iter().filter_map(|row| match row.values.as_slice() {
                [value] => text_of(value),
                [] => row.key.last().and_then(text_of),
                _ => None,
            });
            (table.field.clone(), texts.map(str::to_owned).collect())
        })
        .collect()
}

/// A record a write read: decoded, or kept as its rows where this build cannot decode it.
#[derive(Debug)]
pub enum Kept<K> {
    Read(Loaded<K>),
    Unreadable(Box<Unreadable>),
}

/// Resource `id` as `write` holds it, for a check that visits several: one that does not decode is
/// handed over as its rows, so the check decides from them whether it concerns that record.
pub fn kept<K: Kind>(write: &mut Write<'_>, id: ResourceId) -> Result<Option<Kept<K>>, StoreError> {
    let (kind, identity, reason) = match write.load::<K>(id) {
        Ok(loaded) => return Ok(loaded.map(Kept::Read)),
        Err(StoreError::Unreadable { kind, identity, reason }) => (kind, *identity, *reason),
        Err(error) => return Err(error),
    };
    let Some(snapshot) = write.load_snapshot(id)? else { return Ok(None) };
    Ok(Some(Kept::Unreadable(Box::new(Unreadable {
        identity,
        kind,
        version: snapshot.version,
        created_at: snapshot.created_at.unwrap_or(CreatedAt(0)),
        cause: snapshot.cause.map(Arc::new),
        texts: texts(&K::table_set(), &snapshot.rows, &reason),
        sets: sets(&K::table_set(), &snapshot.rows),
        reason,
        rows: snapshot.rows,
        arrival: 0,
        keys: Arc::from(Vec::new()),
        unread: snapshot.unread,
    }))))
}

/// The records a read of several selected: those that decode, and those held unreadable, which a
/// reader deciding on what is absent must not leave out.
#[derive(Clone, Debug)]
pub struct Selected<T> {
    pub found: Vec<T>,
    pub unreadable: Vec<Arc<Unreadable>>,
}

impl<T> Selected<T> {
    /// Every record selected, refused while one of them is unreadable.
    pub fn whole(self) -> Result<Vec<T>, StoreError> {
        match self.unreadable.first() {
            Some(unreadable) => Err(unreadable.error()),
            None => Ok(self.found),
        }
    }

    /// Whether nothing was selected: a record that does not read is still there.
    pub fn is_empty(&self) -> bool {
        self.found.is_empty() && self.unreadable.is_empty()
    }

    /// The records selected, refused while one that is unreadable `concerns` the reader.
    pub fn unless(self, concerns: impl Fn(&Unreadable) -> bool) -> Result<Vec<T>, StoreError> {
        match self.unreadable.iter().find(|held| concerns(held)) {
            Some(unreadable) => Err(unreadable.error()),
            None => Ok(self.found),
        }
    }

    /// Adds what another read selected.
    pub fn extend(&mut self, other: Self) {
        self.found.extend(other.found);
        self.unreadable.extend(other.unreadable);
    }
}

impl<K> Selected<Found<K>> {
    /// One name's copies at several homes, for a reader that takes `home`'s and else another's. While
    /// `home` holds none that reads, one unreadable may be the copy it would take, and refuses.
    pub fn resolving(self, home: &str) -> Result<Vec<Found<K>>, StoreError> {
        match self.found.iter().any(|copy| *copy.home == *home) {
            true => Ok(self.found),
            false => self.whole(),
        }
    }
}

impl<T> Default for Selected<T> {
    fn default() -> Self {
        Self { found: Vec::new(), unreadable: Vec::new() }
    }
}

/// Several reads' selections as one.
impl<T> FromIterator<Selected<T>> for Selected<T> {
    fn from_iter<I: IntoIterator<Item = Selected<T>>>(reads: I) -> Self {
        reads.into_iter().fold(Self::default(), |mut all, read| {
            all.extend(read);
            all
        })
    }
}
