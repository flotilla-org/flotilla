//! How a convoy stands: how ready its vessels are, and whether it needs a person and why. The one
//! derivation of both from the engine's records, for the [`crate::aggregator`]'s rows, which hold
//! those records, and for the `convoys` table, which reads them as it is asked.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_protocol::{
    result_set::{HandledRung, Readiness, ReadinessBlocker, ReadinessState, SurfaceState},
    AgentActivity, HostName, LeafAddress, LifecycleReading, ResourceRef, Subject,
};
use flotilla_resources::{
    api_version, checkout_records::CheckoutLaunch, convoy_reads::ConvoyRead, crew_sessions::CrewSession, lifecycle_reads::LifecycleReads,
    subject_relationship_conflicts, vessel_reads::VesselRead, Checkout, CrewSource, CrewWorkPhase, LeafMaker, Resource, StallRung,
    StalledCondition, VesselPhase, VesselRequirement, WorkPhase,
};

/// The API version a convoy, a vessel or a terminal session is referred to in.
pub(crate) const CREW_API: &str = "flotilla.work/v1";

/// A checkout held for a convoy, as its readiness reads it.
pub trait HeldCheckout {
    fn home(&self) -> &str;
    /// Its reading, and the clone it is made from where it is a worktree; none once it is ready.
    fn unready(&self) -> Option<(&LifecycleReading, Option<&str>)>;
}

impl HeldCheckout for CheckoutLaunch {
    fn home(&self) -> &str {
        &self.home
    }

    fn unready(&self) -> Option<(&LifecycleReading, Option<&str>)> {
        let clone = match &self.spec {
            flotilla_resources::CheckoutSpec::Worktree(spec) => Some(spec.clone_ref.as_str()),
            _ => None,
        };
        (!matches!(self.reading, LifecycleReading::Ready { .. })).then_some((&self.reading, clone))
    }
}

/// What a vessel's records make of its surface, and why where it needs a person.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    pub surface: SurfaceState,
    pub why: Option<String>,
    /// Whether what it runs on is gone.
    pub lost: bool,
}

impl Standing {
    fn needs(why: String) -> Self {
        Self { surface: SurfaceState::NeedsYou, why: Some(why), lost: false }
    }
}

/// How work `work` of `convoy` stands, launched as `vessel` with `sessions`, whose agents do what
/// `activity` says.
pub fn vessel_standing(
    convoy: &ConvoyRead,
    work: &str,
    vessel: Option<&VesselRead>,
    sessions: &[&CrewSession],
    activity: impl Fn(&CrewSession) -> Option<AgentActivity>,
) -> Standing {
    // Frozen backing loss comes first: nothing else can make the vessel usable until rehydration exists.
    let over = convoy.work.get(work).is_some_and(|work| work.phase.is_terminal());
    if let Some(lost) = vessel.filter(|vessel| !over && vessel.phase == VesselPhase::Lost) {
        return Standing { lost: true, ..Standing::needs(vessel_blocker_reason(lost)) };
    }
    if let Some(why) = obstruction(sessions) {
        return Standing::needs(why);
    }
    let stalls = || {
        convoy.stalls().filter(|stalled| {
            matches!(&stalled.maker, Some(LeafMaker::Actor { vessel, .. }) if vessel == work)
                || stalled.leaves.iter().any(|leaf| matches!(&leaf.address, LeafAddress::Work { work: on, .. } if on == work))
        })
    };
    if let Some(surface) = stalls_surface_state(stalls()) {
        return Standing { surface, why: stall_reason(convoy, stalls()), lost: false };
    }
    let doing = sessions.iter().filter(|session| session.is_running()).filter_map(|session| Some((session, activity(session)?)));
    let surfaces = doing.map(|(session, activity)| match agent_surface_state(activity) {
        SurfaceState::NeedsYou => Standing::needs(format!("{}: waits for an answer", session.role())),
        surface => Standing { surface, ..Standing::default() },
    });
    surfaces
        .max_by_key(|standing| match standing.surface {
            SurfaceState::NeedsYou => 2,
            SurfaceState::Working => 1,
            SurfaceState::Available | SurfaceState::StalledHandled { .. } => 0,
        })
        .unwrap_or_default()
}

