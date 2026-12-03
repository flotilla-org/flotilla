//! A timed store handle reports each hold: as a write when it began a write transaction, as a
//! read otherwise, with its lock's wait when another hold had the store, and named for the caller
//! that held it. A file's store reads on read-only connections, which wait for no write.

use std::{
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};

use flotilla_schema::reads::{within, CallerReads, UNATTRIBUTED};
use flotilla_schema::{KindRegistry, NewChange, Timestamp};
use flotilla_schema_sqlite::{stream::Service, Hold, StoreHandle};

use crate::fixtures::store;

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

// The handle times real lock holds, so the hold is a real thread's real sleep.
#[test]
fn a_hold_behind_another_reports_its_wait() {
    let (handle, holds) = timed();
    let (taken, waiting) = mpsc::channel();
    let holder = {
        let handle = Arc::clone(&handle);
        std::thread::spawn(move || {
            let held = handle.lock().expect("lock");
            taken.send(()).expect("taken");
            std::thread::sleep(Duration::from_millis(20));
            drop(held);
        })
    };
    waiting.recv().expect("the holder has the store");
    drop(handle.lock().expect("lock"));
    holder.join().expect("holder");
    let holds = holds.lock().expect("holds");
    assert_eq!(holds.len(), 2);
    assert!(holds[0].held >= Duration::from_millis(20), "{holds:?}");
    assert!(holds[1].wait > Duration::ZERO, "the second hold waited for the first: {holds:?}");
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
