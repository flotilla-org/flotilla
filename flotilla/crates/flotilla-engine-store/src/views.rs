//! The views every reader reads (#4662): one shared materialiser builds each home's records from
//! that home's log, in memory, beside the commit path and never in it.
//!
//! The materialiser depends only on the log: its entries in each home's order, its positions,
//! and a checkpoint of a home's records to start from (at open, and when a home's log no longer
//! continues from where the view left it: a replica caught up from a snapshot or reset). Every
//! commit wakes it. State is partitioned by home: a home's partition moves only by that home's
//! entries, the local home's by the local writer's and each other home's by what replication
//! applied. Each partition has a watermark, the position of its home's log it holds; a reader that
//! must see some writes asks [`Views::at_least`] their tokens. Records are typed values, the kinds'
//! own stored types, held in persistent maps a reader takes whole and reads without a lock.

use std::{
    any::Any,
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError, RwLock, Weak},
    time::{Duration, Instant},
};

use flotilla_schema::{
    reads::ReadShape, AnyValue, ChangeHeader, Code, Condition, CreatedAt, Event, Identity, IndexQuery, Kind, KindCode, KindRegistry, Rows,
    TableSet, Tokens, Value,
};
use flotilla_schema_sqlite::{
    stream::{CommitListener, Committed},
    Lowered, Lowering, Snapshot, StoreError, StoreHandle,
};
use tokio::sync::Notify;

use crate::unreadable::{sets, texts, Selected, Unreadable};

/// Entries read per page.
const PAGE: u32 = 256;

/// One resource as a view holds it: its value, a kind's stored type, at its version.
#[derive(Clone)]
pub struct Held {
    pub version: u64,
    pub value: AnyValue,
    /// When it was created at its home.
    pub created_at: CreatedAt,
    /// The change of its newest entry: why it is as it is.
    pub cause: Option<Arc<ChangeHeader>>,
    /// When the views first held it, across every home: the order a declared index breaks ties
    /// by, as a store's row ids do.
    arrival: u64,
    /// Its keys in its kind's declared indexes.
    keys: Arc<[(usize, Vec<Value>)]>,
}

/// One row of a declared index: the index, its `eq` then `order` values, and the resource.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct IndexRow {
    index: usize,
    key: Vec<Value>,
    arrival: u64,
    name: String,
}

/// One home's records as of its watermark, every kind's in a persistent map: a reader takes the
/// partition whole, cheaply, and the writer's next batch never moves what it holds.
#[derive(Clone)]
pub struct Partition {
    home: Arc<str>,
    watermark: u64,
    kinds: imbl::OrdMap<KindCode, imbl::OrdMap<String, Held>>,
    /// Each kind's declared indexes over the resources held.
    indexes: imbl::OrdMap<KindCode, imbl::OrdSet<IndexRow>>,
    /// Each kind's resources by the position of their last write, those deleted and not yet
    /// expunged among them: what changed since a position.
    changes: imbl::OrdMap<KindCode, imbl::OrdMap<u64, String>>,
    /// Each kind's deleted resources not yet expunged, at their delete's position.
    gone: imbl::OrdMap<KindCode, imbl::OrdMap<String, u64>>,
    /// The watermark it was last loaded from a checkpoint at: what changed before it is unknown.
    loaded_at: u64,
    /// Each closed kind's records marked unread: held so later entries move them, read by no one.
    unread: imbl::OrdMap<KindCode, imbl::OrdMap<String, Held>>,
    /// Each kind's records this build cannot decode, held as their rows: a read that needs one is
    /// refused, and the entry that makes one decode places it.
    unreadable: imbl::OrdMap<KindCode, imbl::OrdMap<String, Arc<Unreadable>>>,
}

impl Partition {
    fn empty(home: &str) -> Self {
        Self {
            home: Arc::from(home),
            watermark: 0,
            kinds: imbl::OrdMap::new(),
            indexes: imbl::OrdMap::new(),
            changes: imbl::OrdMap::new(),
            gone: imbl::OrdMap::new(),
            loaded_at: 0,
            unread: imbl::OrdMap::new(),
            unreadable: imbl::OrdMap::new(),
        }
    }

    pub fn home(&self) -> &str {
        &self.home
    }

    /// The position of its home's log it holds.
    pub fn watermark(&self) -> u64 {
        self.watermark
    }

    /// Resource `name` of kind `kind`, as held; refused while it is unreadable.
    pub fn held(&self, kind: KindCode, name: &str) -> Result<Option<&Held>, StoreError> {
        match self.unreadable(kind, name) {
            Some(unreadable) => Err(unreadable.error()),
            None => Ok(self.readable(kind, name)),
        }
    }

    fn readable(&self, kind: KindCode, name: &str) -> Option<&Held> {
        self.kinds.get(&kind)?.get(name)
    }

    /// Resource `name` of kind `kind`, while this build cannot decode it.
    pub fn unreadable(&self, kind: KindCode, name: &str) -> Option<&Arc<Unreadable>> {
        self.unreadable.get(&kind)?.get(name)
    }

    /// Every record of kind `kind` this build cannot decode, by name.
    pub fn every_unreadable(&self, kind: KindCode) -> impl Iterator<Item = &Arc<Unreadable>> + '_ {
        self.unreadable.get(&kind).into_iter().flat_map(|names| names.values())
    }

    /// Resource `name` of kind `K`; refused while it is unreadable.
    pub fn get<K: Kind + Send + Sync + 'static>(&self, name: &str) -> Result<Option<Arc<K>>, StoreError> {
        Ok(self.held(K::CODE, name)?.and_then(typed))
    }
}

fn typed<K: Kind + Send + Sync + 'static>(held: &Held) -> Option<Arc<K>> {
    Arc::clone(&held.value).downcast::<K>().ok()
}

