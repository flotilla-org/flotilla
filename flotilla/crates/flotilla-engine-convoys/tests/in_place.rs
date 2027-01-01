//! The readers of the engine's records in place, each run on both states.

use std::collections::BTreeSet;

use flotilla_engine_convoys::{
    holds::holds,
    reads::{
        ended_at, failed_since, holding, holds_vessel, open_without_role, over, over_named, role, unretired, unretired_names, unretired_of,
        unstored_roles, Holding,
    },
    retire::provisioned_names,
};
use flotilla_provisioning::stored::decided_registry;
use flotilla_resources::{
    convoy::{admission::AdmissionDocument, WorkflowSnapshot},
    convoy_records::{ListedConvoy, ListedRecord, Over},
};
use flotilla_schema::{read::EngineRead, CreatedAt, Frozen, Identity, Kind, KindRegistry, ReadError, State, Timestamp};
use flotilla_schema_sqlite_testkit::{convoy, engine::resource, later_build::Cell, on_both_states, origin, states::TwoHomes};
use flotilla_state_machines::{
    machines::{
        convoy::{AbandonCause, AdmissionBytes, Convoy, ConvoyId, ConvoySpec, ConvoyState, Priority, VesselClass},
        lifecycle::{Ending, LifecycleState},
        vessel::{Vessel, VesselSpec},
    },
    placement::{Host, Lease, Request},
    Cause, CauseCategory, Failure, Resource,
};

/// The kinds a daemon's store holds.
fn registry() -> KindRegistry {
    decided_registry().expect("the kinds")
}

const HERE: &str = TwoHomes::HERE;
const THERE: &str = TwoHomes::THERE;

/// A record by name and the home that wrote it.
type Named<'a, K> = (&'a str, &'a str, Resource<K>);

/// What `here` holds: convoys and vessels by name, home and record, each written at its home.
fn held(convoys: &[Named<Convoy>], vessels: &[Named<Vessel>]) -> TwoHomes {
    TwoHomes::of(registry(), |home, write| {
        for (name, _, convoy) in convoys.iter().filter(|(_, at, _)| *at == home) {
            write.insert(name, convoy, &origin()).expect("insert");
        }
        for (name, _, vessel) in vessels.iter().filter(|(_, at, _)| *at == home) {
            write.insert(name, vessel, &origin()).expect("insert");
        }
    })
}

fn open() -> ConvoyState {
    ConvoyState::Open { retired_duties: Default::default() }
}

fn delivered() -> ConvoyState {
    ConvoyState::Delivered { retired_duties: Default::default(), disposition: "merged".into() }
}

