//! The Durable Object's driver, for a Worker built for wasm32 with `workers-rs`.
//!
//! [`Database::write`] returns before the write is on disk, but Cloudflare sends nothing out of the
//! object, a reply or a request, until it is. So a caller can answer as it would over a file.
//!
//! A value over 256 KiB is kept in parts, in a table of this driver's, with a short stand-in in its
//! own column. A statement gives and gets the whole value and can compare it with another whole one,
//! but SQL that looks inside it (`length`, `substr`, `LIKE`) sees the stand-in. Parts whose value
//! was deleted go when the object next starts.
//!
//! JavaScript has one kind of number, so a whole `REAL` can come back as an integer: read it as
//! `f64`. An integer past 2^53 is exact, except from a statement that writes (`RETURNING`), which is
//! refused with [`Error::Limit`] and can return `CAST(column AS TEXT)`.

use std::{cell::Cell, collections::BTreeSet, io, ops::ControlFlow};

use js_sys::{Array, ArrayBuffer, Number, Promise, Reflect, Uint8Array};
use sha2::{Digest, Sha256};
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use wasm_bindgen_futures::JsFuture;
use worker::State;

use crate::{
    BytesAt, Database, Error, Read, Row, Store, ToValue, Value, ValueRef, Write,
    rewrite::{DIGEST_AT, DIGEST_LENGTH, STANDS_IN, cast_integers, exactly, needs_stand_in, stand_in, stands_in_for},
    store::{Columns, Each, Found, Owner, Transaction},
};

/// This driver's own tables: the store's name and version with whether parts may be left over, and
/// the parts of long values.
const OWN_TABLES: &str = "\
CREATE TABLE IF NOT EXISTS rigging_sqlite (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  store TEXT NOT NULL,
  version INTEGER NOT NULL,
  sweep INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE IF NOT EXISTS rigging_sqlite_part (
  digest TEXT NOT NULL, part INTEGER NOT NULL,
  bytes BLOB NOT NULL,
  PRIMARY KEY (digest, part)
) STRICT, WITHOUT ROWID;
";

/// The bytes of a long value one row holds.
const PART: usize = 1024 * 1024;

/// The most parameters and columns a statement can have there.
const MOST: usize = 100;

#[wasm_bindgen]
extern "C" {
    /// `ctx.storage` and its SQL. `worker`'s own binding of a cursor hides the JavaScript value a
    /// number came as, and it has none of `transactionSync` yet.
    type Storage;
    #[wasm_bindgen(method, getter)]
    fn sql(this: &Storage) -> Sql;
    #[wasm_bindgen(method, catch, js_name = transactionSync)]
    fn transaction_sync(this: &Storage, run: &mut dyn FnMut() -> Result<(), JsValue>) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method, catch)]
    fn sync(this: &Storage) -> Result<Promise, JsValue>;

    type Sql;
    #[wasm_bindgen(method, catch, variadic)]
    fn exec(this: &Sql, sql: &str, params: Array) -> Result<Cursor, JsValue>;

    type Cursor;
    /// Each row as an array of its values.
    #[wasm_bindgen(method, catch)]
    fn raw(this: &Cursor) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method, getter, js_name = rowsWritten)]
    fn rows_written(this: &Cursor) -> f64;
}

/// A store in one Durable Object.
pub struct Durable {
    storage: Storage,
    sql: Sql,
    /// Whether any value is kept in parts.
    parts: Cell<bool>,
    /// Whether the next start looks for parts left over.
    sweep: Cell<bool>,
}

impl Durable {
    /// Opens the object's store, making it when the object is new. One of something else's, or of a
    /// later build's, is refused and left as it was.
    pub fn open(state: &State, store: &Store) -> Result<Self, Error> {
        let storage = Reflect::get(state.as_raw(), &"storage".into()).map_err(|error| error_of(&error))?;
        let storage: Storage = storage.unchecked_into();
        let db = Self { sql: storage.sql(), storage, parts: Cell::new(false), sweep: Cell::new(false) };
        // In a transaction that may write, but only what follows a refusal would.
        db.write(|write| db.prepare(write, store))?;
        Ok(db)
    }

