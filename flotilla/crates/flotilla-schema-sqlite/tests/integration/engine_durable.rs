//! The engine's log and state kept together (#5081): starting from a snapshot, falling back to the
//! one before it, snapshots due by log written, shared flushes across writers, and documents.

use std::sync::Arc;

use flotilla_schema::{
    engine::{Batch, Durable, DurableError, DurableOptions, EngineState, Entry, EntryLog, History, LogError, Started, What},
    KindRegistry, Timestamp,
};
use flotilla_schema_sqlite::{MemoryState, SqliteLog, Store};
use flotilla_state_machines::machines::message::{MessageBody, MessageSpec};
use hegel::{generators as gs, TestCase};

use crate::{
    engine_log::{batches, draft_of, TempLog},
    engine_state::{
        apply_all, backends, changes_of, earlier_kinds, entries_of, held, later_kinds, later_log, sqlite_state, written, written_whole,
        HeldKind,
    },
    fixtures::{message, origin, registry, store, Message, Resource, LOCAL},
};

pub(crate) type Engine = Durable<Arc<SqliteLog>, Box<dyn EngineState>>;

pub(crate) fn open(log: Arc<SqliteLog>, state: Box<dyn EngineState>, snapshot_every: u64) -> (Engine, Vec<Started>) {
    try_open(log, state, snapshot_every).expect("open")
}

/// [`open`], its refusal returned.
fn try_open(log: Arc<SqliteLog>, state: Box<dyn EngineState>, snapshot_every: u64) -> Result<(Engine, Vec<Started>), DurableError> {
    let options = DurableOptions { snapshot_every, ..DurableOptions::default() };
    Durable::open(log, state, options, Box::new(|| Timestamp(42)))
}

/// The state applying every one of `entries` gives, as `held` reads it, and its snapshot.
pub(crate) fn full_replay(entries: &[Entry]) -> (Vec<HeldKind>, Vec<flotilla_schema::engine::SnapshotPart>) {
    let mut whole = MemoryState::new(&registry());
    apply_all(&mut whole, entries, &changes_of(entries));
    (held(&mut whole, LOCAL), whole.snapshot(LOCAL).expect("snapshot"))
}

fn state_of(registry: &dyn Fn() -> KindRegistry, which: usize) -> Box<dyn EngineState> {
    backends(registry).remove(which).1
}

// Behaviour: a log written in generated batches, with snapshots taken whenever the amount of log
// written since the last one reaches a generated threshold, restarts (into either backend) from its
// newest snapshot plus the entries after it, into the same state as applying every entry. No more
// than two snapshots are kept.
#[hegel::test]
fn a_restart_from_a_snapshot_gives_the_state_of_every_entry(tc: TestCase) {
    let mut source = written(&tc, 24);
    let entries = entries_of(&mut source, LOCAL);
    let sizes: Vec<usize> = (0..3).map(|_| tc.draw(gs::integers::<usize>().min_value(1).max_value(5))).collect();
    let every = tc.draw(gs::integers::<u64>().min_value(1).max_value(4000));
    let which = tc.draw(gs::integers::<usize>().min_value(0).max_value(1));
    let temp = TempLog::new();
    let mut snapshots = 0;
    {
        let (engine, _) = open(Arc::new(temp.open()), state_of(&registry, which), every);
        for batch in batches(LOCAL, &entries, &sizes) {
            engine.commit(batch).expect("commit");
            for log in engine.snapshots_due() {
                snapshots += usize::from(engine.snapshot(&log).expect("snapshot").is_some());
            }
        }
    }
    let log = Arc::new(temp.open());
    assert!(log.snapshots(LOCAL).expect("snapshots").len() <= 2);
    let (engine, started) = open(Arc::clone(&log), state_of(&registry, 1 - which), every);
    let (expected, expected_snapshot) = full_replay(&entries);
    let mut state = engine.into_state();
    assert_eq!(held(&mut *state, LOCAL), expected);
    assert_eq!(state.snapshot(LOCAL).expect("snapshot"), expected_snapshot);
    if !entries.is_empty() {
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].snapshot.is_some(), snapshots > 0, "{started:?}");
    }
}

