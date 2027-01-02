//! The engine's log in SQLite (#5081): [`SqliteLog`], the [`EntryLog`] over `engine.sqlite`.
//!
//! The file holds six tables ([`ENGINE_LOG_DDL`]): each log, its entries, the documents entries
//! name (stored once), which entry names which document, and each log's snapshots in parts.
//!
//! `rigging-sqlite` opens the file, runs its one writer and its read connections, and checkpoints it
//! ([`Shared`]). Every write (an append, a snapshot, a removal) is a job for the writer, which takes
//! every job waiting in one commit and one flush. This module holds the tables, the queries and what
//! each job does.

use std::{
    collections::BTreeMap,
    fs::File,
    io,
    ops::ControlFlow,
    path::{Path, PathBuf},
    slice,
    sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError, Weak},
};

use flotilla_schema::{
    engine::{
        snapshot::PartDigest, AppendListener, Batch, DraftPart, Entry, EntryLog, FullCopy, History, LogError, LogInfo, LogStep, LogWrite,
        Logged, Page, PageLimit, Queued, ReadPart, SnapshotDraft, SnapshotInfo, SnapshotPart, SnapshotRefusal, What, Written,
    },
    reads::operation,
    ChangeHeader, Event, Hash, KindCode, LentChange, LentEvent, Timestamp, LOG_LIMITS,
};
use rigging_sqlite::{
    file::{Held, Jobs, Options, Readers, Reading, Shared as SharedStore, SharedOptions, WalCheckpoints},
    params, BytesAt, Error, FromValue, Read, Row, Store, ToValue, ValueRef, Write,
};

/// The file format this build writes: `PRAGMA user_version`. A file with a higher number is refused.
pub const ENGINE_LOG_FORMAT: i64 = 1;

