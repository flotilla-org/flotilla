use super::stalls::{crew_role_address, stalled_source_actor};
use flotilla_messaging::MessageReceiverSnapshot;
use flotilla_resources::ResourceError;
use flotilla_resources::{
    convoy_reads::{self, ConvoyRead},
    ConvoyPhase, Project, ReadResourceObject, StallRung, StallSupervisor, StalledCondition, SupervisionTarget,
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
/// that offers what it did can hold no rung it could not before. An address asks for an agent's
/// session too: see [`addressed`].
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
    workflow_policy.or(project_policy).map(SupervisionTarget::declared).unwrap_or_else(|| {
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

// One resolution seam for command-time escalation and asynchronous stall judgment.
type SupervisorCandidate = (String, String, String, StallRung);

/// The supervisor `target` names now, if one does; why a Project's crew is missing is added to
/// `evidence`.
pub(super) fn resolve_target(
    receivers: &MessageReceiverSnapshot,
    convoy: &ConvoyRead,
    evidence: &mut String,
    target: &SupervisionTarget,
    available_convoys: &[impl Borrow<ConvoyRead>],
) -> Result<Option<SupervisorCandidate>, String> {
    let candidate = match target {
        SupervisionTarget::ConvoyCrew { vessel, role } => {
            let found = convoy.crew.iter().find(|(name, crew)| (vessel.is_empty() || *name == vessel) && crew.contains_key(role));
            found.map(|(name, _)| (convoy.name().to_owned(), name.clone(), role.clone(), StallRung::Bosun))
        }
        SupervisionTarget::ProjectCrew { convoy_role, vessel, role } => {
            let (candidate, seat) =
                project_crew(&convoy.launch.project, (convoy_role, vessel, role), available_convoys, Some(convoy.name()));
            let supervisor = seat.map(|seat| (seat.convoy, seat.vessel, seat.role, StallRung::Governor));
            if supervisor.is_none() {
                let project = &convoy.launch.project;
                let missing = if candidate.is_some() { " crew" } else { "" };
                let detail = if candidate.is_some() {
                    format!("required crew {vessel}/{role} is absent")
                } else {
                    let matching = available_convoys
                        .iter()
                        .map(Borrow::borrow)
                        .filter(|source: &&ConvoyRead| source.launch.project == *project && source.role() == convoy_role)
                        .count();
                    if matching == 0 {
                        "no matching convoy in replica view".to_string()
                    } else {
                        "matching convoys are terminal or the stalled convoy itself".to_string()
                    }
                };
                add_evidence(evidence, &format!("; no live {convoy_role}{missing} for project {project} ({detail})"));
            }
            supervisor
        }
        // A person is told through an attention, not sent a supervisor's turn.
        target if super::stalls::named_person(target).is_some() => None,
        SupervisionTarget::Address { address } => receivers.resolve(address).map_err(|error| error.to_string())?.map(|holder| {
            (
                holder.convoy().map_or_else(|| convoy.name().to_owned(), str::to_owned),
                holder.work().unwrap_or_default().to_owned(),
                holder.role().to_owned(),
                StallRung::Governor,
            )
        }),
        SupervisionTarget::Operator => None,
    };
    Ok(candidate)
}

/// Who each address of `policy` that names a crew is held by now, as a convoy, work and role, and the
/// convoys where the agent one names is not there.
pub(super) fn addressed(
    receivers: &MessageReceiverSnapshot,
    policy: &[SupervisionTarget],
) -> (Vec<Result<Option<[String; 3]>, String>>, BTreeSet<String>) {
    let (mut holders, mut unseated) = (Vec::new(), BTreeSet::new());
    for target in policy.iter().filter(|target| super::stalls::named_person(target).is_none()) {
        let SupervisionTarget::Address { address } = target else { continue };
        let held = receivers.resolve(address).map_err(|error| error.to_string());
        if !matches!(held, Ok(Some(_))) {
            unseated.extend(receivers.convoy_addressed(address));
        }
        let named = |holder: flotilla_resources::crew_sessions::CrewSession| {
            [holder.convoy(), holder.work(), Some(holder.role())].map(|part| part.unwrap_or_default().to_owned())
        };
        holders.push(held.map(|holder| holder.map(named)));
    }
    (holders, unseated)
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
            SupervisionTarget::Address { address } if flotilla_resources::person_name(&address).is_none() => {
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
            SupervisionTarget::Address { address } if flotilla_resources::person_name(address).is_none() => Some(address.clone()),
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
            let found = resolve_target(&receivers, convoy, &mut String::new(), target, &convoys)?;
            let Some((holder, work, held, rung)) = found else { continue };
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
            if let Some((target_convoy, vessel, role, _)) = resolve_target(&receivers, convoy, &mut String::new(), target, &convoys)? {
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
            let candidate = resolve_target(&receivers, convoy, &mut condition.evidence, target, &convoys)?;
            let Some((target_convoy, vessel, role, rung)) = candidate else {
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
                SupervisionTarget::Address { address } => (address.clone(), super::Party::of_policy_address(address)?),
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
            // A declared crew state is not a receiver binding. Turn admission
            // can queue an unbound role, so check the binding before calling it.
            match receivers.resolve(&receiver) {
                Ok(Some(_)) => {}
                Ok(None) => {
                    return Ok(EscalationAdmission::Refused(Box::new(CommandValue::CrewEscalationRefused {
                        rung,
                        reason: format!("receiver `{receiver}` is not bound"),
                    })))
                }
                Err(reason) => return Err(reason.to_string()),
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
