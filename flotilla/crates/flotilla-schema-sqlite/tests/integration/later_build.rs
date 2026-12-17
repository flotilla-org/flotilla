//! A store and log entries a later build wrote, read by an earlier build: two copies of one kind,
//! the later one with a column, a list and a state the earlier one lacks, and a kind only the
//! later build registers.

use flotilla_schema::{Kind, KindRegistry, State, Timestamp, Unknown};
use flotilla_schema_sqlite::{
    stream::{self, Follower, Service},
    Applied, Store, StoreError,
};
use rusqlite::Connection;

use crate::fixtures::{carry_changes, origin};

mod earlier {
    use flotilla_schema::{State, Stored, Unknown};

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Stored)]
    pub enum Phase {
        #[store(code = "c1")]
        Open,
        #[store(code = "c2")]
        Closed,
        #[store(unknown)]
        Unknown(Unknown),
    }

    #[derive(Debug, Clone, PartialEq, Stored)]
    #[store(kind = "Ticket", code = "k1")]
    pub struct Ticket {
        pub title: String,
        #[store(state)]
        pub phase: State<Phase>,
    }
}

mod later {
    use flotilla_schema::{State, Stored, Unknown};

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Stored)]
    pub enum Phase {
        #[store(code = "c1")]
        Open,
        #[store(code = "c2")]
        Closed,
        #[store(code = "c3")]
        Parked,
        #[store(unknown)]
        Unknown(Unknown),
    }

    #[derive(Debug, Clone, PartialEq, Stored)]
    #[store(kind = "Ticket", code = "k1")]
    pub struct Ticket {
        pub title: String,
        #[store(state)]
        pub phase: State<Phase>,
        pub owner: Option<String>,
        #[store(child)]
        pub labels: Vec<String>,
    }

    #[derive(Debug, Clone, PartialEq, Stored)]
    #[store(kind = "Note", code = "k2")]
    pub struct Note {
        pub body: String,
    }
}

/// A later build that added a required column with no default, which no build may add.
mod required {
    use flotilla_schema::{State, Stored};

    #[derive(Debug, Clone, PartialEq, Stored)]
    #[store(kind = "Ticket", code = "k1")]
    pub struct Ticket {
        pub title: String,
        #[store(state)]
        pub phase: State<super::earlier::Phase>,
        pub rank: u64,
    }
}

/// A desk whose hold an earlier build knows two ways of, and a later build a third, whose datum
/// the table guards.
mod desk_earlier {
    use flotilla_schema::{Stored, Unknown};

    #[derive(Debug, Clone, PartialEq, Eq, Stored)]
    pub enum Hold {
        #[store(code = "c1")]
        Free,
        #[store(code = "c2")]
        Parked { until: u64 },
        #[store(unknown)]
        Unknown(Unknown),
    }

    #[derive(Debug, Clone, PartialEq, Stored)]
    #[store(kind = "Desk", code = "k3")]
    pub struct Desk {
        pub hold: Hold,
    }
}

mod desk_later {
    use flotilla_schema::{Stored, Unknown};

    #[derive(Debug, Clone, PartialEq, Eq, Stored)]
    pub enum Hold {
        #[store(code = "c1")]
        Free,
        #[store(code = "c2")]
        Parked { until: u64 },
        #[store(code = "c3")]
        Snoozed { reason: String },
        #[store(unknown)]
        Unknown(Unknown),
    }

    #[derive(Debug, Clone, PartialEq, Stored)]
    #[store(kind = "Desk", code = "k3")]
    pub struct Desk {
        pub hold: Hold,
    }
}

/// A pass a later build declares closed: one whose record holds a part the build does not declare
/// reads as unread, not as the parts it does.
mod pass_open {
    use flotilla_schema::Stored;

    #[derive(Debug, Clone, PartialEq, Eq, Stored)]
    #[store(kind = "Pass", code = "k4")]
    pub struct Pass {
        pub holder: String,
    }
}

mod pass_closed {
    use flotilla_schema::Stored;

    #[derive(Debug, Clone, PartialEq, Eq, Stored)]
    #[store(kind = "Pass", code = "k4", closed)]
    pub struct Pass {
        pub holder: String,
    }
}

mod pass_later {
    use flotilla_schema::Stored;

