//! The shared tables every kind's tables reference.

use std::{
    collections::{BTreeSet, HashMap},
    fmt::Write as _,
};

use crate::{quote_ident, render_ddl_with, render_indexes, render_views, DdlMode, StoreError, CODES_DDL, LOG_EDGE_FIELD, LOG_LABEL_FIELD};
use flotilla_schema::{ColumnDef, ColumnType, KindRegistry, Table, TableSet, When};
use rusqlite::Connection;

/// `strings` interns names and interned columns; `resource_identity` holds every resource's
/// (kind, name, home), with homes filtered through `resource_identity_by_home`, and its `seq`:
/// the home sequence of the last event written or applied for it, kept after a delete as a
/// tombstone, so replaying an older event is a duplicate; and its `created_at`, in nanoseconds
/// since the epoch (a `CreatedAt`), not the microseconds every other stored time uses: the old
/// store stamped records to the nanosecond and a managed checkout's name hashes that stamp's
/// RFC 3339 string, so an imported record must keep it exactly. It is the creation time of the
/// last create: written by that create (here, applied from its home or restored from its home's
/// snapshot) and by nothing else, so an edit, edge or delete keeps it and a create again replaces
/// it. NULL until a create: an identity first written for a reference's target. `objects` holds
/// frozen documents by hash, always ADR 0063 canonical CBOR, so no media column; `home_sequence.last` is each home's
/// sequence, which never decreases, so a sequence never repeats.
///
/// `log` is the per-home event log (#3392 G8): one entry per write, keyed by the home and the
/// sequence the write took, which is also the resource's version after it. Each entry is an event:
///
/// - the resource it changed and the resource's sequence before it (`prev_seq`, for gaps);
/// - its cause: `create`, `edit` (a spec edit), `edge`, `delete` or `expunge`; an edge's header
///   (`edge`, `from` and `to`, codes of the kind's edges and labels, which the writer and `apply`
///   check against the kind, since one table holds no per-kind CHECK) and its master (`about`);
/// - its `change`, the reason for writing it at its home (#4024): `change` is who wrote (`writer`),
///   when (`at`) and the records the writes were made from (`change_items`, each a reference to a
///   record and the revision it was at), recorded once however many entries the change wrote;
/// - an edge's `arguments`, one inline CBOR document; no other entry has any;
/// - `effect`, the authoritative change: named field-level changes in the kind's own terms, as
///   canonical CBOR, never positional row operations.
///
/// A change takes its `seq` from its home's sequence, as entries do, before its first entry. An
/// item's record is any resource's identity; expunging that resource removes the item with it,
/// and `change_items_by_record` is the search that cascade makes.
///
/// The kind tables are a view of the log, written in the same transaction; reads never replay it.
/// Nothing trims the log (G9): a delete is an event and keeps the resource's entries and identity,
/// and only an expunge removes them. An expunge entry outlives the identity row it removes, so it
/// alone has no `resource`; its effect names the identity. `log_by_resource` is a resource's
/// history in sequence order, `log_about` the entries about a
/// master (read in their changes' time order), and the
/// partial `log_expunges` a home's expunge entries, the tombstones `apply` checks an event for an
/// unknown identity against, so that check visits expunges only, not every later entry.
///
/// `snapshot_cause` holds, for a record this store installed from a snapshot, the change that
/// snapshot carried as its cause: no entry here explains such a record until its next one
/// arrives, which deletes the row; the next snapshot of its home replaces it.
///
/// No database created by an earlier generation of these tables exists: the first production
/// generation is the baseline, and ADR 0047's N→N+1 rule applies from then.
pub(crate) const SHARED_DDL: &str = "\
CREATE TABLE IF NOT EXISTS strings (
  id INTEGER PRIMARY KEY,
  domain TEXT NOT NULL CHECK (length(domain) > 0),
  s TEXT NOT NULL,
  UNIQUE (domain, s)
) STRICT;
CREATE TABLE IF NOT EXISTS resource_identity (
  id INTEGER PRIMARY KEY, kind TEXT NOT NULL,
  name INTEGER NOT NULL REFERENCES strings(id), home INTEGER NOT NULL REFERENCES strings(id),
  seq INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER,
  UNIQUE (kind, name, home)) STRICT;
CREATE INDEX IF NOT EXISTS resource_identity_by_home ON resource_identity (home, kind);
CREATE TABLE IF NOT EXISTS objects (hash BLOB PRIMARY KEY, bytes BLOB NOT NULL) STRICT;
CREATE TABLE IF NOT EXISTS home_sequence (home INTEGER PRIMARY KEY REFERENCES strings(id), last INTEGER NOT NULL) STRICT;
CREATE TABLE IF NOT EXISTS change (
  home INTEGER NOT NULL REFERENCES strings(id), seq INTEGER NOT NULL,
  writer INTEGER NOT NULL REFERENCES strings(id), at INTEGER NOT NULL,
  PRIMARY KEY (home, seq)) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS change_items (
  change_home INTEGER NOT NULL, change_seq INTEGER NOT NULL, pos INTEGER NOT NULL CHECK (pos >= 0),
  record INTEGER NOT NULL REFERENCES resource_identity(id) ON DELETE CASCADE,
  revision TEXT,
  PRIMARY KEY (change_home, change_seq, pos),
  FOREIGN KEY (change_home, change_seq) REFERENCES change(home, seq)) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS change_items_by_record ON change_items (record);
