use std::borrow::{Borrow, Cow};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use flotilla_change_request::observation::ChangeRequestKey;
use flotilla_messaging::{Readiness, SessionQuestion};
use flotilla_protocol::{arg::shell_quote, AgentActivity, Leaf, LeafAddress, LeafOperator};
use flotilla_provider_runtime::ObservationError;
use flotilla_resources::agent_activity::AgentActivityView;
use flotilla_resources::attentions::{Attention, Fact, Sender, Subject};
use flotilla_resources::background_runs::BackgroundRuns;
use flotilla_resources::{
    actor_obligation,
    address::{leaf_address, record_name, subject_for},
    convoy::engine::{checkout_holder, convoy_address, note, note_with},
    convoy_notes::NotePatch,
    convoy_reads,
    convoy_reads::ConvoyRead,
    convoy_records::{SeatStall, Waiting},
    crew_sessions::{self, CrewSession, CrewState},
    lifecycle_reads::{record_codes, LifecycleReads, RecordSet},
    stall_evidence,
    unreadable::refused_by,
    vessel_reads::{self, VesselRead},
    ConvoyAttention, ConvoyPhase, CrewWorkPhase, LeafMaker, NudgeObligation, ResourceObject, StallEvidenceSource, StallNudge, StallRung,
    StallSupervisor, StalledCondition, Stalls, SupervisionTarget, TerminalAttention, TerminalAttentionSource, TerminalAttentionState,
    TurnDeliveryRule, WorkPhase,
};
use flotilla_store::{load_metrics::carry, off_frame};

use super::children::To;
use super::schedule::{Charter, Pass, SessionKey, StallSchedule, Waits, RETRY_AFTER};
use super::sources::freshest_change_request_refs;
use super::supervision::{awaited_rung, Escalated, Supervisor};
use super::wake::ReconcilerWake;
use super::{CrewTurnIntent, LeafSubscriptionRow, LeafWatcher, Party, UnableEvidenceKey};
use crate::children::{starter, Starter};
use crate::crew_ops::convoy_message_address;

// Observe lifecycle movement rather than refreshes or failed retry attempts.
const LAUNCH_PROGRESS_BOUND: chrono::Duration = chrono::Duration::minutes(15);

#[derive(Default)]
pub(super) struct PendingLaunches {
    convoys: HashMap<(String, String), BTreeMap<String, LaunchProgress>>,
}

struct LaunchProgress {
    signature: String,
    since: DateTime<Utc>,
}

/// The seat roles, or none for a stall about no seat, this home told a person of, by namespace and
/// launch.
#[derive(Default)]
pub(super) struct OperatorTold {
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

/// Whether `stall` is of the prompt that `evidence`, as now judged, tells of: a stall's own may go on
/// to say why it came to a person.
fn same_prompt(stall: &StalledCondition, evidence: &str) -> bool {
    stall_evidence::same_prompt(&stall.evidence, evidence) && stall.at_prompt()
}

/// The convoy role a person is told `stall` is about; none for a stall about no seat.
fn told_role(stall: &StalledCondition) -> Option<String> {
    stalled_source_actor(stall).map(|(_, role)| role.to_owned())
}

/// The person `target` names, by their address.
pub(super) fn named_person(target: &SupervisionTarget) -> Option<&str> {
    match target {
        SupervisionTarget::Address { address } if flotilla_resources::person_name(address).is_some() => Some(address),
        _ => None,
    }
}

impl ReconcilerWake {
    async fn observe_launch_progress(
        &self,
        tick: StallTick<'_>,
        convoy: &ConvoyRead,
        vessels: &BTreeMap<String, VesselRead>,
        sessions: &BTreeMap<String, CrewSession>,
    ) -> Result<(), String> {
        let StallTick { now, .. } = tick;
        let mut pending = self.subscriptions.inner.pending_launches.lock().await;
        let stages = pending.convoys.entry((tick.namespace.to_owned(), convoy.name().to_owned())).or_default();
        let mut active = HashSet::new();
        let mut diagnostics = Vec::new();
        if convoy.phase == ConvoyPhase::Active {
            for (vessel, roles) in &convoy.crew {
                if !convoy.work.get(vessel).is_some_and(|work| matches!(work.phase, WorkPhase::Launching | WorkPhase::Running)) {
                    continue;
                }
                let requirement = convoy.workflow().vessels.iter().find(|item| item.name == *vessel);
                for (role, work) in roles.iter().filter(|(_, work)| work.phase == CrewWorkPhase::Pending) {
                    let key = format!("{role}@{vessel}");
                    let vessel_record = vessels.values().find(|item| item.work() == vessel);
                    let session = sessions.values().find(|item| item.seats(vessel, role));
                    // Latent agents await handoff, not launch. Only eager or explicitly
                    // assigned roles (or an existing launch) have launch work to diagnose.
                    let eager = requirement.is_some_and(|requirement| {
                        requirement.crew.iter().enumerate().any(|(index, member)| member.role == *role && requirement.starts_eagerly(index))
                    });
                    if session.is_none() && !eager && !work.task_assigned {
                        continue;
                    }
                    active.insert(key.clone());
                    let ready_at = vessel_record.filter(|record| record.launch.reading.is_ready()).map(|record| record.launch.since);
                    let signature = format!(
                        "{:?}/{:?}/{:?}/{:?}/{:?}",
                        vessel_record.map(|record| (record.phase, record.environment_name(), &record.checkouts)),
                        ready_at,
                        session.map(|item| item.launch().requested_at()),
                        session.map(CrewSession::state),
                        session.and_then(|item| item.launch().started_at()),
                    );
                    let began = convoy.launch.admitted_at;
                    let anchor = [
                        vessel_record.map(|record| record.launch.requested_at),
                        ready_at,
                        session.map(|item| item.launch().requested_at()),
                        session.and_then(|item| item.launch().started_at()),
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
                        diagnostics.push(format!(
                            "launch progress stalled for {key}: Pending since {began}; no lifecycle progress since {}; vessel {:?}, session {:?}; retry evidence {:?}; inspect the launcher and retry or resume the crew after repair",
                            stage.since, vessel_record.map(|record| record.phase),
                            session.map(CrewSession::state), session.and_then(CrewSession::not_running)
                        ));
                    }
                }
            }
        }
        stages.retain(|key, _| active.contains(key));
        drop(pending);
        let reason = (!diagnostics.is_empty()).then(|| diagnostics.join("\n"));
        let noted = convoy.attention();
        if noted.is_some_and(|attention| attention.source != ConvoyAttention::LAUNCH_PROGRESS_SOURCE)
            || noted.map(|attention| &attention.reason) == reason.as_ref()
        {
            return Ok(());
        }
        self.note(convoy.name(), &NotePatch::ObserveLaunchProgress { reason, observed_at: now, judged: convoy.crew.clone() })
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
pub(super) fn stall_subject(convoy: &ConvoyRead, condition: &StalledCondition) -> String {
    let project = convoy.launch.project.as_str();
    stalled_source_actor(condition)
        .map(|(vessel, role)| crew_role_address(project, convoy.name(), vessel, role))
        .unwrap_or_else(|| convoy_stall_subject(project, convoy.name()))
}

/// What a supervision send records of the stall it escalates: its subject, and the evidence its
/// stall record carries to every home.
pub(super) fn stall_of(convoy: &ConvoyRead, condition: &StalledCondition) -> flotilla_messaging::StallOf {
    flotilla_messaging::StallOf {
        about: stall_subject(convoy, condition),
        report: convoy.stall_report(condition).map(str::to_owned),
        reason: condition.reason,
        proposed_disposition: condition.proposed_disposition,
    }
}

/// A message's reference to `convoy` at the revision it was read at.
pub(super) fn convoy_reference(convoy: &ConvoyRead) -> Result<flotilla_messaging::IntentReference, String> {
    let address = convoy_address(convoy)?;
    let revision = flotilla_address::Revision::new(convoy.revision()).map_err(|error| format!("convoy `{}`: {error}", convoy.name()))?;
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
fn unhooked_session<'a>(session: &'a CrewSession, agent: Option<&AgentActivityView>) -> Option<(&'a str, &'a str, DateTime<Utc>)> {
    // One that reports by none delivers none.
    let launch = Some(session.launch()).filter(|launch| launch.reports_by_hook())?;
    let started = launch.started_at()?;
    let harness = &launch.agent()?.adapter;
    if flotilla_agent::parser_for_harness(harness).is_err() {
        return None;
    }
    let vessel = session.work()?;
    (!agent.is_some_and(|agent| agent.hook_seen_since(started))).then_some((harness.as_str(), vessel, started))
}

/// When a crew session still without a hook is reported as missing it.
pub(super) fn missing_turn_hook_deadline(session: &CrewSession, agent: Option<&AgentActivityView>) -> Option<DateTime<Utc>> {
    unhooked_session(session, agent).map(|(_, _, started)| started + FIRST_HOOK_GRACE)
}

pub(super) fn missing_turn_hook(session: &CrewSession, agent: Option<&AgentActivityView>, now: DateTime<Utc>) -> Option<String> {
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

/// The change requests the convoy's seats submitted and nothing yet settled, each with its seat's
/// work and role.
pub(super) fn submitted_change_requests<'a>(
    convoy: &'a ConvoyRead,
    forges: &'a [flotilla_resources::ForgeSpec],
) -> impl Iterator<Item = (&'a str, &'a str, flotilla_address::Address)> {
    use flotilla_resources::promises::{owned, PromiseKind, PromiseState};
    convoy.crew.iter().flat_map(|(work, roles)| roles.keys().map(move |role| (work, role))).flat_map(move |(work, role)| {
        owned(&convoy.launch.promises, work, role)
            .iter()
            .filter(|promise| promise.kind == PromiseKind::Pr && promise.state == PromiseState::Submitted)
            .filter_map(move |promise| Some((work.as_str(), role.as_str(), promise.submissions.last()?.subject_address(forges).ok()?)))
    })
}

/// Whether seat `vessel`/`role` is among `waiting`.
fn waits_in(waiting: &Waiting, vessel: &str, role: &str) -> bool {
    waiting.get(vessel).is_some_and(|roles| roles.contains_key(role))
}

/// What the idle seats of a convoy wait for.
#[derive(Default)]
struct SeatWaits {
    shown: Waiting,
    /// The seats that wait for nothing but runs of their own, and have for as long as a turn may be silent
    /// (#6114), each by work and role, with those runs.
    overdue: BTreeMap<(String, String), String>,
}

impl SeatWaits {
    fn of(&self, vessel: &str, role: &str) -> SeatWait<'_> {
        match self.overdue.get(&(vessel.to_owned(), role.to_owned())) {
            Some(runs) => SeatWait::Overdue(runs),
            None if waits_in(&self.shown, vessel, role) => SeatWait::Held,
            None => SeatWait::None,
        }
    }
}

/// How an idle seat that waits for something is judged.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SeatWait<'a> {
    None,
    /// It is not stalled meanwhile.
    Held,
    /// Nothing has told of its own runs, these, for too long.
    Overdue(&'a str),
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
/// that dead end rather than an absent maker (#4278).
fn empty_row_evidence(convoy: &ConvoyRead) -> String {
    if convoy.phase == ConvoyPhase::Landing && convoy.workflow().exit.is_none() {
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
fn declared_seat_stalled(convoy: &ConvoyRead, stall: &StalledCondition) -> bool {
    stall.seat().and_then(|(vessel, role)| convoy.seat(vessel, role)).is_some_and(|work| work.phase == CrewWorkPhase::Stalled)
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
fn owed_now(convoy: &ConvoyRead, vessel: &str, role: &str, unanswered: &[super::wake::OwedTurn]) -> Option<Owed> {
    let unsubmitted: Vec<OwedPromise> = flotilla_resources::promises::owned(&convoy.launch.promises, vessel, role)
        .iter()
        .filter(|promise| promise.state == flotilla_resources::promises::PromiseState::Open)
        .map(|promise| OwedPromise { id: promise.id.to_string(), kind: promise.kind.as_str() })
        .collect();
    if !unsubmitted.is_empty() {
        return Some(Owed { unsubmitted, turn: None });
    }
    let turn = unanswered.iter().max_by_key(|turn| turn.accepted_at)?;
    let asked = convoy
        .workflow()
        .turn_delivery
        .get(&turn.source)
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
pub(super) fn declared_stall<'a>(convoy: &'a ConvoyRead, vessel: &str, role: &str) -> Option<&'a StalledCondition> {
    convoy.notes.stalls.about(Some((vessel, role))).filter(|stall| stall.source == StallEvidenceSource::Crew)
}

/// The seat of work `work` that still owes its part, its agents' before its tools'.
fn unsettled_seat<'a>(convoy: &'a ConvoyRead, work: &str) -> Option<&'a str> {
    let crew = &convoy.workflow().vessels.iter().find(|vessel| vessel.name == work)?.crew;
    let owes = |role: &str| {
        let settled = |phase| matches!(phase, CrewWorkPhase::Done | CrewWorkPhase::Failed | CrewWorkPhase::HandedBack);
        convoy.seat(work, role).is_some_and(|seat| !settled(seat.phase))
    };
    let owing = || crew.iter().filter(|member| owes(&member.role));
    let agent = owing().find(|member| matches!(member.source, flotilla_resources::CrewSource::Agent { .. }));
    agent.or_else(|| owing().next()).map(|member| member.role.as_str())
}

/// Whether the judge's open note on crew `role@vessel` is a stall it judged from what it observed
/// (the seat idle), not one the crew declared.
fn judged_stall(convoy: &ConvoyRead, vessel: &str, role: &str) -> bool {
    convoy.notes.stalls.about(Some((vessel, role))).is_some_and(|stall| stall.source != StallEvidenceSource::Crew)
}

/// Shared by supervisor delivery and the operator backstop, so both identify
/// the same crew and provide commands targeting the exact convoy record and crew.
pub(super) fn stall_supervision_brief(convoy: &ConvoyRead, condition: &StalledCondition) -> String {
    let seat = stalled_source_actor(condition);
    // A promise whose latest submission was rejected (a PR closed without merging) is kept
    // or retracted only by a person's verdict: name both, with their real arguments. A
    // rejection reopens a submitted promise, so an open promise with a submission is one; the
    // view carries the verdict's reason only where it read the convoy's log.
    let promises = seat.map(|(vessel, role)| flotilla_resources::convoy::promises::owned(&convoy.launch.promises, vessel, role));
    let rejected: Vec<_> = promises
        .into_iter()
        .flatten()
        .filter(|promise| promise.state == flotilla_resources::convoy::promises::PromiseState::Open)
        .filter_map(|promise| {
            let submission = promise.submissions.last()?;
            let why = submission.verdict.as_ref().filter(|verdict| !verdict.accepted).map(|verdict| verdict.why.clone());
            Some(serde_json::json!({ "id": promise.id, "quoted_id": shell_quote(&promise.id), "why": why }))
        })
        .collect();
    flotilla_agent::prompts::render(
        flotilla_agent::prompts::STALL_SUPERVISION,
        serde_json::json!({
            "seat": seat.map(|(vessel, role)| serde_json::json!({ "vessel": vessel, "role": role })),
            "quoted": seat.map(|(vessel, role)| serde_json::json!({
                "convoy": shell_quote(convoy.name()),
                "vessel": shell_quote(vessel),
                "role": shell_quote(role),
            })),
            "address": convoy_message_address(convoy),
            "convoy": convoy.name(),
            "reason": condition.reason.map(|reason| reason.to_string()),
            "evidence": condition.evidence,
            "proposal": condition.proposed_disposition.map(|disposition| disposition.to_string()),
            "rejected": rejected,
        }),
    )
}

/// A supervisor's escalation of `condition` from `from`, with its `message` where one was given.
pub(super) fn stall_escalation_brief(convoy: &ConvoyRead, condition: &StalledCondition, from: &str, message: Option<&str>) -> String {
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
pub(super) const RESUMED_TURN_GRACE: chrono::Duration = chrono::Duration::minutes(2);

pub(super) fn nudge_policy<'a>(convoy: &'a ConvoyRead, vessel: &str, role: &str) -> Option<&'a flotilla_resources::StallNudgePolicy> {
    convoy.workflow().stall_nudges.get(&format!("{vessel}/{role}"))
}

pub(super) fn idle_grace_seconds(convoy: &ConvoyRead, vessel: &str, role: &str) -> u32 {
    nudge_policy(convoy, vessel, role).and_then(|policy| policy.idle_grace_seconds).unwrap_or(DEFAULT_IDLE_GRACE_SECONDS)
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
    convoy: &ConvoyRead,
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
            flotilla_resources::promises::owned(&convoy.launch.promises, &rule.to.vessel, &rule.to.role).iter().any(|promise| {
                !promise.state.terminal() && promise.submissions.last().is_some_and(|submission| submission.names(rejected, forges))
            })
        });
    let active_field = promise_rejection
        || is_conflict_probe(leaf)
        || is_merged_settlement_probe(leaf)
        || (matches!(leaf.address, LeafAddress::ChangeRequest { .. })
            && matches!(leaf.field_path.as_str(), ".checks" | ".review.actionable-at-head"));
    launch_underway(convoy.phase)
        && active_field
        && convoy.crew.get(&rule.to.vessel).and_then(|crew| crew.get(&rule.to.role)).is_some_and(|work| {
            work.finished_at.is_none()
                && (is_conflict_probe(leaf)
                    || ((promise_rejection || is_merged_settlement_probe(leaf)) && work.phase == CrewWorkPhase::Stalled)
                    || matches!(work.phase, CrewWorkPhase::Working | CrewWorkPhase::Interrupted)
                    || (work.phase == CrewWorkPhase::Stalled && judged_stall(convoy, &rule.to.vessel, &rule.to.role)))
        })
}

