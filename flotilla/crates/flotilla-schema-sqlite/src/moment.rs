//! One moment of a store, kept: the state as of a commit, and the log its documents are read from.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
    sync::Arc,
};

use flotilla_schema::{engine::DocumentSource, Cell, ChangeHeader, CreatedAt, Hash, Identity, IndexQuery, KindCode, RecordName, Rows};
use imbl::OrdMap;

use crate::{
    engine_state::{Found, MemoryReading, MemoryState, Placed},
    line::Core,
    record::ResourceId,
    store::{Read, View},
    StoreError, StoreHandle,
};

/// The store as it was when the moment was taken ([`StoreHandle::moment`]): later writes do not move
/// what it reads. Cheap to take and to clone, as the state's maps are shared.
#[derive(Clone)]
pub struct Moment {
    core: Arc<Core>,
    state: MemoryState,
}

/// A record as the state holds it, packed, with its name.
#[derive(Clone)]
pub struct Packed {
    name: Arc<str>,
    placed: Arc<Placed>,
}

impl Packed {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The position of its last write in its home's log.
    pub fn version(&self) -> u64 {
        self.placed.position
    }

    pub fn created(&self) -> Option<CreatedAt> {
        self.placed.created
    }

    /// Its place in the order the store first held its records, across every home.
    pub fn order(&self) -> i64 {
        self.placed.id
    }
}

impl StoreHandle {
    /// The store as of the last write reported done.
    pub fn moment(&self) -> Moment {
        Moment { core: Arc::clone(self.core()), state: self.core().published() }
    }
}

impl DocumentSource for Moment {
    fn documents(&self, hashes: &[Hash]) -> Result<BTreeMap<Hash, Vec<u8>>, String> {
        self.view().documents(hashes).map_err(|error| error.to_string())
    }
}

impl Moment {
    fn view(&self) -> View<'_> {
        View::of(&self.core, &self.state)
    }

    /// A read of the store at this moment.
    pub fn read(&self) -> Read<'_> {
        Read::of(&self.core, self.state.clone())
    }

    /// The state read in place: see [`flotilla_schema::read`].
    pub fn in_place(&self) -> MemoryReading<'_> {
        self.state.reading(self)
    }

    /// The position `home`'s log is held through; 0 for a home not held.
    pub fn through(&self, home: &str) -> u64 {
        self.state.through(home)
    }

    /// Whether a reader finds `placed`, of `kind`: none reads one marked unread.
    fn seen(&self, kind: KindCode, placed: &Placed) -> bool {
        !placed.unread(self.state.schema.codec.closed(kind))
    }

    /// Record `name` of `kind` homed at `home`.
    pub fn packed(&self, kind: KindCode, name: &str, home: &str) -> Option<Packed> {
        let (name, placed) = self.records(kind, home)?.get_key_value(name)?;
        self.seen(kind, placed).then(|| Packed { name: Arc::clone(name), placed: Arc::clone(placed) })
    }

    fn records(&self, kind: KindCode, home: &str) -> Option<&OrdMap<Arc<str>, Arc<Placed>>> {
        self.state.records(home, kind)
    }

    /// The records of `kind` homed at `home` whose names begin with `prefix`, in name order.
    pub fn prefixed<'m>(&'m self, kind: KindCode, prefix: &'m str, home: &str) -> impl Iterator<Item = (&'m str, Packed)> + 'm {
        let records = self
            .records(kind, home)
            .into_iter()
            .flat_map(move |records| records.range::<_, str>((Bound::Included(prefix), Bound::Unbounded)));
        let named = records.take_while(move |(name, _)| name.starts_with(prefix));
        named
            .filter(move |(_, placed)| self.seen(kind, placed))
            .map(|(name, placed)| (&**name, Packed { name: Arc::clone(name), placed: Arc::clone(placed) }))
    }

    /// The position of the last entry of record `name` of `kind` at `home`, one deleted and not yet
    /// expunged among them, with its name as the state holds it.
    pub fn written(&self, kind: KindCode, name: &str, home: &str) -> Option<(Arc<str>, u64)> {
        self.state.written(home, kind, name).map(|(name, position)| (Arc::clone(name), position))
    }

    /// The names of `home`'s records of `kind`, those marked unread among them and those deleted not.
    pub fn names<'m>(&'m self, kind: KindCode, home: &str) -> impl Iterator<Item = &'m Arc<str>> + 'm {
        self.records(kind, home).into_iter().flat_map(|records| records.keys())
    }

    /// The records `query` selects, homed at `home` or at every home, in its index's order, each once.
    pub fn selected<K>(&self, query: &IndexQuery<K>, home: Option<&str>) -> Result<Vec<(RecordName<'_>, Packed)>, StoreError> {
        let kind = query.kind();
        let unknown = || StoreError::UnknownIndex { kind, index: query.index().to_owned() };
        let (at, _) = self.state.schema.plans.find(kind, query.index()).ok_or_else(unknown)?;
        let eq = query.eq()?;
        // Nothing equals a null.
        if eq.contains(&Cell::Null) {
            return Ok(Vec::new());
        }
        let mut seen = BTreeSet::new();
        let ids = self.state.index_rows(kind, at, eq, None).map(|(_, id)| *id).filter(|id| seen.insert(*id));
        let records = ids.filter_map(|id| self.state.identity(ResourceId(id)));
        let here = records.filter(|record| home.is_none_or(|home| record.home == home));
        Ok(here.filter_map(|record| Some((record, self.packed(kind, record.name, record.home)?))).collect())
    }

    /// The rows of `record`, its documents named and not read.
    pub fn bare_rows(&self, record: &Packed) -> Rows {
        record.placed.flat.open()
    }

    /// The rows of `record`, with the documents they name.
    pub fn rows(&self, record: &Packed) -> Result<Rows, StoreError> {
        self.view().rows(&record.placed)
    }

    /// The change that last wrote `record`: why it is as it is.
    pub fn cause(&self, record: &Identity) -> Result<Option<ChangeHeader>, StoreError> {
        match self.state.find(record) {
            Found::Held(placed) => self.view().last_change(ResourceId(placed.id)),
            _ => Ok(None),
        }
    }
}
