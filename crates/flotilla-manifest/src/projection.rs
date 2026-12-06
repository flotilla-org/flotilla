//! Change-request facts: the observed fields of a change request and the readiness derived from
//! them, as the convoy explanation reads them.

use flotilla_protocol::result_set::Timestamp;
use flotilla_resources::{
    ChangeRequestStatus, Observation, ObservedChangeRequestState, ObservedChecks, ObservedMergeability, ObservedReviewDecision,
};

use crate::{
    keys::{
        KEY_CHANGE_REQUEST_AUTHOR, KEY_CHANGE_REQUEST_AUTHOR_OBSERVED_AT, KEY_CHANGE_REQUEST_CHECKS, KEY_CHANGE_REQUEST_CHECKS_OBSERVED_AT,
        KEY_CHANGE_REQUEST_HEAD_SHA, KEY_CHANGE_REQUEST_HEAD_SHA_OBSERVED_AT, KEY_CHANGE_REQUEST_MERGEABLE,
        KEY_CHANGE_REQUEST_MERGEABLE_OBSERVED_AT, KEY_CHANGE_REQUEST_READINESS, KEY_CHANGE_REQUEST_REVIEW_ACTIONABLE_AT_HEAD,
        KEY_CHANGE_REQUEST_REVIEW_ACTIONABLE_AT_HEAD_OBSERVED_AT, KEY_CHANGE_REQUEST_REVIEW_DECISION,
        KEY_CHANGE_REQUEST_REVIEW_DECISION_OBSERVED_AT, KEY_CHANGE_REQUEST_REVIEW_REQUESTED_FROM_OWNER,
        KEY_CHANGE_REQUEST_REVIEW_REQUESTED_FROM_OWNER_OBSERVED_AT, KEY_CHANGE_REQUEST_STATE, KEY_CHANGE_REQUEST_STATE_OBSERVED_AT,
        KEY_CHANGE_REQUEST_TITLE, KEY_CHANGE_REQUEST_TITLE_OBSERVED_AT, KEY_CHANGE_REQUEST_WEB_URL, KEY_CHANGE_REQUEST_WEB_URL_OBSERVED_AT,
    },
    wire::MetadataValue,
};

/// Derived presentation state for a change request. The raw observations remain
/// available to presentation managers for more detailed displays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeRequestReadiness {
    ReadyToMerge,
    /// A review asks something of the author: changes requested, or an actionable review at
    /// the head.
    AwaitingReviewResponse,
    /// Checks are still running.
    ChecksPending,
    /// The forge requires a review that has not been given.
    ReviewRequired,
    /// Nothing known blocks it, but an input it needs is not yet observed (mergeability, most
    /// often); the raw fields say which.
    Unknown,
    CiFailing,
    Conflicting,
    Draft,
    MergedNotLanded,
    Closed,
}

impl ChangeRequestReadiness {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadyToMerge => "ready_to_merge",
            Self::AwaitingReviewResponse => "awaiting_review_response",
            Self::ChecksPending => "checks_pending",
            Self::ReviewRequired => "review_required",
            Self::Unknown => "unknown",
            Self::CiFailing => "ci_failing",
            Self::Conflicting => "conflicting",
            Self::Draft => "draft",
            Self::MergedNotLanded => "merged_not_landed",
            Self::Closed => "closed",
        }
    }
}

/// Derive the single readiness fact published on a change-request entity.
///
/// Precedence is closed or merged, draft, conflict, failed checks, a review
/// asking for a response, pending checks, a required review, then ready.
/// `ready_to_merge` requires every positive observation to be known; when
/// nothing known blocks it but an input is unobserved (mergeability unknown,
/// say), readiness is `unknown` rather than naming a blocker that does not
/// exist (run 4 R4-4). The raw fields say which input is unknown.
/// A merged change request whose linked convoy has landed maps to `closed`:
/// there is no separate landed value. `landed` means a linked convoy has
/// reached its terminal landed phase.
pub fn change_request_readiness(status: &ChangeRequestStatus, landed: bool) -> ChangeRequestReadiness {
    evaluate_change_request_readiness(status, landed).readiness
}

