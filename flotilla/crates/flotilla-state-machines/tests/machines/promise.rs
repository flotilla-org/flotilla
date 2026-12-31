//! The Promise machine's rules beyond the spec's (`specs/primitives/machines/promises.qnt`, which
//! `tests/conformance/promise.rs` holds it to): whose answer counts, what is left, reasons, owners.

use std::collections::BTreeSet;

use flotilla_schema::{Address, Decoder, Element, Encoder, Position, Text, Timestamp};
use flotilla_state_machines::{
    machines::{
        convoy::ConvoyId,
        promise::{
            self, Accept, Ask, Decide, Drop, Give, Keep, Look, MemoryPromiseWorld, Promise, PromiseEdge, PromiseRefusal, PromiseState,
            SendBack, Submit, Wanted,
        },
    },
    Home, Resource, Version, WriteError,
};

const LABEL: &str = "template/pr";
const FIRST: Position = Position(0);
const SECOND: Position = Position(1);

fn role(name: &str) -> Address {
    format!("project:demo/role:{name}").parse().expect("role")
}

fn change_request() -> Address {
    "forge:github/repo:o%2Fr/cr:12".parse().expect("change request")
}

fn convoy() -> ConvoyId {
    ConvoyId::new("demo#1", "home")
}

fn wanted(name: &str, waits_on: Option<Address>) -> Wanted {
    Wanted { name: name.into(), waits_on, table: "any".into(), r#where: format!("name == \"{name}\"").into() }
}

fn ask() -> Ask {
    Ask {
        convoy: convoy(),
        label: LABEL.into(),
        owner: role("coder"),
        asked_by: role("lead"),
        conditions: vec![wanted("accepted", Some(role("reviewer"))), wanted("merged", None)],
    }
}

/// A home with an open convoy, and the promise asked for.
struct Asked {
    home: Home<Promise>,
    world: MemoryPromiseWorld,
    name: String,
}

impl Asked {
    fn new() -> Self {
        let mut world = MemoryPromiseWorld::default();
        world.open.put(&promise::open(&convoy()), true);
        let home = Home::<Promise>::new("home").expect("valid declaration");
        let name = promise::record_name(&convoy(), LABEL);
        home.create(name.as_str(), ask(), &world, Timestamp(1)).expect("asked");
        Asked { home, world, name }
    }

    fn apply(&self, edge: impl Into<PromiseEdge>, at: i64) -> Result<(), PromiseRefusal> {
        match self.home.apply(&self.name, edge, &self.world, Timestamp(at)) {
            Ok(_) => Ok(()),
            Err(WriteError::Refused(refusal)) => Err(refusal),
            Err(other) => panic!("{other:?}"),
        }
    }

    fn submit(&self, revision: &str, at: i64) {
        self.apply(Submit { address: change_request(), revision: revision.into(), by: role("coder") }, at).expect("submitted");
    }

    fn held(&self) -> Resource<Promise> {
        Resource::clone(&self.home.get(&self.name).expect("the log reads").expect("held"))
    }

    /// What the store's tables say of the latest try: each condition's filter, and the commit the change request is at.
    fn say(&mut self, accepted: bool, merged: bool, head: &str) {
        let held = self.held();
        let latest = &held.spec().latest().expect("a try").record;
        for (condition, holds) in held.spec().conditions.iter().zip([accepted, merged]) {
            self.world.holds.put(&promise::holds(condition, latest), holds);
        }
        self.world.heads.put(&promise::head(&change_request()), Text::from(head));
    }

    fn met_since(&self) -> Vec<Option<i64>> {
        self.held().spec().conditions.iter().map(|condition| condition.met_since.map(|at| at.0)).collect()
    }

    fn left(&self) -> BTreeSet<usize> {
        self.home.judge(&self.name, &self.world, Timestamp(9), promise::left).expect("judged").value
    }
}

fn accept(at: Position, by: &str) -> Accept {
    Accept { at, by: role(by), note: None }
}

fn send_back(at: Position, reason: &str) -> SendBack {
    SendBack { at, by: role("reviewer"), reason: reason.into() }
}

// Behaviour: a try sent back leaves the promise with its owner, both tries and what was said of
// each are kept, and the later one accepted and merged keeps the promise for good.
#[test]
fn work_sent_back_is_tried_again_and_kept() {
    let mut asked = Asked::new();
    asked.submit("aaa1", 2);
    asked.apply(send_back(FIRST, "breaks on 1/0"), 3).expect("sent back");
    assert_eq!((asked.held().state().clone(), asked.held().spec().owner.clone()), (PromiseState::Pending, role("coder")));

    asked.submit("bbb2", 4);
    assert_eq!(asked.apply(accept(FIRST, "reviewer"), 5), Err(PromiseRefusal::NotLatest));
    asked.apply(accept(SECOND, "reviewer"), 5).expect("accepted");
    asked.say(true, false, "bbb2");
    assert_eq!(asked.apply(Keep, 6), Err(PromiseRefusal::Left([1].into())));
    asked.say(true, true, "bbb2");
    asked.apply(Keep, 7).expect("kept");

    let kept = asked.held();
    assert_eq!((kept.state(), kept.since()), (&PromiseState::Kept, Timestamp(7)));
    assert_eq!(kept.spec().tries.iter().map(|row| row.record.answers.len()).collect::<Vec<_>>(), [1, 1]);
    assert_eq!(asked.apply(Drop { by: role("lead"), reason: "late".into() }, 8), Err(PromiseRefusal::Settled));
}

// Behaviour: a yes counts while the change request is at the commit it was given for, and only from
// whoever the condition waits on, by the last thing they said.
#[test]
fn a_yes_counts_from_the_one_waited_on_and_until_more_is_pushed() {
    let mut asked = Asked::new();
    asked.submit("aaa1", 2);
    asked.apply(accept(FIRST, "somebody"), 3).expect("accepted by somebody else");
    asked.say(true, true, "aaa1");
    assert_eq!(asked.left(), [0].into());
    asked.apply(accept(FIRST, "reviewer"), 4).expect("accepted");
    assert_eq!(asked.left(), BTreeSet::new());

    asked.say(true, true, "bbb2");
    assert_eq!(asked.left(), [0].into(), "pushed since");
    asked.world.heads.remove(&promise::head(&change_request()));
    assert_eq!(asked.left(), [0].into(), "not seen yet");

    asked.say(true, true, "aaa1");
    assert_eq!(asked.left(), BTreeSet::new());
    asked.apply(send_back(FIRST, "on second thought"), 5).expect("sent back");
    assert_eq!(asked.left(), [0].into());
}

// Behaviour: what holds is recorded with since when, for the owner to be told what is left. A look
// that finds nothing new writes nothing, and a new try starts with nothing met.
#[test]
fn a_look_records_what_holds_and_since_when() {
    let mut asked = Asked::new();
    assert_eq!(asked.apply(Look, 2), Err(PromiseRefusal::NotSubmitted));
    assert_eq!(asked.left(), [0, 1].into());
    asked.submit("aaa1", 2);
    assert_eq!(asked.apply(Look, 3), Err(PromiseRefusal::Unchanged), "an unanswered filter is not met");
    asked.say(false, true, "aaa1");
    asked.apply(Look, 4).expect("recorded");
    assert_eq!(asked.met_since(), [None, Some(4)]);
    assert_eq!(asked.apply(Look, 5), Err(PromiseRefusal::Unchanged));

    asked.apply(accept(FIRST, "reviewer"), 6).expect("accepted");
    asked.say(true, true, "aaa1");
    asked.apply(Look, 7).expect("recorded");
    assert_eq!(asked.met_since(), [Some(7), Some(4)]);
    asked.say(true, false, "aaa1");
    asked.apply(Look, 8).expect("recorded");
    assert_eq!(asked.met_since(), [Some(7), None]);

    asked.submit("bbb2", 9);
    assert_eq!(asked.met_since(), [None, None]);
}

// Behaviour: a promise is asked for in an open convoy, with something to meet, once by each label.
#[test]
fn a_promise_is_asked_for_once_in_an_open_convoy() {
    let mut asked = Asked::new();
    let again = asked.home.create(asked.name.as_str(), ask(), &asked.world, Timestamp(2));
    assert!(matches!(again, Err(WriteError::Exists(_))), "{again:?}");
    let refused = |world: &MemoryPromiseWorld, ask: Ask| match asked.home.create("other", ask, world, Timestamp(2)) {
        Err(WriteError::Refused(refusal)) => refusal,
        other => panic!("{other:?}"),
    };
    assert_eq!(refused(&asked.world, Ask { conditions: Vec::new(), ..ask() }), PromiseRefusal::NoConditions);
    assert_eq!(refused(&MemoryPromiseWorld::default(), ask()), PromiseRefusal::ConvoyClosed, "unknown here");
    asked.world.open.put(&promise::open(&convoy()), false);
    let closed = asked.home.create("other", ask(), &asked.world, Timestamp(2));
    assert!(matches!(closed, Err(WriteError::Refused(PromiseRefusal::ConvoyClosed))), "{closed:?}");
}

// Behaviour: somebody can decide that an owed promise is kept, whatever was handed in and whichever
// conditions hold, but only with a reason. It is kept for good, who decided and why is in its log,
// and it reads apart from one its conditions kept, also when they all held.
#[test]
fn a_promise_is_kept_by_a_decision_with_a_reason() {
    let decide = |reason: &str| Decide { by: role("lead"), reason: reason.into() };
    let handed_in = |look: bool| {
        let mut asked = Asked::new();
        asked.submit("aaa1", 2);
        asked.apply(accept(FIRST, "reviewer"), 3).expect("accepted");
        asked.say(true, true, "aaa1");
        if look {
            asked.apply(Look, 4).expect("recorded");
        }
        asked
    };
    for asked in [Asked::new(), handed_in(false), handed_in(true)] {
        let before = asked.held();
        for blank in ["", "  "] {
            assert_eq!(asked.apply(decide(blank), 5), Err(PromiseRefusal::NoReason));
        }
        assert_eq!(asked.held(), before, "a refusal writes nothing");
        assert!(!promise::decided(&before), "still owed");

        asked.apply(decide("good enough"), 6).expect("decided");
        let kept = asked.held();
        assert_eq!((kept.state(), kept.since(), promise::decided(&kept)), (&PromiseState::Kept, Timestamp(6), true));
        assert_eq!((asked.met_since(), &kept.spec().tries), (vec![None, None], &before.spec().tries));
        let log = asked.home.log().history(&asked.name, Version(0), usize::MAX);
        let last = &log.last().expect("logged").1.arguments.edge;
        assert!(matches!(last, PromiseEdge::Decide(said) if *said == decide("good enough")), "{last:?}");
        for later in [PromiseEdge::from(decide("again")), Keep.into(), Drop { by: role("lead"), reason: "late".into() }.into()] {
            assert_eq!(asked.apply(later, 7), Err(PromiseRefusal::Settled));
        }
    }

    let asked = handed_in(false);
    asked.apply(Keep, 6).expect("kept by its conditions");
    assert_eq!((asked.held().state().clone(), asked.met_since()), (PromiseState::Kept, vec![Some(6), Some(6)]));
    assert!(!promise::decided(&asked.held()));
}

// Behaviour: sending back and dropping need a reason, a drop's is in the log, and an owed promise can move to another owner.
#[test]
fn reasons_are_given_and_owners_can_change() {
    let asked = Asked::new();
    asked.submit("aaa1", 2);
    assert_eq!(asked.apply(send_back(FIRST, "  "), 3), Err(PromiseRefusal::NoReason));
    assert_eq!(asked.apply(Drop { by: role("lead"), reason: "".into() }, 3), Err(PromiseRefusal::NoReason));

    asked.apply(Give { to: role("tests"), by: role("lead") }, 4).expect("given");
    assert_eq!((asked.held().spec().owner.clone(), asked.held().state().clone()), (role("tests"), PromiseState::Submitted));
    assert_eq!(asked.apply(Give { to: role("tests"), by: role("lead") }, 5), Err(PromiseRefusal::Unchanged));

    asked.apply(Drop { by: role("lead"), reason: "not needed".into() }, 6).expect("dropped");
    let log = asked.home.log().history(&asked.name, Version(0), usize::MAX);
    let last = &log.last().expect("logged").1.arguments.edge;
    assert!(matches!(last, PromiseEdge::Drop(drop) if drop.reason == "not needed"), "{last:?}");
}

// Behaviour: a promise with tries and answers comes back from its rows as it was.
#[test]
fn a_promise_reads_back_from_its_rows() {
    let asked = Asked::new();
    asked.submit("aaa1", 2);
    asked.apply(send_back(FIRST, "breaks on 1/0"), 3).expect("sent back");
    asked.submit("bbb2", 4);
    asked.apply(Accept { at: SECOND, by: role("reviewer"), note: Some("nice".into()) }, 5).expect("accepted");
    let held = asked.held();
    let read: Resource<Promise> = Decoder::decode(Encoder::encode(&held).expect("encodes")).expect("decodes");
    assert_eq!((read.spec(), read.stored_state()), (held.spec(), held.stored_state()));
    assert_eq!(<Resource<Promise> as Element>::TABLES, 3);
}
