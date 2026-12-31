//! Whole-home snapshot/tail protocol. The handler owns no listener or clock: a transport
//! supplies a sink and the home's time. Each emitted CBOR frame is bounded by LOG_LIMITS.
//! A snapshot is read of the store as of one commit; consumers install it in one write.
//! A failed/disconnected sink rolls back its uncommitted snapshot. No replica runs machines.

//! See the [implementation choice](https://github.com/flotilla-org/flotilla/blob/main/docs/implementation-choices/change-stream.md).

use flotilla_schema::{
    engine::{Entry, Logged},
    ChangeHeader, Event, Identity, KindCode, Timestamp, LOG_LIMITS,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, PoisonError, RwLock, Weak},
};

use crate::{
    line::Core, record::NeedsReceipts, CarriedEdges, Snapshot, Store, StoreError, StoreHandle, StoreOptions, StreamResourceLimit, Write,
    MAX_PAGE,
};

/// Local gate input. Missing metadata means zero/epoch, never proof of freshness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watermark {
    pub home_seq: u64,
    pub applied_through: Timestamp,
}

impl Watermark {
    pub const ZERO: Self = Self { home_seq: 0, applied_through: Timestamp::ZERO };
}

/// ADR 0063 frame. All identities/rows carry strings, never a database's interned IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value")]
pub enum Frame {
    /// Producer failure, preserved across transports without committing a round.
    Failure {
        message: String,
    },
    Read {
        home: String,
        value: Option<Snapshot>,
        served_at: Timestamp,
    },
    Begin {
        home: String,
        home_seq: u64,
    },
    /// One complete resource, including child rows and referenced objects.
    Resource(Snapshot),
    /// Only resources exceeding a frame use row chunks, assembled before restore().
    ResourceChunk {
        value: Snapshot,
        last: bool,
    },
    Tombstone {
        identity: Identity,
        home_seq: u64,
    },
    End {
        home: String,
        home_seq: u64,
    },
    Change(Box<Event>),
    /// A change of the home (#4024), sent before any entry naming it. One whose sequence is the
    /// next of the home's advances the cursor as an entry does; one before the cursor (opened
    /// before a snapshot cut, and written into after it) is recorded and moves nothing.
    Reason(Box<ChangeHeader>),
    /// The round's end.
    Keepalive {
        home: String,
        watermark: Watermark,
    },
}

