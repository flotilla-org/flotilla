//! The upgrade of #5047 on a store the build before it wrote: AccountBinding's candidates and
//! exclusions leave the binding (the launch's decision document holds them), its draw gains the
//! chance it was drawn with, and the two tables that held them are dropped on opening.
//!
//! The fixture `tests/fixtures/account_bindings_before_5047` is that build's own: its decided
//! store, written through its AccountBinding path with seven candidates on one crew, exclusions,
//! a pin, a regrant, a second epoch, a usage limit, a rebind and a revocation, beside a bundle of
//! each binding and provision as its archive ships one (entries, their changes and a snapshot with
//! its tables named), and what it read back. `write_fixture_5047.rs.txt` there is the program that
//! wrote it, run on commit d3d216c20.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use flotilla_engine_store::{archive::Bundle, drop_retired_tables};
use flotilla_engine_store::{
    store::{Store, MAX_PAGE},
    stream::Service,
};
use flotilla_provisioning::{engine::account::EngineAccounts, stored::account::AccountBinding};
use flotilla_resources::account_access::AccountRecords;
use flotilla_schema::{Kind, KindRegistry};
use flotilla_schema_sqlite::{schema_ddl, DdlMode};
use flotilla_state_machines::Resource;
use flotilla_store_testkit::PausedClock;
use rusqlite::Connection;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/account_bindings_before_5047");
const NS: &str = "flotilla";
/// The fixture store's home.
const HOME: &str = "alpha";
const RETIRED: [&str; 4] =
    ["account_binding_candidates", "account_binding_exclusions", "account_binding_candidates_view", "account_binding_exclusions_view"];

fn registry() -> KindRegistry {
    flotilla_provisioning::stored::decided_registry().expect("the decided registry")
}

/// A copy of the fixture store, as an operator copies a host's.
fn copied() -> (tempfile::TempDir, PathBuf) {
    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory.path().join("decided.sqlite");
    std::fs::copy(format!("{FIXTURE}/decided.sqlite"), &path).expect("copy the fixture store");
    (directory, path)
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).expect("count")
}

fn retired_held(conn: &Connection) -> i64 {
    let names = RETIRED.iter().map(|name| format!("'{name}'")).collect::<Vec<_>>().join(", ");
    count(conn, &format!("SELECT count(*) FROM sqlite_schema WHERE name IN ({names})"))
}

/// Every schema entry and every row of the store, as text: what a second opening must not change.
fn dump(path: &std::path::Path) -> Vec<String> {
    let conn = Connection::open(path).expect("open");
    let mut statement = conn.prepare("SELECT type, name, sql FROM sqlite_schema ORDER BY type, name").expect("schema");
    let schema: Vec<(String, String, Option<String>)> =
        statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).expect("rows").map(|row| row.expect("row")).collect();
    let mut dumped = Vec::new();
    for (kind, name, sql) in schema {
        dumped.push(format!("{kind} {name}: {}", sql.unwrap_or_default()));
        if kind == "table" {
            let mut rows = conn.prepare(&format!("SELECT * FROM \"{name}\"")).expect("table");
            let columns = rows.column_count();
            let all = rows
                .query_map([], |row| {
                    Ok((0..columns).map(|at| format!("{:?}", row.get_ref(at).expect("value"))).collect::<Vec<_>>().join("|"))
                })
                .expect("rows");
            dumped.extend(all.map(|row| format!("{name}: {}", row.expect("row"))));
        }
    }
    dumped
}

/// Opens the store at `path`, whose home is `home`, as the daemon does: the retired tables go first.
fn open_at(path: &std::path::Path, home: &str) -> Arc<Service> {
    drop_retired_tables(&Connection::open(path).expect("open")).expect("drop the retired tables");
    Arc::new(Service::open(path, home, registry()).expect("the store opens"))
}

fn open(path: &std::path::Path) -> Arc<Service> {
    open_at(path, HOME)
}

/// Every row of every table the store holds, by the columns it holds them in, sorted: what an
/// upgrade must keep.
fn rows_by_table(conn: &Connection) -> BTreeMap<String, (Vec<String>, Vec<String>)> {
    let mut statement = conn.prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name").expect("tables");
    let tables: Vec<String> = statement.query_map([], |row| row.get(0)).expect("rows").map(|row| row.expect("row")).collect();
    tables
        .into_iter()
        .map(|table| {
            let mut info = conn.prepare(&format!("PRAGMA table_info(\"{table}\")")).expect("columns");
            let columns: Vec<String> = info.query_map([], |row| row.get(1)).expect("rows").map(|row| row.expect("row")).collect();
            let rows = table_rows(conn, &table, &columns);
            (table, (columns, rows))
        })
        .collect()
}

