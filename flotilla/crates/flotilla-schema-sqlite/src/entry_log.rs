//! The engine's log in SQLite (#5081): [`SqliteLog`], the [`EntryLog`] over `engine.sqlite`.
//!
//! The file holds six tables ([`ENGINE_LOG_DDL`]): each log, its entries, the documents entries
//! name (stored once), which entry names which document, and each log's snapshots in parts.
//!
//! One writer thread owns the only writing connection. Every write (an append, a snapshot, a
//! removal) is a job sent to it. The writer takes every job waiting when it is free, runs each in a
//! savepoint of one transaction, commits once and so flushes once, and only then answers each job:
//! a job that fails rolls back its own savepoint and leaves the others to commit. With
//! `synchronous = FULL` the commit returns once the write-ahead log is on disk.
//!
//! Reads run on connections of their own, each one short transaction that has ended by the time
//! it returns: a reader paging through a log holds no read between pages, so checkpoints complete
//! while a slow follower reads. The writer runs the checkpoints ([`crate::wal`]).

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, Mutex, MutexGuard, PoisonError, Weak,
    },
    thread::JoinHandle,
};

use flotilla_schema::{
    engine::{
        snapshot::digest, AppendListener, Batch, Entry, EntryLog, FullCopy, History, LogError, LogInfo, LogStep, LogWrite, Logged, Page,
        PageLimit, Queued, SavedSnapshot, SnapshotInfo, SnapshotPart, SnapshotRefusal, What, Written,
    },
    reads::operation,
    ChangeHeader, Event, Hash, KindCode, Timestamp, LOG_LIMITS,
};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};

use crate::wal::{Checkpointer, WalCheckpoints, WalPolicy};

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

/// The pragmas every connection to the file runs: the journal and foreign keys are per file and
/// per connection, and every commit is flushed before it returns.
const CONNECTION_PRAGMAS: &str = "PRAGMA journal_mode = WAL;\nPRAGMA synchronous = FULL;\nPRAGMA foreign_keys = ON;";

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
     WHERE log = ?1 AND kind = ?2 AND name = ?3 AND position <= ?4 AND (?6 IS NULL OR what = ?6) ORDER BY position DESC LIMIT ?5";
const ENTRY_OF_KIND: &str =
    "SELECT position, what, body FROM entry WHERE log = ?1 AND position >= ?2 AND kind = ?4 ORDER BY position LIMIT ?3";
const ENTRY_WRITTEN: &str = "SELECT position, what, kind, name FROM entry WHERE log = ?1 AND position > ?2 AND position <= ?3 \
     ORDER BY position LIMIT ?4";
/// Rows one read of [`ENTRY_WRITTEN`] passes over before it ends, so none is held open for long.
const WRITTEN_PAGE: usize = 4096;
const ENTRY_ABOUT: &str = "SELECT log, position, what, body FROM entry \
     WHERE about = ?1 AND (log, position) > (?2, ?3) ORDER BY log, position LIMIT ?4";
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
const SNAPSHOT_PART_INSERT: &str = "INSERT INTO snapshot_part (log, position, part, kind, digest, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
const SNAPSHOT_PART_LIST: &str = "SELECT part, kind, digest, body FROM snapshot_part WHERE log = ?1 AND position = ?2 ORDER BY part";

/// How the log runs.
#[derive(Debug, Clone, Copy)]
pub struct LogOptions {
    /// Jobs one commit takes at most.
    pub group: usize,
    /// Read connections kept.
    pub readers: usize,
    pub wal: WalPolicy,
    /// Whether each commit is flushed to disk. Only a store that goes with its process is not.
    pub flush: bool,
}

impl Default for LogOptions {
    fn default() -> Self {
        Self { group: 512, readers: 4, wal: WalPolicy::default(), flush: true }
    }
}

/// What the writer has done since the log opened.
#[derive(Debug, Default)]
pub struct LogStats {
    commits: AtomicU64,
    jobs: AtomicU64,
    failed: AtomicU64,
}

/// One reading of [`LogStats`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LogReading {
    /// Commits, each one flush.
    pub commits: u64,
    /// Jobs committed or refused.
    pub jobs: u64,
    /// Jobs refused.
    pub failed: u64,
}

impl LogStats {
    pub fn reading(&self) -> LogReading {
        LogReading {
            commits: self.commits.load(Ordering::Relaxed),
            jobs: self.jobs.load(Ordering::Relaxed),
            failed: self.failed.load(Ordering::Relaxed),
        }
    }
}

/// One log as the writer and readers know it.
#[derive(Debug, Clone, Copy)]
struct Meta {
    id: i64,
    next: u64,
    floor: u64,
    term: u64,
}

/// What the writer publishes after each commit, and readers and waiters read.
#[derive(Default)]
struct Shared {
    metas: Mutex<BTreeMap<String, Meta>>,
    listeners: Mutex<Vec<Weak<AppendListener>>>,
    /// Held by the writer through each commit, and by whoever keeps it between two: see [`SqliteLog::hold_writes`].
    hold: Mutex<()>,
    /// Jobs sent and not yet finished.
    queued: AtomicU64,
}

