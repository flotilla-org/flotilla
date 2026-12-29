//! What a store's file holds, whatever kind of store it is, read without changing it.

use std::{fs, path::Path, time::Duration};

use rusqlite::{Connection, OpenFlags};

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
pub(super) fn reader(path: &Path) -> Result<Connection, Error> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(error)?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(error)?;
    Ok(conn)
}

/// Looks at the store at `path`: open, here or in another process, or closed.
pub fn look(path: &Path) -> Result<Look, Error> {
    let size = |path: &Path| fs::metadata(path).map_or(0, |file| file.len());
    let conn = reader(path)?;
    // One view of the store for all of it.
    conn.execute_batch("BEGIN DEFERRED").map_err(error)?;
    let version = conn.pragma_query_value(None, "user_version", |row| row.get(0)).map_err(error)?;
    let list = |sql: &str| -> rusqlite::Result<Vec<String>> { conn.prepare(sql)?.query_map([], |row| row.get(0))?.collect() };
    let mut problems = list("PRAGMA integrity_check").map_err(error)?;
    problems.retain(|problem| problem != "ok");
    problems.extend(
        list("SELECT 'a row of ' || \"table\" || ' names a row of ' || parent || ' that is not there' FROM pragma_foreign_key_check")
            .map_err(error)?,
    );
    let names = list("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name").map_err(error)?;
    let mut tables = Vec::with_capacity(names.len());
    for name in names {
        let count = format!("SELECT count(*) FROM \"{}\"", name.replace('"', "\"\""));
        match conn.query_row(&count, [], |row| row.get::<_, i64>(0)) {
            Ok(rows) => tables.push((name, rows.unsigned_abs())),
            // A damaged table is reported, and does not hide the others.
            Err(error) => problems.push(format!("{name} cannot be counted: {error}")),
        }
    }
    Ok(Look { version, bytes: size(path), log_bytes: size(&beside(path, "-wal")), tables, problems })
}
