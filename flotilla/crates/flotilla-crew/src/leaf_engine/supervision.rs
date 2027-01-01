use super::stalls::{crew_role_address, stalled_source_actor, Ladder};
use flotilla_address::RoleAddress;
use flotilla_messaging::{MessageReceiverSnapshot, Readiness};
use flotilla_resources::ResourceError;
use flotilla_resources::{
    convoy_reads::{self, ConvoyRead},
    stall_evidence, ConvoyPhase, Project, ReadResourceObject, StallRung, StallSupervisor, StalledCondition, SupervisionTarget,
};
use flotilla_store::CascadeDeclarations;
use std::{
    borrow::Borrow,
    collections::{BTreeMap, BTreeSet},
};

/// What supervision routing reads, read once for a pass over many convoys: the declared
/// cascades and the current receivers.
#[derive(Clone, Copy)]
pub(super) struct SupervisionRoutes<'a> {
    pub(super) declarations: &'a CascadeDeclarations,
    pub(super) receivers: &'a MessageReceiverSnapshot,
}

/// What a convoy offers the stalls of others: all that [`resolve_target`] asks of its record, so one
/// that offers what it did can hold no rung it could not before, but for its launch and its agent's
/// session: see [`rungs`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Offer {
    home: String,
    project: String,
    role: String,
    launch: u64,
    phase: ConvoyPhase,
    standing: bool,
    /// The roles seated on each of its works.
    seats: Vec<(String, Vec<String>)>,
}

impl Offer {
    pub(super) fn of(convoy: &ConvoyRead) -> Self {
        let roles = |crew: &BTreeMap<String, _>| crew.keys().cloned().collect();
        Self {
            home: convoy.launch.home.clone(),
            project: convoy.launch.project.clone(),
            role: convoy.role().to_owned(),
            launch: convoy.launch.launch,
            phase: convoy.phase,
            standing: convoy.launch.standing(),
            seats: convoy.crew.iter().map(|(work, crew)| (work.clone(), roles(crew))).collect(),
        }
    }
}

/// The supervision ladder of a stall about `seat` in `convoy`: routed from the seat, or from the
/// convoy's role for none.
pub(super) fn supervision_policy(
    routes: SupervisionRoutes<'_>,
    convoy: &ConvoyRead,
    projects: &[impl Borrow<ReadResourceObject<Project>>],
    seat: Option<(&str, &str)>,
) -> Result<Vec<SupervisionTarget>, String> {
    let project = convoy.launch.project.as_str();
    let workflow_policy = convoy.workflow().supervision.clone();
    let sender = seat
        .map(|(vessel, role)| crew_role_address(project, convoy.name(), vessel, role))
        .unwrap_or_else(|| format!("{project}/{}", convoy.role()));
    ladder(routes, project, projects, workflow_policy, Some(&sender))
}

/// A Project's supervision ladder: the workflow's policy, else the Project's, else the bosun
/// then the project's governor; Project and fleet rungs come from supervision subscriptions
/// when any holder subscribes. `sender`, when given, is left out of the subscribed rungs.
fn ladder(
    routes: SupervisionRoutes<'_>,
    project: &str,
    projects: &[impl Borrow<ReadResourceObject<Project>>],
    workflow_policy: Option<Vec<SupervisionTarget>>,
    sender: Option<&str>,
) -> Result<Vec<SupervisionTarget>, String> {
    let mut policy = declared_policy(project, projects, workflow_policy);
    let path =
        flotilla_messaging::supervision_path(routes.declarations, routes.receivers, project, sender).map_err(|error| error.to_string())?;
    if !path.is_empty() {
        // Explicit convoy supervision remains first; Project and fleet
        // routing comes from subscriptions, not role-name guesses.
        policy.retain(|target| matches!(target, SupervisionTarget::ConvoyCrew { .. }));
        policy.extend(path.into_iter().map(|contact| SupervisionTarget::Address { address: contact.address }));
    }
    Ok(policy)
}

