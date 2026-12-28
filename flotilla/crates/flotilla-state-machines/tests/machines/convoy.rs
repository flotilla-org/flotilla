//! Convoy (spec `machines/convoy.qnt`; ADR 0064 "A convoy ends when its work is delivered", "Records").

use std::collections::{BTreeMap, BTreeSet};

use flotilla_schema::{Address, Code, CodeEnum, Frozen, Text, Timestamp};
use flotilla_state_machines::{
    machines::convoy::{
        Abandon, AbandonCause, AddSeat, AdmissionBytes, AdmittedPromise, Authority, Configuration, Convoy, ConvoyEdgeKind, ConvoyLabel,
        ConvoyRefusal, ConvoyRequest, ConvoySpec, ConvoyState, CountFailures, Declare, Deliver, Duty, DutyId, DutyScope, FailSeat,
        HeldBranch, Keep, Link, LinkSource, MemoryConvoyWorld, Priority, Progress, PromiseId, PromiseKinds, PromiseSource, Reassign,
        Reject, Relaunch, RelaunchCause, Rename, Resupervise, Retire, RetireDuty, Retract, Seat, SeatName, Start, Submit, Terms, Unlink,
        Want,
    },
    Coded, Diagram, Home, InputRead, Machine, Ref, Resource, StateValue, Version, WriteError,
};

const YES: &str = "yes";
const NO: &str = "no";

fn project() -> Address {
    Address::project("p").expect("project")
}

fn address(text: &str) -> Address {
    Address::project(text).expect("address")
}

fn seat(role: &str) -> SeatName {
    SeatName::new(role, "")
}

fn seat_row(role: &str, parent: Option<&str>) -> Seat {
    Seat {
        failed: None,
        retired: false,
        replacements: 0,
        role: role.into(),
        seat: Text::default(),
        parent: parent.map(seat),
        supervised_by: address("supervisor"),
    }
}

fn admitted(id: u32, source: PromiseSource, owner: &str) -> AdmittedPromise {
    AdmittedPromise { label: format!("p{id}"), kind: "pr".into(), target: address("target"), source, owner: seat(owner) }
}

fn lifetime(owner: &str) -> Duty {
    Duty { owner: seat(owner), scope: DutyScope::Lifetime, terms: Terms::default() }
}

/// A convoy whose seat `coder` owns the given promises, under `lead`.
fn request(promises: &[(u32, PromiseSource)]) -> ConvoyRequest {
    ConvoyRequest {
        wanted: None,
        started_by: None,
        title: None,
        branches: Vec::new(),
        role: String::new(),
        launch_of: "c".into(),
        workflow_ref: Some("w".into()),
        admission: Some(Frozen::new(AdmissionBytes::new(Vec::new())).expect("freeze")),
        project: project(),
        promises: promises.iter().map(|(id, source)| (PromiseId(*id), admitted(*id, *source, "coder"))).collect(),
        duties: BTreeMap::new(),
        seats: vec![seat_row("lead", None), seat_row("coder", Some("lead"))],
        priority: Priority(1),
        kinds: Some(Frozen::new(PromiseKinds::default()).expect("freeze")),
        features: Default::default(),
    }
}

// The project exists; authority and durability `yes` hold and `no` do not;
// anything else is absent.
fn world() -> MemoryConvoyWorld {
    let mut world = MemoryConvoyWorld::default().with_project(&project());
    for (name, holds) in [(YES, true), (NO, false)] {
        world.authority.put(&Ref::new(name), holds);
        world.durable.put(&Ref::new(name), holds);
    }
    world
}

fn convoy(request: ConvoyRequest) -> Home<Convoy> {
    let home = Home::new("home").expect("valid declaration");
    let world: &<Convoy as Machine>::World = &world();
    home.create("c", request, world, Timestamp(0)).expect("admitted");
    home
}

fn at() -> Timestamp {
    Timestamp(5)
}

fn apply(
    home: &mut Home<Convoy>,
    edge: impl Into<flotilla_state_machines::machines::convoy::ConvoyEdge>,
) -> Result<(), WriteError<Convoy>> {
    let launch = home.newest_launch("c", None).expect("the log reads").expect("admitted").name().to_owned();
    home.apply(&launch, edge, &world(), at()).map(drop)
}

fn refused(refusal: ConvoyRefusal) -> Result<(), WriteError<Convoy>> {
    Err(WriteError::Refused(refusal))
}

fn progress(home: &Home<Convoy>, id: u32) -> Progress {
    home.newest_launch("c", None).expect("the log reads").expect("exists").spec().promise(PromiseId(id)).expect("promise").1.progress.value
}

fn submit(id: u32, by: &str, durable: &str) -> Submit {
    Submit { promise: PromiseId(id), by: seat(by), address: address("change"), revision: "abc".into(), durable: Ref::new(durable) }
}

fn retract(id: u32, by: &str, authority: Authority) -> Retract {
    Retract { promise: PromiseId(id), by: seat(by), authority, reason: "decision".into() }
}

fn merged() -> Deliver {
    Deliver { disposition: "merged".into() }
}

fn verdict(id: u32, authority: Authority) -> Keep {
    Keep::Verdict { promise: PromiseId(id), by: seat("decider"), authority, reason: "decision".into() }
}

// The declaration obeys the engine's rules.
#[test]
fn the_declaration_is_valid() {
    assert_eq!(Convoy::definition().validate(), Ok(()));
}

// State and edge codes are stable: renames never change them. Every label
// until Retired carries the retired duties; Delivered also carries its
// disposition, and Abandoned its cause and reason. Retired carries nothing.
// Codes kept from the earlier machine stay (`ke`, `rt`, `de`, `ab`).
#[test]
fn codes_are_pinned() {
    let labels: Vec<_> = ConvoyLabel::ALL.iter().map(|s| (s.name(), s.code(), ConvoyState::fields(*s))).collect();
    let expected: [(&str, Code, &[&str]); 4] = [
        ("Open", Code::new("op"), &["retired_duties"]),
        ("Delivered", Code::new("de"), &["retired_duties", "disposition"]),
        ("Abandoned", Code::new("ab"), &["retired_duties", "cause", "reason"]),
        ("Retired", Code::new("re"), &[]),
    ];
    assert_eq!(labels, expected);
    let edges: Vec<_> = ConvoyEdgeKind::ALL.iter().map(|k| (k.name(), k.code().as_str().to_owned())).collect();
    let expected = [
        ("declare", "dc"),
        ("submit", "su"),
        ("reject", "rj"),
        ("keep", "ke"),
        ("retract", "rt"),
        ("reassign", "rs"),
        ("retire_duty", "rd"),
        ("add_seat", "as"),
        ("resupervise", "sv"),
        ("retire_seat", "sr"),
        ("fail_seat", "fs"),
        ("replace_seat", "rp"),
        ("relaunch", "rl"),
        ("start", "st"),
        ("want", "wt"),
        ("count_failures", "cf"),
        ("link", "lk"),
        ("unlink", "ul"),
        ("deliver", "de"),
        ("abandon", "ab"),
        ("retire", "re"),
        ("rename", "rn"),
    ];
    assert_eq!(edges, expected.map(|(name, code)| (name, code.to_owned())));
}

