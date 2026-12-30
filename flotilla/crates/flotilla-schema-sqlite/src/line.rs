//! What every handle of one store shares: its log, the state its commits build, and the line those
//! commits stand in.
//!
//! A write works on a clone of the *head*: the state every write queued so far leaves. Committing
//! queues its entries to the log and makes its state the head at once, so the next write begins
//! while this one is flushed, and writes waiting together share one flush. A write's state is
//! *published*, and the write reported done, once its entries are on disk, in the order queued.
//! Readers read only what is published.
//!
//! A write made on top of one that failed must fail with it: each queued write carries the number
//! of the one before it ([`flotilla_schema::engine::LogWrite::link`]), so the log refuses every
//! later one. Once those have been answered, the head goes back to what is published.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::Deref,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, RwLock,
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use flotilla_schema::{
    engine::{
        replay_logs, save_snapshot, snapshot_documents, start_logs, EngineState, Entry, EntryLog, LogWrite, PageLimit, Saved, ScratchState,
        SnapshotPart, Started,
    },
    reads,
    reads::operation,
    Hash, KindCode, KindRegistry, Timestamp,
};

use rigging_alloc::held::{self, table, Claim, Figure, HeapBytes, Holds, Parts};

use crate::{
    engine_state::MemoryState,
    error::StoreError,
    handle::{Hold, HoldTimer, Waiting},
    record::Carriers,
    stream::{AppliedListeners, Commits, Committed, Heards, Positions, Watermark, Watermarks},
    SharedOptions, SqliteLog,
};

/// How a store keeps its log's snapshots and bounds its reads.
#[derive(Debug, Clone, Copy)]
pub struct StoreOptions {
    /// Bytes of entries written to a log since its last snapshot after which another is taken.
    pub snapshot_every: u64,
    /// Snapshots kept per log.
    pub keep: usize,
    /// Bytes one page of entries may hold; see [`crate::MAX_CHANGES_PAGE_BYTES`].
    pub change_page_bytes: usize,
    pub log: SharedOptions,
}

impl Default for StoreOptions {
    fn default() -> StoreOptions {
        StoreOptions {
            snapshot_every: 16 * 1024 * 1024,
            keep: 2,
            change_page_bytes: crate::MAX_CHANGES_PAGE_BYTES,
            log: SharedOptions::default(),
        }
    }
}

/// What [`crate::Store::check`] read of one log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogCheck {
    pub log: String,
    pub snapshots: u64,
    pub entries: u64,
    /// What this build cannot read, and why.
    pub problems: Vec<String>,
}

/// What [`crate::Store::replayed`] found of one log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replayed {
    pub log: String,
    /// The snapshot it was replayed from, its oldest, when its entries do not go back to its
    /// beginning.
    pub from: Option<u64>,
    /// What the state holds otherwise than the log replayed.
    pub differ: Vec<String>,
}

/// A directory that goes with its store.
pub(crate) struct Temporary(pub PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Line {
    /// The state every queued write leaves.
    head: MemoryState,
    /// The number of the last write queued, of the last answered, and of the last on disk.
    queued: u64,
    answered: u64,
    taken: u64,
    /// A write of this line failed: every later one does too, until all are answered.
    failed: bool,
    /// Counts the failures the line started again after: a number is of one of these.
    epoch: u64,
}

/// The write a state was left by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Base {
    number: u64,
    epoch: u64,
}

/// Whose turn it is to write: one at a time, as a store's lock is.
#[derive(Default)]
struct Turn {
    taken: Mutex<bool>,
    freed: Condvar,
}

/// See the module documentation. Dropping the last handle waits for a snapshot being taken, so
/// nothing of a closed store writes to its file.
pub(crate) struct Core {
    inner: Arc<Inner>,
    taking: Mutex<Option<JoinHandle<()>>>,
}

impl Deref for Core {
    type Target = Inner;

    fn deref(&self) -> &Inner {
        &self.inner
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        if let Some(taking) = lock(&self.taking).take() {
            let _ = taking.join();
        }
    }
}

/// A document queued, with the write that queued it.
type WaitingDocument = (u64, Arc<[u8]>);

