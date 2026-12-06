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

use flotilla_schema::{reads::carry, AnyValue, Condition, Event, IndexQuery, Kind, KindCode, KindRegistry, Rows, TableSet, Tokens, Value};
use flotilla_schema_sqlite::{
    stream::{CommitListener, Committed, Service},
    Lowering, Snapshot, StoreError,
};
use tokio::sync::Notify;

/// Entries read per page.
const PAGE: u32 = 256;

/// One resource as a view holds it: its value, a kind's stored type, at its version.
#[derive(Clone)]
pub struct Held {
    pub version: u64,
    pub value: AnyValue,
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
}

impl Partition {
    fn empty(home: &str) -> Self {
        Self { home: Arc::from(home), watermark: 0, kinds: imbl::OrdMap::new(), indexes: imbl::OrdMap::new() }
    }

    pub fn home(&self) -> &str {
        &self.home
    }

    /// The position of its home's log it holds.
    pub fn watermark(&self) -> u64 {
        self.watermark
    }

    /// Resource `name` of kind `kind`, as held.
    pub fn held(&self, kind: KindCode, name: &str) -> Option<&Held> {
        self.kinds.get(&kind)?.get(name)
    }

    /// Resource `name` of kind `K`.
    pub fn get<K: Kind + Send + Sync + 'static>(&self, name: &str) -> Option<Arc<K>> {
        typed(self.held(K::CODE, name)?)
    }

    /// Every resource of kind `K`, by name.
    pub fn every<K: Kind + Send + Sync + 'static>(&self) -> impl Iterator<Item = (&str, Arc<K>)> + '_ {
        self.kinds.get(&K::CODE).into_iter().flatten().filter_map(|(name, held)| Some((name.as_str(), typed::<K>(held)?)))
    }
}

fn typed<K: Kind + Send + Sync + 'static>(held: &Held) -> Option<Arc<K>> {
    Arc::clone(&held.value).downcast::<K>().ok()
}

impl Partition {
    /// Places `held` as resource `name` of `kind`, replacing what was held, its index rows with it.
    fn place(&mut self, kind: KindCode, name: String, held: Held) {
        self.remove(kind, &name);
        let rows = self.indexes.entry(kind).or_default();
        for (index, key) in held.keys.iter() {
            rows.insert(IndexRow { index: *index, key: key.clone(), arrival: held.arrival, name: name.clone() });
        }
        self.kinds.entry(kind).or_default().insert(name, held);
    }

    /// Removes resource `name` of `kind` and its index rows; what it held.
    fn remove(&mut self, kind: KindCode, name: &str) -> Option<Held> {
        let held = self.kinds.get_mut(&kind)?.remove(name)?;
        if let Some(rows) = self.indexes.get_mut(&kind) {
            for (index, key) in held.keys.iter() {
                rows.remove(&IndexRow { index: *index, key: key.clone(), arrival: held.arrival, name: name.to_owned() });
            }
        }
        Some(held)
    }

    /// The rows of declared index `index` of `kind` whose key starts with `eq`, in key order.
    fn index_rows<'a>(&'a self, kind: KindCode, index: usize, eq: &'a [Value]) -> impl Iterator<Item = &'a IndexRow> + 'a {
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

/// One resource a read found: where it is homed, its name and version, and its value.
pub struct Found<K> {
    pub home: Arc<str>,
    pub name: String,
    pub version: u64,
    pub value: Arc<K>,
}

/// Every partition as it was when the read was taken: what one read reads, all of it as of one
/// moment, whatever the views do meanwhile.
pub struct ViewRead {
    partitions: BTreeMap<String, Arc<Partition>>,
    plans: Arc<Plans>,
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

    /// Resource `name` of kind `K` homed at `home`.
    pub fn get<K: Kind + Send + Sync + 'static>(&self, name: &str, home: &str) -> Option<Arc<K>> {
        self.partition(home)?.get::<K>(name)
    }

    /// The version of resource `name` of `kind` homed at `home`.
    pub fn version(&self, kind: KindCode, name: &str, home: &str) -> Option<u64> {
        Some(self.partition(home)?.held(kind, name)?.version)
    }