/// A log of `entries` committed in threes, with a snapshot after each half.
fn two_snapshots(temp: &TempLog, entries: &[Entry]) -> Vec<u64> {
    let (engine, _) = open(Arc::new(temp.open()), Box::new(MemoryState::new(&registry())), u64::MAX);
    let all = batches(LOCAL, entries, &[3]);
    let half = all.len() / 2;
    let mut taken = Vec::new();
    for (n, batch) in all.into_iter().enumerate() {
        engine.commit(batch).expect("commit");
        if n + 1 == half {
            taken.extend(engine.snapshot(LOCAL).expect("snapshot").map(|info| info.position));
        }
    }
    taken.extend(engine.snapshot(LOCAL).expect("snapshot").map(|info| info.position));
    taken
}

// Behaviour: when the newest snapshot cannot be read (a part damaged or missing), a start reports
// it and uses the one before it with the entries after that, into the same state as applying every
// entry; with neither usable it reports both and applies every entry.
#[hegel::test]
fn a_start_falls_back_to_the_snapshot_before_a_damaged_one(tc: TestCase) {
    let mut source = written(&tc, 30);
    let entries = entries_of(&mut source, LOCAL);
    let temp = TempLog::new();
    let taken = two_snapshots(&temp, &entries);
    if taken.len() < 2 {
        return;
    }
    let (expected, _) = full_replay(&entries);
    let raw = temp.raw();
    let damage = match tc.draw(gs::booleans()) {
        true => "UPDATE snapshot_part SET body = x'00' WHERE position = ?1 AND part = 0",
        false => "DELETE FROM snapshot_part WHERE position = ?1 AND part = 0",
    };
    raw.execute(damage, [taken[1] as i64]).expect("damage the newest");
    let (engine, started) = open(Arc::new(temp.open()), sqlite_state(registry()), u64::MAX);
    assert_eq!(started[0].snapshot, Some(taken[0]), "{started:?}");
    assert_eq!(started[0].refused.iter().map(|(position, _)| *position).collect::<Vec<_>>(), [taken[1]]);
    assert_eq!(held(&mut *engine.into_state(), LOCAL), expected);
    raw.execute(damage, [taken[0] as i64]).expect("damage the older");
    let (engine, started) = open(Arc::new(temp.open()), Box::new(MemoryState::new(&registry())), u64::MAX);
    assert_eq!((started[0].snapshot, started[0].refused.len()), (None, 2), "{started:?}");
    assert_eq!(held(&mut *engine.into_state(), LOCAL), expected);
}

// Behaviour: a snapshot whose stored bytes are not the ones it was drafted from is refused before
// anything older goes: the snapshots before it, and every entry, are still there to start from.
#[test]
fn a_snapshot_stored_wrongly_leaves_the_ones_before_it() {
    let mut source = store();
    for n in 0..9 {
        let mut write = source.write().expect("write");
        write.insert(&format!("m{n}"), &message::sample(), &origin()).expect("insert");
        write.commit().expect("commit");
    }
    let entries = entries_of(&mut source, LOCAL);
    let temp = TempLog::new();
    let taken = two_snapshots(&temp, &entries[..12]);
    assert_eq!(taken.len(), 2);
    let raw = temp.raw();
    let spoil = "CREATE TRIGGER spoil AFTER INSERT ON snapshot_part BEGIN
        UPDATE snapshot_part SET digest = zeroblob(32) WHERE rowid = new.rowid; END";
    raw.execute_batch(spoil).expect("a store that spoils what it is given");
    let (engine, _) = open(Arc::new(temp.open()), Box::new(MemoryState::new(&registry())), u64::MAX);
    engine.commit(rest(&entries, 12)).expect("commit");
    let refused = engine.snapshot(LOCAL);
    assert!(matches!(&refused, Err(DurableError::Log(LogError::Snapshot { .. }))), "{refused:?}");
    let kept: Vec<u64> = engine.log().snapshots(LOCAL).expect("snapshots").iter().map(|info| info.position).collect();
    assert!(taken.iter().all(|position| kept.contains(position)), "{taken:?} are among {kept:?}");
    drop(engine);
    let (engine, started) = open(Arc::new(temp.open()), Box::new(MemoryState::new(&registry())), u64::MAX);
    assert_eq!(started[0].snapshot, Some(taken[1]), "{started:?}");
    assert_eq!(held(&mut *engine.into_state(), LOCAL), full_replay(&entries).0);
}