// The diagram is drawn from the declaration: every edge with the data it
// changes and the records it writes, and its end.
#[test]
fn the_diagram_is_pinned() {
    let full = Convoy::definition().mermaid(Diagram::Full);
    for line in [
        "  Open --> Open: declare writes promises\n",
        "  Open --> Open: submit writes promises\n",
        "  Open --> Open: retire_duty [retired_duties]\n",
        "  Open --> Open: add_seat writes seats\n",
        "  Open --> Open: resupervise writes seats\n",
        "  Open --> Open: fail_seat writes seats\n",
        "  Open --> Open: relaunch writes seats, admission, branches, wanted, failures\n",
        "  Open --> Open: start writes seats, admission, duties, branches, wanted\n",
        "  Open --> Open: want writes wanted\n",
        "  Open --> Open: count_failures writes failures\n",
        "  Open --> Open: link writes subjects\n",
        "  Open --> Open: unlink writes subjects\n",
        "  Open --> Open: rename writes title\n",
        "  Delivered --> Delivered: rename writes title\n",
        "  Abandoned --> Abandoned: rename writes title\n",
        "  Open --> Delivered: deliver [disposition]\n",
        "  Open --> Abandoned: abandon [cause, reason]\n",
        "  Delivered --> Retired: retire\n",
        "  Abandoned --> Retired: retire\n",
        "  Abandoned --> Abandoned: reject writes promises\n",
        "  Abandoned --> Abandoned: keep writes promises\n",
        "  note right of Retired: the convoy ended and nothing holds it\n",
    ] {
        assert!(full.contains(line), "missing {line:?} in\n{full}");
    }
    assert!(!full.contains("Open --> Abandoned: reject") && !full.contains("Abandoned --> Open: keep"), "{full}");
    let labels = Convoy::definition().mermaid(Diagram::Labels);
    assert!(!labels.contains("Open --> Open"), "{labels}");
}

// A convoy needs an obligation: a promise, or a convoy-lifetime duty alone.
// A duty while promises are open is not one.
#[test]
fn admission_requires_an_obligation() {
    let home = Home::<Convoy>::new("home").expect("valid declaration");
    let mut empty = request(&[]);
    assert_eq!(home.create("a", empty.clone(), &world(), Timestamp(0)).err(), Some(WriteError::Refused(ConvoyRefusal::NoObligations)));
    empty.duties = [(DutyId(0), Duty { scope: DutyScope::WhileOpen { promises: BTreeSet::new() }, ..lifetime("coder") })].into();
    assert_eq!(home.create("b", empty.clone(), &world(), Timestamp(0)).err(), Some(WriteError::Refused(ConvoyRefusal::NoObligations)));
    empty.duties = [(DutyId(0), lifetime("coder"))].into();
    let created = home.create("c", empty, &world(), Timestamp(0)).expect("a lifetime duty is an obligation");
    assert_eq!(created.resource.state(), &ConvoyState::Open { retired_duties: BTreeSet::new() });
}

// #3392 G1: the project is read by address at admission, and the create
// carries the version it saw; an unknown project creates nothing.
#[test]
fn admission_reads_the_project_by_address() {
    let home = Home::<Convoy>::new("home").expect("valid declaration");
    let unknown = MemoryConvoyWorld::default();
    let refusal = home.create("c", request(&[(0, PromiseSource::Template)]), &unknown, Timestamp(0)).err();
    assert_eq!(refusal, Some(WriteError::Refused(ConvoyRefusal::UnknownProject)));
    assert!(home.newest_launch("c", None).expect("the log reads").is_none());
    let mut known = MemoryConvoyWorld::default();
    let version = known.projects.put(&Ref::new(project().as_str()), ());
    let created = home.create("c", request(&[(0, PromiseSource::Template)]), &known, Timestamp(0)).expect("admitted");
    assert_eq!(
        created.reads,
        [
            InputRead { kind: "project".into(), name: "project:p".into(), version: Some(version) },
            InputRead { kind: "convoy-limits".into(), name: "configured".into(), version: None }
        ]
    );
}

// Every owner and every parent is an admitted seat, and seat names are unique.
#[test]
fn admission_refuses_an_owner_that_is_no_seat() {
    let home = Home::<Convoy>::new("home").expect("valid declaration");
    let mut orphan = request(&[(0, PromiseSource::Template)]);
    orphan.promises.insert(PromiseId(1), admitted(1, PromiseSource::Template, "nobody"));
    let mut unparented = request(&[(0, PromiseSource::Template)]);
    unparented.seats.push(seat_row("reviewer", Some("nobody")));
    let mut twice = request(&[(0, PromiseSource::Template)]);
    twice.seats.push(seat_row("coder", None));
    let mut unowned = request(&[]);
    unowned.duties = [(DutyId(0), lifetime("nobody"))].into();
    for (name, bad) in [("a", orphan), ("b", unparented), ("c", twice), ("d", unowned)] {
        assert_eq!(home.create(name, bad, &world(), Timestamp(0)).err(), Some(WriteError::Refused(ConvoyRefusal::UnknownSeat)), "{name}");
    }
}

// Admission's seats form a tree: a seat that is its own parent, or two seats under each other,
// are refused, where a chain of parents is admitted in any order.
#[test]
fn admission_refuses_a_seat_cycle() {
    let home = Home::<Convoy>::new("home").expect("valid declaration");
    let cycle = |seats: Vec<Seat>| ConvoyRequest { seats, ..request(&[(0, PromiseSource::Template)]) };
    let own = cycle(vec![seat_row("coder", Some("coder"))]);
    let pair = cycle(vec![seat_row("lead", Some("coder")), seat_row("coder", Some("lead"))]);
    for (name, bad) in [("a", own), ("b", pair)] {
        assert_eq!(home.create(name, bad, &world(), Timestamp(0)).err(), Some(WriteError::Refused(ConvoyRefusal::SeatCycle)), "{name}");
    }
    let chain = cycle(vec![seat_row("coder", Some("lead")), seat_row("reviewer", Some("coder")), seat_row("lead", None)]);
    home.create("c", chain, &world(), Timestamp(0)).expect("a chain in any order");
}