CREATE TABLE IF NOT EXISTS log (
  home INTEGER NOT NULL REFERENCES strings(id), home_seq INTEGER NOT NULL,
  change INTEGER NOT NULL,
  resource INTEGER REFERENCES resource_identity(id), prev_seq INTEGER NOT NULL,
  cause TEXT NOT NULL CHECK (cause IN ('create', 'edit', 'edge', 'delete', 'expunge')),
  edge TEXT, \"from\" TEXT, \"to\" TEXT,
  about INTEGER REFERENCES resource_identity(id) ON DELETE SET NULL,
  arguments BLOB, effect BLOB NOT NULL,
  topic TEXT NOT NULL DEFAULT 'all' CHECK (length(topic) BETWEEN 1 AND 8 AND topic NOT GLOB '*[^a-z0-9_]*' AND substr(topic, 1, 1) GLOB '[a-z]'),
  PRIMARY KEY (home, home_seq),
  FOREIGN KEY (home, change) REFERENCES change(home, seq),
  CHECK (change < home_seq),
  CHECK ((resource IS NULL) = (cause = 'expunge')),
  CHECK (CASE WHEN cause = 'edge' THEN edge IS NOT NULL AND \"from\" IS NOT NULL AND \"to\" IS NOT NULL AND arguments IS NOT NULL
    ELSE edge IS NULL AND \"from\" IS NULL AND \"to\" IS NULL AND about IS NULL AND arguments IS NULL END)) STRICT;
CREATE INDEX IF NOT EXISTS log_by_resource ON log (resource, home_seq);
CREATE INDEX IF NOT EXISTS log_about ON log (about) WHERE about IS NOT NULL;
CREATE INDEX IF NOT EXISTS log_expunges ON log (home, home_seq) WHERE cause = 'expunge';
CREATE TABLE IF NOT EXISTS stream_watermark (
  home INTEGER PRIMARY KEY REFERENCES strings(id), home_seq INTEGER NOT NULL CHECK (home_seq >= 0), applied_through INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS stream_history (
  home INTEGER PRIMARY KEY REFERENCES strings(id), home_seq INTEGER NOT NULL CHECK (home_seq >= 0)
) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS snapshot_cause (
  resource INTEGER PRIMARY KEY REFERENCES resource_identity(id) ON DELETE CASCADE,
  home INTEGER NOT NULL REFERENCES strings(id),
  change_seq INTEGER NOT NULL,
  FOREIGN KEY (home, change_seq) REFERENCES change(home, seq)) STRICT, WITHOUT ROWID;
";

/// The readable view of `log` (#3392 D4): each entry with its home and resource named by their
/// text, its kind's code, and its edge and labels named through `codes` by the entry's kind (the
/// rows each kind declaring edges has under `log:edge` and `log:label`), and its change's writer
/// and time. `about` is the master as `kind:name@home`. An expunge entry's resource is gone, so
/// its kind and name are null: its effect names the identity. The arguments and effect stay CBOR.
pub(crate) fn log_view() -> String {
    let named = |id: &str| format!("(SELECT \"s\" FROM \"strings\" WHERE \"id\" = {id})");
    let code = |field: &str, column: &str| {
        format!(
            "(SELECT \"name\" FROM \"codes\" WHERE \"kind\" = \"i\".\"kind\" AND \"field\" = '{field}' AND \"code\" = \"l\".{}) AS {}",
            quote_ident(column),
            quote_ident(column)
        )
    };
    let about = format!(
        "(SELECT \"a\".\"kind\" || ':' || {} || '@' || {} FROM \"resource_identity\" AS \"a\" WHERE \"a\".\"id\" = \"l\".\"about\") AS \"about\"",
        named("\"a\".\"name\""),
        named("\"a\".\"home\"")
    );
    let columns = [
        format!("{} AS \"home\"", named("\"l\".\"home\"")),
        "\"l\".\"home_seq\"".to_owned(),
        "\"i\".\"kind\"".to_owned(),
        format!("{} AS \"name\"", named("\"i\".\"name\"")),
        "\"l\".\"prev_seq\"".to_owned(),
        "\"l\".\"cause\"".to_owned(),
        code(LOG_EDGE_FIELD, "edge"),
        code(LOG_LABEL_FIELD, "from"),
        code(LOG_LABEL_FIELD, "to"),
        about,
        "\"l\".\"change\"".to_owned(),
        format!("{} AS \"writer\"", named("\"c\".\"writer\"")),
        "\"c\".\"at\"".to_owned(),
        "\"l\".\"arguments\"".to_owned(),
        "\"l\".\"effect\"".to_owned(),
        "\"l\".\"topic\"".to_owned(),
    ];
    format!(
        "CREATE VIEW \"{LOG_VIEW}\" AS SELECT\n  {}\nFROM \"log\" AS \"l\" JOIN \"change\" AS \"c\" ON \"c\".\"home\" = \"l\".\"home\" AND \"c\".\"seq\" = \"l\".\"change\"\n\
         LEFT JOIN \"resource_identity\" AS \"i\" ON \"i\".\"id\" = \"l\".\"resource\"",
        columns.join(",\n  ")
    )
}

/// The name of [`log_view`].
pub(crate) const LOG_VIEW: &str = "log_view";

/// Every statement the runtime prepares outside the per-kind statements. `Store::statements` lists
/// them for the query-plan tests, so a statement added here is covered; `store.rs` prepares no
/// literal SQL (a unit test there checks).
pub(crate) const SHARED_STATEMENTS: &[(&str, &str)] = &[
    ("home_mark_reset", HOME_MARK_RESET),
    ("home_seq_reset", HOME_SEQ_RESET),
    ("home_ids_reset", HOME_IDS_RESET),
    ("home_log_clear", HOME_LOG_CLEAR),
    ("identities_page", IDENTITIES_PAGE),
    ("removed_max", REMOVED_MAX),
    ("floor_raise", FLOOR_RAISE),
    ("floor_set", FLOOR_SET),
    ("floor_get", FLOOR_GET),
    ("watermark_put", WATERMARK_PUT),
    ("log_append", LOG_APPEND),
    ("change_append", CHANGE_APPEND),
    ("change_item_append", CHANGE_ITEM_APPEND),
    ("change_get", CHANGE_GET),
    ("change_items", CHANGE_ITEMS),
    ("change_exists", CHANGE_EXISTS),
    ("change_seqs", CHANGE_SEQS),
    ("change_naming", CHANGE_NAMING),
    ("change_named", CHANGE_NAMED),
    ("log_last_change", LOG_LAST_CHANGE),
    ("snapshot_cause_get", SNAPSHOT_CAUSE_GET),
    ("snapshot_cause_put", SNAPSHOT_CAUSE_PUT),
    ("snapshot_cause_delete", SNAPSHOT_CAUSE_DELETE),
    ("log_cause", LOG_CAUSE),
    ("log_by_resource", LOG_BY_RESOURCE),
    ("log_by_home", LOG_BY_HOME),
    ("log_last_edge", LOG_LAST_EDGE),
    ("log_about_first", LOG_ABOUT_FIRST),
    ("log_about_after", LOG_ABOUT_AFTER),
    ("log_expunge", LOG_EXPUNGE),
    ("log_expunged_after", LOG_EXPUNGED_AFTER),
    ("string_id", STRING_ID),
    ("string_insert", STRING_INSERT),
    ("identity_resolve", IDENTITY_RESOLVE),
    ("identity_named", IDENTITY_NAMED),
    ("identity_insert", IDENTITY_INSERT),
    ("identity_set_created", IDENTITY_SET_CREATED),
    ("identity_restore_created", IDENTITY_RESTORE_CREATED),
    ("identity_created", IDENTITY_CREATED),
    ("identity_of", IDENTITY_OF),
    ("identity_delete", IDENTITY_DELETE),
    ("sequence_next", SEQUENCE_NEXT),
    ("object_put", OBJECT_PUT),
    ("identity_seq", IDENTITY_SEQ),
    ("identity_set_seq", IDENTITY_SET_SEQ),
    ("sequence_raise", SEQUENCE_RAISE),
    ("object_exists", OBJECT_EXISTS),
    ("sequence_last", SEQUENCE_LAST),
    ("object_bytes", OBJECT_BYTES),
];

pub(crate) const LOG_APPEND: &str = "INSERT INTO log (home, home_seq, change, resource, prev_seq, cause, edge, \"from\", \"to\", about, \
                                     arguments, effect, topic) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)";
pub(crate) const CHANGE_APPEND: &str = "INSERT INTO change (home, seq, writer, at) VALUES (?1, ?2, ?3, ?4)";
pub(crate) const CHANGE_ITEM_APPEND: &str =
    "INSERT INTO change_items (change_home, change_seq, pos, record, revision) VALUES (?1, ?2, ?3, ?4, ?5)";
/// A change's writer (its text) and time.
pub(crate) const CHANGE_GET: &str =
    "SELECT (SELECT s FROM strings WHERE id = c.writer), c.at FROM change AS c WHERE c.home = ?1 AND c.seq = ?2";
/// A change's items in order: each record's identity and its revision.
pub(crate) const CHANGE_ITEMS: &str = "SELECT i.kind, n.s, h.s, ci.revision FROM change_items AS ci \
     JOIN resource_identity AS i ON i.id = ci.record JOIN strings AS n ON n.id = i.name JOIN strings AS h ON h.id = i.home \
     WHERE ci.change_home = ?1 AND ci.change_seq = ?2 ORDER BY ci.pos";
pub(crate) const CHANGE_EXISTS: &str = "SELECT 1 FROM change WHERE home = ?1 AND seq = ?2";
/// A home's changes between two of its sequences, in order: those a stream sends between entries.
pub(crate) const CHANGE_SEQS: &str = "SELECT seq FROM change WHERE home = ?1 AND seq > ?2 AND seq < ?3 ORDER BY seq";
/// The newest change at a home naming a record as an item, by `change_items_by_record`.
/// Whether any held change names a record as an item, by `change_items_by_record`.
pub(crate) const CHANGE_NAMED: &str = "SELECT 1 FROM change_items WHERE record = ?1 LIMIT 1";
pub(crate) const CHANGE_NAMING: &str =
    "SELECT change_seq FROM change_items WHERE record = ?1 AND change_home = ?2 ORDER BY change_seq DESC LIMIT 1";
/// A resource's newest entry's change, by `log_by_resource`: why it is as it is.
pub(crate) const LOG_LAST_CHANGE: &str =
    "SELECT (SELECT s FROM strings WHERE id = home), change FROM log WHERE resource = ?1 ORDER BY home_seq DESC LIMIT 1";
/// The change a record installed from a snapshot holds as its cause, while no entry here
/// explains it: [`snapshot_cause`](SHARED_DDL)'s one row for the resource.
pub(crate) const SNAPSHOT_CAUSE_GET: &str =
    "SELECT (SELECT s FROM strings WHERE id = home), change_seq FROM snapshot_cause WHERE resource = ?1";
pub(crate) const SNAPSHOT_CAUSE_PUT: &str = "INSERT INTO snapshot_cause (resource, home, change_seq) VALUES (?1, ?2, ?3) \
     ON CONFLICT (resource) DO UPDATE SET home = excluded.home, change_seq = excluded.change_seq";
pub(crate) const SNAPSHOT_CAUSE_DELETE: &str = "DELETE FROM snapshot_cause WHERE resource = ?1";
pub(crate) const LOG_CAUSE: &str = "SELECT cause FROM log WHERE home = ?1 AND home_seq = ?2";
/// The columns an entry is read back with, in `LogRow` order: its strings through `strings`' primary key.
macro_rules! log_select {
    ($($rest:literal),*) => {
        concat!(
            "SELECT l.rowid, l.home_seq, l.resource, l.prev_seq, l.cause, l.edge, l.\"from\", l.\"to\", l.about, ",
            "l.change, c.at, l.arguments, l.effect, (SELECT s FROM strings WHERE id = l.home), l.topic ",
            "FROM log AS l JOIN change AS c ON c.home = l.home AND c.seq = l.change ",
            $($rest),*
        )
    };
}
pub(crate) const LOG_BY_RESOURCE: &str = log_select!("WHERE l.resource = ?1 AND l.home_seq > ?2 ORDER BY l.home_seq LIMIT ?3");
pub(crate) const LOG_BY_HOME: &str = log_select!("WHERE l.home = ?1 AND l.home_seq > ?2 ORDER BY l.home_seq LIMIT ?3");
/// A resource's newest entry of one edge, by `log_by_resource`: what a snapshot carries of it.
pub(crate) const LOG_LAST_EDGE: &str = log_select!("WHERE l.resource = ?1 AND l.edge = ?2 ORDER BY l.home_seq DESC LIMIT 1");
/// The shared statements that sort their result through a temporary b-tree, by their labels in
/// `Store::statements`. Entries about one master page in their changes' time order, the same on
/// every replica; the time is the change's (#4024), so the sort follows the `log_about` search,
/// over the few entries about one master (a message's receipts).
pub const SORTED_STATEMENTS: [&str; 2] = ["log_about_first", "log_about_after"];

/// The entries about a master in their changes' time order. Few entries are about one master, so
/// they are found by `log_about` and sorted, not walked in an index's time order.
pub(crate) const LOG_ABOUT_FIRST: &str = log_select!("WHERE l.about = ?1 ORDER BY c.at, l.rowid LIMIT ?2");
pub(crate) const LOG_ABOUT_AFTER: &str = log_select!("WHERE l.about = ?1 AND (c.at, l.rowid) > (?2, ?3) ORDER BY c.at, l.rowid LIMIT ?4");
pub(crate) const LOG_EXPUNGE: &str = "DELETE FROM log WHERE resource = ?1";
/// A home's expunge entries after a sequence: the tombstones an event of an unknown identity is
/// checked against.
pub(crate) const LOG_EXPUNGED_AFTER: &str = "SELECT effect FROM log WHERE home = ?1 AND home_seq > ?2 AND cause = 'expunge'";
pub(crate) const STRING_ID: &str = "SELECT id FROM strings WHERE domain = ?1 AND s = ?2";
pub(crate) const STRING_INSERT: &str = "INSERT INTO strings (domain, s) VALUES (?1, ?2)";
pub(crate) const IDENTITY_RESOLVE: &str = "SELECT id FROM resource_identity WHERE kind = ?1 AND name = ?2 AND home = ?3";
/// Every home's identity of one kind and name, by home, through the (kind, name, home) key.
pub(crate) const IDENTITY_NAMED: &str = "SELECT id FROM resource_identity WHERE kind = ?1 AND name = ?2 ORDER BY home";
pub(crate) const IDENTITY_INSERT: &str = "INSERT INTO resource_identity (kind, name, home) VALUES (?1, ?2, ?3)";
/// A create's time on its identity: the time of change `?3` of home `?2`, which the create names,
/// widened from microseconds to nanoseconds.
pub(crate) const IDENTITY_SET_CREATED: &str =
    "UPDATE resource_identity SET created_at = (SELECT at * 1000 FROM change WHERE home = ?2 AND seq = ?3) WHERE id = ?1";
/// A creation time given outright: an import create's, or one a snapshot carries from the home.
pub(crate) const IDENTITY_RESTORE_CREATED: &str = "UPDATE resource_identity SET created_at = ?1 WHERE id = ?2";
pub(crate) const IDENTITY_CREATED: &str = "SELECT created_at FROM resource_identity WHERE id = ?1";
pub(crate) const IDENTITY_OF: &str =
    "SELECT i.kind, n.s, h.s FROM resource_identity i JOIN strings n ON n.id = i.name JOIN strings h ON h.id = i.home WHERE i.id = ?1";
pub(crate) const IDENTITY_DELETE: &str = "DELETE FROM resource_identity WHERE id = ?1";
pub(crate) const SEQUENCE_NEXT: &str =
    "INSERT INTO home_sequence (home, last) VALUES (?1, 1) ON CONFLICT (home) DO UPDATE SET last = last + 1 RETURNING last";
pub(crate) const OBJECT_PUT: &str = "INSERT OR IGNORE INTO objects (hash, bytes) VALUES (?1, ?2)";
pub(crate) const IDENTITY_SEQ: &str = "SELECT seq FROM resource_identity WHERE id = ?1";
pub(crate) const IDENTITY_SET_SEQ: &str = "UPDATE resource_identity SET seq = ?1 WHERE id = ?2";
pub(crate) const SEQUENCE_RAISE: &str =
    "INSERT INTO home_sequence (home, last) VALUES (?1, ?2) ON CONFLICT (home) DO UPDATE SET last = max(last, excluded.last)";
pub(crate) const OBJECT_EXISTS: &str = "SELECT 1 FROM objects WHERE hash = ?1";
pub(crate) const SEQUENCE_LAST: &str = "SELECT last FROM home_sequence WHERE home = ?1";
pub(crate) const OBJECT_BYTES: &str = "SELECT bytes FROM objects WHERE hash = ?1";
/// Every stored statement of one type of schema object, by name. Read once on open, outside the
/// runtime's statements: the schema table has no index to search by name, so reading it once is
/// one scan where a read per object would be one each.
const SCHEMA_SQL: &str = "SELECT name, sql FROM sqlite_schema WHERE type = ?1";

fn stored_schema(conn: &Connection, kind: &str) -> rusqlite::Result<HashMap<String, String>> {
    let mut statement = conn.prepare(SCHEMA_SQL)?;
    let rows = statement.query_map([kind], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect()
}

/// The whole schema a store with these kinds holds: shared tables and `codes`, then each kind in
/// code order, with its `codes` rows and readable views, then the readable `log_view`. Like the
/// kinds' views, the `IfNotExists` form omits it: [`sync_views`] brings it up to date on open.
pub fn schema_ddl(kinds: &KindRegistry, mode: DdlMode) -> String {
    render_schema(kinds, mode, SHARED_DDL, &log_view())
}

/// Shared renderer for the runtime baseline and the isolated schema-review proposal.
pub(crate) fn render_schema(kinds: &KindRegistry, mode: DdlMode, shared: &str, log_view: &str) -> String {
    let shared = format!("{shared}{CODES_DDL}");
    let mut ddl = match mode {
        DdlMode::IfNotExists => shared,
        DdlMode::Create => shared.replace(" IF NOT EXISTS", ""),
    };
    for set in kinds.iter() {
        ddl.push_str(&render_ddl_with(set, mode));
    }
    if mode == DdlMode::Create {
        ddl.push_str(log_view);
        ddl.push_str(";\n");
        for (_, view) in progress_views() {
            ddl.push_str(&view);
            ddl.push_str(";\n");
        }
    }
    ddl
}

/// Brings every kind's readable views and `log_view` up to date on open: a view whose stored
/// statement differs (or that is missing) is dropped and created again, and an unchanged one is
/// left alone, so opening an unchanged schema neither writes nor bumps the schema cookie other
/// connections re-prepare on.
pub(crate) fn sync_views(conn: &Connection, kinds: &KindRegistry) -> rusqlite::Result<()> {
    let log = (LOG_VIEW.to_owned(), log_view());
    // Each view is compared, and replaced, once, so the statements read before any is replaced hold.
    let stored = stored_schema(conn, "view")?;
    let mut replace = String::new();
    for (name, sql) in kinds.iter().flat_map(render_views).chain([log]).chain(progress_views()) {
        if stored.get(&name) != Some(&sql) {
            let _ = writeln!(replace, "DROP VIEW IF EXISTS {};\n{sql};", quote_ident(&name));
        }
    }
    if !replace.is_empty() {
        conn.execute_batch(&replace)?;
    }
    Ok(())
}

/// Brings every kind table's indexes up to its kind's declarations on open, after the
/// `IF NOT EXISTS` DDL has created any that are missing: an index whose stored statement differs
/// from the declared one is dropped and created again, and an index on a kind table that the kind
/// no longer declares is dropped. Indexes on tables of kinds outside `kinds`, and SQLite's own
/// (which hold no statement), are left alone. An unchanged schema writes nothing.
pub(crate) fn sync_indexes(conn: &Connection, kinds: &KindRegistry) -> rusqlite::Result<()> {
    let declared: HashMap<String, String> = kinds.iter().flat_map(|set| render_indexes(set, DdlMode::Create)).collect();
    let tables: BTreeSet<&str> = kinds.iter().flat_map(|set| set.tables.iter().map(|table| table.name.as_str())).collect();
    let mut statement = conn.prepare("SELECT name, tbl_name, sql FROM sqlite_schema WHERE type = 'index' AND sql IS NOT NULL")?;
    let stored = statement
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut replace = String::new();
    for (name, _, sql) in stored.iter().filter(|(_, table, _)| tables.contains(table.as_str())) {
        match declared.get(name) {
            Some(want) if want == sql => {}
            Some(want) => {
                let _ = writeln!(replace, "DROP INDEX {};\n{want};", quote_ident(name));
            }
            None => {
                let _ = writeln!(replace, "DROP INDEX {};", quote_ident(name));
            }
        }
    }
    if !replace.is_empty() {
        conn.execute_batch(&replace)?;
    }
    Ok(())
}

/// Startup-only metadata guard: a `log` written before changes (#4024) holds each entry's writer,
/// time and payload and names no change; it has no migration, so it is refused at open.
pub(crate) fn log_predates_changes(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'log')
           AND NOT EXISTS (SELECT 1 FROM pragma_table_info('log') WHERE name = 'change')",
        [],
        |row| row.get(0),
    )
}

/// Startup-only metadata guard: fail clearly before a pre-domain dictionary reaches a writer.
pub(crate) fn has_string_domain(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS (SELECT 1 FROM pragma_table_info('strings') WHERE name = 'domain')", [], |row| row.get(0))
}

/// Whether opening adds `column` to a stored table that lacks it (ADR 0047 N→N+1): a nullable
/// column, whose rows the previous generation wrote read as NULL, absent being the honest value,
/// or a NOT NULL column declaring a previous-generation default. A NOT NULL column without one
/// has no value to give those rows, so its table is refused.
fn opening_adds(column: &ColumnDef) -> bool {
    column.nullable || column.previous_generation_default().is_some()
}

/// Refuses a kind table lacking a column its kind declares: the backend's own columns (`id` and
/// `version` on the root, the parent key below it), and the key and data columns. A column the
/// kind does not declare is a later build's, and is left alone: this build neither reads nor
/// writes it. Order is not compared: statements name their columns. A column opening adds is added
/// by [`check_kind_codes`]' rebuild, which runs first.
pub(crate) fn check_kind_columns(conn: &Connection, kinds: &KindRegistry) -> Result<(), StoreError> {
    let mut statement = conn.prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")?;
    for set in kinds.iter() {
        for table in &set.tables {
            let mut expected: Vec<String> = match table.parent {
                None => vec!["id".into(), "version".into()],
                Some(_) => vec![set.parent_key_column().to_owned()],
            };
            expected.extend(table.key.iter().chain(&table.columns).map(|column| column.name.clone()));
            let found = statement.query_map([&table.name], |row| row.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
            if expected.iter().any(|column| !found.contains(column)) {
                return Err(StoreError::KindTableDrift { table: table.name.clone(), expected, found });
            }
        }
    }
    Ok(())
}

/// The columns of a stored table that `set`'s `table` neither declares nor retires: a later
/// build's.
fn later_columns<'p>(set: &TableSet, table: &Table, present: &'p [String]) -> Vec<&'p String> {
    let own: &[&str] = match table.parent {
        None => &["id", "version"],
        Some(_) => &[],
    };
    present
        .iter()
        .filter(|name| {
            !own.contains(&name.as_str())
                && name.as_str() != set.parent_key_column()
                && !table.key.iter().chain(&table.columns).any(|column| &column.name == *name)
                && !table.retired.contains(name)
        })
        .collect()
}

/// Brings each kind table's stored code CHECKs up to its kind's codes (#3972). SQLite cannot change
/// a CHECK in place, so a table whose stored code lists are each a subset of its kind's, at least
/// one strictly, and which is otherwise exactly the table this build renders, is rebuilt with the
/// current definition by [`widen_table`]. "Otherwise exactly" is an exact match of the stored
/// `CREATE TABLE` text. A table whose stored text differs only in holding NOT NULL on columns this
/// build declares nullable is widened the same way (ADR 0047 N→N+1), with or without missing codes.
///
/// Two more tables are rebuilt to this build's text (ADR 0047 N→N+1), whatever their codes: one
/// lacking only columns opening adds ([`opening_adds`]), which the rebuild adds as NULL or with
/// their default, and one an earlier build's opening altered by `ADD COLUMN` ([`added_in_place`]),
/// whose text, and lost CHECKs, would otherwise stop it from ever widening.
///
/// A later build's table is left as stored: one holding columns this build does not declare, or a
/// code CHECK that accepts codes this build does not declare or that this build cannot read. This
/// build reads and writes only its own columns, and a later build's columns are nullable or carry
/// a `DEFAULT`, so this build's rows pass the later table. Any other difference refuses: a missing
/// code in a table that differs in more than its codes, or in a later build's table.
///
/// A rebuild copies every row of the table while the open transaction holds its `IMMEDIATE`
/// lock, so the first open after a widening costs time in the table's row count.
///
/// Rebuilding drops the old table, so the caller runs this with foreign keys off (inside a
/// transaction `PRAGMA foreign_keys` cannot change): with them on, the drop would delete each
/// child table's rows through their `ON DELETE CASCADE`.
pub(crate) fn check_kind_codes(conn: &Connection, kinds: &KindRegistry) -> Result<(), StoreError> {
    // Read again after a table is rebuilt, which is rare, so each table's text is as stored.
    let mut tables = stored_schema(conn, "table")?;
    let mut columns = conn.prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")?;
    // A column every row must name: NOT NULL without a DEFAULT, and not the key a row is stored by.
    let mut required = conn.prepare("SELECT name, \"notnull\" AND dflt_value IS NULL AND pk = 0 FROM pragma_table_info(?1)")?;
    for set in kinds.iter() {
        for table in &set.tables {
            let Some(sql) = tables.get(&table.name).cloned() else { continue };
            let present = columns.query_map([&table.name], |row| row.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
            // The table as this build renders it with the stored code lists and without the
            // columns opening may add, and the first column missing codes.
            let mut stored_table = table.clone();
            stored_table.columns.retain(|column| present.contains(&column.name) || !opening_adds(column));
            let mut missing = None;
            let mut added: Vec<(String, String)> = Vec::new();
            // A later build's table: it holds columns this build does not declare, or a code
            // CHECK accepting codes this build does not know or that this build cannot read.
            let later_names = later_columns(set, table, &present);
            let unwritable: Vec<String> = if later_names.is_empty() {
                Vec::new()
            } else {
                required
                    .query_map([&table.name], |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)))?
                    .filter_map(|row| row.map(|(name, required)| (required && later_names.contains(&&name)).then_some(name)).transpose())
                    .collect::<rusqlite::Result<_>>()?
            };
            if !unwritable.is_empty() {
                return Err(StoreError::KindTableUnwritable { table: table.name.clone(), columns: unwritable });
            }
            let mut later = !later_names.is_empty();
            for column in stored_table.key.iter_mut().chain(stored_table.columns.iter_mut()) {
                let ColumnType::Code(codes) = &mut column.ty else { continue };
                if !present.contains(&column.name) {
                    continue;
                }
                let Some(stored) = stored_codes(&sql, &column.name) else {
                    later = true;
                    continue;
                };
                later |= stored.iter().any(|code| !codes.contains(code));
                let lacking: Vec<String> = codes.iter().filter(|code| !stored.contains(code)).cloned().collect();
                added.extend(lacking.iter().map(|code| (column.name.clone(), code.clone())));
                if missing.is_none() && !lacking.is_empty() {
                    missing = Some((column.name.clone(), lacking));
                }
                *codes = stored;
            }
            // A later build's table is kept as stored: rebuilding it to this build's text would
            // drop its columns and narrow its CHECKs. One that also refuses a code this build
            // writes is from another line of builds, not a later one.
            if later {
                if let Some((column, missing)) = missing {
                    return Err(StoreError::KindCodeDrift { table: table.name.clone(), column, missing });
                }
                continue;
            }
            // A guard conditioned on a code the stored CHECK refused came with that code: no stored
            // row can be in it, so every one passes it.
            stored_table.guards.retain(|guard| match &guard.when {
                When::Is(code) => !added.iter().any(|(column, added)| *column == guard.column && added == code),
                When::Present => true,
            });
            // A column this build declares nullable that the stored table holds NOT NULL is a
            // widening too (ADR 0047 N→N+1): every stored row is still valid, and the rebuild
            // lets the column hold NULL. Taken only when the stored text is otherwise this
            // build's table, as for codes.
            let mut was_required = stored_table.clone();
            for column in was_required.columns.iter_mut().filter(|column| column.nullable && present.contains(&column.name)) {
                let required = ColumnDef { nullable: false, ..column.clone() };
                if sql.contains(&crate::ddl::column(&required)) {
                    *column = required;
                }
            }
            let nullability_widens = was_required != stored_table && crate::ddl::create_table(set, &was_required, "") == sql;
            // A table lacking only columns opening adds is rebuilt with them (ADR 0047 N→N+1),
            // never altered in place: `ADD COLUMN` would leave text this build does not render.
            let absent: Vec<&ColumnDef> = table.columns.iter().filter(|column| !present.contains(&column.name)).collect();
            let lacks_columns = !absent.is_empty() && absent.iter().all(|column| opening_adds(column));
            // A retired column is dropped by the same rebuild (ADR 0047 N→N+1): the stored text
            // names it, so no other comparison holds.
            let holds_retired = present.iter().any(|column| table.retired.contains(column));
            // A table an earlier build's `ADD COLUMN` changed is rebuilt once to this build's text.
            let altered = absent.is_empty()
                && !nullability_widens
                && crate::ddl::create_table(set, &stored_table, "") != sql
                && added_in_place(set, &stored_table, &present, &sql);
            if lacks_columns || altered || holds_retired {
                widen_table(conn, set, table, &present)?;
                tables = stored_schema(conn, "table")?;
                continue;
            }
            let Some((column, missing)) = missing else {
                if nullability_widens {
                    widen_table(conn, set, table, &present)?;
                    tables = stored_schema(conn, "table")?;
                }
                continue;
            };
            if crate::ddl::create_table(set, &stored_table, "") != sql && !nullability_widens {
                return Err(StoreError::KindCodeDrift { table: table.name.clone(), column, missing });
            }
            // Every coded column is rebuilt with its kind's codes, not only the first one missing some.
            widen_table(conn, set, table, &present)?;
            tables = stored_schema(conn, "table")?;
        }
    }
    Ok(())
}

