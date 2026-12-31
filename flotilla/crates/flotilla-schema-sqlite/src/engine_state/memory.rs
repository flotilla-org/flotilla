//! The state in memory: each log's records as rows moved by the same lowering the store's tables
//! are moved by ([`Lowering`]). Rows name documents by hash; the bytes stay in the log.
//!
//! Each record is held once, packed ([`Flat`]); it is opened into rows for the write that changes it
//! and for what leaves the state. A record's name is one string its record, its id, the references
//! to it and the changes naming it share, and each of its index keys one its index shares.
//!
//! The state is made of persistent maps, so a clone costs a handful of reference counts whatever it
//! holds: a write works on a clone, a savepoint is a clone, and a reader keeps the clone it took
//! while later writes move on.

use std::{
    collections::{BTreeSet, HashMap},
    ops::Bound,
    sync::{Arc, LazyLock, OnceLock},
};

use flotilla_schema::{
    engine::{snapshot::PartSink, DocumentSource, EngineState, Entry, SnapshotPart, StateError, StateRecord, Why},
    Cause, Cell, ChangeHeader, ChangeItem, CreatedAt, Event, Hash, Identity, KindCode, KindRegistry, RecordName as Named, Value,
};
use rigging_alloc::held::{grown, Claim, Figure, HeapBytes, Holds, Parts};

use super::{
    codec::{part_refused, Codec, Held, RecordExtras},
    flat::{CodeColumns, Flat, Reason},
    names::Names,
    seek::first_from,
};
use crate::{
    checks::check_rows,
    error::{Malformed, StoreError},
    index::{IndexKey, Plans},
    line::DESCRIPTIONS,
    memory::{Lowered, Lowering},
    nodes::{TreeMap, TreeSet},
    record::ResourceId,
    trees,
};

trees!(
    /// The nodes of every tree of the state but the indexes'.
    pub(crate) StateTrees,
    "record trees"
);
trees!(
    /// The nodes of the indexes' trees.
    pub(crate) IndexTrees,
    "record index trees"
);

pub(crate) type OrdMap<K, V> = TreeMap<K, V, StateTrees>;
type OrdSet<K> = TreeSet<K, StateTrees>;
/// A kind's index rows, in order.
pub(crate) type IndexRows = TreeSet<IndexRow, IndexTrees>;

/// Changes kept per log for the entries that name them; an older one is read from the log.
const CHANGES_KEPT: usize = 1024;

/// Records kept per log as they were before an entry replaced or removed them, and their bytes: what
/// a reader that holds only its position takes a change's earlier contents from.
const REPLACED_KEPT: usize = 1024;
const REPLACED_BYTES: usize = 512 * 1024;

/// What every clone of a state shares: how it reads each kind.
pub(crate) struct Schema {
    pub codec: Codec,
    pub lowering: Lowering,
    pub plans: Plans,
    /// What the rest of it holds, which does not change.
    _held: Claim,
}

impl Schema {
    /// `held` as the state keeps it, not yet given its id.
    pub(crate) fn pack(&self, held: Held) -> Placed {
        let Held { record, marked, extras } = held;
        let none = CodeColumns::default();
        let codes = self.plans.code_columns(record.kind).unwrap_or(&none);
        let flat = Flat::pack(record.why.as_ref().map(Reason::from), &record.made_by, &record.rows, codes);
        Placed {
            undeclared: self.plans.undeclared(record.kind, &flat),
            keys: self.plans.packed(record.kind, &flat),
            flat,
            extras: (!extras.is_empty()).then(|| Box::new(extras)),
            id: 0,
            position: record.position,
            created: record.created,
            change: OnceLock::new(),
            marked,
        }
    }
}

/// The engine's state held in memory.
#[derive(Clone)]
pub struct MemoryState {
    pub(crate) schema: Arc<Schema>,
    /// The log this host writes, whose changes are also kept by the records they name.
    own: Option<Arc<str>>,
    logs: OrdMap<Arc<str>, LogState>,
    /// Each held or deleted record by its local id.
    ids: OrdMap<i64, (Arc<Place>, Arc<str>)>,
    next_id: i64,
    /// Each kind's index rows: which index, its key, and the record.
    indexes: OrdMap<KindCode, IndexRows>,
    /// What the keys in `indexes` hold.
    index_keys: usize,
    /// Each kind's held records whose state is a code this build does not declare.
    undeclared: OrdMap<KindCode, OrdSet<i64>>,
    /// How many held records' rows name each record.
    references: Names<usize>,
    /// The newest change of this host's own log naming each record.
    naming: Names<Arc<Noted>>,
}

/// A record's key in an index, and its id.
pub(crate) type IndexRow = (IndexKey, i64);

/// Where a kind's records of one home are.
struct Place {
    home: Arc<str>,
    kind: KindCode,
}

