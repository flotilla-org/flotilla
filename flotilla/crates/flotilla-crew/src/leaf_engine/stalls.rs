use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use flotilla_change_request::observation::ChangeRequestKey;
use flotilla_protocol::{arg::shell_quote, AgentActivity, Leaf, LeafAddress, LeafOperator};
use flotilla_provider_runtime::ObservationError;
use flotilla_resources::agent_activity::AgentActivityView;
use flotilla_resources::attentions::{Attention, Fact, Sender, Subject};
use flotilla_resources::feeder_records::FeederRecord;
use flotilla_resources::{
    actor_obligation,
    address::{leaf_address, record_name},
    crew_sessions::{self, CrewSession},
    lifecycle_reads::{record_codes, RecordSet},
    terminal_reads::{self, TerminalRead, TerminalState},
    unreadable::refused_by,
    vessel_reads::{self, VesselRead},
    Convoy, ConvoyAttention, ConvoyPhase, ConvoyStatus, CrewWorkPhase, LeafMaker, NudgeObligation, ResourceObject, StallEvidenceSource,
    StallNudge, StallRung, StallSupervisor, StalledCondition, Stalls, SupervisionTarget, TerminalAttention, TerminalAttentionSource,
    TerminalAttentionState, TurnDeliveryRule, WorkPhase,
};
use flotilla_store::{load_metrics::carry, off_frame};

use super::schedule::{Pass, SessionKey, StallSchedule, Waits, RETRY_AFTER};
use super::sources::freshest_change_request_refs;
use super::wake::{ConvoyRead, ReconcilerWake};
use super::{CrewTurnIntent, LeafSubscriptionRow, LeafWatcher, Party, UnableEvidenceKey};
use crate::crew_ops::convoy_message_address;
use crate::reconcilers::vessel::{feeder_choice, feeder_name};

// Observe lifecycle movement rather than refreshes or failed retry attempts.
const LAUNCH_PROGRESS_BOUND: chrono::Duration = chrono::Duration::minutes(15);
const LAUNCH_PROGRESS_SOURCE: &str = "launch-progress";

#[derive(Default)]
pub(super) struct PendingLaunches {
    convoys: HashMap<(String, String), BTreeMap<String, LaunchProgress>>,
}

struct LaunchProgress {
    signature: String,
    since: DateTime<Utc>,
}

/// The seat roles, or none for a stall about no seat, this home told a person of, by namespace and
/// launch. After a start it is rebuilt once per namespace from the open stall-judge attentions,
/// which are the durable record of those stalls (#3108).
#[derive(Default)]
pub(super) struct OperatorTold {
    reseeded: HashSet<String>,
    seats: HashMap<(String, String), BTreeSet<Option<String>>>,
}

/// Whose supervision lookup a context is cached for: a namespace, a launch, and the seat its
/// stall is about.
pub(super) type SupervisorContextKey = (String, String, Option<(String, String)>);

/// A stall's seat, owned.
fn owned_seat(seat: Option<(&str, &str)>) -> Option<(String, String)> {
    seat.map(|(work, role)| (work.to_owned(), role.to_owned()))
}

/// Whether `stall` waits on a person.
fn at_operator(stall: &StalledCondition) -> bool {
    stall.rung == StallRung::Operator && stall.supervisor.is_none()
}

/// The convoy role a person is told `stall` is about; none for a stall about no seat.
fn told_role(stall: &StalledCondition) -> Option<String> {
    stalled_source_actor(stall).map(|(_, role)| role.to_owned())
}

/// The person `target` names, by their principal.
pub(super) fn named_person(target: &SupervisionTarget) -> Option<&str> {
    match target {
        SupervisionTarget::Address { address } if address.starts_with("principal:") => Some(address),
        _ => None,
    }
}

struct LaunchAttention<'a> {
    attention: Option<ConvoyAttention>,
    expected_crew: &'a BTreeMap<String, BTreeMap<String, flotilla_resources::CrewWorkState>>,
}

impl flotilla_resources::StatusPatch<ConvoyStatus> for LaunchAttention<'_> {
    fn apply(&self, status: &mut ConvoyStatus) {
        if status.attention.as_ref().is_some_and(|attention| attention.source != LAUNCH_PROGRESS_SOURCE) {
            return;
        }
        // Recovery may race the diagnostic write; do not re-arm a recovered crew.
        let pending = status.phase == ConvoyPhase::Active
            && status.crew_work.values().flat_map(|roles| roles.values()).any(|work| work.phase == CrewWorkPhase::Pending);
        if self.attention.is_some() && status.crew_work != *self.expected_crew {
            return;
        }
        let next = self.attention.clone().filter(|_| pending);
        if status.attention.as_ref().map(|attention| &attention.reason) != next.as_ref().map(|attention| &attention.reason) {
            status.attention = next;
        }
    }

    fn requires_write(&self, before: &ConvoyStatus, after: &ConvoyStatus) -> bool {
        before.attention != after.attention
    }
}

impl ReconcilerWake {
    async fn observe_launch_progress(
        &self,
        tick: StallTick<'_>,
        convoy: &ResourceObject<Convoy>,
        vessels: &BTreeMap<String, VesselRead>,
        sessions: &BTreeMap<String, TerminalRead>,
    ) -> Result<(), String> {
        let StallTick { now, .. } = tick;
        let Some(status) = &convoy.status else { return Ok(()) };
        let mut pending = self.subscriptions.inner.pending_launches.lock().await;
        let stages = pending.convoys.entry((convoy.metadata.namespace.clone(), convoy.metadata.name.clone())).or_default();
        let mut active = HashSet::new();
        let mut diagnostics = Vec::new();
        if status.phase == ConvoyPhase::Active {
            for (vessel, roles) in &status.crew_work {
                if !status.work.get(vessel).is_some_and(|work| matches!(work.phase, WorkPhase::Launching | WorkPhase::Running)) {
                    continue;
                }
                let requirement =
                    status.workflow_snapshot.as_ref().and_then(|snapshot| snapshot.vessels.iter().find(|item| item.name == *vessel));
                for (role, work) in roles.iter().filter(|(_, work)| work.phase == CrewWorkPhase::Pending) {
                    let key = format!("{role}@{vessel}");
                    let vessel_record = vessels.values().find(|item| item.work() == vessel);
                    let session = sessions.values().find(|item| item.seats(vessel, role));
                    let member = requirement.and_then(|requirement| requirement.crew.iter().find(|member| member.role == *role));
                    // A crew fed to its vessel's Fearnought server runs in no terminal: its launch
                    // is its feeder's, and its seat Working once that runs.
                    let fed = member.is_some_and(|member| matches!(feeder_choice(member), Ok(Some(_))));
                    let feeder = match vessel_record.filter(|_| fed) {
                        Some(record) => {
                            let (reads, name) = (Arc::clone(&self.subscriptions.inner.lifecycle_reads), feeder_name(record.name(), role));
                            tokio::task::spawn_blocking(carry(move || reads.feeders()?.get(&name)))
                                .await
                                .map_err(|error| format!("feeder of {key}: {error}"))??
                        }
                        None => None,
                    };
                    if feeder.as_ref().is_some_and(FeederRecord::is_running) {
                        continue;
                    }
                    // Latent agents await handoff, not launch. Only eager or explicitly
                    // assigned roles (or an existing launch) have launch work to diagnose.
                    let eager = requirement.is_some_and(|requirement| {
                        requirement.crew.iter().enumerate().any(|(index, member)| member.role == *role && requirement.starts_eagerly(index))
                    });
                    let launched = if fed { feeder.is_some() } else { session.is_some() };
                    if !launched && !eager && !work.task_assigned {
                        continue;
                    }
                    active.insert(key.clone());
                    let ready_at = vessel_record.filter(|record| record.launch.reading.is_ready()).map(|record| record.launch.since);
                    let signature = format!(
                        "{:?}/{:?}/{:?}/{:?}/{:?}/{:?}",
                        vessel_record.map(|record| (record.phase, record.environment_name(), &record.checkouts)),
                        ready_at,
                        session.map(|item| item.launch.requested_at),
                        session.map(TerminalRead::state),
                        session.and_then(|item| item.launch.started_at()),
                        feeder.as_ref().map(|feeder| (&feeder.name, feeder.reading.label()))
                    );
                    let began = work.started_at.or(status.started_at).unwrap_or(convoy.metadata.creation_timestamp);
                    let anchor = [
                        vessel_record.map(|record| record.launch.requested_at),
                        ready_at,
                        session.map(|item| item.launch.requested_at),
                        session.and_then(|item| item.launch.started_at()),
                    ]
                    .into_iter()
                    .flatten()
                    .fold(began, std::cmp::max);
                    let stage = stages.entry(key.clone()).or_insert_with(|| LaunchProgress { signature: signature.clone(), since: anchor });
                    if stage.signature != signature {
                        *stage = LaunchProgress { signature, since: now.max(anchor) };
                    }
                    tick.due(stage.since + LAUNCH_PROGRESS_BOUND);
                    if now.signed_duration_since(stage.since) >= LAUNCH_PROGRESS_BOUND {
                        let (launch, evidence) = if fed {
                            let launch = match &feeder {
                                Some(feeder) => format!("feeder {} {}", feeder.name, feeder.reading.label()),
                                None => "no feeder launch".to_owned(),
                            };
                            (launch, feeder.as_ref().and_then(|feeder| feeder.reading.reason()))
                        } else {
                            (format!("session {:?}", session.map(TerminalRead::state)), session.and_then(|item| item.launch.not_running()))
                        };
                        diagnostics.push(format!(
                            "launch progress stalled for {key}: Pending since {began}; no lifecycle progress since {}; vessel {:?}, {launch}; retry evidence {:?}; inspect the launcher and retry or resume the crew after repair",
                            stage.since, vessel_record.map(|record| record.phase), evidence
                        ));
                    }
                }
            }
        }
        stages.retain(|key, _| active.contains(key));
        drop(pending);
        let attention = (!diagnostics.is_empty()).then(|| ConvoyAttention {
            source: LAUNCH_PROGRESS_SOURCE.into(),
            reason: diagnostics.join("\n"),
            raised_at: now,
        });
        if status.attention.as_ref().is_some_and(|attention| attention.source != LAUNCH_PROGRESS_SOURCE)
            || status.attention.as_ref().map(|attention| &attention.reason) == attention.as_ref().map(|attention| &attention.reason)
        {
            return Ok(());
        }
        flotilla_store::note_convoy(
            &self.subscriptions.inner.convoy_engine,
            &*self.subscriptions.inner.reads.convoys,
            &convoy.metadata.namespace,
            &convoy.metadata.name,
            &LaunchAttention { attention, expected_crew: &status.crew_work },
        )
        .await?;
        Ok(())
    }
}

pub(crate) use flotilla_resources::crew_role_address;

fn convoy_stall_subject(project: &str, convoy: &str) -> String {
    let project = flotilla_address::Address::project(project).expect("a stored convoy has a project");
    match flotilla_resources::convoy::engine::split_launch(convoy) {
        Some(_) => flotilla_resources::convoy::engine::launch_address(&project, convoy).expect("a launch has an address"),
        None => project.child(flotilla_address::Kind::Convoy, convoy).expect("a stored convoy has a name"),
    }
    .to_string()
}

/// A convoy stall has a subject even when no crew caused it.
pub(super) fn stall_subject(convoy: &ResourceObject<Convoy>, condition: &StalledCondition) -> String {
    let project = convoy.spec.project_ref.as_str();
    stalled_source_actor(condition)
        .map(|(vessel, role)| crew_role_address(project, &convoy.metadata.name, vessel, role))
        .unwrap_or_else(|| convoy_stall_subject(project, &convoy.metadata.name))
}

/// What a supervision send records of the stall it escalates: its subject, and the evidence its
/// stall record carries to every home.
pub(super) fn stall_of(convoy: &ResourceObject<Convoy>, condition: &StalledCondition) -> flotilla_messaging::StallOf {
    flotilla_messaging::StallOf {
        about: stall_subject(convoy, condition),
        report: convoy.status.as_ref().and_then(|status| condition.report(status)).map(str::to_owned),
        reason: condition.reason,
        proposed_disposition: condition.proposed_disposition,
    }
}

/// A message's reference to `convoy` at the revision it was read at.
pub(super) fn convoy_reference(convoy: &ResourceObject<Convoy>) -> Result<flotilla_messaging::IntentReference, String> {
    let address = flotilla_resources::convoy::engine::convoy_address(convoy)?;
    let revision = flotilla_address::Revision::new(convoy.metadata.resource_version.clone())
        .map_err(|error| format!("convoy `{}`: {error}", convoy.metadata.name))?;
    Ok(flotilla_messaging::IntentReference::new(address, revision))
}

/// The source of the escalation of a stall about `seat` in `convoy` at rung `index`: one per seat,
/// so two seats escalated to one supervisor are two messages.
pub(crate) fn supervision_message_source(convoy: &str, seat: Option<(&str, &str)>, index: usize) -> String {
    match seat {
        Some((work, role)) => format!("supervision-{convoy}-{role}@{work}-{index}"),
        None => format!("supervision-{convoy}-{index}"),
    }
}
// Bound silent turns, not their total runtime: long tool-using turns stay able.
pub(super) const TURN_INACTIVITY_BOUND: chrono::Duration = chrono::Duration::minutes(15);

/// When a working turn's silence exceeds the turn inactivity bound unless it shows activity first:
/// its last tool or output activity, or its obligation's latest reply, plus the bound.
pub(super) fn turn_inactivity_deadline(agent: &AgentActivityView, obligation: &NudgeObligation) -> Option<DateTime<Utc>> {
    let since = agent.working_since()?;
    // Another home's progress is not seen here, so its turns are not bounded here.
    let progress = agent.progress?;
    let last_activity = [Some(progress.latest()), obligation.reply_after].into_iter().flatten().fold(since, std::cmp::max);
    Some(last_activity + TURN_INACTIVITY_BOUND)
}

pub(super) fn turn_inactivity_reason(agent: &AgentActivityView, obligation: &NudgeObligation, now: DateTime<Utc>) -> Option<String> {
    let since = agent.working_since()?;
    let progress = agent.progress?;
    let deadline = turn_inactivity_deadline(agent, obligation)?;
    let quiet = now.signed_duration_since(deadline - TURN_INACTIVITY_BOUND);
    (now >= deadline).then(|| format!(
        "turn inactivity bound exceeded: turn began {since}, last tool {:?}, last output {:?}, last prompt {:?}, watched from {}; no tool or output activity for {} seconds; automatic interrupt deferred to supervisor",
        progress.tool_at, progress.output_at, progress.prompt_submit_at, progress.watched_from, quiet.num_seconds()
    ))
}

// A long first turn may be legitimate; missing hooks are advisory, never a stall.
pub(super) const FIRST_HOOK_GRACE: chrono::Duration = chrono::Duration::minutes(15);

/// A running crew session that has delivered no hook since it started: its harness, its vessel
/// and its start.
fn unhooked_session<'a>(session: &'a TerminalRead, agent: Option<&AgentActivityView>) -> Option<(&'a str, &'a str, DateTime<Utc>)> {
    let started = session.launch.started_at()?;
    let harness = &session.launch.agent()?.adapter;
    if flotilla_agent::parser_for_harness(harness).is_err() {
        return None;
    }
    let vessel = session.work()?;
    (!agent.is_some_and(|agent| agent.hook_seen_since(started))).then_some((harness.as_str(), vessel, started))
}

/// When a crew session still without a hook is reported as missing it.
pub(super) fn missing_turn_hook_deadline(session: &TerminalRead, agent: Option<&AgentActivityView>) -> Option<DateTime<Utc>> {
    unhooked_session(session, agent).map(|(_, _, started)| started + FIRST_HOOK_GRACE)
}

