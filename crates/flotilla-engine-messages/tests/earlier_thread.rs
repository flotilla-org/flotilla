//! A relaunch continues its crew's harness thread (#4742): the one the newest earlier launch of
//! the crew's session was identified with, for the harness it runs.

use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_engine_messages::EarlierThread;
use flotilla_engine_messages_testkit::agent_session_request;
use flotilla_schema::Timestamp;
use flotilla_state_machines::machines::agent_session::EndReason;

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
    let continued = |thread: &str, started_by: &str| Some(EarlierThread { thread: thread.into(), started_by: started_by.into() });
    assert_eq!(earlier("claude-code"), continued("thread-2", "terminal-work-coder#1"));
    assert_eq!(earlier("codex"), continued("thread-3", "terminal-work-coder#3"));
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