/// The sessions of the crews of `convoys`, each convoy's read once; and why each crew that does not
/// read did not, which costs no other convoy its own.
fn sessions_of<'c>(
    reads: &dyn LifecycleReads,
    convoys: impl IntoIterator<Item = &'c String>,
) -> (Vec<CrewSession>, HashMap<String, String>) {
    let (mut sessions, mut unread) = (Vec::new(), HashMap::new());
    for convoy in convoys.into_iter().collect::<HashSet<_>>() {
        match crew_sessions::of_convoy(reads, convoy) {
            Ok(read) => sessions.extend(read),
            Err(error) => {
                tracing::debug!(%convoy, %error, "its crew does not read");
                unread.insert(convoy.clone(), error);
            }
        }
    }
    (sessions, unread)
}

/// One judging tick's request snapshot of the watched kinds.
pub(super) struct StallInputs {
    projects: Arc<flotilla_resources::ReadResourceList<flotilla_resources::Project>>,
    available_convoys: flotilla_resources::held_convoys::SharedConvoys,
    /// The sessions of the convoys this pass judges and of those supervising them; no other
    /// convoy's are read.
    pub(super) sessions: Vec<CrewSession>,
    /// Those of them whose crew does not read, and why. A supervisor among them reads absent.
    unread_crews: HashMap<String, String>,
    /// The vessels of the convoys this pass judges; no other convoy's are read.
    vessels: Vec<VesselRead>,
    observation_list: Arc<flotilla_resources::ReadResourceList<flotilla_resources::ChangeRequest>>,
    forges: Vec<flotilla_resources::ForgeSpec>,
    messages: Vec<flotilla_messaging::SeatMessage>,
    cascade: flotilla_store::CascadeCatalog,
    reads: Arc<dyn LifecycleReads>,
    /// What a stall's ladder is routed by, read for the first stall the pass finds.
    routes: tokio::sync::OnceCell<StallRoutes>,
}

struct StallRoutes {
    receivers: flotilla_messaging::MessageReceiverSnapshot,
    declarations: flotilla_store::CascadeDeclarations,
}

impl StallInputs {
    async fn routes(&self, namespace: &str) -> Result<super::supervision::SupervisionRoutes<'_>, String> {
        let read = || async {
            let receivers = flotilla_messaging::MessageReceiverSnapshot::resolving(self.available_convoys.clone(), Arc::clone(&self.reads));
            let declarations = flotilla_store::CascadeDeclarations::load(&self.cascade, namespace).await;
            declarations.map(|declarations| StallRoutes { receivers, declarations }).map_err(|error| error.to_string())
        };
        let StallRoutes { receivers, declarations } = self.routes.get_or_try_init(read).await?;
        Ok(super::supervision::SupervisionRoutes { declarations, receivers })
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

    /// Judges again when a launch of one of `convoys` starts, fails or ends.
    fn awaits(&self, convoys: BTreeSet<String>) {
        self.waits.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).awaited.extend(convoys);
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
    waiting: SeatWaits,
    holding: bool,
}

/// One subscription row's judgement.
enum RowJudgement {
    Able,
    Unable(String, StallEvidenceSource),
    /// Its seat is idle, and what it waits for gives it its next turn.
    Waiting,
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
    convoy: &ConvoyRead,
    unable: Vec<(&'a LeafSubscriptionRow, String, StallEvidenceSource)>,
    holding: bool,
    unmoved: bool,
    stuck: bool,
    seats_stuck: bool,
) -> BTreeMap<Option<(String, String)>, Option<StallCause<'a>>> {
    let mut causes = BTreeMap::new();
    for (row, evidence, source) in unable {
        let crew = source == StallEvidenceSource::Crew;
        // Only a person can move a seat at a permission prompt, or one that refuses its turns, whatever
        // the convoy's others do meanwhile (#6005).
        let person = stall_evidence::asked(&evidence).flatten().is_some() || stall_evidence::refused(&evidence).is_some();
        let seat_owes = seats_stuck && matches!(row.maker, LeafMaker::Actor { .. });
        if !(stuck || seat_owes || (holding && (crew || person))) {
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
        convoy.notes.stalls.iter().filter(|stalled| stalled.source == StallEvidenceSource::Crew && declared_seat_stalled(convoy, stalled))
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
                // A failed read is not held: the convoy is judged again after a while, and reads it again.
                Err(error) => {
                    tracing::debug!(session = name, %error, "stall judgement has no AgentSession");
                    tick.retry();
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

    /// Withdraws the stall records about the convoy and its seats that its notes no longer hold; a
    /// failed withdrawal is judged again after a while.
    async fn end_settled_stalls(&self, tick: StallTick<'_>, convoy: &ConvoyRead) {
        if let Err(error) = self.subscriptions.end_unheld_stalls(tick.namespace, convoy).await {
            tracing::warn!(namespace = tick.namespace, convoy = %convoy.name(), %error, "ending settled stall records failed");
            tick.retry();
        }
    }

    /// Judge locally authored convoys using the caller's current row snapshot.
    /// Obsolete, removed, or replica-only snapshots are skipped; the caller's
    /// convoy-watch handler must refresh the map and rebuild its rows.
    pub(super) async fn judge_stalls(&self, namespace: &str, convoys: &HashMap<String, Arc<ConvoyRead>>) -> Result<(), String> {
        self.judge_stalls_at(namespace, convoys, self.subscriptions.inner.clock.now()).await
    }

    /// Judges every convoy of `convoys` at `now`, reading each one's seats' messages.
    pub(super) async fn judge_stalls_at(
        &self,
        namespace: &str,
        convoys: &HashMap<String, Arc<ConvoyRead>>,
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
        convoys: &HashMap<String, Arc<ConvoyRead>>,
        now: DateTime<Utc>,
        schedule: &mut StallSchedule,
    ) -> Result<(), String> {
        let held = convoys.iter().map(|(name, convoy)| (name, convoy.is_over())).collect();
        let pass = schedule.take(&held, now);
        if pass.is_empty() {
            return Ok(());
        }
        tracing::debug!(%now, judged = ?pass.judged, due = ?pass.due, "the stall judge passes");
        let primitives = self.subscriptions.message_primitives();
        if let Some(wait) = primitives.delivery_wait(namespace).await? {
            // The designation's change judges them.
            tracing::debug!(namespace, %wait, "stall judging waits");
            schedule.put_back(pass);
            return Ok(());
        }
        // Until the stalls open before the start are noted again, a crew waiting on one reads idle.
        if let Err(error) = off_frame(|| self.subscriptions.restore_stalls(namespace)).await {
            tracing::warn!(namespace, %error, "the open stalls could not be read; judging waits a while");
            schedule.put_back(pass);
            schedule.namespace_waits(Waits { due: Some(now + RETRY_AFTER), ..Waits::default() });
            return Ok(());
        }
        let rows = self.subscriptions.rows_of(namespace, &pass.judged).await;
        let inputs = off_frame(|| self.read_stall_inputs(namespace, convoys, &pass, &rows, schedule)).await?;
        let available_convoys = &inputs.available_convoys;
        self.subscriptions.inner.supervisor_context.lock().await.retain(|(ns, name, _), _| ns != namespace || convoys.contains_key(name));
        let current =
            available_convoys.iter().filter(|convoy| convoy.here).map(|convoy| (convoy.name(), convoy)).collect::<HashMap<_, _>>();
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
        // What a person was told of a launch that could not be judged goes with the launch.
        for (name, _) in schedule.unjudged.extract_if(|name, _| !convoys.contains_key(name)) {
            self.told_of_convoy(namespace, &name).await;
        }
        // A launch no longer judged here has ended: its seat holds no stall.
        let gone: Vec<_> = (self.subscriptions.inner.operator_told.lock().await.seats.keys())
            .filter(|(ns, name)| ns == namespace && !convoys.contains_key(name))
            .map(|(_, name)| name.clone())
            .collect();
        for name in gone {
            let Some(_records) = self.subscriptions.inner.stall_records.try_hold(&name) else { continue };
            self.settle_operator_attention(tick, &name, None).await;
        }
        // Before the convoys are judged: the ladder reads whether a starting session was asked.
        self.tell_starters(namespace, now, convoys, available_convoys, &namespace_waits).await;
        for convoy in convoys.values().filter(|convoy| pass.judged.contains(convoy.name())) {
            // Rows belong to the convoy as the caller read it. A judge tick can win the select before
            // the change that follows; do not publish a new episode from that stale read. The change
            // will rebuild the rows. Only its home judges a convoy: one no longer listed here must not
            // be actuated from an old caller map.
            if current.get(convoy.name()) != Some(&convoy) {
                tracing::debug!(namespace, convoy = %convoy.name(), "skipping an obsolete or non-local convoy read");
                continue;
            }
            let lost = off_frame(|| self.stall_lost_works(tick, convoy)).await;
            // A crew of its own is declaring a stall, which may wait on a slow send; the end of that
            // wakes the judge.
            let Some(_records) = self.subscriptions.inner.stall_records.try_hold(convoy.name()) else {
                tracing::debug!(namespace, convoy = %convoy.name(), "its stalls are judged once the one being declared is noted");
                schedule.put_back_convoy(&pass, convoy.name());
                continue;
            };
            // One noted since the convoy was read is judged from the read its note changes.
            if !convoy.is_over() && self.subscriptions.held_stalls(convoy) != convoy.notes.stalls {
                schedule.put_back_convoy(&pass, convoy.name());
                continue;
            }
            let waits = std::sync::Mutex::new(Waits::default());
            let first = pass.first.contains(convoy.name());
            let tick = StallTick { waits: &waits, first, ..tick };
            let judged = match lost {
                Ok(()) => self.judge_readable(tick, convoy).await,
                Err(error) => self.unread(convoy, error),
            };
            match judged {
                Ok(true) => {
                    if schedule.unjudged.remove(convoy.name()).is_some() {
                        self.replace_unjudged(tick, convoy).await;
                    }
                    schedule.waits(convoy.name(), waits.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner()));
                }
                Ok(false) => {}
                Err(error) => self.skip_unjudged(namespace, convoy, error, now, &pass, schedule).await,
            }
        }
        schedule.namespace_waits(namespace_waits.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner()));
        schedule.hold_readings(readings.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner()));
        Ok(())
    }

