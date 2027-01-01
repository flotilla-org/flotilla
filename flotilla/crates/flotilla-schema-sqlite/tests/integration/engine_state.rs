//! The engine state's contract (#5081): one suite, run through `EngineState` alone against the
//! in-memory backend and the SQLite one. Logs are written by today's store, so each backend is also
//! checked against the records the store holds after the same writes.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_schema::{
    by::asked,
    engine::{
        snapshot::{part_documents, PartWriter, SnapshotDocument, SnapshotDocumentError, SnapshotRecord, SnapshotTable},
        EngineState, Entry, SnapshotPart, StateRecord, Why,
    },
    By, Hash, Kind, KindCode, KindRegistry, Value,
};
use flotilla_schema_sqlite::{MemoryState, ResourceId, SqliteState, Stamp, Store, StoreOptions, Write};
use hegel::{generators as gs, TestCase};
use rusqlite::Connection;

pub(crate) use crate::fixtures::states::{apply_all, changes_of, entries_of, Documents};
use crate::fixtures::{
    addr, message, origin, registry, store, AgentSession, AwaitingReply, Convoy, Dossier, Fixture, Message, Person, Pick, Promise,
    Referral, Resource, Service, TerminalSession, Ticket, Vessel, LOCAL,
};

/// The backends, each empty, for `kinds`.
pub(crate) fn backends(kinds: &dyn Fn() -> KindRegistry) -> Vec<(&'static str, Box<dyn EngineState>)> {
    vec![("memory", Box::new(MemoryState::new(&kinds()))), ("sqlite", sqlite_state(kinds()))]
}

pub(crate) fn sqlite_state(kinds: KindRegistry) -> Box<dyn EngineState> {
    Box::new(SqliteState::open(Connection::open_in_memory().expect("memory database"), kinds).expect("sqlite state"))
}

/// One generated write to slot `live` of kind `K`: insert when absent (or expunge what a delete
/// left), else an edge when one applies, a spec edit, or a delete.
fn step<K: Fixture>(tc: &TestCase, write: &mut Write<'_>, live: &mut Option<Stamp>, gone: &mut Option<ResourceId>, name: &str) {
    match *live {
        None => {
            if let Some(id) = gone.take() {
                if tc.draw(gs::booleans()) {
                    // Refused while another record refers to it; the delete stays.
                    let _ = write.expunge::<K>(id, &origin());
                    return;
                }
            }
            *live = Some(write.insert(name, &K::generate(tc, Pick::Draw), &origin()).expect("insert"));
        }
        Some(stamp) => {
            let current = write.load::<K>(stamp.id).expect("load").expect("present");
            match tc.draw(gs::integers::<u8>().min_value(0).max_value(5)) {
                0..=2 => {
                    if let Some((edge, _)) = current.value.edge(tc, Pick::Draw) {
                        let change = flotilla_schema::NewChange::new("edger", edge.at());
                        *live = Some(write.apply_edge(stamp, edge, &change).expect("edge"));
                    }
                }
                3 | 4 => *live = Some(write.update(&current, &current.value.evolve(tc, Pick::Draw), &origin()).expect("update")),
                _ => {
                    write.delete::<K>(stamp, &origin()).expect("delete");
                    *live = None;
                    *gone = Some(stamp.id);
                }
            }
        }
    }
}