/// A derived readiness value and the oldest observation it depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangeRequestReadinessEvaluation {
    pub readiness: ChangeRequestReadiness,
    pub observed_at: Timestamp,
}

/// Evaluate readiness and its evidence time from the same typed input set.
pub fn evaluate_change_request_readiness(status: &ChangeRequestStatus, landed: bool) -> ChangeRequestReadinessEvaluation {
    let inputs = ReadinessInputs::builder()
        .state(&status.state)
        .checks(&status.checks)
        .mergeable(&status.mergeable)
        .review_decision(&status.review_decision)
        .actionable_at_head(&status.review.actionable_at_head)
        .build();
    ChangeRequestReadinessEvaluation { readiness: inputs.readiness(landed), observed_at: inputs.observed_at() }
}

// Readiness logic only sees this input set. Adding a policy input requires
// updating the exhaustive timestamp destructuring too, enforced by Rust.
#[derive(bon::Builder)]
struct ReadinessInputs<'a> {
    state: &'a Observation<ObservedChangeRequestState>,
    checks: &'a Observation<ObservedChecks>,
    mergeable: &'a Observation<ObservedMergeability>,
    review_decision: &'a Observation<ObservedReviewDecision>,
    actionable_at_head: &'a Observation<bool>,
}

impl ReadinessInputs<'_> {
    fn observed_at(&self) -> Timestamp {
        let Self { state, checks, mergeable, review_decision, actionable_at_head } = self;
        [state.observed_at, checks.observed_at, mergeable.observed_at, review_decision.observed_at, actionable_at_head.observed_at]
            .into_iter()
            .min()
            .expect("five readiness inputs")
    }

    fn readiness(&self, landed: bool) -> ChangeRequestReadiness {
        use ChangeRequestReadiness as Readiness;

        match self.state.value {
            Some(ObservedChangeRequestState::Closed) => return Readiness::Closed,
            Some(ObservedChangeRequestState::Merged) => return if landed { Readiness::Closed } else { Readiness::MergedNotLanded },
            Some(ObservedChangeRequestState::Draft) => return Readiness::Draft,
            _ => {}
        }

        if self.mergeable.value == Some(ObservedMergeability::Conflicting) {
            return Readiness::Conflicting;
        }
        if self.checks.value == Some(ObservedChecks::Fail) {
            return Readiness::CiFailing;
        }
        // Known blockers, most actionable first, before anything unobserved.
        if self.actionable_at_head.value == Some(true) || self.review_decision.value == Some(ObservedReviewDecision::ChangesRequested) {
            return Readiness::AwaitingReviewResponse;
        }
        if self.checks.value == Some(ObservedChecks::Pending) {
            return Readiness::ChecksPending;
        }
        if self.review_decision.value == Some(ObservedReviewDecision::Required) {
            return Readiness::ReviewRequired;
        }
        if self.state.value != Some(ObservedChangeRequestState::Open)
            || self.checks.value != Some(ObservedChecks::Pass)
            || self.mergeable.value != Some(ObservedMergeability::Mergeable)
            || self.actionable_at_head.value != Some(false)
            || !matches!(self.review_decision.value, Some(ObservedReviewDecision::Approved | ObservedReviewDecision::None))
        {
            return Readiness::Unknown;
        }
        Readiness::ReadyToMerge
    }
}

