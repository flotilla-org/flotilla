//! The kind tables a daemon ran on before the engine log (#5081): the state backend the shared
//! tests hold [`crate::MemoryState`] to ([`crate::SqliteState`]), and what the move to the log
//! reads a host's old store through ([`crate::moving`]). No daemon writes them.
//!
//! Logical rows carry strings, identities and hashes; this module alone maps them to local ids.
//! Caches hold only committed ids: a write keeps the ids it creates or reads in a per-transaction
//! overlay, promoted into the caches on commit and dropped on rollback, so an id from a
//! rolled-back transaction is never served.

use std::{
    collections::{btree_map::Entry, BTreeMap, HashMap},
    path::Path,
};

use flotilla_schema::{
    held_code, By, Cause, Cell, ChangeHeader, ChangeItem, Code, ColumnDef, ColumnType, CreatedAt, Effect, Event, Hash, Identity, KindCode,
    KindRegistry, Row, Rows, Timestamp, Value, HOME_DOMAIN, RESOURCE_NAME_DOMAIN, WRITER_DOMAIN,
};
use rusqlite::{
    params, params_from_iter, types::Value as SqlValue, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};

use crate::{
    cache::{StringKey, StringKeyRef, TwoGen},
    ddl::DdlMode,
    effect::Op,
    error::{Malformed, StoreError},
    query::page_limit,
    quote_ident,
    record::{Applied, CarriedEntry, ResourceId, Snapshot, Stamp},
    shared::{
        check_kind_columns, dictionary_predates_domains, log_predates_changes, schema_ddl, sync_views, view_as_declared, CHANGE_APPEND,
        CHANGE_EXISTS, CHANGE_GET, CHANGE_ITEMS, CHANGE_ITEM_APPEND, CHANGE_NAMED, FLOOR_RAISE, FLOOR_SET, HOME_IDS_RESET, HOME_LOG_CLEAR,
        HOME_MARK_RESET, HOME_SEQ_RESET, IDENTITIES_PAGE, IDENTITY_CREATED, IDENTITY_DELETE, IDENTITY_INSERT, IDENTITY_OF,
        IDENTITY_RESOLVE, IDENTITY_RESTORE_CREATED, IDENTITY_SEQ, IDENTITY_SET_CREATED, IDENTITY_SET_SEQ, LOG_APPEND, LOG_BY_HOME,
        LOG_CAUSE, LOG_EXPUNGE, LOG_EXPUNGED_AFTER, LOG_LAST_CHANGE, OBJECT_BYTES, OBJECT_EXISTS, OBJECT_PUT, POSITIONS_STARTUP,
        REMOVED_MAX, SEQUENCE_RAISE, SNAPSHOT_CAUSE_DELETE, SNAPSHOT_CAUSE_GET, SNAPSHOT_CAUSE_PUT, STRING_ID, STRING_INSERT,
        WATERMARK_STARTUP,
    },
    sql::KindSql,
};

/// Entries per generation of each cache of ids, and prepared statements kept.
const CACHED_IDS: usize = 65_536;
const STATEMENTS: usize = 512;

/// Encoded bytes one page of entries may hold, after its first entry.
const PAGE_BYTES: usize = 32 * 1024 * 1024;

pub(crate) struct Store {
    conn: Connection,
    runtime: Runtime,
}

struct Runtime {
    home: String,
    kinds: KindRegistry,
    sql: BTreeMap<KindCode, KindSql>,
    strings: TwoGen<StringKey, i64>,
    identities: TwoGen<Identity, ResourceId>,
    ids: TwoGen<ResourceId, Identity>,
}

impl Store {
    /// Creates the shared tables, every registered kind's tables, their indexes and `codes` rows if
    /// they do not exist, and brings the readable views up to date. A file whose tables are another
    /// build's is not brought up to this one's: a start only reads one ([`Store::inspect`]).
    pub(crate) fn open(mut conn: Connection, home: &str, kinds: KindRegistry) -> Result<Store, StoreError> {
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.set_prepared_statement_cache_capacity(STATEMENTS);
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Checked before the DDL, whose `log` indexes name columns an older `log` lacks.
        if log_predates_changes(&tx)? {
            return Err(StoreError::LegacyLogSchema);
        }
        tx.execute_batch(&schema_ddl(&kinds, DdlMode::IfNotExists))?;
        if dictionary_predates_domains(&tx)? {
            return Err(StoreError::LegacyDictionarySchema);
        }
        check_kind_columns(&tx, &kinds)?;
        sync_views(&tx, &kinds)?;
        tx.commit()?;
        Ok(Self::from_connection(conn, home, kinds))
    }

    /// The store at `path`, for reading alone: nothing is brought up to date or written. A table an
    /// earlier build did not store reads as empty, and a column as its default or NULL; one with
    /// neither refuses the store. It writes as no home.
    pub(crate) fn inspect(path: &Path, kinds: KindRegistry) -> Result<Self, StoreError> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        if log_predates_changes(&conn)? {
            return Err(StoreError::LegacyLogSchema);
        }
        if dictionary_predates_domains(&conn)? {
            return Err(StoreError::LegacyDictionarySchema);
        }
        view_as_declared(&conn, &kinds)?;
        check_kind_columns(&conn, &kinds)?;
        Ok(Self::from_connection(conn, "", kinds))
    }

    /// Each home this store holds and the last sequence it holds of it, by name.
    pub(crate) fn positions(&self) -> Result<BTreeMap<String, u64>, StoreError> {
        let mut statement = self.conn.prepare(POSITIONS_STARTUP)?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Each other home this store has heard from, and when it last did.
    pub(crate) fn heard(&self) -> Result<BTreeMap<String, Timestamp>, StoreError> {
        let mut statement = self.conn.prepare(WATERMARK_STARTUP)?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, Timestamp(row.get(2)?))))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn from_connection(conn: Connection, home: &str, kinds: KindRegistry) -> Self {
        let sql = kinds.iter().map(|set| (set.code, KindSql::render(set))).collect();
        let runtime = Runtime {
            home: home.to_owned(),
            kinds,
            sql,
            strings: TwoGen::new(CACHED_IDS),
            identities: TwoGen::new(CACHED_IDS),
            ids: TwoGen::new(CACHED_IDS),
        };
        Store { conn, runtime }
    }

    /// Begins an immediate write transaction; many writes may share it.
    pub(crate) fn write(&mut self) -> Result<Write<'_>, StoreError> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        Ok(Write { tx, runtime: &mut self.runtime, pending: Pending::default() })
    }

    /// Begins a deferred read transaction, for consistent loads across tables.
    pub(crate) fn read(&mut self) -> Result<Read<'_>, StoreError> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
        Ok(Read { tx, runtime: &mut self.runtime })
    }
}

pub(crate) struct Read<'s> {
    tx: Transaction<'s>,
    runtime: &'s mut Runtime,
}

