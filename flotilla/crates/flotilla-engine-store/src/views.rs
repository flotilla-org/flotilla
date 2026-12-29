//! The views every reader reads (#4662): the store's packed state as of one moment, and what it does
//! not answer, kept beside it by a materialiser that runs beside the commit path and never in it.
//!
//! A read takes one [`Moment`] of the store and everything it answers is as of that moment. The state
//! holds the records, their indexes and when each was created. Beside it the views keep, by home:
//!
//! - which records changed since a position ([`ViewRead::changed_since`]): the state holds each
//!   record's position and has no order by it;
//! - the records this build cannot decode ([`Unreadable`]), which a reader is refused: each record is
//!   decoded once as it is written to learn whether it reads;
//! - the decoded value of each record of a kind whose readers are not yet moved to the packed state
//!   (#5736): [`PACKED`] are those moved, which have none.
//!
//! The materialiser learns what changed from the log: each home's entries in its order. Every commit
//! wakes it, and it brings every home the views hold to one moment, then publishes them together. A
//! home whose log no longer continues from where the views left it (a replica caught up from a
//! snapshot, or reset) is taken whole from the state. Each home has a watermark, the position of its
//! log held; a reader that must see some writes asks [`Views::at_least`] their tokens.

use std::{
    any::Any,
    borrow::Borrow,
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, PoisonError, RwLock, Weak},
    time::{Duration, Instant},
};

use flotilla_schema::{
    engine::{What, Written},
    reads::ReadShape,
    AnyValue, ChangeHeader, Code, CreatedAt, Event, Identity, IndexQuery, Kind, KindCode, KindRegistry, Rows, Tokens,
};
use flotilla_schema_sqlite::{
    stream::{CommitListener, Committed},
    MemoryReading, Moment, Packed, StoreError, StoreHandle,
};
use flotilla_state_machines::{
    machines::{agent_session::AgentSession, awaiting_reply::AwaitingReply, convoy::Convoy, message::Message},
    Resource,
};
use tokio::sync::Notify;

use crate::unreadable::{sets, texts, Selected, Unreadable};

/// Entries read per page.
const PAGE: u32 = 256;

/// The kinds read from the packed state alone, of whose records no decoded value is kept.
const PACKED: [KindCode; 4] = [
    <Resource<Convoy> as Kind>::CODE,
    <Resource<Message> as Kind>::CODE,
    <Resource<AgentSession> as Kind>::CODE,
    <Resource<AwaitingReply> as Kind>::CODE,
];

/// One resource as a read holds it: packed, with its decoded value where its kind still keeps one.
#[derive(Clone)]
pub struct Held {
    pub version: u64,
    /// When it was created at its home.
    pub created_at: CreatedAt,
    /// Its place in the order the store first held its records, across every home: the order a
    /// declared index breaks ties by.
    pub arrival: i64,
    packed: Packed,
    value: Option<AnyValue>,
}

/// What the views keep of one home beside the state, as of its watermark: persistent maps, so a
/// reader keeps what it took while the next batch moves on.
#[derive(Clone, Default)]
struct Partition {
    watermark: u64,
    /// The decoded values of the kinds not in [`PACKED`], by name.
    values: imbl::OrdMap<KindCode, imbl::OrdMap<Arc<str>, AnyValue>>,
    /// Each kind's resources by the position of their last write, those deleted and not yet
    /// expunged among them: what changed since a position.
    changes: imbl::OrdMap<KindCode, imbl::OrdMap<u64, Arc<str>>>,
    /// The watermark it was last loaded from the state at: what changed before it is unknown.
    loaded_at: u64,
    /// Each kind's records this build cannot decode, held as their rows: a read that needs one is
    /// refused.
    unreadable: imbl::OrdMap<KindCode, imbl::OrdMap<Arc<str>, Arc<Unreadable>>>,
}

impl Partition {
    fn unreadable(&self, kind: KindCode, name: &str) -> Option<&Arc<Unreadable>> {
        self.unreadable.get(&kind)?.get(name)
    }

    fn every_unreadable(&self, kind: KindCode) -> impl Iterator<Item = &Arc<Unreadable>> + '_ {
        self.unreadable.get(&kind).into_iter().flat_map(|names| names.values())
    }

    /// Refused, with why, where what changed at `home`, its home, since position `since` is not known.
    fn reaches(&self, home: &str, since: u64) -> Result<(), String> {
        if since > self.watermark {
            return Err(format!("{home}'s views were reset behind position {since}"));
        }
        if since < self.loaded_at {
            return Err(format!("{home}'s views were loaded from a checkpoint at {} since position {since}", self.loaded_at));
        }
        Ok(())
    }
}

/// What changed since a position: see [`ViewRead::changed_since`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Since {
    pub changed: Vec<Identity>,
    pub through: BTreeMap<String, u64>,
}

/// One resource a read found: where it is homed, its name and version, and its value.
pub struct Found<K> {
    pub home: Arc<str>,
    pub name: String,
    pub version: u64,
    pub value: Arc<K>,
    /// When it was created at its home.
    pub created_at: CreatedAt,
    /// Its place in the order the store first held its records, across every home: a home's own are
    /// in the order it wrote them.
    pub arrival: i64,
}

/// The views as published: the state at one moment, and what is kept beside it, each home's brought
/// exactly to that moment.
struct Published {
    moment: Moment,
    partitions: BTreeMap<String, Arc<Partition>>,
}

/// The views as they were when the read was taken: what one read reads, all of it as of one moment,
/// whatever the views do meanwhile.
#[derive(Clone)]
pub struct ViewRead {
    published: Arc<Published>,
}

