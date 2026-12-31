//! The per-home log (#3392 G8): every write's event, and `apply` of another home's events.

use flotilla_schema::{Cause, Change, Effect, Event, Hash, Kind, KindCode, Named, Value};
use flotilla_schema_sqlite::{Applied, LogOrder, Malformed, ResourceId, Snapshot, Stamp, Store, StoreError, StoreOptions, Write};
use hegel::{generators as gs, TestCase};

use flotilla_state_machines::machines::message::MessageSpec;

use crate::fixtures::{
    addr, agent_session, carry, carry_changes, message as messages, origin, registry, restarted, store,
    synthetic::{workflow, InputValue},
    AgentSession, AwaitingReply, Convoy, Dossier, Fixture, Message, Person, Pick, Promise, Referral, Resource, Service, TerminalSession,
    Ticket, Vessel, LOCAL,
};

const REPLICA: &str = "replica";

fn replica() -> Store {
    Store::in_memory(REPLICA, registry()).expect("open replica")
}

/// The one event a write logged after sequence `before`.
fn logged(write: &mut Write<'_>, before: u64) -> Event {
    let mut changes = write.changes_since(LOCAL, before, 10).expect("changes");
    assert_eq!(changes.len(), 1, "one log row per write: {changes:?}");
    changes.remove(0)
}

/// One generated write to slot `live` of kind `K`: insert when absent, else an edge (when one
/// applies), a spec edit (possibly changing no row) or a delete. Checks that the write logged
/// exactly one change at its version naming the resource, or nothing when it changed no row.
fn step<K: Fixture>(tc: &TestCase, write: &mut Write<'_>, live: &mut Option<Stamp>, name: &str, last: &mut u64) {
    let edge = match *live {
        Some(stamp) if tc.draw(gs::booleans()) => {
            let current = write.load::<K>(stamp.id).expect("load").expect("present");
            current.value.edge(tc, Pick::Draw).map(|(edge, _)| (stamp, edge))
        }
        _ => None,
    };
    let change = match (*live, edge) {
        (_, Some((stamp, edge))) => {
            let next = write.apply_edge(stamp, edge.clone(), &flotilla_schema::NewChange::new("test", edge.at())).expect("edge");
            *live = Some(next);
            let change = logged(write, *last);
            assert_eq!(change.home_seq, next.version);
            assert!(matches!(change.cause, Cause::Edge { .. }), "{change:?}");
            assert!(matches!(change.effect.changes.first(), Some(Change::State { .. })), "an edge writes its state first");
            assert!(change.arguments.is_some(), "an edge's entry holds its arguments");
            change
        }
        (None, None) => {
            let stamp = write.insert(name, &K::generate(tc, Pick::Draw), &origin()).expect("insert");
            *live = Some(stamp);
            let change = logged(write, *last);
            assert_eq!(change.cause, Cause::Create);
            assert_eq!(change.home_seq, stamp.version);
            change
        }
        (Some(stamp), None) if tc.draw(gs::booleans()) => {
            let current = write.load::<K>(stamp.id).expect("load").expect("present");
            let next = write.update(&current, &current.value.evolve(tc, Pick::Draw), &origin()).expect("update");
            *live = Some(next);
            if next == stamp {
                assert_eq!(write.changes_since(LOCAL, *last, 10).expect("changes"), [], "a no-op logs nothing");
                return;
            }
            let change = logged(write, *last);
            assert_eq!((change.cause, change.home_seq), (Cause::Edit, next.version));
            change
        }
        (Some(stamp), None) => {
            write.delete::<K>(stamp, &origin()).expect("delete");
            *live = None;
            let change = logged(write, *last);
            assert_eq!((change.cause, change.effect.clone()), (Cause::Delete, Effect::default()));
            change
        }
    };
    assert_eq!((change.kind, change.name.as_str(), change.home.as_str()), (K::CODE, name, LOCAL));
    assert!(change.home_seq > *last);
    // Every write names its change, which records its writer and time (#4024).
    if !matches!(change.cause, Cause::Edge { .. }) {
        let header = write.change(LOCAL, change.change).expect("read").expect("its change");
        assert_eq!((header.writer.as_str(), header.at), (origin().writer.as_str(), origin().at));
    }
    // An appended row's stamp is the entry's sequence, never a value of the effect.
    for change in &change.effect.changes {
        if let Change::Append { values, .. } = change {
            assert!(!values.contains_key("version"), "{values:?}");
        }
    }
    *last = change.home_seq;
}

