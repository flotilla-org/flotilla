//! A host's store moved from the kind tables to the engine log (#5081), once, on its first start.
//!
//! [`copy`] writes a new log from an old store it only reads, reads the new one back and compares
//! every record and entry with the old: a rehearsal runs it alone, on a copy of a host's store.
//! [`settle`] is what a daemon's start runs: the copy under a temporary name, then the new log put
//! in place and the old store set aside behind a marker the build before this one refuses to open.
//!
//! Each step can be cut short. Until the marker is in place no daemon has written the new log, so
//! the next start makes it again from the old store, which nothing here has changed; the marker
//! replaces the old store in one rename, once both the new log and a second name for the old store
//! are on disk.
//!
//! shim: `engine-store-move` (docs/compatibility-shims.md): goes once every host has started on the
//! log.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use flotilla_schema::{
    engine::{start_logs, Entry, EntryLog, FullCopy, LogError, LogStep, LogWrite, Logged, PageLimit, SnapshotPart, StateRecord, Why},
    By, Event, Hash, KindCode, KindRegistry, Timestamp,
};
use rusqlite::{Connection, OpenFlags};

use crate::{
    engine_state::{part_refused, row_documents, Codec, Held, MemoryState, RecordExtras},
    line::now,
    shared::log_predates_changes,
    table_store::{Read, Store},
    SharedOptions, SqliteLog, StoreError, MAX_PAGE,
};

/// Entries one write of the new log takes, and one read of either.
const PAGE: u32 = 1024;
/// Differences named before the rest are only counted.
const NAMED: usize = 200;
/// Room asked for beyond what the files themselves need.
const SPARE: u64 = 64 * 1024 * 1024;

/// What the old store becomes once its records are in the log.
pub const KEPT_SUFFIX: &str = ".before-5081";
/// What the new log is written as until it has been compared.
const UNFINISHED_SUFFIX: &str = ".moving";

const MARKER_DDL: &str = "CREATE TABLE log (moved_to TEXT NOT NULL, note TEXT NOT NULL) STRICT;";
const MARKER_NOTE: &str = "This host's store moved to the engine log beside this file (flotilla-org/flotilla#5081). \
     The build before that cannot open it: install one that can.";

/// Why a store was not moved, or cannot be opened after a move.
#[derive(Debug, thiserror::Error)]
pub enum MoveError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("{what} {}: {error}", path.display())]
    File { what: &'static str, path: PathBuf, error: io::Error },
    #[error("moving the store needs {need} bytes free beside {}, for the log beside the old store, and {available} are: free some and start again; nothing was changed", path.display())]
    NoRoom { path: PathBuf, need: u64, available: u64 },
    #[error("the log written from {} does not hold what it does ({count} differences, the first: {first}); the old store is untouched", path.display())]
    Differs { path: PathBuf, count: usize, first: Difference },
    #[error("both {} and {} hold records, and the log has records the old store does not: they are two hosts' worth of writes, and starting on either would lose the other's; set the one to give up aside by hand", old.display(), new.display())]
    Both { old: PathBuf, new: PathBuf },
    #[error("{} says this host's store moved to {}, which is not there: restore it", old.display(), new.display())]
    Missing { old: PathBuf, new: PathBuf },
}

impl From<LogError> for MoveError {
    fn from(error: LogError) -> Self {
        MoveError::Store(error.into())
    }
}

impl From<rusqlite::Error> for MoveError {
    fn from(error: rusqlite::Error) -> Self {
        MoveError::Store(error.into())
    }
}

/// Something the new log holds otherwise than the old store: where, and of what sort, never what
/// either holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub log: String,
    /// The kind and name of the record it is of, when it is of one.
    pub record: Option<(String, String)>,
    pub what: &'static str,
}

impl std::fmt::Display for Difference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "log {}", self.log)?;
        if let Some((kind, name)) = &self.record {
            write!(f, ", {kind} `{name}`")?;
        }
        write!(f, ": {}", self.what)
    }
}

