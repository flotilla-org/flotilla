//! Forge-neutral change-request trackers, observation sources and branch lookup.
pub mod observation;

use std::collections::{BTreeMap, HashMap};

use async_trait::async_trait;
use flotilla_protocol::ChangeRequest;
use flotilla_provider_runtime::ObservationError;
use flotilla_resources::{
    ChangeRequestReviewObservation, ChangeRequestStatus, Observation, ObservedChangeRequestState, ObservedMergeability,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeRequestAdmission {
    pub id: String,
    pub change_request: ChangeRequest,
    pub base_ref: Option<String>,
}

pub type BoundObservations = HashMap<u64, Result<ChangeRequestStatus, ObservationError>>;
pub type CrewGithubLoginsByRequest = BTreeMap<u64, Vec<String>>;

/// What an event says may have changed of a change request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChangedPart {
    /// The checks of its head commit.
    Checks,
    /// Its reviews and comments, and the decision they come to.
    Reviews,
    Anything,
}

impl ChangedPart {
    /// What one read must cover to answer both.
    pub fn and(self, other: Self) -> Self {
        if self == other {
            self
        } else {
            Self::Anything
        }
    }
}

/// A change request's head and base commits, as its forge reported them, each with the full ref
/// the forge serves it under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeCandidate {
    pub head: String,
    pub head_ref: String,
    pub base: String,
    pub base_ref: String,
}

/// Whether a change request's head merges cleanly into its base, judged by Git from the commits
/// themselves. For forges whose own report cannot tell a conflict from other states.
#[async_trait]
pub trait MergeCheck: Send + Sync {
    /// Mergeable or Conflicting; `None` when it cannot be judged, such as with no clone to judge
    /// in, a failed fetch, or a commit its ref has moved past.
    async fn mergeability(&self, candidate: &MergeCandidate) -> Option<ObservedMergeability>;
}

/// A host with nowhere to judge merges: every merge is unknown.
pub struct NoMergeCheck;

#[async_trait]
impl MergeCheck for NoMergeCheck {
    async fn mergeability(&self, _candidate: &MergeCandidate) -> Option<ObservedMergeability> {
        None
    }
}

#[async_trait]
pub trait ChangeRequestTracker: Send + Sync {
    /// Observe bound requests together. The default uses individual provider
    /// reads and reports state and title; GitHub overrides this with one query
    /// that also includes checks, review, mergeability, and head SHA. Feedback
    /// uses a matching force-push event when available, then the head's GitHub
    /// push time. When GitHub exposes neither, it falls back to committedDate;
    /// delayed or edited commit timestamps can then over- or under-report
    /// feedback until an explicit response or a newer head is observed.
    /// Crew identities are GraphQL App logins, scoped by PR number and derived
    /// from bound convoys' credential declarations. Other forges can ignore them.
    /// `merge_check`, where this host can judge merges, settles mergeability a
    /// forge leaves ambiguous; forges that report conflicts plainly ignore it.
    async fn observe_bound(
        &self,
        numbers: &[u64],
        crew_logins: &CrewGithubLoginsByRequest,
        merge_check: Option<&dyn MergeCheck>,
    ) -> Result<BoundObservations, ObservationError> {
        let _ = (crew_logins, merge_check);
        let mut statuses = HashMap::new();
        for number in numbers {
            let (_, request) = match self.get_change_request(&number.to_string()).await {
                Ok(request) => request,
                Err(error) => {
                    statuses.insert(*number, Err(error.into()));
                    continue;
                }
            };
            let state = match request.status {
                flotilla_protocol::ChangeRequestStatus::Open => ObservedChangeRequestState::Open,
                flotilla_protocol::ChangeRequestStatus::Draft => ObservedChangeRequestState::Draft,
                flotilla_protocol::ChangeRequestStatus::Merged => ObservedChangeRequestState::Merged,
                flotilla_protocol::ChangeRequestStatus::Closed => ObservedChangeRequestState::Closed,
            };
            let observed_at = flotilla_resources::clock::now();
            statuses.insert(
                *number,
                Ok(ChangeRequestStatus {
                    failing_checks: Vec::new(),
                    title: Observation::known(request.title, observed_at),
                    author: Observation::unknown(observed_at),
                    review_decision: Observation::unknown(observed_at),
                    review_requested_from_owner: Observation::unknown(observed_at),
                    state: Observation::known(state, observed_at),
                    head_sha: Observation::unknown(observed_at),
                    checks: Observation::unknown(observed_at),
                    review: ChangeRequestReviewObservation { actionable_at_head: Observation::unknown(observed_at) },
                    mergeable: Observation::unknown(observed_at),
                }),
            );
        }
        Ok(statuses)
    }
    /// Reads change request `number` afresh, as far as `changed` says: a value not read again is
    /// `held`'s, with the time it was read. A provider that cannot read a part reads the whole, as
    /// does one that finds the part does not follow from `held`.
    async fn observe_change(
        &self,
        number: u64,
        changed: ChangedPart,
        held: Option<&ChangeRequestStatus>,
        crew_logins: &CrewGithubLoginsByRequest,
        merge_check: Option<&dyn MergeCheck>,
    ) -> Result<ChangeRequestStatus, ObservationError> {
        let _ = (changed, held);
        let mut observed = self.observe_bound(&[number], crew_logins, merge_check).await?;
        observed.remove(&number).unwrap_or_else(|| Err(format!("change request {number} was not found").into()))
    }
    async fn list_change_requests(&self, limit: usize) -> Result<Vec<(String, ChangeRequest)>, String>;
    /// Resolve the newest change request whose head is exactly `branch`.
    /// Provider overrides may include terminal requests so callers can
    /// distinguish open, merged, and closed work. The default implementation
    /// inherits the visibility of [`Self::list_change_requests`].
    async fn find_change_request_by_branch(&self, branch: &str) -> Result<Option<(String, ChangeRequest)>, ObservationError> {
        Ok(self.list_change_requests(100).await?.into_iter().find(|(_, request)| request.branch == branch))
    }
    /// Explicit checkout admission must validate the branch afresh, rather
    /// than authorizing creation from a cached absence observation.
    async fn find_change_request_by_branch_for_admission(&self, branch: &str) -> Result<Option<(String, ChangeRequest)>, ObservationError> {
        self.find_change_request_by_branch(branch).await
    }
    #[allow(dead_code)]
    async fn get_change_request(&self, id: &str) -> Result<(String, ChangeRequest), String>;
    /// Resolve the immutable identity required to admit an existing change
    /// request as a convoy. Providers that expose the base ref should
    /// override this method so admission can provision the exact PR shape.
    async fn get_change_request_for_admission(&self, id: &str) -> Result<ChangeRequestAdmission, ObservationError> {
        let (id, change_request) = self.get_change_request(id).await?;
        Ok(ChangeRequestAdmission { id, change_request, base_ref: None })
    }
    /// Replace the forge request's body without relying on a working copy.
    async fn update_body(&self, _id: &str, _body: &str) -> Result<(), String> {
        Err("change request provider does not support editing bodies".into())
    }