impl ViewRead {
    /// The state read in place, at the moment everything else here is read: see
    /// [`flotilla_schema::read`]. How a reader asks a record for some of its fields.
    pub fn in_place(&self) -> MemoryReading<'_> {
        self.published.moment.in_place()
    }

    fn moment(&self) -> &Moment {
        &self.published.moment
    }

    fn partition(&self, home: &str) -> Option<&Partition> {
        self.published.partitions.get(home).map(Arc::as_ref)
    }

    fn partitions(&self) -> impl Iterator<Item = (&str, &Partition)> {
        self.published.partitions.iter().map(|(home, partition)| (home.as_str(), partition.as_ref()))
    }

    /// The homes read.
    pub fn homes(&self) -> impl Iterator<Item = &str> {
        self.partitions().map(|(home, _)| home)
    }

    /// The position of `home`'s log these reads hold it through; none for a home not held.
    pub fn watermark(&self, home: &str) -> Option<u64> {
        self.partition(home).map(|partition| partition.watermark)
    }

    /// Resource `name` of `kind` homed at `home`, as held; refused while it is unreadable.
    pub fn held(&self, kind: KindCode, name: &str, home: &str) -> Result<Option<Held>, StoreError> {
        match self.unreadable(kind, name, home) {
            Some(unreadable) => Err(unreadable.error()),
            None => Ok(self.moment().packed(kind, name, home).map(|packed| self.with_value(kind, home, packed))),
        }
    }

    /// [`Held::arrival`] of resource `name` of `kind` homed at `home`, readable or not.
    pub fn arrival(&self, kind: KindCode, name: &str, home: &str) -> Option<i64> {
        self.moment().packed(kind, name, home).map(|packed| packed.order())
    }

    fn with_value(&self, kind: KindCode, home: &str, packed: Packed) -> Held {
        let value = self.partition(home).and_then(|partition| partition.values.get(&kind)?.get(packed.name()).cloned());
        Held { version: packed.version(), created_at: packed.created().unwrap_or(CreatedAt(0)), arrival: packed.order(), packed, value }
    }

    /// The change that last wrote resource `name` of `kind` homed at `home`, readable or not.
    pub fn cause(&self, kind: KindCode, name: &str, home: &str) -> Option<Arc<ChangeHeader>> {
        let identity = Identity { kind, name: name.to_owned(), home: home.to_owned() };
        match self.moment().cause(&identity) {
            Ok(cause) => cause.map(Arc::new),
            Err(error) => {
                tracing::warn!(%kind, name, home, %error, "the change that last wrote a record could not be read");
                None
            }
        }
    }

    /// Record `name` of `kind` homed at `home`, where this build cannot decode it.
    pub fn unreadable(&self, kind: KindCode, name: &str, home: &str) -> Option<&Arc<Unreadable>> {
        self.partition(home)?.unreadable(kind, name)
    }

    /// Every record of `kind` this build cannot decode, at every home.
    pub fn every_unreadable(&self, kind: KindCode) -> impl Iterator<Item = &Arc<Unreadable>> {
        self.partitions().flat_map(move |(_, partition)| partition.every_unreadable(kind))
    }

    /// Every resource of `kind` held readable, at every home: its home, its name and how it is
    /// held. Those unreadable are [`Self::every_unreadable`].
    pub fn every_held(&self, kind: KindCode) -> impl Iterator<Item = (&str, &str, Held)> {
        self.partitions().flat_map(move |(home, partition)| {
            let records = self.moment().prefixed(kind, "", home).filter(move |(name, _)| partition.unreadable(kind, name).is_none());
            records.map(move |(name, packed)| (home, name, self.with_value(kind, home, packed)))
        })
    }

    /// `held`, a resource of `kind`, laid out as its kind's rows with the documents they
    /// name, which are read from the log: how a reader of no one kind reads a record.
    pub fn rows(&self, _kind: KindCode, held: impl Borrow<Held>) -> Result<Rows, StoreError> {
        self.moment().rows(&held.borrow().packed)
    }

    /// Each home's watermark as read: the position these reads hold the log through.
    pub fn watermarks(&self) -> BTreeMap<String, u64> {
        self.partitions().map(|(home, partition)| (home.to_owned(), partition.watermark)).collect()
    }

    /// The resources of `kinds` written since each home's position in `at` (deleted ones among
    /// them), and each home's watermark they are read through. A home `at` does not name is read
    /// from its start. Expired, with why, where a home was loaded from a checkpoint since the
    /// position, which then names no change before it, or was reset behind the position.
    pub fn changed_since(&self, kinds: &[KindCode], at: &BTreeMap<String, u64>) -> Result<Since, String> {
        let mut changed = Vec::new();
        for home in self.homes() {
            changed.extend(self.changed_at(kinds, home, at.get(home).copied().unwrap_or(0))?);
        }
        Ok(Since { changed, through: self.watermarks() })
    }

    /// The resources of `kinds` homed at `home` written since its position `since`, as
    /// [`ViewRead::changed_since`] reads each home.
    pub fn changed_at(&self, kinds: &[KindCode], home: &str, since: u64) -> Result<Vec<Identity>, String> {
        let Some(partition) = self.partition(home) else { return Ok(Vec::new()) };
        partition.reaches(home, since)?;
        let mut changed = Vec::new();
        for kind in kinds {
            let written = partition.changes.get(kind).into_iter().flat_map(|changes| changes.range(since + 1..));
            changed.extend(written.map(|(_, name)| Identity { kind: *kind, name: name.to_string(), home: home.to_owned() }));
        }
        Ok(changed)
    }

    /// The value of `held`, a resource of kind `K`: the one kept, or decoded now where its kind keeps
    /// none.
    fn value<K: Kind + Send + Sync + 'static>(&self, held: &Held) -> Result<Arc<K>, StoreError> {
        let wrong = || StoreError::Stream(format!("a record of another type is held as a {}", K::KIND));
        if let Some(value) = &held.value {
            return Arc::clone(value).downcast::<K>().map_err(|_| wrong());
        }
        flotilla_schema::reads::decoded(K::KIND, 1);
        let value = flotilla_schema::Decoder::decode::<K>(self.moment().rows(&held.packed)?)?;
        Ok(Arc::new(value.with_identity(held.packed.name(), held.version)))
    }

    fn found_as<K: Kind + Send + Sync + 'static>(&self, home: &str, packed: Packed) -> Result<Found<K>, StoreError> {
        let held = self.with_value(K::CODE, home, packed);
        let value = self.value(&held)?;
        Ok(Found {
            home: Arc::from(home),
            name: held.packed.name().to_owned(),
            version: held.version,
            value,
            created_at: held.created_at,
            arrival: held.arrival,
        })
    }

    /// Resource `name` of kind `K` homed at `home`; refused while it is unreadable.
    pub fn get<K: Kind + Send + Sync + 'static>(&self, name: &str, home: &str) -> Result<Option<Arc<K>>, StoreError> {
        Ok(self.found(name, home)?.map(|found| found.value))
    }

    /// Resource `name` of kind `K` homed at `home`, with its version and when it was created;
    /// refused while it is unreadable.
    pub fn found<K: Kind + Send + Sync + 'static>(&self, name: &str, home: &str) -> Result<Option<Found<K>>, StoreError> {
        if let Some(unreadable) = self.unreadable(K::CODE, name, home) {
            return Err(unreadable.error());
        }
        let found = self.moment().packed(K::CODE, name, home).map(|packed| self.found_as(home, packed)).transpose()?;
        counted::<K>(ReadShape::Keyed, usize::from(found.is_some()));
        Ok(found)
    }

    /// The version of resource `name` of `kind` homed at `home`, unreadable or not.
    pub fn version(&self, kind: KindCode, name: &str, home: &str) -> Option<u64> {
        self.moment().packed(kind, name, home).map(|packed| packed.version())
    }

    /// The names of `home`'s resources of `kind` that begin with `prefix`, in order, unreadable or
    /// not: none is read.
    pub fn names<'r>(&'r self, kind: KindCode, prefix: &'r str, home: &str) -> impl Iterator<Item = &'r str> {
        self.moment().prefixed(kind, prefix, home).map(|(name, _)| name)
    }

    /// Every resource of kind `K` homed at `home`.
    pub fn every<K: Kind + Send + Sync + 'static>(&self, home: &str) -> Result<Selected<Found<K>>, StoreError> {
        self.named_from(home, "", ReadShape::WholeKind)
    }

    /// Every resource of kind `K` homed at `home` whose name begins with `prefix`, in name order.
    pub fn prefixed<K: Kind + Send + Sync + 'static>(&self, prefix: &str, home: &str) -> Result<Selected<Found<K>>, StoreError> {
        self.named_from(home, prefix, ReadShape::Index)
    }

    fn named_from<K: Kind + Send + Sync + 'static>(
        &self,
        home: &str,
        prefix: &str,
        shape: ReadShape,
    ) -> Result<Selected<Found<K>>, StoreError> {
        let mut selected = Selected::default();
        for (_, packed) in self.moment().prefixed(K::CODE, prefix, home) {
            self.select_one(&mut selected, home, packed)?;
        }
        counted::<K>(shape, selected.found.len());
        Ok(selected)
    }

    /// Adds `packed`, a resource of kind `K` homed at `home`, to `selected`.
    fn select_one<K: Kind + Send + Sync + 'static>(
        &self,
        selected: &mut Selected<Found<K>>,
        home: &str,
        packed: Packed,
    ) -> Result<(), StoreError> {
        match self.unreadable(K::CODE, packed.name(), home) {
            Some(unreadable) => selected.unreadable.push(Arc::clone(unreadable)),
            None => selected.found.push(self.found_as(home, packed)?),
        }
        Ok(())
    }

    /// Every resource of kind `K` named `name`, at whichever home holds one.
    pub fn named<K: Kind + Send + Sync + 'static>(&self, name: &str) -> Result<Selected<Found<K>>, StoreError> {
        let mut selected = Selected::default();
        for home in self.homes() {
            if let Some(packed) = self.moment().packed(K::CODE, name, home) {
                self.select_one(&mut selected, home, packed)?;
            }
        }
        counted::<K>(ReadShape::Keyed, selected.found.len());
        Ok(selected)
    }

    /// The resources of kind `K` `query` selects, at every home, in its index's order: different
    /// homes' rows interleave by its key, so where that orders by a home's own sequence the
    /// interleaving orders nothing; read such an index a home at a time. Refused while one it
    /// selects is unreadable; [`Self::select`] tells them apart.
    pub fn query<Q, K: Kind + Send + Sync + 'static>(&self, query: &IndexQuery<Q>) -> Result<Vec<Found<K>>, StoreError> {
        self.select(query)?.whole()
    }

    /// The resources of kind `K` `query` selects homed at `home`, in its index's order, refused as
    /// [`Self::query`] is.
    pub fn query_at<Q, K: Kind + Send + Sync + 'static>(&self, query: &IndexQuery<Q>, home: &str) -> Result<Vec<Found<K>>, StoreError> {
        self.select_at(query, home)?.whole()
    }

    /// What `query` selects, at every home, in its index's order: the resources of kind `K` that
    /// read, and those unreadable, whose index keys are their rows'.
    pub fn select<Q, K: Kind + Send + Sync + 'static>(&self, query: &IndexQuery<Q>) -> Result<Selected<Found<K>>, StoreError> {
        self.query_in(query, None)
    }

    /// [`Self::select`] of the resources homed at `home`.
    pub fn select_at<Q, K: Kind + Send + Sync + 'static>(
        &self,
        query: &IndexQuery<Q>,
        home: &str,
    ) -> Result<Selected<Found<K>>, StoreError> {
        self.query_in(query, Some(home))
    }

    /// The names of the resources `query` selects homed at `home`, in its index's order: none is read.
    pub fn names_at<Q>(&self, query: &IndexQuery<Q>, home: &str) -> Result<Vec<&str>, StoreError> {
        Ok(self.moment().selected(query, Some(home))?.into_iter().map(|(record, _)| record.name).collect())
    }

    /// The resources of kind `K` `query` selects, at every home, handed to `take` in its index's
    /// order, or from its end when `down`, until `take` answers false: only those handed are read.
    /// Homes interleave as in [`Self::query`]. Refused at one it reaches that is unreadable.
    pub fn walk<Q, K: Kind + Send + Sync + 'static>(
        &self,
        query: &IndexQuery<Q>,
        down: bool,
        take: impl FnMut(Found<K>) -> bool,
    ) -> Result<(), StoreError> {
        self.walk_in(query, None, down, take, Err)
    }

    /// [`Self::walk`] past each that is unreadable, for a reader that decides nothing on the ones it
    /// is not handed.
    pub fn walk_readable<Q, K: Kind + Send + Sync + 'static>(
        &self,
        query: &IndexQuery<Q>,
        down: bool,
        take: impl FnMut(Found<K>) -> bool,
    ) -> Result<(), StoreError> {
        self.walk_in(query, None, down, take, |_| Ok(()))
    }

    /// [`Self::walk`] of the resources homed at `home`.
    pub fn walk_at<Q, K: Kind + Send + Sync + 'static>(
        &self,
        query: &IndexQuery<Q>,
        home: &str,
        down: bool,
        take: impl FnMut(Found<K>) -> bool,
    ) -> Result<(), StoreError> {
        self.walk_in(query, Some(home), down, take, Err)
    }

    fn walk_in<Q, K: Kind + Send + Sync + 'static>(
        &self,
        query: &IndexQuery<Q>,
        home: Option<&str>,
        down: bool,
        mut take: impl FnMut(Found<K>) -> bool,
        unread: impl Fn(StoreError) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        let mut records = self.moment().selected(query, home)?;
        if down {
            records.reverse();
        }
        let mut handed = 0;
        for (record, packed) in records {
            if let Some(unreadable) = self.unreadable(record.kind, record.name, record.home) {
                unread(unreadable.error())?;
                continue;
            }
            handed += 1;
            if !take(self.found_as(record.home, packed)?) {
                break;
            }
        }
        counted::<K>(ReadShape::Index, handed);
        Ok(())
    }

    fn query_in<Q, K: Kind + Send + Sync + 'static>(
        &self,
        query: &IndexQuery<Q>,
        home: Option<&str>,
    ) -> Result<Selected<Found<K>>, StoreError> {
        let mut selected = Selected::default();
        for (record, packed) in self.moment().selected(query, home)? {
            self.select_one(&mut selected, record.home, packed)?;
        }
        counted::<K>(ReadShape::Index, selected.found.len());
        Ok(selected)
    }
}