fn table_rows(conn: &Connection, table: &str, columns: &[String]) -> Vec<String> {
    let selected = columns.iter().map(|column| format!("\"{column}\"")).collect::<Vec<_>>().join(", ");
    let mut statement = conn.prepare(&format!("SELECT {selected} FROM \"{table}\"")).expect("select");
    let mut rows: Vec<String> = statement
        .query_map([], |row| {
            Ok((0..columns.len()).map(|at| format!("{:?}", row.get_ref(at).expect("value"))).collect::<Vec<_>>().join("|"))
        })
        .expect("rows")
        .map(|row| row.expect("row"))
        .collect();
    rows.sort();
    rows
}

/// Opens the store at `path` as this build does, twice, and checks the upgrade: every row of every
/// table but the retired ones is kept, column for column; the retired tables and views are gone;
/// and the second opening changes nothing. Answers what it found, for the operator's record.
fn opens_intact(path: &std::path::Path, home: &str) -> String {
    let before = rows_by_table(&Connection::open(path).expect("open"));
    let is_retired = |table: &String| RETIRED.contains(&table.as_str());
    let retired: usize = before.iter().filter(|(table, _)| is_retired(table)).map(|(_, (_, rows))| rows.len()).sum();
    drop(open_at(path, home));
    let conn = Connection::open(path).expect("open");
    let mut kept = 0;
    for (table, (columns, rows)) in before.iter().filter(|(table, _)| !is_retired(table)) {
        let after = table_rows(&conn, table, columns);
        if table == "codes" {
            // `codes` lists every code the opening build knows, so a build that added a code since
            // the fixture was written adds its row: the fixture's rows must all still be there.
            let lost: Vec<&String> = rows.iter().filter(|row| !after.contains(row)).collect();
            assert!(lost.is_empty(), "{table}: every row kept, but lost {lost:?}");
        } else {
            assert_eq!(&after, rows, "{table}: every row kept");
        }
        kept += rows.len();
    }
    assert_eq!(retired_held(&conn), 0, "the retired tables and views are dropped");
    drop(conn);
    let first = dump(path);
    drop(open_at(path, home));
    assert_eq!(dump(path), first, "a second opening changes nothing");
    let count = |table: &str| before.get(table).map_or(0, |(_, rows)| rows.len());
    format!(
        "{} tables, {kept} rows kept; {} bindings, {} grants, {} epochs, {} limits, {} provisions, {} log entries; \
         {retired} candidate and exclusion rows dropped; a second opening changed nothing",
        before.keys().filter(|table| !is_retired(table)).count(),
        count("account_binding"),
        count("account_binding_grants"),
        count("account_binding_epochs"),
        count("account_binding_limits"),
        count("account_provision"),
        count("log"),
    )
}

fn expected() -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(format!("{FIXTURE}/expected.json")).expect("expected")).expect("json")
}

// Behaviour (#5047): a store written with the old schema, holding bindings with candidate and
// exclusion rows and the log entries that carried them, opens under this build with every binding,
// grant, epoch and limit as the old build read them, less the candidates and exclusions; its
// entries still read; its two retired tables are gone and the binding's table is this build's.
// Opening it a second time changes nothing.
#[tokio::test(start_paused = true)]
async fn a_store_written_before_5047_opens_with_every_binding_intact() {
    let (_directory, path) = copied();
    {
        let conn = Connection::open(&path).expect("open");
        assert_eq!(count(&conn, "SELECT count(*) FROM account_binding_candidates"), 15, "the fixture is the old schema's");
        assert_eq!(count(&conn, "SELECT count(*) FROM account_binding_exclusions"), 3);
        assert_eq!(retired_held(&conn), 4);
    }
    let service = open(&path);
    let accounts = EngineAccounts::open(Arc::clone(&service), Arc::new(PausedClock::start())).expect("accounts");
    let expected = expected();
    let mut read_back = serde_json::Map::new();
    for convoy in ["convoy-a", "convoy-b", "convoy-c"] {
        for binding in accounts.convoy_bindings(NS, convoy, false).await.expect("bindings") {
            read_back.insert(binding.name.clone(), serde_json::to_value(&binding.spec).expect("json"));
        }
    }
    let mut was = expected["bindings"].as_object().expect("bindings").clone();
    for binding in was.values_mut() {
        let binding = binding.as_object_mut().expect("a binding");
        binding.remove("candidates");
        binding.remove("exclusions");
    }
    assert_eq!(read_back.len(), 5);
    assert_eq!(serde_json::Value::Object(read_back), serde_json::Value::Object(was), "every binding, grant and epoch as it was");
    let limits = serde_json::to_value(accounts.credential_limits(NS).await.expect("limits")).expect("json");
    assert_eq!(limits, expected["limits"], "every limit as it was");
    assert!(accounts.provision(NS, "prov-1").await.expect("provision").is_some(), "the provision as it was");

    // Every entry of the home's log still reads, those that carried candidate and exclusion rows too.
    {
        let store = service.store();
        let mut store = store.lock().expect("store");
        let mut read = store.read().expect("read");
        let (mut entries, mut after) = (Vec::new(), 0);
        loop {
            let page = read.changes_since(HOME, after, MAX_PAGE).expect("the old entries read");
            let Some(last) = page.last() else { break };
            after = last.home_seq;
            entries.extend(page);
        }
        assert_eq!(entries.len(), 11);
        assert!(entries.iter().any(|entry| format!("{:?}", entry.effect).contains("\"candidates\"")), "an entry carried candidates");
    }
    drop(accounts);
    drop(service);

    let conn = Connection::open(&path).expect("open");
    assert_eq!(retired_held(&conn), 0, "the retired tables and views are dropped");
    let stored: String =
        conn.query_row("SELECT sql FROM sqlite_schema WHERE name = 'account_binding'", [], |row| row.get(0)).expect("table");
    assert!(schema_ddl(&registry(), DdlMode::Create).contains(&format!("{stored};\n")), "the binding's table is this build's: {stored}");
    drop(conn);

    // On a fresh copy: every row of every kept table is kept, and a second opening changes nothing.
    let (_again, path) = copied();
    let found = opens_intact(&path, HOME);
    assert!(found.contains("5 bindings") && found.contains("18 candidate and exclusion rows dropped"), "{found}");
}