/// A Project's ladder as declared, before subscriptions route it: the workflow's policy, else the
/// Project's, else the bosun then the project's governor.
fn declared_policy(
    project: &str,
    projects: &[impl Borrow<ReadResourceObject<Project>>],
    workflow_policy: Option<Vec<SupervisionTarget>>,
) -> Vec<SupervisionTarget> {
    let project_policy = projects
        .iter()
        .map(|source| source.borrow())
        .find(|source| source.object.metadata.name == project)
        .and_then(|source| source.object.spec.supervision.clone());
    let declared = workflow_policy.or(project_policy).map(SupervisionTarget::declared);
    declared.unwrap_or_else(|| {
        vec![
            SupervisionTarget::ConvoyCrew { vessel: String::new(), role: "bosun".into() },
            SupervisionTarget::ProjectCrew { convoy_role: "governor".into(), vessel: String::new(), role: "governor".into() },
        ]
    })
}

/// Says `why` a supervisor was not reached after a stall's `evidence`, once however often it is
/// judged: evidence read back after a restart already says it.
pub(super) fn add_evidence(evidence: &mut String, why: &str) {
    if !evidence.contains(why) {
        evidence.push_str(why);
    }
}

/// The crew seat holding a rung: its convoy, work and role.
pub(super) type SupervisorCandidate = (String, String, String, StallRung);

/// Who a rung of supervision names, as its convoy, its launch and its agent's session read now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Supervisor {
    /// Its agent takes a turn sent to it.
    Ready(SupervisorCandidate),
    /// Its convoy is open and its agent still starting: a stall waits for it.
    Starting(SupervisorCandidate),
    /// Nobody, for now, and the convoy it would be in, where one is open.
    Absent(Option<String>),
}

impl Supervisor {
    /// The seat, of an agent that is there or coming.
    pub(super) fn seat(self) -> Option<SupervisorCandidate> {
        match self {
            Self::Ready(seat) | Self::Starting(seat) => Some(seat),
            Self::Absent(_) => None,
        }
    }
}

const NOT_STARTED: &str = "its agent has not started";

/// The project and role whose crew `target` names, or why its address does not read; none for a
/// person.
fn supervising_role(target: &SupervisionTarget, project: &str) -> Option<Result<(String, String), String>> {
    let of_project = |role: &String| Some(Ok((project.to_owned(), role.clone())));
    match target {
        SupervisionTarget::ConvoyCrew { role, .. } => of_project(role),
        SupervisionTarget::ProjectCrew { convoy_role, .. } => of_project(convoy_role),
        target if super::stalls::named_person(target).is_some() => None,
        SupervisionTarget::Address { address } => {
            let named = address.parse::<RoleAddress>();
            Some(named.map(|named| (named.project, named.role)).map_err(|error| error.to_string()))
        }
        SupervisionTarget::Operator => None,
    }
}