/// `entries` moved to log `name`.
fn retarget(entries: &[Entry], name: &str) -> Vec<Entry> {
    entries
        .iter()
        .map(|entry| match entry.clone() {
            Entry::Change(mut change) => {
                change.home = name.into();
                Entry::Change(change)
            }
            Entry::Event(mut event) => {
                event.home = name.into();
                Entry::Event(event)
            }
        })
        .collect()
}

// Behaviour: writers committing to several logs at once, their writes landing in shared commits in
// whatever order, each see their log's state applied in its order: every log ends in the state of
// applying its entries. (That waiting writes share one commit is proven deterministically in
// `engine_log`.)
#[hegel::test(test_cases = 20)]
fn writers_on_several_logs_apply_in_order(tc: TestCase) {
    let mut source = written(&tc, 16);
    let entries = entries_of(&mut source, LOCAL);
    if entries.is_empty() {
        return;
    }
    let temp = TempLog::new();
    let log = Arc::new(temp.open());
    let (engine, _) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    let engine = Arc::new(engine);
    let mut threads = Vec::new();
    for n in 0..8 {
        let name = format!("host-{n}");
        let mine = batches(&name, &retarget(&entries, &name), &[1]);
        let engine = Arc::clone(&engine);
        threads.push(std::thread::spawn(move || {
            for batch in mine {
                engine.commit(batch).expect("commit");
            }
        }));
    }
    for thread in threads {
        thread.join().expect("writer");
    }
    let engine = Arc::into_inner(engine).expect("only owner");
    let mut state = engine.into_state();
    for n in 0..8 {
        let name = format!("host-{n}");
        let mine = retarget(&entries, &name);
        let mut alone = MemoryState::new(&registry());
        apply_all(&mut alone, &mine, &changes_of(&mine));
        assert_eq!(state.snapshot(&name).expect("snapshot"), alone.snapshot(&name).expect("snapshot"), "{name}");
    }
}

// Behaviour: documents are collected only when no entry, the state, nor a kept snapshot names
// them: after a log's entries are all committed, nothing is collected; removing the entries of a
// record the state still holds keeps its documents. Once the record is edited to a new body, its
// first body is named only by the older kept snapshot (#5105): collecting keeps it, and with the
// newer snapshot damaged a start from the older one into the SQLite state, which reads documents,
// gives the state of every entry.
#[test]
fn documents_named_by_the_state_or_a_snapshot_are_kept() {
    let mut source = store();
    let mut write = source.write().expect("write");
    let m1 = write.insert("m1", &message::sample().with_spec(body("the first")), &origin()).expect("insert");
    write.commit().expect("commit");
    let entries = entries_of(&mut source, LOCAL);
    let temp = TempLog::new();
    let log = Arc::new(temp.open());
    let (engine, _) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    engine.commit(rest(&entries, 0)).expect("commit");
    let older = engine.snapshot(LOCAL).expect("snapshot").expect("taken").position;
    assert_eq!(engine.collect_documents().expect("collect"), 0);
    assert!(log.remove_record(LOCAL, "ms", "m1").expect("remove") > 0, "the snapshot is past m1");
    assert_eq!(engine.collect_documents().expect("collect"), 0, "the state and its snapshot still name them");
    let named: Vec<_> = entries.iter().flat_map(|entry| entry.documents().map(|(hash, _)| *hash)).collect();
    assert_eq!(log.documents(&named).expect("documents").len(), named.iter().collect::<std::collections::BTreeSet<_>>().len());

    let mut write = source.write().expect("write");
    let current = write.load::<Resource<Message>>(m1.id).expect("load").expect("m1");
    write.update(&current, &current.value.clone().with_spec(body("the second")), &origin()).expect("edit");
    write.commit().expect("commit");
    let all = entries_of(&mut source, LOCAL);
    let (expected, _) = full_replay(&all);
    engine.commit(rest(&all, entries.len())).expect("commit");
    let newer = engine.snapshot(LOCAL).expect("snapshot").expect("taken").position;
    engine.collect_documents().expect("collect");
    assert_eq!(
        log.documents(&named).expect("documents").len(),
        named.iter().collect::<std::collections::BTreeSet<_>>().len(),
        "the older snapshot names them"
    );
    drop(engine);
    temp.raw().execute("UPDATE snapshot SET parts = parts + 1 WHERE position = ?1", [newer as i64]).expect("damage the newer");
    let (engine, started) = open(Arc::clone(&log), sqlite_state(registry()), u64::MAX);
    assert_eq!(started[0].snapshot, Some(older), "{started:?}");
    assert_eq!(held(&mut *engine.into_state(), LOCAL), expected);
}

