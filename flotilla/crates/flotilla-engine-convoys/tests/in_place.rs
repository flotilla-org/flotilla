//! The readers of the engine's records in place, each run on both states.

use std::path::PathBuf;

use flotilla_engine_convoys::reads::{holds_vessel, over, Over};
use flotilla_schema::{ReadError, State, Timestamp};
use flotilla_schema_sqlite::{Store, MAX_PAGE};
use flotilla_schema_sqlite_testkit::{
    carry, convoy,
    engine::resource,
    later_build::{Cell, LaterBuild},
    on_both_states, origin, registry,
    states::BothStates,
};
use flotilla_state_machines::{
    machines::{
        convoy::{AbandonCause, Convoy, ConvoyId, ConvoyState, Priority, VesselClass},
        lifecycle::{Ending, LifecycleState},
        vessel::{Vessel, VesselSpec},
    },
    placement::{Host, Lease, Request},
    Cause, CauseCategory, Failure, Resource,
};

const HERE: &str = "here";
const THERE: &str = "there";

/// A record by name and the home that wrote it.
type Named<'a, K> = (&'a str, &'a str, Resource<K>);

/// What `here` holds: its own records and `there`'s, some as a later build wrote them.
struct Held {
    dir: tempfile::TempDir,
}

impl Held {
    /// Convoys and vessels by name, home and record, each written at its home.
    fn of(convoys: &[Named<Convoy>], vessels: &[Named<Vessel>]) -> Held {
        let held = Held { dir: tempfile::tempdir().expect("a directory") };
        let mut here = held.store();
        let mut there = Store::in_memory(THERE, registry()).expect("a store");
        for (home, store) in [(HERE, &mut here), (THERE, &mut there)] {
            let mut write = store.write().expect("write");
            for (name, _, convoy) in convoys.iter().filter(|(_, at, _)| *at == home) {
                write.insert(name, convoy, &origin()).expect("insert");
            }
            for (name, _, vessel) in vessels.iter().filter(|(_, at, _)| *at == home) {
                write.insert(name, vessel, &origin()).expect("insert");
            }
            write.commit().expect("commit");
        }
        let events = there.read().expect("read").changes_since(THERE, 0, MAX_PAGE).expect("events");
        let mut write = here.write().expect("write");
        for event in &events {
            carry(&mut there, &mut write, event).expect("applied");
        }
        write.commit().expect("commit");
        held
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("engine")
    }

    fn store(&self) -> Store {
        Store::open(&self.file(), HERE, registry()).expect("the store")
    }

    /// `name`'s `column` as a later build wrote it, which this one cannot read.
    fn later(self, table: &str, name: &str, column: &str, cell: Cell<'_>) -> Held {
        let mut build = LaterBuild::over(&self.file(), registry());
        let record = build.record(table, name);
        build.write(table, &record, &[(column, cell)]);
        self
    }

    fn states(&self) -> BothStates {
        BothStates::of(&mut self.store(), &registry())
    }
}

fn open() -> ConvoyState {
    ConvoyState::Open { retired_duties: Default::default() }
}

fn delivered() -> ConvoyState {
    ConvoyState::Delivered { retired_duties: Default::default(), disposition: "merged".into() }
}

fn a_convoy(state: ConvoyState) -> Resource<Convoy> {
    resource(convoy::sample().spec().clone(), State::new(state, Timestamp(1)))
}

fn with_failed_seat() -> Resource<Convoy> {
    let sample = convoy::sample();
    let mut spec = sample.spec().clone();
    let mut seat = spec.seats.iter().next().expect("a seat").record.clone();
    seat.failed = Some("gave the wrong answer".into());
    spec.seats = Default::default();
    spec.seats.append(0, seat).expect("room");
    resource(spec, State::new(open(), Timestamp(1)))
}

/// Launch `launch` of `convoy`'s `work`.
fn a_vessel(convoy: (&str, &str), work: &str, launch: u64, state: LifecycleState) -> Resource<Vessel> {
    let request = Request {
        convoy: ConvoyId::new(convoy.0, convoy.1),
        class: VesselClass::new("small"),
        shape: Default::default(),
        priority: Priority(1),
    };
    let spec = VesselSpec { launch, ..VesselSpec::of(format!("{}-{work}", convoy.0), Lease { request, host: Host::new("h") }) };
    resource(spec, State::new(state, Timestamp(2)))
}