/// A step of a move, as it ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveStep {
    /// There is room for both files.
    Room,
    /// The new log is written, under a temporary name in a start's move.
    Written,
    /// It was read back and holds what the old store does.
    Compared,
    /// It has its name.
    InPlace,
    /// The old store has its second name.
    Kept,
    /// The marker has the old store's place.
    Marked,
}

impl MoveStep {
    pub fn describe(self) -> &'static str {
        match self {
            MoveStep::Room => "room for both files checked",
            MoveStep::Written => "log written",
            MoveStep::Compared => "log read back and compared",
            MoveStep::InPlace => "log put in place",
            MoveStep::Kept => "old store set aside",
            MoveStep::Marked => "marker left in its place",
        }
    }
}

/// What one log brought across.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MovedLog {
    pub log: String,
    pub position: u64,
    pub records: u64,
    pub deleted: u64,
    /// Its entries, and the changes they name.
    pub entries: u64,
    pub changes: u64,
}

/// What a move did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Moved {
    pub steps: Vec<(MoveStep, Duration)>,
    pub logs: Vec<MovedLog>,
    /// The bytes of the old store and of the log written from it.
    pub before: u64,
    pub after: u64,
    /// What differs: the first [`NAMED`] of them, and how many there are.
    pub differences: Vec<Difference>,
    pub differ: usize,
}

/// Told each step as it ends, before the next begins.
pub type OnStep<'a> = dyn FnMut(MoveStep) + 'a;

/// Times each step and tells it.
struct Steps<'a> {
    since: Instant,
    taken: Vec<(MoveStep, Duration)>,
    told: &'a mut OnStep<'a>,
}

impl Steps<'_> {
    fn done(&mut self, step: MoveStep) {
        self.taken.push((step, self.since.elapsed()));
        (self.told)(step);
        self.since = Instant::now();
    }
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().map(OsString::from).unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

fn file<T>(what: &'static str, path: &Path, result: io::Result<T>) -> Result<T, MoveError> {
    result.map_err(|error| MoveError::File { what, path: path.to_owned(), error })
}

/// Removes `path`, a file SQLite may have kept a journal beside, if it is there.
fn remove(path: &Path) -> Result<(), MoveError> {
    for path in [path.to_owned(), beside(path, "-wal"), beside(path, "-shm"), beside(path, "-journal")] {
        match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return file("remove", &path, Err(error)),
            _ => {}
        }
    }
    Ok(())
}

/// Puts `path`'s directory on disk, so what was renamed in it stays renamed.
fn sync_dir(path: &Path) -> Result<(), MoveError> {
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    // Windows opens no directory as a file, and orders renames itself.
    if cfg!(windows) {
        return Ok(());
    }
    file("sync", dir, fs::File::open(dir).and_then(|dir| dir.sync_all()))
}

/// Copies `path`'s write-ahead log back into it, so it is whole without one, and puts it on disk.
fn whole(path: &Path) -> Result<(), MoveError> {
    let conn = Connection::open(path)?;
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    conn.close().map_err(|(_, error)| error)?;
    file("sync", path, fs::File::open(path).and_then(|opened| opened.sync_all()))
}

/// The bytes `path` takes, with its write-ahead log.
fn size(path: &Path) -> Result<u64, MoveError> {
    let main = file("measure", path, fs::metadata(path))?.len();
    Ok(main + fs::metadata(beside(path, "-wal")).map_or(0, |wal| wal.len()))
}

/// Whether `path` is the marker a move leaves.
fn is_marker(path: &Path) -> Result<bool, MoveError> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let moved = "SELECT EXISTS (SELECT 1 FROM pragma_table_info('log') WHERE name = 'moved_to')";
    Ok(log_predates_changes(&conn)? && conn.query_row(moved, [], |row| row.get(0))?)
}

