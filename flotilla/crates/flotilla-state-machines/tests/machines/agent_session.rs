//! AgentSession against `specs/primitives/machines/agent_session.qnt`.

use flotilla_quint_testkit::agent_session::agent_session_request;
use flotilla_schema::{Code, CodeEnum, Timestamp};
use flotilla_state_machines::{
    machines::agent_session::{
        Activity, ActivityObservation, AgentSession, AgentSessionEdgeKind, AgentSessionLabel, AgentSessionRefusal, AgentSessionState,
        Attach, Channel, ChannelPresence, Detach, End, EndReason, Holds, Identify, MemoryAgentSessionWorld, Observe, ObservedStop, Receive,
        Retire, SessionEnd, StopNotice,
    },
    Coded, Diagram, Home, InputRead, Machine, Ref, Transport, Version, WriteError,
};

fn at(micros: i64) -> Timestamp {
    Timestamp::from_micros(micros)
}

fn home() -> Home<AgentSession> {
    let home = Home::<AgentSession>::new("kiwi").expect("valid declaration");
    home.create("s", agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(0)).expect("created");
    home
}

fn end(reason: EndReason) -> End {
    End { reason, observed: Ref::new("s") }
}

fn attach() -> Attach {
    Attach { observed: Ref::new("s") }
}

fn detach() -> Detach {
    Detach { observed: Ref::new("s") }
}

fn channel(present: Option<bool>) -> MemoryAgentSessionWorld {
    let mut world = MemoryAgentSessionWorld::default();
    if let Some(present) = present {
        world.channels.put(&Ref::<ChannelPresence>::new("s"), present);
    }
    world
}

fn ended_with(reason: Option<EndReason>) -> MemoryAgentSessionWorld {
    let mut world = MemoryAgentSessionWorld::default();
    if let Some(reason) = reason {
        world.ends.put(&Ref::<SessionEnd>::new("s"), reason);
    }
    world
}

fn refused(refusal: AgentSessionRefusal) -> Option<WriteError<AgentSession>> {
    Some(WriteError::Refused(refusal))
}

fn state(home: &Home<AgentSession>) -> AgentSessionState {
    home.get("s").expect("the log reads").expect("exists").state().clone()
}

fn live(channel: Channel) -> AgentSessionState {
    AgentSessionState::live(channel)
}

// The declaration obeys the engine's rules.
#[test]
fn the_declaration_validates() {
    assert_eq!(AgentSession::definition().validate(), Ok(()));
}

// Codes are stable identities: a rename must never change them.
#[test]
fn codes_and_names_are_pinned() {
    let labels: Vec<_> = AgentSessionLabel::ALL.iter().map(|s| (s.name(), s.code())).collect();
    assert_eq!(labels, [("Live", Code::new("li")), ("Ended", Code::new("en")), ("Retired", Code::new("re"))]);
    let edges: Vec<_> = AgentSessionEdgeKind::ALL.iter().map(|k| (k.name(), k.code())).collect();
    let codes =
        [("attach", "at"), ("detach", "de"), ("end", "en"), ("receive", "rv"), ("observe", "ob"), ("identify", "id"), ("retire", "re")];
    assert_eq!(edges, codes.map(|(name, code)| (name, Code::new(code))));
}

// The diagram shows the ADR's table: the channel moving within Live, a
// receipt keeping Live, Live → Ended with its reason, and Ended → Retired;
// the labels view keeps only the lifecycle.
#[test]
fn mermaid_is_pinned() {
    let head = "---\ntitle: AgentSession\n---\nstateDiagram-v2\n  direction LR\n  [*] --> Live\n";
    let channel = "  Live --> Live: attach [channel]\n  Live --> Live: detach [channel]\n  Live --> Live: receive\n  Live --> Live: observe [activity, activity_since, activity_cause, stop_notice, stop_resets_at]\n  Live --> Live: identify [harness, thread_id]\n";
    let rest = "  Live --> Ended: end [reason]\n  Ended --> Retired: retire\n  Retired --> [*]\n  note right of Retired: the session ended and nothing holds it\n";
    let definition = AgentSession::definition();
    assert_eq!(definition.mermaid(Diagram::Full), format!("{head}{channel}{rest}"));
    assert_eq!(definition.mermaid(Diagram::Labels), format!("{head}{rest}"));
}