/// Who `target` names now. The one rule for every form of it, at a crew's own escalation and at the
/// judge's: a form only says which seat it names. Why a Project's crew takes no turn is added to
/// `evidence`.
pub(super) fn resolve_target(
    receivers: &MessageReceiverSnapshot,
    convoy: &ConvoyRead,
    evidence: &mut String,
    target: &SupervisionTarget,
    available_convoys: &[impl Borrow<ConvoyRead>],
) -> Supervisor {
    let (project, role) = match supervising_role(target, &convoy.launch.project) {
        Some(Ok((project, role))) => (project, role),
        // One that does not read costs its rung alone: the next takes the stall, told why.
        Some(Err(error)) => {
            add_evidence(evidence, &stall_evidence::unreadable_supervisor(&error));
            return Supervisor::Absent(None);
        }
        None => return Supervisor::Absent(None),
    };
    let project = project.as_str();
    let seat_of = |project: &str, convoy: &str, work: &str, role: &str| crew_role_address(project, convoy, work, role);
    // The address of the seat named, or the convoy it would be in and why there is none.
    let (address, rung) = match target {
        SupervisionTarget::ConvoyCrew { vessel, role } => {
            let found = convoy.crew.iter().find(|(name, crew)| (vessel.is_empty() || *name == vessel) && crew.contains_key(role));
            let Some((work, _)) = found else { return Supervisor::Absent(None) };
            (seat_of(project, convoy.name(), work, role), StallRung::Bosun)
        }
        SupervisionTarget::ProjectCrew { convoy_role, vessel, role } => {
            match project_crew(project, (convoy_role, vessel, role), available_convoys, Some(convoy.name())) {
                (_, Some(seat)) => (seat_of(project, &seat.convoy, &seat.vessel, &seat.role), StallRung::Governor),
                (Some(candidate), None) => {
                    let why = format!("; no live {convoy_role} crew for project {project} (required crew {vessel}/{role} is absent)");
                    add_evidence(evidence, &why);
                    return Supervisor::Absent(Some(candidate.name().to_owned()));
                }
                (None, None) => {
                    let mut named = available_convoys.iter().map(Borrow::borrow);
                    let why = match named.any(|source: &ConvoyRead| source.launch.project == project && source.role() == convoy_role) {
                        true => "matching convoys are terminal or the stalled convoy itself",
                        false => "no matching convoy in replica view",
                    };
                    add_evidence(evidence, &format!("; no live {convoy_role} for project {project} ({why})"));
                    return Supervisor::Absent(None);
                }
            }
        }
        SupervisionTarget::Address { address } => (address.clone(), StallRung::Governor),
        SupervisionTarget::Operator => return Supervisor::Absent(None),
    };
    let seat = match receivers.seat_addressed(&address) {
        Ok(seat) => seat,
        // Nor does one whose holder cannot be told.
        Err(error) => {
            add_evidence(evidence, &stall_evidence::unreadable_supervisor(&error.to_string()));
            return Supervisor::Absent(None);
        }
    };
    let Some(seat) = seat else {
        add_evidence(evidence, &format!("; no live {role} for project {project} (no open convoy holds the role)"));
        return Supervisor::Absent(receivers.convoy_addressed(&address));
    };
    let candidate = (seat.convoy, seat.work, seat.role, rung);
    let why = match seat.readiness {
        Readiness::Ready => return Supervisor::Ready(candidate),
        Readiness::Starting => NOT_STARTED,
        Readiness::Absent => "its agent's launch failed",
    };
    add_evidence(evidence, &format!("; no live {role} for project {project} ({why})"));
    match seat.readiness {
        Readiness::Starting => Supervisor::Starting(candidate),
        _ => Supervisor::Absent(Some(candidate.0)),
    }
}

/// Who each rung of `policy` names now, and the convoys whose next start or failure of a launch may
/// change that.
pub(super) fn rungs(ladder: Ladder<'_, impl Borrow<ConvoyRead>>, convoy: &ConvoyRead) -> (Vec<Supervisor>, BTreeSet<String>) {
    let named = |target| resolve_target(ladder.receivers, convoy, &mut String::new(), target, ladder.convoys);
    let rungs: Vec<_> = ladder.policy.iter().map(named).collect();
    let awaited = rungs.iter().filter_map(|rung| match rung {
        Supervisor::Starting((convoy, ..)) | Supervisor::Absent(Some(convoy)) => Some(convoy.clone()),
        Supervisor::Ready(_) | Supervisor::Absent(None) => None,
    });
    let awaited = awaited.collect();
    (rungs, awaited)
}

/// The rung of `policy` to climb from for a stall a person was told of in the words `told`, where it
/// waits for a supervisor: one whose agent was starting, else, in a ladder that names no person, one
/// that had nobody. The first rung, where the ladder no longer holds the one those words name. None
/// for a ladder consumed.
pub(super) fn awaited_rung(policy: &[SupervisionTarget], convoy: &ConvoyRead, told: &str) -> Option<usize> {
    let evidence = stall_evidence::requested(told).unwrap_or(told);
    let why = &evidence[stall_evidence::unrouted(evidence).len()..];
    let said = |why_not: &str| {
        let named = |target| {
            supervising_role(target, &convoy.launch.project).and_then(Result::ok).is_some_and(|(project, role)| {
                let says = |crew: &str| why.contains(&format!("; no live {role}{crew} for project {project} ({why_not}"));
                says("") || says(" crew")
            })
        };
        policy.iter().position(named).unwrap_or(0)
    };
    if why.contains(&format!("({NOT_STARTED})")) {
        return Some(said(NOT_STARTED));
    }
    let names_person = policy.iter().any(|target| super::stalls::named_person(target).is_some());
    (why.contains("; no live ") && !names_person).then(|| said(""))
}