impl Shared {
    fn metas(&self) -> MutexGuard<'_, BTreeMap<String, Meta>> {
        self.metas.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

type Reply<T> = mpsc::SyncSender<Result<T, LogError>>;

enum Job {
    Append { batch: Batch, bodies: Vec<Vec<u8>>, reply: Reply<u64> },
    Write { link: Option<u64>, steps: Vec<(LogStep, Vec<Vec<u8>>)>, reply: Reply<()> },
    Snapshot { log: String, position: u64, saved_at: Timestamp, parts: Vec<SnapshotPart>, reply: Reply<SnapshotInfo> },
    Retain { log: String, keep: usize, reply: Reply<()> },
    RemoveRecord { log: String, kind: String, name: String, reply: Reply<usize> },
    RemoveExpunged { log: String, reply: Reply<usize> },
    Hear { log: String, at: Timestamp, reply: Reply<()> },
    Collect { hashes: Vec<Hash>, reply: Reply<usize> },
}

/// The engine's log over one `engine.sqlite`.
pub struct SqliteLog {
    shared: Arc<Shared>,
    jobs: Mutex<Option<mpsc::Sender<Job>>>,
    writer: Mutex<Option<JoinHandle<()>>>,
    readers: ReadPool,
    stats: Arc<LogStats>,
    checkpoints: Arc<WalCheckpoints>,
}

/// Read connections, each used for one short read at a time.
struct ReadPool {
    path: PathBuf,
    /// Whether the log is open to read alone: its connections then cannot create anything.
    inspected: bool,
    idle: Mutex<Vec<Connection>>,
    keep: usize,
}

impl ReadPool {
    fn with<T>(&self, read: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T, LogError> {
        let pooled = self.idle.lock().unwrap_or_else(PoisonError::into_inner).pop();
        let conn = match pooled {
            Some(conn) => conn,
            None if self.inspected => open_inspected(&self.path).map_err(LogError::storage)?,
            None => open_reader(&self.path).map_err(LogError::storage)?,
        };
        // One read transaction, ended before the result is returned: no read outlives the call.
        let result = (|| {
            conn.execute_batch("BEGIN DEFERRED")?;
            let result = read(&conn);
            conn.execute_batch("COMMIT")?;
            result
        })();
        if conn.is_autocommit() {
            let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
            if idle.len() < self.keep {
                idle.push(conn);
            }
        }
        result.map_err(LogError::storage)
    }
}

fn open_reader(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.execute_batch(CONNECTION_PRAGMAS)?;
    conn.pragma_update(None, "query_only", true)?;
    Ok(conn)
}

/// A connection to a log another process may be writing, which writes nothing itself.
fn open_inspected(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(conn)
}

/// Holds the writer between commits until dropped: jobs sent meanwhile wait, and the writer takes
/// them together once it is released. For a copy of the file taken between commits.
pub struct WriterHold<'a> {
    _hold: MutexGuard<'a, ()>,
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
    pub fn open(path: &Path, options: LogOptions) -> Result<SqliteLog, LogError> {
        let mut conn = Connection::open(path).map_err(LogError::storage)?;
        // Looked at before the first pragma, which writes to the file: a refused one is left as it was.
        if file_format(&conn).map_err(LogError::storage)? != (0, 0) {
            check_file(&conn)?;
        }
        conn.execute_batch(CONNECTION_PRAGMAS).map_err(LogError::storage)?;
        if !options.flush {
            conn.pragma_update(None, "synchronous", false).map_err(LogError::storage)?;
        }
        prepare_file(&mut conn)?;
        let metas = load_metas(&conn).map_err(LogError::storage)?;
        let checkpointer = Checkpointer::own(&conn, options.wal).map_err(LogError::storage)?;
        let checkpoints = checkpointer.checkpoints();
        let shared = Arc::new(Shared { metas: Mutex::new(metas), ..Shared::default() });
        let stats = Arc::new(LogStats::default());
        let (sender, receiver) = mpsc::channel();
        let writer =
            Writer { conn, shared: Arc::clone(&shared), stats: Arc::clone(&stats), checkpointer, group: options.group.max(1), linked: 0 };
        // The writer logs where whoever opened the log does.
        let logging = tracing::dispatcher::get_default(Clone::clone);
        let run = move || tracing::dispatcher::with_default(&logging, || writer.run(receiver));
        let handle = std::thread::Builder::new().name("engine-log-writer".into()).spawn(run).map_err(LogError::storage)?;
        Ok(SqliteLog {
            shared,
            jobs: Mutex::new(Some(sender)),
            writer: Mutex::new(Some(handle)),
            readers: ReadPool { path: path.to_owned(), inspected: false, idle: Mutex::new(Vec::new()), keep: options.readers },
            stats,
            checkpoints,
        })
    }

    /// The log file at `path` as it is now, to read alone: a running daemon may be writing it.
    /// Nothing is created, and every write is refused as to a closed log.
    pub fn inspect(path: &Path) -> Result<SqliteLog, LogError> {
        let conn = open_inspected(path).map_err(LogError::storage)?;
        check_file(&conn)?;
        let metas = load_metas(&conn).map_err(LogError::storage)?;
        Ok(SqliteLog {
            shared: Arc::new(Shared { metas: Mutex::new(metas), ..Shared::default() }),
            jobs: Mutex::new(None),
            writer: Mutex::new(None),
            readers: ReadPool { path: path.to_owned(), inspected: true, idle: Mutex::new(vec![conn]), keep: 1 },
            stats: Arc::default(),
            checkpoints: Arc::default(),
        })
    }

    pub fn stats(&self) -> Arc<LogStats> {
        Arc::clone(&self.stats)
    }

    /// What the writer's checkpoints found.
    pub fn checkpoints(&self) -> Arc<WalCheckpoints> {
        Arc::clone(&self.checkpoints)
    }

