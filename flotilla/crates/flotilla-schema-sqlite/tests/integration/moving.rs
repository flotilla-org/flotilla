//! A host's store moved from the kind tables to the engine log on its first start (#5081): what
//! crosses, what refuses, and a start killed at any step.

use std::{collections::BTreeMap, fs, path::PathBuf};

use flotilla_schema::{engine::Entry, Cause, ChangeItem, Identity, NewChange, Timestamp};
use flotilla_schema_sqlite::{
    moving::{copy, settle, MoveError, MoveStep, Moved, KEPT_SUFFIX},
    stream::{self, Follower},
    Store, StoreError,
};
use hegel::{generators as gs, TestCase};
use rusqlite::Connection;

use crate::fixtures::{message, origin, registry, write_kind_tables, Fixture, Message, Pick, Resource, Ticket};

const HOME: &str = "alpha";
const PEER: &str = "beta";

/// A state directory, by the names of the files a move reads and leaves in it.
struct Host(tempfile::TempDir);

impl Host {
    fn new() -> Host {
        Host(tempfile::tempdir().expect("directory"))
    }

    fn old(&self) -> PathBuf {
        self.0.path().join("decided.sqlite")
    }

    fn new_log(&self) -> PathBuf {
        self.0.path().join("engine.sqlite")
    }

    fn kept(&self) -> PathBuf {
        self.0.path().join(format!("decided.sqlite{KEPT_SUFFIX}"))
    }

    /// Every file here and its bytes.
    fn files(&self) -> BTreeMap<String, Vec<u8>> {
        let read = |entry: fs::DirEntry| (entry.file_name().to_string_lossy().into_owned(), fs::read(entry.path()).expect("file"));
        fs::read_dir(self.0.path()).expect("directory").map(|entry| read(entry.expect("entry"))).collect()
    }

    /// The files here as a kill at this moment leaves them, on another host's disk.
    fn killed(&self) -> Host {
        let copy = Host::new();
        for (name, bytes) in self.files() {
            fs::write(copy.0.path().join(name), bytes).expect("copied");
        }
        copy
    }

    fn settle(&self) -> Result<Option<Moved>, MoveError> {
        self.settle_with(u64::MAX, &mut |_| {})
    }

    fn settle_with(&self, room: u64, told: &mut dyn FnMut(MoveStep)) -> Result<Option<Moved>, MoveError> {
        settle(&self.old(), &self.new_log(), &registry(), &|_| Ok(room), &mut |step| told(step))
    }

    fn open(&self) -> Store {
        Store::open(&self.new_log(), HOME, registry()).expect("the log opens")
    }
}

/// Everything `store` holds: each home's position and when it was last heard, each record and
/// deleted name as a full copy sends it, and every entry.
#[derive(Debug, PartialEq)]
struct Held {
    homes: BTreeMap<String, (u64, Option<Timestamp>)>,
    records: Vec<String>,
    entries: Vec<Entry>,
}

/// Checks that `store` holds exactly `before`, naming what it does not.
fn assert_held(store: &mut Store, before: &Held, when: &str) {
    let after = held(store);
    assert_eq!(after.homes, before.homes, "{when}");
    for (one, other, side) in [(&after, before, "only after the move"), (before, &after, "only before it")] {
        let records: Vec<_> = one.records.iter().filter(|record| !other.records.contains(record)).collect();
        assert!(records.is_empty(), "{when}, {side}: {records:#?}");
        let entries: Vec<_> = one.entries.iter().filter(|entry| !other.entries.contains(entry)).collect();
        assert!(entries.is_empty(), "{when}, {side}: {entries:#?}");
    }
    assert_eq!(&after, before, "{when}: the order of the entries");
}

fn held(store: &mut Store) -> Held {
    let mut held = Held { homes: BTreeMap::new(), records: Vec::new(), entries: Vec::new() };
    for home in store.held_homes() {
        let mut read = store.read().expect("read");
        let heard = (home != HOME).then(|| read.watermark(&home).expect("watermark").applied_through);
        held.homes.insert(home.clone(), (read.last_sequence(&home).expect("position"), heard));
        for set in registry().iter() {
            for id in read.identity_page(&home, set.code, None, 1_000).expect("page") {
                let identity = read.identity(id).expect("identity");
                let mut snapshot = read.load_snapshot(id).expect("snapshot");
                // A record's cause is kept as who wrote it, when and from what. Where the change
                // itself is not held, as for one that came with a full copy, its number is not known.
                if let Some(cause) = snapshot.as_mut().and_then(|snapshot| snapshot.cause.as_mut()).filter(|_| home != HOME) {
                    cause.seq = 0;
                }
                held.records.push(format!("{identity:?}: {snapshot:?}"));
            }
        }
        let mut events = read.changes_since(&home, 0, 1_000).expect("entries");
        // The old store dropped an expunged record's entries at once; the log keeps them until its
        // snapshots are past the expunge.
        let expunges = events.iter().filter(|event| event.cause == Cause::Expunge).map(|event| (event.identity(), event.home_seq));
        let expunged: BTreeMap<Identity, u64> = expunges.collect();
        events.retain(|event| expunged.get(&event.identity()).is_none_or(|last| event.home_seq > *last) || event.cause == Cause::Expunge);
        held.entries.extend(read.changes_of(&events).expect("changes").into_iter().map(Entry::Change));
        held.entries.extend(events.into_iter().map(Entry::Event));
    }
    // A record's number here is the store's own, and says only which it met first.
    held.records.sort();
    held
}

