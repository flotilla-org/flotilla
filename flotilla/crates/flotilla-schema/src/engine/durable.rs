//! A log and the state it builds, kept together (#5081): [`Durable`].
//!
//! Starting loads each log's newest snapshot that can be read, falling back to the one before it,
//! and applies the entries after it. A write is appended to the log (flushed, and sharing its flush
//! with every write waiting with it), then applied to the state in log order, and only then
//! reported done. A snapshot is due after an amount of log written since the last one, not after
//! a time: it is taken in memory between two writes, written by the log's writer, read back and
//! compared, and only then are older snapshots dropped, keeping two; the entries of records
//! expunged before the oldest one kept then go ([`EntryLog::remove_expunged`]).
//!
//! A log with no usable snapshot starts from its first entry, and only if it holds every entry
//! since its beginning: its floor is 0 (no entry was removed, which waits for a kept snapshot past
//! it) and its first entry is at position 1 (it did not begin from a snapshot, as a moved store or
//! a full copy does). Otherwise it refuses to start.
//!
//! A log in which this build has met an entry of a kind it does not know takes no new snapshot
//! while this build runs: the snapshot would write the kind's part as an older snapshot held it,
//! without that entry. Its last snapshot and the entries after it stay right for a build that
//! knows the kind.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
};

use crate::{
    engine::{
        log::{Batch, Entry, EntryLog, LogError, LogInfo, Logged, PageLimit, SnapshotInfo, SnapshotPart, SnapshotRefusal},
        state::{EngineState, StateError},
    },
    event::ChangeHeader,
    time::Timestamp,
    value::Hash,
};

/// When snapshots are taken and how many are kept.
#[derive(Debug, Clone, Copy)]
pub struct DurableOptions {
    /// Bytes of entries written to a log since its last snapshot after which another is due. The
    /// load run sets it, so that starting stays quick.
    pub snapshot_every: u64,
    /// Snapshots kept per log: the newest, and the one a start falls back to.
    pub keep: usize,
    /// How much each read of the log takes while starting.
    pub page: PageLimit,
}

impl Default for DurableOptions {
    fn default() -> Self {
        Self { snapshot_every: 16 * 1024 * 1024, keep: 2, page: PageLimit::default() }
    }
}

/// How one log started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    pub log: String,
    /// The snapshot it started from; none for a start from its first entry.
    pub snapshot: Option<u64>,
    /// Newer snapshots that could not be used, and why: each is reported, and the next older one
    /// used.
    pub refused: Vec<(u64, String)>,
    /// Kinds of the entries applied that this build does not know: while any is, no snapshot of
    /// the log is taken.
    pub unknown: BTreeSet<String>,
}