    /// Every resource of kind `K` homed at `home`.
    pub fn every<K: Kind + Send + Sync + 'static>(&self, home: &str) -> Vec<Found<K>> {
        let Some(partition) = self.partitions.get(home) else { return Vec::new() };
        let held = partition.kinds.get(&K::CODE).into_iter().flatten();
        held.filter_map(|(name, held)| found(partition, name, held)).collect()
    }

    /// Every resource of kind `K` named `name`, at whichever home holds one.
    pub fn named<K: Kind + Send + Sync + 'static>(&self, name: &str) -> Vec<Found<K>> {
        self.partitions.values().filter_map(|partition| found(partition, name, partition.held(K::CODE, name)?)).collect()
    }

    /// The resources of kind `K` `query` selects, at every home, in its index's order.
    pub fn query<Q, K: Kind + Send + Sync + 'static>(
        &self,
        query: &IndexQuery<Q>,
    ) -> Result<Vec<Found<K>>, flotilla_schema_sqlite::StoreError> {
        self.query_in(query, self.partitions.values())
    }

    /// The resources of kind `K` `query` selects homed at `home`, in its index's order.
    pub fn query_at<Q, K: Kind + Send + Sync + 'static>(
        &self,
        query: &IndexQuery<Q>,
        home: &str,
    ) -> Result<Vec<Found<K>>, flotilla_schema_sqlite::StoreError> {
        self.query_in(query, self.partitions.get(home))
    }

    fn query_in<'a, Q, K: Kind + Send + Sync + 'static>(
        &'a self,
        query: &IndexQuery<Q>,
        partitions: impl IntoIterator<Item = &'a Arc<Partition>>,
    ) -> Result<Vec<Found<K>>, flotilla_schema_sqlite::StoreError> {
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
        Ok(rows
            .into_iter()
            .filter(|(row, partition)| seen.insert((partition.home.clone(), row.name.clone())))
            .filter_map(|(row, partition)| found(partition, &row.name, partition.held(kind, &row.name)?))
            .collect())
    }
}

fn found<K: Kind + Send + Sync + 'static>(partition: &Partition, name: &str, held: &Held) -> Option<Found<K>> {
    Some(Found { home: Arc::clone(&partition.home), name: name.to_owned(), version: held.version, value: typed::<K>(held)? })
}

/// What a home's log has after a position.
pub enum Tail {
    /// The entries after it, in the home's order: none once it is at the home's position.
    Entries(Vec<Event>),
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
    /// The homes the log holds.
    fn homes(&self) -> Vec<String>;
    /// `home`'s position: its last sequence held.
    fn position(&self, home: &str) -> u64;
    /// Up to `limit` of `home`'s entries after `after`.
    fn tail(&self, home: &str, after: u64, limit: u32) -> Result<Tail, StoreError>;
    /// Every record `home` holds now, and the position they are as of.
    fn checkpoint(&self, home: &str) -> Result<(u64, Vec<Snapshot>), StoreError>;
    /// Calls `listener` after each commit to the log, while the caller keeps it alive.
    fn on_commit(&self, listener: Weak<CommitListener>);
}

/// [`LogSource`] over the decided store's log, read on its read connections.
pub struct StoreLogSource {
    service: Arc<Service>,
    kinds: Vec<KindCode>,
}

impl StoreLogSource {
    pub fn new(service: Arc<Service>, kinds: &KindRegistry) -> Self {
        Self { service, kinds: kinds.iter().map(|set| set.code).collect() }
    }
}

impl LogSource for StoreLogSource {
    fn homes(&self) -> Vec<String> {
        self.service.homes()
    }

    fn position(&self, home: &str) -> u64 {
        self.service.position(home)
    }

    fn tail(&self, home: &str, after: u64, limit: u32) -> Result<Tail, StoreError> {
        let own = home == self.service.home();
        self.service.with_reader(|store| {
            let mut read = store.read()?;
            let last = read.last_sequence(home)?;
            if after > last || after < read.resume_floor(home)? || !flotilla_schema_sqlite::stream::continues(&mut read, home, after, last)?
            {
                return Ok(Tail::Cut);
            }
            let entries = read.changes_since(home, after, limit)?;
            Ok(match entries.is_empty() {
                false => Tail::Entries(entries),
                true if after == last => Tail::Entries(Vec::new()),
                // This home's own sequence moves without entries only for an empty change; another
                // home's moves so only by a snapshot, which wrote what it holds.
                true if own => Tail::Skipped(last),
                true => Tail::Cut,
            })
        })
    }