/// Writes a drawn run of creates, spec edits, edges, deletes and expunges of two kinds.
fn busy(tc: &TestCase, store: &mut Store, steps: usize) {
    fn step<K: Fixture>(tc: &TestCase, store: &mut Store, name: &str) {
        let home = store.home().to_owned();
        let mut write = store.write().expect("write");
        let id = write.resolve(K::CODE, name, &home).expect("resolve");
        let current = id.and_then(|id| write.load::<K>(id).expect("load").map(|loaded| (id, loaded)));
        match (current, tc.draw(gs::integers::<u8>().min_value(0).max_value(3))) {
            (None, _) => drop(write.insert(name, &K::generate(tc, Pick::Draw), &origin()).expect("insert")),
            (Some((_, loaded)), 0) => {
                let next = loaded.value.evolve(tc, Pick::Draw);
                write.update(&loaded, &next, &origin()).expect("update");
            }
            (Some((_, loaded)), 1) => {
                if let Some((edge, _)) = loaded.value.edge(tc, Pick::Draw) {
                    {
                        let change = flotilla_schema::NewChange::new("fixture", edge.at());
                        write.apply_edge(loaded.stamp(), edge, &change).expect("edge")
                    };
                }
            }
            (Some((id, loaded)), choice) => {
                write.delete::<K>(loaded.stamp(), &origin()).expect("delete");
                if choice == 3 {
                    write.expunge::<K>(id, &origin()).expect("expunge");
                }
            }
        }
        write.commit().expect("commit");
    }
    for _ in 0..steps {
        let name = tc.draw(gs::sampled_from(vec!["a", "b", "c"]));
        match tc.draw(gs::booleans()) {
            true => step::<Resource<Message>>(tc, store, name),
            false => step::<Ticket>(tc, store, name),
        }
    }
}

/// A host whose earlier store holds its own records and a followed peer's, and what it holds.
fn host(fill: impl Fn(&mut Store)) -> (Host, Held) {
    let mut store = Store::in_memory(HOME, registry()).expect("store");
    fill(&mut store);
    let mut peer = Store::in_memory(PEER, registry()).expect("store");
    fill(&mut peer);
    Follower::new(&mut store)
        .receive(PEER, |sink| stream::serve(&mut peer, None, Timestamp(77), sink).map(|_| ()))
        .expect("the peer's log");
    let host = Host::new();
    write_kind_tables(&store, || Connection::open(host.old()).expect("SQLite"));
    (host, held(&mut store))
}

fn two_messages(store: &mut Store) {
    write_messages(store, ["first", "second"]);
}

fn write_messages(store: &mut Store, names: [&str; 2]) {
    for name in names {
        let mut write = store.write().expect("write");
        write.insert(name, &message::sample_in(crate::fixtures::addr("inbox")), &origin()).expect("insert");
        write.commit().expect("commit");
    }
}

// Behaviour: a first start moves what a host's store holds to the log: every record, deleted name
// and entry of its own home and of one it follows, where each carries on, and when the other was last heard. It
// counts them, leaves the old store beside, whole, and the next start has nothing to move.
#[hegel::test(test_cases = 25)]
fn a_store_moves_whole(tc: TestCase) {
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(12));
    let (host, before) = host(|store| busy(&tc, store, steps));
    let old = fs::read(host.old()).expect("the old store");
    let moved = host.settle().expect("moves").expect("there was a store to move");
    assert_eq!((&moved.differences, moved.differ), (&Vec::new(), 0));
    assert_held(&mut host.open(), &before, "moved");
    let entries: u64 = moved.logs.iter().map(|log| log.entries + log.changes).sum();
    assert_eq!(entries as usize, before.entries.len());
    assert_eq!(fs::read(host.kept()).expect("the old store, kept"), old);
    assert!(host.settle().expect("starts again").is_none());
    assert_held(&mut host.open(), &before, "moved");
}