/// Counts a read of kind `K` for the caller that made it, as a read of the store is counted: the
/// read and the records it returned.
fn counted<K: Kind>(shape: ReadShape, records: usize) {
    flotilla_schema::reads::read(K::KIND, shape);
    flotilla_schema::reads::rows(K::KIND, records);
}

/// What a home's log has after a position.
pub enum Tail {
    /// The next entries after it, in the home's order, without their documents: none once it is at the
    /// home's position.
    Entries(Vec<Event>),
    /// The home's position moved past it with no entries to read: a launch number reserved,
    /// which wrote nothing. The view moves to it.
    Skipped,
    /// The log no longer continues from it: caught up from a snapshot, reset, or expunged past it.
    /// The view starts again from the state.
    Cut,
}

/// The store, as the materialiser reads it: its state at a moment, and each home's entries in order.
pub trait LogSource: Send + Sync {
    /// The home the log is written at: the one whose writer is in this process.
    fn home(&self) -> &str;
    /// The homes the log holds.
    fn homes(&self) -> Vec<String>;
    /// The kinds whose records are read.
    fn kinds(&self) -> &[KindCode];
    /// `home`'s position: its last sequence held.
    fn position(&self, home: &str) -> u64;
    /// The store as of the last commit.
    fn moment(&self) -> Moment;
    /// Up to `limit` of `home`'s entries after `after`, of those `moment` holds.
    fn tail(&self, moment: &Moment, home: &str, after: u64, limit: u32) -> Result<Tail, StoreError>;
    /// What `home` wrote about its records of `kinds` after `after`, through `through`, in its order
    /// ([`flotilla_schema_sqlite::Read::written`]).
    fn written(&self, home: &str, kinds: &[KindCode], after: u64, through: u64) -> Result<Vec<Written>, StoreError>;
    /// Calls `listener` after each commit to the log, while the caller keeps it alive.
    fn on_commit(&self, listener: Weak<CommitListener>);
    /// Hands `read` resource `identity`'s own log, on one read of it.
    fn history(&self, identity: &Identity, read: &mut dyn FnMut(&mut dyn ResourceLog) -> Result<(), StoreError>) -> Result<(), StoreError>;
}

