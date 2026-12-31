//! The state in SQLite: today's kind tables, in a file of their own, through [`Store`].
//!
//! The store is opened at a home no log has ([`STATE_HOME`]), so every log is another home to it
//! and moves only by [`Write::apply`](crate::Write::apply) and snapshot restores, as replication
//! moves a replica today. Beside the store's tables one table of its own, `engine_state`, holds each
//! log's position and what its last snapshot held that this build does not declare, written in the
//! same transactions.

use std::{
    cell::{OnceCell, RefCell},
    collections::{BTreeMap, BTreeSet},
};

use flotilla_schema::{
    engine::{snapshot::PartSink, DocumentSource, EngineState, Entry, SnapshotPart, StateError, StateRecord, Why},
    read::{EngineRead, HeldRecord, RowCells},
    By, ChangeHeader, CreatedAt, EqCells, Hash, Identity, KindCode, KindRegistry, ReadError, RecordName, Rows,
};
use rusqlite::{params, Connection, OptionalExtension};

use super::{
    codec::{part_refused, row_documents, Asked, Codec, Extras, Held},
    flat::{CodeColumns, Flat},
};
use crate::{
    index::Plans,
    record::{ResourceId, Snapshot},
    table_store::{Read, Store, Write},
    StoreError, MAX_PAGE,
};

/// The home the state's store is opened at: no log is named so.
pub const STATE_HOME: &str = "engine-state";

const STATE_DDL: &str = "CREATE TABLE IF NOT EXISTS engine_state (
  log TEXT PRIMARY KEY CHECK (length(log) > 0),
  position INTEGER NOT NULL CHECK (position >= 0),
  extras BLOB
) STRICT;";
const STATE_GET: &str = "SELECT position, extras FROM engine_state WHERE log = ?1";
const STATE_PUT: &str = "INSERT INTO engine_state (log, position, extras) VALUES (?1, ?2, ?3) \
     ON CONFLICT (log) DO UPDATE SET position = excluded.position, extras = excluded.extras";
const STATE_LOGS: &str = "SELECT log FROM engine_state ORDER BY log";

/// The engine's state in today's kind tables.
pub struct SqliteState {
    store: Store,
    codec: Codec,
    plans: Plans,
    /// The held records whose state is a code this build does not declare: found once, as the state
    /// is opened, and kept as it is written, so that no read looks through a kind for them.
    undeclared: BTreeSet<Identity>,
}

/// One consistent state of the kind tables, read in place through one read transaction: an index
/// lookup is one SQL query of its declared index, and a record's rows are read a table at a time, as
/// they are asked for.
pub struct SqliteReading<'a> {
    // Each query is done before the next begins: none is borrowed while another runs.
    read: RefCell<Read<'a>>,
    codec: &'a Codec,
    plans: &'a Plans,
    undeclared: &'a BTreeSet<Identity>,
}

/// A record of a [`SqliteReading`].
pub struct SqliteHeld<'s, 'a> {
    reading: &'s SqliteReading<'a>,
    id: ResourceId,
    identity: Identity,
    version: u64,
    /// What has been read of each of its kind's tables, packed as the state in memory packs it.
    tables: Box<[OnceCell<Flat>]>,
}

impl SqliteState {
    /// One consistent state, read in place.
    pub fn reading(&mut self) -> Result<SqliteReading<'_>, StateError> {
        let read = RefCell::new(self.store.read().map_err(storage)?);
        Ok(SqliteReading { read, codec: &self.codec, plans: &self.plans, undeclared: &self.undeclared })
    }
}

impl<'a> SqliteReading<'a> {
    fn held(&self, id: ResourceId) -> Result<SqliteHeld<'_, 'a>, ReadError> {
        let missing = || ReadError::storage(format!("record {} has no identity", id.0));
        let (identity, version) = self.read.borrow_mut().identity(id).map_err(ReadError::storage)?.ok_or_else(missing)?;
        let tables = (0..self.codec.table_count(identity.kind)).map(|_| OnceCell::new()).collect();
        Ok(SqliteHeld { reading: self, id, identity, version, tables })
    }