pub(crate) struct Inner {
    pub home: String,
    /// Shared with the readers over the store, and claimed here.
    pub kinds: Arc<KindRegistry>,
    _kinds_held: Claim,
    pub log: Arc<SqliteLog>,
    pub options: StoreOptions,
    path: PathBuf,
    line: Mutex<Line>,
    moved: Condvar,
    published: RwLock<MemoryState>,
    /// Documents queued and not yet on disk, with the write that queued each.
    documents: Mutex<HashMap<Hash, WaitingDocument>>,
    turn: Turn,
    pub timer: OnceLock<Arc<HoldTimer>>,
    pub waiting: Waiting,
    pub watermarks: Watermarks,
    pub positions: Positions,
    pub applied: AppliedListeners,
    pub commits: Commits,
    pub heards: Heards,
    pub carriers: Carriers,
    /// How each log started.
    pub started: Vec<Started>,
    snapshots: Snapshots,
    /// Full copies queued: a document one of them names may be in no entry.
    copies: AtomicU64,
    /// Last, so it outlives the log in it.
    pub kept: Option<Arc<Temporary>>,
}

/// When each log's next snapshot is due, and whether one is being taken.
#[derive(Default)]
struct Snapshots {
    written: Mutex<BTreeMap<String, u64>>,
    /// Logs whose entries named a kind this build does not know: their last snapshot stays.
    unknown: Mutex<BTreeMap<String, BTreeSet<String>>>,
    running: AtomicBool,
    one: Mutex<()>,
}

/// What a commit tells its listeners.
#[derive(Clone, Default)]
pub(crate) struct Told {
    pub kinds: BTreeSet<KindCode>,
    pub moved: BTreeSet<String>,
    pub applied: BTreeSet<KindCode>,
    pub marks: BTreeMap<String, Watermark>,
    pub rescan: bool,
    /// Kinds this build does not know that entries of a log named.
    pub unknown: BTreeMap<String, BTreeSet<String>>,
    /// Logs replaced by a full copy, whose snapshot is the copy itself.
    pub copied: BTreeSet<String>,
    /// Logs dropped whole.
    pub forgotten: BTreeSet<String>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The machine's time: what a snapshot says it was saved at. Nothing reads it but an operator.
pub(crate) fn now() -> Timestamp {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    Timestamp(i64::try_from(since.as_micros()).unwrap_or(i64::MAX))
}

/// The change that last wrote each of `home`'s records whose snapshot did not say which, from the
/// record's newest entry: later writes for the same reason join it by that number.
fn own_causes(log: &SqliteLog, home: &str, state: &MemoryState) -> Vec<(KindCode, String, u64)> {
    let mut causes = Vec::new();
    for (kind, name, position) in state.causes_unknown() {
        match log.entry(home, position).map(|logged| logged.map(|logged| logged.entry)) {
            Ok(Some(Entry::Event(event))) if event.kind == kind && *event.name == *name => causes.push((kind, event.name, event.change)),
            Ok(_) => {}
            // The state holds without it, so the store still starts.
            Err(error) => tracing::warn!(%home, position, %error, "the change that wrote a record cannot be read: none joins it"),
        }
    }
    causes
}

impl Core {
    /// Opens the log at `path` and builds the state it holds: each log from its newest usable
    /// snapshot and the entries after it. A log that cannot be rebuilt refuses to open.
    pub(crate) fn open(
        path: &Path,
        home: &str,
        kinds: KindRegistry,
        options: StoreOptions,
        kept: Option<Arc<Temporary>>,
    ) -> Result<Arc<Core>, StoreError> {
        Core::over(SqliteLog::open(path, options.log)?, path, home, kinds, options, kept)
    }

