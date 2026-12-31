//! Reading the state in memory in place ([`EngineRead`]): a record is lent as it is held, and an
//! index is walked by looking up each next key, so nothing is copied and nothing is allocated.

use std::{collections::BTreeSet, iter, ops::Bound};

use flotilla_schema::{
    engine::DocumentSource,
    read::{EngineRead, HeldRecord, RowCells},
    reads::{self, ReadShape},
    By, Cell, CreatedAt, EqCells, Hash, KindCode, ReadError, RecordName, Rows,
};

use super::{
    flat::FlatRow,
    memory::{Before, Found, IndexRow, IndexRows, MemoryState, Placed},
    seek::{first_from, last_within},
};
use crate::{index::IndexKey, record::ResourceId};

/// [`MemoryState`], with where its documents' bytes are.
pub struct MemoryReading<'a> {
    state: &'a MemoryState,
    documents: &'a dyn DocumentSource,
}

impl MemoryState {
    /// The state read in place, its documents read from `documents`.
    pub fn reading<'a>(&'a self, documents: &'a dyn DocumentSource) -> MemoryReading<'a> {
        MemoryReading { state: self, documents }
    }
}

/// A record as the state holds it.
#[derive(Clone, Copy)]
pub struct MemoryHeld<'s> {
    name: RecordName<'s>,
    placed: &'s Placed,
}

impl HeldRecord for MemoryHeld<'_> {
    fn name(&self) -> RecordName<'_> {
        self.name
    }

    fn created(&self) -> Result<Option<CreatedAt>, ReadError> {
        Ok(self.placed.created)
    }

    fn made_by(&self) -> Result<By, ReadError> {
        Ok(self.placed.flat.made_by())
    }

    fn version(&self) -> Result<u64, ReadError> {
        Ok(self.placed.position)
    }

    fn table(&self, table: usize) -> Result<impl Iterator<Item = impl RowCells<'_>>, ReadError> {
        Ok(self.placed.flat.rows(table))
    }
}

impl<'s> MemoryHeld<'s> {
    /// `placed`, a record of no state, as one named `name`.
    pub(crate) fn of(name: RecordName<'s>, placed: &'s Placed) -> Self {
        Self { name, placed }
    }

    /// Its name, for as long as the state it is held by.
    pub fn named(&self) -> RecordName<'s> {
        self.name
    }

    /// Its local id, which finds it again in the same state: [`MemoryReading::by_id`].
    pub fn id(&self) -> i64 {
        self.placed.id
    }

    /// The position of its last write.
    pub fn position(&self) -> u64 {
        self.placed.position
    }

    /// The rows of the kind's table `table`, in key order, for as long as the state holds them.
    pub fn rows(&self, table: usize) -> impl Iterator<Item = FlatRow<'s>> + use<'s> {
        self.placed.flat.rows(table)
    }
}

/// A record as it was before an entry of its log: [`MemoryReading::before`].
pub enum Earlier<'s> {
    Held(MemoryHeld<'s>),
    Absent,
    /// The entry is older than those whose records are kept.
    Unknown,
}