/// What a [`Durable`] could not do.
#[derive(Debug, thiserror::Error)]
pub enum DurableError {
    #[error(transparent)]
    Log(#[from] LogError),
    #[error(transparent)]
    State(#[from] StateError),
    /// A write is on disk but the state refused it: the state no longer follows the log, and
    /// every later write is refused until the state is rebuilt from the log.
    #[error("the state no longer follows the log: {0}")]
    Diverged(String),
    #[error("log {log}: the snapshot at {position} was not kept: {reason}")]
    Snapshot { log: String, position: u64, reason: SnapshotRefusal },
    #[error("log {log} cannot start: {reason}")]
    Start { log: String, reason: String },
}

/// Makes an empty state of the same kinds: what a saved snapshot is read back into.
pub type ScratchState = dyn Fn() -> Box<dyn EngineState> + Send + Sync;

/// Where time comes from for a snapshot's `saved_at`.
pub type Clock = dyn Fn() -> Timestamp + Send + Sync;

/// What a started log keeps as it runs.
#[derive(Debug, Clone, Default)]
pub struct Running {
    /// Its next position as the state has applied it.
    pub next: u64,
    /// Its recent changes, for the events that name them.
    pub changes: BTreeMap<u64, ChangeHeader>,
    /// Bytes of its entries since its last snapshot.
    pub written: u64,
}

struct Inner<S> {
    state: S,
    /// Each log's next position as the state has applied it.
    next: BTreeMap<String, u64>,
    /// Batches on disk, waiting for an earlier one to be applied first, by their expected position.
    pending: BTreeMap<String, BTreeMap<u64, Batch>>,
    /// Each log's recent changes, for the events that name them.
    changes: BTreeMap<String, BTreeMap<u64, ChangeHeader>>,
    /// Bytes written to each log since its last snapshot.
    written: BTreeMap<String, u64>,
    /// Kinds this build does not know that each log's entries have named: no snapshot is taken.
    unknown: BTreeMap<String, BTreeSet<String>>,
    diverged: Option<String>,
}

/// Changes kept per log for the events that follow them; an older one is read from the log.
const CHANGES_KEPT: usize = 1024;

/// A log and its state: see the module documentation.
pub struct Durable<L, S> {
    log: L,
    inner: Mutex<Inner<S>>,
    applied: Condvar,
    options: DurableOptions,
    scratch: Box<ScratchState>,
    clock: Box<Clock>,
}

fn encoded_len(entry: &Entry) -> u64 {
    let len = match entry {
        Entry::Change(change) => flotilla_cbor::to_vec(change, &crate::LOG_LIMITS).map(|bytes| bytes.len()).unwrap_or(0),
        Entry::Event(event) => event.encode().map(|bytes| bytes.len()).unwrap_or(0),
    };
    len as u64
}

/// Starts every log `log` holds into `state`, as the module documentation says: how each started,
/// and what it keeps from here.
pub fn start_logs<L: EntryLog, S: EngineState>(log: &L, state: &mut S, page: PageLimit) -> Result<Vec<(Started, Running)>, DurableError> {
    log.logs()?
        .into_iter()
        .map(|info| {
            let mut changes = BTreeMap::new();
            let (started, written) = start(log, state, &info, page, &mut changes)?;
            Ok((started, Running { next: info.next, changes, written }))
        })
        .collect()
}

/// A snapshot [`save_snapshot`] kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub info: SnapshotInfo,
    /// The entries of archived records removed with the older snapshots.
    pub removed: usize,
}

/// Saves `parts`, `name`'s state as of `position`, as a snapshot; reads it back and compares it,
/// into an empty state of the same kinds; and only then drops older ones, keeping `keep`, and the
/// entries no kept snapshot needs. None when the newest snapshot already holds the position.
pub fn save_snapshot<L: EntryLog>(
    log: &L,
    name: &str,
    position: u64,
    parts: Vec<SnapshotPart>,
    saved_at: Timestamp,
    keep: usize,
    scratch: &ScratchState,
) -> Result<Option<Saved>, DurableError> {
    if position == 0 || log.snapshots(name)?.first().is_some_and(|newest| newest.position >= position) {
        return Ok(None);
    }
    let refused = |reason: SnapshotRefusal| DurableError::Snapshot { log: name.to_owned(), position, reason };
    let info = log.save_snapshot(name, position, saved_at, parts.clone())?;
    let saved = log.load_snapshot(name, position)?;
    if saved.parts != parts {
        return Err(refused(SnapshotRefusal::Differs("its parts read back differ from those written".into())));
    }
    let mut scratch = scratch();
    scratch.restore(name, position, &saved.parts, log).map_err(|error| refused(SnapshotRefusal::Unreadable(error.to_string())))?;
    if scratch.snapshot(name)? != parts {
        return Err(refused(SnapshotRefusal::Differs("read into a state, it does not write back the same".into())));
    }
    log.retain_snapshots(name, keep)?;
    let removed = log.remove_expunged(name)?;
    Ok(Some(Saved { info, removed }))
}

/// Every document `log`'s kept snapshots name: each can be started from, so each keeps its own.
/// None when this build cannot tell: one of them cannot be read, or holds a kind it does not know.
pub fn snapshot_documents<L: EntryLog>(log: &L, scratch: &ScratchState) -> Result<Option<BTreeSet<Hash>>, DurableError> {
    let mut named = BTreeSet::new();
    for info in log.logs()? {
        for snapshot in log.snapshots(&info.name)? {
            let Ok(saved) = log.load_snapshot(&info.name, snapshot.position) else { return Ok(None) };
            let mut scratch = scratch();
            let read = scratch.restore(&info.name, snapshot.position, &saved.parts, log).is_ok();
            if !read || saved.parts.iter().any(|part| !scratch.knows(&part.kind)) {
                return Ok(None);
            }
            named.extend(scratch.documents(&info.name)?);
        }
    }
    Ok(Some(named))
}

/// The change event `change` of `log` names: from `changes`, else read from the log.
fn change_of<L: EntryLog>(
    log: &L,
    changes: &BTreeMap<u64, ChangeHeader>,
    name: &str,
    change: u64,
) -> Result<Option<ChangeHeader>, LogError> {
    if let Some(found) = changes.get(&change) {
        return Ok(Some(found.clone()));
    }
    Ok(log.entry(name, change)?.and_then(|logged| match logged.entry {
        Entry::Change(change) => Some(change),
        Entry::Event(_) => None,
    }))
}

fn remember(changes: &mut BTreeMap<u64, ChangeHeader>, change: &ChangeHeader) {
    changes.insert(change.seq, change.clone());
    while changes.len() > CHANGES_KEPT {
        changes.pop_first();
    }
}

impl<L: EntryLog, S: EngineState> Durable<L, S> {
    /// Starts every log `log` holds into `state`: see the module documentation.
    pub fn open(
        log: L,
        mut state: S,
        options: DurableOptions,
        scratch: Box<ScratchState>,
        clock: Box<Clock>,
    ) -> Result<(Durable<L, S>, Vec<Started>), DurableError> {
        let mut started = Vec::new();
        let mut next = BTreeMap::new();
        let mut changes = BTreeMap::new();
        let mut written = BTreeMap::new();
        let mut unknown = BTreeMap::new();
        for (start, running) in start_logs(&log, &mut state, options.page)? {
            next.insert(start.log.clone(), running.next);
            changes.insert(start.log.clone(), running.changes);
            written.insert(start.log.clone(), running.written);
            if !start.unknown.is_empty() {
                unknown.insert(start.log.clone(), start.unknown.clone());
            }
            started.push(start);
        }
        let inner = Inner { state, next, pending: BTreeMap::new(), changes, written, unknown, diverged: None };
        Ok((Durable { log, inner: Mutex::new(inner), applied: Condvar::new(), options, scratch, clock }, started))
    }