/// Writes the marker as `path`, in one rename over whatever has the name.
fn mark(path: &Path, new: &Path) -> Result<(), MoveError> {
    let unfinished = beside(path, UNFINISHED_SUFFIX);
    remove(&unfinished)?;
    let conn = Connection::open(&unfinished)?;
    conn.execute_batch(MARKER_DDL)?;
    let name = new.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    conn.execute("INSERT INTO log (moved_to, note) VALUES (?1, ?2)", [name.as_str(), MARKER_NOTE])?;
    conn.close().map_err(|(_, error)| error)?;
    file("sync", &unfinished, fs::File::open(&unfinished).and_then(|opened| opened.sync_all()))?;
    file("put in place", path, fs::rename(&unfinished, path))?;
    sync_dir(path)
}

/// Makes `new` the store a daemon opens, moving `old` into it if this host still keeps its records
/// there: what was moved, or none when there was nothing to. `available` says the bytes free where
/// a path is.
///
/// Afterwards `old` is the marker, so a build that would write its records there refuses to start.
pub fn settle<'a>(
    old: &Path,
    new: &Path,
    kinds: &KindRegistry,
    available: &dyn Fn(&Path) -> io::Result<u64>,
    told: &'a mut OnStep<'a>,
) -> Result<Option<Moved>, MoveError> {
    let unfinished = beside(new, UNFINISHED_SUFFIX);
    remove(&unfinished)?;
    let marked = !old.exists() || is_marker(old)?;
    if marked {
        if old.exists() && !new.exists() {
            return Err(MoveError::Missing { old: old.to_owned(), new: new.to_owned() });
        }
        if !old.exists() {
            // A host that never kept the old store: no older build may begin an empty one here. The
            // log is begun first, so that a marker always names one that is there.
            SqliteLog::open(new, SharedOptions::default())?.close()?;
            mark(old, new)?;
        }
        return Ok(None);
    }
    if new.exists() {
        // The marker is not in place, so no daemon has opened the log: it is a move cut short, and
        // is made again. One ahead of the old store is something else, and is not thrown away.
        if ahead(new, old, kinds)? {
            return Err(MoveError::Both { old: old.to_owned(), new: new.to_owned() });
        }
        remove(new)?;
    }
    let mut steps = Steps { since: Instant::now(), taken: Vec::new(), told };
    // The new file, and its write-ahead log while it is written, which can hold it all.
    let need = size(old)?.saturating_mul(2).saturating_add(SPARE);
    let available = file("measure the room beside", new, available(new.parent().unwrap_or(new)))?;
    if available < need {
        return Err(MoveError::NoRoom { path: new.to_owned(), need, available });
    }
    steps.done(MoveStep::Room);
    let mut moved = copy_timed(old, &unfinished, kinds, &mut steps)?;
    if let Some(first) = moved.differences.first() {
        let first = first.clone();
        remove(&unfinished)?;
        return Err(MoveError::Differs { path: old.to_owned(), count: moved.differ, first });
    }
    whole(&unfinished)?;
    file("put in place", new, fs::rename(&unfinished, new))?;
    sync_dir(new)?;
    steps.done(MoveStep::InPlace);
    whole(old)?;
    let kept = beside(old, KEPT_SUFFIX);
    // A second name for the one file, so that it is never without one, and the old path never
    // empty: the marker takes that in one step.
    match fs::hard_link(old, &kept) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            // The same file from a move cut short, or an earlier store: either way `old` is newer.
            file("replace", &kept, fs::remove_file(&kept))?;
            file("set aside", &kept, fs::hard_link(old, &kept))?;
        }
        // Where a file has only one name, a copy is the second.
        Err(_) => {
            file("set aside", &kept, fs::copy(old, &kept).map(drop))?;
            file("sync", &kept, fs::File::open(&kept).and_then(|opened| opened.sync_all()))?;
        }
        Ok(()) => {}
    }
    sync_dir(&kept)?;
    steps.done(MoveStep::Kept);
    mark(old, new)?;
    for journal in ["-wal", "-shm"] {
        let _ = fs::remove_file(beside(old, journal));
    }
    steps.done(MoveStep::Marked);
    moved.steps = steps.taken;
    Ok(Some(moved))
}