    /// Passes by `convoy`, which could not be judged for `error`, so the others are. Whoever dispatched it
    /// is told why, once for each reason: no stall of it is told meanwhile.
    async fn skip_unjudged(
        &self,
        namespace: &str,
        convoy: &ConvoyRead,
        error: String,
        now: DateTime<Utc>,
        pass: &Pass,
        schedule: &mut StallSchedule,
    ) {
        let name = convoy.name();
        tracing::warn!(namespace, convoy = %name, %error, "the convoy could not be judged; it is passed by for a while");
        schedule.failed(pass, name, now);
        if schedule.unjudged.get(name) == Some(&error) {
            return;
        }
        let fact = Fact::Stalled { convoy: name.to_owned(), role: None, person: None };
        let reason = format!("Whether this convoy is stalled cannot be judged, so nobody is told if it is: {error}");
        if let Err(untold) = self.subscriptions.inner.reads.attentions.raise(namespace, &Attention::new(fact, reason, now)).await {
            tracing::warn!(namespace, convoy = %name, error = %untold, "nobody could be told");
            return;
        }
        schedule.unjudged.insert(name.to_owned(), error);
        // It replaced what they were told of a stall of the whole convoy, if they were.
        let key = (namespace.to_owned(), name.to_owned());
        if let Some(roles) = self.subscriptions.inner.operator_told.lock().await.seats.get_mut(&key) {
            roles.remove(&None);
        }
    }

    /// Replaces what a person was told of `convoy` not being judged, now that it was: by the stall of the
    /// whole convoy, told under the same subject, if one is with them, and by nothing otherwise.
    async fn replace_unjudged(&self, tick: StallTick<'_>, convoy: &ConvoyRead) {
        self.told_of_convoy(tick.namespace, convoy.name()).await;
        let stalls = self.subscriptions.held_stalls(convoy);
        let Some(held) = stalls.about(None).filter(|held| at_operator(held)) else {
            return self.settle_operator_attention(tick, convoy.name(), Some(convoy)).await;
        };
        let policy = match tick.inputs.routes(tick.namespace).await {
            Ok(routes) => super::supervision::supervision_policy(routes, convoy, &tick.inputs.projects.items, None),
            Err(error) => Err(error),
        };
        // Where the ladder does not read, whoever dispatched the convoy is told.
        let policy = policy.unwrap_or_default();
        self.tell_operator(tick, convoy, held, policy.iter().rev().find_map(named_person)).await;
    }

    /// A person holds something told under convoy `name`, which is withdrawn once no stall of it is theirs.
    async fn told_of_convoy(&self, namespace: &str, name: &str) {
        let key = (namespace.to_owned(), name.to_owned());
        self.subscriptions.inner.operator_told.lock().await.seats.entry(key).or_default().insert(None);
    }

    /// Judges `convoy`, unless a record of its crew's does not read; whether it did.
    async fn judge_readable(&self, tick: StallTick<'_>, convoy: &ConvoyRead) -> Result<bool, String> {
        let namespace = tick.namespace;
        // Whether its crew holds an undelivered turn or a question is not known (#5339).
        let seats = flotilla_resources::convoy_crew_seats(convoy);
        let unread = self.subscriptions.message_primitives().unread_seats(namespace, &seats).await.map_err(|error| error.to_string())?;
        if let Some((seat, reason)) = unread.first_key_value() {
            tracing::debug!(convoy = %convoy.name(), %seat, %reason, "its stalls are not judged while a message to its crew does not read");
            return Ok(false);
        }
        // Nor whether a crew whose vessel or session does not read is at work.
        let crew = flotilla_resources::unreadable::crew_of(self.subscriptions.inner.lifecycle_reads.as_ref(), convoy.name())?;
        if let Some(unread) = crew {
            tracing::debug!(convoy = %convoy.name(), %unread, "its stalls are not judged while its crew does not read");
            return Ok(false);
        }
        if let Some(error) = tick.inputs.unread_crews.get(convoy.name()) {
            return Err(error.clone());
        }
        if let Err(error) = self.judge_convoy_stall(tick, convoy).await {
            return self.unread(convoy, error);
        }
        Ok(true)
    }

    /// That `convoy` was not judged, where `error` refuses a checkout or an environment of its own that
    /// does not read: that record's next entry judges it again. Any other error is passed on.
    fn unread(&self, convoy: &ConvoyRead, error: String) -> Result<bool, String> {
        let reads = self.subscriptions.inner.lifecycle_reads.as_ref();
        let sets = [RecordSet::Checkouts, RecordSet::Clones, RecordSet::Environments];
        if refused_by(reads, &record_codes(reads, &sets), &error).is_none() {
            return Err(error);
        }
        tracing::debug!(convoy = %convoy.name(), %error, "its stalls are not judged while a record of its own does not read");
        Ok(false)
    }

    /// Stalls, once, a seat of each work of `convoy` no more vessels are asked for, for whoever
    /// supervises it to have it tried again, and ends such a stall once more are asked for. It began as
    /// the last vessel was lost, so one noted again after a start is known by that.
    async fn stall_lost_works(&self, tick: StallTick<'_>, convoy: &ConvoyRead) -> Result<(), String> {
        let held = self.subscriptions.held_stalls(convoy);
        let lost = |read: &VesselRead| read.phase == flotilla_resources::VesselPhase::Lost;
        let any_lost = vessel_reads::crewed(convoy, &tick.inputs.vessels).values().any(lost);
        if convoy.is_over() || !any_lost && held.iter().next().is_none() {
            return Ok(());
        }
        let reads = self.subscriptions.inner.lifecycle_reads.as_ref();
        let launches = reads.vessels()?.of_convoy(convoy.name())?;
        let given_up = flotilla_resources::relaunches::given_up(reads, convoy, &launches)?;
        for stall in held.iter().filter(|stall| stall.source == StallEvidenceSource::Crew) {
            let Some((work, role)) = stall.seat().filter(|(work, _)| !given_up.contains_key(*work)) else { continue };
            let of_a_loss = |launch: &flotilla_resources::vessel_records::VesselRecord| {
                launch.work() == work
                    && launch.since == stall.began_at
                    && matches!(launch.reading, flotilla_protocol::LifecycleReading::Lost { .. })
            };
            if launches.iter().any(of_a_loss) {
                self.note(convoy.name(), &NotePatch::EndStall { seat: owned_seat(Some((work, role))) })?;
            }
        }
        for (work, loss) in given_up {
            let Some(role) = unsettled_seat(convoy, &work) else { continue };
            if held.about(Some((&work, role))).is_some_and(|stall| stall.began_at >= loss.at) {
                continue;
            }
            let stall = DeclaredStall {
                role: role.to_owned(),
                vessel: work,
                at: loss.at,
                reason: flotilla_protocol::StallReason::Infra,
                proposed_disposition: Some(flotilla_protocol::StallProposedDisposition::Resume),
                message: loss.reason.unwrap_or_default(),
            };
            self.subscriptions.declare_stall(tick.namespace, convoy.name(), stall).await?;
        }
        Ok(())
    }

