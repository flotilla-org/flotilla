use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use flotilla_protocol::{IssueSource, Relationship, Subject, SubjectKind};
use serde::{Deserialize, Serialize};

use crate::{
    address::{record_name, stored_change_request_address, Address},
    ApiPaths, ForgeSpec, ReplicationClass, Resource, ResourceError, ResourceObject, StatusPatch,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangeRequest;

impl Resource for ChangeRequest {
    type Spec = ChangeRequestSpec;
    type Status = ChangeRequestStatus;
    type StatusPatch = ChangeRequestStatusPatch;

    const API_PATHS: ApiPaths =
        ApiPaths { group: "flotilla.work", version: crate::resource::API_VERSION, plural: "changerequests", kind: "ChangeRequest" };
    const QUERYABLE_FIELDS: &'static [&'static str] = &["metadata.name", "status.state.value", "spec.service", "spec.scope", "spec.number"];
    const QUERYABLE_NUMERIC_FIELDS: &'static [&'static str] = &["spec.number"];
    const REPLICATION_CLASS: ReplicationClass = ReplicationClass::Observations;

    const RANKED_REPLICA_READS: bool = true;

    fn replica_read_rank(object: &crate::ResourceObject<Self>) -> (Option<DateTime<Utc>>, &str) {
        (object.status.as_ref().map(|status| status.state.observed_at), object.spec.observing_authority.as_str())
    }

    fn validate_spec_update(current: &Self::Spec, requested: &Self::Spec) -> Result<(), ResourceError> {
        if current.service == requested.service && current.scope == requested.scope && current.number == requested.number {
            Ok(())
        } else {
            Err(ResourceError::invalid("ChangeRequest subject is immutable"))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct ChangeRequestSpec {
    pub service: String,
    pub scope: String,
    pub number: u64,
    pub observing_authority: String,
    /// Replicated link history, independent of forge observations. Previous-generation
    /// records have no history; remove the deserialize default after the next roll.
    #[serde(default)]
    #[builder(default)]
    pub subject_of: Vec<ChangeRequestSubjectHistory>,
}

impl ChangeRequestSpec {
    /// The change request this record observes. A host-spelled service
    /// resolves only through the Forge in `forges` that declares it.
    pub fn address(&self, forges: &[ForgeSpec]) -> Result<Address, String> {
        stored_change_request_address(&self.service, &self.scope, self.number, forges)
    }
}

/// A convoy link retained after the convoy leaves the resource store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct ChangeRequestSubjectHistory {
    pub namespace: String,
    pub convoy: String,
    pub origin: String,
    pub relationship: Relationship,
    pub role: String,
    pub project: Option<String>,
    pub last_seen: DateTime<Utc>,
}

pub fn change_request_subject(spec: &ChangeRequestSpec) -> Subject {
    Subject {
        kind: SubjectKind::ChangeRequest,
        source: IssueSource { service: spec.service.clone(), scope: spec.scope.clone() },
        id: spec.number.to_string(),
    }
}

/// Subject identity is service/scope/number, independent of resource name and origin.
/// Select one whole observation: freshest state timestamp, then authority, canonical
/// name, namespace/name, and serialized status break ties. Unknown is never filled
/// from a losing observation. Local and replicated inputs obey the same policy.
/// History is a union, keeping the last seen timestamp for each convoy/link/role.
/// Receiving-host resource versions and sync times never participate.
pub fn select_change_requests<'a>(
    records: impl IntoIterator<Item = &'a ResourceObject<ChangeRequest>>,
) -> BTreeMap<Subject, ResourceObject<ChangeRequest>> {
    select_change_request_sources(records.into_iter().map(|record| (record, ())))
        .into_iter()
        .map(|(subject, (object, ()))| (subject, object))
        .collect()
}

/// Preserve the exact winning source alongside the merged subject record.
/// Callers may carry a read envelope/provenance reference without reconstructing it.
pub fn select_change_request_sources<'a, T>(
    records: impl IntoIterator<Item = (&'a ResourceObject<ChangeRequest>, T)>,
) -> BTreeMap<Subject, (ResourceObject<ChangeRequest>, T)> {
    let mut selected: BTreeMap<Subject, (ResourceObject<ChangeRequest>, T)> = BTreeMap::new();
    let rank = |record: &ResourceObject<ChangeRequest>| {
        (
            record.status.as_ref().map(|status| status.state.observed_at),
            record.spec.observing_authority.clone(),
            record.spec.address(&[]).ok().and_then(|address| record_name(&address)).is_some_and(|name| name == record.metadata.name),
            record.metadata.namespace.clone(),
            record.metadata.name.clone(),
            serde_json::to_string(&record.status).expect("ChangeRequest status serializes"),
        )
    };
    for (record, source) in records {
        let subject = change_request_subject(&record.spec);
        if let Some(prior) = selected.get_mut(&subject) {
            let mut history = prior.0.spec.subject_of.clone();
            merge_change_request_history(&mut history, &record.spec.subject_of);
            if rank(record) > rank(&prior.0) {
                *prior = (record.clone(), source);
            }
            prior.0.spec.subject_of = history;
        } else {
            let mut record = record.clone();
            let history = std::mem::take(&mut record.spec.subject_of);
            merge_change_request_history(&mut record.spec.subject_of, &history);
            selected.insert(subject, (record, source));
        }
    }
    selected
}