/// Every slot's resource: kind code and name.
fn slots() -> Vec<(KindCode, String)> {
    [
        Resource::<Message>::CODE,
        Resource::<AgentSession>::CODE,
        Resource::<Person>::CODE,
        Resource::<Service>::CODE,
        Resource::<Promise>::CODE,
        Resource::<AwaitingReply>::CODE,
        Resource::<Convoy>::CODE,
        TerminalSession::CODE,
        Resource::<Vessel>::CODE,
        Ticket::CODE,
        Referral::CODE,
        Dossier::CODE,
    ]
    .into_iter()
    .flat_map(|code| (0..2).map(move |n| (code, format!("r{n}"))))
    .collect()
}

fn snapshot(store: &mut Store, code: KindCode, name: &str) -> Option<(ResourceId, Option<Snapshot>)> {
    let mut read = store.read().expect("read");
    let id = read.resolve(code, name, LOCAL).expect("resolve")?;
    Some((id, read.load_snapshot(id).expect("snapshot")))
}

/// Applies every change homed at `LOCAL` in `source`, paged three at a time in home order.
fn replay(source: &mut Store, target: &mut Store) -> Vec<Applied> {
    let mut results = Vec::new();
    let mut after = 0;
    loop {
        let page = source.read().expect("read").changes_since(LOCAL, after, 3).expect("page");
        let Some(last) = page.last() else { return results };
        after = last.home_seq;
        let mut write = target.write().expect("write");
        for change in &page {
            results.push(carry(source, &mut write, change).expect("apply"));
        }
        write.commit().expect("commit");
    }
}

// Behaviour (#3392 G8, completeness): every write appends exactly one event at its version (a
// no-op none), with its cause (create, edit, edge or delete), writer and time, and replaying a
// store's log in home order through `apply` into a store with a different home reproduces every
// resource: equal snapshots (version, name, home, rows, objects) although the two databases number
// strings and identities differently. The target relays the same log and the same home sequence.
// Replaying again is idempotent: every event is a `Duplicate` and nothing moves. Writes span every
// fixture kind, the engine kinds (whose transitions edit state data row by row) and the synthetic
// ones, two names each, with inserts, generated edges (states set as one unit, records and history
// appended, fields set), spec edits, deletes and re-inserts, over several transactions. Appended
// rows carry no stamp in the effect: the entry's sequence is their stamp.
/// A store written by a generated run of writes over every slot, and its home's last sequence.
fn written(tc: &TestCase) -> (Store, u64) {
    let mut source = store();
    let mut live: Vec<Option<Stamp>> = vec![None; slots().len()];
    let mut last = 0;
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(14));
    let mut write = source.write().expect("write");
    for _ in 0..steps {
        let slot = tc.draw(gs::integers::<usize>().min_value(0).max_value(slots().len() - 1));
        let (code, name) = &slots()[slot];
        let (live, last) = (&mut live[slot], &mut last);
        match *code {
            Resource::<Message>::CODE => step::<Resource<Message>>(tc, &mut write, live, name, last),
            Resource::<AgentSession>::CODE => step::<Resource<AgentSession>>(tc, &mut write, live, name, last),
            Resource::<Person>::CODE => step::<Resource<Person>>(tc, &mut write, live, name, last),
            Resource::<Service>::CODE => step::<Resource<Service>>(tc, &mut write, live, name, last),
            Resource::<Promise>::CODE => step::<Resource<Promise>>(tc, &mut write, live, name, last),
            Resource::<AwaitingReply>::CODE => step::<Resource<AwaitingReply>>(tc, &mut write, live, name, last),
            Resource::<Convoy>::CODE => step::<Resource<Convoy>>(tc, &mut write, live, name, last),
            Ticket::CODE => step::<Ticket>(tc, &mut write, live, name, last),
            Referral::CODE => step::<Referral>(tc, &mut write, live, name, last),
            Dossier::CODE => step::<Dossier>(tc, &mut write, live, name, last),
            Resource::<Vessel>::CODE => step::<Resource<Vessel>>(tc, &mut write, live, name, last),
            _ => step::<TerminalSession>(tc, &mut write, live, name, last),
        }
        if tc.draw(gs::booleans()) {
            write.commit().expect("commit");
            write = source.write().expect("write");
        }
    }
    write.commit().expect("commit");
    (source, last)
}