    /// The state `log` holds, homed at `home`: see [`Core::open`].
    pub(crate) fn over(
        log: SqliteLog,
        path: &Path,
        home: &str,
        kinds: KindRegistry,
        options: StoreOptions,
        kept: Option<Arc<Temporary>>,
    ) -> Result<Arc<Core>, StoreError> {
        let log = Arc::new(log);
        let mut state = MemoryState::written_by(&kinds, home);
        let page = PageLimit { entries: 1024, bytes: options.change_page_bytes };
        let mut started = Vec::new();
        let (mut written, mut unknown) = (BTreeMap::new(), BTreeMap::new());
        let mut changes = Vec::new();
        for (start, running) in start_logs(&log, &mut state, page)? {
            state.hold_log(&start.log);
            changes.extend(running.changes.into_values());
            written.insert(start.log.clone(), running.written);
            if !start.unknown.is_empty() {
                unknown.insert(start.log.clone(), start.unknown.clone());
            }
            started.push(start);
        }
        state.know_causes(home, own_causes(&log, home, &state));
        state.settle();
        for change in changes {
            state.note_change(Arc::new(change));
        }
        let mut watermarks = HashMap::new();
        for info in log.logs()?.into_iter().filter(|info| info.name != home) {
            // Without a watermark the home's next round is a full copy, which brings what an earlier
            // build of this host left out of its records.
            if state.lacks(&info.name, &kinds) {
                tracing::info!(home = %info.name, "a record of this home lacks what this build reads: asking for a full copy");
                continue;
            }
            let mark = Watermark { home_seq: state.through(&info.name), applied_through: info.heard_at.unwrap_or(Timestamp::ZERO) };
            watermarks.insert(info.name, mark);
        }
        let positions = state.log_names().map(|name| (name.to_string(), state.through(name))).collect();
        let kinds_held = Figure::new(DESCRIPTIONS).claim(kinds.heap_bytes(), 0);
        let inner = Inner {
            home: home.to_owned(),
            kinds: Arc::new(kinds),
            _kinds_held: kinds_held,
            log,
            options,
            path: path.to_owned(),
            line: Mutex::new(Line { head: state.clone(), queued: 0, answered: 0, taken: 0, failed: false, epoch: 0 }),
            moved: Condvar::new(),
            published: RwLock::new(state),
            documents: Mutex::default(),
            turn: Turn::default(),
            timer: OnceLock::new(),
            waiting: Waiting::default(),
            watermarks: Arc::new(RwLock::new(watermarks)),
            positions: Arc::new(RwLock::new(positions)),
            applied: Default::default(),
            commits: Default::default(),
            heards: Default::default(),
            carriers: Default::default(),
            started,
            snapshots: Snapshots { written: Mutex::new(written), unknown: Mutex::new(unknown), ..Snapshots::default() },
            copies: AtomicU64::new(0),
            kept,
        };
        let inner = Arc::new(inner);
        held::register(&inner);
        Ok(Arc::new(Core { inner, taking: Mutex::default() }))
    }