// The crew declares a promise owned by a seat; an id ever used is refused,
// retracted ones included, and so is an owner that is no seat.
#[test]
fn declare_adds_a_crew_promise_once() {
    let mut home = convoy(request(&[(0, PromiseSource::Template)]));
    let declare = |id: u32, owner: &str| Declare {
        promise: PromiseId(id),
        label: format!("p{id}"),
        kind: "pr".into(),
        target: address("t"),
        owner: seat(owner),
    };
    assert_eq!(apply(&mut home, declare(1, "nobody")), refused(ConvoyRefusal::UnknownSeat));
    apply(&mut home, declare(1, "coder")).expect("declared");
    let promise =
        home.newest_launch("c", None).expect("the log reads").expect("exists").spec().promise(PromiseId(1)).expect("row").1.clone();
    assert_eq!((promise.source, promise.progress.value, promise.progress.since), (PromiseSource::Crew, Progress::Pending, at()));
    assert_eq!(apply(&mut home, declare(1, "coder")), refused(ConvoyRefusal::PromiseExists));
    apply(&mut home, retract(1, "coder", Authority::Owner)).expect("the owner retracts before submitting");
    assert_eq!(apply(&mut home, declare(1, "coder")), refused(ConvoyRefusal::PromiseExists));
}

// Only the owner submits, and only a durable reference. A submission is a
// row under the promise; submitting again keeps the earlier row, and the
// promise stays Submitted from the first.
#[test]
fn the_owner_submits_durable_references() {
    let mut home = convoy(request(&[(0, PromiseSource::Template)]));
    assert_eq!(apply(&mut home, submit(0, "lead", YES)), refused(ConvoyRefusal::NotOwner));
    assert_eq!(apply(&mut home, submit(0, "coder", NO)), refused(ConvoyRefusal::NotDurable));
    assert_eq!(apply(&mut home, submit(0, "coder", "absent")), refused(ConvoyRefusal::NotDurable));
    assert_eq!(apply(&mut home, submit(9, "coder", YES)), refused(ConvoyRefusal::UnknownPromise));
    apply(&mut home, submit(0, "coder", YES)).expect("submitted");
    let launch = home.newest_launch("c", None).expect("the log reads").expect("admitted").name().to_owned();
    home.apply(&launch, submit(0, "coder", YES), &world(), Timestamp(9)).expect("submitted again");
    let promise =
        home.newest_launch("c", None).expect("the log reads").expect("exists").spec().promise(PromiseId(0)).expect("row").1.clone();
    assert_eq!(promise.submissions.len(), 2);
    assert_eq!(promise.submissions.get(flotilla_schema::Position(1)).expect("second").version, 3, "stamped with the write's version");
    assert_eq!((promise.progress.value, promise.progress.since), (Progress::Submitted, at()));
}

// Reject returns a Submitted promise to Pending and keeps its submissions.
#[test]
fn reject_returns_a_submission() {
    let mut home = convoy(request(&[(0, PromiseSource::Template)]));
    assert_eq!(apply(&mut home, Reject { promise: PromiseId(0) }), refused(ConvoyRefusal::NotSubmitted));
    apply(&mut home, submit(0, "coder", YES)).expect("submitted");
    apply(&mut home, Reject { promise: PromiseId(0) }).expect("rejected");
    assert_eq!(progress(&home, 0), Progress::Pending);
    assert_eq!(
        home.newest_launch("c", None)
            .expect("the log reads")
            .expect("exists")
            .spec()
            .promise(PromiseId(0))
            .expect("row")
            .1
            .submissions
            .len(),
        1
    );
}

// Observed keeping names the current submission of a Submitted promise; a
// verdict follows the promise's source and needs a reason; Kept is final.
#[test]
fn keep_reads_current_evidence_or_a_verdict() {
    let mut home = convoy(request(&[(0, PromiseSource::Template), (1, PromiseSource::Dispatch)]));
    let observed = |submission: u32| Keep::Observed { promise: PromiseId(0), submission };
    assert_eq!(apply(&mut home, observed(0)), refused(ConvoyRefusal::StaleEvidence));
    apply(&mut home, submit(0, "coder", YES)).expect("submitted");
    apply(&mut home, submit(0, "coder", YES)).expect("submitted again");
    assert_eq!(apply(&mut home, observed(1)), refused(ConvoyRefusal::StaleEvidence));
    apply(&mut home, observed(2)).expect("kept on the current submission");
    assert_eq!(apply(&mut home, verdict(0, Authority::Operator)), refused(ConvoyRefusal::PromiseSettled));
    assert_eq!(apply(&mut home, verdict(1, Authority::ConvoySupervisor)), refused(ConvoyRefusal::Unauthorised));
    let unreasoned = Keep::Verdict { promise: PromiseId(1), by: seat("decider"), authority: Authority::Dispatcher, reason: String::new() };
    assert_eq!(apply(&mut home, unreasoned), refused(ConvoyRefusal::Unauthorised));
    apply(&mut home, verdict(1, Authority::Dispatcher)).expect("the dispatcher keeps its promise");
    assert_eq!((progress(&home, 0), progress(&home, 1)), (Progress::Kept, Progress::Kept));
}

// A crew promise is its owner's to retract before any submission, and its
// owner's supervisor's after; a template promise is the convoy supervisor's.
#[test]
fn retraction_follows_the_source() {
    let mut home = convoy(request(&[(0, PromiseSource::Template)]));
    let declare = Declare { promise: PromiseId(1), label: "p1".into(), kind: "pr".into(), target: address("t"), owner: seat("coder") };
    apply(&mut home, declare).expect("declared");
    assert_eq!(apply(&mut home, retract(0, "coder", Authority::Owner)), refused(ConvoyRefusal::Unauthorised));
    assert_eq!(apply(&mut home, retract(1, "lead", Authority::Owner)), refused(ConvoyRefusal::Unauthorised), "not its owner");
    assert_eq!(apply(&mut home, retract(1, "lead", Authority::OwnerSupervisor)), refused(ConvoyRefusal::Unauthorised), "nothing submitted");
    apply(&mut home, submit(1, "coder", YES)).expect("submitted");
    assert_eq!(apply(&mut home, retract(1, "coder", Authority::Owner)), refused(ConvoyRefusal::Unauthorised), "submitted");
    apply(&mut home, retract(1, "lead", Authority::OwnerSupervisor)).expect("the supervisor retracts");
    apply(&mut home, retract(0, "lead", Authority::ConvoySupervisor)).expect("the convoy supervisor retracts");
    assert_eq!((progress(&home, 0), progress(&home, 1)), (Progress::Retracted, Progress::Retracted));
}

