//! The readers of messages, sessions and awaited replies in place, each run on both states.

use std::collections::BTreeSet;

use flotilla_address::Address;
use flotilla_engine_messages::{
    attentions::replied_to,
    awaiting::{any_open, deadline_after, deadlines, dropped_from, open_about, open_names},
    crews::{live_parents, pending_for, sessions_holding, sessions_in, sessions_of, threads_of_launches},
    delivered_last,
    inbox_view::{last_session, newest_launch, said},
    last_guidance, last_pending, newest_aboard, replies_at,
    session_inbox::{asked, outside_at},
    sweep::{ended_convoy, ended_seat, replies_to, withdrawn},
    unconfirmed::seat_run,
};
use flotilla_messaging::{AskedSession, OutsideSession};
use flotilla_provisioning::stored::decided_registry;
use flotilla_resources::convoy::engine::seat_address;
use flotilla_schema::{read::RefIn, Identity, Kind, ReadError, Records, Ref, State, Timestamp};
use flotilla_schema_sqlite_testkit::{
    agent_session, convoy, engine::resource, later_build::Cell, message::agent, on_both_states, origin, states::TwoHomes,
};
use flotilla_state_machines::{
    machines::{
        agent_session::{AgentSession, AgentSessionLabel, AgentSessionSpec, AgentSessionState, Channel, EndReason},
        awaiting_reply::{Awaited, AwaitingReply, AwaitingReplySpec, AwaitingReplyState},
        convoy::{Convoy, ConvoyId, ConvoySpec, ConvoyState, Seat},
        message::{DropReason, Message, MessageBody, MessageRef, MessageSpec, MessageState, Relation},
    },
    Resource,
};

const HERE: &str = TwoHomes::HERE;
const THERE: &str = TwoHomes::THERE;

/// A record by name and the home that wrote it.
type Named<'a, K> = (&'a str, &'a str, Resource<K>);

/// Records of the four kinds, each written at its home in the order given.
#[derive(Default)]
struct Held<'a> {
    convoys: Vec<Named<'a, Convoy>>,
    sessions: Vec<Named<'a, AgentSession>>,
    messages: Vec<Named<'a, Message>>,
    awaited: Vec<Named<'a, AwaitingReply>>,
}

impl Held<'_> {
    fn held(&self) -> TwoHomes {
        TwoHomes::of(decided_registry().expect("the kinds"), |home, write| {
            for (name, _, record) in self.convoys.iter().filter(|(_, at, _)| *at == home) {
                write.insert(name, record, &origin()).expect("insert");
            }
            for (name, _, record) in self.sessions.iter().filter(|(_, at, _)| *at == home) {
                write.insert(name, record, &origin()).expect("insert");
            }
            for (name, _, record) in self.messages.iter().filter(|(_, at, _)| *at == home) {
                write.insert(name, record, &origin()).expect("insert");
            }
            for (name, _, record) in self.awaited.iter().filter(|(_, at, _)| *at == home) {
                write.insert(name, record, &origin()).expect("insert");
            }
        })
    }
}

fn address(text: &str) -> Address {
    text.parse().expect("an address")
}

fn a_convoy(role: &str, state: ConvoyState) -> Resource<Convoy> {
    let sample = convoy::sample();
    let mut seats = Records::new();
    let seat = Seat {
        role: role.into(),
        seat: "".into(),
        parent: None,
        supervised_by: address("project:p"),
        failed: None,
        retired: false,
        replacements: 0,
    };
    seats.append(0, seat).expect("room");
    let spec = ConvoySpec { project: address("project:p"), role: Some(role.into()), seats, ..sample.spec().clone() };
    resource(spec, State::new(state, Timestamp(1)))
}

fn open() -> ConvoyState {
    ConvoyState::Open { retired_duties: Default::default() }
}

fn delivered() -> ConvoyState {
    ConvoyState::Delivered { retired_duties: Default::default(), disposition: "merged".into() }
}