impl Frame {
    pub fn encode(&self) -> Result<Vec<u8>, StoreError> {
        FRAMING.encode(self).map_err(|error| StoreError::Stream(error.to_string()))
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, StoreError> {
        FRAMING.decode(bytes).map_err(|error| StoreError::Stream(error.to_string()))
    }
}

/// One bounded-delivery round of a standing home stream. The transport repeats from the
/// returned cursor, at its idle cadence, so idle rounds still emit a timed keepalive.
/// `None`, a cursor below the expunge floor, or one ahead of a reset home installs a fresh snapshot before tailing.
/// The sink is a backpressure boundary: an error stops delivery; no unbounded queue is built.
pub fn serve(
    source: &mut Store,
    after: Option<u64>,
    now: Timestamp,
    send: impl FnMut(&[u8]) -> Result<(), StoreError>,
) -> Result<u64, StoreError> {
    serve_round(source, now, after, send).map(|round| round.watermark)
}

/// Whether `home`'s sequence continues right after `after` in this store: its next entry or
/// change is `after + 1`. A store that holds another home from a snapshot holds none of its
/// sequence before the cut, so a cursor there is served a snapshot, not a tail with a gap.
pub fn continues(read: &mut impl crate::LogReads, home: &str, after: u64, last: u64) -> Result<bool, StoreError> {
    if after == last {
        return Ok(true);
    }
    let next = after.saturating_add(1);
    if read.changes_since(home, after, 1)?.first().is_some_and(|event| event.home_seq == next) {
        return Ok(true);
    }
    Ok(!read.change_seqs(home, after, next.saturating_add(1))?.is_empty())
}

/// Whether `home`'s sequence moved from `after` to `last` by changes that wrote no entry, each held
/// here: nothing it holds changed. False for a gap between them, which `append` accepts; a cursor
/// behind a snapshot is below the resume floor, which the caller checks.
pub fn wrote_nothing(read: &mut impl crate::LogReads, home: &str, after: u64, last: u64) -> Result<bool, StoreError> {
    Ok(read.change_seqs(home, after, last.saturating_add(1))?.len() as u64 == last.saturating_sub(after))
}

/// One round of `source`'s own log, its keepalive saying the home was heard at `now`. It reads the
/// entries after the cursor alone, or every record for a snapshot, of the store as of when it
/// began; it holds nothing the writer waits for.
fn serve_round(
    source: &mut Store,
    now: Timestamp,
    after: Option<u64>,
    mut send: impl FnMut(&[u8]) -> Result<(), StoreError>,
) -> Result<ServedRound, StoreError> {
    let home = source.home().to_owned();
    let kinds: Vec<_> = source.kinds().iter().map(|set| set.code).collect();
    let mut read = source.read()?;
    let floor = read.resume_floor(&home)?;
    let last = read.last_sequence(&home)?;
    let mut emit = |frame: Frame| send(&frame.encode()?);
    let mut entries = Vec::new();
    let after = match after.filter(|seq| *seq >= floor && *seq <= last) {
        Some(seq) => {
            entries = read.entries_after(&home, seq, MAX_PAGE)?;
            let continues = seq == last || entries.first().is_some_and(|logged| logged.position() == seq + 1);
            continues.then_some(seq)
        }
        None => None,
    };
    let mut cursor = match after {
        Some(cursor) => cursor,
        None => {
            emit(Frame::Begin { home: home.clone(), home_seq: last })?;
            for kind in kinds {
                let mut after_id = None;
                loop {
                    let ids = read.identity_page(&home, kind, after_id, MAX_PAGE)?;
                    if ids.is_empty() {
                        break;
                    }
                    for id in &ids {
                        if let Some(snapshot) = read.load_snapshot(*id)? {
                            send_resource(snapshot, &mut send)?;
                        } else {
                            let (identity, home_seq) =
                                read.identity(*id)?.ok_or_else(|| StoreError::Stream("missing snapshot identity".into()))?;
                            send(&Frame::Tombstone { identity, home_seq }.encode()?)?;
                        }
                    }
                    after_id = ids.last().copied();
                }
            }
            send(&Frame::End { home: home.clone(), home_seq: last }.encode()?)?;
            entries.clear();
            last
        }
    };
    let mut emit = |frame: Frame| send(&frame.encode()?);
    // Changes take sequences as entries do, so the tail is every change and entry after the
    // cursor in sequence order; an entry's change opened before the cursor (before a snapshot's
    // cut) is sent ahead of it too, once per round.
    let began = cursor;
    let mut sent = std::collections::BTreeSet::new();
    while let Some(through) = entries.last().map(Logged::position) {
        for logged in read.whole(std::mem::take(&mut entries))? {
            match logged {
                Entry::Change(change) => emit(Frame::Reason(Box::new(change)))?,
                Entry::Event(event) => {
                    if event.change <= began && sent.insert(event.change) {
                        let missing = || StoreError::Stream("missing change".into());
                        let change = read.change(&home, event.change)?.ok_or_else(missing)?;
                        emit(Frame::Reason(Box::new(change)))?;
                    }
                    emit(Frame::Change(Box::new(event)))?;
                }
            }
        }
        cursor = through;
        entries = read.entries_after(&home, cursor, MAX_PAGE)?;
    }
    emit(Frame::Keepalive { home: home.clone(), watermark: Watermark { home_seq: cursor, applied_through: now } })?;
    Ok(ServedRound { watermark: cursor, snapshot: after.is_none() })
}

/// Ordinary resources take one frame. Append-only resources can outgrow the wire bound;
/// split their already-loaded logical rows without a second SQL snapshot traversal.
fn send_resource(snapshot: Snapshot, send: &mut dyn FnMut(&[u8]) -> Result<(), StoreError>) -> Result<(), StoreError> {
    let frame = Frame::Resource(snapshot);
    match FRAMING.encode(&frame) {
        Ok(bytes) => return send(&bytes),
        Err(error) if matches!(error.kind(), flotilla_cbor::ErrorKind::MessageLimit | flotilla_cbor::ErrorKind::ElementLimit) => {}
        Err(error) => return Err(StoreError::Stream(error.to_string())),
    }
    let Frame::Resource(snapshot) = frame else { unreachable!() };
    // Preflight exceptional resources before emitting any chunks. Two passes bound
    // retained encoding memory to one row, while ordinary resources encode once.
    let mut bytes = 0usize;
    resource_chunks(&snapshot, &mut |chunk| {
        bytes = bytes.saturating_add(chunk.len());
        if bytes > MAX_RESOURCE_ASSEMBLY_BYTES {
            return Err(resource_limit(&snapshot, StreamResourceLimit::Assembly { bytes, limit: MAX_RESOURCE_ASSEMBLY_BYTES }));
        }
        Ok(())
    })?;
    resource_chunks(&snapshot, send)
}

fn resource_limit(snapshot: &Snapshot, reason: StreamResourceLimit) -> StoreError {
    StoreError::ResourceLimit {
        identity: Identity { kind: snapshot.kind, name: snapshot.name.clone(), home: snapshot.home.clone() },
        reason,
    }
}

fn resource_chunks(snapshot: &Snapshot, send: &mut dyn FnMut(&[u8]) -> Result<(), StoreError>) -> Result<(), StoreError> {
    let total: usize = snapshot.rows.tables.iter().map(Vec::len).sum();
    let mut sent = 0;
    for (table, rows) in snapshot.rows.tables.iter().enumerate() {
        for row in rows {
            let mut chunk = flotilla_schema::Rows::with_tables(snapshot.rows.tables.len());
            for value in row.key.iter().chain(&row.values) {
                if let flotilla_schema::Value::Object(hash) = value {
                    if let Some(bytes) = snapshot.rows.objects.get(hash) {
                        chunk.objects.insert(*hash, bytes.clone());
                    }
                }
            }
            chunk.tables[table].push(row.clone());
            sent += 1;
            let value = Snapshot {
                kind: snapshot.kind,
                name: snapshot.name.clone(),
                home: snapshot.home.clone(),
                version: snapshot.version,
                rows: chunk,
                cause: snapshot.cause.clone(),
                created_at: snapshot.created_at,
                made_by: snapshot.made_by.clone(),
                // The first chunk is the one the follower assembles the rest into.
                entries: if sent == 1 { snapshot.entries.clone() } else { Vec::new() },
                receipts: if sent == 1 { snapshot.receipts.clone() } else { Vec::new() },
                unread: snapshot.unread,
                tables: snapshot.tables.clone(),
            };
            let bytes = FRAMING.encode(&Frame::ResourceChunk { value, last: sent == total }).map_err(|error| {
                if matches!(error.kind(), flotilla_cbor::ErrorKind::MessageLimit | flotilla_cbor::ErrorKind::ElementLimit) {
                    resource_limit(snapshot, StreamResourceLimit::Row { limit: FRAMING.limits.max_message })
                } else {
                    StoreError::Stream(error.to_string())
                }
            })?;
            send(&bytes)?;
        }
    }
    Ok(())
}

/// What one committed delivery round installed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Received {
    /// The round installed a snapshot of the home.
    pub snapshot: bool,
    /// Log entries the round applied after the cursor; entries another round already applied are not counted.
    pub applied: u64,
}