    fn prepare(&self, write: &Write<'_>, store: &Store) -> Result<(), Error> {
        let ours = write.first("SELECT 1 FROM sqlite_schema WHERE name = 'rigging_sqlite'", &[], |_| Ok::<_, Error>(()))?.is_some();
        let marked = match ours {
            true => write.first("SELECT store, version, sweep FROM rigging_sqlite", &[], |row| {
                Ok::<(String, i64, bool), Error>((row.get(0)?, row.get(1)?, row.get(2)?))
            })?,
            false => None,
        };
        let (owner, version, sweep) = match marked {
            Some((name, version, sweep)) if name == store.name => (Owner::ThisStore, version, sweep),
            Some((name, version, _)) => (Owner::Other(format!("it is a {name} store")), version, false),
            None => (Owner::Unmarked, 0, false),
        };
        let empty = matches!(owner, Owner::Unmarked) && write.tables()?.is_empty();
        let from = store.recognise(&Found { empty, owner, version }, write)?;
        if from < store.version {
            write.script(OWN_TABLES)?;
            (store.prepare)(write, from)?;
            // `prepare` may have left parts over, before there was a row to note it in.
            write.execute(
                "INSERT INTO rigging_sqlite (id, store, version, sweep) VALUES (1, ?1, ?2, ?3) \
                 ON CONFLICT (id) DO UPDATE SET version = excluded.version, sweep = excluded.sweep",
                &[&store.name, &store.version, &self.sweep.get()],
            )?;
        }
        if ours {
            let any = write.first("SELECT 1 FROM rigging_sqlite_part LIMIT 1", &[], |_| Ok::<_, Error>(()))?;
            self.parts.set(any.is_some());
        }
        if sweep {
            remove_left_over(write)?;
            write.execute("UPDATE rigging_sqlite SET sweep = 0", &[])?;
            self.sweep.set(false);
        }
        Ok(())
    }

