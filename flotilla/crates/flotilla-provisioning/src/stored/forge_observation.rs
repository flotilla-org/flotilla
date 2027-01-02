//! Forge observations on the engine: ChangeRequest and Issue, plain records (a spec and
//! no machine) written by the host that observes their source, at its own home, only when an
//! observed value changes.
//!
//! A record holds the observed values alone. When each was last confirmed is a judgement: the
//! observing home's change-stream watermark while its reads succeed, and `failing_since` once they
//! fail. So the old per-field `observed_at`, the observing authority and the demand times are not
//! stored. ChangeRequest's convoy history is not stored either: the convoys hold those links.

use chrono::{DateTime, Utc};
use flotilla_resources::{
    ChangeRequestReviewObservation, ChangeRequestSpec, ChangeRequestStatus, IssueSpec, IssueStatus, Observation,
    ObservedChangeRequestState, ObservedChecks, ObservedIssueState, ObservedMergeability, ObservedReviewDecision,
};
use flotilla_schema::{Described, Kind, KindRegistry, Part, RegistryError, Stored, Text, Timestamp};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
pub enum ChangeRequestState {
    #[store(code = "op")]
    Open,
    #[store(code = "dr")]
    #[store(level = "neutral")]
    Draft,
    #[store(code = "mg")]
    #[store(level = "ok")]
    Merged,
    #[store(code = "cl")]
    #[store(level = "neutral")]
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
pub enum ReviewDecision {
    #[store(code = "ap")]
    #[store(level = "ok")]
    Approved,
    #[store(code = "cr")]
    #[store(level = "warn")]
    ChangesRequested,
    #[store(code = "rq")]
    Required,
    /// The forge reports no review decision; an unobserved one is a null column.
    #[store(code = "no")]
    #[store(level = "neutral")]
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
pub enum Checks {
    #[store(code = "pa")]
    #[store(level = "ok")]
    Pass,
    #[store(code = "fa")]
    #[store(level = "critical")]
    Fail,
    #[store(code = "pe")]
    Pending,
}

/// One check the forge reports failed: its name, the URL of its run when the forge gives one, and
/// the forge's id of that run. A re-run is a new id, whether or not its URL changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
pub struct FailingCheck {
    pub name: Text,
    pub url: Option<Text>,
    /// The forge's id of the run: a check run's or a commit status's.
    pub run: Text,
}

impl From<flotilla_resources::FailingCheck> for FailingCheck {
    fn from(check: flotilla_resources::FailingCheck) -> Self {
        Self { name: check.name.into(), url: check.url.map(Text::from), run: check.run.into() }
    }
}

impl From<FailingCheck> for flotilla_resources::FailingCheck {
    fn from(check: FailingCheck) -> Self {
        Self { name: check.name.into(), url: check.url.map(String::from), run: check.run.into() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
pub enum Mergeability {
    #[store(code = "me")]
    Mergeable,
    #[store(code = "co")]
    #[store(level = "warn")]
    Conflicting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Stored)]
pub enum IssueState {
    #[store(code = "op")]
    Open,
    #[store(code = "cl")]
    #[store(level = "neutral")]
    Closed,
}

impl From<ObservedChangeRequestState> for ChangeRequestState {
    fn from(state: ObservedChangeRequestState) -> Self {
        match state {
            ObservedChangeRequestState::Open => Self::Open,
            ObservedChangeRequestState::Draft => Self::Draft,
            ObservedChangeRequestState::Merged => Self::Merged,
            ObservedChangeRequestState::Closed => Self::Closed,
        }
    }
}

impl From<ChangeRequestState> for ObservedChangeRequestState {
    fn from(state: ChangeRequestState) -> Self {
        match state {
            ChangeRequestState::Open => Self::Open,
            ChangeRequestState::Draft => Self::Draft,
            ChangeRequestState::Merged => Self::Merged,
            ChangeRequestState::Closed => Self::Closed,
        }
    }
}

impl From<ObservedReviewDecision> for ReviewDecision {
    fn from(decision: ObservedReviewDecision) -> Self {
        match decision {
            ObservedReviewDecision::Approved => Self::Approved,
            ObservedReviewDecision::ChangesRequested => Self::ChangesRequested,
            ObservedReviewDecision::Required => Self::Required,
            ObservedReviewDecision::None => Self::None,
        }
    }
}

impl From<ReviewDecision> for ObservedReviewDecision {
    fn from(decision: ReviewDecision) -> Self {
        match decision {
            ReviewDecision::Approved => Self::Approved,
            ReviewDecision::ChangesRequested => Self::ChangesRequested,
            ReviewDecision::Required => Self::Required,
            ReviewDecision::None => Self::None,
        }
    }
}

impl From<ObservedChecks> for Checks {
    fn from(checks: ObservedChecks) -> Self {
        match checks {
            ObservedChecks::Pass => Self::Pass,
            ObservedChecks::Fail => Self::Fail,
            ObservedChecks::Pending => Self::Pending,
        }
    }
}

impl From<Checks> for ObservedChecks {
    fn from(checks: Checks) -> Self {
        match checks {
            Checks::Pass => Self::Pass,
            Checks::Fail => Self::Fail,
            Checks::Pending => Self::Pending,
        }
    }
}

impl From<ObservedMergeability> for Mergeability {
    fn from(mergeable: ObservedMergeability) -> Self {
        match mergeable {
            ObservedMergeability::Mergeable => Self::Mergeable,
            ObservedMergeability::Conflicting => Self::Conflicting,
        }
    }
}

impl From<Mergeability> for ObservedMergeability {
    fn from(mergeable: Mergeability) -> Self {
        match mergeable {
            Mergeability::Mergeable => Self::Mergeable,
            Mergeability::Conflicting => Self::Conflicting,
        }
    }
}

impl From<ObservedIssueState> for IssueState {
    fn from(state: ObservedIssueState) -> Self {
        match state {
            ObservedIssueState::Open => Self::Open,
            ObservedIssueState::Closed => Self::Closed,
        }
    }
}

impl From<IssueState> for ObservedIssueState {
    fn from(state: IssueState) -> Self {
        match state {
            IssueState::Open => Self::Open,
            IssueState::Closed => Self::Closed,
        }
    }
}

fn at<T>(value: Option<T>, observed_at: DateTime<Utc>) -> Observation<T> {
    Observation { value, observed_at }
}

/// The observing home's view of one change request: kind code `cq`, named by its address. A null
/// value is one the forge has not reported.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(
    kind = "ChangeRequest",
    code = "cq",
    named_by_address = ChangeRequest,
    index(name = "by_subject", eq(service, scope, number)),
    // A repository's change requests from one of its own branches (#3108).
    index(name = "by_branch", eq(service, scope, head_branch), when(head_branch is_some))
)]
pub struct ChangeRequestRecord {
    pub service: Text,
    pub scope: Text,
    pub number: u64,
    pub title: Option<Text>,
    pub author: Option<Text>,
    pub state: Option<ChangeRequestState>,
    pub review_decision: Option<ReviewDecision>,
    pub review_requested_from_owner: Option<bool>,
    pub head_sha: Option<Text>,
    /// The branch the change request merges from, when that branch is in the change request's
    /// own repository. A request from a fork has none, so a fork's branch of the same name never
    /// matches `by_branch`. Written only by the forge observer.
    pub head_branch: Option<Text>,
    pub checks: Option<Checks>,
    /// The checks the forge reports failed at `head_sha`, in the forge's order. None while
    /// `checks` is not `Fail`, and none while `checks` is unobserved.
    #[store(child)]
    pub failing_checks: Vec<FailingCheck>,
    pub actionable_at_head: Option<bool>,
    pub mergeable: Option<Mergeability>,
    /// Since when the observer's reads of this subject have failed; the values were last confirmed then.
    pub failing_since: Option<Timestamp>,
}

impl ChangeRequestRecord {
    /// The record of an old copy's subject and observed values.
    pub fn from_old(spec: &ChangeRequestSpec, status: &ChangeRequestStatus) -> Self {
        Self {
            service: spec.service.as_str().into(),
            scope: spec.scope.as_str().into(),
            number: spec.number,
            title: status.title.value.as_deref().map(Text::from),
            author: status.author.value.as_deref().map(Text::from),
            state: status.state.value.map(Into::into),
            review_decision: status.review_decision.value.map(Into::into),
            review_requested_from_owner: status.review_requested_from_owner.value,
            head_sha: status.head_sha.value.as_deref().map(Text::from),
            head_branch: None,
            checks: status.checks.value.map(Into::into),
            failing_checks: status.failing_checks.iter().cloned().map(Into::into).collect(),
            actionable_at_head: status.review.actionable_at_head.value,
            mergeable: status.mergeable.value.map(Into::into),
            failing_since: None,
        }
    }