    /// The judged convoys' seats' messages: those `schedule` holds, read again for each seat
    /// whose messages changed, or whose named turns differ from the last read's.
    async fn seat_messages(
        &self,
        namespace: &str,
        convoys: &HashMap<String, Arc<ConvoyRead>>,
        pass: &Pass,
        schedule: &mut StallSchedule,
    ) -> Result<Vec<flotilla_messaging::SeatMessage>, String> {
        // The judge reads only the messages to the convoys' crew members, and the turns their
        // statuses name, each held by the seat it went to.
        let mut unread: Vec<(String, bool, Vec<String>)> = Vec::new();
        for convoy in pass.judged.iter().filter_map(|name| convoys.get(name)) {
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
            schedule.seats(convoy.name(), seats.keys().cloned().collect());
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
    pub(super) async fn read_stall_inputs(
        &self,
        namespace: &str,
        convoys: &HashMap<String, Arc<ConvoyRead>>,
        pass: &Pass,
        rows: &[LeafSubscriptionRow],
        schedule: &mut StallSchedule,
    ) -> Result<StallInputs, String> {
        let cell = self.views(namespace).await?;
        let views = cell.get().expect("initialized views");
        let mut snapshot = flotilla_store::ViewSnapshot::new(Some(self.subscriptions.inner.reads.home.clone()));
        let projects = views.projects.snapshot(namespace, &mut snapshot).await.map_err(|error| error.to_string())?;
        let available_convoys = self.subscriptions.listed_convoys()?;
        let reads = Arc::clone(&self.subscriptions.inner.lifecycle_reads);
        let supervisors = rows.iter().filter_map(|row| match &row.maker {
            LeafMaker::Supervisor { convoy, .. } => Some(convoy),
            _ => None,
        });
        let (sessions, unread_crews) = sessions_of(reads.as_ref(), pass.judged.iter().chain(supervisors));
        let read = available_convoys.iter().map(AsRef::as_ref);
        let vessels = vessel_reads::listed_of(reads.as_ref(), &pass.judged, read)?;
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
        // Charter notifications follow the projects, the crews and the designation.
        let told = match &pass.charter {
            Charter::Nobody => None,
            // One whose crew does not read is told once it does.
            Charter::Of(names) => Some(sessions_of(reads.as_ref(), names).0),
            Charter::Everyone => Some(crew_sessions::listed(reads.as_ref())?),
        };
        if let Some(told) = told {
            let notices = self.subscriptions.message_primitives().charter_notices(namespace);
            let notified = flotilla_messaging::reconcile_charter_notifications(
                notices.as_ref(),
                self.subscriptions.inner.charter_brief_renderer.as_ref(),
                &cascade.sources(),
                &available_convoys,
                &told,
                &projects,
            )
            .await;
            // Whoever was told is not told again; the rest are told by the next pass.
            if let Err(error) = notified {
                tracing::warn!(namespace, %error, "some crews were not told of their charter; the next pass tells them");
                schedule.charter_untold(&pass.charter);
            }
        }
        let routes = tokio::sync::OnceCell::new();
        Ok(StallInputs {
            projects,
            available_convoys,
            sessions,
            unread_crews,
            vessels,
            observation_list,
            forges,
            messages,
            cascade,
            reads,
            routes,
        })
    }

    /// Judges one locally authored convoy and writes its stall status.
    async fn judge_convoy_stall(&self, tick: StallTick<'_>, convoy: &ConvoyRead) -> Result<(), String> {
        let projects = &tick.inputs.projects;
        // A new turn or the launch's end may have closed a told stall since it was last judged.
        self.settle_operator_attention(tick, convoy.name(), Some(convoy)).await;
        let Some(crew) = self.observe_convoy_crew(tick, convoy).await? else { return Ok(()) };
        let ConvoyCrew { sessions: selected_sessions, vessels: selected_vessels, mut obligations, waiting, holding } = crew;
        if holding {
            self.judge_suspensions(tick, convoy, &selected_sessions, &selected_vessels).await;
        }
        let verdict = self.judge_convoy_rows(tick, convoy, &selected_sessions, &selected_vessels, &waiting, &mut obligations).await?;
        let RowsVerdict { progress_changed, unable, able, unknown, moved_beyond_observation, actionable_rows } = verdict;
        // Nothing can move the convoy: no maker is able, and none is still to be judged.
        let unmoved = holding && !able && !unknown;
        let stuck = unmoved && (!launch_underway(convoy.phase) || actionable_rows > 0);
        // Nothing but the forge can move it. An armed seat owes work (a turn delivered after its
        // submissions, an open promise); that the forge could still merge or close its PR does
        // not answer it (GitHub run GH-3).
        let seats_stuck = holding && !moved_beyond_observation && (!launch_underway(convoy.phase) || actionable_rows > 0);
        let mut next = Stalls::default();
        for (seat, cause) in stall_causes(convoy, unable, holding, unmoved, stuck, seats_stuck) {
            let seat = seat.as_ref().map(|(work, role)| (work.as_str(), role.as_str()));
            let held = convoy.notes.stalls.about(seat);
            // A convoy waiting for capacity has a host to move it, and says so itself.
            if seat.is_none() && held.is_some_and(|held| held.cause == Some(flotilla_resources::StallCause::Capacity)) {
                continue;
            }
            // A consumed ladder stays consumed until the crew makes progress, or comes to need a
            // person for another reason.
            let needs = |evidence: &str| {
                (stall_evidence::asked(evidence).map(|asked| asked.map(str::to_owned)), stall_evidence::refused(evidence).is_some())
            };
            let same = |held: &StalledCondition| cause.as_ref().is_none_or(|cause| needs(&cause.evidence) == needs(&held.evidence));
            let spent = held.filter(|held| held.supervision_exhausted && !progress_changed && launch_underway(convoy.phase));
            let spent = spent.filter(|held| same(held));
            // An answer in the inbox takes the entry there and leaves the prompt open (#6051).
            let taken =
                match held.filter(|held| at_operator(held) && cause.as_ref().is_some_and(|cause| same_prompt(held, &cause.evidence))) {
                    Some(held) if self.subscriptions.entry_taken(tick.namespace, convoy, held).await? => Some(held),
                    _ => None,
                };
            if let Some(held) = spent.filter(|_| taken.is_none()) {
                next.set(held.clone());
                continue;
            }
            let routes = tick.inputs.routes(tick.namespace).await?;
            let policy = super::supervision::supervision_policy(routes, convoy, &projects.items, held.and_then(|held| held.seat()))?;
            if let Some(held) = taken {
                self.tell_operator(tick, convoy, held, policy.iter().rev().find_map(named_person)).await;
            }
            if let Some(held) = spent {
                next.set(held.clone());
                continue;
            }
            let condition = self.next_stall_condition(tick, convoy, &selected_sessions, &mut obligations, cause, held, &policy).await?;
            next.set(condition);
        }
        // A held stall judged from nothing this tick stays while something still holds it; another
        // seat's stall never replaces it.
        for held in &convoy.notes.stalls {
            // The Convoy controller owns a capacity wait: it sets and
            // clears it as the host's slots change (#4038).
            let kept = next.about(held.seat()).is_none()
                && (held.cause == Some(flotilla_resources::StallCause::Capacity)
                    || (launch_underway(convoy.phase)
                        && actionable_rows > 0
                        && (held.supervisor.is_some()
                            || (held.rung == StallRung::Operator
                                && held.source == StallEvidenceSource::Crew
                                && declared_seat_stalled(convoy, held)))));
            if kept {
                next.set(held.clone());
            }
        }
        if convoy.notes.waiting != waiting.shown {
            self.note(convoy.name(), &NotePatch::SetWaiting { waiting: waiting.shown })?;
        }
        self.write_stall_status(tick, convoy, obligations, next).await
    }

    /// What each idle seat of the convoy waits for that will give it its next turn (#5617): the
    /// checks running at the head of its change request, a person's reply to what it sent them, or
    /// the runs its agent left in the background, the end of each of which starts a turn (#6114).
    /// A seat whose agent works, needs input, was stopped by its harness, or declared a stall waits
    /// for none of them.
    async fn seats_waiting(
        &self,
        tick: StallTick<'_>,
        convoy: &ConvoyRead,
        sessions: &BTreeMap<String, CrewSession>,
    ) -> Result<SeatWaits, String> {
        let mut waiting = SeatWaits::default();
        for session in sessions.values().filter(|session| session.is_running()) {
            let (Some(vessel), role) = (session.work(), session.role()) else { continue };
            let idle = self.agent_view(tick, session).is_some_and(|agent| {
                agent.current
                    && agent.reading.stop_notice.is_none()
                    && matches!(agent.live_activity(), Some(AgentActivity::Idle | AgentActivity::Interrupted))
            });
            let settled = |phase| matches!(phase, CrewWorkPhase::Done | CrewWorkPhase::Failed | CrewWorkPhase::HandedBack);
            if !idle || declared_stall(convoy, vessel, role).is_some() || convoy.seat(vessel, role).is_none_or(|work| settled(work.phase)) {
                continue;
            }
            let running = Self::checks_running(tick, convoy, vessel, role);
            let short = |request| subject_for(request).map(|subject| subject.short(&flotilla_protocol::ReferenceContext::default()));
            let mut waits =
                running.iter().map(|request| Ok(format!("checks on {}", short(request)?))).collect::<Result<Vec<_>, String>>()?;
            let seat = crew_role_address(&convoy.launch.project, convoy.name(), vessel, role);
            // One that does not read holds up no judging: the seat is judged as if it awaits nobody.
            let people = self.subscriptions.message_primitives().awaited_people(tick.namespace, &seat).await.unwrap_or_else(|error| {
                tracing::warn!(%seat, %error, "whom an idle crew awaits a reply from does not read");
                Vec::new()
            });
            waits.extend(people.iter().map(|person| format!("a reply from {person}")));
            if let Some(runs) = session.own_runs() {
                // Their harness tells when one ends, but not that one hangs, or watches for what never comes.
                let overdue_at = runs.since + TURN_INACTIVITY_BOUND;
                if waits.is_empty() && tick.now >= overdue_at {
                    waiting.overdue.insert((vessel.to_owned(), role.to_owned()), runs.describe());
                }
                tick.seat_due(Some(session), overdue_at);
                waits.push(runs.describe());
            }
            if !waits.is_empty() {
                waiting.shown.entry(vessel.to_owned()).or_default().insert(role.to_owned(), waits.join(", "));
            }
        }
        Ok(waiting)
    }

    /// The open change requests of seat `vessel`/`role` whose checks run at their head, as last
    /// observed: those it submitted, and those whose settled checks a turn rule tells it of.
    fn checks_running(tick: StallTick<'_>, convoy: &ConvoyRead, vessel: &str, role: &str) -> Vec<flotilla_address::Address> {
        use flotilla_resources::{ChangeRequestStatus, ObservedChangeRequestState as State, ObservedChecks};
        let forges = tick.inputs.forges.as_slice();
        let submitted = submitted_change_requests(convoy, forges).filter(|(work, member, _)| *work == vessel && *member == role);
        let told = tick
            .rows
            .iter()
            .filter(|row| {
                row.namespace == tick.namespace
                    && matches!(&row.watcher, LeafWatcher::TurnDelivery { convoy: name, rule, .. }
                        if name == convoy.name() && rule.to.vessel == vessel && rule.to.role == role)
            })
            .flat_map(|row| &row.leaves)
            .filter(|leaf| leaf.field_path == ".checks")
            .filter_map(|leaf| leaf_address(&leaf.address, forges).ok());
        let requests: BTreeSet<_> = submitted.map(|(_, _, request)| request).chain(told).collect();
        let runs = |status: &ChangeRequestStatus| {
            matches!(status.state.value, Some(State::Open | State::Draft)) && status.checks.value == Some(ObservedChecks::Pending)
        };
        let status = |request: &_| tick.progress_observations.get(record_name(request)?.as_str())?.status.as_ref();
        requests.into_iter().filter(|request| status(request).is_some_and(runs)).collect()
    }

    /// Suspends each seat's vessel its crew has left idle waiting for a delivery, and resumes one
    /// a message waits on.
    async fn judge_suspensions(
        &self,
        tick: StallTick<'_>,
        convoy: &ConvoyRead,
        sessions: &BTreeMap<String, CrewSession>,
        vessels: &BTreeMap<String, VesselRead>,
    ) {
        for crew in sessions.values() {
            let (Some(work), role) = (crew.work(), crew.role()) else { continue };
            let Some(vessel) = super::suspension::seat_vessel(vessels, work) else { continue };
            let receiver = crew_role_address(&convoy.launch.project, convoy.name(), work, role);
            let message_waiting = tick.inputs.messages.iter().any(|message| message.seat == receiver && message.phase.is_waiting());
            let agent = self.agent_view(tick, crew);
            let seat = super::suspension::Seat { session: crew, vessel, agent: agent.as_ref(), message_waiting };
            if let Some(at) = self.subscriptions.judge_suspension(tick.namespace, tick.now, seat).await {
                tick.seat_due(Some(crew), at);
            }
        }
    }

    /// The convoy's crew sessions and vessels, with its turn-hook health and a working stall
    /// source observed; none once the convoy has nothing left to judge. It runs for every judged
    /// convoy, so its steps are awaited in place rather than boxed.
    async fn observe_convoy_crew(&self, tick: StallTick<'_>, convoy: &ConvoyRead) -> Result<Option<ConvoyCrew>, String> {
        let (selected_sessions, selected_vessels) = self.observe_crew_progress(tick, convoy).await?;
        let mut obligations = convoy.notes.nudge_obligations.clone();
        let holding = launch_underway(convoy.phase) || convoy.phase == ConvoyPhase::Landing;
        if holding {
            self.observe_turn_hook_health(tick, convoy, &selected_sessions).await?;
        }
        let waiting = if holding { self.seats_waiting(tick, convoy, &selected_sessions).await? } else { SeatWaits::default() };
        if self.clear_working_source_stall(tick, convoy, &selected_sessions, &waiting, &mut obligations).await? {
            return Ok(None);
        }
        // An ended launch's records are settled on the change that ended it; it is judged on
        // nothing else.
        if !holding && convoy.notes.stalls.is_empty() {
            self.end_settled_stalls(tick, convoy).await;
            return Ok(None);
        }
        Ok(Some(ConvoyCrew { sessions: selected_sessions, vessels: selected_vessels, obligations, waiting, holding }))
    }

    /// The convoy's crew sessions and vessels, after observing its queued turns and launch
    /// progress.
    async fn observe_crew_progress(&self, tick: StallTick<'_>, convoy: &ConvoyRead) -> Result<ConvoyChildren, String> {
        let StallTick { now, .. } = tick;
        let messages = &tick.inputs.messages;
        let selected_sessions = crew_sessions::crew(convoy, tick.inputs.sessions.iter());
        self.observe_queued_turns_from_messages(convoy, &selected_sessions, messages, now).await?;
        let selected_vessels = vessel_reads::crewed(convoy, &tick.inputs.vessels);
        self.observe_launch_progress(tick, convoy, &selected_vessels, &selected_sessions).await?;
        Ok((selected_sessions, selected_vessels))
    }

    /// Records which crew sessions lack a turn hook, skipping no-op writes.
    async fn observe_turn_hook_health(
        &self,
        tick: StallTick<'_>,
        convoy: &ConvoyRead,
        selected_sessions: &BTreeMap<String, CrewSession>,
    ) -> Result<(), String> {
        let StallTick { now, .. } = tick;
        let mut missing_hooks = Vec::new();
        for crew in selected_sessions.values() {
            let agent = self.agent_view(tick, crew);
            if let Some(deadline) = missing_turn_hook_deadline(crew, agent.as_ref()) {
                tick.seat_due(Some(crew), deadline);
            }
            missing_hooks.extend(missing_turn_hook(crew, agent.as_ref(), now));
        }
        missing_hooks.sort();
        let reason = (!missing_hooks.is_empty()).then(|| missing_hooks.join("\n"));
        let prior = convoy.notes.attention.as_ref().filter(|attention| attention.source == ConvoyAttention::MISSING_TURN_HOOK_SOURCE);
        // Skip no-op writes here; the patch repeats the source guard after
        // an optimistic retry so concurrent settlement attention stays intact.
        if convoy.notes.attention.as_ref().is_none_or(|attention| attention.source == ConvoyAttention::MISSING_TURN_HOOK_SOURCE)
            && prior.map(|attention| &attention.reason) != reason.as_ref()
        {
            self.note(convoy.name(), &NotePatch::ObserveTurnHookHealth { reason, observed_at: now })?;
        }
        Ok(())
    }

    /// Clears each supervised stall whose source crew is working again, or waits for what will give
    /// it its next turn; true once any is cleared.
    async fn clear_working_source_stall(
        &self,
        tick: StallTick<'_>,
        convoy: &ConvoyRead,
        selected_sessions: &BTreeMap<String, CrewSession>,
        waiting: &SeatWaits,
        obligations: &mut Vec<NudgeObligation>,
    ) -> Result<bool, String> {
        let StallTick { now, .. } = tick;
        let working = convoy
            .stalls()
            .filter(|stalled| stalled.supervisor.is_some() && stalled.source != StallEvidenceSource::Crew)
            .filter_map(stalled_source_actor)
            .filter(|(vessel, role)| {
                waiting.of(vessel, role) == SeatWait::Held
                    || selected_sessions.values().any(|session| {
                        session.seats(vessel, role)
                            && self.agent_view(tick, session).is_some_and(|agent| actor_is_working(&agent, obligations, vessel, role, now))
                    })
            })
            .collect::<Vec<_>>();
        if working.is_empty() {
            return Ok(false);
        }
        if convoy.notes.nudge_obligations != *obligations {
            self.note(convoy.name(), &NotePatch::SetNudgeObligations { obligations: std::mem::take(obligations) })?;
        }
        for seat in &working {
            self.note(convoy.name(), &NotePatch::EndStall { seat: owned_seat(Some(*seat)) })?;
        }
        self.end_settled_stalls(tick, convoy).await;
        Ok(true)
    }

    /// Judges the convoy's subscription rows: whether any maker is able, unable or unknown.
    async fn judge_convoy_rows<'a>(
        &self,
        tick: StallTick<'a>,
        convoy: &ConvoyRead,
        selected_sessions: &BTreeMap<String, CrewSession>,
        selected_vessels: &BTreeMap<String, VesselRead>,
        waiting: &SeatWaits,
        obligations: &mut Vec<NudgeObligation>,
    ) -> Result<RowsVerdict<'a>, String> {
        let StallTick { namespace, now, rows, .. } = tick;
        // The checkouts held for the convoy, read from the engine once a stall's progress needs them.
        let mut selected_checkouts: Option<BTreeMap<String, flotilla_resources::checkout_records::CheckoutRecord>> = None;
        let convoy_rows = rows.iter().filter(|row| {
                row.namespace == namespace
                    && (!launch_underway(convoy.phase) || !matches!(row.watcher, LeafWatcher::TurnDelivery { .. }))
                    && matches!(&row.watcher, LeafWatcher::ReconcilerWake { convoy: name } | LeafWatcher::TurnDelivery { convoy: name, .. } if name == convoy.name())
            }).collect::<Vec<_>>();
        obligations.retain(|obligation| match &obligation.maker {
            LeafMaker::Actor { vessel, role } => {
                !convoy.phase.is_terminal()
                    && !convoy.crew.get(vessel).and_then(|crew| crew.get(role)).is_some_and(|work| work.phase == CrewWorkPhase::Done)
            }
            _ => false,
        });
        let mut progress_changed = false;
        let mut unable = Vec::new();
        let mut able = false;
        let mut unknown = false;
        let mut waits = false;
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
                convoy.crew.get(work).and_then(|crew| crew.get(role)).is_some_and(|state| {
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
                        selected_sessions,
                        selected_vessels,
                        waiting.of(vessel, role),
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
                RowJudgement::Waiting => {
                    waits = true;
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
        // What a seat waits for moves the convoy, unless something else cannot move: another seat, or
        // the observer that would tell of the checks.
        able |= waits && unable.is_empty();
        Ok(RowsVerdict { progress_changed, unable, able, unknown, moved_beyond_observation, actionable_rows })
    }

    /// Judges an actor row from its crew session, recording its progress on its obligation.
    #[allow(clippy::too_many_arguments)]
    async fn judge_actor_row(
        &self,
        tick: StallTick<'_>,
        convoy: &ConvoyRead,
        selected_sessions: &BTreeMap<String, CrewSession>,
        selected_vessels: &BTreeMap<String, VesselRead>,
        wait: SeatWait<'_>,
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
                let history = convoy
                    .stalls()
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
                let (reads, holder) = (Arc::clone(&self.subscriptions.inner.lifecycle_reads), checkout_holder(convoy));
                let held = tokio::task::spawn_blocking(carry(move || reads.checkouts()?.held(&holder)))
                    .await
                    .map_err(|error| format!("held checkouts: {error}"))??;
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
            let receiver_address = crew_role_address(&convoy.launch.project, convoy.name(), vessel, role);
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
            // What it waited for is over: the turn that follows has the idle grace to reach it, as
            // the reply to a delivered message does.
            if wait == SeatWait::None && waits_in(&convoy.notes.waiting, vessel, role) {
                obligation.reply_after = Some(now);
            }
            let quiet_since = agent.as_ref().and_then(AgentActivityView::quiet_since).map(|quiet| match obligation.reply_after {
                Some(after) => quiet.max(after),
                None => quiet,
            });
            if let Some(deadline) = agent.as_ref().and_then(|agent| turn_inactivity_deadline(agent, obligation)) {
                tick.seat_due(session, deadline);
            }
            let turn_inactivity = agent.as_ref().and_then(|agent| turn_inactivity_reason(agent, obligation, now));
            let idle_grace = chrono::Duration::seconds(i64::from(idle_grace_seconds(convoy, vessel, role)));
            let lost_reason = session.filter(|session| session.state() == CrewState::Lost).and_then(CrewSession::not_running);
            let agent = agent.filter(|_| session.is_some_and(CrewSession::is_running));
            let crew_phase = convoy.crew.get(vessel).and_then(|crew| crew.get(role)).map(|work| work.phase);
            let launching = crew_phase == Some(CrewWorkPhase::Pending)
                && (session.is_none() || idle_since.is_some() || session.is_some_and(|session| session.state() == CrewState::Starting));
            // What the agent says of itself says more, where it says that it works, asks or was stopped.
            let speaks = agent.as_ref().is_some_and(|agent| {
                agent.current
                    && (agent.reading.stop_notice.is_some()
                        || matches!(agent.live_activity(), Some(AgentActivity::Working | AgentActivity::NeedsInput)))
            });
            let refuses = session.filter(|_| !speaks).and_then(CrewSession::refusal_evidence);
            if let Some(declared) = declared_stall(convoy, vessel, role) {
                // The crew's own stall note, whichever rung it has reached: its report, not the
                // diagnostics the judge added to the note's evidence.
                let report = convoy.crew.get(vessel).and_then(|crew| crew.get(role)).and_then(|work| work.message.clone());
                Err((report.unwrap_or_else(|| declared.evidence.clone()), StallEvidenceSource::Crew))
            } else if let Some(why) = refuses {
                // The message that waits would otherwise leave the seat unjudged until it is
                // delivered, which it never is (#6005).
                self.subscriptions.inner.unable_since.lock().await.remove(&row.id);
                Err((stall_evidence::refuses_turns(&why), StallEvidenceSource::Session))
            } else if convoy.phase == ConvoyPhase::Landing
                && convoy.work.get(vessel).is_some_and(|work| work.phase == WorkPhase::Complete)
                && session.is_none_or(|session| session.state() == CrewState::Stopped)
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
                            // A daemon that restarted since knows only that it asks: what it asked
                            // is in the stall noted then.
                            let reads = self.subscriptions.inner.lifecycle_reads.as_ref();
                            let asked = session.and_then(|session| session.permission_asked_now(reads));
                            let noted = convoy.notes.stalls.about(Some((vessel, role)));
                            let noted = noted.and_then(|stall| stall_evidence::asked(&stall.evidence)?);
                            Err((stall_evidence::needs_input(asked.as_deref().or(noted)), evidence_source))
                        } else if let Some(notice) = agent.reading.stop_notice.as_deref() {
                            // The harness's own notice that it stopped the turn, such as a usage
                            // limit, is stall evidence at once (#4906): no idle grace and no pending
                            // message brings that turn back, and the notice says why, never silence.
                            Err((stop_evidence(notice, agent.reading.stop_resets_at), evidence_source))
                        } else {
                            // A pending message's delivery judges the seat again.
                            match quiet_since {
                                _ if pending_message => return Ok(RowJudgement::Unknown),
                                _ if wait == SeatWait::Held => return Ok(RowJudgement::Waiting),
                                _ if matches!(wait, SeatWait::Overdue(_)) => {}
                                None => return Ok(RowJudgement::Unknown),
                                Some(since) if now.signed_duration_since(since) < idle_grace => {
                                    tick.seat_due(session, since + idle_grace);
                                    return Ok(RowJudgement::Unknown);
                                }
                                Some(_) => {}
                            }
                            let evidence = match wait {
                                SeatWait::Overdue(runs) => stall_evidence::own_runs(runs),
                                SeatWait::None | SeatWait::Held => "idle".into(),
                            };
                            Err((evidence, evidence_source))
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
            let session =
                tick.inputs.sessions.iter().find(|session| session.convoy() == Some(supervisor_convoy) && session.seats(vessel, role));
            let running = session.is_some_and(CrewSession::is_running);
            let agent = session.filter(|_| running).and_then(|session| self.agent_view(tick, session));
            match agent.as_ref().map(|agent| (agent, agent.live_activity())) {
                Some((agent, _)) if !agent.current => {
                    self.subscriptions.inner.unable_since.lock().await.remove(&row.id);
                    self.report_stale_attention(row, activity_source(agent)).await;
                    return RowJudgement::Unknown;
                }
                Some((_, Some(AgentActivity::Working))) => {
                    self.subscriptions.inner.unable_since.lock().await.remove(&row.id);
                    self.subscriptions.inner.stale_attention_reported.lock().await.remove(&row.id);
                    Ok(())
                }
                Some((agent, Some(activity @ (AgentActivity::Idle | AgentActivity::Interrupted)))) => {
                    self.subscriptions.inner.stale_attention_reported.lock().await.remove(&row.id);
                    let key = UnableEvidenceKey::Attention { state: activity_state(activity), source: activity_source(agent) };
                    // One sent the stall mid-turn takes it up after going idle.
                    let since = agent.reading.activity_since.map_or(row.created_at, |since| since.max(row.created_at));
                    if let Some(until) = self.maker_debouncing(row.id, key, since, TerminalAttention::DEBOUNCE_FOR, now).await {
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
                    match self.supervisor_readiness(tick, supervisor_convoy, vessel, role).await {
                        Ok(Readiness::Starting) => {
                            self.subscriptions.inner.unable_since.lock().await.remove(&row.id);
                            tick.awaits(BTreeSet::from([supervisor_convoy.to_owned()]));
                            return RowJudgement::Unknown;
                        }
                        Ok(Readiness::Absent) => {}
                        // Latent or ended: the turn it was sent starts it.
                        Ok(Readiness::Ready) | Err(_) => {
                            let absent = UnableEvidenceKey::Absent;
                            if let Some(until) =
                                self.maker_debouncing(row.id, absent, row.created_at, TerminalAttention::DEBOUNCE_FOR, now).await
                            {
                                tick.due(until);
                                return RowJudgement::Unknown;
                            }
                        }
                    }
                    Err(("supervisor session dead or absent".into(), StallEvidenceSource::Session))
                }
            }
        };
        RowJudgement::from(judgement)
    }

    /// Whether the supervisor at `vessel`/`role` of convoy `name` can take a turn, as the rung that
    /// names it reads.
    async fn supervisor_readiness(&self, tick: StallTick<'_>, name: &str, vessel: &str, role: &str) -> Result<Readiness, String> {
        let Some(convoy) = tick.inputs.available_convoys.iter().find(|convoy| convoy.name() == name) else { return Ok(Readiness::Absent) };
        let address = crew_role_address(&convoy.launch.project, name, vessel, role);
        let seat = tick.inputs.routes(tick.namespace).await?.receivers.seat_addressed(&address).map_err(|error| error.to_string())?;
        Ok(seat.map_or(Readiness::Absent, |seat| seat.readiness))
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
        convoy: &ConvoyRead,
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
            None => (Vec::new(), None, empty_row_evidence(convoy), StallEvidenceSource::LeafEngine),
        };
        // Another prompt is another stall, told anew: whoever was told of the last one, or set it
        // aside, has not seen it (#6051).
        let another =
            |prior: &StalledCondition| prior.at_prompt() && stall_evidence::asked(&evidence).is_some() && !same_prompt(prior, &evidence);
        let prior = held.filter(|prior| prior.leaves == leaves && prior.maker == maker && !another(prior));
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
                .and_then(|(vessel, role)| convoy.crew.get(vessel)?.get(role)?.message.clone())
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
            // noted it (GitHub run GH3-1). Nor can one at a prompt take the resumed turn (#6051).
            let answers = declared.is_none() && !condition.at_prompt();
            let resume_grace = convoy
                .seat(vessel, role)
                .filter(|work| matches!(work.phase, CrewWorkPhase::Working | CrewWorkPhase::Stalled) && answers)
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
            // A nudge is one more turn that a crew refusing its turns would refuse.
            let refuses = stall_evidence::refused(&condition.evidence).is_some();
            if idle_at.is_some() && declared.is_none() && !resume_grace && !refuses {
                let limit = nudge_policy(convoy, vessel, role).map_or(2, |policy| policy.max_per_episode) as usize;
                let grace_seconds = idle_grace_seconds(convoy, vessel, role);
                let delivery_failed =
                    prior.is_some_and(|stalled| stalled.rung == StallRung::Operator && stall_evidence::nudge_failed(&stalled.evidence));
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
                        let runs =
                            session.and_then(CrewSession::own_runs).filter(|_| stall_evidence::waits_for_own_runs(&condition.evidence));
                        let runs = runs.map(BackgroundRuns::counted);
                        let delivered =
                            off_frame(|| self.deliver_stall_nudge(tick, convoy, vessel, role, leaf, nudges, &episode, runs)).await?;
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
                                condition.evidence = stall_evidence::not_nudged(&condition.evidence, &error);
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
            || stall_evidence::asked(&condition.evidence).is_some()
            || (condition.rung == StallRung::Operator && !condition.nudge_history.is_empty())
            || (condition.rung == StallRung::Operator
                && matches!(condition.maker, Some(LeafMaker::Actor { .. }))
                && (condition.evidence == "idle" || stall_evidence::waits_for_own_runs(&condition.evidence))
                && condition.nudge_history.is_empty());
        if needs_supervisor && !awaiting_resumed_turn && !stall_evidence::nudge_failed(&condition.evidence) {
            let start = prior.and_then(|stalled| stalled.supervision_index.map(|index| index + 1)).unwrap_or(0);
            let keep_current =
                prior.is_some_and(|stalled| stalled.supervisor.is_some()) && !matches!(condition.maker, Some(LeafMaker::Supervisor { .. }));
            let (rungs, awaited) = match keep_current {
                true => Default::default(),
                false => {
                    let receivers = tick.inputs.routes(namespace).await?.receivers;
                    super::supervision::rungs(Ladder { policy, receivers, convoys: available_convoys.as_slice(), now }, convoy)
                }
            };
            tick.awaits(awaited);
            let context = format!(
                "{:?}",
                (
                    &policy,
                    rungs,
                    convoy.crew.iter().map(|(vessel, crew)| (vessel, crew.keys().collect::<Vec<_>>())).collect::<Vec<_>>(),
                    available_convoys
                        .iter()
                        .filter(|candidate| candidate.name() != convoy.name() && candidate.launch.project == convoy.launch.project)
                        .map(|candidate| (candidate.name(), super::supervision::Offer::of(candidate)))
                        .collect::<BTreeMap<_, _>>(),
                    // Every standing role's holder: an address target may name another project's role.
                    flotilla_store::open_standing_convoys(available_convoys.iter().map(Arc::as_ref))
                        .into_iter()
                        .map(|(ensure, holder)| (ensure, holder.name().to_owned()))
                        .collect::<BTreeMap<_, _>>(),
                    projects
                        .items
                        .iter()
                        .map(|project| (&project.object.metadata.name, &project.object.metadata.resource_version))
                        .collect::<BTreeMap<_, _>>()
                )
            );
            let context_key = (namespace.to_string(), convoy.name().to_owned(), owned_seat(condition.seat()));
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
        convoy: &ConvoyRead,
        vessel: &str,
        role: &str,
        progress: &BTreeMap<String, String>,
    ) -> Result<String, String> {
        use sha2::Digest;

        let primitives = self.subscriptions.message_primitives();
        let receiver = crew_role_address(&convoy.launch.project, convoy.name(), vessel, role);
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
        convoy: &ConvoyRead,
        vessel: &str,
        role: &str,
        episode: &str,
        limit: usize,
        leaf: &Leaf,
    ) -> Result<Vec<StallNudge>, String> {
        let primitives = self.subscriptions.message_primitives();
        let project = &convoy.launch.project;
        let sender = Party::fleet(NUDGE_SENDER).inbox(primitives.as_ref(), namespace, project).await?;
        let seat = Party::Seat { project: project.clone(), convoy: convoy.name().to_owned(), role: role.to_owned() };
        let inbox = seat.inbox(primitives.as_ref(), namespace, project).await?;
        let receiver = crew_role_address(project, convoy.name(), vessel, role);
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

    /// Delivers a stall nudge to an idle actor, naming what it owes, in `episode`, and the runs of its own it
    /// has waited too long for; the inner error is a failed delivery.
    #[allow(clippy::too_many_arguments)]
    async fn deliver_stall_nudge(
        &self,
        tick: StallTick<'_>,
        convoy: &ConvoyRead,
        vessel: &str,
        role: &str,
        leaf: &Leaf,
        nudges: usize,
        episode: &str,
        own_runs: Option<String>,
    ) -> Result<Result<(), String>, String> {
        let StallTick { namespace, .. } = tick;
        // The leaf's phrasing is the armability check; the nudge names what the seat owes.
        let (owed_vessel, owed_role) = actor_obligation(leaf)?;
        let heads = super::wake::TurnHeads::read(convoy, &tick.inputs.forges, |name| tick.progress_observations.get(name).copied());
        // Unread, the nudge names no turn rather than one the seat may have answered.
        let unanswered = self.unanswered_turns(namespace, convoy, vessel, role, None, &heads).await.unwrap_or_else(|error| {
            tracing::debug!(convoy = %convoy.name(), vessel, role, %error, "a nudge's owed turns are unread");
            Vec::new()
        });
        let owed = owed_now(convoy, vessel, role, &unanswered);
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
                "convoy": convoy.name(),
                "owed": { "vessel": owed_seat.0, "role": owed_seat.1 },
                "unsubmitted": owed.unsubmitted,
                "turn": owed.turn,
                "own_runs": own_runs,
            }),
        );
        // A condition or reference that names nothing fails this delivery like any other.
        let parts = flotilla_resources::address::leaf_condition(leaf, Some(&convoy.launch.project), &[])
            .and_then(|condition| Ok((condition, convoy_reference(convoy)?)));
        let (condition, reference) = match parts {
            Ok(parts) => parts,
            Err(error) => return Ok(Err(error)),
        };
        let request = CrewTurnIntent::builder()
            .namespace(namespace.to_string())
            .convoy(convoy.name().to_owned())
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
        convoy: &ConvoyRead,
        condition: &mut StalledCondition,
        prior: Option<&StalledCondition>,
        policy: &[SupervisionTarget],
        start: usize,
        context_key: SupervisorContextKey,
        context: String,
    ) -> Result<(), String> {
        self.subscriptions.inner.supervisor_context.lock().await.remove(&context_key);
        let receivers = tick.inputs.routes(tick.namespace).await?.receivers;
        let ladder = Ladder { policy, receivers, convoys: &tick.inputs.available_convoys, now: tick.now };
        let climbed = self.subscriptions.climb(tick.namespace, convoy, condition, prior, ladder, start).await?;
        if let Some(again) = climbed.again {
            tick.due(again);
        }
        match climbed.told {
            Some(true) => self.subscriptions.person_told(tick.namespace, convoy.name(), condition).await,
            Some(false) => tick.retry(),
            None => {}
        }
        if climbed.undelivered {
            tick.retry();
        }
        if climbed.unreached {
            self.subscriptions.inner.supervisor_context.lock().await.insert(context_key, context);
        }
        Ok(())
    }

    /// Tells a person of the stall `condition`; one that could not be is judged again after a while.
    async fn tell_operator(&self, tick: StallTick<'_>, convoy: &ConvoyRead, condition: &StalledCondition, person: Option<&str>) {
        if self.subscriptions.tell_operator(tick.namespace, convoy, condition, person).await {
            self.subscriptions.person_told(tick.namespace, convoy.name(), condition).await;
        } else {
            tick.retry();
        }
    }

    /// Writes the convoy's nudge obligations and stalls to its home's notes; the engine's stall
    /// records follow them. Only the seats whose stall changed are written, so a stall noted
    /// meanwhile about another seat (a crew's declaration) stays. The records are settled on the
    /// change that settles a stall, and once on a convoy's first judgement.
    async fn write_stall_status(
        &self,
        tick: StallTick<'_>,
        convoy: &ConvoyRead,
        obligations: Vec<NudgeObligation>,
        next: Stalls,
    ) -> Result<(), String> {
        let StallTick { namespace, .. } = tick;
        if convoy.notes.nudge_obligations != obligations {
            self.note(convoy.name(), &NotePatch::SetNudgeObligations { obligations })?;
        }
        // The engine's stall records follow the notes: only once they are written.
        let ended = convoy
            .stalls()
            .filter(|held| next.about(held.seat()).is_none())
            .map(|held| NotePatch::EndStall { seat: owned_seat(held.seat()) });
        let set = next
            .iter()
            .filter(|stall| convoy.notes.stalls.about(stall.seat()) != Some(*stall))
            .map(|stall| NotePatch::SetStall { condition: stall.clone() });
        for patch in ended.chain(set).collect::<Vec<_>>() {
            // The Convoy controller may have noted a capacity wait since this pass read the notes.
            let seatless = match &patch {
                NotePatch::EndStall { seat } => seat.is_none(),
                NotePatch::SetStall { condition } => condition.seat().is_none(),
                _ => false,
            };
            if seatless && self.subscriptions.inner.convoy_engine.memory().get(convoy.name()).waits_for_capacity() {
                continue;
            }
            let written = self.note(convoy.name(), &patch);
            if let Err(error) = written {
                tracing::warn!(namespace, convoy = %convoy.name(), %error, "write stalled condition failed");
                tick.retry();
                return Ok(());
            }
        }
        if convoy.notes.stalls != next {
            self.settle_operator_attention(tick, convoy.name(), Some(convoy)).await;
        }
        if convoy.notes.stalls != next || tick.first {
            self.end_settled_stalls(tick, convoy).await;
        }
        Ok(())
    }

    /// Withdraws each attention [`Self::tell_operator`] raised for launch `name`'s seats once
    /// its notes no longer hold that seat at the operator: the stall closed, a supervisor took
    /// it, or the launch ended (`convoy` is none). One that could not be withdrawn is tried again
    /// after a while.
    async fn settle_operator_attention(&self, tick: StallTick<'_>, name: &str, convoy: Option<&ConvoyRead>) {
        let StallTick { namespace, .. } = tick;
        let key = (namespace.to_owned(), name.to_owned());
        if !self.subscriptions.inner.operator_told.lock().await.seats.contains_key(&key) {
            return;
        }
        let current = convoy.map(|convoy| self.subscriptions.held_stalls(convoy)).unwrap_or_default();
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

/// Which convoys' stall records are being written, noted or withdrawn: one task at a time for each
/// convoy, none waiting for another's.
#[derive(Default)]
pub(super) struct StallRecords(std::sync::Mutex<HashMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>>);

/// Convoy `name`'s records held for a declaration. Its end wakes the judge, which passed the convoy
/// by meanwhile.
struct Declaring<'a> {
    held: Option<tokio::sync::OwnedMutexGuard<()>>,
    name: &'a str,
    judge: &'a tokio::sync::broadcast::Sender<String>,
}

impl Drop for Declaring<'_> {
    fn drop(&mut self) {
        // Let go first: the judge woken finds them free.
        self.held.take();
        let _ = self.judge.send(self.name.to_owned());
    }
}

impl StallRecords {
    fn of(&self, name: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut convoys = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        convoys.retain(|_, records| records.strong_count() > 0);
        let held = convoys.get(name).and_then(std::sync::Weak::upgrade);
        held.unwrap_or_else(|| {
            let records = Arc::default();
            convoys.insert(name.to_owned(), Arc::downgrade(&records));
            records
        })
    }

    /// Holds convoy `name`'s records, once no other task does.
    async fn declaring<'a>(&self, name: &'a str, judge: &'a tokio::sync::broadcast::Sender<String>) -> Declaring<'a> {
        Declaring { held: Some(self.of(name).lock_owned().await), name, judge }
    }

    /// Holds convoy `name`'s records, unless another task does.
    fn try_hold(&self, name: &str) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        self.of(name).try_lock_owned().ok()
    }
}

/// The stall a crew seat declared, and when.
pub(crate) struct DeclaredStall {
    pub(crate) vessel: String,
    pub(crate) role: String,
    pub(crate) at: DateTime<Utc>,
    pub(crate) reason: flotilla_protocol::StallReason,
    pub(crate) proposed_disposition: Option<flotilla_protocol::StallProposedDisposition>,
    pub(crate) message: String,
}

impl DeclaredStall {
    /// What notes it on its convoy.
    fn patch(&self) -> NotePatch {
        NotePatch::StallCrew {
            vessel: self.vessel.clone(),
            role: self.role.clone(),
            at: self.at,
            reason: self.reason,
            proposed_disposition: self.proposed_disposition,
            message: self.message.clone(),
        }
    }
}

/// What resolves the rungs of a stall's supervision ladder.
pub(super) struct Ladder<'a, C> {
    pub(super) policy: &'a [SupervisionTarget],
    pub(super) receivers: &'a flotilla_messaging::MessageReceiverSnapshot,
    pub(super) convoys: &'a [C],
    now: DateTime<Utc>,
}

