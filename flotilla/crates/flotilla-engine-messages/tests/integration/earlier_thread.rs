//! A relaunch continues its crew's harness thread (#4742): the one the newest earlier launch of
//! the crew's session was identified with, for the harness it runs.

use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_engine_messages::{CrewSeat, EarlierThread};
use flotilla_engine_messages_testkit::agent_session_request;
use flotilla_engine_store::views::Views;
use flotilla_schema::{Ref, Timestamp, Token, Tokens};
use flotilla_state_machines::machines::{
    agent_session::{AgentSessionRequest, EndReason},
    convoy::ConvoyId,
};

// Behaviour (#4742): launch #5 continues #2's thread, which #1 started: #4 never named one, #3 ran
// another harness, and #6, a later launch, and another session's launch are not its crew's
// earlier launches.
#[tokio::test]
async fn a_relaunch_continues_the_newest_earlier_thread_of_its_harness() {
    let home = EngineHome::open("home-a");
    let sessions = home.messages.primitives().sessions();
    let launch = |name: &str, identity: Option<(&str, &str)>| {
        sessions.ensure(name, agent_session_request(), Timestamp(0)).expect("created");
        if let Some((harness, thread)) = identity {
            sessions.identify(name, harness, thread, Timestamp(1)).expect("identified");
        }
        sessions.end(name, EndReason::Lost, Timestamp(2)).expect("ended");
    };
    launch("terminal-work-coder#1", Some(("claude-code", "thread-2")));
    launch("terminal-work-coder#2", Some(("claude-code", "thread-2")));
    launch("terminal-work-coder#3", Some(("codex", "thread-3")));
    launch("terminal-work-coder#4", None);
    launch("terminal-work-coder#6", Some(("claude-code", "thread-6")));
    launch("terminal-work-coder-2#4", Some(("claude-code", "another-crew")));

    let earlier = |harness: &str| sessions.earlier_thread("terminal-work-coder#5", harness).expect("read");
    let continued = |thread: &str, started_by: &str, last_run_by: &str| {
        Some(EarlierThread {
            thread: thread.into(),
            started_by: started_by.into(),
            last_run_by: last_run_by.into(),
            last_run_at: "home-a".into(),
        })
    };
    assert_eq!(earlier("claude-code"), continued("thread-2", "terminal-work-coder#1", "terminal-work-coder#2"));
    assert_eq!(earlier("codex"), continued("thread-3", "terminal-work-coder#3", "terminal-work-coder#3"));
}

// Behaviour (#4742): a crew's first launch, and one whose earlier launches never named a thread,
// has none to continue and starts afresh.
#[tokio::test]
async fn a_crew_with_no_identified_earlier_launch_has_no_thread_to_continue() {
    let home = EngineHome::open("home-a");
    let sessions = home.messages.primitives().sessions();
    assert_eq!(sessions.earlier_thread("terminal-work-coder#1", "claude-code").expect("read"), None);
    sessions.ensure("terminal-work-coder#1", agent_session_request(), Timestamp(0)).expect("created");
    assert_eq!(sessions.earlier_thread("terminal-work-coder#2", "claude-code").expect("read"), None);
}

