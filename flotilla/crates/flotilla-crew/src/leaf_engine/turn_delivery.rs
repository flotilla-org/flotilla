use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flotilla_protocol::{Leaf, LeafAddress};
use flotilla_resources::{
    address::{artifact_address, leaf_address, leaf_condition, leaf_record_name},
    evaluate_leaf, expected_change_request_leaves, external_patches, template_leaf, ArtifactLeafSubject, ChangeRequestLeafSubject, Convoy,
    ConvoyAttention, HoldAct, IssueLeafSubject, LeafSubject, ObservedChecks, ResourceError, ResourceObject, StatusPatch,
    TerminalSessionSource, ThreeValue, TurnDeliveryEpisode, TurnDeliveryOutcome, TurnDeliveryRule, CONVOY_LABEL, ROLE_LABEL, VESSEL_LABEL,
};

use super::stalls::{is_active_change_request_probe, is_conflict_probe, is_merged_settlement_probe, launch_underway};
use super::{CrewTurnAdmission, CrewTurnIntent, LeafSubscriptionTable, Party, TurnDeliveryActuator};

/// A turn's subject: `address` at `revision`.
fn subject_reference(address: flotilla_address::Address, revision: String) -> Result<flotilla_messaging::IntentReference, String> {
    let revision = flotilla_address::Revision::new(revision).map_err(|error| format!("subject {address}: {error}"))?;
    Ok(flotilla_messaging::IntentReference::subject(address, revision))
}

/// Immutable producer key shared by escalation publication and pre-replication replies.
pub(crate) fn turn_message_producer_key(source: &str, subject_revision: &str) -> String {
    format!("turn-delivery:{source}:{subject_revision}")
}
#[derive(Debug, Clone)]
pub(super) struct DeliveryError {
    pub(super) reason: String,
    kind: flotilla_resources::TurnDeliveryFailureKind,
}
impl From<String> for DeliveryError {
    fn from(reason: String) -> Self {
        Self { reason, kind: flotilla_resources::TurnDeliveryFailureKind::Transient }
    }
}
impl DeliveryError {
    pub(super) fn permanent(reason: impl Into<String>) -> Self {
        Self { reason: reason.into(), kind: flotilla_resources::TurnDeliveryFailureKind::Permanent }
    }
}

pub(super) struct UnavailableTurnDeliveryActuator;

#[async_trait]
impl TurnDeliveryActuator for UnavailableTurnDeliveryActuator {
    async fn deliver(&self, _request: &CrewTurnIntent) -> Result<CrewTurnAdmission, String> {
        Err("turn-delivery actuator unavailable".to_string())
    }

    async fn hold(&self, _request: &CrewTurnIntent, _act: &HoldAct, _reason: &str) -> Result<(), String> {
        Err("turn-delivery hold actuator unavailable".to_string())
    }
}

/// One convoy's failures not yet written, newest per source, and whether a
/// firing is already writing them.
#[derive(Default)]
pub(super) struct PendingFailures {
    pub(super) failures: BTreeMap<String, DeliveryError>,
    pub(super) writing: bool,
}

/// Pending failures per `(namespace, convoy)`.
pub(super) type PendingFailureMap = Mutex<HashMap<(String, String), PendingFailures>>;

/// Every pending failure of one convoy, applied in one status write. Attempts
/// and backoff derive from the status each optimistic retry reads; `changed`
/// names the sources whose failure evidence differs from that status.
struct FailTurnDeliveries {
    failures: BTreeMap<String, DeliveryError>,
    now: DateTime<Utc>,
    changed: Mutex<Vec<String>>,
}

impl FailTurnDeliveries {
    fn failure(
        &self,
        status: &flotilla_resources::ConvoyStatus,
        source: &str,
        error: &DeliveryError,
    ) -> flotilla_resources::TurnDeliveryFailure {
        let prior = status.turn_deliveries.get(source).and_then(|delivery| delivery.failure.as_ref());
        let attempts = prior.map_or(1, |prior| prior.attempts.saturating_add(1));
        let delay = 5_i64.saturating_mul(1_i64 << attempts.saturating_sub(1).min(6)).min(300);
        flotilla_resources::TurnDeliveryFailure::builder()
            .reason(error.reason.clone())
            .failed_at(self.now)
            .kind(error.kind)
            .attempts(attempts)
            .retry_at(self.now + chrono::Duration::seconds(delay))
            .build()
    }
}