// A handoff moves the promise and its submissions to another seat; only the
// owner, its supervisor or an operator hands off, and only to a seat.
#[test]
fn reassign_moves_an_open_promise_to_a_seat() {
    let mut home = convoy(request(&[(0, PromiseSource::Template)]));
    apply(&mut home, submit(0, "coder", YES)).expect("submitted");
    let reassign = |to: &str, by: &str, authority| Reassign { promise: PromiseId(0), to: seat(to), by: seat(by), authority };
    assert_eq!(apply(&mut home, reassign("lead", "lead", Authority::Owner)), refused(ConvoyRefusal::Unauthorised));
    assert_eq!(apply(&mut home, reassign("lead", "x", Authority::Dispatcher)), refused(ConvoyRefusal::Unauthorised));
    assert_eq!(apply(&mut home, reassign("nobody", "coder", Authority::Owner)), refused(ConvoyRefusal::UnknownSeat));
    apply(&mut home, reassign("lead", "coder", Authority::Owner)).expect("handed off");
    let promise =
        home.newest_launch("c", None).expect("the log reads").expect("exists").spec().promise(PromiseId(0)).expect("row").1.clone();
    assert_eq!((promise.owner, promise.progress.value, promise.submissions.len()), (seat("lead"), Progress::Submitted, 1));
    let version = home.newest_launch("c", None).expect("the log reads").expect("exists").version();
    apply(&mut home, reassign("lead", "lead", Authority::Owner)).expect("to the current owner");
    assert_eq!(
        home.newest_launch("c", None).expect("the log reads").expect("exists").version(),
        Version(version.0 + 1),
        "an accepted edge that writes nothing"
    );
}

// Fan-out adds a seat under an existing one; a name is never reused; a
// supervision change re-points one seat. Both are authorised decisions.
#[test]
fn seats_are_added_and_resupervised() {
    let mut home = convoy(request(&[(0, PromiseSource::Template)]));
    let add = |name: &str, parent: &str, authority: &str| AddSeat {
        seat: seat(name),
        parent: seat(parent),
        supervised_by: address("lead"),
        by: seat("lead"),
        authority: Ref::new(authority),
    };
    assert_eq!(apply(&mut home, add("reviewer", "lead", NO)), refused(ConvoyRefusal::Unauthorised));
    assert_eq!(apply(&mut home, add("coder", "lead", YES)), refused(ConvoyRefusal::SeatExists));
    assert_eq!(apply(&mut home, add("reviewer", "nobody", YES)), refused(ConvoyRefusal::UnknownSeat));
    apply(&mut home, add("reviewer", "lead", YES)).expect("added");
    let change =
        |name: &str| Resupervise { seat: seat(name), supervised_by: address("operator"), by: seat("lead"), authority: Ref::new(YES) };
    assert_eq!(apply(&mut home, change("nobody")), refused(ConvoyRefusal::UnknownSeat));
    apply(&mut home, change("reviewer")).expect("re-pointed");
    let spec = home.newest_launch("c", None).expect("the log reads").expect("exists").spec().clone();
    let reviewer = spec.seat(&seat("reviewer")).expect("row").1;
    assert_eq!((reviewer.parent.clone(), reviewer.supervised_by.clone()), (Some(seat("lead")), address("operator")));
    assert_eq!(spec.seats.len(), 3);
}

// Deliver waits for every promise, naming the open ones, then for every
// lifetime duty, naming the holding ones; an authorised retirement releases
// a duty. Once delivered the convoy refuses everything NotOpen.
#[test]
fn deliver_waits_for_promises_then_duties() {
    let mut with_duty = request(&[(0, PromiseSource::Template)]);
    with_duty.duties = [(DutyId(0), lifetime("lead"))].into();
    let mut home = convoy(with_duty);
    assert_eq!(apply(&mut home, merged()), refused(ConvoyRefusal::PromisesOutstanding([PromiseId(0)].into())));
    apply(&mut home, verdict(0, Authority::Operator)).expect("kept");
    assert_eq!(apply(&mut home, merged()), refused(ConvoyRefusal::DutyHolds([DutyId(0)].into())));
    let retire = |duty: u32, authority: &str| RetireDuty { duty: DutyId(duty), by: seat("lead"), authority: Ref::new(authority) };
    assert_eq!(apply(&mut home, retire(0, NO)), refused(ConvoyRefusal::Unauthorised));
    assert_eq!(apply(&mut home, retire(1, YES)), refused(ConvoyRefusal::UnknownDuty));
    apply(&mut home, retire(0, YES)).expect("retired");
    assert_eq!(apply(&mut home, retire(0, YES)), refused(ConvoyRefusal::UnknownDuty), "already retired");
    apply(&mut home, merged()).expect("delivered");
    let state = home.newest_launch("c", None).expect("the log reads").expect("exists").state().clone();
    let delivered = ConvoyState::Delivered { retired_duties: [DutyId(0)].into(), disposition: "merged".into() };
    assert_eq!(state, delivered);
    assert_eq!(apply(&mut home, submit(0, "coder", YES)), refused(ConvoyRefusal::NotOpen));
}

// Abandon is an authorised decision with a cause and a reason, kept beside the work.
#[test]
fn abandon_is_an_authorised_decision() {
    let mut home = convoy(request(&[(0, PromiseSource::Template)]));
    let abandon = |reason: &str, authority: &str| Abandon {
        by: seat("lead"),
        cause: AbandonCause::Failed,
        reason: reason.into(),
        authority: Ref::new(authority),
    };
    assert_eq!(apply(&mut home, abandon("vessel failed", NO)), refused(ConvoyRefusal::Unauthorised));
    assert_eq!(apply(&mut home, abandon("", YES)), refused(ConvoyRefusal::Unauthorised));
    apply(&mut home, abandon("vessel failed", YES)).expect("abandoned");
    let state = home.newest_launch("c", None).expect("the log reads").expect("exists").state().clone();
    assert_eq!((state.cause(), state.reason()), (Some(AbandonCause::Failed), Some("vessel failed")));
}

