//! A kind-table store the previous generation wrote, before a lease stored its realisation and a convoy its
//! held branches: its `vessel` table lacks `realisation` and `hibernated` and keeps the
//! retired `live_by_host` index, and it holds no `convoy_branches` table.

use flotilla_schema::{Kind, Records};
use flotilla_schema_sqlite::{moving::copy, Store};
use flotilla_state_machines::{
    machines::{convoy::Convoy, vessel::Vessel},
    Resource,
};
use rusqlite::Connection;

use crate::fixtures::{self, Fixture, Pick};

const HOME: &str = "alpha";

/// `conn`'s tables taken back to the previous generation's shape.
fn predate(conn: &Connection) {
    conn.execute_batch(
        "DROP VIEW vessel_view;
         DROP INDEX vessel_live_by_host_realisation;
         ALTER TABLE vessel DROP COLUMN realisation;
         ALTER TABLE vessel DROP COLUMN hibernated;
         DELETE FROM codes WHERE kind = 've' AND field = 'realisation';
         CREATE INDEX \"vessel_live_by_host\" ON \"vessel\" (\"host\") WHERE \"state\" IN ('rq', 'rl', 'rg');
         DROP VIEW vessel_units_view; DROP TABLE vessel_units;
         CREATE TABLE \"vessel_shape\" (\"vessel\" INTEGER NOT NULL, \"key\" INTEGER NOT NULL, \"value\" INTEGER NOT NULL, PRIMARY KEY (\"vessel\", \"key\"), FOREIGN KEY (\"vessel\") REFERENCES \"vessel\" (\"id\") ON DELETE CASCADE) STRICT, WITHOUT ROWID;
         DROP VIEW convoy_branches_view;
         DROP TABLE convoy_branches;",
    )
    .expect("the previous generation's shape");
}

// Behaviour (ADR 0047 N→N+1): a convoy and a lease the previous generation wrote move to the log
// under this build, which knows the columns and the table that store lacks: the lease reads no
// realisation and not hibernated, the convoy holds no branches, both read back as written, and the old store is left
// as it was.
#[hegel::test]
fn a_store_the_previous_generation_wrote_moves_and_decodes(tc: hegel::TestCase) {
    let convoy = fixtures::convoy::generate(&tc, Pick::Draw);
    let convoy = convoy
        .clone()
        .with_spec(flotilla_state_machines::machines::convoy::ConvoySpec { branches: Records::new(), ..convoy.spec().clone() });
    let vessel = fixtures::vessel::generate(&tc, Pick::Draw);
    let vessel = vessel.clone().with_spec(flotilla_state_machines::machines::vessel::VesselSpec {
        realisation: None,
        hibernated: false,
        units: Default::default(),
        ..vessel.spec().clone()
    });

    let dir = tempfile::tempdir().expect("directory");
    let (old, new) = (dir.path().join("decided.sqlite"), dir.path().join("engine.sqlite"));
    let mut store = Store::in_memory(HOME, fixtures::registry()).expect("store");
    let mut write = store.write().expect("write");
    let convoy_stamp = write.insert("convoy", &convoy, &fixtures::origin()).expect("convoy");
    let vessel_stamp = write.insert("vessel", &vessel, &fixtures::origin()).expect("vessel");
    write.commit().expect("commit");
    fixtures::write_kind_tables(&store, || Connection::open(&old).expect("SQLite"));
    predate(&Connection::open(&old).expect("SQLite"));
    let before = std::fs::read(&old).expect("the store's file");

    let moved = copy(&old, &new, &fixtures::registry(), &mut |_| {}).expect("the previous generation's store moves");
    assert_eq!(moved.differences, []);
    assert_eq!(std::fs::read(&old).expect("the store's file"), before);

    let mut store = Store::open(&new, HOME, fixtures::registry()).expect("the moved store opens");
    let mut read = store.read().expect("read");
    let id = read.resolve(Resource::<Convoy>::CODE, "convoy", HOME).expect("resolve").expect("moved");
    let loaded_convoy = read.load::<Resource<Convoy>>(id).expect("load").expect("kept").value;
    let id = read.resolve(Resource::<Vessel>::CODE, "vessel", HOME).expect("resolve").expect("moved");
    let loaded_vessel = read.load::<Resource<Vessel>>(id).expect("load").expect("kept").value;
    assert_eq!(loaded_convoy.spec(), convoy.stamped(None, convoy_stamp.version).spec());
    assert_eq!(loaded_vessel.spec(), vessel.stamped(None, vessel_stamp.version).spec());
    assert!(loaded_convoy.spec().branches.is_empty());
    assert_eq!(loaded_vessel.spec().realisation, None);
    assert!(!loaded_vessel.spec().hibernated);
}
