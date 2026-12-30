//! A store and log entries a later build wrote, read by an earlier build: two copies of one kind,
//! the later one with a column, a list and a state the earlier one lacks, and a kind only the
//! later build registers.

use flotilla_schema::{
    engine::{Batch, Entry, EntryLog, PageLimit},
    Event, Kind, KindRegistry, MayLack, State, Timestamp, Unknown,
};
use flotilla_schema_sqlite::{
    moving::{copy, MoveError},
    stream::{self, Follower, Service},
    Applied, Store, StoreError, StoreOptions,
};

use flotilla_state_machines::machines::{
    awaiting_reply::{Awaited, AwaitingReplySpec, AwaitingReplyState},
    convoy::{SeatName, Submission},
    message::MessageReference,
};
use rusqlite::Connection;

use crate::fixtures::{
    carry, convoy, engine::resource, later_build::spelled, message, origin, registry, write_kind_tables, AwaitingReply, Convoy, Message,
    Resource,
};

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

/// A slip whose required `by` a later build no longer has: as the build before this one declares
/// it, as this one does, and as the later one does.
mod slip_required {
    use flotilla_schema::Stored;

    #[derive(Debug, Clone, PartialEq, Eq, Stored)]
    #[store(kind = "Slip", code = "k5")]
    pub struct Slip {
        pub title: String,
        pub by: String,
    }
}

mod slip {
    use flotilla_schema::{MayLack, Stored};

    #[derive(Debug, Clone, PartialEq, Eq, Stored)]
    #[store(kind = "Slip", code = "k5")]
    pub struct Slip {
        pub title: String,
        pub by: MayLack<String>,
    }
}

mod slip_later {
    use flotilla_schema::Stored;

    #[derive(Debug, Clone, PartialEq, Eq, Stored)]
    #[store(kind = "Slip", code = "k5")]
    pub struct Slip {
        pub title: String,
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
    let mut store = Store::in_memory("home", later_kinds()).expect("later store");
    let (open, parked) = (later_ticket("open", later::Phase::Open), later_ticket("parked", later::Phase::Parked));
    let mut write = store.write().expect("write");
    write.insert("open", &open, &origin()).expect("open ticket");
    write.insert("parked", &parked, &origin()).expect("parked ticket");
    write.insert("note", &later::Note { body: "later".into() }, &origin()).expect("note");
    write.commit().expect("commit");

    let mut store = store.restarted("home", earlier_kinds(), StoreOptions::default()).expect("the earlier build opens the later store");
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

