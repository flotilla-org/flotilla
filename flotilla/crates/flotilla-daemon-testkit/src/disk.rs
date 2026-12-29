//! A test daemon's files as its process's death leaves them, and the check every
//! [`TestDaemon`](crate::daemon::TestDaemon) ends with: its store, opened again, reads as it did.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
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
pub(crate) struct Disk(TestDir);

/// The dummy fleet's own file, which no daemon writes: the fleet runs on when a daemon dies.
fn is_the_fleets(name: &std::ffi::OsStr) -> bool {
    name == STATE_FILE
}

/// SQLite's shared-memory index, which a process's end leaves meaningless: the next to open the
/// store builds it from the write-ahead log.
fn is_shared_memory(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| name.strip_prefix(ENGINE_STORE) == Some("-shm"))
}

/// Copies `from`'s files into `to`, directories and links too; sockets end with their process.
fn copy_tree(from: &Path, to: &Path, leaving: &dyn Fn(&std::ffi::OsStr) -> bool) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (name, kind) = (entry.file_name(), entry.file_type()?);
        if leaving(&name) {
            continue;
        }
        let (source, target) = (entry.path(), to.join(&name));
        if kind.is_dir() {
            copy_tree(&source, &target, leaving)?;
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(&source)?, &target)?;
        } else if kind.is_file() {
            // Keeps the file's mode, as a private key file's reader checks it.
            std::fs::copy(&source, &target)?;
        }
    }
    let mode = std::fs::metadata(from)?.permissions();
    std::fs::set_permissions(to, mode)
}

impl Disk {
    /// The files under `config` now, `service`'s store among them. Called on the runtime's
    /// thread, it is one moment for the daemon's async work too, none of which runs meanwhile.
    pub(crate) fn copy(service: &Service, config: &Path) -> Self {
        let copy = TestDir::new().expect("a directory for the copy");
        let leaving = |name: &std::ffi::OsStr| is_the_fleets(name) || is_shared_memory(name);
        service
            .with_reader(|store| Ok(store.between_commits(|| copy_tree(config, copy.path(), &leaving))))
            .expect("the store")
            .unwrap_or_else(|error| panic!("copy {}: {error}", config.display()));
        Self(copy)
    }

    /// Makes `config` hold this copy and nothing written there since, but the fleet's own file.
    /// Whatever wrote there must have ended.
    pub(crate) fn put_back(self, config: &Path) {
        let replace = || -> std::io::Result<()> {
            for entry in std::fs::read_dir(config)? {
                let entry = entry?;
                if is_the_fleets(&entry.file_name()) {
                    continue;
                }
                if entry.file_type()?.is_dir() {
                    std::fs::remove_dir_all(entry.path())?;
                } else {
                    std::fs::remove_file(entry.path())?;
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
