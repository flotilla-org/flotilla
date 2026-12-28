//! The state in memory: each log's records as rows moved by the same lowering the store's tables
//! are moved by ([`Lowering`]). Rows name documents by hash; the bytes stay in the log.
//!
//! The state is made of persistent maps, so a clone costs a handful of reference counts whatever it
//! holds: a write works on a clone, a savepoint is a clone, and a reader keeps the clone it took
//! while later writes move on.

use std::{
    collections::BTreeSet,
    ops::Bound,
    sync::{Arc, OnceLock},
};

use flotilla_schema::{
    engine::{DocumentSource, EngineState, Entry, SnapshotPart, StateError, StateRecord, Why},
    Cause, ChangeHeader, CreatedAt, Event, Hash, Identity, KindCode, KindRegistry, Row, Value,
};
use imbl::{OrdMap, OrdSet};

use super::codec::{row_documents, Codec, Held, RecordExtras};
use crate::{
    checks::check_rows,
    error::{Malformed, StoreError},
    index::{Keys, Plans},
    memory::{Lowered, Lowering},
    record::ResourceId,
};

/// Changes kept per log for the entries that name them; an older one is read from the log.
const CHANGES_KEPT: usize = 1024;

/// What every clone of a state shares: how it reads each kind.
pub(crate) struct Schema {
    pub codec: Codec,
    lowering: Lowering,
    pub plans: Plans,
}

/// The engine's state held in memory.
#[derive(Clone)]
pub struct MemoryState {
    pub(crate) schema: Arc<Schema>,
    /// The log this host writes, whose changes are also kept by the records they name.
    own: Option<Arc<str>>,
    logs: OrdMap<Arc<str>, LogState>,
    /// Each held or deleted record by its local id.
    ids: OrdMap<i64, Arc<Identity>>,
    next_id: i64,
    /// Each kind's index rows: which index, its key, and the record.
    indexes: OrdMap<KindCode, OrdSet<IndexRow>>,
    /// How many held records' rows name each record.
    references: OrdMap<Identity, usize>,
}

pub(crate) type IndexRow = (usize, Vec<Value>, i64);

#[derive(Clone, Default)]
struct LogState {
    position: u64,
    kinds: OrdMap<KindCode, KindState>,
    /// Parts of kinds this build does not know, as the snapshot it was restored from held them.
    unknown: OrdMap<String, Arc<Vec<u8>>>,
    /// Its newest changes, by position.
    changes: OrdMap<u64, Arc<ChangeHeader>>,
    /// The newest change naming each record; kept for this host's own log.
    naming: OrdMap<Identity, Arc<ChangeHeader>>,
}

#[derive(Clone, Default)]
struct KindState {
    records: OrdMap<Arc<str>, Arc<Placed>>,
    /// Deleted and not yet expunged.
    deleted: OrdMap<Arc<str>, Gone>,
    /// The ids of both, in the order the store first held them.
    ids: OrdSet<i64>,
}

/// A held record, with its place in the state.
pub(crate) struct Placed {
    pub held: Held,
    pub id: i64,
    /// The position of the change that last wrote it, once known: a snapshot does not say.
    pub change: OnceLock<u64>,
    keys: Keys,
}

/// A deleted record: its delete's position, and its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Gone {
    pub position: u64,
    pub id: i64,
}

/// Whether a named record is held, deleted or neither.
pub(crate) enum Found<'a> {
    Held(&'a Arc<Placed>),
    Gone(Gone),
    Unknown,
}

impl Found<'_> {
    pub(crate) fn id(&self) -> Option<ResourceId> {
        match self {
            Found::Held(placed) => Some(ResourceId(placed.id)),
            Found::Gone(gone) => Some(ResourceId(gone.id)),
            Found::Unknown => None,
        }
    }

    /// The position of the record's last entry; 0 when it has none.
    pub(crate) fn position(&self) -> u64 {
        match self {
            Found::Held(placed) => placed.held.record.position,
            Found::Gone(gone) => gone.position,
            Found::Unknown => 0,
        }
    }
}

/// The records `placed`'s rows name.
fn referenced(placed: &Placed) -> impl Iterator<Item = &Identity> {
    let rows = placed.held.record.rows.tables.iter().flatten();
    rows.flat_map(|Row { key, values }| key.iter().chain(values)).filter_map(|value| match value {
        Value::Ref(identity) => Some(identity),
        _ => None,
    })
}