impl StatusPatch<flotilla_resources::ConvoyStatus> for FailTurnDeliveries {
    fn apply(&self, status: &mut flotilla_resources::ConvoyStatus) {
        let mut changed = self.changed.lock().expect("changed turn-delivery failures");
        changed.clear();
        for (source, error) in &self.failures {
            let prior = status.turn_deliveries.get(source).and_then(|delivery| delivery.failure.as_ref());
            if prior.is_none_or(|prior| prior.reason != error.reason || prior.kind != error.kind) {
                changed.push(source.clone());
            }
            let failure = self.failure(status, source, error);
            flotilla_resources::ConvoyStatusPatch::FailTurnDelivery { source: source.clone(), failure }.apply(status);
        }
    }
}

/// The single writer of one convoy's pending failures. A batch it fails to
/// write, or abandons when its firing is cancelled, returns to the pending set
/// for the next failure's writer; failures recorded since keep precedence.
pub(super) struct FailureWriter<'a> {
    pending: &'a PendingFailureMap,
    key: (String, String),
    in_flight: Option<BTreeMap<String, DeliveryError>>,
    released: bool,
}

impl<'a> FailureWriter<'a> {
    pub(super) fn new(pending: &'a PendingFailureMap, key: (String, String)) -> Self {
        Self { pending, key, in_flight: None, released: false }
    }

    /// Takes the failures recorded since the last write. With none left it
    /// frees the slot in the same critical section, so it never touches a
    /// newer writer's entry.
    pub(super) fn next_batch(&mut self) -> Option<BTreeMap<String, DeliveryError>> {
        let mut pending = self.pending.lock().expect("pending turn-delivery failures");
        match pending.get_mut(&self.key) {
            Some(entry) if !entry.failures.is_empty() => {
                let batch = std::mem::take(&mut entry.failures);
                self.in_flight = Some(batch.clone());
                Some(batch)
            }
            _ => {
                pending.remove(&self.key);
                self.released = true;
                None
            }
        }
    }

    fn written(&mut self) {
        self.in_flight = None;
    }

    /// The convoy is gone: nothing can record its failures, so drop them all
    /// and free the slot rather than keep them pending for the daemon's life.
    fn abandon(&mut self) {
        self.in_flight = None;
        self.pending.lock().expect("pending turn-delivery failures").remove(&self.key);
        self.released = true;
    }
}

impl Drop for FailureWriter<'_> {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        let mut pending = self.pending.lock().expect("pending turn-delivery failures");
        let entry = pending.entry(self.key.clone()).or_default();
        for (source, error) in self.in_flight.take().into_iter().flatten() {
            entry.failures.entry(source).or_insert(error);
        }
        entry.writing = false;
        if entry.failures.is_empty() {
            pending.remove(&self.key);
        }
    }
}