impl Partition {
    /// Places `held` as resource `name` of `kind`, replacing what was held, its index rows with it.
    fn place(&mut self, kind: KindCode, name: String, held: Held) {
        self.unplace(kind, &name);
        self.forget_gone(kind, &name);
        self.index(kind, &name, &held.keys, held.arrival);
        self.changes.entry(kind).or_default().insert(held.version, name.clone());
        self.kinds.entry(kind).or_default().insert(name, held);
    }

    /// Holds `held`, which this build cannot decode, in its place, its index rows with it.
    fn place_unreadable(&mut self, held: Arc<Unreadable>) {
        let Identity { kind, name, .. } = held.identity.clone();
        self.unplace(kind, &name);
        self.forget_gone(kind, &name);
        self.index(kind, &name, &held.keys, held.arrival);
        self.changes.entry(kind).or_default().insert(held.version, name.clone());
        self.unreadable.entry(kind).or_default().insert(name, held);
    }

    fn index(&mut self, kind: KindCode, name: &str, keys: &[(usize, Vec<Value>)], arrival: u64) {
        let rows = self.indexes.entry(kind).or_default();
        for (index, key) in keys {
            rows.insert(IndexRow { index: *index, key: key.clone(), arrival, name: name.to_owned() });
        }
    }

    fn unindex(&mut self, kind: KindCode, name: &str, keys: &[(usize, Vec<Value>)], arrival: u64) {
        let Some(rows) = self.indexes.get_mut(&kind) else { return };
        for (index, key) in keys {
            rows.remove(&IndexRow { index: *index, key: key.clone(), arrival, name: name.to_owned() });
        }
    }

    /// Holds `held` as resource `name` of `kind`, marked unread: no reader finds it, and its write
    /// is among the changes, so a reader that held it learns it is gone from what it reads.
    fn place_unread(&mut self, kind: KindCode, name: String, held: Held) {
        self.unplace(kind, &name);
        self.forget_gone(kind, &name);
        self.changes.entry(kind).or_default().insert(held.version, name.clone());
        self.unread.entry(kind).or_default().insert(name, held);
    }

    /// Resource `name` of `kind` as the views move it, marked unread or not, and whether it is.
    fn moved(&self, kind: KindCode, name: &str) -> Option<(&Held, bool)> {
        match self.readable(kind, name) {
            Some(held) => Some((held, false)),
            None => self.unread.get(&kind)?.get(name).map(|held| (held, true)),
        }
    }

    /// Takes resource `name` of `kind` out, with its index rows and its place among the changes.
    fn unplace(&mut self, kind: KindCode, name: &str) -> Option<Held> {
        if let Some(unreadable) = self.unreadable.get_mut(&kind).and_then(|names| names.remove(name)) {
            self.unindex(kind, name, &unreadable.keys, unreadable.arrival);
            if let Some(changes) = self.changes.get_mut(&kind) {
                changes.remove(&unreadable.version);
            }
        }
        if let Some(unread) = self.unread.get_mut(&kind).and_then(|unread| unread.remove(name)) {
            if let Some(changes) = self.changes.get_mut(&kind) {
                changes.remove(&unread.version);
            }
        }
        let held = self.kinds.get_mut(&kind)?.remove(name)?;
        self.unindex(kind, name, &held.keys, held.arrival);
        if let Some(changes) = self.changes.get_mut(&kind) {
            changes.remove(&held.version);
        }
        Some(held)
    }

    /// Deletes resource `name` of `kind` by the entry at `position`, which then names it among the
    /// changes until it is expunged or created again.
    fn delete(&mut self, kind: KindCode, name: &str, position: u64) {
        self.unplace(kind, name);
        self.forget_gone(kind, name);
        self.changes.entry(kind).or_default().insert(position, name.to_owned());
        self.gone.entry(kind).or_default().insert(name.to_owned(), position);
    }

    /// Forgets that resource `name` of `kind` was deleted: it is expunged, or created again.
    fn forget_gone(&mut self, kind: KindCode, name: &str) {
        let Some(position) = self.gone.get_mut(&kind).and_then(|gone| gone.remove(name)) else { return };
        if let Some(changes) = self.changes.get_mut(&kind) {
            changes.remove(&position);
        }
    }

    /// The rows of declared index `index` of `kind` whose key starts with `eq`, in key order.
    fn index_rows<'a: 'q, 'q>(&'a self, kind: KindCode, index: usize, eq: &'q [Value]) -> impl Iterator<Item = &'a IndexRow> + 'q {
        let from = IndexRow { index, key: eq.to_vec(), arrival: 0, name: String::new() };
        self.indexes
            .get(&kind)
            .into_iter()
            .flat_map(move |rows| rows.range(from.clone()..))
            .take_while(move |row| row.index == index && row.key.starts_with(eq))
    }
}

/// Where an index reads a value of a row: its key, or its data.
#[derive(Clone, Copy, Debug)]
enum Column {
    Key(usize),
    Value(usize),
}

impl Column {
    fn of(self, row: &flotilla_schema::Row) -> &Value {
        match self {
            Column::Key(at) => &row.key[at],
            Column::Value(at) => &row.values[at],
        }
    }
}

/// One declared index as the views keep it.
#[derive(Debug)]
struct IndexPlan {
    name: String,
    table: usize,
    /// The `eq` columns, then the `order` columns.
    columns: Vec<Column>,
    /// Its partial predicate: each column holds one of its values, or is present when none.
    predicate: Vec<(Column, Option<Vec<Value>>)>,
}

/// Each kind's declared indexes, as the views keep them.
#[derive(Debug, Default)]
struct Plans(BTreeMap<KindCode, Vec<IndexPlan>>);