/// The messages of a log that `remove_record` and the expunge sweep act on: m1 and m2 with bodies
/// of their own (so no document of m1's is also m2's), then m1 deleted and expunged. Returns the
/// source store, the entries before the delete, and all of them.
fn archived_m1() -> (Store, Vec<Entry>, Vec<Entry>) {
    let mut source = store();
    let mut write = source.write().expect("write");
    let m1 = write.insert("m1", &message::sample().with_spec(body("the first")), &origin()).expect("insert");
    write.commit().expect("commit");
    let mut write = source.write().expect("write");
    write.insert("m2", &message::sample().with_spec(body("the second")), &origin()).expect("insert");
    write.commit().expect("commit");
    let before = entries_of(&mut source, LOCAL);
    let mut write = source.write().expect("write");
    write.delete::<Resource<Message>>(m1, &origin()).expect("delete");
    write.commit().expect("commit");
    let deleted = entries_of(&mut source, LOCAL);
    let mut write = source.write().expect("write");
    write.expunge::<Resource<Message>>(m1.id, &origin()).expect("expunge");
    write.commit().expect("commit");
    let entries = whole(&deleted, &entries_of(&mut source, LOCAL));
    (source, before, entries)
}

/// The entries of `earlier` and `later` by position: the log as the engine holds it, where today's
/// store drops an expunged record's entries.
fn whole(earlier: &[Entry], later: &[Entry]) -> Vec<Entry> {
    let mut all: std::collections::BTreeMap<u64, Entry> = earlier.iter().map(|entry| (entry.position(), entry.clone())).collect();
    all.extend(later.iter().map(|entry| (entry.position(), entry.clone())));
    all.into_values().collect()
}

fn body(text: &str) -> MessageSpec {
    MessageSpec { body: MessageBody::text(text).expect("a small body"), ..message::sample_spec() }
}

/// Writes one more message, `name`, to `source`, and returns `entries` with its.
fn one_more(source: &mut Store, entries: &[Entry], name: &str) -> Vec<Entry> {
    let mut write = source.write().expect("write");
    write.insert(name, &message::sample().with_spec(body(name)), &origin()).expect("insert");
    write.commit().expect("commit");
    whole(entries, &entries_of(source, LOCAL))
}

/// The entries of `entries` after the first `from`, as the batch after them.
fn rest(entries: &[Entry], from: usize) -> Batch {
    let expected = entries[..from].last().map_or(1, |entry| entry.position() + 1);
    Batch { log: LOCAL.into(), expected, term: 1, entries: entries[from..].to_vec() }
}

/// Seeds `temp`'s log as a full copy from another host does: the snapshot of `entries` at their
/// last position and the documents they name, and no entry.
fn seed(temp: &TempLog, log: &SqliteLog, entries: &[Entry]) -> u64 {
    let raw = temp.raw();
    for entry in entries {
        for (hash, bytes) in entry.documents() {
            raw.execute("INSERT OR IGNORE INTO document (hash, bytes) VALUES (?1, ?2)", (&hash.0[..], bytes)).expect("document");
        }
    }
    let cut = entries.last().map_or(0, Entry::position);
    log.save_snapshot(LOCAL, cut, Timestamp(1), draft_of(log, &full_replay(entries).1)).expect("seed");
    cut
}

/// The position of record `name`'s expunge.
fn expunged(entries: &[Entry], name: &str) -> Vec<u64> {
    let of = |entry: &&Entry| entry.what() == What::Expunge && entry.record().is_some_and(|(_, record)| record == name);
    entries.iter().filter(of).map(Entry::position).collect()
}

/// The positions of the entries `log` still holds of record `name`.
fn positions_of(log: &SqliteLog, name: &str) -> Vec<u64> {
    log.history(History::of(LOCAL, "ms", name, u32::MAX)).expect("history").iter().map(|logged| logged.position()).collect()
}