pub(super) fn missing_turn_hook(session: &TerminalRead, agent: Option<&AgentActivityView>, now: DateTime<Utc>) -> Option<String> {
    let (adapter, vessel, started) = unhooked_session(session, agent)?;
    (now.signed_duration_since(started) >= FIRST_HOOK_GRACE).then(|| {
        format!("{adapter} crew {}@{vessel} has delivered no hook since session {} started at {started}; check turn hook wiring (Codex notify / Claude managed settings)",
            session.role(), session.name())
    })
}

pub(super) fn actor_is_working(
    agent: &AgentActivityView,
    obligations: &[NudgeObligation],
    vessel: &str,
    role: &str,
    now: DateTime<Utc>,
) -> bool {
    let silent = obligations.iter().any(|obligation| {
        matches!(&obligation.maker, LeafMaker::Actor { vessel: actor_vessel, role: actor_role } if actor_vessel == vessel && actor_role == role)
            && turn_inactivity_reason(agent, obligation, now).is_some()
    });
    agent.working_since().is_some() && !silent
}

/// Where an agent's recorded activity came from, as stall evidence names it.
fn activity_source(agent: &AgentActivityView) -> TerminalAttentionSource {
    if agent.from_screen() {
        TerminalAttentionSource::Screen
    } else {
        TerminalAttentionSource::Hook
    }
}

/// The attention state an activity is debounced under.
/// The stall evidence of a turn the harness stopped with `notice` (#4906): the notice as the harness
/// wrote it, and the reset time read from it, which a person or a rebind acts on.
fn stop_evidence(notice: &str, resets_at: Option<chrono::DateTime<chrono::Utc>>) -> String {
    match resets_at {
        Some(at) => format!("the harness stopped its turn: {notice} (resets {})", at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
        None => format!("the harness stopped its turn: {notice}"),
    }
}

fn activity_state(activity: AgentActivity) -> TerminalAttentionState {
    match activity {
        AgentActivity::Working => TerminalAttentionState::Working,
        AgentActivity::NeedsInput => TerminalAttentionState::NeedsInput,
        AgentActivity::Idle | AgentActivity::Interrupted => TerminalAttentionState::Idle,
    }
}

/// Evidence for a Landing convoy whose workflow declares no exit (#4278).
pub const NO_EXIT_STALL_EVIDENCE: &str =
    "no exit: the workflow declares no exit, so nothing can settle this Landing convoy; an operator reaps it";

/// Evidence for a holding convoy with no actionable row. A Landing convoy whose
/// workflow omits `exit` is a Standing Convoy: nothing can settle it, so name
/// that dead end rather than an absent maker (#4278). A Done claim's observed
/// digest still anchors settlement without an exit; its own evidence is attention.
fn empty_row_evidence(status: &ConvoyStatus) -> String {
    let standing = status.workflow_snapshot.as_ref().and_then(|snapshot| snapshot.exit.as_ref()).is_none();
    let digest_anchored = !flotilla_resources::observed_digest_claims(status).is_empty();
    if status.phase == ConvoyPhase::Landing && standing && !digest_anchored {
        NO_EXIT_STALL_EVIDENCE.into()
    } else {
        "no armed row with an able maker".into()
    }
}

pub(super) fn stalled_source_actor(condition: &StalledCondition) -> Option<(&str, &str)> {
    condition.seat()
}

/// Whether the seat a stall is about still reads Stalled: a seat that handed its work back, failed
/// or settled has resolved its own stall, whatever other rows remain.
fn declared_seat_stalled(status: &ConvoyStatus, stall: &StalledCondition) -> bool {
    stall.seat().and_then(|(vessel, role)| status.crew_work.get(vessel)?.get(role)).is_some_and(|work| work.phase == CrewWorkPhase::Stalled)
}

#[derive(Debug, Default, serde::Serialize)]
struct Owed {
    /// The open promises the seat has yet to submit.
    unsubmitted: Vec<OwedPromise>,
    /// The newest turn that asked the seat to act, when every open promise is submitted.
    turn: Option<OwedTurnAsked>,
}

#[derive(Debug, serde::Serialize)]
struct OwedPromise {
    id: String,
    kind: &'static str,
}

#[derive(Debug, serde::Serialize)]
struct OwedTurnAsked {
    source: String,
    accepted_at: String,
    revision: String,
    asked: String,
}

/// What seat `vessel`/`role` owes, for its nudge (run 4): the promises it has yet to submit, or,
/// when every open promise is submitted, the newest of `unanswered`, the turns that asked it to
/// act and it has not answered. `None` when its status names neither, and the nudge says what the
/// leaf it is armed on does.
fn owed_now(status: &ConvoyStatus, vessel: &str, role: &str, unanswered: &[super::wake::OwedTurn]) -> Option<Owed> {
    let unsubmitted: Vec<OwedPromise> = flotilla_resources::promises::owned(status, vessel, role)
        .iter()
        .filter(|promise| promise.state == flotilla_resources::promises::PromiseState::Open)
        .map(|promise| OwedPromise { id: promise.id.to_string(), kind: promise.kind.as_str() })
        .collect();
    if !unsubmitted.is_empty() {
        return Some(Owed { unsubmitted, turn: None });
    }
    let turn = unanswered.iter().max_by_key(|turn| turn.accepted_at)?;
    let asked = status
        .workflow_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.turn_delivery.get(&turn.source))
        .and_then(|rule| rule.brief.lines().map(str::trim).find(|line| !line.is_empty()))
        .unwrap_or_default();
    // The revision of its subject the turn was delivered for. The seat has neither submitted nor
    // pushed since (`unanswered`), but it may have acted otherwise, so the nudge does not claim
    // the turn went unanswered (run 5 R5-2).
    Some(Owed {
        unsubmitted: Vec::new(),
        turn: Some(OwedTurnAsked {
            source: turn.source.to_string(),
            accepted_at: turn.accepted_at.to_rfc3339(),
            revision: turn.revision.to_string(),
            asked: asked.to_owned(),
        }),
    })
}

/// The stall crew `role@vessel` declared, while its note is open.
pub(super) fn declared_stall<'a>(status: &'a ConvoyStatus, vessel: &str, role: &str) -> Option<&'a StalledCondition> {
    status.stalls.about(Some((vessel, role))).filter(|stall| stall.source == StallEvidenceSource::Crew)
}

/// Whether the judge's open note on crew `role@vessel` is a stall it judged from what it observed
/// (the seat idle), not one the crew declared.
fn judged_stall(status: &ConvoyStatus, vessel: &str, role: &str) -> bool {
    status.stalls.about(Some((vessel, role))).is_some_and(|stall| stall.source != StallEvidenceSource::Crew)
}

/// Shared by supervisor delivery and the operator backstop, so both identify
/// the same crew and provide commands targeting the exact convoy record and crew.
pub(super) fn stall_supervision_brief(convoy: &ResourceObject<Convoy>, condition: &StalledCondition) -> String {
    let seat = stalled_source_actor(condition);
    // A promise whose latest submission was rejected (a PR closed without merging) is kept
    // or retracted only by a person's verdict: name both, with their real arguments. A
    // rejection reopens a submitted promise, so an open promise with a submission is one; the
    // view carries the verdict's reason only where it read the convoy's log.
    let rejected = match (seat, convoy.status.as_ref()) {
        (Some((vessel, role)), Some(status)) => flotilla_resources::convoy::promises::owned(status, vessel, role)
            .iter()
            .filter(|promise| promise.state == flotilla_resources::convoy::promises::PromiseState::Open)
            .filter_map(|promise| {
                let submission = promise.submissions.last()?;
                let why = submission.verdict.as_ref().filter(|verdict| !verdict.accepted).map(|verdict| verdict.why.clone());
                Some(serde_json::json!({ "id": promise.id, "quoted_id": shell_quote(&promise.id), "why": why }))
            })
            .collect(),
        _ => Vec::new(),
    };
    flotilla_agent::prompts::render(
        flotilla_agent::prompts::STALL_SUPERVISION,
        serde_json::json!({
            "seat": seat.map(|(vessel, role)| serde_json::json!({ "vessel": vessel, "role": role })),
            "quoted": seat.map(|(vessel, role)| serde_json::json!({
                "convoy": shell_quote(&convoy.metadata.name),
                "vessel": shell_quote(vessel),
                "role": shell_quote(role),
            })),
            "address": convoy_message_address(convoy),
            "convoy": convoy.metadata.name,
            "reason": condition.reason.map(|reason| reason.to_string()),
            "evidence": condition.evidence,
            "proposal": condition.proposed_disposition.map(|disposition| disposition.to_string()),
            "rejected": rejected,
        }),
    )
}

/// A supervisor's escalation of `condition` from `from`, with its `message` where one was given.
pub(super) fn stall_escalation_brief(
    convoy: &ResourceObject<Convoy>,
    condition: &StalledCondition,
    from: &str,
    message: Option<&str>,
) -> String {
    flotilla_agent::prompts::render(
        flotilla_agent::prompts::STALL_ESCALATION,
        serde_json::json!({ "from": from, "message": message, "supervision": stall_supervision_brief(convoy, condition) }),
    )
}

pub(super) const DEFAULT_IDLE_GRACE_SECONDS: u32 = 180;

/// How long after the last of `delivered` nudges the next is due: the initial grace is 1x, and the
/// intervals after delivered nudges are 1x, 2x, 4x, ...
fn nudge_backoff(grace_seconds: u32, delivered: usize) -> chrono::Duration {
    chrono::Duration::seconds(i64::from(grace_seconds.max(1)).saturating_mul(1_i64 << delivered.saturating_sub(1).min(20)))
}

/// The fleet role stall nudges are sent from.
const NUDGE_SENDER: &str = "nudge";

/// The turn source of the nudge sent after `nudges` others in its episode: with the episode, it
/// fixes the nudge's Message name.
fn nudge_source(nudges: usize) -> String {
    format!("stall-nudge-{}", nudges + 1)
}

/// How long a resumed crew's turn holds off supervision while its brief is unconfirmed.
const RESUMED_TURN_GRACE: chrono::Duration = chrono::Duration::minutes(2);

pub(super) fn nudge_policy<'a>(status: &'a ConvoyStatus, vessel: &str, role: &str) -> Option<&'a flotilla_resources::StallNudgePolicy> {
    status.workflow_snapshot.as_ref()?.stall_nudges.get(&format!("{vessel}/{role}"))
}

pub(super) fn idle_grace_seconds(status: &ConvoyStatus, vessel: &str, role: &str) -> u32 {
    nudge_policy(status, vessel, role).and_then(|policy| policy.idle_grace_seconds).unwrap_or(DEFAULT_IDLE_GRACE_SECONDS)
}

pub(super) fn is_conflict_probe(leaf: &Leaf) -> bool {
    leaf.field_path == ".mergeable" && leaf.operator == LeafOperator::Equal && leaf.literal == "conflicting"
}

pub(super) fn is_merged_settlement_probe(leaf: &Leaf) -> bool {
    matches!(leaf.address, LeafAddress::ChangeRequest { .. })
        && leaf.field_path == ".state"
        && leaf.operator == LeafOperator::Equal
        && leaf.literal == "merged"
}

/// The launch has not ended: its crews work, including while a vessel is interrupted.
pub(super) fn launch_underway(phase: ConvoyPhase) -> bool {
    matches!(phase, ConvoyPhase::Active | ConvoyPhase::Interrupted)
}

/// Whether `role`'s own session in work `vessel` stopped. Every seat of an interrupted vessel reads
/// Interrupted; the Vessel names the roles whose sessions stopped.
fn seat_interrupted(vessels: &BTreeMap<String, VesselRead>, vessel: &str, role: &str) -> bool {
    vessels.values().any(|read| read.work() == vessel && read.interrupted.contains_key(role))
}

/// Workflow-declared checks, review and merged settlement rules run during active crew work too,
/// including custom rules. Merged settlement also resumes stalled crews so they
/// can resolve remaining promises and claim completion; conflict probes retain
/// their active delivery behavior. A seat the judge stalls on its idleness is still at work: a
/// crew waiting on its checks idles until they settle, and its stall reads the seat Stalled, so
/// it keeps its turns (#4409). Only a stall the crew declared waits on its supervisor instead.
pub(super) fn is_active_change_request_probe(
    status: &ConvoyStatus,
    rule: &TurnDeliveryRule,
    leaf: &Leaf,
    forges: &[flotilla_resources::ForgeSpec],
) -> bool {
    // Promise rejection rows are armed for their owner while work remains
    // active. The submission and the leaf may spell one PR differently.
    let rejected = matches!(leaf.address, LeafAddress::ChangeRequest { .. }).then(|| leaf_address(&leaf.address, forges).ok()).flatten();
    let promise_rejection = leaf.field_path == ".state"
        && leaf.operator == LeafOperator::Equal
        && leaf.literal == "closed"
        && rejected.as_ref().is_some_and(|rejected| {
            flotilla_resources::promises::owned(status, &rule.to.vessel, &rule.to.role).iter().any(|promise| {
                !promise.state.terminal() && promise.submissions.last().is_some_and(|submission| submission.names(rejected, forges))
            })
        });
    let active_field = promise_rejection
        || is_conflict_probe(leaf)
        || is_merged_settlement_probe(leaf)
        || (matches!(leaf.address, LeafAddress::ChangeRequest { .. })
            && matches!(leaf.field_path.as_str(), ".checks" | ".review.actionable-at-head"));
    launch_underway(status.phase)
        && active_field
        && status.crew_work.get(&rule.to.vessel).and_then(|crew| crew.get(&rule.to.role)).is_some_and(|work| {
            work.finished_at.is_none()
                && (is_conflict_probe(leaf)
                    || ((promise_rejection || is_merged_settlement_probe(leaf)) && work.phase == CrewWorkPhase::Stalled)
                    || matches!(work.phase, CrewWorkPhase::Working | CrewWorkPhase::Interrupted)
                    || (work.phase == CrewWorkPhase::Stalled && judged_stall(status, &rule.to.vessel, &rule.to.role)))
        })
}

/// One judging tick's request snapshot of the watched kinds.
struct StallInputs {
    projects: Arc<flotilla_resources::ReadResourceList<flotilla_resources::Project>>,
    available_convoys: Arc<flotilla_resources::ReadResourceList<Convoy>>,
    sessions: Arc<Vec<TerminalRead>>,
    vessels: Vec<VesselRead>,
    observation_list: Arc<flotilla_resources::ReadResourceList<flotilla_resources::ChangeRequest>>,
    forges: Vec<flotilla_resources::ForgeSpec>,
    messages: Vec<flotilla_messaging::SeatMessage>,
    receivers: flotilla_messaging::MessageReceiverSnapshot,
    declarations: flotilla_store::CascadeDeclarations,
}

impl StallInputs {
    fn routes(&self) -> super::supervision::SupervisionRoutes<'_> {
        super::supervision::SupervisionRoutes { declarations: &self.declarations, receivers: &self.receivers }
    }
}

/// What every step of one judging pass reads, and where a convoy's judgement records what it
/// waits on.
#[derive(Clone, Copy)]
struct StallTick<'a> {
    namespace: &'a str,
    now: DateTime<Utc>,
    inputs: &'a StallInputs,
    progress_observations: &'a HashMap<&'a str, &'a ResourceObject<flotilla_resources::ChangeRequest>>,
    rows: &'a [LeafSubscriptionRow],
    waits: &'a std::sync::Mutex<Waits>,
    /// The sessions' readings held between passes, and those read in this one.
    readings: &'a std::sync::Mutex<HashMap<SessionKey, Option<AgentActivityView>>>,
    /// The convoy is judged for the first time since the judge began.
    first: bool,
}

