//! The session that asked for a seat (#4959): a seat a handoff added records, on its first
//! session's AgentSession, the live session of the seat it was added under.

use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_engine_messages_testkit::agent_session_request;
use flotilla_schema::{Ref, Timestamp};
use flotilla_state_machines::machines::agent_session::{AgentSessionRequest, EndReason};

fn seat(convoy: &str, role: &str) -> AgentSessionRequest {
    AgentSessionRequest { convoy: Ref::new(convoy, "home-a"), role: role.into(), ..agent_session_request() }
}

// Behaviour (#4959): the added seat's first session records the parent seat's live, identified
// session: its thread and address. Not while the parent's session is unidentified, ended, or of
// another convoy; and not for the seat's later sessions, which nobody asked for.
#[tokio::test]
async fn an_added_seats_first_session_records_the_session_that_asked_for_it() {
    let home = EngineHome::open("home-a");
    let sessions = home.messages.primitives().sessions();
    let convoy = Ref::new("fix#1", "home-a");
    let starter = || sessions.first_session_starter(&convoy, "reviewer", "coder").expect("read");

    sessions.ensure("other-coder#1", seat("other#1", "coder"), Timestamp(0)).expect("created");
    sessions.identify("other-coder#1", "claude-code", "thread-other", Timestamp(1)).expect("identified");
    sessions.ensure("fix-coder#1", seat("fix#1", "coder"), Timestamp(0)).expect("created");
    assert_eq!(starter(), None, "the parent's session is not identified yet");
    sessions.identify("fix-coder#1", "claude-code", "thread-1", Timestamp(1)).expect("identified");
    let recorded = starter().expect("the parent's session asked for the seat");
    assert_eq!((recorded.harness.as_str(), recorded.thread.as_str()), ("claude-code", "thread-1"));
    assert_eq!(Some(recorded), sessions.as_starter("fix-coder#1").expect("read"));

    sessions.ensure("fix-reviewer#1", seat("fix#1", "reviewer"), Timestamp(2)).expect("the seat's first session");
    assert_eq!(starter(), None, "a later session of the seat records none");

    let fresh = EngineHome::open("home-a");
    let sessions = fresh.messages.primitives().sessions();
    sessions.ensure("fix-coder#1", seat("fix#1", "coder"), Timestamp(0)).expect("created");
    sessions.identify("fix-coder#1", "claude-code", "thread-1", Timestamp(1)).expect("identified");
    sessions.end("fix-coder#1", EndReason::Lost, Timestamp(2)).expect("ended");
    assert_eq!(sessions.first_session_starter(&convoy, "reviewer", "coder").expect("read"), None, "an ended parent asked for nothing");
}