// A receipt is a Receive edge (R4, G11): Live to the same Live on either
// channel, reading nothing, its event carrying the message and transport,
// and its master the message, so the message's gates find the entries about it.
#[test]
fn a_receipt_is_a_receive_edge_about_its_message() {
    let h = home();
    let receive = || Receive { message: "m".into(), transport: Transport::Notify };
    let event = h.apply("s", receive(), &channel(None), at(1)).expect("received while detached");
    assert_eq!((event.from, event.to), (AgentSessionLabel::Live, AgentSessionLabel::Live));
    assert!(event.arguments.reads.is_empty(), "an ungated receipt reads nothing");
    assert_eq!(h.definition().master(&event.arguments.edge).as_deref(), Some("m"));
    assert_eq!(h.definition().master(&attach().into()), None);
    h.apply("s", attach(), &channel(Some(true)), at(2)).expect("attached");
    h.apply("s", receive(), &channel(None), at(3)).expect("received while attached");
    assert_eq!(state(&h), live(Channel::Attached), "a receipt keeps the channel");
    assert_eq!(h.log().history("s", Version(0), usize::MAX).len(), 3);
}

// A new session is Live and Detached; a name is created once.
#[test]
fn create_makes_a_live_detached_session_once() {
    let h = home();
    assert_eq!(state(&h), live(Channel::Detached));
    assert_eq!(
        h.create("s", agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(0)).err(),
        Some(WriteError::Exists("s".into()))
    );
    assert_eq!(h.apply("other", attach(), &channel(Some(true)), at(1)).err(), Some(WriteError::Unknown("other".into())));
}

// End needs the session's end observed with the edge's reason; the Ended
// state then carries that reason.
#[test]
fn end_needs_an_observed_end_with_that_reason() {
    for reason in [EndReason::Completed, EndReason::Lost] {
        let other = if reason == EndReason::Completed { EndReason::Lost } else { EndReason::Completed };
        let h = home();
        assert_eq!(h.apply("s", end(reason), &ended_with(None), at(1)).err(), refused(AgentSessionRefusal::MissingEvidence));
        assert_eq!(h.apply("s", end(reason), &ended_with(Some(other)), at(1)).err(), refused(AgentSessionRefusal::MissingEvidence));
        let event = h.apply("s", end(reason), &ended_with(Some(reason)), at(2)).expect("ended");
        assert_eq!(event.arguments.reads, [InputRead { kind: "session_end".into(), name: "s".into(), version: Some(Version(1)) }]);
        assert_eq!(state(&h), AgentSessionState::ended(reason));
    }
}

// Attach needs a detached channel, then one observed present; detach needs an
// attached channel, then one observed absent (no observation is not an
// absence). Both change only the channel and keep the session Live.
#[test]
fn channel_edges_need_the_right_channel_then_an_observation() {
    let h = home();
    assert_eq!(h.apply("s", detach(), &channel(Some(false)), at(1)).err(), refused(AgentSessionRefusal::WrongChannel));
    assert_eq!(h.apply("s", attach(), &channel(None), at(1)).err(), refused(AgentSessionRefusal::MissingEvidence));
    assert_eq!(h.apply("s", attach(), &channel(Some(false)), at(1)).err(), refused(AgentSessionRefusal::MissingEvidence));
    let event = h.apply("s", attach(), &channel(Some(true)), at(2)).expect("attached");
    assert_eq!((event.from, event.to), (AgentSessionLabel::Live, AgentSessionLabel::Live));
    assert_eq!(state(&h), live(Channel::Attached));
    // The wrong channel refuses before the observation is read.
    assert_eq!(h.apply("s", attach(), &channel(None), at(3)).err(), refused(AgentSessionRefusal::WrongChannel));
    assert_eq!(h.apply("s", detach(), &channel(None), at(3)).err(), refused(AgentSessionRefusal::MissingEvidence));
    assert_eq!(h.apply("s", detach(), &channel(Some(true)), at(3)).err(), refused(AgentSessionRefusal::MissingEvidence));
    h.apply("s", detach(), &channel(Some(false)), at(4)).expect("detached");
    assert_eq!(state(&h), live(Channel::Detached));
}