    #[derive(Debug, Clone, PartialEq, Eq, Stored)]
    #[store(kind = "Pass", code = "k4", closed)]
    pub struct Pass {
        pub holder: String,
        pub gate: Option<String>,
    }
}

fn earlier_kinds() -> KindRegistry {
    let mut kinds = KindRegistry::new();
    kinds.register::<earlier::Ticket>().expect("earlier ticket");
    kinds
}

fn later_kinds() -> KindRegistry {
    let mut kinds = KindRegistry::new();
    kinds.register::<later::Ticket>().expect("later ticket");
    kinds.register::<later::Note>().expect("note");
    kinds
}

fn later_ticket(title: &str, phase: later::Phase) -> later::Ticket {
    later::Ticket {
        title: title.into(),
        phase: State::new(phase, Timestamp(1)),
        owner: Some("robin".into()),
        labels: vec!["ops".into(), "urgent".into()],
    }
}

fn load<K: Kind>(store: &mut Store, name: &str, home: &str) -> K {
    let mut read = store.read().expect("read");
    let id = read.resolve(K::CODE, name, home).expect("resolve").expect("stored");
    read.load::<K>(id).expect("load").expect("present").value
}

// Behaviour: an earlier build opens a store a later build wrote, whose ticket table has a column,
// a list (a child table) and a code the earlier build lacks, and a table of a kind it does not
// register. It reads every ticket, one in the later state as unknown, holding its code; it writes
// a ticket of its own; and the later build then reads all of them as it wrote them, with the
// earlier build's ticket holding no owner and no labels.
#[test]
fn an_earlier_build_opens_a_later_store_and_keeps_its_records() {
    let mut store = Store::open(Connection::open_in_memory().expect("SQLite"), "home", later_kinds()).expect("later store");
    let (open, parked) = (later_ticket("open", later::Phase::Open), later_ticket("parked", later::Phase::Parked));
    let mut write = store.write().expect("write");
    write.insert("open", &open, &origin()).expect("open ticket");
    write.insert("parked", &parked, &origin()).expect("parked ticket");
    write.insert("note", &later::Note { body: "later".into() }, &origin()).expect("note");
    write.commit().expect("commit");

    let mut store = Store::open(store.into_connection(), "home", earlier_kinds()).expect("the earlier build opens the later store");
    assert_eq!(load::<earlier::Ticket>(&mut store, "open", "home").phase.value, earlier::Phase::Open);
    let read = load::<earlier::Ticket>(&mut store, "parked", "home");
    assert_eq!(read.title, "parked");
    let unknown = read.phase.value;
    assert!(matches!(unknown, earlier::Phase::Unknown(code) if code.code().as_str() == "c3"), "{unknown:?}");
    assert_eq!(format!("{}", Unknown::new(flotilla_schema::Code::new("c3"))), "unknown (c3)");
    let own = earlier::Ticket { title: "earlier".into(), phase: State::new(earlier::Phase::Closed, Timestamp(2)) };
    let mut write = store.write().expect("write");
    write.insert("earlier", &own, &origin()).expect("the earlier build writes into the later table");
    write.commit().expect("commit");

    let mut store = Store::open(store.into_connection(), "home", later_kinds()).expect("the later build reopens its store");
    assert_eq!(load::<later::Ticket>(&mut store, "open", "home"), open);
    assert_eq!(load::<later::Ticket>(&mut store, "parked", "home"), parked);
    assert_eq!(load::<later::Note>(&mut store, "note", "home"), later::Note { body: "later".into() });
    let written = load::<later::Ticket>(&mut store, "earlier", "home");
    assert_eq!(
        (written.title.as_str(), &written.phase.value, written.owner, written.labels),
        ("earlier", &later::Phase::Closed, None, vec![])
    );
}

