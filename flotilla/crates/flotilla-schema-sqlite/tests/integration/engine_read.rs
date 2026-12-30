//! Reading a state in place: both backends answer one reader the same, from the rows they hold.

use std::collections::BTreeMap;

use flotilla_schema::{
    engine::EngineState,
    read::{EngineRead, HeldRecord, RowCells},
    Cell, Condition, EqCells, Index, Kind, KindCode, KindRegistry, ReadError, RecordName, Row, State, Stored, Table, Timestamp, Value,
};
use flotilla_schema_sqlite::{SqliteState, Store};
use flotilla_state_machines::{
    machines::{
        agent_session::StartedBy,
        convoy::{ConvoySpec, Promise, Seat, SeatName, Submission},
        lifecycle::{Ending, LifecycleState},
        message::MessageSpec,
        vessel::VesselSpec,
    },
    Resource,
};
use hegel::TestCase;
use rusqlite::Connection;

use crate::{
    engine_state::written,
    fixtures::{
        on_both_states, origin, registry,
        states::{apply_all, changes_of, entries_of, BothStates, Documents},
        Convoy, Fixture, Message, Pick, Vessel, LOCAL,
    },
};

/// A record's rows, a table each, as `held` gives them.
fn rows_of(held: &impl HeldRecord, tables: usize) -> Vec<Vec<Row>> {
    let row = |row: &dyn Fn(bool, usize) -> Option<Value>, key: bool| (0..).map_while(|at| row(key, at)).collect::<Vec<_>>();
    (0..tables)
        .map(|table| {
            let rows = held.table(table).expect("table");
            rows.map(|cells| {
                let cell = |key, at| if key { cells.key(at) } else { cells.value(at) }.map(Value::from);
                Row { key: row(&cell, true), values: row(&cell, false) }
            })
            .collect()
        })
        .collect()
}

fn column<'r>(table: &Table, row: &'r Row, name: &str) -> &'r Value {
    match table.key.iter().position(|column| column.name == name) {
        Some(at) => &row.key[at],
        None => &row.values[table.columns.iter().position(|column| column.name == name).expect("a column")],
    }
}

/// The key `index` has for `row`, unless its condition leaves the row out.
fn key(index: &Index, table: &Table, row: &Row) -> Option<Vec<Value>> {
    let holds = index.predicate.iter().all(|condition| match (column(table, row, condition.column()), condition) {
        (Value::Null, _) => false,
        (Value::Text(code), Condition::In { codes, .. }) => codes.iter().any(|held| held.as_str() == code),
        (_, Condition::In { .. }) => false,
        (_, Condition::NotNull { .. }) => true,
    });
    holds.then(|| index.columns().map(|name| column(table, row, name).clone()).collect())
}

/// Each record's rows and version.
type Rows = BTreeMap<(KindCode, String), (u64, Vec<Vec<Row>>)>;

fn held_rows(source: &mut Store) -> Rows {
    let mut read = source.read().expect("read");
    let mut held = Rows::new();
    for set in registry().iter() {
        for id in read.identity_page(LOCAL, set.code, None, 1000).expect("identities") {
            if let Some(mut snapshot) = read.load_snapshot(id).expect("snapshot") {
                snapshot.rows.sort();
                held.insert((set.code, snapshot.name), (snapshot.version, snapshot.rows.tables));
            }
        }
    }
    held
}