impl Read<'_> {
    /// The read's transaction, for a backend that keeps rows of its own beside the store's.
    pub(crate) fn transaction(&self) -> &Connection {
        &self.tx
    }

    /// Bounded identity scan, including deleted resources, through the home/kind index.
    pub(crate) fn identity_page(
        &mut self,
        home: &str,
        kind: KindCode,
        after: Option<ResourceId>,
        limit: u32,
    ) -> Result<Vec<ResourceId>, StoreError> {
        self.ctx().identity_page(home, kind, after, limit)
    }
    pub(crate) fn identity(&mut self, id: ResourceId) -> Result<Option<(Identity, u64)>, StoreError> {
        let mut ctx = self.ctx();
        ctx.identity_of(id)?.map(|identity| Ok((identity, ctx.identity_seq(id)?))).transpose()
    }
    fn ctx(&mut self) -> Ctx<'_> {
        // A read transaction sees only committed rows, so its ids go straight into the caches.
        Ctx { conn: &self.tx, runtime: &mut *self.runtime, pending: None }
    }

    // Reads inside a write journal ids into the overlay without a savepoint mark: they never
    // need rewinding alone, and the whole overlay is dropped if the transaction rolls back.
    pub(crate) fn resolve(&mut self, kind: KindCode, name: &str, home: &str) -> Result<Option<ResourceId>, StoreError> {
        let id = self.ctx().resolve(&Identity { kind, name: name.to_owned(), home: home.to_owned() })?;
        Ok(id)
    }

    pub(crate) fn load_snapshot(&mut self, id: ResourceId) -> Result<Option<Snapshot>, StoreError> {
        self.ctx().snapshot(id)
    }

    /// The records `kind`'s `index` holds under `eq`, its leading columns, in its order.
    pub(crate) fn indexed(&mut self, kind: KindCode, index: &str, eq: &[Cell<'_>]) -> Result<Vec<ResourceId>, StoreError> {
        self.ctx().indexed(kind, index, eq)
    }

    /// The records of `kind` whose state is a code it does not declare: a scan of its table.
    pub(crate) fn undeclared(&mut self, kind: KindCode) -> Result<Vec<ResourceId>, StoreError> {
        let ctx = self.ctx();
        ctx.sql(kind)?.undeclared.as_ref().map_or(Ok(Vec::new()), |(every, _)| ctx.ids(every, Vec::new()))
    }

    /// The held records of `kind` called `name`, by home.
    pub(crate) fn named(&mut self, kind: KindCode, name: &str) -> Result<Vec<ResourceId>, StoreError> {
        let mut ctx = self.ctx();
        let string = ctx.string_id(RESOURCE_NAME_DOMAIN, name)?;
        let sql = &ctx.sql(kind)?.named;
        string.map_or(Ok(Vec::new()), |name| ctx.ids(sql, vec![SqlValue::Integer(name)]))
    }

    /// Whether `home` holds any record of `kind`.
    pub(crate) fn holds_any(&mut self, kind: KindCode, home: &str) -> Result<bool, StoreError> {
        let mut ctx = self.ctx();
        let Some(home) = ctx.string_id(HOME_DOMAIN, home)? else { return Ok(false) };
        let sql = &ctx.sql(kind)?.any_at;
        Ok(!ctx.ids(sql, vec![SqlValue::Integer(home)])?.is_empty())
    }

    /// Whether a closed kind's record was marked unread as it was written.
    pub(crate) fn marked(&self, kind: KindCode, id: ResourceId) -> Result<bool, StoreError> {
        match &self.runtime.sql.get(&kind).ok_or(StoreError::UnknownKind { code: kind })?.unread {
            Some((_, read)) => Ok(self.tx.prepare_cached(read)?.query_row([id.0], |row| row.get(0))?),
            None => Ok(false),
        }
    }

    /// See [`Ctx::table_rows`].
    pub(crate) fn table_rows(&mut self, kind: KindCode, id: ResourceId, table: usize) -> Result<Vec<Row>, StoreError> {
        self.ctx().table_rows(kind, id, table)
    }

    pub(crate) fn object(&mut self, hash: Hash) -> Result<Option<Vec<u8>>, StoreError> {
        self.ctx().object(hash)
    }

    /// Up to `limit` logged events homed at `home` after sequence `after`, in home order; page with
    /// the last returned `home_seq`. A limit of 0 is `ZeroLimit`; one above
    /// [`MAX_PAGE`](crate::MAX_PAGE) is lowered to it. A page also stays within the store's byte
    /// budget ([`MAX_CHANGES_PAGE_BYTES`] by default) and always holds at least one entry.
    pub(crate) fn changes_since(&mut self, home: &str, after: u64, limit: u32) -> Result<Vec<Event>, StoreError> {
        self.ctx().changes_since(home, after, limit)
    }

    /// The change `seq` homed at `home`, with its items in order, if this store holds it: who
    /// wrote its entries, when, and what from.
    pub(crate) fn change(&mut self, home: &str, seq: u64) -> Result<Option<ChangeHeader>, StoreError> {
        self.ctx().change(home, seq)
    }

    /// The change of resource `id`'s newest entry: why it is as it is (#4024).
    pub(crate) fn last_change(&mut self, id: ResourceId) -> Result<Option<ChangeHeader>, StoreError> {
        self.ctx().last_change(id)
    }

    /// When resource `id` was last created: its create's change time, widened, or an import's old
    /// creation time. None for an identity no create has been written for, as one held only as a
    /// reference's target.
    pub(crate) fn created(&mut self, id: ResourceId) -> Result<Option<CreatedAt>, StoreError> {
        self.ctx().created(id)
    }
}

/// Ids this transaction created or read, served before the committed caches. The journal
/// records insertion order so a failed write's entries can be rewound with its savepoint.
#[derive(Default)]
struct Pending {
    strings: HashMap<StringKey, i64>,
    identities: HashMap<Identity, ResourceId>,
    ids: HashMap<ResourceId, Identity>,
    journal: Vec<Journal>,
}

enum Journal {
    String(StringKey),
    Identity(Identity, ResourceId),
}

impl Pending {
    fn rewind(&mut self, mark: usize) {
        for entry in self.journal.drain(mark..).rev() {
            match entry {
                Journal::String(string) => {
                    self.strings.remove(&string);
                }
                Journal::Identity(identity, id) => {
                    self.identities.remove(&identity);
                    self.ids.remove(&id);
                }
            }
        }
    }
}

/// One write transaction.
pub(crate) struct Write<'s> {
    tx: Transaction<'s>,
    runtime: &'s mut Runtime,
    pending: Pending,
}

impl Write<'_> {
    /// The write's transaction, for a backend that keeps rows of its own beside the store's in the
    /// same commit.
    pub(crate) fn transaction(&self) -> &Connection {
        &self.tx
    }

    /// Starts replacement of another home's snapshot, atomically with its installation.
    pub(crate) fn reset_replica(&mut self, home: &str) -> Result<(), StoreError> {
        self.guarded(|ctx| {
            if home == ctx.runtime.home {
                return Err(StoreError::OwnHome { home: home.into() });
            }
            let kinds: Vec<_> = ctx.runtime.kinds.iter().map(|set| set.code).collect();
            for kind in kinds {
                let mut after = None;
                loop {
                    let ids = ctx.identity_page(home, kind, after, crate::MAX_PAGE)?;
                    if ids.is_empty() {
                        break;
                    }
                    for id in &ids {
                        let sql = ctx.sql(kind)?;
                        let version: Option<i64> =
                            ctx.conn.prepare_cached(&sql.root_version)?.query_row([id.0], |row| row.get(0)).optional()?;
                        if let Some(version) = version {
                            ctx.conn.prepare_cached(&sql.root_delete)?.execute(params![id.0, version])?;
                        }
                    }
                    after = ids.last().copied();
                }
            }
            if let Some(home) = ctx.string_id(HOME_DOMAIN, home)? {
                for sql in [HOME_LOG_CLEAR, HOME_IDS_RESET, HOME_SEQ_RESET, HOME_MARK_RESET] {
                    ctx.conn.prepare_cached(sql)?.execute([home])?;
                }
            }
            Ok(())
        })
    }
    /// Seeds an identity without a live body (including retained deletion tombstones).
    pub(crate) fn restore_identity(&mut self, identity: &Identity, home_seq: u64) -> Result<(), StoreError> {
        self.guarded(|ctx| {
            if identity.home == ctx.runtime.home {
                return Err(StoreError::OwnHome { home: identity.home.clone() });
            }
            let id = ctx.ensure_identity(identity)?;
            let seq = i64::try_from(home_seq).map_err(|_| Malformed::Sequence { home_seq })?;
            ctx.set_identity_seq(id, seq)
        })
    }
    /// Commits the snapshot cut even if its last event was an expunge or it was empty.
    pub(crate) fn finish_snapshot(&mut self, home: &str, home_seq: u64) -> Result<(), StoreError> {
        self.guarded(|ctx| {
            if home == ctx.runtime.home {
                return Err(StoreError::OwnHome { home: home.into() });
            }
            // Identities that the replacement did not write remain at zero. Remove obsolete
            // unreferenced identities too; retain referenced placeholders while other homes lag,
            // and those a held change names: removing one would drop the item from that change,
            // which a snapshot's cause may be.
            let kinds: Vec<_> = ctx.runtime.kinds.iter().map(|set| set.code).collect();
            for kind in kinds {
                let mut after = None;
                loop {
                    let ids = ctx.identity_page(home, kind, after, crate::MAX_PAGE)?;
                    if ids.is_empty() {
                        break;
                    }
                    after = ids.last().copied();
                    for id in ids {
                        if ctx.identity_seq(id)? == 0 && !ctx.change_named(id)? {
                            if let Some(identity) = ctx.identity_of(id)? {
                                match ctx.remove_identity(id, &identity) {
                                    Err(StoreError::Referenced { .. }) => {}
                                    result => result?,
                                }
                            }
                        }
                    }
                }
            }
            let home = ctx.intern(HOME_DOMAIN, home)?;
            let seq = i64::try_from(home_seq).map_err(|_| Malformed::Sequence { home_seq })?;
            ctx.conn.prepare_cached(SEQUENCE_RAISE)?.execute(params![home, seq])?;
            // The home's sequence is held here from the cut on, never before it: a follower
            // asking to resume below the cut is served a snapshot, not a tail through the earlier
            // entries a snapshot carries ([`Snapshot::entries`]) or changes its causes name.
            ctx.conn.prepare_cached(FLOOR_SET)?.execute(params![home, seq])?;
            Ok(())
        })
    }

    /// Runs one write inside a savepoint, so a refused write leaves the transaction (and the id
    /// overlay) as it was and later writes in the same transaction still commit.
    fn guarded<R>(&mut self, op: impl FnOnce(&mut Ctx<'_>) -> Result<R, StoreError>) -> Result<R, StoreError> {
        let mark = self.pending.journal.len();
        let savepoint = self.tx.savepoint()?;
        let result = op(&mut Ctx { conn: &savepoint, runtime: &mut *self.runtime, pending: Some(&mut self.pending) });
        let result = result.and_then(|value| {
            savepoint.commit()?;
            Ok(value)
        });
        if result.is_err() {
            self.pending.rewind(mark);
        }
        result
    }

    /// Records a change homed elsewhere, as replication receives it before its entries. A change
    /// already held is left as it is.
    pub(crate) fn record_change(&mut self, change: &ChangeHeader) -> Result<(), StoreError> {
        self.guarded(|ctx| ctx.record_change(change))
    }

    /// Applies an event homed elsewhere, as replication receives it: an entry of a kind this build
    /// does not register is logged whole and writes no rows; the home must not be this store's (`OwnHome`), and an event at or below
    /// the identity's sequence is `Duplicate` and changes nothing, so replaying a log is
    /// idempotent. The identity's sequence survives a delete, so a replayed event never
    /// resurrects a deleted resource. An expunged identity's entry stays as its tombstone, so a
    /// replayed expunge, or an event of an unknown identity older than a logged expunge of it, is
    /// `AlreadyExpunged`. An event whose `prev_seq` is not the identity's sequence follows one this
    /// store has not applied: it is a `Gap`, and the caller fetches the missing events first. An
    /// edge's codes are not checked: its home judged it. Otherwise the effect is lowered and
    /// executed as a local write's is, the parts this build does not declare left out, objects verified against their
    /// hashes and a named object neither carried nor stored refused (`MissingObject`); the resource's version and the identity's sequence become `home_seq`,
    /// the event is logged under its own home, and that home's `home_sequence` rises to at least
    /// `home_seq`. An expunge removes the identity's entries and identity if this store holds
    /// them, and is logged (`Expunged`).
    pub(crate) fn apply(&mut self, event: &Event) -> Result<Applied, StoreError> {
        self.guarded(|ctx| ctx.apply(event))
    }

    /// Seeds a replica with a resource homed elsewhere from its snapshot, as replication's catch-up
    /// begins (#3208 snapshot plus tail): the rows as the snapshot holds them, records stamps
    /// included, and the objects they name. The identity's sequence becomes the snapshot's version,
    /// so the resource's entries after it apply in order. A snapshot is no event: nothing is
    /// logged, and the entries before it stay with their home. A kind this build does not register
    /// writes no rows: its identity, sequence and carried entries only, as an entry of it applies.
    /// Refused as `OwnHome` for this store's own resources, and `Exists` when the resource's rows or
    /// an entry at or past the version are already here.
    pub(crate) fn restore(&mut self, snapshot: &Snapshot) -> Result<Stamp, StoreError> {
        self.guarded(|ctx| ctx.restore(snapshot))
    }

    /// Whether `record` is held in a state its kind does not declare. None of a kind this build does
    /// not register is.
    pub(crate) fn is_undeclared(&mut self, record: &Identity) -> Result<bool, StoreError> {
        self.guarded(|ctx| {
            let Some((_, one)) = ctx.runtime.sql.get(&record.kind).and_then(|sql| sql.undeclared.clone()) else { return Ok(false) };
            let Some(id) = ctx.resolve(record)? else { return Ok(false) };
            Ok(!ctx.ids(&one, vec![SqlValue::Integer(id.0)])?.is_empty())
        })
    }

    pub(crate) fn commit(self) -> Result<(), StoreError> {
        self.tx.commit()?;
        let Pending { strings, identities, ids, .. } = self.pending;
        for (string, id) in strings {
            self.runtime.strings.insert(string, id);
        }
        for (identity, id) in identities {
            self.runtime.identities.insert(identity, id);
        }
        for (id, identity) in ids {
            self.runtime.ids.insert(id, identity);
        }
        Ok(())
    }
}