/// The kinds the slots cover.
pub(crate) fn codes() -> Vec<KindCode> {
    vec![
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
}

/// A store written by a generated run of writes over two names of every kind.
pub(crate) fn written(tc: &TestCase, most: usize) -> Store {
    write_run(tc, most, None)
}

/// The entries of a generated run of writes as the engine's log holds them: every entry written,
/// an expunged record's earlier ones included, which today's store drops with its expunge. Each
/// write is committed on its own, so each is read before a later expunge drops it.
pub(crate) fn written_whole(tc: &TestCase, most: usize) -> Vec<Entry> {
    let mut whole = BTreeMap::new();
    let mut keep = |source: &mut Store| whole.extend(entries_of(source, LOCAL).into_iter().map(|entry| (entry.position(), entry)));
    let mut source = write_run(tc, most, Some(&mut keep));
    keep(&mut source);
    whole.into_values().collect()
}

/// [`written`]; with `committed`, every write is committed on its own and `committed` called after
/// each commit but the last.
fn write_run(tc: &TestCase, most: usize, mut committed: Option<&mut dyn FnMut(&mut Store)>) -> Store {
    let slots: Vec<(KindCode, String)> = codes().into_iter().flat_map(|code| (0..2).map(move |n| (code, format!("r{n}")))).collect();
    let mut source = store();
    let mut live: Vec<Option<Stamp>> = vec![None; slots.len()];
    let mut gone: Vec<Option<ResourceId>> = vec![None; slots.len()];
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(most));
    let mut write = source.write().expect("write");
    for _ in 0..steps {
        let slot = tc.draw(gs::integers::<usize>().min_value(0).max_value(slots.len() - 1));
        let (code, name) = &slots[slot];
        let (live, gone) = (&mut live[slot], &mut gone[slot]);
        let by = tc.draw(gs::sampled_from(vec![By::Nobody, By::NotKnown, By::person("ada"), By::person("grace")]));
        asked(by, || match *code {
            Resource::<Message>::CODE => step::<Resource<Message>>(tc, &mut write, live, gone, name),
            Resource::<AgentSession>::CODE => step::<Resource<AgentSession>>(tc, &mut write, live, gone, name),
            Resource::<Person>::CODE => step::<Resource<Person>>(tc, &mut write, live, gone, name),
            Resource::<Service>::CODE => step::<Resource<Service>>(tc, &mut write, live, gone, name),
            Resource::<Promise>::CODE => step::<Resource<Promise>>(tc, &mut write, live, gone, name),
            Resource::<AwaitingReply>::CODE => step::<Resource<AwaitingReply>>(tc, &mut write, live, gone, name),
            Resource::<Convoy>::CODE => step::<Resource<Convoy>>(tc, &mut write, live, gone, name),
            Ticket::CODE => step::<Ticket>(tc, &mut write, live, gone, name),
            Referral::CODE => step::<Referral>(tc, &mut write, live, gone, name),
            Dossier::CODE => step::<Dossier>(tc, &mut write, live, gone, name),
            Resource::<Vessel>::CODE => step::<Resource<Vessel>>(tc, &mut write, live, gone, name),
            _ => step::<TerminalSession>(tc, &mut write, live, gone, name),
        });
        if let Some(committed) = &mut committed {
            write.commit().expect("commit");
            committed(&mut source);
            write = source.write().expect("write");
        } else if tc.draw(gs::booleans()) {
            write.commit().expect("commit");
            write = source.write().expect("write");
        }
    }
    write.commit().expect("commit");
    source
}

/// Each record of `code` the store holds at `home`, as a state should hold it, and the deleted ones.
fn source_kind(source: &mut Store, home: &str, code: KindCode) -> (Vec<StateRecord>, Vec<(String, u64)>) {
    let mut read = source.read().expect("read");
    let mut records = Vec::new();
    let mut deleted = Vec::new();
    for id in read.identity_page(home, code, None, 1000).expect("identities") {
        match read.load_snapshot(id).expect("snapshot") {
            Some(snapshot) => {
                let mut rows = snapshot.rows;
                rows.objects.clear();
                rows.sort();
                records.push(StateRecord {
                    kind: code,
                    name: snapshot.name,
                    position: snapshot.version,
                    created: read.created(id).expect("created"),
                    made_by: snapshot.made_by,
                    why: read.last_change(id).expect("change").as_ref().map(Why::from),
                    rows,
                    unread: snapshot.unread,
                });
            }
            None => {
                let (identity, seq) = read.identity(id).expect("identity").expect("held");
                if seq > 0 {
                    deleted.push((identity.name, seq));
                }
            }
        }
    }
    records.sort_by(|left, right| left.name.cmp(&right.name));
    deleted.sort();
    (records, deleted)
}

/// Every kind's records and deleted records of `home`, as `state` holds them.
/// One kind's records and deleted records of a log.
pub(crate) type HeldKind = (KindCode, Vec<StateRecord>, Vec<(String, u64)>);

pub(crate) fn held(state: &mut dyn EngineState, home: &str) -> Vec<HeldKind> {
    codes()
        .into_iter()
        .map(|code| (code, state.records(home, code).expect("records"), state.deleted(home, code).expect("deleted")))
        .collect()
}