impl Plans {
    fn of(kinds: &KindRegistry) -> Self {
        Self(kinds.iter().map(|set| (set.code, plans(set))).collect())
    }

    /// The keys `rows`, a resource of `kind`, takes in its kind's indexes.
    fn keys(&self, kind: KindCode, rows: &Rows) -> Arc<[(usize, Vec<Value>)]> {
        let Some(plans) = self.0.get(&kind) else { return Arc::from(Vec::new()) };
        let mut keys = Vec::new();
        for (at, plan) in plans.iter().enumerate() {
            for row in rows.tables.get(plan.table).into_iter().flatten() {
                let holds = plan.predicate.iter().all(|(column, codes)| match (column.of(row), codes) {
                    (Value::Null, _) => false,
                    (_, None) => true,
                    (value, Some(codes)) => codes.contains(value),
                });
                let key = (at, plan.columns.iter().map(|column| column.of(row).clone()).collect::<Vec<_>>());
                if holds && !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        Arc::from(keys)
    }

    /// The index named `name` of `kind`: a root index before a nested one of the same name.
    fn find(&self, kind: KindCode, name: &str) -> Option<usize> {
        let plans = self.0.get(&kind)?;
        let named = || plans.iter().enumerate().filter(|(_, plan)| plan.name == name);
        named().find(|(_, plan)| plan.table == 0).or_else(|| named().next()).map(|(at, _)| at)
    }
}

/// `set`'s declared indexes, each column placed in its table's rows.
fn plans(set: &TableSet) -> Vec<IndexPlan> {
    let mut plans = Vec::new();
    for index in &set.indexes {
        let Some(table) = set.tables.iter().position(|table| table.name == index.table) else { continue };
        let place = |name: &str| -> Option<Column> {
            let described = &set.tables[table];
            described
                .key
                .iter()
                .position(|column| column.name == name)
                .map(Column::Key)
                .or_else(|| described.columns.iter().position(|column| column.name == name).map(Column::Value))
        };
        let Some(columns) = index.columns().map(place).collect::<Option<Vec<_>>>() else { continue };
        let Some(predicate) = index
            .predicate
            .iter()
            .map(|condition| {
                let column = place(condition.column())?;
                Some(match condition {
                    Condition::In { codes, .. } => (column, Some(codes.iter().map(|code| flotilla_schema::code_value(*code)).collect())),
                    Condition::NotNull { .. } => (column, None),
                })
            })
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        plans.push(IndexPlan { name: index.name.clone(), table, columns, predicate });
    }
    plans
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
    /// When the views first held it, across every home: the order its home wrote it in.
    pub arrival: u64,
}

/// Every partition as it was when the read was taken: what one read reads, all of it as of one
/// moment, whatever the views do meanwhile.
pub struct ViewRead {
    partitions: BTreeMap<String, Arc<Partition>>,
    plans: Arc<Plans>,
    kinds: Arc<KindRegistry>,
}

impl ViewRead {
    /// `home`'s partition as read.
    pub fn partition(&self, home: &str) -> Option<&Partition> {
        self.partitions.get(home).map(Arc::as_ref)
    }

    /// The homes read.
    pub fn homes(&self) -> impl Iterator<Item = &str> {
        self.partitions.keys().map(String::as_str)
    }

    /// Resource `name` of `kind` homed at `home`, as held; refused while it is unreadable.
    pub fn held(&self, kind: KindCode, name: &str, home: &str) -> Result<Option<&Held>, StoreError> {
        self.partition(home).map_or(Ok(None), |partition| partition.held(kind, name))
    }

    /// The change that last wrote resource `name` of `kind` homed at `home`, readable or not.
    pub fn cause(&self, kind: KindCode, name: &str, home: &str) -> Option<Arc<ChangeHeader>> {
        let partition = self.partition(home)?;
        match partition.unreadable(kind, name) {
            Some(unreadable) => unreadable.cause.clone(),
            None => partition.readable(kind, name)?.cause.clone(),
        }
    }

    /// Record `name` of `kind` homed at `home`, where this build cannot decode it.
    pub fn unreadable(&self, kind: KindCode, name: &str, home: &str) -> Option<&Arc<Unreadable>> {
        self.partition(home)?.unreadable(kind, name)
    }

    /// Every record of `kind` this build cannot decode, at every home.
    pub fn every_unreadable(&self, kind: KindCode) -> impl Iterator<Item = &Arc<Unreadable>> {
        self.partitions.values().flat_map(move |partition| partition.every_unreadable(kind))
    }

    /// Every resource of `kind` held readable, at every home: its home, its name and how it is
    /// held. Those unreadable are [`Self::every_unreadable`].
    pub fn every_held(&self, kind: KindCode) -> impl Iterator<Item = (&str, &str, &Held)> {
        self.partitions.values().flat_map(move |partition| {
            partition.kinds.get(&kind).into_iter().flatten().map(move |(name, held)| (partition.home(), name.as_str(), held))
        })
    }

    /// `held`, a resource of `kind`, laid out as its kind's rows: how a reader of no one kind
    /// reads a record.
    pub fn rows(&self, kind: KindCode, held: &Held) -> Result<Rows, StoreError> {
        let typed = self.kinds.typed(kind).ok_or_else(|| StoreError::Stream(format!("kind {kind} is not registered by its type")))?;
        (typed.encode)(held.value.as_ref() as &(dyn Any + Send + Sync)).map_err(encode_error)
    }

    /// Each home's watermark as read: the position these reads hold the log through.
    pub fn watermarks(&self) -> BTreeMap<String, u64> {
        self.partitions.iter().map(|(home, partition)| (home.clone(), partition.watermark)).collect()
    }

    /// The resources of `kinds` written since each home's position in `at` (deleted ones among
    /// them), and each home's watermark they are read through. A home `at` does not name is read
    /// from its start. Expired, with why, where a home was loaded from a checkpoint since the
    /// position, which then names no change before it, or was reset behind the position.
    pub fn changed_since(&self, kinds: &[KindCode], at: &BTreeMap<String, u64>) -> Result<Since, String> {
        let mut changed = Vec::new();
        for home in self.partitions.keys() {
            changed.extend(self.changed_at(kinds, home, at.get(home).copied().unwrap_or(0))?);
        }
        Ok(Since { changed, through: self.watermarks() })
    }

    /// The resources of `kinds` homed at `home` written since its position `since`, as
    /// [`ViewRead::changed_since`] reads each home.
    pub fn changed_at(&self, kinds: &[KindCode], home: &str, since: u64) -> Result<Vec<Identity>, String> {
        let Some(partition) = self.partition(home) else { return Ok(Vec::new()) };
        if since > partition.watermark {
            return Err(format!("{home}'s views were reset behind position {since}"));
        }
        if since < partition.loaded_at {
            return Err(format!("{home}'s views were loaded from a checkpoint at {} since position {since}", partition.loaded_at));
        }
        let mut changed = Vec::new();
        for kind in kinds {
            let written = partition.changes.get(kind).into_iter().flat_map(|changes| changes.range(since + 1..));
            changed.extend(written.map(|(_, name)| Identity { kind: *kind, name: name.clone(), home: home.to_owned() }));
        }
        Ok(changed)
    }

    /// Resource `name` of kind `K` homed at `home`; refused while it is unreadable.
    pub fn get<K: Kind + Send + Sync + 'static>(&self, name: &str, home: &str) -> Result<Option<Arc<K>>, StoreError> {
        Ok(self.found(name, home)?.map(|found| found.value))
    }

    /// Resource `name` of kind `K` homed at `home`, with its version and when it was created;
    /// refused while it is unreadable.
    pub fn found<K: Kind + Send + Sync + 'static>(&self, name: &str, home: &str) -> Result<Option<Found<K>>, StoreError> {
        let value = match self.partition(home) {
            Some(partition) => partition.held(K::CODE, name)?.and_then(|held| found(partition, name, held)),
            None => None,
        };
        counted::<K>(ReadShape::Keyed, usize::from(value.is_some()));
        Ok(value)
    }