// Behaviour (#4957): a crew relaunched aboard its work's next vessel launch continues the thread
// its launches aboard the earlier vessel launches ran: those sessions are earlier, whatever their
// launch numbers, and the newest earlier vessel launch's identified launch is the one continued.
// A session outside the lineage (another convoy's launch of the work) is not its crew's.
#[tokio::test]
async fn a_relaunch_aboard_a_new_vessel_launch_continues_the_thread_of_the_earlier_ones() {
    let home = EngineHome::open("home-a");
    let sessions = home.messages.primitives().sessions();
    let launch = |name: &str, identity: Option<(&str, &str)>| {
        sessions.ensure(name, agent_session_request(), Timestamp(0)).expect("created");
        if let Some((harness, thread)) = identity {
            sessions.identify(name, harness, thread, Timestamp(1)).expect("identified");
        }
        sessions.end(name, EndReason::Lost, Timestamp(2)).expect("ended");
    };
    launch("feeder-work#1-coder#9", Some(("dummy", "first")));
    launch("feeder-work#3-coder#12", Some(("dummy", "first")));
    launch("feeder-work#3-coder#14", None);
    launch("feeder-work#2-coder#20", Some(("dummy", "another-convoys")));

    let lineage = ["feeder-work#1-coder".to_owned(), "feeder-work#3-coder".to_owned(), "feeder-work#5-coder".to_owned()];
    let earlier = sessions.earlier_thread_in(&lineage, "feeder-work#5-coder#13", "dummy").expect("read");
    let first = EarlierThread {
        thread: "first".into(),
        started_by: "feeder-work#1-coder#9".into(),
        last_run_by: "feeder-work#3-coder#12".into(),
        last_run_at: "home-a".into(),
    };
    assert_eq!(earlier, Some(first));
    assert_eq!(sessions.earlier_thread_in(&lineage, "feeder-work#5-coder#13", "codex").expect("read"), None, "only its harness's");
}

// Behaviour (#4960): a crew moved to another home continues the thread of its newest launch,
// whichever home that ran at. Another role's, another work's and another convoy's launches there
// are not its crew's, however new.
#[tokio::test]
async fn a_crew_moved_to_another_home_continues_the_thread_of_its_newest_launch_at_either() {
    let (here, there) = (EngineHome::open("home-a"), EngineHome::open("home-b"));
    let convoy = ConvoyId::new("standing", "home-a");
    let launch = |home: &EngineHome, convoy: &ConvoyId, session: &str, vessel: &str, role: &str, thread: &str, at: i64| {
        let vessel = Some(Ref::new(vessel, home.messages.primitives().home()));
        let request = AgentSessionRequest { convoy: convoy.clone(), role: role.into(), vessel, started_by: None };
        let sessions = home.messages.primitives().sessions();
        sessions.ensure(session, request, Timestamp(at)).expect("created");
        sessions.identify(session, "dummy", thread, Timestamp(at + 1)).expect("identified");
    };
    launch(&here, &convoy, "feeder-standing-work#1-coder#1", "standing-work#1", "coder", "first", 10);
    launch(&there, &convoy, "feeder-standing-work#4-coder#2", "standing-work#4", "coder", "first", 20);
    launch(&there, &convoy, "feeder-standing-work#4-reviewer#3", "standing-work#4", "reviewer", "another-role", 90);
    launch(&there, &convoy, "feeder-standing-docs#5-coder#4", "standing-docs#5", "coder", "another-work", 91);
    launch(&there, &ConvoyId::new("standing", "home-b"), "feeder-standing-work#6-coder#5", "standing-work#6", "coder", "anothers", 92);
    there.replicate_to(&here);
    let written = there.service().last_sequence("home-b").expect("position");
    Views::of(&here.service().store()).expect("views").at_least(&Tokens::from_iter([Token::new("home-b", written)])).await;

    let lineage = ["feeder-standing-work#1-coder", "feeder-standing-work#2-coder", "feeder-standing-work#3-coder"].map(str::to_owned);
    let earlier = |launch: &str, lineage: &[String]| {
        let seat = CrewSeat { convoy: &convoy, role: "coder", vessels: "standing-work" };
        here.messages.primitives().earlier_thread(seat, lineage, launch, "dummy").expect("read").expect("an earlier thread")
    };
    let moved = EarlierThread {
        thread: "first".into(),
        started_by: "feeder-standing-work#1-coder#1".into(),
        last_run_by: "feeder-standing-work#4-coder#2".into(),
        last_run_at: "home-b".into(),
    };
    assert_eq!(earlier("feeder-standing-work#2-coder#6", &lineage[..2]), moved, "it last ran there, on the thread it began here");

    launch(&here, &convoy, "feeder-standing-work#2-coder#6", "standing-work#2", "coder", "second", 30);
    let back = earlier("feeder-standing-work#3-coder#7", &lineage);
    assert_eq!((back.thread.as_str(), back.last_run_at.as_str()), ("second", "home-a"), "it last ran here");
}