    /// Takes the turn to write, waiting for whoever has it.
    pub(crate) fn take_turn(self: &Arc<Self>) -> Permit {
        let timed = self.timer.get().is_some();
        let (mut asked, mut queued) = (None, 0);
        {
            let mut taken = lock(&self.turn.taken);
            if *taken {
                if timed {
                    asked = Some(Instant::now());
                    queued = self.waiting.arrive();
                }
                while *taken {
                    taken = self.turn.freed.wait(taken).unwrap_or_else(PoisonError::into_inner);
                }
                if timed {
                    self.waiting.leave();
                }
            }
            *taken = true;
        }
        let since = timed.then(|| {
            let taken = Instant::now();
            Since { caller: reads::current_name(), wait: asked.map_or(Duration::ZERO, |asked| taken - asked), taken, queued }
        });
        Permit { core: Arc::clone(self), since, wrote: false }
    }
    /// Queues `write`, which leaves `state`, and waits until it is on disk and every write before it
    /// is published. `permit` ends as soon as the write is queued.
    pub(crate) fn commit(
        self: &Arc<Self>,
        permit: Permit,
        base: Base,
        state: MemoryState,
        mut write: LogWrite,
        documents: Vec<(Hash, Arc<[u8]>)>,
        told: Told,
    ) -> Result<(), StoreError> {
        let (number, queued) = {
            let mut line = lock(&self.line);
            if line.failed || line.queued != base.number || line.epoch != base.epoch {
                return Err(StoreError::Superseded);
            }
            let number = line.queued + 1;
            write.link = Some(number);
            if !told.copied.is_empty() || !told.forgotten.is_empty() {
                self.copies.fetch_add(1, Ordering::SeqCst);
            }
            let queued = self.log.queue(write)?;
            lock(&self.documents).extend(documents.into_iter().map(|(hash, bytes)| (hash, (number, bytes))));
            line.queued = number;
            line.head = state.clone();
            (number, queued)
        };
        drop(permit);
        let written = queued.written.clone();
        let result = queued.wait();
        let mut line = lock(&self.line);
        while line.answered + 1 < number {
            line = self.moved.wait(line).unwrap_or_else(PoisonError::into_inner);
        }
        match &result {
            Ok(()) => line.taken = number,
            Err(_) => line.failed = true,
        }
        drop(line);
        // Answered however this ends: a listener that panics must not hold every later write.
        let _answered = Answered { core: self, number };
        result?;
        self.publish(state, &told);
        lock(&self.documents).retain(|_, (queued, _)| *queued > number);
        self.count(written, &told);
        Ok(())
    }
    /// Counts what a commit wrote towards each log's next snapshot, and takes those due on a thread
    /// of their own.
    fn count(self: &Arc<Self>, written: BTreeMap<String, u64>, told: &Told) {
        {
            let mut unknown = lock(&self.snapshots.unknown);
            for log in told.copied.iter().chain(&told.forgotten) {
                unknown.remove(log);
            }
            for (log, kinds) in &told.unknown {
                unknown.entry(log.clone()).or_default().extend(kinds.iter().cloned());
            }
        }
        let due = {
            let mut counted = lock(&self.snapshots.written);
            for log in &told.forgotten {
                counted.remove(log);
            }
            for log in &told.copied {
                counted.insert(log.clone(), 0);
            }
            for (log, bytes) in written {
                *counted.entry(log).or_default() += bytes;
            }
            counted.values().any(|bytes| *bytes >= self.options.snapshot_every)
        };
        if due && !self.snapshots.running.swap(true, Ordering::SeqCst) {
            let core = Arc::clone(&self.inner);
            let taken = std::thread::Builder::new().name("engine-snapshot".into()).spawn(move || {
                let every = core.options.snapshot_every;
                if let Err(error) = operation("engine snapshot").in_scope(|| core.snapshot(|bytes| bytes >= every)) {
                    tracing::error!(%error, "an engine snapshot was not kept: the last one stays");
                }
                core.snapshots.running.store(false, Ordering::SeqCst);
            });
            match taken {
                Ok(taking) => *lock(&self.taking) = Some(taking),
                Err(error) => {
                    tracing::error!(%error, "no thread for an engine snapshot");
                    self.snapshots.running.store(false, Ordering::SeqCst);
                }
            }
        }
    }
}

/// The part that holds what is known of the kinds, whatever is stored of them.
pub(crate) const DESCRIPTIONS: &str = "kind descriptions";

impl Holds for Inner {
    fn held(&self, parts: &mut Parts) {
        Holds::held(&self.published(), parts);
        let documents = lock(&self.documents);
        let bytes = table::<(Hash, WaitingDocument)>(documents.capacity());
        let waiting: usize = documents.values().map(|(_, bytes)| 2 * size_of::<usize>() + bytes.len()).sum();
        parts.add("documents being written", bytes + waiting, documents.len());
    }
}

impl Inner {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The state as of the last write reported done.
    pub(crate) fn published(&self) -> MemoryState {
        self.published.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Waits until every write queued is answered, holding the turn so no other joins them: whether
    /// they are all on disk.
    pub(crate) fn drain(&self) -> bool {
        let mut line = lock(&self.line);
        while line.answered < line.queued {
            line = self.moved.wait(line).unwrap_or_else(PoisonError::into_inner);
        }
        !line.failed
    }

    /// The state a write begins on, and the write that left it.
    pub(crate) fn base(&self) -> (MemoryState, Base) {
        let mut line = lock(&self.line);
        if line.failed {
            // What failed was reported to its writers; nothing later of theirs can be taken.
            while line.answered < line.queued {
                line = self.moved.wait(line).unwrap_or_else(PoisonError::into_inner);
            }
            line.head = self.published();
            (line.queued, line.answered) = (line.taken, line.taken);
            line.failed = false;
            line.epoch += 1;
            lock(&self.documents).clear();
        }
        (line.head.clone(), Base { number: line.queued, epoch: line.epoch })
    }

    /// A document queued and not yet on disk.
    pub(crate) fn waiting_document(&self, hash: &Hash) -> Option<Arc<[u8]>> {
        lock(&self.documents).get(hash).map(|(_, bytes)| Arc::clone(bytes))
    }

    /// Whether the write `base` names is answered.
    pub(crate) fn answered(&self, base: Base) -> bool {
        let line = lock(&self.line);
        line.epoch != base.epoch || line.answered >= base.number
    }

    /// Waits until the write `base` names is answered: whether it is on disk.
    pub(crate) fn wait_for(&self, base: Base) -> bool {
        let mut line = lock(&self.line);
        while line.epoch == base.epoch && line.answered < base.number {
            line = self.moved.wait(line).unwrap_or_else(PoisonError::into_inner);
        }
        line.epoch == base.epoch && line.taken >= base.number
    }

    /// Makes `state` what readers read, then tells the listeners.
    fn publish(&self, state: MemoryState, told: &Told) {
        let positions: Vec<(String, u64)> = told.moved.iter().map(|home| (home.clone(), state.through(home))).collect();
        *self.published.write().unwrap_or_else(PoisonError::into_inner) = state;
        // Before anything that wakes a reader: a reader that learns of this commit, from any
        // listener, reads positions that hold it.
        {
            let mut held = self.positions.write().unwrap_or_else(PoisonError::into_inner);
            held.retain(|home, _| !told.forgotten.contains(home));
            held.extend(positions.iter().cloned());
        }
        for (home, position) in &positions {
            reads::wrote(home, *position);
        }
        let heard: BTreeSet<String> = told.marks.keys().cloned().collect();
        {
            let mut marks = self.watermarks.write().unwrap_or_else(PoisonError::into_inner);
            marks.retain(|home, _| !told.forgotten.contains(home));
            marks.extend(told.marks.iter().map(|(home, mark)| (home.clone(), *mark)));
        }
        if !told.applied.is_empty() {
            for listener in self.applied.read().unwrap_or_else(PoisonError::into_inner).iter() {
                listener(&told.applied);
            }
        }
        self.commits.committed(&Committed { kinds: &told.kinds, homes: &told.moved, heard: &heard, rescan: told.rescan });
    }

    /// Takes a snapshot of each log `due` says is by the bytes written since its last: of the
    /// published state, so writes go on meanwhile. A log whose entries named a kind this build does
    /// not know keeps its last snapshot.
    pub(crate) fn snapshot(&self, due: impl Fn(u64) -> bool) -> Result<Vec<Saved>, StoreError> {
        let _one = lock(&self.snapshots.one);
        let state = self.published();
        let logs: Vec<(String, u64)> = {
            let counted = lock(&self.snapshots.written);
            let logs = state.log_names().map(|log| (log.to_string(), counted.get(&**log).copied().unwrap_or(0)));
            logs.filter(|(_, bytes)| due(*bytes)).collect()
        };
        let kinds = Arc::clone(&self.kinds);
        let scratch: Box<ScratchState> = Box::new(move || Box::new(MemoryState::new(&kinds)) as Box<dyn EngineState>);
        let mut taken = Vec::new();
        for (log, bytes) in logs {
            // Counted down before it is taken, so a failure waits for as much again.
            if let Some(counted) = lock(&self.snapshots.written).get_mut(&log) {
                *counted = counted.saturating_sub(bytes);
            }
            if let Some(kinds) = lock(&self.snapshots.unknown).get(&log) {
                tracing::warn!(%log, ?kinds, "no snapshot: the log holds kinds this build does not know");
                continue;
            }
            let parts = state.parts(&log)?;
            taken.extend(save_snapshot(&self.log, &log, state.through(&log), parts, now(), self.options.keep, &scratch)?);
        }
        if taken.iter().any(|saved| saved.removed > 0) || self.copies.load(Ordering::SeqCst) > 0 {
            self.collect(&scratch)?;
        }
        Ok(taken)
    }

    /// What this build cannot read of the file: see [`crate::Store::check`].
    pub(crate) fn check(&self) -> Result<Vec<LogCheck>, StoreError> {
        let page = PageLimit { entries: 1024, bytes: self.options.change_page_bytes };
        let mut checks = Vec::new();
        for info in self.log.logs()? {
            let mut check = LogCheck { log: info.name, snapshots: 0, entries: 0, problems: Vec::new() };
            for snapshot in self.log.snapshots(&check.log)? {
                check.snapshots += 1;
                let mut scratch = MemoryState::new(&self.kinds);
                let read = self.log.load_snapshot(&check.log, snapshot.position).map_err(|error| error.to_string());
                let read = read.and_then(|saved| {
                    scratch.restore(&check.log, snapshot.position, &saved.parts, &*self.log).map_err(|error| error.to_string())
                });
                check.problems.extend(read.err().map(|error| format!("the snapshot at {}: {error}", snapshot.position)));
            }
            let mut from = 1;
            loop {
                let read = match self.log.read(&check.log, from, page) {
                    Ok(read) => read,
                    Err(error) => {
                        check.problems.push(format!("the entries from {from}: {error}"));
                        break;
                    }
                };
                check.entries += read.entries.len() as u64;
                from = read.next;
                if read.end {
                    break;
                }
            }
            checks.push(check);
        }
        Ok(checks)
    }

    /// Compares the state with its log replayed: see [`crate::Store::replayed`].
    pub(crate) fn replayed(&self) -> Result<Vec<Replayed>, StoreError> {
        let page = PageLimit { entries: 1024, bytes: self.options.change_page_bytes };
        let state = self.published();
        let mut again = MemoryState::new(&self.kinds);
        let mut logs = Vec::new();
        for started in replay_logs(&*self.log, &mut again, page)? {
            let (log, mut differ) = (started.log, Vec::new());
            let (held, replayed) = (state.parts(&log)?, again.parts(&log)?);
            if state.through(&log) != again.through(&log) {
                differ.push(format!("it is at {}, and replayed at {}", state.through(&log), again.through(&log)));
            }
            let kinds: BTreeSet<&str> = held.iter().chain(&replayed).map(|part| part.kind.as_str()).collect();
            let of = |parts: &[SnapshotPart], kind: &str| parts.iter().find(|part| part.kind == kind).map(|part| part.body.clone());
            differ.extend(
                kinds.iter().filter(|kind| of(&held, kind) != of(&replayed, kind)).map(|kind| format!("its records of kind {kind}")),
            );
            logs.push(Replayed { log, from: started.snapshot, differ });
        }
        Ok(logs)
    }

    /// Deletes the documents neither an entry, a kept snapshot nor the state names.
    fn collect(&self, scratch: &ScratchState) -> Result<usize, StoreError> {
        // Every copy counted here is on disk and published before anything below is read, so what it
        // names is seen; one queued later moves the count, and nothing goes.
        let (copies, queued) = {
            let line = lock(&self.line);
            (self.copies.load(Ordering::SeqCst), Base { number: line.queued, epoch: line.epoch })
        };
        self.wait_for(queued);
        let mut unlinked = self.log.unlinked_documents()?;
        if unlinked.is_empty() {
            return Ok(0);
        }
        let state = self.published();
        // What a kind this build does not know names cannot be told: nothing goes meanwhile.
        let Some(mut named) = snapshot_documents(&self.log, scratch)?.filter(|_| !state.holds_unknown()) else { return Ok(0) };
        for log in state.log_names() {
            state.named_documents(log, &mut named);
        }
        unlinked.retain(|hash| !named.contains(hash));
        // A full copy queued since may name one of these in no entry: its write and this removal
        // are ordered by the line's lock, and with one behind us the next collection does it.
        let removal = {
            let _line = lock(&self.line);
            match self.copies.load(Ordering::SeqCst) == copies {
                true => self.log.queue_removal(unlinked)?,
                false => return Ok(0),
            }
        };
        Ok(removal.wait()?)
    }
}

/// Answers its write when dropped, letting the next be published.
struct Answered<'a> {
    core: &'a Inner,
    number: u64,
}

impl Drop for Answered<'_> {
    fn drop(&mut self) {
        lock(&self.core.line).answered = self.number;
        self.core.moved.notify_all();
    }
}

/// The turn to write: the store's lock. Dropping it lets the next writer in and reports the hold.
pub(crate) struct Permit {
    core: Arc<Core>,
    since: Option<Since>,
    /// Whether a write was begun under it.
    pub wrote: bool,
}

struct Since {
    caller: Arc<str>,
    wait: Duration,
    taken: Instant,
    queued: u64,
}

impl Drop for Permit {
    fn drop(&mut self) {
        *lock(&self.core.turn.taken) = false;
        self.core.turn.freed.notify_one();
        if let Some((Since { caller, wait, taken, queued }, timer)) = self.since.take().zip(self.core.timer.get()) {
            timer(Hold { caller, write: self.wrote, wait, held: taken.elapsed(), queued });
        }
    }
}