impl MemoryState {
    pub fn new(kinds: &KindRegistry) -> MemoryState {
        let codec = Codec::new(kinds);
        let lowering = Lowering::over(Arc::clone(codec.tables()));
        MemoryState {
            schema: Arc::new(Schema { codec, lowering, plans: Plans::of(kinds) }),
            own: None,
            logs: OrdMap::new(),
            ids: OrdMap::new(),
            next_id: 1,
            indexes: OrdMap::new(),
            references: OrdMap::new(),
        }
    }

    /// The state of a store writing `home`'s log.
    pub(crate) fn written_by(kinds: &KindRegistry, home: &str) -> MemoryState {
        MemoryState { own: Some(Arc::from(home)), ..MemoryState::new(kinds) }
    }

    /// The position `log` is held through; 0 for one not held.
    pub(crate) fn through(&self, log: &str) -> u64 {
        self.logs.get(log).map_or(0, |log| log.position)
    }

    pub(crate) fn log_names(&self) -> impl Iterator<Item = &Arc<str>> {
        self.logs.keys()
    }

    fn kind(&self, log: &str, kind: KindCode) -> Option<&KindState> {
        self.logs.get(log)?.kinds.get(&kind)
    }

    pub(crate) fn find(&self, identity: &Identity) -> Found<'_> {
        self.find_at(&identity.home, identity.kind, &identity.name)
    }

    pub(crate) fn find_at(&self, home: &str, kind: KindCode, name: &str) -> Found<'_> {
        let Some(kind) = self.kind(home, kind) else { return Found::Unknown };
        match (kind.records.get(name), kind.deleted.get(name)) {
            (Some(placed), _) => Found::Held(placed),
            (None, Some(gone)) => Found::Gone(*gone),
            (None, None) => Found::Unknown,
        }
    }

    pub(crate) fn identity(&self, id: ResourceId) -> Option<&Arc<Identity>> {
        self.ids.get(&id.0)
    }

    /// The held record `id` is, with its identity.
    pub(crate) fn placed(&self, id: ResourceId) -> Option<(&Arc<Identity>, &Arc<Placed>)> {
        let identity = self.identity(id)?;
        match self.find(identity) {
            Found::Held(placed) => Some((identity, placed)),
            _ => None,
        }
    }

    /// Whether a record of `home` breaks a rule of its table here, as one does that an earlier build
    /// wrote without the columns it did not know.
    pub(crate) fn lacks(&self, home: &str, kinds: &KindRegistry) -> bool {
        self.logs.get(home).into_iter().flat_map(|log| &log.kinds).any(|(kind, state)| {
            let set = kinds.get(*kind);
            state
                .records
                .values()
                .any(|placed| !placed.held.marked && set.is_some_and(|set| check_rows(set, &placed.held.record.rows).is_err()))
        })
    }

    /// The record `name` as held, and a deleted one's position.
    pub(crate) fn held(&self, home: &str, kind: KindCode, name: &str) -> Option<&Held> {
        self.kind(home, kind)?.records.get(name).map(|placed| &placed.held)
    }

    pub(crate) fn gone(&self, home: &str, kind: KindCode, name: &str) -> Option<u64> {
        self.kind(home, kind)?.deleted.get(name).map(|gone| gone.position)
    }

    /// Every record `home` holds, deleted ones included.
    pub(crate) fn names<'a>(&'a self, home: &str) -> impl Iterator<Item = (KindCode, String)> + 'a {
        let kinds = self.logs.get(home).into_iter().flat_map(|log| &log.kinds);
        kinds.flat_map(|(kind, state)| state.records.keys().chain(state.deleted.keys()).map(|name| (*kind, name.to_string())))
    }

    pub(crate) fn is_referenced(&self, identity: &Identity) -> bool {
        self.references.contains_key(identity)
    }

    /// Up to `limit` ids of `home`'s records of `kind` after `after`, held or deleted.
    pub(crate) fn ids_after(&self, home: &str, kind: KindCode, after: Option<ResourceId>, limit: usize) -> Vec<ResourceId> {
        let from = after.map_or(Bound::Unbounded, |id| Bound::Excluded(id.0));
        let ids = self.kind(home, kind).map(|kind| kind.ids.range((from, Bound::Unbounded)).take(limit).map(|id| ResourceId(*id)));
        ids.map(Iterator::collect).unwrap_or_default()
    }

    /// The rows of `kind`'s index `at` whose key begins with `eq`, after `after`, in key order.
    pub(crate) fn index_rows<'a>(
        &'a self,
        kind: KindCode,
        at: usize,
        eq: &'a [Value],
        after: Option<IndexRow>,
    ) -> impl Iterator<Item = &'a IndexRow> + 'a {
        let from = after.map_or_else(|| Bound::Included((at, eq.to_vec(), i64::MIN)), Bound::Excluded);
        let rows = self.indexes.get(&kind).map(|rows| rows.range((from, Bound::Unbounded)));
        rows.into_iter().flatten().take_while(move |(index, key, _)| *index == at && key.starts_with(eq))
    }

    /// The change at `seq` of `log`, when it is one of its newest.
    pub(crate) fn recent_change(&self, log: &str, seq: u64) -> Option<&Arc<ChangeHeader>> {
        self.logs.get(log)?.changes.get(&seq)
    }

    /// The newest change of this host's own naming `record`.
    pub(crate) fn naming(&self, record: &Identity) -> Option<&Arc<ChangeHeader>> {
        self.logs.get(self.own.as_deref()?)?.naming.get(record)
    }

    /// Keeps `change` for the entries that name it.
    pub(crate) fn note_change(&mut self, change: Arc<ChangeHeader>) {
        let own = self.own.as_deref() == Some(change.home.as_str());
        let log = self.log_mut(&change.home);
        if own {
            for item in &change.items {
                if log.naming.get(&item.record).is_none_or(|held| held.seq < change.seq) {
                    log.naming.insert(item.record.clone(), Arc::clone(&change));
                }
            }
        }
        log.changes.insert(change.seq, change);
        if log.changes.len() > CHANGES_KEPT {
            if let Some(oldest) = log.changes.get_min().map(|(seq, _)| *seq) {
                log.changes.remove(&oldest);
            }
        }
    }

    fn log_mut(&mut self, log: &str) -> &mut LogState {
        if !self.logs.contains_key(log) {
            self.logs.insert(Arc::from(log), LogState::default());
        }
        self.logs.get_mut(log).expect("a log just held")
    }

    /// Holds `log`, empty, if it is not held yet.
    pub(crate) fn hold_log(&mut self, log: &str) {
        self.log_mut(log);
    }

    /// Drops everything held of `log`.
    pub(crate) fn forget_log(&mut self, log: &str) -> Result<(), StateError> {
        self.install(log, 0, &[])?;
        self.logs.remove(log);
        Ok(())
    }

    fn take_id(&mut self, identity: Identity) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        self.ids.insert(id, Arc::new(identity));
        id
    }

    /// Places `held`, replacing the record of its name; `change` is the change that last wrote it.
    fn place(&mut self, home: &str, held: Held, change: Option<u64>) {
        let (kind, name) = (held.record.kind, Arc::<str>::from(held.record.name.as_str()));
        let id = match self.find_at(home, kind, &name).id() {
            Some(id) => id.0,
            None => self.take_id(Identity { kind, name: name.to_string(), home: home.to_owned() }),
        };
        self.unplace(home, kind, &name);
        let keys = self.schema.plans.keys(kind, &held.record.rows);
        let change = change.map_or_else(OnceLock::new, OnceLock::from);
        let placed = Arc::new(Placed { held, id, change, keys: Arc::clone(&keys) });
        if !keys.is_empty() {
            let rows = self.indexes.entry(kind).or_default();
            for (at, key) in keys.iter() {
                rows.insert((*at, key.clone(), id));
            }
        }
        for identity in referenced(&placed) {
            *self.references.entry(identity.clone()).or_default() += 1;
        }
        let state = self.log_mut(home).kinds.entry(kind).or_default();
        state.deleted.remove(&name);
        state.ids.insert(id);
        state.records.insert(name, placed);
    }

    /// Takes the held record `name` out, leaving its id.
    fn unplace(&mut self, home: &str, kind: KindCode, name: &str) -> Option<Arc<Placed>> {
        let placed = self.logs.get_mut(home)?.kinds.get_mut(&kind)?.records.remove(name)?;
        if let Some(rows) = self.indexes.get_mut(&kind).filter(|_| !placed.keys.is_empty()) {
            for (at, key) in placed.keys.iter() {
                rows.remove(&(*at, key.clone(), placed.id));
            }
        }
        for identity in referenced(&placed) {
            match self.references.get_mut(identity) {
                Some(count) if *count > 1 => *count -= 1,
                _ => drop(self.references.remove(identity)),
            }
        }
        Some(placed)
    }

    /// Keeps `name` as deleted at `position`.
    fn delete(&mut self, home: &str, kind: KindCode, name: &str, position: u64) {
        let id = match self.find_at(home, kind, name).id() {
            Some(id) => id.0,
            None => self.take_id(Identity { kind, name: name.to_owned(), home: home.to_owned() }),
        };
        self.unplace(home, kind, name);
        let state = self.log_mut(home).kinds.entry(kind).or_default();
        state.ids.insert(id);
        state.deleted.insert(Arc::from(name), Gone { position, id });
    }

    /// Forgets the record `identity`, held or deleted.
    fn forget(&mut self, identity: &Identity) {
        let Some(id) = self.find(identity).id() else { return };
        self.unplace(&identity.home, identity.kind, &identity.name);
        if let Some(state) = self.log_mut(&identity.home).kinds.get_mut(&identity.kind) {
            state.deleted.remove(identity.name.as_str());
            state.ids.remove(&id.0);
        }
        self.ids.remove(&id.0);
        if self.own.as_deref() == Some(identity.home.as_str()) {
            self.log_mut(&identity.home).naming.remove(identity);
        }
    }

    fn apply_event(&mut self, event: &Event, change: Option<&ChangeHeader>) -> Result<(), StoreError> {
        let Some(kind) = self.schema.codec.knows(event.kind.as_str()) else { return Ok(()) };
        let change = change
            .filter(|change| change.home == event.home && change.seq == event.change)
            .ok_or_else(|| StoreError::MissingChange { home: event.home.clone(), seq: event.change })?;
        if let Cause::Expunge = event.cause {
            let identity = event.effect.expunged.clone().unwrap_or_else(|| event.identity());
            self.forget(&identity);
            return Ok(());
        }
        let create = matches!(event.cause, Cause::Create);
        let held = match self.find_at(&event.home, kind, &event.name) {
            Found::Held(placed) => Some(Arc::clone(placed)),
            _ => None,
        };
        let rows = held.as_ref().map(|placed| placed.held.record.rows.clone());
        match self.schema.lowering.move_rows(rows, event)? {
            None => self.delete(&event.home, kind, &event.name, event.home_seq),
            Some(Lowered { mut rows, unread }) => {
                rows.sort();
                let (created, marked, extras) = match held.filter(|_| !create) {
                    Some(placed) => (placed.held.record.created, placed.held.marked, placed.held.extras.clone()),
                    None => (Some(event.effect.created.unwrap_or_else(|| CreatedAt::from(change.at))), false, RecordExtras::default()),
                };
                let record = StateRecord {
                    kind,
                    name: event.name.clone(),
                    position: event.home_seq,
                    created,
                    why: Some(Why::from(change)),
                    rows,
                    unread: false,
                };
                self.place(&event.home, Held { record, marked: marked || unread, extras }, Some(event.change));
            }
        }
        Ok(())
    }

    /// Applies `entry`, the next of its log: see [`EngineState::apply`]. The state is unchanged when
    /// it is refused.
    pub(crate) fn apply_entry(&mut self, entry: &Entry, change: Option<&ChangeHeader>) -> Result<(), StoreError> {
        let position = entry.position();
        if position <= self.through(entry.log()) {
            return Err(Malformed::ReusedSequence { home: entry.log().to_owned(), home_seq: position }.into());
        }
        if let Entry::Event(event) = entry {
            self.apply_event(event, change)?;
        }
        self.log_mut(entry.log()).position = position;
        Ok(())
    }

    /// Notes the change that last wrote each record a full copy brought: `causes` by kind and name.
    pub(crate) fn know_causes(&self, home: &str, causes: impl IntoIterator<Item = (KindCode, String, u64)>) {
        for (kind, name, seq) in causes {
            if let Found::Held(placed) = self.find_at(home, kind, &name) {
                let _ = placed.change.set(seq);
            }
        }
    }

    /// Gives every record its id again, in the order their homes created them, and gathers the
    /// changes this host's records were last written by, by the records they name: once, when a
    /// store has started from its log.
    pub(crate) fn settle(&mut self) {
        let mut order = Vec::new();
        for (home, log) in &self.logs {
            for (kind, state) in &log.kinds {
                let held = state.records.values().map(|placed| {
                    let record = &placed.held.record;
                    (record.created.map_or(0, CreatedAt::nanos), record.position, *kind, Arc::<str>::from(record.name.as_str()))
                });
                let gone = state.deleted.iter().map(|(name, gone)| (i64::MAX, gone.position, *kind, Arc::clone(name)));
                order.extend(held.chain(gone).map(|(created, position, kind, name)| (created, position, Arc::clone(home), kind, name)));
            }
        }
        order.sort();
        (self.ids, self.next_id, self.indexes) = (OrdMap::new(), 1, OrdMap::new());
        let mut naming: OrdMap<Identity, Arc<ChangeHeader>> = OrdMap::new();
        for (_, _, home, kind, name) in order {
            let id = self.take_id(Identity { kind, name: name.to_string(), home: home.to_string() });
            let own = self.own.as_ref() == Some(&home);
            let state = self.logs.get_mut(&home).and_then(|log| log.kinds.get_mut(&kind)).expect("a kind just listed");
            state.ids.insert(id);
            if let Some(gone) = state.deleted.get_mut(&name) {
                gone.id = id;
                continue;
            }
            let Some(slot) = state.records.get_mut(&name) else { continue };
            let placed = &**slot;
            let renumbered = Placed { held: placed.held.clone(), id, change: placed.change.clone(), keys: Arc::clone(&placed.keys) };
            let rows = self.indexes.entry(kind).or_default();
            for (at, key) in renumbered.keys.iter() {
                rows.insert((*at, key.clone(), id));
            }
            if let Some(why) = renumbered.held.record.why.as_ref().filter(|why| own && !why.items.is_empty()) {
                let seq = renumbered.change.get().copied().unwrap_or(renumbered.held.record.position);
                let change = Arc::new(ChangeHeader {
                    home: home.to_string(),
                    seq,
                    writer: why.writer.clone(),
                    at: why.at,
                    items: why.items.clone(),
                });
                for item in &change.items {
                    if naming.get(&item.record).is_none_or(|held| held.seq < seq) {
                        naming.insert(item.record.clone(), Arc::clone(&change));
                    }
                }
            }
            *slot = Arc::new(renumbered);
        }
        let kinds: Vec<_> = self.logs.iter().flat_map(|(home, log)| log.kinds.keys().map(|kind| (Arc::clone(home), *kind))).collect();
        for (home, kind) in kinds {
            let live: OrdSet<i64> = {
                let state = self.kind(&home, kind).expect("a kind just listed");
                state.records.values().map(|placed| placed.id).chain(state.deleted.values().map(|gone| gone.id)).collect()
            };
            if let Some(state) = self.logs.get_mut(&home).and_then(|log| log.kinds.get_mut(&kind)) {
                state.ids = live;
            }
        }
        if let Some(own) = self.own.clone() {
            self.log_mut(&own).naming = naming;
        }
    }

    /// Whether it keeps parts of a kind this build does not know, as a snapshot held them.
    pub(crate) fn holds_unknown(&self) -> bool {
        self.logs.values().any(|log| !log.unknown.is_empty())
    }

    /// The documents `log`'s state names.
    pub(crate) fn named_documents(&self, log: &str, named: &mut BTreeSet<Hash>) {
        let kinds = self.logs.get(log).into_iter().flat_map(|log| log.kinds.values());
        for placed in kinds.flat_map(|kind| kind.records.values()) {
            row_documents(&placed.held.record.rows, named);
            placed.held.extras.documents(named);
        }
    }

    /// `log`'s state as snapshot parts: see [`EngineState::snapshot`].
    pub(crate) fn parts(&self, log: &str) -> Result<Vec<SnapshotPart>, StateError> {
        let Some(state) = self.logs.get(log) else { return Ok(Vec::new()) };
        let mut parts = Vec::new();
        for (kind, kind_state) in &state.kinds {
            if kind_state.records.is_empty() && kind_state.deleted.is_empty() {
                continue;
            }
            let records = kind_state.records.values().map(|placed| &placed.held);
            let deleted = kind_state.deleted.iter().map(|(name, gone)| (&**name, gone.position));
            parts.push(self.schema.codec.write(*kind, records, deleted)?);
        }
        parts.extend(state.unknown.iter().map(|(kind, body)| SnapshotPart { kind: kind.clone(), body: body.to_vec() }));
        parts.sort_by(|left, right| left.kind.cmp(&right.kind));
        Ok(parts)
    }

    /// Replaces `log`'s state with `parts`: see [`EngineState::restore`]. A record held before and
    /// again keeps its id.
    pub(crate) fn install(&mut self, log: &str, position: u64, parts: &[SnapshotPart]) -> Result<(), StateError> {
        let mut known = Vec::new();
        let mut unknown = OrdMap::new();
        for part in parts.iter().filter(|part| !self.schema.codec.retired(&part.kind)) {
            let second = match self.schema.codec.knows(&part.kind) {
                Some(kind) => {
                    let second = known.iter().any(|(held, _)| *held == kind);
                    known.push((kind, self.schema.codec.read(log, kind, part)?));
                    second
                }
                None => unknown.insert(part.kind.clone(), Arc::new(part.body.clone())).is_some(),
            };
            if second {
                let reason = "a second part of the kind".into();
                return Err(StateError::Snapshot { log: log.to_owned(), kind: part.kind.clone(), reason });
            }
        }
        let mut before = Vec::new();
        for (kind, state) in self.logs.get(log).into_iter().flat_map(|log| &log.kinds) {
            before.extend(state.records.keys().map(|name| (*kind, Arc::clone(name))));
        }
        for (kind, name) in before {
            // Its id stays with its name until the copy is in.
            self.delete(log, kind, &name, 0);
        }
        {
            let state = self.log_mut(log);
            (state.position, state.unknown) = (position, unknown);
            (state.changes, state.naming) = (OrdMap::new(), OrdMap::new());
        }
        let mut held = BTreeSet::new();
        for (kind, part) in known {
            for (name, record) in part.records {
                self.place(log, record, None);
                held.insert((kind, name));
            }
            for (name, position) in part.deleted {
                self.delete(log, kind, &name, position);
                held.insert((kind, name));
            }
        }
        let gone: Vec<Identity> = {
            let kinds = self.logs.get(log).into_iter().flat_map(|log| &log.kinds);
            kinds
                .flat_map(|(kind, state)| state.deleted.keys().map(|name| (*kind, name.to_string())))
                .filter(|named| !held.contains(named))
                .map(|(kind, name)| Identity { kind, name, home: log.to_owned() })
                .collect()
        };
        for identity in gone {
            self.forget(&identity);
        }
        Ok(())
    }
}