#[derive(Clone, Default)]
struct LogState {
    position: u64,
    kinds: OrdMap<KindCode, KindState>,
    /// Parts of kinds this build does not know, as the snapshot it was restored from held them.
    unknown: OrdMap<String, Arc<Vec<u8>>>,
    /// Its newest changes, by position.
    changes: OrdMap<u64, Arc<ChangeHeader>>,
    /// What `changes` holds beside its nodes.
    changes_bytes: usize,
    replaced: Replaced,
}

/// What a log's newest entries replaced.
#[derive(Clone, Default)]
struct Replaced {
    /// By the entry's position, the name of the record it is about and the record as it was before;
    /// none where it was not held.
    records: OrdMap<u64, (Arc<str>, Option<Arc<Placed>>)>,
    bytes: usize,
    /// What `records` holds beside its nodes.
    held: usize,
    /// Every entry after this position is in `records`.
    after: u64,
}

impl Replaced {
    fn keep(&mut self, position: u64, name: &str, before: Option<Arc<Placed>>) {
        let weight = |held: &Option<Arc<Placed>>| held.as_ref().map_or(0, |placed| placed.flat.bytes());
        let holds = |name: &Arc<str>, held: &Option<Arc<Placed>>| name.heap_bytes() + held.as_ref().map_or(0, |placed| placed.holds());
        let name = Arc::from(name);
        self.bytes += weight(&before);
        self.held += holds(&name, &before);
        self.records.insert(position, (name, before));
        while self.records.len() > REPLACED_KEPT || self.bytes > REPLACED_BYTES {
            let Some(oldest) = self.records.get_min().map(|(at, _)| *at) else { return };
            let Some((name, held)) = self.records.remove(&oldest) else { return };
            self.bytes -= weight(&held);
            self.held -= holds(&name, &held);
            self.after = oldest;
        }
    }

    /// Keeps nothing from before `position`.
    fn forget(&mut self, position: u64) {
        *self = Replaced { after: position, ..Replaced::default() };
    }
}

/// A record as it was before an entry of its log.
pub(crate) enum Before<'a> {
    Held(&'a str, &'a Arc<Placed>),
    Absent,
    /// The entry is older than those whose records are kept.
    Unknown,
}

/// A change of this host's own log, kept by the records it names.
struct Noted {
    seq: u64,
    why: Flat,
    /// The records it names share it.
    _held: Claim,
}

impl Noted {
    fn new(seq: u64, why: Flat) -> Arc<Noted> {
        static FIGURE: LazyLock<Arc<Figure>> = LazyLock::new(|| Figure::new("newest change of each record"));
        // The two counts of references, and the value.
        let block = size_of::<(usize, usize, Noted)>();
        let _held = FIGURE.claim(block + why.bytes(), 1);
        Arc::new(Noted { seq, why, _held })
    }
}

#[derive(Clone)]
struct KindState {
    place: Arc<Place>,
    records: OrdMap<Arc<str>, Arc<Placed>>,
    /// Deleted and not yet expunged.
    deleted: OrdMap<Arc<str>, Gone>,
    /// The ids of both, in the order the store first held them.
    ids: OrdSet<i64>,
    /// What both hold beside their nodes, their names among it.
    bytes: usize,
}

/// A held record, with its place in the state.
#[derive(Clone)]
pub(crate) struct Placed {
    /// Its rows, and why they are as they are.
    pub flat: Flat,
    /// Its keys in its kind's indexes, which the index rows share.
    keys: Box<[IndexKey]>,
    /// What of it this build does not declare, when there is any.
    extras: Option<Box<RecordExtras>>,
    pub id: i64,
    /// The position of its last write.
    pub position: u64,
    pub created: Option<CreatedAt>,
    /// The position of the change that last wrote it, once known: a snapshot does not say.
    pub change: OnceLock<u64>,
    /// Whether an entry or the snapshot read marked it unread.
    marked: bool,
    /// Whether its state is a code this build does not declare.
    undeclared: bool,
}

impl Placed {
    /// What it holds, the block it is in among it. Its keys are the index's.
    fn holds(&self) -> usize {
        // The two counts of references, and the value.
        let block = size_of::<(usize, usize, Placed)>();
        block + self.flat.bytes() + size_of_val(&*self.keys) + self.extras.as_ref().map_or(0, |extras| extras.holds())
    }

    /// Whether a reader finds the record unread: see [`Held::seen`].
    pub(crate) fn unread(&self, closed: bool) -> bool {
        self.marked || closed && self.extras.as_ref().is_some_and(|extras| extras.holds_values())
    }