    /// Runs `run` in the runtime's transaction, which its failure undoes.
    fn transaction<T, E: From<Error>>(&self, writes: bool, run: impl FnOnce(&Open<'_>) -> Result<T, E>) -> Result<T, E> {
        let (mut run, mut ran) = (Some(run), None);
        let open = Open { db: self, writes };
        let ended = self.storage.transaction_sync(&mut || {
            let result = run.take().map(|run| run(&open));
            let kept = matches!(result, Some(Ok(_)));
            ran = result;
            if kept { Ok(()) } else { Err(JsValue::from_str("undone")) }
        });
        match (ran, ended) {
            (Some(Err(error)), _) => Err(error),
            (Some(Ok(value)), Ok(_)) => Ok(value),
            (_, Err(error)) => Err(error_of(&error).into()),
            (None, Ok(_)) => Err(Error::Sql("the transaction never ran".into()).into()),
        }
    }
}

impl Database for Durable {
    fn read<T, E: From<Error>>(&self, read: impl FnOnce(&Read<'_>) -> Result<T, E>) -> Result<T, E> {
        self.transaction(false, |open| read(&Read(open)))
    }

    fn write<T, E: From<Error>>(&self, write: impl FnOnce(&Write<'_>) -> Result<T, E>) -> Result<T, E> {
        let before = (self.parts.get(), self.sweep.get());
        let written = self.transaction(true, |open| write(&Write(Read(open))));
        if written.is_err() {
            self.parts.set(before.0);
            self.sweep.set(before.1);
        }
        written
    }

    async fn durable(&self) -> Result<(), Error> {
        let synced = self.storage.sync().map_err(|error| error_of(&error))?;
        JsFuture::from(synced).await.map(drop).map_err(|error| error_of(&error))
    }
}

/// Removes the parts no column's stand-in names any more.
fn remove_left_over(write: &Write<'_>) -> Result<(), Error> {
    let quoted = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
    let mut named = BTreeSet::new();
    for table in write.tables()? {
        for column in write.columns(&table)? {
            let column = quoted(&column);
            let stand_ins = format!(
                "SELECT DISTINCT CAST(substr({column}, {DIGEST_AT}, {DIGEST_LENGTH}) AS TEXT) FROM {} \
                 WHERE typeof({column}) IN ('text', 'blob') AND CAST(substr({column}, 1, {}) AS TEXT) = '{STANDS_IN}'",
                quoted(&table),
                STANDS_IN.len(),
            );
            named.extend(write.query(&stand_ins, &[], |row| row.get::<String>(0))?);
        }
    }
    let kept = write.query("SELECT DISTINCT digest FROM rigging_sqlite_part", &[], |row| row.get::<String>(0))?;
    for digest in kept.iter().filter(|digest| !named.contains(*digest)) {
        write.execute("DELETE FROM rigging_sqlite_part WHERE digest = ?1", &[digest])?;
    }
    Ok(())
}

struct Open<'d> {
    db: &'d Durable,
    writes: bool,
}

/// Every row of a statement as JavaScript has it, and how many rows it wrote.
struct Ran {
    rows: Vec<Array>,
    wrote: bool,
}

impl Open<'_> {
    /// Runs one statement to its end. Rows left unread by a statement that writes would keep the
    /// object from committing anything.
    fn run(&self, sql: &str, params: Vec<JsValue>) -> Result<Ran, Error> {
        let ran = || -> Result<Ran, JsValue> {
            let cursor = self.db.sql.exec(sql, params.into_iter().collect())?;
            let rows = js_sys::try_iter(&cursor.raw()?)?.into_iter().flatten();
            let rows = rows.map(|row| row.map(JsCast::unchecked_into)).collect::<Result<_, _>>()?;
            Ok(Ran { rows, wrote: cursor.rows_written() > 0.0 })
        };
        let ran = ran().map_err(|error| error_of(&error))?;
        if ran.wrote && !self.writes {
            return Err(Error::ReadOnly(sql.into()));
        }
        Ok(ran)
    }

    /// Runs `sql` with `params`, each given in a way that keeps it as it is.
    fn run_with(&self, sql: &str, params: &[&dyn ToValue]) -> Result<Ran, Error> {
        let (sql, params) = self.given(sql, params)?;
        self.run(&sql, params)
    }

    fn given(&self, sql: &str, params: &[&dyn ToValue]) -> Result<(String, Vec<JsValue>), Error> {
        if params.len() > MOST {
            return Err(Error::Limit(format!("{} parameters: a Durable Object takes at most {MOST} in a statement", params.len())));
        }
        let mut integers = Vec::with_capacity(params.len());
        let mut given = Vec::with_capacity(params.len());
        for param in params {
            let value = param.to_value()?;
            integers.push(matches!(value, ValueRef::Integer(_)));
            given.push(match value {
                ValueRef::Null => JsValue::NULL,
                ValueRef::Integer(value) => match value as f64 {
                    exact if Number::is_safe_integer(&exact.into()) => exact.into(),
                    _ => value.to_string().into(),
                },
                ValueRef::Real(value) => value.into(),
                ValueRef::Text(value) if needs_stand_in(value.as_bytes()) => self.keep_in_parts(value.as_bytes())?.into(),
                ValueRef::Text(value) => value.into(),
                ValueRef::Bytes(value) if needs_stand_in(value) => Uint8Array::from(self.keep_in_parts(value)?.as_bytes()).into(),
                ValueRef::Bytes(value) => Uint8Array::from(value).into(),
            });
        }
        // Most statements need no change.
        let sql = if integers.contains(&true) { cast_integers(sql, &integers).map_err(Error::Limit)? } else { sql.to_owned() };
        Ok((sql, given))
    }