    /// Preserve the existing body and append missing issue-closing references.
    /// This read-modify-write can race with concurrent forge edits: the provider
    /// API offers no conditional update, so callers should avoid parallel edits.
    async fn link_issues(&self, id: &str, issue_ids: &[String]) -> Result<(), String> {
        if issue_ids.is_empty() {
            return Ok(());
        }
        let (_, request) = self.get_change_request(id).await?;
        let current = request.body.unwrap_or_default();
        let mut body = if current.trim().is_empty() { String::new() } else { current.trim_end().to_string() };
        for issue in issue_ids {
            let line = format!("Fixes #{issue}");
            if !body.lines().any(|existing| existing == line) {
                if !body.is_empty() {
                    body.push_str("\n\n");
                }
                body.push_str(&line);
            }
        }
        if body != current.trim_end() {
            self.update_body(id, &body).await?;
        }
        Ok(())
    }

    async fn open_in_browser(&self, id: &str) -> Result<(), String>;
    async fn close_change_request(&self, id: &str) -> Result<(), String>;
    async fn merge_change_request(&self, id: &str) -> Result<(), String>;
    async fn list_merged_branch_names(&self, limit: usize) -> Result<Vec<String>, String>;
}

#[cfg(test)]
mod testing;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::ListedChangeRequests;

    #[tokio::test]
    async fn default_bound_observation_preserves_healthy_requests_after_a_missing_one() {
        let provider = ListedChangeRequests(vec![(
            "2".to_string(),
            ChangeRequest {
                title: "Healthy PR".to_string(),
                branch: "healthy".to_string(),
                status: flotilla_protocol::ChangeRequestStatus::Open,
                body: None,
                provider_name: "fake".to_string(),
                provider_display_name: "Fake".to_string(),
            },
        )]);
        let observed = provider.observe_bound(&[1, 2], &Default::default(), None).await.expect("independent reads");
        assert!(observed.get(&1).expect("missing PR result").as_ref().is_err());
        assert_eq!(
            observed.get(&2).expect("healthy PR result").as_ref().expect("healthy PR").state.value,
            Some(ObservedChangeRequestState::Open)
        );
        let status = observed.get(&2).expect("healthy PR result").as_ref().expect("healthy PR");
        assert_eq!(status.author.observed_at, status.state.observed_at);
        assert_eq!(status.review_decision.observed_at, status.state.observed_at);
        assert_eq!(status.review_requested_from_owner.observed_at, status.state.observed_at);
    }
}
