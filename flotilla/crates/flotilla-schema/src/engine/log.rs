//! The log interface: numbered entries per log, snapshots and documents.

use std::{
    collections::BTreeMap,
    fmt,
    fs::File,
    io::{self, BufWriter, Read, Seek, Write},
    sync::{Arc, Weak},
};

use crate::{
    engine::snapshot::{PartDigest, PartSink},
    event::{Cause, ChangeHeader, Event},
    time::Timestamp,
    value::{Hash, Identity, KindCode},
};

/// What an entry is: the `what` its log stores beside it, which a reader skips by without
/// decoding the body (to the expunges, say) and a person reads with `sqlite3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum What {
    Change,
    Create,
    Edit,
    Edge,
    Delete,
    Expunge,
}

impl What {
    pub const ALL: [What; 6] = [What::Change, What::Create, What::Edit, What::Edge, What::Delete, What::Expunge];

    pub fn name(self) -> &'static str {
        match self {
            What::Change => "change",
            What::Create => "create",
            What::Edit => "edit",
            What::Edge => "edge",
            What::Delete => "delete",
            What::Expunge => "expunge",
        }
    }

    pub fn parse(text: &str) -> Option<What> {
        What::ALL.into_iter().find(|what| what.name() == text)
    }

    fn of(cause: &Cause) -> What {
        match cause {
            Cause::Create => What::Create,
            Cause::Edit => What::Edit,
            Cause::Edge { .. } => What::Edge,
            Cause::Delete => What::Delete,
            Cause::Expunge => What::Expunge,
        }
    }
}

impl fmt::Display for What {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One position of a log: a change, or an event about one record, in the form hosts already send
/// each other.
// Most entries are events: boxing them would allocate once more for nearly every entry.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Change(ChangeHeader),
    Event(Event),
}

impl Entry {
    /// The log it belongs to: its home.
    pub fn log(&self) -> &str {
        match self {
            Entry::Change(change) => &change.home,
            Entry::Event(event) => &event.home,
        }
    }

    pub fn position(&self) -> u64 {
        match self {
            Entry::Change(change) => change.seq,
            Entry::Event(event) => event.home_seq,
        }
    }

    pub fn what(&self) -> What {
        match self {
            Entry::Change(_) => What::Change,
            Entry::Event(event) => What::of(&event.cause),
        }
    }

    /// The record an event is about, as its kind's code and its name; none for a change.
    pub fn record(&self) -> Option<(&str, &str)> {
        match self {
            Entry::Change(_) => None,
            Entry::Event(event) => Some((event.kind.as_str(), &event.name)),
        }
    }

    /// An edge's master, as [`about_text`] writes it.
    pub fn about(&self) -> Option<String> {
        match self {
            Entry::Event(event @ Event { cause: Cause::Edge { .. }, .. }) => event.about.as_ref().map(about_text),
            _ => None,
        }
    }

    /// The documents the entry carries, by hash: an event's objects.
    pub fn documents(&self) -> impl Iterator<Item = (&Hash, &Vec<u8>)> {
        let objects = match self {
            Entry::Change(_) => None,
            Entry::Event(event) => Some(&event.effect.objects),
        };
        objects.into_iter().flatten()
    }

    /// The entry with its documents left out, as a log stores its body.
    pub fn without_documents(&self) -> Entry {
        match self {
            Entry::Change(change) => Entry::Change(change.clone()),
            Entry::Event(event) => {
                let mut event = event.clone();
                event.effect.objects.clear();
                Entry::Event(event)
            }
        }
    }
}

/// A master as the log's `about` holds it: `kind:name@home`, as today's store reads it.
pub fn about_text(identity: &Identity) -> String {
    format!("{}:{}@{}", identity.kind, identity.name, identity.home)
}