/// A session of `role`'s crew in `c#1` of this home, aboard `vessel`, running `thread`.
fn a_session(role: &str, vessel: &str, thread: &str) -> Resource<AgentSession> {
    let spec = AgentSessionSpec {
        convoy: Some(ConvoyId::new("c#1", HERE)),
        vessel: Some(Ref::new(vessel, HERE)),
        role: Some(role.into()),
        ..Default::default()
    };
    let mut state = AgentSessionState::live(Channel::Detached);
    if let AgentSessionState::Live { harness, thread_id, .. } = &mut state {
        (*harness, *thread_id) = (Some("codex".into()), Some(thread.into()));
    }
    resource(spec, State::new(state, Timestamp(5)))
}

fn ended(session: Resource<AgentSession>) -> Resource<AgentSession> {
    let ended = AgentSessionState::Ended {
        reason: EndReason::Completed,
        activity: None,
        activity_since: None,
        activity_cause: None,
        stop_notice: None,
        stop_resets_at: None,
        harness: Some("codex".into()),
        thread_id: Some("t1".into()),
    };
    resource(session.spec().clone(), State::new(ended, Timestamp(9)))
}

fn a_message(inbox: &Address, says: &str, state: MessageState, since: i64) -> Resource<Message> {
    let body = MessageBody::text(says).expect("a small body");
    resource(MessageSpec::new(address("project:sender"), inbox.clone(), Relation::Peer, body), State::new(state, Timestamp(since)))
}

fn replying(message: Resource<Message>, to: (&str, &str)) -> Resource<Message> {
    let spec = MessageSpec { in_reply_to: Some(MessageRef::new(to.0, to.1)), ..message.spec().clone() };
    message.with_spec(spec)
}

fn received(at: i64) -> MessageState {
    MessageState::Awaiting { receiver: agent("s", HERE), delivered_at: Timestamp(at) }
}

fn dropped(at: i64) -> MessageState {
    MessageState::Dropped {
        reason: DropReason::Expired,
        receiver: Some(agent("s", HERE)),
        delivered_at: Some(Timestamp(at)),
        watermark: None,
    }
}

fn awaited(kind: &str, message: (&str, &str), deadline: Option<i64>, state: AwaitingReplyState) -> Resource<AwaitingReply> {
    let spec = AwaitingReplySpec {
        message: MessageRef::new(message.0, message.1),
        sender: address("project:sender"),
        recipient: address("project:p"),
        subject: Some(address("project:subject")),
        kind: kind.into(),
        awaited: Awaited::Reply,
        deadline: deadline.map(Timestamp),
        report: None,
        stall_reason: None,
        proposed_disposition: None,
    };
    resource(spec, State::new(state, Timestamp(3)))
}

fn refused<T: std::fmt::Debug>(read: Result<T, ReadError>, of: &'static str) {
    assert!(matches!(&read, Err(ReadError::Unreadable { field, .. }) if *field == of), "{read:?}");
}