/// The convoy holding a Project's standing role and, in it, the crew seat at `vessel`/`role`
/// (any vessel when empty): the role's newest live generation ahead of any other live convoy of
/// it. `excluding` names a convoy that cannot supervise, as a stalled convoy cannot itself.
fn project_crew<'a>(
    project: &str,
    (convoy_role, vessel, role): (&str, &str, &str),
    available_convoys: &'a [impl Borrow<ConvoyRead>],
    excluding: Option<&str>,
) -> (Option<&'a ConvoyRead>, Option<StallSupervisor>) {
    let candidate = available_convoys
        .iter()
        .map(Borrow::borrow)
        .filter(|candidate: &&ConvoyRead| {
            candidate.launch.project == project
                && candidate.role() == convoy_role
                && excluding != Some(candidate.name())
                && !candidate.is_over()
        })
        .max_by_key(|candidate| (candidate.launch.standing(), candidate.launch.launch, candidate.name()));
    let seat = candidate.and_then(|candidate| {
        let seated = candidate.crew.iter().find(|(name, crew)| (vessel.is_empty() || *name == vessel) && crew.contains_key(role));
        seated.map(|(name, _)| StallSupervisor { convoy: candidate.name().to_owned(), vessel: name.clone(), role: role.to_string() })
    });
    (candidate, seat)
}