    /// A record of `spec`'s change request with nothing observed yet.
    pub fn unobserved(spec: &ChangeRequestSpec) -> Self {
        Self {
            service: spec.service.as_str().into(),
            scope: spec.scope.as_str().into(),
            number: spec.number,
            title: None,
            author: None,
            state: None,
            review_decision: None,
            review_requested_from_owner: None,
            head_sha: None,
            head_branch: None,
            checks: None,
            failing_checks: Vec::new(),
            actionable_at_head: None,
            mergeable: None,
            failing_since: None,
        }
    }

    /// The old spec, observed by `home`; convoy history is the convoys' to tell.
    pub fn old_spec(&self, home: &str) -> ChangeRequestSpec {
        ChangeRequestSpec {
            service: self.service.to_string(),
            scope: self.scope.to_string(),
            number: self.number,
            observing_authority: home.to_owned(),
            subject_of: Vec::new(),
        }
    }

    /// The old status, every value last confirmed at `observed_at`.
    pub fn old_status(&self, observed_at: DateTime<Utc>) -> ChangeRequestStatus {
        ChangeRequestStatus {
            title: at(self.title.as_deref().map(String::from), observed_at),
            author: at(self.author.as_deref().map(String::from), observed_at),
            review_decision: at(self.review_decision.map(Into::into), observed_at),
            review_requested_from_owner: at(self.review_requested_from_owner, observed_at),
            state: at(self.state.map(Into::into), observed_at),
            head_sha: at(self.head_sha.as_deref().map(String::from), observed_at),
            checks: at(self.checks.map(Into::into), observed_at),
            failing_checks: self.failing_checks.iter().cloned().map(Into::into).collect(),
            review: ChangeRequestReviewObservation { actionable_at_head: at(self.actionable_at_head, observed_at) },
            mergeable: at(self.mergeable.map(Into::into), observed_at),
        }
    }
}

/// The observing home's view of one issue: kind code `iu`, named by its address.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(kind = "Issue", code = "iu", named_by_address = Issue, index(name = "by_subject", eq(service, scope, number)))]
pub struct IssueRecord {
    pub service: Text,
    pub scope: Text,
    pub number: u64,
    pub title: Option<Text>,
    #[store(cbor)]
    pub assignees: Option<Vec<String>>,
    pub state: Option<IssueState>,
    #[store(cbor)]
    pub labels: Option<Vec<String>>,
    pub updated_at: Option<Timestamp>,
    /// Since when the observer's reads of this issue have failed; the values were last confirmed then.
    pub failing_since: Option<Timestamp>,
}

impl IssueRecord {
    /// What its table is to a person choosing one.
    pub(super) const DESCRIBED: &'static [Described] = &[
        Described::Titled { title: "Issues", holds: "The issues work is linked to, as last read from their forge." },
        Described::Role { column: "state", role: "state" },
        Described::Heading { column: "scope", title: "Repository" },
        Described::Heading { column: "updated_at", title: "Updated" },
        Described::Link { table: "forge", fields: &[("forge", "resource.name")] },
        Described::Heading { column: "web_url", title: "Page" },
        FORGE_NAMED,
        Described::Joined { table: "forge", on: Some("forge"), columns: &[("forge_root", "https_url")] },
        // Every kind of forge has an issue's page at one path. Absent as a change request's is.
        Described::Computed {
            column: "web_url",
            parts: &[
                Part::TrimEnd { field: "forge_root", suffix: '/' },
                Part::Text("/"),
                Part::Field { field: "scope", after: "", until: None },
                Part::Text("/issues/"),
                Part::Field { field: "number", after: "", until: None },
            ],
        },
    ];
}

impl IssueRecord {
    /// The record of an old copy's subject and observed values.
    pub fn from_old(spec: &IssueSpec, status: &IssueStatus) -> Self {
        Self {
            service: spec.service.as_str().into(),
            scope: spec.scope.as_str().into(),
            number: spec.number,
            title: status.title.value.as_deref().map(Text::from),
            assignees: status.assignees.value.clone(),
            state: status.state.value.map(Into::into),
            labels: status.labels.value.clone(),
            updated_at: status.updated_at.value.as_ref().map(Timestamp::from_datetime),
            failing_since: None,
        }
    }

