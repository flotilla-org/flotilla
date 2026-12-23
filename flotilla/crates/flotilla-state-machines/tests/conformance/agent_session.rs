//! AgentSession against `conformance/agent_session.qnt`.
//!
//! Evidence mapping onto a fresh [`MemoryAgentSessionWorld`]:
//! - `Attach{channelPresent}`: the channel presence reads `channelPresent`.
//! - `Detach{channelAbsent}`: the channel presence reads `not channelAbsent`
//!   (an observed absence is a `false` observation).
//! - `End{reason, observed}`: the session's end is observed with `reason` iff `observed`.
//! - `Receive{message, transport}`: the receive edge for message `m<message>`
//!   by that transport (`turn`, `notify` or `mute`); it reads nothing.
//! - `Retire(holds)`: the retire edge; `Read(set)` puts the set in the world,
//!   and `Unread` leaves it absent.
//!
//! Observe maps the native cause and model time to the current observation; Identify maps
//! `thread` to the edge's thread id.
//! Live, Ended and Retired carry that observation as data alongside their
//! channel or reason.

use flotilla_quint_testkit::agent_session::agent_session_request;
use flotilla_schema::Timestamp;
use flotilla_state_machines::{
    machines::agent_session::{
        AgentSession, AgentSessionRefusal, Attach, Detach, End, EndReason, MemoryAgentSessionWorld, Receive, Retire,
    },
    Home, Ref, Transport, WriteError,
};
use serde_json::Value;

use crate::session_value::session_value;

use crate::{
    graph::{self, refusal, tick, Conformance, Report, Step},
    itf::{boolean, number, payload, set, set_of, tag, text, variant},
};

const NAME: &str = "s";

fn outcome<T>(result: Result<T, WriteError<AgentSession>>) -> Step {
    match result {
        Ok(_) => Step::Accepted,
        Err(WriteError::Refused(AgentSessionRefusal::AlreadyEnded)) => refusal("AlreadyEnded"),
        Err(WriteError::Refused(AgentSessionRefusal::WrongChannel)) => refusal("WrongChannel"),
        Err(WriteError::Refused(AgentSessionRefusal::UnchangedActivity)) => refusal("UnchangedActivity"),
        Err(WriteError::Refused(AgentSessionRefusal::StopHeld)) => refusal("StopHeld"),
        Err(WriteError::Refused(AgentSessionRefusal::MissingEvidence)) => refusal("MissingEvidence"),
        Err(WriteError::Refused(AgentSessionRefusal::AlreadyIdentified)) => refusal("AlreadyIdentified"),
        Err(WriteError::Refused(AgentSessionRefusal::NotEnded)) => refusal("NotEnded"),
        Err(WriteError::Refused(AgentSessionRefusal::Held(holds))) => {
            Step::Refused(variant("Held", set_of(holds.iter().map(|hold| serde_json::json!(hold)))))
        }
        Err(WriteError::Refused(AgentSessionRefusal::HoldsUnread)) => refusal("HoldsUnread"),
        Err(other) => refusal(&format!("{other:?}")),
    }
}

struct SessionConformance;

impl Conformance for SessionConformance {
    const MACHINE: &'static str = "agent_session";
    type Subject = Home<AgentSession>;

    fn create(_: &Value) -> Home<AgentSession> {
        let home = Home::<AgentSession>::new("home").expect("valid declaration");
        home.create(NAME, agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(0)).expect("created");
        home
    }

    fn apply(home: &mut Home<AgentSession>, event: &Value) -> Step {
        let o = payload(event);
        let mut world = MemoryAgentSessionWorld::default();
        let at = tick(1);
        match tag(event) {
            "Attach" => {
                world.channels.put(&Ref::new(NAME), boolean(&o["channelPresent"]));
                outcome(home.apply(NAME, Attach { observed: Ref::new(NAME) }, &world, at))
            }
            "Detach" => {
                world.channels.put(&Ref::new(NAME), !boolean(&o["channelAbsent"]));
                outcome(home.apply(NAME, Detach { observed: Ref::new(NAME) }, &world, at))
            }
            "End" => {
                let reason = match tag(&o["reason"]) {
                    "Completed" => EndReason::Completed,
                    "Lost" => EndReason::Lost,
                    other => panic!("end reason {other}"),
                };
                if boolean(&o["observed"]) {
                    world.ends.put(&Ref::new(NAME), reason);
                }
                outcome(home.apply(NAME, End { reason, observed: Ref::new(NAME) }, &world, at))
            }
            "Observe" => {
                use flotilla_state_machines::machines::agent_session::{Activity, Observe};
                let activity = match tag(&o["activity"]) {
                    "Working" => Activity::Working,
                    "NeedsInput" => Activity::NeedsInput,
                    "Idle" => Activity::Idle,
                    "Interrupted" => Activity::Interrupted,
                    other => panic!("activity {other}"),
                };
                outcome(home.apply(NAME, Observe { activity, cause: text(&o["cause"]).into(), stop: None }, &world, tick(number(&o["at"]))))
            }
            "Receive" => {
                let transport = match text(&o["transport"]) {
                    "turn" => Transport::Turn,
                    "notify" => Transport::Notify,
                    "mute" => Transport::Mute,
                    other => panic!("transport {other}"),
                };
                let message = format!("m{}", number(&o["message"]));
                outcome(home.apply(NAME, Receive { message, transport }, &world, at))
            }
            "Identify" => {
                use flotilla_state_machines::machines::agent_session::Identify;
                let edge = Identify { harness: text(&o["harness"]).into(), thread_id: text(&o["thread"]).into() };
                outcome(home.apply(NAME, edge, &world, at))
            }
            "Retire" => {
                // Unread holds are absent from the world.
                let holds = Ref::new("holds");
                if tag(o) == "Read" {
                    world.holds.put(&holds, set(payload(o)).iter().map(|hold| text(hold).to_owned()).collect());
                }
                outcome(home.apply(NAME, Retire { holds }, &world, at))
            }
            other => panic!("agent session event {other}"),
        }
    }

    fn encode(home: &Home<AgentSession>) -> Value {
        session_value(home.get(NAME).expect("the log reads").expect("exists").state())
    }

    fn version(home: &Home<AgentSession>) -> u64 {
        home.get(NAME).expect("the log reads").expect("exists").version().0
    }
}

// Every reachable session state is reached in Rust by the spec's path, and
// every probe agrees: the same move to the same state value (an ended session
// carries the reason it ended for), or the same refusal with nothing recorded.
#[test]
#[ignore = "export graphs with specs/primitives/check.sh"]
fn agent_session_follows_the_full_graph() {
    let mut report = Report::new("agent_session");
    graph::check::<SessionConformance>(&graph::load(SessionConformance::MACHINE), &mut report);
    report.finish();
}