    pub fn log(&self) -> &L {
        &self.log
    }

    fn inner(&self) -> MutexGuard<'_, Inner<S>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the state between writes.
    pub fn read<R>(&self, read: impl FnOnce(&mut S) -> R) -> R {
        read(&mut self.inner().state)
    }

    /// Appends `batch`, then applies it to the state once every earlier batch of its log is
    /// applied. Returns the log's next position once both are done.
    pub fn commit(&self, batch: Batch) -> Result<u64, DurableError> {
        if let Some(reason) = &self.inner().diverged {
            return Err(DurableError::Diverged(reason.clone()));
        }
        let name = batch.log.clone();
        let next = self.log.append(batch.clone())?;
        let mut inner = self.inner();
        inner.pending.entry(name.clone()).or_default().insert(batch.expected, batch);
        let result = self.drain(&mut inner, &name);
        self.applied.notify_all();
        result?;
        while inner.next.get(&name).copied().unwrap_or(1) < next && inner.diverged.is_none() {
            inner = self.applied.wait(inner).unwrap_or_else(PoisonError::into_inner);
        }
        match &inner.diverged {
            Some(reason) => Err(DurableError::Diverged(reason.clone())),
            None => Ok(next),
        }
    }

    /// Applies every batch of `name` that is next in its log.
    fn drain(&self, inner: &mut Inner<S>, name: &str) -> Result<(), DurableError> {
        loop {
            let expected = inner.next.get(name).copied().unwrap_or(1);
            let Some(batch) = inner.pending.get_mut(name).and_then(|pending| pending.remove(&expected)) else { return Ok(()) };
            let mut bytes = 0;
            let mut next = expected;
            for entry in &batch.entries {
                if let Err(error) = self.apply(inner, name, entry) {
                    let reason = format!("log {name} at {}: {error}", entry.position());
                    inner.diverged = Some(reason.clone());
                    return Err(DurableError::Diverged(reason));
                }
                bytes += encoded_len(entry);
                next = entry.position() + 1;
            }
            inner.next.insert(name.to_owned(), next);
            *inner.written.entry(name.to_owned()).or_default() += bytes;
        }
    }

