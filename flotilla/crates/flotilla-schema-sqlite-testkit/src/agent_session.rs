//! The engine's AgentSession (`Resource<AgentSession>`, declared by `AgentSessionSpec`, kind code
//! `as`): generators, and the worlds that let each edge pass its gate.

use flotilla_schema::{Edge, State, Timestamp};
use flotilla_state_machines::{
    machines::agent_session::{
        Activity, ActivityObservation, AgentSession, AgentSessionSpec, AgentSessionState, AgentSessionWorld, Attach, Channel, Detach, End,
        EndReason, Identify, MemoryAgentSessionWorld, Observe, ObservedStop, Receive, Retire, StartedBy, StopNotice,
    },
    Ref, Resource, Transport,
};
use hegel::TestCase;

use super::{
    address, code_enum,
    engine::{self, resource, Candidate},
    name, timestamp, Fixture, Pick,
};

/// Covering indexes span lifecycle (Live, Ended, Retired), channel/end reason, absent/all four
/// activities and a stop notice absent, without a reset time and with one.
pub const COVERING: usize = 90;

pub fn state_value(tc: &TestCase, pick: Pick) -> AgentSessionState {
    let reason = [EndReason::Completed, EndReason::Lost][pick.digit(tc, 2, 3)];
    let state = match pick.digit(tc, 3, 1) {
        0 => AgentSessionState::live([Channel::Detached, Channel::Attached][pick.digit(tc, 2, 3)]),
        1 => AgentSessionState::ended(reason),
        _ => AgentSessionState::Retired {
            reason,
            activity: None,
            activity_since: None,
            activity_cause: None,
            stop_notice: None,
            stop_resets_at: None,
            harness: None,
            thread_id: None,
        },
    };
    let observation = match pick.digit(tc, 5, 6) {
        0 => None,
        digit => Some(ActivityObservation {
            activity: [Activity::Working, Activity::NeedsInput, Activity::Idle, Activity::Interrupted][digit - 1],
            activity_since: timestamp(tc),
            activity_cause: name(tc).into(),
            stop: match pick.digit(tc, 3, 30) {
                0 => None,
                with_reset => Some(StopNotice { text: name(tc).into(), resets_at: (with_reset == 2).then(|| timestamp(tc)) }),
            },
        }),
    };
    state.with_observation(observation)
}

/// A receipt for a drawn message, by each transport in turn.
pub fn receive(tc: &TestCase, pick: Pick) -> Receive {
    Receive { message: name(tc), transport: code_enum(tc, pick, &[Transport::Turn, Transport::Notify, Transport::Mute]) }
}

/// What started a convoy or a session, each shape in turn when covering: none, a typed command's
/// (no tool call), and a tool call's.
pub fn started_by(tc: &TestCase, pick: Pick) -> Option<StartedBy> {
    match pick.digit(tc, 3, 1) {
        0 => None,
        shape => Some(StartedBy {
            harness: name(tc).into(),
            thread: name(tc).into(),
            call: (shape == 2).then(|| name(tc).into()),
            session: address(tc),
        }),
    }
}

pub fn generate(tc: &TestCase, pick: Pick) -> Resource<AgentSession> {
    let spec = AgentSessionSpec { started_by: started_by(tc, pick), ..AgentSessionSpec::default() };
    resource(spec, State::new(state_value(tc, pick), timestamp(tc)))
}

/// A live, detached session with no history.
pub fn sample() -> Resource<AgentSession> {
    resource(AgentSessionSpec::default(), State::new(AgentSessionState::live(Channel::Detached), Timestamp(0)))
}

fn boxed(world: MemoryAgentSessionWorld) -> Box<dyn AgentSessionWorld> {
    Box::new(world)
}

/// Every edge a live session may take: attaching or detaching on an observed channel, a receipt,
/// its harness and thread identified, and ending for each reason as observed; and an ended
/// session's retirement once its holds read empty.
pub fn candidates(tc: &TestCase, pick: Pick) -> Vec<Candidate<AgentSession>> {
    let now = timestamp(tc);
    let mut candidates = Vec::new();
    for present in [true, false] {
        let observed = Ref::new(name(tc));
        let mut world = MemoryAgentSessionWorld::default();
        world.channels.put(&observed, present);
        let edge = if present { Attach { observed }.into() } else { Detach { observed }.into() };
        candidates.push((edge, boxed(world), now));
    }
    for reason in [EndReason::Completed, EndReason::Lost] {
        let observed = Ref::new(name(tc));
        let mut world = MemoryAgentSessionWorld::default();
        world.ends.put(&observed, reason);
        candidates.push((End { reason, observed }.into(), boxed(world), now));
    }
    for activity in [Activity::Working, Activity::NeedsInput, Activity::Idle, Activity::Interrupted] {
        candidates.push((Observe { activity, cause: name(tc), stop: None }.into(), boxed(MemoryAgentSessionWorld::default()), now));
    }
    // A turn the harness stopped, with its notice, stating a reset or not (#4906).
    for resets_at in [None, Some(now)] {
        let stop = Some(ObservedStop { notice: name(tc), resets_at });
        candidates.push((
            Observe { activity: Activity::Idle, cause: name(tc), stop }.into(),
            boxed(MemoryAgentSessionWorld::default()),
            now,
        ));
    }
    candidates.push((receive(tc, pick).into(), boxed(MemoryAgentSessionWorld::default()), now));
    candidates.push((Identify { harness: name(tc), thread_id: name(tc) }.into(), boxed(MemoryAgentSessionWorld::default()), now));
    let holds = Ref::new(name(tc));
    let mut world = MemoryAgentSessionWorld::default();
    world.holds.put(&holds, Default::default());
    candidates.push((Retire { holds }.into(), boxed(world), now));
    candidates
}

impl Fixture for Resource<AgentSession> {
    const COVERING: usize = COVERING;

    fn generate(tc: &TestCase, pick: Pick) -> Resource<AgentSession> {
        generate(tc, pick)
    }

    /// A session has no spec: a spec edit writes the same value.
    fn evolve(&self, _tc: &TestCase, _pick: Pick) -> Resource<AgentSession> {
        self.clone()
    }

    fn edge(&self, tc: &TestCase, pick: Pick) -> Option<(Edge<Resource<AgentSession>>, Resource<AgentSession>)> {
        engine::drive(tc, pick, self, candidates(tc, pick))
    }

    fn stamped(&self, _before: Option<&Resource<AgentSession>>, _version: u64) -> Resource<AgentSession> {
        self.clone()
    }
}