fn objects(records: &[StateRecord], into: &mut BTreeSet<Hash>) {
    for record in records {
        for row in record.rows.tables.iter().flatten() {
            into.extend(row.key.iter().chain(&row.values).filter_map(|value| match value {
                Value::Object(hash) => Some(*hash),
                _ => None,
            }));
        }
    }
}

// Behaviour: applying a store's log, change by change and event by event in position order, leaves
// each backend holding every record the store holds (rows, the position of its last write, its
// creation time, why it is as it is, whether it is unread), the records deleted and not expunged at
// their delete's position, the log's position, the documents its rows name, and no document
// bytes. Both backends then write byte-identical snapshots. Writes are generated over every fixture
// kind: creates, edges, spec edits, deletes, re-creates and expunges.
#[hegel::test]
fn each_backend_holds_what_the_store_holds_after_its_log(tc: TestCase) {
    let mut source = written(&tc, 24);
    let entries = entries_of(&mut source, LOCAL);
    let changes = changes_of(&entries);
    let expected: Vec<_> = codes()
        .into_iter()
        .map(|code| {
            let (records, deleted) = source_kind(&mut source, LOCAL, code);
            (code, records, deleted)
        })
        .collect();
    let mut named = BTreeSet::new();
    for (_, records, _) in &expected {
        objects(records, &mut named);
    }
    let mut snapshots = Vec::new();
    for (backend, mut state) in backends(&registry) {
        apply_all(&mut *state, &entries, &changes);
        assert_eq!(held(&mut *state, LOCAL), expected, "{backend}");
        assert_eq!(state.position(LOCAL).expect("position"), entries.last().map_or(0, Entry::position), "{backend}");
        assert_eq!(state.documents(LOCAL).expect("documents"), named, "{backend}");
        assert_eq!(state.logs().expect("logs"), [LOCAL], "{backend}");
        snapshots.push(state.snapshot(LOCAL).expect("snapshot"));
    }
    assert_eq!(snapshots[0], snapshots[1], "both backends write the same snapshot");
}

// Behaviour: a snapshot taken after any prefix of a log, restored into an empty state of either
// backend with the rest of the log applied on top, gives the same state as applying every entry:
// the same records, deleted records and position, and the same snapshot bytes. Each backend reads
// the other's snapshots. A replayed entry the snapshot already holds is refused and changes nothing.
#[hegel::test]
fn a_snapshot_and_the_entries_after_it_give_the_state_of_every_entry(tc: TestCase) {
    let mut source = written(&tc, 24);
    let entries = entries_of(&mut source, LOCAL);
    let changes = changes_of(&entries);
    let documents = Documents::of(&entries);
    let cut = tc.draw(gs::integers::<usize>().min_value(0).max_value(entries.len()));
    let mut whole = MemoryState::new(&registry());
    apply_all(&mut whole, &entries, &changes);
    let expected = held(&mut whole, LOCAL);
    let expected_snapshot = whole.snapshot(LOCAL).expect("snapshot");
    for (from, mut early) in backends(&registry) {
        apply_all(&mut *early, &entries[..cut], &changes);
        let position = early.position(LOCAL).expect("position");
        let parts = early.snapshot(LOCAL).expect("snapshot");
        for (to, mut late) in backends(&registry) {
            late.restore(LOCAL, position, &parts, &documents).expect("restore");
            assert_eq!(late.position(LOCAL).expect("position"), position, "{from} to {to}");
            if let Some(held_entry) = entries[..cut].last() {
                let change = match held_entry {
                    Entry::Event(event) => changes.get(&event.change),
                    Entry::Change(_) => None,
                };
                assert!(late.apply(held_entry, change).is_err(), "{from} to {to}: an entry the snapshot holds is refused");
            }
            apply_all(&mut *late, &entries[cut..], &changes);
            assert_eq!(held(&mut *late, LOCAL), expected, "{from} to {to}, cut at {cut}");
            assert_eq!(late.snapshot(LOCAL).expect("snapshot"), expected_snapshot, "{from} to {to}, cut at {cut}");
        }
    }
}