/// Every record, every kind at its home and every declared index, by each number of its leading columns, as `read` answers.
fn answers_as_held(backend: &str, read: &impl EngineRead, held: &Rows) {
    for ((kind, name), (version, tables)) in held {
        let record = read.find(RecordName { kind: *kind, name, home: LOCAL }).expect("find").expect("held");
        assert_eq!(&rows_of(&record, tables.len()), tables, "{backend}: {kind} {name}");
        assert_eq!(record.version().expect("version"), *version, "{backend}: {kind} {name}");
        let copies: Vec<_> = read.copies(*kind, name).expect("copies").map(|copy| copy.expect("copy").name().identity()).collect();
        assert_eq!(copies, [record.name().identity()], "{backend}");
        assert!(read.find(RecordName { kind: *kind, name, home: "elsewhere" }).expect("find").is_none(), "{backend}");
        assert!(read.find(RecordName { kind: *kind, name: "absent", home: LOCAL }).expect("find").is_none(), "{backend}");
    }
    for set in registry().iter() {
        let names: Vec<&str> = held.keys().filter(|(kind, _)| *kind == set.code).map(|(_, name)| name.as_str()).collect();
        for prefix in names.iter().copied().chain(["", "absent"]) {
            let found = read.prefixed_of(set.code, prefix, LOCAL).expect("prefixed");
            let got: Vec<String> = found.map(|held| held.expect("held").name().name.to_owned()).collect();
            let want: Vec<&str> = names.iter().copied().filter(|name| name.starts_with(prefix)).collect();
            assert_eq!(got, want, "{backend}: {} from {prefix:?}", set.kind);
            assert_eq!(read.prefixed_of(set.code, prefix, "elsewhere").expect("prefixed").count(), 0, "{backend}");
        }
        for index in &set.indexes {
            let at = set.tables.iter().position(|table| table.name == index.table).expect("its table");
            let mut keyed: Vec<(Vec<Value>, &str)> = Vec::new();
            for ((_, name), (_, tables)) in held.iter().filter(|((kind, _), _)| *kind == set.code) {
                keyed.extend(tables[at].iter().filter_map(|row| key(index, &set.tables[at], row)).map(|key| (key, name.as_str())));
            }
            keyed.sort();
            keyed.dedup();
            for given in usize::from(!index.eq.is_empty())..=index.eq.len() {
                let mut prefixes: Vec<&[Value]> = keyed.iter().map(|(key, _)| &key[..given]).collect();
                prefixes.dedup();
                for prefix in prefixes {
                    let eq: Vec<Cell<'_>> = prefix.iter().map(Cell::from).collect();
                    let eq = match eq[..] {
                        [] => EqCells::from([]),
                        [a] => EqCells::from([a]),
                        [a, b] => EqCells::from([a, b]),
                        [a, b, c] => EqCells::from([a, b, c]),
                        _ => panic!("an index of more columns"),
                    };
                    let want: Vec<_> = match prefix.contains(&Value::Null) {
                        true => Vec::new(),
                        false => keyed.iter().filter(|(key, _)| key.starts_with(prefix)).collect(),
                    };
                    let walked = |eq, down| -> Vec<String> {
                        let found = read.indexed(set.code, &index.name, eq, down);
                        let found = found.unwrap_or_else(|error| panic!("{backend}: {}: {error}", index.name));
                        found.map(|held| held.expect("held").name().name.to_owned()).collect()
                    };
                    let (got, mut down) = (walked(eq, false), walked(eq, true));
                    down.reverse();
                    assert_eq!(down, got, "{backend}: {} {} under {prefix:?} from its end", set.kind, index.name);
                    assert_eq!(got.len(), want.len(), "{backend}: {} {} under {prefix:?}", set.kind, index.name);
                    // Records of one key are in no promised order.
                    let mut rest = &got[..];
                    for alike in want.chunk_by(|(left, _), (right, _)| left == right) {
                        let (these, after) = rest.split_at(alike.len());
                        rest = after;
                        let mut these: Vec<&str> = these.iter().map(String::as_str).collect();
                        these.sort_unstable();
                        let alike: Vec<&str> = alike.iter().map(|(_, name)| *name).collect();
                        assert_eq!(these, alike, "{backend}: {} {} under {prefix:?}", set.kind, index.name);
                    }
                }
            }
        }
    }
}

// Behaviour: each backend, read in place, gives every held record's rows as the store holds them,
// and every declared index, under each number of its leading columns, the records holding them in
// the index's order. Generated over every fixture kind.
#[hegel::test(test_cases = 40)]
fn each_backend_answers_from_what_it_holds(tc: TestCase) {
    let mut source = written(&tc, 40);
    let held = held_rows(&mut source);
    on_both_states!(&mut BothStates::of(&mut source, &registry()), |backend, read| answers_as_held(backend, read, &held));
}