impl EngineState for MemoryState {
    fn needs_documents(&self) -> bool {
        false
    }

    fn knows(&self, kind: &str) -> bool {
        self.schema.codec.knows(kind).is_some() || self.schema.codec.retired(kind)
    }

    fn apply(&mut self, entry: &Entry, change: Option<&ChangeHeader>) -> Result<(), StateError> {
        self.apply_entry(entry, change).map_err(|error| StateError::Refused {
            log: entry.log().to_owned(),
            position: entry.position(),
            reason: error.to_string(),
        })
    }

    fn position(&mut self, log: &str) -> Result<u64, StateError> {
        Ok(self.through(log))
    }

    fn logs(&mut self) -> Result<Vec<String>, StateError> {
        Ok(self.log_names().map(|name| name.to_string()).collect())
    }

    fn record(&mut self, log: &str, kind: KindCode, name: &str) -> Result<Option<StateRecord>, StateError> {
        let closed = self.schema.codec.closed(kind);
        Ok(match self.find_at(log, kind, name) {
            Found::Held(placed) => Some(placed.held.seen(closed)),
            _ => None,
        })
    }

    fn records(&mut self, log: &str, kind: KindCode) -> Result<Vec<StateRecord>, StateError> {
        let closed = self.schema.codec.closed(kind);
        let records = self.kind(log, kind).into_iter().flat_map(|kind| kind.records.values());
        Ok(records.map(|placed| placed.held.seen(closed)).collect())
    }

    fn deleted(&mut self, log: &str, kind: KindCode) -> Result<Vec<(String, u64)>, StateError> {
        let deleted = self.kind(log, kind).into_iter().flat_map(|kind| &kind.deleted);
        Ok(deleted.map(|(name, gone)| (name.to_string(), gone.position)).collect())
    }

    fn snapshot(&mut self, log: &str) -> Result<Vec<SnapshotPart>, StateError> {
        self.parts(log)
    }

    fn restore(&mut self, log: &str, position: u64, parts: &[SnapshotPart], _documents: &dyn DocumentSource) -> Result<(), StateError> {
        self.install(log, position, parts)
    }

    fn documents(&mut self, log: &str) -> Result<BTreeSet<Hash>, StateError> {
        let mut named = BTreeSet::new();
        self.named_documents(log, &mut named);
        Ok(named)
    }
}
