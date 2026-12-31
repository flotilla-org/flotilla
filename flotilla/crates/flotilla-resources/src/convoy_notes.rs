//! What a convoy's home writes to its notes on it ([`ConvoyNotes`]): each change as it is judged
//! against the convoy as it reads, applied to the notes as they stand.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use flotilla_protocol::{Leaf, LeafAddress, LeafOperator, ResourceRef, StallProposedDisposition, StallReason};

use crate::{
    convoy_reads::ConvoyRead,
    convoy_records::{ConvoyNotes, CrewNotes, Waiting},
    ConvoyAttention, ConvoyPhase, CrewWorkPhase, CrewWorkState, LeafMaker, NudgeObligation, QueuedTurnObservation, ResumeIntent,
    StallEvidenceSource, StallRung, StalledCondition, TurnDeliveryEpisode, TurnDeliveryFailure, TurnDeliveryOutcome,
};

/// One change to a convoy's notes.
#[derive(Debug, Clone, PartialEq)]
pub enum NotePatch {
    HoldTurnDelivery {
        source: String,
        hold: ConvoyAttention,
    },
    /// Puts back a seat's notes as they were before a turn activated it, where they are still the
    /// ones that activation left.
    RestoreTurnActivation {
        vessel: String,
        role: String,
        activated: Box<ConvoyNotes>,
        previous: Box<ConvoyNotes>,
    },
    RecordBranchSubjectScan {
        at: DateTime<Utc>,
    },
    RecordBranchSubjectScanFailure {
        error: String,
    },
    /// Notes `condition` in place of the stall about its seat.
    SetStall {
        condition: StalledCondition,
    },
    /// Ends the stall about `seat`, `(work, role)`; about no seat for `None`.
    EndStall {
        seat: Option<(String, String)>,
    },
    SetNudgeObligations {
        obligations: Vec<NudgeObligation>,
    },
    /// Notes what the seats wait for, in place of what they did.
    SetWaiting {
        waiting: Waiting,
    },
    /// Advisory hook health: it neither replaces nor clears another source's attention.
    ObserveTurnHookHealth {
        reason: Option<String>,
        observed_at: DateTime<Utc>,
    },
    /// Why seats judged Pending have not launched, or `None` once they progress. It neither
    /// replaces nor clears another source's attention.
    ObserveLaunchProgress {
        reason: Option<String>,
        observed_at: DateTime<Utc>,
        /// The seats as they were judged.
        judged: BTreeMap<String, BTreeMap<String, CrewWorkState>>,
    },
    /// A stall the crew itself declared.
    StallCrew {
        vessel: String,
        role: String,
        at: DateTime<Utc>,
        reason: StallReason,
        proposed_disposition: Option<StallProposedDisposition>,
        message: String,
    },
    /// Seat `(vessel, role)` was given a task by a handoff.
    HandOff {
        vessel: String,
        role: String,
    },
    ResumeCrewWork {
        intent: ResumeIntent,
        vessel: String,
        role: String,
        resumed_at: DateTime<Utc>,
        brief_id: Option<String>,
    },
    QueueMessageFollowUp {
        vessel: String,
        role: String,
        message: Option<ResourceRef>,
    },
    RecordTurnDelivery {
        source: String,
        episode: TurnDeliveryEpisode,
        vessel: String,
        role: String,
    },
    RefuseTurnDelivery {
        source: String,
        episode: TurnDeliveryEpisode,
        attention: ConvoyAttention,
    },
    ObserveQueuedTurnDeliveries {
        observations: Vec<QueuedTurnObservation>,
        observed_at: DateTime<Utc>,
    },
    FailTurnDelivery {
        source: String,
        failure: TurnDeliveryFailure,
    },
}

impl NotePatch {
    /// Changes `notes`, the notes on `convoy` as they now stand. An over convoy takes only what
    /// clears stale attention.
    pub fn apply(&self, convoy: &ConvoyRead, notes: &mut ConvoyNotes) {
        // A seat's report is kept only while it stays stalled.
        for (work, role, seat) in
            notes.crew.iter_mut().flat_map(|(work, roles)| roles.iter_mut().map(move |(role, seat)| (work, role, seat)))
        {
            if convoy.seat(work, role).is_none_or(|state| state.phase != CrewWorkPhase::Stalled) {
                seat.stall_report = None;
            }
        }
        if !convoy.is_over() || matches!(self, Self::EndStall { .. } | Self::ObserveQueuedTurnDeliveries { .. }) {
            self.change(convoy, notes);
        }
        if convoy.is_over() {
            notes.stalls.clear();
            notes.waiting.clear();
        }
        notes.crew.retain(|_, roles| {
            roles.retain(|_, seat| *seat != CrewNotes::default());
            !roles.is_empty()
        });
    }