// Behaviour: an earlier build applies a later build's entries: a ticket whose create and edit set
// a field and a list it does not declare, and a kind it does not register. Each applies without
// error: the ticket holds the parts the earlier build declares, the note holds no rows, and the
// replica's log holds every entry whole, so its own followers receive them as written.
#[test]
fn a_later_builds_entries_apply_with_their_unknown_parts_left_out() {
    let mut later = Store::open(Connection::open_in_memory().expect("SQLite"), "far", later_kinds()).expect("later store");
    let mut write = later.write().expect("write");
    let stamp = write.insert("t", &later_ticket("first", later::Phase::Open), &origin()).expect("ticket");
    let current = write.load::<later::Ticket>(stamp.id).expect("load").expect("present");
    let edited = later::Ticket { title: "edited".into(), owner: Some("sam".into()), labels: vec!["later".into()], ..current.value.clone() };
    write.update(&current, &edited, &origin()).expect("edit");
    write.insert("n", &later::Note { body: "later".into() }, &origin()).expect("note");
    write.commit().expect("commit");
    let entries = later.read().expect("read").changes_since("far", 0, 10).expect("log");
    assert_eq!(entries.len(), 3);

    let mut earlier = Store::open(Connection::open_in_memory().expect("SQLite"), "near", earlier_kinds()).expect("earlier store");
    let mut write = earlier.write().expect("write");
    carry_changes(&mut later, &mut write, &entries);
    for entry in &entries {
        assert!(matches!(write.apply(entry), Ok(Applied::Applied(_))), "{entry:?}: {:?}", write.apply(entry));
    }
    write.commit().expect("commit");
    let ticket = load::<earlier::Ticket>(&mut earlier, "t", "far");
    assert_eq!((ticket.title.as_str(), &ticket.phase.value), ("edited", &earlier::Phase::Open));
    assert_eq!(earlier.read().expect("read").resolve(later::Note::CODE, "n", "far").expect("resolve").map(|_| ()), Some(()));
    assert_eq!(earlier.read().expect("read").changes_since("far", 0, 10).expect("replica log"), entries);
}

// Behaviour: an earlier build applies a later home's ticket in a state it does not know: the
// code is kept as the home recorded it, and the ticket reads in an unknown state holding it.
#[test]
fn a_later_homes_unknown_code_is_kept_and_reads_as_unknown() {
    let mut later = Store::open(Connection::open_in_memory().expect("SQLite"), "far", later_kinds()).expect("later store");
    let mut write = later.write().expect("write");
    write.insert("parked", &later_ticket("parked", later::Phase::Parked), &origin()).expect("ticket");
    write.commit().expect("commit");
    let entries = later.read().expect("read").changes_since("far", 0, 10).expect("log");

    let mut earlier = Store::open(Connection::open_in_memory().expect("SQLite"), "near", earlier_kinds()).expect("earlier store");
    let mut write = earlier.write().expect("write");
    carry_changes(&mut later, &mut write, &entries);
    assert!(matches!(write.apply(&entries[0]), Ok(Applied::Applied(_))));
    write.commit().expect("commit");
    let phase = load::<earlier::Ticket>(&mut earlier, "parked", "far").phase.value;
    assert!(matches!(phase, earlier::Phase::Unknown(code) if code.code().as_str() == "c3"), "{phase:?}");
}