/// Entries appended to one log in one write. `expected` is the log's next position as the writer
/// read it, and every entry's position is at or after it, in increasing order: a log that has moved
/// since refuses the batch. `term` is the writer's; a log refuses a term older than one it has
/// taken since it opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    pub log: String,
    pub expected: u64,
    pub term: u64,
    pub entries: Vec<Entry>,
}

/// An entry as its log holds it: its documents left out (an event's objects are empty) and named
/// here by hash, read with [`EntryLog::documents`] when they are needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logged {
    pub entry: Entry,
    pub documents: Vec<Hash>,
}

impl Logged {
    pub fn position(&self) -> u64 {
        self.entry.position()
    }

    /// The entry with the documents it named put back from `documents`: what a follower is sent.
    /// `None` when one is missing.
    pub fn with_documents(&self, documents: &BTreeMap<Hash, Vec<u8>>) -> Option<Entry> {
        let mut entry = self.entry.clone();
        if let Entry::Event(event) = &mut entry {
            for hash in &self.documents {
                event.effect.objects.insert(*hash, documents.get(hash)?.clone());
            }
        }
        Some(entry)
    }
}

/// How much one read returns: at most `entries` entries, and no more once `bytes` of bodies are
/// read (always at least one entry).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageLimit {
    pub entries: u32,
    pub bytes: usize,
}

impl Default for PageLimit {
    fn default() -> Self {
        Self { entries: 256, bytes: 4 * 1024 * 1024 }
    }
}

/// One page of a log, read in a read of its own that has ended by the time it returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub entries: Vec<Logged>,
    /// Where the next page starts.
    pub next: u64,
    /// Whether the page reached the log's end as the read found it.
    pub end: bool,
}

/// One log's own facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogInfo {
    pub name: String,
    /// Positions below it may have lost entries: a reader starting below it needs a full copy.
    pub floor: u64,
    /// One more than its highest entry or snapshot.
    pub next: u64,
    /// When a followed host was last heard; none for this host's own log.
    pub heard_at: Option<Timestamp>,
}

/// One part of a snapshot: one kind's state, as a [`snapshot`](crate::engine::snapshot) document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotPart {
    /// The kind's code, kept as text so a part of a kind this build does not know is kept whole.
    pub kind: String,
    pub body: Vec<u8>,
}

/// A snapshot's parts on their way to a log, kept in a file and not in memory.
pub struct SnapshotDraft {
    file: BufWriter<File>,
    ended: Vec<DraftPart>,
    /// The part being written: its kind, its bytes so far and their digest.
    open: Option<(String, u64, PartDigest)>,
}

/// A part of a [`SnapshotDraft`], where its body follows the one before it in the draft's file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftPart {
    pub kind: String,
    pub bytes: u64,
    pub digest: Hash,
}

impl SnapshotDraft {
    /// A draft in `file`, which is empty and goes when it is closed.
    pub fn new(file: File) -> SnapshotDraft {
        SnapshotDraft { file: BufWriter::with_capacity(64 * 1024, file), ended: Vec::new(), open: None }
    }

    /// The file at its start, and the parts in it.
    pub fn end(mut self) -> io::Result<(File, Vec<DraftPart>)> {
        self.end_part();
        self.file.flush()?;
        let mut file = self.file.into_inner().map_err(io::IntoInnerError::into_error)?;
        file.rewind()?;
        Ok((file, self.ended))
    }

    fn end_part(&mut self) {
        self.ended.extend(self.open.take().map(|(kind, bytes, digest)| DraftPart { kind, bytes, digest: digest.end() }));
    }
}

impl PartSink for SnapshotDraft {
    fn begin(&mut self, kind: &str) -> io::Result<()> {
        self.end_part();
        self.open = Some((kind.to_owned(), 0, PartDigest::default()));
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let (_, written, digest) = self.open.as_mut().ok_or_else(|| io::Error::other("no snapshot part was begun"))?;
        *written += bytes.len() as u64;
        digest.add(bytes);
        self.file.write_all(bytes)
    }
}