    /// The record in its row form.
    fn open(&self, kind: KindCode, name: &str) -> Held {
        let record = StateRecord {
            kind,
            name: name.to_owned(),
            position: self.position,
            created: self.created,
            made_by: self.flat.made_by(),
            why: self.flat.why(),
            rows: self.flat.open(),
            unread: false,
        };
        Held { record, marked: self.marked, extras: self.extras() }
    }

    fn extras(&self) -> RecordExtras {
        self.extras.as_deref().cloned().unwrap_or_default()
    }
}

/// What a change kept by its position holds.
fn change_bytes(change: &ChangeHeader) -> usize {
    let items = change.items.iter().map(|item| item.record.name.capacity() + item.record.home.capacity() + item.revision.heap_bytes());
    let block = size_of::<(usize, usize, ChangeHeader)>();
    block
        + change.home.capacity()
        + change.writer.capacity()
        + change.items.capacity() * size_of::<ChangeItem>()
        + change.by.text().map_or(0, str::len)
        + items.sum::<usize>()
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
            Found::Held(placed) => placed.position,
            Found::Gone(gone) => gone.position,
            Found::Unknown => 0,
        }
    }
}

impl MemoryState {
    pub fn new(kinds: &KindRegistry) -> MemoryState {
        let ((codec, lowering, plans), bytes) = grown(|| {
            let codec = Codec::new(kinds);
            let lowering = Lowering::over(Arc::clone(codec.tables()));
            (codec, lowering, Plans::of(kinds))
        });
        let _held = Figure::new(DESCRIPTIONS).claim(usize::try_from(bytes).unwrap_or(0), 0);
        MemoryState {
            schema: Arc::new(Schema { codec, lowering, plans, _held }),
            own: None,
            logs: OrdMap::new(),
            ids: OrdMap::new(),
            next_id: 1,
            indexes: OrdMap::new(),
            index_keys: 0,
            undeclared: OrdMap::new(),
            references: Names::default(),
            naming: Names::default(),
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

    pub(crate) fn find<'n>(&self, record: impl Into<Named<'n>>) -> Found<'_> {
        let Named { kind, name, home } = record.into();
        self.find_at(home, kind, name)
    }