    let mut store = store.restarted("home", later_kinds(), StoreOptions::default()).expect("the later build reopens its store");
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
// error: the ticket holds the parts the earlier build declares, the note is not held, and the
// replica's log holds every entry whole, so its own followers receive them as written.
#[test]
fn a_later_builds_entries_apply_with_their_unknown_parts_left_out() {
    let mut later = Store::in_memory("far", later_kinds()).expect("later store");
    let mut write = later.write().expect("write");
    let stamp = write.insert("t", &later_ticket("first", later::Phase::Open), &origin()).expect("ticket");
    let current = write.load::<later::Ticket>(stamp.id).expect("load").expect("present");
    let edited = later::Ticket { title: "edited".into(), owner: Some("sam".into()), labels: vec!["later".into()], ..current.value.clone() };
    write.update(&current, &edited, &origin()).expect("edit");
    write.insert("n", &later::Note { body: "later".into() }, &origin()).expect("note");
    write.commit().expect("commit");
    let entries = later.read().expect("read").changes_since("far", 0, 10).expect("log");
    assert_eq!(entries.len(), 3);

    let mut earlier = Store::in_memory("near", earlier_kinds()).expect("earlier store");
    let mut write = earlier.write().expect("write");
    for entry in &entries {
        assert!(
            matches!(carry(&mut later, &mut write, entry), Ok(Applied::Applied(_))),
            "{entry:?}: {:?}",
            carry(&mut later, &mut write, entry)
        );
    }
    write.commit().expect("commit");
    let ticket = load::<earlier::Ticket>(&mut earlier, "t", "far");
    assert_eq!((ticket.title.as_str(), &ticket.phase.value), ("edited", &earlier::Phase::Open));
    assert_eq!(earlier.read().expect("read").changes_since("far", 0, 10).expect("replica log"), entries);
}

// Behaviour: an earlier build applies a later home's ticket in a state it does not know: the
// code is kept as the home recorded it, and the ticket reads in an unknown state holding it.
#[test]
fn a_later_homes_unknown_code_is_kept_and_reads_as_unknown() {
    let mut later = Store::in_memory("far", later_kinds()).expect("later store");
    let mut write = later.write().expect("write");
    write.insert("parked", &later_ticket("parked", later::Phase::Parked), &origin()).expect("ticket");
    write.commit().expect("commit");
    let entries = later.read().expect("read").changes_since("far", 0, 10).expect("log");

    let mut earlier = Store::in_memory("near", earlier_kinds()).expect("earlier store");
    let mut write = earlier.write().expect("write");
    assert!(matches!(carry(&mut later, &mut write, &entries[0]), Ok(Applied::Applied(_))));
    write.commit().expect("commit");
    let phase = load::<earlier::Ticket>(&mut earlier, "parked", "far").phase.value;
    assert!(matches!(phase, earlier::Phase::Unknown(code) if code.code().as_str() == "c3"), "{phase:?}");
}

// Behaviour: a later build opens an earlier build's replica holding a later home's desk in a hold
// the earlier build did not know, with a datum it did not declare. The desk reads whole at once from
// the entries the earlier build held; from a snapshot it took, which lacks the datum, once a full
// copy has come, which the store asks for. That home's entries follow.
#[test]
fn a_later_build_reads_what_an_earlier_builds_replica_did_not_declare() {
    for snapshot in [false, true] {
        a_later_build_opens_a_replica(snapshot);
    }
}

fn a_later_build_opens_a_replica(snapshot: bool) {
    let kinds = |later: bool| {
        let mut kinds = KindRegistry::new();
        if later {
            kinds.register::<desk_later::Desk>().expect("later desk");
        } else {
            kinds.register::<desk_earlier::Desk>().expect("earlier desk");
        }
        kinds
    };
    let mut far = Store::in_memory("far", kinds(true)).expect("later home");
    let mut write = far.write().expect("write");
    let snoozed = desk_later::Desk { hold: desk_later::Hold::Snoozed { reason: "lunch".into() } };
    write.insert("snoozed", &snoozed, &origin()).expect("desk");
    write.commit().expect("commit");
    let entries = far.read().expect("read").changes_since("far", 0, 10).expect("log");

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("near.sqlite");
    let mut near = Store::open(&path, "near", kinds(false)).expect("earlier replica");
    let mut write = near.write().expect("write");
    let own = desk_earlier::Desk { hold: desk_earlier::Hold::Parked { until: 9 } };
    write.insert("own", &own, &origin()).expect("own desk");
    assert!(matches!(carry(&mut far, &mut write, &entries[0]), Ok(Applied::Applied(_))));
    write.advance_watermark("far", stream::Watermark { home_seq: 1, applied_through: Timestamp(1) }).expect("watermark");
    write.commit().expect("commit");
    if snapshot {
        near.snapshot_now().expect("the earlier build's snapshot");
    }
    drop(near);

    let near = Service::open(&path, "near", kinds(true)).expect("the later build opens the replica");
    let own = |near: &mut Store| load::<desk_later::Desk>(near, "own", "near").hold;
    assert_eq!(near.with_store(|near| Ok(own(near))).expect("read"), desk_later::Hold::Parked { until: 9 });
    if snapshot {
        assert!(!near.has_watermark("far"), "the snapshot lacks the datum: a full copy is asked for");
        round(&near, &mut far);
    }
    let snoozed = |near: &mut Store| load::<desk_later::Desk>(near, "snoozed", "far").hold;
    assert_eq!(near.with_store(|near| Ok(snoozed(near))).expect("read"), desk_later::Hold::Snoozed { reason: "lunch".into() });
    assert!(near.has_watermark("far"));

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

/// Moves the kind tables of `store` to a log under a build of `kinds`.
fn moved(store: &Store, kinds: KindRegistry) -> Result<(tempfile::TempDir, Store), MoveError> {
    let dir = tempfile::tempdir().expect("tempdir");
    let (old, new) = (dir.path().join("decided.sqlite"), dir.path().join("engine.sqlite"));
    write_kind_tables(store, || Connection::open(&old).expect("SQLite"));
    let moved = copy(&old, &new, &kinds, &mut |_| {})?;
    assert_eq!(moved.differences, []);
    Ok((dir, Store::open(&new, store.home(), kinds)?))
}

// Behaviour: a build declaring a kind closed moves a store whose table for it an earlier build
// created, without the `unread` column, keeping the table's records.
#[test]
fn a_closed_kinds_table_without_its_unread_column_moves() {
    let kinds = |closed: bool| {
        let mut kinds = KindRegistry::new();
        if closed {
            kinds.register::<pass_closed::Pass>().expect("closed pass");
        } else {
            kinds.register::<pass_open::Pass>().expect("pass");
        }
        kinds
    };
    let mut store = Store::in_memory("home", kinds(false)).expect("earlier store");
    let mut write = store.write().expect("write");
    write.insert("front", &pass_open::Pass { holder: "robin".into() }, &origin()).expect("pass");
    write.commit().expect("commit");

    let (_dir, mut store) = moved(&store, kinds(true)).expect("the closed build moves the store");
    assert_eq!(load::<pass_closed::Pass>(&mut store, "front", "home"), pass_closed::Pass { holder: "robin".into() });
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
    let mut far = Store::in_memory("far", kinds(true)).expect("later home");
    let mut write = far.write().expect("write");
    let gated = write.insert("gated", &pass_later::Pass { holder: "robin".into(), gate: Some("north".into()) }, &origin()).expect("pass");
    write.insert("open", &pass_later::Pass { holder: "sam".into(), gate: None }, &origin()).expect("pass");
    let current = write.load::<pass_later::Pass>(gated.id).expect("load").expect("present");
    write.update(&current, &pass_later::Pass { holder: "kim".into(), ..current.value.clone() }, &origin()).expect("edit");
    write.commit().expect("commit");
    let entries = far.read().expect("read").changes_since("far", 0, 10).expect("log");
    assert_eq!(entries.len(), 3);

    let mut near = Store::in_memory("near", kinds(false)).expect("earlier store");
    let mut write = near.write().expect("write");
    for entry in &entries {
        assert!(matches!(carry(&mut far, &mut write, entry), Ok(Applied::Applied(_))), "{entry:?}");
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
// holds a kind the earlier build does not register, live and deleted. The round installs,
// and the home's next entry of that kind follows on.
#[test]
fn an_earlier_build_seeds_from_a_later_homes_snapshot() {
    let mut later = Store::in_memory("far", later_kinds()).expect("later store");
    let mut write = later.write().expect("write");
    write.insert("kept", &later::Note { body: "kept".into() }, &origin()).expect("note");
    let gone = write.insert("gone", &later::Note { body: "gone".into() }, &origin()).expect("note");
    write.delete::<later::Note>(gone, &origin()).expect("delete");
    write.commit().expect("commit");

    let mut earlier = Store::in_memory("near", earlier_kinds()).expect("earlier store");
    let seeded = Follower::new(&mut earlier).receive("far", |sink| stream::serve(&mut later, None, Timestamp(1), sink).map(|_| ()));
    assert!(seeded.expect("the snapshot installs").snapshot);

    let mut write = later.write().expect("write");
    write.insert("next", &later::Note { body: "next".into() }, &origin()).expect("note");
    write.commit().expect("commit");
    let after = earlier.applied_watermark("far").home_seq;
    let tail = Follower::new(&mut earlier).receive("far", |sink| stream::serve(&mut later, Some(after), Timestamp(2), sink).map(|_| ()));
    assert_eq!(tail.expect("the tail applies").applied, 1);
}

fn kinds_of<K: Kind + Send + Sync + 'static>() -> KindRegistry {
    let mut kinds = KindRegistry::new();
    kinds.register::<K>().expect("kind");
    kinds
}

fn insert<K: Kind>(store: &mut Store, name: &str, record: &K) {
    let mut write = store.write().expect("write");
    write.insert(name, record, &origin()).expect("insert");
    write.commit().expect("commit");
}

fn update<K: Kind>(store: &mut Store, name: &str, home: &str, record: &K) {
    let current = {
        let mut read = store.read().expect("read");
        let id = read.resolve(K::CODE, name, home).expect("resolve").expect("stored");
        read.load::<K>(id).expect("load").expect("present")
    };
    let mut write = store.write().expect("write");
    write.update(&current, record, &origin()).expect("update");
    write.commit().expect("commit");
}

// Behaviour (#5696): a later build no longer has a required column this one declares `MayLack`. Its
// home's records read here with the value absent, from its full copy, from its entries, and after
// this build restarts, on its own snapshot or not, asking for no other copy. A build that requires
// the column still reads what this one writes.
#[test]
fn a_column_a_later_build_dropped_reads_as_absent() {
    let slip = |title: &str, by: Option<&str>| slip::Slip { title: title.into(), by: MayLack(by.map(str::to_owned)) };
    for snapshot in [false, true] {
        let mut far = Store::in_memory("far", kinds_of::<slip_later::Slip>()).expect("later home");
        insert(&mut far, "copied", &slip_later::Slip { title: "copied".into() });
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("near.sqlite");
        let near = Service::open(&path, "near", kinds_of::<slip::Slip>()).expect("this build");
        near.with_store(|near| {
            insert(near, "own", &slip("own", Some("robin")));
            Ok(())
        })
        .expect("own slip");
        round(&near, &mut far);
        insert(&mut far, "followed", &slip_later::Slip { title: "followed".into() });
        update(&mut far, "copied", "far", &slip_later::Slip { title: "edited".into() });
        round(&near, &mut far);
        let reads = |near: &Service| {
            near.with_store(|near| {
                assert_eq!(load::<slip::Slip>(near, "copied", "far"), slip("edited", None));
                assert_eq!(load::<slip::Slip>(near, "followed", "far"), slip("followed", None));
                assert_eq!(load::<slip::Slip>(near, "own", "near"), slip("own", Some("robin")));
                Ok(())
            })
            .expect("reads");
        };
        reads(&near);
        if snapshot {
            near.with_store(|near| near.snapshot_now()).expect("snapshot");
        }
        drop(near);
        let near = Service::open(&path, "near", kinds_of::<slip::Slip>()).expect("this build again");
        assert!(near.has_watermark("far"), "snapshot {snapshot}: no other copy is asked for");
        reads(&near);

        let mut older = Store::in_memory("older", kinds_of::<slip_required::Slip>()).expect("older build");
        near.with_store(|near| Follower::new(&mut older).receive("near", |sink| stream::serve(near, None, Timestamp(3), sink).map(|_| ())))
            .expect("the older build follows");
        let own = load::<slip_required::Slip>(&mut older, "own", "near");
        assert_eq!(own, slip_required::Slip { title: "own".into(), by: "robin".into() });
    }
}

// Behaviour (#5696): this build starts on a store a later build left, the later build's snapshot
// without the column among it, as a host put back to this build does. It reads the records with the
// value absent, edits one, and keeps it so.
#[test]
fn a_store_a_later_build_left_opens_without_the_column_it_dropped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("home.sqlite");
    let mut later = Store::open(&path, "home", kinds_of::<slip_later::Slip>()).expect("later build");
    insert(&mut later, "slip", &slip_later::Slip { title: "first".into() });
    later.snapshot_now().expect("the later build's snapshot");
    drop(later);
    let slip = |title: &str| slip::Slip { title: title.into(), by: MayLack(None) };
    let mut home = Store::open(&path, "home", kinds_of::<slip::Slip>()).expect("put back");
    assert_eq!(load::<slip::Slip>(&mut home, "slip", "home"), slip("first"));
    update(&mut home, "slip", "home", &slip("second"));
    assert_eq!(load::<slip::Slip>(&mut home, "slip", "home"), slip("second"));
}

// Behaviour: a snapshot names each table and column once, so a store restores another build's
// rows of a kind both register by name. An earlier build seeds from a later home's tickets, which
// hold an owner and labels it does not declare: they install, holding what it declares. A later
// build seeds from an earlier home's ticket: it installs with no owner and no labels.
#[test]
fn a_snapshot_of_a_kind_another_build_widened_restores_by_name_both_ways() {
    let mut later = Store::in_memory("far", later_kinds()).expect("later store");
    let mut write = later.write().expect("write");
    write.insert("parked", &later_ticket("parked", later::Phase::Parked), &origin()).expect("ticket");
    write.commit().expect("commit");
    let mut earlier = Store::in_memory("near", earlier_kinds()).expect("earlier store");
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
    let mut far = Store::in_memory("far", kinds).expect("later home");
    let mut write = far.write().expect("write");
    write.insert("gated", &pass_later::Pass { holder: "robin".into(), gate: Some("north".into()) }, &origin()).expect("pass");
    write.insert("open", &pass_later::Pass { holder: "sam".into(), gate: None }, &origin()).expect("pass");
    write.commit().expect("commit");
    let mut kinds = KindRegistry::new();
    kinds.register::<pass_closed::Pass>().expect("earlier pass");
    let mut near = Store::in_memory("near", kinds).expect("earlier store");
    let seeded = Follower::new(&mut near).receive("far", |sink| stream::serve(&mut far, None, Timestamp(1), sink).map(|_| ()));
    assert!(seeded.expect("the snapshot installs").snapshot);
    assert_eq!(load::<pass_closed::Pass>(&mut near, "open", "far"), pass_closed::Pass { holder: "sam".into() });
    let mut read = near.read().expect("read");
    let id = read.resolve(pass_closed::Pass::CODE, "gated", "far").expect("resolve").expect("stored");
    let refused = read.load::<pass_closed::Pass>(id).map(|loaded| loaded.map(|loaded| loaded.value));
    assert!(matches!(&refused, Err(StoreError::Unread { name, .. }) if name == "gated"), "{refused:?}");
}

/// A store of home `far` holding what names one artifact: a submission of it, a turn about it with a
/// delivery condition on it, and the record of the turn's awaited reply. With the artifact's address.
fn naming_an_artifact() -> (Store, flotilla_schema::Address) {
    let report = "convoy:c/role:coder/artifact:report/about:project%3Ap";
    let address: flotilla_schema::Address = report.parse().expect("the report");
    let sample = convoy::sample();
    let mut spec = sample.spec().clone();
    let mut promise = spec.promises.iter().next().expect("a promise").record.clone();
    let submission = Submission { address: address.clone(), revision: "abc".into(), by: SeatName::new("coder", "") };
    promise.submissions.append(0, submission).expect("room");
    spec.promises = Default::default();
    spec.promises.append(0, promise).expect("room");
    let submitted = sample.with_spec(spec);
    let mut spec = message::sample_spec();
    spec.references = vec![MessageReference { address: address.clone(), revision: "abc".into(), subject: true }];
    spec.delivery_condition = Some(format!("{report} .phase == Done").parse().expect("a condition"));
    let turn = message::sample().with_spec(spec);
    let awaited = AwaitingReplySpec {
        message: flotilla_schema::Ref::new("turn", "far"),
        sender: "project:p".parse().expect("address"),
        recipient: "project:q".parse().expect("address"),
        subject: Some(address.clone()),
        kind: "stall".into(),
        awaited: Awaited::Reply,
        deadline: None,
        report: None,
        stall_reason: None,
        proposed_disposition: None,
    };
    let awaited: Resource<AwaitingReply> = resource(awaited, State::new(AwaitingReplyState::Open, Timestamp(1)));

    let mut far = Store::in_memory("far", registry()).expect("a home");
    let mut write = far.write().expect("write");
    write.insert("submitted", &submitted, &origin()).expect("convoy");
    write.insert("turn", &turn, &origin()).expect("message");
    write.insert("awaited", &awaited, &origin()).expect("awaiting reply");
    write.commit().expect("commit");
    (far, address)
}

/// The log of `store`'s home, its entries as an earlier build wrote them: each artifact's address
/// ends `of:`.
fn written_before(store: &mut Store) -> Vec<Event> {
    let written = store.read().expect("read").changes_since("far", 0, 10).expect("log");
    assert!(!format!("{written:?}").contains("/of:"), "this build writes `about:`");
    let before: Vec<_> = written.iter().map(|event| spelled(event, |text| text.replace("/about:", "/of:"))).collect();
    assert!(!format!("{before:?}").contains("/about:"));
    before
}

// Behaviour (rigging#93; shim `address-of-qualifier`): records naming an artifact arrive from a
// home on an earlier build, ending `of:`. Each reads as what this build writes, the index finds
// the one about the artifact by its `about:`, and it is so again from the log and from a snapshot.
// The log keeps the entries as they were sent.
#[test]
fn an_of_from_an_earlier_build_is_the_about_this_one_writes() {
    let (mut far, address) = naming_an_artifact();
    let sent = written_before(&mut far);

    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("near");
    let mut near = Store::open(&path, "near", registry()).expect("this build's store");
    let mut write = near.write().expect("write");
    for event in &sent {
        assert!(matches!(carry(&mut far, &mut write, event), Ok(Applied::Applied(_))), "{event:?}");
    }
    write.commit().expect("commit");
    let mut check = |near: &mut Store| {
        assert_eq!(load::<Resource<Convoy>>(near, "submitted", "far"), load(&mut far, "submitted", "far"));
        assert_eq!(load::<Resource<Message>>(near, "turn", "far"), load(&mut far, "turn", "far"));
        assert_eq!(load::<Resource<AwaitingReply>>(near, "awaited", "far"), load(&mut far, "awaited", "far"));
        let mut read = near.read().expect("read");
        assert_eq!(read.page(&AwaitingReplySpec::open_by_subject(&address), None, 10).expect("page").ids.len(), 1);
        assert_eq!(read.changes_since("far", 0, 10).expect("log"), sent);
    };
    check(&mut near);
    drop(near);
    let mut near = Store::open(&path, "near", registry()).expect("from the log");
    check(&mut near);
    near.snapshot_now().expect("a snapshot");
    drop(near);
    check(&mut Store::open(&path, "near", registry()).expect("from a snapshot"));
}

// Behaviour (rigging#93; shim `address-of-qualifier`): a home's own log, written by the build
// before, is read and changed by this one. The change writes `about:` and only what it changes, the
// index still finds one record, and the log replayed whole, old entries and new, gives the same.
#[test]
fn a_home_changes_what_it_wrote_before_about() {
    let (mut written, address) = naming_an_artifact();
    let before = written_before(&mut written);
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("far");
    let earlier = Store::open(&path, "far", registry()).expect("the home's store");
    let page = written.log().read("far", 1, PageLimit::default()).expect("entries");
    let mut old = before.iter();
    let entries = page.entries.into_iter().map(|logged| match logged.entry {
        Entry::Event(_) => Entry::Event(old.next().expect("as it was written").clone()),
        entry => entry,
    });
    earlier.log().append(Batch { log: "far".into(), expected: 1, term: u64::MAX, entries: entries.collect() }).expect("appended");
    drop(earlier);

    let mut home = Store::open(&path, "far", registry()).expect("this build's first start");
    let mut read = home.read().expect("read");
    let id = read.resolve(Resource::<Message>::CODE, "turn", "far").expect("resolve").expect("stored");
    let turn = read.load::<Resource<Message>>(id).expect("load").expect("present");
    let mut spec = turn.value.spec().clone();
    spec.references.push(MessageReference { address: address.clone(), revision: "def".into(), subject: false });
    let changed = turn.value.clone().with_spec(spec);
    let mut write = home.write().expect("write");
    write.update(&turn, &changed, &origin()).expect("the turn changes");
    write.commit().expect("commit");

    let log = home.read().expect("read").changes_since("far", 0, 10).expect("log");
    let (kept, new) = log.split_at(before.len());
    assert_eq!(kept, before);
    let [new] = new else { panic!("one change: {new:?}") };
    let text = format!("{:?}", new.effect);
    assert!(text.matches("/about:").count() == 1 && !text.contains("/of:"), "{text}");

    let check = |home: &mut Store| {
        assert_eq!(load::<Resource<Message>>(home, "turn", "far").spec(), changed.spec());
        let mut read = home.read().expect("read");
        assert_eq!(read.page(&AwaitingReplySpec::open_by_subject(&address), None, 10).expect("page").ids.len(), 1);
    };
    check(&mut home);
    drop(home);
    let mut home = Store::open(&path, "far", registry()).expect("from the log");
    check(&mut home);
    home.snapshot_now().expect("a snapshot");
    drop(home);
    check(&mut Store::open(&path, "far", registry()).expect("from a snapshot"));
}

/// A gate whose later build keeps a datum on a state the earlier build knows without it.
mod gate_earlier {
    use flotilla_schema::{Stored, Unknown};

    #[derive(Debug, Clone, PartialEq, Eq, Stored)]
    pub enum Standing {
        #[store(code = "c1")]
        Held { why: String },
        #[store(code = "c2")]
        Closed,
        #[store(unknown)]
        Unknown(Unknown),
    }

    #[derive(Debug, Clone, PartialEq, Stored)]
    #[store(kind = "Gate", code = "k5")]
    pub struct Gate {
        pub standing: Standing,
    }
}

mod gate_later {
    use flotilla_schema::{Stored, Unknown};

    #[derive(Debug, Clone, PartialEq, Eq, Stored)]
    pub enum Standing {
        #[store(code = "c1")]
        Held { why: String },
        #[store(code = "c2")]
        Closed { why: Option<String> },
        #[store(unknown)]
        Unknown(Unknown),
    }

    #[derive(Debug, Clone, PartialEq, Stored)]
    #[store(kind = "Gate", code = "k5")]
    pub struct Gate {
        pub standing: Standing,
    }
}

// Behaviour: where a later build keeps a datum on a state an earlier build knows without it, the
// earlier build refuses the record whole, from its own store and from another home's log, and one
// that has no datum reads. What it left behind reads whole to the later build, and a record it
// wrote reads there with the datum absent. So every host reads the datum before one writes it.
#[test]
fn an_earlier_build_refuses_a_known_state_with_a_datum_a_later_build_keeps_on_it() {
    let kinds = |later: bool| {
        let mut kinds = KindRegistry::new();
        match later {
            true => kinds.register::<gate_later::Gate>().expect("later gate"),
            false => kinds.register::<gate_earlier::Gate>().expect("earlier gate"),
        }
        kinds
    };
    let refused = |store: &mut Store, home: &str| {
        let mut read = store.read().expect("read");
        let id = read.resolve(gate_earlier::Gate::CODE, "shut", home).expect("resolve").expect("stored");
        let loaded = read.load::<gate_earlier::Gate>(id).map(|loaded| loaded.map(|loaded| loaded.value));
        assert!(matches!(&loaded, Err(StoreError::Unreadable { identity, .. }) if identity.name == "shut"), "{loaded:?}");
    };
    let closed = |why: Option<&str>| gate_later::Gate { standing: gate_later::Standing::Closed { why: why.map(String::from) } };
    let mut far = Store::in_memory("far", kinds(true)).expect("later home");
    let mut write = far.write().expect("write");
    write.insert("shut", &closed(Some("flood")), &origin()).expect("gate");
    write.insert("plain", &closed(None), &origin()).expect("gate");
    write.commit().expect("commit");
    let entries = far.read().expect("read").changes_since("far", 0, 10).expect("log");

    let mut near = Store::in_memory("near", kinds(false)).expect("earlier home");
    let mut write = near.write().expect("write");
    for entry in &entries {
        assert!(matches!(carry(&mut far, &mut write, entry), Ok(Applied::Applied(_))), "{entry:?}");
    }
    write.insert("own", &gate_earlier::Gate { standing: gate_earlier::Standing::Closed }, &origin()).expect("own gate");
    write.commit().expect("commit");
    refused(&mut near, "far");
    assert_eq!(load::<gate_earlier::Gate>(&mut near, "plain", "far").standing, gate_earlier::Standing::Closed);
    let mut near = near.restarted("near", kinds(true), StoreOptions::default()).expect("the later build opens the replica");
    assert_eq!(load::<gate_later::Gate>(&mut near, "shut", "far"), closed(Some("flood")));
    assert_eq!(load::<gate_later::Gate>(&mut near, "own", "near"), closed(None));

    let mut far = far.restarted("far", kinds(false), StoreOptions::default()).expect("the earlier build opens the later store");
    refused(&mut far, "far");
}