// Once ended, every edge refuses AlreadyEnded before any channel check,
// receipts too.
#[test]
fn an_ended_session_refuses_everything_with_already_ended() {
    let h = home();
    h.apply("s", attach(), &channel(Some(true)), at(1)).expect("attached");
    let receipt = Receive { message: "m".into(), transport: Transport::Turn };
    h.apply("s", receipt.clone(), &channel(None), at(1)).expect("received while live");
    h.apply("s", end(EndReason::Lost), &ended_with(Some(EndReason::Lost)), at(2)).expect("ended");
    let already = refused(AgentSessionRefusal::AlreadyEnded);
    // Attach would be WrongChannel and detach would pass on a live session.
    assert_eq!(h.apply("s", attach(), &channel(Some(true)), at(3)).err(), already);
    assert_eq!(h.apply("s", detach(), &channel(Some(false)), at(3)).err(), already);
    assert_eq!(h.apply("s", end(EndReason::Lost), &ended_with(Some(EndReason::Lost)), at(3)).err(), already);
    assert_eq!(h.apply("s", receipt, &channel(None), at(3)).err(), already);
    assert_eq!(state(&h), AgentSessionState::ended(EndReason::Lost));
}

// Retire takes an ended session whose holds were read and are empty, and only one: a Live session
// refuses NotEnded, unread holds HoldsUnread, and a dependent Held. Retired keeps the reason and
// identity it ended with, and refuses every edge, Retire too.
#[test]
fn retire_needs_an_ended_session_that_nothing_holds() {
    let retire = || Retire { holds: Ref::new("s") };
    let holds = |held: &[&str]| {
        let mut world = MemoryAgentSessionWorld::default();
        world.holds.put(&Ref::<Holds>::new("s"), held.iter().map(|hold| hold.to_string()).collect());
        world
    };
    let h = home();
    assert_eq!(h.apply("s", retire(), &holds(&[]), at(1)).err(), refused(AgentSessionRefusal::NotEnded));
    h.apply("s", Identify { harness: "claude-code".into(), thread_id: "t1".into() }, &channel(None), at(1)).expect("identified");
    h.apply("s", end(EndReason::Completed), &ended_with(Some(EndReason::Completed)), at(2)).expect("ended");
    assert_eq!(h.apply("s", retire(), &MemoryAgentSessionWorld::default(), at(3)).err(), refused(AgentSessionRefusal::HoldsUnread));
    assert_eq!(
        h.apply("s", retire(), &holds(&["message:m"]), at(3)).err(),
        refused(AgentSessionRefusal::Held(["message:m".to_string()].into()))
    );
    let event = h.apply("s", retire(), &holds(&[]), at(4)).expect("retired");
    assert_eq!((event.from, event.to), (AgentSessionLabel::Ended, AgentSessionLabel::Retired));
    assert_eq!(event.arguments.reads, [InputRead { kind: "session-holds".into(), name: "s".into(), version: Some(Version(1)) }]);
    assert_eq!(state(&h).end_reason(), Some(EndReason::Completed));
    assert_eq!(state(&h).identity(), Some(("claude-code", "t1")));
    let already = refused(AgentSessionRefusal::AlreadyEnded);
    assert_eq!(h.apply("s", retire(), &holds(&[]), at(5)).err(), already);
    assert_eq!(h.apply("s", attach(), &channel(Some(true)), at(5)).err(), already);
    assert_eq!(h.apply("s", Receive { message: "m".into(), transport: Transport::Turn }, &channel(None), at(5)).err(), already);
}