/// One resource's own log, as the log holds it: entries a replica restored from a later snapshot
/// does not hold read as absent.
pub trait ResourceLog {
    /// Up to `limit` of its entries after version `after`, in order.
    fn entries(&mut self, after: u64, limit: u32) -> Result<Vec<Event>, StoreError>;
    /// Its newest entry of `edge`, logged here or carried by the snapshot it was restored from.
    fn last_edge(&mut self, edge: &Code) -> Result<Option<Event>, StoreError>;
    /// Its home's change `seq`: who wrote it, when, and what from.
    fn change(&mut self, seq: u64) -> Result<Option<ChangeHeader>, StoreError>;
}

/// [`ResourceLog`] on one read of the store: a resource it does not hold has no entries.
struct StoreResourceLog<'r, 'c> {
    read: &'r mut flotilla_schema_sqlite::Read<'c>,
    id: Option<flotilla_schema_sqlite::ResourceId>,
    home: &'r str,
}

impl ResourceLog for StoreResourceLog<'_, '_> {
    fn entries(&mut self, after: u64, limit: u32) -> Result<Vec<Event>, StoreError> {
        self.id.map_or(Ok(Vec::new()), |id| self.read.changes(id, after, limit))
    }

    fn last_edge(&mut self, edge: &Code) -> Result<Option<Event>, StoreError> {
        self.id.map_or(Ok(None), |id| self.read.last_edge(id, edge))
    }

    fn change(&mut self, seq: u64) -> Result<Option<ChangeHeader>, StoreError> {
        self.read.change(self.home, seq)
    }
}

/// [`LogSource`] over the decided store's log, read on its read connections.
pub struct StoreLogSource {
    store: Arc<StoreHandle>,
    kinds: Vec<KindCode>,
}

impl StoreLogSource {
    pub fn new(store: Arc<StoreHandle>, kinds: &KindRegistry) -> Self {
        Self { store, kinds: kinds.iter().map(|set| set.code).collect() }
    }

    fn with_reader<T>(&self, op: impl FnOnce(&mut flotilla_schema_sqlite::Read<'_>) -> Result<T, StoreError>) -> Result<T, StoreError> {
        let mut reader = self.store.reader()?;
        let mut read = reader.read()?;
        op(&mut read)
    }
}

impl LogSource for StoreLogSource {
    fn home(&self) -> &str {
        self.store.home()
    }

    fn homes(&self) -> Vec<String> {
        self.store.homes()
    }

    fn kinds(&self) -> &[KindCode] {
        &self.kinds
    }

    fn position(&self, home: &str) -> u64 {
        self.store.position(home)
    }

    fn moment(&self) -> Moment {
        self.store.moment()
    }

    fn tail(&self, moment: &Moment, home: &str, after: u64, limit: u32) -> Result<Tail, StoreError> {
        let own = home == self.store.home();
        let mut read = moment.read();
        let last = read.last_sequence(home)?;
        if after > last || after < read.resume_floor(home)? || !flotilla_schema_sqlite::stream::continues(&mut read, home, after, last)? {
            return Ok(Tail::Cut);
        }
        let entries = read.bare_changes_since(home, after, limit)?;
        Ok(match entries.is_empty() {
            false => Tail::Entries(entries),
            true if after == last => Tail::Entries(entries),
            // A home's sequence moves without entries for an empty change, which wrote nothing. A
            // cursor behind a snapshot is cut by the floor above; this finds a gap in another
            // home's log, which `append` accepts.
            true if own || flotilla_schema_sqlite::stream::wrote_nothing(&mut read, home, after, last)? => Tail::Skipped,
            true => Tail::Cut,
        })
    }

    fn written(&self, home: &str, kinds: &[KindCode], after: u64, through: u64) -> Result<Vec<Written>, StoreError> {
        self.with_reader(|read| read.written(home, kinds, after, through))
    }

    fn on_commit(&self, listener: Weak<CommitListener>) {
        self.store.on_commit(listener)
    }