// Behaviour: a write after the move takes the position after the last the old store gave, and is
// there after another start.
#[test]
fn writes_carry_on_from_where_the_old_store_was() {
    let (host, before) = host(two_messages);
    host.settle().expect("moves");
    let mut store = host.open();
    let mut write = store.write().expect("write");
    let stamp = write.insert("third", &message::sample_in(crate::fixtures::addr("inbox")), &origin()).expect("insert");
    write.commit().expect("commit");
    // Its change takes the next position, and it the one after.
    assert_eq!(stamp.version, before.homes[HOME].0 + 2);
    drop(store);
    assert!(host.settle().expect("starts again").is_none());
    assert_eq!(host.open().read().expect("read").last_sequence(HOME).expect("position"), stamp.version);
}

// Behaviour (#5840): the change that made a record before the move is still the newest naming what
// it names, by the number it has in the log. Where the log lacks the record's entry its change is
// not known, and none is given rather than a number no change has.
#[test]
fn a_change_made_before_the_move_is_found_by_what_it_names() {
    let named = Identity { kind: <Ticket as flotilla_schema::Kind>::CODE, name: "root".into(), home: HOME.into() };
    let naming = |host: &Host| host.open().read().expect("read").latest_own_change_naming(&named).expect("read");
    let (host, _) = host(|store| {
        let items = vec![ChangeItem::new(named.clone(), Some("r1".into()))];
        let change = NewChange { items, ..origin() };
        let mut write = store.write().expect("write");
        write.insert("first", &message::sample_in(crate::fixtures::addr("inbox")), &change).expect("insert");
        write.commit().expect("commit");
    });
    host.settle().expect("moves");
    let found = naming(&host).expect("the change");
    assert_eq!((found.seq, found.items[0].revision.as_deref()), (1, Some("r1")));
    let log = Connection::open(host.new_log()).expect("SQLite");
    log.execute_batch("DELETE FROM entry WHERE what = 'create' AND log = (SELECT id FROM log WHERE name = 'alpha')").expect("removed");
    drop(log);
    assert_eq!(naming(&host), None);
}

// Behaviour: a start killed after any step of the move loses nothing: whatever it left, the next
// start ends with the same records, whether it makes the log again or carries on.
#[test]
fn a_start_killed_after_any_step_is_finished_by_the_next() {
    let (host, before) = host(two_messages);
    let mut kills = Vec::new();
    host.settle_with(u64::MAX, &mut |step| kills.push((step, host.killed()))).expect("moves");
    let steps: Vec<MoveStep> = kills.iter().map(|(step, _)| *step).collect();
    let all = [MoveStep::Room, MoveStep::Written, MoveStep::Compared, MoveStep::InPlace, MoveStep::Kept, MoveStep::Marked];
    assert_eq!(steps, all);
    for (step, killed) in kills {
        let moved = killed.settle().unwrap_or_else(|error| panic!("killed after {step:?}: {error}"));
        assert_eq!(moved.is_none(), step == MoveStep::Marked, "after {step:?}");
        assert_held(&mut killed.open(), &before, &format!("after {step:?}"));
        assert!(copy(&killed.kept(), &killed.0.path().join("again"), &registry(), &mut |_| {}).is_ok(), "after {step:?}: the old store");
    }
}

// Behaviour: a kill while the new log is being written leaves part of a file, which the next start
// throws away; the old store, which is only read, is moved again.
#[test]
fn a_log_left_half_written_is_made_again() {
    let (host, before) = host(two_messages);
    let mut written = Vec::new();
    let unfinished = host.0.path().join("engine.sqlite.moving");
    host.settle_with(u64::MAX, &mut |step| {
        if step == MoveStep::Written {
            written = fs::read(&unfinished).expect("the unfinished log");
        }
    })
    .expect("moves");
    let (host, _) = self::host(two_messages);
    for length in [0, 100, written.len() / 2, written.len() - 1] {
        let killed = host.killed();
        fs::write(killed.0.path().join("engine.sqlite.moving"), &written[..length]).expect("half");
        fs::write(killed.0.path().join("engine.sqlite.moving-wal"), b"torn").expect("half");
        killed.settle().unwrap_or_else(|error| panic!("{length} bytes: {error}")).expect("moved");
        assert_held(&mut killed.open(), &before, &format!("{length} bytes"));
        assert!(!killed.files().keys().any(|name| name.contains(".moving")), "{:?}", killed.files().keys());
    }
}

// Behaviour: without room for both files beside each other a start refuses, says how much it needs,
// and changes nothing; with exactly that much it moves.
#[test]
fn a_move_without_room_for_both_files_is_refused() {
    let (host, before) = host(two_messages);
    let files = host.files();
    let Err(MoveError::NoRoom { need, available: 0, .. }) = host.settle_with(0, &mut |_| {}) else { panic!("moved with no room") };
    assert!(need > 2 * files["decided.sqlite"].len() as u64, "{need}");
    let refused = host.settle_with(need - 1, &mut |_| {});
    assert!(matches!(refused, Err(MoveError::NoRoom { .. })), "{refused:?}");
    assert_eq!(host.files(), files);
    host.settle_with(need, &mut |_| {}).expect("moves").expect("moved");
    assert_held(&mut host.open(), &before, "moved");
}