/// Reads one part of a saved snapshot: its kind, and its body as it is asked for.
pub type ReadPart<'r> = dyn FnMut(&str, &mut dyn Read) -> Result<(), String> + 'r;

/// A snapshot as its log lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInfo {
    pub log: String,
    /// The last position whose entry the snapshot holds: entries after it apply on top.
    pub position: u64,
    pub saved_at: Timestamp,
    pub parts: u32,
}

/// A snapshot with its parts, each checked against its digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSnapshot {
    pub info: SnapshotInfo,
    pub parts: Vec<SnapshotPart>,
}

/// Why a snapshot cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotRefusal {
    #[error("there is no such snapshot")]
    Absent,
    #[error("part {part} of {parts} is missing")]
    Missing { part: u32, parts: u32 },
    #[error("part {part} ({kind}) does not match its digest")]
    Damaged { part: u32, kind: String },
    #[error("it cannot be read: {0}")]
    Unreadable(String),
}

/// A log's refusal or failure.
#[derive(Debug, thiserror::Error)]
pub enum LogError {
    #[error("log {log}: the writer expected to append at {expected}, but the log's next position is {next}")]
    Moved { log: String, expected: u64, next: u64 },
    #[error("log {log}: term {term} is older than term {current}, which the log has already taken")]
    Term { log: String, term: u64, current: u64 },
    #[error("log {log}: entry refused: {reason}")]
    Refused { log: String, reason: String },
    #[error("log {log}: snapshot at {position}: {reason}")]
    Snapshot { log: String, position: u64, reason: SnapshotRefusal },
    #[error("write {link} follows one that was not taken: the last taken is {taken}")]
    Unlinked { link: u64, taken: u64 },
    #[error("the log file's format is {found}, newer than this build's {known}")]
    Format { found: i64, known: i64 },
    /// The file is not an engine log, or is a damaged one.
    #[error("log storage: {0}")]
    Unreadable(String),
    #[error("the log is closed")]
    Closed,
    /// The log was opened to read alone.
    #[error("this daemon only loads its store: nothing is written to it")]
    ReadOnly,
    #[error("log storage: {0}")]
    Storage(String),
}

impl LogError {
    pub fn storage(error: impl fmt::Display) -> LogError {
        LogError::Storage(error.to_string())
    }
}

/// One step of a [`LogWrite`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogStep {
    /// Appends a batch, as [`EntryLog::append`] does.
    Append(Batch),
    /// Replaces everything held of a followed host's log with a full copy of its state as of
    /// `position`: the log then begins from that snapshot, and its floor is just past it.
    Replace(FullCopy),
    /// Keeps `entries` of `log` from before its next position, each unless its position is held:
    /// a change its home opened before a full copy and wrote into after it.
    Carry { log: String, entries: Vec<Entry> },
    /// Records when `log`'s host was last heard, as [`EntryLog::hear`] does.
    Hear { log: String, at: Timestamp },
    /// Drops a followed host's log and its snapshots: this host then holds nothing of it, and a copy
    /// of it begins anew. Nothing is done for a log not held.
    Forget { log: String },
}

/// A followed host's whole state, as a full copy from it installs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FullCopy {
    pub log: String,
    /// The last position the copy holds.
    pub position: u64,
    pub saved_at: Timestamp,
    pub parts: Vec<SnapshotPart>,
    /// The documents the copied records name.
    pub documents: BTreeMap<Hash, Vec<u8>>,
    /// Entries of the copied records that readers need and their rows do not hold, and their
    /// changes: kept below the floor, never applied.
    pub carried: Vec<Entry>,
}

/// Steps written together: all of them, or none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogWrite {
    /// The write's number in its writer's chain, where it has one: the first is 1, and each is
    /// refused unless the one before it was taken. So once a write fails, every write made on top
    /// of it fails too, whichever logs they are of.
    pub link: Option<u64>,
    pub steps: Vec<LogStep>,
}