    fn apply(&self, inner: &mut Inner<S>, name: &str, entry: &Entry) -> Result<(), DurableError> {
        let changes = inner.changes.entry(name.to_owned()).or_default();
        let change = match entry {
            Entry::Change(change) => {
                remember(changes, change);
                None
            }
            Entry::Event(event) => change_of(&self.log, changes, name, event.change)?,
        };
        inner.state.apply(entry, change.as_ref())?;
        if let Some((kind, _)) = entry.record().filter(|(kind, _)| !inner.state.knows(kind)) {
            inner.unknown.entry(name.to_owned()).or_default().insert(kind.to_owned());
        }
        Ok(())
    }

    /// The logs whose snapshot is due: none of a log with an entry of a kind this build does not
    /// know.
    pub fn snapshots_due(&self) -> Vec<String> {
        let inner = self.inner();
        inner
            .written
            .iter()
            .filter(|(log, written)| **written >= self.options.snapshot_every && !inner.unknown.contains_key(*log))
            .map(|(log, _)| log.clone())
            .collect()
    }

    /// Takes a snapshot of `name`'s state: see the module documentation. None when the log holds
    /// nothing yet, the newest snapshot already holds the state, or the log has an entry of a kind
    /// this build does not know.
    pub fn snapshot(&self, name: &str) -> Result<Option<SnapshotInfo>, DurableError> {
        // Taken between two writes: commits apply under the same lock.
        let (position, parts) = {
            let mut inner = self.inner();
            if let Some(reason) = &inner.diverged {
                return Err(DurableError::Diverged(reason.clone()));
            }
            if inner.unknown.contains_key(name) {
                return Ok(None);
            }
            let position = inner.state.position(name)?;
            let parts = inner.state.snapshot(name)?;
            inner.written.insert(name.to_owned(), 0);
            (position, parts)
        };
        let saved = save_snapshot(&self.log, name, position, parts, (self.clock)(), self.options.keep, &self.scratch)?;
        Ok(saved.map(|saved| saved.info))
    }

    /// Deletes the documents neither an entry, the state nor a kept snapshot names. Every kept
    /// snapshot can be started from, so each keeps what it names; while one of them cannot be read
    /// whole ([`snapshot_documents`]), none is deleted.
    pub fn collect_documents(&self) -> Result<usize, DurableError> {
        let unlinked = self.log.unlinked_documents()?;
        let Some(mut named) = snapshot_documents(&self.log, &self.scratch)? else { return Ok(0) };
        for info in self.log.logs()? {
            named.extend(self.inner().state.documents(&info.name)?);
        }
        Ok(self.log.remove_documents(unlinked.into_iter().filter(|hash| !named.contains(hash)).collect())?)
    }

