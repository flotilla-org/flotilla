use std::{any::type_name, io, ops::ControlFlow, ops::Deref};

use crate::{Error, FromValue, ToValue, ValueRef};

/// One kind of store: what it is called, the version of its tables this build writes, and how to
/// make them.
#[derive(Debug, Clone, Copy)]
pub struct Store {
    /// Tells this store's data from another's. It never changes.
    pub name: &'static str,
    /// The version this build writes, from 1. Anything later is refused.
    pub version: u32,
    /// Makes the tables when `from` is 0, and otherwise upgrades those of version `from`. It runs in
    /// one transaction with the new version.
    pub prepare: fn(write: &Write<'_>, from: u32) -> Result<(), Error>,
    /// The version of a store with tables in it and no name, given the version number it carries:
    /// one written before it was opened through this crate. `None`, or no function, refuses it as
    /// something else's.
    pub unmarked: Option<Unmarked>,
}

type Unmarked = fn(read: &Read<'_>, version: i64) -> Result<Option<u32>, Error>;

/// What a driver found where a store should be.
pub(crate) struct Found {
    /// Whether there are tables or a version there at all.
    pub empty: bool,
    pub owner: Owner,
    pub version: i64,
}

pub(crate) enum Owner {
    ThisStore,
    Unmarked,
    /// Something else, which says what it is.
    Other(String),
}

impl Store {
    /// The version of what was found, 0 when there is nothing, or why it is refused.
    pub(crate) fn recognise(&self, found: &Found, read: &Read<'_>) -> Result<u32, Error> {
        let refused = |reason: String| Error::NotThisStore { store: self.name, reason };
        let version = match &found.owner {
            _ if found.empty => return Ok(0),
            Owner::Other(what) => return Err(refused(what.clone())),
            Owner::ThisStore => found.version,
            Owner::Unmarked => {
                let known = self.unmarked.map_or(Ok(None), |unmarked| unmarked(read, found.version))?;
                i64::from(known.ok_or_else(|| refused("it has tables of something else's".into()))?)
            }
        };
        match u32::try_from(version) {
            Ok(version) if version <= self.version && version > 0 => Ok(version),
            _ if version > i64::from(self.version) => Err(Error::Later { store: self.name, found: version, known: self.version }),
            _ => Err(refused(format!("its version is {version}"))),
        }
    }
}

/// Where a store's data is. Its calls block, and are the same on every driver.
pub trait Database {
    /// Runs `read` over one unchanging view of the store.
    fn read<T, E: From<Error>>(&self, read: impl FnOnce(&Read<'_>) -> Result<T, E>) -> Result<T, E>;

    /// Runs `write` as one transaction: when it fails, or its result cannot be kept, nothing in it
    /// was done. It cannot call [`read`](Self::read) or `write` again: `Write` reads too.
    ///
    /// When this returns, the write can be read. Whether it is on disk is
    /// [`durable`](Self::durable)'s to say, and each driver's own documentation says what it
    /// promises before that.
    fn write<T, E: From<Error>>(&self, write: impl FnOnce(&Write<'_>) -> Result<T, E>) -> Result<T, E>;

    /// Completes once every write that returned before this call would survive the machine stopping.
    fn durable(&self) -> impl Future<Output = Result<(), Error>>;
}

/// A row of a query's result.
pub struct Row<'r>(pub(crate) &'r dyn Columns);

pub(crate) trait Columns {
    fn column(&self, column: usize) -> Result<ValueRef<'_>, Error>;
}

impl Row<'_> {
    /// Column `column`, counted from 0.
    pub fn get<T: FromValue>(&self, column: usize) -> Result<T, Error> {
        let value = self.0.column(column)?;
        T::from_value(value).ok_or(Error::Type { column, found: value.kind(), wanted: type_name::<T>() })
    }

    /// Column `column` where it lies, without copying it.
    pub fn value(&self, column: usize) -> Result<ValueRef<'_>, Error> {
        self.0.column(column)
    }
}

pub(crate) type Each<'e> = &'e mut dyn FnMut(&Row<'_>) -> ControlFlow<()>;

/// A driver's transaction.
pub(crate) trait Transaction {
    fn execute(&self, sql: &str, params: &[&dyn ToValue]) -> Result<u64, Error>;
    fn rows(&self, sql: &str, params: &[&dyn ToValue], each: Each<'_>) -> Result<(), Error>;
    fn script(&self, sql: &str) -> Result<(), Error>;
    fn bytes(&self, at: BytesAt<'_>) -> Result<Box<dyn io::Read + '_>, Error>;
    fn fill(&self, at: BytesAt<'_>, from: &mut dyn io::Read) -> Result<(), Error>;
}

/// One row's bytes in one column, by the table's `rowid`.
#[derive(Debug, Clone, Copy)]
pub struct BytesAt<'a> {
    pub table: &'a str,
    pub column: &'a str,
    pub row: i64,
}

/// Reads of one transaction. A statement's parameters are `?1`, `?2` and so on.
pub struct Read<'t>(pub(crate) &'t dyn Transaction);

impl Read<'_> {
    /// Every row, as `each` makes of it.
    pub fn query<T, E: From<Error>>(
        &self,
        sql: &str,
        params: &[&dyn ToValue],
        mut each: impl FnMut(&Row<'_>) -> Result<T, E>,
    ) -> Result<Vec<T>, E> {
        let mut rows = Vec::new();
        self.walk(sql, params, |row| {
            rows.push(each(row)?);
            Ok::<_, E>(ControlFlow::Continue(()))
        })?;
        Ok(rows)
    }

    /// The first row, if there is one.
    pub fn first<T, E: From<Error>>(
        &self,
        sql: &str,
        params: &[&dyn ToValue],
        each: impl Fn(&Row<'_>) -> Result<T, E>,
    ) -> Result<Option<T>, E> {
        let mut first = None;
        self.walk(sql, params, |row| {
            first = Some(each(row)?);
            Ok::<_, E>(ControlFlow::Break(()))
        })?;
        Ok(first)
    }

    /// Each row in turn, until `each` breaks off.
    pub fn walk<E: From<Error>>(
        &self,
        sql: &str,
        params: &[&dyn ToValue],
        mut each: impl FnMut(&Row<'_>) -> Result<ControlFlow<()>, E>,
    ) -> Result<(), E> {
        let mut failed = None;
        let ran = self.0.rows(sql, params, &mut |row| {
            each(row).unwrap_or_else(|error| {
                failed = Some(error);
                ControlFlow::Break(())
            })
        });
        match failed {
            Some(error) => Err(error),
            None => Ok(ran?),
        }
    }

    /// The bytes at `at`, read as they are asked for: for a value too large to hold. A Durable
    /// Object lends none so.
    pub fn bytes(&self, at: BytesAt<'_>) -> Result<impl io::Read, Error> {
        self.0.bytes(at)
    }

    /// The store's tables, by name.
    pub fn tables(&self) -> Result<Vec<String>, Error> {
        // `_cf_` is Cloudflare's own, and `sqlite_` SQLite's.
        const TABLES: &str = "SELECT name FROM sqlite_schema WHERE type = 'table' \
             AND substr(name, 1, 7) <> 'sqlite_' AND substr(name, 1, 4) <> '_cf_' AND substr(name, 1, 14) <> 'rigging_sqlite' ORDER BY name";
        self.query(TABLES, &[], |row| row.get(0))
    }

    /// The columns of `table`, in order; none when there is no such table.
    pub fn columns(&self, table: &str) -> Result<Vec<String>, Error> {
        self.query("SELECT name FROM pragma_table_info(?1) ORDER BY cid", &[&table], |row| row.get(0))
    }
}

/// Reads and writes of one transaction.
pub struct Write<'t>(pub(crate) Read<'t>);

impl<'t> Deref for Write<'t> {
    type Target = Read<'t>;

    fn deref(&self) -> &Read<'t> {
        &self.0
    }
}

impl Write<'_> {
    /// Runs one statement that returns no rows, and says how many it inserted, changed or deleted.
    /// One with `RETURNING` is a [`query`](Read::query).
    pub fn execute(&self, sql: &str, params: &[&dyn ToValue]) -> Result<u64, Error> {
        self.0.0.execute(sql, params)
    }

    /// Writes what `from` gives over the bytes at `at`, a piece at a time: for a value too large to
    /// hold, put there as `zeroblob(length)`. `from` must give exactly that length. A Durable Object
    /// takes none so.
    pub fn fill(&self, at: BytesAt<'_>, from: &mut dyn io::Read) -> Result<(), Error> {
        self.0.0.fill(at, from)
    }

    /// Runs any number of statements without parameters, such as those that make tables.
    pub fn script(&self, sql: &str) -> Result<(), Error> {
        self.0.0.script(sql)
    }
}