/// A write handed to the log and not yet known to be on disk.
#[must_use = "a queued write is not on disk until `wait` returns"]
pub struct Queued {
    wait: Box<dyn FnOnce() -> Result<(), LogError> + Send>,
    /// Bytes of entries it adds to each log.
    pub written: BTreeMap<String, u64>,
}

impl Queued {
    pub fn new(written: BTreeMap<String, u64>, wait: impl FnOnce() -> Result<(), LogError> + Send + 'static) -> Queued {
        Queued { wait: Box::new(wait), written }
    }

    /// Waits until the write is on disk, or refused.
    pub fn wait(self) -> Result<(), LogError> {
        (self.wait)()
    }
}

impl fmt::Debug for Queued {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Queued")
    }
}

/// Which of one record's entries [`EntryLog::history`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct History<'a> {
    pub log: &'a str,
    pub kind: &'a str,
    pub name: &'a str,
    /// The first position read: the lowest, or the highest when `newest_first`.
    pub from: u64,
    /// The lowest position read when `newest_first`.
    pub down_to: u64,
    pub newest_first: bool,
    /// Only entries that are this.
    pub only: Option<What>,
    pub limit: u32,
}

impl<'a> History<'a> {
    /// Every entry of a record from its first, up to `limit`.
    pub fn of(log: &'a str, kind: &'a str, name: &'a str, limit: u32) -> History<'a> {
        History { log, kind, name, from: 0, down_to: 0, newest_first: false, only: None, limit }
    }

    pub fn from(self, from: u64) -> History<'a> {
        History { from, ..self }
    }

    pub fn only(self, what: What) -> History<'a> {
        History { only: Some(what), ..self }
    }

    /// The same, from its newest entry back.
    pub fn newest_first(self) -> History<'a> {
        History { from: u64::MAX, newest_first: true, ..self }
    }

    /// The same, going no further back than `position`.
    pub fn down_to(self, position: u64) -> History<'a> {
        History { down_to: position, ..self }
    }
}

/// An entry about a record, without its body: which record, and what happened to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub position: u64,
    pub what: What,
    pub kind: KindCode,
    pub name: String,
}

/// Told the log and its next position after each commit that moved it.
pub type AppendListener = dyn Fn(&str, u64) + Send + Sync;

/// The engine's log (#5081): every host's log in one store.
///
/// A write is reported done only once it is flushed to disk; writes waiting together share one
/// commit and one flush, and each still succeeds or fails on its own. No read is held open between
/// calls: [`EntryLog::read`] reads one page and ends its read before returning.
pub trait EntryLog: Send + Sync {
    /// Appends `batch` to its log, creating the log with its first batch. Returns the log's next
    /// position once the batch is on disk.
    fn append(&self, batch: Batch) -> Result<u64, LogError>;

    /// Hands `write` to the writer and returns before it is on disk: [`Queued::wait`] waits for
    /// that. Writes are taken in the order they are queued, those waiting together sharing one
    /// commit and one flush.
    fn queue(&self, write: LogWrite) -> Result<Queued, LogError>;

    /// Entries at or after `from`, up to `limit`.
    fn read(&self, log: &str, from: u64, limit: PageLimit) -> Result<Page, LogError>;

    /// The entry at `position`, if the log holds one there.
    fn entry(&self, log: &str, position: u64) -> Result<Option<Logged>, LogError>;