// Behaviour: a crew's sessions are found by the convoy they name, at every home, and what a session
// ran by its launch or its vessel.
#[test]
fn a_crews_sessions_are_told_from_their_records() {
    let seat = seat_address(&address("project:p"), "c#1", "coder").expect("a seat");
    let held = Held {
        convoys: vec![("c#1", HERE, a_convoy("coder", open()))],
        sessions: vec![
            ("c#1-coder#1", HERE, ended(a_session("coder", "c-work#1", "t1"))),
            ("c#1-coder#2", HERE, a_session("coder", "c-work#2", "t2")),
            ("c#1-coder#3", THERE, a_session("coder", "c-work#3", "t3")),
            ("c#1-reviewer#1", HERE, a_session("reviewer", "c-work#1", "t4")),
            ("other#1", HERE, agent_session::sample()),
        ],
        ..Default::default()
    }
    .held();
    let convoy = ConvoyId::new("c#1", HERE);
    on_both_states!(&mut held.states(), |backend, read| {
        let sessions = sessions_of(read, RefIn::new("c#1", HERE), "coder").expect("they read");
        let told: BTreeSet<_> = sessions.iter().map(|session| (session.name.as_str(), session.home.as_str(), session.ended)).collect();
        let expected = [("c#1-coder#1", HERE, Some(Timestamp(9))), ("c#1-coder#2", HERE, None), ("c#1-coder#3", THERE, None)];
        assert_eq!(told, expected.into(), "{backend}");
        assert_eq!(sessions_holding(read, &seat).expect("they read").len(), 3, "{backend}");
        assert_eq!(sessions_holding(read, &address("project:p")).expect("none").len(), 0, "{backend}");
        assert_eq!(sessions_in(read, HERE, &[AgentSessionLabel::Ended]), Ok(vec!["c#1-coder#1".to_owned()]), "{backend}");
        let threads = threads_of_launches(read, HERE, "c#1-coder", Some(2), "codex").expect("they read");
        assert_eq!(threads, [(1, "c#1-coder#1".to_owned(), "t1".to_owned())], "{backend}");
        assert_eq!(threads_of_launches(read, HERE, "c#1-coder", None, "claude"), Ok(vec![]), "{backend}");
        assert_eq!(live_parents(read, HERE, &convoy, "fixer", "coder"), Ok(vec!["c#1-coder#2".to_owned()]), "{backend}");
        assert_eq!(live_parents(read, HERE, &convoy, "reviewer", "coder"), Ok(vec![]), "{backend}");
        let vessels = BTreeSet::from([("c-work#1".to_owned(), HERE.to_owned())]);
        assert_eq!(newest_aboard(read, &convoy, "coder", &vessels), Ok(Some(("c#1-coder#1".into(), HERE.into()))), "{backend}");
        assert_eq!(seat_run(read, "c#1-coder#3"), Ok(Some(("c#1".into(), "coder".into()))), "{backend}");
        assert_eq!(seat_run(read, "other#1"), Ok(None), "{backend}");
    });
}

// Behaviour: a session whose state does not read refuses what asks whether its crew runs, and is
// left out of a listing by state.
#[test]
fn a_session_that_does_not_read_is_not_taken_as_ended() {
    let held = Held {
        sessions: vec![
            ("c#1-coder#1", HERE, a_session("coder", "c-work#1", "t1")),
            ("c#1-coder#2", HERE, a_session("coder", "c-work#2", "t2")),
        ],
        ..Default::default()
    }
    .held()
    .later("agent_session", "c#1-coder#1", "state", Cell::Text("zz"));
    on_both_states!(&mut held.states(), |_backend, read| {
        refused(sessions_of(read, RefIn::new("c#1", HERE), "coder"), "state");
        refused(live_parents(read, HERE, &ConvoyId::new("c#1", HERE), "fixer", "coder"), "state");
        assert_eq!(sessions_in(read, HERE, &[AgentSessionLabel::Live]), Ok(vec!["c#1-coder#2".to_owned()]));
        assert_eq!(sessions_of(read, RefIn::new("c#1", HERE), "reviewer").map(|crew| crew.len()), Ok(0));
    });
}