    /// The version of resource `name` of `kind` homed at `home`, unreadable or not.
    pub fn version(&self, kind: KindCode, name: &str, home: &str) -> Option<u64> {
        let partition = self.partition(home)?;
        let unreadable = || partition.unreadable(kind, name).map(|held| held.version);
        partition.readable(kind, name).map(|held| held.version).or_else(unreadable)
    }

    /// Every resource of kind `K` homed at `home`.
    pub fn every<K: Kind + Send + Sync + 'static>(&self, home: &str) -> Selected<Found<K>> {
        self.named_from(home, "", ReadShape::WholeKind)
    }

    /// Every resource of kind `K` homed at `home` whose name begins with `prefix`, in name order.
    pub fn prefixed<K: Kind + Send + Sync + 'static>(&self, prefix: &str, home: &str) -> Selected<Found<K>> {
        self.named_from(home, prefix, ReadShape::Index)
    }

    fn named_from<K: Kind + Send + Sync + 'static>(&self, home: &str, prefix: &str, shape: ReadShape) -> Selected<Found<K>> {
        let mut selected = Selected { found: Vec::new(), unreadable: Vec::new() };
        if let Some(partition) = self.partition(home) {
            let held = partition.kinds.get(&K::CODE).into_iter().flat_map(|names| names.range(prefix.to_owned()..));
            let held = held.take_while(|(name, _)| name.starts_with(prefix));
            selected.found.extend(held.filter_map(|(name, held)| found(partition, name, held)));
            let unreadable = partition.every_unreadable(K::CODE).filter(|held| held.identity.name.starts_with(prefix));
            selected.unreadable.extend(unreadable.cloned());
        }
        counted::<K>(shape, selected.found.len());
        selected
    }

    /// Every resource of kind `K` named `name`, at whichever home holds one.
    pub fn named<K: Kind + Send + Sync + 'static>(&self, name: &str) -> Selected<Found<K>> {
        let partitions = || self.partitions.values();
        let named = Selected {
            found: partitions().filter_map(|partition| found(partition, name, partition.readable(K::CODE, name)?)).collect(),
            unreadable: partitions().filter_map(|partition| partition.unreadable(K::CODE, name).cloned()).collect(),
        };
        counted::<K>(ReadShape::Keyed, named.found.len());
        named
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
        self.query_in(query, self.partitions.values())
    }

    /// [`Self::select`] of the resources homed at `home`.
    pub fn select_at<Q, K: Kind + Send + Sync + 'static>(
        &self,
        query: &IndexQuery<Q>,
        home: &str,
    ) -> Result<Selected<Found<K>>, StoreError> {
        self.query_in(query, self.partitions.get(home))
    }

    /// The names of the resources `query` selects homed at `home`, in its index's order: none is read.
    pub fn names_at<Q>(&self, query: &IndexQuery<Q>, home: &str) -> Result<Vec<&str>, flotilla_schema_sqlite::StoreError> {
        Ok(self.selected(query, self.partitions.get(home))?.into_iter().map(|(row, _)| row.name.as_str()).collect())
    }

    /// The resources of kind `K` `query` selects, at every home, handed to `take` in its index's
    /// order, or from its end when `down`, until `take` answers false: only those handed are read.
    /// Homes interleave as in [`Self::query`]. Refused at one it reaches that is unreadable.
    pub fn walk<Q, K: Kind + Send + Sync + 'static>(
        &self,
        query: &IndexQuery<Q>,
        down: bool,
        take: impl FnMut(Found<K>) -> bool,
    ) -> Result<(), flotilla_schema_sqlite::StoreError> {
        self.walk_in(query, self.partitions.values(), down, take, Err)
    }

    /// [`Self::walk`] past each that is unreadable, for a reader that decides nothing on the ones it
    /// is not handed.
    pub fn walk_readable<Q, K: Kind + Send + Sync + 'static>(
        &self,
        query: &IndexQuery<Q>,
        down: bool,
        take: impl FnMut(Found<K>) -> bool,
    ) -> Result<(), StoreError> {
        self.walk_in(query, self.partitions.values(), down, take, |_| Ok(()))
    }

    /// [`Self::walk`] of the resources homed at `home`.
    pub fn walk_at<Q, K: Kind + Send + Sync + 'static>(
        &self,
        query: &IndexQuery<Q>,
        home: &str,
        down: bool,
        take: impl FnMut(Found<K>) -> bool,
    ) -> Result<(), flotilla_schema_sqlite::StoreError> {
        self.walk_in(query, self.partitions.get(home), down, take, Err)
    }

    fn walk_in<'a, Q, K: Kind + Send + Sync + 'static>(
        &'a self,
        query: &IndexQuery<Q>,
        partitions: impl IntoIterator<Item = &'a Arc<Partition>>,
        down: bool,
        mut take: impl FnMut(Found<K>) -> bool,
        unread: impl Fn(StoreError) -> Result<(), StoreError>,
    ) -> Result<(), flotilla_schema_sqlite::StoreError> {
        let mut rows = self.selected(query, partitions)?;
        if down {
            rows.reverse();
        }
        let mut handed = 0;
        for (row, partition) in rows {
            if let Some(unreadable) = partition.unreadable(query.kind(), &row.name) {
                unread(unreadable.error())?;
            }
            let held = partition.readable(query.kind(), &row.name);
            let Some(found) = held.and_then(|held| found(partition, &row.name, held)) else { continue };
            handed += 1;
            if !take(found) {
                break;
            }
        }
        counted::<K>(ReadShape::Index, handed);
        Ok(())
    }

    fn query_in<'a, Q, K: Kind + Send + Sync + 'static>(
        &'a self,
        query: &IndexQuery<Q>,
        partitions: impl IntoIterator<Item = &'a Arc<Partition>>,
    ) -> Result<Selected<Found<K>>, StoreError> {
        let mut selected = Selected { found: Vec::new(), unreadable: Vec::new() };
        for (row, partition) in self.selected(query, partitions)? {
            match partition.unreadable(query.kind(), &row.name) {
                Some(unreadable) => selected.unreadable.push(Arc::clone(unreadable)),
                None => {
                    selected.found.extend(partition.readable(query.kind(), &row.name).and_then(|held| found(partition, &row.name, held)))
                }
            }
        }
        counted::<K>(ReadShape::Index, selected.found.len());
        Ok(selected)
    }

    /// The index rows `query` selects in `partitions`, in its index's order, each resource once.
    fn selected<'a, Q>(
        &'a self,
        query: &IndexQuery<Q>,
        partitions: impl IntoIterator<Item = &'a Arc<Partition>>,
    ) -> Result<Vec<(&'a IndexRow, &'a Arc<Partition>)>, flotilla_schema_sqlite::StoreError> {
        let kind = query.kind();
        let index = self
            .plans
            .find(kind, query.index())
            .ok_or_else(|| flotilla_schema_sqlite::StoreError::UnknownIndex { kind, index: query.index().to_owned() })?;
        let eq = query.eq().map_err(|error| flotilla_schema_sqlite::StoreError::Stream(error.to_string()))?;
        let mut rows: Vec<(&IndexRow, &Arc<Partition>)> = Vec::new();
        for partition in partitions {
            rows.extend(partition.index_rows(kind, index, eq).map(|row| (row, partition)));
        }
        rows.sort_by(|(left, _), (right, _)| (&left.key, left.arrival).cmp(&(&right.key, right.arrival)));
        let mut seen = std::collections::BTreeSet::new();
        rows.retain(|(row, partition)| seen.insert((partition.home.clone(), row.name.clone())));
        Ok(rows)
    }
}

