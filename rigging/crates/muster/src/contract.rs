//! What any [`Store`] must do, as tests to run against one.

use std::{collections::BTreeSet, fmt::Debug};

use flotilla_cbor::Bytes;

use crate::{ChangeId, FleetId, Held, PersonId, Record, Signature, Signed, Store};

/// Panics if a store breaks the contract. `fresh` makes an empty store. `reopen` closes one and
/// opens what it kept, as a restart does; for a store that keeps nothing it hands the store back.
pub fn check<S: Store<Error: Debug>>(mut fresh: impl FnMut() -> S, mut reopen: impl FnMut(S) -> S) {
    let list = Record::DeviceList(PersonId(id(1)));
    // One id under both kinds: they are still two records.
    let roster = Record::Roster(FleetId(id(1)));
    let other = Record::DeviceList(PersonId(id(2)));

    let store = fresh();
    assert_eq!(read(&store, &list), [], "a record nobody added to is empty");
    assert_eq!(records(&store), [], "a fresh store has no records");
    assert_eq!(records(&reopen(store)), [], "and still has none after a restart");

    let mut store = fresh();
    // The highest arrival a store has to hold is SQLite's highest integer.
    let last = i64::MAX.unsigned_abs();
    let changes = [(&list, held(1, 1)), (&roster, held(1, 1)), (&list, held(3, last)), (&other, held(2, 1)), (&list, held(4, 1))];
    for (record, change) in &changes {
        store.add(record, change).expect("add a change");
        assert!(read(&store, record).contains(change), "an added change is read back exactly, at once");
    }
    for restarted in [false, true] {
        if restarted {
            store = reopen(store);
        }
        for record in [&list, &roster, &other] {
            let mut wanted: Vec<_> = changes.iter().filter(|(to, _)| to == &record).map(|(_, change)| change.clone()).collect();
            wanted.sort_by(|a, b| a.id.cmp(&b.id));
            assert_eq!(read(&store, record), wanted, "each record has its own changes and no others (restarted: {restarted})");
        }
        assert_eq!(records(&store), [list.clone(), other.clone(), roster.clone()], "every record is listed once (restarted: {restarted})");
    }

    // A keeper that couldn't tell whether an add landed adds the change again.
    let first = held(1, 1);
    let again = Held { arrival: 9, change: Signed { signatures: vec![], ..first.change.clone() }, ..first.clone() };
    store.add(&list, &again).expect("add a change the record has");
    assert!(read(&store, &list).contains(&first), "the first copy stays as it was");
    assert_eq!(read(&store, &list).len(), 3, "a change is held once");
}

fn read<S: Store<Error: Debug>>(store: &S, record: &Record) -> Vec<Held> {
    let mut changes = store.read(record).expect("read a record");
    changes.sort_by(|a, b| a.id.cmp(&b.id));
    changes
}

fn records<S: Store<Error: Debug>>(store: &S) -> Vec<Record> {
    let records = store.records().expect("list the records");
    let sorted: BTreeSet<_> = records.iter().cloned().collect();
    assert_eq!(sorted.len(), records.len(), "a record is listed twice");
    sorted.into_iter().collect()
}

fn id(n: u8) -> ChangeId {
    ChangeId::of(&[n])
}

/// A change only a store would take: nothing about it is checked there.
fn held(n: u8, arrival: u64) -> Held {
    let signature = Signature { key: format!("ed25519:{}", id(n)).parse().expect("a key"), sig: Bytes((0..=255).collect()) };
    let payload = Bytes([0, 0xff, b'\'', b'"', b'\n', n].repeat(usize::from(n) * 50));
    Held { id: id(n), arrival, change: Signed { payload_type: "a type, 'quoted' é".into(), payload, signatures: vec![signature] } }
}