// Behaviour: a later build opens an earlier build's replica holding a later home's desk in a hold
// the earlier build did not know, so without the datum the later build's table requires. The store
// opens: its own desk is kept, and the other home's desk, whose row the later table refuses, is left
// out, its home's next round a snapshot that takes it again, after which that home's entries follow.
#[test]
fn a_later_build_opens_a_replica_holding_a_row_its_guards_refuse() {
    let kinds = |later: bool| {
        let mut kinds = KindRegistry::new();
        if later {
            kinds.register::<desk_later::Desk>().expect("later desk");
        } else {
            kinds.register::<desk_earlier::Desk>().expect("earlier desk");
        }
        kinds
    };
    let mut far = Store::open(Connection::open_in_memory().expect("SQLite"), "far", kinds(true)).expect("later home");
    let mut write = far.write().expect("write");
    let snoozed = desk_later::Desk { hold: desk_later::Hold::Snoozed { reason: "lunch".into() } };
    write.insert("snoozed", &snoozed, &origin()).expect("desk");
    write.commit().expect("commit");
    let entries = far.read().expect("read").changes_since("far", 0, 10).expect("log");

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("near.sqlite");
    let mut near = Store::open(Connection::open(&path).expect("SQLite"), "near", kinds(false)).expect("earlier replica");
    let mut write = near.write().expect("write");
    let own = desk_earlier::Desk { hold: desk_earlier::Hold::Parked { until: 9 } };
    write.insert("own", &own, &origin()).expect("own desk");
    carry_changes(&mut far, &mut write, &entries);
    assert!(matches!(write.apply(&entries[0]), Ok(Applied::Applied(_))));
    write.advance_watermark("far", stream::Watermark { home_seq: 1, applied_through: Timestamp(1) }).expect("watermark");
    write.commit().expect("commit");
    drop(near);

    let near = Service::open(&path, "near", kinds(true)).expect("the later build opens the replica");
    near.with_store(|near| {
        assert_eq!(load::<desk_later::Desk>(near, "own", "near").hold, desk_later::Hold::Parked { until: 9 });
        let mut read = near.read()?;
        let id = read.resolve(desk_later::Desk::CODE, "snoozed", "far")?.expect("the identity stays");
        assert!(read.load::<desk_later::Desk>(id)?.is_none(), "the refused row is left out");
        Ok(())
    })
    .expect("read");
    round(&near, &mut far);
    near.with_store(|near| {
        assert_eq!(load::<desk_later::Desk>(near, "snoozed", "far").hold, desk_later::Hold::Snoozed { reason: "lunch".into() });
        Ok(())
    })
    .expect("read");

    let current = {
        let mut read = far.read().expect("read");
        let id = read.resolve(desk_later::Desk::CODE, "snoozed", "far").expect("resolve").expect("stored");
        read.load::<desk_later::Desk>(id).expect("load").expect("present")
    };
    let woken = desk_later::Desk { hold: desk_later::Hold::Free };
    let mut write = far.write().expect("write");
    write.update(&current, &woken, &origin()).expect("wake the desk");
    write.commit().expect("commit");
    round(&near, &mut far);
    near.with_store(|near| {
        assert_eq!(load::<desk_later::Desk>(near, "snoozed", "far").hold, desk_later::Hold::Free);
        Ok(())
    })
    .expect("read");
}

// Behaviour: a build declaring a kind closed opens a store whose table for it an earlier build
// created, adding the store's `unread` column and keeping the table's records.
#[test]
fn a_closed_kinds_table_gains_its_unread_column_at_open() {
    let kinds = |closed: bool| {
        let mut kinds = KindRegistry::new();
        if closed {
            kinds.register::<pass_closed::Pass>().expect("closed pass");
        } else {
            kinds.register::<pass_open::Pass>().expect("pass");
        }
        kinds
    };
    let mut store = Store::open(Connection::open_in_memory().expect("SQLite"), "home", kinds(false)).expect("earlier store");
    let mut write = store.write().expect("write");
    write.insert("front", &pass_open::Pass { holder: "robin".into() }, &origin()).expect("pass");
    write.commit().expect("commit");

    let mut store = Store::open(store.into_connection(), "home", kinds(true)).expect("the closed build opens the store");
    assert_eq!(load::<pass_closed::Pass>(&mut store, "front", "home"), pass_closed::Pass { holder: "robin".into() });
    let connection = store.into_connection();
    let columns: Vec<String> = connection
        .prepare("SELECT name FROM pragma_table_info('pass')")
        .expect("columns")
        .query_map([], |row| row.get(0))
        .expect("columns")
        .collect::<rusqlite::Result<_>>()
        .expect("columns");
    assert_eq!(columns, ["id", "version", "holder", "unread"]);
}