/// Whether the log at `new` holds more of any home than the store at `old`.
fn ahead(new: &Path, old: &Path, kinds: &KindRegistry) -> Result<bool, MoveError> {
    let held = Store::inspect(old, kinds.clone())?.positions()?;
    let log = SqliteLog::open(new, SharedOptions::default())?;
    Ok(log.logs()?.iter().any(|info| info.next > held.get(&info.name).copied().unwrap_or(0) + 1))
}

/// Writes `new`, a log that must not exist yet, from the store at `old`, which is only read; then
/// reads it back and compares it. What differs is in the result, not an error: a rehearsal reports
/// it all.
pub fn copy<'a>(old: &Path, new: &Path, kinds: &KindRegistry, told: &'a mut OnStep<'a>) -> Result<Moved, MoveError> {
    let mut steps = Steps { since: Instant::now(), taken: Vec::new(), told };
    let mut moved = copy_timed(old, new, kinds, &mut steps)?;
    moved.steps = steps.taken;
    Ok(moved)
}

fn copy_timed(old: &Path, new: &Path, kinds: &KindRegistry, steps: &mut Steps<'_>) -> Result<Moved, MoveError> {
    if new.exists() {
        let exists = io::Error::new(io::ErrorKind::AlreadyExists, "it is there already");
        return file("write", new, Err(exists));
    }
    let mut moved = Moved { before: size(old)?, ..Moved::default() };
    let mut store = Store::inspect(old, kinds.clone())?;
    let (positions, heard) = (store.positions()?, store.heard()?);
    let homes: BTreeSet<String> = positions.keys().chain(heard.keys()).cloned().collect();
    let codec = Codec::new(kinds);
    {
        let mut read = store.read()?;
        let log = SqliteLog::open(new, SharedOptions::default())?;
        for home in &homes {
            let position = positions.get(home).copied().unwrap_or(0);
            moved.logs.push(write_log(&mut read, &log, &codec, home, position, heard.get(home).copied())?);
        }
        log.close()?;
    }
    steps.done(MoveStep::Written);
    {
        let mut read = store.read()?;
        let mut found = Found { named: Vec::new(), count: 0 };
        let log = SqliteLog::open(new, SharedOptions::default())?;
        let mut state = MemoryState::new(kinds);
        start_logs(&log, &mut state, PageLimit::default()).map_err(StoreError::from)?;
        for home in &homes {
            let position = positions.get(home).copied().unwrap_or(0);
            compare_log(&mut read, &log, &state, &codec, (home, position, heard.get(home).copied()), &mut found)?;
        }
        for info in log.logs()?.iter().filter(|info| !homes.contains(&info.name)) {
            found.differs(&info.name, None, "the old store holds no such log");
        }
        (moved.differences, moved.differ) = (found.named, found.count);
        log.close()?;
    }
    moved.after = size(new)?;
    steps.done(MoveStep::Compared);
    Ok(moved)
}

/// A record or deleted name of the old store.
enum Old {
    Held(Box<Held>, BTreeMap<Hash, Vec<u8>>),
    Deleted(KindCode, String, u64),
}

