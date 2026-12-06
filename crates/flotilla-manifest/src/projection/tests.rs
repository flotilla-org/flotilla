use flotilla_resources::{
    ChangeRequestReviewObservation, ChangeRequestStatus, Observation, ObservedChangeRequestState, ObservedChecks, ObservedMergeability,
    ObservedReviewDecision,
};

use super::*;

#[derive(bon::Builder)]
struct ReadinessCase {
    name: &'static str,
    state: Option<ObservedChangeRequestState>,
    checks: Option<ObservedChecks>,
    mergeable: Option<ObservedMergeability>,
    review_decision: Option<ObservedReviewDecision>,
    actionable: Option<bool>,
    landed: bool,
    expected: ChangeRequestReadiness,
}

#[test]
fn change_request_readiness_precedence_and_unknown_evidence() {
    use ChangeRequestReadiness as Readiness;
    use ObservedChangeRequestState as State;
    use ObservedChecks as Checks;
    use ObservedMergeability as Mergeability;
    use ObservedReviewDecision as Review;

    let cases = [
        ReadinessCase::builder()
            .name("closed beats failures")
            .state(State::Closed)
            .checks(Checks::Fail)
            .mergeable(Mergeability::Conflicting)
            .review_decision(Review::ChangesRequested)
            .actionable(true)
            .landed(false)
            .expected(Readiness::Closed)
            .build(),
        ReadinessCase::builder()
            .name("merged awaiting landing")
            .state(State::Merged)
            .checks(Checks::Fail)
            .mergeable(Mergeability::Conflicting)
            .review_decision(Review::ChangesRequested)
            .actionable(true)
            .landed(false)
            .expected(Readiness::MergedNotLanded)
            .build(),
        ReadinessCase::builder()
            .name("merged and landed")
            .state(State::Merged)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Approved)
            .actionable(false)
            .landed(true)
            .expected(Readiness::Closed)
            .build(),
        ReadinessCase::builder()
            .name("draft beats conflict")
            .state(State::Draft)
            .checks(Checks::Fail)
            .mergeable(Mergeability::Conflicting)
            .review_decision(Review::ChangesRequested)
            .actionable(true)
            .landed(false)
            .expected(Readiness::Draft)
            .build(),
        ReadinessCase::builder()
            .name("conflict beats failing CI")
            .state(State::Open)
            .checks(Checks::Fail)
            .mergeable(Mergeability::Conflicting)
            .review_decision(Review::ChangesRequested)
            .actionable(true)
            .landed(false)
            .expected(Readiness::Conflicting)
            .build(),
        ReadinessCase::builder()
            .name("failing CI beats review")
            .state(State::Open)
            .checks(Checks::Fail)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::ChangesRequested)
            .actionable(true)
            .landed(false)
            .expected(Readiness::CiFailing)
            .build(),
        ReadinessCase::builder()
            .name("actionable feedback")
            .state(State::Open)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Approved)
            .actionable(true)
            .landed(false)
            .expected(Readiness::AwaitingReviewResponse)
            .build(),
        ReadinessCase::builder()
            .name("changes requested")
            .state(State::Open)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::ChangesRequested)
            .actionable(false)
            .landed(false)
            .expected(Readiness::AwaitingReviewResponse)
            .build(),
        ReadinessCase::builder()
            .name("review required")
            .state(State::Open)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Required)
            .actionable(false)
            .landed(false)
            .expected(Readiness::ReviewRequired)
            .build(),
        ReadinessCase::builder()
            .name("approved")
            .state(State::Open)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Approved)
            .actionable(false)
            .landed(false)
            .expected(Readiness::ReadyToMerge)
            .build(),
        ReadinessCase::builder()
            .name("no review required")
            .state(State::Open)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::None)
            .actionable(false)
            .landed(false)
            .expected(Readiness::ReadyToMerge)
            .build(),
        ReadinessCase::builder()
            .name("pending checks")
            .state(State::Open)
            .checks(Checks::Pending)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Approved)
            .actionable(false)
            .landed(false)
            .expected(Readiness::ChecksPending)
            .build(),
        // Run 4 R4-4: Forgejo's unknown mergeability while checks run names no review.
        ReadinessCase::builder()
            .name("pending checks, unknown mergeability, no review")
            .state(State::Open)
            .checks(Checks::Pending)
            .maybe_mergeable(None)
            .review_decision(Review::None)
            .actionable(false)
            .landed(false)
            .expected(Readiness::ChecksPending)
            .build(),
        ReadinessCase::builder()
            .name("a review response beats pending checks")
            .state(State::Open)
            .checks(Checks::Pending)
            .maybe_mergeable(None)
            .review_decision(Review::Approved)
            .actionable(true)
            .landed(false)
            .expected(Readiness::AwaitingReviewResponse)
            .build(),
        ReadinessCase::builder()
            .name("pending checks beat a required review")
            .state(State::Open)
            .checks(Checks::Pending)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Required)
            .actionable(false)
            .landed(false)
            .expected(Readiness::ChecksPending)
            .build(),
        ReadinessCase::builder()
            .name("unknown checks")
            .state(State::Open)
            .maybe_checks(None)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Approved)
            .actionable(false)
            .landed(false)
            .expected(Readiness::Unknown)
            .build(),
        ReadinessCase::builder()
            .name("unknown mergeability")
            .state(State::Open)
            .checks(Checks::Pass)
            .maybe_mergeable(None)
            .review_decision(Review::Approved)
            .actionable(false)
            .landed(false)
            .expected(Readiness::Unknown)
            .build(),
        ReadinessCase::builder()
            .name("unknown review decision")
            .state(State::Open)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .maybe_review_decision(None)
            .actionable(false)
            .landed(false)
            .expected(Readiness::Unknown)
            .build(),
        ReadinessCase::builder()
            .name("unknown feedback")
            .state(State::Open)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Approved)
            .maybe_actionable(None)
            .landed(false)
            .expected(Readiness::Unknown)
            .build(),
        ReadinessCase::builder()
            .name("unknown state")
            .maybe_state(None)
            .checks(Checks::Pass)
            .mergeable(Mergeability::Mergeable)
            .review_decision(Review::Approved)
            .actionable(false)
            .landed(false)
            .expected(Readiness::Unknown)
            .build(),
    ];
    for case in cases {
        let status = ChangeRequestStatus {
            failing_checks: Vec::new(),
            web_url: Default::default(),
            title: Observation::default(),
            author: Observation::default(),
            review_decision: Observation { value: case.review_decision, ..Observation::default() },
            review_requested_from_owner: Observation::default(),
            state: Observation { value: case.state, ..Observation::default() },
            head_sha: Observation::default(),
            checks: Observation { value: case.checks, ..Observation::default() },
            review: ChangeRequestReviewObservation { actionable_at_head: Observation { value: case.actionable, ..Observation::default() } },
            mergeable: Observation { value: case.mergeable, ..Observation::default() },
        };
        assert_eq!(change_request_readiness(&status, case.landed), case.expected, "{}", case.name);
    }
}

#[test]
fn change_request_readiness_uses_adr_wire_values() {
    use ChangeRequestReadiness as Readiness;

    for (readiness, expected) in [
        (Readiness::ReadyToMerge, "ready_to_merge"),
        (Readiness::AwaitingReviewResponse, "awaiting_review_response"),
        (Readiness::ChecksPending, "checks_pending"),
        (Readiness::ReviewRequired, "review_required"),
        (Readiness::Unknown, "unknown"),
        (Readiness::CiFailing, "ci_failing"),
        (Readiness::Conflicting, "conflicting"),
        (Readiness::Draft, "draft"),
        (Readiness::MergedNotLanded, "merged_not_landed"),
        (Readiness::Closed, "closed"),
    ] {
        assert_eq!(readiness.as_str(), expected);
    }
}
