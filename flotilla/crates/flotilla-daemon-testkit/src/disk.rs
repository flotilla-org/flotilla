//! A test daemon's files as its process's death leaves them, and the check every
//! [`TestDaemon`](crate::daemon::TestDaemon) ends with: its store, opened again, reads as it did.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fmt,
    io::{self, ErrorKind},
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use flotilla_core::in_process::{
    decided::{self, ENGINE_STORE},
    EngineIdentity, InProcessDaemon,
};
use flotilla_dummy_fleet::STATE_FILE;
use flotilla_engine_store::store::{Store, StoreError};
use flotilla_engine_store::stream::Service;
use flotilla_engine_store::views::Views;
use flotilla_resources::SystemClock;
use flotilla_schema::{read::HeldRecord, CreatedAt, RecordName};
use flotilla_test_support::TestDir;

/// A copy of a daemon's configuration and state directory as it was at one moment.
///
/// It is taken between two commits of the store's log, whose one writer waits meanwhile. So the
/// database and its write-ahead log are copied at one moment of the store: each commit is in the
/// copy whole or not at all, and one whose caller has been told it is done is in it, since the
/// caller is told after the commit. A write queued and not yet committed is lost, as a death loses it.
///
/// Nothing holds off the rest of what writes there: a command the daemon runs, such as the `git
/// init` of its charter cache, or a blocking thread. So a copy is kept only if every file stood
/// still while it was made, and is made again from the start otherwise (#5790).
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

/// How long, in real time, the files may go on changing before a copy of them is given up.
const PATIENCE: Duration = Duration::from_secs(20);

/// Why the files could not be copied, and at which.
#[derive(Debug)]
struct Failure {
    path: PathBuf,
    why: Why,
}

#[derive(Debug)]
enum Why {
    /// It came, went or changed meanwhile.
    Moved,
    Io(io::Error),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.why {
            Why::Moved => write!(f, "{} changed meanwhile", self.path.display()),
            Why::Io(error) => write!(f, "{}: {error}", self.path.display()),
        }
    }
}

/// Names the file an operation failed on.
trait At<T> {
    fn at(self, path: &Path) -> Result<T, Failure>;
}

impl<T> At<T> for io::Result<T> {
    fn at(self, path: &Path) -> Result<T, Failure> {
        self.map_err(|error| Failure { path: path.to_owned(), why: Why::Io(error) })
    }
}

/// Copies `from`'s files into `to`, directories and links too; sockets end with their process.
fn copy_tree(from: &Path, to: &Path, leaving: &dyn Fn(&OsStr) -> bool) -> Result<(), Failure> {
    std::fs::create_dir_all(to).at(to)?;
    for entry in std::fs::read_dir(from).at(from)? {
        let entry = entry.at(from)?;
        let (name, source) = (entry.file_name(), entry.path());
        if leaving(&name) {
            continue;
        }
        let (kind, target) = (entry.file_type().at(&source)?, to.join(&name));
        if kind.is_dir() {
            copy_tree(&source, &target, leaving)?;
        } else if kind.is_symlink() {
            let link = std::fs::read_link(&source).at(&source)?;
            std::os::unix::fs::symlink(link, &target).at(&target)?;
        } else if kind.is_file() {
            // Keeps the file's mode, as a private key file's reader checks it.
            std::fs::copy(&source, &target).at(&source)?;
        }
    }
    let mode = std::fs::metadata(from).at(from)?.permissions();
    std::fs::set_permissions(to, mode).at(to)
}

/// What changes about a file when it is written or replaced: its inode, length, and times of
/// modification and change.
type Stamp = (u64, u64, (i64, i64), (i64, i64));

/// Adds the stamp of `path`, and of every file below it, to `stamps`.
fn stamp_tree(path: &Path, leaving: &dyn Fn(&OsStr) -> bool, stamps: &mut BTreeMap<PathBuf, Stamp>) -> Result<(), Failure> {
    let of = std::fs::symlink_metadata(path).at(path)?;
    stamps.insert(path.to_owned(), (of.ino(), of.len(), (of.mtime(), of.mtime_nsec()), (of.ctime(), of.ctime_nsec())));
    if of.is_dir() {
        for entry in std::fs::read_dir(path).at(path)? {
            let entry = entry.at(path)?;
            if !leaving(&entry.file_name()) {
                stamp_tree(&entry.path(), leaving, stamps)?;
            }
        }
    }
    Ok(())
}

/// Copies `from`'s files into `to` as they were at one moment, or says which moved meanwhile.
fn copy_moment(from: &Path, to: &Path, leaving: &dyn Fn(&OsStr) -> bool) -> Result<(), Failure> {
    let stamps = || {
        let mut stamps = BTreeMap::new();
        stamp_tree(from, leaving, &mut stamps).map(|()| stamps)
    };
    let copy = || {
        let before = stamps()?;
        copy_tree(from, to, leaving)?;
        let after = stamps()?;
        let moved = before.keys().chain(after.keys()).find(|path| before.get(*path) != after.get(*path));
        moved.map_or(Ok(()), |path| Err(Failure { path: path.clone(), why: Why::Moved }))
    };
    copy().map_err(|failure| match failure.why {
        // Listed, and gone when it was reached.
        Why::Io(error) if error.kind() == ErrorKind::NotFound && failure.path.starts_with(from) => {
            Failure { path: failure.path, why: Why::Moved }
        }
        why => Failure { path: failure.path, why },
    })
}

