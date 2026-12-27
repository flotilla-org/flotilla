//! A store the previous generation wrote, before a lease stored its realisation and a convoy its
//! held branches: its `vessel` table lacks `realisation` and keeps the retired `live_by_host`
//! index, and it holds no `convoy_branches` table.

use flotilla_schema::Records;
use flotilla_schema_sqlite::Store;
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
         DELETE FROM codes WHERE kind = 've' AND field = 'realisation';
         CREATE INDEX \"vessel_live_by_host\" ON \"vessel\" (\"host\") WHERE \"state\" IN ('rq', 'rl', 'rg');
         DROP VIEW vessel_units_view; DROP TABLE vessel_units;
         CREATE TABLE \"vessel_shape\" (\"vessel\" INTEGER NOT NULL, \"key\" INTEGER NOT NULL, \"value\" INTEGER NOT NULL, PRIMARY KEY (\"vessel\", \"key\"), FOREIGN KEY (\"vessel\") REFERENCES \"vessel\" (\"id\") ON DELETE CASCADE) STRICT, WITHOUT ROWID;
         DROP VIEW convoy_branches_view;
         DROP TABLE convoy_branches;",
    )
    .expect("the previous generation's shape");
}

// Behaviour (ADR 0047 N→N+1): a convoy and a lease the previous generation wrote open and decode
// under this build, which adds the column and the table: the lease reads no realisation, the
// convoy holds no branches, and both read back as written. Inspected before it is opened, it reads
// the same, and is left as it was.
#[hegel::test]
fn a_store_the_previous_generation_wrote_opens_and_decodes(tc: hegel::TestCase) {
    let convoy = fixtures::convoy::generate(&tc, Pick::Draw);
    let convoy = convoy
        .clone()
        .with_spec(flotilla_state_machines::machines::convoy::ConvoySpec { branches: Records::new(), ..convoy.spec().clone() });
    let vessel = fixtures::vessel::generate(&tc, Pick::Draw);
    let vessel = vessel.clone().with_spec(flotilla_state_machines::machines::vessel::VesselSpec {
        realisation: None,
        units: Default::default(),
        ..vessel.spec().clone()
    });

    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("decided.sqlite");
    let mut store = Store::open(Connection::open(&path).expect("SQLite"), HOME, fixtures::registry()).expect("store");
    let mut write = store.write().expect("write");
    let convoy_stamp = write.insert(convoy.name(), &convoy, &fixtures::origin()).expect("convoy");
    let vessel_stamp = write.insert(vessel.name(), &vessel, &fixtures::origin()).expect("vessel");
    write.commit().expect("commit");
    let conn = store.into_connection();
    predate(&conn);
    drop(conn);
    let before = std::fs::read(&path).expect("the store's file");

    let mut inspected = Store::inspect(&path, fixtures::registry()).expect("the previous generation's store inspects");
    let mut read = inspected.read().expect("read");
    let inspected_convoy = read.load::<Resource<Convoy>>(convoy_stamp.id).expect("load").expect("kept").value;
    let inspected_vessel = read.load::<Resource<Vessel>>(vessel_stamp.id).expect("load").expect("kept").value;
    drop(read);
    drop(inspected);
    assert_eq!(std::fs::read(&path).expect("the store's file"), before);

    let mut store =
        Store::open(Connection::open(&path).expect("SQLite"), HOME, fixtures::registry()).expect("the previous generation's store opens");
    let mut read = store.read().expect("read");
    let loaded_convoy = read.load::<Resource<Convoy>>(convoy_stamp.id).expect("load").expect("kept").value;
    let loaded_vessel = read.load::<Resource<Vessel>>(vessel_stamp.id).expect("load").expect("kept").value;
    assert_eq!((inspected_convoy.spec(), inspected_vessel.spec()), (loaded_convoy.spec(), loaded_vessel.spec()));
    assert_eq!(loaded_convoy.spec(), convoy.stamped(None, convoy_stamp.version).spec());
    assert_eq!(loaded_vessel.spec(), vessel.stamped(None, vessel_stamp.version).spec());
    assert!(loaded_convoy.spec().branches.is_empty());
    assert_eq!(loaded_vessel.spec().realisation, None);
}
