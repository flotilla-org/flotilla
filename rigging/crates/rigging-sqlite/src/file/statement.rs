//! Statements over a `rusqlite` connection.

use std::ops::ControlFlow;

use rusqlite::{
    CachedStatement, Connection, ErrorCode, ffi,
    types::{ToSqlOutput, ValueRef as SqlRef},
};

use crate::{
    Error, Row, ToValue, ValueRef,
    store::{Columns, Each, Transaction},
};

/// SQLite's error as this crate's.
pub(super) fn error(source: rusqlite::Error) -> Error {
    let rusqlite::Error::SqliteFailure(failure, _) = &source else { return Error::Sql(source.to_string()) };
    let message = source.to_string();
    match failure.code {
        ErrorCode::DiskFull => Error::Full(message),
        // Making room for the write-ahead log's index fails only for want of it.
        _ if failure.extended_code == ffi::SQLITE_IOERR_SHMSIZE => Error::Full(message),
        ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => Error::Busy(message),
        ErrorCode::ConstraintViolation => Error::Constraint(message),
        ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase => Error::Damaged(message),
        ErrorCode::TooBig => Error::Limit(message),
        _ => Error::Sql(message),
    }
}

/// A transaction on a connection, rolled back when dropped.
pub(super) struct Open<'c> {
    conn: &'c Connection,
    writes: bool,
}

impl<'c> Open<'c> {
    /// One that writes takes its turn at the start: SQLite waits for another process there, but
    /// refuses at once a transaction that has read and then asks to write.
    pub(super) fn begin(conn: &'c Connection, writes: bool) -> Result<Self, Error> {
        conn.execute_batch(if writes { "BEGIN IMMEDIATE" } else { "BEGIN DEFERRED" }).map_err(error)?;
        Ok(Self { conn, writes })
    }

    pub(super) fn conn(&self) -> &'c Connection {
        self.conn
    }

    pub(super) fn commit(self) -> Result<(), Error> {
        self.still_open()?;
        self.conn.execute_batch("COMMIT").map_err(error)
    }

    /// Begins a part that can be undone alone.
    pub(super) fn begin_part(&self) -> Result<(), Error> {
        self.still_open()?;
        self.conn.execute_batch("SAVEPOINT part").map_err(error)
    }

    pub(super) fn end_part(&self, keep: bool) -> Result<(), Error> {
        self.still_open()?;
        self.conn.execute_batch(if keep { "RELEASE part" } else { "ROLLBACK TO part; RELEASE part" }).map_err(error)
    }

    /// SQLite ends a whole transaction itself on some failures, a full disk's among them. A function
    /// that carried on after one would then write outside any transaction.
    fn still_open(&self) -> Result<(), Error> {
        match self.conn.is_autocommit() {
            true => Err(Error::Full("the transaction was undone by an earlier statement's failure".into())),
            false => Ok(()),
        }
    }

    fn statement(&self, sql: &str, params: &[&dyn ToValue]) -> Result<CachedStatement<'c>, Error> {
        self.still_open()?;
        let mut statement = self.conn.prepare_cached(sql).map_err(error)?;
        if !self.writes && !statement.readonly() {
            return Err(Error::ReadOnly(sql.into()));
        }
        if statement.parameter_count() != params.len() {
            return Err(Error::Sql(format!("{} parameters for the {} of: {sql}", params.len(), statement.parameter_count())));
        }
        for (index, param) in params.iter().enumerate() {
            statement.raw_bind_parameter(index + 1, Bound(param.to_value()?)).map_err(error)?;
        }
        Ok(statement)
    }
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        if !self.conn.is_autocommit()
            && let Err(error) = self.conn.execute_batch("ROLLBACK")
        {
            tracing::warn!(%error, "rolling back a SQLite transaction");
        }
    }
}

impl Transaction for Open<'_> {
    fn execute(&self, sql: &str, params: &[&dyn ToValue]) -> Result<u64, Error> {
        let changed = self.statement(sql, params)?.raw_execute().map_err(error)?;
        Ok(changed as u64)
    }

    fn rows(&self, sql: &str, params: &[&dyn ToValue], each: Each<'_>) -> Result<(), Error> {
        let mut statement = self.statement(sql, params)?;
        let mut rows = statement.raw_query();
        while let Some(row) = rows.next().map_err(error)? {
            if let ControlFlow::Break(()) = each(&Row(&SqlRow(row))) {
                break;
            }
        }
        Ok(())
    }

    fn script(&self, sql: &str) -> Result<(), Error> {
        self.still_open()?;
        self.conn.execute_batch(sql).map_err(error)
    }
}

struct Bound<'a>(ValueRef<'a>);

impl rusqlite::ToSql for Bound<'_> {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::Borrowed(match self.0 {
            ValueRef::Null => SqlRef::Null,
            ValueRef::Integer(value) => SqlRef::Integer(value),
            ValueRef::Real(value) => SqlRef::Real(value),
            ValueRef::Text(value) => SqlRef::Text(value.as_bytes()),
            ValueRef::Bytes(value) => SqlRef::Blob(value),
        }))
    }
}

struct SqlRow<'r, 's>(&'r rusqlite::Row<'s>);

impl Columns for SqlRow<'_, '_> {
    fn column(&self, column: usize) -> Result<ValueRef<'_>, Error> {
        Ok(match self.0.get_ref(column).map_err(error)? {
            SqlRef::Null => ValueRef::Null,
            SqlRef::Integer(value) => ValueRef::Integer(value),
            SqlRef::Real(value) => ValueRef::Real(value),
            SqlRef::Text(value) => {
                let text = std::str::from_utf8(value).map_err(|error| Error::Damaged(format!("text in column {column}: {error}")))?;
                ValueRef::Text(text)
            }
            SqlRef::Blob(value) => ValueRef::Bytes(value),
        })
    }
}