// Only an ended convoy retires, and only once its home read that nothing
// holds it: unread holds are not "none". Retired is the end; it carries
// nothing, and no edge leaves it.
#[test]
fn an_ended_convoy_retires_once_nothing_holds_it() {
    let mut home = convoy(request(&[(0, PromiseSource::Template)]));
    let mut world = world();
    world.holds.put(&Ref::new("held"), ["message:m1".to_owned()].into());
    world.holds.put(&Ref::new("free"), BTreeSet::new());
    let retire = |home: &mut Home<Convoy>, holds: &str| {
        let launch = home.newest_launch("c", None).expect("the log reads").expect("admitted").name().to_owned();
        home.apply(&launch, Retire { holds: Ref::new(holds) }, &world, at()).map(drop)
    };
    assert_eq!(retire(&mut home, "free"), refused(ConvoyRefusal::NotEnded));
    apply(&mut home, verdict(0, Authority::Operator)).expect("kept");
    apply(&mut home, merged()).expect("delivered");
    assert_eq!(retire(&mut home, "unread"), refused(ConvoyRefusal::HoldsUnread));
    assert_eq!(retire(&mut home, "held"), refused(ConvoyRefusal::Held(["message:m1".to_owned()].into())));
    retire(&mut home, "free").expect("retired");
    assert_eq!(home.newest_launch("c", None).expect("the log reads").expect("exists").state(), &ConvoyState::Retired);
    assert_eq!(retire(&mut home, "free"), refused(ConvoyRefusal::NotOpen));
    assert_eq!(apply(&mut home, merged()), refused(ConvoyRefusal::NotOpen));
}

// An abandoned convoy's submitted promise still resolves by the world (#3108
// ruling 1): a rejection returns it to Pending and evidence of its current
// submission keeps it, the convoy staying Abandoned. No crew or supervisor
// decision runs once it ended: a verdict, a retraction, a submission or a
// reassignment is NotOpen. A delivered convoy has nothing open and takes neither.
#[test]
fn an_abandoned_convoys_submission_resolves_by_the_world_alone() {
    let mut home = convoy(request(&[(0, PromiseSource::Template), (1, PromiseSource::Template)]));
    apply(&mut home, submit(0, "coder", YES)).expect("submitted");
    apply(&mut home, submit(1, "coder", YES)).expect("submitted");
    let abandon = Abandon { by: seat("lead"), cause: AbandonCause::Operator, reason: "stop".into(), authority: Ref::new(YES) };
    apply(&mut home, abandon).expect("abandoned");
    // Refused edges write nothing, so each is tried on the convoy itself.
    let decides_nothing = |home: &mut Home<Convoy>| {
        for promise in [0, 1] {
            let reassign = Reassign { promise: PromiseId(promise), to: seat("coder"), by: seat("lead"), authority: Authority::Operator };
            let decisions: [(&str, Result<(), WriteError<Convoy>>); 4] = [
                ("verdict", apply(home, verdict(promise, Authority::ConvoySupervisor))),
                ("retract", apply(home, retract(promise, "lead", Authority::ConvoySupervisor))),
                ("submit", apply(home, submit(promise, "coder", YES))),
                ("reassign", apply(home, reassign)),
            ];
            for (edge, result) in decisions {
                assert_eq!(result, refused(ConvoyRefusal::NotOpen), "{edge} of promise {promise}");
            }
        }
    };
    decides_nothing(&mut home);
    assert_eq!(apply(&mut home, Keep::Observed { promise: PromiseId(0), submission: 0 }), refused(ConvoyRefusal::StaleEvidence));
    apply(&mut home, Keep::Observed { promise: PromiseId(0), submission: 1 }).expect("merged");
    apply(&mut home, Reject { promise: PromiseId(1) }).expect("closed");
    assert_eq!((progress(&home, 0), progress(&home, 1)), (Progress::Kept, Progress::Pending));
    let state = home.newest_launch("c", None).expect("the log reads").expect("exists").state().clone();
    assert_eq!((state.label(), state.reason()), (ConvoyLabel::Abandoned, Some("stop")));
    assert_eq!(apply(&mut home, Reject { promise: PromiseId(1) }), refused(ConvoyRefusal::NotSubmitted));
    decides_nothing(&mut home);

    let mut delivered = convoy(request(&[(0, PromiseSource::Template)]));
    apply(&mut delivered, verdict(0, Authority::Operator)).expect("kept");
    apply(&mut delivered, merged()).expect("delivered");
    assert_eq!(apply(&mut delivered, Reject { promise: PromiseId(0) }), refused(ConvoyRefusal::NotOpen));
    assert_eq!(apply(&mut delivered, Keep::Observed { promise: PromiseId(0), submission: 0 }), refused(ConvoyRefusal::NotOpen));
}

// An operator still decides an abandoned convoy's unsettled promises, Submitted
// or Pending, the convoy staying Abandoned; a settled one is refused as settled.
#[test]
fn an_operator_decides_an_abandoned_convoys_promises() {
    let mut home = convoy(request(&[(0, PromiseSource::Template), (1, PromiseSource::Template)]));
    apply(&mut home, submit(0, "coder", YES)).expect("submitted");
    let abandon = Abandon { by: seat("lead"), cause: AbandonCause::Failed, reason: "failed".into(), authority: Ref::new(YES) };
    apply(&mut home, abandon).expect("abandoned");
    apply(&mut home, retract(0, "operator", Authority::Operator)).expect("the submitted promise retracted");
    apply(&mut home, verdict(1, Authority::Operator)).expect("the pending promise kept");
    assert_eq!((progress(&home, 0), progress(&home, 1)), (Progress::Retracted, Progress::Kept));
    assert_eq!(home.newest_launch("c", None).expect("the log reads").expect("exists").state().label(), ConvoyLabel::Abandoned);
    assert_eq!(apply(&mut home, retract(0, "operator", Authority::Operator)), refused(ConvoyRefusal::PromiseSettled));
}

