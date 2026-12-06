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

use flotilla_schema::{reads::carry, AnyValue, Event, Kind, KindCode, KindRegistry, Rows, Tokens};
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
}

/// One home's records as of its watermark, every kind's in a persistent map: a reader takes the
/// partition whole, cheaply, and the writer's next batch never moves what it holds.
#[derive(Clone)]
pub struct Partition {
    home: Arc<str>,
    watermark: u64,
    kinds: imbl::OrdMap<KindCode, imbl::OrdMap<String, Held>>,
}

impl Partition {
    fn empty(home: &str) -> Self {
        Self { home: Arc::from(home), watermark: 0, kinds: imbl::OrdMap::new() }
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
    partitions: RwLock<BTreeMap<String, Arc<Partition>>>,
    /// Wakes the materialiser.
    wake: Arc<Notify>,
    moved: Mutex<Moved>,
    /// Woken as any partition moves, for a reader waiting [`Views::at_least`].
    reached: Notify,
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
        let inner = Arc::new(Inner {
            source,
            kinds,
            lowering,
            partitions: RwLock::default(),
            wake: Arc::new(Notify::new()),
            moved: Mutex::default(),
            reached: Notify::new(),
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
                    for identity in committed.written.keys() {
                        moved.homes.entry(identity.home.clone()).or_insert(now);
                    }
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

    /// Tells `observer` how long each home's commits took to reach the views.
    pub fn observe_lag(&self, observer: Arc<LagObserver>) {
        *self.inner.lag.lock().unwrap_or_else(PoisonError::into_inner) = Some(observer);
    }

    /// `home`'s partition as it is now; none for a home the views hold nothing of.
    pub fn partition(&self, home: &str) -> Option<Arc<Partition>> {
        self.inner.partitions.read().unwrap_or_else(PoisonError::into_inner).get(home).cloned()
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
                loaded
            }
        };
        loop {
            match self.source.tail(home, partition.watermark, PAGE)? {
                Tail::Entries(entries) if entries.is_empty() => return Ok(()),
                Tail::Entries(entries) => {
                    for entry in &entries {
                        self.apply(&mut partition, entry)?;
                    }
                    self.publish(partition.clone());
                }
                Tail::Skipped(to) => {
                    partition.watermark = to;
                    self.publish(partition.clone());
                }
                Tail::Cut => {
                    partition = self.load(home)?;
                    self.publish(partition.clone());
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
            let value = (typed.decode)(snapshot.rows, &snapshot.name, snapshot.version).map_err(decode_error)?;
            partition.kinds.entry(snapshot.kind).or_default().insert(snapshot.name, Held { version: snapshot.version, value });
        }
        partition.watermark = position;
        Ok(partition)
    }

    /// Moves `partition` by `entry`, the next of its home's log.
    fn apply(&self, partition: &mut Partition, entry: &Event) -> Result<(), StoreError> {
        partition.watermark = partition.watermark.max(entry.home_seq);
        let Some(typed) = self.kinds.typed(entry.kind) else { return Ok(()) };
        let records = partition.kinds.entry(entry.kind).or_default();
        let before: Option<Rows> = match records.get(&entry.name) {
            Some(held) => Some((typed.encode)(held.value.as_ref() as &(dyn Any + Send + Sync)).map_err(encode_error)?),
            None => None,
        };
        match self.lowering.apply(before, entry)? {
            Some(rows) => {
                let value = (typed.decode)(rows, &entry.name, entry.home_seq).map_err(decode_error)?;
                records.insert(entry.name.clone(), Held { version: entry.home_seq, value });
            }
            None => {
                records.remove(&entry.name);
            }
        }
        Ok(())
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
