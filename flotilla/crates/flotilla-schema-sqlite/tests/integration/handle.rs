//! A timed store handle reports each hold: as a write when it began a write transaction, as a
//! read otherwise, with its lock's wait when another hold had the store, and named for the caller
//! that held it. A file's store reads on read-only connections, which wait for no write.

use std::{
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

use flotilla_schema::reads::{within, CallerReads, UNATTRIBUTED};
use flotilla_schema::{read::EngineRead, Kind, KindRegistry, NewChange, State, Timestamp};
use flotilla_schema_sqlite::{stream::Service, Hold, Store, StoreError, StoreHandle, Write};
use flotilla_state_machines::{
    machines::message::{Message, MessageLabel, MessageSpec},
    Resource,
};
use rusqlite::Connection;

use crate::fixtures::{addr, message, origin, store, ticket::TicketState, Ticket, LOCAL};

fn timed() -> (Arc<StoreHandle>, Arc<Mutex<Vec<Hold>>>) {
    let handle = Arc::new(StoreHandle::new(store()));
    let holds = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&holds);
    handle.time_holds(Arc::new(move |hold| seen.lock().expect("holds").push(hold))).expect("one timer");
    (handle, holds)
}

#[test]
fn each_hold_reports_as_a_read_or_a_write() {
    let (handle, holds) = timed();
    drop(handle.lock().expect("lock").read().expect("read"));
    drop(handle.lock().expect("lock").write().expect("write"));
    let mut both = handle.lock().expect("lock");
    drop(both.read().expect("read"));
    drop(both.write().expect("write"));
    drop(both);
    let holds = holds.lock().expect("holds");
    assert_eq!(holds.iter().map(|hold| hold.write).collect::<Vec<_>>(), [false, true, true], "a hold that writes is a write");
    assert!(holds.iter().all(|hold| hold.wait == Duration::ZERO), "a free lock waits for nothing: {holds:?}");
}

#[test]
fn each_hold_is_named_for_its_caller() {
    let (handle, holds) = timed();
    let controller = Arc::new(CallerReads::named("controller Checkout"));
    within(&controller, || drop(handle.lock().expect("lock")));
    drop(handle.lock().expect("lock"));
    let holds = holds.lock().expect("holds");
    assert_eq!(holds.iter().map(|hold| &*hold.caller).collect::<Vec<_>>(), ["controller Checkout", UNATTRIBUTED]);
}

#[test]
fn a_hold_behind_another_reports_its_wait() {
    let (handle, holds) = timed();
    let held = handle.lock().expect("lock");
    let since = Instant::now();
    let waiter = {
        let handle = Arc::clone(&handle);
        std::thread::spawn(move || drop(handle.lock().expect("lock")))
    };
    while handle.waiting() == 0 {
        std::thread::yield_now();
    }
    let at_least = since.elapsed();
    drop(held);
    waiter.join().expect("waiter");
    let holds = holds.lock().expect("holds");
    // A hold frees the lock before it reports, so either may report first.
    let (free, waited): (Vec<_>, Vec<_>) = holds.iter().partition(|hold| hold.wait == Duration::ZERO);
    assert_eq!((free.len(), waited.len()), (1, 1), "only the hold behind another waited: {holds:?}");
    assert!(free[0].held >= at_least, "it was held for {at_least:?}: {holds:?}");
    assert!(handle.time_holds(Arc::new(|_| {})).is_err(), "a handle takes one timer");
}

#[test]
fn a_read_waits_for_no_write_and_sees_every_commit_before_it() {
    let dir = tempfile::tempdir().expect("dir");
    let service = Service::open(&dir.path().join("store.sqlite"), "home", KindRegistry::new()).expect("service");
    let store = service.store();
    let mut writer = store.lock().expect("lock");
    let write = writer.write().expect("write");
    assert_eq!(service.with_reader(|store| store.read()?.last_sequence("home")).expect("read"), 0, "an open write is unseen");
    let mut write = write;
    write.open_change(&NewChange::new("test", Timestamp(1))).expect("change");
    write.commit().expect("commit");
    assert_eq!(
        service.with_reader(|store| store.read()?.last_sequence("home")).expect("read"),
        1,
        "a read beginning after a commit sees it, while the writer still holds the store"
    );
    drop(writer);
}