    fn change(&self, convoy: &ConvoyRead, notes: &mut ConvoyNotes) {
        match self {
            Self::HoldTurnDelivery { source, hold } => {
                let delivery = notes.turn_deliveries.entry(source.clone()).or_default();
                delivery.hold.get_or_insert_with(|| hold.clone());
                notes.attention.clone_from(&delivery.hold);
            }
            Self::RestoreTurnActivation { vessel, role, activated, previous } => {
                // Another action has changed the seat since: it owns it now.
                if notes.seat(vessel, role) != activated.seat(vessel, role) {
                    return;
                }
                *notes.seat_mut(vessel, role) = previous.seat(vessel, role);
                if notes.stalls == activated.stalls {
                    notes.stalls.clone_from(&previous.stalls);
                }
            }
            Self::RecordBranchSubjectScan { at } => {
                notes.branch_subject_scan_at = Some(*at);
                notes.branch_subject_scan_error = None;
            }
            Self::RecordBranchSubjectScanFailure { error } => notes.branch_subject_scan_error = Some(error.clone()),
            Self::SetStall { condition } => notes.stalls.set(condition.clone()),
            Self::EndStall { seat } => notes.stalls.end(seat.as_ref().map(|(work, role)| (work.as_str(), role.as_str()))),
            Self::SetNudgeObligations { obligations } => notes.nudge_obligations.clone_from(obligations),
            Self::SetWaiting { waiting } => notes.waiting.clone_from(waiting),
            Self::ObserveTurnHookHealth { reason, observed_at } => {
                if notes.attention_is_free_for(ConvoyAttention::MISSING_TURN_HOOK_SOURCE) {
                    notes.advise(ConvoyAttention::MISSING_TURN_HOOK_SOURCE, reason.clone(), *observed_at);
                }
            }
            Self::ObserveLaunchProgress { reason, observed_at, judged } => {
                // The seats may have recovered since they were judged: do not raise it again.
                let recovered = reason.is_some() && convoy.crew != *judged;
                if recovered || !notes.attention_is_free_for(ConvoyAttention::LAUNCH_PROGRESS_SOURCE) {
                    return;
                }
                let pending = convoy.phase == ConvoyPhase::Active
                    && convoy.crew.values().flat_map(BTreeMap::values).any(|seat| seat.phase == CrewWorkPhase::Pending);
                let reason = reason.as_ref().filter(|_| pending);
                if notes.attention.as_ref().map(|attention| &attention.reason) != reason {
                    notes.attention = reason.map(|reason| ConvoyAttention {
                        source: ConvoyAttention::LAUNCH_PROGRESS_SOURCE.into(),
                        reason: reason.clone(),
                        raised_at: *observed_at,
                    });
                }
            }
            Self::StallCrew { vessel, role, at, reason, proposed_disposition, message } => {
                // The same report again is the same episode: its delivery, rung and nudges stay.
                let reported = notes.seat(vessel, role).stall_report.as_ref() == Some(message);
                let same = |stall: &StalledCondition| {
                    stall.source == StallEvidenceSource::Crew
                        && stall.reason == Some(*reason)
                        && stall.proposed_disposition == *proposed_disposition
                        && stall.names_seat(vessel, role)
                };
                if reported && notes.stalls.iter().any(same) {
                    return;
                }
                for obligation in &mut notes.nudge_obligations {
                    if matches!(&obligation.maker, LeafMaker::Actor { vessel: work, role: held } if work == vessel && held == role) {
                        obligation.history.clear();
                        obligation.reply_after = None;
                    }
                }
                // A settled claim stays settled: a late stall owes nothing.
                if convoy.seat(vessel, role).is_some_and(|state| state.phase == CrewWorkPhase::Done) {
                    return;
                }
                notes.seat_mut(vessel, role).stall_report = Some(message.clone());
                notes.stalls.set(StalledCondition {
                    leaves: vec![Leaf {
                        address: LeafAddress::Work { convoy: convoy.name().to_owned(), work: vessel.clone() },
                        field_path: format!(".crew.{role}.phase"),
                        operator: LeafOperator::Equal,
                        literal: "Done".into(),
                    }],
                    maker: Some(LeafMaker::Actor { vessel: vessel.clone(), role: role.clone() }),
                    evidence: message.clone(),
                    source: StallEvidenceSource::Crew,
                    cause: None,
                    began_at: *at,
                    rung: StallRung::Operator,
                    supervisor: None,
                    supervision_message: None,
                    supervision_index: None,
                    supervision_exhausted: false,
                    reason: Some(*reason),
                    proposed_disposition: *proposed_disposition,
                    nudge_history: Vec::new(),
                });
            }
            Self::HandOff { vessel, role } => {
                if convoy.seat(vessel, role).is_some() {
                    notes.seat_mut(vessel, role).task_assigned = true;
                }
            }
            Self::ResumeCrewWork { intent, vessel, role, resumed_at, brief_id } => {
                if *intent == ResumeIntent::Reminder && convoy.crew_claim_is_settled(vessel, role) {
                    return;
                }
                let rules = convoy.workflow().turn_delivery.iter().filter(|(_, rule)| rule.to.vessel == *vessel && rule.to.role == *role);
                for (source, _) in rules {
                    if notes.turn_deliveries.get(source).is_some_and(|delivery| delivery.held().is_some()) {
                        notes.turn_deliveries.remove(source);
                        notes.attention.take_if(|attention| attention.source == *source);
                    }
                }
                if convoy.seat(vessel, role).is_some() {
                    *notes.seat_mut(vessel, role) = CrewNotes {
                        task_assigned: true,
                        resumed_at: brief_id.is_some().then_some(*resumed_at),
                        resume_brief_id: brief_id.clone(),
                        ..CrewNotes::default()
                    };
                }
                // Guidance ends the resumed seat's stall, and the stall about no seat; another
                // seat's stays, as does any stall under a turn that is not guidance. So does the
                // seat's own at a prompt, which no message answers (#6051): the judge ends it once
                // the agent no longer waits there.
                if *intent != ResumeIntent::Turn {
                    notes.stalls.retain(|stall| stall.seat().is_some() && (stall.at_prompt() || !stall.names_seat(vessel, role)));
                }
            }
            Self::QueueMessageFollowUp { vessel, role, message } => {
                if convoy.seat(vessel, role).is_some() {
                    notes.seat_mut(vessel, role).pending_follow_up.clone_from(message);
                }
            }
            Self::RecordTurnDelivery { source, episode, vessel, role } => {
                let delivery = notes.turn_deliveries.entry(source.clone()).or_default();
                delivery.failure = None;
                // An accepted delivery releases its source's hold (#3565): one is admitted only
                // after its subject moved on.
                delivery.hold = None;
                delivery.record_episode(episode);
                if matches!(episode.outcome, TurnDeliveryOutcome::MessageAccepted { new_turn: false, .. }) {
                    notes.attention.take_if(|attention| attention.source == *source);
                    return;
                }
                notes.attention = None;
                if convoy.seat(vessel, role).is_some() {
                    let seat = notes.seat_mut(vessel, role);
                    seat.task_assigned = true;
                    seat.stall_report = None;
                }
                // The new turn resumes the crew, which ends the stall it declared.
                let seat = Some((vessel.as_str(), role.as_str()));
                notes.stalls.retain(|stall| stall.source != StallEvidenceSource::Crew || stall.seat() != seat);
            }
            Self::RefuseTurnDelivery { source, episode, attention } => {
                let delivery = notes.turn_deliveries.entry(source.clone()).or_default();
                delivery.failure = None;
                delivery.record_episode(episode);
                notes.attention = Some(attention.clone());
            }
            Self::ObserveQueuedTurnDeliveries { observations, observed_at } => {
                for QueuedTurnObservation { source, subject_revision, confirmed, blocking_reason } in observations {
                    let episodes = notes.turn_deliveries.get_mut(source).into_iter().flat_map(|delivery| &mut delivery.episodes);
                    let Some(episode) = episodes.into_iter().find(|episode| episode.subject_revision == *subject_revision) else {
                        continue;
                    };
                    if let TurnDeliveryOutcome::Queued { rung, blocking_reason: reason, .. } = &mut episode.outcome {
                        if *confirmed {
                            episode.outcome = TurnDeliveryOutcome::Delivered { rung: *rung, delivered_at: *observed_at };
                        } else {
                            reason.clone_from(blocking_reason);
                        }
                    }
                }
                // Judged over every queued turn: one confirmation clears neither another's
                // attention nor another source's.
                if notes.attention_is_free_for(ConvoyAttention::QUEUED_TURN_SOURCE) {
                    let overdue = notes.overdue_turns(*observed_at).filter(|_| !convoy.is_over());
                    notes.advise(ConvoyAttention::QUEUED_TURN_SOURCE, overdue, *observed_at);
                }
            }
            Self::FailTurnDelivery { source, failure } => {
                let delivery = notes.turn_deliveries.entry(source.clone()).or_default();
                let changed = delivery.failure.as_ref().is_none_or(|prior| prior.kind != failure.kind || prior.reason != failure.reason);
                delivery.failure = Some(failure.clone());
                // Another source's attention stays, and so does the first raising of this failure
                // across retries that fail alike.
                if changed && notes.attention_is_free_for(source) {
                    notes.attention =
                        Some(ConvoyAttention { source: source.clone(), reason: failure.reason.clone(), raised_at: failure.failed_at });
                }
            }
        }
    }
}

