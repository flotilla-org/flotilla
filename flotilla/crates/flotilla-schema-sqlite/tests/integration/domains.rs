//! Text of two domains is kept apart, through queries, rollback, restarts and replay; and a kind-table
//! store of a shape this build cannot read is refused before anything of it moves.

use std::collections::BTreeSet;

use flotilla_schema::{Address, KindRegistry, NewChange, Stored, Timestamp};
use flotilla_schema_sqlite::{
    moving::{copy, MoveError},
    Store, StoreError, StoreOptions,
};
use hegel::{generators as gs, TestCase};
use rusqlite::Connection;
use tempfile::TempDir;

use crate::fixtures::kind_tables;

#[derive(Debug, Clone, PartialEq, Stored)]
#[store(kind = "DomainPair", code = "dp", index(name = "by_writer", eq(writer)), index(name = "by_address", eq(address)))]
struct Pair {
    #[store(intern = "wr")]
    writer: String,
    #[store(intern = "ad")]
    address: String,
    #[store(intern = "wr")]
    optional: Option<String>,
    #[store(child)]
    watchers: BTreeSet<Address>,
}

fn registry() -> KindRegistry {
    let mut registry = KindRegistry::default();
    registry.register::<Pair>().expect("register");
    registry
}

fn open(home: &str) -> Store {
    Store::in_memory(home, registry()).expect("open")
}

fn origin(text: &str) -> NewChange {
    NewChange::new(text, Timestamp(0))
}

// Property (#3422): equal text is deduplicated only within one domain. Every generated step
// preserves logical loads and queries through commit or rollback, restart and replication; and the kind
// tables hold the text of each domain apart.
#[hegel::test]
fn domains_survive_rollback_restart_and_replication(tc: TestCase) {
    // Empty text, escaping and Unicode; short alphabet/lengths deliberately produce duplicates.
    let home = tc.draw(gs::text().alphabet("abé '").min_size(1).max_size(4));
    let mut store = open(&home);
    for step in 0..tc.draw(gs::integers::<usize>().min_value(2).max_value(6)) {
        let text = tc.draw(gs::text().alphabet("abé '").max_size(4));
        let optional = tc.draw(gs::booleans()).then(|| text.clone());
        let value = Pair { writer: text.clone(), address: text.clone(), optional, watchers: BTreeSet::new() };
        let name = format!("r{step}");
        let rollback = tc.draw(gs::booleans());
        let mut write = store.write().expect("write");
        let stamp = write.insert(&name, &value, &origin(&text)).expect("insert");
        assert_eq!(write.load::<Pair>(stamp.id).expect("load").expect("present").value, value);
        if rollback {
            drop(write);
        } else {
            write.commit().expect("commit");
            let mut read = store.read().expect("read");
            assert!(read.page(&Pair::by_writer(&text), None, 100).expect("writer query").ids.contains(&stamp.id));
            assert!(read.page(&Pair::by_address(&text), None, 100).expect("address query").ids.contains(&stamp.id));
            drop(read);
        }
        if tc.draw(gs::booleans()) {
            store = store.restarted(&home, registry(), StoreOptions::default()).expect("restart");
        }
    }
    let events = store.read().expect("read").changes_since(&home, 0, 100).expect("events");
    let mut replica = open("elsewhere");
    let mut write = replica.write().expect("replica write");
    for event in &events {
        crate::fixtures::carry(&mut store, &mut write, event).expect("apply");
    }
    write.commit().expect("commit");
    let conn = kind_tables(&replica);
    let crossed: i64 = conn.query_row("SELECT count(*) FROM domain_pair WHERE writer = address", [], |r| r.get(0)).expect("ids");
    assert_eq!(crossed, 0, "equal text in distinct domains has different ids");
    let repeated: i64 = conn
        .query_row("SELECT count(*) FROM domain_pair WHERE optional IS NOT NULL AND optional != writer", [], |r| r.get(0))
        .expect("ids");
    assert_eq!(repeated, 0, "equal text in one domain shares its id");
    let bad_view: i64 = conn.query_row("SELECT count(*) FROM domain_pair_view WHERE writer != address", [], |r| r.get(0)).expect("view");
    assert_eq!(bad_view, 0, "the readable view returns equal text from different domains");
}

/// A kind-table store's file with nothing in it, open.
fn old_store() -> (TempDir, Connection) {
    let dir = tempfile::tempdir().expect("directory");
    let conn = Connection::open(dir.path().join("decided.sqlite")).expect("connection");
    (dir, conn)
}

/// Why the store in `dir` cannot be moved.
fn moving(dir: &TempDir, conn: Connection) -> Option<StoreError> {
    drop(conn);
    match copy(&dir.path().join("decided.sqlite"), &dir.path().join("engine.sqlite"), &registry(), &mut |_| {}) {
        Err(MoveError::Store(error)) => Some(error),
        Err(other) => panic!("{other:?}"),
        Ok(_) => None,
    }
}

// Behaviour (review #6): opening an old text-only dictionary fails at the schema boundary,
// before an insert/query can produce an opaque missing-column error. No migration is implied.
#[test]
fn a_pre_domain_dictionary_is_refused() {
    let (dir, conn) = old_store();
    conn.execute_batch(
        "CREATE TABLE strings (id INTEGER PRIMARY KEY, s TEXT NOT NULL UNIQUE) STRICT; INSERT INTO strings(s) VALUES ('old');",
    )
    .expect("old baseline");
    let refused = moving(&dir, conn);
    assert!(matches!(refused, Some(StoreError::LegacyDictionarySchema)), "{refused:?}");
}

// Behaviour (#4024): a `log` written before changes holds each entry's writer, time and payload
// and names no change. It has no migration, so opening refuses it, before the DDL's `log` indexes
// meet columns it lacks.
#[test]
fn a_log_from_before_changes_is_refused() {
    let (dir, conn) = old_store();
    conn.execute_batch("CREATE TABLE log (home INTEGER NOT NULL, home_seq INTEGER NOT NULL, writer INTEGER NOT NULL, at INTEGER NOT NULL, payload BLOB) STRICT;")
        .expect("old log");
    let refused = moving(&dir, conn);
    assert!(matches!(refused, Some(StoreError::LegacyLogSchema)), "{refused:?}");
}

// Behaviour (#3627 look-over ruling 3): a kind table written before its parent key was named
// after its root table (`owner`) is refused at open, rather than read as empty: SQLite takes the
// unknown double-quoted `"domain_pair"` in a load's WHERE clause for a string literal.
#[test]
fn a_kind_table_with_other_columns_is_refused() {
    let (dir, conn) = old_store();
    conn.execute_batch(
        "CREATE TABLE domain_pair_watchers (owner INTEGER NOT NULL, value INTEGER NOT NULL, PRIMARY KEY (owner, value)) STRICT, WITHOUT ROWID;",
    )
    .expect("pre-rename table");
    let refused = moving(&dir, conn);
    assert!(
        matches!(&refused, Some(StoreError::KindTableDrift { table, found, .. }) if table == "domain_pair_watchers" && found[0] == "owner"),
        "{refused:?}"
    );
}