pub(crate) mod earlier {
    use flotilla_schema::{State, Stored, Unknown};

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Stored)]
    pub enum Phase {
        #[store(code = "c1")]
        Open,
        #[store(code = "c2")]
        Closed,
        #[store(unknown)]
        Unknown(Unknown),
    }

    #[derive(Debug, Clone, PartialEq, Stored)]
    #[store(kind = "Ticket", code = "k1")]
    pub struct Ticket {
        pub title: String,
        #[store(state)]
        pub phase: State<Phase>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Stored)]
    #[store(kind = "Pass", code = "k4", closed)]
    pub struct Pass {
        pub holder: String,
    }
}

pub(crate) mod later {
    use flotilla_schema::{State, Stored};

    #[derive(Debug, Clone, PartialEq, Stored)]
    #[store(kind = "Ticket", code = "k1")]
    pub struct Ticket {
        pub title: String,
        #[store(state)]
        pub phase: State<super::earlier::Phase>,
        pub owner: Option<String>,
        #[store(child)]
        pub labels: Vec<String>,
    }

    #[derive(Debug, Clone, PartialEq, Stored)]
    #[store(kind = "Note", code = "k2")]
    pub struct Note {
        pub body: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Stored)]
    #[store(kind = "Pass", code = "k4", closed)]
    pub struct Pass {
        pub holder: String,
        pub gate: Option<String>,
    }
}

/// A later build that added a column that may not be empty and has no default.
mod required {
    use flotilla_schema::{State, Stored};

    #[derive(Debug, Clone, PartialEq, Stored)]
    #[store(kind = "Ticket", code = "k1")]
    pub struct Ticket {
        pub title: String,
        #[store(state)]
        pub phase: State<super::earlier::Phase>,
        pub rank: u64,
    }
}

pub(crate) fn earlier_kinds() -> KindRegistry {
    let mut kinds = KindRegistry::new();
    kinds.register::<earlier::Ticket>().expect("earlier ticket");
    kinds.register::<earlier::Pass>().expect("earlier pass");
    kinds
}

pub(crate) fn later_kinds() -> KindRegistry {
    let mut kinds = KindRegistry::new();
    kinds.register::<later::Ticket>().expect("later ticket");
    kinds.register::<later::Note>().expect("note");
    kinds.register::<later::Pass>().expect("later pass");
    kinds
}

fn required_kinds() -> KindRegistry {
    let mut kinds = KindRegistry::new();
    kinds.register::<required::Ticket>().expect("required ticket");
    kinds
}

/// A later build's log: tickets with an owner and labels, a note and passes with a gate, then a
/// spec edit to one ticket's title alone, which an earlier build reads whole.
pub(crate) fn later_log() -> (Vec<Entry>, usize) {
    let mut source = Store::in_memory(LOCAL, later_kinds()).expect("later store");
    let ticket = |title: &str, owner: Option<&str>, labels: &[&str]| later::Ticket {
        title: title.into(),
        phase: flotilla_schema::State::new(earlier::Phase::Open, flotilla_schema::Timestamp(5)),
        owner: owner.map(str::to_owned),
        labels: labels.iter().map(|label| (*label).to_owned()).collect(),
    };
    let mut write = source.write().expect("write");
    let first = write.insert("t1", &ticket("first", Some("ana"), &["red", "blue"]), &origin()).expect("t1");
    write.insert("t2", &ticket("second", None, &[]), &origin()).expect("t2");
    write.insert("n1", &later::Note { body: "a note".into() }, &origin()).expect("n1");
    write.insert("p1", &later::Pass { holder: "bo".into(), gate: Some("north".into()) }, &origin()).expect("p1");
    write.insert("p2", &later::Pass { holder: "cy".into(), gate: None }, &origin()).expect("p2");
    write.commit().expect("commit");
    let cut = entries_of(&mut source, LOCAL).len();
    let mut write = source.write().expect("write");
    let current = write.load::<later::Ticket>(first.id).expect("load").expect("t1");
    let next = later::Ticket { title: "first, renamed".into(), ..current.value.clone() };
    write.update(&current, &next, &origin()).expect("edit");
    write.commit().expect("commit");
    (entries_of(&mut source, LOCAL), cut)
}