fn ticket() -> Ticket {
    Ticket { queue: "q".into(), title: "one".into(), state: State::new(TicketState::Draft, Timestamp(1)) }
}

/// Creates ticket `name`, telling `began` once it has the turn to write: its position.
fn make(handle: &StoreHandle, name: &str, began: impl FnOnce()) -> Result<u64, StoreError> {
    let mut store = handle.lock().expect("lock");
    let mut write = store.write()?;
    began();
    let made = write.insert(name, &ticket(), &NewChange::new("test", Timestamp(1)))?;
    write.commit()?;
    Ok(made.version)
}

fn shown(store: &mut Store, name: &str) -> bool {
    store.read().expect("read").resolve(Ticket::CODE, name, LOCAL).expect("resolve").is_some()
}

// Behaviour: while a write waits for the disk, it is not reported done and no reader sees it, and
// nobody is told of it otherwise: a write it refuses, and a read made with the turn to write, wait
// too. Once it is on disk each sees it.
#[test]
fn a_write_waiting_for_the_disk_is_told_to_nobody() {
    let handle = StoreHandle::new(store());
    let (tell, told) = mpsc::channel();
    let (began, begun) = mpsc::channel();
    std::thread::scope(|scope| {
        let handle = &handle;
        handle.reader().expect("reader").between_commits(|| {
            let done = tell.clone();
            scope.spawn(move || {
                make(handle, "one", || began.send(()).expect("begun")).expect("made");
                done.send(("the write", shown(&mut handle.reader().expect("reader"), "one"))).expect("told");
            });
            // The next to take the turn takes it once the write is queued.
            begun.recv().expect("the write begins");
            let refused = tell.clone();
            scope.spawn(move || {
                make(handle, "one", || ()).expect_err("it is made already");
                refused.send(("the refused write", shown(&mut handle.reader().expect("reader"), "one"))).expect("told");
            });
            let read = tell.clone();
            scope.spawn(move || {
                read.send(("the read", shown(&mut handle.lock().expect("lock"), "one"))).expect("told");
            });
            assert_eq!(told.recv_timeout(Duration::from_millis(200)), Err(mpsc::RecvTimeoutError::Timeout));
            assert!(!shown(&mut handle.reader().expect("reader"), "one"), "a reader does not wait, and is not shown it");
        });
        for _ in 0..3 {
            let (who, shown) = told.recv_timeout(Duration::from_secs(30)).expect("told once it is on disk");
            assert!(shown, "{who} was told, and cannot read it");
        }
    });
}

// Behaviour: writes that reach the disk together are shown in their order: each is shown to its
// writer once it is reported done, and what readers see never goes back.
#[test]
fn writes_flushed_together_are_shown_in_order() {
    let handle = StoreHandle::new(store());
    for round in 0..20 {
        std::thread::scope(|scope| {
            let handle = &handle;
            let (began, begun) = mpsc::channel();
            handle.reader().expect("reader").between_commits(|| {
                for writer in 0..8 {
                    let began = began.clone();
                    scope.spawn(move || {
                        let version = make(handle, &format!("{round}-{writer}"), || began.send(()).expect("begun")).expect("made");
                        for _ in 0..50 {
                            let through = handle.reader().expect("reader").read().expect("read").last_sequence(LOCAL).expect("position");
                            assert!(through >= version, "a write at {version} was reported done, and readers are at {through}");
                        }
                    });
                }
                (0..8).for_each(|_| begun.recv().expect("each write begins"));
            });
        });
    }
}