#[hegel::test]
fn the_log_replays_into_another_store(tc: TestCase) {
    let (mut source, last) = written(&tc);

    // The target interns its own strings and identities first, so its local ids differ.
    let mut target = replica();
    let mut write = target.write().expect("write");
    write.insert("pre", &messages::sample(), &origin()).expect("pre-existing local resource");
    write.commit().expect("commit");

    let results = replay(&mut source, &mut target);
    assert!(results.iter().all(|result| matches!(result, Applied::Applied(_))), "{results:?}");
    for (code, name) in slots() {
        let (left, right) = (snapshot(&mut source, code, &name), snapshot(&mut target, code, &name));
        assert_eq!(left.as_ref().map(|(_, snapshot)| snapshot), right.as_ref().map(|(_, snapshot)| snapshot), "{name} of kind {code}");
        if let (Some((left, _)), Some((right, _))) = (left, right) {
            assert_ne!(left, right, "identity ids differ across the databases");
        }
    }
    let (mut source_read, mut target_read) = (source.read().expect("read"), target.read().expect("read"));
    assert_eq!(source_read.last_sequence(LOCAL).expect("last"), last);
    assert_eq!(target_read.last_sequence(LOCAL).expect("last"), last, "apply raises the home's sequence");
    assert_eq!(target_read.changes_since(LOCAL, 0, 100).expect("log"), source_read.changes_since(LOCAL, 0, 100).expect("log"));
    drop((source_read, target_read));

    let before: Vec<_> = slots().iter().map(|(code, name)| snapshot(&mut target, *code, name)).collect();
    let again = replay(&mut source, &mut target);
    assert_eq!(again.len(), results.len());
    assert!(again.iter().all(|result| matches!(result, Applied::Duplicate(_))), "{again:?}");
    let after: Vec<_> = slots().iter().map(|(code, name)| snapshot(&mut target, *code, name)).collect();
    assert_eq!(before, after);
}

// Behaviour (#4662): a resource's rows held in memory and moved by its home's log entries, in home
// order, are the rows the store holds: after every write of a generated run over every fixture
// kind (creates, edges with state data, records and history appends, spec edits, deletes and
// re-creates), each slot's rows and objects equal the store's snapshot, and a deleted slot holds
// none.
#[hegel::test]
fn the_log_moves_rows_held_in_memory(tc: TestCase) {
    let (mut source, _) = written(&tc);
    let lowering = flotilla_schema_sqlite::Lowering::new(&registry());
    let mut held: std::collections::BTreeMap<(KindCode, String), flotilla_schema::Rows> = std::collections::BTreeMap::new();
    for entry in source.read().expect("read").changes_since(LOCAL, 0, 1000).expect("log") {
        let key = (entry.kind, entry.name.clone());
        if let Some(flotilla_schema_sqlite::Lowered { rows, .. }) = lowering.apply(held.remove(&key), &entry).expect("apply") {
            held.insert(key, rows);
        }
    }
    for (code, name) in slots() {
        let stored = snapshot(&mut source, code, &name).and_then(|(_, snapshot)| snapshot).map(|snapshot| snapshot.rows);
        let mut memory = held.remove(&(code, name.clone()));
        if let Some(rows) = memory.as_mut() {
            rows.sort();
        }
        let stored = stored.map(|mut rows| {
            rows.sort();
            rows
        });
        assert_eq!(memory, stored, "{name} of kind {code}");
    }
}

fn first_change(store: &mut Store, home: &str) -> Event {
    store.read().expect("read").changes_since(home, 0, 1).expect("log").remove(0)
}

// Behaviour (#3320 ownership): a generated write to a resource homed elsewhere is `NotHome`,
// while `apply` of that resource's change is accepted; `apply` refuses a change homed here
// (`OwnHome`), writing nothing.
#[test]
fn apply_writes_other_homes_and_generated_writes_do_not() {
    let mut remote = Store::in_memory("remote", registry()).expect("open remote");
    let mut write = remote.write().expect("write");
    let stamp = write.insert("far", &messages::sample(), &origin()).expect("insert");
    let current = write.load::<Resource<Message>>(stamp.id).expect("load").expect("present");
    write.update(&current, &messages::sample_in(addr("edited")), &origin()).expect("update");
    write.commit().expect("commit");
    let changes = remote.read().expect("read").changes_since("remote", 0, 10).expect("log");

    let mut local = store();
    let mut write = local.write().expect("write");
    for change in &changes {
        assert!(matches!(carry(&mut remote, &mut write, change).expect("apply"), Applied::Applied(_)));
    }
    let id = write.resolve(Resource::<Message>::CODE, "far", "remote").expect("resolve").expect("present");
    let current = write.load::<Resource<Message>>(id).expect("load").expect("present");
    assert_eq!((current.version, current.value.spec().inbox.name()), (changes[1].home_seq, "edited"));
    let next = current.value.clone().with_spec(MessageSpec { inbox: addr("local edit"), ..current.value.spec().clone() });
    assert!(matches!(write.update(&current, &next, &origin()), Err(StoreError::NotHome { .. })));
    assert!(matches!(write.delete::<Resource<Message>>(current.stamp(), &origin()), Err(StoreError::NotHome { .. })));

    let own = Event { home: LOCAL.into(), name: "mine".into(), ..changes[0].clone() };
    assert!(matches!(write.apply(&own), Err(StoreError::OwnHome { home }) if home == LOCAL));
    assert_eq!(write.resolve(Resource::<Message>::CODE, "mine", LOCAL).expect("resolve"), None, "a refused apply writes nothing");
    write.commit().expect("commit");
}