// Behaviour (#5105, from #5081's comment): a log begun from a snapshot (a full copy from another
// host, a moved store) keeps its records when another is archived before its next snapshot. The
// removal waits: while the seed snapshot, older than m1's last entry, is kept, `remove_record`
// removes nothing and leaves the floor. Once snapshots past m1 replace the seed, the expunge sweep
// that runs as a snapshot drops older ones removes m1's entries, and every restart gives the
// records of every entry.
#[test]
fn a_log_begun_from_a_snapshot_keeps_its_records_when_another_is_removed() {
    let (mut source, before, entries) = archived_m1();
    let (expected, _) = full_replay(&entries);

    let temp = TempLog::new();
    let log = Arc::new(temp.open());
    let cut = seed(&temp, &log, &before);
    let (engine, started) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    assert_eq!(started[0].snapshot, Some(cut), "{started:?}");
    engine.commit(rest(&entries, before.len())).expect("commit");
    assert_eq!(held(&mut *engine.into_state(), LOCAL), expected, "before the removal");
    let (engine, _) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    assert_eq!(held(&mut *engine.into_state(), LOCAL), expected, "restarted before the removal");
    let floor = log.info(LOCAL).expect("info").expect("a log").floor;
    assert_eq!(log.remove_record(LOCAL, "ms", "m1").expect("remove"), 0, "the seed snapshot is older than m1's last entry");
    assert_eq!(log.info(LOCAL).expect("info").expect("a log").floor, floor, "the floor is left");
    let (engine, _) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    assert_eq!(held(&mut *engine.into_state(), LOCAL), expected, "restarted after the removal held back");

    // A snapshot past m1: the seed is still kept, so m1's entries stay.
    let (engine, _) = open(Arc::clone(&log), sqlite_state(registry()), u64::MAX);
    engine.snapshot(LOCAL).expect("snapshot").expect("taken");
    assert!(!positions_of(&log, "m1").is_empty(), "the seed snapshot still needs them");
    // Another write and its snapshot drop the seed; the sweep removes m1's entries through its expunge.
    let held_before = entries.len();
    let entries = one_more(&mut source, &entries, "m3");
    let (expected, _) = full_replay(&entries);
    engine.commit(rest(&entries, held_before)).expect("commit");
    engine.snapshot(LOCAL).expect("snapshot").expect("taken");
    assert!(log.snapshots(LOCAL).expect("snapshots").iter().all(|snapshot| snapshot.position > cut), "the seed is dropped");
    assert_eq!(positions_of(&log, "m1"), expunged(&entries, "m1"), "every kept snapshot is past m1: only its expunge stays");
    let info = log.info(LOCAL).expect("info").expect("a log");
    assert!(info.floor > cut + 1, "{info:?}");
    drop(engine);
    let (engine, _) = open(Arc::clone(&log), sqlite_state(registry()), u64::MAX);
    assert_eq!(held(&mut *engine.into_state(), LOCAL), expected, "restarted after the removal");
}