/// Counts a read of kind `K` for the caller that made it, as a read of the store is counted: the
/// read and the records it returned.
fn counted<K: Kind>(shape: ReadShape, records: usize) {
    flotilla_schema::reads::read(K::KIND, shape);
    flotilla_schema::reads::rows(K::KIND, records);
}

fn found<K: Kind + Send + Sync + 'static>(partition: &Partition, name: &str, held: &Held) -> Option<Found<K>> {
    let value = typed::<K>(held)?;
    Some(Found {
        home: Arc::clone(&partition.home),
        name: name.to_owned(),
        version: held.version,
        value,
        created_at: held.created_at,
        arrival: held.arrival,
    })
}

/// What a home's log has after a position.
pub enum Tail {
    /// The entries after it, in the home's order, each with the change it belongs to: none once it
    /// is at the home's position.
    Entries(Vec<(Event, Option<Arc<ChangeHeader>>)>),
    /// The home's position moved past it with no entries to read: a launch number reserved,
    /// which wrote nothing. The view moves to it.
    Skipped(u64),
    /// The log no longer continues from it: caught up from a snapshot, reset, or expunged past it.
    /// The view starts again from a checkpoint.
    Cut,
}

/// The log, as the materialiser reads it: each home's entries in order, its position, and a
/// checkpoint of its records to start from.
pub trait LogSource: Send + Sync {
    /// The home the log is written at: the one whose writer is in this process.
    fn home(&self) -> &str;
    /// The homes the log holds.
    fn homes(&self) -> Vec<String>;
    /// `home`'s position: its last sequence held.
    /// Fails while the log cannot be trusted: a writer failed partway through a write.
    fn position(&self, home: &str) -> Result<u64, StoreError>;
    /// Up to `limit` of `home`'s entries after `after`.
    fn tail(&self, home: &str, after: u64, limit: u32) -> Result<Tail, StoreError>;
    /// Every record `home` holds now, and the position they are as of.
    fn checkpoint(&self, home: &str) -> Result<(u64, Vec<Snapshot>), StoreError>;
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