/// Receiver for one home. Dropping it rolls back an incomplete snapshot. Each delivery round
/// commits state and sequence together; only an applied keepalive moves the time watermark. A
/// round with nothing but a keepalive writes nothing: the heard time is held in memory and persisted
/// only with a round that writes, so after a restart a home reads as heard no later than it was.
pub struct Follower<'a> {
    store: &'a mut Store,
}

impl<'a> Follower<'a> {
    /// Follows a home from the home itself.
    pub fn new(store: &'a mut Store) -> Self {
        Self { store }
    }
    pub fn receive(
        &mut self,
        home: &str,
        deliver: impl FnOnce(&mut dyn FnMut(&[u8]) -> Result<(), StoreError>) -> Result<(), StoreError>,
    ) -> Result<Received, StoreError> {
        let mut cursor = self.store.applied_watermark(home);
        let mut round = Some(RoundWrite::Idle(&mut *self.store));
        let mut received = Received::default();
        let mut snapshot = None;
        let mut chunks: Option<Snapshot> = None;
        let mut chunk_bytes = 0usize;
        let mut heard = false;
        deliver(&mut |bytes| {
            match Frame::decode(bytes)? {
                Frame::Failure { message } => return Err(StoreError::Stream(message)),
                Frame::Begin { home: from, home_seq } if from == home && snapshot.is_none() => {
                    writing(&mut round)?.reset_replica(home)?;
                    snapshot = Some(home_seq);
                    cursor.home_seq = 0;
                }
                Frame::Resource(value) if chunks.is_none() && value.home == home && snapshot.is_some_and(|cut| value.version <= cut) => {
                    writing(&mut round)?.restore(&value)?;
                }
                Frame::ResourceChunk { value, last } if value.home == home && snapshot.is_some_and(|cut| value.version <= cut) => {
                    chunk_bytes = chunk_bytes.saturating_add(bytes.len());
                    if chunk_bytes > MAX_RESOURCE_ASSEMBLY_BYTES {
                        return Err(StoreError::Stream("snapshot resource exceeds assembly limit".into()));
                    }
                    match &mut chunks {
                        None => chunks = Some(value),
                        Some(pending) => {
                            if pending.kind != value.kind
                                || pending.name != value.name
                                || pending.version != value.version
                                || pending.rows.tables.len() != value.rows.tables.len()
                                || pending.tables != value.tables
                            {
                                return Err(StoreError::Stream("snapshot chunks changed resource".into()));
                            }
                            for (rows, next) in pending.rows.tables.iter_mut().zip(value.rows.tables) {
                                rows.extend(next);
                            }
                            pending.rows.objects.extend(value.rows.objects);
                        }
                    }
                    if last {
                        writing(&mut round)?.restore(&chunks.take().expect("chunk resource"))?;
                        chunk_bytes = 0;
                    }
                }
                Frame::Tombstone { identity, home_seq }
                    if chunks.is_none() && identity.home == home && snapshot.is_some_and(|cut| home_seq <= cut) =>
                {
                    writing(&mut round)?.restore_identity(&identity, home_seq)?;
                }
                Frame::End { home: from, home_seq } if chunks.is_none() && from == home && snapshot == Some(home_seq) => {
                    let write = writing(&mut round)?;
                    write.finish_snapshot(home, home_seq)?;
                    cursor.home_seq = home_seq;
                    write.advance_watermark(home, cursor)?;
                    snapshot = None;
                    received.snapshot = true;
                }
                Frame::Reason(change) if change.home == home && snapshot.is_none() => {
                    // The next sequence, or a change at or before the cursor re-sent ahead of an
                    // entry naming it; anything later skips part of the home's prefix.
                    if change.seq > cursor.home_seq + 1 {
                        return Err(StoreError::Stream("tail is not the next home prefix".into()));
                    }
                    let write = writing(&mut round)?;
                    write.record_change(&change)?;
                    if change.seq == cursor.home_seq + 1 {
                        cursor.home_seq = change.seq;
                        write.advance_watermark(home, cursor)?;
                    }
                }
                Frame::Change(event) if event.home == home && snapshot.is_none() => {
                    // Another round for this home (through another peer) already applied it.
                    if event.home_seq <= cursor.home_seq {
                        return Ok(());
                    }
                    if event.home_seq != cursor.home_seq + 1 {
                        return Err(StoreError::Stream("tail is not the next home prefix".into()));
                    }
                    let write = writing(&mut round)?;
                    write.apply(&event)?;
                    cursor.home_seq = event.home_seq;
                    write.advance_watermark(home, cursor)?;
                    received.applied += 1;
                }
                // At or behind the cursor: another round may have gone further meanwhile. It
                // moves only the heard time, settled once the round is in.
                Frame::Keepalive { home: from, watermark }
                    if from == home && snapshot.is_none() && watermark.home_seq <= cursor.home_seq =>
                {
                    cursor.applied_through = cursor.applied_through.max(watermark.applied_through);
                    heard = true;
                }
                _ => return Err(StoreError::Stream("frame does not belong to this stream phase or home".into())),
            }
            Ok(())
        })?;
        if snapshot.is_some() {
            return Err(StoreError::Stream("snapshot ended before its cut was installed".into()));
        }
        match round {
            Some(RoundWrite::Writing(mut write)) => {
                if heard {
                    write.advance_watermark(home, cursor)?;
                }
                (*write).commit()?;
            }
            // Nothing to write: a keepalive is heard in memory only, unless the home is not held
            // here yet, which its first watermark row records.
            Some(RoundWrite::Idle(store)) => {
                if heard && !store.hear(home, cursor) {
                    let mut write = store.write()?;
                    write.advance_watermark(home, cursor)?;
                    write.commit()?;
                }
            }
            None => return Err(StoreError::Stream("the round's write could not begin".into())),
        }
        Ok(received)
    }
}