// Behaviour: an inbox tells what waits in it, what was delivered last and what each message says;
// a message this build cannot read waits, and those after it are given.
#[test]
fn an_inbox_is_told_from_its_messages() {
    let inbox = address("project:p");
    let messages = || Held {
        messages: vec![
            ("m1", HERE, a_message(&inbox, "one", MessageState::Pending, 10)),
            ("m2", HERE, a_message(&inbox, "two", MessageState::Pending, 20)),
            ("m3", HERE, a_message(&inbox, "three", received(30), 30)),
            ("m4", HERE, a_message(&inbox, "four", dropped(40), 41)),
            ("m5", THERE, a_message(&inbox, "five", MessageState::Pending, 5)),
        ],
        ..Default::default()
    };
    let pending = |held: TwoHomes, skipped: &[&str]| {
        let mut answers = Vec::new();
        let skipped = skipped.iter().map(|name| (*name).to_owned()).collect();
        on_both_states!(&mut held.states(), |_backend, read| {
            let (dated, typed) = pending_for(read, HERE, &BTreeSet::from([inbox.clone()]), &[], &skipped).expect("they read");
            assert_eq!(typed.iter().map(|message| message.name.to_string()).collect::<BTreeSet<_>>(), skipped);
            answers.push(dated.into_iter().map(|(_, message)| message.name.to_string()).collect::<Vec<_>>());
        });
        assert_eq!(answers[0], answers[1], "both states answer alike");
        answers.remove(0)
    };
    assert_eq!(pending(messages().held(), &[]), ["m1", "m2"]);
    assert_eq!(pending(messages().held(), &["m1"]), ["m2"]);
    assert_eq!(pending(messages().held().later("message", "m1", "admitted_seq", Cell::Int(-1)), &[]), ["m2"]);
    on_both_states!(&mut messages().held().states(), |backend, read| {
        assert_eq!(delivered_last(read, &inbox), Ok(Some(("m3".into(), HERE.into()))), "{backend}");
        assert_eq!(last_pending(read, &inbox), Ok(Some(Timestamp(20))), "{backend}");
        assert_eq!(last_pending(read, &address("project:empty")), Ok(None), "{backend}");
        assert_eq!(said(read, "m5", THERE), Ok(Some("five".to_owned())), "{backend}");
        assert_eq!(said(read, "m5", HERE), Ok(None), "{backend}");
        assert_eq!(dropped_from(read, &MessageRef::new("m4", HERE)), Ok(Some(address("project:sender"))), "{backend}");
        assert_eq!(dropped_from(read, &MessageRef::new("m1", HERE)), Ok(None), "{backend}");
    });
    on_both_states!(&mut messages().held().later("message", "m3", "state", Cell::Text("zz")).states(), |backend, read| {
        assert_eq!(said(read, "m3", HERE), Ok(Some("three".to_owned())), "what it says reads, though its state does not: {backend}");
        refused(dropped_from(read, &MessageRef::new("m3", HERE)), "state");
    });
}

// Behaviour: a supervisor's guidance is found past what others and the fleet's roles sent since, and
// not once what was delivered after the moment asked about is passed. What a passed message's own
// fields say, where they do not read, is not asked; one that decides the answer refuses it.
#[test]
fn guidance_is_the_last_a_supervisor_sent() {
    let inbox = address("project:p");
    let from = |sender: &str, relation, state| {
        let message = a_message(&inbox, "go on", state, 1);
        let spec = MessageSpec { sender: address(sender), relation, ..message.spec().clone() };
        message.with_spec(spec)
    };
    let messages = || {
        let messages = vec![
            ("older", HERE, from("person:x", Relation::Supervisor, received(10_000_000))),
            ("guides", THERE, from("person:x", Relation::Supervisor, dropped(20_000_000))),
            ("role", HERE, from("project:role", Relation::Supervisor, received(30_000_000))),
            ("peer", HERE, from("person:x", Relation::Peer, received(40_000_000))),
        ];
        Held { messages, ..Default::default() }.held()
    };
    let after = |seconds| chrono::DateTime::from_timestamp(seconds, 0);
    let by_role = |sender: &Address| *sender == address("project:role");
    let guides = Ok(Some(("guides".to_owned(), THERE.to_owned())));
    on_both_states!(&mut messages().states(), |backend, read| {
        assert_eq!(last_guidance(read, &inbox, None, by_role), guides, "{backend}");
        assert_eq!(last_guidance(read, &inbox, after(19), by_role), guides, "{backend}");
        assert_eq!(last_guidance(read, &inbox, after(20), by_role), Ok(None), "{backend}");
        assert_eq!(last_guidance(read, &address("project:empty"), None, by_role), Ok(None), "{backend}");
    });
    on_both_states!(&mut messages().later("message", "peer", "admitted_seq", Cell::Int(-1)).states(), |backend, read| {
        assert_eq!(last_guidance(read, &inbox, None, by_role), guides, "{backend}");
    });
    on_both_states!(&mut messages().later("message", "peer", "relation", Cell::Text("zz")).states(), |_backend, read| {
        refused(last_guidance(read, &inbox, None, by_role), "relation");
    });
}

