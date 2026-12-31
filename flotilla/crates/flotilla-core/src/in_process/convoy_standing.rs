//! What a convoy's row says of how it stands: how ready its vessels are, how many are done, and
//! whether it needs a person, with why. All of it is derived from the engine's records as the row
//! is read, with each kind read once for the whole table.

use std::collections::{BTreeMap, HashMap};

use flotilla_protocol::{result_set::ReadinessState, AgentActivity, SubjectKind};
use flotilla_resources::{
    convoy_reads::ConvoyRead,
    crew_sessions::{self, CrewSession},
    lifecycle_reads::LifecycleReads,
    subject_relationship_conflicts,
    vessel_reads::{self, VesselRead},
    CrewSource, CrewWorkPhase, LeafMaker, StallRung, StalledCondition, VesselPhase, VesselRequirement, WorkPhase,
};

/// Whether a convoy needs a person. A row that needs none holds nothing.
#[derive(Clone, Copy, serde::Serialize, flotilla_schema::Describe)]
pub(super) enum Attention {
    #[serde(rename = "needs you")]
    #[shape(level = "warn")]
    NeedsYou,
}

/// The vessels and crew sessions convoys' rows are joined with, by convoy.
#[derive(Default)]
pub(super) struct Crews {
    vessels: HashMap<String, Vec<VesselRead>>,
    sessions: HashMap<String, Vec<CrewSession>>,
}

impl Crews {
    /// Those of every convoy, in one read of each kind.
    pub(super) fn listed(reads: &dyn LifecycleReads, convoys: &[ConvoyRead]) -> Result<Self, String> {
        Ok(Self::grouped(vessel_reads::listed(reads, convoys)?, crew_sessions::listed(reads)?))
    }

    /// Those of `convoy`.
    pub(super) fn of(reads: &dyn LifecycleReads, convoy: &ConvoyRead) -> Result<Self, String> {
        Ok(Self::grouped(vessel_reads::of_convoy(reads, convoy.name(), [convoy])?, crew_sessions::of_convoy(reads, convoy.name())?))
    }

    fn grouped(vessels: Vec<VesselRead>, sessions: Vec<CrewSession>) -> Self {
        let mut crews = Self::default();
        for vessel in vessels {
            crews.vessels.entry(vessel.launch.convoy.clone()).or_default().push(vessel);
        }
        for session in sessions {
            if let Some(convoy) = session.convoy().map(str::to_owned) {
                crews.sessions.entry(convoy).or_default().push(session);
            }
        }
        crews
    }

    fn vessels(&self, convoy: &ConvoyRead) -> BTreeMap<String, VesselRead> {
        vessel_reads::crewed(convoy, self.vessels.get(convoy.name()).into_iter().flatten())
    }

    /// How ready `convoy` is to work: as its least ready vessel. Nothing once it is over.
    pub(super) fn readiness(&self, convoy: &ConvoyRead) -> Option<ReadinessState> {
        if convoy.is_over() {
            return None;
        }
        let vessels = self.vessels(convoy);
        let launched =
            |work: &str| vessels.values().filter(|vessel| vessel.work() == work).max_by_key(|vessel| vessel.launch.launch_number());
        convoy.workflow().vessels.iter().map(|vessel| readiness(convoy, vessel, launched(&vessel.name))).max()
    }

    /// Why `convoy` needs a person; nothing while it needs none. The attentions the engine sends as
    /// messages, such as a teardown that keeps failing, are not here: no lifecycle record holds them.
    pub(super) fn attention(&self, reads: &dyn LifecycleReads, convoy: &ConvoyRead) -> Option<String> {
        let conflicts = subject_relationship_conflicts(convoy);
        if !conflicts.is_empty() {
            let requests: Vec<_> = conflicts.iter().map(|subject| format!("!{}", subject.id)).collect();
            return Some(format!("conflicting relationships for {}", requests.join(", ")));
        }
        let over = convoy.is_over();
        if let Some(attention) = convoy.attention().filter(|attention| !over || !convoy.is_turn_delivery_attention(attention)) {
            return Some(attention.reason.clone());
        }
        if over {
            return None;
        }
        if let Some(hold) = convoy.turn_delivery_holds().into_iter().next() {
            return Some(hold.reason);
        }
        if let Some(stall) = convoy.stalls().find(|stall| for_a_person(stall)) {
            let why = convoy.stall_report(stall).unwrap_or(&stall.evidence);
            return Some(stall.seat().map_or_else(|| why.to_owned(), |(_, role)| format!("{role}: {why}")));
        }
        let lost = self.vessels(convoy).into_values().find(|vessel| vessel.phase == VesselPhase::Lost);
        if let Some(vessel) = lost {
            return Some(vessel.message.clone().unwrap_or_else(|| format!("vessel {} is lost", vessel.work())));
        }
        let sessions = crew_sessions::crew(convoy, self.sessions.get(convoy.name()).into_iter().flatten());
        sessions.values().filter_map(|session| asks(reads, session).map(|why| format!("{}: {why}", session.role()))).min()
    }
}

