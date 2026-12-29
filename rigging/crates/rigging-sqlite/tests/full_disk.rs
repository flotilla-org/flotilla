//! A disk that fills while a store is open. SQLite's writes are given a budget of bytes for the
//! whole process, so this is one test in a binary of its own.
#![cfg(unix)]

use std::{
    ffi::{c_int, c_void},
    fs, mem,
    path::Path,
    ptr,
    sync::atomic::{AtomicI64, Ordering},
};

use rigging_sqlite::{
    Database, Error, Store,
    file::{File, Options, SharedOptions, look, upgrade_copy},
    params,
};
use rusqlite::ffi;

mod adding;

/// The bytes left on the disk.
static ROOM: AtomicI64 = AtomicI64::new(i64::MAX);

fn take(bytes: usize) -> bool {
    let room = ROOM.fetch_sub(bytes as i64, Ordering::SeqCst) >= bytes as i64;
    if !room {
        ROOM.fetch_add(bytes as i64, Ordering::SeqCst);
        // SAFETY: this thread's own errno.
        #[cfg(target_os = "linux")]
        unsafe {
            *libc::__errno_location() = libc::ENOSPC;
        }
        #[cfg(target_os = "macos")]
        unsafe {
            *libc::__error() = libc::ENOSPC;
        }
    }
    room
}

unsafe extern "C" fn write(file: c_int, bytes: *const c_void, length: usize) -> isize {
    // SAFETY: SQLite's own arguments.
    if take(length) { unsafe { libc::write(file, bytes, length) } } else { -1 }
}

unsafe extern "C" fn pwrite(file: c_int, bytes: *const c_void, length: usize, at: libc::off_t) -> isize {
    // SAFETY: SQLite's own arguments.
    if take(length) { unsafe { libc::pwrite(file, bytes, length, at) } } else { -1 }
}

/// Has SQLite write through the two above.
fn limit_the_disk() {
    type Call = ffi::sqlite3_syscall_ptr;
    // SAFETY: SQLite calls each as the function it replaces, whose signature it has.
    unsafe {
        assert_eq!(ffi::sqlite3_initialize(), ffi::SQLITE_OK);
        let system = ffi::sqlite3_vfs_find(ptr::null());
        let set = (*system).xSetSystemCall.expect("system calls");
        let write = mem::transmute::<unsafe extern "C" fn(c_int, *const c_void, usize) -> isize, Call>(write);
        let pwrite = mem::transmute::<unsafe extern "C" fn(c_int, *const c_void, usize, libc::off_t) -> isize, Call>(pwrite);
        assert_eq!(set(system, c"write".as_ptr(), write), ffi::SQLITE_OK);
        assert_eq!(set(system, c"pwrite".as_ptr(), pwrite), ffi::SQLITE_OK);
    }
}

const NOTES: Store = Store {
    name: "notes",
    version: 1,
    prepare: |write, _| write.script("CREATE TABLE note (n INTEGER PRIMARY KEY, text TEXT NOT NULL) STRICT;"),
    unmarked: None,
};

fn add(db: &File, n: i64, length: usize) -> Result<u64, Error> {
    db.write(|write| write.execute("INSERT INTO note VALUES (?1, ?2)", params![n, "x".repeat(length)]))
}

fn notes(db: &File) -> Vec<i64> {
    db.read(|read| read.query("SELECT n FROM note ORDER BY n", &[], |row| row.get::<i64>(0))).expect("a read carries on")
}

#[test]
fn a_full_disk_never_loses_what_was_reported_written() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("notes.sqlite");
    limit_the_disk();
    let db = File::open(&path, &NOTES, Options::default()).expect("open");
    let mut reported = Vec::new();
    let mut next = 0..;
    for room in [100_000, 3_000, 40_000] {
        ROOM.store(room, Ordering::SeqCst);
        let error = loop {
            let n = next.next().expect("a number");
            match add(&db, n, 2_000) {
                Ok(_) => reported.push(n),
                Err(error) => break error,
            }
        };
        assert!(matches!(error, Error::Full(_)), "{error}");
        assert_eq!(notes(&db), reported);

        // More than SQLite holds in memory, so that it fails before the commit and undoes the
        // transaction itself, and a function that takes no notice.
        ROOM.store(0, Ordering::SeqCst);
        let ignored = db.write(|write| {
            let _ = write.execute("INSERT INTO note VALUES (-1, ?1)", params!["x".repeat(20_000_000)]);
            let _ = write.execute("INSERT INTO note VALUES (-2, 'after')", &[]);
            Ok::<_, Error>(())
        });
        assert!(matches!(ignored, Err(Error::Full(_))), "{ignored:?}");
        assert_eq!(notes(&db), reported);

        ROOM.store(i64::MAX, Ordering::SeqCst);
        let n = next.next().expect("a number");
        add(&db, n, 10).expect("a write once there is room");
        reported.push(n);
    }
    drop(db);

    // No room for the copy is no upgrade.
    let later = Store { version: 2, prepare: |write, _| write.script("DELETE FROM note"), ..NOTES };
    ROOM.store(20_000, Ordering::SeqCst);
    let refused = File::open(&path, &later, Options::default()).expect_err("no room");
    ROOM.store(i64::MAX, Ordering::SeqCst);
    assert!(matches!(refused, Error::NoRoomToUpgrade { from: 1, to: 2, .. }), "{refused}");
    assert!(!upgrade_copy(&path).exists());
    assert_eq!(fs::read_dir(directory.path()).expect("list").count(), 1, "nothing half-copied");
    let db = File::open(&path, &NOTES, Options::default()).expect("open");
    assert_eq!(notes(&db), reported);
    assert!(look(&path).expect("look").problems.is_empty());

    a_shared_writer_answers_each_job_with_what_the_disk_took(&directory.path().join("numbers.sqlite"));
}

/// Jobs that share a commit the disk has no room for are all refused, and the writer goes on.
fn a_shared_writer_answers_each_job_with_what_the_disk_took(path: &Path) {
    let (store, published) = adding::open(path, SharedOptions::default());
    let held = |numbers: &[i64]| {
        let read = store.readers().read(|read| read.query("SELECT n FROM number ORDER BY n", &[], |row| row.get::<i64>(0)));
        assert_eq!(read.expect("a read carries on"), numbers);
        assert_eq!(*published.lock().expect("sum"), numbers.iter().sum::<i64>());
    };
    assert_eq!(adding::send(&store, 1).recv().expect("answer"), Ok(1));
    ROOM.store(0, Ordering::SeqCst);
    let waiting = store.hold();
    let answers: Vec<_> = (2..10).map(|n| adding::send(&store, n)).collect();
    drop(waiting);
    for answer in answers {
        answer.recv().expect("answer").expect_err("no room");
    }
    held(&[1]);
    assert_eq!(store.queued(), 0);
    ROOM.store(i64::MAX, Ordering::SeqCst);
    assert_eq!(adding::send(&store, 5).recv().expect("answer"), Ok(6));
    held(&[1, 5]);
}