// The operator's check of a copy of a real store (#5047): `STORE_COPY=<copy of decided.sqlite>
// STORE_HOME=<the host's home> cargo test -p flotilla-provisioning --locked --test
// account_bindings_before_5047 -- --ignored --nocapture`. It opens the copy in place, so give it
// a copy, never the live store; it prints what it found.
#[tokio::test(start_paused = true)]
#[ignore = "run by an operator on a copy of a real store"]
async fn a_copy_of_a_real_store_opens_intact() {
    let path = PathBuf::from(std::env::var("STORE_COPY").expect("STORE_COPY names a copy of a decided.sqlite"));
    let home = std::env::var("STORE_HOME").expect("STORE_HOME names the store's home");
    println!("{}: {}", path.display(), opens_intact(&path, &home));
    let service = Arc::new(Service::open(&path, &home, registry()).expect("the store opens"));
    let accounts = EngineAccounts::open(Arc::clone(&service), Arc::new(PausedClock::start())).expect("accounts");
    println!("credential limits read: {}", accounts.credential_limits(NS).await.expect("limits").len());
}

/// The bundles the old build made, by file name.
fn bundles() -> Vec<(String, Bundle)> {
    let mut files: Vec<PathBuf> =
        std::fs::read_dir(format!("{FIXTURE}/bundles")).expect("bundles").map(|entry| entry.expect("entry").path()).collect();
    files.sort();
    files
        .into_iter()
        .map(|file| {
            let name = file.file_name().expect("name").to_string_lossy().into_owned();
            (name.clone(), Bundle::decode(&std::fs::read(&file).expect("read")).unwrap_or_else(|error| panic!("{name}: {error:?}")))
        })
        .collect()
}

fn store_of(home: &str) -> Store {
    Store::in_memory(home, registry()).expect("store")
}

fn binding_in(store: &mut Store, name: &str) -> Resource<AccountBinding> {
    let mut read = store.read().expect("read");
    let id = read.resolve(Resource::<AccountBinding>::CODE, name, HOME).expect("resolve").expect("held");
    read.load::<Resource<AccountBinding>>(id).expect("load").expect("kept").value
}

// Behaviour (#5047): each binding's bundle the old build's archive would ship, carrying candidate
// and exclusion rows in its entries and its snapshot, replays into a store of another home under
// this build, as replication applies a home's log, and its snapshot restores there as a replica
// installs one: either way the binding reads as the upgraded home store holds it.
#[tokio::test(start_paused = true)]
async fn the_old_builds_bundles_replay_and_restore_under_this_build() {
    let (_directory, path) = copied();
    let service = open(&path);
    let bundles = bundles();
    assert_eq!(bundles.len(), 6);
    for (file, bundle) in &bundles {
        let identity = bundle.identity();
        let mut replica = store_of("beta");
        let replayed = bundle.replay(&mut replica).unwrap_or_else(|error| panic!("{file} replays: {error:?}"));
        assert!(replayed.is_some(), "{file}: the replica holds the resource");
        let mut restored = store_of("gamma");
        let mut write = restored.write().expect("write");
        for change in &bundle.changes {
            write.record_change(change).expect("change");
        }
        write.restore(&bundle.snapshot).unwrap_or_else(|error| panic!("{file} restores: {error:?}"));
        write.commit().expect("commit");
        if identity.kind != Resource::<AccountBinding>::CODE {
            continue;
        }
        assert!(bundle.entries.iter().any(|entry| format!("{:?}", entry.effect).contains("\"candidates\"")), "{file} carried candidates");
        let home = {
            let store = service.store();
            let mut store = store.lock().expect("store");
            binding_in(&mut store, &identity.name)
        };
        assert_eq!(binding_in(&mut replica, &identity.name), home, "{file}: replayed as the home holds it");
        assert_eq!(binding_in(&mut restored, &identity.name), home, "{file}: restored as the home holds it");
    }
}