fn part<'p>(parts: &'p [SnapshotPart], kind: &str) -> &'p SnapshotPart {
    parts.iter().find(|part| part.kind == kind).unwrap_or_else(|| panic!("a part of {kind}"))
}

// Behaviour: a snapshot holding a kind, a column and a table this build does not declare is read
// by name, and what this build does not declare is written back into its next snapshot as it was
// read, also after an entry this build applies moves the record: a later build that reads that
// snapshot holds exactly what it holds from its own log. A closed kind's record holding an
// undeclared value reads as unread here, and the snapshot written back does not mark it unread for
// the later build. Each backend plays the earlier build.
#[test]
fn a_snapshot_keeps_what_this_build_does_not_declare() {
    let (entries, cut) = later_log();
    let changes = changes_of(&entries);
    let documents = Documents::of(&entries);
    let mut later_whole = MemoryState::new(&later_kinds());
    apply_all(&mut later_whole, &entries, &changes);
    let later_snapshot = later_whole.snapshot(LOCAL).expect("later snapshot");
    let mut later_early = MemoryState::new(&later_kinds());
    apply_all(&mut later_early, &entries[..cut], &changes);
    let position = later_early.position(LOCAL).expect("position");
    let written_later = later_early.snapshot(LOCAL).expect("later snapshot");
    for (backend, mut earlier) in backends(&earlier_kinds) {
        earlier.restore(LOCAL, position, &written_later, &documents).expect("an earlier build reads a later snapshot");
        let t1 = earlier.record(LOCAL, earlier::Ticket::CODE, "t1").expect("read").expect("t1");
        assert_eq!(t1.rows.tables.len(), 1, "{backend}: the earlier ticket has one table");
        assert!(!t1.unread, "{backend}: an open kind is read as far as it is declared");
        let p1 = earlier.record(LOCAL, earlier::Pass::CODE, "p1").expect("read").expect("p1");
        assert!(p1.unread, "{backend}: a closed kind's record with an undeclared value is unread");
        let p2 = earlier.record(LOCAL, earlier::Pass::CODE, "p2").expect("read").expect("p2");
        assert!(!p2.unread, "{backend}: an undeclared column left empty leaves the record read");
        apply_all(&mut *earlier, &entries[cut..], &changes);
        let rewritten = earlier.snapshot(LOCAL).expect("earlier snapshot");
        assert_eq!(part(&rewritten, "k2"), part(&written_later, "k2"), "{backend}: an unknown kind's part is kept whole");
        let mut later = MemoryState::new(&later_kinds());
        later.restore(LOCAL, earlier.position(LOCAL).expect("position"), &rewritten, &documents).expect("the later build reads it back");
        assert_eq!(later.snapshot(LOCAL).expect("snapshot"), later_snapshot, "{backend}: nothing undeclared is lost");
        assert!(!later.record(LOCAL, later::Pass::CODE, "p1").expect("read").expect("p1").unread, "{backend}");
    }
}

// Behaviour: a later build reads an earlier build's snapshot, whose parts lack a column it added:
// an optional column is empty and a child table has no rows. A column that may not be empty and
// has no default refuses the whole snapshot, and the state is left as it was.
#[test]
fn a_missing_column_is_empty_and_a_missing_required_column_refuses_the_snapshot() {
    let mut source = Store::in_memory(LOCAL, earlier_kinds()).expect("earlier store");
    let mut write = source.write().expect("write");
    write
        .insert(
            "t1",
            &earlier::Ticket {
                title: "old".into(),
                phase: flotilla_schema::State::new(earlier::Phase::Open, flotilla_schema::Timestamp(1)),
            },
            &origin(),
        )
        .expect("insert");
    write.commit().expect("commit");
    let entries = entries_of(&mut source, LOCAL);
    let changes = changes_of(&entries);
    let mut earlier = MemoryState::new(&earlier_kinds());
    apply_all(&mut earlier, &entries, &changes);
    let position = earlier.position(LOCAL).expect("position");
    let parts = earlier.snapshot(LOCAL).expect("snapshot");
    for (backend, mut later) in backends(&later_kinds) {
        later.restore(LOCAL, position, &parts, &Documents::default()).expect("restore");
        let t1 = later.record(LOCAL, later::Ticket::CODE, "t1").expect("read").expect("t1");
        assert_eq!(t1.rows.tables[1], [], "{backend}: no labels");
        assert!(t1.rows.tables[0][0].values.contains(&Value::Null), "{backend}: the owner is empty");
    }
    for (backend, mut required) in backends(&required_kinds) {
        let refused = required.restore(LOCAL, position, &parts, &Documents::default());
        assert!(refused.is_err(), "{backend}: a missing required column refuses");
        assert_eq!(required.logs().expect("logs"), Vec::<String>::new(), "{backend}: nothing was restored");
    }
}