// Behaviour: an earlier build applies a later home's passes, of a kind both declare closed. The
// pass whose entries name a field the earlier build does not declare is marked unread and loads as
// unknown, through a later edit naming only declared fields too; the pass naming none loads as
// written. A snapshot of the marked pass carries the mark.
#[test]
fn a_later_homes_entry_naming_an_undeclared_field_marks_a_closed_kinds_record_unread() {
    let kinds = |later: bool| {
        let mut kinds = KindRegistry::new();
        if later {
            kinds.register::<pass_later::Pass>().expect("later pass");
        } else {
            kinds.register::<pass_closed::Pass>().expect("earlier pass");
        }
        kinds
    };
    let mut far = Store::open(Connection::open_in_memory().expect("SQLite"), "far", kinds(true)).expect("later home");
    let mut write = far.write().expect("write");
    let gated = write.insert("gated", &pass_later::Pass { holder: "robin".into(), gate: Some("north".into()) }, &origin()).expect("pass");
    write.insert("open", &pass_later::Pass { holder: "sam".into(), gate: None }, &origin()).expect("pass");
    let current = write.load::<pass_later::Pass>(gated.id).expect("load").expect("present");
    write.update(&current, &pass_later::Pass { holder: "kim".into(), ..current.value.clone() }, &origin()).expect("edit");
    write.commit().expect("commit");
    let entries = far.read().expect("read").changes_since("far", 0, 10).expect("log");
    assert_eq!(entries.len(), 3);

    let mut near = Store::open(Connection::open_in_memory().expect("SQLite"), "near", kinds(false)).expect("earlier store");
    let mut write = near.write().expect("write");
    carry_changes(&mut far, &mut write, &entries);
    for entry in &entries {
        assert!(matches!(write.apply(entry), Ok(Applied::Applied(_))), "{entry:?}");
    }
    write.commit().expect("commit");
    assert_eq!(load::<pass_closed::Pass>(&mut near, "open", "far"), pass_closed::Pass { holder: "sam".into() });
    let mut read = near.read().expect("read");
    let id = read.resolve(pass_closed::Pass::CODE, "gated", "far").expect("resolve").expect("stored");
    let refused = read.load::<pass_closed::Pass>(id).map(|loaded| loaded.map(|loaded| loaded.value));
    assert!(matches!(&refused, Err(StoreError::Unread { name, .. }) if name == "gated"), "{refused:?}");
    let snapshot = read.load_snapshot(id).expect("snapshot").expect("held");
    assert!(snapshot.unread, "{snapshot:?}");
}

/// One round of `far`'s stream into `near`, from where `near` holds it, as the daemon asks.
fn round(near: &Service, far: &mut Store) {
    let after = near.has_watermark("far").then(|| near.watermark("far").expect("watermark").home_seq);
    near.with_store(|near| Follower::new(near).receive("far", |sink| stream::serve(far, after, Timestamp(2), sink).map(|_| ())))
        .expect("the round installs");
}

// Behaviour: an earlier build seeds its replica of a later home from that home's snapshot, which
// holds a kind the earlier build does not register, live and deleted. The round installs, the
// replica knows both notes at their versions, and the home's next entry of that kind follows on.
#[test]
fn an_earlier_build_seeds_from_a_later_homes_snapshot() {
    let mut later = Store::open(Connection::open_in_memory().expect("SQLite"), "far", later_kinds()).expect("later store");
    let mut write = later.write().expect("write");
    write.insert("kept", &later::Note { body: "kept".into() }, &origin()).expect("note");
    let gone = write.insert("gone", &later::Note { body: "gone".into() }, &origin()).expect("note");
    write.delete::<later::Note>(gone, &origin()).expect("delete");
    write.commit().expect("commit");

    let mut earlier = Store::open(Connection::open_in_memory().expect("SQLite"), "near", earlier_kinds()).expect("earlier store");
    let seeded = Follower::new(&mut earlier).receive("far", |sink| stream::serve(&mut later, None, Timestamp(1), sink).map(|_| ()));
    assert!(seeded.expect("the snapshot installs").snapshot);
    for name in ["kept", "gone"] {
        assert!(earlier.read().expect("read").resolve(later::Note::CODE, name, "far").expect("resolve").is_some(), "{name}");
    }

    let mut write = later.write().expect("write");
    write.insert("next", &later::Note { body: "next".into() }, &origin()).expect("note");
    write.commit().expect("commit");
    let after = earlier.applied_watermark("far").home_seq;
    let tail = Follower::new(&mut earlier).receive("far", |sink| stream::serve(&mut later, Some(after), Timestamp(2), sink).map(|_| ()));
    assert_eq!(tail.expect("the tail applies").applied, 1);
}