/// The codes a stored `CHECK (<column> IN ('a', 'b'))` accepts, in stored order, with the column
/// quoted (as `ddl::column` renders it; keep the two in step) or bare (a hand-written upgrade).
fn stored_codes(sql: &str, column: &str) -> Option<Vec<String>> {
    let start = [format!("CHECK ({} IN (", quote_ident(column)), format!("CHECK ({column} IN (")]
        .iter()
        .find_map(|prefix| sql.find(prefix.as_str()).map(|at| at + prefix.len()))?;
    let list = &sql[start..start + sql[start..].find(')')?];
    Some(list.split(',').map(|code| code.trim().trim_matches('\'').to_owned()).collect())
}

/// Rebuilds `table` with its current definition, following SQLite's procedure for other table
/// schema changes (https://sqlite.org/lang_altertable.html#otheralter): create it under a
/// temporary name, copy every row, drop the old table, rename the new one to the old name, and
/// recreate the indexes and triggers the drop removed and the views that name the table. Tables
/// whose foreign keys reference it name it, not its storage, so they reference the new table.
/// `present` are the old table's columns, which are copied; a column it lacks takes its default.
///
/// Dependent views are found by the quoted table name, as `ddl.rs` and `shared.rs` write every
/// view. A view naming the table unquoted, and a trigger on another table naming it, are not
/// found; the rename then fails with "no such table" and the open transaction rolls back.
fn widen_table(conn: &Connection, set: &TableSet, table: &Table, present: &[String]) -> Result<(), StoreError> {
    let name = quote_ident(&table.name);
    let temporary = Table { name: format!("{}_widening", table.name), ..table.clone() };
    let mut dependents = conn.prepare(
        "SELECT type, name, sql FROM sqlite_schema WHERE sql IS NOT NULL AND name <> ?1 \
         AND ((type IN ('index', 'trigger') AND tbl_name = ?1) OR (type = 'view' AND instr(sql, ?2) > 0)) ORDER BY rowid",
    )?;
    let dependents = dependents
        .query_map([&table.name, &name], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut batch = String::new();
    for (_, view, _) in dependents.iter().filter(|(kind, _, _)| kind == "view") {
        batch.push_str(&format!("DROP VIEW {};\n", quote_ident(view)));
    }
    batch.push_str(&format!(
        "{};\nINSERT INTO {temporary_name} ({copied}) SELECT {copied} FROM {name};\nDROP TABLE {name};\nALTER TABLE {temporary_name} RENAME TO {name};\n",
        crate::ddl::create_table(set, &temporary, ""),
        temporary_name = quote_ident(&temporary.name),
        copied = present.iter().filter(|column| !table.retired.contains(column)).map(|column| quote_ident(column)).collect::<Vec<_>>().join(", "),
    ));
    for (_, _, sql) in &dependents {
        batch.push_str(&format!("{sql};\n"));
    }
    conn.execute_batch(&batch)?;
    let violations: usize = conn.query_row("SELECT count(*) FROM pragma_foreign_key_check(?1)", [&table.name], |row| row.get(0))?;
    if violations > 0 {
        return Err(StoreError::KindCodeWidening { table: table.name.clone(), violations });
    }
    Ok(())
}

/// Whether `sql`, a stored table's text, is `table` (as this build renders it with the stored
/// codes) as an earlier build's opening left it: created without its last columns in `present`
/// (the order the table stores them), each one opening adds, and then given each by `ADD COLUMN`.
/// The earlier statements are replayed on an empty database, so the comparison is SQLite's own
/// edit of the text, which also drops the table CHECKs an `ADD COLUMN` cannot add.
fn added_in_place(set: &TableSet, table: &Table, present: &[String], sql: &str) -> bool {
    let mut added = Vec::new();
    for name in present.iter().rev() {
        let Some(column) = table.columns.iter().find(|column| &column.name == name).filter(|column| opening_adds(column)) else {
            break;
        };
        added.insert(0, column);
        let created = Table {
            columns: table.columns.iter().filter(|kept| !added.iter().any(|column| column.name == kept.name)).cloned().collect(),
            ..table.clone()
        };
        // A table these columns' CHECKs need cannot have been created without them: no match.
        let replayed = || -> rusqlite::Result<String> {
            let replay = Connection::open_in_memory()?;
            replay.execute_batch(&crate::ddl::create_table(set, &created, ""))?;
            for column in &added {
                replay.execute_batch(&format!("ALTER TABLE {} ADD COLUMN {};", quote_ident(&table.name), crate::ddl::column(column)))?;
            }
            replay.query_row("SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = ?1", [&table.name], |row| row.get(0))
        };
        if replayed().is_ok_and(|replayed| replayed == sql) {
            return true;
        }
    }
    false
}

/// Shared progress views use the same sync-on-open policy as kind views.
fn progress_views() -> Vec<(String, String)> {
    [("stream_watermark", "home_seq, applied_through"), ("stream_history", "home_seq")]
        .into_iter()
        .map(|(table, columns)| {
            (
                format!("{table}_view"),
                format!("CREATE VIEW {table}_view AS SELECT (SELECT s FROM strings WHERE id = home) AS home, {columns} FROM {table}"),
            )
        })
        .collect()
}

pub(crate) const WATERMARK_PUT: &str = "INSERT INTO stream_watermark (home, home_seq, applied_through) VALUES (?1, ?2, ?3) ON CONFLICT(home) DO UPDATE SET home_seq = excluded.home_seq, applied_through = excluded.applied_through";
pub(crate) const FLOOR_GET: &str = "SELECT home_seq FROM stream_history WHERE home = ?1";
pub(crate) const FLOOR_RAISE: &str = "INSERT INTO stream_history (home, home_seq) VALUES (?1, ?2) ON CONFLICT(home) DO UPDATE SET home_seq = max(home_seq, excluded.home_seq)";
/// A replica's floor for a home at the cut of the snapshot it installed: a reset home's later
/// cut may be lower than an earlier one.
pub(crate) const FLOOR_SET: &str =
    "INSERT INTO stream_history (home, home_seq) VALUES (?1, ?2) ON CONFLICT(home) DO UPDATE SET home_seq = excluded.home_seq";
pub(crate) const REMOVED_MAX: &str = "SELECT max(home_seq) FROM log WHERE resource = ?1";
pub(crate) const IDENTITIES_PAGE: &str = "SELECT id FROM resource_identity WHERE home = ?1 AND kind = ?2 AND id > ?3 ORDER BY id LIMIT ?4";
pub(crate) const HOME_LOG_CLEAR: &str = "DELETE FROM log WHERE home = ?1";
pub(crate) const HOME_IDS_RESET: &str = "UPDATE resource_identity SET seq = 0 WHERE home = ?1";
pub(crate) const HOME_SEQ_RESET: &str = "DELETE FROM home_sequence WHERE home = ?1";
pub(crate) const HOME_MARK_RESET: &str = "DELETE FROM stream_watermark WHERE home = ?1";

/// Startup-only resident input load; runtime reads use the committed in-memory map.
pub(crate) const POSITIONS_STARTUP: &str = "SELECT s.s, q.last FROM home_sequence q JOIN strings s ON s.id = q.home";
pub(crate) const WATERMARK_STARTUP: &str =
    "SELECT s.s, w.home_seq, w.applied_through FROM stream_watermark w JOIN strings s ON s.id = w.home";

#[cfg(test)]
mod tests {
    use super::{stored_codes, SHARED_DDL};
    use flotilla_schema::{ColumnDef, ColumnType, KindCode, Layout};
    use rusqlite::Connection;

    #[test]
    fn log_description_matches_the_log_table() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SHARED_DDL).unwrap();
        let mut pragma = conn.prepare("SELECT name, type, \"notnull\", pk FROM pragma_table_info('log') ORDER BY cid").unwrap();
        let stored: Vec<(String, String, bool, bool)> = pragma
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get::<_, i64>(3)? > 0)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let log = Layout::root("Probe", KindCode::new("pr")).finish().log_table();
        let described: Vec<(String, String, bool, bool)> = log
            .key
            .iter()
            .map(|column| (column, true))
            .chain(log.columns.iter().map(|column| (column, false)))
            .map(|(column, key)| {
                let sql = crate::ddl::column(column);
                let ty = sql.split_whitespace().nth(1).unwrap().to_owned();
                (column.name.clone(), ty, !column.nullable, key)
            })
            .collect();
        assert_eq!(described, stored);
        let sql: String =
            conn.query_row("SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = 'log'", [], |row| row.get(0)).unwrap();
        let cause = log.columns.iter().find(|column| column.name == "cause").unwrap();
        let ColumnType::Code(codes) = &cause.ty else { panic!("cause is a code column") };
        assert_eq!(stored_codes(&sql, "cause").as_ref(), Some(codes));
        assert_eq!(cause.categories.iter().map(|(code, _)| code).collect::<Vec<_>>(), codes.iter().collect::<Vec<_>>());
    }

    // Behaviour (#3972): the codes `ddl::column` writes into a coded column's CHECK read back in
    // order, beside other CHECKs in the table, and a hand-written bare-column CHECK reads too.
    #[test]
    fn stored_codes_reads_back_what_the_column_renders() {
        let codes: Vec<String> = ["as", "co", "pe2", "x_y"].into_iter().map(String::from).collect();
        let column = ColumnDef {
            name: "receiver_kind".into(),
            ty: ColumnType::Code(codes.clone()),
            nullable: true,
            categories: Vec::new(),
            reference: None,
            address: false,
            properties: Default::default(),
        };
        let sql =
            format!("CREATE TABLE \"t\" (\n  {},\n  \"done\" INTEGER CHECK (\"done\" IN (0, 1))\n) STRICT", crate::ddl::column(&column));
        assert_eq!(stored_codes(&sql, "receiver_kind"), Some(codes));
        assert_eq!(
            stored_codes("CREATE TABLE t (activity TEXT CHECK (activity IN ('id', 'wo')))", "activity"),
            Some(vec!["id".into(), "wo".into()])
        );
        assert_eq!(stored_codes(&sql, "missing"), None);
    }
}