// Behaviour (#3392 G8, self-contained events): an effect carries every object it sets (any object
// of an added row, a changed object field), even one an earlier write already stored; an edit
// leaving a frozen field alone carries none. So a resource's events apply into a store that never
// saw another resource's writes. An effect naming an object it neither carries nor finds is
// refused with `MissingObject`, not a foreign-key failure, and writes nothing.
#[test]
fn every_change_carries_the_objects_its_rows_name() {
    let mut source = store();
    let mut write = source.write().expect("write");
    write.insert("a", &Dossier::sample(0), &origin()).expect("insert a");
    let b = write.insert("b", &Dossier::sample(0), &origin()).expect("insert b");
    let current = write.load::<Dossier>(b.id).expect("load").expect("present");
    let root = Dossier { instruction: Some("go".into()), ..Dossier::sample(0) };
    let b = write.update(&current, &root, &origin()).expect("root update");
    let current = write.load::<Dossier>(b.id).expect("load").expect("present");
    let child = Dossier { inputs: [("k".to_owned(), InputValue::Text { value: "v".into() })].into(), ..root };
    let b = write.update(&current, &child, &origin()).expect("child update");
    let current = write.load::<Dossier>(b.id).expect("load").expect("present");
    write.update(&current, &Dossier { workflow: workflow(1), ..child }, &origin()).expect("frozen column update");
    write.commit().expect("commit");
    let changes = source.read().expect("read").changes_since(LOCAL, 0, 10).expect("log");
    let puts = |change: &Event| change.effect.objects.len();
    assert_eq!(
        changes.iter().map(puts).collect::<Vec<_>>(),
        [1, 1, 0, 0, 1],
        "two inserts, a root update keeping the snapshot, a child update, a root update replacing it"
    );
    let (hash, bytes) = changes[1].effect.objects.first_key_value().expect("an object");
    assert_eq!(Hash::of(bytes), *hash);

    let mut target = replica();
    let mut write = target.write().expect("write");
    let stripped = Event { effect: Effect { objects: Default::default(), ..changes[0].effect.clone() }, ..changes[0].clone() };
    assert!(matches!(carry(&mut source, &mut write, &stripped), Err(StoreError::MissingObject { hash: missing }) if missing == *hash));
    assert_eq!(write.resolve(Dossier::CODE, "a", LOCAL).expect("resolve"), None, "a refused apply writes nothing");
    for change in &changes {
        assert!(matches!(carry(&mut source, &mut write, change).expect("apply"), Applied::Applied(_)));
    }
    let id = write.resolve(Dossier::CODE, "b", LOCAL).expect("resolve").expect("present");
    let newest = source.read().expect("read").load_snapshot(b.id).expect("snapshot");
    assert_eq!(write.load_snapshot(id).expect("snapshot"), newest);
}

// Behaviour (#3392 G8): `apply` verifies each carried object against its hash and refuses
// tampered bytes, leaving nothing behind.
#[test]
fn a_tampered_object_is_refused() {
    let mut source = store();
    let mut write = source.write().expect("write");
    write.insert("c", &Dossier::sample(1), &origin()).expect("insert");
    write.commit().expect("commit");
    let mut change = first_change(&mut source, LOCAL);
    let bytes = change.effect.objects.values_mut().next().expect("an object");
    bytes[0] ^= 1;

    let mut target = replica();
    let mut write = target.write().expect("write");
    carry_changes(&mut source, &mut write, std::slice::from_ref(&change));
    assert!(matches!(write.apply(&change), Err(StoreError::TamperedObject { .. })));
    assert_eq!(write.resolve(Dossier::CODE, "c", LOCAL).expect("resolve"), None);
}