// A Fail verdict is authorised, has a reason, names a known seat and is
// final for the seat; it records the reason and changes nothing else.
#[test]
fn a_seat_fails_once_with_a_reason() {
    let mut home = convoy(request(&[(0, PromiseSource::Template)]));
    let fail = |role: &str, reason: &str, authority: &str| FailSeat {
        seat: seat(role),
        reason: reason.into(),
        by: seat("lead"),
        authority: Ref::new(authority),
    };
    assert_eq!(apply(&mut home, fail("coder", "crashed", NO)), refused(ConvoyRefusal::Unauthorised));
    assert_eq!(apply(&mut home, fail("coder", "", YES)), refused(ConvoyRefusal::Unauthorised));
    assert_eq!(apply(&mut home, fail("nobody", "crashed", YES)), refused(ConvoyRefusal::UnknownSeat));
    apply(&mut home, fail("coder", "crashed", YES)).expect("failed");
    assert_eq!(apply(&mut home, fail("coder", "again", YES)), refused(ConvoyRefusal::SeatFailed));
    let convoy = home.newest_launch("c", None).expect("the log reads").expect("exists");
    let (_, coder) = convoy.spec().seat(&seat("coder")).expect("seat");
    assert_eq!(coder.failed.as_deref(), Some("crashed"));
    assert_eq!(convoy.state(), &ConvoyState::Open { retired_duties: BTreeSet::new() });
    assert_eq!(progress(&home, 0), Progress::Pending, "the verdict settles none of the seat's promises");
}

// A subject is linked at most once at a time. An unlink marks its row, and a
// relink appends another, so the history stays.
#[test]
fn subjects_link_unlink_and_relink() {
    let mut home = convoy(request(&[(0, PromiseSource::Template)]));
    let change = address("change");
    let link =
        |source: LinkSource, authority: &str| Link { subject: address("change"), source, by: seat("lead"), authority: Ref::new(authority) };
    let unlink = |authority: &str| Unlink { subject: address("change"), by: seat("lead"), authority: Ref::new(authority) };
    assert_eq!(apply(&mut home, link(LinkSource::Claim, NO)), refused(ConvoyRefusal::Unauthorised));
    assert_eq!(apply(&mut home, unlink(YES)), refused(ConvoyRefusal::UnknownSubject));
    apply(&mut home, link(LinkSource::Claim, YES)).expect("linked");
    assert_eq!(apply(&mut home, link(LinkSource::Relay, YES)), refused(ConvoyRefusal::SubjectLinked));
    assert_eq!(apply(&mut home, unlink(NO)), refused(ConvoyRefusal::Unauthorised));
    apply(&mut home, unlink(YES)).expect("unlinked");
    assert!(home.newest_launch("c", None).expect("the log reads").expect("exists").spec().linked().is_empty());
    apply(&mut home, link(LinkSource::Operator, YES)).expect("relinked");
    let spec = home.newest_launch("c", None).expect("the log reads").expect("exists").spec().clone();
    assert_eq!(spec.linked(), BTreeSet::from([&change]));
    let rows: Vec<_> = spec.subjects.iter().map(|row| (row.record.source, row.record.unlinked)).collect();
    assert_eq!(rows, [(LinkSource::Claim, true), (LinkSource::Operator, false)]);
}

// A title is what people call a convoy (#4959): admission takes a non-empty one, a rename
// changes it in place on an open or ended convoy, and an empty title removes it. Its name never
// changes. (Its writer submits no rename to the title it has: the verb's idempotence.)
#[test]
fn a_convoy_is_renamed_in_place() {
    let title = |home: &Home<Convoy>| home.newest_launch("c", None).expect("the log reads").expect("exists").spec().title.clone();
    let rename = |to: &str, authority: &str| Rename { title: to.into(), by: seat("lead"), authority: Ref::new(authority) };
    let mut home = convoy(ConvoyRequest { title: Some("First".into()), ..request(&[(0, PromiseSource::Template)]) });
    assert_eq!(title(&home), Some(Text::from("First")));
    assert_eq!(apply(&mut home, rename("Second", NO)), refused(ConvoyRefusal::Unauthorised));
    apply(&mut home, rename("Second", YES)).expect("renamed");
    assert_eq!(title(&home), Some(Text::from("Second")));
    apply(&mut home, rename("", YES)).expect("untitled");
    assert_eq!(title(&home), None);
    let abandon = Abandon { by: seat("lead"), cause: AbandonCause::Failed, reason: "done".into(), authority: Ref::new(YES) };
    apply(&mut home, abandon).expect("abandoned");
    apply(&mut home, rename("Ended", YES)).expect("an ended convoy is renamed");
    let launch = home.newest_launch("c", None).expect("the log reads").expect("exists");
    assert_eq!((launch.spec().title.clone(), launch.spec().launch_of.to_string()), (Some(Text::from("Ended")), "c".to_owned()));
    let untitled = convoy(ConvoyRequest { title: Some(String::new()), ..request(&[(0, PromiseSource::Template)]) });
    assert_eq!(title(&untitled), None, "an empty title at admission is none");
}

#[test]
fn admission_starts_fresh_seat_lifetimes() {
    let mut req = request(&[(0, PromiseSource::Template)]);
    for seat in &mut req.seats {
        seat.retired = true;
        seat.replacements = u32::MAX;
    }
    let home = convoy(req);
    assert!(home
        .newest_launch("c", None)
        .expect("the log reads")
        .expect("exists")
        .spec()
        .seats
        .iter()
        .all(|r| !r.record.retired && r.record.replacements == 0));
}

// Behaviour (ADR 0047 N→N+1): a convoy request document the previous generation froze (a convoy
// request message's body) still carries the retired `quota`, as pairs of class and count. It
// decodes with the quota dropped, since typed decoding ignores an unknown key. Remove this test
// one fleet roll after the quota's removal ships, when no stored request carries it.
#[test]
fn a_request_frozen_with_a_quota_decodes_without_it() {
    #[derive(serde::Serialize)]
    struct Previous<'a> {
        #[serde(flatten)]
        request: &'a ConvoyRequest,
        quota: Vec<(&'a str, u32)>,
    }
    let request = request(&[(0, PromiseSource::Template)]);
    let previous = Previous { request: &request, quota: vec![("standard", 2)] };
    let bytes = flotilla_cbor::to_vec(&previous, &flotilla_cbor::DEFAULT_LIMITS).expect("the previous shape encodes");
    assert_ne!(bytes.as_slice(), Frozen::new(request.clone()).expect("freeze").bytes(), "the previous document holds the quota");
    let frozen = Frozen::<ConvoyRequest>::from_stored(flotilla_schema::Hash::of(&bytes), &bytes).expect("decodes");
    assert_eq!(frozen.value(), &request);
}