    fn history(&self, identity: &Identity, read: &mut dyn FnMut(&mut dyn ResourceLog) -> Result<(), StoreError>) -> Result<(), StoreError> {
        self.with_reader(|store| {
            let id = store.resolve(identity.kind, &identity.name, &identity.home)?;
            read(&mut StoreResourceLog { read: store, id, home: &identity.home })
        })
    }
}

/// Told, for each home, how long the views took to hold a commit of that home: from the first
/// commit they had not yet read until they held it. Must not block.
pub type LagObserver = dyn Fn(&str, Duration) + Send + Sync;

/// The homes committed to since the materialiser last read them, and when each first was.
#[derive(Default)]
struct Moved {
    homes: BTreeMap<String, Instant>,
    rescan: bool,
    /// Whether the materialiser is scheduled: it reads what moved before it ends.
    following: bool,
}

struct Inner {
    source: Arc<dyn LogSource>,
    kinds: KindRegistry,
    /// Each home's strings: a decoded record's text is its home's, shared by every record holding it.
    interners: Mutex<BTreeMap<String, flotilla_schema::Interner>>,
    published: RwLock<Arc<Published>>,
    /// Why each unreadable record held does not read, as last logged: each is logged once.
    logged: Mutex<BTreeMap<Identity, flotilla_schema::DecodeError>>,
    /// Where the materialiser runs: its blocking threads.
    runtime: tokio::runtime::Handle,
    moved: Mutex<Moved>,
    /// Held while the views are brought up to the store.
    applying: Mutex<()>,
    /// Woken as any partition moves, for a reader waiting [`Views::at_least`].
    reached: Notify,
    subscribers: Mutex<Vec<Weak<Subscribed>>>,
    lag: Mutex<Option<Arc<LagObserver>>>,
    _listener: Mutex<Option<Arc<CommitListener>>>,
}

/// The views over a [`LogSource`]: cloned freely, every clone the same.
#[derive(Clone)]
pub struct Views {
    inner: Arc<Inner>,
}

impl Views {
    /// Views of every home `source` holds, brought to its state now and kept current by a
    /// materialiser on the runtime's blocking threads from now on. Blocking: it reads every record.
    pub fn open(source: Arc<dyn LogSource>, kinds: KindRegistry) -> Result<Self, StoreError> {
        let published = Arc::new(Published { moment: source.moment(), partitions: BTreeMap::new() });
        let inner = Arc::new(Inner {
            source,
            kinds,
            interners: Mutex::default(),
            published: RwLock::new(published),
            logged: Mutex::default(),
            runtime: tokio::runtime::Handle::try_current()
                .map_err(|error| StoreError::Stream(format!("the views' materialiser has no runtime: {error}")))?,
            moved: Mutex::default(),
            applying: Mutex::default(),
            reached: Notify::new(),
            subscribers: Mutex::default(),
            lag: Mutex::default(),
            _listener: Mutex::default(),
        });
        // Listening first: a commit while the homes load is read after.
        let listener: Arc<CommitListener> = {
            let weak = Arc::downgrade(&inner);
            Arc::new(move |committed: &Committed<'_>| {
                let Some(inner) = weak.upgrade() else { return };
                let schedule = {
                    let mut moved = inner.moved.lock().unwrap_or_else(PoisonError::into_inner);
                    let now = Instant::now();
                    for home in committed.homes {
                        moved.homes.entry(home.clone()).or_insert(now);
                    }
                    moved.rescan |= committed.rescan;
                    let moved = &mut *moved;
                    (!moved.homes.is_empty() || moved.rescan) && !std::mem::replace(&mut moved.following, true)
                };
                if schedule {
                    let views = Arc::downgrade(&inner);
                    inner.runtime.spawn_blocking(move || {
                        flotilla_schema::reads::operation("views follower").in_scope(|| views.upgrade().inspect(Inner::follow))
                    });
                }
            })
        };
        inner.source.on_commit(Arc::downgrade(&listener));
        *inner._listener.lock().unwrap_or_else(PoisonError::into_inner) = Some(listener);
        inner.catch_up()?;
        Ok(Self { inner })
    }

    /// The views of `service`'s log: the one its holders share, opened here when none is held.
    /// Blocking when it opens them: it reads every home's records.
    pub fn of(store: &Arc<StoreHandle>) -> Result<Self, StoreError> {
        if let Some(inner) = store.attached().and_then(|held| held.downcast::<Inner>().ok()) {
            return Ok(Self { inner });
        }
        let kinds = store.reader()?.kinds().clone();
        let opened = Self::open(Arc::new(StoreLogSource::new(Arc::clone(store), &kinds)), kinds)?;
        let attached = store.attach(Arc::clone(&opened.inner) as Arc<dyn Any + Send + Sync>);
        let inner =
            attached.downcast::<Inner>().map_err(|_| StoreError::Stream("another kind of value is attached to the store".into()))?;
        Ok(Self { inner })
    }

    /// Tells `observer` how long each home's commits took to reach the views.
    pub fn observe_lag(&self, observer: Arc<LagObserver>) {
        *self.inner.lag.lock().unwrap_or_else(PoisonError::into_inner) = Some(observer);
    }

    /// The position of `home`'s log the views hold now; none for a home they do not hold.
    pub fn watermark(&self, home: &str) -> Option<u64> {
        self.inner.published().partitions.get(home).map(|partition| partition.watermark)
    }

    /// The kinds the views hold.
    pub fn kinds(&self) -> &KindRegistry {
        &self.inner.kinds
    }

    /// The name of the registered kind `code`.
    pub fn kind_name(&self, code: KindCode) -> Option<&str> {
        self.inner.kinds.get(code).map(|set| set.kind.as_str())
    }

    /// The views as of one moment, no earlier than this home's log now: its writer is in this process,
    /// so a reader here sees every write made here before it, as the one who wrote it expects.
    /// Another home is as replication left it; a reader that must see one of its writes asks
    /// [`Views::at_least`].
    pub fn read(&self) -> Result<ViewRead, StoreError> {
        self.bring_up(self.inner.source.home())?;
        Ok(self.now())
    }

    /// The views as they stand, whatever has been written since: for a reader that waited for what it
    /// needs.
    pub fn now(&self) -> ViewRead {
        ViewRead { published: self.inner.published() }
    }

    /// How far each home's log is ahead of its view: its position less the view's watermark.
    pub fn behind(&self) -> BTreeMap<String, u64> {
        let now = self.now();
        let behind =
            |(home, partition): (&str, &Partition)| (home.to_owned(), self.inner.source.position(home).saturating_sub(partition.watermark));
        now.partitions().map(behind).collect()
    }