// Behaviour: a question stands as its own record and its replies say; a reply is held by the home it
// is asked of.
#[test]
fn a_question_stands_as_its_record_and_replies_say() {
    let inbox = address("project:p");
    let ask = |state| a_message(&inbox, "well?", state, 1);
    let held = Held {
        messages: vec![
            ("waits", HERE, ask(MessageState::Pending)),
            ("taken", HERE, ask(received(1))),
            ("gone", HERE, ask(dropped(1))),
            ("answered", HERE, ask(received(1))),
            ("reply", THERE, replying(ask(MessageState::Pending), ("answered", HERE))),
        ],
        sessions: vec![(
            "outside-1",
            HERE,
            agent_session::sample().with_spec(AgentSessionSpec { on_behalf_of: Some(address("person:x")), ..Default::default() }),
        )],
        ..Default::default()
    }
    .held();
    on_both_states!(&mut held.states(), |backend, read| {
        let cases = [
            ("waits", AskedSession::Waits),
            ("taken", AskedSession::Taken),
            ("gone", AskedSession::Gone),
            ("answered", AskedSession::Answered),
            ("unheld", AskedSession::Unheld),
        ];
        for (name, expected) in cases {
            assert_eq!(asked(read, name, HERE), Ok(expected), "{name}, {backend}");
        }
        assert_eq!(replied_to(read, "answered", HERE), Ok(true), "{backend}");
        assert_eq!(replied_to(read, "answered", THERE), Ok(false), "{backend}");
        let answered = MessageRef::new("answered", HERE);
        assert_eq!(replies_at(read, &answered, THERE), Ok(vec![(MessageRef::new("reply", THERE), inbox.clone())]), "{backend}");
        assert_eq!(replies_at(read, &answered, HERE), Ok(vec![]), "{backend}");
        let original = Identity { kind: Resource::<Message>::CODE, name: "answered".into(), home: HERE.into() };
        assert_eq!(replies_to(read, "reply", THERE), Some(original), "{backend}");
        assert_eq!(replies_to(read, "waits", HERE), None, "{backend}");
        let outside = OutsideSession { on_behalf_of: Some(address("person:x")), ended: false };
        assert_eq!(outside_at(read, "outside-1", HERE), Ok(Some(outside)), "{backend}");
        assert_eq!(outside_at(read, "outside-2", HERE), Ok(None), "{backend}");
    });
}

