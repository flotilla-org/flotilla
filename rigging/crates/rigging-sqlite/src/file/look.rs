//! What a store's file holds, whatever kind of store it is, read without changing it.

use std::{fs, path::Path, time::Duration};

use rusqlite::{Connection, OpenFlags, config::DbConfig};

use super::{beside, statement::error};
use crate::Error;

/// What [`look`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    /// The version its store wrote.
    pub version: i64,
    /// The bytes of the file, and of the write-ahead log beside it.
    pub bytes: u64,
    pub log_bytes: u64,
    /// Every table and its rows, by name.
    pub tables: Vec<(String, u64)>,
    /// What SQLite's checks found wrong: nothing, in a sound file.
    pub problems: Vec<String>,
}

/// A connection that only reads the file at `path`, which another process may be writing.
///
/// It could write, so that when it is the last to close it removes what SQLite put beside the file:
/// one opened to read leaves that there.
pub(super) fn reader(path: &Path) -> Result<Connection, Error> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(error)?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(error)?;
    if has_log(path) {
        keep_log(&conn, true)?;
    }
    conn.execute_batch("PRAGMA query_only = ON").map_err(error)?;
    Ok(conn)
}

/// Whether a write-ahead log was left beside `path`, by a process that died or has it open.
pub(super) fn has_log(path: &Path) -> bool {
    fs::metadata(beside(path, "-wal")).is_ok_and(|log| log.len() > 0)
}

/// Whether `conn`, if it is the last to close, leaves the log as it is. SQLite would copy it into
/// the file.
pub(super) fn keep_log(conn: &Connection, keep: bool) -> Result<(), Error> {
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, keep).map(drop).map_err(error)
}

/// Looks at the store at `path`: open, here or in another process, or closed.
pub fn look(path: &Path) -> Result<Look, Error> {
    let size = |path: &Path| fs::metadata(path).map_or(0, |file| file.len());
    let conn = reader(path)?;
    // One view of the store for all of it.
    conn.execute_batch("BEGIN DEFERRED").map_err(error)?;
    let version = conn.pragma_query_value(None, "user_version", |row| row.get(0)).map_err(error)?;
    let list = |sql: &str| -> rusqlite::Result<Vec<String>> { conn.prepare(sql)?.query_map([], |row| row.get(0))?.collect() };
    let mut problems = Vec::new();
    for (check, sql) in [
        ("integrity", "SELECT integrity_check FROM pragma_integrity_check WHERE integrity_check <> 'ok'"),
        (
            "foreign key",
            "SELECT 'a row of ' || \"table\" || ' names a row of ' || parent || ' that is not there' FROM pragma_foreign_key_check",
        ),
    ] {
        match list(sql) {
            Ok(found) => problems.extend(found),
            // Damage enough to stop a check is reported, and does not hide the rest.
            Err(error) => problems.push(format!("the {check} check stopped: {error}")),
        }
    }
    let names = list("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name").map_err(error)?;
    let mut tables = Vec::with_capacity(names.len());
    for name in names {
        let count = format!("SELECT count(*) FROM \"{}\"", name.replace('"', "\"\""));
        match conn.query_row(&count, [], |row| row.get::<_, i64>(0)) {
            Ok(rows) => tables.push((name, rows.unsigned_abs())),
            Err(error) => problems.push(format!("{name} cannot be counted: {error}")),
        }
    }
    Ok(Look { version, bytes: size(path), log_bytes: size(&beside(path, "-wal")), tables, problems })
}