/// An entry's header columns.
struct Header {
    topic: Code,
    cause: Cause,
    /// The entry's change, at its home.
    change: u64,
    about: Option<Identity>,
    arguments: Option<Vec<u8>>,
}

/// One `log` row as read back, in the shared select's column order.
struct LogRow {
    topic: String,
    rowid: i64,
    home_seq: i64,
    resource: Option<i64>,
    prev_seq: i64,
    cause: String,
    edge: Option<String>,
    from: Option<String>,
    to: Option<String>,
    about: Option<i64>,
    change: i64,
    at: i64,
    arguments: Option<Vec<u8>>,
    effect: Vec<u8>,
    home: String,
}

impl LogRow {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<LogRow> {
        Ok(LogRow {
            topic: row.get(14)?,
            rowid: row.get(0)?,
            home_seq: row.get(1)?,
            resource: row.get(2)?,
            prev_seq: row.get(3)?,
            cause: row.get(4)?,
            edge: row.get(5)?,
            from: row.get(6)?,
            to: row.get(7)?,
            about: row.get(8)?,
            change: row.get(9)?,
            at: row.get(10)?,
            arguments: row.get(11)?,
            effect: row.get(12)?,
            home: row.get(13)?,
        })
    }
}

pub(crate) struct Ctx<'a> {
    pub(crate) conn: &'a Connection,
    runtime: &'a mut Runtime,
    pending: Option<&'a mut Pending>,
}