/// A delivery round's write, begun only once a frame has something to write.
enum RoundWrite<'s> {
    Idle(&'s mut Store),
    Writing(Box<Write<'s>>),
}

/// The round's write, begun now if it has not been; none after a write failed to begin.
fn writing<'w, 's>(round: &'w mut Option<RoundWrite<'s>>) -> Result<&'w mut Write<'s>, StoreError> {
    *round = match round.take() {
        Some(RoundWrite::Idle(store)) => Some(RoundWrite::Writing(Box::new(store.write()?))),
        other => other,
    };
    match round {
        Some(RoundWrite::Writing(write)) => Ok(&mut **write),
        _ => Err(StoreError::Stream("the round's write could not begin".into())),
    }
}

/// Point-read result. Remote age is measured against the home time that served it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadResult {
    pub value: Option<Snapshot>,
    pub remote: bool,
    pub age_micros: i64,
}

impl flotilla_cbor::Message for Frame {
    const TYPES: &'static [&'static str] =
        &["Failure", "Read", "Begin", "Resource", "ResourceChunk", "Tombstone", "End", "Change", "Reason", "Keepalive"];
}

/// Bounded exceptional resource assembly, well above WORKLOAD.md's 100 KiB convoy width.
/// A resource crossing this boundary needs retention or an incremental restore design.
pub const MAX_RESOURCE_ASSEMBLY_BYTES: usize = 64 * 1024 * 1024;