// Behaviour: a part that is not a snapshot document, or names another kind than it is stored as,
// refuses the whole snapshot: the state keeps what it held and its position.
#[test]
fn an_unreadable_part_refuses_the_snapshot_and_leaves_the_state() {
    let mut source = store();
    let mut write = source.write().expect("write");
    write.insert("m1", &message::sample(), &origin()).expect("insert");
    write.commit().expect("commit");
    let entries = entries_of(&mut source, LOCAL);
    let changes = changes_of(&entries);
    let documents = Documents::of(&entries);
    for (backend, mut state) in backends(&registry) {
        apply_all(&mut *state, &entries, &changes);
        let before = held(&mut *state, LOCAL);
        let mut parts = state.snapshot(LOCAL).expect("snapshot");
        let good = parts.clone();
        parts.push(SnapshotPart { kind: Resource::<Person>::CODE.as_str().to_owned(), body: vec![0xff, 0x00] });
        assert!(state.restore(LOCAL, 99, &parts, &documents).is_err(), "{backend}: garbage is refused");
        let mut renamed = good.clone();
        renamed[0].kind = Resource::<Person>::CODE.as_str().to_owned();
        assert!(state.restore(LOCAL, 99, &renamed, &documents).is_err(), "{backend}: a part of another kind is refused");
        assert_eq!(held(&mut *state, LOCAL), before, "{backend}");
        assert_eq!(state.position(LOCAL).expect("position"), entries.last().map_or(0, Entry::position), "{backend}");
    }
}

// Behaviour: a snapshot document is canonical: decoding and encoding it again gives the same
// bytes, a field it does not know is ignored, and a document of a later format is refused.
#[test]
fn the_snapshot_document_is_canonical_and_read_additively() {
    let mut source = store();
    let mut write = source.write().expect("write");
    write.insert("m1", &message::sample(), &origin()).expect("insert");
    write.commit().expect("commit");
    let entries = entries_of(&mut source, LOCAL);
    let mut state = MemoryState::new(&registry());
    apply_all(&mut state, &entries, &changes_of(&entries));
    let parts = state.snapshot(LOCAL).expect("snapshot");
    let document = SnapshotDocument::decode(&parts[0].body).expect("decode");
    assert_eq!(document.encode().expect("encode"), parts[0].body);
    assert!(document.tables.first().is_some_and(|root: &SnapshotTable| root.path.is_empty()));
    #[derive(serde::Serialize)]
    struct Later<'d> {
        #[serde(flatten)]
        document: &'d SnapshotDocument,
        later: u64,
    }
    let with_field = flotilla_cbor::to_vec(&Later { document: &document, later: 7 }, &flotilla_schema::engine::snapshot::SNAPSHOT_LIMITS)
        .expect("encode");
    assert_eq!(SnapshotDocument::decode(&with_field).expect("decode"), document);
    let newer = SnapshotDocument { v: 2, ..document };
    assert!(SnapshotDocument::decode(&newer.encode().expect("encode")).is_err());
}