    /// Wakes for each batch the views take that writes one of `kinds`, carrying what it wrote:
    /// woken, the subscriber reads the views holding it.
    pub fn subscribe(&self, kinds: impl IntoIterator<Item = KindCode>) -> Subscription {
        let subscribed = Arc::new(Subscribed::new(kinds, false));
        self.inner.subscribers.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::downgrade(&subscribed));
        Subscription { subscribed, passed: Tokens::new(), _views: Arc::clone(&self.inner) }
    }

    /// Counts the batches the views publish that write one of `kinds`, keeping none of them.
    pub fn count(&self, kinds: impl IntoIterator<Item = KindCode>) -> Counted {
        let subscribed = Arc::new(Subscribed::new(kinds, true));
        self.inner.subscribers.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::downgrade(&subscribed));
        Counted { subscribed, _views: Arc::clone(&self.inner) }
    }

    /// Brings the views up to the store on the caller's thread, when they are behind `home`'s log:
    /// what replication does once it has applied a round of `home`'s entries, so a reader after the
    /// round reads them. Blocking.
    pub fn bring_up(&self, home: &str) -> Result<(), StoreError> {
        let position = self.inner.source.position(home);
        match self.watermark(home).is_some_and(|held| held >= position) {
            true => Ok(()),
            false => self.inner.catch_up(),
        }
    }

    /// `read` over resource `identity`'s own log, on one read of it: what a reader takes from a
    /// record's history, which the views do not hold. Blocking.
    pub fn history<T>(
        &self,
        identity: &Identity,
        read: impl FnOnce(&mut dyn ResourceLog) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let (mut read, mut done) = (Some(read), None);
        self.inner.source.history(identity, &mut |log| {
            if let Some(read) = read.take() {
                done = Some(read(log)?);
            }
            Ok(())
        })?;
        done.ok_or_else(|| StoreError::Stream("the log was not read".into()))
    }

    /// What each home wrote about its records of `kinds` since its position in `at`, from its log,
    /// through where `read` holds it: `each` is handed the home and the entry. A home `at` does not
    /// name is one followed since, whose records are each handed as created. Expired, with why, where
    /// the log no longer reaches back: a home was loaded from a checkpoint since the position, or was
    /// reset behind it. Blocking.
    pub fn written_since(
        &self,
        read: &ViewRead,
        kinds: &[KindCode],
        at: &BTreeMap<String, u64>,
        mut each: impl FnMut(&str, Written),
    ) -> Result<Result<(), String>, StoreError> {
        for (home, partition) in read.partitions() {
            let Some(since) = at.get(home).copied() else {
                for kind in kinds {
                    for (name, packed) in read.moment().prefixed(*kind, "", home) {
                        each(home, Written { position: packed.version(), what: What::Create, kind: *kind, name: name.to_owned() });
                    }
                }
                continue;
            };
            if let Err(expired) = partition.reaches(home, since) {
                return Ok(Err(expired));
            }
            if since < partition.watermark {
                self.inner.source.written(home, kinds, since, partition.watermark)?.into_iter().for_each(|entry| each(home, entry));
            }
        }
        Ok(Ok(()))
    }

    /// Resolves once the views hold every write the log holds now, at every home.
    pub async fn caught_up(&self) {
        let source = &self.inner.source;
        let now: Tokens =
            source.homes().into_iter().map(|home| flotilla_schema::Token { position: source.position(&home), home }).collect();
        self.at_least(&now).await
    }

    /// Resolves once the views hold every write `tokens` name: each home's watermark has reached
    /// the position asked for, and each subscriber the writes concern has them to
    /// [`take`](Subscription::take). Woken as the views move, never on a timer.
    pub async fn at_least(&self, tokens: &Tokens) {
        loop {
            let moved = self.inner.reached.notified();
            tokio::pin!(moved);
            moved.as_mut().enable();
            if tokens.reached(|home| self.watermark(home).unwrap_or(0)) {
                // Views found published may be one a publish has not yet told its subscribers
                // of: wait out that publish, as `Counted::current` does (#5187).
                drop(self.inner.subscribers.lock().unwrap_or_else(PoisonError::into_inner));
                return;
            }
            moved.await;
        }
    }
}

impl Inner {
    /// The materialiser, scheduled by the commit that finds none running: passes on a blocking
    /// thread, straight from the commit, until no home has moved since. A pass that cannot read
    /// the log ends it, and the next commit schedules it again.
    fn follow(self: &Arc<Self>) {
        loop {
            {
                let mut moved = self.moved.lock().unwrap_or_else(PoisonError::into_inner);
                if moved.homes.is_empty() && !moved.rescan {
                    moved.following = false;
                    return;
                }
            }
            if let Err(error) = self.catch_up() {
                tracing::warn!(%error, "the views could not read the log; retrying at the next commit");
                self.moved.lock().unwrap_or_else(PoisonError::into_inner).following = false;
                return;
            }
        }
    }