pub const PATH: &str = "/apis/flotilla.work/v1/change-stream";
pub const RECORD_PATH: &str = "/apis/flotilla.work/v1/record";
pub const HEADER_LEN: usize = flotilla_cbor::HEADER_LEN;
// Leave envelope room around a maximum-sized stored Event; nesting it must not make a
// valid log entry unstreamable. Byte-string and element bounds remain the log profile's.
pub const FRAMING: flotilla_cbor::Framing = flotilla_cbor::Framing::new(
    *b"FLOTLOG1",
    flotilla_cbor::Limits { max_message: LOG_LIMITS.max_message + 1024, max_depth: LOG_LIMITS.max_depth + 4, ..LOG_LIMITS },
);

pub(crate) type Watermarks = Arc<RwLock<HashMap<String, Watermark>>>;
pub(crate) type Positions = Arc<RwLock<HashMap<String, u64>>>;

pub(crate) fn watermark(marks: &Watermarks, home: &str) -> Watermark {
    marks.read().unwrap_or_else(PoisonError::into_inner).get(home).copied().unwrap_or(Watermark::ZERO)
}

/// Listener-independent store service. The daemon's HTTP adapter supplies the transport and
/// injected home time. All production writes, gates and followers share this same store.
pub struct Service {
    store: Arc<StoreHandle>,
    serve_observer: OnceLock<Arc<ServeObserver>>,
}
/// A completed serving round. Tail success does not prove snapshot servability.
pub struct ServedRound {
    pub watermark: u64,
    pub snapshot: bool,
}

/// Called after a follower commits another home's entries, with the kinds they are of; listeners
/// must not block.
pub type AppliedListener = dyn Fn(&std::collections::BTreeSet<KindCode>) + Send + Sync;
pub type AppliedListeners = Arc<std::sync::RwLock<Vec<Arc<AppliedListener>>>>;

/// Called after each committed write, local or applied from another home, with what it changed;
/// listeners must not block. A listener held only weakly here lapses when its owner drops it.
pub type CommitListener = dyn Fn(&Committed<'_>) + Send + Sync;

/// What one commit changed, so a listener wakes only for commits that concern it.
pub struct Committed<'a> {
    /// The kinds of the resources it wrote, applied or restored.
    pub kinds: &'a std::collections::BTreeSet<KindCode>,
    /// The homes whose sequence it moved.
    pub homes: &'a std::collections::BTreeSet<String>,
    /// The homes whose watermark it moved: a keepalive moves only this.
    pub heard: &'a std::collections::BTreeSet<String>,
    /// A home's state moved without entries to read (a snapshot cut, a replica reset), or a home
    /// is newly held here: every follower looks.
    pub rescan: bool,
}