/// Makes `copy` until nothing moved meanwhile, for as long as `patience`; another failure is final.
fn until_still<T>(patience: Duration, mut copy: impl FnMut() -> Result<T, Failure>) -> Result<T, Failure> {
    // Real time: what moves the files is outside the test's virtual time.
    let started = Instant::now();
    loop {
        match copy() {
            Err(Failure { why: Why::Moved, .. }) if started.elapsed() < patience => std::thread::sleep(Duration::from_millis(1)),
            done => return done,
        }
    }
}

impl Disk {
    /// The files under `config` now, `service`'s store among them. Called on the runtime's
    /// thread, it is one moment for the daemon's async work too, none of which runs meanwhile.
    pub(crate) fn copy(service: &Service, config: &Path) -> Self {
        let leaving = |name: &OsStr| is_the_fleets(name) || is_shared_memory(name);
        until_still(PATIENCE, || {
            let copy = TestDir::new().expect("a directory for the copy");
            service
                .with_reader(|store| Ok(store.between_commits(|| copy_moment(config, copy.path(), &leaving))))
                .expect("the store")
                .map(|()| Self(copy))
        })
        .unwrap_or_else(|failure| panic!("copy {}: {failure}", config.display()))
    }

    /// Makes `config` hold this copy and nothing written there since, but the fleet's own file.
    /// Whatever wrote there must have ended.
    pub(crate) fn put_back(self, config: &Path) {
        let replace = || -> Result<(), Failure> {
            for entry in std::fs::read_dir(config).at(config)? {
                let entry = entry.at(config)?;
                let path = entry.path();
                if is_the_fleets(&entry.file_name()) {
                    continue;
                }
                if entry.file_type().at(&path)?.is_dir() {
                    std::fs::remove_dir_all(&path).at(&path)?;
                } else {
                    std::fs::remove_file(&path).at(&path)?;
                }
            }
            copy_tree(self.0.path(), config, &|_| false)
        };
        replace().unwrap_or_else(|failure| panic!("put back {}: {failure}", config.display()));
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
            let disk = Disk::copy(&service, &self.config);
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
    use std::cell::Cell;

    use super::*;

    /// A copy of `from`, with `meanwhile` run each time a listing meets `name`, given how many
    /// times it has been met: a copy lists the files, copies them and lists them again.
    fn copy_while(from: &TestDir, name: &str, patience: Duration, meanwhile: impl Fn(u32)) -> Result<TestDir, Failure> {
        let met = Cell::new(0);
        let leaving = |listed: &OsStr| {
            if listed == name {
                met.set(met.get() + 1);
                meanwhile(met.get());
            }
            false
        };
        until_still(patience, || {
            let copy = TestDir::new().expect("a directory for the copy");
            copy_moment(from.path(), copy.path(), &leaving).map(|()| copy)
        })
    }

    fn write(dir: &TestDir, name: &str, contents: &str) {
        std::fs::write(dir.path().join(name), contents).expect("write");
    }

    fn read(dir: &TestDir, name: &str) -> Option<String> {
        std::fs::read_to_string(dir.path().join(name)).ok()
    }

    // Behaviour (#5790): a lock file `git init` renames into place between its listing and its
    // copy leaves a copy of the files as they are after that, not a failure.
    #[test]
    fn a_file_renamed_once_listed_is_copied_under_its_new_name() {
        let from = TestDir::new().expect("tempdir");
        write(&from, "config", "old");
        write(&from, "config.lock", "new");
        let copy = copy_while(&from, "config.lock", PATIENCE, |met| {
            if met == 2 {
                std::fs::rename(from.path().join("config.lock"), from.path().join("config")).expect("rename");
            }
        })
        .expect("a copy");
        assert_eq!((read(&copy, "config").as_deref(), read(&copy, "config.lock")), (Some("new"), None));
    }

    // Behaviour (#5790): files written during a copy are all copied as they were at one moment.
    #[test]
    fn files_written_during_a_copy_are_copied_together() {
        let from = TestDir::new().expect("tempdir");
        for name in ["one", "two"] {
            write(&from, name, "before");
        }
        // Between the copies of the two, whichever is listed first.
        for name in ["one", "two"] {
            let copy = copy_while(&from, name, PATIENCE, |met| {
                if met == 2 {
                    write(&from, "one", &format!("after {name}"));
                    write(&from, "two", &format!("after {name}"));
                }
            })
            .expect("a copy");
            let after = format!("after {name}");
            assert_eq!((read(&copy, "one"), read(&copy, "two")), (Some(after.clone()), Some(after)));
        }
    }

    // Behaviour (#5790): files that never stand still end the copy, naming one that moved.
    #[test]
    fn a_file_that_never_stands_still_is_named() {
        let from = TestDir::new().expect("tempdir");
        write(&from, "busy", "");
        let failure = copy_while(&from, "busy", Duration::from_millis(20), |met| write(&from, "busy", &"x".repeat(met as usize)))
            .err()
            .expect("no copy");
        assert_eq!(failure.to_string(), format!("{} changed meanwhile", from.path().join("busy").display()));
    }
}