fn relaunch(seats: &[&str], configuration: Option<Configuration>) -> Relaunch {
    Relaunch {
        seats: seats.iter().map(|role| seat(role)).collect(),
        cause: RelaunchCause::Failure,
        reason: "crashed".into(),
        configuration,
    }
}

// Behaviour (#4957): a relaunch counts each named seat's relaunch and clears its Fail verdict,
// since the seat's next occupant has not failed; it is bounded by the standing role, not by the
// replacement limit. It needs live, known, distinct seats of an Open convoy.
#[test]
fn a_relaunch_counts_each_seats_launch_and_clears_its_verdict() {
    let mut home = convoy(request(&[(0, PromiseSource::Template)]));
    let fail = FailSeat { seat: seat("coder"), reason: "crashed".into(), by: seat("lead"), authority: Ref::new(YES) };
    apply(&mut home, fail).expect("failed");
    for _ in 0..5 {
        apply(&mut home, relaunch(&["coder"], None)).expect("relaunched past the replacement limit");
    }
    let spec = home.newest_launch("c", None).expect("the log reads").expect("exists").spec().clone();
    let (_, coder) = spec.seat(&seat("coder")).expect("seat");
    assert_eq!((coder.replacements, coder.failed.as_deref()), (5, None));
    assert_eq!(spec.seat(&seat("lead")).expect("seat").1.replacements, 0, "only the named seats are relaunched");
    assert_eq!(apply(&mut home, relaunch(&["nobody"], None)), refused(ConvoyRefusal::UnknownSeat));
    assert_eq!(apply(&mut home, relaunch(&["coder", "coder"], None)), refused(ConvoyRefusal::SeatExists));
    apply(&mut home, Abandon { by: seat("lead"), cause: AbandonCause::Operator, reason: "stop".into(), authority: Ref::new(YES) })
        .expect("abandoned");
    assert_eq!(apply(&mut home, relaunch(&["coder"], None)), refused(ConvoyRefusal::NotOpen));
}

// Behaviour (#4957): a roll's relaunch replaces the workflow, admission document and promise kinds
// in place, creates the seats its configuration adds, retires those it drops, and holds the
// branches of repositories it added; a branch already held is not held twice. A new seat must be
// new and under a live seat.
#[test]
fn a_rolls_relaunch_replaces_the_configuration_in_place() {
    let mut request = request(&[(0, PromiseSource::Template)]);
    request.branches = vec![HeldBranch { repository: "a".into(), branch: "main".into() }];
    request.seats.push(seat_row("reviewer", Some("lead")));
    let mut home = convoy(request);
    let configuration = |seats: Vec<Seat>| Configuration {
        workflow_ref: "w2".into(),
        admission: Frozen::new(AdmissionBytes::new(vec![1, 2])).expect("freeze"),
        kinds: Frozen::new(PromiseKinds::default()).expect("freeze"),
        seats,
        retire: vec![seat("reviewer")],
        branches: vec![
            HeldBranch { repository: "a".into(), branch: "main".into() },
            HeldBranch { repository: "b".into(), branch: "main".into() },
        ],
    };
    assert_eq!(
        apply(&mut home, relaunch(&["coder"], Some(configuration(vec![seat_row("lead", None)])))),
        refused(ConvoyRefusal::SeatExists)
    );
    assert_eq!(
        apply(&mut home, relaunch(&["coder"], Some(configuration(vec![seat_row("tester", Some("nobody"))])))),
        refused(ConvoyRefusal::UnknownSeat)
    );
    assert_eq!(apply(&mut home, relaunch(&["reviewer"], Some(configuration(Vec::new())))), refused(ConvoyRefusal::SeatRetired));
    apply(&mut home, relaunch(&["lead", "coder"], Some(configuration(vec![seat_row("tester", Some("lead"))])))).expect("rolled");
    let spec = home.newest_launch("c", None).expect("the log reads").expect("exists").spec().clone();
    assert_eq!(spec.workflow_ref.as_deref(), Some("w2"));
    assert_eq!(spec.admission.expect("started").value().bytes(), &[1, 2]);
    let seats: Vec<_> =
        spec.seats.iter().map(|row| (row.record.role.as_str().to_owned(), row.record.retired, row.record.replacements)).collect();
    assert_eq!(seats, [("lead".into(), false, 1), ("coder".into(), false, 1), ("reviewer".into(), true, 0), ("tester".into(), false, 0)]);
    let branches: Vec<_> = spec.branches.iter().map(|row| row.record.repository.as_str().to_owned()).collect();
    assert_eq!(branches, ["a", "b"]);
}

// Behaviour: until a convoy retires its admission document is decoded once, however often it is
// read and by whichever version. As it retires the document is let go of, by the version it retired
// from too, and each later read decodes its own. A refusal is told each time and kept by none.
#[test]
fn an_admission_document_is_kept_until_its_convoy_retires() {
    use std::{cell::Cell, sync::Arc};

    let mut home = convoy(request(&[(0, PromiseSource::Template)]));
    let mut world = world();
    world.holds.put(&Ref::new("free"), BTreeSet::new());
    let read = |home: &Home<Convoy>| home.newest_launch("c", None).expect("the log reads").expect("admitted").clone();
    let decodes = Cell::new(0);
    let decode = |bytes: &[u8]| {
        decodes.set(decodes.get() + 1);
        Ok::<_, String>(bytes.to_vec())
    };
    let document_of = |convoy: &Resource<Convoy>| convoy.admission(decode).expect("decodes").expect("started");

    let open = read(&home);
    for _ in 0..2 {
        assert_eq!(open.admission(|_| Err::<Vec<u8>, _>("refused".to_owned())), Err("refused".to_owned()));
    }
    let document = document_of(&open);
    assert_eq!(*document, open.spec().admission.as_ref().expect("started").value().bytes());
    apply(&mut home, verdict(0, Authority::Operator)).expect("kept");
    apply(&mut home, merged()).expect("delivered");
    let delivered = read(&home);
    assert!(Arc::ptr_eq(&document, &document_of(&delivered)));
    assert_eq!(decodes.get(), 1);
    assert_eq!(
        open.spec(),
        convoy(request(&[(0, PromiseSource::Template)])).newest_launch("c", None).expect("reads").expect("held").spec()
    );

    let kept = Arc::downgrade(&document);
    drop(document);
    assert!(kept.upgrade().is_some(), "kept while the convoy has not retired");
    let launch = delivered.name().to_owned();
    home.apply(&launch, Retire { holds: Ref::new("free") }, &world, at()).expect("retired");
    assert!(kept.upgrade().is_none(), "let go of as it retires, with the versions before it still held");

    let retired = read(&home);
    let document = document_of(&retired);
    assert_eq!(*document, open.spec().admission.as_ref().expect("started").value().bytes());
    let read_once = Arc::downgrade(&document);
    drop(document);
    assert!(read_once.upgrade().is_none(), "a retired convoy's is not kept");
    // A version read before it retired may keep it again; a read of the retired one lets go.
    let kept_again = Arc::downgrade(&document_of(&delivered));
    drop(document_of(&retired));
    assert!(kept_again.upgrade().is_none());
}