    fn each(&self, ids: Vec<ResourceId>) -> impl Iterator<Item = Result<SqliteHeld<'_, 'a>, ReadError>> + use<'_, 'a> {
        ids.into_iter().filter_map(|id| self.seen(id).transpose())
    }

    /// The record `id` is; none while it is marked unread, as no reader reads those.
    fn seen(&self, id: ResourceId) -> Result<Option<SqliteHeld<'_, 'a>>, ReadError> {
        let held = self.held(id)?;
        let Identity { kind, name, home } = &held.identity;
        if !self.codec.closed(*kind) {
            return Ok(Some(held));
        }
        let read = self.read.borrow();
        let extras = read_state(read.transaction(), home).map_err(ReadError::storage)?.map(|(_, extras)| extras.of(*kind, name));
        let unread = read.marked(*kind, id).map_err(ReadError::storage)? || extras.is_some_and(|extras| extras.holds_values());
        drop(read);
        Ok((!unread).then_some(held))
    }
}

impl HeldRecord for SqliteHeld<'_, '_> {
    fn name(&self) -> RecordName<'_> {
        (&self.identity).into()
    }

    fn created(&self) -> Result<Option<CreatedAt>, ReadError> {
        self.reading.read.borrow_mut().created(self.id).map_err(ReadError::storage)
    }

    fn made_by(&self) -> Result<By, ReadError> {
        let read = self.reading.read.borrow();
        let state = read_state(read.transaction(), &self.identity.home).map_err(ReadError::storage)?;
        Ok(state.map(|(_, extras)| extras.asked_of(self.identity.kind, &self.identity.name).made).unwrap_or_default())
    }

    fn version(&self) -> Result<u64, ReadError> {
        Ok(self.version)
    }

    fn table(&self, table: usize) -> Result<impl Iterator<Item = impl RowCells<'_>>, ReadError> {
        let kind = self.identity.kind;
        let held = self.tables.get(table).ok_or_else(|| ReadError::storage(format!("kind {kind} has no table {table}")))?;
        let flat = match held.get() {
            Some(flat) => flat,
            None => {
                let mut rows = Rows::with_tables(self.tables.len());
                rows.tables[table] = self.reading.read.borrow_mut().table_rows(kind, self.id, table).map_err(ReadError::storage)?;
                let none = CodeColumns::default();
                let flat = Flat::pack(None, &By::Nobody, &rows, self.reading.plans.code_columns(kind).unwrap_or(&none));
                held.get_or_init(|| flat)
            }
        };
        Ok(flat.rows(table))
    }
}

impl<'a> EngineRead for SqliteReading<'a> {
    type Held<'s>
        = SqliteHeld<'s, 'a>
    where
        Self: 's;

    fn find(&self, record: RecordName<'_>) -> Result<Option<SqliteHeld<'_, 'a>>, ReadError> {
        let id = self.read.borrow_mut().resolve(record.kind, record.name, record.home).map_err(ReadError::storage)?;
        let Some(held) = id.map(|id| self.seen(id)).transpose()?.flatten() else { return Ok(None) };
        // A deleted record keeps its identity, and has no root row.
        let present = held.table(0)?.next().is_some();
        Ok(present.then_some(held))
    }