// Only supported observation types can enter the projection. Changes to a
// resource field or enum require an explicit mapping here at compile time.
trait PresentationValue {
    fn presentation_value(&self) -> MetadataValue;
}
impl PresentationValue for String {
    fn presentation_value(&self) -> MetadataValue {
        MetadataValue::text(self)
    }
}
impl PresentationValue for bool {
    fn presentation_value(&self) -> MetadataValue {
        MetadataValue::Bool(*self)
    }
}
macro_rules! observation_enum {
    ($type:ty, {$($variant:path => $text:literal),+ $(,)?}) => {
        impl PresentationValue for $type {
            fn presentation_value(&self) -> MetadataValue {
                MetadataValue::text(match self { $($variant => $text),+ })
            }
        }
    };
}
observation_enum!(ObservedChangeRequestState, {ObservedChangeRequestState::Open => "open", ObservedChangeRequestState::Draft => "draft", ObservedChangeRequestState::Merged => "merged", ObservedChangeRequestState::Closed => "closed"});
observation_enum!(ObservedChecks, {ObservedChecks::Pass => "pass", ObservedChecks::Fail => "fail", ObservedChecks::Pending => "pending"});
observation_enum!(ObservedMergeability, {ObservedMergeability::Mergeable => "mergeable", ObservedMergeability::Conflicting => "conflicting"});
observation_enum!(ObservedReviewDecision, {ObservedReviewDecision::Approved => "approved", ObservedReviewDecision::ChangesRequested => "changes_requested", ObservedReviewDecision::Required => "required", ObservedReviewDecision::None => "none"});

fn observe<T: PresentationValue>(
    facts: &mut Vec<(&'static str, MetadataValue)>,
    key: &'static str,
    time: &'static str,
    value: &Observation<T>,
) {
    facts.push((time, MetadataValue::text(value.observed_at.to_rfc3339())));
    if let Some(value) = &value.value {
        facts.push((key, value.presentation_value()));
    }
}

pub fn change_request_facts(status: Option<&ChangeRequestStatus>, landed: bool) -> Vec<(&'static str, MetadataValue)> {
    let mut facts = vec![(
        KEY_CHANGE_REQUEST_READINESS,
        MetadataValue::text(
            status.map(|status| change_request_readiness(status, landed)).unwrap_or(ChangeRequestReadiness::Unknown).as_str(),
        ),
    )];
    if let Some(status) = status {
        observe(&mut facts, KEY_CHANGE_REQUEST_TITLE, KEY_CHANGE_REQUEST_TITLE_OBSERVED_AT, &status.title);
        observe(&mut facts, KEY_CHANGE_REQUEST_AUTHOR, KEY_CHANGE_REQUEST_AUTHOR_OBSERVED_AT, &status.author);
        observe(&mut facts, KEY_CHANGE_REQUEST_WEB_URL, KEY_CHANGE_REQUEST_WEB_URL_OBSERVED_AT, &status.web_url);
        observe(&mut facts, KEY_CHANGE_REQUEST_STATE, KEY_CHANGE_REQUEST_STATE_OBSERVED_AT, &status.state);
        observe(&mut facts, KEY_CHANGE_REQUEST_CHECKS, KEY_CHANGE_REQUEST_CHECKS_OBSERVED_AT, &status.checks);
        observe(&mut facts, KEY_CHANGE_REQUEST_MERGEABLE, KEY_CHANGE_REQUEST_MERGEABLE_OBSERVED_AT, &status.mergeable);
        observe(&mut facts, KEY_CHANGE_REQUEST_HEAD_SHA, KEY_CHANGE_REQUEST_HEAD_SHA_OBSERVED_AT, &status.head_sha);
        observe(
            &mut facts,
            KEY_CHANGE_REQUEST_REVIEW_ACTIONABLE_AT_HEAD,
            KEY_CHANGE_REQUEST_REVIEW_ACTIONABLE_AT_HEAD_OBSERVED_AT,
            &status.review.actionable_at_head,
        );
        observe(&mut facts, KEY_CHANGE_REQUEST_REVIEW_DECISION, KEY_CHANGE_REQUEST_REVIEW_DECISION_OBSERVED_AT, &status.review_decision);
        observe(
            &mut facts,
            KEY_CHANGE_REQUEST_REVIEW_REQUESTED_FROM_OWNER,
            KEY_CHANGE_REQUEST_REVIEW_REQUESTED_FROM_OWNER_OBSERVED_AT,
            &status.review_requested_from_owner,
        );
    }
    facts
}

#[cfg(test)]
mod tests;