/// The engine log's tables, as agreed in #5081 (Robert, 2026-12-22).
pub const ENGINE_LOG_DDL: &str = "\
CREATE TABLE log (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE CHECK (length(name) > 0),
  floor INTEGER NOT NULL DEFAULT 0 CHECK (floor >= 0),
  heard_at INTEGER
) STRICT;
CREATE TABLE entry (
  log INTEGER NOT NULL REFERENCES log(id),
  position INTEGER NOT NULL CHECK (position > 0),
  what TEXT NOT NULL CHECK (what IN ('change', 'create', 'edit', 'edge', 'delete', 'expunge')),
  kind TEXT, name TEXT,
  about TEXT,
  body BLOB NOT NULL,
  PRIMARY KEY (log, position),
  CHECK ((what = 'change') = (kind IS NULL)),
  CHECK ((kind IS NULL) = (name IS NULL)),
  CHECK (about IS NULL OR what = 'edge')
) STRICT;
CREATE INDEX entry_by_record ON entry (log, kind, name, position) WHERE kind IS NOT NULL;
CREATE INDEX entry_about ON entry (about) WHERE about IS NOT NULL;
CREATE TABLE document (
  hash BLOB PRIMARY KEY CHECK (length(hash) = 32),
  bytes BLOB NOT NULL
) STRICT;
CREATE TABLE entry_document (
  hash BLOB NOT NULL REFERENCES document(hash),
  log INTEGER NOT NULL, position INTEGER NOT NULL,
  PRIMARY KEY (hash, log, position),
  FOREIGN KEY (log, position) REFERENCES entry(log, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE INDEX entry_document_by_entry ON entry_document (log, position);
CREATE TABLE snapshot (
  log INTEGER NOT NULL REFERENCES log(id),
  position INTEGER NOT NULL CHECK (position >= 0),
  saved_at INTEGER NOT NULL,
  parts INTEGER NOT NULL CHECK (parts >= 0),
  PRIMARY KEY (log, position)
) STRICT, WITHOUT ROWID;
CREATE TABLE snapshot_part (
  log INTEGER NOT NULL, position INTEGER NOT NULL,
  part INTEGER NOT NULL CHECK (part >= 0),
  kind TEXT NOT NULL,
  digest BLOB NOT NULL CHECK (length(digest) = 32),
  body BLOB NOT NULL,
  PRIMARY KEY (log, position, part),
  FOREIGN KEY (log, position) REFERENCES snapshot(log, position) ON DELETE CASCADE
) STRICT;
";

/// The engine log as `rigging-sqlite` opens it.
const ENGINE_LOG: Store = Store {
    name: "flotilla engine log",
    version: ENGINE_LOG_FORMAT as u32,
    prepare: |write, _| write.script(ENGINE_LOG_DDL),
    // Builds before the log opened through `rigging-sqlite` marked it with its format alone.
    unmarked: Some(|read, format| {
        // A later format may have other tables.
        if format > ENGINE_LOG_FORMAT {
            return Ok(u32::try_from(format).ok());
        }
        let own = ["document", "entry", "entry_document", "log", "snapshot", "snapshot_part"];
        let tables = read.tables()?;
        Ok(own.iter().all(|table| tables.iter().any(|found| found == table)).then(|| u32::try_from(format).ok()).flatten())
    }),
};

const LOG_INSERT: &str = "INSERT INTO log (name) VALUES (?1) RETURNING id";
const LOG_ALL: &str = "SELECT id, name, floor, heard_at FROM log ORDER BY name";
const LOG_FLOOR: &str = "UPDATE log SET floor = max(floor, ?2) WHERE id = ?1";
const LOG_FLOOR_SET: &str = "UPDATE log SET floor = ?2 WHERE id = ?1";
const LOG_HEAR: &str = "UPDATE log SET heard_at = ?2 WHERE id = ?1";
const ENTRY_INSERT: &str = "INSERT INTO entry (log, position, what, kind, name, about, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
const ENTRY_PAGE: &str = "SELECT position, what, body FROM entry WHERE log = ?1 AND position >= ?2 ORDER BY position LIMIT ?3";
const ENTRY_AT: &str = "SELECT position, what, body FROM entry WHERE log = ?1 AND position = ?2";
const ENTRY_HISTORY: &str = "SELECT position, what, body FROM entry \
     WHERE log = ?1 AND kind = ?2 AND name = ?3 AND position >= ?4 AND (?6 IS NULL OR what = ?6) ORDER BY position LIMIT ?5";
const ENTRY_HISTORY_BACK: &str = "SELECT position, what, body FROM entry \
     WHERE log = ?1 AND kind = ?2 AND name = ?3 AND position <= ?4 AND position >= ?7 AND (?6 IS NULL OR what = ?6) \
     ORDER BY position DESC LIMIT ?5";
const ENTRY_OF_KIND: &str =
    "SELECT position, what, body FROM entry WHERE log = ?1 AND position >= ?2 AND kind = ?4 ORDER BY position LIMIT ?3";
const ENTRY_WRITTEN: &str = "SELECT position, what, kind, name FROM entry WHERE log = ?1 AND position > ?2 AND position <= ?3 \
     ORDER BY position LIMIT ?4";
/// Rows one read of [`ENTRY_WRITTEN`] passes over before it ends, so none is held open for long.
const WRITTEN_PAGE: usize = 4096;
const ENTRY_ABOUT: &str = "SELECT log, position, what, body FROM entry \
     WHERE about = ?1 AND (log, position) > (?2, ?3) ORDER BY log, position LIMIT ?4";
/// The newest entries at or before a position, by what each is.
const ENTRY_WHAT_BACK: &str = "SELECT what FROM entry WHERE log = ?1 AND position <= ?2 ORDER BY position DESC LIMIT ?3";
const ENTRY_CLEAR: &str = "DELETE FROM entry WHERE log = ?1";
const ENTRY_HELD: &str = "SELECT 1 FROM entry WHERE log = ?1 AND position = ?2";
const ENTRY_RECORD_POSITIONS: &str = "SELECT max(position) FROM entry WHERE log = ?1 AND kind = ?2 AND name = ?3";
const ENTRY_RECORD_DELETE: &str = "DELETE FROM entry WHERE log = ?1 AND kind = ?2 AND name = ?3";
const ENTRY_RECORD_DELETE_BEFORE: &str = "DELETE FROM entry WHERE log = ?1 AND kind = ?2 AND name = ?3 AND position < ?4";
const ENTRY_EXPUNGES_THROUGH: &str =
    "SELECT kind, name, position FROM entry WHERE log = ?1 AND what = 'expunge' AND position <= ?2 ORDER BY position";
const ENTRY_LAST: &str = "SELECT max(position) FROM entry WHERE log = ?1";
const DOCUMENT_INSERT: &str = "INSERT INTO document (hash, bytes) VALUES (?1, ?2) ON CONFLICT (hash) DO NOTHING";
const DOCUMENT_GET: &str = "SELECT bytes FROM document WHERE hash = ?1";
const DOCUMENT_UNLINKED: &str =
    "SELECT d.hash FROM document AS d WHERE NOT EXISTS (SELECT 1 FROM entry_document AS l WHERE l.hash = d.hash) ORDER BY d.hash";
const DOCUMENT_DELETE: &str = "DELETE FROM document WHERE hash = ?1 AND NOT EXISTS (SELECT 1 FROM entry_document AS l WHERE l.hash = ?1)";
const ENTRY_DOCUMENT_INSERT: &str = "INSERT INTO entry_document (hash, log, position) VALUES (?1, ?2, ?3)";
const ENTRY_DOCUMENT_PAGE: &str = "SELECT position, hash FROM entry_document WHERE log = ?1 AND position BETWEEN ?2 AND ?3";
const SNAPSHOT_INSERT: &str = "INSERT INTO snapshot (log, position, saved_at, parts) VALUES (?1, ?2, ?3, ?4)";
const SNAPSHOT_LIST: &str = "SELECT position, saved_at, parts FROM snapshot WHERE log = ?1 ORDER BY position DESC";
const SNAPSHOT_GET: &str = "SELECT saved_at, parts FROM snapshot WHERE log = ?1 AND position = ?2";
const SNAPSHOT_LAST: &str = "SELECT max(position) FROM snapshot WHERE log = ?1";
const SNAPSHOT_FIRST: &str = "SELECT min(position) FROM snapshot WHERE log = ?1";
const SNAPSHOT_DELETE: &str = "DELETE FROM snapshot WHERE log = ?1 AND position = ?2";
const LOG_DELETE: &str = "DELETE FROM log WHERE id = ?1";
const SNAPSHOT_CLEAR: &str = "DELETE FROM snapshot WHERE log = ?1";
/// The body is filled after, a piece at a time.
const SNAPSHOT_PART_INSERT: &str =
    "INSERT INTO snapshot_part (log, position, part, kind, digest, body) VALUES (?1, ?2, ?3, ?4, ?5, zeroblob(?6)) RETURNING rowid";
const SNAPSHOT_PART_LIST: &str = "SELECT part, kind, digest, rowid FROM snapshot_part WHERE log = ?1 AND position = ?2 ORDER BY part";

/// One log as the writer and readers know it.
#[derive(Debug, Clone, Copy)]
struct Meta {
    id: i64,
    next: u64,
    floor: u64,
    term: u64,
}

/// What the writer knows of the logs between jobs.
#[derive(Clone, Default)]
struct Metas {
    logs: BTreeMap<String, Meta>,
    /// The last write of the chain taken: see [`LogWrite::link`].
    linked: u64,
}

/// What the writer publishes after each commit, and readers and waiters read.
#[derive(Default)]
struct Published {
    metas: Mutex<BTreeMap<String, Meta>>,
    listeners: Mutex<Vec<Weak<AppendListener>>>,
}

impl Published {
    fn metas(&self) -> MutexGuard<'_, BTreeMap<String, Meta>> {
        self.metas.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

type Reply<T> = mpsc::SyncSender<Result<T, LogError>>;

enum Job {
    Append { batch: Batch, bodies: Vec<Vec<u8>>, reply: Reply<u64> },
    Write { link: Option<u64>, steps: Vec<(LogStep, Vec<Vec<u8>>)>, reply: Reply<()> },
    Snapshot { log: String, position: u64, saved_at: Timestamp, draft: File, parts: Vec<DraftPart>, reply: Reply<SnapshotInfo> },
    Retain { log: String, keep: usize, reply: Reply<()> },
    RemoveRecord { log: String, kind: String, name: String, reply: Reply<usize> },
    RemoveExpunged { log: String, reply: Reply<usize> },
    Hear { log: String, at: Timestamp, reply: Reply<()> },
    Collect { hashes: Vec<Hash>, reply: Reply<usize> },
}

/// The engine's log over one `engine.sqlite`.
pub struct SqliteLog {
    /// Where the log's file is.
    directory: PathBuf,
    published: Arc<Published>,
    file: Opened,
}

enum Opened {
    Written(SharedStore<Writer>),
    /// Open to read alone.
    Inspected(Readers),
}

/// A removal queued and not yet made.
pub(crate) struct Removal(mpsc::Receiver<Result<usize, LogError>>);

impl Removal {
    pub(crate) fn wait(self) -> Result<usize, LogError> {
        self.0.recv().unwrap_or(Err(LogError::Closed))
    }
}

impl SqliteLog {
    /// Opens (creating if absent) the log file at `path`. A file of a later format is refused, as
    /// is a file that is not an engine log.
    pub fn open(path: &Path, options: SharedOptions) -> Result<SqliteLog, LogError> {
        let published = Arc::new(Published::default());
        let writer = Writer { published: Arc::clone(&published) };
        // The log is one of several things in this host's state directory.
        let options = SharedOptions { file: Options { private_directory: false, ..options.file }, ..options };
        let store = SharedStore::open(path, &ENGINE_LOG, options, |read| {
            let metas = Metas { logs: load_metas(read)?, linked: 0 };
            published.metas().clone_from(&metas.logs);
            Ok::<_, Failed>((writer, metas))
        })?;
        Ok(SqliteLog { directory: directory_of(path), published, file: Opened::Written(store) })
    }

    /// The log file at `path` as it is now, to read alone: a running daemon may be writing it.
    /// Nothing is created, and every write is refused ([`LogError::ReadOnly`]).
    pub fn inspect(path: &Path) -> Result<SqliteLog, LogError> {
        let readers = Readers::inspect(path, &ENGINE_LOG, Options::default()).map_err(Failed::from)?;
        let metas = Mutex::new(readers.read(load_metas)?);
        let published = Arc::new(Published { metas, ..Published::default() });
        Ok(SqliteLog { directory: directory_of(path), published, file: Opened::Inspected(readers) })
    }

    fn written(&self) -> Option<&SharedStore<Writer>> {
        match &self.file {
            Opened::Written(store) => Some(store),
            Opened::Inspected(_) => None,
        }
    }

    /// What the writer has done since the log opened.
    pub fn reading(&self) -> Reading {
        self.written().map(SharedStore::reading).unwrap_or_default()
    }

    /// What the writer's checkpoints found.
    pub fn checkpoints(&self) -> Arc<WalCheckpoints> {
        self.written().map(|store| Arc::clone(store.checkpoints())).unwrap_or_default()
    }

    /// Jobs sent to the writer and not yet finished.
    pub fn queued(&self) -> u64 {
        self.written().map_or(0, SharedStore::queued)
    }

    /// Holds the writer between commits until dropped, for a copy of the file taken between two.
    pub fn hold_writes(&self) -> Option<Held<'_>> {
        self.written().map(SharedStore::hold)
    }

    /// Runs `read` over the log as of one moment.
    fn read_with<T>(&self, read: impl FnOnce(&Read<'_>) -> Done<T>) -> Result<T, LogError> {
        let readers = match &self.file {
            Opened::Written(store) => store.readers(),
            Opened::Inspected(readers) => readers,
        };
        Ok(readers.read(read)?)
    }

    /// Whether `log` holds an entry it was itself written with at or before the one after `position`.
    ///
    /// A full copy replaces every entry up to where it was made, and brings of those only the edges
    /// and changes its records name: so a create, edit, delete or expunge there says that no copy was
    /// taken past `position`. Where the newest entries there are all of the others, it says no.
    pub(crate) fn written_before_copies(&self, log: &str, position: u64) -> Result<bool, LogError> {
        let Some(meta) = self.meta(log) else { return Ok(false) };
        let through = to_i64(position.saturating_add(1))?;
        self.read_with(|read| {
            let mut written = false;
            read.walk(ENTRY_WHAT_BACK, params![meta.id, through, WRITTEN_PAGE as i64], |row| {
                written = match row.value(0)? {
                    ValueRef::Text(what) => matches!(What::parse(what), Some(What::Create | What::Edit | What::Delete | What::Expunge)),
                    _ => false,
                };
                Ok::<_, Error>(if written { ControlFlow::Break(()) } else { ControlFlow::Continue(()) })
            })?;
            Ok(written)
        })
    }

    /// Queues [`EntryLog::remove_documents`], in its order among the writes queued.
    pub(crate) fn queue_removal(&self, hashes: Vec<Hash>) -> Result<Removal, LogError> {
        Ok(Removal(self.enqueue(|reply| Job::Collect { hashes, reply })?))
    }

    fn send<T>(&self, job: impl FnOnce(Reply<T>) -> Job) -> Result<T, LogError> {
        self.enqueue(job)?.recv().unwrap_or(Err(LogError::Closed))
    }

    /// Hands the writer a job: its answer comes once the job's commit lands.
    fn enqueue<T>(&self, job: impl FnOnce(Reply<T>) -> Job) -> Result<mpsc::Receiver<Result<T, LogError>>, LogError> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.written().ok_or(LogError::ReadOnly)?.send(job(reply)).map_err(|_| LogError::Closed)?;
        Ok(answer)
    }

    fn meta(&self, log: &str) -> Option<Meta> {
        self.published.metas().get(log).copied()
    }

    /// [`EntryLog::read`]'s entries, each lent to `each`: how many.
    pub(crate) fn lend_page(&self, log: &str, from: u64, limit: PageLimit, each: impl FnMut(Lent<'_>)) -> Result<usize, LogError> {
        let Some(meta) = self.meta(log) else { return Ok(0) };
        let from = to_i64(from.max(1))?;
        self.read_with(|read| lend(read, ENTRY_PAGE, params![meta.id, from, i64::from(limit.entries.max(1))], limit.bytes, each))
    }

    /// [`EntryLog::entry`], lent to `each` where there is one.
    pub(crate) fn lend_entry(&self, log: &str, position: u64, each: impl FnMut(Lent<'_>)) -> Result<(), LogError> {
        let Some(meta) = self.meta(log) else { return Ok(()) };
        let position = to_i64(position)?;
        self.read_with(|read| lend(read, ENTRY_AT, params![meta.id, position], usize::MAX, each).map(drop))
    }

    /// [`EntryLog::history`], each lent to `each`: how many.
    pub(crate) fn lend_history(&self, history: History<'_>, each: impl FnMut(Lent<'_>)) -> Result<usize, LogError> {
        let Some(meta) = self.meta(history.log) else { return Ok(0) };
        self.read_with(|read| history_of(&history, &meta, |sql, params| lend(read, sql, params, usize::MAX, each)))
    }

    /// The position of `history`'s first entry, and what it is.
    pub(crate) fn first_of(&self, history: History<'_>) -> Result<Option<(u64, What)>, LogError> {
        let mut first = None;
        self.lend_history(History { limit: 1, ..history }, |lent| first = Some((lent.position(), lent.what())))?;
        Ok(first)
    }

    /// [`EntryLog::of_kind`], each lent to `each`: how many.
    pub(crate) fn lend_of_kind(
        &self,
        log: &str,
        kind: &str,
        from: u64,
        limit: PageLimit,
        each: impl FnMut(Lent<'_>),
    ) -> Result<usize, LogError> {
        let Some(meta) = self.meta(log) else { return Ok(0) };
        let from = to_i64(from)?;
        self.read_with(|read| lend(read, ENTRY_OF_KIND, params![meta.id, from, i64::from(limit.entries.max(1)), kind], limit.bytes, each))
    }
}

/// Hands `run` the statement that reads `history` of the log `meta` is of, and its parameters.
fn history_of<T>(history: &History<'_>, meta: &Meta, run: impl FnOnce(&str, &[&dyn ToValue]) -> T) -> T {
    let clamped = |position| i64::try_from(position).unwrap_or(i64::MAX);
    let (from, down_to) = (clamped(history.from), clamped(history.down_to));
    let what = history.only.map(What::name);
    let params = params![meta.id, history.kind, history.name, from, i64::from(history.limit.max(1)), what, down_to];
    match history.newest_first {
        true => run(ENTRY_HISTORY_BACK, params),
        false => run(ENTRY_HISTORY, &params[..6]),
    }
}

fn directory_of(path: &Path) -> PathBuf {
    path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_owned()
}

fn load_metas(read: &Read<'_>) -> Done<BTreeMap<String, Meta>> {
    let mut metas = BTreeMap::new();
    let logs = read.query(LOG_ALL, &[], |row| Ok::<(i64, String, i64), Error>((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    for (id, name, floor) in logs {
        let entry: Option<i64> = one(read, ENTRY_LAST, params![id])?.flatten();
        let snapshot: Option<i64> = one(read, SNAPSHOT_LAST, params![id])?.flatten();
        let floor = to_u64(floor);
        let highest = entry.map(to_u64).unwrap_or(0).max(snapshot.map(to_u64).unwrap_or(0)).max(floor.saturating_sub(1));
        metas.insert(name, Meta { id, next: highest + 1, floor, term: 0 });
    }
    Ok(metas)
}

/// The first column of a query's first row, if it has one.
fn one<T: FromValue>(read: &Read<'_>, sql: &str, params: &[&dyn ToValue]) -> Done<Option<T>> {
    Ok(read.first(sql, params, |row| row.get(0))?)
}

fn to_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn to_i64(value: u64) -> Result<i64, LogError> {
    i64::try_from(value).map_err(|_| LogError::Storage(format!("position {value} is out of range")))
}

/// Encodes an entry's body: its CBOR as hosts send it, its documents left out.
fn encode_body(entry: &Entry) -> Result<Vec<u8>, String> {
    match entry.without_documents() {
        Entry::Change(change) => flotilla_cbor::to_vec(&change, &LOG_LIMITS).map_err(|error| error.to_string()),
        Entry::Event(event) => event.encode().map_err(|error| error.to_string()),
    }
}

/// `entries` as `log` stores them: each body encoded and each document checked against its hash, on
/// the caller's thread, so the writer only writes.
fn encode_bodies(log: &str, entries: &[Entry]) -> Result<Vec<Vec<u8>>, LogError> {
    let refused = |reason: String| LogError::Refused { log: log.to_owned(), reason };
    entries
        .iter()
        .map(|entry| {
            if entry.log() != log {
                return Err(refused(format!("an entry of log {} in a batch for this one", entry.log())));
            }
            if let Some((hash, _)) = entry.documents().find(|(hash, bytes)| Hash::of(bytes) != **hash) {
                return Err(refused(format!("document {hash:?} does not match its hash")));
            }
            encode_body(entry).map_err(refused)
        })
        .collect()
}

fn decode_body(what: &str, body: &[u8]) -> Done<Entry> {
    let corrupt = |reason: String| Failed(LogError::Storage(reason));
    match What::parse(what) {
        Some(What::Change) => {
            flotilla_cbor::from_slice::<ChangeHeader>(body, &LOG_LIMITS).map(Entry::Change).map_err(|error| corrupt(error.to_string()))
        }
        Some(_) => Event::decode(body).map(Entry::Event).map_err(|error| corrupt(error.to_string())),
        None => Err(corrupt(format!("unknown entry what {what:?}"))),
    }
}

/// An entry lent from its row: what a reader of a kind's log shows of it.
pub(crate) enum Lent<'a> {
    Change(LentChange<'a>),
    Event(LentEvent<'a>),
}

impl<'a> Lent<'a> {
    /// The entry of a row of position, what and body, refused as [`decode_body`] refuses it, and its
    /// body's length.
    fn of(row: &'a Row<'_>) -> Done<(Self, usize)> {
        let (ValueRef::Text(what), ValueRef::Bytes(body)) = (row.value(1)?, row.value(2)?) else {
            // The table is strict: reading the row as it must be says what it is instead.
            return Err(raw(row).err().map_or_else(|| Failed(LogError::Storage("an entry of other types".into())), Failed::from));
        };
        let corrupt = |reason: String| Failed(LogError::Storage(reason));
        let lent = match What::parse(what) {
            Some(What::Change) => LentChange::read(body).map(Self::Change).map_err(|error| corrupt(error.0.to_string()))?,
            Some(_) => LentEvent::read(body).map(Self::Event).map_err(|error| corrupt(error.to_string()))?,
            None => return Err(corrupt(format!("unknown entry what {what:?}"))),
        };
        Ok((lent, body.len()))
    }

    pub(crate) fn position(&self) -> u64 {
        match self {
            Self::Change(change) => change.seq,
            Self::Event(event) => event.home_seq,
        }
    }

    pub(crate) fn what(&self) -> What {
        match self {
            Self::Change(_) => What::Change,
            Self::Event(event) => What::of(&event.cause),
        }
    }
}

/// Lends `each` the entries of `sql`'s rows, stopping once `bytes` of bodies are read: how many.
fn lend(read: &Read<'_>, sql: &str, params: &[&dyn ToValue], bytes: usize, mut each: impl FnMut(Lent<'_>)) -> Done<usize> {
    let (mut entries, mut taken) = (0, 0usize);
    read.walk(sql, params, |row| {
        let (lent, body) = Lent::of(row)?;
        each(lent);
        entries += 1;
        taken += body;
        Ok::<_, Failed>(if taken >= bytes { ControlFlow::Break(()) } else { ControlFlow::Continue(()) })
    })?;
    Ok(entries)
}

/// An entry's position, what and body, as its table holds them.
type Raw = (i64, String, Vec<u8>);

fn raw(row: &Row<'_>) -> Result<Raw, Error> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

/// The entries of `rows`, with the documents each names.
fn read_entries(read: &Read<'_>, id: i64, rows: Vec<Raw>) -> Done<Vec<Logged>> {
    let (Some(first), Some(last)) = (rows.first().map(|row| row.0), rows.last().map(|row| row.0)) else { return Ok(Vec::new()) };
    let mut documents: BTreeMap<i64, Vec<Hash>> = BTreeMap::new();
    read.walk(ENTRY_DOCUMENT_PAGE, params![id, first, last], |row| {
        if let Ok(hash) = <[u8; 32]>::try_from(row.get::<Vec<u8>>(1)?) {
            documents.entry(row.get(0)?).or_default().push(Hash(hash));
        }
        Ok::<_, Error>(ControlFlow::Continue(()))
    })?;
    rows.into_iter()
        .map(|(position, what, body)| {
            let mut hashes = documents.remove(&position).unwrap_or_default();
            hashes.sort();
            Ok(Logged { entry: decode_body(&what, &body)?, documents: hashes })
        })
        .collect()
}

/// `sql`'s rows (position, what, body), stopping once `bytes` of bodies are read: always one.
fn take_bytes(read: &Read<'_>, sql: &str, params: &[&dyn ToValue], bytes: usize) -> Done<Vec<Raw>> {
    let mut rows = Vec::new();
    let mut taken = 0usize;
    read.walk(sql, params, |row| {
        let row = raw(row)?;
        taken += row.2.len();
        rows.push(row);
        Ok::<_, Error>(if taken >= bytes { ControlFlow::Break(()) } else { ControlFlow::Continue(()) })
    })?;
    Ok(rows)
}

/// [`read_entries`] of rows that lie apart in their log: each one's documents by its own position.
fn read_scattered(read: &Read<'_>, id: i64, rows: Vec<Raw>) -> Done<Vec<Logged>> {
    let mut logged = Vec::with_capacity(rows.len());
    for row in rows {
        logged.extend(read_entries(read, id, vec![row])?);
    }
    Ok(logged)
}

impl EntryLog for SqliteLog {
    fn append(&self, batch: Batch) -> Result<u64, LogError> {
        let bodies = encode_bodies(&batch.log, &batch.entries)?;
        self.send(|reply| Job::Append { batch, bodies, reply })
    }

    fn queue(&self, write: LogWrite) -> Result<Queued, LogError> {
        let mut written = BTreeMap::new();
        let steps = write
            .steps
            .into_iter()
            .map(|step| {
                let bodies = match &step {
                    LogStep::Append(batch) => encode_bodies(&batch.log, &batch.entries)?,
                    LogStep::Replace(copy) => encode_bodies(&copy.log, &copy.carried)?,
                    LogStep::Carry { log, entries } => encode_bodies(log, entries)?,
                    LogStep::Hear { .. } | LogStep::Forget { .. } => Vec::new(),
                };
                if let LogStep::Append(Batch { log, .. }) | LogStep::Carry { log, .. } = &step {
                    *written.entry(log.clone()).or_default() += bodies.iter().map(|body| body.len() as u64).sum::<u64>();
                }
                Ok((step, bodies))
            })
            .collect::<Result<_, LogError>>()?;
        let answer = self.enqueue(|reply| Job::Write { link: write.link, steps, reply })?;
        Ok(Queued::new(written, move || answer.recv().unwrap_or(Err(LogError::Closed))))
    }

    fn read(&self, log: &str, from: u64, limit: PageLimit) -> Result<Page, LogError> {
        let Some(meta) = self.meta(log) else { return Ok(Page { entries: Vec::new(), next: from, end: true }) };
        let from_sql = to_i64(from.max(1))?;
        let wanted = limit.entries.max(1);
        let entries = self.read_with(|read| {
            let rows = take_bytes(read, ENTRY_PAGE, params![meta.id, from_sql, i64::from(wanted)], limit.bytes)?;
            read_entries(read, meta.id, rows)
        })?;
        let next = entries.last().map_or(from, |last| last.position() + 1);
        // `meta` was read before the page: a page that reaches it read to the end as it stood.
        let end = entries.is_empty() || next >= meta.next;
        Ok(Page { end, entries, next })
    }

    fn entry(&self, log: &str, position: u64) -> Result<Option<Logged>, LogError> {
        let Some(meta) = self.meta(log) else { return Ok(None) };
        let position = to_i64(position)?;
        self.read_with(|read| {
            let row = read.first(ENTRY_AT, params![meta.id, position], raw)?;
            Ok(read_entries(read, meta.id, row.into_iter().collect())?.pop())
        })
    }

    fn history(&self, history: History<'_>) -> Result<Vec<Logged>, LogError> {
        let Some(meta) = self.meta(history.log) else { return Ok(Vec::new()) };
        self.read_with(|read| read_scattered(read, meta.id, history_of(&history, &meta, |sql, params| read.query(sql, params, raw))?))
    }

    fn of_kind(&self, log: &str, kind: &str, from: u64, limit: PageLimit) -> Result<Vec<Logged>, LogError> {
        let Some(meta) = self.meta(log) else { return Ok(Vec::new()) };
        let from = to_i64(from)?;
        self.read_with(|read| {
            let params = params![meta.id, from, i64::from(limit.entries.max(1)), kind];
            read_scattered(read, meta.id, take_bytes(read, ENTRY_OF_KIND, params, limit.bytes)?)
        })
    }

    fn written(&self, log: &str, kinds: &[KindCode], after: u64, through: u64) -> Result<Vec<Written>, LogError> {
        let Some(meta) = self.meta(log) else { return Ok(Vec::new()) };
        let (mut after, through) = (to_i64(after)?, to_i64(through)?);
        let mut written = Vec::new();
        loop {
            let (mut passed, from) = (0, after);
            self.read_with(|read| {
                let params = params![meta.id, from, through, WRITTEN_PAGE as i64];
                Ok(read.walk(ENTRY_WRITTEN, params, |row| {
                    passed += 1;
                    after = row.get(0)?;
                    // Lent, not copied: most rows passed over are of no kind asked for.
                    let kind = match row.value(2)? {
                        ValueRef::Text(held) => kinds.iter().find(|kind| kind.as_str() == held),
                        _ => None,
                    };
                    if let Some(kind) = kind {
                        // A later build's entry: the record changed, in a way this one does not name.
                        let what = match row.value(1)? {
                            ValueRef::Text(what) => What::parse(what).unwrap_or(What::Edit),
                            _ => What::Edit,
                        };
                        written.push(Written { position: to_u64(after), what, kind: *kind, name: row.get(3)? });
                    }
                    Ok::<_, Error>(ControlFlow::Continue(()))
                })?)
            })?;
            if passed < WRITTEN_PAGE {
                return Ok(written);
            }
        }
    }

    fn about(&self, about: &str, after: Option<(&str, u64)>, limit: u32) -> Result<Vec<Logged>, LogError> {
        let (log, position) = match after {
            None => (0, 0),
            Some((log, position)) => (self.meta(log).map_or(0, |meta| meta.id), to_i64(position)?),
        };
        self.read_with(|read| {
            let rows = read.query(ENTRY_ABOUT, params![about, log, position, i64::from(limit.max(1))], |row| {
                Ok::<(i64, Raw), Error>((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))
            })?;
            let mut logged = Vec::with_capacity(rows.len());
            for (log, row) in rows {
                logged.extend(read_entries(read, log, vec![row])?);
            }
            Ok(logged)
        })
    }

    fn info(&self, log: &str) -> Result<Option<LogInfo>, LogError> {
        Ok(self.logs()?.into_iter().find(|info| info.name == log))
    }

    fn logs(&self) -> Result<Vec<LogInfo>, LogError> {
        let rows: Vec<(String, i64, Option<i64>)> =
            self.read_with(|read| Ok(read.query(LOG_ALL, &[], |row| Ok::<_, Error>((row.get(1)?, row.get(2)?, row.get(3)?)))?))?;
        let metas = self.published.metas();
        Ok(rows
            .into_iter()
            .map(|(name, floor, heard_at)| {
                let next = metas.get(&name).map_or(1, |meta| meta.next);
                LogInfo { name, floor: to_u64(floor), next, heard_at: heard_at.map(Timestamp) }
            })
            .collect())
    }

    fn listen(&self, listener: Weak<AppendListener>) {
        self.published.listeners.lock().unwrap_or_else(PoisonError::into_inner).push(listener);
    }

    fn documents(&self, hashes: &[Hash]) -> Result<BTreeMap<Hash, Vec<u8>>, LogError> {
        self.read_with(|read| {
            let mut found = BTreeMap::new();
            for hash in hashes {
                if let Some(bytes) = one(read, DOCUMENT_GET, params![&hash.0[..]])? {
                    found.insert(*hash, bytes);
                }
            }
            Ok(found)
        })
    }

    fn draft_snapshot(&self) -> Result<SnapshotDraft, LogError> {
        // Without a name, so it goes with this process however that ends.
        tempfile::tempfile_in(&self.directory).map(SnapshotDraft::new).map_err(LogError::storage)
    }

    fn save_snapshot(&self, log: &str, position: u64, saved_at: Timestamp, parts: SnapshotDraft) -> Result<SnapshotInfo, LogError> {
        let log = log.to_owned();
        let (draft, parts) = parts.end().map_err(LogError::storage)?;
        self.send(|reply| Job::Snapshot { log, position, saved_at, draft, parts, reply })
    }

    fn snapshots(&self, log: &str) -> Result<Vec<SnapshotInfo>, LogError> {
        let Some(meta) = self.meta(log) else { return Ok(Vec::new()) };
        let rows: Vec<(i64, i64, i64)> = self.read_with(|read| {
            Ok(read.query(SNAPSHOT_LIST, params![meta.id], |row| Ok::<_, Error>((row.get(0)?, row.get(1)?, row.get(2)?)))?)
        })?;
        Ok(rows
            .into_iter()
            .map(|(position, saved_at, parts)| SnapshotInfo {
                log: log.to_owned(),
                position: to_u64(position),
                saved_at: Timestamp(saved_at),
                parts: u32::try_from(parts).unwrap_or(u32::MAX),
            })
            .collect())
    }

    fn read_snapshot(&self, log: &str, position: u64, each: &mut ReadPart<'_>) -> Result<SnapshotInfo, LogError> {
        let refused = |reason: SnapshotRefusal| LogError::Snapshot { log: log.to_owned(), position, reason };
        let Some(meta) = self.meta(log) else { return Err(refused(SnapshotRefusal::Absent)) };
        let at = to_i64(position)?;
        self.read_with(|read| {
            let header = read.first(SNAPSHOT_GET, params![meta.id, at], |row| Ok::<(i64, i64), Error>((row.get(0)?, row.get(1)?)))?;
            let Some((saved_at, count)) = header else { return Err(refused(SnapshotRefusal::Absent).into()) };
            let count = u32::try_from(count).unwrap_or(u32::MAX);
            let parts: Vec<(i64, String, Vec<u8>, i64)> = read.query(SNAPSHOT_PART_LIST, params![meta.id, at], |row| {
                Ok::<_, Error>((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
            if parts.len() > count as usize {
                let reason = format!("{} parts stored, {count} declared", parts.len());
                return Err(refused(SnapshotRefusal::Unreadable(reason)).into());
            }
            let mut stored = parts.into_iter().peekable();
            for expected in 0..count {
                let Some((_, kind, stored_digest, row)) = stored.next_if(|part| part.0 == i64::from(expected)) else {
                    return Err(refused(SnapshotRefusal::Missing { part: expected, parts: count }).into());
                };
                let from = read.bytes(BytesAt { table: "snapshot_part", column: "body", row })?;
                let mut body = Digesting { from, digest: PartDigest::default() };
                let taken = each(&kind, &mut body);
                // Its damage explains a refusal, so it is said first.
                if body.end()?.0[..] != stored_digest[..] {
                    return Err(refused(SnapshotRefusal::Damaged { part: expected, kind }).into());
                }
                taken.map_err(|reason| refused(SnapshotRefusal::Unreadable(format!("part {expected} ({kind}): {reason}"))))?;
            }
            Ok(SnapshotInfo { log: log.to_owned(), position, saved_at: Timestamp(saved_at), parts: count })
        })
    }

    fn retain_snapshots(&self, log: &str, keep: usize) -> Result<(), LogError> {
        let log = log.to_owned();
        self.send(|reply| Job::Retain { log, keep, reply })
    }

    fn remove_record(&self, log: &str, kind: &str, name: &str) -> Result<usize, LogError> {
        let (log, kind, name) = (log.to_owned(), kind.to_owned(), name.to_owned());
        self.send(|reply| Job::RemoveRecord { log, kind, name, reply })
    }

    fn remove_expunged(&self, log: &str) -> Result<usize, LogError> {
        let log = log.to_owned();
        self.send(|reply| Job::RemoveExpunged { log, reply })
    }

    fn hear(&self, log: &str, at: Timestamp) -> Result<(), LogError> {
        let log = log.to_owned();
        self.send(|reply| Job::Hear { log, at, reply })
    }

    fn unlinked_documents(&self) -> Result<Vec<Hash>, LogError> {
        let unlinked: Vec<Vec<u8>> = self.read_with(|read| Ok(read.query(DOCUMENT_UNLINKED, &[], |row| row.get(0))?))?;
        Ok(unlinked.into_iter().filter_map(|bytes| <[u8; 32]>::try_from(bytes).ok().map(Hash)).collect())
    }

    fn remove_documents(&self, hashes: Vec<Hash>) -> Result<usize, LogError> {
        if hashes.is_empty() {
            return Ok(0);
        }
        self.send(|reply| Job::Collect { hashes, reply })
    }

    fn close(&self) -> Result<(), LogError> {
        self.written().map_or(Ok(()), SharedStore::close).map_err(LogError::storage)
    }
}

/// A part's body, digested as it is read.
struct Digesting<R> {
    from: R,
    digest: PartDigest,
}

impl<R: io::Read> io::Read for Digesting<R> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let read = self.from.read(into)?;
        self.digest.add(&into[..read]);
        Ok(read)
    }
}

impl<R: io::Read> Digesting<R> {
    /// The whole body's digest, once what is left of it is read.
    fn end(mut self) -> Result<Hash, LogError> {
        let mut piece = vec![0; 64 * 1024];
        while io::Read::read(&mut self, &mut piece).map_err(LogError::storage)? > 0 {}
        Ok(self.digest.end())
    }
}

/// The bodies of parts held in memory, one after another.
struct Bodies<'p> {
    left: slice::Iter<'p, SnapshotPart>,
    body: &'p [u8],
}

impl io::Read for Bodies<'_> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        while self.body.is_empty() {
            let Some(part) = self.left.next() else { return Ok(0) };
            self.body = &part.body;
        }
        self.body.read(into)
    }
}

/// What the log's one writer does with each job.
struct Writer {
    published: Arc<Published>,
}

/// A job's answer, sent once its commit lands.
enum Answer {
    U64(Reply<u64>, Result<u64, LogError>),
    Info(Reply<SnapshotInfo>, Result<SnapshotInfo, LogError>),
    Unit(Reply<()>, Result<(), LogError>),
    Count(Reply<usize>, Result<usize, LogError>),
}

impl Answer {
    fn failed(&self) -> bool {
        match self {
            Answer::U64(_, result) => result.is_err(),
            Answer::Info(_, result) => result.is_err(),
            Answer::Unit(_, result) => result.is_err(),
            Answer::Count(_, result) => result.is_err(),
        }
    }

    /// Sends the answer, or `error` instead of a success when the commit failed.
    fn send(self, error: Option<&str>) {
        let fail = |message: &str| LogError::Storage(format!("the commit failed: {message}"));
        match self {
            Answer::U64(reply, result) => drop(reply.send(result.and_then(|ok| error.map_or(Ok(ok), |e| Err(fail(e)))))),
            Answer::Info(reply, result) => drop(reply.send(result.and_then(|ok| error.map_or(Ok(ok), |e| Err(fail(e)))))),
            Answer::Unit(reply, result) => drop(reply.send(result.and_then(|ok| error.map_or(Ok(ok), |e| Err(fail(e)))))),
            Answer::Count(reply, result) => drop(reply.send(result.and_then(|ok| error.map_or(Ok(ok), |e| Err(fail(e)))))),
        }
    }
}

impl Jobs for Writer {
    type State = Metas;
    type Job = Job;
    type Answer = Answer;

    fn run(&self, metas: &mut Metas, write: &Write<'_>, job: Job) -> Result<Answer, Answer> {
        let answer = Work { write, metas }.run(job);
        match answer.failed() {
            true => Err(answer),
            false => Ok(answer),
        }
    }

    fn refused(&self, job: Job, error: &Error) -> Answer {
        answer_of(job, &error.to_string())
    }

    fn committed(&self, metas: &Metas, answers: Vec<Answer>) {
        let mut moved = Vec::new();
        {
            let mut published = self.published.metas();
            published.retain(|log, _| metas.logs.contains_key(log));
            for (log, meta) in &metas.logs {
                let old = published.get_mut(log);
                if old.as_ref().is_none_or(|old| old.next != meta.next) {
                    moved.push((log.clone(), meta.next));
                }
                match old {
                    Some(old) => *old = *meta,
                    None => drop(published.insert(log.clone(), *meta)),
                }
            }
        }
        for answer in answers {
            answer.send(None);
        }
        self.tell(&moved);
    }

    fn undone(&self, answers: Vec<Answer>, error: &Error) {
        let message = error.to_string();
        for answer in answers {
            answer.send(Some(&message));
        }
    }

    fn around(&self, commit: &mut dyn FnMut()) {
        operation("engine log writer").in_scope(commit);
    }
}

impl Writer {
    fn tell(&self, moved: &[(String, u64)]) {
        if moved.is_empty() {
            return;
        }
        let listeners: Vec<Arc<AppendListener>> = {
            let mut listeners = self.published.listeners.lock().unwrap_or_else(PoisonError::into_inner);
            listeners.retain(|listener| listener.strong_count() > 0);
            listeners.iter().filter_map(Weak::upgrade).collect()
        };
        for listener in listeners {
            for (log, next) in moved {
                listener(log, *next);
            }
        }
    }
}

/// One job's work: what it writes, and what it learns of the logs.
struct Work<'w, 't> {
    write: &'w Write<'t>,
    metas: &'w mut Metas,
}

impl Work<'_, '_> {
    fn run(&mut self, job: Job) -> Answer {
        fn done<T>(result: Done<T>) -> Result<T, LogError> {
            result.map_err(|Failed(error)| error)
        }
        match job {
            Job::Append { batch, bodies, reply } => Answer::U64(reply, done(self.append(batch, bodies))),
            Job::Write { link, steps, reply } => Answer::Unit(reply, done(self.write(link, steps))),
            Job::Snapshot { log, position, saved_at, mut draft, parts, reply } => {
                Answer::Info(reply, done(self.snapshot(&log, position, saved_at, &parts, &mut draft)))
            }
            Job::Retain { log, keep, reply } => Answer::Unit(reply, done(self.retain(&log, keep))),
            Job::RemoveRecord { log, kind, name, reply } => Answer::Count(reply, done(self.remove_record(&log, &kind, &name))),
            Job::RemoveExpunged { log, reply } => Answer::Count(reply, done(self.remove_expunged(&log))),
            Job::Hear { log, at, reply } => Answer::Unit(reply, done(self.hear(&log, at))),
            Job::Collect { hashes, reply } => Answer::Count(reply, done(self.collect(&hashes))),
        }
    }

    fn hear(&mut self, log: &str, at: Timestamp) -> Done<()> {
        let meta = self.ensure_log(log)?;
        self.write.execute(LOG_HEAR, params![meta.id, at.0])?;
        Ok(())
    }

    fn ensure_log(&mut self, log: &str) -> Done<Meta> {
        if let Some(meta) = self.metas.logs.get(log) {
            return Ok(*meta);
        }
        let id = one(self.write, LOG_INSERT, params![log])?.ok_or_else(|| LogError::Storage("a new log has no id".into()))?;
        let meta = Meta { id, next: 1, floor: 0, term: 0 };
        self.metas.logs.insert(log.to_owned(), meta);
        Ok(meta)
    }

    /// Takes a write's steps, all or none: a failure rolls back the job's savepoint.
    fn write(&mut self, link: Option<u64>, steps: Vec<(LogStep, Vec<Vec<u8>>)>) -> Done<()> {
        if let Some(link) = link {
            if link != self.metas.linked + 1 {
                return Err(LogError::Unlinked { link, taken: self.metas.linked }.into());
            }
            self.metas.linked = link;
        }
        for (step, bodies) in steps {
            match step {
                LogStep::Append(batch) => drop(self.append(batch, bodies)?),
                LogStep::Replace(copy) => self.replace(copy, bodies)?,
                LogStep::Carry { log, entries } => self.carry(&log, &entries, bodies)?,
                LogStep::Hear { log, at } => self.hear(&log, at)?,
                LogStep::Forget { log } => self.forget(&log)?,
            }
        }
        Ok(())
    }

    /// Writes `entry`, its body encoded and its documents checked, into log `id`.
    fn insert(&mut self, id: i64, entry: &Entry, body: Vec<u8>) -> Done<()> {
        let (kind, name) = entry.record().map_or((None, None), |(kind, name)| (Some(kind), Some(name)));
        let at = to_i64(entry.position())?;
        self.write.execute(ENTRY_INSERT, params![id, at, entry.what().name(), kind, name, entry.about(), body])?;
        for (hash, bytes) in entry.documents() {
            self.write.execute(DOCUMENT_INSERT, params![&hash.0[..], bytes])?;
            self.write.execute(ENTRY_DOCUMENT_INSERT, params![&hash.0[..], id, at])?;
        }
        Ok(())
    }

    fn append(&mut self, batch: Batch, bodies: Vec<Vec<u8>>) -> Done<u64> {
        let refused = |reason: String| LogError::Refused { log: batch.log.clone(), reason };
        if batch.entries.is_empty() {
            return Err(refused("an empty batch".into()).into());
        }
        let mut meta = self.ensure_log(&batch.log)?;
        if batch.term < meta.term {
            return Err(LogError::Term { log: batch.log.clone(), term: batch.term, current: meta.term }.into());
        }
        if batch.expected != meta.next {
            return Err(LogError::Moved { log: batch.log.clone(), expected: batch.expected, next: meta.next }.into());
        }
        let mut next = meta.next;
        for (entry, body) in batch.entries.iter().zip(bodies) {
            let position = entry.position();
            if position < next {
                return Err(refused(format!("position {position} is not after {}", next - 1)).into());
            }
            self.insert(meta.id, entry, body)?;
            next = position + 1;
        }
        meta.next = next;
        meta.term = batch.term;
        self.metas.logs.insert(batch.log, meta);
        Ok(next)
    }

    /// Replaces a followed host's log with a full copy: see [`LogStep::Replace`]. Its documents
    /// are linked to no entry, so the copy's own documents are stored by their hash alone.
    fn replace(&mut self, copy: FullCopy, bodies: Vec<Vec<u8>>) -> Done<()> {
        let mut meta = self.ensure_log(&copy.log)?;
        self.write.execute(ENTRY_CLEAR, params![meta.id])?;
        self.write.execute(SNAPSHOT_CLEAR, params![meta.id])?;
        let floor = copy.position + 1;
        self.write.execute(LOG_FLOOR_SET, params![meta.id, to_i64(floor)?])?;
        (meta.next, meta.floor) = (floor, floor);
        self.metas.logs.insert(copy.log.clone(), meta);
        for (hash, bytes) in &copy.documents {
            self.write.execute(DOCUMENT_INSERT, params![&hash.0[..], bytes])?;
        }
        let part =
            |SnapshotPart { kind, body }: &SnapshotPart| DraftPart { kind: kind.clone(), bytes: body.len() as u64, digest: Hash::of(body) };
        let parts: Vec<DraftPart> = copy.parts.iter().map(part).collect();
        self.snapshot(&copy.log, copy.position, copy.saved_at, &parts, &mut Bodies { left: copy.parts.iter(), body: &[] })?;
        self.carry(&copy.log, &copy.carried, bodies)
    }

    /// Drops everything held of a followed host's log: see [`LogStep::Forget`].
    fn forget(&mut self, log: &str) -> Done<()> {
        let Some(meta) = self.metas.logs.remove(log) else { return Ok(()) };
        for clear in [ENTRY_CLEAR, SNAPSHOT_CLEAR, LOG_DELETE] {
            self.write.execute(clear, params![meta.id])?;
        }
        Ok(())
    }

    /// Keeps entries from before the log's next position: see [`LogStep::Carry`].
    fn carry(&mut self, log: &str, entries: &[Entry], bodies: Vec<Vec<u8>>) -> Done<()> {
        let meta = self.ensure_log(log)?;
        for (entry, body) in entries.iter().zip(bodies) {
            let position = entry.position();
            if position >= meta.next {
                let reason = format!("position {position} is not before {}: it is no earlier entry", meta.next);
                return Err(LogError::Refused { log: log.to_owned(), reason }.into());
            }
            let held = one::<i64>(self.write, ENTRY_HELD, params![meta.id, to_i64(position)?])?.is_some();
            if !held {
                self.insert(meta.id, entry, body)?;
            }
        }
        Ok(())
    }

    /// Writes a snapshot of `parts`, whose bodies follow one another in `bodies`.
    fn snapshot(
        &mut self,
        log: &str,
        position: u64,
        saved_at: Timestamp,
        parts: &[DraftPart],
        bodies: &mut dyn io::Read,
    ) -> Done<SnapshotInfo> {
        let mut meta = self.ensure_log(log)?;
        let at = to_i64(position)?;
        let count = u32::try_from(parts.len()).map_err(|_| LogError::Refused { log: log.to_owned(), reason: "too many parts".into() })?;
        self.write.execute(SNAPSHOT_INSERT, params![meta.id, at, saved_at.0, i64::from(count)])?;
        for (part, DraftPart { kind, bytes, digest }) in (0i64..).zip(parts) {
            let row = one(self.write, SNAPSHOT_PART_INSERT, params![meta.id, at, part, kind, &digest.0[..], *bytes])?
                .ok_or_else(|| LogError::Storage("a snapshot part has no row".into()))?;
            let body = BytesAt { table: "snapshot_part", column: "body", row };
            self.write.fill(body, &mut io::Read::take(&mut *bodies, *bytes))?;
        }
        meta.next = meta.next.max(position + 1);
        self.metas.logs.insert(log.to_owned(), meta);
        Ok(SnapshotInfo { log: log.to_owned(), position, saved_at, parts: count })
    }

    fn retain(&mut self, log: &str, keep: usize) -> Done<()> {
        let Some(meta) = self.metas.logs.get(log).copied() else { return Ok(()) };
        let positions: Vec<i64> = self.write.query(SNAPSHOT_LIST, params![meta.id], |row| row.get::<i64>(0))?;
        for position in positions.into_iter().skip(keep) {
            self.write.execute(SNAPSHOT_DELETE, params![meta.id, position])?;
        }
        Ok(())
    }

    /// The position of `log`'s oldest kept snapshot, if it keeps one.
    fn oldest_snapshot(&self, id: i64) -> Done<Option<u64>> {
        let oldest: Option<i64> = one(self.write, SNAPSHOT_FIRST, params![id])?.flatten();
        Ok(oldest.map(to_u64))
    }

    /// Raises `log`'s floor past `highest`, a removed entry's position. Entries below the floor may
    /// be gone: a reader resuming below it needs a full copy, and the next position never falls
    /// back onto a removed one. Removal waits for every kept snapshot, so the floor never passes the
    /// oldest of them.
    fn raise_floor(&mut self, log: &str, mut meta: Meta, highest: u64) -> Done<()> {
        let floor = highest + 1;
        self.write.execute(LOG_FLOOR, params![meta.id, to_i64(floor)?])?;
        meta.floor = meta.floor.max(floor);
        meta.next = meta.next.max(floor);
        self.metas.logs.insert(log.to_owned(), meta);
        Ok(())
    }

    fn remove_record(&mut self, log: &str, kind: &str, name: &str) -> Done<usize> {
        let Some(meta) = self.metas.logs.get(log).copied() else { return Ok(0) };
        let highest: Option<i64> = one(self.write, ENTRY_RECORD_POSITIONS, params![meta.id, kind, name])?.flatten();
        let Some(highest) = highest.map(to_u64) else { return Ok(0) };
        // Held back until every kept snapshot is past the record's last entry: a start from an
        // older one would apply the entries after it without the record's, its expunge among them.
        if !self.oldest_snapshot(meta.id)?.is_some_and(|oldest| oldest >= highest) {
            return Ok(0);
        }
        let removed = self.write.execute(ENTRY_RECORD_DELETE, params![meta.id, kind, name])?;
        self.raise_floor(log, meta, highest)?;
        Ok(removed as usize)
    }

    fn remove_expunged(&mut self, log: &str) -> Done<usize> {
        let Some(meta) = self.metas.logs.get(log).copied() else { return Ok(0) };
        let Some(oldest) = self.oldest_snapshot(meta.id)? else { return Ok(0) };
        let expunges: Vec<(String, String, i64)> = self.write.query(ENTRY_EXPUNGES_THROUGH, params![meta.id, to_i64(oldest)?], |row| {
            Ok::<_, Error>((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        let mut removed = 0;
        let mut highest = None;
        for (kind, name, position) in expunges {
            // The record's entries before its expunge: a later record of the same name keeps its own.
            let gone = self.write.execute(ENTRY_RECORD_DELETE_BEFORE, params![meta.id, kind, name, position])?;
            if gone > 0 {
                removed += gone;
                highest = Some(to_u64(position) - 1);
            }
        }
        if let Some(highest) = highest {
            self.raise_floor(log, meta, highest)?;
        }
        Ok(removed as usize)
    }

    fn collect(&mut self, hashes: &[Hash]) -> Done<usize> {
        let mut removed = 0;
        for hash in hashes {
            removed += self.write.execute(DOCUMENT_DELETE, params![&hash.0[..]])?;
        }
        Ok(removed as usize)
    }
}

/// The answer to a job that failed with `message`.
fn answer_of(job: Job, message: &str) -> Answer {
    let failed = LogError::Storage(message.to_owned());
    match job {
        Job::Append { reply, .. } => Answer::U64(reply, Err(failed)),
        Job::Snapshot { reply, .. } => Answer::Info(reply, Err(failed)),
        Job::Write { reply, .. } | Job::Retain { reply, .. } | Job::Hear { reply, .. } => Answer::Unit(reply, Err(failed)),
        Job::RemoveRecord { reply, .. } | Job::RemoveExpunged { reply, .. } | Job::Collect { reply, .. } => {
            Answer::Count(reply, Err(failed))
        }
    }
}

/// A read's or a job's failure: a refusal, or the store's error, which becomes a [`LogError`] as it is
/// given back.
struct Failed(LogError);

impl From<Error> for Failed {
    fn from(error: Error) -> Self {
        Failed(match error {
            Error::Later { found, known, .. } => LogError::Format { found, known: i64::from(known) },
            error @ (Error::NotThisStore { .. } | Error::Damaged(_)) => LogError::Unreadable(error.to_string()),
            error => LogError::storage(error),
        })
    }
}

impl From<Failed> for LogError {
    fn from(Failed(error): Failed) -> Self {
        error
    }
}

impl From<LogError> for Failed {
    fn from(error: LogError) -> Self {
        Failed(error)
    }
}

type Done<T> = Result<T, Failed>;