// Behaviour: a part written a record at a time, of more records and deleted ones than one byte
// counts, is the bytes its document encodes to whole, and gives the documents its records name.
#[test]
fn a_part_written_a_record_at_a_time_is_the_document_whole() {
    let mut source = store();
    for n in 0..600 {
        let mut write = source.write().expect("write");
        let stamp = write.insert(&format!("m{n}"), &message::sample_in(addr(&format!("inbox-{n}"))), &origin()).expect("insert");
        if n % 2 == 0 {
            write.delete::<Resource<Message>>(stamp, &origin()).expect("delete");
        }
        write.commit().expect("commit");
    }
    let entries = entries_of(&mut source, LOCAL);
    for (backend, mut state) in backends(&registry) {
        apply_all(&mut *state, &entries, &changes_of(&entries));
        let parts = state.snapshot(LOCAL).expect("snapshot");
        let part = part(&parts, "ms");
        let document = SnapshotDocument::decode(&part.body).expect("decode");
        assert_eq!((document.records.len(), document.deleted.len()), (300, 300), "{backend}");
        assert!(document.encode().expect("encode") == part.body, "{backend}: the same bytes");
        let mut named = BTreeSet::new();
        part_documents(&part.body[..], &mut |hash| named.extend([hash])).expect("documents");
        assert!(!named.is_empty());
        assert_eq!(named, state.documents(LOCAL).expect("the state's documents"), "{backend}");
        assert!(part_documents(&part.body[..part.body.len() - 1], &mut |_| {}).is_err(), "{backend}: a part cut short is refused");
    }
}

// Behaviour: a record a start would read otherwise than it is written, or could not read, refuses
// the part, naming the record; so does a part that ends with fewer records than it said.
#[test]
fn a_record_that_would_not_read_back_the_same_refuses_the_part() {
    let record =
        |n: &str| SnapshotRecord { n: n.into(), s: 1, c: None, m: By::Nobody, w: None, r: vec![vec![vec![Value::Int(1)]]], u: false };
    let mut parts: Vec<SnapshotPart> = Vec::new();
    let mut part = PartWriter::begin(&mut parts, "k9", &[], std::iter::empty(), 3).expect("begin");
    part.record(&record("same"), Ok).expect("the same");
    let lost = part.record(&record("lost"), |read| Ok(SnapshotRecord { r: vec![Vec::new()], ..read }));
    assert!(matches!(&lost, Err(SnapshotDocumentError::Differs { record }) if record == "lost"), "{lost:?}");
    let refused = part.record(&record("refused"), |_| Err(std::io::Error::other("no such column").into()));
    assert!(refused.is_err_and(|error| error.to_string().contains("no such column")));
    let large = SnapshotRecord { r: vec![vec![vec![Value::Blob(vec![0; 1024 * 1024 + 1])]]], ..record("large") };
    assert!(part.record(&large, Ok).is_err(), "a value over a reader's limit");
    assert!(part.end().is_err(), "two of three records are missing");
}

/// A build whose badges are red alone.
mod red {
    use flotilla_schema::Stored;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Stored)]
    pub enum Colour {
        #[store(code = "r")]
        Red,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Stored)]
    #[store(kind = "Badge", code = "k5", closed)]
    pub struct Badge {
        pub holder: String,
        pub colour: Colour,
        #[store(child)]
        pub worn: Vec<Colour>,
    }
}

/// A later build, which made them blue too.
mod blue {
    use flotilla_schema::Stored;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Stored)]
    pub enum Colour {
        #[store(code = "r")]
        Red,
        #[store(code = "b")]
        Blue,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Stored)]
    #[store(kind = "Badge", code = "k5", closed)]
    pub struct Badge {
        pub holder: String,
        pub colour: Colour,
        #[store(child)]
        pub worn: Vec<Colour>,
    }
}

fn red_kinds() -> KindRegistry {
    let mut kinds = KindRegistry::new();
    kinds.register::<red::Badge>().expect("badge");
    kinds
}

fn blue_kinds() -> KindRegistry {
    let mut kinds = KindRegistry::new();
    kinds.register::<blue::Badge>().expect("badge");
    kinds
}