impl Committed<'_> {
    /// Whether a follower of `kinds` has anything to read.
    pub fn touches(&self, kinds: &std::collections::BTreeSet<KindCode>) -> bool {
        self.rescan || !self.kinds.is_disjoint(kinds)
    }

    /// Whether `home`'s sequence moved, or a follower must look anyway.
    pub fn moved(&self, home: &str) -> bool {
        self.rescan || self.homes.contains(home)
    }
}

/// The store's committed writes, told to each listener, so a reader holding a round open or
/// following the log wakes when one lands, without holding a thread.
#[derive(Default)]
pub struct CommitSignal {
    listeners: Mutex<Vec<Weak<CommitListener>>>,
}
pub(crate) type Commits = Arc<CommitSignal>;

impl CommitSignal {
    pub(crate) fn committed(&self, committed: &Committed<'_>) {
        tell(&self.listeners, committed);
    }

    pub(crate) fn listen(&self, listener: Weak<CommitListener>) {
        add(&self.listeners, listener);
    }
}

fn tell(listeners: &Mutex<Vec<Weak<CommitListener>>>, committed: &Committed<'_>) {
    let mut listeners = listeners.lock().unwrap_or_else(PoisonError::into_inner);
    listeners.retain(|listener| match listener.upgrade() {
        Some(listener) => {
            listener(committed);
            true
        }
        None => false,
    });
}

/// Called with a home this store heard from without a write (a keepalive alone moves only the
/// heard time, held in memory); listeners must not block. A round that writes tells its heard time
/// with its commit instead, as [`Committed::heard`].
pub type HeardListener = dyn Fn(&str) + Send + Sync;

/// The homes heard from without a write, told to each listener.
#[derive(Default)]
pub struct HeardSignal {
    listeners: Mutex<Vec<Weak<HeardListener>>>,
}
pub(crate) type Heards = Arc<HeardSignal>;

impl HeardSignal {
    pub(crate) fn heard(&self, home: &str) {
        let mut listeners = self.listeners.lock().unwrap_or_else(PoisonError::into_inner);
        listeners.retain(|listener| match listener.upgrade() {
            Some(listener) => {
                listener(home);
                true
            }
            None => false,
        });
    }

    pub(crate) fn listen(&self, listener: Weak<HeardListener>) {
        add(&self.listeners, listener);
    }
}

/// Adds `listener` in place of those gone: a home that hears from no other tells none of them, so
/// they are not found gone there.
fn add<L: ?Sized>(listeners: &Mutex<Vec<Weak<L>>>, listener: Weak<L>) {
    let mut listeners = listeners.lock().unwrap_or_else(PoisonError::into_inner);
    listeners.retain(|listener| listener.strong_count() > 0);
    listeners.push(listener);
}

/// Synchronous observation after a serving attempt; callbacks must not block.
pub type ServeObserver = dyn Fn(&Result<ServedRound, StoreError>) + Send + Sync;

