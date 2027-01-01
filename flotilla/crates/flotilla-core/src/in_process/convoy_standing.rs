//! What a convoy's row says of how it stands: how ready its vessels are, how many are done, and
//! whether it needs a person, with why, as [`flotilla_projections::convoy_standing`] derives them
//! from the engine's records. Vessels and sessions are read once for the whole table, and the
//! checkouts held for a convoy that is not over by the index of who holds them.

use std::collections::{BTreeMap, HashMap};

use flotilla_projections::convoy_standing::{convoy_asks, convoy_surface, stall_reason, vessel_readiness, vessel_standing};
use flotilla_protocol::{
    result_set::{ReadinessState, SurfaceState},
    HostName, ResourceRef, SubjectKind,
};
use flotilla_resources::{
    checkout_records::{latest_launches, Launches},
    convoy::{convoy_reference_context, engine::checkout_holder},
    convoy_reads::ConvoyRead,
    crew_sessions::{self, CrewSession},
    lifecycle_reads::LifecycleReads,
    vessel_reads::{self, VesselRead},
    VesselRequirement, WorkPhase,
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
    pub(super) fn readiness(&self, reads: &dyn LifecycleReads, convoy: &ConvoyRead) -> Option<ReadinessState> {
        if convoy.is_over() {
            return None;
        }
        let held = reads.checkouts().and_then(|checkouts| checkouts.launches(Launches::Held(&checkout_holder(convoy))));
        let held = held.map(latest_launches);
        let checkouts = match &held {
            Ok(held) => Ok(held.iter().map(|(name, launch)| (name.as_str(), launch)).collect()),
            Err(error) => Err(error.clone()),
        };
        let vessels = self.vessels(convoy);
        // Only the state is shown here, so what its blockers would name is not.
        let (named, host) = (ResourceRef::new("flotilla.work/v1", "Convoy", "flotilla", convoy.name()), HostName::new(""));
        let ready = |definition: &VesselRequirement| {
            let vessel = launched(&vessels, &definition.name);
            vessel_readiness(reads, (&named, &host), convoy, definition, vessel, &checkouts).state
        };
        convoy.workflow().vessels.iter().map(ready).max()
    }

    /// Why `convoy` needs a person; nothing while it needs none. The attentions the engine sends as
    /// messages, such as a teardown that keeps failing, are not here: no lifecycle record holds them.
    pub(super) fn attention(&self, reads: &dyn LifecycleReads, convoy: &ConvoyRead) -> Option<String> {
        let launch = &convoy.launch;
        let context = convoy_reference_context(launch.repositories(), Some(&launch.project), None, &[], |_| None);
        let asks = convoy_asks(convoy, |subject| subject.short(&context));
        let vessels = self.vessels(convoy);
        let sessions = crew_sessions::crew(convoy, self.sessions.get(convoy.name()).into_iter().flatten());
        let standing = |definition: &VesselRequirement| {
            let sessions: Vec<_> = sessions.values().filter(|session| session.work() == Some(&definition.name)).collect();
            vessel_standing(convoy, &definition.name, launched(&vessels, &definition.name), &sessions, |session| {
                crew_sessions::agent_view(reads, session)?.live_activity()
            })
        };
        let standings: Vec<_> = convoy.workflow().vessels.iter().map(standing).collect();
        let surfaces: Vec<_> = standings.iter().map(|standing| standing.surface).collect();
        let needs = convoy_surface(convoy, asks.is_some(), &surfaces) == SurfaceState::NeedsYou;
        let of_a_vessel = || standings.into_iter().find_map(|standing| standing.why);
        needs.then(|| asks.or_else(of_a_vessel).or_else(|| stall_reason(convoy, convoy.stalls())).unwrap_or_default())
    }
}

/// The newest launch of work `work` among `vessels`.
fn launched<'a>(vessels: &'a BTreeMap<String, VesselRead>, work: &str) -> Option<&'a VesselRead> {
    vessels.values().filter(|vessel| vessel.work() == work).max_by_key(|vessel| vessel.launch.launch_number())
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