    /// The state, once every write is done.
    pub fn into_state(self) -> S {
        self.inner.into_inner().unwrap_or_else(PoisonError::into_inner).state
    }
}

/// Starts `info`'s log: its newest usable snapshot, then the entries after it. Returns how it
/// started and the bytes of entries applied after the snapshot.
fn start<L: EntryLog, S: EngineState>(
    log: &L,
    state: &mut S,
    info: &LogInfo,
    page: PageLimit,
    changes: &mut BTreeMap<u64, ChangeHeader>,
) -> Result<(Started, u64), DurableError> {
    let name = info.name.as_str();
    let mut started = Started { log: name.to_owned(), snapshot: None, refused: Vec::new(), unknown: BTreeSet::new() };
    // Entries are removed only once every kept snapshot is past them, so any kept snapshot is a
    // start: the entries after it are all there.
    for snapshot in log.snapshots(name)? {
        let restored = log
            .load_snapshot(name, snapshot.position)
            .map_err(|error| error.to_string())
            .and_then(|saved| state.restore(name, saved.info.position, &saved.parts, log).map_err(|error| error.to_string()));
        match restored {
            Ok(()) => {
                started.snapshot = Some(snapshot.position);
                break;
            }
            Err(reason) => started.refused.push((snapshot.position, reason)),
        }
    }
    if started.snapshot.is_none() {
        let first = first_entry(log, name)?;
        let whole = info.floor == 0 && first.map_or(started.refused.is_empty(), |first| first == 1);
        if !whole {
            let mut reason = match first {
                Some(first) => format!(
                    "it has no usable snapshot, and its entries do not go back to its beginning (floor {}, first entry at {first})",
                    info.floor
                ),
                None => format!("it has no usable snapshot and no entries (floor {})", info.floor),
            };
            for (position, refused) in &started.refused {
                reason.push_str(&format!("; the snapshot at {position} was refused: {refused}"));
            }
            return Err(DurableError::Start { log: name.to_owned(), reason });
        }
    }
    let bytes = follow(log, state, page, &mut started, changes)?;
    Ok((started, bytes))
}

/// The position of the first entry `name`'s log holds.
fn first_entry<L: EntryLog>(log: &L, name: &str) -> Result<Option<u64>, LogError> {
    Ok(log.read(name, 1, PageLimit { entries: 1, bytes: 1 })?.entries.first().map(Logged::position))
}

/// Applies to `state` everything `log` still holds, the long way: every entry from the first where
/// a log goes back to its beginning, and else the oldest snapshot kept and every entry after it,
/// which is all a log begun from a snapshot has. What a start from the newest snapshot must equal.
/// It says which each log was.
pub fn replay_logs<L: EntryLog, S: EngineState>(log: &L, state: &mut S, page: PageLimit) -> Result<Vec<Started>, DurableError> {
    let mut replayed = Vec::new();
    for info in log.logs()? {
        let mut started = Started { log: info.name.clone(), snapshot: None, refused: Vec::new(), unknown: BTreeSet::new() };
        if info.floor > 0 || first_entry(log, &info.name)?.is_some_and(|first| first > 1) {
            if let Some(oldest) = log.snapshots(&info.name)?.last() {
                let saved = log.load_snapshot(&info.name, oldest.position)?;
                state.restore(&info.name, oldest.position, &saved.parts, log)?;
                started.snapshot = Some(oldest.position);
            }
        }
        follow(log, state, page, &mut started, &mut BTreeMap::new())?;
        replayed.push(started);
    }
    Ok(replayed)
}

/// Applies `started`'s log after what `state` holds of it: the bytes of entries applied.
fn follow<L: EntryLog, S: EngineState>(
    log: &L,
    state: &mut S,
    page: PageLimit,
    started: &mut Started,
    changes: &mut BTreeMap<u64, ChangeHeader>,
) -> Result<u64, DurableError> {
    let name = started.log.clone();
    let name = name.as_str();
    let mut from = state.position(name)? + 1;
    let mut bytes = 0;
    loop {
        let read = log.read(name, from, page)?;
        for logged in &read.entries {
            let entry = match state.needs_documents() && !logged.documents.is_empty() {
                true => {
                    let documents = log.documents(&logged.documents)?;
                    logged.with_documents(&documents).ok_or_else(|| DurableError::Start {
                        log: name.to_owned(),
                        reason: format!("a document of the entry at {} is missing", logged.position()),
                    })?
                }
                false => logged.entry.clone(),
            };
            let change = match &entry {
                Entry::Change(change) => {
                    remember(changes, change);
                    None
                }
                Entry::Event(event) => change_of(log, changes, name, event.change)?,
            };
            if let Some((kind, _)) = entry.record().filter(|(kind, _)| !state.knows(kind)) {
                started.unknown.insert(kind.to_owned());
            }
            state.apply(&entry, change.as_ref()).map_err(|error| {
                let mut reason = error.to_string();
                for (position, refused) in &started.refused {
                    reason.push_str(&format!("; the snapshot at {position} was refused: {refused}"));
                }
                DurableError::Start { log: name.to_owned(), reason }
            })?;
            bytes += encoded_len(&entry);
        }
        if read.end || read.entries.is_empty() {
            break;
        }
        from = read.next;
    }
    Ok(bytes)
}