// Behaviour (#3392 G8): `apply` refuses a delete carrying changes, writing nothing.
#[test]
fn malformed_events_are_refused() {
    let mut source = store();
    let mut write = source.write().expect("write");
    write.insert("m", &messages::sample(), &origin()).expect("insert");
    write.commit().expect("commit");
    let change = first_change(&mut source, LOCAL);
    let with = |extra: Change| {
        let mut effect = change.effect.clone();
        effect.changes.push(extra);
        Event { effect, ..change.clone() }
    };
    let mut target = replica();
    let mut write = target.write().expect("write");
    carry_changes(&mut source, &mut write, std::slice::from_ref(&change));
    write.apply(&change).expect("the real create applies");
    let delete = Event {
        home_seq: change.home_seq + 1,
        prev_seq: change.home_seq,
        cause: Cause::Delete,
        ..with(Change::Remove { row: vec![], collection: "nope".into(), key: Named::new() })
    };
    assert!(matches!(write.apply(&delete), Err(StoreError::MalformedEvent(Malformed::Shape { .. }))));
}

fn snapshot_plus_tail<K: Fixture>(tc: &TestCase) {
    let mut source = store();
    let mut write = source.write().expect("write");
    let mut stamp = write.insert("r", &K::generate(tc, Pick::Draw), &origin()).expect("insert");
    write.commit().expect("commit");
    let updates = tc.draw(gs::integers::<usize>().min_value(0).max_value(4));
    let at = tc.draw(gs::integers::<usize>().min_value(0).max_value(updates));
    let mut taken = None;
    for n in 0..=updates {
        if n == at {
            taken = source.read().expect("read").load_snapshot(stamp.id).expect("snapshot");
        }
        if n < updates {
            let mut write = source.write().expect("write");
            let current = write.load::<K>(stamp.id).expect("load").expect("present");
            let edge = if tc.draw(gs::booleans()) { current.value.edge(tc, Pick::Draw) } else { None };
            stamp = match edge {
                Some((edge, _)) => {
                    write.apply_edge(stamp, edge.clone(), &flotilla_schema::NewChange::new("test", edge.at())).expect("edge")
                }
                None => write.update(&current, &current.value.evolve(tc, Pick::Draw), &origin()).expect("update"),
            };
            write.commit().expect("commit");
        }
    }
    let taken = taken.expect("present");

    let mut target = replica();
    let mut write = target.write().expect("write");
    write.reset_replica(LOCAL).expect("copy");
    write.restore(&taken).expect("seed");
    write.finish_snapshot(LOCAL, taken.version).expect("seeded");
    let mut after = taken.version;
    loop {
        let tail = source.read().expect("read").changes(stamp.id, after, 2).expect("tail");
        let Some(last) = tail.last() else { break };
        after = last.home_seq;
        for change in &tail {
            assert!(matches!(carry(&mut source, &mut write, change).expect("apply"), Applied::Applied(_)));
        }
    }
    let id = write.resolve(K::CODE, "r", LOCAL).expect("resolve").expect("present");
    let newest = source.read().expect("read").load_snapshot(stamp.id).expect("snapshot");
    assert_eq!(write.load_snapshot(id).expect("snapshot"), newest);
}

// Behaviour (#3208 snapshot plus tail, #3392): a replica holding only a resource's snapshot at
// version v (its rows and the objects they name), plus that resource's logged events after v (read
// by `changes`, paged two at a time), holds the newest snapshot: each tail event carries its objects.
// One test per kind, so they run in parallel.
#[hegel::test]
fn a_snapshot_plus_its_tail_is_the_newest_snapshot_message(tc: TestCase) {
    snapshot_plus_tail::<Resource<Message>>(&tc);
}

#[hegel::test]
fn a_snapshot_plus_its_tail_is_the_newest_snapshot_agent_session(tc: TestCase) {
    snapshot_plus_tail::<Resource<AgentSession>>(&tc);
}

#[hegel::test]
fn a_snapshot_plus_its_tail_is_the_newest_snapshot_person(tc: TestCase) {
    snapshot_plus_tail::<Resource<Person>>(&tc);
}

#[hegel::test]
fn a_snapshot_plus_its_tail_is_the_newest_snapshot_service(tc: TestCase) {
    snapshot_plus_tail::<Resource<Service>>(&tc);
}

#[hegel::test]
fn a_snapshot_plus_its_tail_is_the_newest_snapshot_promise(tc: TestCase) {
    snapshot_plus_tail::<Resource<Promise>>(&tc);
}

#[hegel::test]
fn a_snapshot_plus_its_tail_is_the_newest_snapshot_awaiting_reply(tc: TestCase) {
    snapshot_plus_tail::<Resource<AwaitingReply>>(&tc);
}

#[hegel::test]
fn a_snapshot_plus_its_tail_is_the_newest_snapshot_convoy(tc: TestCase) {
    snapshot_plus_tail::<Resource<Convoy>>(&tc);
}

#[hegel::test]
fn a_snapshot_plus_its_tail_is_the_newest_snapshot_terminal_session(tc: TestCase) {
    snapshot_plus_tail::<TerminalSession>(&tc);
}