/// A request for a standing convoy whose crew cannot start yet: only what it wants.
fn waiting(wanted: Option<&[u8]>) -> ConvoyRequest {
    let wanted = wanted.map(document);
    ConvoyRequest { wanted, workflow_ref: None, admission: None, kinds: None, seats: Vec::new(), ..request(&[]) }
}

fn document(bytes: &[u8]) -> Frozen<AdmissionBytes> {
    Frozen::new(AdmissionBytes::new(bytes.to_vec())).expect("freeze")
}

fn started_with(admission: &[u8]) -> Configuration {
    Configuration {
        workflow_ref: "w".into(),
        admission: document(admission),
        kinds: Frozen::new(PromiseKinds::default()).expect("freeze"),
        seats: vec![seat_row("lead", None), seat_row("coder", Some("lead"))],
        retire: Vec::new(),
        branches: vec![HeldBranch { repository: "a".into(), branch: "p/lead".into() }],
    }
}

fn newest(home: &Home<Convoy>) -> ConvoySpec {
    home.newest_launch("c", None).expect("the log reads").expect("exists").spec().clone()
}

// Behaviour (#5633): a standing role's convoy opens with no crew, only what it wants. It delivers
// nothing and relaunches nobody before it starts, and always wants something. Starting it gives it
// its seats, workflow, branches and the standing duty that then holds it open, once.
#[test]
fn a_convoy_opens_without_a_crew_and_starts_once() {
    let mut home = convoy(waiting(Some(&[1])));
    assert!(!newest(&home).started());
    assert_eq!(apply(&mut home, merged()), refused(ConvoyRefusal::NotStarted));
    assert_eq!(apply(&mut home, relaunch(&[], None)), refused(ConvoyRefusal::NotStarted));
    assert_eq!(apply(&mut home, Want { wanted: None }), refused(ConvoyRefusal::NotStarted));
    apply(&mut home, Want { wanted: Some(document(&[2])) }).expect("wants another");
    assert_eq!(newest(&home).wanted, Some(document(&[2])));

    let start = |owner: Option<&str>| Start {
        configuration: started_with(&[3]),
        duties: owner.map(|owner| (DutyId(0), lifetime(owner))).into_iter().collect(),
    };
    assert_eq!(apply(&mut home, start(None)), refused(ConvoyRefusal::NoObligations));
    assert_eq!(apply(&mut home, start(Some("nobody"))), refused(ConvoyRefusal::UnknownSeat));
    apply(&mut home, start(Some("lead"))).expect("started");
    let spec = newest(&home);
    assert!(spec.started());
    assert_eq!((spec.wanted, spec.workflow_ref.as_deref()), (None, Some("w")));
    assert_eq!((spec.seats.len(), spec.branches.len(), spec.duties.len()), (2, 1, 1));
    assert_eq!(apply(&mut home, start(Some("lead"))), refused(ConvoyRefusal::Started));
    assert_eq!(apply(&mut home, merged()), refused(ConvoyRefusal::DutyHolds(BTreeSet::from([DutyId(0)]))));
}

// Behaviour (#5633): only a standing role's convoy may open without a crew, and then it has
// nobody to oblige.
#[test]
fn a_convoy_without_a_crew_wants_something_and_owes_nothing() {
    let home = Home::<Convoy>::new("home").expect("valid declaration");
    let admit = |request: ConvoyRequest| home.create("c", request, &world(), Timestamp(0)).map(drop);
    assert_eq!(admit(waiting(None)), refused(ConvoyRefusal::NotStarted));
    let crewed = ConvoyRequest { seats: vec![seat_row("lead", None)], ..waiting(Some(&[1])) };
    assert_eq!(admit(crewed), refused(ConvoyRefusal::NotStarted));
    let partly = ConvoyRequest { kinds: None, ..request(&[(0, PromiseSource::Template)]) };
    assert_eq!(admit(partly), refused(ConvoyRefusal::NotStarted));
}

// Behaviour (#5633): failures counted in a row are forgotten when a configuration is applied or a
// person has the crew tried again, and not by a relaunch that answers a failure. The time of the
// last one counted stays, so none is counted twice.
#[test]
fn applying_a_configuration_or_resuming_forgets_the_failures() {
    let mut request = request(&[]);
    request.duties = BTreeMap::from([(DutyId(0), lifetime("lead"))]);
    let mut home = convoy(request);
    let uncounted = CountFailures { failures: 1, last_failure_at: None };
    assert_eq!(apply(&mut home, uncounted), refused(ConvoyRefusal::StaleEvidence));
    let three = CountFailures { failures: 3, last_failure_at: Some(Timestamp(9)) };
    let counted = |home: &Home<Convoy>| (newest(home).failures, newest(home).last_failure_at);

    apply(&mut home, three.clone()).expect("counted");
    apply(&mut home, relaunch(&["coder"], None)).expect("relaunched");
    assert_eq!(counted(&home), (3, Some(Timestamp(9))));
    apply(&mut home, Relaunch { cause: RelaunchCause::Resume, ..relaunch(&["coder"], None) }).expect("resumed");
    assert_eq!(counted(&home), (0, Some(Timestamp(9))));

    apply(&mut home, three).expect("counted");
    apply(&mut home, Want { wanted: Some(document(&[2])) }).expect("wants another");
    let configuration = Configuration { seats: Vec::new(), ..started_with(&[2]) };
    apply(&mut home, relaunch(&["coder"], Some(configuration))).expect("rolled");
    assert_eq!((counted(&home), newest(&home).wanted), ((0, Some(Timestamp(9))), None));
}