// Behaviour (#5105): a removal waits for every kept snapshot, so either can be started from. With
// a snapshot kept at the position just before m1's expunge (its last entry), `remove_record`
// removes nothing, `collect_documents` keeps m1's documents, and with the newer snapshot damaged a
// start uses the older one and the entry after it, m1's expunge. Once two snapshots past m1 are taken, the sweep removes
// m1's entries and the next collection deletes the documents only they and the older snapshot named.
#[test]
fn a_removal_waits_for_every_kept_snapshot() {
    let (mut source, before, entries) = archived_m1();
    let (expected, _) = full_replay(&entries);
    let temp = TempLog::new();
    let log = Arc::new(temp.open());
    let (engine, _) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    let expunge = entries.len() - 1;
    assert_eq!(entries[expunge].what(), What::Expunge);
    engine.commit(rest(&entries[..expunge], 0)).expect("commit");
    let older = engine.snapshot(LOCAL).expect("snapshot").expect("taken").position;
    assert_eq!(older + 1, entries[expunge].position(), "the older snapshot is one short of m1's last entry");
    engine.commit(rest(&entries, expunge)).expect("commit");
    let newer = engine.snapshot(LOCAL).expect("snapshot").expect("taken").position;
    assert_eq!(log.remove_record(LOCAL, "ms", "m1").expect("remove"), 0, "the older snapshot is not past m1's expunge");
    let m1_documents: Vec<_> = before
        .iter()
        .filter(|entry| entry.record().is_some_and(|(_, name)| name == "m1"))
        .flat_map(|entry| entry.documents().map(|(hash, _)| *hash))
        .collect();
    assert!(!m1_documents.is_empty());
    assert_eq!(engine.collect_documents().expect("collect"), 0);
    drop(engine);

    let raw = temp.raw();
    let newer_part: Vec<u8> =
        raw.query_row("SELECT body FROM snapshot_part WHERE position = ?1 AND part = 0", [newer as i64], |row| row.get(0)).expect("part");
    raw.execute("UPDATE snapshot_part SET body = x'00' WHERE position = ?1 AND part = 0", [newer as i64]).expect("damage the newer");
    let (engine, started) = open(Arc::clone(&log), sqlite_state(registry()), u64::MAX);
    assert_eq!(started[0].snapshot, Some(older), "{started:?}");
    assert_eq!(held(&mut *engine.into_state(), LOCAL), expected, "the older snapshot and every entry after it");
    raw.execute("UPDATE snapshot_part SET body = ?2 WHERE position = ?1 AND part = 0", (newer as i64, &newer_part)).expect("repair");

    let (engine, _) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    let held_before = entries.len();
    let entries = one_more(&mut source, &entries, "m3");
    let (expected, _) = full_replay(&entries);
    engine.commit(rest(&entries, held_before)).expect("commit");
    engine.snapshot(LOCAL).expect("snapshot").expect("taken");
    assert_eq!(positions_of(&log, "m1"), expunged(&entries, "m1"), "the sweep removed m1's entries before its expunge");
    assert!(engine.collect_documents().expect("collect") > 0, "no kept snapshot names m1's documents now");
    assert!(log.documents(&m1_documents).expect("documents").is_empty());
    drop(engine);
    let (engine, started) = open(Arc::clone(&log), sqlite_state(registry()), u64::MAX);
    assert!(started[0].snapshot.is_some_and(|position| position > newer), "{started:?}");
    assert_eq!(held(&mut *engine.into_state(), LOCAL), expected);
}

// Behaviour (#5105): a log that keeps no snapshot removes nothing, so its floor stays 0 and it
// starts from its first entry into the state of applying every entry.
#[test]
fn a_log_without_snapshots_removes_nothing() {
    let (_, _, entries) = archived_m1();
    let (expected, _) = full_replay(&entries);
    let temp = TempLog::new();
    let log = Arc::new(temp.open());
    let (engine, _) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    engine.commit(rest(&entries, 0)).expect("commit");
    drop(engine);
    assert_eq!(log.remove_record(LOCAL, "ms", "m1").expect("remove"), 0);
    assert_eq!(log.remove_expunged(LOCAL).expect("sweep"), 0);
    assert_eq!(log.info(LOCAL).expect("info").expect("a log").floor, 0);
    let (engine, started) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    assert_eq!((started[0].snapshot, started[0].refused.len()), (None, 0), "{started:?}");
    assert_eq!(held(&mut *engine.into_state(), LOCAL), expected);
}

/// The log a start refused, if it refused.
fn refused_log(opened: Result<(Engine, Vec<Started>), DurableError>) -> Option<String> {
    match opened {
        Err(DurableError::Start { log, .. }) => Some(log),
        Err(error) => panic!("refused otherwise: {error}"),
        Ok(_) => None,
    }
}