    /// Jobs sent to the writer and not yet finished.
    pub fn queued(&self) -> u64 {
        // `send` counts a job just before it sends it, under this lock: with it held, every job
        // counted is one the writer can take.
        let _sending = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        self.shared.queued.load(Ordering::SeqCst)
    }

    /// Holds the writer between commits: see [`WriterHold`].
    pub fn hold_writes(&self) -> WriterHold<'_> {
        WriterHold { _hold: self.shared.hold.lock().unwrap_or_else(PoisonError::into_inner) }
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
        {
            let jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
            let sender = jobs.as_ref().ok_or(LogError::Closed)?;
            self.shared.queued.fetch_add(1, Ordering::SeqCst);
            if sender.send(job(reply)).is_err() {
                self.shared.queued.fetch_sub(1, Ordering::SeqCst);
                return Err(LogError::Closed);
            }
        }
        Ok(answer)
    }

    fn meta(&self, log: &str) -> Option<Meta> {
        self.shared.metas().get(log).copied()
    }
}

impl Drop for SqliteLog {
    fn drop(&mut self) {
        if let Err(error) = EntryLog::close(self) {
            tracing::warn!(%error, "closing the engine log");
        }
    }
}

/// Creates the tables in a new file, and checks an existing one is an engine log this build reads.
fn prepare_file(conn: &mut Connection) -> Result<(), LogError> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(LogError::storage)?;
    let (version, tables) = file_format(&tx).map_err(LogError::storage)?;
    if (version, tables) == (0, 0) {
        tx.execute_batch(ENGINE_LOG_DDL).map_err(LogError::storage)?;
        tx.pragma_update(None, "user_version", ENGINE_LOG_FORMAT).map_err(LogError::storage)?;
    }
    check_file(&tx)?;
    tx.commit().map_err(LogError::storage)
}

/// A file's format, and how many tables it has.
fn file_format(conn: &Connection) -> rusqlite::Result<(i64, i64)> {
    let version = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let tables = conn.query_row("SELECT count(*) FROM sqlite_schema WHERE type = 'table'", [], |row| row.get(0))?;
    Ok((version, tables))
}

/// Refuses a file that is not an engine log, or is one of a later format than this build reads.
fn check_file(conn: &Connection) -> Result<(), LogError> {
    let (version, _) = file_format(conn).map_err(LogError::storage)?;
    match version {
        0 => return Err(LogError::Storage("the file is not an engine log: it has no format".into())),
        version if version > ENGINE_LOG_FORMAT => return Err(LogError::Format { found: version, known: ENGINE_LOG_FORMAT }),
        _ => {}
    }
    const OWN: &str = "SELECT count(*) FROM sqlite_schema WHERE type = 'table' AND name IN \
         ('log', 'entry', 'document', 'entry_document', 'snapshot', 'snapshot_part')";
    let found: i64 = conn.query_row(OWN, [], |row| row.get(0)).map_err(LogError::storage)?;
    match found {
        6 => Ok(()),
        _ => Err(LogError::Storage(format!("the engine log file has {found} of its 6 tables"))),
    }
}

fn load_metas(conn: &Connection) -> rusqlite::Result<BTreeMap<String, Meta>> {
    let mut metas = BTreeMap::new();
    let logs: Vec<(i64, String, i64)> =
        conn.prepare(LOG_ALL)?.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?.collect::<Result<_, _>>()?;
    for (id, name, floor) in logs {
        let entry: Option<i64> = conn.query_row(ENTRY_LAST, [id], |row| row.get(0))?;
        let snapshot: Option<i64> = conn.query_row(SNAPSHOT_LAST, [id], |row| row.get(0))?;
        let floor = to_u64(floor);
        let highest = entry.map(to_u64).unwrap_or(0).max(snapshot.map(to_u64).unwrap_or(0)).max(floor.saturating_sub(1));
        metas.insert(name, Meta { id, next: highest + 1, floor, term: 0 });
    }
    Ok(metas)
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

fn decode_body(what: &str, body: &[u8]) -> rusqlite::Result<Entry> {
    let corrupt = |reason: String| rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Blob, reason.into());
    match What::parse(what) {
        Some(What::Change) => {
            flotilla_cbor::from_slice::<ChangeHeader>(body, &LOG_LIMITS).map(Entry::Change).map_err(|error| corrupt(error.to_string()))
        }
        Some(_) => Event::decode(body).map(Entry::Event).map_err(|error| corrupt(error.to_string())),
        None => Err(corrupt(format!("unknown entry what {what:?}"))),
    }
}

/// Reads entries from `statement`'s rows (position, what, body), then the documents each names.
fn read_entries(conn: &Connection, id: i64, rows: Vec<(i64, String, Vec<u8>)>) -> rusqlite::Result<Vec<Logged>> {
    let (Some(first), Some(last)) = (rows.first().map(|row| row.0), rows.last().map(|row| row.0)) else { return Ok(Vec::new()) };
    let mut documents: BTreeMap<i64, Vec<Hash>> = BTreeMap::new();
    let mut statement = conn.prepare_cached(ENTRY_DOCUMENT_PAGE)?;
    let links = statement.query_map(params![id, first, last], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)))?;
    for link in links {
        let (position, hash) = link?;
        if let Ok(hash) = <[u8; 32]>::try_from(hash) {
            documents.entry(position).or_default().push(Hash(hash));
        }
    }
    rows.into_iter()
        .map(|(position, what, body)| {
            let mut hashes = documents.remove(&position).unwrap_or_default();
            hashes.sort();
            Ok(Logged { entry: decode_body(&what, &body)?, documents: hashes })
        })
        .collect()
}