impl LeafSubscriptionTable {
    /// Records a delivery failure. Concurrent failures for one convoy coalesce:
    /// the first firing writes every failure pending for that convoy in one
    /// status write, and firings that arrive meanwhile leave theirs to it (#3455).
    pub(super) async fn record_delivery_failure(
        &self,
        namespace: &str,
        convoy: &str,
        source: &str,
        error: &DeliveryError,
    ) -> Result<(), String> {
        let key = (namespace.to_string(), convoy.to_string());
        {
            let mut pending = self.inner.pending_failures.lock().expect("pending turn-delivery failures");
            let entry = pending.entry(key.clone()).or_default();
            entry.failures.insert(source.to_string(), error.clone());
            if entry.writing {
                return Ok(());
            }
            entry.writing = true;
        }
        // A failed write returns its batch to the pending set and frees the slot;
        // the next failure for this convoy writes it again with its own. Until
        // then a follower's failure is only in memory, with no durable backoff:
        // its turn row stays armed and level-triggered, so the next observation
        // or convoy event re-fires the delivery, which fails again and records.
        let mut writer = FailureWriter::new(&self.inner.pending_failures, key);
        while let Some(failures) = writer.next_batch() {
            match self.write_delivery_failures(namespace, convoy, failures).await {
                Ok(()) => writer.written(),
                Err(error @ ResourceError::NotFound { .. }) => {
                    writer.abandon();
                    return Err(error.to_string());
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(())
    }

    async fn write_delivery_failures(
        &self,
        namespace: &str,
        convoy: &str,
        failures: BTreeMap<String, DeliveryError>,
    ) -> Result<(), ResourceError> {
        let patch = FailTurnDeliveries { failures, now: flotilla_resources::clock::now(), changed: Default::default() };
        // Read here, not in the note, so a missing convoy stays NotFound and its batch is pruned.
        let current = self.inner.reads.convoys.get(namespace, convoy).await?;
        let written =
            flotilla_resources::convoy::engine::note(&self.inner.convoy_engine, &current, &patch).map_err(ResourceError::other)?;
        let status = written.status.unwrap_or_default();
        for source in patch.changed.lock().expect("changed turn-delivery failures").iter() {
            let (Some(error), Some(failure)) =
                (patch.failures.get(source), status.turn_deliveries.get(source).and_then(|delivery| delivery.failure.as_ref()))
            else {
                continue;
            };
            let retry_seconds = failure.retry_at.signed_duration_since(failure.failed_at).num_seconds();
            tracing::warn!(%convoy, %source, error = %error.reason, failure_kind = ?error.kind, attempts = failure.attempts, retry_seconds, "turn delivery failed");
        }
        Ok(())
    }

    pub(super) async fn deliver_turn(
        &self,
        subscription_id: uuid::Uuid,
        convoy_name: &str,
        source: &str,
        rule: &TurnDeliveryRule,
        leaf: &Leaf,
    ) -> Result<(), DeliveryError> {
        let namespace = self
            .inner
            .rows
            .lock()
            .await
            .get(&subscription_id)
            .map(|row| row.namespace.clone())
            .ok_or_else(|| "turn-delivery subscription disappeared".to_string())?;
        let convoys = &*self.inner.reads.convoys;
        let convoy = convoys.get(&namespace, convoy_name).await.map_err(|error| error.to_string())?;
        let status = convoy.status.as_ref().ok_or_else(|| format!("convoy `{convoy_name}` has no status"))?;
        if status.turn_deliveries.get(source).and_then(|delivery| delivery.failure.as_ref()).is_some_and(|failure| {
            failure.kind == flotilla_resources::TurnDeliveryFailureKind::Permanent || flotilla_resources::clock::now() < failure.retry_at
        }) {
            return Ok(());
        }
        // A stale firing after settlement has no work left to deliver.
        if status.phase.is_terminal() {
            return Ok(());
        }
        if !status.crew_work.get(&rule.to.vessel).is_some_and(|crew| crew.contains_key(&rule.to.role)) {
            return Err(DeliveryError::from("turn-delivery target crew is absent".to_string()));
        }
        let claim = status.crew_work.get(&rule.to.vessel).and_then(|crew| crew.get(&rule.to.role));
        let claim_at = claim.and_then(|claim| claim.finished_at);
        let forges = self.namespace_forges(&namespace).await?;
        let active_probe = is_active_change_request_probe(status, rule, leaf, &forges);
        // A cached row can fire after its target stalls or settles, before the
        // reconciler removes it. Judge eligibility against the current status.
        if (launch_underway(status.phase) || is_merged_settlement_probe(leaf)) && !active_probe {
            return Ok(());
        }
        let active_conflict = active_probe && is_conflict_probe(leaf);
        // `progress` is the revision the crew can advance (a PR head, an issue
        // update, an artifact's subject); `subject_revision` also names what
        // distinguishes repeat firings at it (an artifact digest).
        let (subject_revision, progress, evidence_at, brief, message_subject, owes) = match &leaf.address {
            LeafAddress::ChangeRequest { number, .. } => {
                let record_name = leaf_record_name(&leaf.address, &forges)?;
                let record =
                    self.inner.reads.change_requests.get_read(&namespace, &record_name).await.map_err(|error| error.to_string())?;
                let cr =
                    record.object.status.as_ref().ok_or_else(|| format!("change-request observation `{record_name}` has no status"))?;
                // A firing judged an earlier observation; deliver only what the current one still
                // satisfies, or a stale firing records a turn at a revision that never fired (checks
                // pending). The value is judged as of its observation: freshness is judged by the row
                // before it fires, not here.
                let mut current = ChangeRequestLeafSubject {
                    change_request: &record.object,
                    now: flotilla_resources::clock::now(),
                    stale_after: std::time::Duration::MAX,
                };
                if let Some(observed_at) = current.observed_at(&leaf.field_path) {
                    current.now = observed_at;
                }
                if evaluate_leaf(leaf, Some(&current), None)?.result != ThreeValue::True {
                    return Ok(());
                }
                let merged_settlement = is_merged_settlement_probe(leaf);
                // Once the world is terminal, active CI/review probes cannot add
                // competing reminders beside the explicit settlement delivery.
                if active_probe && !merged_settlement && cr.state.value == Some(flotilla_resources::ObservedChangeRequestState::Merged) {
                    return Ok(());
                }
                // The fallback is agent-facing firing context only; a merged
                // episode is identified by the PR address below, never its head.
                let head_sha = if merged_settlement {
                    cr.head_sha.value.clone().unwrap_or_else(|| "unknown".into())
                } else {
                    cr.head_sha.value.clone().ok_or_else(|| "change-request head SHA is unknown".to_string())?
                };
                if claim_at.is_some_and(|claim_at| cr.head_sha.observed_at <= claim_at) {
                    return Ok(());
                }
                let evidence_at = match leaf.field_path.as_str() {
                    ".state" => cr.state.observed_at,
                    ".checks" => cr.checks.observed_at,
                    ".review.actionable-at-head" => cr.review.actionable_at_head.observed_at,
                    ".mergeable" => cr.mergeable.observed_at,
                    _ => {
                        return Err(DeliveryError::permanent(format!(
                            "turn-delivery leaf path `{}` has no firing evidence timestamp",
                            leaf.field_path
                        )))
                    }
                };
                let mut brief = if active_conflict {
                    flotilla_agent::prompts::render(
                        flotilla_agent::prompts::TURN_CONFLICT,
                        serde_json::json!({ "brief": rule.brief.trim(), "number": number }),
                    )
                } else if active_probe {
                    let checks = match cr.checks.value {
                        Some(ObservedChecks::Pass) => "pass",
                        Some(ObservedChecks::Fail) => "fail",
                        Some(ObservedChecks::Pending) => "pending",
                        None => "unknown",
                    };
                    let actionable_review = match cr.review.actionable_at_head.value {
                        Some(true) => "true",
                        Some(false) => "false",
                        None => "unknown",
                    };
                    flotilla_agent::prompts::render(
                        flotilla_agent::prompts::TURN_FIRING_CONTEXT,
                        serde_json::json!({
                            "brief": rule.brief.trim(),
                            "source": source,
                            "probe": {
                                "head_sha": head_sha,
                                "checks": checks,
                                "failing_checks": failing_checks(cr),
                                "actionable_review": actionable_review,
                            },
                            "convoy": format!("{namespace}/{convoy_name}"),
                            "crew": format!("{}/{}", rule.to.vessel, rule.to.role),
                        }),
                    )
                } else {
                    claim_at
                        .map(|claim_at| {
                            compose_change_request_turn_brief(
                                &convoy,
                                source,
                                rule,
                                leaf,
                                cr,
                                claim_at,
                                claim.and_then(|claim| claim.decision_ledger_ref.as_deref()),
                            )
                        })
                        .unwrap_or_default()
                };
                if merged_settlement {
                    let pending: Vec<_> = flotilla_resources::promises::owned(status, &rule.to.vessel, &rule.to.role)
                        .iter()
                        .filter(|promise| !promise.state.terminal())
                        .collect();
                    if !pending.is_empty() {
                        brief.push_str("\nSubmit the remaining deliverables; your part ends when these promises are kept:\n\n");
                        for promise in pending {
                            brief.push_str(&format!("- `{}` ({})\n", promise.id, promise.kind.as_str()));
                        }
                    }
                }
                // Merge is one terminal episode for the subject, independent of
                // later head observations (including a previously unknown head).
                let revision = if merged_settlement {
                    format!("{}@merged", leaf.address)
                } else {
                    match change_request_turn_revision(leaf, cr) {
                        Some(revision) => revision,
                        None => return Ok(()),
                    }
                };
                // The change request at its head; at its observation's revision while the head is unknown.
                let at = cr.head_sha.value.clone().unwrap_or_else(|| record.object.metadata.resource_version.clone());
                let subject = subject_reference(leaf_address(&leaf.address, &forges)?, at)?;
                let owes = asks_to_act(
                    rule,
                    &leaf.address,
                    &ChangeRequestLeafSubject {
                        change_request: &record.object,
                        now: flotilla_resources::clock::now(),
                        stale_after: std::time::Duration::MAX,
                    },
                )?;
                (revision.clone(), revision, evidence_at, brief, Some(subject), owes)
            }
            LeafAddress::Issue { .. } => {
                let record_name = leaf_record_name(&leaf.address, &forges)?;
                let record = self.inner.reads.issues.get_read(&namespace, &record_name).await.map_err(|error| error.to_string())?;
                let issue = record.object.status.as_ref().ok_or_else(|| format!("issue observation `{record_name}` has no status"))?;
                let updated_at = issue.updated_at.value.ok_or_else(|| "issue updated-at is unknown".to_string())?;
                if claim_at.is_some_and(|claim_at| updated_at <= claim_at) {
                    return Ok(());
                }
                let evidence_at = match leaf.field_path.as_str() {
                    ".state" => issue.state.observed_at,
                    ".updated-at" => issue.updated_at.observed_at,
                    path if path.starts_with(".labels.") => issue.labels.observed_at,
                    _ => {
                        return Err(DeliveryError::permanent(format!(
                            "turn-delivery leaf path `{}` has no firing evidence timestamp",
                            leaf.field_path
                        )))
                    }
                };
                let observation = serde_json::json!({
                    "kind": "issue",
                    "updated_at": updated_at.to_string(),
                    "state": format!("{:?}", issue.state.value),
                    "labels": format!("{:?}", issue.labels.value),
                });
                let brief = claim_at
                    .map(|claim_at| {
                        compose_subject_turn_brief(
                            &convoy,
                            source,
                            rule,
                            leaf,
                            observation,
                            claim_at,
                            claim.and_then(|claim| claim.decision_ledger_ref.as_deref()),
                        )
                    })
                    .unwrap_or_default();
                let revision = format!("{}@{}", leaf.address, updated_at.to_rfc3339());
                let owes = asks_to_act(
                    rule,
                    &leaf.address,
                    &IssueLeafSubject {
                        issue: &record.object,
                        now: flotilla_resources::clock::now(),
                        stale_after: std::time::Duration::MAX,
                    },
                )?;
                (
                    revision.clone(),
                    revision,
                    evidence_at,
                    brief,
                    Some(subject_reference(leaf_address(&leaf.address, &forges)?, updated_at.to_rfc3339())?),
                    owes,
                )
            }
            LeafAddress::Artifact { convoy: artifact_convoy, producer, kind, subject } => {
                if matches!(
                    flotilla_resources::SubjectVariable::of(&rule.on),
                    Ok(flotilla_resources::SubjectVariable::Artifact {
                        about: flotilla_resources::ArtifactSubjectBinding::ChangeRequestHead,
                        ..
                    })
                ) {
                    let leaves = expected_change_request_leaves(&convoy, &forges)?;
                    let mut bound_to_current_head = false;
                    for candidate in leaves {
                        if !matches!(candidate.address, LeafAddress::ChangeRequest { .. }) {
                            continue;
                        }
                        let Ok(name) = leaf_record_name(&candidate.address, &forges) else { continue };
                        let record = self.inner.reads.change_requests.get_read(&namespace, &name).await;
                        if record.ok().and_then(|record| record.object.status.and_then(|status| status.head_sha.value)).as_deref()
                            == Some(subject.as_str())
                        {
                            bound_to_current_head = true;
                            break;
                        }
                    }
                    if !bound_to_current_head {
                        return Ok(());
                    }
                }
                // TODO(#3366): resolve with the namespace's Forges rather than an empty list.
                let name = leaf_record_name(&leaf.address, &[])?;
                let artifact = self.inner.reads.artifacts.get_read(&namespace, &name).await.map_err(|error| error.to_string())?.object;
                let bound_leaf = Leaf {
                    address: LeafAddress::Artifact {
                        convoy: artifact_convoy.clone(),
                        producer: producer.clone(),
                        kind: kind.clone(),
                        subject: subject.clone(),
                    },
                    ..leaf.clone()
                };
                if evaluate_leaf(&bound_leaf, Some(&ArtifactLeafSubject(&artifact)), None)?.result != ThreeValue::True {
                    return Ok(());
                }
                let evidence_at = artifact.spec.recorded_at.unwrap_or(artifact.metadata.creation_timestamp);
                let observation = serde_json::json!({
                    "kind": "artifact",
                    "name": name.to_string(),
                    "subject": subject.to_string(),
                    "digest": artifact.spec.digest.to_string(),
                    "summary": serde_json::to_string(&artifact.spec.summary).map_err(|error| error.to_string())?,
                });
                let brief = claim_at
                    .map(|claim_at| {
                        compose_subject_turn_brief(
                            &convoy,
                            source,
                            rule,
                            leaf,
                            observation,
                            claim_at,
                            claim.and_then(|claim| claim.decision_ledger_ref.as_deref()),
                        )
                    })
                    .unwrap_or_default();
                let owes = asks_to_act(rule, &bound_leaf.address, &ArtifactLeafSubject(&artifact))?;
                (
                    format!("{subject}@{}", artifact.spec.digest),
                    subject.clone(),
                    evidence_at,
                    brief,
                    Some(subject_reference(
                        artifact_address(&artifact.spec.convoy, &artifact.spec.producer, &artifact.spec.kind, &artifact.spec.subject)?,
                        artifact.spec.digest.clone(),
                    )?),
                    owes,
                )
            }
            _ => return Err(DeliveryError::permanent("turn-delivery leaf is not externally observed")),
        };
        if status
            .turn_deliveries
            .get(source)
            .is_some_and(|delivery| delivery.episodes.iter().any(|episode| episode.subject_revision == subject_revision))
        {
            return Ok(());
        }
        // A hold stays latched while the subject stays put; a new subject
        // revision is progress and reopens delivery (#3565).
        if status.turn_deliveries.get(source).and_then(|delivery| delivery.episodes.last()).is_some_and(|episode| {
            matches!(episode.outcome, TurnDeliveryOutcome::Refused { hold_executed: true, .. })
                && same_progress(&episode.subject_revision, &progress)
        }) {
            return Ok(());
        }
        // Active checks/review turns require evidence newer than this work's start;
        // an already-green adopted PR waits for a fresh observation.
        let judged_at = claim_at
            .or_else(|| active_probe.then(|| status.started_at.unwrap_or(convoy.metadata.creation_timestamp)))
            .ok_or_else(|| format!("turn-delivery target {}/{} has no settlement claim", rule.to.vessel, rule.to.role))?;
        if !active_conflict && evidence_at <= judged_at {
            return Ok(());
        }

        let request = CrewTurnIntent::builder()
            .namespace(namespace.clone())
            .convoy(convoy_name.to_string())
            .source(source.to_string())
            .vessel(rule.to.vessel.clone())
            .role(rule.to.role.clone())
            .brief(brief)
            .subject_revision(subject_revision.clone())
            .maybe_subject(match &leaf.address {
                LeafAddress::ChangeRequest { service, scope, number } => Some(flotilla_protocol::Subject {
                    kind: flotilla_protocol::SubjectKind::ChangeRequest,
                    source: flotilla_protocol::IssueSource { service: service.clone(), scope: scope.clone() },
                    id: number.to_string(),
                }),
                LeafAddress::Issue { service, scope, number } => Some(flotilla_protocol::Subject {
                    kind: flotilla_protocol::SubjectKind::Issue,
                    source: flotilla_protocol::IssueSource { service: service.clone(), scope: scope.clone() },
                    id: number.to_string(),
                }),
                _ => None,
            })
            .sender(Party::fleet("turn-rules"))
            .references(message_subject.into_iter().collect())
            .delivery_condition(leaf_condition(leaf, Some(&convoy.spec.project_ref), &forges)?)
            .build();
        let run = status.turn_deliveries.get(source).map_or(0, |delivery| unprogressed_run(&delivery.episodes, &progress));
        let now = flotilla_resources::clock::now();
        let patch = if run >= self.inner.episode_limit as usize {
            let reason = format!(
                "turn delivery refused after {} consecutive episodes for condition source `{source}` at subject revision `{progress}`; a new subject revision or a resume clears this hold",
                self.inner.episode_limit
            );
            let actuator = self.inner.turn_delivery.lock().await.clone();
            actuator.hold(&request, &rule.hold, &reason).await?;
            external_patches::refuse_turn_delivery(
                source.to_string(),
                TurnDeliveryEpisode {
                    subject_revision: subject_revision.clone(),
                    evidence_at,
                    judged_claim_at: judged_at,
                    outcome: TurnDeliveryOutcome::Refused { reason: reason.clone(), refused_at: now, hold_executed: true },
                    owes,
                },
                ConvoyAttention { source: source.to_string(), reason, raised_at: now },
            )
        } else {
            let sessions = self
                .inner
                .reads
                .terminals
                .query(
                    &namespace,
                    &flotilla_store::StoreQuery::labels(
                        &BTreeMap::from([
                            (CONVOY_LABEL.to_string(), convoy_name.to_string()),
                            (VESSEL_LABEL.to_string(), rule.to.vessel.clone()),
                            (ROLE_LABEL.to_string(), rule.to.role.clone()),
                        ]),
                        true,
                        true,
                    ),
                )
                .await
                .map_err(|error| error.to_string())?;
            if sessions.iter().any(|session| !matches!(session.object.spec.source, TerminalSessionSource::Agent { .. })) {
                return Err(DeliveryError::permanent("turn-delivery target is not an agent"));
            }
            let admission = self.deliver(&request).await?;
            external_patches::record_turn_delivery(
                source.to_string(),
                TurnDeliveryEpisode {
                    subject_revision: subject_revision.clone(),
                    evidence_at,
                    judged_claim_at: judged_at,
                    outcome: TurnDeliveryOutcome::MessageAccepted {
                        new_turn: admission.new_turn,
                        rung: admission.rung,
                        message: admission.message,
                        accepted_at: flotilla_resources::clock::now(),
                    },
                    owes,
                },
                rule.to.vessel.clone(),
                rule.to.role.clone(),
                request.brief.clone(),
            )
        };
        // The actuator may reopen the work before publishing the session message.
        // Apply the delivery record to that newer status rather than restoring
        // the pre-delivery snapshot (which would revoke credentials again).
        flotilla_store::note_convoy(&self.inner.convoy_engine, convoys, &namespace, convoy_name, &patch).await?;
        if let Some(row) = self.inner.rows.lock().await.get_mut(&subscription_id) {
            row.episode_key.subject_revision = Some(subject_revision);
        }
        Ok(())
    }
}
/// Whether a turn of `rule` firing on the subject at `address`, observed as `subject`, asks its
/// target to act: its [`owes`](TurnDeliveryRule::owes) condition, read from the observation the
/// turn fired on. A rule without one always asks; an observation that cannot answer may ask, so
/// it counts as asking.
pub(super) fn asks_to_act(rule: &TurnDeliveryRule, address: &LeafAddress, subject: &dyn LeafSubject) -> Result<bool, String> {
    let Some(owes) = &rule.owes else { return Ok(true) };
    Ok(evaluate_leaf(&template_leaf(owes, address.clone()), Some(subject), None)?.result != ThreeValue::False)
}

/// Whether rule `rule`, firing on `leaf`, asks its target to act at observation `subject`: its
/// leaf still holds there and its turn there asks to act. One that no longer does (the review
/// approved, the checks passed, the conflict resolved) asks nothing; an observation that cannot
/// answer may ask, so it counts as asking.
pub(super) fn asks_now(rule: &TurnDeliveryRule, leaf: &Leaf, subject: &dyn LeafSubject) -> bool {
    let fires = evaluate_leaf(leaf, Some(subject), None).map_or(true, |evaluation| evaluation.result != ThreeValue::False);
    fires && asks_to_act(rule, &leaf.address, subject).unwrap_or(true)
}

/// The subject revision a turn on change-request leaf `leaf` (not a merged settlement) fires at
/// while the change request is observed as `cr`: its head, with the checks' state for a checks
/// leaf. A failure also carries a digest of its failing checks' run ids, so a re-run at the same
/// head that fails again is a new revision, whether or not its URL changed. `None` while the
/// head, or a checks leaf's checks, is unknown.
pub(super) fn change_request_turn_revision(leaf: &Leaf, cr: &flotilla_resources::ChangeRequestStatus) -> Option<String> {
    use sha2::Digest;

    let head = cr.head_sha.value.clone()?;
    if leaf.field_path != ".checks" {
        return Some(head);
    }
    Some(match cr.checks.value? {
        ObservedChecks::Pass => format!("{head}@pass"),
        ObservedChecks::Fail => {
            let mut digest = sha2::Sha256::new();
            for check in &cr.failing_checks {
                digest.update(check.run.as_bytes());
                digest.update([0]);
            }
            let digest = digest.finalize();
            format!("{head}@fail:{}", digest[..8].iter().map(|byte| format!("{byte:02x}")).collect::<String>())
        }
        ObservedChecks::Pending => format!("{head}@pending"),
    })
}

/// The failing checks of `cr`, each with the link to its run, for a turn's firing context.
fn failing_checks(cr: &flotilla_resources::ChangeRequestStatus) -> Vec<serde_json::Value> {
    cr.failing_checks.iter().map(|check| serde_json::json!({ "name": check.name, "url": check.url })).collect()
}

/// True when an episode's recorded revision is `progress` itself or a repeat
/// firing at it (`{progress}@{discriminator}`). Progress values never contain
/// `@` themselves where a discriminator follows: PR heads are SHAs, and
/// artifact turn rules bind their subject to the convoy name or the PR head
/// (`ArtifactSubjectBinding`). An issue's `address@updated-at` key is its own
/// progress and carries no discriminator.
pub(super) fn same_progress(subject_revision: &str, progress: &str) -> bool {
    subject_revision.strip_prefix(progress).is_some_and(|rest| rest.is_empty() || rest.starts_with('@'))
}

/// Latest consecutive episodes recorded while the subject stayed at `progress`.
/// The episode limit bounds this run, not the condition's lifetime turns.
fn unprogressed_run(episodes: &[TurnDeliveryEpisode], progress: &str) -> usize {
    episodes.iter().rev().take_while(|episode| same_progress(&episode.subject_revision, progress)).count()
}

pub(super) fn compose_change_request_turn_brief(
    convoy: &ResourceObject<Convoy>,
    source: &str,
    rule: &TurnDeliveryRule,
    leaf: &Leaf,
    cr: &flotilla_resources::ChangeRequestStatus,
    claim_at: DateTime<Utc>,
    decision_ledger_ref: Option<&str>,
) -> String {
    let review_link = match (&leaf.address, leaf.field_path.as_str()) {
        (LeafAddress::ChangeRequest { service, scope, number }, ".review.actionable-at-head") if service == "github.com" => {
            Some(format!("https://github.com/{scope}/pull/{number}"))
        }
        _ => None,
    };
    let observation = serde_json::json!({
        "kind": "change_request",
        "head_sha": cr.head_sha.value.as_deref().unwrap_or("unknown"),
        "actionable_review": format!("{:?}", cr.review.actionable_at_head.value),
        "review_link": review_link,
        "checks": format!("{:?}", cr.checks.value),
        "failing_checks": failing_checks(cr),
        "mergeability": format!("{:?}", cr.mergeable.value),
    });
    compose_subject_turn_brief(convoy, source, rule, leaf, observation, claim_at, decision_ledger_ref)
}

/// A turn's brief and its firing context: the condition that fired, what was observed of its
/// subject (`observation`, a `kind` and that kind's facts), the claim it fired past and the
/// convoy's repositories.
pub(super) fn compose_subject_turn_brief(
    convoy: &ResourceObject<Convoy>,
    source: &str,
    rule: &TurnDeliveryRule,
    leaf: &Leaf,
    observation: serde_json::Value,
    claim_at: DateTime<Utc>,
    decision_ledger_ref: Option<&str>,
) -> String {
    let repositories = convoy
        .spec
        .repositories
        .iter()
        .map(|repo| serde_json::json!({ "url": repo.url, "source_ref": repo.source_ref, "target_ref": repo.target_ref }))
        .collect::<Vec<_>>();
    flotilla_agent::prompts::render(
        flotilla_agent::prompts::TURN_FIRING_CONTEXT,
        serde_json::json!({
            "brief": rule.brief.trim(),
            "source": source,
            "fired": {
                "leaf": format!("{leaf:?}"),
                "observation": observation,
                "claim_fence": claim_at.to_rfc3339(),
                "decision_ledger": decision_ledger_ref,
                "repositories": repositories,
            },
            "convoy": format!("{}/{}", convoy.metadata.namespace, convoy.metadata.name),
            "crew": format!("{}/{}", rule.to.vessel, rule.to.role),
        }),
    )
}