// Behaviour (#5105): a log with no usable snapshot whose entries do not go back to its beginning
// refuses to start, naming the log, rather than starting without the records only a snapshot held:
// one begun from a snapshot (its first entry after 1), and one whose floor is above 0 (entries
// removed, as only a kept snapshot allows). Another log in the same store is not the one named.
#[test]
fn a_log_that_cannot_be_replayed_from_its_beginning_refuses_to_start() {
    let (mut source, before, entries) = archived_m1();
    let damage = "UPDATE snapshot_part SET body = x'00' WHERE log = (SELECT id FROM log WHERE name = ?1)";

    // Begun from a snapshot, with its snapshot damaged.
    let temp = TempLog::new();
    let log = Arc::new(temp.open());
    seed(&temp, &log, &before);
    let (engine, _) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    engine.commit(rest(&entries, before.len())).expect("commit");
    let other = "host-other";
    let mine = batches(other, &retarget(&entries, other), &[4]);
    for batch in mine {
        engine.commit(batch).expect("commit another log");
    }
    drop(engine);
    temp.raw().execute(damage, [LOCAL]).expect("damage");
    let refused = refused_log(try_open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX));
    assert_eq!(refused.as_deref(), Some(LOCAL));

    // Held from its first entry, entries removed, every kept snapshot damaged.
    let temp = TempLog::new();
    let log = Arc::new(temp.open());
    let (engine, _) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    engine.commit(rest(&entries, 0)).expect("commit");
    engine.snapshot(LOCAL).expect("snapshot").expect("taken");
    let held_before = entries.len();
    let entries = one_more(&mut source, &entries, "m3");
    engine.commit(rest(&entries, held_before)).expect("commit");
    engine.snapshot(LOCAL).expect("snapshot").expect("taken");
    drop(engine);
    assert!(log.info(LOCAL).expect("info").expect("a log").floor > 0, "the sweep removed m1's entries");
    temp.raw().execute(damage, [LOCAL]).expect("damage");
    let refused = refused_log(try_open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX));
    assert_eq!(refused.as_deref(), Some(LOCAL));
}

// Behaviour (#5105, item 2 of #5081's comment): a build that has met an entry of a kind it does not
// know takes no new snapshot of that log while it runs, also once restarted, since a snapshot would
// write that kind's part without the entry; a build that knows every kind takes one. Each state
// backend plays the earlier build.
#[test]
fn a_build_meeting_an_unknown_kind_takes_no_snapshot_of_that_log() {
    let (entries, _) = later_log();
    for (backend, state) in backends(&earlier_kinds) {
        let temp = TempLog::new();
        let log = Arc::new(temp.open());
        let (engine, _) = try_open(Arc::clone(&log), state, 1).expect("open");
        engine.commit(rest(&entries, 0)).expect("commit");
        assert_eq!(engine.snapshots_due(), Vec::<String>::new(), "{backend}");
        assert_eq!(engine.snapshot(LOCAL).expect("snapshot"), None, "{backend}");
        drop(engine);
        let state = backends(&earlier_kinds).remove(if backend == "memory" { 0 } else { 1 }).1;
        let (engine, started) = try_open(Arc::clone(&log), state, 1).expect("open");
        assert_eq!(started[0].unknown.iter().map(String::as_str).collect::<Vec<_>>(), ["k2"], "{backend}: {started:?}");
        assert_eq!(engine.snapshot(LOCAL).expect("snapshot"), None, "{backend}: restarted");
        drop(engine);
        assert!(log.snapshots(LOCAL).expect("snapshots").is_empty(), "{backend}");
        let (engine, started) = try_open(Arc::clone(&log), Box::new(MemoryState::new(&later_kinds())), 1).expect("open");
        assert!(started[0].unknown.is_empty(), "{backend}: {started:?}");
        assert_eq!(engine.snapshots_due(), vec![LOCAL.to_owned()], "{backend}");
        assert!(engine.snapshot(LOCAL).expect("snapshot").is_some(), "{backend}: a build that knows the kind");
    }
}

/// An operation of [`snapshots_archives_and_restarts_in_any_order_keep_every_record`].
#[derive(Debug, Clone, Copy)]
enum Step {
    /// The next batch of entries.
    Commit(usize),
    Snapshot,
    /// `remove_record` of one of the records written.
    Archive(usize),
    /// A restart into the state backend drawn.
    Restart(usize),
    Collect,
    /// Damages the newest snapshot, while another kept one is whole, so a start falls back to it.
    Damage,
}