// Behaviour: a log that reads back otherwise than the old store stops the start, naming the record and
// not what it holds; the old store is as it was and the bad log is gone.
#[test]
fn a_log_that_reads_back_otherwise_stops_the_start() {
    let tampers = [
        ("DELETE FROM entry WHERE log = 1 AND position = 2", "an entry is missing"),
        ("UPDATE log SET heard_at = 78 WHERE name = 'beta'", "when it was last heard"),
        ("DELETE FROM snapshot_part; DELETE FROM snapshot;", "it has no usable snapshot"),
    ];
    for (tamper, what) in tampers {
        let (host, before) = host(two_messages);
        let files = host.files();
        let unfinished = host.0.path().join("engine.sqlite.moving");
        let result = host.settle_with(u64::MAX, &mut |step| {
            if step == MoveStep::Written {
                Connection::open(&unfinished).expect("SQLite").execute_batch(tamper).expect(tamper);
            }
        });
        let error = result.expect_err(tamper).to_string();
        assert!(error.contains(what) && !error.contains("inbox"), "{tamper}: {error}");
        let old = |files: &BTreeMap<String, Vec<u8>>| files.get("decided.sqlite").cloned();
        assert_eq!(old(&host.files()), old(&files), "{tamper}");
        assert!(!host.new_log().exists(), "{tamper}");
        // Nothing stands in the way of the next start.
        host.settle().expect("moves").expect("moved");
        assert_held(&mut host.open(), &before, "moved");
    }
}

// Behaviour: once a store has moved, the build before finds the marker at its path and refuses it, as
// it refuses any store whose log names no changes, writing nothing.
#[test]
fn the_marker_refuses_the_build_before() {
    let (host, _) = host(two_messages);
    host.settle().expect("moves");
    let marker = fs::read(host.old()).expect("marker");
    let refused = copy(&host.old(), &host.0.path().join("again"), &registry(), &mut |_| {});
    assert!(matches!(refused, Err(MoveError::Store(StoreError::LegacyLogSchema))), "{refused:?}");
    assert_eq!(fs::read(host.old()).expect("marker"), marker);
}

// Behaviour: a host with no store of either sort starts empty, and leaves the marker, so that the
// build before does not begin a second store beside the log.
#[test]
fn a_new_host_leaves_the_marker_too() {
    let host = Host::new();
    assert!(host.settle().expect("starts").is_none());
    assert!(host.old().exists() && !host.kept().exists());
    // Killed here, before the store was opened, it starts again.
    assert!(host.settle().expect("starts again").is_none());
    assert_eq!(held(&mut host.open()).entries, []);
}

// Behaviour: a start refuses rather than guess when the old store is back beside a log written since, and
// when the marker names a log that is not there; it changes neither.
#[test]
fn a_start_refuses_two_stores_and_a_missing_log() {
    let (host, _) = host(two_messages);
    host.settle().expect("moves");
    write_messages(&mut host.open(), ["third", "fourth"]);
    fs::remove_file(host.old()).expect("the marker");
    fs::copy(host.kept(), host.old()).expect("the old store put back");
    let log = |host: &Host| fs::metadata(host.new_log()).expect("the log").len();
    let before = log(&host);
    let refused = host.settle();
    assert!(matches!(refused, Err(MoveError::Both { .. })), "{refused:?}");
    assert_eq!(log(&host), before);

    let (host, _) = self::host(two_messages);
    host.settle().expect("moves");
    fs::rename(host.new_log(), host.0.path().join("elsewhere")).expect("taken away");
    let refused = host.settle();
    assert!(matches!(refused, Err(MoveError::Missing { .. })), "{refused:?}");
}

// Behaviour: a rehearsal, which only copies, leaves the store it reads as it was, says how long each
// step took and what each log brought, and refuses to write over a file.
#[test]
fn a_rehearsal_reads_the_store_and_reports() {
    let (host, before) = host(two_messages);
    let files = host.files();
    let to = Host::new();
    let moved = copy(&host.old(), &to.new_log(), &registry(), &mut |_| {}).expect("copies");
    assert_eq!(host.files(), files);
    assert_eq!(moved.steps.iter().map(|(step, _)| *step).collect::<Vec<_>>(), [MoveStep::Written, MoveStep::Compared]);
    assert_eq!(moved.logs.iter().map(|log| (log.log.as_str(), log.records)).collect::<Vec<_>>(), [(HOME, 2), (PEER, 2)]);
    assert_held(&mut to.open(), &before, "moved");
    assert!(copy(&host.old(), &to.new_log(), &registry(), &mut |_| {}).is_err());
}