fn a_convoy(state: ConvoyState) -> Resource<Convoy> {
    let workflow = WorkflowSnapshot {
        cascade: None,
        exit: None,
        turn_delivery: Default::default(),
        stall_nudges: Default::default(),
        supervision: None,
        vessels: Vec::new(),
    };
    let asked = flotilla_resources::ConvoySpec::builder().workflow_ref("w".into()).project_ref("p".into()).build();
    let document = AdmissionDocument::of("c#1", &asked, workflow).encode().expect("a document");
    let admission = Frozen::new(AdmissionBytes::new(document)).expect("freeze");
    resource(ConvoySpec { admission: Some(admission), ..convoy::sample().spec().clone() }, State::new(state, Timestamp(1)))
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
fn held_here(held: &TwoHomes, works_over: bool) -> bool {
    let mut answers = Vec::new();
    on_both_states!(&mut held.states(), |_backend, read| {
        answers.push(holds_vessel(read, HERE, |_, _| Ok(works_over)).expect("an answer"));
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
        ("live, its convoy retired", ConvoyState::Retired { cause: None }, vec![at("c-work#1", HERE, LifecycleState::requested())], true),
        ("live elsewhere", open(), vec![at("c-work#1", THERE, realised())], false),
        ("released", open(), vec![at("c-work#1", HERE, gone(Ending::Released))], false),
        ("ended, unreleased", open(), vec![at("c-work#1", HERE, lost())], true),
        ("ended elsewhere", open(), vec![at("c-work#1", THERE, lost())], false),
        ("ended, its convoy delivered", delivered(), vec![at("c-work#1", HERE, lost())], false),
        ("ended, its convoy retired", ConvoyState::Retired { cause: None }, vec![at("c-work#1", HERE, lost())], false),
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
        let held = held(&[("c#1", HERE, a_convoy(state))], &vessels);
        assert_eq!(held_here(&held, false), expected, "{what}");
    }
}

// Behaviour: a vessel that failed holds its home as its convoy's works read: until they make the
// convoy over.
#[test]
fn a_failed_vessel_holds_until_its_works_make_the_convoy_over() {
    let failed = gone(Ending::Failed { reason: "exit 1".into() });
    let held = held(&[("c#1", THERE, a_convoy(open()))], &[("c-work#1", HERE, a_vessel(("c#1", THERE), "work", 1, failed))]);
    assert!(held_here(&held, false));
    assert!(!held_here(&held, true));
}

// Behaviour: a vessel whose state a later build wrote is there, and its crew may be at work:
// it holds its home, and no other. So does a vessel that ended, of a convoy whose state does not read.
#[test]
fn what_does_not_read_holds() {
    let c = [("c#1", HERE, a_convoy(ConvoyState::Retired { cause: None }))];
    let released = |home| [("c-work#1", home, a_vessel(("c#1", HERE), "work", 1, gone(Ending::Released)))];
    let later = Cell::Text("zz");
    assert!(held_here(&held(&c, &released(HERE)).later("vessel", "c-work#1", "state", later), false));
    assert!(!held_here(&held(&c, &released(THERE)).later("vessel", "c-work#1", "state", later), false));
    let lost = [("c-work#1", HERE, a_vessel(("c#1", HERE), "work", 1, gone(Ending::Lost)))];
    assert!(held_here(&held(&c, &lost).later("convoy", "c#1", "state", later), false));
}

fn is_over(held: &TwoHomes, name: &str, home: &str) -> Result<Option<Over>, ReadError> {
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
    for state in [delivered(), abandoned, ConvoyState::Retired { cause: None }] {
        let held = held(&[("c#1", HERE, a_convoy(state))], &[("c-work#1", HERE, a_vessel(("c#1", HERE), "work", 1, gave_up()))]);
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
        let held = held(&[("c#1", HERE, a_convoy(open()))], &vessels);
        assert_eq!(is_over(&held, "c#1", HERE), Ok(Some(expected)), "{vessels:?}");
    }
    assert_eq!(is_over(&held(&[("c#1", HERE, with_failed_seat())], &[]), "c#1", HERE), Ok(Some(Over::AsItsWorksRead)));
    let later = held(&[("c#1", HERE, a_convoy(open()))], &[]).later("convoy", "c#1", "state", Cell::Text("zz"));
    assert!(matches!(is_over(&later, "c#1", HERE), Err(ReadError::Unreadable { field: "state", .. })));
}

// Behaviour: a convoy is asked for by name: this home's copy answers, else the lexically first home's.
#[test]
fn a_convoy_is_over_as_the_nearest_copy_says() {
    let copies = [("c#1", HERE, a_convoy(open())), ("c#1", THERE, a_convoy(delivered()))];
    let mut answers = Vec::new();
    on_both_states!(&mut held(&copies, &[]).states(), |_backend, read| {
        for asker in [HERE, THERE, "elsewhere"] {
            answers.push(over_named(read, "c#1", asker).expect("an answer"));
        }
        assert_eq!(over_named(read, "d#1", HERE), Ok(None));
    });
    let (here, there) = (Some((HERE.to_owned(), Over::Open)), Some((THERE.to_owned(), Over::Ended)));
    let expected = [here.clone(), there, here];
    assert_eq!(answers, [expected.clone(), expected].concat());
}

// Behaviour: a listing tells every convoy not yet retired, by home then name; one whose state
// does not read is listed as unreadable, never left out.
#[test]
fn a_listing_tells_every_convoy_not_retired() {
    let all = [
        ("open#1", THERE, a_convoy(open())),
        ("b#1", HERE, a_convoy(delivered())),
        ("a#1", HERE, a_convoy(open())),
        ("gone#1", HERE, a_convoy(ConvoyState::Retired { cause: None })),
        ("unread#1", HERE, a_convoy(open())),
    ];
    let held = held(&all, &[]).later("convoy", "unread#1", "state", Cell::Text("zz"));
    let read = |open| Some(ListedRecord { open, project: "p".into(), title: None, made_by: Default::default() });
    let expected: Vec<ListedConvoy> =
        [("a#1", HERE, read(true)), ("b#1", HERE, read(false)), ("unread#1", HERE, None), ("open#1", THERE, read(true))]
            .into_iter()
            .map(|(name, home, read)| ListedConvoy { name: name.into(), home: home.into(), read })
            .collect();
    on_both_states!(&mut held.states(), |backend, state| assert_eq!(unretired(state), Ok(expected.clone()), "{backend}"));
}

// Behaviour: what holds a convoy is refused while a dependent's state does not read, so the convoy is
// not taken as free of it; a field no hold asks for refuses nothing.
#[test]
fn an_unreadable_dependent_is_no_release() {
    let of =
        || held(&[("c#1", HERE, a_convoy(delivered()))], &[("c-work#1", HERE, a_vessel(("c#1", HERE), "work", 1, gone(Ending::Released)))]);
    let cases = [
        (of(), Some(BTreeSet::new())),
        (of().later("vessel", "c-work#1", "priority", Cell::Int(-1)), Some(BTreeSet::new())),
        (of().later("vessel", "c-work#1", "state", Cell::Text("zz")), None),
    ];
    for (held, expected) in cases {
        on_both_states!(&mut held.states(), |backend, read| {
            let convoy = read.get::<ConvoySpec>("c#1", HERE).expect("it reads").expect("held");
            assert_eq!(holds(read, &convoy, &Default::default()).ok(), expected, "{backend}");
        });
    }
}

fn at(home: &str, name: &str) -> (String, String) {
    (home.to_owned(), name.to_owned())
}

fn abandoned(cause: AbandonCause) -> ConvoyState {
    ConvoyState::Abandoned { retired_duties: Default::default(), cause, reason: "not wanted".into() }
}

/// [`a_convoy`], its role stored as `stored`; its admission says the launch's own name.
fn for_role(stored: Option<&str>, state: ConvoyState) -> Resource<Convoy> {
    let convoy = a_convoy(state);
    let spec = ConvoySpec { role: stored.map(Into::into), ..convoy.spec().clone() };
    convoy.with_spec(spec)
}

// Behaviour: a convoy is told by its state, and one whose state does not read is among those not
// known to have retired, and in no list of those that ended. One that failed is told of by its
// record alone, once retired too.
#[test]
fn convoys_are_named_by_what_their_state_says() {
    let all = [
        ("open#1", THERE, a_convoy(open())),
        ("over#1", HERE, a_convoy(delivered())),
        ("left#1", HERE, a_convoy(abandoned(AbandonCause::Operator))),
        ("lost#1", THERE, a_convoy(abandoned(AbandonCause::Failed))),
        ("gone#1", HERE, a_convoy(ConvoyState::Retired { cause: None })),
        ("fell#1", HERE, a_convoy(ConvoyState::Retired { cause: Some(AbandonCause::Failed) })),
        ("shut#1", HERE, a_convoy(ConvoyState::Retired { cause: Some(AbandonCause::Operator) })),
        ("unread#1", HERE, a_convoy(delivered())),
    ];
    let project = all[0].2.spec().project.clone();
    let held = held(&all, &[]).later("convoy", "unread#1", "state", Cell::Text("zz"));
    on_both_states!(&mut held.states(), |backend, read| {
        let here = vec![at(HERE, "left#1"), at(HERE, "over#1"), at(HERE, "unread#1")];
        assert_eq!(unretired_names(read, Some(HERE)), Ok(here.clone()), "{backend}");
        assert_eq!(unretired_names(read, None), Ok([here, vec![at(THERE, "lost#1"), at(THERE, "open#1")]].concat()), "{backend}");
        assert_eq!(unretired_of(read, ConvoySpec::open_by_project(&project)), Ok(vec![at(THERE, "open#1")]), "{backend}");
        assert_eq!(ended_at(read, HERE), Ok(["left#1", "over#1"].map(String::from).into()), "{backend}");
        assert_eq!(
            failed_since(read, [HERE, THERE].into_iter(), CreatedAt(i64::MIN)),
            Ok(vec![at(HERE, "fell#1"), at(THERE, "lost#1")]),
            "{backend}"
        );
        assert_eq!(failed_since(read, [HERE].into_iter(), CreatedAt(i64::MAX)), Ok(vec![]), "{backend}");
    });
}

// Behaviour: a convoy's role is the stored one, else what its admission says; one whose role or state
// does not read is still told to be of the project, and of no other.
#[test]
fn a_convoy_holds_the_role_stored_or_admitted() {
    let all = [
        ("stored#1", HERE, for_role(Some("coder"), open())),
        ("admitted#1", THERE, for_role(None, open())),
        ("other#1", HERE, for_role(Some("reviewer"), open())),
        ("unread#1", HERE, for_role(Some("coder"), open())),
    ];
    let project = all[0].2.spec().project.clone();
    let held = held(&all, &[]).later("convoy", "unread#1", "state", Cell::Text("zz"));
    let mut answers = Vec::new();
    on_both_states!(&mut held.states(), |backend, read| {
        let role_of = |name, home| {
            let convoy = read.get::<ConvoySpec>(name, home).expect("it reads").expect("held");
            role(read, &convoy).expect("an answer").map(|role| role.into_owned())
        };
        assert_eq!(role_of("stored#1", HERE).as_deref(), Some("coder"), "{backend}");
        let admitted = role_of("admitted#1", THERE).expect("its admission says");
        let of = |wanted: &str, project| -> Vec<Holding> { holding(read, [HERE, THERE].into_iter(), wanted, project).expect("an answer") };
        let named = |found: &[Holding]| found.iter().map(|held| held.name.clone()).collect::<BTreeSet<_>>();
        assert_eq!(named(&of("coder", Some("p"))), ["stored#1", "unread#1"].map(String::from).into(), "{backend}");
        assert_eq!(named(&of(&admitted, None)), ["admitted#1".to_owned()].into(), "{backend}");
        assert_eq!(of("coder", Some("another")), vec![], "{backend}");
        assert_eq!(unstored_roles(read), Ok(true), "{backend}");
        assert_eq!(open_without_role(read, &project), Ok(vec![at(THERE, "admitted#1")]), "{backend}");
        answers.push((of("coder", None), admitted));
    });
    assert_eq!(answers[0], answers[1], "both states answer alike");
}

// Behaviour: a write names the convoy it may have freed: a checkout's by its holder, a vessel's by
// what it serves, and only of this home. A field that does not read refuses it, so each convoy is tried.
#[test]
fn a_write_names_the_convoy_it_may_have_freed() {
    let of = || {
        held(
            &[],
            &[
                ("c-work#1", HERE, a_vessel(("c#1", HERE), "work", 1, realised())),
                ("d-work#1", HERE, a_vessel(("d#1", THERE), "work", 1, realised())),
            ],
        )
    };
    let vessel = |name: &str| Identity { kind: <Resource<Vessel> as Kind>::CODE, name: name.into(), home: HERE.into() };
    on_both_states!(&mut of().states(), |backend, read| {
        assert_eq!(provisioned_names(read, &vessel("c-work#1"), HERE), Ok(Some(vec!["c#1".to_owned()])), "{backend}");
        assert_eq!(provisioned_names(read, &vessel("d-work#1"), HERE), Ok(Some(vec![])), "{backend}");
        assert_eq!(provisioned_names(read, &vessel("none"), HERE), Ok(None), "{backend}");
    });
}