// Behaviour (#5105): whatever order commits, snapshots, archives (`remove_record` of any record,
// live or ended), document collections and restarts come in, for a log held from its first entry
// or begun from a snapshot at any cut, every restart into either state backend gives the state of
// applying every entry committed, also when the newest snapshot is damaged and the start uses an
// older one. Throughout, the floor never passes the oldest kept snapshot, and
// after each snapshot the log holds no entry, through its expunge, of a record expunged at or before
// the oldest kept snapshot: held-back removals go once snapshots cover them. The generated logs
// (`written`) cover every engine kind with inserts, edits, edges, deletes and expunges; restarts
// cross the backends, so documents a kept snapshot needs must survive collection.
#[hegel::test(test_cases = 60)]
fn snapshots_archives_and_restarts_in_any_order_keep_every_record(tc: TestCase) {
    let entries = written_whole(&tc, 24);
    if entries.is_empty() {
        return;
    }
    let records: Vec<(String, String)> = entries
        .iter()
        .filter_map(Entry::record)
        .map(|(kind, name)| (kind.to_owned(), name.to_owned()))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let temp = TempLog::new();
    let log = Arc::new(temp.open());
    let mut committed = match tc.draw(gs::booleans()) {
        true => {
            // A snapshot is taken between batches, and a change is in one batch with its events, so
            // a cut falls before a change or at the end.
            let cuts: Vec<usize> =
                (1..=entries.len()).filter(|cut| entries.get(*cut).is_none_or(|entry| entry.what() == What::Change)).collect();
            let cut = cuts[tc.draw(gs::integers::<usize>().min_value(0).max_value(cuts.len() - 1))];
            seed(&temp, &log, &entries[..cut]);
            cut
        }
        false => 0,
    };
    let (mut engine, _) = open(Arc::clone(&log), state_of(&registry, tc.draw(gs::integers::<usize>().min_value(0).max_value(1))), u64::MAX);
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(24));
    let mut damaged = std::collections::BTreeSet::new();
    for _ in 0..steps {
        let step = match tc.draw(gs::integers::<u8>().min_value(0).max_value(6)) {
            0 | 1 => Step::Commit(tc.draw(gs::integers::<usize>().min_value(1).max_value(6))),
            2 => Step::Snapshot,
            3 => Step::Archive(tc.draw(gs::integers::<usize>().min_value(0).max_value(records.len() - 1))),
            4 => Step::Restart(tc.draw(gs::integers::<usize>().min_value(0).max_value(1))),
            5 => Step::Damage,
            _ => Step::Collect,
        };
        match step {
            Step::Commit(size) => {
                if committed < entries.len() {
                    let end = (committed + size).min(entries.len());
                    let batch = rest(&entries[..end], committed);
                    engine.commit(batch).expect("commit");
                    committed = end;
                }
            }
            Step::Snapshot => {
                if engine.snapshot(LOCAL).expect("snapshot").is_some() {
                    let oldest = log.snapshots(LOCAL).expect("snapshots").last().expect("one kept").position;
                    for entry in entries[..committed].iter().filter(|entry| entry.what() == What::Expunge && entry.position() <= oldest) {
                        let (kind, name) = entry.record().expect("an expunge names its record");
                        let left = log.history(History::of(LOCAL, kind, name, u32::MAX)).expect("history");
                        assert!(left.iter().all(|logged| logged.position() > entry.position()), "{step:?}: {kind}:{name} {left:?}");
                    }
                }
            }
            Step::Archive(record) => {
                let (kind, name) = &records[record];
                log.remove_record(LOCAL, kind, name).expect("remove");
            }
            Step::Restart(which) => {
                drop(engine);
                engine = open(Arc::clone(&log), state_of(&registry, which), u64::MAX).0;
                let (expected, _) = full_replay(&entries[..committed]);
                assert_eq!(engine.read(|state| held(&mut **state, LOCAL)), expected, "{step:?}");
            }
            Step::Collect => {
                engine.collect_documents().expect("collect");
            }
            Step::Damage => {
                let kept: Vec<u64> = log.snapshots(LOCAL).expect("snapshots").iter().map(|snapshot| snapshot.position).collect();
                if kept.iter().filter(|position| !damaged.contains(*position)).count() >= 2 {
                    // A part is missing: the snapshot is refused whole.
                    temp.raw().execute("UPDATE snapshot SET parts = parts + 1 WHERE position = ?1", [kept[0] as i64]).expect("damage");
                    damaged.insert(kept[0]);
                }
            }
        }
        if let Some(info) = log.info(LOCAL).expect("info") {
            let oldest = log.snapshots(LOCAL).expect("snapshots").last().map(|snapshot| snapshot.position);
            assert!(info.floor == 0 || oldest.is_some_and(|oldest| info.floor <= oldest + 1), "{step:?}: {info:?}, oldest {oldest:?}");
        }
    }
    drop(engine);
    let (engine, _) = open(Arc::clone(&log), state_of(&registry, 1), u64::MAX);
    assert_eq!(held(&mut *engine.into_state(), LOCAL), full_replay(&entries[..committed]).0, "the last restart");
}