pub fn merge_change_request_history(history: &mut Vec<ChangeRequestSubjectHistory>, incoming: &[ChangeRequestSubjectHistory]) {
    let mut merged = BTreeMap::new();
    for entry in history.iter().chain(incoming) {
        let key = (
            entry.namespace.clone(),
            entry.convoy.clone(),
            entry.origin.clone(),
            entry.relationship,
            entry.role.clone(),
            entry.project.clone(),
        );
        if merged.get(&key).is_none_or(|prior: &&ChangeRequestSubjectHistory| prior.last_seen < entry.last_seen) {
            merged.insert(key, entry);
        }
    }
    *history = merged.into_values().cloned().collect();
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation<T> {
    /// `None` is the structural Unknown value.
    pub value: Option<T>,
    pub observed_at: DateTime<Utc>,
}

impl<T> Observation<T> {
    pub fn known(value: T, observed_at: DateTime<Utc>) -> Self {
        Self { value: Some(value), observed_at }
    }

    pub fn unknown(observed_at: DateTime<Utc>) -> Self {
        Self { value: None, observed_at }
    }
}

impl<T> Default for Observation<T> {
    fn default() -> Self {
        // A previous-generation record cannot supply a time for a newly added fact.
        Self::unknown(DateTime::<Utc>::UNIX_EPOCH)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservedChangeRequestState {
    Open,
    Draft,
    Merged,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservedChecks {
    Pass,
    Fail,
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservedMergeability {
    Mergeable,
    Conflicting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservedReviewDecision {
    Approved,
    ChangesRequested,
    Required,
    None,
}

/// One check the forge reports failed: its name, the URL of its run when the forge gives one, and
/// the forge's id of that run, which a re-run changes even where the URL stays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailingCheck {
    pub name: String,
    pub url: Option<String>,
    pub run: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRequestReviewObservation {
    pub actionable_at_head: Observation<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRequestStatus {
    /// Previous-generation status compatibility; remove serde defaults after the next fleet roll.
    #[serde(default)]
    pub title: Observation<String>,
    #[serde(default)]
    pub author: Observation<String>,
    #[serde(default)]
    pub review_decision: Observation<ObservedReviewDecision>,
    #[serde(default)]
    pub review_requested_from_owner: Observation<bool>,
    // #4707 retired `web_url`: the `change_request` table derives the page from the Forge on
    // read. Previous-generation statuses still carry it; serde ignores unknown fields here, so they
    // decode and the value is dropped. Remove this note one fleet roll after no status holds it.
    pub state: Observation<ObservedChangeRequestState>,
    pub head_sha: Observation<String>,
    pub checks: Observation<ObservedChecks>,
    /// The checks the forge reports failed at `head_sha`, in the forge's order; empty unless
    /// `checks` is `Fail`.
    #[serde(default)]
    pub failing_checks: Vec<FailingCheck>,
    pub review: ChangeRequestReviewObservation,
    pub mergeable: Observation<ObservedMergeability>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeRequestStatusPatch {
    Observed(ChangeRequestStatus),
}

impl StatusPatch<ChangeRequestStatus> for ChangeRequestStatusPatch {
    fn apply(&self, status: &mut ChangeRequestStatus) {
        match self {
            Self::Observed(observation) => *status = observation.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ADR 0047 N→N+1: a status the previous generation stored, such as a GitHub poll cache's
    // detail, still carries the retired `web_url` (#4707); it decodes and the value is dropped.
    #[test]
    fn a_status_stored_with_web_url_decodes_and_drops_it() {
        let at = serde_json::json!({"value": null, "observed_at": "2026-12-01T00:00:00Z"});
        let stored = serde_json::json!({
            "web_url": {"value": "https://lab.example/team/repo/pulls/1", "observed_at": "2026-12-01T00:00:00Z"},
            "state": at, "head_sha": at, "checks": at, "review": {"actionable_at_head": at}, "mergeable": at,
        });
        let status: ChangeRequestStatus = serde_json::from_value(stored).expect("decodes");
        assert!(serde_json::to_value(&status).expect("encodes").get("web_url").is_none());
    }
}