/// Whether `stall` has reached a person, past every rung that handles it.
fn for_a_person(stall: &StalledCondition) -> bool {
    stall.maker.is_none() || stall.rung == StallRung::Operator
}

/// What a running session asks of a person.
fn asks(reads: &dyn LifecycleReads, session: &CrewSession) -> Option<String> {
    let waits = || {
        let agent = crew_sessions::agent_view(reads, session).filter(|_| session.is_running())?;
        (agent.live_activity()? == AgentActivity::NeedsInput).then(|| "waits for an answer".to_owned())
    };
    session.attention_obstruction().or_else(|| session.refusals_needing_attention()).or_else(waits)
}

fn readiness(convoy: &ConvoyRead, wanted: &VesselRequirement, vessel: Option<&VesselRead>) -> ReadinessState {
    let phase = convoy.work.get(&wanted.name).map_or(WorkPhase::Pending, |work| work.phase);
    if phase.is_terminal() {
        return if phase == WorkPhase::Failed { ReadinessState::Failed } else { ReadinessState::Ready };
    }
    let vessel = match vessel.map(|vessel| vessel.phase) {
        Some(VesselPhase::Ready) => ReadinessState::Ready,
        Some(VesselPhase::Failed) => ReadinessState::Failed,
        Some(VesselPhase::Lost) => ReadinessState::Blocked,
        None if matches!(phase, WorkPhase::Running | WorkPhase::Stalled) => ReadinessState::Ready,
        _ => ReadinessState::Provisioning,
    };
    let started = |role: &str| convoy.seat(&wanted.name, role).is_some_and(|seat| seat.phase != CrewWorkPhase::Pending);
    let waiting = wanted.eagerly_started_roles().iter().any(|role| {
        wanted.crew.iter().any(|member| member.role == *role && matches!(member.source, CrewSource::Agent { .. })) && !started(role)
    });
    let state = if waiting || phase == WorkPhase::Pending { vessel.max(ReadinessState::Provisioning) } else { vessel };
    let held = convoy.stalls().any(|stall| matches!(stall.maker, Some(LeafMaker::Controller { .. })));
    if state == ReadinessState::Provisioning && held {
        ReadinessState::Blocked
    } else {
        state
    }
}

/// How many of `convoy`'s vessels have done their work, of how many: `1/2`.
pub(super) fn progress(convoy: &ConvoyRead) -> String {
    let done = convoy.work.values().filter(|work| work.phase == WorkPhase::Complete).count();
    format!("{done}/{}", convoy.workflow().vessels.len())
}

/// The change requests `convoy` is linked to, by number, and by repository where they are in several.
pub(super) fn change_requests(convoy: &ConvoyRead) -> Option<String> {
    let mut requests = Vec::new();
    let declared = convoy.launch.declared_subjects();
    let discovered = convoy.launch.subjects.iter().map(|entry| &entry.subject);
    for subject in declared.iter().map(|entry| &entry.subject).chain(discovered) {
        if subject.kind == SubjectKind::ChangeRequest && !requests.contains(&subject) {
            requests.push(subject);
        }
    }
    let one_repository = requests.iter().all(|request| request.source == requests[0].source);
    let named = requests.iter().map(|request| {
        let scope = if one_repository { "" } else { request.source.scope.as_str() };
        format!("{scope}!{}", request.id)
    });
    (!requests.is_empty()).then(|| named.collect::<Vec<_>>().join(", "))
}