impl StallTick<'_> {
    /// Judges again at `at`, an instant the judgement turns on, once it is later than now.
    fn due(&self, at: DateTime<Utc>) {
        if at > self.now {
            self.waits.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).due(at);
        }
    }

    /// Judges again at `at`, an instant `session`'s judgement turns on, reading it again then;
    /// the convoy's, for a seat with no session.
    fn seat_due(&self, session: Option<&CrewSession>, at: DateTime<Utc>) {
        match session.and_then(CrewSession::agent_session) {
            Some(key) => self.session_due(&key, at),
            None => self.due(at),
        }
    }

    fn session_due(&self, session: &SessionKey, at: DateTime<Utc>) {
        if at > self.now {
            self.waits.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).session_due(session, at);
        }
    }

    /// Judges again after a failed write or withdrawal.
    fn retry(&self) {
        self.due(self.now + RETRY_AFTER);
    }

    /// Judges again when home `origin`, silent now, is heard from.
    fn unheard(&self, origin: &str) {
        self.waits.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).unheard.insert(origin.to_owned());
    }
}

/// A convoy's crew sessions and vessels, by name.
type ConvoyChildren = (BTreeMap<String, CrewSession>, BTreeMap<String, VesselRead>);

/// A judged convoy's crew: its sessions and vessels, nudge obligations, and whether its phase
/// holds crew work.
struct ConvoyCrew {
    sessions: BTreeMap<String, CrewSession>,
    vessels: BTreeMap<String, VesselRead>,
    obligations: Vec<NudgeObligation>,
    holding: bool,
}

/// One subscription row's judgement.
enum RowJudgement {
    Able,
    Unable(String, StallEvidenceSource),
    /// The evidence cannot judge the row yet.
    Unknown,
}

impl From<Result<(), (String, StallEvidenceSource)>> for RowJudgement {
    fn from(judgement: Result<(), (String, StallEvidenceSource)>) -> Self {
        match judgement {
            Ok(()) => RowJudgement::Able,
            Err((evidence, source)) => RowJudgement::Unable(evidence, source),
        }
    }
}

/// What a change request observation shows a leaf on its field `field_path`.
struct ObservationJudgement {
    /// The field has a value.
    has_value: bool,
    /// It is merged: nothing observed later can change what the leaf waits on.
    final_settlement: bool,
    /// Until when it answers the row's demand: it goes stale then.
    fresh_until: Option<DateTime<Utc>>,
}

impl ObservationJudgement {
    fn fresh(&self, now: DateTime<Utc>) -> bool {
        self.final_settlement || self.fresh_until.is_some_and(|until| now < until)
    }
}

/// Judges `status`, a change request's observation, for a leaf on `field_path` whose row demands
/// freshness from `demand`; a value is current for `stale_after` from when it was last confirmed.
fn judge_change_request_observation(
    status: Option<&flotilla_resources::ChangeRequestStatus>,
    field_path: &str,
    demand: Option<DateTime<Utc>>,
    stale_after: chrono::Duration,
) -> ObservationJudgement {
    let has_value = status.is_some_and(|status| match field_path {
        ".state" => status.state.value.is_some(),
        ".ready" => status.state.value.is_some() && status.checks.value.is_some(),
        ".head-sha" => status.head_sha.value.is_some(),
        ".checks" => status.checks.value.is_some(),
        ".review.actionable-at-head" => status.review.actionable_at_head.value.is_some(),
        ".mergeable" => status.mergeable.value.is_some(),
        _ => false,
    });
    let final_settlement = status.is_some_and(|status| status.state.value == Some(flotilla_resources::ObservedChangeRequestState::Merged));
    let fresh_until = status.filter(|_| has_value).and_then(|status| {
        let at = match field_path {
            ".ready" => status.state.observed_at.min(status.checks.observed_at),
            ".head-sha" => status.head_sha.observed_at,
            ".checks" => status.checks.observed_at,
            ".review.actionable-at-head" => status.review.actionable_at_head.observed_at,
            ".mergeable" => status.mergeable.observed_at,
            _ => status.state.observed_at,
        };
        demand.is_none_or(|demand| at >= demand).then_some(at + stale_after)
    });
    ObservationJudgement { has_value, final_settlement, fresh_until }
}

/// A convoy's rows, judged together.
struct RowsVerdict<'a> {
    progress_changed: bool,
    /// Each unable row, with its evidence; only the controller's once a controller is unable.
    unable: Vec<(&'a LeafSubscriptionRow, String, StallEvidenceSource)>,
    able: bool,
    unknown: bool,
    /// A row other than a change request's observation is able or still to be judged: something
    /// besides the forge can move the convoy.
    moved_beyond_observation: bool,
    actionable_rows: usize,
}

/// What a stall is judged from: its leaves, the maker that cannot move them, and the evidence;
/// the unable row it came from, when one carried it.
struct StallCause<'a> {
    leaves: Vec<Leaf>,
    maker: LeafMaker,
    evidence: String,
    source: StallEvidenceSource,
    row: Option<&'a LeafSubscriptionRow>,
}

/// What each stall is judged from this tick, by the seat it is about; `None` for a convoy no row
/// moves. A crew's unable row declaring its stall is that stall's cause whatever other rows say
/// (#3893). A declaration with no row to carry it (no exit, nothing actionable) is its cause once
/// no maker is able or unjudged (`unmoved`): "I'm stuck" goes up the ladder either way. An
/// armed seat's unable row is a cause while nothing but the forge's observation can move the
/// convoy (`seats_stuck`). Every other unable row is a cause only while the convoy is `stuck`.
/// Of two rows about one seat, the crew's declaration outranks other evidence, else the first
/// stands.
#[allow(clippy::type_complexity)]
fn stall_causes<'a>(
    status: &ConvoyStatus,
    unable: Vec<(&'a LeafSubscriptionRow, String, StallEvidenceSource)>,
    holding: bool,
    unmoved: bool,
    stuck: bool,
    seats_stuck: bool,
) -> BTreeMap<Option<(String, String)>, Option<StallCause<'a>>> {
    let mut causes = BTreeMap::new();
    for (row, evidence, source) in unable {
        let crew = source == StallEvidenceSource::Crew;
        let seat_owes = seats_stuck && matches!(row.maker, LeafMaker::Actor { .. });
        if !(stuck || seat_owes || (holding && crew)) {
            continue;
        }
        let seat = owned_seat(flotilla_resources::leaves_seat(&row.leaves));
        let outranked = |held: &Option<StallCause<'_>>| held.as_ref().is_some_and(|held| crew && held.source != StallEvidenceSource::Crew);
        if causes.get(&seat).is_none_or(outranked) {
            let cause = StallCause { leaves: row.leaves.clone(), maker: row.maker.clone(), evidence, source, row: Some(row) };
            causes.insert(seat, Some(cause));
        }
    }
    for declared in
        status.stalls.iter().filter(|stalled| stalled.source == StallEvidenceSource::Crew && declared_seat_stalled(status, stalled))
    {
        let Some((vessel, role)) = declared.seat().filter(|_| unmoved) else { continue };
        causes.entry(owned_seat(Some((vessel, role)))).or_insert_with(|| {
            Some(StallCause {
                leaves: declared.leaves.clone(),
                maker: LeafMaker::Actor { vessel: vessel.to_owned(), role: role.to_owned() },
                evidence: declared.evidence.clone(),
                source: StallEvidenceSource::Crew,
                row: None,
            })
        });
    }
    if stuck && causes.is_empty() {
        causes.insert(None, None);
    }
    causes
}

impl ReconcilerWake {
    /// A crew session's AgentSession, named by the launch its view shows, at the home its record
    /// came from; none when it cannot be read, which judges nothing.
    fn agent_view(&self, tick: StallTick<'_>, session: &CrewSession) -> Option<AgentActivityView> {
        self.agent_view_at(tick, &session.agent_session()?)
    }

