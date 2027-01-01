//! A test daemon's files as its process's death leaves them, and the check every
//! [`TestDaemon`](crate::daemon::TestDaemon) ends with: its store, opened again, reads as it did.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use flotilla_core::in_process::{
    decided::{self, EARLIER_ENGINE_STORE, ENGINE_STORE},
    EngineIdentity, InProcessDaemon,
};
use flotilla_dummy_fleet::STATE_FILE;
use flotilla_engine_store::store::{Store, StoreError};
use flotilla_engine_store::stream::Service;
use flotilla_engine_store::views::Views;
use flotilla_resources::SystemClock;
use flotilla_schema::{read::HeldRecord, CreatedAt, RecordName};
use flotilla_test_support::TestDir;

/// A copy of a daemon's files as they were at one moment: its whole configuration and state
/// directory, or its store alone.
///
/// It is taken between two commits of the store's log, whose one writer waits meanwhile. So the
/// database and its write-ahead log are copied at one moment of the store: each commit is in the
/// copy whole or not at all, and one whose caller has been told it is done is in it, since the
/// caller is told after the commit. A write queued and not yet committed is lost, as a death loses it.
pub(crate) struct Disk(TestDir);

/// The dummy fleet's own file, which no daemon writes: the fleet runs on when a daemon dies.
fn is_the_fleets(name: &OsStr) -> bool {
    name == STATE_FILE
}

/// SQLite's shared-memory index, which a process's end leaves meaningless: the next to open the
/// store builds it from the write-ahead log.
fn is_shared_memory(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| name.strip_prefix(ENGINE_STORE) == Some("-shm"))
}

/// A file written beside the one it is to become, and moved into place once whole: `write_atomic`'s
/// and the blob store's. A blocking thread does that while the directory is copied, so one listed
/// may be gone (#6016). Without it the copy is of a death before that write was done, which nobody
/// has been told of: whoever waits for it is on the runtime's thread, or would commit it to the store.
fn is_unfinished(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| name.starts_with('.') && name.ends_with(".tmp"))
}

/// What a copy of everything a daemon has on disk leaves out.
fn is_left_out(name: &OsStr) -> bool {
    is_the_fleets(name) || is_shared_memory(name) || is_unfinished(name)
}

/// The store's own files: its database and write-ahead log, and the marker beside them that a
/// starting daemon looks for. Only the store's writer changes them once a daemon has started.
fn is_the_stores(name: &OsStr) -> bool {
    !is_shared_memory(name)
        && name.to_str().is_some_and(|name| [ENGINE_STORE, EARLIER_ENGINE_STORE].iter().any(|store| name.starts_with(store)))
}

