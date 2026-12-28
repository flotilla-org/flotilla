//! The upgrade of #5047 on a store the build before it wrote: AccountBinding's candidates and
//! exclusions leave the binding (the launch's decision document holds them), its draw gains the
//! chance it was drawn with, and the two tables that held them stay behind in the earlier store.
//!
//! The fixture `tests/fixtures/account_bindings_before_5047` is that build's own: its decided
//! store, written through its AccountBinding path with seven candidates on one crew, exclusions,
//! a pin, a regrant, a second epoch, a usage limit, a rebind and a revocation, beside a bundle of
//! each binding and provision as its archive ships one (entries, their changes and a snapshot with
//! its tables named), and what it read back. `write_fixture_5047.rs.txt` there is the program that
//! wrote it, run on commit d3d216c20.

use std::{path::PathBuf, sync::Arc};

use flotilla_engine_store::{
    archive::Bundle,
    store::{self, Store, MAX_PAGE},
    stream::Service,
};
use flotilla_provisioning::{engine::account::EngineAccounts, stored::account::AccountBinding};
use flotilla_resources::account_access::AccountRecords;
use flotilla_schema::{Kind, KindRegistry};
use flotilla_state_machines::Resource;
use flotilla_store_testkit::PausedClock;
use rusqlite::Connection;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/account_bindings_before_5047");
const NS: &str = "flotilla";
/// The fixture store's home.
const HOME: &str = "alpha";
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

/// The store at `path` moved to a log, as a daemon's first start moves it, and opened.
fn open(path: &std::path::Path) -> Arc<Service> {
    let state = path.parent().expect("the state directory");
    let moved = store::settle(state, &registry(), &|_| Ok(u64::MAX)).expect("the store moves").expect("moved now");
    assert_eq!(moved.differences, []);
    Arc::new(Service::open(&state.join(store::FILE), HOME, registry()).expect("the log opens"))
}

fn expected() -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(format!("{FIXTURE}/expected.json")).expect("expected")).expect("json")
}

// Behaviour (#5047): a store written with the old schema, holding bindings with candidate and
// exclusion rows and the log entries that carried them, opens under this build with every binding,
// grant, epoch and limit as the old build read them, less the candidates and exclusions; and its
// entries still read.
#[tokio::test(start_paused = true)]
async fn a_store_written_before_5047_opens_with_every_binding_intact() {
    let (_directory, path) = copied();
    {
        let conn = Connection::open(&path).expect("open");
        assert_eq!(count(&conn, "SELECT count(*) FROM account_binding_candidates"), 15, "the fixture is the old schema's");
        assert_eq!(count(&conn, "SELECT count(*) FROM account_binding_exclusions"), 3);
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
        write.reset_replica(&identity.home).expect("a full copy begins");
        write.restore(&bundle.snapshot).unwrap_or_else(|error| panic!("{file} restores: {error:?}"));
        write.finish_snapshot(&identity.home, bundle.snapshot.version).expect("the full copy ends");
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
