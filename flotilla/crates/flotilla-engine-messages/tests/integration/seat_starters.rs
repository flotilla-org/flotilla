//! The session that asked for a seat (#4959): a seat a handoff added records, on its first
//! session's AgentSession, the live session of the seat it was added under.

use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_engine_messages_testkit::agent_session_request;
use flotilla_schema::{By, Ref, Timestamp};
use flotilla_state_machines::machines::agent_session::{AgentSessionRequest, EndReason};

fn seat(convoy: &str, role: &str) -> AgentSessionRequest {
    AgentSessionRequest { convoy: Ref::new(convoy, "home-a"), role: role.into(), ..agent_session_request() }
}

// Behaviour (#4959): the added seat's first session records the parent seat's live
// session by its address, before its harness has reported itself too (#5123). Not while the
// parent's session is ended, or of another convoy; and not for the seat's later sessions, which nobody asked for.
#[tokio::test]
async fn an_added_seats_first_session_records_the_session_that_asked_for_it() {
    let home = EngineHome::open("home-a");
    let sessions = home.messages.primitives().sessions();
    let convoy = Ref::new("fix#1", "home-a");
    let asker = || sessions.first_session_asker(&convoy, "reviewer", "coder").expect("read");

    sessions.ensure("other-coder#1", seat("other#1", "coder"), Timestamp(0)).expect("created");
    sessions.identify("other-coder#1", "claude-code", "thread-other", Timestamp(1)).expect("identified");
    sessions.ensure("fix-coder#1", seat("fix#1", "coder"), Timestamp(0)).expect("created");
    let parent = By::Known("host:home-a/convoy:fix%231/role:coder/session:fix-coder%231".into());
    assert_eq!(asker(), parent, "the parent's session reports no thread yet");
    sessions.identify("fix-coder#1", "claude-code", "thread-1", Timestamp(1)).expect("identified");
    assert_eq!(asker(), parent);

    sessions.ensure("fix-reviewer#1", seat("fix#1", "reviewer"), Timestamp(2)).expect("the seat's first session");
    assert_eq!(asker(), By::Nobody, "a later session of the seat records none");

    let fresh = EngineHome::open("home-a");
    let sessions = fresh.messages.primitives().sessions();
    sessions.ensure("fix-coder#1", seat("fix#1", "coder"), Timestamp(0)).expect("created");
    sessions.identify("fix-coder#1", "claude-code", "thread-1", Timestamp(1)).expect("identified");
    sessions.end("fix-coder#1", EndReason::Lost, Timestamp(2)).expect("ended");
    assert_eq!(sessions.first_session_asker(&convoy, "reviewer", "coder").expect("read"), By::Nobody, "an ended parent asked for nothing");
}