    fn checkpoint(&self, home: &str) -> Result<(u64, Vec<Snapshot>), StoreError> {
        self.service.with_reader(|store| {
            let mut read = store.read()?;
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
        self.service.on_commit(listener)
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
}

struct Inner {
    source: Arc<dyn LogSource>,
    kinds: KindRegistry,
    lowering: Lowering,
    plans: Arc<Plans>,
    /// The next resource's arrival.
    arrivals: std::sync::atomic::AtomicU64,
    partitions: RwLock<BTreeMap<String, Arc<Partition>>>,
    /// Wakes the materialiser.
    wake: Arc<Notify>,
    moved: Mutex<Moved>,
    /// Woken as any partition moves, for a reader waiting [`Views::at_least`].
    reached: Notify,
    subscribers: Mutex<Vec<Weak<Subscribed>>>,
    lag: Mutex<Option<Arc<LagObserver>>>,
    _listener: Mutex<Option<Arc<CommitListener>>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // The materialiser holds the views weakly: woken, it finds them gone and ends.
        self.wake.notify_one();
    }
}

/// The views over a [`LogSource`]: cloned freely, every clone the same.
#[derive(Clone)]
pub struct Views {
    inner: Arc<Inner>,
}

impl Views {
    /// Views of every home `source` holds, each loaded from its checkpoint, kept current by a
    /// materialiser on the runtime from now on. Blocking: it reads every home's records.
    pub fn open(source: Arc<dyn LogSource>, kinds: KindRegistry) -> Result<Self, StoreError> {
        let lowering = Lowering::new(&kinds);
        let plans = Arc::new(Plans::of(&kinds));
        let inner = Arc::new(Inner {
            source,
            kinds,
            lowering,
            plans,
            arrivals: Default::default(),
            partitions: RwLock::default(),
            wake: Arc::new(Notify::new()),
            moved: Mutex::default(),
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
                {
                    let mut moved = inner.moved.lock().unwrap_or_else(PoisonError::into_inner);
                    let now = Instant::now();
                    for home in committed.homes {
                        moved.homes.entry(home.clone()).or_insert(now);
                    }
                    moved.rescan |= committed.rescan;
                }
                inner.wake.notify_one();
            })
        };
        inner.source.on_commit(Arc::downgrade(&listener));
        *inner._listener.lock().unwrap_or_else(PoisonError::into_inner) = Some(listener);
        for home in inner.source.homes() {
            let partition = inner.load(&home)?;
            inner.publish(partition);
        }
        tokio::spawn(follow(Arc::downgrade(&inner), Arc::clone(&inner.wake)));
        Ok(Self { inner })
    }

    /// The views of `service`'s log: the one its holders share, opened here when none is held.
    /// Blocking when it opens them: it reads every home's records.
    pub fn of(service: &Arc<Service>) -> Result<Self, StoreError> {
        if let Some(inner) = service.attached().and_then(|held| held.downcast::<Inner>().ok()) {
            return Ok(Self { inner });
        }
        let kinds = service.with_reader(|store| Ok(store.kinds().clone()))?;
        let opened = Self::open(Arc::new(StoreLogSource::new(Arc::clone(service), &kinds)), kinds)?;
        let attached = service.attach(Arc::clone(&opened.inner) as Arc<dyn Any + Send + Sync>);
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

    /// Every partition as it is now, read as of one moment.
    pub fn read(&self) -> ViewRead {
        let partitions = self.inner.partitions.read().unwrap_or_else(PoisonError::into_inner).clone();
        ViewRead { partitions, plans: Arc::clone(&self.inner.plans) }
    }

    /// Every home's partition as it is now.
    pub fn partitions(&self) -> Vec<Arc<Partition>> {
        self.inner.partitions.read().unwrap_or_else(PoisonError::into_inner).values().cloned().collect()
    }

    /// How far each home's log is ahead of its view: its position less the view's watermark.
    pub fn behind(&self) -> BTreeMap<String, u64> {
        self.partitions()
            .into_iter()
            .map(|partition| {
                let behind = self.inner.source.position(partition.home()).saturating_sub(partition.watermark());
                (partition.home().to_owned(), behind)
            })
            .collect()
    }

    /// Wakes for each batch the views take that writes one of `kinds`, carrying what it wrote:
    /// woken, the subscriber reads the views holding it.
    pub fn subscribe(&self, kinds: impl IntoIterator<Item = KindCode>) -> Subscription {
        let subscribed = Arc::new(Subscribed { kinds: kinds.into_iter().collect(), wake: Mutex::default(), notify: Notify::new() });
        self.inner.subscribers.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::downgrade(&subscribed));
        Subscription { views: self.clone(), subscribed, passed: Tokens::new() }
    }

    /// Resolves once the views hold every write `tokens` name: each home's watermark has reached
    /// the position asked for. Woken as the views move, never on a timer.
    pub async fn at_least(&self, tokens: &Tokens) {
        loop {
            let moved = self.inner.reached.notified();
            tokio::pin!(moved);
            moved.as_mut().enable();
            if tokens.reached(|home| self.partition(home).map_or(0, |partition| partition.watermark())) {
                return;
            }
            moved.await;
        }
    }
}

/// The materialiser: woken by each commit, it brings every home that moved up to its log.
async fn follow(inner: Weak<Inner>, wake: Arc<Notify>) {
    loop {
        wake.notified().await;
        let Some(views) = inner.upgrade() else { return };
        let passed = tokio::task::spawn_blocking(carry(move || views.pass())).await;
        match passed {
            Ok(Ok(())) => {}
            // Tried again at the next commit.
            Ok(Err(error)) => tracing::warn!(%error, "the views could not read the log; retrying at the next commit"),
            Err(error) => tracing::warn!(%error, "the views' pass did not finish"),
        }
    }
}

impl Inner {
    /// Brings every home that moved since the last pass up to its log.
    fn pass(self: &Arc<Self>) -> Result<(), StoreError> {
        let moved = std::mem::take(&mut *self.moved.lock().unwrap_or_else(PoisonError::into_inner));
        let homes: BTreeMap<String, Option<Instant>> = match moved.rescan {
            // A home's state moved without entries, or a home is newly held: every home looks.
            true => self.source.homes().into_iter().map(|home| (home.clone(), moved.homes.get(&home).copied())).collect(),
            false => moved.homes.into_iter().map(|(home, since)| (home, Some(since))).collect(),
        };
        let mut failed = None;
        for (home, since) in homes {
            match self.catch_up(&home) {
                Ok(()) => {
                    let observer = self.lag.lock().unwrap_or_else(PoisonError::into_inner).clone();
                    if let (Some(observer), Some(since)) = (observer, since) {
                        observer(&home, since.elapsed());
                    }
                }
                Err(error) => {
                    // Put back, so the next commit reads it again.
                    let mut moved = self.moved.lock().unwrap_or_else(PoisonError::into_inner);
                    moved.homes.entry(home).or_insert_with(|| since.unwrap_or_else(Instant::now));
                    failed = Some(error);
                }
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// Brings `home`'s partition up to its log's position, page by page, each page published as
    /// it is read.
    fn catch_up(&self, home: &str) -> Result<(), StoreError> {
        let held = self.partitions.read().unwrap_or_else(PoisonError::into_inner).get(home).cloned();
        let mut partition = match held {
            Some(partition) => Partition::clone(&partition),
            None => {
                let loaded = self.load(home)?;
                self.publish(loaded.clone());
                self.tell(&ViewWake { rescanned: [home.to_owned()].into(), ..ViewWake::default() });
                loaded
            }
        };
        loop {
            match self.source.tail(home, partition.watermark, PAGE)? {
                Tail::Entries(entries) if entries.is_empty() => return Ok(()),
                Tail::Entries(entries) => {
                    let mut wake = ViewWake::default();
                    for entry in &entries {
                        self.apply(&mut partition, entry)?;
                        let identity = flotilla_schema::Identity { kind: entry.kind, name: entry.name.clone(), home: home.to_owned() };
                        wake.changed.insert(identity, entry.home_seq);
                    }
                    self.publish(partition.clone());
                    self.tell(&wake);
                }
                Tail::Skipped(to) => {
                    partition.watermark = to;
                    self.publish(partition.clone());
                }
                Tail::Cut => {
                    partition = self.load(home)?;
                    self.publish(partition.clone());
                    self.tell(&ViewWake { rescanned: [home.to_owned()].into(), ..ViewWake::default() });
                }
            }
        }
    }

    /// `home`'s partition from its checkpoint.
    fn load(&self, home: &str) -> Result<Partition, StoreError> {
        let (position, snapshots) = self.source.checkpoint(home)?;
        let mut partition = Partition::empty(home);
        for snapshot in snapshots {
            let Some(typed) = self.kinds.typed(snapshot.kind) else { continue };
            let keys = self.plans.keys(snapshot.kind, &snapshot.rows);
            let value = (typed.decode)(snapshot.rows, &snapshot.name, snapshot.version).map_err(decode_error)?;
            let arrival = self.arrivals.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            partition.place(snapshot.kind, snapshot.name, Held { version: snapshot.version, value, arrival, keys });
        }
        partition.watermark = position;
        Ok(partition)
    }

    /// Moves `partition` by `entry`, the next of its home's log.
    fn apply(&self, partition: &mut Partition, entry: &Event) -> Result<(), StoreError> {
        partition.watermark = partition.watermark.max(entry.home_seq);
        let Some(typed) = self.kinds.typed(entry.kind) else { return Ok(()) };
        let held = partition.held(entry.kind, &entry.name).cloned();
        let before: Option<Rows> = match &held {
            Some(held) => Some((typed.encode)(held.value.as_ref() as &(dyn Any + Send + Sync)).map_err(encode_error)?),
            None => None,
        };
        match self.lowering.apply(before, entry)? {
            Some(rows) => {
                let keys = self.plans.keys(entry.kind, &rows);
                let value = (typed.decode)(rows, &entry.name, entry.home_seq).map_err(decode_error)?;
                let arrival = held.map_or_else(|| self.arrivals.fetch_add(1, std::sync::atomic::Ordering::Relaxed), |held| held.arrival);
                partition.place(entry.kind, entry.name.clone(), Held { version: entry.home_seq, value, arrival, keys });
            }
            None => {
                partition.remove(entry.kind, &entry.name);
            }
        }
        Ok(())
    }

    /// Wakes each subscriber `wake` concerns with its part of it.
    fn tell(&self, wake: &ViewWake) {
        let mut subscribers = self.subscribers.lock().unwrap_or_else(PoisonError::into_inner);
        subscribers.retain(|subscriber| match subscriber.upgrade() {
            Some(subscriber) => {
                subscriber.tell(wake);
                true
            }
            None => false,
        });
    }

    fn publish(&self, partition: Partition) {
        self.partitions.write().unwrap_or_else(PoisonError::into_inner).insert(partition.home.to_string(), Arc::new(partition));
        self.reached.notify_waiters();
    }
}

fn decode_error(error: flotilla_schema::DecodeError) -> StoreError {
    StoreError::Stream(format!("a view could not decode a record: {error}"))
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
    wake: Mutex<ViewWake>,
    notify: Notify,
}

impl Subscribed {
    fn tell(&self, wake: &ViewWake) {
        let changed = wake.changed.iter().filter(|(identity, _)| self.kinds.contains(&identity.kind));
        let mine = ViewWake {
            changed: changed.map(|(identity, position)| (identity.clone(), *position)).collect(),
            rescanned: wake.rescanned.clone(),
        };
        if mine.is_empty() {
            return;
        }
        self.wake.lock().unwrap_or_else(PoisonError::into_inner).merge(mine);
        self.notify.notify_one();
    }
}

/// A subscriber's wakes: see [`Views::subscribe`].
pub struct Subscription {
    views: Views,
    subscribed: Arc<Subscribed>,
    passed: Tokens,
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

    /// Puts back a wake taken by a pass that failed, so the next pass takes it again.
    pub fn give_back(&self, wake: ViewWake) {
        self.subscribed.wake.lock().unwrap_or_else(PoisonError::into_inner).merge(wake);
        self.subscribed.notify.notify_one();
    }

    /// Each home's furthest position among the wakes taken.
    pub fn passed(&self) -> &Tokens {
        &self.passed
    }

    /// Notes `tokens` as passed: a wake taken and handed back, then passed after all.
    pub fn pass(&mut self, tokens: Tokens) {
        self.passed.merge(tokens);
    }

    /// Takes what woke it without counting it passed: give it back if the pass that takes it
    /// fails or is dropped, or [`Subscription::pass`] its tokens once it is done.
    pub fn borrow(&self) -> (ViewWake, Returner) {
        let wake = std::mem::take(&mut *self.subscribed.wake.lock().unwrap_or_else(PoisonError::into_inner));
        (wake, Returner(Arc::clone(&self.subscribed)))
    }

    /// The views it subscribes to.
    pub fn views(&self) -> &Views {
        &self.views
    }
}

/// Gives a borrowed wake back to its subscription: see [`Subscription::borrow`].
pub struct Returner(Arc<Subscribed>);

impl Returner {
    pub fn give_back(&self, wake: ViewWake) {
        if wake.is_empty() {
            return;
        }
        self.0.wake.lock().unwrap_or_else(PoisonError::into_inner).merge(wake);
        self.0.notify.notify_one();
    }
}