    pub(crate) fn find_at(&self, home: &str, kind: KindCode, name: &str) -> Found<'_> {
        let Some(kind) = self.kind(home, kind) else { return Found::Unknown };
        match (kind.records.get(name), kind.deleted.get(name)) {
            (Some(placed), _) => Found::Held(placed),
            (None, Some(gone)) => Found::Gone(*gone),
            (None, None) => Found::Unknown,
        }
    }

    pub(crate) fn identity(&self, id: ResourceId) -> Option<Named<'_>> {
        self.ids.get(&id.0).map(|(place, name)| Named { kind: place.kind, name, home: &place.home })
    }

    /// Every record of `kind` in `log` by name, deleted ones among them, with the position of its last
    /// entry.
    pub(crate) fn last_entries(&self, log: &str, kind: KindCode) -> impl Iterator<Item = (&str, u64)> {
        self.kind(log, kind).into_iter().flat_map(|kind| {
            let deleted = kind.deleted.iter().filter(|(name, _)| !kind.records.contains_key(*name));
            let held = kind.records.iter().map(|(name, placed)| (&**name, placed.position));
            held.chain(deleted.map(|(name, gone)| (&**name, gone.position)))
        })
    }

    /// The held record `id` is, with its identity.
    pub(crate) fn placed(&self, id: ResourceId) -> Option<(Named<'_>, &Arc<Placed>)> {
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
            state.records.values().any(|placed| !placed.marked && set.is_some_and(|set| check_rows(set, &placed.flat).is_err()))
        })
    }

    /// The record `name` in its row form, and a deleted one's position.
    pub(crate) fn held(&self, home: &str, kind: KindCode, name: &str) -> Option<Held> {
        self.kind(home, kind)?.records.get(name).map(|placed| placed.open(kind, name))
    }

    /// `home`'s records of `kind`, by name.
    pub(crate) fn records(&self, home: &str, kind: KindCode) -> Option<&OrdMap<Arc<str>, Arc<Placed>>> {
        self.kind(home, kind).map(|kind| &kind.records)
    }

    /// The position of the last entry of the record `name`, held or deleted, and its name as held.
    pub(crate) fn written(&self, home: &str, kind: KindCode, name: &str) -> Option<(&Arc<str>, u64)> {
        let kind = self.kind(home, kind)?;
        let held = kind.records.get_key_value(name).map(|(name, placed)| (name, placed.position));
        held.or_else(|| kind.deleted.get_key_value(name).map(|(name, gone)| (name, gone.position)))
    }

    pub(crate) fn gone(&self, home: &str, kind: KindCode, name: &str) -> Option<u64> {
        self.kind(home, kind)?.deleted.get(name).map(|gone| gone.position)
    }

    pub(crate) fn holds_any(&self, home: &str, kind: KindCode) -> bool {
        self.kind(home, kind).is_some_and(|kind| !kind.records.is_empty())
    }

    /// Every record `home` holds, deleted ones included.
    pub(crate) fn names<'a>(&'a self, home: &str) -> impl Iterator<Item = (KindCode, String)> + 'a {
        let kinds = self.logs.get(home).into_iter().flat_map(|log| &log.kinds);
        kinds.flat_map(|(kind, state)| state.records.keys().chain(state.deleted.keys()).map(|name| (*kind, name.to_string())))
    }

    pub(crate) fn is_referenced(&self, identity: &Identity) -> bool {
        self.references.get(identity.into()).is_some()
    }

    /// Up to `limit` ids of `home`'s records of `kind` after `after`, held or deleted.
    pub(crate) fn ids_after(&self, home: &str, kind: KindCode, after: Option<ResourceId>, limit: usize) -> Vec<ResourceId> {
        let from = after.map_or(Bound::Unbounded, |id| Bound::Excluded(id.0));
        let ids = self.kind(home, kind).map(|kind| kind.ids.range((from, Bound::Unbounded)).take(limit).map(|id| ResourceId(*id)));
        ids.map(Iterator::collect).unwrap_or_default()
    }

    /// `kind`'s index rows.
    pub(crate) fn index(&self, kind: KindCode) -> Option<&IndexRows> {
        self.indexes.get(&kind)
    }

    /// The ids of `kind`'s held records whose state is a code this build does not declare.
    pub(crate) fn undeclared(&self, kind: KindCode) -> Option<&OrdSet<i64>> {
        self.undeclared.get(&kind)
    }

    /// The log held after `last`, by name; the first when that is none.
    pub(crate) fn next_log(&self, last: Option<&str>) -> Option<&str> {
        first_from(&self.logs, |log| last.is_some_and(|last| **log <= *last)).map(|(log, _)| &**log)
    }

    /// The rows of `kind`'s index `at` whose key begins with `eq`, after `after`, in key order.
    pub(crate) fn index_rows<'a>(
        &'a self,
        kind: KindCode,
        at: usize,
        eq: &[Cell<'_>],
        after: Option<(Vec<Value>, i64)>,
    ) -> impl Iterator<Item = &'a IndexRow> + 'a {
        let eq = IndexKey::of(at, eq.iter().copied());
        let from = match after {
            Some((after, id)) => Bound::Excluded((IndexKey::of(at, after.iter().map(Cell::from)), id)),
            None => Bound::Included((eq.clone(), i64::MIN)),
        };
        let rows = self.indexes.get(&kind).map(|rows| rows.range((from, Bound::Unbounded)));
        rows.into_iter().flatten().take_while(move |(key, _)| key.starts_with(&eq))
    }

    /// The record the entry at `position` of `log` is about, as it was before that entry.
    pub(crate) fn before(&self, log: &str, position: u64) -> Before<'_> {
        match self.logs.get(log).filter(|log| position > log.replaced.after).and_then(|log| log.replaced.records.get(&position)) {
            Some((name, Some(placed))) => Before::Held(name, placed),
            Some((_, None)) => Before::Absent,
            None => Before::Unknown,
        }
    }

    /// `kind`'s held records at `log`, by name, from `from` on.
    pub(crate) fn named_from<'s>(
        &'s self,
        log: &str,
        kind: KindCode,
        from: Bound<&str>,
    ) -> impl Iterator<Item = (Named<'s>, &'s Arc<Placed>)> + use<'s> {
        let range = self.kind(log, kind).map(|state| (&state.place, state.records.range::<_, str>((from, Bound::Unbounded))));
        range
            .into_iter()
            .flat_map(move |(place, records)| records.map(move |(name, placed)| (Named { kind, name, home: &place.home }, placed)))
    }

    /// Whether a reader finds `placed`, of `kind`, unread.
    pub(crate) fn unread(&self, kind: KindCode, placed: &Placed) -> bool {
        placed.unread(self.schema.codec.closed(kind))
    }

    /// The change at `seq` of `log`, when it is one of its newest.
    pub(crate) fn recent_change(&self, log: &str, seq: u64) -> Option<&Arc<ChangeHeader>> {
        self.logs.get(log)?.changes.get(&seq)
    }

    /// The newest change of this host's own naming `record`.
    pub(crate) fn naming(&self, record: &Identity) -> Option<ChangeHeader> {
        let own = self.own.as_deref()?;
        let Noted { seq, why, .. } = &**self.naming.get(record.into())?;
        let Why { writer, at, items, by } = why.why()?;
        Some(ChangeHeader { home: own.to_owned(), seq: *seq, writer, at, items, by })
    }

    /// Keeps `change` for the entries that name it.
    pub(crate) fn note_change(&mut self, change: Arc<ChangeHeader>) {
        if self.own.as_deref() == Some(change.home.as_str()) && !change.items.is_empty() {
            let why = Flat::reason(Reason { writer: &change.writer, at: change.at, items: &change.items, by: &change.by });
            self.note_naming(&Noted::new(change.seq, why));
        }
        let log = self.log_mut(&change.home);
        log.changes_bytes += change_bytes(&change);
        let before = log.changes.insert(change.seq, change);
        let oldest = log.changes.get_min().map(|(seq, _)| *seq).filter(|_| log.changes.len() > CHANGES_KEPT);
        for gone in before.into_iter().chain(oldest.and_then(|oldest| log.changes.remove(&oldest))) {
            log.changes_bytes -= change_bytes(&gone);
        }
    }

    /// Keeps `noted`, of this host's own log, by each record it names no newer change names.
    fn note_naming(&mut self, noted: &Arc<Noted>) {
        for record in noted.why.items() {
            if self.naming.get(record).is_none_or(|held| held.seq < noted.seq) {
                let name = self.name(record);
                self.naming.insert(record.kind, record.home, name, Arc::clone(noted));
            }
        }
    }

    /// `record`'s name: the one string it is held by already, wherever that is, or a new one.
    fn name(&self, record: Named<'_>) -> Arc<str> {
        let of_kind = self.kind(record.home, record.kind).and_then(|kind| {
            let held = kind.records.get_key_value(record.name).map(|(name, _)| name);
            held.or_else(|| kind.deleted.get_key_value(record.name).map(|(name, _)| name))
        });
        let named = of_kind.or_else(|| self.references.name(record)).or_else(|| self.naming.name(record));
        named.map_or_else(|| Arc::from(record.name), Arc::clone)
    }

    fn log_mut(&mut self, log: &str) -> &mut LogState {
        if !self.logs.contains_key(log) {
            self.logs.insert(Arc::from(log), LogState::default());
        }
        self.logs.get_mut(log).expect("a log just held")
    }

    fn kind_mut(&mut self, home: &str, kind: KindCode) -> &mut KindState {
        self.hold_log(home);
        let home = self.logs.get_key_value(home).map(|(name, _)| Arc::clone(name)).expect("a log just held");
        self.log_mut(&home).kinds.entry(kind).or_insert_with(|| KindState {
            place: Arc::new(Place { home: Arc::clone(&home), kind }),
            records: OrdMap::new(),
            deleted: OrdMap::new(),
            ids: OrdSet::new(),
            bytes: 0,
        })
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

    /// The id of the record `name`, taking the next for one that has none.
    fn id_of(&mut self, home: &str, kind: KindCode, name: &Arc<str>) -> i64 {
        if let Some(id) = self.find_at(home, kind, name).id() {
            return id.0;
        }
        let place = Arc::clone(&self.kind_mut(home, kind).place);
        self.take_id(place, Arc::clone(name))
    }

    fn take_id(&mut self, place: Arc<Place>, name: Arc<str>) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        self.ids.insert(id, (place, name));
        id
    }

    /// Places `placed` as the record `name`, replacing the one held.
    fn place(&mut self, home: &str, kind: KindCode, name: &str, mut placed: Placed) {
        let name = self.name(Named { kind, name, home });
        placed.id = self.id_of(home, kind, &name);
        let before = self.kind(home, kind).and_then(|kind| kind.records.get(&name)).cloned();
        if let Some(before) = &before {
            // A key it keeps stays the one its index row shares.
            for key in &mut placed.keys {
                if let Some(held) = before.keys.iter().find(|held| *held == key) {
                    *key = held.clone();
                }
            }
        }
        self.move_named(kind, before.as_deref(), Some(&placed));
        let state = self.kind_mut(home, kind);
        let deleted = state.deleted.remove(&name).is_some();
        state.ids.insert(placed.id);
        state.bytes += placed.holds();
        match before {
            Some(before) => state.bytes -= before.holds(),
            None if !deleted => state.bytes += name.heap_bytes(),
            None => {}
        }
        state.records.insert(name, Arc::new(placed));
    }

    /// Moves what else names a record of `kind` from `before` to `after`: its index rows, and the
    /// counts of the records its rows name.
    fn move_named(&mut self, kind: KindCode, before: Option<&Placed>, after: Option<&Placed>) {
        let undeclared = |placed: Option<&Placed>| placed.filter(|placed| placed.undeclared).map(|placed| placed.id);
        if undeclared(before) != undeclared(after) {
            let ids = self.undeclared.entry(kind).or_default();
            if let Some(id) = undeclared(before) {
                ids.remove(&id);
            }
            if let Some(id) = undeclared(after) {
                ids.insert(id);
            }
        }
        let keys = |placed: Option<&Placed>| placed.map_or(0, |placed| placed.keys.len());
        if keys(before) + keys(after) > 0 {
            let without = |key: &IndexKey, other: Option<&Placed>| other.is_none_or(|other| !other.keys.contains(key));
            let rows = self.indexes.entry(kind).or_default();
            if let Some(placed) = before {
                for key in placed.keys.iter().filter(|key| without(key, after)) {
                    rows.remove(&(key.clone(), placed.id));
                    self.index_keys -= key.bytes();
                }
            }
            if let Some(placed) = after {
                for key in placed.keys.iter().filter(|key| without(key, before)) {
                    rows.insert((key.clone(), placed.id));
                    self.index_keys += key.bytes();
                }
            }
        }
        let same = match (before, after) {
            (Some(before), Some(after)) => before.flat.references().eq(after.flat.references()),
            _ => false,
        };
        if same {
            return;
        }
        for record in after.into_iter().flat_map(|placed| placed.flat.references()) {
            match self.references.get_mut(record) {
                Some(count) => *count += 1,
                None => {
                    let name = self.name(record);
                    self.references.insert(record.kind, record.home, name, 1);
                }
            }
        }
        for record in before.into_iter().flat_map(|placed| placed.flat.references()) {
            match self.references.get_mut(record) {
                Some(count) if *count > 1 => *count -= 1,
                _ => self.references.remove(record),
            }
        }
    }

    /// Takes the held record `name` out, leaving its id.
    fn unplace(&mut self, home: &str, kind: KindCode, name: &str) {
        let state = self.logs.get_mut(home).and_then(|log| log.kinds.get_mut(&kind));
        if let Some(state) = state {
            if let Some((name, placed)) = state.records.remove_with_key(name) {
                state.bytes -= name.heap_bytes() + placed.holds();
                self.move_named(kind, Some(&placed), None);
            }
        }
    }

    /// Keeps `name` as deleted at `position`.
    fn delete(&mut self, home: &str, kind: KindCode, name: &str, position: u64) {
        let name = self.name(Named { kind, name, home });
        let id = self.id_of(home, kind, &name);
        self.unplace(home, kind, &name);
        let state = self.kind_mut(home, kind);
        state.ids.insert(id);
        let bytes = name.heap_bytes();
        if state.deleted.insert(name, Gone { position, id }).is_none() {
            state.bytes += bytes;
        }
    }

    /// Forgets the record `identity`, held or deleted.
    fn forget(&mut self, identity: &Identity) {
        let Some(id) = self.find(identity).id() else { return };
        self.unplace(&identity.home, identity.kind, &identity.name);
        if let Some(state) = self.log_mut(&identity.home).kinds.get_mut(&identity.kind) {
            if let Some((name, _)) = state.deleted.remove_with_key(identity.name.as_str()) {
                state.bytes -= name.heap_bytes();
            }
            state.ids.remove(&id.0);
        }
        self.ids.remove(&id.0);
        if self.own.as_deref() == Some(identity.home.as_str()) {
            self.naming.remove(identity.into());
        }
    }

    fn apply_event(&mut self, event: &Event, change: Option<&ChangeHeader>) -> Result<(), StoreError> {
        let Some(kind) = self.schema.codec.knows(event.kind.as_str()) else { return Ok(()) };
        let change = change
            .filter(|change| change.home == event.home && change.seq == event.change)
            .ok_or_else(|| StoreError::MissingChange { home: event.home.clone(), seq: event.change })?;
        if let Cause::Expunge = event.cause {
            let identity = event.effect.expunged.clone().unwrap_or_else(|| event.identity());
            let held = match self.find(&identity) {
                Found::Held(placed) => Some(Arc::clone(placed)),
                _ => None,
            };
            self.log_mut(&event.home).replaced.keep(event.home_seq, &identity.name, held);
            self.forget(&identity);
            return Ok(());
        }
        let create = matches!(event.cause, Cause::Create);
        let held: Option<Arc<Placed>> = match self.find_at(&event.home, kind, &event.name) {
            Found::Held(placed) => Some(Arc::clone(placed)),
            _ => None,
        };
        let rows = held.as_ref().map(|placed| placed.flat.open());
        let lowered = self.schema.lowering.move_rows(rows, event)?;
        self.log_mut(&event.home).replaced.keep(event.home_seq, &event.name, held.clone());
        match lowered {
            None => self.delete(&event.home, kind, &event.name, event.home_seq),
            Some(Lowered { mut rows, unread }) => {
                rows.sort();
                let (created, made_by, marked, extras) = match held.filter(|_| !create) {
                    Some(placed) => (placed.created, placed.flat.made_by(), placed.marked, placed.extras()),
                    None => {
                        let created = event.effect.created.unwrap_or_else(|| CreatedAt::from(change.at));
                        (Some(created), event.made_by(change), false, RecordExtras::default())
                    }
                };
                let record = StateRecord {
                    kind,
                    name: event.name.clone(),
                    position: event.home_seq,
                    created,
                    made_by,
                    why: Some(Why::from(change)),
                    rows,
                    unread: false,
                };
                let mut placed = self.schema.pack(Held { record, marked: marked || unread, extras });
                placed.change = OnceLock::from(event.change);
                self.place(&event.home, kind, &event.name, placed);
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

    /// Notes the change that last wrote each record a snapshot or full copy brought: `causes` by kind
    /// and name.
    pub(crate) fn know_causes(&self, home: &str, causes: impl IntoIterator<Item = (KindCode, String, u64)>) {
        for (kind, name, seq) in causes {
            if let Found::Held(placed) = self.find_at(home, kind, &name) {
                let _ = placed.change.set(seq);
            }
        }
    }

    /// This host's own records whose change names something but is not known by its position, as one
    /// read from a snapshot: each one's kind, name and the position of its last entry, which says.
    pub(crate) fn causes_unknown(&self) -> Vec<(KindCode, Arc<str>, u64)> {
        let log = self.own.as_deref().and_then(|own| self.logs.get(own));
        let records = log.into_iter().flat_map(|log| &log.kinds).flat_map(|(kind, state)| state.records.iter().map(|held| (*kind, held)));
        let unknown = records.filter(|(_, (_, placed))| placed.change.get().is_none() && placed.flat.items().next().is_some());
        unknown.map(|(kind, (name, placed))| (kind, Arc::clone(name), placed.position)).collect()
    }

    /// Gives every record its id again, in the order their homes created them, and gathers the
    /// changes this host's records were last written by, by the records they name: once, when a
    /// store has started from its log. A change whose position is not known is left out: nothing can
    /// join it, and the next write for its reason is a change of its own.
    pub(crate) fn settle(&mut self) {
        let mut order = Vec::new();
        for (home, log) in &self.logs {
            for (kind, state) in &log.kinds {
                let held = state.records.iter().map(|(name, placed)| {
                    let created = placed.created.map_or(0, CreatedAt::nanos);
                    (created, placed.position, Arc::clone(home), *kind, Arc::clone(name))
                });
                let gone = state.deleted.iter().map(|(name, gone)| (i64::MAX, gone.position, Arc::clone(home), *kind, Arc::clone(name)));
                order.extend(held.chain(gone));
            }
        }
        order.sort();
        for (_, log) in self.logs.iter_mut() {
            // What the entries it started from replaced: no reader holds a position before them.
            log.replaced.forget(log.position);
        }
        (self.ids, self.next_id, self.indexes, self.undeclared) = (OrdMap::new(), 1, OrdMap::new(), OrdMap::new());
        self.index_keys = 0;
        for (home, kind) in order.iter().map(|(_, _, home, kind, _)| (home, *kind)).collect::<BTreeSet<_>>() {
            self.kind_mut(home, kind).ids = OrdSet::new();
        }
        self.naming = Names::default();
        // One change can have written several records.
        let mut noted: HashMap<u64, Arc<Noted>> = HashMap::new();
        for (_, _, home, kind, name) in order {
            let place = Arc::clone(&self.kind_mut(&home, kind).place);
            let id = self.take_id(place, Arc::clone(&name));
            let own = self.own.as_ref() == Some(&home);
            let state = self.kind_mut(&home, kind);
            state.ids.insert(id);
            if let Some(gone) = state.deleted.get_mut(&name) {
                gone.id = id;
                continue;
            }
            let Some(slot) = state.records.get_mut(&name) else { continue };
            Arc::make_mut(slot).id = id;
            let placed = Arc::clone(slot);
            if !placed.keys.is_empty() {
                self.index_keys += placed.keys.iter().map(IndexKey::bytes).sum::<usize>();
                self.indexes.entry(kind).or_default().extend(placed.keys.iter().map(|key| (key.clone(), id)));
            }
            if placed.undeclared {
                self.undeclared.entry(kind).or_default().insert(id);
            }
            if own && placed.flat.items().next().is_some() {
                if let Some(seq) = placed.change.get().copied() {
                    let change = noted.entry(seq).or_insert_with(|| Noted::new(seq, placed.flat.reason_alone()));
                    self.note_naming(change);
                }
            }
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
            placed.flat.documents(named);
            placed.extras.iter().for_each(|extras| extras.documents(named));
        }
    }

    /// Takes from `unused` every document `log`'s state names.
    pub(crate) fn keep_documents(&self, log: &str, unused: &mut BTreeSet<Hash>) {
        let kinds = self.logs.get(log).into_iter().flat_map(|log| log.kinds.values());
        let mut named = BTreeSet::new();
        for placed in kinds.flat_map(|kind| kind.records.values()) {
            placed.flat.documents(&mut named);
            placed.extras.iter().for_each(|extras| extras.documents(&mut named));
            while let Some(hash) = named.pop_first() {
                unused.remove(&hash);
            }
        }
    }

    /// `log`'s state as snapshot parts in memory: see [`EngineState::snapshot`].
    pub(crate) fn parts(&self, log: &str) -> Result<Vec<SnapshotPart>, StateError> {
        let mut parts = Vec::new();
        self.write_parts(log, &mut parts)?;
        Ok(parts)
    }

    /// Writes `log`'s state: see [`EngineState::write_snapshot`].
    pub(crate) fn write_parts(&self, log: &str, to: &mut dyn PartSink) -> Result<(), StateError> {
        let Some(state) = self.logs.get(log) else { return Ok(()) };
        let mut unknown = state.unknown.iter().peekable();
        let mut keep_unknown = |before: Option<&str>, to: &mut dyn PartSink| {
            while let Some((kind, body)) = unknown.next_if(|(kind, _)| before.is_none_or(|before| kind.as_str() < before)) {
                to.begin(kind).and_then(|()| to.write(body)).map_err(|error| part_refused(log, kind, error.into()))?;
            }
            Ok(())
        };
        for (kind, held) in &state.kinds {
            if held.records.is_empty() && held.deleted.is_empty() {
                continue;
            }
            keep_unknown(Some(kind.as_str()), to)?;
            let open = |(name, placed): (&Arc<str>, &Arc<Placed>)| placed.open(*kind, name);
            let undeclared = held.records.iter().filter(|(_, placed)| placed.extras.is_some()).map(|record| {
                let Held { record, extras, .. } = open(record);
                extras.retained(&record.rows)
            });
            let deleted = held.deleted.iter().map(|(name, gone)| (&**name, gone.position));
            // As a start keeps it: packed.
            let keep = |read: Held| {
                let name = read.record.name.clone();
                self.schema.pack(read).open(*kind, &name)
            };
            let written = self.schema.codec.write(*kind, undeclared, held.records.iter().map(open), deleted, keep, to);
            written.map_err(|error| part_refused(log, kind.as_str(), error))?;
        }
        keep_unknown(None, to)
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
                    known.push((kind, self.schema.codec.read(log, kind, part, |held| self.schema.pack(held))?));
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
            (state.changes, state.changes_bytes) = (OrdMap::new(), 0);
            state.replaced.forget(position);
        }
        if self.own.as_deref() == Some(log) {
            self.naming = Names::default();
        }
        let mut held = BTreeSet::new();
        for (kind, part) in known {
            for (name, record) in part.records {
                self.place(log, kind, &name, record);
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

/// What it holds beside its trees' nodes: its records and their names by kind, the index's keys,
/// what is kept of each log's newest entries, and the parts it cannot read.
impl Holds for MemoryState {
    fn held(&self, parts: &mut Parts) {
        for (kind, state) in self.logs.values().flat_map(|log| &log.kinds) {
            let name = self.schema.codec.name(*kind).unwrap_or(kind.as_str());
            parts.add(format!("{name} records"), state.bytes, state.records.len() + state.deleted.len());
        }
        parts.add("record index keys", self.index_keys, self.indexes.values().map(IndexRows::len).sum());
        for log in self.logs.values() {
            parts.add("recent changes", log.changes_bytes, log.changes.len());
            parts.add("replaced records", log.replaced.held, log.replaced.records.len());
            let unread = log.unknown.iter().map(|(kind, body)| kind.heap_bytes() + body.heap_bytes());
            parts.add("records of unknown kinds", unread.sum(), log.unknown.len());
        }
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
            Found::Held(placed) => Some(placed.open(kind, name).seen(closed)),
            _ => None,
        })
    }

    fn records(&mut self, log: &str, kind: KindCode) -> Result<Vec<StateRecord>, StateError> {
        let closed = self.schema.codec.closed(kind);
        let records = self.kind(log, kind).into_iter().flat_map(|state| &state.records);
        Ok(records.map(|(name, placed)| placed.open(kind, name).seen(closed)).collect())
    }

    fn deleted(&mut self, log: &str, kind: KindCode) -> Result<Vec<(String, u64)>, StateError> {
        let deleted = self.kind(log, kind).into_iter().flat_map(|kind| &kind.deleted);
        Ok(deleted.map(|(name, gone)| (name.to_string(), gone.position)).collect())
    }

    fn write_snapshot(&mut self, log: &str, to: &mut dyn PartSink) -> Result<(), StateError> {
        self.write_parts(log, to)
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