    /// A record's entries, in position order or from the newest back.
    fn history(&self, history: History<'_>) -> Result<Vec<Logged>, LogError>;

    /// `log`'s entries of `kind` at or after `from`, in position order, up to `limit`.
    fn of_kind(&self, log: &str, kind: &str, from: u64, limit: PageLimit) -> Result<Vec<Logged>, LogError>;

    /// What was written about records of `kinds` in `log` after `after`, through `through`, in
    /// position order. No body is read.
    fn written(&self, log: &str, kinds: &[KindCode], after: u64, through: u64) -> Result<Vec<Written>, LogError>;

    /// The edges about the master `about` ([`about_text`]) in every log, by log then position, up
    /// to `limit` of those after `after`, the log and position of the last one read.
    fn about(&self, about: &str, after: Option<(&str, u64)>, limit: u32) -> Result<Vec<Logged>, LogError>;

    /// One log's facts; none for a log never written.
    fn info(&self, log: &str) -> Result<Option<LogInfo>, LogError>;

    /// Every log's facts, by name.
    fn logs(&self) -> Result<Vec<LogInfo>, LogError>;

    /// Tells `listener` of each log's next position after every commit that moves it, until the
    /// listener is dropped.
    fn listen(&self, listener: Weak<AppendListener>);

    /// The documents named by `hashes` that the log holds.
    fn documents(&self, hashes: &[Hash]) -> Result<BTreeMap<Hash, Vec<u8>>, LogError>;

    /// An empty draft for [`EntryLog::save_snapshot`], beside the log.
    fn draft_snapshot(&self) -> Result<SnapshotDraft, LogError>;

    /// Saves a snapshot of `log`'s state as of `position`, its last entry applied, all of it or
    /// none. Nothing older is dropped: see [`EntryLog::retain_snapshots`].
    fn save_snapshot(&self, log: &str, position: u64, saved_at: Timestamp, parts: SnapshotDraft) -> Result<SnapshotInfo, LogError>;

    /// `log`'s snapshots, newest first.
    fn snapshots(&self, log: &str) -> Result<Vec<SnapshotInfo>, LogError>;

    /// Gives `each` every part of the snapshot of `log` at `position`, in order, holding none of
    /// them whole. Refused when a part is missing, `each` refuses it, or it is damaged: that is known
    /// only at its end, so what `each` read counts only once this returns.
    fn read_snapshot(&self, log: &str, position: u64, each: &mut ReadPart<'_>) -> Result<SnapshotInfo, LogError>;

    /// The snapshot of `log` at `position` whole, refused when a part is missing or damaged.
    fn load_snapshot(&self, log: &str, position: u64) -> Result<SavedSnapshot, LogError> {
        let mut parts = Vec::new();
        let info = self.read_snapshot(log, position, &mut |kind, from| {
            let mut body = Vec::new();
            from.read_to_end(&mut body).map_err(|error| error.to_string())?;
            parts.push(SnapshotPart { kind: kind.to_owned(), body });
            Ok(())
        })?;
        Ok(SavedSnapshot { info, parts })
    }

    /// Drops all but the newest `keep` snapshots of `log`.
    fn retain_snapshots(&self, log: &str, keep: usize) -> Result<(), LogError>;

    /// Removes an archived record's entries and raises the floor past them; returns how many.
    ///
    /// Removes nothing (0) until `log` keeps a snapshot and every snapshot it keeps is past the
    /// record's last entry: a start from an older snapshot would apply the entries after it without
    /// the record's. So the floor never passes the oldest kept snapshot, and a log whose floor is 0
    /// and whose first entry is at 1 still holds every entry since its beginning. A record held back
    /// whose last entry is its expunge goes with [`EntryLog::remove_expunged`].
    fn remove_record(&self, log: &str, kind: &str, name: &str) -> Result<usize, LogError>;

    /// Removes the entries before its expunge of every record expunged at or before `log`'s oldest
    /// kept snapshot, and raises the floor past them; returns how many. An expunge is the
    /// archive's last write of a record, after its bundle is shipped (ADR 0064), so it is what
    /// marks the record's entries removable once no kept snapshot needs them. The expunge itself
    /// stays: it is what says the record was archived. [`crate::engine::Durable`]
    /// runs it each time a snapshot drops older ones.
    fn remove_expunged(&self, log: &str) -> Result<usize, LogError>;

    /// Records when `log`'s host was last heard.
    fn hear(&self, log: &str, at: Timestamp) -> Result<(), LogError>;

    /// The documents no entry names: each is one that only a state or a kept snapshot names, or
    /// that nothing does.
    fn unlinked_documents(&self) -> Result<Vec<Hash>, LogError>;

    /// Deletes those of `hashes` that no entry names when the write is made; returns how many.
    fn remove_documents(&self, hashes: Vec<Hash>) -> Result<usize, LogError>;

    /// Finishes every write already waiting and refuses later ones.
    fn close(&self) -> Result<(), LogError>;
}

impl<L: EntryLog + ?Sized> EntryLog for Arc<L> {
    fn append(&self, batch: Batch) -> Result<u64, LogError> {
        (**self).append(batch)
    }
    fn queue(&self, write: LogWrite) -> Result<Queued, LogError> {
        (**self).queue(write)
    }
    fn read(&self, log: &str, from: u64, limit: PageLimit) -> Result<Page, LogError> {
        (**self).read(log, from, limit)
    }
    fn entry(&self, log: &str, position: u64) -> Result<Option<Logged>, LogError> {
        (**self).entry(log, position)
    }
    fn history(&self, history: History<'_>) -> Result<Vec<Logged>, LogError> {
        (**self).history(history)
    }
    fn of_kind(&self, log: &str, kind: &str, from: u64, limit: PageLimit) -> Result<Vec<Logged>, LogError> {
        (**self).of_kind(log, kind, from, limit)
    }
    fn written(&self, log: &str, kinds: &[KindCode], after: u64, through: u64) -> Result<Vec<Written>, LogError> {
        (**self).written(log, kinds, after, through)
    }
    fn about(&self, about: &str, after: Option<(&str, u64)>, limit: u32) -> Result<Vec<Logged>, LogError> {
        (**self).about(about, after, limit)
    }
    fn info(&self, log: &str) -> Result<Option<LogInfo>, LogError> {
        (**self).info(log)
    }
    fn logs(&self) -> Result<Vec<LogInfo>, LogError> {
        (**self).logs()
    }
    fn listen(&self, listener: Weak<AppendListener>) {
        (**self).listen(listener)
    }
    fn documents(&self, hashes: &[Hash]) -> Result<BTreeMap<Hash, Vec<u8>>, LogError> {
        (**self).documents(hashes)
    }
    fn draft_snapshot(&self) -> Result<SnapshotDraft, LogError> {
        (**self).draft_snapshot()
    }
    fn save_snapshot(&self, log: &str, position: u64, saved_at: Timestamp, parts: SnapshotDraft) -> Result<SnapshotInfo, LogError> {
        (**self).save_snapshot(log, position, saved_at, parts)
    }
    fn snapshots(&self, log: &str) -> Result<Vec<SnapshotInfo>, LogError> {
        (**self).snapshots(log)
    }
    fn read_snapshot(&self, log: &str, position: u64, each: &mut ReadPart<'_>) -> Result<SnapshotInfo, LogError> {
        (**self).read_snapshot(log, position, each)
    }
    fn retain_snapshots(&self, log: &str, keep: usize) -> Result<(), LogError> {
        (**self).retain_snapshots(log, keep)
    }
    fn remove_record(&self, log: &str, kind: &str, name: &str) -> Result<usize, LogError> {
        (**self).remove_record(log, kind, name)
    }
    fn remove_expunged(&self, log: &str) -> Result<usize, LogError> {
        (**self).remove_expunged(log)
    }
    fn hear(&self, log: &str, at: Timestamp) -> Result<(), LogError> {
        (**self).hear(log, at)
    }
    fn unlinked_documents(&self) -> Result<Vec<Hash>, LogError> {
        (**self).unlinked_documents()
    }
    fn remove_documents(&self, hashes: Vec<Hash>) -> Result<usize, LogError> {
        (**self).remove_documents(hashes)
    }
    fn close(&self) -> Result<(), LogError> {
        (**self).close()
    }
}
