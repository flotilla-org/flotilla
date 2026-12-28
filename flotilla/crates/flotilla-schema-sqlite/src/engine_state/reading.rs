//! Reading the state in memory in place ([`EngineRead`]): a record is lent as it is held, and an
//! index is walked by looking up each next key, so nothing is copied and nothing is allocated.

use std::iter;

use flotilla_schema::{
    engine::DocumentSource,
    read::{EngineRead, HeldRecord, RowCells},
    reads::{self, ReadShape},
    Cell, CreatedAt, EqCells, Hash, KindCode, ReadError, RecordName,
};
use imbl::OrdSet;

use super::{
    memory::{Found, IndexRow, MemoryState, Placed},
    seek::first_from,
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
    /// Whether its kind refuses what this build would leave out of a record.
    closed: bool,
}

impl HeldRecord for MemoryHeld<'_> {
    fn name(&self) -> RecordName<'_> {
        self.name
    }

    fn created(&self) -> Result<Option<CreatedAt>, ReadError> {
        Ok(self.placed.created)
    }

    fn unread(&self) -> Result<bool, ReadError> {
        Ok(self.placed.unread(self.closed))
    }

    fn table(&self, table: usize) -> Result<impl Iterator<Item = impl RowCells<'_>>, ReadError> {
        Ok(self.placed.flat.rows(table))
    }
}

impl MemoryReading<'_> {
    fn known(&self, kind: KindCode) -> Result<&str, ReadError> {
        self.state.schema.codec.name(kind).ok_or_else(|| ReadError::storage(format!("kind {kind} is not known")))
    }

    fn held(&self, id: i64) -> Option<MemoryHeld<'_>> {
        let (name, placed) = self.state.placed(ResourceId(id))?;
        Some(MemoryHeld { name, placed, closed: self.state.schema.codec.closed(name.kind) })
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
                reads::rows(named, 1);
                return self.held(placed.id).map(Ok);
            }
        }))
    }

    fn indexed<'s>(
        &'s self,
        kind: KindCode,
        index: &str,
        eq: EqCells<'s>,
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
        Ok(IndexWalk { rows, at, eq, last: None }.filter_map(move |id| {
            reads::rows(named, 1);
            self.held(id).map(Ok)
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

/// The ids of the rows of index `at` under `eq`, in key order.
struct IndexWalk<'s> {
    rows: Option<&'s OrdSet<IndexRow>>,
    at: usize,
    eq: EqCells<'s>,
    last: Option<&'s IndexRow>,
}

impl Iterator for IndexWalk<'_> {
    type Item = i64;

    fn next(&mut self) -> Option<i64> {
        let under = |key: &IndexKey| key.against(self.at, self.eq.cells());
        let next = match self.last {
            None => first_from(self.rows?, |(key, _)| under(key).is_lt()),
            Some(last) => first_from(self.rows?, |row| row <= last),
        };
        // Past the last, it stays there.
        self.rows = self.rows.filter(|_| next.is_some_and(|(key, _)| under(key).is_eq()));
        self.rows?;
        self.last = next;
        next.map(|(_, id)| *id)
    }
}