/// `result`, whose error names the file it is about.
fn at<T>(path: &Path, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

/// Copies `from`'s files into `to`, directories and links too; sockets end with their process.
fn copy_tree(from: &Path, to: &Path, leaving: &dyn Fn(&OsStr) -> bool) -> io::Result<()> {
    at(to, std::fs::create_dir_all(to))?;
    for entry in at(from, std::fs::read_dir(from))? {
        let entry = at(from, entry)?;
        let (name, source) = (entry.file_name(), entry.path());
        if leaving(&name) {
            continue;
        }
        let (kind, target) = (at(&source, entry.file_type())?, to.join(&name));
        if kind.is_dir() {
            copy_tree(&source, &target, leaving)?;
        } else if kind.is_symlink() {
            let link = at(&source, std::fs::read_link(&source))?;
            at(&target, std::os::unix::fs::symlink(link, &target))?;
        } else if kind.is_file() {
            // Keeps the file's mode, as a private key file's reader checks it.
            at(&source, std::fs::copy(&source, &target))?;
        }
    }
    let mode = at(from, std::fs::metadata(from))?.permissions();
    at(to, std::fs::set_permissions(to, mode))
}

impl Disk {
    /// The files under `config` now, `service`'s store among them. Called on the runtime's
    /// thread, it is one moment for the daemon's async work too, none of which runs meanwhile.
    /// A file a blocking thread is still writing is left out. A command the daemon runs is not
    /// held off, and one that removes a file it lists fails it.
    pub(crate) fn copy(service: &Service, config: &Path) -> Self {
        Self::copy_but(service, config, &is_left_out)
    }

    /// `service`'s store under `config` now, and nothing else there: a daemon may be running Git in
    /// its charter cache, whose lock files come and go meanwhile (#5790).
    fn copy_store(service: &Service, config: &Path) -> Self {
        Self::copy_but(service, config, &|name| !is_the_stores(name))
    }

    fn copy_but(service: &Service, config: &Path, leaving: &dyn Fn(&OsStr) -> bool) -> Self {
        let copy = TestDir::new().expect("a directory for the copy");
        service
            .with_reader(|store| Ok(store.between_commits(|| copy_tree(config, copy.path(), leaving))))
            .expect("the store")
            .unwrap_or_else(|error| panic!("copy {}: {error}", config.display()));
        Self(copy)
    }

    /// Makes `config` hold this copy and nothing written there since, but the fleet's own file.
    /// Whatever wrote there must have ended.
    pub(crate) fn put_back(self, config: &Path) {
        let replace = || -> io::Result<()> {
            for entry in at(config, std::fs::read_dir(config))? {
                let entry = at(config, entry)?;
                let path = entry.path();
                if is_the_fleets(&entry.file_name()) {
                    continue;
                }
                if at(&path, entry.file_type())?.is_dir() {
                    at(&path, std::fs::remove_dir_all(&path))?;
                } else {
                    at(&path, std::fs::remove_file(&path))?;
                }
            }
            copy_tree(self.0.path(), config, &|_| false)
        };
        replace().unwrap_or_else(|error| panic!("put back {}: {error}", config.display()));
    }

    pub(crate) fn path(&self) -> &Path {
        self.0.path()
    }
}

/// Every record a daemon holds, of every home, as its reader reads them.
#[derive(PartialEq)]
pub struct Held {
    /// How far each home's log is read.
    pub through: BTreeMap<String, u64>,
    /// Each record, by home, kind and name, written out whole.
    pub records: BTreeMap<(String, String, String), String>,
}

impl Held {
    /// What `service` holds, each home read through the end of its log.
    pub(crate) fn of(service: &Service) -> Self {
        let read = || -> Result<Self, StoreError> {
            let views = Views::of(&service.store())?;
            for home in service.homes() {
                views.bring_up(&home)?;
            }
            let read = views.read()?;
            let mut records = BTreeMap::new();
            for set in views.kinds().iter() {
                let state = read.in_place();
                for held in state.every(set.code, None).filter(|held| !state.unread(held)) {
                    let RecordName { name, home, .. } = held.named();
                    if read.unreadable(set.code, name, home).is_some() {
                        continue;
                    }
                    let (created, rows) = (held.created()?.unwrap_or(CreatedAt(0)), state.rows_of(&held)?);
                    let record = format!("version {} created {created:?}: {rows:?}", held.position());
                    records.insert((home.to_owned(), set.kind.clone(), name.to_owned()), record);
                }
                for unreadable in read.every_unreadable(set.code) {
                    let identity = &unreadable.identity;
                    let record = format!("unreadable, version {}: {:?} {:?}", unreadable.version, unreadable.reason, unreadable.texts);
                    records.insert((identity.home.clone(), set.kind.clone(), identity.name.clone()), record);
                }
            }
            Ok(Self { through: read.watermarks(), records })
        };
        read().unwrap_or_else(|error| panic!("read every record: {error}"))
    }

    /// The records that read otherwise in `other`, or that one of the two lacks, each with both.
    pub fn against(&self, other: &Self) -> Vec<String> {
        let keys: std::collections::BTreeSet<_> = self.records.keys().chain(other.records.keys()).collect();
        let read = |held: &Self, key| held.records.get(key).cloned().unwrap_or_else(|| "absent".to_owned());
        keys.into_iter()
            .filter(|key| self.records.get(key) != other.records.get(key))
            .map(|key| format!("{key:?}\n  one: {}\n  other: {}", read(self, key), read(other, key)))
            .collect()
    }
}

/// Checks, as it is dropped, that a daemon started again over this one's store would read the
/// records this one holds (#5382), and that its snapshots stand for its log (#5081). Every test ends
/// with it, since a `TestDaemon` holds one:
///
/// 1. started over the store as it was left, a daemon reads the records this one holds;
/// 2. the log replayed as far back as it goes, every entry through the same code, gives that state;
/// 3. started once more from a snapshot of every log taken then, a daemon reads the same records.
///
/// A log that goes back to its first entry is replayed from nothing. One that begins from a
/// snapshot (a home followed from a full copy, or a log past an archived record's removed entries)
/// has no entries from before it, so it is replayed from its oldest snapshot kept: with two kept,
/// that checks the newer against the older and the entries between; with one, only what followed it,
/// and what the snapshot itself holds is checked by the first step alone, against the daemon.
///
/// A drop runs on the test's only thread, so nothing the daemon does asynchronously moves on
/// meanwhile: that is the point the daemon stops at. A write already on a blocking thread may still
/// commit, and then both are read again. The copy is opened as a starting daemon opens its store,
/// and no controller is started over it, since one would change what is compared.
pub(crate) struct Ending {
    /// None once the daemon has been stopped or has died, to start again within the test.
    daemon: Option<Arc<InProcessDaemon>>,
    config: PathBuf,
}

impl Ending {
    pub(crate) fn of(daemon: &Arc<InProcessDaemon>, config: PathBuf) -> Self {
        Self { daemon: Some(Arc::clone(daemon)), config }
    }

    /// The test goes on without this daemon: there is nothing to check here.
    pub(crate) fn not_yet(mut self) {
        self.daemon = None;
    }

    /// The second step, and the snapshots the third starts from.
    fn check_snapshots(&self, store: &Store) -> Result<(), StoreError> {
        for log in store.replayed()? {
            assert!(log.differ.is_empty(), "the log of {} replayed from {:?} differs: {}", log.log, log.from, log.differ.join("; "));
        }
        store.snapshot_now().map(drop)
    }

    fn check(&self, daemon: &InProcessDaemon) {
        let service = daemon.decided_store();
        // Only the writes already on blocking threads can still commit, so this ends.
        for _ in 0..100 {
            let held = Held::of(&service);
            let disk = Disk::copy_store(&service, &self.config);
            let identity = || EngineIdentity {
                node_id: daemon.node_id().clone(),
                host_id: daemon.local_host_id().expect("the daemon's host"),
                clock: Arc::new(SystemClock),
            };
            let open = || decided::open(disk.path(), identity()).unwrap_or_else(|error| panic!("open the store again: {error}"));
            let again = open();
            let read = Held::of(&again.service);
            if held.through != read.through {
                // A write committed between the two readings.
                std::thread::yield_now();
                continue;
            }
            let differ = held.against(&read);
            assert!(
                differ.is_empty(),
                "{} records read otherwise once {}'s store is opened again:\n{}",
                differ.len(),
                daemon.host_name(),
                differ.join("\n")
            );
            again.service.with_reader(|store| self.check_snapshots(store)).unwrap_or_else(|error| panic!("check the log: {error}"));
            drop(again);
            let again = open();
            again
                .service
                .with_reader(|store| {
                    let unsnapped: Vec<_> = store.started().iter().filter(|log| log.snapshot.is_none() && log.unknown.is_empty()).collect();
                    assert!(unsnapped.is_empty(), "started from no snapshot: {unsnapped:?}");
                    Ok(())
                })
                .expect("the store");
            let differ = held.against(&Held::of(&again.service));
            assert!(
                differ.is_empty(),
                "{} records read otherwise once {}'s store is opened from its snapshots:\n{}",
                differ.len(),
                daemon.host_name(),
                differ.join("\n")
            );
            return;
        }
        panic!("{}'s store never stood still to be compared", daemon.host_name());
    }
}

impl Drop for Ending {
    fn drop(&mut self) {
        // A test that has failed already says why.
        if let Some(daemon) = self.daemon.take().filter(|_| !std::thread::panicking()) {
            self.check(&daemon);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour (#5790): a daemon's store is copied without the files beside it, which a command
    // the daemon runs may be removing; a copy of everything that meets one names it.
    #[test]
    fn a_store_is_copied_without_the_files_a_command_is_removing() {
        let (from, store, all) = (TestDir::new().expect("tempdir"), TestDir::new().expect("tempdir"), TestDir::new().expect("tempdir"));
        let wal = format!("{ENGINE_STORE}-wal");
        for name in [ENGINE_STORE, &wal, &format!("{ENGINE_STORE}-shm"), EARLIER_ENGINE_STORE] {
            std::fs::write(from.path().join(name), name).expect("write");
        }
        let lock = from.path().join("charter-stores/config.lock");
        std::fs::create_dir(lock.parent().expect("a directory")).expect("directory");
        std::fs::write(&lock, "").expect("write");
        // Goes once listed, as Git's lock does when it is renamed into place.
        let going = |name: &OsStr| {
            if name == "config.lock" {
                std::fs::remove_file(&lock).expect("remove");
            }
            false
        };

        copy_tree(from.path(), store.path(), &|name| going(name) || !is_the_stores(name)).expect("the store's files");
        let mut copied: Vec<_> = std::fs::read_dir(store.path())
            .expect("list")
            .map(|entry| entry.expect("entry").file_name().into_string().expect("name"))
            .collect();
        copied.sort();
        assert_eq!(copied, [EARLIER_ENGINE_STORE, ENGINE_STORE, &wal]);

        let error = copy_tree(from.path(), all.path(), &going).expect_err("a listed file went");
        assert!(error.to_string().starts_with(&format!("{}: ", lock.display())), "{error}");
    }

    // Behaviour (#6016): a file being written is not in the copy, though it takes its place once
    // the directory is listed; the files already in place are.
    #[test]
    fn everything_is_copied_but_a_file_moved_into_place_meanwhile() {
        let (from, to) = (TestDir::new().expect("tempdir"), TestDir::new().expect("tempdir"));
        let blobs = from.path().join("blobs/sha256/28");
        std::fs::create_dir_all(&blobs).expect("directory");
        std::fs::write(blobs.join("whole"), "whole").expect("write");
        // As `write_atomic` and `LocalBlobStore` name theirs.
        for name in [".atomic-MPmLzb.tmp", ".28ab-911c4248.tmp"] {
            std::fs::write(blobs.join(name), "new").expect("write");
        }
        let moving = |name: &OsStr| {
            if is_unfinished(name) {
                std::fs::rename(blobs.join(name), from.path().join("in-place")).expect("move into place");
            }
            is_left_out(name)
        };

        copy_tree(from.path(), to.path(), &moving).expect("the files in place");

        let copied: Vec<_> =
            std::fs::read_dir(to.path().join("blobs/sha256/28")).expect("list").map(|entry| entry.expect("entry").file_name()).collect();
        assert_eq!(copied, ["whole"]);
    }
}