// Behaviour: a home's open records are told by kind, subject and deadline; one whose state does not
// read may be open, and is named by no list of those that are.
#[test]
fn awaited_replies_are_told_from_their_records() {
    let subject = address("project:subject");
    let gave_up = || AwaitingReplyState::Withdrawn { reason: "superseded".into() };
    let held = Held {
        awaited: vec![
            ("late", HERE, awaited("stall", ("m1", HERE), Some(200), AwaitingReplyState::Open)),
            ("soon", HERE, awaited("ask", ("m2", HERE), Some(100), AwaitingReplyState::Open)),
            ("never", HERE, awaited("stall", ("m3", HERE), None, AwaitingReplyState::Open)),
            ("over", HERE, awaited("note", ("m4", HERE), Some(50), gave_up())),
            ("theirs", THERE, awaited("stall", ("m5", THERE), Some(10), AwaitingReplyState::Open)),
        ],
        ..Default::default()
    };
    let named = |found: Vec<String>| found.into_iter().collect::<BTreeSet<_>>();
    on_both_states!(&mut held.held().states(), |backend, read| {
        let all = vec![("soon".to_owned(), Timestamp(100)), ("late".to_owned(), Timestamp(200))];
        assert_eq!(deadlines(read, HERE, |_| true), Ok(all.clone()), "{backend}");
        assert_eq!(deadlines(read, HERE, |at| at < Timestamp(150)), Ok(all[..1].to_vec()), "{backend}");
        assert_eq!(deadline_after(read, HERE, Timestamp(100)), Ok(Some(Timestamp(200))), "{backend}");
        assert_eq!(deadline_after(read, HERE, Timestamp(200)), Ok(None), "{backend}");
        assert_eq!(any_open(read, HERE, "stall"), Ok(true), "{backend}");
        assert_eq!(any_open(read, HERE, "note"), Ok(false), "{backend}");
        assert_eq!(open_names(read, HERE, "stall").map(named), Ok(["late", "never"].map(String::from).into()), "{backend}");
        let about = open_about(read, HERE, &subject, "ask").expect("it reads");
        assert_eq!(about, [("soon".to_owned(), address("project:sender"))], "{backend}");
        let record = |name: &str, home: &str| Identity { kind: Resource::<AwaitingReply>::CODE, name: name.into(), home: home.into() };
        let sender = address("project:sender");
        assert_eq!(withdrawn(read, &record("over", HERE), HERE), Ok(Some(("m4".to_owned(), sender))), "{backend}");
        assert_eq!(withdrawn(read, &record("over", HERE), THERE), Ok(None), "{backend}");
        assert_eq!(withdrawn(read, &record("late", HERE), HERE), Ok(None), "{backend}");
    });
    on_both_states!(&mut held.held().later("awaiting_reply", "over", "state", Cell::Text("zz")).states(), |backend, read| {
        assert_eq!(any_open(read, HERE, "note"), Ok(true), "{backend}");
        assert_eq!(open_names(read, HERE, "note"), Ok(vec![]), "{backend}");
    });
}

// Behaviour: a seat's convoy ended when every launch holding the seat did; one whose state does not
// read is not known to have.
#[test]
fn a_seats_convoy_ended_only_when_its_state_says_so() {
    let seat = seat_address(&address("project:p"), "c#1", "coder").expect("a seat");
    let other = seat_address(&address("project:p"), "c#1", "reviewer").expect("a seat");
    let of = |state| Held {
        convoys: vec![("c#1", HERE, a_convoy("coder", state))],
        sessions: vec![("c#1-coder#1", HERE, a_session("coder", "c-work#1", "t1"))],
        ..Default::default()
    };
    on_both_states!(&mut of(delivered()).held().states(), |backend, read| {
        assert!(ended_seat(read, &seat).expect("it reads").is_some(), "{backend}");
        assert_eq!(ended_seat(read, &other), Ok(None), "{backend}");
        assert_eq!(ended_convoy(read, &seat), Ok(true), "{backend}");
        let launch = newest_launch(read, &seat).expect("it reads").expect("a launch");
        assert_eq!(last_session(read, &launch, "coder"), Ok(Some("c#1-coder#1".to_owned())), "{backend}");
        assert_eq!(last_session(read, &launch, "reviewer"), Ok(None), "{backend}");
    });
    let later = of(delivered()).held().later("convoy", "c#1", "state", Cell::Text("zz"));
    for held in [of(open()).held(), later] {
        on_both_states!(&mut held.states(), |backend, read| {
            assert_eq!(ended_seat(read, &seat), Ok(None), "{backend}");
            assert_eq!(ended_convoy(read, &seat), Ok(false), "{backend}");
        });
    }
}