    fn published(&self) -> Arc<Published> {
        Arc::clone(&self.published.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Brings every home to the state as it is now and publishes them together, on the materialiser's
    /// thread or a reader's, and tells the lag observer how long the commits it published waited:
    /// from the first commit to a home not yet read to this catch-up's end. A commit after the state
    /// is taken is left to the next.
    fn catch_up(&self) -> Result<(), StoreError> {
        // One at a time, the materialiser or a reader: each publishes from what it read.
        let _applying = self.applying.lock().unwrap_or_else(PoisonError::into_inner);
        let (since, rescan) = {
            let mut moved = self.moved.lock().unwrap_or_else(PoisonError::into_inner);
            (std::mem::take(&mut moved.homes), std::mem::take(&mut moved.rescan))
        };
        if let Err(error) = self.take(&self.source.moment()) {
            // Put back, so the next commit reads them again.
            let mut moved = self.moved.lock().unwrap_or_else(PoisonError::into_inner);
            for (home, at) in since {
                moved.homes.insert(home, at);
            }
            moved.rescan |= rescan;
            return Err(error);
        }
        let observer = self.lag.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(observer) = observer {
            since.iter().for_each(|(home, at)| observer(home, at.elapsed()));
        }
        Ok(())
    }

    /// Publishes the views at `moment`.
    fn take(&self, moment: &Moment) -> Result<(), StoreError> {
        let before = self.published();
        let mut partitions = before.partitions.clone();
        let mut wake = ViewWake::default();
        // A home forgotten since is read as holding nothing.
        let homes: BTreeSet<String> = self.source.homes().into_iter().chain(partitions.keys().cloned()).collect();
        for home in homes {
            let held = partitions.get(&home);
            if held.is_some_and(|held| held.watermark == moment.through(&home)) {
                continue;
            }
            let brought = self.interned(&home, || self.bring(held, &before.moment, moment, &home, &mut wake))?;
            partitions.insert(home, Arc::new(brought));
        }
        self.publish(Published { moment: moment.clone(), partitions }, &wake);
        Ok(())
    }

    /// `work`, decoding with `home`'s interner, which is swept after it.
    fn interned<T>(&self, home: &str, work: impl FnOnce() -> T) -> T {
        let mut interner = self.interners.lock().unwrap_or_else(PoisonError::into_inner).remove(home).unwrap_or_default();
        let done = flotilla_schema::text::interning(&mut interner, work);
        interner.sweep();
        self.interners.lock().unwrap_or_else(PoisonError::into_inner).insert(home.to_owned(), interner);
        done
    }

    /// `home`'s partition at `moment`: `held`, which is as of `before`, moved by what the log says
    /// changed between them, or loaded from the state where it does not say.
    fn bring(
        &self,
        held: Option<&Arc<Partition>>,
        before: &Moment,
        moment: &Moment,
        home: &str,
        wake: &mut ViewWake,
    ) -> Result<Partition, StoreError> {
        let Some(held) = held else {
            wake.rescanned.insert(home.to_owned());
            return self.load(moment, home);
        };
        let mut changed = BTreeMap::new();
        let mut also = BTreeSet::new();
        let mut after = held.watermark;
        loop {
            match self.source.tail(moment, home, after, PAGE)? {
                Tail::Entries(entries) if entries.is_empty() => break,
                Tail::Entries(entries) => {
                    for entry in entries {
                        after = entry.home_seq;
                        // An expunge names the record it removed.
                        also.extend(entry.effect.expunged.as_ref().map(|record| (record.kind, record.name.clone())));
                        changed.insert(entry.identity(), entry.home_seq);
                    }
                }
                Tail::Skipped => break,
                Tail::Cut => {
                    wake.rescanned.insert(home.to_owned());
                    return self.load(moment, home);
                }
            }
        }
        let mut partition = Partition::clone(held);
        also.extend(changed.keys().map(|record| (record.kind, record.name.clone())));
        for (kind, name) in also {
            self.move_record(&mut partition, before, moment, kind, &name, home)?;
        }
        wake.changed.extend(changed);
        partition.watermark = moment.through(home);
        Ok(partition)
    }

    /// `home`'s partition from the state at `moment` alone.
    #[tracing::instrument(name = "views.load", skip_all, fields(home))]
    fn load(&self, moment: &Moment, home: &str) -> Result<Partition, StoreError> {
        let mut partition = Partition::default();
        for kind in self.source.kinds() {
            for name in moment.names(*kind, home) {
                self.settle(&mut partition, moment, *kind, name, home)?;
            }
        }
        partition.watermark = moment.through(home);
        partition.loaded_at = partition.watermark;
        Ok(partition)
    }

    /// Moves what `partition` keeps of record `name` of `kind` at `home` from `before` to `moment`.
    fn move_record(
        &self,
        partition: &mut Partition,
        before: &Moment,
        moment: &Moment,
        kind: KindCode,
        name: &str,
        home: &str,
    ) -> Result<(), StoreError> {
        if let Some((_, position)) = before.written(kind, name, home) {
            partition.changes.entry(kind).or_default().remove(&position);
        }
        if let Some(values) = partition.values.get_mut(&kind) {
            values.remove(name);
        }
        if let Some(unreadable) = partition.unreadable.get_mut(&kind) {
            unreadable.remove(name);
        }
        self.settle(partition, moment, kind, name, home)
    }

    /// Places what is kept of record `name` of `kind` at `home`, as `moment` holds it: its write
    /// among the changes, and its value or what does not decode of it. A kind not registered by its
    /// type is not read.
    fn settle(&self, partition: &mut Partition, moment: &Moment, kind: KindCode, name: &str, home: &str) -> Result<(), StoreError> {
        let (Some(typed), Some(set)) = (self.kinds.typed(kind), self.kinds.get(kind)) else { return Ok(()) };
        let Some((name, position)) = moment.written(kind, name, home) else { return Ok(()) };
        partition.changes.entry(kind).or_default().insert(position, Arc::clone(&name));
        // One marked unread is read by no one.
        let Some(packed) = moment.packed(kind, &name, home) else { return Ok(()) };
        let rows = moment.rows(&packed)?;
        let identity = Identity { kind, name: name.to_string(), home: home.to_owned() };
        match (typed.decode)(rows.clone(), &name, position) {
            Ok(value) => {
                self.logged.lock().unwrap_or_else(PoisonError::into_inner).remove(&identity);
                if !PACKED.contains(&kind) {
                    partition.values.entry(kind).or_default().insert(name, value);
                }
            }
            Err(reason) => {
                let held = Unreadable {
                    kind: set.kind.clone(),
                    version: position,
                    created_at: packed.created().unwrap_or(CreatedAt(0)),
                    texts: texts(set, &rows, &reason),
                    sets: sets(set, &rows),
                    identity,
                    reason,
                    rows,
                };
                self.log_once(&held);
                partition.unreadable.entry(kind).or_default().insert(name, Arc::new(held));
            }
        }
        Ok(())
    }

    fn log_once(&self, held: &Unreadable) {
        let before = self.logged.lock().unwrap_or_else(PoisonError::into_inner).insert(held.identity.clone(), held.reason.clone());
        if before.as_ref() == Some(&held.reason) {
            return;
        }
        tracing::warn!(
            kind = %held.kind,
            name = %held.identity.name,
            home = %held.identity.home,
            column = held.reason.column().unwrap_or_default(),
            value = held.reason.value().unwrap_or_default(),
            reason = %held.reason,
            "this build cannot read a stored record; it is kept as it is, and what needs it waits for a build that can"
        );
    }

    /// Publishes `views` and announces what moved them: each subscriber `wake` concerns is
    /// counted, then the readers waiting at_least are woken, then the subscribers. A reader that
    /// waited for a write reads a count that holds it.
    ///
    /// The views are placed and their subscribers counted under the subscribers' lock, as one
    /// step to [`Counted::current`], which passes through that lock before it reads a count: a
    /// reader that finds these views placed, and so does not bring them up itself, never reads a
    /// count from before them (#4825).
    fn publish(&self, views: Published, wake: &ViewWake) {
        let mut told = Vec::new();
        {
            let mut subscribers = self.subscribers.lock().unwrap_or_else(PoisonError::into_inner);
            *self.published.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(views);
            subscribers.retain(|subscriber| match subscriber.upgrade() {
                Some(subscriber) => {
                    if subscriber.tell(wake) {
                        told.push(subscriber);
                    }
                    true
                }
                None => false,
            });
        }
        self.reached.notify_waiters();
        for subscriber in told {
            subscriber.notify.notify_one();
        }
    }
}

/// What the views took since a subscriber last took a wake: each resource of its kinds written,
/// at its position, and the homes reloaded from a checkpoint, whose resources moved unseen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewWake {
    pub changed: BTreeMap<flotilla_schema::Identity, u64>,
    pub rescanned: std::collections::BTreeSet<String>,
}

impl ViewWake {
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.rescanned.is_empty()
    }

