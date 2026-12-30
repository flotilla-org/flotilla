//! The shared tables every kind's tables reference.

use std::{collections::HashMap, fmt::Write as _};

use crate::{
    ddl::store_columns, quote_ident, render_ddl_with, render_views, DdlMode, StoreError, CODES_DDL, LOG_EDGE_FIELD, LOG_LABEL_FIELD,
};
use flotilla_schema::{ColumnDef, KindRegistry};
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
/// Whether any held change names a record as an item, by `change_items_by_record`.
pub(crate) const CHANGE_NAMED: &str = "SELECT 1 FROM change_items WHERE record = ?1 LIMIT 1";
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
pub(crate) const LOG_BY_HOME: &str = log_select!("WHERE l.home = ?1 AND l.home_seq > ?2 ORDER BY l.home_seq LIMIT ?3");

pub(crate) const LOG_EXPUNGE: &str = "DELETE FROM log WHERE resource = ?1";
/// A home's expunge entries after a sequence: the tombstones an event of an unknown identity is
/// checked against.
pub(crate) const LOG_EXPUNGED_AFTER: &str = "SELECT effect FROM log WHERE home = ?1 AND home_seq > ?2 AND cause = 'expunge'";
pub(crate) const STRING_ID: &str = "SELECT id FROM strings WHERE domain = ?1 AND s = ?2";
pub(crate) const STRING_INSERT: &str = "INSERT INTO strings (domain, s) VALUES (?1, ?2)";
pub(crate) const IDENTITY_RESOLVE: &str = "SELECT id FROM resource_identity WHERE kind = ?1 AND name = ?2 AND home = ?3";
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
pub(crate) const OBJECT_PUT: &str = "INSERT OR IGNORE INTO objects (hash, bytes) VALUES (?1, ?2)";
pub(crate) const IDENTITY_SEQ: &str = "SELECT seq FROM resource_identity WHERE id = ?1";
pub(crate) const IDENTITY_SET_SEQ: &str = "UPDATE resource_identity SET seq = ?1 WHERE id = ?2";
pub(crate) const SEQUENCE_RAISE: &str =
    "INSERT INTO home_sequence (home, last) VALUES (?1, ?2) ON CONFLICT (home) DO UPDATE SET last = max(last, excluded.last)";
pub(crate) const OBJECT_EXISTS: &str = "SELECT 1 FROM objects WHERE hash = ?1";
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

/// Startup-only metadata guard: whether the store holds a dictionary from before text had domains.
pub(crate) fn dictionary_predates_domains(conn: &Connection) -> rusqlite::Result<bool> {
    const LACKING: &str = "SELECT count(*) > 0 AND sum(name = 'domain') = 0 FROM pragma_table_info('strings')";
    conn.query_row(LACKING, [], |row| row.get(0))
}

/// Whether a stored table lacking `column` is read as if it held it (ADR 0047 N→N+1): a nullable
/// column, whose rows the previous generation wrote read as NULL, absent being the honest value,
/// or a NOT NULL column declaring a previous-generation default. A NOT NULL column without one
/// has no value to give those rows, so its table is refused.
fn reads_when_absent(column: &ColumnDef) -> bool {
    column.may_lack() || column.default().is_some()
}

/// Refuses a kind table lacking a column its kind declares: the backend's own columns (`id` and
/// `version` on the root, the parent key below it), and the key and data columns. A column the
/// kind does not declare is a later build's, and is left alone: this build neither reads nor
/// writes it. Order is not compared: statements name their columns.
pub(crate) fn check_kind_columns(conn: &Connection, kinds: &KindRegistry) -> Result<(), StoreError> {
    let mut statement = conn.prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")?;
    for set in kinds.iter() {
        for table in &set.tables {
            let mut expected: Vec<String> = match table.parent {
                None => vec!["id".into(), "version".into()],
                Some(_) => vec![set.parent_key_column().to_owned()],
            };
            expected.extend(table.key.iter().chain(&table.columns).chain(store_columns(table)).map(|column| column.name.clone()));
            let found = statement.query_map([&table.name], |row| row.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
            if expected.iter().any(|column| !found.contains(column)) {
                return Err(StoreError::KindTableDrift { table: table.name.clone(), expected, found });
            }
        }
    }
    Ok(())
}

/// Gives `conn`, which only reads, each kind table an earlier build's store lacks and each column
/// ([`reads_when_absent`]) a stored table lacks: a temporary view named
/// as the table, which the connection's statements read in its place. Nothing in the file changes.
pub(crate) fn view_as_declared(conn: &Connection, kinds: &KindRegistry) -> Result<(), StoreError> {
    let mut statement = conn.prepare("SELECT name FROM main.pragma_table_info(?1, 'main') ORDER BY cid")?;
    for set in kinds.iter() {
        for table in &set.tables {
            let present = statement.query_map([&table.name], |row| row.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
            let name = quote_ident(&table.name);
            let value = |column: &ColumnDef| {
                format!("{} AS {}", column.default().map_or("NULL".to_owned(), |default| default.to_string()), quote_ident(&column.name))
            };
            let declared = || table.columns.iter().chain(store_columns(table));
            let view = if present.is_empty() {
                let owner = match table.parent {
                    None => "NULL AS \"id\", NULL AS \"version\"".to_owned(),
                    Some(_) => format!("NULL AS {}", quote_ident(set.parent_key_column())),
                };
                let columns: Vec<String> = std::iter::once(owner).chain(table.key.iter().chain(declared()).map(value)).collect();
                format!("SELECT {} WHERE 0", columns.join(", "))
            } else {
                let added: Vec<String> =
                    declared().filter(|column| !present.contains(&column.name) && reads_when_absent(column)).map(value).collect();
                if added.is_empty() {
                    continue;
                }
                format!("SELECT *, {} FROM main.{name}", added.join(", "))
            };
            conn.execute_batch(&format!("CREATE TEMP VIEW {name} AS {view}"))?;
        }
    }
    Ok(())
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
    use super::SHARED_DDL;
    use flotilla_schema::{KindCode, Layout};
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
        let cause = log.columns.iter().find(|column| column.name == "cause").unwrap();
        let flotilla_schema::ColumnType::Code(codes) = &cause.ty else { panic!("cause is a code column") };
        assert_eq!(cause.categories.iter().map(|(code, _)| code).collect::<Vec<_>>(), codes.iter().collect::<Vec<_>>());
    }
}