// Behaviour: a write the disk refuses is not kept, nor is one decided on it while it waited: both
// are told so and no reader sees either. The next write carries on from the last one kept, and a
// restart holds that.
#[test]
fn a_write_the_disk_refuses_takes_those_decided_on_it_with_it() {
    let handle = StoreHandle::new(store());
    let kept = make(&handle, "kept", || ()).expect("made");
    let file = handle.reader().expect("reader").file().to_owned();
    let disk = Connection::open(file).expect("the store's file");
    disk.execute_batch("CREATE TRIGGER refuse BEFORE INSERT ON entry WHEN NEW.name = 'refused' BEGIN SELECT RAISE(ABORT, 'full'); END")
        .expect("the disk refuses");
    std::thread::scope(|scope| {
        let handle = &handle;
        let (began, begun) = mpsc::channel();
        let (first, second) = handle.reader().expect("reader").between_commits(|| {
            let first = scope.spawn(move || make(handle, "refused", || began.send(()).expect("begun")));
            begun.recv().expect("the first begins");
            let (began, begun) = mpsc::channel();
            let second = scope.spawn(move || make(handle, "behind it", || began.send(()).expect("begun")));
            begun.recv().expect("the second begins");
            (first, second)
        });
        first.join().expect("the first").expect_err("the disk refused it");
        second.join().expect("the second").expect_err("what it was decided on is not kept");
    });
    let mut reader = handle.reader().expect("reader");
    assert!(shown(&mut reader, "kept") && !shown(&mut reader, "refused") && !shown(&mut reader, "behind it"));
    drop(reader);
    disk.execute_batch("DROP TRIGGER refuse").expect("the disk takes writes");
    assert_eq!(make(&handle, "behind it", || ()).expect("made now"), kept + 2, "the next change and its entry");
    let mut reader = handle.reader().expect("reader");
    assert!(shown(&mut reader, "behind it") && !shown(&mut reader, "refused"));
    assert!(reader.replayed().expect("replayed").iter().all(|log| log.differ.is_empty()), "the log holds the same");
}

// Behaviour: a moment reads the store as of the last commit before it was taken: what is written or
// deleted later moves none of its reads, by name, by prefix, through an index or in place, and its
// documents still read.
#[test]
fn a_moment_is_moved_by_no_later_write() {
    let handle = StoreHandle::new(store());
    let inbox = addr("inbox");
    let kind = Resource::<Message>::CODE;
    let write = |act: &dyn Fn(&mut Write<'_>)| {
        let mut store = handle.lock().expect("lock");
        let mut write = store.write().expect("write");
        act(&mut write);
        write.commit().expect("commit");
    };
    write(&|write| {
        write.insert("m1", &message::sample_in(inbox.clone()), &origin()).expect("insert");
    });
    let before = handle.moment();
    write(&|write| {
        write.insert("m2", &message::sample_in(inbox.clone()), &origin()).expect("insert");
        let id = write.resolve(kind, "m1", LOCAL).expect("resolve").expect("held");
        let held = write.load::<Resource<Message>>(id).expect("load").expect("held");
        write.delete::<Resource<Message>>(held.stamp(), &origin()).expect("delete");
    });
    for (moment, name, other) in [(&before, "m1", "m2"), (&handle.moment(), "m2", "m1")] {
        let packed = moment.packed(kind, name, LOCAL).expect("held");
        assert_eq!(packed.name(), name);
        assert!(moment.packed(kind, other, LOCAL).is_none());
        assert_eq!(moment.prefixed(kind, "m", LOCAL).map(|(name, _)| name).collect::<Vec<_>>(), [name]);
        let query = MessageSpec::by_inbox(&inbox, &MessageLabel::Pending);
        let selected = moment.selected(&query, None).expect("the index");
        assert_eq!(selected.iter().map(|(record, _)| record.name).collect::<Vec<_>>(), [name]);
        let read = moment.in_place();
        let record = read.get::<MessageSpec>(name, LOCAL).expect("it reads").expect("held");
        let body = read.document(record.get(MessageSpec::BODY).expect("it reads")).expect("the log reads");
        assert!(body.is_some(), "{name}'s body reads");
        assert_eq!(moment.rows(&packed).expect("the log reads").objects.len(), 1);
        assert!(moment.selected(&query, Some("elsewhere")).expect("the index").is_empty());
    }
    let written = before.packed(kind, "m1", LOCAL).expect("held").version();
    assert!(handle.moment().written(kind, "m1", LOCAL).expect("it was deleted, not expunged").1 > written);
}