#[hegel::test]
fn a_snapshot_plus_its_tail_is_the_newest_snapshot_vessel(tc: TestCase) {
    snapshot_plus_tail::<Resource<Vessel>>(&tc);
}

#[hegel::test]
fn a_snapshot_plus_its_tail_is_the_newest_snapshot_ticket(tc: TestCase) {
    snapshot_plus_tail::<Ticket>(&tc);
}

#[hegel::test]
fn a_snapshot_plus_its_tail_is_the_newest_snapshot_referral(tc: TestCase) {
    snapshot_plus_tail::<Referral>(&tc);
}

#[hegel::test]
fn a_snapshot_plus_its_tail_is_the_newest_snapshot_dossier(tc: TestCase) {
    snapshot_plus_tail::<Dossier>(&tc);
}

/// Every change of `store` homed at `home`, in home order.
fn log(store: &mut Store, home: &str) -> Vec<Event> {
    store.read().expect("read").changes_since(home, 0, 100).expect("log")
}

fn message(inbox: &str) -> Resource<Message> {
    messages::sample_in(addr(inbox))
}

/// Inserts `name`, then rewrites its inbox once per entry of `bodies`, in one transaction.
fn write_history(store: &mut Store, name: &str, bodies: &[&str]) {
    let mut write = store.write().expect("write");
    let mut stamp = write.insert(name, &message("first"), &origin()).expect("insert");
    for body in bodies {
        let current = write.load::<Resource<Message>>(stamp.id).expect("load").expect("present");
        stamp = write.update(&current, &message(body), &origin()).expect("update");
    }
    write.commit().expect("commit");
}

// Behaviour (#3338 review, tombstone): the identity's sequence outlives a delete, so even with every
// log row of a deleted resource removed underneath the store, replaying its old create and edit is
// still a `Duplicate` and the resource stays deleted.
#[test]
fn removed_log_rows_never_resurrect_a_deleted_resource() {
    let mut source = store();
    write_history(&mut source, "m", &["second"]);
    let mut write = source.write().expect("write");
    let id = write.resolve(Resource::<Message>::CODE, "m", LOCAL).expect("resolve").expect("present");
    let current = write.load::<Resource<Message>>(id).expect("load").expect("present");
    write.delete::<Resource<Message>>(current.stamp(), &origin()).expect("delete");
    write.commit().expect("commit");
    let changes = log(&mut source, LOCAL);

    let mut target = replica();
    let mut write = target.write().expect("write");
    for change in &changes {
        assert!(matches!(carry(&mut source, &mut write, change).expect("apply"), Applied::Applied(_)));
    }
    write.commit().expect("commit");
    target.snapshot_now().expect("snapshot");
    let mut target = restarted(target);
    let mut write = target.write().expect("write");
    for change in &changes {
        assert!(matches!(carry(&mut source, &mut write, change).expect("replay"), Applied::Duplicate(_)), "{change:?}");
    }
    let id = write.resolve(Resource::<Message>::CODE, "m", LOCAL).expect("resolve").expect("identity kept");
    assert_eq!(write.load_snapshot(id).expect("snapshot"), None);
}