    /// Each home's furthest position among the writes.
    pub fn tokens(&self) -> Tokens {
        self.changed.iter().map(|(identity, position)| flotilla_schema::Token::new(identity.home.clone(), *position)).collect()
    }

    fn merge(&mut self, other: ViewWake) {
        for (identity, position) in other.changed {
            let held = self.changed.entry(identity).or_default();
            *held = (*held).max(position);
        }
        self.rescanned.extend(other.rescanned);
    }
}

struct Subscribed {
    kinds: std::collections::BTreeSet<KindCode>,
    /// A subscriber that only counts its wakes keeps none of them.
    counting: bool,
    wake: Mutex<ViewWake>,
    /// The batches that concerned it, counted as each is published.
    count: Arc<std::sync::atomic::AtomicU64>,
    notify: Notify,
}

impl Subscribed {
    fn new(kinds: impl IntoIterator<Item = KindCode>, counting: bool) -> Self {
        Self { kinds: kinds.into_iter().collect(), counting, wake: Mutex::default(), count: Arc::default(), notify: Notify::new() }
    }

    /// Takes `wake`'s part that concerns it; whether there was one, which wakes it.
    fn tell(&self, wake: &ViewWake) -> bool {
        let changed = wake.changed.iter().filter(|(identity, _)| self.kinds.contains(&identity.kind));
        let mine = ViewWake {
            changed: changed.map(|(identity, position)| (identity.clone(), *position)).collect(),
            rescanned: wake.rescanned.clone(),
        };
        if mine.is_empty() {
            return false;
        }
        self.count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if !self.counting {
            self.wake.lock().unwrap_or_else(PoisonError::into_inner).merge(mine);
        }
        true
    }
}

/// How many batches the views published of some kinds: see [`Views::count`].
#[derive(Clone)]
pub struct Counted {
    subscribed: Arc<Subscribed>,
    // As a subscription does, it keeps open the views it counts.
    _views: Arc<Inner>,
}

impl Counted {
    /// The count once this home's partition is brought up to its log: by then it has counted
    /// every write made here before the call, as a read would see them. A failure to bring it up
    /// leaves the count where it is; the read that follows meets the failure.
    pub fn current(&self) -> u64 {
        let views = Views { inner: Arc::clone(&self._views) };
        drop(views.bring_up(views.inner.source.home()));
        // A partition the bring-up found placed may be one a publish has not yet counted: wait
        // out that publish, which places and counts under this lock (#4825).
        drop(views.inner.subscribers.lock().unwrap_or_else(PoisonError::into_inner));
        self.subscribed.count.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// A cursor over some kinds' changes at every home, read from the views: what changed since a
/// position is the views' change index, never the log.
pub struct ViewCursor {
    views: Views,
    kinds: Vec<KindCode>,
    /// Each home's watermark its passes have read through.
    through: BTreeMap<String, u64>,
    /// The batches of its kinds the views published.
    counted: Counted,
}

impl ViewCursor {
    /// Follows `kinds` from where the views stand now.
    pub fn start(views: Views, kinds: impl IntoIterator<Item = KindCode>) -> Result<Self, StoreError> {
        let kinds: Vec<KindCode> = kinds.into_iter().collect();
        let counted = views.count(kinds.iter().copied());
        let through = views.read()?.watermarks();
        Ok(Self { views, kinds, through, counted })
    }

    /// What its kinds changed since the last pass, on the read it was taken from. A home loaded
    /// afresh since names no change before it: every home is rescanned from here.
    pub fn pass(&mut self) -> Result<(ViewRead, Vec<crate::follow::Followed>), StoreError> {
        let read = self.views.read()?;
        let followed = match read.changed_since(&self.kinds, &self.through) {
            Ok(since) => {
                self.through = since.through;
                since.changed.into_iter().map(crate::follow::Followed::Changed).collect()
            }
            Err(_) => {
                self.through = read.watermarks();
                read.homes().map(|home| crate::follow::Followed::Rescan(home.to_owned())).collect()
            }
        };
        Ok((read, followed))
    }

    /// How far its passes have read, summed over the homes: moves with each pass that read more.
    pub fn position(&self) -> u64 {
        self.through.values().fold(0, |sum, read| sum.saturating_add(*read))
    }

    /// Each home's watermark its passes have read through.
    pub fn read_through(&self) -> BTreeMap<String, u64> {
        self.through.clone()
    }

    /// What its kinds changed since `at`, on the read it was taken from; leaves the cursor where
    /// it is.
    pub fn since(&self, at: &BTreeMap<String, u64>) -> Result<(ViewRead, Result<Since, String>), StoreError> {
        let read = self.views.read()?;
        let since = read.changed_since(&self.kinds, at);
        Ok((read, since))
    }

    /// The batches of its kinds the views published, this home's brought up first: see
    /// [`Counted::current`].
    pub fn counted(&self) -> Counted {
        self.counted.clone()
    }
}

/// A subscriber's wakes: see [`Views::subscribe`].
pub struct Subscription {
    subscribed: Arc<Subscribed>,
    passed: Tokens,
    // The store holds the views weakly: a subscriber keeps open the views that wake it.
    _views: Arc<Inner>,
}

impl Subscription {
    /// Resolves once the views have taken a write of its kinds since the last wake was taken. Safe
    /// to drop unresolved: the wake stays.
    pub async fn woken(&self) {
        self.subscribed.notify.notified().await;
    }

    /// Takes what woke it, coalesced since the last take: the views already hold all of it.
    pub fn take(&mut self) -> ViewWake {
        let wake = std::mem::take(&mut *self.subscribed.wake.lock().unwrap_or_else(PoisonError::into_inner));
        self.passed.merge(wake.tokens());
        wake
    }

    /// Each home's furthest position among the wakes taken.
    pub fn passed(&self) -> &Tokens {
        &self.passed
    }
}
