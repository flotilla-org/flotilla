//! A store many threads write at once.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

use rigging_sqlite::{
    Error, Read, Store,
    file::{File, Options, Readers, SharedOptions, WalPolicy},
};

use crate::adding::{NUMBERS, open, send};

mod adding;

fn numbers(read: &Read<'_>) -> Result<Vec<i64>, Error> {
    read.query("SELECT n FROM number ORDER BY n", &[], |row| row.get(0))
}

fn place() -> (tempfile::TempDir, PathBuf) {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("store").join("numbers.sqlite");
    (directory, path)
}

#[test]
fn waiting_jobs_share_a_commit_and_a_failed_one_leaves_the_rest() {
    let (_directory, path) = place();
    let (store, published) = open(&path, SharedOptions::default());
    let held = store.hold();
    // The writer may have taken the first job by itself before it met the hold.
    let answers: Vec<_> = [1, 2, -5, 2, 3].into_iter().map(|n| send(&store, n)).collect();
    assert_eq!(store.queued(), 5);
    assert!(store.readers().read(numbers).expect("read").is_empty(), "a read does not wait for the writer");
    drop(held);
    let answers: Vec<_> = answers.into_iter().map(|answer| answer.recv().expect("answer")).collect();
    assert_eq!(answers[0..2], [Ok(1), Ok(3)]);
    assert_eq!(answers[2], Err("negative".into()));
    assert!(answers[3].as_ref().is_err_and(|error| error.contains("UNIQUE")), "{answers:?}");
    assert_eq!(answers[4], Ok(6), "the state is what it was before a job that failed");
    let reading = store.reading();
    assert!(reading.commits <= 2 && (reading.jobs, reading.failed) == (5, 2), "{reading:?}");
    assert_eq!((store.queued(), *published.lock().expect("sum")), (0, 6));
    assert_eq!(store.readers().read(numbers).expect("read"), [1, 2, 3]);

    store.close().expect("close");
    assert!(store.send((4, mpsc::channel().0)).is_err());
    let (store, _) = open(&path, SharedOptions::default());
    assert_eq!(send(&store, 4).recv().expect("answer"), Ok(10), "it starts from what it finds");
}

#[test]
fn threads_writing_at_once_all_have_their_answers() {
    let (_directory, path) = place();
    let (store, published) = open(&path, SharedOptions { group: 16, ..SharedOptions::default() });
    thread::scope(|scope| {
        for writer in 0..8 {
            let store = &store;
            scope.spawn(move || {
                for n in 0..50 {
                    send(store, writer * 100 + n).recv().expect("answer").expect("written");
                }
            });
        }
    });
    let written = store.readers().read(numbers).expect("read");
    assert_eq!((written.len(), written.iter().sum::<i64>()), (400, *published.lock().expect("sum")));
    assert!(store.reading().commits < 400, "{:?}", store.reading());
}

#[test]
fn a_reader_holds_checkpoints_back_only_while_it_reads() {
    let (_directory, path) = place();
    let wal = WalPolicy { checkpoint_pages: 4, ..WalPolicy::default() };
    let (store, _) = open(&path, SharedOptions { wal, ..SharedOptions::default() });
    let write = |numbers: std::ops::Range<i64>| {
        for n in numbers {
            send(&store, n).recv().expect("answer").expect("written");
        }
    };
    let held_back = store.readers().read(|read| {
        assert!(numbers(read)?.is_empty());
        write(0..20);
        assert!(numbers(read)?.is_empty(), "one moment for the whole read");
        Ok::<_, Error>(store.checkpoints().reading())
    });
    assert!(held_back.expect("read").starved > 0);
    let before = store.checkpoints().reading().complete;
    write(20..40);
    let after = store.checkpoints().reading();
    assert!(after.complete > before && after.uncheckpointed == 0, "{after:?}");
}

#[test]
fn a_bulk_commit_is_checkpointed_beside_the_writer_and_a_hold_waits_for_it() {
    let (_directory, path) = place();
    let wal = WalPolicy { checkpoint_pages: 1, ..WalPolicy::default() };
    let (store, _) = open(&path, SharedOptions { wal, ..SharedOptions::default() });
    for n in 0..20 {
        let before = store.checkpoints().reading().complete;
        send(&store, n).recv().expect("answer").expect("written");
        let _held = store.hold();
        let after = store.checkpoints().reading();
        assert!(after.complete == before + 1 && after.uncheckpointed == 0, "{after:?}");
    }
    store.close().expect("close");
    let conn = rusqlite::Connection::open(&path).expect("the file");
    let kept: i64 = conn.query_row("SELECT count(*) FROM number", [], |row| row.get(0)).expect("count");
    assert_eq!(kept, 20);
}

#[test]
fn a_store_is_inspected_while_it_is_written_and_nothing_is_made_where_there_is_none() {
    let (_directory, path) = place();
    assert!(Readers::inspect(&path, &NUMBERS, Options::default()).is_err());
    assert!(!path.exists());
    let (store, _) = open(&path, SharedOptions::default());
    send(&store, 1).recv().expect("answer").expect("written");
    let inspected = Readers::inspect(&path, &NUMBERS, Options::default()).expect("inspect");
    send(&store, 2).recv().expect("answer").expect("written");
    assert_eq!(inspected.read(numbers).expect("read"), [1, 2]);
    let wrote = inspected.read(|read| read.query("DELETE FROM number RETURNING n", &[], |row| row.get::<i64>(0)));
    assert!(matches!(wrote, Err(Error::ReadOnly(_))));
    let later = Store { version: 0, ..NUMBERS };
    assert!(matches!(Readers::inspect(&path, &later, Options::default()), Err(Error::Later { .. })));
}

#[cfg(unix)]
#[test]
fn a_directory_of_other_programs_files_is_left_as_it_is() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
    let (_directory, path) = place();
    let directory = path.parent().expect("directory");
    fs::create_dir(directory).expect("directory");
    fs::set_permissions(directory, fs::Permissions::from_mode(0o755)).expect("permissions");
    let options = Options { private_directory: false, ..Options::default() };
    drop(File::open(&path, &NUMBERS, options).expect("open"));
    assert_eq!((mode(directory), mode(&path)), (0o755, 0o600));
}