// Behaviour (#3338 review, gaps): each change names the identity's previous sequence (0 when new,
// the delete's after a re-insert). `apply` refuses a change that skips one as `Gap`, writing
// nothing, and accepts the missing changes and then the skipped one in order.
#[test]
fn a_skipped_change_is_a_gap() {
    let mut source = store();
    write_history(&mut source, "m", &["second", "third"]);
    let mut write = source.write().expect("write");
    let id = write.resolve(Resource::<Message>::CODE, "m", LOCAL).expect("resolve").expect("present");
    let current = write.load::<Resource<Message>>(id).expect("load").expect("present");
    write.delete::<Resource<Message>>(current.stamp(), &origin()).expect("delete");
    write.insert("m", &message("again"), &origin()).expect("insert again");
    write.commit().expect("commit");
    let changes = log(&mut source, LOCAL);
    let prev: Vec<u64> = changes.iter().map(|change| change.prev_seq).collect();
    let seqs: Vec<u64> = changes.iter().map(|change| change.home_seq).collect();
    assert_eq!(prev, [0, seqs[0], seqs[1], seqs[2], seqs[3]], "each change follows the last; the re-insert follows the delete");

    let mut target = replica();
    let mut write = target.write().expect("write");
    assert!(matches!(carry(&mut source, &mut write, &changes[1]), Err(StoreError::Stream(_))), "the log's first entries are missing");
    let after_nothing = Event { prev_seq: 7, ..changes[0].clone() };
    assert!(matches!(carry(&mut source, &mut write, &after_nothing), Err(StoreError::Gap { expected: 0, found: 7 })));
    assert_eq!(write.resolve(Resource::<Message>::CODE, "m", LOCAL).expect("resolve"), None, "a refused apply writes nothing");
    let headless = Event { cause: changes[1].cause, ..changes[0].clone() };
    assert!(matches!(carry(&mut source, &mut write, &headless), Err(StoreError::NotFound { .. })), "nothing to edit");
    carry(&mut source, &mut write, &changes[0]).expect("insert");
    assert!(matches!(carry(&mut source, &mut write, &changes[2]), Err(StoreError::Stream(_))), "an entry between is missing");
    let after_another = Event { prev_seq: 1, ..changes[1].clone() };
    assert!(matches!(carry(&mut source, &mut write, &after_another), Err(StoreError::Gap { expected, found: 1 }) if expected == seqs[0]));
    let id = write.resolve(Resource::<Message>::CODE, "m", LOCAL).expect("resolve").expect("present");
    let loaded = write.load::<Resource<Message>>(id).expect("load").expect("present");
    assert_eq!(loaded.value, message("first").with_identity("m", loaded.version), "the gap changed nothing");
    for change in &changes[1..] {
        assert!(matches!(carry(&mut source, &mut write, change).expect("in order"), Applied::Applied(_)));
    }
    write.commit().expect("commit");
    let source_id = source.read().expect("read").resolve(Resource::<Message>::CODE, "m", LOCAL).expect("resolve").expect("present");
    let expected = source.read().expect("read").load_snapshot(source_id).expect("snapshot");
    assert_eq!(target.read().expect("read").load_snapshot(id).expect("snapshot"), expected);
}

// Behaviour (#3338 review, typed refusals before any statement): a create for a resource whose
// root row exists is `Exists`, and writes nothing.
#[test]
fn duplicate_creates_are_refused() {
    let mut source = store();
    let mut write = source.write().expect("write");
    write.insert("c", &Dossier::sample(0), &origin()).expect("insert");
    write.commit().expect("commit");
    let insert = first_change(&mut source, LOCAL);

    let mut target = replica();
    let mut write = target.write().expect("write");
    carry_changes(&mut source, &mut write, std::slice::from_ref(&insert));
    write.apply(&insert).expect("insert");
    let again = Event { home_seq: insert.home_seq + 1, prev_seq: insert.home_seq, ..insert.clone() };
    assert!(matches!(write.apply(&again), Err(StoreError::Exists { name, .. }) if name == "c"));
    let id = write.resolve(Dossier::CODE, "c", LOCAL).expect("resolve").expect("present");
    assert_eq!(write.load::<Dossier>(id).expect("load").expect("present").version, insert.home_seq);
}

// Behaviour (one limit rule for every listing): a limit of 0 is refused; a page never exceeds the
// limit asked, and a limit above `MAX_PAGE` is lowered to it.
#[test]
fn change_pages_respect_their_limit() {
    let mut source = store();
    write_history(&mut source, "m", &["second", "third"]);
    let mut read = source.read().expect("read");
    assert!(matches!(read.changes_since(LOCAL, 0, 0), Err(StoreError::ZeroLimit)));
    assert_eq!(read.changes_since(LOCAL, 0, 2).expect("page").len(), 2);
    let id = read.resolve(Resource::<Message>::CODE, "m", LOCAL).expect("resolve").expect("present");
    assert!(matches!(read.changes(id, 0, 0), Err(StoreError::ZeroLimit)));
    assert_eq!(read.changes(id, 0, u32::MAX).expect("page").len(), 3);
}

// Behaviour: a home numbers each change once. A change for another resource that reuses a
// sequence already logged for this home passes the per-identity checks, so it is refused as
// `ReusedSequence` before any write, not as a raw constraint error from the log append.
#[test]
fn a_reused_home_sequence_is_refused() {
    let mut source = store();
    let mut write = source.write().expect("write");
    write.insert("a", &message("a"), &origin()).expect("insert");
    write.commit().expect("commit");
    let change = first_change(&mut source, LOCAL);
    let mut target = replica();
    let mut write = target.write().expect("write");
    carry_changes(&mut source, &mut write, std::slice::from_ref(&change));
    assert!(matches!(write.apply(&change), Ok(Applied::Applied(_))));
    let reused = Event { name: "b".into(), ..change.clone() };
    let refused = write.apply(&reused);
    assert!(
        matches!(&refused, Err(StoreError::MalformedEvent(Malformed::ReusedSequence { home_seq, .. })) if *home_seq == change.home_seq),
        "{refused:?}"
    );
    assert_eq!(write.resolve(Resource::<Message>::CODE, "b", LOCAL).expect("resolve"), None);
    write.commit().expect("commit");
}