impl<'a> MemoryReading<'a> {
    /// The held record of local id `id`.
    pub fn by_id(&self, id: i64) -> Option<MemoryHeld<'a>> {
        let (name, placed) = self.state.placed(ResourceId(id))?;
        Some(MemoryHeld { name, placed })
    }

    /// The held record of that name.
    pub fn lookup(&self, record: RecordName<'_>) -> Option<MemoryHeld<'a>> {
        match self.state.find(record) {
            Found::Held(placed) => self.by_id(placed.id),
            _ => None,
        }
    }

    /// The homes whose records are held.
    pub fn homes(&self) -> impl Iterator<Item = &'a str> + use<'a> {
        self.state.log_names().map(|log| &**log)
    }

    /// `held` in its row form, with the documents it names.
    pub fn rows_of(&self, held: &MemoryHeld<'_>) -> Result<Rows, ReadError> {
        let mut named = BTreeSet::new();
        held.placed.flat.documents(&mut named);
        let mut rows = held.placed.flat.open();
        if !named.is_empty() {
            rows.objects = self.documents.documents(&named.into_iter().collect::<Vec<_>>()).map_err(ReadError::storage)?;
        }
        Ok(rows)
    }

    /// Every held record of `kind`, by home and then name, from the home and name `from` on.
    pub fn every<'q>(&self, kind: KindCode, from: Option<(&'q str, &'q str)>) -> impl Iterator<Item = MemoryHeld<'a>> + use<'a, 'q> {
        let state = self.state;
        let logs = state.log_names().filter(move |log| from.is_none_or(|(home, _)| &***log >= home));
        logs.flat_map(move |log| {
            let from = match from {
                Some((home, name)) if home == &**log => Bound::Included(name),
                _ => Bound::Unbounded,
            };
            state.named_from(log, kind, from).map(|(name, placed)| MemoryHeld { name, placed })
        })
    }

    /// Every held record of `kind` whose name begins with `prefix`, at every home.
    pub fn prefixed<'q>(&self, kind: KindCode, prefix: &'q str) -> impl Iterator<Item = MemoryHeld<'a>> + use<'a, 'q> {
        let state = self.state;
        let named = state.log_names().flat_map(move |log| {
            state.named_from(log, kind, Bound::Included(prefix)).take_while(move |(name, _)| name.name.starts_with(prefix))
        });
        named.map(|(name, placed)| MemoryHeld { name, placed })
    }

    /// Whether a reader finds `held` unread: its home wrote a part of it this build does not declare.
    pub fn unread(&self, held: &MemoryHeld<'_>) -> bool {
        self.state.unread(held.name.kind, held.placed)
    }

    /// The record of `kind` that the entry at `position` of `home`'s log is about, as it was before
    /// that entry.
    pub fn before(&self, kind: KindCode, home: &str, position: u64) -> Earlier<'a> {
        match self.state.before(home, position) {
            Before::Held(name, placed) => {
                let home = self.homes().find(|log| *log == home).expect("a log with an entry");
                Earlier::Held(MemoryHeld { name: RecordName { kind, name, home }, placed })
            }
            Before::Absent => Earlier::Absent,
            Before::Unknown => Earlier::Unknown,
        }
    }

    fn known(&self, kind: KindCode) -> Result<&str, ReadError> {
        self.state.schema.codec.name(kind).ok_or_else(|| ReadError::storage(format!("kind {kind} is not known")))
    }

    /// The record `id` is; none while it is marked unread, as no reader reads those.
    fn held(&self, id: i64) -> Option<MemoryHeld<'_>> {
        self.by_id(id).filter(|held| !self.unread(held))
    }
}