/// `K`'s covering records, each stored under its number.
fn covering<K: Fixture>(tc: &TestCase, source: &mut Store) -> Vec<(String, K)> {
    let mut write = source.write().expect("write");
    let held = (0..K::COVERING).map(|n| (format!("{}{n}", K::CODE), K::generate(tc, Pick::Cover(n)).stored())).collect::<Vec<_>>();
    for (name, value) in &held {
        write.insert(name, value, &origin()).expect("insert");
    }
    write.commit().expect("commit");
    held
}

fn vessels(read: &impl EngineRead, held: &[(String, Resource<Vessel>)]) -> Result<(), ReadError> {
    for (name, value) in held {
        let (record, spec) = (read.get::<VesselSpec>(name, LOCAL)?.expect("held"), value.spec());
        assert_eq!(record.get(VesselSpec::LAUNCH_OF)?, &*spec.launch_of);
        assert_eq!(record.get(VesselSpec::LAUNCH)?, spec.launch);
        assert_eq!(record.get(VesselSpec::CONVOY)?, spec.convoy);
        assert_eq!(record.get(VesselSpec::HOST)?, spec.host);
        assert_eq!(record.get(VesselSpec::REALISATION)?, spec.realisation);
        assert_eq!(record.get(VesselSpec::STATE)?, value.label());
        let failures = record.datum(VesselSpec::STATE, LifecycleState::FAILURES)?;
        let ending = record.datum(VesselSpec::STATE, LifecycleState::ENDING)?;
        match value.state() {
            LifecycleState::Requested { failures: held, .. } => assert_eq!(failures, Some(*held)),
            LifecycleState::Gone { ending: held } => {
                assert_eq!(ending.expect("an ending") == Ending::RELEASED, *held == Ending::Released);
                let reason = record.datum(VesselSpec::STATE, LifecycleState::ENDING.then_in(Ending::REASON))?;
                let held = if let Ending::Failed { reason } = held { Some(&**reason) } else { None };
                assert_eq!(reason, held);
            }
            _ => assert!(failures.is_none() && ending.is_none()),
        }
    }
    Ok(())
}

fn convoys(read: &impl EngineRead, held: &[(String, Resource<Convoy>)]) -> Result<(), ReadError> {
    for (name, value) in held {
        let (record, spec) = (read.get::<ConvoySpec>(name, LOCAL)?.expect("held"), value.spec());
        assert_eq!(record.get(ConvoySpec::PROJECT)?, spec.project);
        assert_eq!(record.get(ConvoySpec::LAUNCH)?, spec.launch);
        assert_eq!(record.get(ConvoySpec::STATE)?, value.label());
        assert_eq!(record.get(ConvoySpec::TITLE)?, spec.title.as_deref());
        let session = record.get(ConvoySpec::STARTED_BY.then_some(StartedBy::SESSION))?;
        assert_eq!(session.map(|session| session.as_str().to_owned()), spec.started_by.as_ref().map(|by| by.session.to_string()));
        let mut seats = spec.seats.iter();
        for seat in record.rows(ConvoySpec::SEATS)? {
            let held = &seats.next().expect("a seat").record;
            assert_eq!(seat.get(Seat::ROLE)?, &*held.role);
            assert_eq!(seat.get(Seat::PARENT.then_some(SeatName::SEAT))?, held.parent.as_ref().map(|parent| &*parent.seat));
            assert_eq!(seat.get(Seat::FAILED)?, held.failed.as_deref());
            assert_eq!(seat.get(Seat::RETIRED)?, held.retired);
            assert_eq!(seat.get(Seat::REPLACEMENTS)?, held.replacements);
        }
        assert!(seats.next().is_none());
        let mut promises = spec.promises.iter();
        for promise in record.rows(ConvoySpec::PROMISES)? {
            let held = &promises.next().expect("a promise").record;
            assert_eq!(promise.get(Promise::PROGRESS)?, held.progress.value);
            assert_eq!(promise.get(Promise::OWNER.then(SeatName::SEAT))?, &*held.owner.seat);
            let mut submissions = held.submissions.iter();
            for submission in promise.rows(Promise::SUBMISSIONS)? {
                let held = &submissions.next().expect("a submission").record;
                assert_eq!(submission.get(Submission::ADDRESS)?, held.address);
                assert_eq!(submission.get(Submission::BY.then(SeatName::ROLE))?, &*held.by.role);
            }
            assert!(submissions.next().is_none());
        }
        assert!(promises.next().is_none());
        // The document is stored as a CBOR byte string.
        let (named, admission) = (record.get(ConvoySpec::ADMISSION)?, spec.admission.as_ref());
        let document = named.map(|named| read.document(named)).transpose()?.map(|document| document.expect("its document"));
        assert_eq!(document.is_some(), admission.is_some());
        assert!(document.zip(admission).is_none_or(|(document, admission)| document.ends_with(admission.value().bytes())));
    }
    Ok(())
}