impl ConvoyNotes {
    /// The notes on seat `(work, role)`.
    pub fn seat(&self, work: &str, role: &str) -> CrewNotes {
        self.crew.get(work).and_then(|roles| roles.get(role)).cloned().unwrap_or_default()
    }

    pub fn seat_mut(&mut self, work: &str, role: &str) -> &mut CrewNotes {
        self.crew.entry(work.to_owned()).or_default().entry(role.to_owned()).or_default()
    }

    /// Whether no source but `source` has attention.
    fn attention_is_free_for(&self, source: &str) -> bool {
        self.attention.as_ref().is_none_or(|attention| attention.source == source)
    }

    /// Raises `reason` as `source`'s attention, since when it was first raised, or clears it.
    fn advise(&mut self, source: &str, reason: Option<String>, at: DateTime<Utc>) {
        let raised_at = self.attention.as_ref().map_or(at, |attention| attention.raised_at);
        self.attention = reason.map(|reason| ConvoyAttention { source: source.to_owned(), reason, raised_at });
    }

    /// The turns queued longer than they may be at `now`, one a line.
    fn overdue_turns(&self, now: DateTime<Utc>) -> Option<String> {
        let queued =
            self.turn_deliveries.iter().flat_map(|(source, delivery)| delivery.episodes.iter().map(move |episode| (source, episode)));
        let overdue: Vec<_> = queued
            .filter_map(|(source, episode)| match &episode.outcome {
                TurnDeliveryOutcome::Queued { queued_at, blocking_reason, message_id, .. }
                    if now.signed_duration_since(*queued_at) > TurnDeliveryOutcome::QUEUED_BOUND =>
                {
                    Some(format!("{source}: {message_id} queued since {} without submission: {blocking_reason}", queued_at.to_rfc3339()))
                }
                _ => None,
            })
            .collect();
        (!overdue.is_empty()).then(|| overdue.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use hegel::generators as gs;

    use super::*;
    use crate::{
        convoy::view::VesselReading,
        convoy_reads::{sample, sample_workflow},
        convoy_records::{ConvoyEnd, Ending, SeatRecord, WorkFacts},
        promises::PromiseState,
        TurnDeliveryFailureKind, TurnDeliveryRung, TurnDeliveryStatus, VesselPhase, WorkflowSnapshot,
    };

    const CHECKS: &str = "checks-settled";

    /// `convoy` read again with `notes`, its work's vessel ready and its coder's session live.
    fn read(convoy: &ConvoyRead, notes: ConvoyNotes) -> ConvoyRead {
        let ready = WorkFacts {
            reading: VesselReading::At(VesselPhase::Ready),
            ready_at: None,
            started_at: None,
            finished_at: None,
            message: None,
        };
        let live = convoy.crew.iter().flat_map(|(work, roles)| roles.keys().map(move |role| (work.clone(), role.clone()))).collect();
        let working = convoy.launch.working(&live, Some(&notes));
        ConvoyRead::derived(convoy.launch.clone(), &BTreeMap::from([("work".into(), ready)]), &working, Some(notes), true)
    }

    fn convoy(roles: &[&str]) -> ConvoyRead {
        of(sample_workflow(roles))
    }

    fn of(workflow: WorkflowSnapshot) -> ConvoyRead {
        read(&sample("job#1", workflow), ConvoyNotes::default())
    }

    /// Writes `patch` as the home does, then reads the convoy again.
    fn write(convoy: &mut ConvoyRead, patch: &NotePatch) {
        let mut notes = convoy.notes.clone();
        patch.apply(convoy, &mut notes);
        *convoy = read(convoy, notes);
    }

    fn ended(mut convoy: ConvoyRead, end: ConvoyEnd) -> ConvoyRead {
        convoy.launch.ended = Some(Ending::Held(end, crate::clock::fixed()));
        let notes = convoy.notes.clone();
        read(&convoy, notes)
    }

    fn queued(message: &str, at: DateTime<Utc>) -> TurnDeliveryOutcome {
        TurnDeliveryOutcome::Queued {
            rung: TurnDeliveryRung::WarmSession,
            queued_at: at,
            vessel: "work".into(),
            role: "coder".into(),
            message_id: message.into(),
            blocking_reason: "Pending".into(),
        }
    }

    fn accepted(new_turn: bool) -> TurnDeliveryOutcome {
        TurnDeliveryOutcome::MessageAccepted {
            new_turn,
            message: ResourceRef::new("flotilla.work/v1", "Message", "flotilla", "turn"),
            rung: TurnDeliveryRung::WarmSession,
            accepted_at: crate::clock::fixed(),
        }
    }

    fn episode(revision: &str, outcome: TurnDeliveryOutcome) -> TurnDeliveryEpisode {
        let at = crate::clock::fixed();
        TurnDeliveryEpisode::builder().subject_revision(revision.into()).evidence_at(at).judged_claim_at(at).outcome(outcome).build()
    }

    fn attention(source: &str) -> ConvoyAttention {
        ConvoyAttention { source: source.into(), reason: "look".into(), raised_at: crate::clock::fixed() }
    }

    fn delivered(outcome: TurnDeliveryOutcome, role: &str) -> NotePatch {
        NotePatch::RecordTurnDelivery { source: CHECKS.into(), episode: episode("new", outcome), vessel: "work".into(), role: role.into() }
    }

    fn resume(role: &str, intent: ResumeIntent) -> NotePatch {
        let resumed_at = crate::clock::fixed();
        NotePatch::ResumeCrewWork { intent, vessel: "work".into(), role: role.into(), resumed_at, brief_id: Some("brief".into()) }
    }

    fn stall(role: &str, at: DateTime<Utc>, message: &str) -> NotePatch {
        NotePatch::StallCrew {
            vessel: "work".into(),
            role: role.into(),
            at,
            reason: StallReason::Scope,
            proposed_disposition: None,
            message: message.into(),
        }
    }

    // #2684: a confirmed turn stays confirmed, and an overdue queued turn asks for attention until
    // every queued turn is confirmed or the convoy is over; attention another source raised is
    // neither replaced nor cleared.
    #[hegel::test]
    fn queued_turn_observations_are_monotonic_and_preserve_attention(tc: hegel::TestCase) {
        let unrelated = tc.draw(gs::booleans()).then(|| attention("settlement"));
        let start = crate::clock::fixed();
        let now = start + chrono::Duration::seconds(301);
        let mut open = convoy(&["coder"]);
        open.notes.attention.clone_from(&unrelated);
        for source in ["first", "second"] {
            let status = TurnDeliveryStatus { episodes: vec![episode("head", queued(source, start))], ..Default::default() };
            open.notes.turn_deliveries.insert(source.into(), status);
        }
        let observe = |source: &str, revision: &str, confirmed, observed_at| NotePatch::ObserveQueuedTurnDeliveries {
            observations: vec![QueuedTurnObservation {
                source: source.into(),
                subject_revision: revision.into(),
                confirmed,
                blocking_reason: "attention Unobservable".into(),
            }],
            observed_at,
        };
        for age in [-1, 299, 300, 301] {
            let mut observed = open.clone();
            write(&mut observed, &observe("first", "head", false, start + chrono::Duration::seconds(age)));
            assert_eq!(observed.notes.attention.is_some(), unrelated.is_some() || age > 300, "{age}s after it queued");
        }
        let mut confirmed = [false; 2];
        for _ in 0..tc.draw(gs::integers::<usize>().min_value(2).max_value(12)) {
            let index = tc.draw(gs::integers::<usize>().max_value(1));
            let (receipt, other_revision) = (tc.draw(gs::booleans()), tc.draw(gs::booleans()));
            write(&mut open, &observe(["first", "second"][index], if other_revision { "other" } else { "head" }, receipt, now));
            confirmed[index] |= receipt && !other_revision;
            for (index, source) in ["first", "second"].iter().enumerate() {
                let outcome = &open.notes.turn_deliveries[*source].episodes[0].outcome;
                assert_eq!(matches!(outcome, TurnDeliveryOutcome::Delivered { .. }), confirmed[index]);
            }
            match &unrelated {
                Some(unrelated) => assert_eq!(open.notes.attention.as_ref(), Some(unrelated)),
                None => {
                    let raised = open.notes.attention.as_ref().map(|attention| (attention.source.as_str(), attention.raised_at));
                    let overdue = !confirmed.iter().all(|confirmed| *confirmed);
                    assert_eq!(raised, overdue.then_some((ConvoyAttention::QUEUED_TURN_SOURCE, now)));
                }
            }
        }
        for end in [
            ConvoyEnd::Delivered { disposition: "merged".into() },
            ConvoyEnd::Failed { reason: "failed".into() },
            ConvoyEnd::Abandoned { reason: "stopped".into() },
        ] {
            let mut over = open.clone();
            over.notes.turn_deliveries.get_mut("first").expect("first").episodes[0].outcome = queued("first", start);
            over.notes.attention = Some(unrelated.clone().unwrap_or_else(|| attention(ConvoyAttention::QUEUED_TURN_SOURCE)));
            let mut over = ended(over, end);
            write(&mut over, &NotePatch::ObserveQueuedTurnDeliveries { observations: Vec::new(), observed_at: now });
            assert_eq!(over.notes.attention, unrelated, "an over convoy's queued turns ask for nothing");
        }
    }

    // #2634: hook health is advisory. It raises and clears its own attention, and neither replaces
    // nor clears what settlement raised since the health was read.
    #[test]
    fn turn_hook_health_preserves_other_attention() {
        let observed_at = crate::clock::fixed();
        let mut convoy = convoy(&["coder"]);
        let health = |reason: Option<&str>| NotePatch::ObserveTurnHookHealth { reason: reason.map(str::to_owned), observed_at };
        write(&mut convoy, &health(Some("no hook")));
        assert_eq!(convoy.attention().map(|attention| attention.reason.as_str()), Some("no hook"));
        write(&mut convoy, &health(None));
        assert_eq!(convoy.attention(), None);
        convoy.notes.attention = Some(attention("settlement"));
        for reason in [Some("no hook"), None] {
            write(&mut convoy, &health(reason));
            assert_eq!(convoy.attention(), Some(&attention("settlement")), "{reason:?}");
        }
    }

    // #2758: holding a delivery again keeps the first hold; resuming another crew leaves it, and
    // resuming its target ends it with the attention it raised.
    #[test]
    fn a_hold_is_stable_until_its_target_resumes() {
        let workflow = crate::single_agent_workflow_spec();
        assert!(workflow.turn_delivery.contains_key(CHECKS), "the stock rule");
        let mut snapshot = sample_workflow(&["coder", "reviewer"]);
        snapshot.turn_delivery = workflow.turn_delivery;
        let mut convoy = of(snapshot);
        let hold =
            |raised_at| NotePatch::HoldTurnDelivery { source: CHECKS.into(), hold: ConvoyAttention { raised_at, ..attention(CHECKS) } };
        let at = crate::clock::fixed();
        write(&mut convoy, &hold(at));
        write(&mut convoy, &hold(at + chrono::Duration::seconds(1)));
        assert_eq!(convoy.turn_delivery_holds(), [attention(CHECKS)]);
        write(&mut convoy, &resume("reviewer", ResumeIntent::Reopen));
        assert_eq!(convoy.turn_delivery_holds(), [attention(CHECKS)]);
        write(&mut convoy, &resume("coder", ResumeIntent::Reopen));
        assert!(convoy.turn_delivery_holds().is_empty());
        assert_eq!(convoy.attention(), None);
    }

    // #3565: an accepted delivery for a new subject revision releases its source's hold, whether or
    // not it opened a new turn; one that opened none leaves another source's attention.
    #[test]
    fn an_accepted_delivery_releases_its_sources_hold() {
        for new_turn in [true, false] {
            let mut convoy = convoy(&["coder"]);
            write(&mut convoy, &NotePatch::HoldTurnDelivery { source: CHECKS.into(), hold: attention(CHECKS) });
            write(&mut convoy, &delivered(accepted(new_turn), "coder"));
            assert!(convoy.turn_delivery_holds().is_empty(), "new_turn={new_turn}");
            assert_eq!(convoy.attention(), None, "new_turn={new_turn}");
        }
        let mut convoy = convoy(&["coder"]);
        convoy.notes.attention = Some(attention("operator"));
        write(&mut convoy, &delivered(accepted(false), "coder"));
        assert_eq!(convoy.attention(), Some(&attention("operator")));
    }

    // #3145: a reminder changes nothing of a Done seat's claim once every promise is settled; an
    // operator's explicit reopening does, and either opens an unsettled seat's turn.
    #[test]
    fn a_reminder_leaves_a_settled_claim() {
        for state in [PromiseState::Open, PromiseState::Submitted, PromiseState::Kept, PromiseState::Retracted] {
            for intent in [ResumeIntent::Reminder, ResumeIntent::Reopen] {
                let mut convoy = convoy(&["coder"]);
                for promise in convoy.launch.promises.get_mut("work").and_then(|roles| roles.get_mut("coder")).expect("owed") {
                    promise.state = state;
                }
                let mut convoy = read(&convoy, ConvoyNotes::default());
                write(&mut convoy, &resume("coder", intent));
                let resumed = !state.terminal() || intent == ResumeIntent::Reopen;
                assert_eq!(convoy.notes.seat("work", "coder").task_assigned, resumed, "{state:?} {intent:?}");
            }
        }
    }

    // A seat is assigned its task by a handoff, a resume or a delivered turn, and by nothing else;
    // each about a seat the convoy lacks notes nothing.
    #[test]
    fn only_a_delivered_task_assigns_its_seat() {
        let hand_off = |role: &str| NotePatch::HandOff { vessel: "work".into(), role: role.into() };
        for role in ["coder", "absent"] {
            for patch in [hand_off(role), resume(role, ResumeIntent::Turn), delivered(accepted(true), role)] {
                let mut convoy = convoy(&["coder"]);
                assert!(!convoy.crew["work"]["coder"].task_assigned);
                write(&mut convoy, &patch);
                assert_eq!(convoy.crew["work"]["coder"].task_assigned, role == "coder", "{patch:?}");
                assert_eq!(convoy.notes.crew.len(), usize::from(role == "coder"), "{patch:?}");
            }
        }
    }

    // #3118: the same report again is the same stall, with its supervision and diagnostics kept; a
    // changed reason, proposal or message, or a report after the seat progressed, is a new one. The
    // seat reads Stalled with the report its crew made.
    #[hegel::test]
    fn a_repeated_stall_report_is_one_episode(tc: hegel::TestCase) {
        // Role names overlapping the field path's suffix pin its exact reading.
        let role = tc.draw(gs::sampled_from(vec!["coder", "coder.phase", ".phase", "phase.phase"]));
        let change = tc.draw(gs::integers::<usize>().max_value(3));
        let progressed = tc.draw(gs::booleans());
        let start = crate::clock::fixed();
        let mut convoy = convoy(&[role]);
        write(&mut convoy, &stall(role, start, "needs decision"));
        assert_eq!(convoy.crew["work"][role].phase, CrewWorkPhase::Stalled);
        let mut escalated = convoy.stalled().cloned().expect("stalled");
        escalated.supervision_index = Some(1);
        escalated.evidence.push_str("; supervisor reconnecting");
        write(&mut convoy, &NotePatch::SetStall { condition: escalated.clone() });
        assert_eq!(convoy.stall_report(&escalated), Some("needs decision"), "its report, without the judge's diagnostics");
        if progressed {
            write(&mut convoy, &resume(role, ResumeIntent::Reopen));
            assert_eq!((convoy.stalled(), convoy.crew["work"][role].phase), (None, CrewWorkPhase::Working));
        }
        let mut again = stall(role, start + chrono::Duration::seconds(1), "needs decision");
        if let NotePatch::StallCrew { reason, proposed_disposition, message, .. } = &mut again {
            match change {
                1 => *reason = StallReason::Decision,
                2 => *proposed_disposition = Some(StallProposedDisposition::ReduceScope),
                3 => *message = "new evidence".into(),
                _ => {}
            }
        }
        write(&mut convoy, &again);
        let now = convoy.stalled().cloned().expect("stalled");
        if progressed || change != 0 {
            assert_eq!((now.began_at, now.supervision_index), (start + chrono::Duration::seconds(1), None));
        } else {
            assert_eq!(now, escalated);
        }
    }

    // #6051: guidance ends a stall, its crew's own included, but not one observed at a prompt.
    #[test]
    fn guidance_ends_no_stall_at_a_prompt() {
        use crate::stall_evidence::needs_input;
        let asks = needs_input(Some("Bash: ls"));
        for (source, evidence, stays) in [
            (StallEvidenceSource::Hook, asks.as_str(), true),
            (StallEvidenceSource::Screen, "NeedsInput", true),
            (StallEvidenceSource::Hook, "idle", false),
            (StallEvidenceSource::Crew, asks.as_str(), false),
        ] {
            let mut convoy = convoy(&["coder"]);
            write(&mut convoy, &stall("coder", crate::clock::fixed(), evidence));
            let mut condition = convoy.stalled().cloned().expect("stalled");
            condition.source = source.clone();
            write(&mut convoy, &NotePatch::SetStall { condition: condition.clone() });
            write(&mut convoy, &resume("coder", ResumeIntent::Reminder));
            assert_eq!(convoy.stalled(), stays.then_some(&condition), "{source:?} {evidence}");
        }
    }

    // A crew's stall starts its nudges over, and a settled seat's late report raises none; the end
    // of a convoy ends its stalls.
    #[test]
    fn a_stall_resets_nudges_and_ends_with_its_seat_or_convoy() {
        let at = crate::clock::fixed();
        let mut convoy = convoy(&["coder"]);
        write(&mut convoy, &stall("coder", at, "needs decision"));
        assert!(convoy.stalled().is_some());
        let mut over = ended(convoy.clone(), ConvoyEnd::Abandoned { reason: "stopped".into() });
        write(&mut over, &stall("coder", at, "too late"));
        assert!(over.notes.stalls.is_empty(), "an over convoy has no stall");

        for promise in convoy.launch.promises.get_mut("work").and_then(|roles| roles.get_mut("coder")).expect("owed") {
            promise.state = PromiseState::Kept;
        }
        let kept = SeatRecord { kept_at: Some(at), ..SeatRecord::default() };
        convoy.launch.seats = BTreeMap::from([("work".into(), BTreeMap::from([("coder".into(), kept)]))]);
        let mut done = read(&convoy, ConvoyNotes::default());
        write(&mut done, &stall("coder", at, "too late"));
        assert!(done.notes.stalls.is_empty(), "a settled seat owes nothing");
    }

    // Putting back a failed turn's activation restores the seat's notes and stall, and leaves a
    // seat another action has changed since.
    #[test]
    fn a_failed_activation_is_put_back_unless_the_seat_moved_on() {
        let mut convoy = convoy(&["coder"]);
        write(&mut convoy, &stall("coder", crate::clock::fixed(), "needs decision"));
        let previous = convoy.notes.clone();
        write(&mut convoy, &resume("coder", ResumeIntent::Reopen));
        let activated = convoy.notes.clone();
        let restore = NotePatch::RestoreTurnActivation {
            vessel: "work".into(),
            role: "coder".into(),
            activated: Box::new(activated),
            previous: Box::new(previous.clone()),
        };
        let mut moved = convoy.clone();
        let follow_up = Some(ResourceRef::new("flotilla.work/v1", "Message", "flotilla", "next"));
        write(&mut moved, &NotePatch::QueueMessageFollowUp { vessel: "work".into(), role: "coder".into(), message: follow_up });
        let before = moved.notes.clone();
        write(&mut moved, &restore);
        assert_eq!(moved.notes, before);
        write(&mut convoy, &restore);
        assert_eq!(convoy.notes, previous);
    }

    // A failed delivery keeps the attention its first failure raised across retries that fail
    // alike, and never replaces another source's.
    #[test]
    fn a_delivery_retry_preserves_original_and_unrelated_attention() {
        let now = crate::clock::fixed();
        let failure = TurnDeliveryFailure::builder()
            .reason("missing observation".into())
            .failed_at(now)
            .kind(TurnDeliveryFailureKind::Transient)
            .attempts(1)
            .retry_at(now)
            .build();
        let fail = |failure: &TurnDeliveryFailure| NotePatch::FailTurnDelivery { source: "checks".into(), failure: failure.clone() };
        let mut convoy = convoy(&["coder"]);
        write(&mut convoy, &fail(&failure));
        let original = convoy.attention().cloned();
        assert!(original.is_some());
        let retry = TurnDeliveryFailure { attempts: 2, failed_at: now + chrono::Duration::seconds(5), ..failure };
        write(&mut convoy, &fail(&retry));
        assert_eq!(convoy.attention().cloned(), original);
        assert_eq!(convoy.notes.turn_deliveries["checks"].failure.as_ref().map(|failure| failure.attempts), Some(2));
        convoy.notes.attention = Some(attention("settlement"));
        write(&mut convoy, &fail(&TurnDeliveryFailure { reason: "new failure".into(), ..retry }));
        assert_eq!(convoy.attention(), Some(&attention("settlement")));
    }
}