fn realised() -> LifecycleState {
    LifecycleState::Realised { identity: "env".into() }
}

fn gone(ending: Ending) -> LifecycleState {
    LifecycleState::Gone { ending }
}

fn failed_once() -> LifecycleState {
    let cause = Cause::new(CauseCategory::Transient, "no room");
    LifecycleState::Requested { failures: 1, last_failure: Some(Failure { at: Timestamp(2), cause, retryable: true }) }
}

fn gave_up() -> LifecycleState {
    LifecycleState::GaveUp { cause: Cause::new(CauseCategory::Refused, "no such image") }
}

/// Whether each state says `here` holds a vessel, where the open convoys whose works decide it are
/// over as `works_over` says.
fn held_here(held: &Held, works_over: bool) -> bool {
    let mut answers = Vec::new();
    on_both_states!(&mut held.states(), |_backend, read| {
        answers.push(holds_vessel(read, HERE, |_, _| Ok::<_, ReadError>(works_over)).expect("an answer"));
    });
    assert_eq!(answers[0], answers[1], "both states answer alike");
    answers[0]
}

// Behaviour: a home holds a live vessel, and one that ended unreleased until its convoy is over. A
// released one, one another home holds, one a later launch replaced and one of a convoy that is not
// held hold nothing.
#[test]
fn a_home_holds_its_live_vessels_and_those_ended_of_a_convoy_not_over() {
    let c = ("c#1", HERE);
    let at = |name, home, state| (name, home, a_vessel(c, "work", 1, state));
    let lost = || gone(Ending::Lost);
    let cases: Vec<(&str, ConvoyState, Vec<Named<Vessel>>, bool)> = vec![
        ("no vessel", open(), vec![], false),
        ("live", open(), vec![at("c-work#1", HERE, realised())], true),
        ("live, its convoy over", delivered(), vec![at("c-work#1", HERE, realised())], true),
        ("live, its convoy retired", ConvoyState::Retired, vec![at("c-work#1", HERE, LifecycleState::requested())], true),
        ("live elsewhere", open(), vec![at("c-work#1", THERE, realised())], false),
        ("released", open(), vec![at("c-work#1", HERE, gone(Ending::Released))], false),
        ("ended, unreleased", open(), vec![at("c-work#1", HERE, lost())], true),
        ("ended elsewhere", open(), vec![at("c-work#1", THERE, lost())], false),
        ("ended, its convoy delivered", delivered(), vec![at("c-work#1", HERE, lost())], false),
        ("ended, its convoy retired", ConvoyState::Retired, vec![at("c-work#1", HERE, lost())], false),
        (
            "ended, then replaced and released",
            open(),
            vec![at("c-work#1", HERE, lost()), ("c-work#2", HERE, a_vessel(c, "work", 2, gone(Ending::Released)))],
            false,
        ),
        (
            "live, then replaced and released",
            open(),
            vec![at("c-work#1", HERE, realised()), ("c-work#2", HERE, a_vessel(c, "work", 2, gone(Ending::Released)))],
            false,
        ),
        (
            "one work released, another ended",
            open(),
            vec![at("c-work#1", HERE, gone(Ending::Released)), ("c-xtra#1", HERE, a_vessel(c, "xtra", 1, lost()))],
            true,
        ),
        ("ended, of a convoy not held", open(), vec![("d-work#1", HERE, a_vessel(("d#1", HERE), "work", 1, lost()))], false),
    ];
    for (what, state, vessels, expected) in cases {
        let held = Held::of(&[("c#1", HERE, a_convoy(state))], &vessels);
        assert_eq!(held_here(&held, false), expected, "{what}");
    }
}

// Behaviour: a vessel that failed holds its home as its convoy's works read: until they make the
// convoy over.
#[test]
fn a_failed_vessel_holds_until_its_works_make_the_convoy_over() {
    let failed = gone(Ending::Failed { reason: "exit 1".into() });
    let held = Held::of(&[("c#1", THERE, a_convoy(open()))], &[("c-work#1", HERE, a_vessel(("c#1", THERE), "work", 1, failed))]);
    assert!(held_here(&held, false));
    assert!(!held_here(&held, true));
}