impl Ctx<'_> {
    fn identity_page(&mut self, home: &str, kind: KindCode, after: Option<ResourceId>, limit: u32) -> Result<Vec<ResourceId>, StoreError> {
        let limit = page_limit(limit)?;
        let Some(home) = self.string_id(HOME_DOMAIN, home)? else { return Ok(Vec::new()) };
        let mut statement = self.conn.prepare_cached(IDENTITIES_PAGE)?;
        let rows = statement
            .query_map(params![home, kind.as_str(), after.map_or(0, |id| id.0), limit], |row| row.get::<_, i64>(0).map(ResourceId))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
    pub(crate) fn sql(&self, code: KindCode) -> Result<&KindSql, StoreError> {
        self.runtime.sql.get(&code).ok_or(StoreError::UnknownKind { code })
    }

    fn remember_string(&mut self, domain: Code, string: &str, id: i64) {
        match &mut self.pending {
            Some(pending) => {
                pending.strings.insert(StringKey::new(domain, string), id);
                pending.journal.push(Journal::String(StringKey::new(domain, string)));
            }
            None => self.runtime.strings.insert(StringKey::new(domain, string), id),
        }
    }

    fn remember_identity(&mut self, identity: &Identity, id: ResourceId) {
        match &mut self.pending {
            Some(pending) => {
                pending.identities.insert(identity.clone(), id);
                pending.ids.insert(id, identity.clone());
                pending.journal.push(Journal::Identity(identity.clone(), id));
            }
            None => {
                self.runtime.identities.insert(identity.clone(), id);
                self.runtime.ids.insert(id, identity.clone());
            }
        }
    }

    pub(crate) fn string_id(&mut self, domain: Code, string: &str) -> Result<Option<i64>, StoreError> {
        let key = (domain, string);
        let key: &dyn StringKeyRef = &key;
        let cached = self.pending.as_ref().and_then(|pending| pending.strings.get(key).copied());
        if let Some(id) = cached.or_else(|| self.runtime.strings.get(key)) {
            return Ok(Some(id));
        }
        let id = self.conn.prepare_cached(STRING_ID)?.query_row(params![domain.as_str(), string], |row| row.get::<_, i64>(0)).optional()?;
        if let Some(id) = id {
            self.remember_string(domain, string, id);
        }
        Ok(id)
    }

    fn intern(&mut self, domain: Code, string: &str) -> Result<i64, StoreError> {
        if let Some(id) = self.string_id(domain, string)? {
            return Ok(id);
        }
        self.conn.prepare_cached(STRING_INSERT)?.execute(params![domain.as_str(), string])?;
        let id = self.conn.last_insert_rowid();
        self.remember_string(domain, string, id);
        Ok(id)
    }

    pub(crate) fn resolve(&mut self, identity: &Identity) -> Result<Option<ResourceId>, StoreError> {
        let cached = self.pending.as_ref().and_then(|pending| pending.identities.get(identity).copied());
        if let Some(id) = cached.or_else(|| self.runtime.identities.get(identity)) {
            return Ok(Some(id));
        }
        let (Some(name), Some(home)) =
            (self.string_id(RESOURCE_NAME_DOMAIN, &identity.name)?, self.string_id(HOME_DOMAIN, &identity.home)?)
        else {
            return Ok(None);
        };
        let id = self
            .conn
            .prepare_cached(IDENTITY_RESOLVE)?
            .query_row(params![identity.kind.as_str(), name, home], |row| row.get::<_, i64>(0))
            .optional()?
            .map(ResourceId);
        if let Some(id) = id {
            self.remember_identity(identity, id);
        }
        Ok(id)
    }

    fn ensure_identity(&mut self, identity: &Identity) -> Result<ResourceId, StoreError> {
        if let Some(id) = self.resolve(identity)? {
            return Ok(id);
        }
        let name = self.intern(RESOURCE_NAME_DOMAIN, &identity.name)?;
        let home = self.intern(HOME_DOMAIN, &identity.home)?;
        self.conn.prepare_cached(IDENTITY_INSERT)?.execute(params![identity.kind.as_str(), name, home])?;
        let id = ResourceId(self.conn.last_insert_rowid());
        self.remember_identity(identity, id);
        Ok(id)
    }

    fn identity_of(&mut self, id: ResourceId) -> Result<Option<Identity>, StoreError> {
        let cached = self.pending.as_ref().and_then(|pending| pending.ids.get(&id).cloned());
        if let Some(identity) = cached.or_else(|| self.runtime.ids.get(&id)) {
            return Ok(Some(identity));
        }
        let stored = self
            .conn
            .prepare_cached(IDENTITY_OF)?
            .query_row([id.0], |row| Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?)))
            .optional()?;
        let identity = stored
            .map(|(kind, name, home)| {
                let kind = Code::parse(&kind)
                    .map_err(|_| StoreError::Corrupt { table: "resource_identity".to_owned(), column: "kind".to_owned() })?;
                Ok::<_, StoreError>(Identity { kind: KindCode(kind), name, home })
            })
            .transpose()?;
        if let Some(identity) = &identity {
            self.remember_identity(identity, id);
        }
        Ok(identity)
    }

    /// Maps a logical value to its stored form, interning strings and creating identities.
    fn param(&mut self, code: KindCode, table: usize, column: &ColumnDef, value: &Value) -> Result<SqlValue, StoreError> {
        Ok(match value {
            Value::Null => SqlValue::Null,
            Value::Int(int) => SqlValue::Integer(*int),
            Value::Text(text) => SqlValue::Text(text.clone()),
            Value::Blob(bytes) => SqlValue::Blob(bytes.clone()),
            Value::Str(string) => {
                let domain = self.intern_domain(code, table, column)?;
                SqlValue::Integer(self.intern(domain, string)?)
            }
            Value::Ref(identity) => SqlValue::Integer(self.ensure_identity(identity)?.0),
            Value::Object(hash) => SqlValue::Blob(hash.0.to_vec()),
        })
    }

    /// Logical interned values must lower through an actual interned schema column.
    pub(crate) fn intern_domain(&self, code: KindCode, table: usize, column: &ColumnDef) -> Result<Code, StoreError> {
        match column.ty {
            ColumnType::Interned(domain) => Ok(domain),
            _ => Err(StoreError::Corrupt { table: self.sql(code)?.tables[table].name.clone(), column: column.name.clone() }),
        }
    }

    fn params(&mut self, code: KindCode, table: usize, start: usize, values: &[Value]) -> Result<Vec<SqlValue>, StoreError> {
        let columns = self.sql(code)?.tables[table].columns.clone();
        let Some(columns) = columns.get(start..).and_then(|columns| columns.get(..values.len())) else {
            return Err(Malformed::Shape { table: self.sql(code)?.tables[table].name.clone() }.into());
        };
        columns.iter().zip(values).map(|(column, value)| self.param(code, table, column, value)).collect()
    }

    /// Stores an event's objects, each verified against its hash; equal content shares one row.
    fn put_objects(&mut self, objects: &BTreeMap<Hash, Vec<u8>>) -> Result<(), StoreError> {
        let mut statement = self.conn.prepare_cached(OBJECT_PUT)?;
        for (hash, bytes) in objects {
            if Hash::of(bytes) != *hash {
                return Err(StoreError::TamperedObject { hash: *hash });
            }
            statement.execute(params![&hash.0[..], bytes])?;
        }
        Ok(())
    }

    /// Refuses ops naming an object the event does not carry and this store lacks: an event
    /// carries every object it sets, and an unchanged object column names one the resource's
    /// earlier state brought.
    fn check_objects(&mut self, ops: &[Op], carried: &BTreeMap<Hash, Vec<u8>>) -> Result<(), StoreError> {
        // One primary-key probe per object a row names; batch it if replication measures it (#3431).
        let mut statement = self.conn.prepare_cached(OBJECT_EXISTS)?;
        for value in ops.iter().flat_map(Op::values) {
            let Value::Object(hash) = value else { continue };
            if !carried.contains_key(hash) && statement.query_row([&hash.0[..]], |_| Ok(())).optional()?.is_none() {
                return Err(StoreError::MissingObject { hash: *hash });
            }
        }
        Ok(())
    }

    /// Deletes an identity's log entries, then the identity: entries about it keep their rows,
    /// their `about` set to null. A row of another resource still referencing it is `Referenced`.
    fn change_named(&mut self, id: ResourceId) -> Result<bool, StoreError> {
        Ok(self.conn.prepare_cached(CHANGE_NAMED)?.query_row([id.0], |_| Ok(())).optional()?.is_some())
    }

    fn remove_identity(&mut self, id: ResourceId, identity: &Identity) -> Result<(), StoreError> {
        let removed: Option<i64> = self.conn.prepare_cached(REMOVED_MAX)?.query_row([id.0], |row| row.get(0))?;
        if let Some(removed) = removed {
            let home = self.intern(HOME_DOMAIN, &identity.home)?;
            self.conn.prepare_cached(FLOOR_RAISE)?.execute(params![home, removed])?;
        }
        self.conn.prepare_cached(LOG_EXPUNGE)?.execute([id.0])?;
        match self.conn.prepare_cached(IDENTITY_DELETE)?.execute([id.0]) {
            Err(rusqlite::Error::SqliteFailure(error, _)) if error.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY => {
                return Err(StoreError::Referenced { id });
            }
            result => result?,
        };
        // The id may be reused by a later identity, so no cache keeps it.
        if let Some(pending) = &mut self.pending {
            pending.identities.remove(identity);
            pending.ids.remove(&id);
        }
        self.runtime.identities.remove(identity);
        self.runtime.ids.remove(&id);
        Ok(())
    }

    /// Writes an event's rows and logs it under `home` at `sequence`: its objects first (rows
    /// reference them through immediate foreign keys), then the lowered ops, then the entry, and
    /// the identity's sequence moves to `sequence`. `false`, with nothing logged, when the root
    /// row is not at `expected`.
    #[allow(clippy::too_many_arguments)]
    fn record(
        &mut self,
        code: KindCode,
        id: ResourceId,
        home: &str,
        header: Header,
        prev_seq: u64,
        (effect, bytes): (&Effect, &[u8]),
        sequence: i64,
        expected: Option<i64>,
    ) -> Result<bool, StoreError> {
        let (create, delete) = (header.cause == Cause::Create, header.cause == Cause::Delete);
        let ops = self.sql(code)?.lower(effect, sequence, create, delete)?;
        self.put_objects(&effect.objects)?;
        self.check_objects(&ops, &effect.objects)?;
        if !self.execute(code, id, &ops, sequence, expected)? {
            return Ok(false);
        }
        let identity = Identity { kind: code, name: self.identity_of(id)?.ok_or(StoreError::NotFound { id })?.name, home: home.to_owned() };
        self.append_log(&identity, Some(id), header, prev_seq, sequence, bytes)?;
        self.set_identity_seq(id, sequence)?;
        Ok(true)
    }

    /// Applies an event homed elsewhere: see [`Write::apply`].
    fn apply(&mut self, event: &Event) -> Result<Applied, StoreError> {
        // A kind this build does not register is a later build's: its entries are logged whole
        // and hold no rows here.
        let tables = self.runtime.sql.get(&event.kind).map(|sql| (sql.root_version.clone(), sql.tables[0].name.clone()));
        if event.home == self.runtime.home {
            return Err(StoreError::OwnHome { home: event.home.clone() });
        }
        let sequence =
            i64::try_from(event.home_seq).ok().filter(|sequence| *sequence > 0).ok_or(Malformed::Sequence { home_seq: event.home_seq })?;
        let identity = event.identity();
        // Read-only first: a duplicate or a gap creates no identity or string row. The identity's
        // sequence outlives a delete, so it alone decides both; an unknown identity is at 0, and
        // no event is at 0, so an unknown identity is never a duplicate.
        let known = self.resolve(&identity)?;
        let current = known.map_or(Ok(0), |id| self.identity_seq(id))?;
        if let Some(id) = known.filter(|_| event.home_seq <= current) {
            return Ok(Applied::Duplicate(id));
        }
        // Duplicates and gaps are per identity, but a home numbers each event once: a sequence
        // already logged for another resource is the sender's error, refused before any write.
        // The one exception is a replayed expunge, whose identity is gone.
        if let Some(home) = self.string_id(HOME_DOMAIN, &event.home)? {
            let logged: Option<String> =
                self.conn.prepare_cached(LOG_CAUSE)?.query_row(params![home, sequence], |row| row.get(0)).optional()?;
            match logged {
                Some(cause) if cause == Cause::Expunge.name() && event.cause == Cause::Expunge => return Ok(Applied::AlreadyExpunged),
                Some(_) => return Err(Malformed::ReusedSequence { home: event.home.clone(), home_seq: event.home_seq }.into()),
                None => {}
            }
        }
        if event.cause == Cause::Expunge {
            self.require_change(event)?;
            return self.apply_expunge(event, known, current, sequence);
        }
        // An expunged identity has no row to hold its sequence, but its expunge entry stays: an
        // event older than it is a late duplicate, never a new resource.
        if known.is_none() && self.expunged_after(&identity, sequence)? {
            return Ok(Applied::AlreadyExpunged);
        }
        if event.prev_seq != current {
            return Err(StoreError::Gap { expected: current, found: event.prev_seq });
        }
        self.require_change(event)?;
        let Some((root, root_table)) = tables else { return self.apply_unregistered(event, known, sequence) };
        // An edge's codes are not checked: its home, the record's one writer, judged it, and a
        // later home's edge or label this build does not know reads as unknown.
        if !matches!(event.cause, Cause::Edge { .. })
            && (event.about.is_some() || (event.cause == Cause::Delete && !event.effect.changes.is_empty()))
        {
            return Err(Malformed::Shape { table: root_table }.into());
        }
        let id = match known {
            Some(id) => id,
            None => self.ensure_identity(&identity)?,
        };
        let stored: Option<i64> = self.conn.prepare_cached(&root)?.query_row([id.0], |row| row.get(0)).optional()?;
        if event.cause == Cause::Create && stored.is_some() {
            return Err(StoreError::Exists { kind: identity.kind, name: identity.name });
        }
        let bytes = event.effect.encode()?;
        let header = Header {
            topic: event.topic,
            cause: event.cause,
            change: event.change,
            about: event.about.clone(),
            arguments: event.arguments.clone(),
        };
        if !self.record(event.kind, id, &event.home, header, event.prev_seq, (&event.effect, &bytes), sequence, stored)? {
            return Err(StoreError::NotFound { id });
        }
        if event.cause == Cause::Create {
            self.set_created(id, &event.home, event.change, event.effect.created)?;
        }
        // The log explains the record again from its first entry here.
        self.conn.prepare_cached(SNAPSHOT_CAUSE_DELETE)?.execute([id.0])?;
        let home = self.intern(HOME_DOMAIN, &event.home)?;
        self.conn.prepare_cached(SEQUENCE_RAISE)?.execute(params![home, sequence])?;
        Ok(Applied::Applied(Stamp { id, version: event.home_seq }))
    }

    /// Another home's entry of a kind this build does not register: logged whole, with the objects
    /// it carries, and the identity's sequence moved, so later entries of the resource follow it
    /// and a build that registers the kind finds them. No rows are written.
    fn apply_unregistered(&mut self, event: &Event, known: Option<ResourceId>, sequence: i64) -> Result<Applied, StoreError> {
        let identity = event.identity();
        let id = match known {
            Some(id) => id,
            None => self.ensure_identity(&identity)?,
        };
        let header = Header {
            topic: event.topic,
            cause: event.cause,
            change: event.change,
            about: event.about.clone(),
            arguments: event.arguments.clone(),
        };
        self.put_objects(&event.effect.objects)?;
        let bytes = event.effect.encode()?;
        self.append_log(&identity, Some(id), header, event.prev_seq, sequence, &bytes)?;
        self.set_identity_seq(id, sequence)?;
        if event.cause == Cause::Create {
            self.set_created(id, &event.home, event.change, event.effect.created)?;
        }
        let home = self.intern(HOME_DOMAIN, &event.home)?;
        self.conn.prepare_cached(SEQUENCE_RAISE)?.execute(params![home, sequence])?;
        Ok(Applied::Applied(Stamp { id, version: event.home_seq }))
    }

    /// Whether this store logged an expunge of `identity` after `sequence` of its home.
    fn expunged_after(&mut self, identity: &Identity, sequence: i64) -> Result<bool, StoreError> {
        let Some(home) = self.string_id(HOME_DOMAIN, &identity.home)? else { return Ok(false) };
        let mut statement = self.conn.prepare_cached(LOG_EXPUNGED_AFTER)?;
        let effects = statement.query_map(params![home, sequence], |row| row.get::<_, Vec<u8>>(0))?;
        for effect in effects {
            if Effect::decode(&effect?)?.expunged.as_ref() == Some(identity) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Another home's expunge: the identity's entries and identity go, if this store holds them,
    /// and the entry is logged. A store that never held the identity (it learned of the resource
    /// only after its entries were expunged at home) logs the entry alone.
    fn apply_expunge(&mut self, event: &Event, known: Option<ResourceId>, current: u64, sequence: i64) -> Result<Applied, StoreError> {
        let identity = event.identity();
        let root = self.runtime.sql.get(&event.kind).map(|sql| (sql.tables[0].name.clone(), sql.root_version.clone()));
        if event.effect.expunged.as_ref() != Some(&identity) || !event.effect.changes.is_empty() || event.about.is_some() {
            let table = root.map_or_else(|| event.kind.to_string(), |(table, _)| table);
            return Err(Malformed::Shape { table }.into());
        }
        if let Some(id) = known {
            if event.prev_seq != current {
                return Err(StoreError::Gap { expected: current, found: event.prev_seq });
            }
            // A kind this build does not register holds no rows here.
            if let Some((_, root_version)) = &root {
                if self.conn.prepare_cached(root_version)?.query_row([id.0], |_| Ok(())).optional()?.is_some() {
                    return Err(StoreError::Live { id });
                }
            }
            self.remove_identity(id, &identity)?;
        }
        let header =
            Header { topic: event.topic, cause: Cause::Expunge, change: event.change, about: None, arguments: event.arguments.clone() };
        let bytes = event.effect.encode()?;
        self.append_log(&event.identity(), None, header, event.prev_seq, sequence, &bytes)?;
        let home = self.intern(HOME_DOMAIN, &event.home)?;
        self.conn.prepare_cached(SEQUENCE_RAISE)?.execute(params![home, sequence])?;
        Ok(Applied::Expunged)
    }

    /// Seeds a resource from its snapshot: see [`Write::restore`].
    fn restore(&mut self, snapshot: &Snapshot) -> Result<Stamp, StoreError> {
        let root = self.runtime.sql.get(&snapshot.kind).map(|sql| sql.root_version.clone());
        if snapshot.home == self.runtime.home {
            return Err(StoreError::OwnHome { home: snapshot.home.clone() });
        }
        let sequence = i64::try_from(snapshot.version)
            .ok()
            .filter(|sequence| *sequence > 0)
            .ok_or(Malformed::Sequence { home_seq: snapshot.version })?;
        let identity = Identity { kind: snapshot.kind, name: snapshot.name.clone(), home: snapshot.home.clone() };
        let exists = || StoreError::Exists { kind: identity.kind, name: identity.name.clone() };
        let id = self.ensure_identity(&identity)?;
        if self.identity_seq(id)? >= snapshot.version {
            return Err(exists());
        }
        if let Some(root) = &root {
            if self.conn.prepare_cached(root)?.query_row([id.0], |_| Ok(())).optional()?.is_some() {
                return Err(exists());
            }
            let sql = self.sql(snapshot.kind)?;
            let mut ops = match snapshot.tables.is_empty() {
                true => {
                    if snapshot.rows.tables.len() != sql.tables.len() || snapshot.rows.tables[0].len() != 1 {
                        return Err(Malformed::Shape { table: sql.tables[0].name.clone() }.into());
                    }
                    let mut ops = vec![Op::Root { values: snapshot.rows.tables[0][0].values.clone() }];
                    for (table, rows) in snapshot.rows.tables.iter().enumerate().skip(1) {
                        ops.extend(rows.iter().map(|row| Op::Insert { table, key: row.key.clone(), values: row.values.clone() }));
                    }
                    ops
                }
                false => sql.lower_snapshot(&snapshot.tables, &snapshot.rows)?,
            };
            if snapshot.unread && !ops.contains(&Op::Unread) {
                ops.push(Op::Unread);
            }
            self.put_objects(&snapshot.rows.objects)?;
            self.check_objects(&ops, &snapshot.rows.objects)?;
            self.execute(snapshot.kind, id, &ops, sequence, None)?;
        }
        self.set_identity_seq(id, sequence)?;
        if let Some(created_at) = snapshot.created_at {
            self.conn.prepare_cached(IDENTITY_RESTORE_CREATED)?.execute(params![created_at.0, id.0])?;
        }
        if let Some(cause) = &snapshot.cause {
            // A record's changes are its home's: a cause from elsewhere, or later than the
            // snapshot's version, is not this record's.
            if cause.home != snapshot.home || cause.seq > snapshot.version {
                return Err(Malformed::ChangeMismatch { home: cause.home.clone(), seq: cause.seq }.into());
            }
            self.record_change(cause)?;
            let home = self.intern(HOME_DOMAIN, &cause.home)?;
            let seq = i64::try_from(cause.seq).map_err(|_| Malformed::Sequence { home_seq: cause.seq })?;
            self.conn.prepare_cached(SNAPSHOT_CAUSE_PUT)?.execute(params![id.0, home, seq])?;
        }
        // The snapshot's version is its newest entry's sequence: `entries` are earlier ones, while a
        // receipt may be that one.
        let entries = snapshot.entries.iter().map(|entry| (entry, snapshot.version.saturating_sub(1)));
        let receipts = snapshot.receipts.iter().map(|entry| (entry, snapshot.version));
        for (CarriedEntry { event, change }, newest) in entries.chain(receipts) {
            // An entry carried is one of this resource, at its home, in its change.
            if event.identity() != identity || event.home_seq > newest || change.home != event.home || change.seq != event.change {
                return Err(Malformed::ChangeMismatch { home: event.home.clone(), seq: event.home_seq }.into());
            }
            let seq = i64::try_from(event.home_seq).map_err(|_| Malformed::Sequence { home_seq: event.home_seq })?;
            let home = self.intern(HOME_DOMAIN, &event.home)?;
            // Held already, as one this store logged or an earlier restore carried.
            if self.conn.prepare_cached(LOG_CAUSE)?.query_row(params![home, seq], |_| Ok(())).optional()?.is_some() {
                continue;
            }
            self.record_change(change)?;
            let header = Header {
                topic: event.topic,
                cause: event.cause,
                change: event.change,
                about: event.about.clone(),
                arguments: event.arguments.clone(),
            };
            // Recorded, not applied: the rows already hold its effect, and the home's sequence
            // stays where the snapshot left it.
            self.append_log(&identity, Some(id), header, event.prev_seq, seq, &event.effect.encode()?)?;
        }
        let home = self.intern(HOME_DOMAIN, &snapshot.home)?;
        self.conn.prepare_cached(SEQUENCE_RAISE)?.execute(params![home, sequence])?;
        Ok(Stamp { id, version: snapshot.version })
    }

    /// The home sequence of the identity's last event; 0 when it has none.
    fn identity_seq(&mut self, id: ResourceId) -> Result<u64, StoreError> {
        let seq: i64 = self.conn.prepare_cached(IDENTITY_SEQ)?.query_row([id.0], |row| row.get(0))?;
        u64::try_from(seq).map_err(|_| StoreError::Corrupt { table: "resource_identity".into(), column: "seq".into() })
    }

    fn set_identity_seq(&mut self, id: ResourceId, seq: i64) -> Result<(), StoreError> {
        self.conn.prepare_cached(IDENTITY_SET_SEQ)?.execute(params![seq, id.0])?;
        Ok(())
    }

    /// Appends one entry under `home` at `sequence`: `resource` is `None` only for an expunge.
    #[allow(clippy::too_many_arguments)]
    fn append_log(
        &mut self,
        identity: &Identity,
        resource: Option<ResourceId>,
        header: Header,
        prev_seq: u64,
        sequence: i64,
        effect: &[u8],
    ) -> Result<(), StoreError> {
        let home = self.intern(HOME_DOMAIN, &identity.home)?;
        let change = i64::try_from(header.change).map_err(|_| Malformed::Sequence { home_seq: header.change })?;
        let about = header.about.as_ref().map(|about| self.ensure_identity(about)).transpose()?.map(|id| id.0);
        let (edge, from, to) = match header.cause {
            Cause::Edge { edge, from, to } => (Some(edge), Some(from), Some(to)),
            _ => (None, None, None),
        };
        let (edge, from, to) = (edge.as_ref().map(Code::as_str), from.as_ref().map(Code::as_str), to.as_ref().map(Code::as_str));
        let prev_seq = i64::try_from(prev_seq).map_err(|_| Malformed::Sequence { home_seq: prev_seq })?;
        self.conn.prepare_cached(LOG_APPEND)?.execute(params![
            home,
            sequence,
            change,
            resource.map(|id| id.0),
            prev_seq,
            header.cause.name(),
            edge,
            from,
            to,
            about,
            header.arguments,
            effect,
            header.topic.as_str()
        ])?;
        Ok(())
    }

    /// Executes ops for resource `id` as a write at `sequence`. `expected` is the root row's
    /// version before the write (`None` when it has none). Every write moves the root to
    /// `sequence`: by the root ops (the first checks `expected`, later ones find `sequence`), or
    /// by a version update when the ops name only child rows. Returns `false` when the root row
    /// is not at `expected`, so the caller can tell a conflict from a missing resource. A `Set` of
    /// a child row that does not exist is `NoRecord`. A label-plus-data state's fields are set by
    /// one statement, so its per-label CHECK holds after it; so are the root's plain fields, for a
    /// rule between them.
    fn execute(
        &mut self,
        code: KindCode,
        id: ResourceId,
        ops: &[Op],
        sequence: i64,
        mut expected: Option<i64>,
    ) -> Result<bool, StoreError> {
        if !ops.iter().any(Op::names_root) {
            let Some(expected) = expected else { return Ok(false) };
            let sql = &self.sql(code)?.root_update_version;
            if self.conn.prepare_cached(sql)?.execute(params![sequence, id.0, expected])? == 0 {
                return Ok(false);
            }
        }
        let moved = Some(sequence);
        let sets: Vec<(usize, &Vec<Value>)> = ops
            .iter()
            .filter_map(|op| match op {
                Op::Set { table: 0, field, values, .. } => Some((*field, values)),
                _ => None,
            })
            .collect();
        if sets.len() > 1 {
            let Some(at) = expected else { return Ok(false) };
            let mut params = vec![SqlValue::Integer(sequence)];
            let mut columns = Vec::new();
            for (field, values) in &sets {
                let target = &self.sql(code)?.tables[0];
                let span = target.fields[*field].columns.clone();
                let start = target.key_len + span.start;
                columns.extend(target.columns[start..target.key_len + span.end].iter().map(|column| quote_ident(&column.name)));
                params.extend(self.params(code, 0, start, values)?);
            }
            let assigned: Vec<String> = columns.iter().enumerate().map(|(n, column)| format!("{column} = ?{}", n + 2)).collect();
            let (table, next) = (quote_ident(&self.sql(code)?.tables[0].name), columns.len() + 2);
            let sql = format!(
                "UPDATE {table} SET \"version\" = ?1, {} WHERE \"id\" = ?{next} AND \"version\" = ?{}",
                assigned.join(", "),
                next + 1
            );
            params.extend([SqlValue::Integer(id.0), SqlValue::Integer(at)]);
            if !self.row_written(code, &sql, params, 0, &[])? {
                return Ok(false);
            }
            expected = moved;
        }
        for op in ops {
            match op {
                Op::Set { table: 0, .. } if sets.len() > 1 => {}
                Op::Root { values } => {
                    let mut params = vec![SqlValue::Integer(id.0), SqlValue::Integer(sequence)];
                    params.extend(self.params(code, 0, 0, values)?);
                    let sql = &self.sql(code)?.tables[0].insert;
                    self.conn.prepare_cached(sql)?.execute(params_from_iter(params))?;
                    expected = moved;
                }
                Op::Insert { table, key, values } => {
                    let mut params = vec![SqlValue::Integer(id.0)];
                    params.extend(self.params(code, *table, 0, key)?);
                    params.extend(self.params(code, *table, self.sql(code)?.tables[*table].key_len, values)?);
                    let sql = &self.sql(code)?.tables[*table].insert;
                    self.conn.prepare_cached(sql)?.execute(params_from_iter(params))?;
                }
                Op::Put { table, key, values } => {
                    let mut params = vec![SqlValue::Integer(id.0)];
                    params.extend(self.params(code, *table, 0, key)?);
                    params.extend(self.params(code, *table, self.sql(code)?.tables[*table].key_len, values)?);
                    let sql = &self.sql(code)?.tables[*table].upsert;
                    self.conn.prepare_cached(sql)?.execute(params_from_iter(params))?;
                }
                Op::Set { table, key, field, values } => {
                    let target = &self.sql(code)?.tables[*table];
                    let start = target.key_len + target.fields[*field].columns.start;
                    let mut params = Vec::new();
                    if *table == 0 {
                        let Some(expected) = expected else { return Ok(false) };
                        params.push(SqlValue::Integer(sequence));
                        params.extend(self.params(code, *table, start, values)?);
                        params.extend([SqlValue::Integer(id.0), SqlValue::Integer(expected)]);
                    } else {
                        params.extend(self.params(code, *table, start, values)?);
                        params.push(SqlValue::Integer(id.0));
                        params.extend(self.params(code, *table, 0, key)?);
                    }
                    let sql = self.sql(code)?.tables[*table].fields[*field].update.clone();
                    if !self.row_written(code, &sql, params, *table, key)? {
                        return Ok(false);
                    }
                    if *table == 0 {
                        expected = moved;
                    }
                }
                Op::State { table, key, group, members } => {
                    let mut params = Vec::new();
                    let check = if *table == 0 {
                        let Some(expected) = expected else { return Ok(false) };
                        params.push(SqlValue::Integer(sequence));
                        Some(expected)
                    } else {
                        None
                    };
                    for (member, values) in members.iter().enumerate() {
                        params.push(SqlValue::Integer(1));
                        let target = &self.sql(code)?.tables[*table];
                        let field = target.groups[*group].fields[member];
                        let start = target.key_len + target.fields[field].columns.start;
                        params.extend(self.params(code, *table, start, values)?);
                    }
                    match check {
                        Some(expected) => params.extend([SqlValue::Integer(id.0), SqlValue::Integer(expected)]),
                        None => {
                            params.push(SqlValue::Integer(id.0));
                            params.extend(self.params(code, *table, 0, key)?);
                        }
                    }
                    let sql = self.sql(code)?.tables[*table].groups[*group].update.clone();
                    if !self.row_written(code, &sql, params, *table, key)? {
                        return Ok(false);
                    }
                    if *table == 0 {
                        expected = moved;
                    }
                }
                Op::Delete { table, key } => {
                    if *table == 0 {
                        return Err(Malformed::RootDelete { table: self.sql(code)?.tables[0].name.clone() }.into());
                    }
                    let mut params = vec![SqlValue::Integer(id.0)];
                    params.extend(self.params(code, *table, 0, key)?);
                    let sql = &self.sql(code)?.tables[*table].delete;
                    self.conn.prepare_cached(sql)?.execute(params_from_iter(params))?;
                }
                Op::DeleteResource => {
                    let Some(expected) = expected else { return Ok(false) };
                    // Child rows go with the root row through their cascading foreign keys.
                    let sql = &self.sql(code)?.root_delete;
                    if self.conn.prepare_cached(sql)?.execute(params![id.0, expected])? == 0 {
                        return Ok(false);
                    }
                }
                Op::Unread => {
                    if let Some((mark, _)) = &self.sql(code)?.unread {
                        let mark = mark.clone();
                        self.conn.prepare_cached(&mark)?.execute([id.0])?;
                    }
                }
            }
        }
        Ok(true)
    }

    /// Runs one row's field update: `false` when the root row is not at the expected version; a
    /// `records` row that does not exist is `NoRecord`.
    fn row_written(&mut self, code: KindCode, sql: &str, params: Vec<SqlValue>, table: usize, key: &[Value]) -> Result<bool, StoreError> {
        if self.conn.prepare_cached(sql)?.execute(params_from_iter(params))? > 0 {
            return Ok(true);
        }
        if table == 0 {
            return Ok(false);
        }
        Err(StoreError::NoRecord { table: self.sql(code)?.tables[table].name.clone(), key: key.to_vec() })
    }

    /// Logged events homed at `home` after `after`, in home order, by the primary key.
    fn changes_since(&mut self, home: &str, after: u64, limit: u32) -> Result<Vec<Event>, StoreError> {
        let limit = page_limit(limit)?;
        let Some(home) = self.string_id(HOME_DOMAIN, home)? else { return Ok(Vec::new()) };
        let after = i64::try_from(after).unwrap_or(i64::MAX);
        self.events(LOG_BY_HOME, params![home, after, limit]).map(|events| events.into_iter().map(|(_, _, event)| event).collect())
    }

    /// Reads entries until the next would take the page past the store's byte budget; the first is
    /// always taken, so a page is never empty while entries remain. Each comes with its rowid and
    /// its change's time.
    fn events(&mut self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<(i64, Timestamp, Event)>, StoreError> {
        let rows: Vec<LogRow> = {
            let mut statement = self.conn.prepare_cached(sql)?;
            let rows = statement.query_map(params, LogRow::read)?;
            let mut out = Vec::new();
            let mut used = 0usize;
            for row in rows {
                let row = row?;
                used = used.saturating_add(row.effect.len()).saturating_add(row.arguments.as_ref().map_or(0, Vec::len));
                if !out.is_empty() && used > PAGE_BYTES {
                    break;
                }
                out.push(row);
            }
            out
        };
        rows.into_iter().map(|row| self.event(row)).collect()
    }

    fn event(&mut self, row: LogRow) -> Result<(i64, Timestamp, Event), StoreError> {
        let corrupt = |column: &str| StoreError::Corrupt { table: "log".into(), column: column.into() };
        let effect = Effect::decode(&row.effect)?;
        let identity = match row.resource {
            Some(id) => self.identity_of(ResourceId(id))?.ok_or_else(|| corrupt("resource"))?,
            None => effect.expunged.clone().ok_or_else(|| corrupt("effect"))?,
        };
        let cause = match (row.cause.as_str(), row.edge.as_deref(), row.from.as_deref(), row.to.as_deref()) {
            ("create", None, None, None) => Cause::Create,
            ("edit", None, None, None) => Cause::Edit,
            ("edge", Some(edge), Some(from), Some(to)) => {
                let code = |text: &str, column: &str| Code::parse(text).map_err(|_| corrupt(column));
                Cause::Edge { edge: code(edge, "edge")?, from: code(from, "from")?, to: code(to, "to")? }
            }
            ("delete", None, None, None) => Cause::Delete,
            ("expunge", None, None, None) => Cause::Expunge,
            _ => return Err(corrupt("cause")),
        };
        let about = row.about.map(|id| self.identity_of(ResourceId(id))?.ok_or_else(|| corrupt("about"))).transpose()?;
        let sequence = |value: i64, column: &str| u64::try_from(value).map_err(|_| corrupt(column));
        let event = Event {
            topic: Code::parse(&row.topic).map_err(|_| corrupt("topic"))?,
            kind: identity.kind,
            name: identity.name,
            home: row.home,
            home_seq: sequence(row.home_seq, "home_seq")?,
            prev_seq: sequence(row.prev_seq, "prev_seq")?,
            cause,
            change: sequence(row.change, "change")?,
            about,
            arguments: row.arguments,
            effect,
        };
        Ok((row.rowid, Timestamp(row.at), event))
    }

    /// The change `seq` homed at `home`, with its items in order.
    fn change(&mut self, home: &str, seq: u64) -> Result<Option<ChangeHeader>, StoreError> {
        let Some(home_id) = self.string_id(HOME_DOMAIN, home)? else { return Ok(None) };
        let seq_param = i64::try_from(seq).map_err(|_| Malformed::Sequence { home_seq: seq })?;
        let header: Option<(String, i64)> = self
            .conn
            .prepare_cached(CHANGE_GET)?
            .query_row(params![home_id, seq_param], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((writer, at)) = header else { return Ok(None) };
        let corrupt = |column: &str| StoreError::Corrupt { table: "change_items".into(), column: column.into() };
        let rows: Vec<(String, String, String, Option<String>)> = {
            let mut statement = self.conn.prepare_cached(CHANGE_ITEMS)?;
            let rows = statement.query_map(params![home_id, seq_param], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?;
            rows.collect::<Result<_, _>>()?
        };
        let items = rows
            .into_iter()
            .map(|(kind, name, home, revision)| {
                let kind = KindCode(Code::parse(&kind).map_err(|_| corrupt("record"))?);
                Ok(ChangeItem { record: Identity { kind, name, home }, revision })
            })
            .collect::<Result<_, StoreError>>()?;
        Ok(Some(ChangeHeader { home: home.to_owned(), seq, writer, at: Timestamp(at), items, by: By::Nobody }))
    }

    /// The change of resource `id`'s newest entry: why it is as it is.
    fn last_change(&mut self, id: ResourceId) -> Result<Option<ChangeHeader>, StoreError> {
        // A record held from a snapshot has no entry here until its next one arrives: its
        // snapshot's cause explains it until then.
        let held: Option<(String, i64)> =
            self.conn.prepare_cached(SNAPSHOT_CAUSE_GET)?.query_row([id.0], |row| Ok((row.get(0)?, row.get(1)?))).optional()?;
        let last = match held {
            Some(held) => Some(held),
            None => self.conn.prepare_cached(LOG_LAST_CHANGE)?.query_row([id.0], |row| Ok((row.get(0)?, row.get(1)?))).optional()?,
        };
        let Some((home, seq)) = last else { return Ok(None) };
        let seq = u64::try_from(seq).map_err(|_| StoreError::Corrupt { table: "log".into(), column: "change".into() })?;
        self.change(&home, seq)
    }

    fn created(&mut self, id: ResourceId) -> Result<Option<CreatedAt>, StoreError> {
        let at: Option<Option<i64>> = self.conn.prepare_cached(IDENTITY_CREATED)?.query_row([id.0], |row| row.get(0)).optional()?;
        Ok(at.flatten().map(CreatedAt))
    }

    /// Writes on identity `id` that it was created by change `seq` of `home`: at `created` when
    /// the create carries it, otherwise at that change's time.
    fn set_created(&mut self, id: ResourceId, home: &str, seq: u64, created: Option<CreatedAt>) -> Result<(), StoreError> {
        if let Some(created) = created {
            self.conn.prepare_cached(IDENTITY_RESTORE_CREATED)?.execute(params![created.0, id.0])?;
            return Ok(());
        }
        let home = self.intern(HOME_DOMAIN, home)?;
        let seq = i64::try_from(seq).map_err(|_| Malformed::Sequence { home_seq: seq })?;
        self.conn.prepare_cached(IDENTITY_SET_CREATED)?.execute(params![id.0, home, seq])?;
        Ok(())
    }

    /// An entry's change arrives before it (`record_change`); without it the entry says neither
    /// who wrote it nor why. Checked once the entry is known to be neither a duplicate nor a gap.
    fn require_change(&mut self, event: &Event) -> Result<(), StoreError> {
        let change = i64::try_from(event.change).map_err(|_| Malformed::Sequence { home_seq: event.change })?;
        let held = match self.string_id(HOME_DOMAIN, &event.home)? {
            Some(home) => self.conn.prepare_cached(CHANGE_EXISTS)?.query_row(params![home, change], |_| Ok(())).optional()?.is_some(),
            None => false,
        };
        if held {
            Ok(())
        } else {
            Err(StoreError::MissingChange { home: event.home.clone(), seq: event.change })
        }
    }

    /// Records a change homed elsewhere: see [`Write::record_change`].
    fn record_change(&mut self, change: &ChangeHeader) -> Result<(), StoreError> {
        if change.home == self.runtime.home {
            return Err(StoreError::OwnHome { home: change.home.clone() });
        }
        let sequence = i64::try_from(change.seq).ok().filter(|seq| *seq > 0).ok_or(Malformed::Sequence { home_seq: change.seq })?;
        let home = self.intern(HOME_DOMAIN, &change.home)?;
        if self.conn.prepare_cached(CHANGE_EXISTS)?.query_row(params![home, sequence], |_| Ok(())).optional()?.is_some() {
            // Recorded again, as a stream re-sends a change before an entry naming it: the same
            // change, or the sender's is not the home's.
            // A home's reset keeps its change rows, so the sequence they took is raised again.
            return match self.change(&change.home, change.seq)? {
                Some(held) if held == *change => {
                    self.conn.prepare_cached(SEQUENCE_RAISE)?.execute(params![home, sequence])?;
                    Ok(())
                }
                _ => Err(Malformed::ChangeMismatch { home: change.home.clone(), seq: change.seq }.into()),
            };
        }
        self.insert_change(&change.home, sequence, &change.writer, change.at, &change.items)?;
        self.conn.prepare_cached(SEQUENCE_RAISE)?.execute(params![home, sequence])?;
        Ok(())
    }

    fn insert_change(&mut self, home: &str, sequence: i64, writer: &str, at: Timestamp, items: &[ChangeItem]) -> Result<(), StoreError> {
        let home = self.intern(HOME_DOMAIN, home)?;
        let writer = self.intern(WRITER_DOMAIN, writer)?;
        self.conn.prepare_cached(CHANGE_APPEND)?.execute(params![home, sequence, writer, at.micros()])?;
        for (pos, item) in items.iter().enumerate() {
            let record = self.ensure_identity(&item.record)?;
            let pos = i64::try_from(pos).map_err(|_| Malformed::Shape { table: "change_items".into() })?;
            self.conn.prepare_cached(CHANGE_ITEM_APPEND)?.execute(params![home, sequence, pos, record.0, item.revision])?;
        }
        Ok(())
    }

    /// The root row and every child row of one resource, each read by primary key.
    fn snapshot(&mut self, id: ResourceId) -> Result<Option<Snapshot>, StoreError> {
        let Some(identity) = self.identity_of(id)? else { return Ok(None) };
        let conn = self.conn;
        let sql = self.sql(identity.kind)?;
        let root = &sql.tables[0];
        let stored = conn
            .prepare_cached(&root.select)?
            .query_row([id.0], |row| (0..=root.columns.len()).map(|n| row.get::<_, SqlValue>(n)).collect::<Result<Vec<_>, _>>())
            .optional()?;
        let Some(mut stored) = stored else { return Ok(None) };
        let version = match stored.remove(0) {
            SqlValue::Integer(version) => u64::try_from(version).ok(),
            _ => None,
        }
        .ok_or_else(|| StoreError::Corrupt { table: root.name.clone(), column: "version".into() })?;
        let mut raw = vec![vec![stored]];
        for table in &sql.tables[1..] {
            let mut statement = conn.prepare_cached(&table.select)?;
            let rows = statement.query_map([id.0], |row| (0..table.columns.len()).map(|n| row.get::<_, SqlValue>(n)).collect())?;
            raw.push(rows.collect::<Result<Vec<Vec<SqlValue>>, _>>()?);
        }
        let mut rows = Rows::with_tables(raw.len());
        for (index, table_rows) in raw.into_iter().enumerate() {
            for stored in table_rows {
                let row = self.logical_row(identity.kind, index, stored, Some(&mut rows.objects))?;
                rows.tables[index].push(row);
            }
        }
        rows.sort();
        let unread = self.marked(identity.kind, id)?;
        Ok(Some(Snapshot {
            kind: identity.kind,
            name: identity.name,
            home: identity.home,
            version,
            rows,
            cause: None,
            created_at: None,
            made_by: By::Nobody,
            entries: Vec::new(),
            receipts: Vec::new(),
            unread,
            tables: Vec::new(),
        }))
    }

    fn object(&self, hash: Hash) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self.conn.prepare_cached(OBJECT_BYTES)?.query_row([&hash.0[..]], |row| row.get(0)).optional()?)
    }

    fn ids(&self, sql: &str, params: Vec<SqlValue>) -> Result<Vec<ResourceId>, StoreError> {
        let mut statement = self.conn.prepare_cached(sql)?;
        let ids = statement.query_map(params_from_iter(params), |row| row.get(0).map(ResourceId))?;
        Ok(ids.collect::<Result<_, _>>()?)
    }

    fn indexed(&mut self, kind: KindCode, index: &str, eq: &[Cell<'_>]) -> Result<Vec<ResourceId>, StoreError> {
        let unknown = || StoreError::UnknownIndex { kind, index: index.to_owned() };
        let found = self.sql(kind)?.indexes.iter().find(|held| held.name == index).ok_or_else(unknown)?;
        if eq.is_empty() && !found.eq.is_empty() || eq.len() > found.eq.len() {
            return Err(unknown());
        }
        let (columns, sql) = (found.eq.clone(), found.under[eq.len()].clone());
        let mut params = Vec::with_capacity(eq.len());
        for (column, cell) in columns.iter().zip(eq) {
            let param = match (*cell, &column.ty) {
                (Cell::Null, _) => None,
                // A string or record no row was written with is in none.
                (Cell::Str(string), ColumnType::Interned(domain)) => self.string_id(*domain, string)?.map(SqlValue::Integer),
                (Cell::Ref(record), _) => self.resolve(&record.identity())?.map(|id| SqlValue::Integer(id.0)),
                (Cell::Int(int), _) => Some(SqlValue::Integer(int)),
                (Cell::Text(text), _) => Some(SqlValue::Text(text.to_owned())),
                (Cell::Code(tag), _) => Some(SqlValue::Text(held_code(tag).as_str().to_owned())),
                (Cell::Blob(bytes), _) => Some(SqlValue::Blob(bytes.to_vec())),
                (Cell::Object(hash), _) => Some(SqlValue::Blob(hash.0.to_vec())),
                (Cell::Str(_), _) => return Err(unknown()),
            };
            let Some(param) = param else { return Ok(Vec::new()) };
            params.push(param);
        }
        self.ids(&sql, params)
    }

    /// The rows `id`, of `kind`, has in `table`, in key order; none when it is not held.
    fn table_rows(&mut self, kind: KindCode, id: ResourceId, table: usize) -> Result<Vec<Row>, StoreError> {
        let conn = self.conn;
        let sql = self.sql(kind)?.tables.get(table).ok_or(StoreError::UnknownKind { code: kind })?;
        // The root's rows lead with their version.
        let (first, columns) = (usize::from(sql.parent.is_none()), sql.columns.len());
        let mut statement = conn.prepare_cached(&sql.select)?;
        let stored = statement.query_map([id.0], |row| (first..first + columns).map(|n| row.get::<_, SqlValue>(n)).collect())?;
        let stored = stored.collect::<Result<Vec<Vec<SqlValue>>, _>>()?;
        let mut rows = stored.into_iter().map(|row| self.logical_row(kind, table, row, None)).collect::<Result<Vec<_>, _>>()?;
        rows.sort_by(|left, right| left.key.cmp(&right.key));
        Ok(rows)
    }

    /// Whether a closed kind's record was marked unread as it was written.
    fn marked(&self, kind: KindCode, id: ResourceId) -> Result<bool, StoreError> {
        match &self.sql(kind)?.unread {
            Some((_, read)) => Ok(self.conn.prepare_cached(read)?.query_row([id.0], |row| row.get(0))?),
            None => Ok(false),
        }
    }

    /// Maps stored values back to logical ones, collecting in `objects` those the row names.
    fn logical_row(
        &mut self,
        code: KindCode,
        table: usize,
        stored: Vec<SqlValue>,
        mut objects: Option<&mut BTreeMap<Hash, Vec<u8>>>,
    ) -> Result<Row, StoreError> {
        let (key_len, columns, name) = {
            let table = &self.sql(code)?.tables[table];
            (table.key_len, table.columns.clone(), table.name.clone())
        };
        let mut values = Vec::with_capacity(stored.len());
        for (column, value) in columns.iter().zip(stored) {
            let corrupt = || StoreError::Corrupt { table: name.clone(), column: column.name.clone() };
            let logical = match (&column.ty, value) {
                (_, SqlValue::Null) => Value::Null,
                (ColumnType::Text | ColumnType::Code(_), SqlValue::Text(text)) => Value::Text(text),
                (ColumnType::Blob | ColumnType::Cbor, SqlValue::Blob(bytes)) => Value::Blob(bytes),
                (ColumnType::Interned(_), SqlValue::Text(text)) => Value::Str(text),
                (ColumnType::Ref, SqlValue::Integer(id)) => Value::Ref(self.identity_of(ResourceId(id))?.ok_or_else(corrupt)?),
                (ColumnType::Frozen, SqlValue::Blob(bytes)) => {
                    let hash = Hash(bytes.try_into().map_err(|_| corrupt())?);
                    if let Some(Entry::Vacant(slot)) = objects.as_mut().map(|objects| objects.entry(hash)) {
                        slot.insert(self.object(hash)?.ok_or_else(corrupt)?);
                    }
                    Value::Object(hash)
                }
                (ColumnType::Integer | ColumnType::Bool | ColumnType::Timestamp, SqlValue::Integer(int)) => Value::Int(int),
                _ => return Err(corrupt()),
            };
            values.push(logical);
        }
        let row_values = values.split_off(key_len);
        Ok(Row { key: values, values: row_values })
    }
}