// The harness and its thread are what was last observed: the same again is refused, another
// thread replaces it, and it is kept through later edges and the end, which refuses another.
#[test]
fn the_harness_and_thread_are_those_last_identified() {
    let h = home();
    let identify = |thread: &str| Identify { harness: "claude-code".into(), thread_id: thread.into() };
    assert_eq!(state(&h).identity(), None);
    h.apply("s", identify("t1"), &channel(None), at(1)).expect("identified");
    assert_eq!(h.apply("s", identify("t1"), &channel(None), at(2)).err(), refused(AgentSessionRefusal::AlreadyIdentified));
    h.apply("s", identify("t2"), &channel(None), at(2)).expect("a new thread");
    assert_eq!(state(&h).identity(), Some(("claude-code", "t2")));
    h.apply("s", attach(), &channel(Some(true)), at(3)).expect("attached");
    h.apply("s", Observe { activity: Activity::Working, cause: "run".into(), stop: None }, &channel(None), at(4)).expect("observed");
    h.apply("s", end(EndReason::Completed), &ended_with(Some(EndReason::Completed)), at(5)).expect("ended");
    assert_eq!(state(&h).identity(), Some(("claude-code", "t2")));
    assert_eq!(h.apply("s", identify("t3"), &channel(None), at(6)).err(), refused(AgentSessionRefusal::AlreadyEnded));
}

// Owner ruling #3625: only changes write the observation and the home log;
// all lifecycle edges preserve it, and an ended session refuses Observe.
// Generate all four activities, repeated causes, stop notices, both channel states and both ends.
#[hegel::test]
fn activity_observations_change_only_on_a_real_change(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let h = home();
    assert_eq!(state(&h).observation(), None);
    let world = MemoryAgentSessionWorld::default();
    for tick in 1..=tc.draw(gs::integers::<i64>().min_value(4).max_value(30)) {
        let activity = [Activity::Working, Activity::NeedsInput, Activity::Idle, Activity::Interrupted]
            [tc.draw(gs::integers::<usize>().min_value(0).max_value(3))];
        let cause = format!("event-{}", tc.draw(gs::integers::<u8>().min_value(0).max_value(3)));
        // A hook carries the harness's stop notice now and then (#4906): one of two notices, with a
        // reset time or without.
        let stop = match tc.draw(gs::integers::<u8>().min_value(0).max_value(4)) {
            0..=2 => None,
            notice => Some(ObservedStop {
                notice: format!("You've hit your limit {notice}"),
                resets_at: tc.draw(gs::booleans()).then(|| at(1_000 + i64::from(notice))),
            }),
        };
        let notice = stop.as_ref().map(|stop| StopNotice { text: stop.notice.as_str().into(), resets_at: stop.resets_at });
        let before = h.get("s").expect("the log reads").unwrap().clone();
        let result = h.apply("s", Observe { activity, cause: cause.clone(), stop }, &world, at(tick));
        // The same activity is no change, unless it brings a notice other than the one held; and
        // a held notice stands until the next turn's Working or another stop, so a screen read of
        // the harness's menu (NeedsInput) does not erase it.
        let old = before.state().observation();
        if old.as_ref().is_some_and(|old| old.activity == activity && (notice.is_none() || old.stop == notice)) {
            assert_eq!(result.err(), refused(AgentSessionRefusal::UnchangedActivity));
            assert_eq!(h.get("s").expect("the log reads").unwrap(), before);
        } else if old.as_ref().is_some_and(|old| old.stop.is_some()) && notice.is_none() && activity != Activity::Working {
            assert_eq!(result.err(), refused(AgentSessionRefusal::StopHeld));
            assert_eq!(h.get("s").expect("the log reads").unwrap(), before);
        } else {
            result.expect("activity changed");
            // A change writes the notice it was observed with, and clears one it was not.
            assert_eq!(
                state(&h).observation(),
                Some(ActivityObservation { activity, activity_since: at(tick), activity_cause: cause.into(), stop: notice })
            );
            assert!(h.get("s").expect("the log reads").unwrap().version() > before.version());
        }
        assert_eq!(h.get("s").expect("the log reads").unwrap().since(), at(0));
    }
    let observation = state(&h).observation();
    h.apply("s", attach(), &channel(Some(true)), at(40)).unwrap();
    assert_eq!(state(&h).observation(), observation);
    h.apply("s", detach(), &channel(Some(false)), at(41)).unwrap();
    assert_eq!(state(&h).observation(), observation);
    let reason = if tc.draw(gs::booleans()) { EndReason::Lost } else { EndReason::Completed };
    h.apply("s", end(reason), &ended_with(Some(reason)), at(42)).unwrap();
    assert_eq!(state(&h).observation(), observation);
    let before = h.get("s").expect("the log reads").unwrap().clone();
    assert_eq!(
        h.apply("s", Observe { activity: Activity::Working, cause: "late".into(), stop: None }, &world, at(43)).err(),
        refused(AgentSessionRefusal::AlreadyEnded)
    );
    assert_eq!(h.get("s").expect("the log reads").unwrap(), before);
}

