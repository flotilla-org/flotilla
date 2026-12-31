//! Who asked for a change, and who made a record (#5696).

use flotilla_schema::{by::asked, read::HeldRecord, By, Kind, KindRegistry, NewChange, RecordName, Timestamp};
use flotilla_schema_sqlite::{Store, StoreOptions};

use crate::fixtures::{carry, registry, store_at, sync, Dossier};

fn at(time: i64) -> NewChange {
    NewChange::new("test", Timestamp(time))
}

/// Who made `name` of `home`, and who asked for its last change, as `store` reads them.
fn who(store: &mut Store, home: &str, name: &str) -> (By, By) {
    let mut read = store.read().expect("read");
    let id = read.resolve(Dossier::CODE, name, home).expect("resolve").expect("held");
    let snapshot = read.load_snapshot(id).expect("load").expect("present");
    assert_eq!(snapshot.cause.map(|change| change.by), read.last_change(id).expect("read").map(|change| change.by));
    (snapshot.made_by, read.last_change(id).expect("read").expect("changed").by)
}

// Behaviour: a record keeps who made it through edits others ask for, through a restart from a
// snapshot alone, and at a home that follows this one; a create after a delete is made anew.
// Flotilla's own change names no one, and someone not known stays so.
#[test]
fn a_record_keeps_who_made_it() {
    let (ada, grace) = (By::person("ada"), By::person("grace"));
    let mut home = store_at("home");
    let mut write = home.write().expect("write");
    let edited = asked(ada.clone(), || write.insert("edited", &Dossier::sample(0), &at(1))).expect("insert");
    let again = asked(ada.clone(), || write.insert("again", &Dossier::sample(0), &at(1))).expect("insert");
    write.insert("own", &Dossier::sample(0), &at(1)).expect("insert");
    asked(By::NotKnown, || write.insert("unknown", &Dossier::sample(0), &at(1))).expect("insert");
    let current = write.load::<Dossier>(edited.id).expect("load").expect("present");
    asked(grace.clone(), || write.update(&current, &Dossier::sample(1), &at(2))).expect("edit");
    write.commit().expect("commit");
    let mut write = home.write().expect("write");
    write.delete::<Dossier>(again, &at(3)).expect("delete");
    write.commit().expect("commit");
    let mut write = home.write().expect("write");
    asked(grace.clone(), || write.insert("again", &Dossier::sample(0), &at(4))).expect("recreate");
    write.commit().expect("commit");

    let expected = [
        ("edited", (ada, grace.clone())),
        ("again", (grace.clone(), grace)),
        ("own", (By::Nobody, By::Nobody)),
        ("unknown", (By::NotKnown, By::NotKnown)),
    ];
    // As it was before its edit, which a table's follower is told changes against.
    let read = home.read().expect("read");
    let edited = RecordName { kind: Dossier::CODE, name: "edited", home: "home" };
    let created = read.entries_of("home", &[Dossier::CODE], 0, 100).expect("log")[0].position;
    let rebuilt = read.rebuilt(edited, created).expect("rebuilds").expect("its entries say");
    assert_eq!(rebuilt.held().expect("held").made_by().expect("reads"), By::person("ada"));
    drop(read);

    let check = |store: &mut Store, how: &str| {
        for (name, by) in &expected {
            assert_eq!(who(store, "home", name), *by, "{name} {how}");
        }
    };
    check(&mut home, "at its home");
    let mut replica = store_at("replica");
    sync(&mut home, &mut replica, None);
    check(&mut replica, "at a home that follows it");
    home.snapshot_now().expect("snapshot");
    check(&mut home.restarted("home", registry(), StoreOptions::default()).expect("starts again"), "started from a snapshot");
}

mod before {
    use flotilla_schema::Stored;

    /// A run as a build before #5696 kept it: its change says nobody asked, its column which session
    /// started it.
    #[derive(Debug, Clone, PartialEq, Stored)]
    #[store(kind = "Run", code = "ru")]
    pub struct Run {
        pub title: String,
        pub started_by_session: Option<String>,
    }
}

mod now {
    use flotilla_schema::Stored;

    #[derive(Debug, Clone, PartialEq, Stored)]
    #[store(kind = "Run", code = "ru")]
    pub struct Run {
        pub title: String,
    }
}

// Behaviour (#5696): a record an earlier build made is read as made by the session that build
// says started it, from its entry at a home that follows it and from its home's snapshot. One it
// says nothing of is made by nobody it knows of.
#[test]
fn an_earlier_builds_record_was_made_by_the_session_that_started_it() {
    let session = "host:h/session:outside-1";
    let kinds = |register: fn(&mut KindRegistry)| {
        let mut kinds = KindRegistry::new();
        register(&mut kinds);
        kinds
    };
    let now = || kinds(|kinds| kinds.register::<now::Run>().expect("a run"));
    let mut home = Store::in_memory("home", kinds(|kinds| kinds.register::<before::Run>().expect("a run"))).expect("store");
    let mut write = home.write().expect("write");
    for (name, started_by) in [("started", Some(session.to_owned())), ("silent", None)] {
        write.insert(name, &before::Run { title: name.into(), started_by_session: started_by }, &at(1)).expect("insert");
    }
    write.commit().expect("commit");
    let entries = home.read().expect("read").changes_since("home", 0, 10).expect("log");

    let made_by = |store: &mut Store, name: &str| {
        let mut read = store.read().expect("read");
        let id = read.resolve(now::Run::CODE, name, "home").expect("resolve").expect("held");
        read.load_snapshot(id).expect("load").expect("present").made_by
    };
    let mut follower = Store::in_memory("follower", now()).expect("store");
    let mut write = follower.write().expect("write");
    for entry in &entries {
        carry(&mut home, &mut write, entry).expect("applies");
    }
    write.commit().expect("commit");
    home.snapshot_now().expect("snapshot");
    let mut home = home.restarted("home", now(), StoreOptions::default()).expect("starts on this build");
    for store in [&mut follower, &mut home] {
        assert_eq!(made_by(store, "started"), By::Known(session.into()));
        assert_eq!(made_by(store, "silent"), By::Nobody);
    }
}