    fn copies<'s>(
        &'s self,
        kind: KindCode,
        name: &'s str,
    ) -> Result<impl Iterator<Item = Result<SqliteHeld<'s, 'a>, ReadError>>, ReadError> {
        let ids = self.read.borrow_mut().named(kind, name).map_err(ReadError::storage)?;
        Ok(self.each(ids))
    }

    fn prefixed_of<'s>(
        &'s self,
        kind: KindCode,
        prefix: &'s str,
        home: &'s str,
    ) -> Result<impl Iterator<Item = Result<SqliteHeld<'s, 'a>, ReadError>>, ReadError> {
        let mut named = Vec::new();
        let mut after = None;
        loop {
            let ids = self.read.borrow_mut().identity_page(home, kind, after, MAX_PAGE).map_err(ReadError::storage)?;
            let Some(last) = ids.last().copied() else { break };
            after = Some(last);
            for id in ids {
                let held = self.read.borrow_mut().identity(id).map_err(ReadError::storage)?;
                named.extend(held.filter(|(record, _)| record.name.starts_with(prefix)).map(|(record, _)| record.name));
            }
        }
        named.sort();
        Ok(named.into_iter().filter_map(move |name| self.find(RecordName { kind, name: &name, home }).transpose()))
    }

    fn indexed<'s>(
        &'s self,
        kind: KindCode,
        index: &str,
        eq: EqCells<'s>,
        down: bool,
    ) -> Result<impl Iterator<Item = Result<SqliteHeld<'s, 'a>, ReadError>>, ReadError> {
        let mut ids = self.read.borrow_mut().indexed(kind, index, eq.cells()).map_err(ReadError::storage)?;
        if down {
            ids.reverse();
        }
        Ok(self.each(ids))
    }

    fn undeclared_of(&self, kind: KindCode) -> Result<impl Iterator<Item = Result<SqliteHeld<'_, 'a>, ReadError>>, ReadError> {
        let of_kind = self.undeclared.iter().filter(move |record| record.kind == kind);
        Ok(of_kind.filter_map(|record| self.find(record.into()).transpose()))
    }

    fn holds_any_of(&self, kind: KindCode, home: &str) -> Result<bool, ReadError> {
        self.read.borrow_mut().holds_any(kind, home).map_err(ReadError::storage)
    }

    fn document(&self, hash: Hash) -> Result<Option<Vec<u8>>, ReadError> {
        self.read.borrow_mut().object(hash).map_err(ReadError::storage)
    }
}

fn storage(error: impl std::fmt::Display) -> StateError {
    StateError::storage(error)
}

fn decode_extras(bytes: Option<Vec<u8>>) -> Result<Extras, StateError> {
    match bytes {
        None => Ok(Extras::default()),
        Some(bytes) => flotilla_cbor::from_slice(&bytes, &flotilla_schema::engine::snapshot::SNAPSHOT_LIMITS).map_err(storage),
    }
}

fn encode_extras(extras: &Extras) -> Result<Option<Vec<u8>>, StateError> {
    if extras == &Extras::default() {
        return Ok(None);
    }
    flotilla_cbor::to_vec(extras, &flotilla_schema::engine::snapshot::SNAPSHOT_LIMITS).map(Some).map_err(storage)
}