    /// The AgentSession `session`, as held since it last changed or came due, else read now.
    /// Another home's reading is judged again when it stops being current, or, once it has, when
    /// that home is heard from.
    fn agent_view_at(&self, tick: StallTick<'_>, session: &SessionKey) -> Option<AgentActivityView> {
        let (name, origin) = (session.0.as_str(), session.1.as_deref());
        let held = tick.readings.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(session).cloned();
        let view = match held {
            Some(view) => view,
            None => match self.subscriptions.inner.lifecycle_reads.agent_sessions().and_then(|reads| reads.read(name, origin)) {
                Ok(view) => {
                    tick.readings.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(session.clone(), view.clone());
                    view
                }
                // A failed read is not held: the next judgement reads it again.
                Err(error) => {
                    tracing::debug!(session = name, %error, "stall judgement has no AgentSession");
                    None
                }
            },
        };
        tick.waits.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).read.insert(session.clone());
        if let (Some(view), Some(origin)) = (&view, origin) {
            match view.stale_at {
                Some(stale_at) => tick.session_due(session, stale_at),
                None if !view.current => tick.unheard(origin),
                None => {}
            }
        }
        view
    }

    /// Withdraws records about the convoy or its roles once none of `stalls` names that subject;
    /// a failed withdrawal is judged again after a while.
    async fn end_settled_stalls(&self, tick: StallTick<'_>, convoy: &ResourceObject<Convoy>, status: &ConvoyStatus, stalls: &Stalls) {
        let StallTick { namespace, .. } = tick;
        let primitives = self.subscriptions.message_primitives();
        let project = convoy.spec.project_ref.as_str();
        let address = |vessel: &str, role: &str| crew_role_address(project, &convoy.metadata.name, vessel, role);
        let stalled = stalls
            .iter()
            .filter(|condition| condition.rung != StallRung::Operator)
            .map(|condition| stall_subject(convoy, condition))
            .collect::<Vec<_>>();
        let seats = status
            .crew_work
            .iter()
            .flat_map(|(vessel, roles)| roles.keys().map(|role| address(vessel, role)))
            .chain(std::iter::once(convoy_stall_subject(project, &convoy.metadata.name)))
            .filter(|seat| !stalled.contains(seat))
            .collect::<Vec<_>>();
        match primitives.end_stalls(namespace, &seats, &stalled, "the seat's stall ended").await {
            Ok(ended) if !ended.is_empty() => tracing::debug!(namespace, convoy = %convoy.metadata.name, ?ended, "stall records ended"),
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(namespace, convoy = %convoy.metadata.name, %error, "ending settled stall records failed");
                tick.retry();
            }
        }
    }

    /// Judge locally authored convoys using the caller's current row snapshot.
    /// Obsolete, removed, or replica-only snapshots are skipped; the caller's
    /// convoy-watch handler must refresh the map and rebuild its rows.
    pub(super) async fn judge_stalls(&self, namespace: &str, convoys: &HashMap<String, impl ConvoyRead>) -> Result<(), String> {
        self.judge_stalls_at(namespace, convoys, self.subscriptions.inner.clock.now()).await
    }

    /// Judges every convoy of `convoys` at `now`, reading each one's seats' messages.
    pub(super) async fn judge_stalls_at(
        &self,
        namespace: &str,
        convoys: &HashMap<String, impl ConvoyRead>,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        self.judge_scheduled(namespace, convoys, now, &mut StallSchedule::default()).await
    }

    /// Judges the convoys of `convoys` that `schedule` holds changed or due at `now`, recording
    /// when each is next due. Each convoy is judged in named steps, each run off its caller's
    /// frame: a debug build's poll frame holds every local of its function, and turn delivery
    /// routes deep (#3108).
    pub(super) async fn judge_scheduled(
        &self,
        namespace: &str,
        convoys: &HashMap<String, impl ConvoyRead>,
        now: DateTime<Utc>,
        schedule: &mut StallSchedule,
    ) -> Result<(), String> {
        let held = convoys
            .iter()
            .map(|(name, convoy)| (name, convoy.convoy().status.as_ref().is_some_and(|status| status.phase.is_terminal())))
            .collect();
        let pass = schedule.take(&held, now);
        if pass.is_empty() {
            return Ok(());
        }
        let primitives = self.subscriptions.message_primitives();
        if let Some(wait) = primitives.delivery_wait(namespace).await? {
            // The designation's change judges them.
            tracing::debug!(namespace, %wait, "stall judging waits");
            schedule.put_back(pass);
            return Ok(());
        }
        let inputs = off_frame(|| self.read_stall_inputs(namespace, convoys, &pass, schedule)).await?;
        let available_convoys = &inputs.available_convoys;
        let rows = self.subscriptions.rows().await;
        self.subscriptions.inner.supervisor_context.lock().await.retain(|(ns, name, _), _| ns != namespace || convoys.contains_key(name));
        let current_versions = available_convoys
            .items
            .iter()
            .filter(|current| current.provenance == flotilla_resources::ResourceProvenance::Local)
            .map(|current| (&current.object.metadata.name, &current.object.metadata.resource_version))
            .collect::<HashMap<_, _>>();
        self.subscriptions
            .inner
            .pending_launches
            .lock()
            .await
            .convoys
            .retain(|(ns, name), _| ns != namespace || convoys.contains_key(name));
        let progress_observations = freshest_change_request_refs(&inputs.observation_list.items);
        // The namespace's own steps wait here: a retry after one fails.
        let namespace_waits = std::sync::Mutex::new(Waits::default());
        let readings = std::sync::Mutex::new(schedule.take_readings());
        let tick = StallTick {
            namespace,
            now,
            inputs: &inputs,
            progress_observations: &progress_observations,
            rows: &rows,
            waits: &namespace_waits,
            readings: &readings,
            first: false,
        };
        let reseeded = self.reseed_operator_stalls(tick, convoys).await;
        // A launch no longer judged here has ended: its seat holds no stall.
        let gone: Vec<_> = (self.subscriptions.inner.operator_told.lock().await.seats.keys())
            .filter(|(ns, name)| ns == namespace && !convoys.contains_key(name))
            .map(|(_, name)| name.clone())
            .collect();
        for name in gone {
            self.settle_operator_attention(tick, &name, &Stalls::default()).await;
        }
        for convoy in convoys.values().map(ConvoyRead::convoy).filter(|convoy| pass.judged.contains(&convoy.metadata.name)) {
            // A stall noted again from its attention is judged from the snapshot its note
            // changes.
            if reseeded.contains(&convoy.metadata.name) {
                continue;
            }
            // Rows belong to the caller's convoy revision. A judge tick can win
            // the select before its convoy-watch wake; do not publish a new
            // episode from that stale revision. The watch will rebuild the rows.
            // Only the authority judges stalls: a removed local record or a
            // replica-only copy must not be actuated from an old caller map.
            let current_version = current_versions.get(&convoy.metadata.name).copied();
            if current_version != Some(&convoy.metadata.resource_version) {
                tracing::debug!(
                    namespace,
                    convoy = %convoy.metadata.name,
                    snapshot_version = %convoy.metadata.resource_version,
                    ?current_version,
                    "skipping obsolete or non-local stall snapshot"
                );
                continue;
            }
            // Whether its crew holds an undelivered turn or a question is not known (#5339).
            let seats: Vec<String> = flotilla_resources::convoy_crew_seats(convoy).into_iter().collect();
            let unread =
                self.subscriptions.message_primitives().unread_seats(namespace, &seats).await.map_err(|error| error.to_string())?;
            if let Some((seat, reason)) = unread.first_key_value() {
                tracing::debug!(convoy = %convoy.metadata.name, %seat, %reason, "its stalls are not judged while a message to its crew does not read");
                continue;
            }
            // Nor whether a crew whose vessel or session does not read is at work.
            let crew = flotilla_resources::unreadable::crew_of(self.subscriptions.inner.lifecycle_reads.as_ref(), &convoy.metadata.name)?;
            if let Some(unread) = crew {
                tracing::debug!(convoy = %convoy.metadata.name, %unread, "its stalls are not judged while its crew does not read");
                continue;
            }
            let waits = std::sync::Mutex::new(Waits::default());
            let first = pass.first.contains(&convoy.metadata.name);
            if let Err(error) = self.judge_convoy_stall(StallTick { waits: &waits, first, ..tick }, convoy).await {
                // Refused for a checkout or an environment of its own that does not read: that
                // record's next entry judges it again, and the others are judged now.
                let reads = self.subscriptions.inner.lifecycle_reads.as_ref();
                let sets = [RecordSet::Checkouts, RecordSet::Clones, RecordSet::Environments];
                if refused_by(reads, &record_codes(reads, &sets), &error).is_none() {
                    return Err(error);
                }
                tracing::debug!(convoy = %convoy.metadata.name, %error, "its stalls are not judged while a record of its own does not read");
                continue;
            }
            schedule.waits(&convoy.metadata.name, waits.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner()));
        }
        self.tell_starters(namespace, now, convoys, available_convoys, &namespace_waits).await;
        schedule.namespace_waits(namespace_waits.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner()));
        schedule.hold_readings(readings.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner()));
        Ok(())
    }

    /// The judged convoys' seats' messages: those `schedule` holds, read again for each seat
    /// whose messages changed, or whose named turns differ from the last read's.
    async fn seat_messages(
        &self,
        namespace: &str,
        convoys: &HashMap<String, impl ConvoyRead>,
        pass: &Pass,
        schedule: &mut StallSchedule,
    ) -> Result<Vec<flotilla_messaging::SeatMessage>, String> {
        // The judge reads only the messages to the convoys' crew members, and the turns their
        // statuses name, each held by the seat it went to.
        let mut unread: Vec<(String, bool, Vec<String>)> = Vec::new();
        for convoy in pass.judged.iter().filter_map(|name| convoys.get(name)).map(ConvoyRead::convoy) {
            // Each seat, whether it is a crew member's, and the turns named to it.
            let mut seats: BTreeMap<String, (bool, Vec<String>)> =
                flotilla_resources::convoy_crew_seats(convoy).into_iter().map(|seat| (seat, (true, Vec::new()))).collect();
            for (seat, record) in flotilla_resources::convoy_seat_turns(convoy) {
                seats.entry(seat).or_default().1.push(record);
            }
            for (_, turns) in seats.values_mut() {
                turns.sort();
            }
            // A seat's inbox is read whole, as the seats it holds share it: they are read again
            // together.
            let inbox = |seat: &str| flotilla_resources::convoy::engine::role_inbox(seat).ok();
            let stale: HashSet<_> =
                seats.iter().filter(|(seat, (_, turns))| schedule.unread(seat, turns)).map(|(seat, _)| inbox(seat)).collect();
            schedule.seats(&convoy.metadata.name, seats.keys().cloned().collect());
            unread.extend(
                seats.into_iter().filter(|(seat, _)| stale.contains(&inbox(seat))).map(|(seat, (crew, turns))| (seat, crew, turns)),
            );
        }
        let receivers: Vec<String> = unread.iter().filter(|(_, crew, _)| *crew).map(|(seat, ..)| seat.clone()).collect();
        let named: Vec<(String, String)> =
            unread.iter().flat_map(|(seat, _, turns)| turns.iter().map(|record| (seat.clone(), record.clone()))).collect();
        let mut read: HashMap<String, Vec<_>> = HashMap::new();
        if !receivers.is_empty() || !named.is_empty() {
            let primitives = self.subscriptions.message_primitives();
            for message in primitives.seat_standings(namespace, &receivers, &named).await.map_err(|error| error.to_string())? {
                read.entry(message.seat.clone()).or_default().push(message);
            }
        }
        for (seat, _, turns) in unread {
            let messages = read.remove(&seat).unwrap_or_default();
            schedule.read(&seat, turns, messages);
        }
        Ok(schedule.standings(pass.judged.iter()))
    }

    /// One pass's request snapshot of the watched kinds, after reconciling charter notifications
    /// against it when the pass is to.
    async fn read_stall_inputs(
        &self,
        namespace: &str,
        convoys: &HashMap<String, impl ConvoyRead>,
        pass: &Pass,
        schedule: &mut StallSchedule,
    ) -> Result<StallInputs, String> {
        let cell = self.views(namespace).await?;
        let views = cell.get().expect("initialized views");
        let mut snapshot = flotilla_store::ViewSnapshot::new(Some(self.subscriptions.inner.reads.home.clone()));
        let projects = views.projects.snapshot(namespace, &mut snapshot).await.map_err(|error| error.to_string())?;
        let available_convoys = views.convoys.snapshot(namespace, &mut snapshot).await.map_err(|error| error.to_string())?;
        let sessions = Arc::new(terminal_reads::listed(self.subscriptions.inner.lifecycle_reads.as_ref())?);
        let vessels = vessel_reads::listed(self.subscriptions.inner.lifecycle_reads.as_ref())?;
        let observation_list = views.change_requests.shared_list().await.map_err(|error| error.to_string())?;
        let forges =
            views.forges.definitions().await.map_err(|error| error.to_string())?.into_iter().map(|forge| forge.spec).collect::<Vec<_>>();
        let messages = self.seat_messages(namespace, convoys, pass, schedule).await?;
        // The cascade reads come from the same request snapshot of the watched kinds.
        views.defaults.insert_snapshot(namespace, &mut snapshot).await.map_err(|error| error.to_string())?;
        views.fleet.insert_snapshot(namespace, &mut snapshot).await.map_err(|error| error.to_string())?;
        let cascade = flotilla_store::CascadeCatalog {
            projects: snapshot.listed::<flotilla_resources::Project>(),
            designations: snapshot.keyed::<flotilla_resources::FleetDesignation>(),
            crew_defaults: snapshot.listed::<flotilla_resources::CrewDefaults>(),
        };
        let receivers =
            flotilla_messaging::MessageReceiverSnapshot::from_shared_observations(available_convoys.clone(), Arc::clone(&sessions));
        // Charter notifications follow the projects, the receivers and the designation.
        if pass.charter {
            let notices = self.subscriptions.message_primitives().charter_notices(namespace);
            flotilla_messaging::reconcile_charter_notifications_with_receivers(
                notices.as_ref(),
                self.subscriptions.inner.charter_brief_renderer.as_ref(),
                &cascade.sources(),
                &receivers,
                &projects,
            )
            .await
            .map_err(|error| error.to_string())?;
        }
        let declarations = flotilla_store::CascadeDeclarations::load(&cascade, namespace).await.map_err(|error| error.to_string())?;
        Ok(StallInputs { projects, available_convoys, sessions, vessels, observation_list, forges, messages, receivers, declarations })
    }

    /// Judges one locally authored convoy and writes its stall status.
    async fn judge_convoy_stall(&self, tick: StallTick<'_>, convoy: &ResourceObject<Convoy>) -> Result<(), String> {
        let projects = &tick.inputs.projects;
        let Some(status) = &convoy.status else { return Ok(()) };
        // A new turn or the launch's end may have closed a told stall since it was last judged.
        self.settle_operator_attention(tick, &convoy.metadata.name, &status.stalls).await;
        let Some(crew) = self.observe_convoy_crew(tick, convoy, status).await? else { return Ok(()) };
        let ConvoyCrew { sessions: selected_sessions, vessels: selected_vessels, mut obligations, holding } = crew;
        if holding {
            self.judge_suspensions(tick, convoy, &selected_sessions, &selected_vessels).await;
        }
        let verdict = self.judge_convoy_rows(tick, convoy, status, &selected_sessions, &selected_vessels, &mut obligations).await?;
        let RowsVerdict { progress_changed, unable, able, unknown, moved_beyond_observation, actionable_rows } = verdict;
        // Nothing can move the convoy: no maker is able, and none is still to be judged.
        let unmoved = holding && !able && !unknown;
        let stuck = unmoved && (!launch_underway(status.phase) || actionable_rows > 0);
        // Nothing but the forge can move it. An armed seat owes work (a turn delivered after its
        // submissions, an open promise); that the forge could still merge or close its PR does
        // not answer it (GitHub run GH-3).
        let seats_stuck = holding && !moved_beyond_observation && (!launch_underway(status.phase) || actionable_rows > 0);
        let mut next = Stalls::default();
        for (seat, cause) in stall_causes(status, unable, holding, unmoved, stuck, seats_stuck) {
            let seat = seat.as_ref().map(|(work, role)| (work.as_str(), role.as_str()));
            let held = status.stalls.about(seat);
            // A consumed ladder stays consumed until the crew makes progress.
            if let Some(held) = held.filter(|held| held.supervision_exhausted && !progress_changed && launch_underway(status.phase)) {
                next.set(held.clone());
                continue;
            }
            let policy =
                super::supervision::supervision_policy(tick.inputs.routes(), convoy, &projects.items, held.and_then(|held| held.seat()))?;
            let condition =
                self.next_stall_condition(tick, convoy, status, &selected_sessions, &mut obligations, cause, held, &policy).await?;
            next.set(condition);
        }
        // A held stall judged from nothing this tick stays while something still holds it; another
        // seat's stall never replaces it.
        for held in &status.stalls {
            // The Convoy controller owns a capacity wait: it sets and
            // clears it as the host's slots change (#4038).
            let kept = next.about(held.seat()).is_none()
                && (held.cause == Some(flotilla_resources::StallCause::Capacity)
                    || (launch_underway(status.phase)
                        && actionable_rows > 0
                        && (held.supervisor.is_some()
                            || (held.rung == StallRung::Operator
                                && held.source == StallEvidenceSource::Crew
                                && declared_seat_stalled(status, held)))));
            if kept {
                next.set(held.clone());
            }
        }
        self.write_stall_status(tick, convoy, status, obligations, next).await
    }

    /// Suspends each seat's vessel its crew has left idle waiting for a delivery, and resumes one
    /// a message waits on.
    async fn judge_suspensions(
        &self,
        tick: StallTick<'_>,
        convoy: &ResourceObject<Convoy>,
        sessions: &BTreeMap<String, CrewSession>,
        vessels: &BTreeMap<String, VesselRead>,
    ) {
        for crew in sessions.values() {
            // What a suspension frees and a delivery wakes is a terminal's: a feeder's vessel stays up.
            let Some(session) = crew.terminal() else { continue };
            let (Some(work), role) = (session.work(), session.role()) else { continue };
            let Some(vessel) = super::suspension::seat_vessel(vessels, work) else { continue };
            let receiver = crew_role_address(&convoy.spec.project_ref, &convoy.metadata.name, work, role);
            let message_waiting = tick.inputs.messages.iter().any(|message| message.seat == receiver && message.phase.is_waiting());
            let agent = self.agent_view(tick, crew);
            let seat = super::suspension::Seat { session, vessel, agent: agent.as_ref(), message_waiting };
            if let Some(at) = self.subscriptions.judge_suspension(tick.namespace, tick.now, seat).await {
                tick.seat_due(Some(crew), at);
            }
        }
    }

    /// The convoy's crew sessions and vessels, with its turn-hook health and a working stall
    /// source observed; none once the convoy has nothing left to judge. It runs for every judged
    /// convoy, so its steps are awaited in place rather than boxed.
    async fn observe_convoy_crew(
        &self,
        tick: StallTick<'_>,
        convoy: &ResourceObject<Convoy>,
        status: &ConvoyStatus,
    ) -> Result<Option<ConvoyCrew>, String> {
        let (selected_sessions, selected_vessels) = self.observe_crew_progress(tick, convoy).await?;
        let mut obligations = status.nudge_obligations.clone();
        let holding = launch_underway(status.phase) || status.phase == ConvoyPhase::Landing;
        if holding {
            self.observe_turn_hook_health(tick, convoy, status, &selected_sessions).await?;
        }
        if self.clear_working_source_stall(tick, convoy, status, &selected_sessions, &mut obligations).await? {
            return Ok(None);
        }
        // An ended launch's records are settled on the change that ended it; it is judged on
        // nothing else.
        if !holding && status.stalls.is_empty() {
            self.end_settled_stalls(tick, convoy, status, &Stalls::default()).await;
            return Ok(None);
        }
        Ok(Some(ConvoyCrew { sessions: selected_sessions, vessels: selected_vessels, obligations, holding }))
    }

    /// The convoy's crew sessions and vessels, after observing its queued turns and launch
    /// progress.
    async fn observe_crew_progress(&self, tick: StallTick<'_>, convoy: &ResourceObject<Convoy>) -> Result<ConvoyChildren, String> {
        let StallTick { namespace, now, .. } = tick;
        let messages = &tick.inputs.messages;
        let selected_sessions = terminal_reads::crew(convoy, tick.inputs.sessions.iter());
        self.observe_queued_turns_from_messages(namespace, convoy, &selected_sessions, messages, now).await?;
        let selected_vessels = vessel_reads::crewed(convoy, &tick.inputs.vessels);
        self.observe_launch_progress(tick, convoy, &selected_vessels, &selected_sessions).await?;
        let mut crew: BTreeMap<String, CrewSession> =
            selected_sessions.into_iter().map(|(name, session)| (name, CrewSession::from(session))).collect();
        let workflow = convoy.status.as_ref().and_then(|status| status.workflow_snapshot.as_ref());
        for requirement in workflow.into_iter().flat_map(|workflow| &workflow.vessels) {
            if requirement.crew.iter().any(|member| matches!(feeder_choice(member), Ok(Some(_)))) {
                for vessel in selected_vessels.values().filter(|vessel| vessel.work() == requirement.name) {
                    let fed = self.feeders_of(&vessel.launch).await?;
                    crew.extend(fed.into_iter().map(|feeder| (feeder.name().to_owned(), feeder)));
                }
            }
        }
        Ok((crew, selected_vessels))
    }

    /// The feeders of vessel launch `vessel`'s crew.
    async fn feeders_of(&self, vessel: &flotilla_resources::vessel_records::VesselRecord) -> Result<Vec<CrewSession>, String> {
        let (reads, vessel) = (Arc::clone(&self.subscriptions.inner.lifecycle_reads), vessel.clone());
        // A store read: off the async workers.
        tokio::task::spawn_blocking(carry(move || crew_sessions::feeders_of(reads.as_ref(), &vessel)))
            .await
            .map_err(|error| format!("feeders: {error}"))?
    }

    /// Records which crew sessions lack a turn hook, skipping no-op writes.
    async fn observe_turn_hook_health(
        &self,
        tick: StallTick<'_>,
        convoy: &ResourceObject<Convoy>,
        status: &ConvoyStatus,
        selected_sessions: &BTreeMap<String, CrewSession>,
    ) -> Result<(), String> {
        let StallTick { namespace, now, .. } = tick;
        let reads = &self.subscriptions.inner.reads;
        let mut missing_hooks = Vec::new();
        for crew in selected_sessions.values() {
            // A feeder runs no hooks: its thread says what they would.
            let Some(session) = crew.terminal() else { continue };
            let agent = self.agent_view(tick, crew);
            if let Some(deadline) = missing_turn_hook_deadline(session, agent.as_ref()) {
                tick.seat_due(Some(crew), deadline);
            }
            missing_hooks.extend(missing_turn_hook(session, agent.as_ref(), now));
        }
        missing_hooks.sort();
        let reason = (!missing_hooks.is_empty()).then(|| missing_hooks.join("\n"));
        let prior = status.attention.as_ref().filter(|attention| attention.source == ConvoyAttention::MISSING_TURN_HOOK_SOURCE);
        // Skip no-op writes here; the patch repeats the source guard after
        // an optimistic retry so concurrent settlement attention stays intact.
        if status.attention.as_ref().is_none_or(|attention| attention.source == ConvoyAttention::MISSING_TURN_HOOK_SOURCE)
            && prior.map(|attention| &attention.reason) != reason.as_ref()
        {
            flotilla_store::note_convoy(
                &self.subscriptions.inner.convoy_engine,
                &*reads.convoys,
                namespace,
                &convoy.metadata.name,
                &flotilla_resources::ConvoyStatusPatch::ObserveTurnHookHealth { reason, observed_at: now },
            )
            .await
            .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    /// Clears each supervised stall whose source crew is working again; true once any is cleared.
    async fn clear_working_source_stall(
        &self,
        tick: StallTick<'_>,
        convoy: &ResourceObject<Convoy>,
        status: &ConvoyStatus,
        selected_sessions: &BTreeMap<String, CrewSession>,
        obligations: &mut Vec<NudgeObligation>,
    ) -> Result<bool, String> {
        let StallTick { namespace, now, .. } = tick;
        let reads = &self.subscriptions.inner.reads;
        let working = status
            .stalls
            .iter()
            .filter(|stalled| stalled.supervisor.is_some() && stalled.source != StallEvidenceSource::Crew)
            .filter_map(stalled_source_actor)
            .filter(|(vessel, role)| {
                selected_sessions.values().any(|session| {
                    session.seats(vessel, role)
                        && self.agent_view(tick, session).is_some_and(|agent| actor_is_working(&agent, obligations, vessel, role, now))
                })
            })
            .collect::<Vec<_>>();
        if working.is_empty() {
            return Ok(false);
        }
        if status.nudge_obligations != *obligations {
            flotilla_store::note_convoy(
                &self.subscriptions.inner.convoy_engine,
                &*reads.convoys,
                namespace,
                &convoy.metadata.name,
                &flotilla_resources::ConvoyStatusPatch::SetNudgeObligations { obligations: std::mem::take(obligations) },
            )
            .await
            .map_err(|error| error.to_string())?;
        }
        for seat in &working {
            flotilla_store::note_convoy(
                &self.subscriptions.inner.convoy_engine,
                &*reads.convoys,
                namespace,
                &convoy.metadata.name,
                &flotilla_resources::ConvoyStatusPatch::EndStall { seat: owned_seat(Some(*seat)) },
            )
            .await
            .map_err(|error| error.to_string())?;
        }
        let mut remaining = status.stalls.clone();
        remaining.retain(|stalled| stalled.seat().is_none_or(|seat| !working.contains(&seat)));
        self.end_settled_stalls(tick, convoy, status, &remaining).await;
        Ok(true)
    }

    /// Judges the convoy's subscription rows: whether any maker is able, unable or unknown.
    async fn judge_convoy_rows<'a>(
        &self,
        tick: StallTick<'a>,
        convoy: &ResourceObject<Convoy>,
        status: &ConvoyStatus,
        selected_sessions: &BTreeMap<String, CrewSession>,
        selected_vessels: &BTreeMap<String, VesselRead>,
        obligations: &mut Vec<NudgeObligation>,
    ) -> Result<RowsVerdict<'a>, String> {
        let StallTick { namespace, now, rows, .. } = tick;
        // The checkouts held for the convoy, read from the engine once a stall's progress needs them.
        let mut selected_checkouts: Option<BTreeMap<String, flotilla_resources::checkout_records::CheckoutRecord>> = None;
        let convoy_rows = rows.iter().filter(|row| {
                row.namespace == namespace
                    && (!launch_underway(status.phase) || !matches!(row.watcher, LeafWatcher::TurnDelivery { .. }))
                    && matches!(&row.watcher, LeafWatcher::ReconcilerWake { convoy: name } | LeafWatcher::TurnDelivery { convoy: name, .. } if name == &convoy.metadata.name)
            }).collect::<Vec<_>>();
        obligations.retain(|obligation| match &obligation.maker {
            LeafMaker::Actor { vessel, role } => {
                !status.phase.is_terminal()
                    && !status.crew_work.get(vessel).and_then(|crew| crew.get(role)).is_some_and(|work| work.phase == CrewWorkPhase::Done)
            }
            _ => false,
        });
        let mut progress_changed = false;
        let mut unable = Vec::new();
        let mut able = false;
        let mut unknown = false;
        let mut moved_beyond_observation = false;
        let mut actionable_rows = 0;
        let settlement_satisfied = convoy_rows.iter().any(|row| {
            matches!(&row.maker,
                LeafMaker::Controller { resource_kind, .. } if resource_kind == "Convoy")
        });
        for row in convoy_rows {
            // Once settlement is satisfied only the controller can write Landed.
            // The observer and actor rows no longer describe outstanding work.
            if settlement_satisfied && !matches!(row.maker, LeafMaker::Controller { .. }) {
                continue;
            }
            if row.leaves.iter().any(|leaf| {
                let LeafAddress::Work { work, .. } = &leaf.address else { return false };
                let Some(role) = leaf.field_path.strip_prefix(".crew.").and_then(|field| field.strip_suffix(".phase")) else {
                    return false;
                };
                status.crew_work.get(work).and_then(|crew| crew.get(role)).is_some_and(|state| {
                    state.phase == CrewWorkPhase::Done && leaf.operator == LeafOperator::Equal && leaf.literal == "Done"
                })
            }) {
                continue;
            }
            // A seat whose own session stopped is interrupted, not stalled: its relaunch is its
            // path. Live seats of the same launch are still judged.
            if let LeafMaker::Actor { vessel, role } = &row.maker {
                if seat_interrupted(selected_vessels, vessel, role) {
                    continue;
                }
            }
            actionable_rows += 1;
            let judgement = match &row.maker {
                LeafMaker::Actor { vessel, role } => {
                    self.judge_actor_row(
                        tick,
                        convoy,
                        status,
                        selected_sessions,
                        selected_vessels,
                        obligations,
                        &mut selected_checkouts,
                        &mut progress_changed,
                        row,
                        vessel,
                        role,
                    )
                    .await?
                }
                LeafMaker::Supervisor { convoy: supervisor_convoy, vessel, role } => {
                    self.judge_supervisor_row(tick, row, supervisor_convoy, vessel, role).await
                }
                LeafMaker::Observed { .. } => self.judge_observed_row(tick, row).await,
                LeafMaker::Controller { resource_kind, retry, ceiling, .. } => {
                    // The convoy runner passes each convoy it is woken for and tries a failed pass
                    // again on its backoff: nothing it holds says it stopped.
                    let reason = if resource_kind == "Convoy" {
                        None
                    } else {
                        if let Some(due) = retry.stall_due(*ceiling) {
                            tick.due(due);
                        }
                        retry.stall_reason(now, *ceiling)
                    };
                    match reason {
                        Some(reason) => RowJudgement::Unable(reason, StallEvidenceSource::LeafEngine),
                        None => RowJudgement::Able,
                    }
                }
            };
            let observation = matches!(row.maker, LeafMaker::Observed { .. });
            match judgement {
                RowJudgement::Unknown => {
                    unknown = true;
                    moved_beyond_observation |= !observation;
                    continue;
                }
                RowJudgement::Able => {
                    able = true;
                    moved_beyond_observation |= !observation;
                    continue;
                }
                RowJudgement::Unable(evidence, source) => {
                    if matches!(row.maker, LeafMaker::Controller { .. }) {
                        unable = vec![(row, evidence, source)];
                        able = false;
                        break;
                    }
                    unable.push((row, evidence, source));
                }
            };
        }
        Ok(RowsVerdict { progress_changed, unable, able, unknown, moved_beyond_observation, actionable_rows })
    }

    /// Judges an actor row from its crew session, recording its progress on its obligation.
    #[allow(clippy::too_many_arguments)]
    async fn judge_actor_row(
        &self,
        tick: StallTick<'_>,
        convoy: &ResourceObject<Convoy>,
        status: &ConvoyStatus,
        selected_sessions: &BTreeMap<String, CrewSession>,
        selected_vessels: &BTreeMap<String, VesselRead>,
        obligations: &mut Vec<NudgeObligation>,
        selected_checkouts: &mut Option<BTreeMap<String, flotilla_resources::checkout_records::CheckoutRecord>>,
        progress_changed: &mut bool,
        row: &LeafSubscriptionRow,
        vessel: &str,
        role: &str,
    ) -> Result<RowJudgement, String> {
        let StallTick { now, progress_observations, .. } = tick;
        let messages = &tick.inputs.messages;
        let judgement: Result<(), (String, StallEvidenceSource)> = {
            let session = selected_sessions.values().find(|session| session.seats(vessel, role));
            let index = obligations.iter().position(|obligation| obligation.maker == row.maker && obligation.leaves == row.leaves);
            let obligation = if let Some(index) = index {
                &mut obligations[index]
            } else {
                let history = status
                    .stalls
                    .iter()
                    .find(|stall| stall.maker.as_ref() == Some(&row.maker) && stall.leaves == row.leaves)
                    .map_or_else(Vec::new, |stall| stall.nudge_history.clone());
                obligations.push(NudgeObligation::builder().maker(row.maker.clone()).leaves(row.leaves.clone()).history(history).build());
                obligations.last_mut().expect("inserted obligation")
            };
            // Only observed revisions reset a budget. Missing/unknown
            // records and routine refresh timestamps are not progress.
            let checkout_refs = selected_vessels
                .values()
                .filter(|read| read.work() == vessel)
                .flat_map(|read| read.checkouts.values())
                .collect::<HashSet<_>>();
            let mut progress = BTreeMap::new();
            if selected_checkouts.is_none() {
                let held = match flotilla_resources::convoy::engine::checkout_holder(convoy) {
                    Some(holder) => {
                        let reads = Arc::clone(&self.subscriptions.inner.lifecycle_reads);
                        tokio::task::spawn_blocking(carry(move || reads.checkouts()?.held(&holder)))
                            .await
                            .map_err(|error| format!("held checkouts: {error}"))??
                    }
                    None => Vec::new(),
                };
                *selected_checkouts = Some(flotilla_resources::checkout_records::latest_launches(held));
            }
            for checkout in selected_checkouts.iter().flat_map(BTreeMap::values) {
                let name = checkout.checkout_name();
                if !checkout_refs.contains(&name.to_owned()) {
                    continue;
                }
                let Some(inspection) = checkout.inspection() else { continue };
                if let Some(commit) = &inspection.head_revision {
                    progress.insert(format!("checkout/{name}"), commit.clone());
                }
                if let Some(digest) = &inspection.remote_digest {
                    let reference = flotilla_resources::checkout_integration::remote_ref_for_branch(checkout.branch());
                    progress.insert(format!("push/{name}/{reference}"), digest.clone());
                }
            }
            for subject in flotilla_resources::active_change_request_subjects(convoy) {
                for object in progress_observations.values() {
                    if object.spec.service == subject.source.service
                        && object.spec.scope == subject.source.scope
                        && object.spec.number.to_string() == subject.id
                    {
                        if let Some(head) = object.status.as_ref().and_then(|status| status.head_sha.value.as_ref()) {
                            progress.insert(format!("cr/{}", object.metadata.name), head.clone());
                        }
                    }
                }
            }
            let changed = progress.iter().any(|(key, value)| obligation.progress.get(key).is_some_and(|prior| prior != value));
            if changed {
                // Observed progress restarts the quiet clock, as a delivered message does, until
                // the agent next goes idle.
                obligation.history.clear();
                obligation.reply_after = Some(now);
                *progress_changed = true;
            }
            obligation.progress.extend(progress);
            let receiver_address = crew_role_address(&convoy.spec.project_ref, &convoy.metadata.name, vessel, role);
            let current_message = latest_admitted(messages.iter().filter(|message| {
                message.seat == receiver_address && (!message.phase.is_terminal() || message.phase.has_delivery_evidence())
            }));
            let message_id = current_message.map(|message| message.name.clone());
            let delivered_id = messages
                .iter()
                .filter(|message| message.seat == receiver_address && message.phase.has_delivery_evidence())
                .max_by_key(|message| message.delivered_at)
                .map(|message| message.name.clone());
            if message_id != obligation.message_id || delivered_id != obligation.delivered_message_id {
                if message_id.is_some() || delivered_id.is_some() {
                    obligation.reply_after = Some(now);
                }
                obligation.message_id = message_id.clone();
                obligation.delivered_message_id = delivered_id;
            }
            let agent = session.and_then(|session| self.agent_view(tick, session));
            let pending_message = messages.iter().any(|message| message.seat == receiver_address && message.phase.is_waiting());
            // The agent's own record says when it went idle (#3108). A delivered message's reply
            // is consumed once the agent goes idle after it; until then the quiet clock counts
            // from the delivery.
            let idle_since = agent
                .as_ref()
                .filter(|agent| matches!(agent.live_activity(), Some(AgentActivity::Idle | AgentActivity::Interrupted)))
                .and_then(|agent| agent.reading.activity_since);
            if obligation.reply_after.is_some_and(|after| idle_since.is_some_and(|since| since > after)) && !pending_message {
                obligation.reply_after = None;
            }
            let quiet_since = agent.as_ref().and_then(AgentActivityView::quiet_since).map(|quiet| match obligation.reply_after {
                Some(after) => quiet.max(after),
                None => quiet,
            });
            if let Some(deadline) = agent.as_ref().and_then(|agent| turn_inactivity_deadline(agent, obligation)) {
                tick.seat_due(session, deadline);
            }
            let turn_inactivity = agent.as_ref().and_then(|agent| turn_inactivity_reason(agent, obligation, now));
            let idle_grace = chrono::Duration::seconds(i64::from(idle_grace_seconds(status, vessel, role)));
            let lost_reason = session.filter(|session| session.state() == TerminalState::Lost).and_then(CrewSession::not_running);
            let agent = agent.filter(|_| session.is_some_and(CrewSession::is_running));
            let crew_phase = status.crew_work.get(vessel).and_then(|crew| crew.get(role)).map(|work| work.phase);
            let launching = crew_phase == Some(CrewWorkPhase::Pending)
                && (session.is_none() || idle_since.is_some() || session.is_some_and(|session| session.state() == TerminalState::Starting));
            if let Some(declared) = declared_stall(status, vessel, role) {
                // The crew's own stall note, whichever rung it has reached: its report, not the
                // diagnostics the judge added to the note's evidence.
                let report = status.crew_work.get(vessel).and_then(|crew| crew.get(role)).and_then(|work| work.message.clone());
                Err((report.unwrap_or_else(|| declared.evidence.clone()), StallEvidenceSource::Crew))
            } else if status.phase == ConvoyPhase::Landing
                && status.work.get(vessel).is_some_and(|work| work.phase == WorkPhase::Complete)
                && session.is_none_or(|session| session.state() == TerminalState::Stopped)
            {
                // A cached actor row can outlive completed work and
                // its teardown. This actor has no remaining work;
                // other makers (especially failed controllers) still judge.
                self.subscriptions.inner.unable_since.lock().await.remove(&row.id);
                Ok(())
            } else if launching {
                // Pending launch is not a dead session or an ended turn.
                self.subscriptions.inner.unable_since.lock().await.remove(&row.id);
                return Ok(RowJudgement::Unknown);
            } else if let Some(reason) = lost_reason {
                self.subscriptions.inner.unable_since.lock().await.remove(&row.id);
                Err((format!("session dead: {reason}"), StallEvidenceSource::Session))
            } else if let Some(reason) = turn_inactivity {
                Err((reason, StallEvidenceSource::Session))
            } else {
                match agent.as_ref().map(|agent| (agent, agent.live_activity())) {
                    Some((agent, _)) if !agent.current => {
                        self.subscriptions.inner.unable_since.lock().await.remove(&row.id);
                        self.report_stale_attention(row, activity_source(agent)).await;
                        return Ok(RowJudgement::Unknown);
                    }
                    Some((_, Some(AgentActivity::Working))) => {
                        self.subscriptions.inner.unable_since.lock().await.remove(&row.id);
                        self.subscriptions.inner.stale_attention_reported.lock().await.remove(&row.id);
                        Ok(())
                    }
                    Some((_, None)) => {
                        self.subscriptions.inner.unable_since.lock().await.remove(&row.id);
                        return Ok(RowJudgement::Unknown);
                    }
                    Some((agent, Some(activity))) => {
                        self.subscriptions.inner.stale_attention_reported.lock().await.remove(&row.id);
                        let source = activity_source(agent);
                        let evidence_source = match source {
                            TerminalAttentionSource::Screen => StallEvidenceSource::Screen,
                            TerminalAttentionSource::Hook => StallEvidenceSource::Hook,
                        };
                        if activity == AgentActivity::NeedsInput {
                            let since = agent.reading.activity_since.unwrap_or(now);
                            let debounce = if source == TerminalAttentionSource::Hook {
                                chrono::Duration::zero()
                            } else {
                                TerminalAttention::DEBOUNCE_FOR
                            };
                            let key = UnableEvidenceKey::Attention { state: activity_state(activity), source };
                            if let Some(until) = self.maker_debouncing(row.id, key, since, debounce, now).await {
                                tick.due(until);
                                return Ok(RowJudgement::Unknown);
                            }
                            Err(("NeedsInput".into(), evidence_source))
                        } else if let Some(notice) = agent.reading.stop_notice.as_deref() {
                            // The harness's own notice that it stopped the turn, such as a usage
                            // limit, is stall evidence at once (#4906): no idle grace and no pending
                            // message brings that turn back, and the notice says why, never silence.
                            Err((stop_evidence(notice, agent.reading.stop_resets_at), evidence_source))
                        } else {
                            // A pending message's delivery judges the seat again.
                            match quiet_since {
                                _ if pending_message => return Ok(RowJudgement::Unknown),
                                None => return Ok(RowJudgement::Unknown),
                                Some(since) if now.signed_duration_since(since) < idle_grace => {
                                    tick.seat_due(session, since + idle_grace);
                                    return Ok(RowJudgement::Unknown);
                                }
                                Some(_) => {}
                            }
                            Err(("idle".into(), evidence_source))
                        }
                    }
                    None => {
                        if session.is_some_and(CrewSession::is_running) {
                            self.subscriptions.inner.unable_since.lock().await.remove(&row.id);
                            return Ok(RowJudgement::Unknown);
                        }
                        if let Some(until) =
                            self.maker_debouncing(row.id, UnableEvidenceKey::Absent, now, TerminalAttention::DEBOUNCE_FOR, now).await
                        {
                            tick.due(until);
                            return Ok(RowJudgement::Unknown);
                        }
                        Err(("session dead or absent".into(), StallEvidenceSource::Session))
                    }
                }
            }
        };
        Ok(RowJudgement::from(judgement))
    }

    /// Judges a supervisor row from the supervisor's session attention.
    async fn judge_supervisor_row(
        &self,
        tick: StallTick<'_>,
        row: &LeafSubscriptionRow,
        supervisor_convoy: &str,
        vessel: &str,
        role: &str,
    ) -> RowJudgement {
        let StallTick { now, .. } = tick;
        let judgement: Result<(), (String, StallEvidenceSource)> = {
            let seated =
                tick.inputs.sessions.iter().find(|session| session.convoy() == Some(supervisor_convoy) && session.seats(vessel, role));
            let session = match seated {
                Some(session) => Some(CrewSession::from(session.clone())),
                None => match self.fed_seat(tick, supervisor_convoy, vessel, role).await {
                    Ok(feeder) => feeder,
                    Err(error) => {
                        tracing::warn!(convoy = %supervisor_convoy, %vessel, %role, %error, "a supervisor's feeder could not be read");
                        return RowJudgement::Unknown;
                    }
                },
            };
            let running = session.as_ref().is_some_and(CrewSession::is_running);
            let agent = session.as_ref().filter(|_| running).and_then(|session| self.agent_view(tick, session));
            match agent.as_ref().map(|agent| (agent, agent.live_activity())) {
                Some((agent, _)) if !agent.current => {
                    self.subscriptions.inner.unable_since.lock().await.remove(&row.id);
                    self.report_stale_attention(row, activity_source(agent)).await;
                    return RowJudgement::Unknown;
                }
                Some((_, Some(AgentActivity::Working))) => {
                    self.subscriptions.inner.stale_attention_reported.lock().await.remove(&row.id);
                    Ok(())
                }
                Some((agent, Some(activity @ (AgentActivity::Idle | AgentActivity::Interrupted)))) => {
                    self.subscriptions.inner.stale_attention_reported.lock().await.remove(&row.id);
                    let key = UnableEvidenceKey::Attention { state: activity_state(activity), source: activity_source(agent) };
                    if let Some(until) = self.maker_debouncing(row.id, key, row.created_at, TerminalAttention::DEBOUNCE_FOR, now).await {
                        tick.due(until);
                        return RowJudgement::Unknown;
                    }
                    Err(("supervisor idle".into(), StallEvidenceSource::Session))
                }
                Some((_, Some(AgentActivity::NeedsInput))) => {
                    self.subscriptions.inner.stale_attention_reported.lock().await.remove(&row.id);
                    Err(("supervisor needs input".into(), StallEvidenceSource::Hook))
                }
                Some((_, None)) => {
                    return RowJudgement::Unknown;
                }
                None if running => {
                    return RowJudgement::Unknown;
                }
                None => {
                    if let Some(until) =
                        self.maker_debouncing(row.id, UnableEvidenceKey::Absent, row.created_at, TerminalAttention::DEBOUNCE_FOR, now).await
                    {
                        tick.due(until);
                        return RowJudgement::Unknown;
                    }
                    Err(("supervisor session dead or absent".into(), StallEvidenceSource::Session))
                }
            }
        };
        RowJudgement::from(judgement)
    }

    /// The feeder seating `role` in work `work` of convoy `convoy`, if one does.
    async fn fed_seat(&self, tick: StallTick<'_>, convoy: &str, work: &str, role: &str) -> Result<Option<CrewSession>, String> {
        for vessel in tick.inputs.vessels.iter().filter(|vessel| vessel.launch.convoy == convoy && vessel.work() == work) {
            if let Some(feeder) = self.feeders_of(&vessel.launch).await?.into_iter().find(|feeder| feeder.seats(work, role)) {
                return Ok(Some(feeder));
            }
        }
        Ok(None)
    }

    /// Change request `name`'s observation as its copies read now, the most recently confirmed.
    async fn current_change_request(&self, namespace: &str, name: &str) -> Result<Option<flotilla_resources::ChangeRequestStatus>, String> {
        let copies = self.subscriptions.inner.reads.change_requests.get_all(namespace, name).await.map_err(|error| error.to_string())?;
        Ok(copies.into_iter().filter_map(|copy| copy.object.status).max_by_key(|status| status.state.observed_at))
    }

    /// Judges an observed row from the freshness of its change-request observations.
    async fn judge_observed_row(&self, tick: StallTick<'_>, row: &LeafSubscriptionRow) -> RowJudgement {
        let StallTick { namespace, now, .. } = tick;
        let forges = tick.inputs.forges.as_slice();
        let observations = &tick.inputs.observation_list.items;
        let judgement: Result<(), (String, StallEvidenceSource)> = {
            let mut reason = None;
            for leaf in &row.leaves {
                if let LeafAddress::ChangeRequest { .. } = &leaf.address {
                    let address = leaf_address(&leaf.address, forges);
                    let name = address.as_ref().ok().and_then(record_name);
                    let stale_after = chrono::Duration::from_std(self.subscriptions.change_request_stale_after()).expect("duration fits");
                    let judged = |status: Option<&flotilla_resources::ChangeRequestStatus>| {
                        judge_change_request_observation(status, &leaf.field_path, row.freshness_demand, stale_after)
                    };
                    let viewed = observations
                        .iter()
                        .filter(|source| name.as_ref() == Some(&source.object.metadata.name))
                        .filter_map(|source| source.object.status.clone())
                        .max_by_key(|status| status.state.observed_at);
                    let (mut observation, mut judgement) = (viewed.clone(), judged(viewed.as_ref()));
                    // The view holds each record as its last write left it, but the observer
                    // confirms an unchanged record without writing it: when it is current is read
                    // from the record itself, by name (run 5 R5-1).
                    if !judgement.fresh(now) {
                        if let Some(name) = &name {
                            match self.current_change_request(namespace, name).await {
                                Ok(current) => {
                                    judgement = judged(current.as_ref());
                                    observation = current;
                                }
                                Err(error) => tracing::debug!(change_request = %name, %error, "change request read for freshness failed"),
                            }
                        }
                    }
                    let observation = observation.as_ref();
                    let ObservationJudgement { has_value, final_settlement, fresh_until } = judgement;
                    if !final_settlement {
                        if let Some(until) = fresh_until {
                            tick.due(until);
                        }
                    }
                    let fresh = final_settlement || fresh_until.is_some_and(|until| now < until);
                    if !fresh {
                        let subject = address.and_then(|address| ChangeRequestKey::new(namespace, address));
                        let refresh_error = match &subject {
                            Ok(subject) => self.subscriptions.change_request_observation_error(subject).await,
                            Err(error) => Some(ObservationError::Failed(error.clone())),
                        };
                        let deadline = if let Ok(subject) = subject {
                            let key = (row.id, subject);
                            let cached = self.subscriptions.inner.observer_grace.lock().await.get(&key).copied();
                            // The pinned deadline is an episode property. Consult
                            // the observer's schedule only on the first stale tick,
                            // never while holding the grace-map lock.
                            let deadline = if let Some(deadline) = cached {
                                deadline
                            } else {
                                let proposed = self
                                    .subscriptions
                                    .inner
                                    .change_requests
                                    .refresh_grace_deadline(&key.1, row.freshness_demand, row.created_at)
                                    .await;
                                *self.subscriptions.inner.observer_grace.lock().await.entry(key.clone()).or_insert(proposed)
                            };
                            // Explicit forge backoff may extend a pinned episode;
                            // ordinary repeated failures cannot renew its grace.
                            let extended = refresh_error.as_ref().and_then(ObservationError::retry_at).map_or(deadline, |retry_at| {
                                deadline.max(self.subscriptions.inner.change_requests.retry_grace_deadline(retry_at))
                            });
                            let deadline = if extended > deadline {
                                let mut grace = self.subscriptions.inner.observer_grace.lock().await;
                                let stored = grace.entry(key).or_insert(deadline);
                                *stored = (*stored).max(extended);
                                *stored
                            } else {
                                deadline
                            };
                            Some(deadline)
                        } else {
                            // A formerly resolvable address no longer names an
                            // observer; do not retain its old grace entry.
                            self.subscriptions.inner.observer_grace.lock().await.retain(|(id, _), _| *id != row.id);
                            None
                        };
                        if let Some(deadline) = deadline.filter(|deadline| now < *deadline) {
                            tick.due(deadline);
                            return RowJudgement::Unknown;
                        }
                        // The deadline is stable evidence of observer lag. Do not
                        // rewrite the convoy each second merely to increment a
                        // duration; began_at already records the stall episode.
                        let lag = deadline
                            .map_or(String::new(), |deadline| format!("; observer behind scheduled refresh grace since {deadline}"));
                        reason = Some(format!(
                            "change_request observer: {}{lag}",
                            match (observation.is_some(), has_value, refresh_error) {
                                (true, true, Some(error)) => format!("stale; refresh failed: {error}"),
                                (true, true, None) => "stale".into(),
                                (_, _, Some(error)) => error.to_string(),
                                _ => "not refreshed".into(),
                            }
                        ));
                        break;
                    } else if let Ok(subject) = address.and_then(|address| ChangeRequestKey::new(namespace, address)) {
                        self.subscriptions.inner.observer_grace.lock().await.remove(&(row.id, subject));
                    }
                }
            }
            reason.map_or(Ok(()), |reason| Err((reason, StallEvidenceSource::Observation)))
        };
        RowJudgement::from(judgement)
    }

    /// A seat's next stall condition, from `cause` and the stall `held` about that seat, nudging an
    /// idle actor or escalating to its supervision policy as its rung requires.
    #[allow(clippy::too_many_arguments)]
    async fn next_stall_condition(
        &self,
        tick: StallTick<'_>,
        convoy: &ResourceObject<Convoy>,
        status: &ConvoyStatus,
        selected_sessions: &BTreeMap<String, CrewSession>,
        obligations: &mut [NudgeObligation],
        cause: Option<StallCause<'_>>,
        held: Option<&StalledCondition>,
        policy: &[SupervisionTarget],
    ) -> Result<StalledCondition, String> {
        let StallTick { namespace, now, .. } = tick;
        let messages = &tick.inputs.messages;
        let (available_convoys, projects) = (&tick.inputs.available_convoys, &tick.inputs.projects);
        let cause_row = cause.as_ref().and_then(|cause| cause.row);
        let (leaves, maker, evidence, source) = match cause {
            Some(StallCause { leaves, maker, evidence, source, .. }) => (leaves, Some(maker), evidence, source),
            None => (Vec::new(), None, empty_row_evidence(status), StallEvidenceSource::LeafEngine),
        };
        let prior = held.filter(|prior| prior.leaves == leaves && prior.maker == maker);
        let nudge_history = obligations
            .iter()
            .find(|obligation| Some(&obligation.maker) == maker.as_ref() && obligation.leaves == leaves)
            .map_or_else(Vec::new, |obligation| obligation.history.clone());
        let mut condition = StalledCondition {
            leaves,
            maker,
            evidence,
            source,
            cause: None,
            began_at: prior.map_or(now, |stalled| stalled.began_at),
            rung: StallRung::Operator,
            supervisor: None,
            supervision_message: None,
            supervision_index: None,
            supervision_exhausted: false,
            reason: None,
            proposed_disposition: None,
            nudge_history,
        };
        let declared = held.filter(|stalled| stalled.source == StallEvidenceSource::Crew && stalled.leaves == condition.leaves);
        if let Some(declared) = declared {
            // Keep the crew's evidence, rather than accumulating prior delivery diagnostics.
            condition.evidence = stalled_source_actor(declared)
                .and_then(|(vessel, role)| status.crew_work.get(vessel)?.get(role)?.message.clone())
                .unwrap_or_else(|| declared.evidence.clone());
            condition.source = StallEvidenceSource::Crew;
            condition.reason = declared.reason;
            condition.proposed_disposition = declared.proposed_disposition;
            condition.began_at = declared.began_at;
        }
        if matches!(condition.maker, Some(LeafMaker::Supervisor { .. })) {
            if let Some(prior) = prior {
                condition.evidence = prior.evidence.clone();
                condition.source = prior.source.clone();
                condition.reason = prior.reason;
                condition.proposed_disposition = prior.proposed_disposition;
                condition.began_at = prior.began_at;
            }
        }
        let mut awaiting_resumed_turn = false;
        if let (Some(LeafMaker::Actor { vessel, role }), Some(row)) = (&condition.maker, cause_row) {
            let session = selected_sessions.values().find(|session| session.seats(vessel, role));
            let idle_at = session
                .filter(|session| session.is_agent())
                .and_then(|session| self.agent_view(tick, session))
                .filter(|agent| matches!(agent.live_activity(), Some(AgentActivity::Idle | AgentActivity::Interrupted)))
                .and_then(|agent| agent.reading.activity_since);
            // A crew that declared a stall has answered its resumed turn, which its declaration
            // says. The seat's phase cannot: the stall the judge notes of an idle seat while the
            // grace holds reads the seat Stalled too, and the grace held only on the pass that
            // noted it (GitHub run GH3-1).
            let resume_grace = status
                .crew_work
                .get(vessel)
                .and_then(|crew| crew.get(role))
                .filter(|work| matches!(work.phase, CrewWorkPhase::Working | CrewWorkPhase::Stalled) && declared.is_none())
                .and_then(|work| work.resumed_at.zip(work.resume_brief_id.as_deref()))
                .is_some_and(|(resumed_at, brief_id)| {
                    // A missing or recreated session must not suppress
                    // supervision indefinitely while its brief is unconfirmed.
                    if now.signed_duration_since(resumed_at) >= RESUMED_TURN_GRACE {
                        return false;
                    }
                    tick.seat_due(session, resumed_at + RESUMED_TURN_GRACE);
                    let operator_brief_delivered =
                        messages.iter().any(|message| message.name == brief_id && message.phase.has_delivery_evidence());
                    !operator_brief_delivered || idle_at.is_none_or(|idle_at| idle_at <= resumed_at)
                });
            awaiting_resumed_turn = resume_grace;
            if idle_at.is_some() && declared.is_none() && !resume_grace {
                let limit = nudge_policy(status, vessel, role).map_or(2, |policy| policy.max_per_episode) as usize;
                let grace_seconds = idle_grace_seconds(status, vessel, role);
                let delivery_failed = prior
                    .is_some_and(|stalled| stalled.rung == StallRung::Operator && stalled.evidence.starts_with("nudge delivery failed:"));
                let progress = obligations
                    .iter()
                    .find(|obligation| obligation.maker == row.maker && obligation.leaves == row.leaves)
                    .map(|obligation| obligation.progress.clone())
                    .unwrap_or_default();
                // The ladder's place is the home's note, which a restart empties. The nudges sent
                // in this episode are Messages its name fixes: read back, the ladder goes on from
                // them rather than from its first rung (GitHub run N3-2).
                let mut episode = None;
                if condition.nudge_history.is_empty() && limit > 0 && !delivery_failed {
                    let named = off_frame(|| self.nudge_episode(namespace, convoy, vessel, role, &progress)).await?;
                    let leaf = row.leaves.first().ok_or_else(|| "actor row has no leaf".to_string())?;
                    let sent = off_frame(|| self.episode_nudges(namespace, convoy, vessel, role, &named, limit, leaf)).await?;
                    if !sent.is_empty() {
                        condition.nudge_history = sent;
                        if let Some(obligation) =
                            obligations.iter_mut().find(|obligation| obligation.maker == row.maker && obligation.leaves == row.leaves)
                        {
                            obligation.history = condition.nudge_history.clone();
                        }
                    }
                    episode = Some(named);
                }
                let backoff = nudge_backoff(grace_seconds, condition.nudge_history.len());
                let due = condition.nudge_history.last().is_none_or(|nudge| now.signed_duration_since(nudge.at) >= backoff);
                if delivery_failed {
                    condition.rung = StallRung::Operator;
                    condition.evidence = prior.expect("checked above").evidence.clone();
                } else if condition.nudge_history.len() < limit {
                    condition.rung = StallRung::Nudge;
                    if due {
                        let leaf = row.leaves.first().ok_or_else(|| "actor row has no leaf".to_string())?;
                        let episode = match episode {
                            Some(episode) => episode,
                            None => off_frame(|| self.nudge_episode(namespace, convoy, vessel, role, &progress)).await?,
                        };
                        let nudges = condition.nudge_history.len();
                        let delivered = off_frame(|| self.deliver_stall_nudge(tick, convoy, vessel, role, leaf, nudges, &episode)).await?;
                        match delivered {
                            Ok(_) => {
                                condition.nudge_history.push(StallNudge { at: now, row: leaf.clone() });
                                if let Some(obligation) = obligations
                                    .iter_mut()
                                    .find(|obligation| obligation.maker == row.maker && obligation.leaves == row.leaves)
                                {
                                    obligation.history = condition.nudge_history.clone();
                                    obligation.reply_after = Some(now);
                                }
                            }
                            Err(error) => {
                                condition.rung = StallRung::Operator;
                                condition.evidence = format!("nudge delivery failed: {error}");
                                self.tell_operator(tick, convoy, &condition, policy.iter().rev().find_map(named_person)).await;
                            }
                        }
                    }
                } else if !due {
                    condition.rung = StallRung::Nudge;
                }
                // The next nudge, or the rung past the last one, is due a backoff after it.
                if let Some(last) = condition.nudge_history.last().filter(|_| condition.rung == StallRung::Nudge) {
                    tick.seat_due(session, last.at + nudge_backoff(grace_seconds, condition.nudge_history.len()));
                }
            }
        }
        let needs_supervisor = matches!(condition.maker, Some(LeafMaker::Supervisor { .. }))
            || condition.source == StallEvidenceSource::Crew
            || condition.source == StallEvidenceSource::Session
            || condition.evidence == "NeedsInput"
            || (condition.rung == StallRung::Operator && !condition.nudge_history.is_empty())
            || (condition.rung == StallRung::Operator
                && matches!(condition.maker, Some(LeafMaker::Actor { .. }))
                && condition.evidence == "idle"
                && condition.nudge_history.is_empty());
        if needs_supervisor && !awaiting_resumed_turn && !condition.evidence.starts_with("nudge delivery failed:") {
            let start = prior.and_then(|stalled| stalled.supervision_index.map(|index| index + 1)).unwrap_or(0);
            let keep_current =
                prior.is_some_and(|stalled| stalled.supervisor.is_some()) && !matches!(condition.maker, Some(LeafMaker::Supervisor { .. }));
            let context = format!(
                "{:?}",
                (
                    &policy,
                    status.crew_work.iter().map(|(vessel, crew)| (vessel, crew.keys().collect::<Vec<_>>())).collect::<Vec<_>>(),
                    available_convoys
                        .items
                        .iter()
                        .filter(|candidate| candidate.object.metadata.name != convoy.metadata.name
                            && candidate.object.spec.project_ref == convoy.spec.project_ref)
                        .map(|candidate| {
                            let candidate = &candidate.object;
                            (
                                &candidate.metadata.name,
                                (
                                    &candidate.spec.role,
                                    candidate.spec.generation,
                                    candidate.status.as_ref().map(|status| {
                                        (
                                            &status.phase,
                                            status
                                                .crew_work
                                                .iter()
                                                .map(|(vessel, crew)| (vessel, crew.keys().collect::<Vec<_>>()))
                                                .collect::<Vec<_>>(),
                                        )
                                    }),
                                ),
                            )
                        })
                        .collect::<BTreeMap<_, _>>(),
                    // Every standing role's holder: an address target may name another project's role.
                    flotilla_store::open_standing_convoys(available_convoys.items.iter().map(|source| &source.object))
                        .into_iter()
                        .map(|(ensure, holder)| (ensure, &holder.metadata.name))
                        .collect::<BTreeMap<_, _>>(),
                    projects
                        .items
                        .iter()
                        .map(|project| (&project.object.metadata.name, &project.object.metadata.resource_version))
                        .collect::<BTreeMap<_, _>>()
                )
            );
            let context_key = (namespace.to_string(), convoy.metadata.name.clone(), owned_seat(condition.seat()));
            let unchanged_context = self.subscriptions.inner.supervisor_context.lock().await.get(&context_key) == Some(&context);
            let cached_lookup = unchanged_context
                && prior
                    .is_some_and(|prior| prior.rung == StallRung::Operator && prior.supervisor.is_none() && !prior.supervision_exhausted);
            if keep_current || cached_lookup {
                condition = prior.expect("checked above").clone();
            } else {
                off_frame(|| self.escalate_stall(tick, convoy, &mut condition, prior, policy, start, context_key, context)).await?;
            }
        }
        Ok(condition)
    }

    /// The idle episode seat `vessel`/`role`'s nudges belong to, as their Messages' subject
    /// revision: the `progress` its obligation observed and the newest guidance delivered to it.
    /// Observed progress restarts the ladder, as the notes clear it, and guidance (an operator's
    /// resume) starts a new episode. Neither is the home's note, so a restart reads the same one.
    async fn nudge_episode(
        &self,
        namespace: &str,
        convoy: &ResourceObject<Convoy>,
        vessel: &str,
        role: &str,
        progress: &BTreeMap<String, String>,
    ) -> Result<String, String> {
        use sha2::Digest;

        let primitives = self.subscriptions.message_primitives();
        let receiver = crew_role_address(&convoy.spec.project_ref, &convoy.metadata.name, vessel, role);
        let guidance = primitives.latest_guidance(namespace, &receiver, None).await.map_err(|error| error.to_string())?;
        let mut digest = sha2::Sha256::new();
        for (key, value) in progress {
            digest.update(key.as_bytes());
            digest.update([0]);
            digest.update(value.as_bytes());
            digest.update([0]);
        }
        if let Some(guidance) = &guidance {
            digest.update(guidance.name.as_bytes());
        }
        Ok(hex::encode(&digest.finalize()[..16]))
    }

    /// The nudges sent to seat `vessel`/`role` in `episode`, oldest first, up to `limit`: read by
    /// the names their producer keys fix, each as of when it was admitted.
    #[allow(clippy::too_many_arguments)]
    async fn episode_nudges(
        &self,
        namespace: &str,
        convoy: &ResourceObject<Convoy>,
        vessel: &str,
        role: &str,
        episode: &str,
        limit: usize,
        leaf: &Leaf,
    ) -> Result<Vec<StallNudge>, String> {
        let primitives = self.subscriptions.message_primitives();
        let project = &convoy.spec.project_ref;
        let sender = Party::fleet(NUDGE_SENDER).inbox(primitives.as_ref(), namespace, project).await?;
        let seat = Party::Seat { project: project.clone(), convoy: convoy.metadata.name.clone(), role: role.to_owned() };
        let inbox = seat.inbox(primitives.as_ref(), namespace, project).await?;
        let receiver = crew_role_address(project, &convoy.metadata.name, vessel, role);
        let named: Vec<_> = (0..limit)
            .map(|nudges| {
                let key = super::turn_delivery::turn_message_producer_key(&nudge_source(nudges), episode);
                (receiver.clone(), flotilla_resources::message_record_name(inbox.as_str(), sender.as_str(), &key))
            })
            .collect();
        let sent = primitives.sent_messages(namespace, &named).await.map_err(|error| error.to_string())?;
        Ok(named
            .iter()
            .filter_map(|(_, name)| sent.iter().find(|message| message.standing.name == *name))
            .map(|message| StallNudge { at: message.standing.created, row: leaf.clone() })
            .collect())
    }

    /// Delivers a stall nudge to an idle actor, naming what it owes, in `episode`; the inner error
    /// is a failed delivery.
    #[allow(clippy::too_many_arguments)]
    async fn deliver_stall_nudge(
        &self,
        tick: StallTick<'_>,
        convoy: &ResourceObject<Convoy>,
        vessel: &str,
        role: &str,
        leaf: &Leaf,
        nudges: usize,
        episode: &str,
    ) -> Result<Result<(), String>, String> {
        let StallTick { namespace, .. } = tick;
        // The leaf's phrasing is the armability check; the nudge names what the seat owes.
        let (owed_vessel, owed_role) = actor_obligation(leaf)?;
        let owed = match convoy.status.as_ref() {
            Some(status) => {
                let heads = super::wake::TurnHeads::read(convoy, &tick.inputs.forges, |name| tick.progress_observations.get(name).copied());
                // Unread, the nudge names no turn rather than one the seat may have answered.
                let unanswered = self.unanswered_turns(namespace, convoy, vessel, role, None, &heads).await.unwrap_or_else(|error| {
                    tracing::debug!(convoy = %convoy.metadata.name, vessel, role, %error, "a nudge's owed turns are unread");
                    Vec::new()
                });
                owed_now(status, vessel, role, &unanswered)
            }
            None => None,
        };
        // With nothing named, the nudge says what the leaf it is armed on asks of its seat.
        let (owed, owed_seat) = match owed {
            Some(owed) => (owed, (vessel, role)),
            None => (Owed::default(), (owed_vessel.as_str(), owed_role.as_str())),
        };
        let brief = flotilla_agent::prompts::render(
            flotilla_agent::prompts::OWED_DELIVERABLES,
            serde_json::json!({
                "role": role,
                "vessel": vessel,
                "address": convoy_message_address(convoy),
                "convoy": convoy.metadata.name,
                "owed": { "vessel": owed_seat.0, "role": owed_seat.1 },
                "unsubmitted": owed.unsubmitted,
                "turn": owed.turn,
            }),
        );
        // A condition or reference that names nothing fails this delivery like any other.
        let parts = flotilla_resources::address::leaf_condition(leaf, Some(&convoy.spec.project_ref), &[])
            .and_then(|condition| Ok((condition, convoy_reference(convoy)?)));
        let (condition, reference) = match parts {
            Ok(parts) => parts,
            Err(error) => return Ok(Err(error)),
        };
        let request = CrewTurnIntent::builder()
            .namespace(namespace.to_string())
            .convoy(convoy.metadata.name.clone())
            .source(nudge_source(nudges))
            .vessel(vessel.to_owned())
            .role(role.to_owned())
            .brief(brief)
            .subject_revision(episode.to_owned())
            .sender(Party::fleet(NUDGE_SENDER))
            .expectation(flotilla_messaging::IntentExpectation::Outcome { condition })
            .references(vec![reference])
            .build();
        Ok(self.subscriptions.deliver(&request).await.map(|_| ()))
    }

    /// Escalates a stall along its supervision policy from rung `start`, recording the rung
    /// reached on `condition`.
    #[allow(clippy::too_many_arguments)]
    async fn escalate_stall(
        &self,
        tick: StallTick<'_>,
        convoy: &ResourceObject<Convoy>,
        condition: &mut StalledCondition,
        prior: Option<&StalledCondition>,
        policy: &[SupervisionTarget],
        start: usize,
        context_key: SupervisorContextKey,
        context: String,
    ) -> Result<(), String> {
        let StallTick { namespace, .. } = tick;
        let available_convoys = &tick.inputs.available_convoys;
        self.subscriptions.inner.supervisor_context.lock().await.remove(&context_key);
        condition.rung = StallRung::Operator;
        condition.supervisor = None;
        // The cursor records consumed rungs, not failed delivery attempts.
        // Retain it so retrying a higher rung cannot route back to a lower one.
        // Persist the last consumed rung, not the next attempt.
        condition.supervision_index = prior.and_then(|stalled| stalled.supervision_index);
        condition.maker = condition.leaves.first().and_then(|leaf| {
            let LeafAddress::Work { work, .. } = &leaf.address else { return None };
            let role = leaf.field_path.strip_prefix(".crew.")?.strip_suffix(".phase")?;
            Some(LeafMaker::Actor { vessel: work.clone(), role: role.to_string() })
        });
        condition.supervision_exhausted = true;
        let mut unavailable_target = None;
        let mut delivery_failed = false;
        // The person at the end of the ladder hears every stall that reaches the operator.
        let mut person = policy.iter().rev().find_map(named_person);
        let mut person_reached = false;
        for (index, target) in policy.iter().enumerate().skip(start) {
            if let Some(named) = named_person(target) {
                person = Some(named);
                person_reached = true;
                condition.supervision_index = Some(index);
                break;
            }
            let candidate =
                super::supervision::resolve_target(&tick.inputs.receivers, convoy, &mut *condition, target, &available_convoys.items)?;
            if let Some((target_convoy, target_vessel, target_role, rung)) = candidate {
                if target_convoy == convoy.metadata.name
                    && stalled_source_actor(&*condition).is_some_and(|(vessel, role)| vessel == target_vessel && role == target_role)
                {
                    unavailable_target = Some(target);
                    continue;
                }
                let from = stalled_source_actor(&*condition)
                    .map(|(vessel, role)| format!("{role}@{vessel} in {}", convoy_message_address(convoy)))
                    .unwrap_or_else(|| convoy_message_address(convoy));
                let brief = stall_escalation_brief(convoy, &*condition, &from, None);
                let receiver = match target {
                    SupervisionTarget::Address { address } => Party::of_policy_address(address).map(Some),
                    _ => Ok(None),
                };
                // An address or reference that names nothing fails this delivery like any other.
                let delivery = receiver.and_then(|receiver| Ok((receiver, convoy_reference(convoy)?)));
                let delivery = delivery.map(|(receiver, convoy_reference)| {
                    CrewTurnIntent::builder()
                        .maybe_receiver(receiver)
                        .namespace(namespace.to_string())
                        .convoy(target_convoy.clone())
                        .source(supervision_message_source(&convoy.metadata.name, condition.seat(), index))
                        .vessel(target_vessel.clone())
                        .role(target_role.clone())
                        .brief(brief)
                        .subject_revision(condition.began_at.timestamp_micros().to_string())
                        .sender(
                            stalled_source_actor(&*condition)
                                .map(|(_, role)| Party::Seat {
                                    project: convoy.spec.project_ref.clone(),
                                    convoy: convoy.metadata.name.clone(),
                                    role: role.to_owned(),
                                })
                                .unwrap_or_else(|| Party::fleet("stall-judge")),
                        )
                        .relation(flotilla_resources::MessageRelation::Supervisor)
                        .expectation(flotilla_messaging::IntentExpectation::Reply)
                        .references(vec![convoy_reference])
                        .stall_of(stall_of(convoy, &*condition))
                        .build()
                });
                let delivered = match delivery {
                    Ok(delivery) => self.subscriptions.deliver(&delivery).await,
                    Err(error) => Err(error),
                };
                let admission = match delivered {
                    Ok(admission) => admission,
                    Err(error) => {
                        let fell_back = prior.is_none_or(|prior| {
                            prior.rung != StallRung::Operator || !prior.evidence.ends_with(&format!("supervisor delivery failed: {error}"))
                        });
                        condition.evidence.push_str(&format!("; supervisor delivery failed: {error}"));
                        condition.supervision_exhausted = false;
                        if fell_back {
                            self.tell_operator(tick, convoy, &*condition, person).await;
                        }
                        delivery_failed = true;
                        break;
                    }
                };
                condition.supervision_message = Some(admission.message);
                condition.rung = rung;
                condition.supervision_exhausted = false;
                condition.supervision_index = Some(index);
                condition.supervisor =
                    Some(StallSupervisor { convoy: target_convoy.clone(), vessel: target_vessel.clone(), role: target_role.clone() });
                condition.maker = Some(LeafMaker::Supervisor { convoy: target_convoy, vessel: target_vessel, role: target_role });
                break;
            }
            if matches!(target, SupervisionTarget::Operator) {
                if unavailable_target.is_none() {
                    condition.supervision_index = Some(index);
                }
                break;
            }
            unavailable_target = Some(target);
        }
        if condition.supervisor.is_none() && !delivery_failed {
            // The person's message is the stall's own, not a lower rung's.
            condition.supervision_message = None;
            let changed = prior.is_none_or(|prior| !at_operator(prior) || prior.evidence != condition.evidence);
            let told = !(changed || !self.subscriptions.told_person(namespace, &convoy.metadata.name, condition).await)
                || self.tell_operator(tick, convoy, condition, person).await;
            if !told {
                // The retry's judgement tells them.
                condition.supervision_exhausted = false;
            } else if unavailable_target.is_some() && !person_reached {
                self.subscriptions.inner.supervisor_context.lock().await.insert(context_key, context);
                // Operator attention is a backstop while supervisors reconnect,
                // not a consumed ladder. Try the same unconsumed rungs next pass.
                condition.supervision_exhausted = false;
            } else if !person_reached {
                // An empty or fully consumed policy ends at the operator.
                condition.supervision_index = Some(policy.len());
            }
        }
        Ok(())
    }

    /// Tells `person`, or without one the convoy's dispatching principal, of the stall
    /// `condition`; whether it was told. One that could not be is judged again after a while.
    async fn tell_operator(
        &self,
        tick: StallTick<'_>,
        convoy: &ResourceObject<Convoy>,
        condition: &StalledCondition,
        person: Option<&str>,
    ) -> bool {
        // A list of what waits on a person shows a message's first line: why the crew stopped.
        let reason = format!("{}\n\n{}", condition.evidence.trim(), stall_supervision_brief(convoy, condition));
        match self.subscriptions.tell_person(tick.namespace, convoy, condition, person, reason).await {
            Ok(()) => {
                self.subscriptions.person_told(tick.namespace, &convoy.metadata.name, condition).await;
                true
            }
            Err(error) => {
                tracing::warn!(convoy = %convoy.metadata.name, seat = ?condition.seat(), %error, "a stall could not be told to a person");
                tick.retry();
                false
            }
        }
    }

    /// Notes again, once per namespace after a start, each seat an open stall-judge attention
    /// names: the home's notes are memory, and the attention is the stall's durable record. The
    /// seat reads Stalled at the operator rung with the attention's text as its report, its ladder
    /// consumed, until a new turn closes it. Returns the launches noted, whose snapshot this tick
    /// predates the note.
    async fn reseed_operator_stalls(&self, tick: StallTick<'_>, convoys: &HashMap<String, impl ConvoyRead>) -> HashSet<String> {
        let StallTick { namespace, .. } = tick;
        let mut reseeded = HashSet::new();
        if self.subscriptions.inner.operator_told.lock().await.reseeded.contains(namespace) {
            return reseeded;
        }
        let reads = &self.subscriptions.inner.reads;
        let open = match reads.attentions.open(namespace, Some(Sender::StallJudge), None).await {
            Ok(open) => open,
            Err(error) => {
                tracing::warn!(namespace, %error, "told stalls could not be read; reading them again after a while");
                tick.retry();
                return reseeded;
            }
        };
        for attention in open {
            // Only a launch judged here is this home's to note and, later, to withdraw.
            let (name, role) = match attention.subject {
                Subject::ConvoyRole { convoy, role } => (convoy, Some(role)),
                Subject::Convoy { convoy } => (convoy, None),
                _ => continue,
            };
            let local =
                tick.inputs.available_convoys.items.iter().any(|current| {
                    current.provenance == flotilla_resources::ResourceProvenance::Local && current.object.metadata.name == name
                });
            let Some(convoy) = convoys.get(&name).map(ConvoyRead::convoy).filter(|_| local) else { continue };
            self.subscriptions
                .inner
                .operator_told
                .lock()
                .await
                .seats
                .entry((namespace.to_owned(), name.clone()))
                .or_default()
                .insert(role.clone());
            // A stall about no seat is judged afresh.
            let (Some(status), Some(role)) = (convoy.status.as_ref(), role) else { continue };
            let works: Vec<_> = status.crew_work.iter().filter(|(_, roles)| roles.contains_key(&role)).map(|(work, _)| work).collect();
            let [work] = works.as_slice() else {
                tracing::warn!(namespace, convoy = %name, %role, works = works.len(), "a told stall names no single seat; not noted again");
                continue;
            };
            // A seat already noted keeps its note.
            if status.stalls.about(Some((work.as_str(), role.as_str()))).is_some() {
                continue;
            }
            let projects = &tick.inputs.projects.items;
            let policy = match super::supervision::supervision_policy(tick.inputs.routes(), convoy, projects, None) {
                Ok(policy) => policy,
                Err(error) => {
                    tracing::warn!(namespace, convoy = %name, %error, "a told stall's supervision could not be read; not noted again");
                    continue;
                }
            };
            let condition = StalledCondition {
                leaves: vec![Leaf {
                    address: LeafAddress::Work { convoy: name.clone(), work: (*work).clone() },
                    field_path: format!(".crew.{role}.phase"),
                    operator: LeafOperator::Equal,
                    literal: "Done".into(),
                }],
                maker: Some(LeafMaker::Actor { vessel: (*work).clone(), role: role.clone() }),
                evidence: attention.reason,
                source: StallEvidenceSource::Crew,
                cause: None,
                began_at: attention.raised_at,
                rung: StallRung::Operator,
                supervisor: None,
                supervision_message: None,
                supervision_index: Some(policy.len()),
                supervision_exhausted: true,
                reason: None,
                proposed_disposition: None,
                nudge_history: Vec::new(),
            };
            let noted = flotilla_store::note_convoy(
                &self.subscriptions.inner.convoy_engine,
                &*reads.convoys,
                namespace,
                &name,
                &flotilla_resources::ConvoyStatusPatch::SetStall { condition },
            )
            .await;
            match noted {
                Ok(_) => {
                    tracing::info!(namespace, convoy = %name, %role, "a told stall noted again after a start");
                    reseeded.insert(name);
                }
                Err(error) => tracing::warn!(namespace, convoy = %name, %error, "a told stall could not be noted again"),
            }
        }
        self.subscriptions.inner.operator_told.lock().await.reseeded.insert(namespace.to_owned());
        reseeded
    }

    /// Writes the convoy's nudge obligations and stalls to its home's notes; the engine's stall
    /// records follow them. Only the seats whose stall changed are written, so a stall noted
    /// meanwhile about another seat (a crew's declaration) stays. The records are settled on the
    /// change that settles a stall, and once on a convoy's first judgement.
    async fn write_stall_status(
        &self,
        tick: StallTick<'_>,
        convoy: &ResourceObject<Convoy>,
        status: &ConvoyStatus,
        obligations: Vec<NudgeObligation>,
        next: Stalls,
    ) -> Result<(), String> {
        let StallTick { namespace, .. } = tick;
        let reads = &self.subscriptions.inner.reads;
        if status.nudge_obligations != obligations {
            flotilla_store::note_convoy(
                &self.subscriptions.inner.convoy_engine,
                &*reads.convoys,
                namespace,
                &convoy.metadata.name,
                &flotilla_resources::ConvoyStatusPatch::SetNudgeObligations { obligations },
            )
            .await
            .map_err(|error| error.to_string())?;
        }
        // The engine's stall records follow the notes: only once they are written.
        let ended = status
            .stalls
            .iter()
            .filter(|held| next.about(held.seat()).is_none())
            .map(|held| flotilla_resources::ConvoyStatusPatch::EndStall { seat: owned_seat(held.seat()) });
        let set = next
            .iter()
            .filter(|stall| status.stalls.about(stall.seat()) != Some(*stall))
            .map(|stall| flotilla_resources::ConvoyStatusPatch::SetStall { condition: stall.clone() });
        for patch in ended.chain(set).collect::<Vec<_>>() {
            let written = flotilla_store::note_convoy(
                &self.subscriptions.inner.convoy_engine,
                &*reads.convoys,
                namespace,
                &convoy.metadata.name,
                &patch,
            )
            .await;
            if let Err(error) = written {
                tracing::warn!(namespace, convoy = %convoy.metadata.name, %error, "write stalled condition failed");
                tick.retry();
                return Ok(());
            }
        }
        if status.stalls != next {
            self.settle_operator_attention(tick, &convoy.metadata.name, &next).await;
        }
        if status.stalls != next || tick.first {
            self.end_settled_stalls(tick, convoy, status, &next).await;
        }
        Ok(())
    }

    /// Withdraws each attention [`Self::tell_operator`] raised for launch `name`'s seats once
    /// `current` no longer holds that seat at the operator: the stall closed, a supervisor took
    /// it, or the launch ended. One that could not be withdrawn is tried again after a while.
    async fn settle_operator_attention(&self, tick: StallTick<'_>, name: &str, current: &Stalls) {
        let StallTick { namespace, .. } = tick;
        let key = (namespace.to_owned(), name.to_owned());
        let settled: Vec<Option<String>> = match self.subscriptions.inner.operator_told.lock().await.seats.get(&key) {
            Some(roles) => {
                roles.iter().filter(|role| !current.iter().any(|stall| at_operator(stall) && told_role(stall) == **role)).cloned().collect()
            }
            None => return,
        };
        for role in settled {
            let subject = told_subject(name, role.clone());
            match self.subscriptions.inner.reads.attentions.clear(namespace, Sender::StallJudge, &subject).await {
                Ok(()) => {
                    let mut told = self.subscriptions.inner.operator_told.lock().await;
                    if let Some(roles) = told.seats.get_mut(&key) {
                        roles.remove(&role);
                        if roles.is_empty() {
                            told.seats.remove(&key);
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(convoy = %name, ?role, %error, "a closed stall's attention could not be withdrawn");
                    tick.retry();
                }
            }
        }
    }
}

/// What a person is told a stall in convoy `convoy` is about: its role, or the convoy for no seat.
fn told_subject(convoy: &str, role: Option<String>) -> Subject {
    match role {
        Some(role) => Subject::ConvoyRole { convoy: convoy.to_owned(), role },
        None => Subject::convoy(convoy),
    }
}

impl super::LeafSubscriptionTable {
    /// Raises the one attention about the stall `condition` of `convoy`, saying `reason`, to
    /// `person`, a principal, or without one to the convoy's dispatching principal. Raised again
    /// for another reason it is replaced, and once acknowledged it waits for the next stall.
    pub(super) async fn tell_person(
        &self,
        namespace: &str,
        convoy: &ResourceObject<Convoy>,
        condition: &StalledCondition,
        person: Option<&str>,
        reason: String,
    ) -> Result<(), String> {
        let fact = Fact::Stalled { convoy: convoy.metadata.name.clone(), role: told_role(condition), person: person.map(str::to_owned) };
        self.inner.reads.attentions.raise(namespace, &Attention::new(fact, reason, condition.began_at)).await
    }

    /// Whether [`Self::person_told`] holds a stall about `condition`'s seat.
    async fn told_person(&self, namespace: &str, name: &str, condition: &StalledCondition) -> bool {
        let told = self.inner.operator_told.lock().await;
        told.seats.get(&(namespace.to_owned(), name.to_owned())).is_some_and(|roles| roles.contains(&told_role(condition)))
    }

    /// Records that a person was told of `condition`, a stall convoy `name` holds at the operator:
    /// the judge withdraws what they were told once the stall no longer does.
    pub(crate) async fn person_told(&self, namespace: &str, name: &str, condition: &StalledCondition) {
        let key = (namespace.to_owned(), name.to_owned());
        self.inner.operator_told.lock().await.seats.entry(key).or_default().insert(told_role(condition));
    }

    /// Withdraws what a person was told of `condition`, which convoy `name` never recorded, unless
    /// the judge told them of a stall the seat does hold.
    pub(crate) async fn untell_person(&self, namespace: &str, name: &str, condition: &StalledCondition) {
        if self.told_person(namespace, name, condition).await {
            return;
        }
        let subject = told_subject(name, told_role(condition));
        if let Err(error) = self.inner.reads.attentions.clear(namespace, Sender::StallJudge, &subject).await {
            tracing::warn!(convoy = %name, seat = ?condition.seat(), %error, "an unrecorded escalation could not be withdrawn");
        }
    }
}

/// The latest of `messages`, as [`flotilla_messaging::latest_admitted`] picks it.
fn latest_admitted<'a>(messages: impl Iterator<Item = &'a flotilla_messaging::SeatMessage>) -> Option<&'a flotilla_messaging::SeatMessage> {
    flotilla_messaging::latest_admitted(messages, |message| (message.home.clone(), message.accepted_sequence, message.created))
}