// Behaviour (MAX_CHANGES_PAGE_BYTES): a page of a home's entries, or of one record's, stops before
// the entry that would take it past the byte budget, yet always holds one entry, so paging with a
// budget below every entry still walks the whole log, one entry per page.
#[test]
fn change_pages_respect_their_byte_budget() {
    let mut source = store();
    write_history(&mut source, "m", &["second", "third"]);
    let changes = log(&mut source, LOCAL);
    let with_budget = |store: Store, bytes: usize| {
        let options = StoreOptions { change_page_bytes: bytes, ..StoreOptions::default() };
        store.restarted(LOCAL, registry(), options).expect("reopen")
    };
    let mut store = with_budget(source, usize::MAX);
    assert_eq!(store.read().expect("read").changes_since(LOCAL, 0, 100).expect("page"), changes);
    let mut store = with_budget(store, 1);
    let id = store.read().expect("read").resolve(Resource::<Message>::CODE, "m", LOCAL).expect("resolve").expect("present");
    let mut walked = Vec::new();
    let mut after = 0;
    loop {
        let page = store.read().expect("read").changes(id, after, 100).expect("page");
        let Some(last) = page.last() else { break };
        assert_eq!(page.len(), 1);
        after = last.home_seq;
        assert_eq!(page, store.read().expect("read").changes_since(LOCAL, page[0].home_seq - 1, 100).expect("the home's page"));
        walked.extend(page);
    }
    assert_eq!(walked, changes);
}

// Behaviour (#3338 review): the impossible sequence 0 is refused, and a replay at or below a
// record's sequence is `Duplicate` even when its `prev_seq` no longer matches: duplicate takes
// precedence over gap.
#[test]
fn a_replayed_entry_is_a_duplicate_before_it_is_a_gap() {
    let mut source = Store::in_memory("elsewhere", registry()).expect("open");
    write_history(&mut source, "ghost", &["second"]);
    let changes = log(&mut source, "elsewhere");

    let mut target = replica();
    let mut write = target.write().expect("write");
    let zero = Event { home_seq: 0, ..changes[0].clone() };
    assert!(matches!(carry(&mut source, &mut write, &zero), Err(StoreError::MalformedEvent(Malformed::Sequence { home_seq: 0 }))));
    for change in &changes {
        carry(&mut source, &mut write, change).expect("apply");
    }
    let stale = Event { prev_seq: 999, ..changes[1].clone() };
    assert!(matches!(carry(&mut source, &mut write, &stale).expect("duplicate"), Applied::Duplicate(_)));
    let stale_first = Event { prev_seq: 7, ..changes[0].clone() };
    assert!(matches!(carry(&mut source, &mut write, &stale_first).expect("duplicate"), Applied::Duplicate(_)));
    write.commit().expect("commit");
}

// Behaviour (#5845): a page of a kind's newest entries reads those entries alone, however long the
// log is: neither older ones nor another kind's, whose bodies here do not decode, are read.
#[test]
fn a_page_of_a_kinds_log_reads_no_more_than_its_entries() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("engine.sqlite");
    let mut store = Store::open(&path, LOCAL, registry()).expect("open");
    let mut add = |name: &str, session: bool| {
        let mut write = store.write().expect("write");
        match session {
            true => drop(write.insert(name, &agent_session::sample(), &origin()).expect("insert")),
            false => drop(write.insert(name, &messages::sample(), &origin()).expect("insert")),
        }
        write.commit().expect("commit");
    };
    add("session", true);
    (0..30).for_each(|at| add(&format!("m{at:02}"), false));
    let damaged =
        rusqlite::Connection::open(&path).expect("SQLite").execute("UPDATE entry SET body = x'00' WHERE name < 'm26'", []).expect("damage");
    assert_eq!(damaged, 26);

    let read = |table: &str, order, limit| store.log_read(table, order, None, None, limit);
    let page = read("message.log", LogOrder::Newest, 3).expect("the newest page");
    let names: Vec<&Value> = page.rows.iter().map(|row| &row[2]).collect();
    assert_eq!(names, ["m29", "m28", "m27"].map(|name| Value::Text(name.into())).iter().collect::<Vec<_>>());
    assert!(page.next.is_some(), "more follow");
    assert_eq!(read("agent_session.log", LogOrder::Newest, 100).expect("the session's log").rows.len(), 1);
    assert!(read("message.log", LogOrder::Newest, 100).is_err(), "the older entries do not read");
}