/// Why one of `sessions` cannot take a turn (#3460) or refused every one offered it past the bound
/// (#4795). Several show one, chosen lexicographically (role first) so the row is stable.
pub fn obstruction(sessions: &[&CrewSession]) -> Option<String> {
    let described = sessions.iter().filter_map(|session| {
        let why = session.attention_obstruction().or_else(|| session.refusals_needing_attention())?;
        Some(format!("{}: {why}", session.role()))
    });
    described.min()
}

/// Why `convoy` itself needs a person, whatever its vessels do: the subjects it conflicts on, as
/// `named`, then its attention, then a held turn. A terminal convoy keeps its delivery history for
/// explain, but delivery can no longer require a turn, so old holds need no repair.
pub fn convoy_asks(convoy: &ConvoyRead, named: impl Fn(&Subject) -> String) -> Option<String> {
    let conflicts: Vec<_> = subject_relationship_conflicts(convoy).iter().map(named).collect();
    if !conflicts.is_empty() {
        return Some(format!("conflicting relationships for {}", conflicts.join(", ")));
    }
    let over = convoy.phase.is_terminal();
    let attention = convoy.attention().filter(|attention| !over || !convoy.is_turn_delivery_attention(attention));
    let held = || convoy.turn_delivery_holds().into_iter().next().filter(|_| !over).map(|hold| hold.reason);
    attention.map(|attention| attention.reason.clone()).or_else(held)
}

/// `convoy`'s surface, where `asked` says something about it needs a person, over its `vessels`'.
/// A terminal convoy owes no further crew work, so its vessels ask nothing.
pub fn convoy_surface(convoy: &ConvoyRead, asked: bool, vessels: &[SurfaceState]) -> SurfaceState {
    let over = convoy.phase.is_terminal();
    if asked || (!over && vessels.iter().any(|vessel| vessel.needs_attention())) {
        SurfaceState::NeedsYou
    } else if over {
        SurfaceState::Available
    } else if let Some(state) = stalls_surface_state(convoy.stalls()) {
        state
    } else if !vessels.is_empty() && vessels.iter().all(|vessel| *vessel == SurfaceState::Available) {
        SurfaceState::Available
    } else {
        SurfaceState::Working
    }
}

/// What the first of `stalls` that needs a person says.
pub fn stall_reason<'a>(convoy: &ConvoyRead, mut stalls: impl Iterator<Item = &'a StalledCondition>) -> Option<String> {
    let stall = stalls.find(|stall| stalled_surface_state(stall) == SurfaceState::NeedsYou)?;
    let why = convoy.stall_report(stall).unwrap_or(&stall.evidence);
    Some(stall.seat().map_or_else(|| why.to_owned(), |(_, role)| format!("{role}: {why}")))
}

/// The surface of several stalls: one needing a person outranks those a rung handles.
fn stalls_surface_state<'a>(stalls: impl Iterator<Item = &'a StalledCondition>) -> Option<SurfaceState> {
    stalls.map(stalled_surface_state).max_by_key(|state| *state == SurfaceState::NeedsYou)
}

pub(crate) fn agent_surface_state(activity: AgentActivity) -> SurfaceState {
    match activity {
        AgentActivity::NeedsInput => SurfaceState::NeedsYou,
        AgentActivity::Idle | AgentActivity::Interrupted => SurfaceState::Available,
        AgentActivity::Working => SurfaceState::Working,
    }
}

pub(crate) fn stalled_surface_state(stalled: &StalledCondition) -> SurfaceState {
    if stalled.maker.is_none() {
        return SurfaceState::NeedsYou;
    }
    match stalled.rung {
        StallRung::Nudge => SurfaceState::StalledHandled { rung: HandledRung::Nudge },
        StallRung::Supervisor => SurfaceState::StalledHandled { rung: HandledRung::Supervisor },
        StallRung::Bosun => SurfaceState::StalledHandled { rung: HandledRung::Bosun },
        StallRung::Governor => SurfaceState::StalledHandled { rung: HandledRung::Governor },
        StallRung::Operator => SurfaceState::NeedsYou,
    }
}

pub(crate) fn vessel_ref(convoy: &ResourceRef, name: &str, host: &HostName) -> ResourceRef {
    ResourceRef::new(CREW_API, "Vessel", &convoy.namespace, name).on_host(host.clone())
}