fn messages(read: &impl EngineRead, held: &[(String, Resource<Message>)]) -> Result<(), ReadError> {
    for (name, value) in held {
        let (record, spec) = (read.get::<MessageSpec>(name, LOCAL)?.expect("held"), value.spec());
        assert_eq!(record.get(MessageSpec::INBOX)?, spec.inbox);
        assert_eq!(record.get(MessageSpec::STATE)?, value.label());
    }
    Ok(())
}

// Behaviour: a field named by its handle reads as the value the record holds, whatever comes before
// it in its row: columns, flattened structs, states and their data, and rows of records in rows.
#[hegel::test(test_cases = 20)]
fn each_named_field_reads_as_the_record_holds_it(tc: TestCase) {
    let mut source = crate::fixtures::store();
    let (leases, launches, inboxes) = (covering(&tc, &mut source), covering(&tc, &mut source), covering(&tc, &mut source));
    on_both_states!(&mut BothStates::of(&mut source, &registry()), |backend, read| {
        vessels(read, &leases).unwrap_or_else(|error| panic!("{backend}: {error}"));
        convoys(read, &launches).unwrap_or_else(|error| panic!("{backend}: {error}"));
        messages(read, &inboxes).unwrap_or_else(|error| panic!("{backend}: {error}"));
    });
}

/// One kind as this build declares it and as a later one does, which has a phase this one lacks.
macro_rules! lamp {
    ($module:ident, $($later:tt)*) => {
        mod $module {
            use super::{State, Stored};

            #[derive(Debug, Clone, Copy, PartialEq, Eq, Stored)]
            pub enum Phase {
                #[store(code = "on")]
                On,
                #[store(code = "of")]
                Off,
                $($later)*
            }

            #[derive(Debug, Clone, PartialEq, Stored)]
            #[store(kind = "Lamp", code = "lm", index(name = "lit", eq(room), when(phase in [On])))]
            pub struct Lamp {
                #[store(intern = "rm")]
                pub room: String,
                #[store(state)]
                pub phase: State<Phase>,
            }

            pub fn kinds() -> super::KindRegistry {
                let mut kinds = super::KindRegistry::new();
                kinds.register::<Lamp>().expect("registers");
                kinds
            }
        }
    };
}
lamp!(now,);
lamp!(
    later,
    #[store(code = "dim")]
    Dim,
);