impl Service {
    fn core(&self) -> &Arc<Core> {
        self.store.core()
    }
    pub fn observe_serving(&self, observer: Arc<ServeObserver>) -> Result<(), String> {
        self.serve_observer.set(observer).map_err(|_| "stream observer already installed".into())
    }
    /// Calls `listener` after each commit that applies another home's entries here, with the kinds
    /// they are of.
    pub fn on_applied(&self, listener: Arc<AppliedListener>) {
        self.core().applied.write().unwrap_or_else(PoisonError::into_inner).push(listener);
    }
    /// Gates read committed progress independently of writers and network delivery.
    pub fn watermark(&self, home: &str) -> Result<Watermark, StoreError> {
        Ok(watermark(&self.core().watermarks, home))
    }
    /// Calls `listener` after each commit to this store, while the caller keeps it alive.
    pub fn on_commit(&self, listener: Weak<CommitListener>) {
        self.store.on_commit(listener);
    }
    /// Calls `listener` with each home heard from without a write, while the caller keeps it
    /// alive: with [`Service::on_commit`]'s [`Committed::heard`], every time a home is heard from.
    pub fn on_heard(&self, listener: Weak<HeardListener>) {
        self.core().heards.listen(listener);
    }
    /// Whether a complete round has committed, including an empty snapshot at zero.
    pub fn has_watermark(&self, home: &str) -> bool {
        self.core().watermarks.read().unwrap_or_else(PoisonError::into_inner).contains_key(home)
    }
    /// The home this store writes as.
    pub fn home(&self) -> &str {
        self.store.home()
    }
    /// This home and every home whose stream this store has applied, sorted.
    pub fn homes(&self) -> Vec<String> {
        self.store.homes()
    }
    /// `op` on the store, to read: it waits for no writer, and sees every commit reported done
    /// before it began. Only synchronous local work belongs here.
    pub fn with_reader<T>(&self, op: impl FnOnce(&mut Store) -> Result<T, StoreError>) -> Result<T, StoreError> {
        op(&mut *self.store.reader()?)
    }
    /// `op` holding the turn to write. Only synchronous local work belongs here; never wait on a
    /// network inside this closure.
    pub fn with_store<T>(&self, op: impl FnOnce(&mut Store) -> Result<T, StoreError>) -> Result<T, StoreError> {
        op(&mut self.store.lock().unwrap_or_else(PoisonError::into_inner))
    }
    /// The store's shared handle, for engine logs that write as the service's followers do (#3317).
    pub fn store(&self) -> Arc<StoreHandle> {
        Arc::clone(&self.store)
    }
    pub fn open(path: &std::path::Path, home: &str, kinds: flotilla_schema::KindRegistry) -> Result<Self, StoreError> {
        Self::open_with(path, home, kinds, StoreOptions::default())
    }
    /// [`Service::open`], keeping its snapshots and its log's file as `options` says.
    pub fn open_with(
        path: &std::path::Path,
        home: &str,
        kinds: flotilla_schema::KindRegistry,
        options: StoreOptions,
    ) -> Result<Self, StoreError> {
        Ok(Self::over(Store::open_with(path, home, kinds, options)?))
    }
    /// The service of an opened store.
    pub fn over(store: Store) -> Self {
        Self { store: Arc::new(StoreHandle::new(store)), serve_observer: OnceLock::new() }
    }
    /// What the writer's write-ahead log checkpoints have found: the log's frames, those a reader
    /// kept the last checkpoint from copying back, and the checkpoints that completed or starved.
    pub fn wal(&self) -> crate::WalReading {
        self.core().log.checkpoints().reading()
    }
    /// From now on each snapshot of a resource of `kind` this service sends or reads carries the
    /// newest entry of each edge `edges` names for it: see [`Store::carry`].
    pub fn carry(&self, kind: KindCode, edges: Arc<CarriedEdges>) {
        self.core().carriers.write().unwrap_or_else(PoisonError::into_inner).edges.insert(kind, edges);
    }
    /// From now on each snapshot of a resource of `kind` this service sends or reads carries the
    /// entries it wrote about others ([`Snapshot::receipts`]): every one about another home's
    /// record, which that home may not have acted on, and those about a record of its own home that
    /// `needed` says still needs them.
    pub fn carry_receipts(&self, kind: KindCode, needed: Arc<NeedsReceipts>) {
        self.core().carriers.write().unwrap_or_else(PoisonError::into_inner).receipts.insert(kind, needed);
    }
    /// The highest sequence of `home` this store holds; 0 when none.
    pub fn last_sequence(&self, home: &str) -> Result<u64, StoreError> {
        Ok(self.store.position(home))
    }
    /// One round of this store's own log after `after`, heard at `now`. A slow peer holds the
    /// state as it was when the round began, and nothing a writer or a checkpoint waits for.
    pub fn serve(&self, after: Option<u64>, now: Timestamp, sink: impl FnMut(&[u8]) -> Result<(), StoreError>) -> Result<u64, StoreError> {
        let result = serve_round(&mut Store::over(Arc::clone(self.core())), now, after, sink);
        if let Some(observer) = self.serve_observer.get() {
            observer(&result);
        }
        result.map(|round| round.watermark)
    }
    pub fn query(&self, kind: KindCode, name: &str, now: Timestamp) -> Result<Vec<u8>, StoreError> {
        let mut store = Store::over(Arc::clone(self.core()));
        let mut read = store.read()?;
        let value = read.resolve(kind, name, self.home())?.map(|id| read.load_snapshot(id)).transpose()?.flatten();
        Frame::Read { home: self.home().to_owned(), value, served_at: now }.encode()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flotilla_schema::{KindCode, KindRegistry, Row, Rows, Value};

    fn snapshot(value: Value) -> Snapshot {
        let mut rows = Rows::with_tables(1);
        rows.tables[0].push(Row { key: Vec::new(), values: vec![value] });
        Snapshot {
            kind: KindCode::new("test"),
            name: "resource".into(),
            home: "home".into(),
            version: 0,
            rows,
            cause: None,
            created_at: None,
            made_by: flotilla_schema::By::Nobody,
            entries: Vec::new(),
            receipts: Vec::new(),
            unread: false,
            tables: Vec::new(),
        }
    }

    // Behaviour: a listener gone is let go of at the next one's coming, though none is ever told.
    #[test]
    fn listeners_gone_are_let_go_of() {
        let signal = HeardSignal::default();
        let kept: Arc<HeardListener> = Arc::new(|_| {});
        signal.listen(Arc::downgrade(&kept));
        for _ in 0..100 {
            let passing: Arc<HeardListener> = Arc::new(|_| {});
            signal.listen(Arc::downgrade(&passing));
        }
        assert_eq!(signal.listeners.lock().unwrap().len(), 2, "the one kept, and the last");
    }

    // Splitting rows cannot repair an invalid byte string. Refuse before sending even
    // a valid root chunk, so only aggregate message/element size triggers chunking.
    #[test]
    fn non_size_encoding_error_does_not_start_chunk_delivery() {
        let mut value = snapshot(Value::Text("root".into()));
        value.rows.tables.push(vec![Row { key: vec![Value::Int(0)], values: vec![Value::Blob(vec![0; LOG_LIMITS.max_byte_string + 1])] }]);
        let mut sent = 0;
        let error = send_resource(value, &mut |_| {
            sent += 1;
            Ok(())
        })
        .unwrap_err();
        assert!(error.to_string().contains("byte-string-limit"));
        assert_eq!(sent, 0);
    }

    // An unservable resource is rejected before chunk delivery, naming its identity.
    // Exercise both a single wide row and many individually encodable rows.
    #[test]
    fn sender_refuses_unservable_resources_before_delivery() {
        for (rows, width) in [(1, 17), (65, 1)] {
            let mut value = snapshot(Value::Text("root".into()));
            value.rows.tables.push(
                (0..rows)
                    .map(|key| Row {
                        key: vec![Value::Int(key)],
                        values: (0..width).map(|_| Value::Text("x".repeat(1024 * 1024))).collect(),
                    })
                    .collect(),
            );
            let mut sent = 0;
            let error = send_resource(value, &mut |_| {
                sent += 1;
                Ok(())
            })
            .unwrap_err();
            assert!(error.to_string().contains("home/test/resource"), "{error}");
            assert!(matches!(error, StoreError::ResourceLimit { reason: StreamResourceLimit::Row { .. }, .. }) == (rows == 1));
            assert!(matches!(error, StoreError::ResourceLimit { .. }));
            assert_eq!(sent, 0);
        }
    }

    // A peer cannot grow an unfinished resource indefinitely. Crossing the byte budget
    // rejects the whole transaction and leaves its committed watermark unchanged.
    #[test]
    fn unfinished_chunks_cannot_exceed_resource_assembly_budget() {
        let mut store = Store::in_memory("replica", KindRegistry::new()).unwrap();
        let begin = Frame::Begin { home: "home".into(), home_seq: 0 }.encode().unwrap();
        let chunk = Frame::ResourceChunk { value: snapshot(Value::Text("x".repeat(1024 * 1024))), last: false }.encode().unwrap();
        let error = Follower::new(&mut store)
            .receive("home", |sink| {
                sink(&begin)?;
                for _ in 0..128 {
                    sink(&chunk)?;
                }
                Ok(())
            })
            .unwrap_err();
        assert!(error.to_string().contains("resource exceeds assembly limit"));
        assert_eq!(store.applied_watermark("home"), Watermark::ZERO);
    }
}