/// Whether supervision of `project` reaches the crew at `seat`: it holds a Project-wide rung of
/// the Project's ladder, resolved as a stall's supervision turn is routed, or it is the recorded
/// supervisor of a stall in `convoy`. Whoever is sent a supervision turn is a supervisor, so the
/// crew transport authorises a supervisor's commands by this and by nothing else.
pub fn supervises(
    receivers: &MessageReceiverSnapshot,
    declarations: &CascadeDeclarations,
    project: &str,
    projects: &[impl Borrow<ReadResourceObject<Project>>],
    available_convoys: &[impl Borrow<ConvoyRead>],
    convoy: Option<&ConvoyRead>,
    seat: &StallSupervisor,
) -> Result<bool, String> {
    let recorded = convoy.is_some_and(|convoy| convoy.stalls().any(|stall| stall.supervisor.as_ref() == Some(seat)));
    if recorded {
        return Ok(true);
    }
    // A convoy's own crew (a bosun) supervises only the stalls it was sent, recorded above.
    for target in ladder(SupervisionRoutes { declarations, receivers }, project, projects, None, None)? {
        let holder = match target {
            SupervisionTarget::ProjectCrew { convoy_role, vessel, role } => {
                project_crew(project, (&convoy_role, &vessel, &role), available_convoys, None).1
            }
            // One that does not read, or names a person, is no crew's.
            SupervisionTarget::Address { address } if address.parse::<RoleAddress>().is_ok() => {
                receivers.resolve(&address).map_err(|error| error.to_string())?.and_then(|holder| {
                    Some(StallSupervisor {
                        convoy: holder.convoy()?.to_owned(),
                        vessel: holder.work()?.to_owned(),
                        role: holder.role().to_owned(),
                    })
                })
            }
            SupervisionTarget::ConvoyCrew { .. } | SupervisionTarget::Address { .. } | SupervisionTarget::Operator => None,
        };
        if holder.as_ref() == Some(seat) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) enum EscalationAdmission {
    Admitted { receiver: String, condition: Box<StalledCondition> },
    Refused(Box<flotilla_protocol::CommandValue>),
}

/// The supervision ladder of a stall about one seat, with the receivers and convoys its rungs
/// resolve among.
pub(super) struct SeatLadder {
    pub(super) policy: Vec<SupervisionTarget>,
    pub(super) receivers: MessageReceiverSnapshot,
    pub(super) convoys: Vec<ConvoyRead>,
}

/// The rung holding a stall, as the open escalation it was sent says.
pub(super) struct Escalated {
    pub(super) index: usize,
    pub(super) rung: StallRung,
    pub(super) supervisor: StallSupervisor,
    pub(super) message: flotilla_protocol::ResourceRef,
    pub(super) sent_at: chrono::DateTime<chrono::Utc>,
}

impl super::LeafSubscriptionTable {
    /// The ladder of a stall about `seat` in `convoy`, each record it needs read by its key.
    pub(super) async fn seat_ladder(&self, namespace: &str, convoy: &ConvoyRead, seat: Option<(&str, &str)>) -> Result<SeatLadder, String> {
        let reads = &self.inner.reads;
        let project = convoy.launch.project.as_str();
        let projects = match reads.projects.get_read(namespace, project).await {
            Ok(found) => vec![found],
            Err(ResourceError::NotFound { .. }) => Vec::new(),
            Err(error) => return Err(error.to_string()),
        };
        let declarations = reads.cascade_sources().chain(namespace, project).await.map_err(|error| error.to_string())?;
        let workflow_policy = convoy.workflow().supervision.clone();
        let declared = declared_policy(project, &projects, workflow_policy);
        // The Project's convoys of each role its ladder names, through the launch index.
        let roles: BTreeSet<_> = declared
            .iter()
            .filter_map(|target| match target {
                SupervisionTarget::ProjectCrew { convoy_role, .. } => Some(convoy_role.clone()),
                _ => None,
            })
            .collect();
        let mut convoys = Vec::new();
        for role in &roles {
            convoys.extend(convoy_reads::live_of_role(self.inner.lifecycle_reads.as_ref(), project, role)?.convoys);
        }
        // The receivers the ladder can reach: its subscribed and declared addresses, and the seats
        // of the convoys that can hold a rung.
        let mut addresses = flotilla_messaging::supervision_addresses(&declarations, project).map_err(|error| error.to_string())?;
        addresses.extend(declared.iter().filter_map(|target| match target {
            SupervisionTarget::Address { address } => Some(address.clone()),
            _ => None,
        }));
        for candidate in std::iter::once(convoy).chain(&convoys) {
            for (vessel, crew) in &candidate.crew {
                addresses.extend(crew.keys().map(|role| crew_role_address(&candidate.launch.project, candidate.name(), vessel, role)));
            }
        }
        let receivers = MessageReceiverSnapshot::load_for_addresses(self.inner.lifecycle_reads.as_ref(), &addresses)
            .map_err(|error| error.to_string())?;
        let policy = supervision_policy(SupervisionRoutes { declarations: &declarations, receivers: &receivers }, convoy, &projects, seat)?;
        Ok(SeatLadder { policy, receivers, convoys })
    }

    /// The last rung of its ladder awaited for a reply about the stall seat `(vessel, role)` of
    /// `convoy` declared as `report`: by the seat, or by whoever ruled that it go up the ladder.
    pub(super) async fn open_escalation(
        &self,
        namespace: &str,
        convoy: &ConvoyRead,
        (vessel, role): (&str, &str),
        report: &str,
    ) -> Result<Option<Escalated>, String> {
        let messages = self.message_primitives();
        let project = convoy.launch.project.as_str();
        let seat = super::Party::Seat { project: project.to_owned(), convoy: convoy.name().to_owned(), role: role.to_owned() };
        let person = super::Party::dispatcher(&convoy.launch);
        let mut senders = BTreeSet::new();
        for party in [seat, person] {
            senders.insert(party.inbox(messages.as_ref(), namespace, project).await?);
        }
        let about = [flotilla_resources::convoy::engine::convoy_address(convoy)?];
        let SeatLadder { policy, receivers, convoys } = self.seat_ladder(namespace, convoy, Some((vessel, role))).await?;
        let mut open = None;
        for (index, target) in policy.iter().enumerate() {
            let found = resolve_target(&receivers, convoy, &mut String::new(), target, &convoys);
            let Some((holder, work, held, rung)) = found.seat() else { continue };
            let supervising = std::iter::once(convoy).chain(&convoys).find(|candidate| candidate.name() == holder);
            let mut addresses: Vec<String> =
                supervising.map(|supervising| crew_role_address(&supervising.launch.project, &holder, &work, &held)).into_iter().collect();
            if let SupervisionTarget::Address { address } = target {
                addresses.push(address.clone());
            }
            let mut inboxes = Vec::new();
            for address in addresses {
                let inbox = flotilla_resources::convoy::engine::role_inbox(&address)?;
                for sender in &senders {
                    let awaited = messages.awaited_reply_from(sender, &inbox, &about).await.map_err(|error| error.to_string())?;
                    let Some(name) = awaited else { continue };
                    let named = [(address.clone(), name.clone())];
                    let sent = messages.sent_messages(namespace, &named).await.map_err(|error| error.to_string())?;
                    // The sender may await this supervisor about something else.
                    let Some(escalation) = sent.into_iter().find(|message| message.body.contains(report)) else { continue };
                    open = Some(Escalated {
                        index,
                        rung,
                        supervisor: StallSupervisor { convoy: holder.clone(), vessel: work.clone(), role: held.clone() },
                        message: flotilla_protocol::ResourceRef::new("flotilla.work/v1", "Message", namespace, &name),
                        sent_at: escalation.standing.created,
                    });
                }
                inboxes.push(inbox);
            }
            senders.extend(inboxes);
        }
        Ok(open)
    }

    /// Admit the next supervisor's obligation before transferring ownership. A
    /// failed lookup or delivery leaves the source stall and its cursor intact.
    /// Admission is durable before the caller commits ownership: if its later
    /// publication or CAS fails, the receiver may already have been notified.
    /// The deterministic producer key makes retrying that admission idempotent.
    pub(crate) async fn escalate_stall(
        &self,
        namespace: &str,
        convoy: &ConvoyRead,
        (sender, party): (&str, &super::Party),
        message: &str,
        source_vessel: &str,
        source_role: &str,
    ) -> Result<EscalationAdmission, String> {
        use flotilla_protocol::CommandValue;
        use flotilla_resources::LeafMaker;
        let stalled = convoy
            .notes
            .stalls
            .naming(source_vessel, source_role)
            .ok_or_else(|| format!("crew `{source_vessel}/{source_role}` is not stalled"))?;
        let SeatLadder { policy, receivers, convoys } = self.seat_ladder(namespace, convoy, stalled.seat()).await?;
        let mut condition = stalled.clone();
        let mut start = stalled.supervision_index.map_or(0, |index| index.saturating_add(1));
        // Old records may have an owner without a cursor. Live subscription
        // changes may also shift indices. Find the current owner in today's path.
        for (index, target) in policy.iter().enumerate() {
            let named = resolve_target(&receivers, convoy, &mut String::new(), target, &convoys);
            if let Some((target_convoy, vessel, role, _)) = named.seat() {
                if stalled
                    .supervisor
                    .as_ref()
                    .is_some_and(|owner| owner.convoy == target_convoy && owner.vessel == vessel && owner.role == role)
                {
                    start = index + 1;
                    break;
                }
            }
        }
        let mut missing_rung = StallRung::Operator;
        for (index, target) in policy.iter().enumerate().skip(start) {
            missing_rung = target_rung(target);
            if let Some(person) = super::stalls::named_person(target) {
                let reason = super::stalls::stall_escalation_brief(convoy, stalled, sender, Some(message));
                if let Err(error) = self.tell_person(namespace, convoy, stalled, Some(person), reason).await {
                    return Ok(EscalationAdmission::Refused(Box::new(CommandValue::CrewEscalationRefused {
                        rung: missing_rung,
                        reason: format!("receiver `{person}` is unreachable: {error}"),
                    })));
                }
                condition.rung = StallRung::Operator;
                condition.supervision_index = Some(index);
                condition.supervision_message = None;
                condition.supervision_exhausted = true;
                condition.supervisor = None;
                condition.maker = Some(LeafMaker::Actor { vessel: source_vessel.into(), role: source_role.into() });
                return Ok(EscalationAdmission::Admitted { receiver: person.to_owned(), condition: Box::new(condition) });
            }
            let candidate = resolve_target(&receivers, convoy, &mut condition.evidence, target, &convoys);
            let starting = matches!(candidate, Supervisor::Starting(_));
            let Some((target_convoy, vessel, role, rung)) = candidate.seat() else {
                continue;
            };
            if stalled
                .supervisor
                .as_ref()
                .is_some_and(|owner| owner.convoy == target_convoy && owner.vessel == vessel && owner.role == role)
                || (target_convoy == convoy.name() && stalled_source_actor(stalled).is_some_and(|(v, r)| v == vessel && r == role))
            {
                continue;
            }
            let (receiver, addressed) = match target {
                SupervisionTarget::Address { address } => (address.clone(), super::Party::of_held_address(address, &target_convoy, &role)?),
                _ => {
                    let target_project = std::iter::once(convoy)
                        .chain(&convoys)
                        .find(|candidate| candidate.name() == target_convoy)
                        .map(|candidate| candidate.launch.project.as_str())
                        .ok_or_else(|| format!("supervising convoy `{target_convoy}` is not in the replica view"))?;
                    (
                        crew_role_address(target_project, &target_convoy, &vessel, &role),
                        super::Party::Seat { project: target_project.to_owned(), convoy: target_convoy.clone(), role: role.clone() },
                    )
                }
            };
            // Turn admission can queue for a role nobody holds yet, so whoever escalates keeps the
            // stall until the next can take it.
            let bound = receivers.resolve(&receiver).map_err(|error| error.to_string())?.is_some();
            if !bound && !starting && matches!(target, SupervisionTarget::Address { .. }) {
                continue;
            }
            if starting || !bound {
                return Ok(EscalationAdmission::Refused(Box::new(CommandValue::CrewEscalationRefused {
                    rung,
                    reason: format!("receiver `{receiver}` is not bound"),
                })));
            }
            let intent = super::CrewTurnIntent::builder()
                .receiver(addressed)
                .namespace(namespace.to_string())
                .convoy(target_convoy.clone())
                .source(super::stalls::supervision_message_source(convoy.name(), stalled.seat(), index))
                .vessel(vessel.clone())
                .role(role.clone())
                .brief(super::stalls::stall_escalation_brief(convoy, stalled, sender, Some(message)))
                .subject_revision(stalled.began_at.timestamp_micros().to_string())
                .sender(party.clone())
                .relation(flotilla_resources::MessageRelation::Supervisor)
                .expectation(flotilla_messaging::IntentExpectation::Reply)
                .references(vec![super::stalls::convoy_reference(convoy)?])
                .stall_of(super::stalls::stall_of(convoy, stalled))
                .build();
            let admission = match self.deliver(&intent).await {
                Ok(admission) => admission,
                Err(reason) => {
                    return Ok(EscalationAdmission::Refused(Box::new(CommandValue::CrewEscalationRefused {
                        rung,
                        reason: format!("receiver `{receiver}` is unreachable: {reason}"),
                    })))
                }
            };
            condition.rung = rung;
            condition.supervision_index = Some(index);
            condition.supervision_message = Some(admission.message);
            condition.supervision_exhausted = false;
            condition.supervisor = Some(StallSupervisor { convoy: target_convoy.clone(), vessel: vessel.clone(), role: role.clone() });
            condition.maker = Some(LeafMaker::Supervisor { convoy: target_convoy, vessel, role });
            return Ok(EscalationAdmission::Admitted { receiver, condition: Box::new(condition) });
        }
        Ok(EscalationAdmission::Refused(Box::new(CommandValue::CrewEscalationRefused {
            rung: missing_rung,
            reason: "no next-rung receiver is bound; handle this stall or raise it with the operator".into(),
        })))
    }
}

fn target_rung(target: &SupervisionTarget) -> StallRung {
    match target {
        SupervisionTarget::ConvoyCrew { .. } => StallRung::Bosun,
        SupervisionTarget::Address { address } if flotilla_resources::person_name(address).is_some() => StallRung::Operator,
        SupervisionTarget::ProjectCrew { .. } | SupervisionTarget::Address { .. } => StallRung::Governor,
        SupervisionTarget::Operator => StallRung::Operator,
    }
}