    /// Keeps `value` in parts, unless it is there already, and gives its stand-in. A read only
    /// compares with it, so keeps nothing.
    fn keep_in_parts(&self, value: &[u8]) -> Result<String, Error> {
        let digest: String = Sha256::digest(value).iter().map(|byte| format!("{byte:02x}")).collect();
        if self.writes {
            // An empty value never needs a stand-in, so there is always a part.
            for (part, bytes) in value.chunks(PART).enumerate() {
                self.run(
                    "INSERT INTO rigging_sqlite_part (digest, part, bytes) VALUES (?1, CAST(?2 AS INTEGER), ?3) ON CONFLICT DO NOTHING",
                    vec![digest.as_str().into(), (part as f64).into(), Uint8Array::from(bytes).into()],
                )?;
            }
            self.db.parts.set(true);
        }
        Ok(stand_in(&digest, value.len()))
    }

    /// The value `bytes` stands in for, or `bytes`.
    fn whole(&self, bytes: Vec<u8>) -> Result<Vec<u8>, Error> {
        let Some((digest, length)) = stands_in_for(&bytes) else { return Ok(bytes) };
        let parts = self.run("SELECT bytes FROM rigging_sqlite_part WHERE digest = ?1 ORDER BY part", vec![digest.into()])?;
        let mut whole = Vec::with_capacity(length);
        for part in parts.rows {
            whole.extend(bytes_of(&part.get(0)).unwrap_or_default());
        }
        match whole.len() == length {
            true => Ok(whole),
            false => Err(Error::Damaged(format!("{} of the {length} bytes of a long value are here", whole.len()))),
        }
    }

    fn value(&self, value: &JsValue) -> Result<Value, Error> {
        if value.is_null() || value.is_undefined() {
            return Ok(Value::Null);
        }
        if let Some(number) = value.as_f64() {
            return Ok(if Number::is_safe_integer(value) { Value::Integer(number as i64) } else { Value::Real(number) });
        }
        if let Some(text) = value.as_string() {
            let text = String::from_utf8(self.whole(text.into_bytes())?);
            return text.map(Value::Text).map_err(|error| Error::Damaged(error.to_string()));
        }
        let bytes = bytes_of(value).ok_or_else(|| Error::Sql("a value of a type SQLite does not have".into()))?;
        self.whole(bytes).map(Value::Bytes)
    }

    /// The rows again, each integer exact. `sql` and `params` only read, so they give the same ones.
    fn exact_rows(&self, sql: &str, params: Vec<JsValue>, columns: usize) -> Result<Vec<Vec<Value>>, Error> {
        if columns * 2 > MOST {
            return Err(Error::Limit(format!(
                "{columns} columns, one with an integer past 2^53, which a Durable Object rounds: read at most {} together, or CAST it AS TEXT",
                MOST / 2,
            )));
        }
        let exact = |row: &Array, column: u32| {
            let value = row.get(column * 2 + 1);
            match row.get(column * 2).as_string().as_deref() {
                Some("integer") => value
                    .as_string()
                    .and_then(|text| text.parse().ok())
                    .map(Value::Integer)
                    .ok_or_else(|| Error::Sql("an integer did not come back as one".into())),
                Some("real") => Ok(Value::Real(value.as_f64().unwrap_or_default())),
                _ => self.value(&value),
            }
        };
        let ran = self.run(&exactly(sql, columns), params)?;
        ran.rows.iter().map(|row| (0..columns as u32).map(|column| exact(row, column)).collect()).collect()
    }