impl EngineRead for MemoryReading<'_> {
    type Held<'s>
        = MemoryHeld<'s>
    where
        Self: 's;

    fn find(&self, record: RecordName<'_>) -> Result<Option<MemoryHeld<'_>>, ReadError> {
        let named = self.known(record.kind)?;
        reads::read(named, ReadShape::Keyed);
        let held = match self.state.find(record) {
            Found::Held(placed) => self.held(placed.id),
            _ => None,
        };
        reads::rows(named, usize::from(held.is_some()));
        Ok(held)
    }

    fn copies<'s>(&'s self, kind: KindCode, name: &'s str) -> Result<impl Iterator<Item = Result<MemoryHeld<'s>, ReadError>>, ReadError> {
        let named = self.known(kind)?;
        reads::read(named, ReadShape::Keyed);
        let mut last = None;
        Ok(iter::from_fn(move || loop {
            let log = self.state.next_log(last)?;
            last = Some(log);
            if let Found::Held(placed) = self.state.find_at(log, kind, name) {
                if let Some(held) = self.held(placed.id) {
                    reads::rows(named, 1);
                    return Some(Ok(held));
                }
            }
        }))
    }

    fn prefixed_of<'s>(
        &'s self,
        kind: KindCode,
        prefix: &'s str,
        home: &'s str,
    ) -> Result<impl Iterator<Item = Result<MemoryHeld<'s>, ReadError>>, ReadError> {
        let named = self.known(kind)?;
        reads::read(named, if prefix.is_empty() { ReadShape::WholeKind } else { ReadShape::Index });
        let records = self.state.records(home, kind);
        let mut last: Option<&str> = None;
        Ok(iter::from_fn(move || loop {
            let (name, placed) = match last {
                None => first_from(records?, |name| **name < *prefix)?,
                Some(last) => first_from(records?, |name| **name <= *last)?,
            };
            if !name.starts_with(prefix) {
                return None;
            }
            last = Some(name);
            if let Some(held) = self.held(placed.id) {
                reads::rows(named, 1);
                return Some(Ok(held));
            }
        }))
    }

    fn indexed<'s>(
        &'s self,
        kind: KindCode,
        index: &str,
        eq: EqCells<'s>,
        down: bool,
    ) -> Result<impl Iterator<Item = Result<MemoryHeld<'s>, ReadError>>, ReadError> {
        let named = self.known(kind)?;
        let unknown = || ReadError::storage(format!("kind {kind} has no index {index} of these columns"));
        let (at, plan) = self.state.schema.plans.find(kind, index).ok_or_else(unknown)?;
        // A leading part of an index's `eq` columns reads it through that prefix.
        if eq.cells().is_empty() && plan.eq > 0 || eq.cells().len() > plan.eq {
            return Err(unknown());
        }
        reads::read(named, ReadShape::Index);
        // An index holds no row under a null: nothing equals one.
        let rows = self.state.index(kind).filter(|_| !eq.cells().contains(&Cell::Null));
        Ok(IndexWalk { rows, at, eq, down, last: None }.filter_map(move |id| {
            let held = self.held(id)?;
            reads::rows(named, 1);
            Some(Ok(held))
        }))
    }

    fn undeclared_of(&self, kind: KindCode) -> Result<impl Iterator<Item = Result<MemoryHeld<'_>, ReadError>>, ReadError> {
        let named = self.known(kind)?;
        reads::read(named, ReadShape::Index);
        let ids = self.state.undeclared(kind);
        let mut last = 0;
        Ok(iter::from_fn(move || loop {
            last = *first_from(ids?, |id| *id <= last)?;
            if let Some(held) = self.held(last) {
                reads::rows(named, 1);
                return Some(Ok(held));
            }
        }))
    }

    fn holds_any_of(&self, kind: KindCode, home: &str) -> Result<bool, ReadError> {
        reads::read(self.known(kind)?, ReadShape::Keyed);
        Ok(self.state.holds_any(home, kind))
    }

    fn document(&self, hash: Hash) -> Result<Option<Vec<u8>>, ReadError> {
        Ok(self.documents.documents(&[hash]).map_err(ReadError::storage)?.remove(&hash))
    }
}

/// The ids of the rows of index `at` under `eq`, in key order, or from the last when `down`.
struct IndexWalk<'s> {
    rows: Option<&'s IndexRows>,
    at: usize,
    eq: EqCells<'s>,
    down: bool,
    last: Option<&'s IndexRow>,
}

impl Iterator for IndexWalk<'_> {
    type Item = i64;

    fn next(&mut self) -> Option<i64> {
        let under = |key: &IndexKey| key.against(self.at, self.eq.cells());
        let next = match (self.last, self.down) {
            (None, false) => first_from(self.rows?, |(key, _)| under(key).is_lt()),
            (Some(last), false) => first_from(self.rows?, |row| row <= last),
            (None, true) => last_within(self.rows?, |(key, _)| under(key).is_le()),
            (Some(last), true) => last_within(self.rows?, |row| row < last),
        };
        // Past the last, it stays there.
        self.rows = self.rows.filter(|_| next.is_some_and(|(key, _)| under(key).is_eq()));
        self.rows?;
        self.last = next;
        next.map(|(_, id)| *id)
    }
}