// Behaviour (#5339, #5081): a value of a form this build does not know, in a column it does, costs
// only its record. Each backend, playing the build that cannot decode it, keeps the record's rows as
// they were written, not marked unread though its kind is closed; applies later entries to them,
// one that leaves the value alone among them; and writes them into its next snapshot unchanged,
// which either backend starts from into the same state. A build that can decode the value reads the
// record from that snapshot with no repair, and the record that always read reads throughout.
#[test]
fn a_record_that_does_not_decode_costs_only_itself() {
    use blue::{Badge, Colour::*};
    let mut source = Store::in_memory(LOCAL, blue_kinds()).expect("the later build's store");
    let mut write = source.write().expect("write");
    let badge = |holder: &str, colour, worn: &[_]| Badge { holder: holder.into(), colour, worn: worn.to_vec() };
    write.insert("made", &badge("ana", Blue, &[Red]), &origin()).expect("made with it");
    let turned = write.insert("turned", &badge("bo", Red, &[Red]), &origin()).expect("made without it");
    write.insert("whole", &badge("cy", Red, &[Red]), &origin()).expect("never with it");
    write.commit().expect("commit");
    let cuts = [entries_of(&mut source, LOCAL).len()];
    let edit = |source: &mut Store, id, next: Badge| {
        let mut write = source.write().expect("write");
        let current = write.load::<Badge>(id).expect("load").expect("held");
        write.update(&current, &next, &origin()).expect("edit");
        write.commit().expect("commit");
    };
    edit(&mut source, turned.id, badge("bo", Blue, &[Red, Blue]));
    let cuts = [cuts[0], entries_of(&mut source, LOCAL).len()];
    edit(&mut source, turned.id, badge("di", Blue, &[Red, Blue]));
    let entries = entries_of(&mut source, LOCAL);
    let changes = changes_of(&entries);
    let (expected, _) = source_kind(&mut source, LOCAL, Badge::CODE);

    let read = |store: &mut Store, name: &str| {
        let mut read = store.read().expect("read");
        let id = read.resolve(Badge::CODE, name, LOCAL).expect("resolve").expect("held");
        read.load::<red::Badge>(id).map(|badge| badge.expect("held").value)
    };
    for (backend, mut whole) in backends(&red_kinds) {
        apply_all(&mut *whole, &entries, &changes);
        assert_eq!(whole.records(LOCAL, Badge::CODE).expect("records"), expected, "{backend}: the rows as they were written");
        assert!(expected.iter().all(|record| !record.unread), "{backend}: a value of an unknown form is no undeclared part");
        let snapshot = whole.snapshot(LOCAL).expect("snapshot");
        for cut in cuts {
            for (onto, mut late) in backends(&red_kinds) {
                let (_, mut early) = backends(&red_kinds).into_iter().find(|(name, _)| *name == backend).expect("the backend");
                apply_all(&mut *early, &entries[..cut], &changes);
                let position = early.position(LOCAL).expect("position");
                late.restore(LOCAL, position, &early.snapshot(LOCAL).expect("snapshot"), &Documents::default()).expect("restore");
                apply_all(&mut *late, &entries[cut..], &changes);
                assert_eq!(late.records(LOCAL, Badge::CODE).expect("records"), expected, "{backend} to {onto}, cut at {cut}");
                assert_eq!(late.snapshot(LOCAL).expect("snapshot"), snapshot, "{backend} to {onto}, cut at {cut}");
            }
        }
        for (onto, mut can) in backends(&blue_kinds) {
            can.restore(LOCAL, entries.last().expect("entries").position(), &snapshot, &Documents::default()).expect("restore");
            assert_eq!(can.records(LOCAL, Badge::CODE).expect("records"), expected, "{backend} to {onto} that can decode it");
        }
    }

    // The same through a store: the reads refuse the two alone, from the log and from a snapshot.
    let mut store = source.restarted(LOCAL, red_kinds(), StoreOptions::default()).expect("the build that cannot decode it");
    for from in ["the log", "a snapshot"] {
        assert_eq!(read(&mut store, "whole").expect("reads").holder, "cy", "from {from}");
        for name in ["made", "turned"] {
            assert!(read(&mut store, name).is_err(), "{name} from {from}");
        }
        store.snapshot_now().expect("a snapshot");
        store = store.restarted(LOCAL, red_kinds(), StoreOptions::default()).expect("restart");
        assert!(store.started()[0].snapshot.is_some(), "started from a snapshot");
    }
    let mut store = store.restarted(LOCAL, blue_kinds(), StoreOptions::default()).expect("the build that can");
    let mut read = store.read().expect("read");
    for (name, badge) in
        [("made", badge("ana", Blue, &[Red])), ("turned", badge("di", Blue, &[Red, Blue])), ("whole", badge("cy", Red, &[Red]))]
    {
        let id = read.resolve(Badge::CODE, name, LOCAL).expect("resolve").expect("held");
        assert_eq!(read.load::<Badge>(id).expect("reads").expect("held").value, badge, "{name}: with no repair");
    }
}