// Behaviour (#5339): a vessel whose state a later build wrote is there, and its crew may be at work:
// it holds its home, and no other. So does a vessel that ended, of a convoy whose state does not read.
#[test]
fn what_does_not_read_holds() {
    let c = [("c#1", HERE, a_convoy(ConvoyState::Retired))];
    let released = |home| [("c-work#1", home, a_vessel(("c#1", HERE), "work", 1, gone(Ending::Released)))];
    let later = Cell::Text("zz");
    assert!(held_here(&Held::of(&c, &released(HERE)).later("vessel", "c-work#1", "state", later), false));
    assert!(!held_here(&Held::of(&c, &released(THERE)).later("vessel", "c-work#1", "state", later), false));
    let lost = [("c-work#1", HERE, a_vessel(("c#1", HERE), "work", 1, gone(Ending::Lost)))];
    assert!(held_here(&Held::of(&c, &lost).later("convoy", "c#1", "state", later), false));
}

fn is_over(held: &Held, name: &str, home: &str) -> Result<Option<Over>, ReadError> {
    let mut answers = Vec::new();
    on_both_states!(&mut held.states(), |_backend, read| answers.push(over(read, name, home)));
    assert_eq!(answers[0], answers[1], "both states answer alike");
    answers.remove(0)
}

// Behaviour: a convoy that ended is over; an open one is not while no seat and no work's newest
// vessel, at any home, failed or was tried and failed; else its works decide. One that is not held is
// told from one whose state does not read.
#[test]
fn a_convoy_is_over_as_its_state_says_until_something_of_it_failed() {
    let abandoned =
        ConvoyState::Abandoned { retired_duties: Default::default(), cause: AbandonCause::Operator, reason: "not wanted".into() };
    for state in [delivered(), abandoned, ConvoyState::Retired] {
        let held = Held::of(&[("c#1", HERE, a_convoy(state))], &[("c-work#1", HERE, a_vessel(("c#1", HERE), "work", 1, gave_up()))]);
        assert_eq!(is_over(&held, "c#1", HERE), Ok(Some(Over::Ended)));
        assert_eq!(is_over(&held, "c#1", THERE), Ok(None));
    }
    let of = |home, launch, state| (home, a_vessel(("c#1", HERE), "work", launch, state));
    let cases = [
        (vec![], Over::Open),
        (vec![of(HERE, 1, realised())], Over::Open),
        (vec![of(HERE, 1, gone(Ending::Lost))], Over::Open),
        (vec![of(HERE, 1, gave_up())], Over::AsItsWorksRead),
        (vec![of(THERE, 1, failed_once())], Over::AsItsWorksRead),
        (vec![of(HERE, 1, gave_up()), of(HERE, 2, realised())], Over::Open),
        (vec![of(HERE, 1, gone(Ending::Failed { reason: "x".into() })), of(THERE, 2, realised())], Over::AsItsWorksRead),
    ];
    for (vessels, expected) in cases {
        let names: Vec<String> = vessels.iter().map(|(_, vessel)| format!("c-work#{}", vessel.spec().launch)).collect();
        let vessels: Vec<_> = names.iter().zip(vessels).map(|(name, (home, vessel))| (name.as_str(), home, vessel)).collect();
        let held = Held::of(&[("c#1", HERE, a_convoy(open()))], &vessels);
        assert_eq!(is_over(&held, "c#1", HERE), Ok(Some(expected)), "{vessels:?}");
    }
    assert_eq!(is_over(&Held::of(&[("c#1", HERE, with_failed_seat())], &[]), "c#1", HERE), Ok(Some(Over::AsItsWorksRead)));
    let later = Held::of(&[("c#1", HERE, a_convoy(open()))], &[]).later("convoy", "c#1", "state", Cell::Text("zz"));
    assert!(matches!(is_over(&later, "c#1", HERE), Err(ReadError::Unreadable { field: "state", .. })));
}
