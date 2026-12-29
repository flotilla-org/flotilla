//! The local file's driver.
//!
//! A [`File`] keeps SQLite's write-ahead log beside the store and flushes it at every commit, so a
//! [`write`](Database::write) that returns is already on disk. Files and the directory they are in
//! are private to this account.

mod checkpoints;
mod copy;
mod look;
mod private;
mod shared;
mod statement;

use std::{
    future::Future,
    io,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use rusqlite::{Connection, OpenFlags};

pub use self::{
    checkpoints::{WalCheckpoints, WalPolicy, WalReading},
    copy::{copy, upgrade_copy},
    look::{Look, look},
    shared::{Held, Jobs, Readers, Reading, Shared, SharedOptions},
};
use self::{
    copy::UpgradeCopy,
    look::{has_log, keep_log},
    statement::{Open, error},
};
use crate::{
    Database, Error, Read, Store, Write,
    store::{Found, Owner},
};

/// How a [`File`] is opened and looked after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// How long a write waits for another process that is writing.
    pub wait: Duration,
    /// How long the copy made before an upgrade is kept.
    pub keep_copy: Duration,
    /// Whether a directory that is already there is made private to this account too. One this
    /// crate makes always is. Not for a store beside other programs' files.
    pub private_directory: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { wait: Duration::from_secs(5), keep_copy: Duration::from_secs(7 * 24 * 60 * 60), private_directory: true }
    }
}

/// A store on a local file, or in memory. One connection serves its reads and writes in turn.
#[derive(Debug)]
pub struct File {
    conn: Mutex<Connection>,
    copy: Mutex<Option<UpgradeCopy>>,
}

impl File {
    /// Opens the store at `path`, making it when there is none.
    ///
    /// A file of something else's, or of a later build's, is refused and left as it was. One of an
    /// earlier version is copied beside itself, to [`upgrade_copy`]'s path, then upgraded.
    pub fn open(path: &Path, store: &Store, options: Options) -> Result<Self, Error> {
        let (conn, copy) = connect(path, store, options)?;
        Ok(Self { conn: Mutex::new(conn), copy: Mutex::new(copy) })
    }

    /// A store in memory, gone when it is dropped: for tests of a store's own logic. Test restarts
    /// and what survives them on a file.
    pub fn in_memory(store: &Store) -> Result<Self, Error> {
        let conn = Connection::open_in_memory().map_err(error)?;
        conn.pragma_update(None, "foreign_keys", true).map_err(error)?;
        prepare(&conn, store, None)?;
        Ok(Self { conn: Mutex::new(conn), copy: Mutex::new(None) })
    }