/// How ready vessel `definition` of `read` is: by its work, its launch `vessel`, the checkouts held
/// for the convoy and the crew it starts with. Its blockers name records as of `convoy` and `host`.
pub fn vessel_readiness(
    reads: &dyn LifecycleReads,
    (convoy, host): (&ResourceRef, &HostName),
    read: &ConvoyRead,
    definition: &VesselRequirement,
    vessel: Option<&VesselRead>,
    checkouts: &Result<BTreeMap<&str, &impl HeldCheckout>, String>,
) -> Readiness {
    let mut readiness = evidence(reads, (convoy, host), read, definition, vessel, checkouts);
    if readiness.state == ReadinessState::Provisioning {
        if let Some(stalled) = read.stalls().find(|stalled| matches!(stalled.maker, Some(LeafMaker::Controller { .. }))) {
            readiness.state = ReadinessState::Blocked;
            readiness.blockers.push(ReadinessBlocker {
                resource: convoy.clone(),
                phase: "Admission".into(),
                reason: stalled.evidence.clone(),
            });
        }
    }
    readiness
}

fn evidence(
    reads: &dyn LifecycleReads,
    (convoy, host): (&ResourceRef, &HostName),
    read: &ConvoyRead,
    definition: &VesselRequirement,
    vessel: Option<&VesselRead>,
    checkouts: &Result<BTreeMap<&str, &impl HeldCheckout>, String>,
) -> Readiness {
    let work = read.work.get(&definition.name);
    let phase = work.map(|work| work.phase).unwrap_or(WorkPhase::Pending);
    if phase.is_terminal() {
        return Readiness {
            state: if phase == WorkPhase::Failed { ReadinessState::Failed } else { ReadinessState::Ready },
            blockers: Vec::new(),
        };
    }
    let mut result = Readiness {
        state: if matches!(phase, WorkPhase::Running | WorkPhase::Stalled) { ReadinessState::Ready } else { ReadinessState::Provisioning },
        blockers: Vec::new(),
    };
    if let Some(vessel) = vessel {
        let vessel_phase = vessel.phase;
        if vessel_phase == VesselPhase::Ready {
            result.state = ReadinessState::Ready;
        } else {
            result.state = match vessel_phase {
                VesselPhase::Failed => ReadinessState::Failed,
                VesselPhase::Lost => ReadinessState::Blocked,
                _ => ReadinessState::Provisioning,
            };
            result.blockers.push(ReadinessBlocker {
                resource: vessel_ref(convoy, vessel.name(), host),
                phase: format!("{vessel_phase:?}"),
                reason: vessel_blocker_reason(vessel),
            });
        }
        // Lost backing is frozen. Missing child evidence cannot turn it
        // back into provisioning or replace the recovery explanation.
        if vessel_phase == VesselPhase::Lost {
            return result;
        }
        // The vessel's checkouts: those it records and adopts, and the ones the engine holds for
        // the convoy at the vessel's home, provisioning before the ready vessel records them.
        let held = match checkouts {
            Ok(held) => held,
            Err(error) => {
                result.state = result.state.max(ReadinessState::Blocked);
                result.blockers.push(ReadinessBlocker {
                    resource: convoy.subresource(format!("vessels/{}/checkouts", definition.name)),
                    phase: "Unknown".into(),
                    reason: error.clone(),
                });
                return result;
            }
        };
        let at_vessel_home = |home: &str| home == vessel.launch.home;
        let mut checkout_refs: BTreeSet<String> = vessel.adopted_checkouts().map(|(_, checkout)| checkout.clone()).collect();
        checkout_refs.extend(held.iter().filter(|(_, checkout)| at_vessel_home(checkout.home())).map(|(name, _)| (*name).to_owned()));
        for name in &checkout_refs {
            let checkout_ref = || {
                ResourceRef::new(api_version(Checkout::API_PATHS), Checkout::API_PATHS.kind, &convoy.namespace, name).on_host(host.clone())
            };
            let Some(checkout) = held.get(name.as_str()).filter(|checkout| at_vessel_home(checkout.home())) else {
                result.state = result.state.max(ReadinessState::Provisioning);
                result.blockers.push(ReadinessBlocker {
                    resource: checkout_ref(),
                    phase: "Unknown".into(),
                    reason: "waiting for checkout evidence".into(),
                });
                continue;
            };
            let Some((reading, clone)) = checkout.unready() else { continue };
            let Some((state, phase, reason)) = reading_blocker(reading, "checkout is not ready") else {
                continue;
            };
            if let Some(clone) = clone {
                // The clone launch the checkout was made from, at the checkout's home (#3108). Clone
                // is no resource kind, so it is referred to by its engine kind's name, in the
                // checkout's API version.
                let clone_ref =
                    || ResourceRef::new(api_version(Checkout::API_PATHS), "Clone", &convoy.namespace, clone).on_host(host.clone());
                match reads.clones().and_then(|clones| clones.get(clone, Some(checkout.home()))) {
                    Ok(Some(clone)) => {
                        if let Some((state, phase, reason)) = reading_blocker(&clone.reading, "clone is not ready") {
                            result.state = result.state.max(state);
                            result.blockers.push(ReadinessBlocker { resource: clone_ref(), phase, reason });
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        result.state = result.state.max(ReadinessState::Blocked);
                        result.blockers.push(ReadinessBlocker { resource: clone_ref(), phase: "Unknown".into(), reason: error });
                        continue;
                    }
                }
            }
            result.state = result.state.max(state);
            result.blockers.push(ReadinessBlocker { resource: checkout_ref(), phase, reason });
        }
    }
    for role in definition
        .eagerly_started_roles()
        .into_iter()
        .filter(|role| definition.crew.iter().any(|member| member.role == *role && matches!(member.source, CrewSource::Agent { .. })))
    {
        let phase = read.seat(&definition.name, &role).map(|seat| seat.phase).unwrap_or_default();
        if phase == CrewWorkPhase::Pending {
            result.state = result.state.max(ReadinessState::Provisioning);
            result.blockers.push(ReadinessBlocker {
                resource: convoy.subresource(format!("vessels/{}/crew/{role}", definition.name)),
                phase: "Pending".into(),
                reason: format!("crew {role} has not started"),
            });
        }
    }
    if phase == WorkPhase::Pending {
        result.state = result.state.max(ReadinessState::Provisioning);
        result.blockers.push(ReadinessBlocker {
            resource: convoy.subresource(format!("vessels/{}", definition.name)),
            phase: "Pending".into(),
            reason: work.and_then(|work| work.message.clone()).unwrap_or_else(|| {
                if definition.depends_on.is_empty() {
                    "awaiting admission".into()
                } else {
                    format!("awaiting dependencies: {}", definition.depends_on.join(", "))
                }
            }),
        });
    }
    result
}

/// The readiness an engine reading implies, as its state, phase label and reason; `None` once
/// ready.
fn reading_blocker(reading: &LifecycleReading, not_ready: &str) -> Option<(ReadinessState, String, String)> {
    let state = match reading {
        LifecycleReading::Ready { .. } => return None,
        LifecycleReading::InProgress => ReadinessState::Provisioning,
        LifecycleReading::Retrying { .. } | LifecycleReading::Exhausted { .. } => ReadinessState::Blocked,
        // Exhausted gives up on the next reconcile; until then a retry may still be under way.
        // An ended checkout or clone never comes back: the engine has no incarnations, so a vessel
        // waiting on it waits on a replacement under a new name, and readiness says so.
        LifecycleReading::Failed { .. } | LifecycleReading::Lost { .. } | LifecycleReading::Released | LifecycleReading::GaveUp { .. } => {
            ReadinessState::Failed
        }
    };
    Some((state, reading.label().to_owned(), reading.reason().unwrap_or_else(|| not_ready.to_owned())))
}

/// Why `vessel`, which is not ready, is not.
fn vessel_blocker_reason(vessel: &VesselRead) -> String {
    let interrupted = || {
        let roles: Vec<_> = vessel.interrupted.keys().cloned().collect();
        (vessel.phase == VesselPhase::Interrupted).then(|| format!("crew roles are interrupted: {}", roles.join(", ")))
    };
    vessel.launch.reading.reason().or_else(interrupted).unwrap_or_else(|| {
        if vessel.phase == VesselPhase::Lost {
            "lost, recoverable; rehydration is not available yet (#2872)".into()
        } else {
            "vessel is not ready".into()
        }
    })
}