/// `query`'s rows (position, what, body), stopping once `bytes` of bodies are read: always one.
fn take_bytes(query: &mut rusqlite::Rows<'_>, bytes: usize) -> rusqlite::Result<Vec<(i64, String, Vec<u8>)>> {
    let mut rows = Vec::new();
    let mut read = 0usize;
    while let Some(row) = query.next()? {
        let body: Vec<u8> = row.get(2)?;
        read += body.len();
        rows.push((row.get(0)?, row.get(1)?, body));
        if read >= bytes {
            break;
        }
    }
    Ok(rows)
}

/// [`read_entries`] of rows that lie apart in their log: each one's documents by its own position.
fn read_scattered(conn: &Connection, id: i64, rows: Vec<(i64, String, Vec<u8>)>) -> rusqlite::Result<Vec<Logged>> {
    let mut logged = Vec::with_capacity(rows.len());
    for row in rows {
        logged.extend(read_entries(conn, id, vec![row])?);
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
        let entries = self.readers.with(|conn| {
            let mut statement = conn.prepare_cached(ENTRY_PAGE)?;
            let mut query = statement.query(params![meta.id, from_sql, i64::from(wanted)])?;
            let rows = take_bytes(&mut query, limit.bytes)?;
            drop(query);
            read_entries(conn, meta.id, rows)
        })?;
        let next = entries.last().map_or(from, |last| last.position() + 1);
        // `meta` was read before the page: a page that reaches it read to the end as it stood.
        let end = entries.is_empty() || next >= meta.next;
        Ok(Page { end, entries, next })
    }

    fn entry(&self, log: &str, position: u64) -> Result<Option<Logged>, LogError> {
        let Some(meta) = self.meta(log) else { return Ok(None) };
        let position = to_i64(position)?;
        self.readers.with(|conn| {
            let row = conn
                .prepare_cached(ENTRY_AT)?
                .query_row(params![meta.id, position], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .optional()?;
            Ok(read_entries(conn, meta.id, row.into_iter().collect())?.pop())
        })
    }

    fn history(&self, history: History<'_>) -> Result<Vec<Logged>, LogError> {
        let Some(meta) = self.meta(history.log) else { return Ok(Vec::new()) };
        let from = i64::try_from(history.from).unwrap_or(i64::MAX);
        let statement = if history.newest_first { ENTRY_HISTORY_BACK } else { ENTRY_HISTORY };
        let what = history.only.map(What::name);
        self.readers.with(|conn| {
            let rows: Vec<(i64, String, Vec<u8>)> = conn
                .prepare_cached(statement)?
                .query_map(params![meta.id, history.kind, history.name, from, i64::from(history.limit.max(1)), what], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })?
                .collect::<Result<_, _>>()?;
            read_scattered(conn, meta.id, rows)
        })
    }

    fn of_kind(&self, log: &str, kind: &str, from: u64, limit: PageLimit) -> Result<Vec<Logged>, LogError> {
        let Some(meta) = self.meta(log) else { return Ok(Vec::new()) };
        let from = to_i64(from)?;
        self.readers.with(|conn| {
            let mut statement = conn.prepare_cached(ENTRY_OF_KIND)?;
            let mut query = statement.query(params![meta.id, from, i64::from(limit.entries.max(1)), kind])?;
            let rows = take_bytes(&mut query, limit.bytes)?;
            drop(query);
            read_scattered(conn, meta.id, rows)
        })
    }

    fn written(&self, log: &str, kinds: &[KindCode], after: u64, through: u64) -> Result<Vec<Written>, LogError> {
        let Some(meta) = self.meta(log) else { return Ok(Vec::new()) };
        let (mut after, through) = (to_i64(after)?, to_i64(through)?);
        let mut written = Vec::new();
        loop {
            let passed = self.readers.with(|conn| {
                let mut statement = conn.prepare_cached(ENTRY_WRITTEN)?;
                let mut rows = statement.query(params![meta.id, after, through, WRITTEN_PAGE as i64])?;
                let mut passed = 0;
                while let Some(row) = rows.next()? {
                    passed += 1;
                    after = row.get(0)?;
                    let Some(held) = row.get_ref(2)?.as_str_or_null()? else { continue };
                    let Some(kind) = kinds.iter().find(|kind| kind.as_str() == held) else { continue };
                    let what = row.get_ref(1)?.as_str()?;
                    // A later build's entry: the record changed, in a way this one does not name.
                    let what = What::parse(what).unwrap_or(What::Edit);
                    written.push(Written { position: to_u64(after), what, kind: *kind, name: row.get(3)? });
                }
                Ok(passed)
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
        self.readers.with(|conn| {
            let rows: Vec<(i64, i64, String, Vec<u8>)> = conn
                .prepare_cached(ENTRY_ABOUT)?
                .query_map(params![about, log, position, i64::from(limit.max(1))], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })?
                .collect::<Result<_, _>>()?;
            let mut logged = Vec::with_capacity(rows.len());
            for (log, position, what, body) in rows {
                logged.extend(read_entries(conn, log, vec![(position, what, body)])?);
            }
            Ok(logged)
        })
    }

    fn info(&self, log: &str) -> Result<Option<LogInfo>, LogError> {
        Ok(self.logs()?.into_iter().find(|info| info.name == log))
    }

    fn logs(&self) -> Result<Vec<LogInfo>, LogError> {
        let rows: Vec<(String, i64, Option<i64>)> = self
            .readers
            .with(|conn| conn.prepare_cached(LOG_ALL)?.query_map([], |row| Ok((row.get(1)?, row.get(2)?, row.get(3)?)))?.collect())?;
        let metas = self.shared.metas();
        Ok(rows
            .into_iter()
            .map(|(name, floor, heard_at)| {
                let next = metas.get(&name).map_or(1, |meta| meta.next);
                LogInfo { name, floor: to_u64(floor), next, heard_at: heard_at.map(Timestamp) }
            })
            .collect())
    }

    fn listen(&self, listener: Weak<AppendListener>) {
        self.shared.listeners.lock().unwrap_or_else(PoisonError::into_inner).push(listener);
    }

    fn documents(&self, hashes: &[Hash]) -> Result<BTreeMap<Hash, Vec<u8>>, LogError> {
        self.readers.with(|conn| {
            let mut statement = conn.prepare_cached(DOCUMENT_GET)?;
            let mut found = BTreeMap::new();
            for hash in hashes {
                if let Some(bytes) = statement.query_row([&hash.0[..]], |row| row.get::<_, Vec<u8>>(0)).optional()? {
                    found.insert(*hash, bytes);
                }
            }
            Ok(found)
        })
    }

    fn save_snapshot(&self, log: &str, position: u64, saved_at: Timestamp, parts: Vec<SnapshotPart>) -> Result<SnapshotInfo, LogError> {
        let log = log.to_owned();
        self.send(|reply| Job::Snapshot { log, position, saved_at, parts, reply })
    }

    fn snapshots(&self, log: &str) -> Result<Vec<SnapshotInfo>, LogError> {
        let Some(meta) = self.meta(log) else { return Ok(Vec::new()) };
        let rows: Vec<(i64, i64, i64)> = self.readers.with(|conn| {
            conn.prepare_cached(SNAPSHOT_LIST)?.query_map([meta.id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?.collect()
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

    fn load_snapshot(&self, log: &str, position: u64) -> Result<SavedSnapshot, LogError> {
        let refused = |reason: SnapshotRefusal| LogError::Snapshot { log: log.to_owned(), position, reason };
        let Some(meta) = self.meta(log) else { return Err(refused(SnapshotRefusal::Absent)) };
        let at = to_i64(position)?;
        type Parts = Vec<(i64, String, Vec<u8>, Vec<u8>)>;
        let (header, parts): (Option<(i64, i64)>, Parts) = self.readers.with(|conn| {
            let header =
                conn.prepare_cached(SNAPSHOT_GET)?.query_row(params![meta.id, at], |row| Ok((row.get(0)?, row.get(1)?))).optional()?;
            let parts = conn
                .prepare_cached(SNAPSHOT_PART_LIST)?
                .query_map(params![meta.id, at], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
                .collect::<Result<_, _>>()?;
            Ok((header, parts))
        })?;
        let Some((saved_at, count)) = header else { return Err(refused(SnapshotRefusal::Absent)) };
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        if parts.len() > count as usize {
            return Err(refused(SnapshotRefusal::Unreadable(format!("{} parts stored, {count} declared", parts.len()))));
        }
        let mut stored = parts.into_iter().peekable();
        let mut checked = Vec::new();
        for expected in 0..count {
            let Some((_, kind, stored_digest, body)) = stored.next_if(|part| part.0 == i64::from(expected)) else {
                return Err(refused(SnapshotRefusal::Missing { part: expected, parts: count }));
            };
            if digest(&body).0[..] != stored_digest[..] {
                return Err(refused(SnapshotRefusal::Damaged { part: expected, kind }));
            }
            checked.push(SnapshotPart { kind, body });
        }
        Ok(SavedSnapshot {
            info: SnapshotInfo { log: log.to_owned(), position, saved_at: Timestamp(saved_at), parts: count },
            parts: checked,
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
        let unlinked: Vec<Vec<u8>> =
            self.readers.with(|conn| conn.prepare_cached(DOCUMENT_UNLINKED)?.query_map([], |row| row.get(0))?.collect())?;
        Ok(unlinked.into_iter().filter_map(|bytes| <[u8; 32]>::try_from(bytes).ok().map(Hash)).collect())
    }

    fn remove_documents(&self, hashes: Vec<Hash>) -> Result<usize, LogError> {
        if hashes.is_empty() {
            return Ok(0);
        }
        self.send(|reply| Job::Collect { hashes, reply })
    }

    fn close(&self) -> Result<(), LogError> {
        let sender = self.jobs.lock().unwrap_or_else(PoisonError::into_inner).take();
        drop(sender);
        let handle = self.writer.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(handle) = handle {
            handle.join().map_err(|_| LogError::Storage("the engine log's writer panicked".into()))?;
        }
        Ok(())
    }
}

/// The writer thread: the only connection that writes.
struct Writer {
    conn: Connection,
    shared: Arc<Shared>,
    stats: Arc<LogStats>,
    checkpointer: Checkpointer,
    group: usize,
    /// The last write of the chain taken: see [`LogWrite::link`].
    linked: u64,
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

impl Writer {
    fn run(mut self, jobs: mpsc::Receiver<Job>) {
        let shared = Arc::clone(&self.shared);
        while let Ok(first) = jobs.recv() {
            // A hold keeps the writer here, between commits, while jobs gather; and a hold asked for
            // during a commit waits for it, and the checkpoint after it, to end.
            let _between = shared.hold.lock().unwrap_or_else(PoisonError::into_inner);
            let mut group = vec![first];
            while group.len() < self.group {
                match jobs.try_recv() {
                    Ok(job) => group.push(job),
                    Err(_) => break,
                }
            }
            operation("engine log writer").in_scope(|| self.commit(group));
        }
    }

    /// Runs `group` in one transaction, each job in a savepoint, commits once and answers each.
    fn commit(&mut self, group: Vec<Job>) {
        let count = group.len() as u64;
        let linked = self.linked;
        let mut metas = self.shared.metas().clone();
        let mut answers = Vec::with_capacity(group.len());
        let began = self.conn.execute_batch("BEGIN IMMEDIATE");
        if let Err(error) = began {
            let message = error.to_string();
            self.finish(count, count);
            for job in group {
                answer_of(job, Err(LogError::Storage(message.clone()))).send(None);
            }
            return;
        }
        for job in group {
            let before = (metas.clone(), self.linked);
            let savepoint = self.conn.execute_batch("SAVEPOINT job");
            let answer = match savepoint {
                Ok(()) => self.run_job(&mut metas, job),
                Err(error) => answer_of(job, Err(LogError::storage(error))),
            };
            let undone = match answer.failed() {
                true => {
                    (metas, self.linked) = before;
                    self.conn.execute_batch("ROLLBACK TO job; RELEASE job")
                }
                false => self.conn.execute_batch("RELEASE job"),
            };
            if let Err(error) = undone {
                tracing::warn!(%error, "engine log savepoint");
            }
            answers.push(answer);
        }
        self.checkpointer.committing();
        let committed = self.conn.execute_batch("COMMIT");
        let failed = answers.iter().filter(|answer| answer.failed()).count() as u64;
        match committed {
            Ok(()) => {
                self.stats.commits.fetch_add(1, Ordering::Relaxed);
                self.checkpointer.committed(&self.conn);
                let moved: Vec<(String, u64)> = {
                    let mut shared = self.shared.metas();
                    let moved = metas
                        .iter()
                        .filter(|(name, meta)| shared.get(*name).is_none_or(|old| old.next != meta.next))
                        .map(|(name, meta)| (name.clone(), meta.next))
                        .collect();
                    *shared = metas;
                    moved
                };
                self.finish(count, failed);
                for answer in answers {
                    answer.send(None);
                }
                self.tell(&moved);
            }
            Err(error) => {
                let message = error.to_string();
                tracing::error!(%message, "engine log commit failed");
                self.linked = linked;
                if !self.conn.is_autocommit() {
                    let _ = self.conn.execute_batch("ROLLBACK");
                }
                self.finish(count, count);
                for answer in answers {
                    answer.send(Some(&message));
                }
            }
        }
    }

    /// Counts a group's jobs, before any is answered: a caller with its answer reads its own job
    /// in the stats.
    fn finish(&self, count: u64, failed: u64) {
        self.stats.jobs.fetch_add(count, Ordering::Relaxed);
        self.stats.failed.fetch_add(failed, Ordering::Relaxed);
        self.shared.queued.fetch_sub(count, Ordering::SeqCst);
    }

    fn tell(&self, moved: &[(String, u64)]) {
        if moved.is_empty() {
            return;
        }
        let listeners: Vec<Arc<AppendListener>> = {
            let mut listeners = self.shared.listeners.lock().unwrap_or_else(PoisonError::into_inner);
            listeners.retain(|listener| listener.strong_count() > 0);
            listeners.iter().filter_map(Weak::upgrade).collect()
        };
        for listener in listeners {
            for (log, next) in moved {
                listener(log, *next);
            }
        }
    }

    fn run_job(&mut self, metas: &mut BTreeMap<String, Meta>, job: Job) -> Answer {
        fn done<T>(result: Done<T>) -> Result<T, LogError> {
            result.map_err(|Failed(error)| error)
        }
        match job {
            Job::Append { batch, bodies, reply } => Answer::U64(reply, done(self.append(metas, batch, bodies))),
            Job::Write { link, steps, reply } => Answer::Unit(reply, done(self.write(metas, link, steps))),
            Job::Snapshot { log, position, saved_at, parts, reply } => {
                Answer::Info(reply, done(self.snapshot(metas, &log, position, saved_at, parts)))
            }
            Job::Retain { log, keep, reply } => Answer::Unit(reply, done(self.retain(metas, &log, keep))),
            Job::RemoveRecord { log, kind, name, reply } => Answer::Count(reply, done(self.remove_record(metas, &log, &kind, &name))),
            Job::RemoveExpunged { log, reply } => Answer::Count(reply, done(self.remove_expunged(metas, &log))),
            Job::Hear { log, at, reply } => Answer::Unit(reply, done(self.hear(metas, &log, at))),
            Job::Collect { hashes, reply } => Answer::Count(reply, done(self.collect(&hashes))),
        }
    }

    fn hear(&mut self, metas: &mut BTreeMap<String, Meta>, log: &str, at: Timestamp) -> Done<()> {
        let meta = self.ensure_log(metas, log)?;
        self.conn.prepare_cached(LOG_HEAR)?.execute(params![meta.id, at.0])?;
        Ok(())
    }

    fn ensure_log(&self, metas: &mut BTreeMap<String, Meta>, log: &str) -> Done<Meta> {
        if let Some(meta) = metas.get(log) {
            return Ok(*meta);
        }
        let id: i64 = self.conn.prepare_cached(LOG_INSERT)?.query_row([log], |row| row.get(0))?;
        let meta = Meta { id, next: 1, floor: 0, term: 0 };
        metas.insert(log.to_owned(), meta);
        Ok(meta)
    }

    /// Takes a write's steps, all or none: a failure rolls back the job's savepoint.
    fn write(&mut self, metas: &mut BTreeMap<String, Meta>, link: Option<u64>, steps: Vec<(LogStep, Vec<Vec<u8>>)>) -> Done<()> {
        if let Some(link) = link {
            if link != self.linked + 1 {
                return Err(LogError::Unlinked { link, taken: self.linked }.into());
            }
            self.linked = link;
        }
        for (step, bodies) in steps {
            match step {
                LogStep::Append(batch) => drop(self.append(metas, batch, bodies)?),
                LogStep::Replace(copy) => self.replace(metas, copy, bodies)?,
                LogStep::Carry { log, entries } => self.carry(metas, &log, &entries, bodies)?,
                LogStep::Hear { log, at } => self.hear(metas, &log, at)?,
                LogStep::Forget { log } => self.forget(metas, &log)?,
            }
        }
        Ok(())
    }

    /// Writes `entry`, its body encoded and its documents checked, into log `id`.
    fn insert(&mut self, id: i64, entry: &Entry, body: Vec<u8>) -> Done<()> {
        let (kind, name) = entry.record().map_or((None, None), |(kind, name)| (Some(kind), Some(name)));
        let at = to_i64(entry.position())?;
        self.conn.prepare_cached(ENTRY_INSERT)?.execute(params![id, at, entry.what().name(), kind, name, entry.about(), body])?;
        for (hash, bytes) in entry.documents() {
            self.conn.prepare_cached(DOCUMENT_INSERT)?.execute(params![&hash.0[..], bytes])?;
            self.conn.prepare_cached(ENTRY_DOCUMENT_INSERT)?.execute(params![&hash.0[..], id, at])?;
        }
        Ok(())
    }

    fn append(&mut self, metas: &mut BTreeMap<String, Meta>, batch: Batch, bodies: Vec<Vec<u8>>) -> Done<u64> {
        let refused = |reason: String| LogError::Refused { log: batch.log.clone(), reason };
        if batch.entries.is_empty() {
            return Err(refused("an empty batch".into()).into());
        }
        let mut meta = self.ensure_log(metas, &batch.log)?;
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
        metas.insert(batch.log, meta);
        Ok(next)
    }

    /// Replaces a followed host's log with a full copy: see [`LogStep::Replace`]. Its documents
    /// are linked to no entry, so the copy's own documents are stored by their hash alone.
    fn replace(&mut self, metas: &mut BTreeMap<String, Meta>, copy: FullCopy, bodies: Vec<Vec<u8>>) -> Done<()> {
        let mut meta = self.ensure_log(metas, &copy.log)?;
        self.conn.prepare_cached(ENTRY_CLEAR)?.execute([meta.id])?;
        self.conn.prepare_cached(SNAPSHOT_CLEAR)?.execute([meta.id])?;
        let floor = copy.position + 1;
        self.conn.prepare_cached(LOG_FLOOR_SET)?.execute(params![meta.id, to_i64(floor)?])?;
        (meta.next, meta.floor) = (floor, floor);
        metas.insert(copy.log.clone(), meta);
        for (hash, bytes) in &copy.documents {
            self.conn.prepare_cached(DOCUMENT_INSERT)?.execute(params![&hash.0[..], bytes])?;
        }
        self.snapshot(metas, &copy.log, copy.position, copy.saved_at, copy.parts)?;
        self.carry(metas, &copy.log, &copy.carried, bodies)
    }

    /// Drops everything held of a followed host's log: see [`LogStep::Forget`].
    fn forget(&mut self, metas: &mut BTreeMap<String, Meta>, log: &str) -> Done<()> {
        let Some(meta) = metas.remove(log) else { return Ok(()) };
        for clear in [ENTRY_CLEAR, SNAPSHOT_CLEAR, LOG_DELETE] {
            self.conn.prepare_cached(clear)?.execute([meta.id])?;
        }
        Ok(())
    }

    /// Keeps entries from before the log's next position: see [`LogStep::Carry`].
    fn carry(&mut self, metas: &mut BTreeMap<String, Meta>, log: &str, entries: &[Entry], bodies: Vec<Vec<u8>>) -> Done<()> {
        let meta = self.ensure_log(metas, log)?;
        for (entry, body) in entries.iter().zip(bodies) {
            let position = entry.position();
            if position >= meta.next {
                let reason = format!("position {position} is not before {}: it is no earlier entry", meta.next);
                return Err(LogError::Refused { log: log.to_owned(), reason }.into());
            }
            let held = self.conn.prepare_cached(ENTRY_HELD)?.exists(params![meta.id, to_i64(position)?])?;
            if !held {
                self.insert(meta.id, entry, body)?;
            }
        }
        Ok(())
    }

    fn snapshot(
        &mut self,
        metas: &mut BTreeMap<String, Meta>,
        log: &str,
        position: u64,
        saved_at: Timestamp,
        parts: Vec<SnapshotPart>,
    ) -> Done<SnapshotInfo> {
        let mut meta = self.ensure_log(metas, log)?;
        let at = to_i64(position)?;
        let count = u32::try_from(parts.len()).map_err(|_| LogError::Refused { log: log.to_owned(), reason: "too many parts".into() })?;
        self.conn.prepare_cached(SNAPSHOT_INSERT)?.execute(params![meta.id, at, saved_at.0, i64::from(count)])?;
        for (part, SnapshotPart { kind, body }) in parts.iter().enumerate() {
            let part = i64::try_from(part).unwrap_or(i64::MAX);
            self.conn.prepare_cached(SNAPSHOT_PART_INSERT)?.execute(params![meta.id, at, part, kind, &digest(body).0[..], body])?;
        }
        meta.next = meta.next.max(position + 1);
        metas.insert(log.to_owned(), meta);
        Ok(SnapshotInfo { log: log.to_owned(), position, saved_at, parts: count })
    }

    fn retain(&mut self, metas: &mut BTreeMap<String, Meta>, log: &str, keep: usize) -> Done<()> {
        let Some(meta) = metas.get(log).copied() else { return Ok(()) };
        let positions: Vec<i64> =
            self.conn.prepare_cached(SNAPSHOT_LIST)?.query_map([meta.id], |row| row.get(0))?.collect::<Result<_, _>>()?;
        for position in positions.into_iter().skip(keep) {
            self.conn.prepare_cached(SNAPSHOT_DELETE)?.execute(params![meta.id, position])?;
        }
        Ok(())
    }

    /// The position of `log`'s oldest kept snapshot, if it keeps one.
    fn oldest_snapshot(&self, id: i64) -> Done<Option<u64>> {
        let oldest: Option<i64> = self.conn.prepare_cached(SNAPSHOT_FIRST)?.query_row([id], |row| row.get(0))?;
        Ok(oldest.map(to_u64))
    }

    /// Raises `log`'s floor past `highest`, a removed entry's position. Entries below the floor may
    /// be gone: a reader resuming below it needs a full copy, and the next position never falls
    /// back onto a removed one. Removal waits for every kept snapshot, so the floor never passes the
    /// oldest of them.
    fn raise_floor(&mut self, metas: &mut BTreeMap<String, Meta>, log: &str, mut meta: Meta, highest: u64) -> Done<()> {
        let floor = highest + 1;
        self.conn.prepare_cached(LOG_FLOOR)?.execute(params![meta.id, to_i64(floor)?])?;
        meta.floor = meta.floor.max(floor);
        meta.next = meta.next.max(floor);
        metas.insert(log.to_owned(), meta);
        Ok(())
    }

    fn remove_record(&mut self, metas: &mut BTreeMap<String, Meta>, log: &str, kind: &str, name: &str) -> Done<usize> {
        let Some(meta) = metas.get(log).copied() else { return Ok(0) };
        let highest: Option<i64> =
            self.conn.prepare_cached(ENTRY_RECORD_POSITIONS)?.query_row(params![meta.id, kind, name], |row| row.get(0))?;
        let Some(highest) = highest.map(to_u64) else { return Ok(0) };
        // Held back until every kept snapshot is past the record's last entry: a start from an
        // older one would apply the entries after it without the record's, its expunge among them.
        if !self.oldest_snapshot(meta.id)?.is_some_and(|oldest| oldest >= highest) {
            return Ok(0);
        }
        let removed = self.conn.prepare_cached(ENTRY_RECORD_DELETE)?.execute(params![meta.id, kind, name])?;
        self.raise_floor(metas, log, meta, highest)?;
        Ok(removed)
    }

    fn remove_expunged(&mut self, metas: &mut BTreeMap<String, Meta>, log: &str) -> Done<usize> {
        let Some(meta) = metas.get(log).copied() else { return Ok(0) };
        let Some(oldest) = self.oldest_snapshot(meta.id)? else { return Ok(0) };
        let expunges: Vec<(String, String, i64)> = self
            .conn
            .prepare_cached(ENTRY_EXPUNGES_THROUGH)?
            .query_map(params![meta.id, to_i64(oldest)?], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let mut removed = 0;
        let mut highest = None;
        for (kind, name, position) in expunges {
            // The record's entries before its expunge: a later record of the same name keeps its own.
            let gone = self.conn.prepare_cached(ENTRY_RECORD_DELETE_BEFORE)?.execute(params![meta.id, kind, name, position])?;
            if gone > 0 {
                removed += gone;
                highest = Some(to_u64(position) - 1);
            }
        }
        if let Some(highest) = highest {
            self.raise_floor(metas, log, meta, highest)?;
        }
        Ok(removed)
    }

    fn collect(&mut self, hashes: &[Hash]) -> Done<usize> {
        let mut removed = 0;
        for hash in hashes {
            removed += self.conn.prepare_cached(DOCUMENT_DELETE)?.execute([&hash.0[..]])?;
        }
        Ok(removed)
    }
}

fn answer_of(job: Job, error: Result<(), LogError>) -> Answer {
    let error = error.err().unwrap_or(LogError::Closed);
    let message = error.to_string();
    let again = || LogError::Storage(message.clone());
    match job {
        Job::Append { reply, .. } => Answer::U64(reply, Err(error)),
        Job::Write { reply, .. } => Answer::Unit(reply, Err(error)),
        Job::Snapshot { reply, .. } => Answer::Info(reply, Err(error)),
        Job::Retain { reply, .. } | Job::Hear { reply, .. } => Answer::Unit(reply, Err(again())),
        Job::RemoveRecord { reply, .. } | Job::RemoveExpunged { reply, .. } | Job::Collect { reply, .. } => {
            Answer::Count(reply, Err(again()))
        }
    }
}

/// A writer job's failure: a refusal, or SQLite's error, which becomes a [`LogError`] as the job is
/// answered.
struct Failed(LogError);

impl From<rusqlite::Error> for Failed {
    fn from(error: rusqlite::Error) -> Self {
        Failed(LogError::storage(error))
    }
}

impl From<LogError> for Failed {
    fn from(error: LogError) -> Self {
        Failed(error)
    }
}

type Done<T> = Result<T, Failed>;