// Behaviour: a snapshot names each table and column once, so a store restores another build's
// rows of a kind both register by name. An earlier build seeds from a later home's tickets, which
// hold an owner and labels it does not declare: they install, holding what it declares. A later
// build seeds from an earlier home's ticket: it installs with no owner and no labels.
#[test]
fn a_snapshot_of_a_kind_another_build_widened_restores_by_name_both_ways() {
    let mut later = Store::open(Connection::open_in_memory().expect("SQLite"), "far", later_kinds()).expect("later store");
    let mut write = later.write().expect("write");
    write.insert("parked", &later_ticket("parked", later::Phase::Parked), &origin()).expect("ticket");
    write.commit().expect("commit");
    let mut earlier = Store::open(Connection::open_in_memory().expect("SQLite"), "near", earlier_kinds()).expect("earlier store");
    let seeded = Follower::new(&mut earlier).receive("far", |sink| stream::serve(&mut later, None, Timestamp(1), sink).map(|_| ()));
    assert!(seeded.expect("the later home's snapshot installs").snapshot);
    let ticket = load::<earlier::Ticket>(&mut earlier, "parked", "far");
    assert_eq!(ticket.title, "parked");
    assert!(matches!(ticket.phase.value, earlier::Phase::Unknown(code) if code.code().as_str() == "c3"));

    let mut write = earlier.write().expect("write");
    let own = earlier::Ticket { title: "earlier".into(), phase: State::new(earlier::Phase::Open, Timestamp(2)) };
    write.insert("earlier", &own, &origin()).expect("ticket");
    write.commit().expect("commit");
    let seeded = Follower::new(&mut later).receive("near", |sink| stream::serve(&mut earlier, None, Timestamp(3), sink).map(|_| ()));
    assert!(seeded.expect("the earlier home's snapshot installs").snapshot);
    let ticket = load::<later::Ticket>(&mut later, "earlier", "near");
    assert_eq!((ticket.title.as_str(), &ticket.phase.value, ticket.owner, ticket.labels), ("earlier", &later::Phase::Open, None, vec![]));
}

// Behaviour: an earlier build seeds from a later home's snapshot of a closed kind. The pass whose
// snapshot holds a field the earlier build does not declare installs marked unread and loads as
// unknown; the pass whose field is null loads as written.
#[test]
fn a_closed_kinds_snapshot_holding_an_undeclared_field_installs_unread() {
    let mut kinds = KindRegistry::new();
    kinds.register::<pass_later::Pass>().expect("later pass");
    let mut far = Store::open(Connection::open_in_memory().expect("SQLite"), "far", kinds).expect("later home");
    let mut write = far.write().expect("write");
    write.insert("gated", &pass_later::Pass { holder: "robin".into(), gate: Some("north".into()) }, &origin()).expect("pass");
    write.insert("open", &pass_later::Pass { holder: "sam".into(), gate: None }, &origin()).expect("pass");
    write.commit().expect("commit");
    let mut kinds = KindRegistry::new();
    kinds.register::<pass_closed::Pass>().expect("earlier pass");
    let mut near = Store::open(Connection::open_in_memory().expect("SQLite"), "near", kinds).expect("earlier store");
    let seeded = Follower::new(&mut near).receive("far", |sink| stream::serve(&mut far, None, Timestamp(1), sink).map(|_| ()));
    assert!(seeded.expect("the snapshot installs").snapshot);
    assert_eq!(load::<pass_closed::Pass>(&mut near, "open", "far"), pass_closed::Pass { holder: "sam".into() });
    let mut read = near.read().expect("read");
    let id = read.resolve(pass_closed::Pass::CODE, "gated", "far").expect("resolve").expect("stored");
    let refused = read.load::<pass_closed::Pass>(id).map(|loaded| loaded.map(|loaded| loaded.value));
    assert!(matches!(&refused, Err(StoreError::Unread { name, .. }) if name == "gated"), "{refused:?}");
}

// Behaviour: a later table holding a column that is NOT NULL without a DEFAULT would refuse every
// row this build writes, so this build refuses the store at open, naming the column.
#[test]
fn a_later_table_requiring_a_column_without_a_default_is_refused() {
    let mut kinds = KindRegistry::new();
    kinds.register::<required::Ticket>().expect("ticket with a required rank");
    let store = Store::open(Connection::open_in_memory().expect("SQLite"), "home", kinds).expect("store");
    let refused = Store::open(store.into_connection(), "home", earlier_kinds());
    assert!(
        matches!(&refused, Err(StoreError::KindTableUnwritable { table, columns }) if table == "ticket" && columns == &["rank"]),
        "{:?}",
        refused.err()
    );
}