/// What a climb did besides the rung it recorded.
#[derive(Default)]
struct Climbed {
    /// Whether a person was told, when one was to be.
    told: Option<bool>,
    /// A person stands in for a supervising crew that is not there, or is still starting.
    unreached: bool,
    /// A supervising crew was found, and its turn could not be given to it.
    undelivered: bool,
    /// When whether the starting session has the question is to be judged again.
    again: Option<DateTime<Utc>>,
}

impl super::LeafSubscriptionTable {
    /// Tells the next rung of `ladder` from `start` of the stall `condition` of `convoy`, recording
    /// on `condition` the rung reached. What it sends is the stall's durable record.
    async fn climb(
        &self,
        namespace: &str,
        convoy: &ConvoyRead,
        condition: &mut StalledCondition,
        prior: Option<&StalledCondition>,
        ladder: Ladder<'_, impl Borrow<ConvoyRead> + Sync>,
        start: usize,
    ) -> Result<Climbed, String> {
        let mut climbed = Climbed::default();
        // Who could not take it is said anew by each climb.
        condition.evidence.truncate(stall_evidence::unrouted(&condition.evidence).len());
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
        // The person at the end of the ladder hears every stall that reaches the operator.
        // A crew's question in a convoy a session started is that session's person's (#5459).
        let sessions = match condition.source {
            StallEvidenceSource::Crew => off_frame(|| self.session_person(namespace, convoy)).await,
            _ => None,
        };
        let mut person = sessions.as_deref().or_else(|| ladder.policy.iter().rev().find_map(named_person));
        let mut person_reached = false;
        for (index, target) in ladder.policy.iter().enumerate().skip(start) {
            if let Some(named) = named_person(target) {
                person = sessions.as_deref().or(Some(named));
                person_reached = true;
                condition.supervision_index = Some(index);
                break;
            }
            let named = super::supervision::resolve_target(ladder.receivers, convoy, &mut condition.evidence, target, ladder.convoys);
            if matches!(named, Supervisor::Starting(_)) {
                // Its launch comes up or fails, and the stall is judged again then: no later rung is
                // told meanwhile, and the person it would reach has it.
                let next = ladder.policy[index..].iter().find_map(named_person);
                person = sessions.as_deref().or(next).or(person);
                unavailable_target = Some(target);
                break;
            }
            if let Supervisor::Ready((target_convoy, target_vessel, target_role, rung)) = named {
                if target_convoy == convoy.name()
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
                    SupervisionTarget::Address { address } => Party::of_held_address(address, &target_convoy, &target_role).map(Some),
                    _ => Ok(None),
                };
                // An address or reference that names nothing fails this delivery like any other.
                let delivery = receiver.and_then(|receiver| Ok((receiver, convoy_reference(convoy)?)));
                let delivery = delivery.map(|(receiver, convoy_reference)| {
                    CrewTurnIntent::builder()
                        .maybe_receiver(receiver)
                        .namespace(namespace.to_string())
                        .convoy(target_convoy.clone())
                        .source(supervision_message_source(convoy.name(), condition.seat(), index))
                        .vessel(target_vessel.clone())
                        .role(target_role.clone())
                        .brief(brief)
                        .subject_revision(condition.began_at.timestamp_micros().to_string())
                        .sender(
                            stalled_source_actor(&*condition)
                                .map(|(_, role)| Party::Seat {
                                    project: convoy.launch.project.clone(),
                                    convoy: convoy.name().to_owned(),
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
                    Ok(delivery) => self.deliver(&delivery).await,
                    Err(error) => Err(error),
                };
                let admission = match delivered {
                    Ok(admission) => admission,
                    Err(error) => {
                        let fell_back = prior.is_none_or(|prior| {
                            prior.rung != StallRung::Operator || !prior.evidence.ends_with(&format!("supervisor delivery failed: {error}"))
                        });
                        super::supervision::add_evidence(&mut condition.evidence, &format!("; supervisor delivery failed: {error}"));
                        condition.supervision_exhausted = false;
                        let untold = sessions.is_some() && !self.told_person(namespace, convoy.name(), condition).await;
                        if (fell_back || untold) && !self.session_asked(namespace, convoy, condition, ladder.now, &mut climbed).await {
                            climbed.told = Some(self.tell_operator(namespace, convoy, condition, person).await);
                        }
                        climbed.undelivered = true;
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
        if condition.supervisor.is_none()
            && !climbed.undelivered
            && self.session_asked(namespace, convoy, condition, ladder.now, &mut climbed).await
        {
            // The person's rung is reached and not taken: judged again from here.
            condition.supervision_message = None;
            condition.supervision_index = prior.and_then(|stalled| stalled.supervision_index);
            condition.supervision_exhausted = false;
        } else if condition.supervisor.is_none() && !climbed.undelivered {
            // The person's message is the stall's own, not a lower rung's.
            condition.supervision_message = None;
            // Who could not take it is no news to the person who has it.
            let same =
                |prior: &StalledCondition| stall_evidence::unrouted(&prior.evidence) == stall_evidence::unrouted(&condition.evidence);
            let changed = prior.is_none_or(|prior| !at_operator(prior) || !same(prior));
            if changed || !self.told_person(namespace, convoy.name(), condition).await {
                climbed.told = Some(self.tell_operator(namespace, convoy, condition, person).await);
            }
            if climbed.told == Some(false) {
                // The retry's judgement tells them.
                condition.supervision_exhausted = false;
            } else if unavailable_target.is_some() && !person_reached {
                climbed.unreached = true;
                // Operator attention is a backstop while supervisors reconnect,
                // not a consumed ladder. Try the same unconsumed rungs next pass.
                condition.supervision_exhausted = false;
            } else if !person_reached {
                // An empty or fully consumed policy ends at the operator.
                condition.supervision_index = Some(ladder.policy.len());
            }
        }
        Ok(climbed)
    }

    /// Whether the question stall `condition` is waits with the session that started `convoy`, no
    /// person told of it; `climbed` says when that is judged again.
    async fn session_asked(
        &self,
        namespace: &str,
        convoy: &ConvoyRead,
        condition: &StalledCondition,
        now: DateTime<Utc>,
        climbed: &mut Climbed,
    ) -> bool {
        let Some((_, role)) = condition.seat().filter(|_| condition.source == StallEvidenceSource::Crew) else { return false };
        if self.told_person(namespace, convoy.name(), condition).await {
            return false;
        }
        let (has_it, again) = off_frame(|| self.session_has_it(namespace, convoy.name(), role, condition.began_at, now)).await;
        climbed.again = again;
        has_it
    }

    /// The person who hears a question of `convoy` when the session that started it does not: the
    /// person the session says it works for, else whoever holds the project's operator role. None
    /// for a convoy no such session started.
    async fn session_person(&self, namespace: &str, convoy: &ConvoyRead) -> Option<String> {
        let Some(Starter::Session(session)) = starter(convoy) else { return None };
        let session = self.message_primitives().outside_session(&session).unwrap_or_else(|error| {
            tracing::warn!(convoy = %convoy.name(), %session, %error, "whom a starting session works for does not read");
            None
        });
        if let Some(person) = session.and_then(|session| session.on_behalf_of) {
            return Some(person.to_string());
        }
        let operator = flotilla_resources::OPERATOR_ROLE;
        let project = self.inner.reads.projects.get_read(namespace, &convoy.launch.project).await.inspect_err(|error| {
            tracing::warn!(convoy = %convoy.name(), %error, "who holds the project's operator role does not read");
        });
        let holder = project.ok().and_then(|project| project.object.spec.role_definitions.get(operator)?.holder().map(Cow::into_owned));
        Some(holder.unwrap_or_else(|| format!("person:{operator}")))
    }

    /// Tells `person`, or without one whoever dispatched the convoy, of the stall
    /// `condition`; whether it was told.
    async fn tell_operator(&self, namespace: &str, convoy: &ConvoyRead, condition: &StalledCondition, person: Option<&str>) -> bool {
        // Message delivery tells a person of a crew that refuses its turns, once for each row of
        // refusals and whether or not the seat still owes work (#5167).
        if stall_evidence::refused(&condition.evidence).is_some() {
            return true;
        }
        // Why the crew stopped, first; that no supervisor took it is in the request below.
        let reason = format!("{}\n\n{}", stall_evidence::in_words(&condition.evidence), stall_supervision_brief(convoy, condition));
        let told = self.tell_person(namespace, convoy, condition, person, reason).await;
        if let Err(error) = &told {
            tracing::warn!(convoy = %convoy.name(), seat = ?condition.seat(), %error, "a stall could not be told to a person");
        }
        told.is_ok()
    }

    /// Notes the stall a crew declared on convoy `name`, once the first of its supervision to be
    /// reached is told, after the session that started the convoy, if one did (#5459): the notes are
    /// memory, and what is sent outlives them. Where nobody can be told it is noted all the same, and
    /// the judge tries again. The send may be slow, and holds up this convoy's stalls alone. A caller
    /// may hold the convoy's message lock: none is taken here.
    pub(crate) async fn declare_stall(&self, namespace: &str, name: &str, stall: DeclaredStall) -> Result<(), String> {
        let DeclaredStall { vessel, role, message, .. } = &stall;
        let declared = &stall.patch();
        let reads = self.inner.lifecycle_reads.as_ref();
        let restored = self.restore_stalls(namespace).await.unwrap_or_else(|error| {
            tracing::warn!(convoy = name, %error, "a stall is declared before the open ones could be read");
            false
        });
        let _records = self.inner.stall_records.declaring(name, &self.inner.reconciler_tx).await;
        if !restored {
            // The judge tells it, once it has noted the open ones again.
            let _restoring = self.inner.stalls_restored.lock().await;
            return note(&self.inner.convoy_engine, &convoy_reads::held(reads, name)?, declared).map(|_| ());
        }
        let convoy = convoy_reads::held(reads, name)?;
        let mut stalled = note_with(&self.inner.convoy_engine, &convoy, |_| {})?;
        declared.apply(&convoy, &mut stalled.notes);
        let seat = Some((vessel.as_str(), role.as_str()));
        let noted = stalled.notes.stalls.about(seat).filter(|stall| convoy.notes.stalls.about(seat) != Some(*stall)).cloned();
        // The same stall again, or one of a seat that owes nothing.
        let Some(noted) = noted else { return Ok(()) };
        if let Some(state) = stalled.crew.get_mut(vessel).and_then(|crew| crew.get_mut(role)) {
            state.phase = CrewWorkPhase::Stalled;
            state.message = Some(message.clone());
        }
        let now = self.inner.clock.now();
        if let Some(Starter::Session(session)) = starter(&stalled) {
            // One that could not be asked is asked again by the judge, and a person told meanwhile.
            off_frame(|| self.tell_starter(namespace, now, &stalled, To::Session(&session))).await;
        }
        let mut condition = noted.clone();
        let climbed = match self.seat_ladder(namespace, &convoy, seat).await {
            Ok(ladder) => {
                let rungs = Ladder { policy: &ladder.policy, receivers: &ladder.receivers, convoys: &ladder.convoys, now };
                self.climb(namespace, &stalled, &mut condition, None, rungs, 0).await
            }
            Err(error) => Err(error),
        };
        let told = climbed.as_ref().is_ok_and(|climbed| climbed.told == Some(true));
        if let Err(error) = climbed {
            tracing::warn!(convoy = name, %vessel, %role, %error, "a declared stall is told to nobody yet");
            condition = noted.clone();
        }
        // What was sent is noted even where the convoy no longer reads.
        let current = convoy_reads::held(reads, name).unwrap_or(convoy);
        if self.note_supervised(&current, declared, &noted, condition.clone())? {
            if told {
                self.person_told(namespace, name, &condition).await;
            }
            return Ok(());
        }
        // The seat settled, or its convoy ended, while its supervision was told.
        if told {
            self.untell_person(namespace, name, &condition).await;
        }
        self.end_unheld_stalls(namespace, &current).await
    }

    /// Notes `declared` on `convoy` with `condition`, how far its supervision has come, in place of
    /// `noted`, what the patch alone notes; whether the seat took it.
    fn note_supervised(
        &self,
        convoy: &ConvoyRead,
        declared: &NotePatch,
        noted: &StalledCondition,
        condition: StalledCondition,
    ) -> Result<bool, String> {
        let mut taken = false;
        note_with(&self.inner.convoy_engine, convoy, |notes| {
            declared.apply(convoy, notes);
            taken = notes.stalls.about(noted.seat()) == Some(noted);
            if taken {
                notes.stalls.set(condition);
            }
        })?;
        Ok(taken)
    }

    /// Withdraws the stall records about `convoy` and its seats that its notes do not hold, read
    /// now: the caller holds the convoy's `stall_records`, so none is declared meanwhile.
    async fn end_unheld_stalls(&self, namespace: &str, convoy: &ConvoyRead) -> Result<(), String> {
        let stalls = self.held_stalls(convoy);
        let project = convoy.launch.project.as_str();
        let stalled = stalls
            .iter()
            .filter(|condition| condition.rung != StallRung::Operator)
            .map(|condition| stall_subject(convoy, condition))
            .collect::<Vec<_>>();
        let seats = convoy
            .crew
            .iter()
            .flat_map(|(vessel, roles)| roles.keys().map(|role| crew_role_address(project, convoy.name(), vessel, role)))
            .chain(std::iter::once(convoy_stall_subject(project, convoy.name())))
            .filter(|seat| !stalled.contains(seat))
            .collect::<Vec<_>>();
        let ended = self.message_primitives().end_stalls(namespace, &seats, &stalled, "the seat's stall ended").await?;
        if !ended.is_empty() {
            tracing::debug!(namespace, convoy = %convoy.name(), ?ended, "stall records ended");
        }
        // A question asked of the session that started the convoy stands while its seat is stalled,
        // whoever the stall has reached.
        let stalled: HashSet<_> = stalls.iter().map(|condition| stall_subject(convoy, condition)).collect();
        let settled: Vec<_> = (convoy.crew.iter())
            .flat_map(|(vessel, roles)| roles.keys().map(|role| crew_role_address(project, convoy.name(), vessel, role)))
            .filter(|seat| !stalled.contains(seat))
            .collect();
        self.message_primitives().end_questions(namespace, &settled, "the seat's stall ended").await?;
        Ok(())
    }

    /// The stalls this home's notes hold on `convoy` now, whatever it was read with; none once it is
    /// over.
    fn held_stalls(&self, convoy: &ConvoyRead) -> Stalls {
        if convoy.is_over() {
            return Stalls::default();
        }
        self.inner.convoy_engine.memory().get(convoy.name()).stalls
    }

    /// Notes again, once per namespace after a start, the stalls that were open before it: the notes
    /// are memory, and what a stall's supervision was sent is its durable record. A stall told to a
    /// person is one of the stall judge's open attentions, and one with a supervising crew the open
    /// escalation its seat awaits a reply to. One asked of the session that started its convoy is that
    /// open question, and the session is not asked again. A stall whose ladder does not read is noted
    /// without it. Whether they are noted: without a designation no message reads.
    pub(crate) async fn restore_stalls(&self, namespace: &str) -> Result<bool, String> {
        let mut restored = self.inner.stalls_restored.lock().await;
        if restored.contains(namespace) {
            return Ok(true);
        }
        if self.message_primitives().delivery_wait(namespace).await?.is_some() {
            return Ok(false);
        }
        let convoys = self.listed_convoys()?;
        let mut asked: HashMap<(String, String), SessionQuestion> = HashMap::new();
        for question in self.message_primitives().open_questions()? {
            let launches = flotilla_resources::convoy::engine::convoy_records(&question.seat);
            if let Some(convoy) = convoys.iter().find(|convoy| convoy.here && launches.iter().any(|name| name == convoy.name())) {
                asked.insert((convoy.name().to_owned(), question.seat.name().to_owned()), question);
            }
        }
        let told = off_frame(|| self.restore_told_stalls(namespace, &convoys, &asked)).await?;
        for convoy in convoys.iter().filter(|convoy| convoy.here && !convoy.is_over()) {
            for (work, roles) in &convoy.launch.seats {
                for (role, seat) in roles {
                    let key = (convoy.name().to_owned(), role.clone());
                    let question = asked.get(&key);
                    // A question's own record says what was declared, as a supervised stall's does.
                    let from_question = |question: &SessionQuestion| SeatStall {
                        report: Some(question.text.clone()),
                        reason: question.reason,
                        proposed_disposition: question.proposed_disposition,
                    };
                    let Some(stall) = question.map(from_question).or_else(|| seat.stalled.clone()) else { continue };
                    if convoy.notes.stalls.about(Some((work, role))).is_none() && !told.contains(&key) {
                        off_frame(|| self.restore_supervised_stall(namespace, convoy, (work, role), &stall, question)).await;
                    }
                }
            }
        }
        restored.insert(namespace.to_owned());
        Ok(true)
    }

    /// Notes again each stall a person was told of: the seat reads Stalled at the operator rung with
    /// the attention's text as its report, its ladder consumed unless that text says whom it waits
    /// for. One in `asked`, a question a session was asked too, is noted from that record. Returns the
    /// launches and roles told.
    async fn restore_told_stalls(
        &self,
        namespace: &str,
        convoys: &[Arc<ConvoyRead>],
        asked: &HashMap<(String, String), SessionQuestion>,
    ) -> Result<HashSet<(String, String)>, String> {
        let mut told = HashSet::new();
        for attention in self.inner.reads.attentions.open(namespace, Some(Sender::StallJudge), None).await? {
            // Only a launch held here is this home's to note and, later, to withdraw.
            let (name, role) = match attention.subject {
                Subject::ConvoyRole { convoy, role } => (convoy, Some(role)),
                Subject::Convoy { convoy } => (convoy, None),
                _ => continue,
            };
            let Some(convoy) = convoys.iter().find(|convoy| convoy.here && convoy.name() == name) else { continue };
            let key = (namespace.to_owned(), name.clone());
            self.inner.operator_told.lock().await.seats.entry(key).or_default().insert(role.clone());
            // A stall about no seat is judged afresh.
            let Some(role) = role else { continue };
            if asked.contains_key(&(name.clone(), role.clone())) {
                continue;
            }
            told.insert((name.clone(), role.clone()));
            let Some(work) = convoy.sole_work_of(&role) else {
                tracing::warn!(namespace, convoy = %name, %role, "a told stall names no single seat; not noted again");
                continue;
            };
            // A seat already noted keeps its note.
            if convoy.notes.stalls.about(Some((work, role.as_str()))).is_some() {
                continue;
            }
            let ladder = self.seat_ladder(namespace, convoy, None).await.inspect_err(|error| {
                tracing::warn!(namespace, convoy = %name, %role, %error, "a told stall's supervision could not be read");
            });
            // A prompt is what the crew's hooks told of, not its own report: its answer ends it (#6005).
            let (evidence, source) = match stall_evidence::asked(&attention.reason) {
                // Whole, as the request gives it: judged again, it is told in the same message.
                Some(asked) => {
                    let evidence = stall_evidence::requested(&attention.reason);
                    (evidence.map_or_else(|| stall_evidence::needs_input(asked), str::to_owned), StallEvidenceSource::Hook)
                }
                None => (attention.reason, StallEvidenceSource::Crew),
            };
            // One told while a supervisor was on its way still waits for it.
            let awaited = ladder.as_ref().ok().and_then(|ladder| awaited_rung(&ladder.policy, convoy, &evidence));
            let (reason, proposed_disposition) = awaited.map_or((None, None), |_| stall_evidence::declared(&evidence));
            let evidence = match stall_evidence::requested(&evidence).filter(|_| awaited.is_some()) {
                Some(requested) => stall_evidence::unrouted(requested).to_owned(),
                None => evidence,
            };
            let condition = StalledCondition {
                leaves: vec![Leaf {
                    address: LeafAddress::Work { convoy: name.clone(), work: work.to_owned() },
                    field_path: format!(".crew.{role}.phase"),
                    operator: LeafOperator::Equal,
                    literal: "Done".into(),
                }],
                maker: Some(LeafMaker::Actor { vessel: work.to_owned(), role: role.clone() }),
                evidence,
                source,
                cause: None,
                began_at: attention.raised_at,
                rung: StallRung::Operator,
                supervisor: None,
                supervision_message: None,
                supervision_index: match awaited {
                    Some(index) => index.checked_sub(1),
                    None => ladder.ok().map(|ladder| ladder.policy.len()),
                },
                supervision_exhausted: awaited.is_none(),
                reason,
                proposed_disposition,
                nudge_history: Vec::new(),
            };
            match note(&self.inner.convoy_engine, convoy, &NotePatch::SetStall { condition }) {
                Ok(_) => tracing::info!(namespace, convoy = %name, %role, "a told stall noted again after a start"),
                Err(error) => tracing::warn!(namespace, convoy = %name, %error, "a told stall could not be noted again"),
            }
        }
        Ok(told)
    }

    /// Notes again the stall seat `(vessel, role)` of `convoy` declared, as its open stall record
    /// carries it, with the supervising crew that holds it. Where none does any more, as when the
    /// crew was replaced, the judge tells its ladder afresh. One a session was asked as `asked` is
    /// still with the session.
    async fn restore_supervised_stall(
        &self,
        namespace: &str,
        convoy: &ConvoyRead,
        (vessel, role): (&str, &str),
        stall: &SeatStall,
        asked: Option<&SessionQuestion>,
    ) {
        // A stall no crew declared is judged afresh.
        let (Some(report), Some(reason)) = (&stall.report, stall.reason) else { return };
        let escalated = self.open_escalation(namespace, convoy, (vessel, role), report).await.unwrap_or_else(|error| {
            tracing::warn!(namespace, convoy = %convoy.name(), %vessel, %role, %error, "who holds a declared stall could not be read");
            None
        });
        let at = (escalated.as_ref().map(|escalated| escalated.sent_at)).or(asked.map(|question| question.asked_at));
        let at = at.unwrap_or_else(|| self.inner.clock.now());
        if let Some(question) = asked {
            self.asked_before(namespace, convoy.name(), &format!("{vessel}/{role}"), at, question);
        }
        let declared = DeclaredStall {
            vessel: vessel.to_owned(),
            role: role.to_owned(),
            at,
            reason,
            proposed_disposition: stall.proposed_disposition,
            message: report.clone(),
        }
        .patch();
        let mut notes = convoy.notes.clone();
        declared.apply(convoy, &mut notes);
        let Some(noted) = notes.stalls.about(Some((vessel, role))).cloned() else { return };
        let mut condition = noted.clone();
        if let Some(Escalated { index, rung, supervisor, message, .. }) = escalated {
            condition.maker = Some(LeafMaker::Supervisor {
                convoy: supervisor.convoy.clone(),
                vessel: supervisor.vessel.clone(),
                role: supervisor.role.clone(),
            });
            condition.rung = rung;
            condition.supervisor = Some(supervisor);
            condition.supervision_message = Some(message);
            condition.supervision_index = Some(index);
        }
        match self.note_supervised(convoy, &declared, &noted, condition) {
            Ok(_) => tracing::info!(namespace, convoy = %convoy.name(), %vessel, %role, "a declared stall noted again after a start"),
            Err(error) => tracing::warn!(namespace, convoy = %convoy.name(), %error, "a declared stall could not be noted again"),
        }
    }

    /// Raises the one attention about the stall `condition` of `convoy`, saying `reason`, to
    /// `person`, or without one to whoever dispatched the convoy. Raised again
    /// for another reason it is replaced, and once acknowledged it waits for the next stall. A convoy
    /// that ended since `convoy` was read has no stall to tell of.
    pub(super) async fn tell_person(
        &self,
        namespace: &str,
        convoy: &ConvoyRead,
        condition: &StalledCondition,
        person: Option<&str>,
        reason: String,
    ) -> Result<(), String> {
        if self.has_ended(convoy.name())? {
            return Ok(());
        }
        let fact = Fact::Stalled { convoy: convoy.name().to_owned(), role: told_role(condition), person: person.map(str::to_owned) };
        self.inner.reads.attentions.raise(namespace, &Attention::new(fact, reason, condition.began_at)).await
    }

    /// Whether a person took what they were told of the stall `condition` of `convoy`, by
    /// acknowledging or answering it.
    async fn entry_taken(&self, namespace: &str, convoy: &ConvoyRead, condition: &StalledCondition) -> Result<bool, String> {
        let subject = told_subject(convoy.name(), told_role(condition));
        let taken = self.inner.reads.attentions.acknowledged(namespace, Sender::StallJudge, &subject, condition.began_at).await?;
        Ok(taken.is_some())
    }

    /// Whether convoy `name` is over, read now.
    fn has_ended(&self, name: &str) -> Result<bool, String> {
        Ok(convoy_reads::is_over(self.inner.lifecycle_reads.as_ref(), name)?.unwrap_or(false))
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