    /// The connection. A panic in another caller's function rolled its transaction back, so what it
    /// leaves is sound.
    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Database for File {
    fn read<T, E: From<Error>>(&self, read: impl FnOnce(&Read<'_>) -> Result<T, E>) -> Result<T, E> {
        let conn = self.conn();
        // Nothing was written, so ending it by rolling back loses nothing.
        let open = Open::begin(&conn, false)?;
        read(&Read(&open))
    }

    /// One that returns is on disk: the commit flushes the write-ahead log.
    fn write<T, E: From<Error>>(&self, write: impl FnOnce(&Write<'_>) -> Result<T, E>) -> Result<T, E> {
        remove_if_old(&self.copy);
        let conn = self.conn();
        let open = Open::begin(&conn, true)?;
        let written = write(&Write(Read(&open)))?;
        open.commit()?;
        Ok(written)
    }

    /// At once: every write is on disk when it returns.
    fn durable(&self) -> impl Future<Output = Result<(), Error>> {
        std::future::ready(Ok(()))
    }
}

/// A connection that writes the store at `path`, made or upgraded as [`File::open`] says, and the
/// copy an upgrade left.
fn connect(path: &Path, store: &Store, options: Options) -> Result<(Connection, Option<UpgradeCopy>), Error> {
    let at = |error: Error| match error {
        Error::Sql(message) => Error::Sql(format!("{}: {message}", path.display())),
        error => error,
    };
    let made = make(path)?;
    let conn = accept(path, store, options).map_err(at)?;
    // Only once the file is known to be this store's.
    if options.private_directory && !made {
        private::directory(parent(path)).map_err(io_error("make private", parent(path)))?;
    }
    private::file(path).map_err(io_error("make private", path))?;
    // SQLite gives what it keeps beside the file the file's permissions when it makes them, which for
    // these was before now: as the file was accepted, or by a process that left them.
    for suffix in ["-wal", "-shm"] {
        let kept = beside(path, suffix);
        match private::file(&kept) {
            Err(source) if source.kind() != io::ErrorKind::NotFound => return Err(io_error("make private", &kept)(source)),
            _ => {}
        }
    }
    settle(&conn).map_err(at)?;
    prepare(&conn, store, Some(path)).map_err(at)?;
    Ok((conn, UpgradeCopy::kept(path, options.keep_copy)))
}

fn remove_if_old(copy: &Mutex<Option<UpgradeCopy>>) {
    let mut copy = copy.lock().unwrap_or_else(PoisonError::into_inner);
    if copy.as_ref().is_some_and(UpgradeCopy::is_old) {
        *copy = None;
    }
}

fn io_error(what: &str, path: &Path) -> impl FnOnce(io::Error) -> Error {
    let what = format!("{what} {}", path.display());
    move |source| Error::Io { what, source }
}

fn parent(path: &Path) -> &Path {
    path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

/// Makes the file, empty and private from the start, and the directories it needs. Says whether it
/// made the one it is in.
fn make(path: &Path) -> Result<bool, Error> {
    let directory = parent(path);
    let made = !directory.exists();
    if made {
        private::create_directory(directory).map_err(io_error("create", directory))?;
    }
    match private::create_file(path) {
        Ok(_) => private::flush_directory(directory).map_err(io_error("flush", directory))?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(io_error("create", path)(error)),
    }
    Ok(made)
}

/// The path SQLite gives a file it keeps beside `path`.
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// A connection to `path`, whose file is new or this store's. Nothing has been written through it.
fn accept(path: &Path, store: &Store, options: Options) -> Result<Connection, Error> {
    let left = has_log(path);
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(error)?;
    conn.busy_timeout(options.wait).map_err(error)?;
    // A file whose log was left behind is changed by the last connection to close, which copies the
    // log into it. A refused one must not be.
    if left {
        keep_log(&conn, true)?;
    }
    {
        let open = Open::begin(&conn, false)?;
        version(&open, store)?;
    }
    if left {
        keep_log(&conn, false)?;
    }
    Ok(conn)
}

/// Sets how the file is written: this can change the file, so only an accepted one comes here.
fn settle(conn: &Connection) -> Result<(), Error> {
    loop {
        // A new file, or one from before this crate, changes to the write-ahead log here. That needs
        // the file alone, and SQLite does not wait for it.
        match conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get::<_, String>(0)).map_err(error) {
            Ok(mode) if mode == "wal" => break,
            Ok(mode) => return Err(Error::Limit(format!("this file system cannot keep a write-ahead log: SQLite uses {mode}"))),
            // It does wait to begin this, for as long as a write waits, and then whoever had the
            // file has changed it, or it is free to change.
            Err(Error::Busy(_)) => conn.execute_batch("BEGIN EXCLUSIVE; ROLLBACK").map_err(error)?,
            Err(error) => return Err(error),
        }
    }
    conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;").map_err(error)
}

/// What marks a file as `name`'s: SQLite's own field for it, `application_id`, from the name.
fn mark(name: &str) -> i32 {
    let hash = name.bytes().fold(0x811c_9dc5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    // Zero is a file nobody marked.
    i32::try_from(hash >> 1).unwrap_or(i32::MAX).max(1)
}

/// The store's version, 0 for a new one, or why the file is refused.
fn version(open: &Open<'_>, store: &Store) -> Result<u32, Error> {
    let read = Read(open);
    let pragma = |name: &str| open.conn().pragma_query_value(None, name, |row| row.get::<_, i64>(0));
    let refuse = |source| match source {
        rusqlite::Error::SqliteFailure(failure, _) if failure.code == rusqlite::ErrorCode::NotADatabase => {
            Error::NotThisStore { store: store.name, reason: "it is not a SQLite file".into() }
        }
        other => error(other),
    };
    let version = pragma("user_version").map_err(refuse)?;
    let owner = match pragma("application_id").map_err(refuse)? {
        0 => Owner::Unmarked,
        id if id == i64::from(mark(store.name)) => Owner::ThisStore,
        id => Owner::Other(format!("it is marked as another kind of store, {id:#x}")),
    };
    let nothing: bool = open.conn().query_row("SELECT NOT EXISTS (SELECT 1 FROM sqlite_schema)", [], |row| row.get(0)).map_err(refuse)?;
    let empty = nothing && version == 0 && matches!(owner, Owner::Unmarked);
    store.recognise(&Found { empty, owner, version }, &read)
}

/// Makes a new store's tables, or upgrades an earlier version's after copying the file.
fn prepare(conn: &Connection, store: &Store, path: Option<&Path>) -> Result<(), Error> {
    // Looked at again with other processes kept from writing: one may have done this since.
    let open = Open::begin(conn, true)?;
    let from = version(&open, store)?;
    if from == store.version {
        return Ok(());
    }
    if let Some(path) = path.filter(|_| from > 0) {
        copy::before_upgrade(path, store, from)?;
    }
    (store.prepare)(&Write(Read(&open)), from)?;
    conn.pragma_update(None, "application_id", mark(store.name)).map_err(error)?;
    conn.pragma_update(None, "user_version", store.version).map_err(error)?;
    open.commit()
}
