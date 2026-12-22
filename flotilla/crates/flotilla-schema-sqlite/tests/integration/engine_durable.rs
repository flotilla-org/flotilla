//! The engine's log and state kept together (#5081): starting from a snapshot, falling back to the
//! one before it, snapshots due by log written, shared flushes across writers, and documents.

use std::sync::Arc;

use flotilla_schema::{
    engine::{Batch, Durable, DurableOptions, EngineState, Entry, EntryLog, Started},
    KindRegistry, Timestamp,
};
use flotilla_schema_sqlite::{MemoryState, SqliteLog};
use flotilla_state_machines::machines::message::{MessageBody, MessageSpec};
use hegel::{generators as gs, TestCase};

use crate::{
    engine_log::{batches, TempLog},
    engine_state::{apply_all, backends, changes_of, entries_of, held, sqlite_state, written, HeldKind},
    fixtures::{message, origin, registry, store, Message, Resource, LOCAL},
};

pub(crate) type Engine = Durable<Arc<SqliteLog>, Box<dyn EngineState>>;

pub(crate) fn open(log: Arc<SqliteLog>, state: Box<dyn EngineState>, snapshot_every: u64) -> (Engine, Vec<Started>) {
    let options = DurableOptions { snapshot_every, ..DurableOptions::default() };
    let scratch: Box<dyn Fn() -> Box<dyn EngineState> + Send + Sync> = Box::new(|| Box::new(MemoryState::new(&registry())));
    Durable::open(log, state, options, scratch, Box::new(|| Timestamp(42))).expect("open")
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
// record the state still holds keeps its documents.
#[test]
fn documents_named_by_the_state_or_a_snapshot_are_kept() {
    let mut source = store();
    let mut write = source.write().expect("write");
    write.insert("m1", &message::sample(), &origin()).expect("insert");
    write.commit().expect("commit");
    let entries = entries_of(&mut source, LOCAL);
    let temp = TempLog::new();
    let log = Arc::new(temp.open());
    let (engine, _) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    engine.commit(Batch { log: LOCAL.into(), expected: 1, term: 1, entries: entries.clone() }).expect("commit");
    engine.snapshot(LOCAL).expect("snapshot");
    assert_eq!(engine.collect_documents().expect("collect"), 0);
    log.remove_record(LOCAL, "ms", "m1").expect("remove");
    assert_eq!(engine.collect_documents().expect("collect"), 0, "the state and its snapshot still name them");
    let named: Vec<_> = entries.iter().flat_map(|entry| entry.documents().map(|(hash, _)| *hash)).collect();
    assert_eq!(log.documents(&named).expect("documents").len(), named.iter().collect::<std::collections::BTreeSet<_>>().len());
}

// Behaviour: once an archived record's entries are removed, its expunge among them, a snapshot
// taken before the expunge is not started from: with the newer snapshot usable the start uses it,
// and with the newer one damaged it refuses the older one too, naming the floor, and applies every
// remaining entry, which holds none of the record. The older snapshot keeps none of its documents.
#[test]
fn a_snapshot_older_than_removed_entries_is_not_started_from() {
    let mut source = store();
    let mut write = source.write().expect("write");
    // Bodies of their own, so no document of m1's is also m2's.
    let body = |text: &str| MessageSpec { body: MessageBody::text(text).expect("a small body"), ..message::sample_spec() };
    let m1 = write.insert("m1", &message::sample().with_spec(body("the first")), &origin()).expect("insert");
    write.commit().expect("commit");
    let mut write = source.write().expect("write");
    write.insert("m2", &message::sample().with_spec(body("the second")), &origin()).expect("insert");
    write.commit().expect("commit");
    let before = entries_of(&mut source, LOCAL);
    let mut write = source.write().expect("write");
    write.delete::<Resource<Message>>(m1, &origin()).expect("delete");
    write.commit().expect("commit");
    let mut write = source.write().expect("write");
    write.expunge::<Resource<Message>>(m1.id, &origin()).expect("expunge");
    write.commit().expect("commit");
    let entries = entries_of(&mut source, LOCAL);
    let (expected, _) = full_replay(&entries);

    let temp = TempLog::new();
    let log = Arc::new(temp.open());
    let (engine, _) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    engine.commit(Batch { log: LOCAL.into(), expected: 1, term: 1, entries: before.clone() }).expect("commit");
    let older = engine.snapshot(LOCAL).expect("snapshot").expect("taken").position;
    let next = before.len() as u64 + 1;
    engine.commit(Batch { log: LOCAL.into(), expected: next, term: 1, entries: entries[before.len()..].to_vec() }).expect("commit");
    let newer = engine.snapshot(LOCAL).expect("snapshot").expect("taken").position;
    assert!(log.remove_record(LOCAL, "ms", "m1").expect("remove") > 0);
    let m1_documents: Vec<_> = before
        .iter()
        .filter(|entry| entry.record().is_some_and(|(_, name)| name == "m1"))
        .flat_map(|entry| entry.documents().map(|(hash, _)| *hash))
        .collect();
    assert!(!m1_documents.is_empty());
    assert!(engine.collect_documents().expect("collect") > 0, "the older snapshot keeps none of m1's documents");
    assert!(log.documents(&m1_documents).expect("documents").is_empty());
    drop(engine);

    let (engine, started) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    assert_eq!(started[0].snapshot, Some(newer), "{started:?}");
    assert_eq!(held(&mut *engine.into_state(), LOCAL), expected);

    temp.raw().execute("DELETE FROM snapshot_part WHERE position = ?1 AND part = 0", [newer as i64]).expect("damage the newer");
    let (engine, started) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    assert_eq!(started[0].snapshot, None, "{started:?}");
    assert_eq!(started[0].refused.iter().map(|(position, _)| *position).collect::<Vec<_>>(), [newer, older]);
    assert!(started[0].refused[1].1.contains("floor"), "{started:?}");
    assert_eq!(held(&mut *engine.into_state(), LOCAL), expected, "every remaining entry, with none of m1's");
}

// Behaviour: a log that never took a snapshot still starts after an archived record's entries are
// removed: every remaining entry gives the state of applying them all, without the record.
#[test]
fn a_log_without_snapshots_starts_after_a_record_is_removed() {
    let mut source = store();
    let mut write = source.write().expect("write");
    let body = |text: &str| MessageSpec { body: MessageBody::text(text).expect("a small body"), ..message::sample_spec() };
    let m1 = write.insert("m1", &message::sample().with_spec(body("the first")), &origin()).expect("insert");
    write.insert("m2", &message::sample().with_spec(body("the second")), &origin()).expect("insert");
    write.commit().expect("commit");
    let mut write = source.write().expect("write");
    write.delete::<Resource<Message>>(m1, &origin()).expect("delete");
    write.commit().expect("commit");
    let mut write = source.write().expect("write");
    write.expunge::<Resource<Message>>(m1.id, &origin()).expect("expunge");
    write.commit().expect("commit");
    let entries = entries_of(&mut source, LOCAL);
    let (expected, _) = full_replay(&entries);
    let temp = TempLog::new();
    let log = Arc::new(temp.open());
    let (engine, _) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    engine.commit(Batch { log: LOCAL.into(), expected: 1, term: 1, entries }).expect("commit");
    drop(engine);
    assert!(log.remove_record(LOCAL, "ms", "m1").expect("remove") > 0);
    assert!(log.info(LOCAL).expect("info").expect("a log").floor > 1);
    let (engine, started) = open(Arc::clone(&log), Box::new(MemoryState::new(&registry())), u64::MAX);
    assert_eq!((started[0].snapshot, started[0].refused.len()), (None, 0), "{started:?}");
    assert_eq!(held(&mut *engine.into_state(), LOCAL), expected);
}