fn read_state(conn: &Connection, log: &str) -> Result<Option<(u64, Extras)>, StateError> {
    let row: Option<(i64, Option<Vec<u8>>)> = conn
        .prepare_cached(STATE_GET)
        .map_err(storage)?
        .query_row([log], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()
        .map_err(storage)?;
    row.map(|(position, extras)| Ok((u64::try_from(position).unwrap_or(0), decode_extras(extras)?))).transpose()
}

fn position_sql(position: u64) -> Result<i64, StateError> {
    i64::try_from(position).map_err(|_| storage(format!("position {position} is out of range")))
}

impl SqliteState {
    /// Opens the state on `conn`, creating the store's tables and its own.
    pub fn open(conn: Connection, kinds: KindRegistry) -> Result<SqliteState, StateError> {
        conn.execute_batch(STATE_DDL).map_err(storage)?;
        let (codec, plans) = (Codec::new(&kinds), Plans::of(&kinds));
        let mut store = Store::open(conn, STATE_HOME, kinds).map_err(storage)?;
        let mut undeclared = BTreeSet::new();
        let mut read = store.read().map_err(storage)?;
        for kind in codec.kinds() {
            for id in read.undeclared(kind).map_err(storage)? {
                undeclared.extend(read.identity(id).map_err(storage)?.map(|(record, _)| record));
            }
        }
        drop(read);
        Ok(SqliteState { store, codec, plans, undeclared })
    }

    fn held(read: &mut Read<'_>, kind: KindCode, id: crate::ResourceId, extras: &Extras) -> Result<Option<Held>, StoreError> {
        let Some(snapshot) = read.load_snapshot(id)? else { return Ok(None) };
        let created = read.created(id)?;
        let Asked { made: made_by, last } = extras.asked_of(kind, &snapshot.name);
        let why = read.last_change(id)?.as_ref().map(|change| Why { by: last, ..Why::from(change) });
        let mut rows = snapshot.rows;
        rows.objects.clear();
        let record =
            StateRecord { kind, name: snapshot.name.clone(), position: snapshot.version, created, made_by, why, rows, unread: false };
        Ok(Some(Held { record, marked: snapshot.unread, extras: extras.of(kind, &snapshot.name) }))
    }

    /// Every record of `kind` in `log` as held, and the deleted ones.
    fn kind_state(&mut self, log: &str, kind: KindCode) -> Result<(Vec<Held>, BTreeMap<String, u64>), StateError> {
        let mut read = self.store.read().map_err(storage)?;
        let extras = read_state(read.transaction(), log)?.map(|(_, extras)| extras).unwrap_or_default();
        let mut records = Vec::new();
        let mut deleted = BTreeMap::new();
        let mut after = None;
        loop {
            let ids = read.identity_page(log, kind, after, MAX_PAGE).map_err(storage)?;
            let Some(last) = ids.last().copied() else { break };
            for id in ids {
                match SqliteState::held(&mut read, kind, id, &extras).map_err(storage)? {
                    Some(held) => records.push(held),
                    None => {
                        if let Some((identity, seq)) = read.identity(id).map_err(storage)? {
                            if seq > 0 {
                                deleted.insert(identity.name, seq);
                            }
                        }
                    }
                }
            }
            after = Some(last);
        }
        records.sort_by(|left, right| left.record.name.cmp(&right.record.name));
        Ok((records, deleted))
    }

    fn apply_in(write: &mut Write<'_>, entry: &Entry, change: Option<&ChangeHeader>) -> Result<(), StoreError> {
        // The tables hold no asker: the extras keep it, and a change is compared as they hold it.
        let mut record = |change: &ChangeHeader| write.record_change(&ChangeHeader { by: By::Nobody, ..change.clone() });
        match entry {
            Entry::Change(change) => record(change),
            Entry::Event(event) => {
                if let Some(change) = change {
                    record(change)?;
                }
                write.apply(event).map(|_| ())
            }
        }
    }
}

impl EngineState for SqliteState {
    fn needs_documents(&self) -> bool {
        true
    }

    fn knows(&self, kind: &str) -> bool {
        self.codec.knows(kind).is_some() || self.codec.retired(kind)
    }

    fn apply(&mut self, entry: &Entry, change: Option<&ChangeHeader>) -> Result<(), StateError> {
        let log = entry.log();
        let position = entry.position();
        let refuse = |reason: String| StateError::Refused { log: log.to_owned(), position, reason };
        if let (Entry::Event(event), Some(change)) = (entry, change) {
            if change.home != event.home || change.seq != event.change {
                return Err(refuse(format!("the event's change is {}, not {}@{}", event.change, change.seq, change.home)));
            }
        }
        let mut write = self.store.write().map_err(storage)?;
        let current = read_state(write.transaction(), log)?;
        let held = current.as_ref().map_or(0, |(position, _)| *position);
        if position <= held {
            return Err(refuse(format!("the state already holds the log through {held}")));
        }
        SqliteState::apply_in(&mut write, entry, change).map_err(|error| refuse(error.to_string()))?;
        let mut extras = current.map(|(_, extras)| extras).unwrap_or_default();
        if let (Entry::Event(event), Some(change)) = (entry, change) {
            extras.ask(event, change);
        }
        write
            .transaction()
            .prepare_cached(STATE_PUT)
            .map_err(storage)?
            .execute(params![log, position_sql(position)?, encode_extras(&extras)?])
            .map_err(storage)?;
        let written = match entry {
            Entry::Event(event) => {
                let record = event.identity();
                Some((write.is_undeclared(&record).map_err(storage)?, record))
            }
            Entry::Change(_) => None,
        };
        write.commit().map_err(storage)?;
        match written {
            Some((true, record)) => drop(self.undeclared.insert(record)),
            Some((false, record)) => drop(self.undeclared.remove(&record)),
            None => {}
        }
        Ok(())
    }

    fn position(&mut self, log: &str) -> Result<u64, StateError> {
        let read = self.store.read().map_err(storage)?;
        Ok(read_state(read.transaction(), log)?.map_or(0, |(position, _)| position))
    }

    fn logs(&mut self) -> Result<Vec<String>, StateError> {
        let read = self.store.read().map_err(storage)?;
        let mut statement = read.transaction().prepare_cached(STATE_LOGS).map_err(storage)?;
        let logs = statement.query_map([], |row| row.get(0)).map_err(storage)?.collect::<Result<_, _>>().map_err(storage);
        logs
    }

    fn record(&mut self, log: &str, kind: KindCode, name: &str) -> Result<Option<StateRecord>, StateError> {
        let closed = self.codec.closed(kind);
        let mut read = self.store.read().map_err(storage)?;
        let extras = read_state(read.transaction(), log)?.map(|(_, extras)| extras).unwrap_or_default();
        let Some(id) = read.resolve(kind, name, log).map_err(storage)? else { return Ok(None) };
        Ok(SqliteState::held(&mut read, kind, id, &extras).map_err(storage)?.map(|held| held.seen(closed)))
    }

    fn records(&mut self, log: &str, kind: KindCode) -> Result<Vec<StateRecord>, StateError> {
        let closed = self.codec.closed(kind);
        Ok(self.kind_state(log, kind)?.0.into_iter().map(|held| held.seen(closed)).collect())
    }

    fn deleted(&mut self, log: &str, kind: KindCode) -> Result<Vec<(String, u64)>, StateError> {
        Ok(self.kind_state(log, kind)?.1.into_iter().collect())
    }

    fn write_snapshot(&mut self, log: &str, to: &mut dyn PartSink) -> Result<(), StateError> {
        let extras = {
            let read = self.store.read().map_err(storage)?;
            read_state(read.transaction(), log)?.map(|(_, extras)| extras).unwrap_or_default()
        };
        let known: Vec<KindCode> = self.codec.kinds().collect();
        let mut kinds: BTreeMap<&str, Option<KindCode>> = known.iter().map(|kind| (kind.as_str(), Some(*kind))).collect();
        kinds.extend(extras.parts.keys().map(|kind| (kind.as_str(), None)));
        for (code, kind) in kinds {
            let Some(kind) = kind else {
                to.begin(code).and_then(|()| to.write(&extras.parts[code].0)).map_err(storage)?;
                continue;
            };
            let (records, deleted) = self.kind_state(log, kind)?;
            if records.is_empty() && deleted.is_empty() {
                continue;
            }
            self.codec.write_held(kind, records, &deleted, to).map_err(|error| part_refused(log, kind.as_str(), error))?;
        }
        Ok(())
    }

    fn restore(&mut self, log: &str, position: u64, parts: &[SnapshotPart], documents: &dyn DocumentSource) -> Result<(), StateError> {
        // Every part is read before anything is written: one that cannot be read leaves the state.
        let mut extras = Extras::default();
        let mut kinds = BTreeMap::new();
        for part in parts.iter().filter(|part| !self.codec.retired(&part.kind)) {
            let duplicate =
                || StateError::Snapshot { log: log.to_owned(), kind: part.kind.clone(), reason: "a second part of the kind".into() };
            match self.codec.knows(&part.kind) {
                Some(kind) => {
                    if kinds.insert(kind, self.codec.read(log, kind, part, |held| held)?).is_some() {
                        return Err(duplicate());
                    }
                }
                None => {
                    if extras.parts.insert(part.kind.clone(), flotilla_cbor::Bytes(part.body.clone())).is_some() {
                        return Err(duplicate());
                    }
                }
            }
        }
        let mut named = BTreeSet::new();
        for read in kinds.values() {
            for held in read.records.values() {
                row_documents(&held.record.rows, &mut named);
            }
        }
        let wanted: Vec<Hash> = named.into_iter().collect();
        let held_documents = documents.documents(&wanted).map_err(storage)?;
        if let Some(missing) = wanted.iter().find(|hash| !held_documents.contains_key(hash)) {
            return Err(StateError::Snapshot {
                log: log.to_owned(),
                kind: String::new(),
                reason: format!("document {missing:?} is not held"),
            });
        }
        let mut write = self.store.write().map_err(storage)?;
        write.reset_replica(log).map_err(storage)?;
        let mut undeclared = Vec::new();
        for (kind, read) in kinds {
            for (name, held) in read.records {
                let mut rows = held.record.rows;
                let hashes = {
                    let mut hashes = BTreeSet::new();
                    row_documents(&rows, &mut hashes);
                    hashes
                };
                rows.objects = hashes.into_iter().filter_map(|hash| held_documents.get(&hash).map(|bytes| (hash, bytes.clone()))).collect();
                let last = held.record.why.as_ref().map(|why| why.by.clone()).unwrap_or_default();
                extras.set_asked(kind, &name, Asked { made: held.record.made_by, last });
                let cause = held.record.why.map(|why| ChangeHeader {
                    home: log.to_owned(),
                    seq: held.record.position,
                    writer: why.writer,
                    at: why.at,
                    items: why.items,
                    by: By::Nobody,
                });
                let snapshot = Snapshot {
                    kind,
                    name: name.clone(),
                    home: log.to_owned(),
                    version: held.record.position,
                    rows,
                    cause,
                    created_at: held.record.created,
                    made_by: By::Nobody,
                    entries: Vec::new(),
                    receipts: Vec::new(),
                    unread: held.marked,
                    tables: Vec::new(),
                };
                write.restore(&snapshot).map_err(|error| StateError::Snapshot {
                    log: log.to_owned(),
                    kind: kind.to_string(),
                    reason: format!("{name}: {error}"),
                })?;
                let record = Identity { kind, name: name.clone(), home: log.to_owned() };
                if write.is_undeclared(&record).map_err(storage)? {
                    undeclared.push(record);
                }
                extras.set(kind, &name, held.extras);
            }
            for (name, seq) in read.deleted {
                write.restore_identity(&Identity { kind, name, home: log.to_owned() }, seq).map_err(storage)?;
            }
        }
        write.finish_snapshot(log, position).map_err(storage)?;
        write
            .transaction()
            .prepare_cached(STATE_PUT)
            .map_err(storage)?
            .execute(params![log, position_sql(position)?, encode_extras(&extras)?])
            .map_err(storage)?;
        write.commit().map_err(storage)?;
        self.undeclared.retain(|record| record.home != log);
        self.undeclared.extend(undeclared);
        Ok(())
    }

    fn documents(&mut self, log: &str) -> Result<BTreeSet<Hash>, StateError> {
        let mut named = BTreeSet::new();
        let extras = {
            let read = self.store.read().map_err(storage)?;
            read_state(read.transaction(), log)?.map(|(_, extras)| extras).unwrap_or_default()
        };
        extras.documents(&mut named);
        let kinds: Vec<KindCode> = self.codec.kinds().collect();
        for kind in kinds {
            for held in self.kind_state(log, kind)?.0 {
                row_documents(&held.record.rows, &mut named);
            }
        }
        Ok(named)
    }
}