    /// A record of `spec`'s issue with nothing observed yet.
    pub fn unobserved(spec: &IssueSpec) -> Self {
        Self {
            service: spec.service.as_str().into(),
            scope: spec.scope.as_str().into(),
            number: spec.number,
            title: None,
            assignees: None,
            state: None,
            labels: None,
            updated_at: None,
            failing_since: None,
        }
    }

    /// The old spec, observed by `home`.
    pub fn old_spec(&self, home: &str) -> IssueSpec {
        IssueSpec {
            service: self.service.to_string(),
            scope: self.scope.to_string(),
            number: self.number,
            observing_authority: home.to_owned(),
        }
    }

    /// The old status, every value last confirmed at `observed_at`; refused when `updated_at` lies
    /// outside chrono's range.
    pub fn old_status(&self, observed_at: DateTime<Utc>) -> Result<IssueStatus, String> {
        let updated_at =
            self.updated_at.map(|at| at.to_datetime().ok_or_else(|| format!("time {} is out of range", at.micros()))).transpose()?;
        Ok(IssueStatus {
            title: at(self.title.as_deref().map(String::from), observed_at),
            assignees: at(self.assignees.clone(), observed_at),
            state: at(self.state.map(Into::into), observed_at),
            labels: at(self.labels.clone(), observed_at),
            updated_at: at(updated_at, observed_at),
        })
    }
}

/// Registers the two kinds into `registry` under their codes, `cq` and `iu`: plain kinds.
pub fn register(registry: &mut KindRegistry) -> Result<(), RegistryError> {
    registry.register::<ChangeRequestRecord>()?;
    // Shim `retire-change-request-web-url-column`: a change request's page is derived on read; an
    // older store still holds the column, and opening rebuilds the table without it. Retires when
    // no store holds it.
    registry.retire_columns(ChangeRequestRecord::CODE, "change_request", &["web_url"]);
    registry.describe(ChangeRequestRecord::CODE, "change_request", CHANGE_REQUEST_PAGE);
    registry.register::<IssueRecord>()?;
    registry.describe_kind::<IssueRecord>(IssueRecord::DESCRIBED);
    Ok(())
}

/// The id of the Forge a row's address names.
const FORGE_NAMED: Described =
    Described::Computed { column: "forge", parts: &[Part::Field { field: "address", after: "forge:", until: Some('/') }] };

/// A change request's `web_url`: its page under the forge root (`https_url`) of the Forge its
/// address names, at the forge kind's path. Absent when no Forge of that id is declared: public
/// GitHub too has a page only where its `github` Forge is.
const CHANGE_REQUEST_PAGE: &[Described] = &[
    Described::Titled {
        title: "Change requests",
        holds: "The pull requests work is linked to, with their reviews and checks, as last read from their forge.",
    },
    Described::Link { table: "forge", fields: &[("forge", "resource.name")] },
    Described::Role { column: "state", role: "state" },
    Described::Heading { column: "scope", title: "Repository" },
    Described::Heading { column: "review_decision", title: "Review" },
    Described::Heading { column: "review_requested_from_owner", title: "Your review asked" },
    Described::Heading { column: "actionable_at_head", title: "Review to answer" },
    Described::Heading { column: "head_sha", title: "Head commit" },
    Described::Heading { column: "head_branch", title: "Branch" },
    Described::Heading { column: "web_url", title: "Page" },
    FORGE_NAMED,
    Described::Joined { table: "forge", on: Some("forge"), columns: &[("forge_kind", "forge_kind"), ("forge_root", "https_url")] },
    Described::Computed {
        column: "web_url",
        parts: &[
            Part::TrimEnd { field: "forge_root", suffix: '/' },
            Part::Text("/"),
            Part::Field { field: "scope", after: "", until: None },
            Part::Text("/"),
            Part::Case { field: "forge_kind", cases: &[("Github", "pull"), ("Forgejo", "pulls")] },
            Part::Text("/"),
            Part::Field { field: "number", after: "", until: None },
        ],
    },
];

/// The forge observation kinds alone, for their DDL snapshot.
pub fn registry() -> Result<KindRegistry, RegistryError> {
    let mut registry = KindRegistry::new();
    register(&mut registry)?;
    Ok(registry)
}