/// Hands `each` every record and deleted name the old store holds of `home`, a kind at a time.
fn old_records(
    read: &mut Read<'_>,
    codec: &Codec,
    home: &str,
    mut each: impl FnMut(Old) -> Result<(), MoveError>,
) -> Result<(), MoveError> {
    for kind in codec.kinds() {
        let mut after = None;
        loop {
            let ids = read.identity_page(home, kind, after, MAX_PAGE)?;
            let Some(last) = ids.last().copied() else { break };
            after = Some(last);
            for id in ids {
                match read.load_snapshot(id)? {
                    Some(snapshot) => {
                        let mut rows = snapshot.rows;
                        let documents = std::mem::take(&mut rows.objects);
                        let record = StateRecord {
                            kind,
                            name: snapshot.name,
                            position: snapshot.version,
                            created: read.created(id)?,
                            made_by: By::Nobody,
                            why: read.last_change(id)?.as_ref().map(Why::from),
                            rows,
                            unread: false,
                        };
                        let held = Held { record, marked: snapshot.unread, extras: RecordExtras::default() };
                        each(Old::Held(Box::new(held), documents))?;
                    }
                    None => {
                        // One at 0 is only a name something else mentions.
                        if let Some((identity, position)) = read.identity(id)?.filter(|(_, position)| *position > 0) {
                            each(Old::Deleted(kind, identity.name, position))?;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Hands `each` every entry the old store holds of `home`, each page in order with the changes it
/// is the first to name.
fn old_entries(read: &mut Read<'_>, home: &str, mut each: impl FnMut(Vec<Entry>) -> Result<(), MoveError>) -> Result<(), MoveError> {
    let (mut after, mut named) = (0, BTreeSet::new());
    loop {
        let events: Vec<Event> = read.changes_since(home, after, PAGE)?;
        let Some(last) = events.last().map(|event| event.home_seq) else { return Ok(()) };
        after = last;
        let mut entries = Vec::with_capacity(events.len() * 2);
        for event in events {
            if named.insert(event.change) {
                let missing = || StoreError::MissingChange { home: home.to_owned(), seq: event.change };
                entries.push(Entry::Change(read.change(home, event.change)?.ok_or_else(missing)?));
            }
            entries.push(Entry::Event(event));
        }
        entries.sort_by_key(Entry::position);
        each(entries)?;
    }
}

/// Writes `home`'s log: its state as a starting snapshot at the position it is held through, then
/// each entry it still has, from before it.
fn write_log(
    read: &mut Read<'_>,
    log: &SqliteLog,
    codec: &Codec,
    home: &str,
    position: u64,
    heard: Option<Timestamp>,
) -> Result<MovedLog, MoveError> {
    let mut moved = MovedLog { log: home.to_owned(), position, ..MovedLog::default() };
    let write = |steps| log.queue(LogWrite { link: None, steps }).and_then(|queued| queued.wait());
    if position > 0 {
        let mut kinds: BTreeMap<KindCode, (Vec<Held>, BTreeMap<String, u64>)> = BTreeMap::new();
        let mut documents = BTreeMap::new();
        old_records(read, codec, home, |old| {
            match old {
                Old::Held(held, named) => {
                    moved.records += 1;
                    documents.extend(named);
                    kinds.entry(held.record.kind).or_default().0.push(*held);
                }
                Old::Deleted(kind, name, position) => {
                    moved.deleted += 1;
                    kinds.entry(kind).or_default().1.insert(name, position);
                }
            }
            Ok(())
        })?;
        let mut parts: Vec<SnapshotPart> = Vec::with_capacity(kinds.len());
        for (kind, (mut records, deleted)) in kinds {
            records.sort_by(|left, right| left.record.name.cmp(&right.record.name));
            let written = codec.write_held(kind, records, &deleted, &mut parts);
            written.map_err(|error| part_refused(home, kind.as_str(), error)).map_err(StoreError::from)?;
        }
        parts.sort_by(|left, right| left.kind.cmp(&right.kind));
        write(vec![LogStep::Replace(FullCopy { log: home.to_owned(), position, saved_at: now(), parts, documents, carried: Vec::new() })])?;
        old_entries(read, home, |entries| {
            let changes = entries.iter().filter(|entry| matches!(entry, Entry::Change(_))).count() as u64;
            moved.changes += changes;
            moved.entries += entries.len() as u64 - changes;
            Ok(write(vec![LogStep::Carry { log: home.to_owned(), entries }])?)
        })?;
    }
    if let Some(at) = heard {
        write(vec![LogStep::Hear { log: home.to_owned(), at }])?;
    }
    Ok(moved)
}

/// What a comparison found.
struct Found {
    named: Vec<Difference>,
    count: usize,
}

impl Found {
    fn differs(&mut self, log: &str, record: Option<(&str, &str)>, what: &'static str) {
        self.count += 1;
        if self.named.len() < NAMED {
            let record = record.map(|(kind, name)| (kind.to_owned(), name.to_owned()));
            self.named.push(Difference { log: log.to_owned(), record, what });
        }
    }
}

/// Compares `home` in the new log, whose state is `state`, with the old store.
fn compare_log(
    read: &mut Read<'_>,
    log: &SqliteLog,
    state: &MemoryState,
    codec: &Codec,
    (home, position, heard): (&str, u64, Option<Timestamp>),
    found: &mut Found,
) -> Result<(), MoveError> {
    let Some(info) = log.info(home)? else {
        found.differs(home, None, "the log is not there");
        return Ok(());
    };
    if info.next != position + 1 || state.through(home) != position {
        found.differs(home, None, "it does not carry on from the position it was held through");
    }
    if info.heard_at != heard {
        found.differs(home, None, "when it was last heard");
    }
    let mut left: BTreeSet<(KindCode, String)> = state.names(home).collect();
    old_records(read, codec, home, |old| {
        match old {
            Old::Held(held, documents) => {
                let (kind, name) = (held.record.kind, held.record.name.as_str());
                left.remove(&(kind, name.to_owned()));
                let what = match state.held(home, kind, name) {
                    None => Some("the record is missing"),
                    Some(new) if new.record.rows != held.record.rows => Some("the record's rows"),
                    Some(new) if new.record != held.record => Some("the record's position, creation or cause"),
                    Some(new) if new != *held => Some("whether the record is unread, or what of it this build does not know"),
                    Some(_) => None,
                };
                if let Some(what) = what {
                    found.differs(home, Some((kind.as_str(), name)), what);
                }
                let mut hashes = BTreeSet::new();
                row_documents(&held.record.rows, &mut hashes);
                let kept = log.documents(&hashes.iter().copied().collect::<Vec<_>>())?;
                if kept != documents {
                    found.differs(home, Some((kind.as_str(), name)), "a document the record names");
                }
            }
            Old::Deleted(kind, name, position) => {
                left.remove(&(kind, name.clone()));
                if state.gone(home, kind, &name) != Some(position) {
                    found.differs(home, Some((kind.as_str(), &name)), "the deleted record");
                }
            }
        }
        Ok(())
    })?;
    for (kind, name) in left {
        found.differs(home, Some((kind.as_str(), &name)), "the old store holds no such record");
    }
    let mut from = 1;
    let mut seen: BTreeSet<u64> = BTreeSet::new();
    old_entries(read, home, |entries| {
        for entry in entries {
            seen.insert(entry.position());
            let new = log.entry(home, entry.position())?;
            let new = new.map(|logged| Ok::<_, LogError>((log.documents(&logged.documents)?, logged))).transpose()?;
            let new = new.and_then(|(documents, logged)| logged.with_documents(&documents));
            if new.as_ref() != Some(&entry) {
                found.differs(home, entry.record(), if new.is_some() { "an entry" } else { "an entry is missing" });
            }
        }
        Ok(())
    })?;
    loop {
        let page = log.read(home, from, PageLimit { entries: PAGE, ..PageLimit::default() })?.entries;
        let Some(last) = page.last().map(Logged::position) else { return Ok(()) };
        for logged in page.iter().filter(|logged| !seen.contains(&logged.position())) {
            found.differs(home, logged.entry.record(), "the old store holds no such entry");
        }
        from = last + 1;
    }
}