    fn position(&self, home: &str) -> Result<u64, StoreError> {
        Ok(self.store.position(home))
    }

    fn tail(&self, home: &str, after: u64, limit: u32) -> Result<Tail, StoreError> {
        let own = home == self.store.home();
        self.with_reader(|read| {
            let last = read.last_sequence(home)?;
            if after > last || after < read.resume_floor(home)? || !flotilla_schema_sqlite::stream::continues(read, home, after, last)? {
                return Ok(Tail::Cut);
            }
            let entries = read.changes_since(home, after, limit)?;
            let changes: BTreeMap<u64, Arc<ChangeHeader>> =
                read.changes_of(&entries)?.into_iter().map(|change| (change.seq, Arc::new(change))).collect();
            Ok(match entries.is_empty() {
                false => Tail::Entries(
                    entries
                        .into_iter()
                        .map(|entry| {
                            let change = changes.get(&entry.change).cloned();
                            (entry, change)
                        })
                        .collect(),
                ),
                true if after == last => Tail::Entries(Vec::new()),
                // This home's own sequence moves without entries only for an empty change; another
                // home's moves so only by a snapshot, which wrote what it holds.
                true if own => Tail::Skipped(last),
                true => Tail::Cut,
            })
        })
    }

    fn checkpoint(&self, home: &str) -> Result<(u64, Vec<Snapshot>), StoreError> {
        self.with_reader(|read| {
            let position = read.last_sequence(home)?;
            let mut snapshots = Vec::new();
            for kind in &self.kinds {
                let mut after = None;
                loop {
                    let ids = read.identity_page(home, *kind, after, PAGE)?;
                    let Some(last) = ids.last().copied() else { break };
                    for id in ids {
                        snapshots.extend(read.load_snapshot(id)?);
                    }
                    after = Some(last);
                }
            }
            Ok((position, snapshots))
        })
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

/// What a record keeps as entries move it, readable or not.
struct Prior {
    created_at: CreatedAt,
    cause: Option<Arc<ChangeHeader>>,
    arrival: u64,
    /// Marked unread: its home wrote a part this build does not declare.
    unread: bool,
}

struct Inner {
    source: Arc<dyn LogSource>,
    kinds: Arc<KindRegistry>,
    lowering: Lowering,
    plans: Arc<Plans>,
    /// Each home's strings: a record's text is its home's, shared by every record holding it.
    interners: Mutex<BTreeMap<String, flotilla_schema::Interner>>,
    /// The next resource's arrival.
    arrivals: std::sync::atomic::AtomicU64,
    partitions: RwLock<BTreeMap<String, Arc<Partition>>>,
    /// Why each unreadable record held does not read, as last logged: each is logged once.
    logged: Mutex<BTreeMap<Identity, flotilla_schema::DecodeError>>,
    /// Where the materialiser runs: its blocking threads.
    runtime: tokio::runtime::Handle,
    moved: Mutex<Moved>,
    /// Held while a partition is loaded or brought up to its log.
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
    /// Views of every home `source` holds, each loaded from its checkpoint, kept current by a
    /// materialiser on the runtime's blocking threads from now on. Blocking: it reads every home's records.
    pub fn open(source: Arc<dyn LogSource>, kinds: KindRegistry) -> Result<Self, StoreError> {
        let lowering = Lowering::new(&kinds);
        let plans = Arc::new(Plans::of(&kinds));
        let inner = Arc::new(Inner {
            source,
            lowering,
            plans,
            kinds: Arc::new(kinds),
            interners: Mutex::default(),
            arrivals: Default::default(),
            partitions: RwLock::default(),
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
                    inner.runtime.spawn_blocking(move || views.upgrade().inspect(Inner::follow));
                }
            })
        };
        inner.source.on_commit(Arc::downgrade(&listener));
        *inner._listener.lock().unwrap_or_else(PoisonError::into_inner) = Some(listener);
        for home in inner.source.homes() {
            let partition = inner.interned(&home, || inner.load(&home))?;
            inner.publish(partition, &ViewWake::default());
        }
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

    /// `home`'s partition as it is now; none for a home the views hold nothing of.
    pub fn partition(&self, home: &str) -> Option<Arc<Partition>> {
        self.inner.partitions.read().unwrap_or_else(PoisonError::into_inner).get(home).cloned()
    }

    /// The kinds the views hold.
    pub fn kinds(&self) -> &KindRegistry {
        &self.inner.kinds
    }

    /// The name of the registered kind `code`.
    pub fn kind_name(&self, code: KindCode) -> Option<&str> {
        self.inner.kinds.get(code).map(|set| set.kind.as_str())
    }

    /// Every partition, read as of one moment, the local home's brought up to its log first: its
    /// writer is in this process, so a reader here sees every write made here before it, as the
    /// one who wrote it expects. Another home's partition is as replication left it; a reader that
    /// must see one of its writes asks [`Views::at_least`].
    pub fn read(&self) -> Result<ViewRead, StoreError> {
        self.bring_up(self.inner.source.home())?;
        let partitions = self.inner.partitions.read().unwrap_or_else(PoisonError::into_inner).clone();
        Ok(ViewRead { partitions, plans: Arc::clone(&self.inner.plans), kinds: Arc::clone(&self.inner.kinds) })
    }

    /// Every home's partition as it is now.
    pub fn partitions(&self) -> Vec<Arc<Partition>> {
        self.inner.partitions.read().unwrap_or_else(PoisonError::into_inner).values().cloned().collect()
    }

    /// How far each home's log is ahead of its view: its position less the view's watermark. A
    /// log that cannot be trusted is left out.
    pub fn behind(&self) -> BTreeMap<String, u64> {
        self.partitions()
            .into_iter()
            .filter_map(|partition| {
                let behind = self.inner.source.position(partition.home()).ok()?.saturating_sub(partition.watermark());
                Some((partition.home().to_owned(), behind))
            })
            .collect()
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

    /// Brings `home`'s partition up to its log on the caller's thread, when it is behind: what
    /// replication does once it has applied a round of `home`'s entries, so a reader after the
    /// round reads them. Blocking.
    pub fn bring_up(&self, home: &str) -> Result<(), StoreError> {
        let position = self.inner.source.position(home)?;
        if self.partition(home).is_some_and(|partition| partition.watermark() >= position) {
            return Ok(());
        }
        self.inner.interned(home, || self.inner.catch_up(home))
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

    /// Resolves once the views hold every write the log holds now, at every home whose position
    /// reads.
    pub async fn caught_up(&self) {
        let source = &self.inner.source;
        let now: Tokens = source
            .homes()
            .into_iter()
            .filter_map(|home| Some(flotilla_schema::Token { position: source.position(&home).ok()?, home }))
            .collect();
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
            if tokens.reached(|home| self.partition(home).map_or(0, |partition| partition.watermark())) {
                // A partition found placed may be one a publish has not yet told its subscribers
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
            if let Err(error) = self.pass() {
                tracing::warn!(%error, "the views could not read the log; retrying at the next commit");
                self.moved.lock().unwrap_or_else(PoisonError::into_inner).following = false;
                return;
            }
        }
    }

    /// Brings every home that moved since the last pass up to its log.
    fn pass(self: &Arc<Self>) -> Result<(), StoreError> {
        let homes: Vec<String> = {
            let mut moved = self.moved.lock().unwrap_or_else(PoisonError::into_inner);
            match std::mem::take(&mut moved.rescan) {
                // A home's state moved without entries, or a home is newly held: every home looks.
                true => self.source.homes(),
                false => moved.homes.keys().cloned().collect(),
            }
        };
        let mut failed = None;
        for home in homes {
            if let Err(error) = self.interned(&home, || self.catch_up(&home)) {
                failed = Some(error);
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// `work`, decoding with `home`'s interner, which is swept after it.
    fn interned<T>(&self, home: &str, work: impl FnOnce() -> T) -> T {
        // One at a time, the materialiser or a reader: each publishes from the partition it read,
        // with the home's one interner.
        let _applying = self.applying.lock().unwrap_or_else(PoisonError::into_inner);
        let mut interner = self.interners.lock().unwrap_or_else(PoisonError::into_inner).remove(home).unwrap_or_default();
        let done = flotilla_schema::text::interning(&mut interner, work);
        interner.sweep();
        self.interners.lock().unwrap_or_else(PoisonError::into_inner).insert(home.to_owned(), interner);
        done
    }

    /// Brings `home`'s partition up to its log's position, the materialiser or a reader, and tells
    /// the lag observer how long the commits it published waited: from the first commit to `home`
    /// not yet read to this catch-up's end. Each commit after the read starts is left to the next.
    fn catch_up(&self, home: &str) -> Result<(), StoreError> {
        let since = self.moved.lock().unwrap_or_else(PoisonError::into_inner).homes.remove(home);
        match self.read_log(home) {
            Ok(()) => {
                let observer = self.lag.lock().unwrap_or_else(PoisonError::into_inner).clone();
                if let (Some(observer), Some(since)) = (observer, since) {
                    observer(home, since.elapsed());
                }
                Ok(())
            }
            Err(error) => {
                // Put back, so the next commit reads it again.
                self.moved
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .homes
                    .entry(home.to_owned())
                    .or_insert_with(|| since.unwrap_or_else(Instant::now));
                Err(error)
            }
        }
    }

    /// Brings `home`'s partition up to its log's position, page by page, each page published as
    /// it is read.
    fn read_log(&self, home: &str) -> Result<(), StoreError> {
        let held = self.partitions.read().unwrap_or_else(PoisonError::into_inner).get(home).cloned();
        // Whether the partition is a checkpoint just loaded: it holds the home's whole state at its
        // position, so a log that does not continue from there has nothing newer to read.
        let (mut partition, mut loaded) = match held {
            Some(partition) => (Partition::clone(&partition), false),
            None => {
                let loaded = self.load(home)?;
                self.publish(loaded.clone(), &ViewWake { rescanned: [home.to_owned()].into(), ..ViewWake::default() });
                (loaded, true)
            }
        };
        loop {
            match self.source.tail(home, partition.watermark, PAGE)? {
                Tail::Entries(entries) if entries.is_empty() => return Ok(()),
                Tail::Entries(entries) => {
                    let mut wake = ViewWake::default();
                    for (entry, change) in &entries {
                        self.apply(&mut partition, entry, change.as_ref())?;
                        let identity = flotilla_schema::Identity { kind: entry.kind, name: entry.name.clone(), home: home.to_owned() };
                        wake.changed.insert(identity, entry.home_seq);
                    }
                    self.publish(partition.clone(), &wake);
                    loaded = false;
                }
                Tail::Skipped(to) => {
                    partition.watermark = to;
                    self.publish(partition.clone(), &ViewWake::default());
                    loaded = false;
                }
                // A home whose records were forgotten keeps no log to continue from.
                Tail::Cut if loaded => return Ok(()),
                Tail::Cut => {
                    partition = self.load(home)?;
                    self.publish(partition.clone(), &ViewWake { rescanned: [home.to_owned()].into(), ..ViewWake::default() });
                    loaded = true;
                }
            }
        }
    }

    /// `home`'s partition from its checkpoint.
    fn load(&self, home: &str) -> Result<Partition, StoreError> {
        let (position, snapshots) = self.source.checkpoint(home)?;
        let mut partition = Partition::empty(home);
        for snapshot in snapshots {
            let identity = Identity { kind: snapshot.kind, name: snapshot.name, home: home.to_owned() };
            let held = Prior {
                created_at: snapshot.created_at.unwrap_or(CreatedAt(0)),
                cause: snapshot.cause.map(Arc::new),
                arrival: self.arrivals.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                unread: snapshot.unread,
            };
            self.settle(&mut partition, identity, snapshot.version, snapshot.rows, held);
        }
        partition.watermark = position;
        partition.loaded_at = position;
        Ok(partition)
    }

    /// Places `rows`, resource `identity` at `version`, in `partition`: decoded, or as they are
    /// where this build cannot decode them.
    fn settle(&self, partition: &mut Partition, identity: Identity, version: u64, rows: Rows, prior: Prior) {
        let Some(typed) = self.kinds.typed(identity.kind) else { return };
        let Prior { created_at, cause, arrival, unread } = prior;
        let keys = self.plans.keys(identity.kind, &rows);
        match (typed.decode)(rows.clone(), &identity.name, version) {
            Ok(value) => {
                self.logged.lock().unwrap_or_else(PoisonError::into_inner).remove(&identity);
                let held = Held { version, value, created_at, cause, arrival, keys };
                match unread {
                    true => partition.place_unread(identity.kind, identity.name, held),
                    false => partition.place(identity.kind, identity.name, held),
                }
            }
            Err(reason) => {
                let Some(set) = self.kinds.get(identity.kind) else { return };
                let (kind, texts, sets) = (set.kind.clone(), texts(set, &rows, &reason), sets(set, &rows));
                let held = Unreadable { identity, kind, version, created_at, cause, reason, texts, sets, rows, arrival, keys, unread };
                self.log_once(&held);
                partition.place_unreadable(Arc::new(held));
            }
        }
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

    /// Moves `partition` by `entry`, the next of its home's log, written by `change`.
    fn apply(&self, partition: &mut Partition, entry: &Event, change: Option<&Arc<ChangeHeader>>) -> Result<(), StoreError> {
        partition.watermark = partition.watermark.max(entry.home_seq);
        let Some(typed) = self.kinds.typed(entry.kind) else { return Ok(()) };
        let before: Option<(Rows, Prior)> = match (partition.unreadable(entry.kind, &entry.name), partition.moved(entry.kind, &entry.name))
        {
            (Some(held), _) => {
                let (created_at, cause) = (held.created_at, held.cause.clone());
                Some((held.rows.clone(), Prior { created_at, cause, arrival: held.arrival, unread: held.unread }))
            }
            (None, Some((held, unread))) => {
                let rows = (typed.encode)(held.value.as_ref() as &(dyn Any + Send + Sync)).map_err(encode_error)?;
                Some((rows, Prior { created_at: held.created_at, cause: held.cause.clone(), arrival: held.arrival, unread }))
            }
            (None, None) => None,
        };
        let (before, prior) = before.unzip();
        match self.lowering.apply(before, entry)? {
            Some(Lowered { rows, unread }) => {
                let created = matches!(entry.cause, flotilla_schema::Cause::Create);
                let arrival = match &prior {
                    Some(prior) if !created => prior.arrival,
                    _ => self.arrivals.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                };
                let created_at = match (&prior, created) {
                    (Some(prior), false) => prior.created_at,
                    _ => entry.effect.created.or_else(|| change.map(|change| CreatedAt::from(change.at))).unwrap_or(CreatedAt(0)),
                };
                // A mark stays until the record is deleted: the part it named is still held.
                let unread = unread || prior.as_ref().is_some_and(|prior| prior.unread);
                let cause = change.cloned().or_else(|| prior.and_then(|prior| prior.cause));
                self.settle(partition, entry.identity(), entry.home_seq, rows, Prior { created_at, cause, arrival, unread });
            }
            None if matches!(entry.cause, flotilla_schema::Cause::Expunge) => {
                partition.unplace(entry.kind, &entry.name);
                partition.forget_gone(entry.kind, &entry.name);
            }
            None => partition.delete(entry.kind, &entry.name, entry.home_seq),
        }
        Ok(())
    }

    /// Publishes `partition` and announces what moved it: each subscriber `wake` concerns is
    /// counted, then the readers waiting at_least are woken, then the subscribers. A reader that
    /// waited for a write reads a count that holds it.
    ///
    /// The partition is placed and its subscribers counted under the subscribers' lock, as one
    /// step to [`Counted::current`], which passes through that lock before it reads a count: a
    /// reader that finds this partition placed, and so does not bring it up itself, never reads a
    /// count from before it (#4825).
    fn publish(&self, partition: Partition, wake: &ViewWake) {
        let mut told = Vec::new();
        {
            let mut subscribers = self.subscribers.lock().unwrap_or_else(PoisonError::into_inner);
            self.partitions.write().unwrap_or_else(PoisonError::into_inner).insert(partition.home.to_string(), Arc::new(partition));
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

fn encode_error(error: flotilla_schema::EncodeError) -> StoreError {
    StoreError::Stream(format!("a view could not lay out a record: {error}"))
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