// Behaviour: a record whose state a later build wrote is in no index conditioned on the state, and is
// found by asking for those; its other fields still read, and its state is refused by name.
#[test]
fn a_state_a_later_build_wrote_is_kept_and_unreadable() {
    let mut source = Store::in_memory(LOCAL, later::kinds()).expect("store");
    let mut write = source.write().expect("write");
    for (name, phase) in [("a", later::Phase::On), ("b", later::Phase::Dim), ("c", later::Phase::Off)] {
        write.insert(name, &later::Lamp { room: "den".into(), phase: State::new(phase, Timestamp(1)) }, &origin()).expect("insert");
    }
    write.commit().expect("commit");
    on_both_states!(&mut BothStates::of(&mut source, &now::kinds()), |backend, read| {
        assert!(read.holds_any::<now::Lamp>(LOCAL).expect("asked"), "{backend}");
        assert!(!read.holds_any::<now::Lamp>("elsewhere").expect("asked"), "{backend}");
        let room = "den".to_owned();
        let lit: Vec<_> = read.walk(now::Lamp::lit(&room)).expect("walk").map(|lamp| lamp.expect("held").name().to_owned()).collect();
        assert_eq!(lit, ["a"], "{backend}");
        let unknown: Vec<_> = read.undeclared::<now::Lamp>().expect("undeclared").map(|lamp| lamp.expect("held")).collect();
        let [dim] = &unknown[..] else { panic!("{backend}: one is of a later state") };
        assert_eq!((dim.name(), dim.get(now::Lamp::ROOM)), ("b", Ok("den")), "{backend}");
        let refused = ReadError::Unreadable { record: dim.identity(), field: "phase" };
        assert_eq!(dim.get(now::Lamp::PHASE), Err(refused), "{backend}");
        assert_eq!(read.get::<now::Lamp>("c", LOCAL).expect("get").expect("held").get(now::Lamp::PHASE), Ok(now::Phase::Off), "{backend}");
    });
}

/// The lamps `state` holds in a state this build does not declare.
fn unknown(state: &mut SqliteState) -> Vec<String> {
    let read = state.reading().expect("reading");
    let lamps = read.undeclared::<now::Lamp>().expect("undeclared");
    lamps.map(|lamp| lamp.expect("held").name().to_owned()).collect()
}

// Behaviour: which records are of a state a later build wrote follows what is written: a record
// made anew in either state, a delete, a snapshot restored over them, and the state opened again.
#[test]
fn what_a_later_build_wrote_is_known_as_it_changes() {
    let mut source = Store::in_memory(LOCAL, later::kinds()).expect("store");
    // Makes `name` anew in `phase`, or only deletes it.
    let set = |source: &mut Store, name: &str, phase: Option<later::Phase>| {
        let mut write = source.write().expect("write");
        if let Some(id) = write.resolve(later::Lamp::CODE, name, LOCAL).expect("resolve") {
            let held = write.load::<later::Lamp>(id).expect("load").expect("held");
            write.delete::<later::Lamp>(held.stamp(), &origin()).expect("delete");
        }
        if let Some(phase) = phase {
            let lamp = later::Lamp { room: "den".into(), phase: State::new(phase, Timestamp(1)) };
            write.insert(name, &lamp, &origin()).expect("insert");
        }
        write.commit().expect("commit");
    };
    let (on, dim) = (Some(later::Phase::On), Some(later::Phase::Dim));
    for (name, phase) in [("lit", on), ("dimmed", on), ("mended", dim), ("gone", dim)] {
        set(&mut source, name, phase);
    }
    let early = entries_of(&mut source, LOCAL);
    for (name, phase) in [("dimmed", dim), ("mended", on), ("gone", None)] {
        set(&mut source, name, phase);
    }
    let entries = entries_of(&mut source, LOCAL);
    let changes = changes_of(&entries);

    let dir = tempfile::tempdir().expect("tempdir");
    let open = || SqliteState::open(Connection::open(dir.path().join("state.sqlite")).expect("file"), now::kinds()).expect("opens");
    let mut state = open();
    apply_all(&mut state, &early, &changes);
    assert_eq!(unknown(&mut state), ["gone", "mended"]);
    let (position, before) = (state.position(LOCAL).expect("position"), state.snapshot(LOCAL).expect("snapshot"));

    apply_all(&mut state, &entries[early.len()..], &changes);
    assert_eq!(unknown(&mut state), ["dimmed"]);
    drop(state);
    let mut state = open();
    assert_eq!(unknown(&mut state), ["dimmed"]);

    state.restore(LOCAL, position, &before, &Documents::default()).expect("restore");
    assert_eq!(unknown(&mut state), ["gone", "mended"]);
}