// Merge danger (#4906): an Observe edge's arguments, as this build logs them with a stop notice,
// decode on an older build, whose Observe has no `stop` and ignores it; and an older build's
// arguments, which carry none, decode here with no notice.
#[test]
fn observe_arguments_read_across_builds() {
    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct OlderObserve {
        activity: Activity,
        cause: String,
    }
    let limits = &flotilla_schema::INLINE_LIMITS;
    let stop = ObservedStop { notice: "You've hit your weekly limit · resets Dec 20, 6pm (UTC)".into(), resets_at: Some(at(9)) };
    let newer = Observe { activity: Activity::Idle, cause: "StopFailure".into(), stop: Some(stop) };
    let bytes = flotilla_cbor::to_vec(&newer, limits).expect("encode");
    let read: OlderObserve = flotilla_cbor::from_slice(&bytes, limits).expect("an older build decodes the newer edge");
    assert_eq!(read, OlderObserve { activity: Activity::Idle, cause: "StopFailure".into() });
    let older = flotilla_cbor::to_vec(&OlderObserve { activity: Activity::Working, cause: "PreToolUse".into() }, limits).expect("encode");
    let read: Observe = flotilla_cbor::from_slice(&older, limits).expect("this build decodes the older edge");
    assert_eq!(read, Observe { activity: Activity::Working, cause: "PreToolUse".into(), stop: None });
}

// Behaviour (#4906): the harness's stop notice is observed data the state keeps beside its
// activity: whatever observation a state is given, with or without a notice and its reset time, it
// reads back unchanged from every label, and a state given none reads back none. Generator: each
// label, each activity, and a notice absent, without a reset and with one.
#[test]
fn a_stop_notice_reads_back_from_every_label() {
    hegel::Hegel::new(stop_notice_round_trip).run();
}

fn stop_notice_round_trip(tc: hegel::TestCase) {
    use flotilla_state_machines::machines::agent_session::StopNotice;
    use hegel::generators as gs;
    let draw = |most: usize| tc.draw(gs::integers::<usize>().min_value(0).max_value(most));
    let base = match draw(2) {
        0 => AgentSessionState::live(Channel::Detached),
        1 => AgentSessionState::ended(EndReason::Lost),
        _ => AgentSessionState::Retired {
            reason: EndReason::Completed,
            activity: None,
            activity_since: None,
            activity_cause: None,
            stop_notice: None,
            stop_resets_at: None,
            harness: None,
            thread_id: None,
        },
    };
    let stop = match draw(2) {
        0 => None,
        with_reset => Some(StopNotice {
            text: "You've hit your weekly limit · resets Dec 20, 6pm (UTC)".into(),
            resets_at: (with_reset == 2).then(|| at(tc.draw(gs::integers::<i64>().min_value(0).max_value(1 << 40)))),
        }),
    };
    let activity = [Activity::Working, Activity::NeedsInput, Activity::Idle, Activity::Interrupted][draw(3)];
    let observation = ActivityObservation { activity, activity_since: at(7), activity_cause: "StopFailure".into(), stop };
    let observed = base.clone().with_observation(Some(observation.clone()));
    assert_eq!(observed.observation(), Some(observation));
    assert_eq!(observed.with_observation(None), base);
}