    /// Notes that a value kept in parts may have gone, so that the next start looks.
    fn changed(&self) -> Result<(), Error> {
        if self.db.parts.get() && !self.db.sweep.replace(true) {
            self.run("UPDATE rigging_sqlite SET sweep = 1", Vec::new())?;
        }
        Ok(())
    }
}

impl Transaction for Open<'_> {
    fn execute(&self, sql: &str, params: &[&dyn ToValue]) -> Result<u64, Error> {
        let ran = self.run_with(sql, params)?;
        if !ran.rows.is_empty() {
            return Err(Error::Sql(format!("a statement run for its effect returned rows: {sql}")));
        }
        if !ran.wrote {
            return Ok(0);
        }
        // What the runtime counts as written includes each index's rows.
        let changed = self.run("SELECT changes()", Vec::new())?.rows.first().and_then(|row| row.get(0).as_f64());
        self.changed()?;
        Ok(changed.unwrap_or_default() as u64)
    }

    fn rows(&self, sql: &str, params: &[&dyn ToValue], each: Each<'_>) -> Result<(), Error> {
        let (sql, params) = self.given(sql, params)?;
        let ran = self.run(&sql, params.clone())?;
        if ran.wrote {
            self.changed()?;
        }
        // Past 2^53 a number may be a rounded integer, or a REAL that is that large.
        let rounded = |value: JsValue| value.as_f64().is_some_and(|number| number.fract() == 0.0 && !Number::is_safe_integer(&value));
        if ran.rows.iter().any(|row| row.iter().any(rounded)) {
            if ran.wrote {
                return Err(Error::Limit(format!(
                    "a Durable Object rounds an integer past 2^53, and this statement cannot be asked again: return CAST(column AS TEXT): {sql}"
                )));
            }
            let columns = ran.rows.first().map_or(0, Array::length) as usize;
            for row in self.exact_rows(&sql, params, columns)? {
                if let ControlFlow::Break(()) = each(&Row(&Values(row))) {
                    break;
                }
            }
            return Ok(());
        }
        for row in &ran.rows {
            let row = row.iter().map(|value| self.value(&value)).collect::<Result<_, _>>()?;
            if let ControlFlow::Break(()) = each(&Row(&Values(row))) {
                break;
            }
        }
        Ok(())
    }

    fn script(&self, sql: &str) -> Result<(), Error> {
        self.run(sql, Vec::new())?;
        self.changed()
    }

    fn bytes(&self, at: BytesAt<'_>) -> Result<Box<dyn io::Read + '_>, Error> {
        Err(whole_only(at))
    }

    fn fill(&self, at: BytesAt<'_>, _from: &mut dyn io::Read) -> Result<(), Error> {
        Err(whole_only(at))
    }
}

fn whole_only(at: BytesAt<'_>) -> Error {
    Error::Limit(format!("a Durable Object reads and writes a value whole: {}.{}", at.table, at.column))
}

struct Values(Vec<Value>);

impl Columns for Values {
    fn column(&self, column: usize) -> Result<ValueRef<'_>, Error> {
        self.0.get(column).map(Value::as_ref).ok_or_else(|| Error::Sql(format!("no column {column} in a row of {}", self.0.len())))
    }
}

fn bytes_of(value: &JsValue) -> Option<Vec<u8>> {
    match value.dyn_ref::<ArrayBuffer>() {
        Some(buffer) => Some(Uint8Array::new(buffer).to_vec()),
        None => value.dyn_ref::<Uint8Array>().map(Uint8Array::to_vec),
    }
}

/// The runtime names SQLite's code at the end of its message.
fn error_of(error: &JsValue) -> Error {
    let message = error.dyn_ref::<js_sys::Error>().map(|error| String::from(error.message())).or_else(|| error.as_string());
    let message = message.unwrap_or_else(|| format!("{error:?}"));
    let any = |names: &[&str]| names.iter().any(|name| message.contains(name));
    if any(&["SQLITE_CONSTRAINT"]) {
        Error::Constraint(message)
    } else if any(&["SQLITE_FULL", "exceeded its maximum allowed storage"]) {
        Error::Full(message)
    } else if any(&["SQLITE_TOOBIG", "too many SQL variables", "too many columns", "too many terms"]) {
        Error::Limit(message)
    } else if any(&["SQLITE_CORRUPT"]) {
        Error::Damaged(message)
    } else {
        Error::Sql(message)
    }
}
