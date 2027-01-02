use rigging_alloc::held::HeapBytes;
use std::{collections::BTreeSet, path::PathBuf};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use flotilla_agent_connector::{valid_model, valid_token, ChosenSegments};
use serde::{Deserialize, Serialize};

use crate::{
    agent_choice::segments_of,
    issue_query::{IssueQuery, IssueResultPage},
    qualified_path::QualifiedPath,
    query::{
        CrewCommandContext, CrewListResponse, CrewStallsResponse, FleetHealthResponse, FleetListResponse, FulfilmentListResponse,
        HostListResponse, HostProvidersResponse, HostStatusResponse, PersonInboxResponse, ProjectListResponse, RepoProvidersResponse,
    },
    verbs::command,
    versions::SETTLE_AND_RESOLVE,
    IssueRef, PlacementDecision, RepoIdentity,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Shaped, HeapBytes)]
#[serde(rename_all = "kebab-case")]
pub enum TurnDeliveryRung {
    WarmSession,
    FreshAgent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(rename_all = "snake_case")]
pub enum CliListKind {
    Repo,
    Checkout,
    Cr,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct CliListRow {
    pub repo: Option<String>,
    pub reference: String,
    pub name: String,
    pub status: String,
    pub provider: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct CliListResponse {
    pub list_kind: CliListKind,
    pub items: Vec<CliListRow>,
}

pub const CREW_FOLLOW_UP_INSTRUCTION: &str =
    "A follow-up brief was delivered. Address it and submit your deliverables; your part ends when your promises are kept.";
#[cfg(test)]
use crate::{qualified_path::HostId, EnvironmentId};

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub enum RepoSelector {
    /// Durable Repository identity, independent of checkout presence.
    Repository(crate::RepositoryKey),
    Path(PathBuf),
    Query(String),
    Identity(RepoIdentity),
}

impl std::fmt::Display for RepoSelector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Repository(key) => write!(f, "Repository/{key}"),
            Self::Path(path) => write!(f, "{}", path.display()),
            Self::Query(query) => f.write_str(query),
            Self::Identity(identity) => write!(f, "{identity}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub enum CheckoutSelector {
    Path(PathBuf),
    Query(String),
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub enum CheckoutTarget {
    Branch(String),
    FreshBranch(String),
}

#[derive(Debug, Clone, PartialEq, Eq, bon::Builder, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ResourceJsonResponse {
    #[serde(rename = "resourceKind")]
    pub kind: String,
    pub plural: String,
    pub namespace: String,
    pub value: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "replicaOrigin")]
    pub replica_origin: Option<crate::NodeId>,
}

/// Opaque position in one resource kind's ordered mutation stream.
///
/// The encoded form is stable for scripts but deliberately hides backend
/// resource versions and generations from the client surface.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(transparent)]
pub struct ResourceCursor(String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ResourceCursorPayload {
    version: u8,
    resource_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generation: Option<String>,
}

impl ResourceCursor {
    pub fn from_position(resource_version: impl Into<String>, generation: Option<String>) -> Self {
        let payload = ResourceCursorPayload { version: 1, resource_version: resource_version.into(), generation };
        let encoded = serde_json::to_vec(&payload).expect("resource cursor payload is serializable");
        Self(URL_SAFE_NO_PAD.encode(encoded))
    }

    pub fn position(&self) -> Result<(String, Option<String>), String> {
        let decoded = URL_SAFE_NO_PAD.decode(&self.0).map_err(|error| format!("invalid resource cursor encoding: {error}"))?;
        let payload: ResourceCursorPayload =
            serde_json::from_slice(&decoded).map_err(|error| format!("invalid resource cursor payload: {error}"))?;
        if payload.version != 1 {
            return Err(format!("unsupported resource cursor version {}", payload.version));
        }
        Ok((payload.resource_version, payload.generation))
    }
}

impl std::fmt::Display for ResourceCursor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::str::FromStr for ResourceCursor {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let cursor = Self(value.to_string());
        cursor.position()?;
        Ok(cursor)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(rename_all = "UPPERCASE")]
pub enum ResourceRecordType {
    Current,
    Added,
    Modified,
    Deleted,
    Bookmark,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum ResourceRecordProvenance {
    Local {
        #[serde(rename = "nodeId")]
        node_id: crate::NodeId,
    },
    Replica {
        #[serde(rename = "originRoot")]
        origin_root: crate::NodeId,
        #[serde(rename = "lastSyncedAt")]
        last_synced_at: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(rename_all = "snake_case")]
pub enum ManifestResolution {
    Sync,
    Adopt,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ResourceReadRecord {
    #[serde(rename = "type")]
    pub record_type: ResourceRecordType,
    pub provenance: ResourceRecordProvenance,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object: Option<serde_json::Value>,
}

/// Stable envelope the resource reads and watches return.
#[derive(Debug, Clone, PartialEq, Eq, bon::Builder, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ResourceReadEnvelope {
    #[serde(rename = "apiVersion")]
    pub api_version: String,
    #[serde(rename = "resourceKind")]
    pub resource_kind: String,
    pub plural: String,
    pub namespace: String,
    pub cursor: ResourceCursor,
    pub records: Vec<ResourceReadRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceFreshness {
    Fresh,
    Stale,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedCondition {
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<String>,
    pub freshness: EvidenceFreshness,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedCheckout {
    pub name: String,
    pub observed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<ResourceRecordProvenance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clean: Option<ExplainedCondition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pushed: Option<ExplainedCondition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed: Option<ExplainedCondition>,
    /// The engine's judgement of the checkout, when the engine holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<crate::LifecycleReading>,
    /// The clone launch a worktree checkout is made from, as the engine reads it (#3108).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clone: Option<ExplainedClone>,
    /// Its release failing, as the open attention telling a person says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<ExplainedHold>,
}

/// A checkout's release that keeps failing: why, and since when.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedHold {
    pub reason: String,
    pub since: chrono::DateTime<chrono::Utc>,
}

/// One clone launch (`<clone>#<n>`) and the engine's reading of it.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedClone {
    pub name: String,
    pub reading: crate::LifecycleReading,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedChangeRequest {
    pub name: String,
    pub bound: bool,
    pub observed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<ResourceRecordProvenance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<String>,
    pub freshness: EvidenceFreshness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation_error: Option<String>,
}

/// An open change request found on a convoy's branch that the convoy neither produces nor adopts:
/// it is not observed for the convoy, so nothing that happens to it wakes the crew (#5193).
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedUnfollowedChangeRequest {
    pub name: String,
    pub branch: String,
    /// Why nothing follows it.
    pub reason: String,
}

/// A field from the shared subject entity, with its own observation age.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedSubjectFact {
    pub value: Option<String>,
    pub observed_at: Option<String>,
    pub freshness: EvidenceFreshness,
}

#[derive(Debug, Clone, PartialEq, Eq, bon::Builder, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedSubjectObservation {
    pub subject: crate::Subject,
    pub state: ExplainedSubjectFact,
    pub checks: ExplainedSubjectFact,
    /// Whether it merges cleanly: absent while the forge has not said (run 4 R4-4).
    pub mergeable: ExplainedSubjectFact,
    pub review: ExplainedSubjectFact,
    pub review_actionable_at_head: ExplainedSubjectFact,
    pub readiness: ExplainedSubjectFact,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedLeafFiring {
    pub leaf: crate::Leaf,
    pub value: String,
    pub fired_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedSubscription {
    pub id: uuid::Uuid,
    pub watcher: String,
    pub leaves: Vec<crate::Leaf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub last_leaf_firings: Vec<ExplainedLeafFiring>,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExplainedTerminalCondition {
    ProviderUnavailable {
        message: String,
    },
    SessionLost {
        message: String,
    },
    /// The process ended; `message` is the ending's reason, as the session's home recorded it.
    ProcessExited {
        message: String,
    },
    ProcessFailed {
        message: String,
    },
    DeliveryUnconfirmed {
        message: String,
    },
}

impl std::fmt::Display for ExplainedTerminalCondition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ProviderUnavailable { message } => {
                write!(f, "crew provider unavailable: {message}; retrying")
            }
            Self::SessionLost { message } => write!(f, "terminal session lost: {message}; recovering from the durable brief"),
            Self::ProcessExited { message } => write!(f, "crew {message}"),
            Self::ProcessFailed { message } => write!(f, "crew process failed: {message}"),
            Self::DeliveryUnconfirmed { message } => write!(f, "terminal message delivery unconfirmed: {message}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedCrewDelivery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_condition: Option<ExplainedTerminalCondition>,
    /// Why an idle-looking crew cannot take a turn, and its recovery (#3460).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub obstruction: Option<String>,
    pub session: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_delivery_rung: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, bon::Builder, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedDecisionLedger {
    /// The durable ledger evidence. Older comment references remain historical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_address: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    /// Shim `explained-ledger-historical-fields`: a retired projection diagnostic, always false.
    /// Retires with these fields when the client interface's oldest version next rises.
    pub projection_missing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Historical projection error only (shim `explained-ledger-historical-fields`).
    pub projection_error: Option<String>,
    pub vessel: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Historical ledger comment only (shim `explained-ledger-historical-fields`).
    pub comment_url: Option<String>,
    pub missing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedUnmetExpectation {
    pub reason: String,
    pub subject: String,
    pub detail: String,
}

/// An unread checkout expectation settlement dropped rather than met, and the ended vessels that
/// let it: no vessel left could read it.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedDischarge {
    pub expectation: ExplainedUnmetExpectation,
    pub ended_vessels: Vec<ExplainedEndedVessel>,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedEndedVessel {
    pub launch: String,
    pub reading: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// RFC 3339.
    pub ended_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedUnclaimedWork {
    pub vessel: String,
    pub role: String,
    pub evidence: String,
}

pub const SETTLEMENT_MODE_STANDING: &str = "standing";

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedSettlement {
    pub mode: String,
    pub satisfied: bool,
    /// The exit the convoy was delivered by (`merged`, `closed-unmerged`, a workflow's own),
    /// once it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disposition: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmet: Vec<ExplainedUnmetExpectation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub discharged: Vec<ExplainedDischarge>,
}

/// Provenance of the admitted convoy name only. Branch generation is independent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Shaped)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum ConvoyNaming {
    /// An explicit convoy name; its branch may still come from AI or fallback.
    Explicit,
    AiUtility {
        utility: String,
    },
    DeterministicFallback {
        reason: String,
    },
}

/// One of a convoy's features, as `convoy explain` shows it (#4783).
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedFeature {
    pub name: String,
    /// `label` or `dispatcher`.
    pub source: String,
}

/// One launch of a standing convoy's crew, as `convoy explain` shows it (#4957).
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedLaunch {
    /// The crew launches it started, `<work>#<n>`.
    pub launches: Vec<String>,
    pub at: chrono::DateTime<chrono::Utc>,
    /// `admitted`, `roll`, `failure` or `relaunch` (a person resumed a held role).
    pub why: String,
    /// What a roll changed, or the failure a relaunch answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// A vessel whose environment stopped or disappeared under it, as `convoy explain` shows it: its
/// work goes on in its next launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Shaped)]
pub struct ExplainedVesselLoss {
    /// The work the vessel serves.
    pub vessel: String,
    /// The launch that was lost, `<convoy>-<work>#<n>`.
    pub launch: String,
    pub lost_at: chrono::DateTime<chrono::Utc>,
    /// Why, where its home recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// When the launch that replaced it was requested; none before one is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relaunched_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// A kind's vessel slots on one host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Shaped)]
pub struct ExplainedSlots {
    pub kind: String,
    /// The host's record name.
    pub host_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_vessel_slots: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_vessels: Option<u32>,
    /// Whether the kind's crew terminal pool is missing there; absent when no probe has said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crew_pool_missing: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ConvoyExplanation {
    /// Invalid tracker capability labels skipped during admission.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Conditions keyed by vessel-ref/checkout-ref so shared checkout names cannot collide.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub degraded_checkouts: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub naming: Option<ConvoyNaming>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub promises: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<ExplainedTurnDeliveryHold>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cascade: Option<serde_json::Value>,
    /// The features admission fixed, each with its source (`label` or `dispatcher`), which shaped
    /// each role's model and harness draw (#4783).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<ExplainedFeature>,
    /// A standing convoy's crew launches, oldest first (#4957): its admission's, then each
    /// relaunch in place. Additive: absent from an older build's explanation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub launches: Vec<ExplainedLaunch>,
    /// Its vessel launches that were lost, oldest first. Additive: absent from an older build's
    /// explanation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vessel_losses: Vec<ExplainedVesselLoss>,
    /// What a standing convoy's role is declared with where its crew does not run it: before the
    /// crew has started, or once git's entry changed (#5633). Additive: absent from an older
    /// build's explanation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wanted: Option<StandingRoleDeclaration>,
    /// How that differs from what a started crew runs, one line each. Additive, as `wanted` is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub environment_observations: std::collections::BTreeMap<String, crate::environment::EnvironmentRuntimeObservation>,
    pub namespace: String,
    pub convoy: String,
    /// The convoy's role: the name its dispatcher or ensure gave it.
    #[serde(default)]
    pub role: String,
    /// Who started it, and the person an agent that did works for. Additive: absent from an older
    /// build's explanation, and where the record does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made_for: Option<String>,
    pub phase: String,
    /// Each open stall, one about each stalled seat and one about no seat.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stalls: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub role_needs: std::collections::BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub skills: std::collections::BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allocation: Vec<ExplainedAllocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<PlacementDecision>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub vessel_placements: std::collections::BTreeMap<String, PlacementDecision>,
    /// Each vessel waiting for its host to lease it a place, with what it waits for. Additive:
    /// absent from an older build's explanation.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub waiting_vessels: std::collections::BTreeMap<String, String>,
    /// The vessel slots each chosen kind has as this is explained; a placement's own candidates
    /// carry those it had at admission. Additive: absent from an older build's explanation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub current_slots: Vec<ExplainedSlots>,
    /// Each requester's account bindings, open and retired (#3907).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub account_bindings: Vec<ExplainedAccountBinding>,
    /// The launch's decision document (#5047), or why it could not be read; none from a daemon
    /// before #5047.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decisions: Option<ExplainedDecisions>,
    /// What the access layer delivered for each crew at each place (#3964).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub access_deliveries: Vec<ExplainedAccessDelivery>,
    pub evidence_ttl_seconds: u64,
    pub change_request_stale_after_seconds: u64,
    pub checkouts: Vec<ExplainedCheckout>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subjects: Vec<crate::result_set::ConvoySubjectRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subject_observations: Vec<ExplainedSubjectObservation>,
    pub change_requests: Vec<ExplainedChangeRequest>,
    /// Open change requests on its branch that nothing follows. Additive: absent from an older
    /// build's explanation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unfollowed_change_requests: Vec<ExplainedUnfollowedChangeRequest>,
    pub subscriptions: Vec<ExplainedSubscription>,
    pub crew_deliveries: Vec<ExplainedCrewDelivery>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<crate::query::CrewMessageView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued_turns: Vec<ExplainedQueuedTurn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unclaimed_work: Vec<ExplainedUnclaimedWork>,
    pub decision_ledgers: Vec<ExplainedDecisionLedger>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ExplainedArtifact>,
    pub settlement: ExplainedSettlement,
    /// What holds the launch from retiring; none where its holds are not read (#3108).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_by: Option<ExplainedHolds>,
}

/// What holds a convoy's launch from retiring (#3108 retirement): each dependent as
/// `kind:name`.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ExplainedHolds {
    /// It is open: it retires once it ends and these release.
    Open {
        holds: Vec<String>,
    },
    /// It ended: it retires once these release; none when nothing holds it.
    Ended {
        holds: Vec<String>,
    },
    Retired,
}

/// A launch's decision document as a read found it (#5047): kept, with every option's odds and
/// each exclusion's reason, or unavailable, with why. An unavailable document says nothing of
/// which other options there were.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ExplainedDecisions {
    Kept { document: Box<crate::decisions::DecisionDocument> },
    Unavailable { launch: String, reason: String },
}

/// One requester's account binding (#3907): which managed credential and account it selected,
/// how, from which candidates, under which grants, and where it is provisioned.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedAccountBinding {
    pub binding: String,
    pub role: String,
    pub requirement: String,
    pub credential: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// `open`, `closed` or `revoked`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Directly delivered material was present until this time (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_until: Option<String>,
    pub selection: String,
    /// The credentials the launch's draw chose among, from its decision document (#5047); empty
    /// when the document could not be read, which [`ConvoyExplanation::decisions`] says. Kept for
    /// a reader before #5047, which requires it.
    pub candidates: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub exclusions: std::collections::BTreeMap<String, String>,
    pub grants: Vec<String>,
    pub epochs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provisions: Vec<ExplainedAccountProvision>,
}

/// One crew's access delivered at one place (#3964): its home, the mechanism the planner
/// chose and the digest that landed for each need, and a failed delivery's retry.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedAccessDelivery {
    pub access: String,
    pub place: String,
    pub harness: String,
    pub home: String,
    pub needs: Vec<ExplainedDeliveredNeed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<ExplainedDeliveryRetry>,
    /// What the place's provider reports it chose to reach its vessel agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_connection: Option<crate::provider::AgentConnectionReport>,
    /// Why the place's Environment did not read, so its connection is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_connection_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedDeliveredNeed {
    pub need: String,
    pub mechanism: String,
    pub digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedDeliveryRetry {
    pub need: String,
    pub attempts: u32,
    pub error: String,
    /// RFC 3339.
    pub next_at: String,
}

/// One binding's provision at one place.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedAccountProvision {
    pub place: String,
    /// Shim `explained-provision-environment-kind`: sent empty for clients that require it; nothing
    /// shows it.
    pub environment_kind: String,
    pub implementation: String,
    pub effective_access: String,
    pub mechanism: String,
    pub update_mode: String,
    pub home: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_epoch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_generation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedQueuedTurn {
    pub source: String,
    pub subject_revision: String,
    pub vessel: String,
    pub role: String,
    pub message_id: String,
    pub rung: TurnDeliveryRung,
    pub queued_at: String,
    pub age_seconds: i64,
    pub blocking_reason: String,
    pub overdue: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedAllocation {
    pub vessel: String,
    pub roles: Vec<String>,
    pub reason: String,
    pub crossed_handoffs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedArtifact {
    pub kind: String,
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_url: Option<String>,
}

/// One thread's session log as the fleet's stores hold it (#4960): what `flotilla session-log list`
/// shows.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct SessionLogListing {
    /// The harness, as the log's stream key names it.
    pub harness: String,
    /// The harness's own id for the thread.
    pub thread: String,
    /// The convoy and role whose session ran the thread, where a session this host holds names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub convoy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// How many generations the stream has: one per launch that wrote to the thread.
    pub generations: u64,
    /// When its first and its last chunk were shipped.
    pub first: chrono::DateTime<chrono::Utc>,
    pub last: chrono::DateTime<chrono::Utc>,
    /// Its newest generation is closed: that launch writes no more to it.
    pub closed: bool,
}

/// A running crew whose session log its host is not saving (#5632), and why: what
/// `flotilla session-log list` shows beside the logs the stores hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Shaped)]
pub struct SessionLogUnsaved {
    pub convoy: String,
    pub role: String,
    /// The harness and its id for the thread, as the crew's session names them.
    pub harness: String,
    pub thread: String,
    /// Why it is not saved, in words a person reads.
    pub reason: String,
}

/// A page of one thread's shipped session log (#4960), from a cursor: what
/// `flotilla session-log read` prints.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct SessionLogPage {
    pub harness: String,
    pub thread: String,
    /// The cursor this page starts at, `<generation>.<seq>` or `<generation>@<byte>`.
    pub from: String,
    /// The cursor the next page starts at.
    pub next: String,
    /// The store held more than this page when it was read.
    pub more: bool,
    pub parts: Vec<SessionLogPart>,
}

/// The part of one generation a [`SessionLogPage`] holds.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct SessionLogPart {
    pub generation: u64,
    /// The AgentSession that wrote the generation.
    pub launch: String,
    /// The transcript's path under the harness home.
    pub file: String,
    /// Where in the transcript `text` starts.
    pub offset: u64,
    /// Whole lines of the transcript, as the harness wrote them.
    pub text: String,
    /// The generation's close marker is in this page.
    pub closed: bool,
}

/// Filters for reading a daemon's host-local structured log.
#[derive(Debug, Clone, PartialEq, Eq, bon::Builder, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct DaemonLogQuery {
    /// Only include events this many seconds old or newer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_seconds: Option<u64>,
    /// Minimum tracing level (`trace`, `debug`, `info`, `warn`, or `error`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    /// Exact tracing target or one of its child module paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// Routed command envelope shared by all frontends.
#[derive(Debug, Clone, PartialEq, Eq, bon::Builder, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct Command {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<crate::NodeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provisioning_target: Option<crate::ProvisioningTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_repo: Option<RepoSelector>,
    #[serde(flatten)]
    pub action: CommandAction,
}

/// One issue supplied to convoy admission either as a fully source-qualified
/// reference or as an opaque ID whose source must be resolved through the
/// Project. A start intent may carry several selectors.
#[derive(Debug, Clone, PartialEq, Eq, Hash, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum IssueSelector {
    Id(String),
    Alias { alias: String, id: String },
    Reference(IssueRef),
}

/// Partial intent accepted by the convoy start verb. Admission completes any
/// omitted fields before persisting a `ConvoySpec`.
/// `issues` contains zero or more issue selectors to snapshot into the
/// admitted convoy.
///
/// This type lives in protocol rather than resources because incomplete
/// intent must never enter the resource store.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(rename_all = "snake_case")]
pub enum ConvoyAutoAttach {
    /// Let the dispatching daemon choose from configuration and connected
    /// presentation-surface presence.
    #[default]
    Default,
    /// Attach even when a presentation surface is connected.
    Always,
    /// Leave the convoy latent even when no presentation surface is connected.
    Never,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachMode {
    /// Drive alongside any other drivers: input is shared and the size is the drivers' minimum.
    #[default]
    Shared,
    /// Read only: no input, no size vote, no controller input.
    Watch,
    /// Refuse when another attachment holds control.
    Strict,
    /// Take control and demote every other driver to watcher.
    Take,
}

/// Explicit recovery input, distinct from naming a new branch or adopting a PR.
#[derive(Debug, Clone, PartialEq, Eq, Hash, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ConvoyContinuation {
    Branch(String),
    ChangeRequest(String),
}

#[derive(Debug, Clone, PartialEq, Eq, bon::Builder, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ConvoyStartIntent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<ConvoyContinuation>,
    /// Local standing-role presence selects its inherited workflow shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    pub project_ref: String,
    /// Existing change request to adopt. Admission resolves all remaining
    /// checkout identity from this provider-native ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_request: Option<String>,
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<IssueSelector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_ref: Option<String>,
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_policy: Option<String>,
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation_reason: Option<String>,
    /// Dispatch-time agent requirement overrides, applied to the workflow
    /// snapshot's capability selectors at admission (`--agent`).
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_overrides: Vec<AgentOverride>,
    /// Explicit template winnowing at admission: (owner role, promise kind).
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub promise_exclusions: Vec<(String, String)>,
    /// Account pins at admission (`--account role=credential`, #3907): an
    /// authorized pin wins over the draw; an unauthorized one refuses.
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub account_pins: Vec<(String, String)>,
    /// Dispatch-supplied promises (`--promise kind:label[@vessel/role]`).
    /// Admission resolves kind and owner against the final workflow.
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub promises: Vec<DispatchPromiseRequest>,
    #[builder(default)]
    #[serde(default)]
    pub skills: Vec<String>,
    #[builder(default)]
    #[serde(default)]
    pub auto_attach: ConvoyAutoAttach,
    /// Feature names the dispatcher adds (`--feature`, #4783): each multiplies the draw's model
    /// weights by its row in the dispatch weights, beside the issue's labels.
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    /// The surface pin (`--surface cli|agent-view|any`, #4783): which session shapes the draw
    /// keeps; none takes the dispatch weights' default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
    /// The caller's invocation id (`convoy.start`, #4968): a start repeated with the same id in
    /// the same project admits no second convoy and answers with the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invocation: Option<String>,
    /// What people call the convoy (`--title`, #4959); renamed in place later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// One standing role as a project's git declares it (#5633).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Shaped)]
pub struct StandingRoleDeclaration {
    pub role: String,
    /// What its convoy is called when it opens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Empty runs the workflow the role's parent chain gives.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub workflow_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation_reason: Option<String>,
    /// The keys of the repositories it works on.
    pub repositories: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_overrides: Vec<AgentOverride>,
}

/// One dispatch-time agent choice for the named capability, for this convoy only: a harness, a
/// model, or both, with a shape its connector declares. What it leaves out is drawn from the
/// dispatch weights among what it allows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Shaped)]
pub struct AgentOverride {
    pub capability: String,
    /// None draws the harness among those that run the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<String>,
}

impl AgentOverride {
    pub fn segments(&self) -> ChosenSegments {
        ChosenSegments { model: self.model.clone(), shape: self.shape.clone() }
    }
}

impl std::str::FromStr for AgentOverride {
    type Err = String;

    /// `[capability=]harness[:segment]...`, each segment recognised by its value against the
    /// harness's connector, or `[capability=]:model` for a model alone; a bare harness selects
    /// `code`.
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let syntax = |why: String| format!("agent override must be [capability=]harness[:segment]... or [capability=]:model: {raw}: {why}");
        let (capability, choice) = raw.split_once('=').unwrap_or(("code", raw));
        let not_a_name = |token: &str| syntax(format!("`{token}` is not a name: names are alphanumerics, `.`, `_` and `-`"));
        if !valid_token(capability) {
            return Err(not_a_name(capability));
        }
        if let Some(model) = choice.strip_prefix(':') {
            if !valid_model(model) {
                return Err(syntax(format!("`{model}` is not a model: models are alphanumerics, `.`, `_`, `-` and `/`")));
            }
            return Ok(Self { capability: capability.to_string(), adapter: None, model: Some(model.to_string()), shape: None });
        }
        let mut written = choice.split(':');
        let adapter = written.next().unwrap_or_default();
        if !valid_token(adapter) {
            return Err(not_a_name(adapter));
        }
        let ChosenSegments { model, shape } = ChosenSegments::parse(written, &segments_of(adapter)).map_err(syntax)?;
        Ok(Self { capability: capability.to_string(), adapter: Some(adapter.to_string()), model, shape })
    }
}

impl std::fmt::Display for AgentOverride {
    /// The harness, then its chosen segments in the connector's order; a model alone after `:`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.adapter {
            Some(adapter) => {
                write!(f, "{}={adapter}", self.capability)?;
                for segment in self.segments().render(&segments_of(adapter)) {
                    write!(f, ":{segment}")?;
                }
                Ok(())
            }
            None => write!(f, "{}=:{}", self.capability, self.model.as_deref().unwrap_or_default()),
        }
    }
}

/// One dispatch-supplied promise as the operator wrote it. The kind stays raw
/// so admission reports unknown kinds against the supported set; the owner
/// defaults to the workflow's deliverer when omitted (ADR 0061).
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct DispatchPromiseRequest {
    pub kind: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<PromiseOwner>,
}

/// The crew member owning a promise, addressed by vessel and role.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct PromiseOwner {
    pub vessel: String,
    pub role: String,
}

impl std::str::FromStr for DispatchPromiseRequest {
    type Err = String;

    /// `kind:label[@vessel/role]`. Only syntax is checked here; kind, owner
    /// and label rules belong to admission. The owner follows the last `@`,
    /// so a label containing `@` reaches admission's label-charset refusal.
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let syntax = || format!("promise must be kind:label[@vessel/role]: {raw}");
        let (kind, rest) = raw.split_once(':').filter(|(kind, rest)| !kind.is_empty() && !rest.is_empty()).ok_or_else(syntax)?;
        let (label, owner) = match rest.rsplit_once('@') {
            Some((label, owner)) => {
                let (vessel, role) = owner
                    .split_once('/')
                    .filter(|(vessel, role)| !vessel.is_empty() && !role.is_empty())
                    .ok_or_else(|| format!("{}; the owner after `@` is vessel/role, and labels cannot contain `@`", syntax()))?;
                (label, Some(PromiseOwner { vessel: vessel.to_string(), role: role.to_string() }))
            }
            None => (rest, None),
        };
        if label.is_empty() {
            return Err(syntax());
        }
        Ok(Self { kind: kind.to_string(), label: label.to_string(), owner })
    }
}

impl std::fmt::Display for DispatchPromiseRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.kind, self.label)?;
        if let Some(owner) = &self.owner {
            write!(f, "@{}/{}", owner.vessel, owner.role)?;
        }
        Ok(())
    }
}

/// A convoy launch admitted by the presentation host and ready to be
/// persisted by the selected execution host.
///
/// Commands the client can send to the daemon.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub enum CrewPromiseOperation {
    Promise { id: String, kind: String },
    Submit { promise: Option<String>, kind: String, reference: String, metadata: std::collections::BTreeMap<String, String> },
    Retract { id: String, reason: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(rename_all = "snake_case")]
pub enum CrewSupervisionAction {
    Resume,
    Fail,
    Escalate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Shaped, HeapBytes)]
#[serde(rename_all = "snake_case")]
pub enum StallReason {
    Infra,
    Scope,
    Decision,
    Access,
    Other,
}

impl std::fmt::Display for StallReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Infra => "infra",
            Self::Scope => "scope",
            Self::Decision => "decision",
            Self::Access => "access",
            Self::Other => "other",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Shaped, HeapBytes)]
#[serde(rename_all = "kebab-case")]
pub enum StallProposedDisposition {
    Resume,
    ReduceScope,
    Fail,
}

impl std::fmt::Display for StallProposedDisposition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Resume => "resume",
            Self::ReduceScope => "reduce-scope",
            Self::Fail => "fail",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum CommandAction {
    Checkout {
        repo: RepoSelector,
        target: CheckoutTarget,
        #[serde(default)]
        issue_ids: Vec<(String, String)>,
    },
    RemoveCheckout {
        checkout: CheckoutSelector,
    },
    FetchCheckoutStatus {
        branch: String,
        checkout_path: Option<PathBuf>,
        change_request_id: Option<String>,
    },
    OpenChangeRequest {
        id: String,
    },
    CloseChangeRequest {
        id: String,
    },
    MergeChangeRequest {
        id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        confirmed: bool,
    },
    OpenIssue {
        id: String,
    },
    LinkIssuesToChangeRequest {
        change_request_id: String,
        issue_ids: Vec<String>,
    },
    ArchiveSession {
        session_id: String,
    },
    GenerateBranchName {
        issue_keys: Vec<String>,
    },
    ConvoyWorkForceComplete {
        convoy: String,
        work: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// An operator keeps (or retracts) one promise by its label, with a
    /// reason: the engine's verdict edge (#3587 layer 6). Refused when the
    /// engine does not hold the convoy.
    #[shape(was("convoy_promise_verdict", SETTLE_AND_RESOLVE))]
    ConvoySettlePromise {
        convoy: String,
        promise: String,
        keep: bool,
        reason: String,
    },
    ConvoyLink {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
        name: String,
        reference: String,
    },
    ConvoyUnlink {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
        name: String,
        reference: String,
    },
    /// Renames a convoy in place (#4959): an empty title removes it. The name and address never
    /// change, and renaming to the title it has changes nothing.
    ConvoyRename {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
        name: String,
        title: String,
    },
    ConvoyAbandon {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
        name: String,
        reason: String,
    },
    /// Ends a convoy as delivered (#4958): Landed with disposition `ended`, not Abandoned. An
    /// operator's end retracts the promises still open, each with the reason; a crew may end
    /// only its own convoy, and only once nothing it cannot retract is open. Ending an ended
    /// convoy changes nothing.
    ConvoyEnd {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Close a requester's account binding and open a new one, by pin or
    /// draw; its harness restarts on the new account and continues its conversation (#3907,
    /// #4742).
    ConvoyRebind {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
        name: String,
        role: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
    },
    /// Rolls a standing convoy (#5633): its crew starts now with what its role declares, or, once
    /// the convoy has ended, its role is opened again in a new one.
    ConvoyRoll {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
        name: String,
    },
    ConvoyResume {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
        name: String,
        prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vessel: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<String>,
        #[serde(default)]
        reopen: bool,
        /// The caller's invocation id, naming the message so a repeat sends no other.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invocation: Option<String>,
    },
    ConvoyWithdrawPendingBrief {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
        name: String,
    },
    CrewHandoff {
        context: CrewCommandContext,
        target: String,
        message: String,
        /// What the handoff refers to, each at its revision.
        #[serde(default)]
        carries: Vec<flotilla_address::Reference>,
        /// The ids of open promises the sender owns, each moved to the target with the work.
        #[serde(default)]
        reassign: Vec<String>,
    },
    /// Starts the crew member `context` names aboard its vessel, or its next launch where the last
    /// ended; one already running is left as it is. A convoy's home asks it of the home the vessel's
    /// sessions are held at, before work handed to that crew member can reach it (#5558).
    CrewStart {
        context: CrewCommandContext,
    },
    CrewPromise {
        context: CrewCommandContext,
        operation: CrewPromiseOperation,
    },
    /// An operator's forced completion of a crew member's part: a verdict on its open promises.
    CrewComplete {
        context: CrewCommandContext,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        disposition: Option<String>,
    },
    CrewFail {
        context: CrewCommandContext,
        message: String,
        #[serde(default)]
        force: bool,
    },
    CrewStall {
        context: CrewCommandContext,
        reason: StallReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proposed_disposition: Option<StallProposedDisposition>,
        message: String,
    },
    #[shape(was("crew_supervise", SETTLE_AND_RESOLVE))]
    ConvoyResolveStall {
        namespace: Option<String>,
        convoy: String,
        vessel: String,
        role: String,
        operation: CrewSupervisionAction,
        message: String,
        actor_crew_id: Option<String>,
    },
    ConvoyCreate {
        name: String,
        workflow_ref: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        inputs: Vec<(String, String)>,
        #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
        r#ref: Option<String>,
        project_ref: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placement_policy: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        adopted_checkout: Option<Box<PathBuf>>,
    },
    ConvoyStart {
        intent: Box<ConvoyStartIntent>,
    },
    /// What a start of `intent` would use and refuse, admitting nothing.
    ConvoyPreview {
        intent: Box<ConvoyStartIntent>,
    },
    WorkflowTemplateApply {
        name: String,
        spec_yaml: String,
    },
    ProjectAdd {
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote: Option<String>,
    },
    ProjectApply {
        name: String,
        spec_yaml: String,
    },
    ProjectRegister {
        target: String,
    },
    ProjectRefresh {
        name: String,
    },
    /// Read `project`'s git again here and send the standing roles it declares to the project's
    /// home, which asks this of the host that reads it (#5633).
    ProjectRolesRead {
        project: String,
    },
    /// Resolve a branch's composed image and demand its image build
    /// (`flotilla image check`).
    ImageCheck {
        request: crate::image_check::ImageCheckRequest,
    },
    /// Launch a given-up image build again, at its builder (`flotilla image retry`).
    ImageBuildRetry {
        name: String,
    },
    /// Start an ad-hoc shell in an environment, at its home (`flotilla environment <env> shell`).
    EnvironmentShell {
        environment: String,
    },

    /// Take the agent adapters the target host has now as those it is expected to have
    /// (`flotilla host <name> accept-adapters`).
    HostAcceptAdapters {},

    TrackRepoPath {
        path: PathBuf,
    },
    UntrackRepo {
        repo: RepoSelector,
    },
    RepositoryRemoteRemove {
        namespace: String,
        name: String,
        remote: String,
    },
    Refresh {
        repo: Option<RepoSelector>,
    },
    QueryIssues {
        repo: RepoSelector,
        params: IssueQuery,
        page: u32,
        count: usize,
    },
    QueryIssueFetchByIds {
        repo: RepoSelector,
        ids: Vec<String>,
    },
    QueryIssueOpenInBrowser {
        repo: RepoSelector,
        id: String,
    },
    // Query commands — read-only operations dispatched through execute()
    QueryResolveRepository {
        repo: RepoSelector,
    },
    QueryRepoProviders {
        repo: RepoSelector,
    },
    QueryHostList {},
    QueryProjectList {},
    QueryExplainProject {
        name: String,
    },
    QueryCliList {
        kind: CliListKind,
    },
    QueryHostStatus {
        target_environment_id: crate::EnvironmentId,
    },
    QueryHostProviders {
        target_environment_id: crate::EnvironmentId,
    },
    QueryFleetHealth {},
    FleetPostInstall {
        cleat_bin: PathBuf,
        generation: String,
        diagnostics_dir: PathBuf,
    },
    /// Removes every record this host holds of `home`, a home whose front door is gone.
    FleetForgetHome {
        home: crate::NodeId,
    },
    /// Which old names are still read, and who needs each.
    QueryOldNames {},
    QueryFulfilmentList {},
    /// One ImageBuild as `flotilla image check` reports it.
    QueryImageBuild {
        name: String,
    },
    QueryFleetList {
        project: Option<String>,
        crew_id: Option<String>,
        convoy: Option<String>,
    },
    QueryCrewStalls {
        full: bool,
    },
    /// The bytes of blob `digest` this host holds: a host whose replicated record names a blob it
    /// lacks reads it from another host through that host's front door.
    QueryBlob {
        digest: String,
    },
    QueryCrewCapabilities {
        context: CrewCommandContext,
    },
    QueryMessageContacts {
        context: CrewCommandContext,
        /// Resolve this title to convoy addresses, nearest first (#4959): what the caller
        /// started, its own convoy, its project, then the fleet.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    QueryCrewList {
        context: CrewCommandContext,
    },
    QueryDaemonLogs {
        query: DaemonLogQuery,
    },
    /// The session logs the fleet's stores hold (#4960); with `convoy`, only the threads of that
    /// convoy's sessions. A crew's is its own convoy's.
    QuerySessionLogs {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        convoy: Option<String>,
    },
    /// A page of thread `thread`'s shipped session log, from cursor `from` (`<generation>.<seq>` or
    /// `<generation>@<byte>`; its start when absent). With `convoy`, a thread of that convoy's sessions only: a crew's is
    /// its own convoy's.
    QuerySessionLog {
        harness: String,
        thread: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        convoy: Option<String>,
    },
    QueryExplainConvoy {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
        name: String,
    },
    /// Launch `launch`'s decision document from the fleet's blob stores (#5047), as
    /// `convoy explain` shows it: answered with [`CommandValue::Decisions`].
    QueryDecisionDocument {
        launch: String,
    },
    QueryResourceList {
        namespace: String,
        kind: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_replicas: bool,
    },
    /// Every ManifestRoot of every home, as the daemon's ManifestRoot port reads them (#3824
    /// layer 2c).
    QueryManifestRoots {
        namespace: String,
    },
    QueryResourceGet {
        namespace: String,
        kind: String,
        name: String,
    },
    ResourceApply {
        namespace: String,
        document: serde_json::Value,
    },
    ResourceManifestResolve {
        namespace: String,
        kind: String,
        name: String,
        resolution: ManifestResolution,
    },
    /// Every standing role git declares for `project` now, sent by the host that reads its charter
    /// to the project's home, which opens, changes and closes their convoys to match (#5633).
    /// Sending the same set again changes nothing.
    StandingRolesDeclare {
        namespace: String,
        project: String,
        /// The host that read them, which the project's charter must be bound to when it is bound.
        host: String,
        roles: Vec<StandingRoleDeclaration>,
    },
    ResourceReconcileNow {
        namespace: String,
        kind: String,
        name: String,
    },
    /// A native verb, run at the home holding its subjects, as one home's call: the verb route
    /// sends it there and answers with what came of it.
    InvokeVerb {
        namespace: String,
        verb: String,
        invocation: command::Invocation,
    },
    /// The person consumer's pending messages across its role inboxes (#3938).
    PersonInbox {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
    },
    /// Asks a session's home whether a wait of the session was handed `message`, in that session's
    /// inbox, or the session took it (#5459): `Ok` when so, else an error. A convoy's home asks it
    /// once about a question, to know whether anyone was listening.
    QuerySessionHanded {
        message: String,
    },
    /// Asks the host driving the drydock instance `provider` whether it has room for a vessel
    /// (#6076), answered with [`CommandValue::DrydockRoom`]. The home admitting a convoy asks it.
    QueryDrydockRoom {
        provider: String,
        ask: crate::provider::RoomAsk,
    },
    /// The person acknowledges a message in one of their role inboxes: their receipt.
    PersonAcknowledge {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
        message: String,
    },
    /// The person answers a message in one of their role inboxes: their
    /// receipt, then a reply sent as the role it was addressed to.
    PersonAnswer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        namespace: Option<String>,
        message: String,
        body: String,
    },
    ResourceStatusPatch {
        namespace: String,
        kind: String,
        name: String,
        status: serde_json::Value,
    },
    ResourceDelete {
        namespace: String,
        kind: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replica_origin: Option<crate::NodeId>,
    },
    ResourceWatch {
        namespace: String,
        kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_replicas: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<ResourceCursor>,
    },
}

impl CommandAction {
    /// The operation this command's work counts under in the daemon's figures. Its kind alone names
    /// it, never an argument, so the names are a fixed set.
    pub fn operation(&self) -> &'static str {
        match self {
            Self::Checkout { .. } => "command checkout",
            Self::RemoveCheckout { .. } => "command remove_checkout",
            Self::FetchCheckoutStatus { .. } => "command fetch_checkout_status",
            Self::OpenChangeRequest { .. } => "command open_change_request",
            Self::CloseChangeRequest { .. } => "command close_change_request",
            Self::MergeChangeRequest { .. } => "command merge_change_request",
            Self::OpenIssue { .. } => "command open_issue",
            Self::LinkIssuesToChangeRequest { .. } => "command link_issues_to_change_request",
            Self::ArchiveSession { .. } => "command archive_session",
            Self::GenerateBranchName { .. } => "command generate_branch_name",
            Self::ConvoyWorkForceComplete { .. } => "command convoy_work_force_complete",
            Self::ConvoySettlePromise { .. } => "command convoy_settle_promise",
            Self::ConvoyLink { .. } => "command convoy_link",
            Self::ConvoyUnlink { .. } => "command convoy_unlink",
            Self::ConvoyRename { .. } => "command convoy_rename",
            Self::ConvoyAbandon { .. } => "command convoy_abandon",
            Self::ConvoyEnd { .. } => "command convoy_end",
            Self::ConvoyRebind { .. } => "command convoy_rebind",
            Self::ConvoyResume { .. } => "command convoy_resume",
            Self::ConvoyWithdrawPendingBrief { .. } => "command convoy_withdraw_pending_brief",
            Self::CrewHandoff { .. } => "command crew_handoff",
            Self::CrewStart { .. } => "command crew_start",
            Self::CrewPromise { .. } => "command crew_promise",
            Self::CrewComplete { .. } => "command crew_complete",
            Self::CrewFail { .. } => "command crew_fail",
            Self::CrewStall { .. } => "command crew_stall",
            Self::ConvoyResolveStall { .. } => "command convoy_resolve_stall",
            Self::ConvoyCreate { .. } => "command convoy_create",
            Self::ConvoyStart { .. } => "command convoy_start",
            Self::ConvoyPreview { .. } => "command convoy_preview",
            Self::WorkflowTemplateApply { .. } => "command workflow_template_apply",
            Self::ProjectAdd { .. } => "command project_add",
            Self::ProjectApply { .. } => "command project_apply",
            Self::ProjectRegister { .. } => "command project_register",
            Self::ProjectRefresh { .. } => "command project_refresh",
            Self::ImageCheck { .. } => "command image_check",
            Self::ImageBuildRetry { .. } => "command image_build_retry",
            Self::EnvironmentShell { .. } => "command environment_shell",
            Self::TrackRepoPath { .. } => "command track_repo_path",
            Self::UntrackRepo { .. } => "command untrack_repo",
            Self::RepositoryRemoteRemove { .. } => "command repository_remote_remove",
            Self::Refresh { .. } => "command refresh",
            Self::QueryIssues { .. } => "command query_issues",
            Self::QueryIssueFetchByIds { .. } => "command query_issue_fetch_by_ids",
            Self::QueryIssueOpenInBrowser { .. } => "command query_issue_open_in_browser",
            Self::QueryResolveRepository { .. } => "command query_resolve_repository",
            Self::QueryRepoProviders { .. } => "command query_repo_providers",
            Self::QueryHostList { .. } => "command query_host_list",
            Self::QueryProjectList { .. } => "command query_project_list",
            Self::QueryExplainProject { .. } => "command query_explain_project",
            Self::QueryCliList { .. } => "command query_cli_list",
            Self::QueryHostStatus { .. } => "command query_host_status",
            Self::QueryHostProviders { .. } => "command query_host_providers",
            Self::QueryFleetHealth { .. } => "command query_fleet_health",
            Self::FleetPostInstall { .. } => "command fleet_post_install",
            Self::FleetForgetHome { .. } => "command fleet_forget_home",
            Self::QueryOldNames { .. } => "command query_old_names",
            Self::QueryFulfilmentList { .. } => "command query_fulfilment_list",
            Self::QueryImageBuild { .. } => "command query_image_build",
            Self::QueryFleetList { .. } => "command query_fleet_list",
            Self::QueryCrewStalls { .. } => "command query_crew_stalls",
            Self::QueryBlob { .. } => "command query_blob",
            Self::QueryCrewCapabilities { .. } => "command query_crew_capabilities",
            Self::QueryMessageContacts { .. } => "command query_message_contacts",
            Self::QueryCrewList { .. } => "command query_crew_list",
            Self::QueryDaemonLogs { .. } => "command query_daemon_logs",
            Self::QuerySessionLogs { .. } => "command query_session_logs",
            Self::QuerySessionLog { .. } => "command query_session_log",
            Self::QueryExplainConvoy { .. } => "command query_explain_convoy",
            Self::QueryDecisionDocument { .. } => "command query_decision_document",
            Self::QueryResourceList { .. } => "command query_resource_list",
            Self::QueryManifestRoots { .. } => "command query_manifest_roots",
            Self::QueryResourceGet { .. } => "command query_resource_get",
            Self::ResourceApply { .. } => "command resource_apply",
            Self::ResourceManifestResolve { .. } => "command resource_manifest_resolve",
            Self::ConvoyRoll { .. } => "command convoy_roll",
            Self::ProjectRolesRead { .. } => "command project_roles_read",
            Self::HostAcceptAdapters { .. } => "command host_accept_adapters",
            Self::StandingRolesDeclare { .. } => "command standing_roles_declare",
            Self::ResourceReconcileNow { .. } => "command resource_reconcile_now",
            Self::InvokeVerb { .. } => "command invoke_verb",
            Self::PersonInbox { .. } => "command person_inbox",
            Self::QuerySessionHanded { .. } => "command query_session_handed",
            Self::QueryDrydockRoom { .. } => "command query_drydock_room",
            Self::PersonAcknowledge { .. } => "command person_acknowledge",
            Self::PersonAnswer { .. } => "command person_answer",
            Self::ResourceStatusPatch { .. } => "command resource_status_patch",
            Self::ResourceDelete { .. } => "command resource_delete",
            Self::ResourceWatch { .. } => "command resource_watch",
        }
    }

    /// Whether this is a query, which its home answers through `execute_query`, rather than a
    /// command it runs. Each action is named, so a new one must say which it is.
    pub fn is_query(&self) -> bool {
        match self {
            Self::QueryIssues { .. }
            | Self::QueryIssueFetchByIds { .. }
            | Self::QueryIssueOpenInBrowser { .. }
            | Self::QueryResolveRepository { .. }
            | Self::QueryRepoProviders { .. }
            | Self::QueryHostList { .. }
            | Self::QueryProjectList { .. }
            | Self::QueryExplainProject { .. }
            | Self::QueryCliList { .. }
            | Self::QueryHostStatus { .. }
            | Self::QueryHostProviders { .. }
            | Self::QueryFleetHealth { .. }
            | Self::QueryOldNames { .. }
            | Self::QueryFulfilmentList { .. }
            | Self::QueryImageBuild { .. }
            | Self::QueryFleetList { .. }
            | Self::QueryCrewStalls { .. }
            | Self::QueryBlob { .. }
            | Self::QueryCrewCapabilities { .. }
            | Self::QueryMessageContacts { .. }
            | Self::QueryCrewList { .. }
            | Self::QueryDaemonLogs { .. }
            | Self::QuerySessionLogs { .. }
            | Self::QuerySessionLog { .. }
            | Self::QueryExplainConvoy { .. }
            | Self::QueryDecisionDocument { .. }
            | Self::QueryResourceList { .. }
            | Self::QueryManifestRoots { .. }
            | Self::QueryResourceGet { .. }
            | Self::QuerySessionHanded { .. }
            | Self::QueryDrydockRoom { .. } => true,
            Self::Checkout { .. }
            | Self::RemoveCheckout { .. }
            | Self::FetchCheckoutStatus { .. }
            | Self::OpenChangeRequest { .. }
            | Self::CloseChangeRequest { .. }
            | Self::MergeChangeRequest { .. }
            | Self::OpenIssue { .. }
            | Self::LinkIssuesToChangeRequest { .. }
            | Self::ArchiveSession { .. }
            | Self::GenerateBranchName { .. }
            | Self::ConvoyWorkForceComplete { .. }
            | Self::ConvoySettlePromise { .. }
            | Self::ConvoyLink { .. }
            | Self::ConvoyUnlink { .. }
            | Self::ConvoyRename { .. }
            | Self::ConvoyAbandon { .. }
            | Self::ConvoyEnd { .. }
            | Self::ConvoyRebind { .. }
            | Self::ConvoyResume { .. }
            | Self::ConvoyWithdrawPendingBrief { .. }
            | Self::CrewHandoff { .. }
            | Self::CrewStart { .. }
            | Self::CrewPromise { .. }
            | Self::CrewComplete { .. }
            | Self::CrewFail { .. }
            | Self::CrewStall { .. }
            | Self::ConvoyResolveStall { .. }
            | Self::ConvoyCreate { .. }
            | Self::ConvoyStart { .. }
            | Self::ConvoyPreview { .. }
            | Self::WorkflowTemplateApply { .. }
            | Self::ProjectAdd { .. }
            | Self::ProjectApply { .. }
            | Self::ProjectRegister { .. }
            | Self::ProjectRefresh { .. }
            | Self::ImageCheck { .. }
            | Self::ImageBuildRetry { .. }
            | Self::EnvironmentShell { .. }
            | Self::TrackRepoPath { .. }
            | Self::UntrackRepo { .. }
            | Self::RepositoryRemoteRemove { .. }
            | Self::Refresh { .. }
            | Self::FleetPostInstall { .. }
            | Self::FleetForgetHome { .. }
            | Self::ResourceApply { .. }
            | Self::ResourceManifestResolve { .. }
            | Self::ConvoyRoll { .. }
            | Self::ProjectRolesRead { .. }
            | Self::HostAcceptAdapters { .. }
            | Self::StandingRolesDeclare { .. }
            | Self::ResourceReconcileNow { .. }
            | Self::InvokeVerb { .. }
            | Self::PersonInbox { .. }
            | Self::PersonAcknowledge { .. }
            | Self::PersonAnswer { .. }
            | Self::ResourceStatusPatch { .. }
            | Self::ResourceDelete { .. }
            | Self::ResourceWatch { .. } => false,
        }
    }
}

impl Command {
    /// The record a command about a resource is about, for one that runs at that record's home
    /// wherever it is typed: its verb, kind and name.
    pub fn about_record(&self) -> Option<RecordCommand> {
        let about = |verb: &'static str, kind: &str, name: &str| Some(RecordCommand { verb, kind: kind.to_owned(), name: name.to_owned() });
        match &self.action {
            CommandAction::ProjectRefresh { name } => about("project refresh", "Project", name),
            CommandAction::ResourceReconcileNow { kind, name, .. } => about("reconcile", kind, name),
            CommandAction::ResourceApply { document, .. } => match (
                document.get("kind").and_then(serde_json::Value::as_str),
                document.pointer("/metadata/name").and_then(serde_json::Value::as_str),
            ) {
                (Some(kind), Some(name)) => about("manifest apply", kind, name),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn description(&self) -> &'static str {
        match &self.action {
            CommandAction::Checkout { target, .. } => match target {
                CheckoutTarget::Branch(_) => "Checking out branch...",
                CheckoutTarget::FreshBranch(_) => "Creating checkout...",
            },
            CommandAction::RemoveCheckout { .. } => "Removing checkout...",
            CommandAction::FetchCheckoutStatus { .. } => "Fetching checkout status...",
            CommandAction::OpenChangeRequest { .. } => "Opening in browser...",
            CommandAction::CloseChangeRequest { .. } => "Closing PR...",
            CommandAction::MergeChangeRequest { .. } => "Merging change request...",
            CommandAction::OpenIssue { .. } => "Opening in browser...",
            CommandAction::LinkIssuesToChangeRequest { .. } => "Linking issues...",
            CommandAction::ArchiveSession { .. } => "Archiving session...",
            CommandAction::GenerateBranchName { .. } => "Generating branch name...",
            CommandAction::ConvoyWorkForceComplete { .. } => "Force-completing work...",
            CommandAction::ConvoySettlePromise { keep: true, .. } => "Settling promise as kept...",
            CommandAction::ConvoySettlePromise { keep: false, .. } => "Settling promise as retracted...",
            CommandAction::ConvoyLink { .. } => "Linking convoy subject...",
            CommandAction::ConvoyUnlink { .. } => "Unlinking convoy subject...",
            CommandAction::ConvoyRename { .. } => "Renaming convoy...",
            CommandAction::ConvoyAbandon { .. } => "Abandoning convoy...",
            CommandAction::ConvoyEnd { .. } => "Ending convoy...",
            CommandAction::ConvoyRoll { .. } => "Rolling convoy...",
            CommandAction::ConvoyRebind { .. } => "Rebinding crew account...",
            CommandAction::ConvoyResume { .. } => "Resuming convoy crew...",
            CommandAction::ConvoyWithdrawPendingBrief { .. } => "Withdrawing pending convoy brief...",
            CommandAction::CrewHandoff { .. } => "Handing off to crew member...",
            CommandAction::CrewStart { .. } => "Starting crew member...",
            CommandAction::CrewPromise { .. } => "Updating crew promises...",
            CommandAction::CrewComplete { .. } => "Forcing crew completion...",
            CommandAction::CrewFail { .. } => "Failing crew work...",
            CommandAction::CrewStall { .. } => "Stalling crew work...",
            CommandAction::ConvoyResolveStall { .. } => "Resolving stall...",
            CommandAction::ConvoyCreate { .. } => "Creating convoy...",
            CommandAction::ConvoyStart { .. } => "Starting convoy...",
            CommandAction::ConvoyPreview { .. } => "Previewing convoy start...",
            CommandAction::WorkflowTemplateApply { .. } => "Applying workflow template...",
            CommandAction::ProjectAdd { .. } => "Adding project...",
            CommandAction::ProjectApply { .. } => "Applying project...",
            CommandAction::ProjectRegister { .. } => "Registering project declaration...",
            CommandAction::ProjectRefresh { .. } => "Refreshing project declaration...",
            CommandAction::ProjectRolesRead { .. } => "read a project's standing roles again",

            CommandAction::TrackRepoPath { .. } => "Tracking repository...",
            CommandAction::UntrackRepo { .. } => "Untracking repository...",
            CommandAction::RepositoryRemoteRemove { .. } => "Removing repository remote...",
            CommandAction::Refresh { .. } => "Refreshing...",
            CommandAction::QueryIssues { .. } => "query issues",
            CommandAction::QueryIssueFetchByIds { .. } => "query issue fetch by ids",
            CommandAction::QueryIssueOpenInBrowser { .. } => "query issue open in browser",
            CommandAction::QueryResolveRepository { .. } => "resolve repository identity",
            CommandAction::QueryRepoProviders { .. } => "query repo providers",
            CommandAction::QueryHostList {} => "query host list",
            CommandAction::QueryExplainProject { .. } => "explain project",
            CommandAction::QueryProjectList {} => "query project list",
            CommandAction::QueryCliList { .. } => "query cli list",
            CommandAction::QueryHostStatus { .. } => "query host status",
            CommandAction::QueryHostProviders { .. } => "query host providers",
            CommandAction::QueryFleetHealth {} => "query fleet health",
            CommandAction::FleetPostInstall { .. } => "fleet post-install",
            CommandAction::FleetForgetHome { .. } => "fleet forget-home",
            CommandAction::QueryOldNames {} => "query old names",
            CommandAction::QueryFulfilmentList {} => "query fulfilment list",
            CommandAction::QueryImageBuild { .. } => "query image build",
            CommandAction::ImageCheck { .. } => "Checking composed image...",
            CommandAction::ImageBuildRetry { .. } => "Retrying image build...",
            CommandAction::HostAcceptAdapters {} => "Accepting the host's agent adapters...",
            CommandAction::EnvironmentShell { .. } => "Starting environment shell...",
            CommandAction::QueryFleetList { .. } => "query fleet list",
            CommandAction::QueryCrewStalls { .. } => "query crew stalls",
            CommandAction::QueryBlob { .. } => "query blob",
            CommandAction::QueryCrewCapabilities { .. } => "query crew capabilities",
            CommandAction::QueryMessageContacts { .. } => "query message contacts",
            CommandAction::QueryCrewList { .. } => "query crew list",
            CommandAction::QueryDaemonLogs { .. } => "query daemon logs",
            CommandAction::QuerySessionLogs { .. } => "list session logs",
            CommandAction::QuerySessionLog { .. } => "read session log",
            CommandAction::QueryExplainConvoy { .. } => "explain convoy",
            CommandAction::QueryDecisionDocument { .. } => "read decision document",
            CommandAction::QueryResourceList { .. } => "query resource list",
            CommandAction::QueryManifestRoots { .. } => "query manifest roots",
            CommandAction::QueryResourceGet { .. } => "query resource get",
            CommandAction::ResourceApply { .. } => "apply resource",
            CommandAction::ResourceManifestResolve { resolution, .. } => match resolution {
                ManifestResolution::Sync => "sync manifest resource",
                ManifestResolution::Adopt => "adopt manifest resource",
            },
            CommandAction::StandingRolesDeclare { .. } => "declare a project's standing roles",
            CommandAction::ResourceReconcileNow { .. } => "reconcile resource now",
            CommandAction::InvokeVerb { .. } => "invoke verb",
            CommandAction::PersonInbox { .. } => "list the person's inbox",
            CommandAction::QuerySessionHanded { .. } => "ask whether a session was handed a message",
            CommandAction::QueryDrydockRoom { .. } => "ask whether a drydock has room for a vessel",
            CommandAction::PersonAcknowledge { .. } => "acknowledge a message",
            CommandAction::PersonAnswer { .. } => "answer a message",
            CommandAction::ResourceStatusPatch { .. } => "patch resource status",
            CommandAction::ResourceDelete { .. } => "delete resource",
            CommandAction::ResourceWatch { .. } => "watch resources",
        }
    }
}

/// What `flotilla attach` stamps onto a pane-manager pane it did not open: the address of the
/// facet it views. The pane manager reads the convoy, vessel, role and phase live from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachBinding {
    pub address: String,
}

/// Result returned from command execution, or inter-step data passed between steps.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CommandValue {
    Ok,
    CrewFollowUpDelivered,
    /// The named receiver admitted the next supervision obligation.
    CrewEscalated {
        receiver: String,
    },
    /// No transfer occurred; the current supervisor still owns the stall.
    CrewEscalationRefused {
        rung: crate::StallRung,
        reason: String,
    },
    ResourceReconciled {
        resource_kind: String,
        name: String,
        message: String,
    },
    /// What a drydock instance said of its room for a vessel.
    DrydockRoom {
        room: crate::provider::Room,
    },
    /// What a verb invoked at its subjects' home came to.
    VerbInvoked {
        invoked: command::Invoked,
    },
    ConvoyBriefDelivered {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        displaced: Option<String>,
    },
    ConvoyBriefInformational {
        message: String,
    },
    ConvoyBriefQueued {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        displaced: Option<String>,
        /// Why the crew's terminal cannot take the brief now, when the resume could see why (#4795).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        waiting: Option<String>,
    },
    ConvoyBriefWithdrawn {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        withdrawn: Option<String>,
    },
    RepoTracked {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolved_from: Option<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        identity_change: Option<RepositoryIdentityChange>,
    },
    RepoUntracked {
        path: PathBuf,
    },
    Refreshed {
        repository_count: usize,
        repos: Vec<PathBuf>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        identity_changes: Vec<RepositoryIdentityChange>,
    },
    CheckoutCreated {
        branch: String,
        path: QualifiedPath,
    },
    CheckoutRemoved {
        branch: String,
    },

    BranchNameGenerated {
        name: String,
        issue_ids: Vec<(String, String)>,
    },
    CheckoutStatus(Box<CheckoutStatus>),
    Error {
        message: String,
    },
    Cancelled,

    RepositoryResolved {
        /// No match is distinct from a refused or failed lookup.
        key: Option<crate::RepositoryKey>,
    },
    RepoProviders(Box<RepoProvidersResponse>),
    HostList(Box<HostListResponse>),
    ProjectList(Box<ProjectListResponse>),
    CliList(Box<CliListResponse>),
    HostStatus(Box<HostStatusResponse>),
    HostProviders(Box<HostProvidersResponse>),
    FleetHealth(Box<FleetHealthResponse>),
    FleetPostInstall {
        failed: bool,
        report: serde_json::Value,
    },
    OldNames(Box<crate::old_names::OldNamesResponse>),
    FulfilmentList(Box<FulfilmentListResponse>),
    ImageCheck(Box<crate::image_check::ImageCheckReport>),
    ImageBuild(Box<crate::image_check::ImageBuildReport>),
    /// The launch an image build retry made.
    ImageBuildRetried {
        launch: String,
    },
    /// The terminal session a command started, by its address (`host:<home>/terminal:<launch>`).
    TerminalStarted {
        address: String,
    },
    FleetList(Box<FleetListResponse>),
    CrewStalls(Box<CrewStallsResponse>),
    CrewCapabilities {
        card: String,
    },
    CrewList(Box<CrewListResponse>),
    PersonInbox(Box<PersonInboxResponse>),
    MessageContacts {
        book: serde_json::Value,
        text: String,
    },
    DaemonLogs {
        /// Complete JSON-lines records, oldest first.
        lines: Vec<String>,
    },
    SessionLogs {
        streams: Vec<SessionLogListing>,
        /// The running crews among them whose logs are not being saved.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unsaved: Vec<SessionLogUnsaved>,
    },
    SessionLog(Box<SessionLogPage>),
    ConvoyExplanation(Box<ConvoyExplanation>),
    /// A launch's decision document, or why it could not be read (#5047).
    Decisions(Box<ExplainedDecisions>),
    ProjectExplanation(serde_json::Value),
    ResourceRead(Box<ResourceReadEnvelope>),
    ResourceObject(Box<ResourceJsonResponse>),
    ResourceDeleted(Box<ResourceJsonResponse>),
    ResourceAlreadyDeleted(Box<ResourceJsonResponse>),
    ResourceWatchEvent(Box<ResourceReadEnvelope>),
    IssuePage(IssueResultPage),
    IssuesByIds {
        items: Vec<crate::provider_data::Issue>,
    },
    ConvoyCreated {
        name: String,
    },
    ConvoyAbandoned {
        name: String,
    },
    /// What a project's declared standing roles changed at its home, one line each (#5633).
    StandingRolesDeclared {
        changes: Vec<String>,
        /// The roles whose open convoy lives at another home, which this one cannot change, one line each.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unapplied: Vec<String>,
    },
    AccountRebound {
        convoy: String,
        role: String,
        credential: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
        /// How the new binding was chosen, for display.
        selection: String,
    },
    /// A blob's bytes, base64-encoded; none when the host does not hold it.
    Blob {
        content: Option<String>,
    },
    ConvoyStarted {
        name: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        warnings: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        naming: Option<ConvoyNaming>,
    },
    /// A [`crate::ConvoyPreview`], as JSON.
    ConvoyPreviewed {
        preview: serde_json::Value,
    },
    WorkflowTemplateApplied {
        name: String,
    },
    ProjectAdded {
        name: String,
    },
    ProjectApplied {
        name: String,
    },
    ProjectRegistered {
        name: String,
        members: usize,
        /// The clone of its bootstrap repository the Project followed on this host until this
        /// registration moved it to another (#4798); absent when it was not moved.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        moved_from: Option<String>,
    },
    ProjectRefreshed {
        name: String,
        members: usize,
        converged: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        changes: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        operational_entries: Vec<String>,
        /// Why the standing roles git declares now were not applied by this refresh: the project is
        /// not known to be current. Absent when they were.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roles_unapplied: Option<String>,
    },
    /// The agent adapters `host` is expected to have from now on, and those no longer expected.
    HostAdaptersAccepted {
        host: String,
        dropped: BTreeSet<String>,
        expected: BTreeSet<String>,
    },
    /// `record`'s home `host` is known unreachable, for `reason`: the command about it was not sent.
    Unreached {
        record: String,
        host: String,
        reason: String,
    },
}

/// What a [`CommandValue::ProjectRefreshed`] says a refresh did, in words, and the lines under it:
/// `current` only when the project's standing roles are known to be as git declares them.
pub fn project_refresh_words<'a>(
    converged: bool,
    changes: &[String],
    operational_entries: &'a [String],
    roles_unapplied: Option<&'a str>,
) -> (String, Vec<&'a str>) {
    let outcome = match (converged, roles_unapplied) {
        (true, _) => format!("changed: {}", changes.join(", ")),
        (false, Some(_)) => "standing roles not applied".to_owned(),
        (false, None) => "already current".to_owned(),
    };
    let mut lines = operational_entries.iter().map(String::as_str).collect::<Vec<_>>();
    let unapplied = roles_unapplied.into_iter().flat_map(str::lines);
    lines.extend(unapplied.filter(|reason| !operational_entries.iter().any(|line| line.contains(reason))));
    (outcome, lines)
}

/// A command about a record, run at the record's home: `<verb> <kind> <name>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordCommand {
    pub verb: &'static str,
    pub kind: String,
    pub name: String,
}

impl RecordCommand {
    /// The record, as `Project wheelhouse`.
    pub fn record(&self) -> String {
        format!("{} {}", self.kind, self.name)
    }

    /// The command as typed, as `project refresh wheelhouse`: its kind is named unless its verb does.
    pub fn typed(&self) -> String {
        if self.verb.starts_with("resource ") {
            format!("{} {} {}", self.verb, self.kind, self.name)
        } else {
            format!("{} {}", self.verb, self.name)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct RepositoryIdentityChange {
    pub previous_display: String,
    pub current_display: String,
}

/// Status of an individual step within a multi-step command.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum StepStatus {
    Skipped,
    Started,
    Succeeded,
    Produced { value: Box<CommandValue> },
    Failed { message: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct CheckoutStatus {
    pub branch: String,
    pub change_request_status: Option<String>,
    pub merge_commit_sha: Option<String>,
    pub unpushed_commits: Vec<String>,
    pub has_uncommitted: bool,
    #[serde(default)]
    pub uncommitted_files: Vec<String>,
    /// Why `unpushed_commits` could not be read; when set, the list is unknown rather than empty.
    #[serde(default)]
    pub unpushed_commits_error: Option<String>,
    /// Why the working tree could not be read; when set, `uncommitted_files` is unknown rather than empty.
    #[serde(default)]
    pub uncommitted_files_error: Option<String>,
    /// Why the change request could not be read; when set, its status is unknown rather than absent.
    #[serde(default)]
    pub change_request_error: Option<String>,
}

/// Raw persisted automatic turn-delivery hold, independent of settlement verdicts.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct ExplainedTurnDeliveryHold {
    pub source: String,
    pub reason: String,
    pub raised_at: String,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    // Behaviour (#5758): `--agent` takes a model named with its provider, alone or after its
    // harness, and prints it as written; a `/` is a model's only, and stands between names.
    #[test]
    fn an_agent_override_takes_a_model_named_with_its_provider() {
        for (written, adapter) in [("opencode:opencode-go/kimi-k3", Some("opencode")), ("code=:opencode-go/kimi-k3", None)] {
            let choice: AgentOverride = written.parse().unwrap_or_else(|error| panic!("{written}: {error}"));
            assert_eq!((choice.adapter.as_deref(), choice.model.as_deref()), (adapter, Some("opencode-go/kimi-k3")));
            assert_eq!(choice.to_string().parse(), Ok(choice));
        }
        for refused in ["open/code", "a/b=opencode", "opencode:/kimi", "opencode:go/", "opencode:go//kimi", ":go/", "opencode:tui/x y"] {
            assert!(refused.parse::<AgentOverride>().is_err(), "{refused}");
        }
    }

    // Formatting glue: every declared stall reason displays its wire/CLI label.
    #[test]
    fn stall_reason_display_matches_serialized_label() {
        for reason in [
            super::StallReason::Infra,
            super::StallReason::Scope,
            super::StallReason::Decision,
            super::StallReason::Access,
            super::StallReason::Other,
        ] {
            assert_eq!(serde_json::to_value(reason).expect("serialize reason"), serde_json::Value::String(reason.to_string()));
        }
    }

    // Formatting glue: every proposed disposition displays its serialized label.
    #[test]
    fn stall_proposed_disposition_display_matches_serialized_label() {
        for disposition in [StallProposedDisposition::Resume, StallProposedDisposition::ReduceScope, StallProposedDisposition::Fail] {
            assert_eq!(
                serde_json::to_value(disposition).expect("serialize disposition"),
                serde_json::Value::String(disposition.to_string())
            );
        }
    }

    use crate::{
        query::{
            CrewListMember, CrewListResponse, FleetListResponse, FleetListRow, FleetReplicaStatus, FleetStaleness, HostListEntry,
            HostListResponse, HostProvidersResponse, HostStatusResponse, RepoProvidersResponse,
        },
        test_helpers::assert_json_roundtrip,
        HostEnvironment, HostProviderStatus, HostSummary, NodeId, NodeInfo, RepoIdentity, SystemInfo, ToolInventory,
    };

    fn repo_identity() -> RepoIdentity {
        RepoIdentity { authority: "github.com".into(), path: "owner/repo".into() }
    }

    #[test]
    fn command_roundtrip_covers_all_variants() {
        let declared = |role: &str, title: Option<&str>| StandingRoleDeclaration {
            role: role.into(),
            title: title.map(Into::into),
            workflow_ref: "govern".into(),
            placement_policy: title.map(|_| "feta".into()),
            escalation_reason: None,
            repositories: vec!["repo-app".into()],
            agent_overrides: Vec::new(),
        };
        let cases = vec![
            Command::builder().action(CommandAction::ConvoyRoll { namespace: None, name: "governor@app".into() }).build(),
            Command::builder().action(CommandAction::ProjectRolesRead { project: "app".into() }).build(),
            Command::builder()
                .action(CommandAction::StandingRolesDeclare {
                    namespace: "flotilla".into(),
                    project: "app".into(),
                    host: "feta".into(),
                    roles: vec![declared("governor", Some("App governor")), declared("porter", None)],
                })
                .build(),
            Command::builder()
                .action(CommandAction::Refresh { repo: Some(RepoSelector::Query("flotilla".into())) })
                .node_id(NodeId::new("feta"))
                .build(),
            Command::builder().action(CommandAction::TrackRepoPath { path: PathBuf::from("/repo") }).build(),
            Command::builder().action(CommandAction::HostAcceptAdapters {}).build(),
            Command::builder().action(CommandAction::UntrackRepo { repo: RepoSelector::Query("owner/repo".into()) }).build(),
            Command::builder()
                .action(CommandAction::Checkout {
                    repo: RepoSelector::Path(PathBuf::from("/repo")),
                    target: CheckoutTarget::FreshBranch("feat-x".into()),
                    issue_ids: vec![("github".into(), "42".into())],
                })
                .build(),
            Command::builder().action(CommandAction::RemoveCheckout { checkout: CheckoutSelector::Query("feat-x".into()) }).build(),
            Command::builder()
                .action(CommandAction::FetchCheckoutStatus {
                    branch: "feat-x".into(),
                    checkout_path: None,
                    change_request_id: Some("123".into()),
                })
                .context_repo(RepoSelector::Path(PathBuf::from("/repo")))
                .build(),
            Command::builder()
                .action(CommandAction::OpenChangeRequest { id: "99".into() })
                .context_repo(RepoSelector::Query("owner/repo".into()))
                .build(),
            Command::builder()
                .action(CommandAction::CloseChangeRequest { id: "99".into() })
                .context_repo(RepoSelector::Query("owner/repo".into()))
                .build(),
            Command::builder()
                .action(CommandAction::MergeChangeRequest { id: "99".into(), confirmed: true })
                .context_repo(RepoSelector::Query("owner/repo".into()))
                .build(),
            Command::builder()
                .action(CommandAction::OpenIssue { id: "42".into() })
                .context_repo(RepoSelector::Query("owner/repo".into()))
                .build(),
            Command::builder()
                .action(CommandAction::LinkIssuesToChangeRequest {
                    change_request_id: "99".into(),
                    issue_ids: vec!["42".into(), "43".into()],
                })
                .context_repo(RepoSelector::Query("owner/repo".into()))
                .build(),
            Command::builder()
                .action(CommandAction::ArchiveSession { session_id: "session-1".into() })
                .context_repo(RepoSelector::Query("owner/repo".into()))
                .build(),
            Command::builder()
                .action(CommandAction::GenerateBranchName { issue_keys: vec!["ISSUE-1".into(), "ISSUE-2".into()] })
                .context_repo(RepoSelector::Query("owner/repo".into()))
                .build(),
            Command::builder()
                .action(CommandAction::ConvoyWorkForceComplete {
                    convoy: "convoy-a".into(),
                    work: "implement".into(),
                    message: Some("done".into()),
                })
                .build(),
            Command::builder()
                .action(CommandAction::ConvoySettlePromise {
                    convoy: "convoy-a".into(),
                    promise: "template/pr".into(),
                    keep: true,
                    reason: "merged by hand".into(),
                })
                .build(),
            Command::builder()
                .action(CommandAction::ConvoyResume {
                    invocation: None,
                    reopen: false,
                    namespace: Some("flotilla".into()),
                    name: "convoy-a".into(),
                    prompt: "Rebase onto main".into(),
                    vessel: Some("implement".into()),
                    role: Some("coder".into()),
                })
                .build(),
            Command::builder()
                .action(CommandAction::ConvoyWithdrawPendingBrief { namespace: Some("flotilla".into()), name: "convoy-a".into() })
                .build(),
            Command::builder()
                .action(CommandAction::CrewHandoff {
                    carries: Vec::new(),
                    reassign: Vec::new(),
                    context: CrewCommandContext { crew_id: Some("crew-123".into()), ..Default::default() },
                    target: "reviewer".into(),
                    message: "review this".into(),
                })
                .build(),
            Command::builder()
                .action(CommandAction::CrewComplete {
                    context: CrewCommandContext { crew_id: Some("crew-123".into()), ..Default::default() },
                    message: Some("ready for review".into()),
                    disposition: Some("changes-pushed".into()),
                })
                .build(),
            Command::builder()
                .action(CommandAction::CrewFail {
                    context: CrewCommandContext { crew_id: Some("crew-123".into()), ..Default::default() },
                    message: "blocked".into(),
                    force: false,
                })
                .build(),
            Command::builder()
                .action(CommandAction::ConvoyCreate {
                    name: "my-convoy".into(),
                    workflow_ref: "scratch".into(),
                    inputs: vec![("topic".into(), "convoy-create-cli".into())],
                    r#ref: Some("main".into()),
                    project_ref: "my-project".into(),
                    placement_policy: Some("host-direct-local".into()),
                    adopted_checkout: None,
                })
                .build(),
            Command::builder()
                .action(CommandAction::WorkflowTemplateApply { name: "scratch".into(), spec_yaml: "vessels: []\n".into() })
                .build(),
            Command::builder()
                .action(CommandAction::ProjectAdd {
                    target: "/src/flotilla".into(),
                    name: Some("my-project".into()),
                    display_name: Some("My Project".into()),
                    remote: Some("origin".into()),
                })
                .build(),
            Command::builder()
                .action(CommandAction::ProjectApply { name: "my-project".into(), spec_yaml: "repositories: []\n".into() })
                .build(),
            // Repository keys remain independent of checkout paths on the wire.
            Command::builder()
                .action(CommandAction::QueryResolveRepository { repo: RepoSelector::Repository(crate::RepositoryKey("widgets".into())) })
                .build(),
            Command::builder().action(CommandAction::QueryRepoProviders { repo: RepoSelector::Path(PathBuf::from("/repo")) }).build(),
            Command::builder().action(CommandAction::QueryHostList {}).build(),
            Command::builder().action(CommandAction::QueryProjectList {}).build(),
            Command::builder().action(CommandAction::QueryFleetList { project: None, crew_id: None, convoy: None }).build(),
            Command::builder()
                .action(CommandAction::QueryCrewList {
                    context: CrewCommandContext { crew_id: Some("crew-123".into()), ..Default::default() },
                })
                .build(),
            Command::builder()
                .action(CommandAction::QueryDaemonLogs {
                    query: DaemonLogQuery {
                        since_seconds: Some(7200),
                        level: Some("warn".into()),
                        target: Some("flotilla_daemon::peer".into()),
                    },
                })
                .node_id(NodeId::new("feta"))
                .build(),
            Command::builder()
                .action(CommandAction::QueryExplainConvoy { namespace: Some("flotilla".into()), name: "held-work".into() })
                .node_id(NodeId::new("feta"))
                .build(),
            Command::builder()
                .action(CommandAction::QueryResourceList { namespace: "flotilla".into(), kind: "convoys".into(), include_replicas: false })
                .node_id(NodeId::new("feta"))
                .build(),
            Command::builder()
                .action(CommandAction::QueryResourceGet {
                    namespace: "flotilla".into(),
                    kind: "convoys".into(),
                    name: "resource-demo".into(),
                })
                .node_id(NodeId::new("feta"))
                .build(),
            Command::builder()
                .action(CommandAction::ResourceStatusPatch {
                    namespace: "flotilla".into(),
                    kind: "usages".into(),
                    name: "usage-account".into(),
                    status: serde_json::json!({"provider": "codex", "observed_at": "2026-08-08T18:00:00Z"}),
                })
                .build(),
            Command::builder()
                .action(CommandAction::ResourceWatch {
                    namespace: "flotilla".into(),
                    kind: "convoys".into(),
                    name: None,
                    include_replicas: false,
                    cursor: None,
                })
                .node_id(NodeId::new("feta"))
                .build(),
            Command::builder()
                .action(CommandAction::QueryHostStatus { target_environment_id: EnvironmentId::host(HostId::new("desktop-host")) })
                .build(),
            Command::builder()
                .action(CommandAction::QueryHostProviders { target_environment_id: EnvironmentId::host(HostId::new("desktop-host")) })
                .build(),
            Command::builder()
                .action(CommandAction::QueryIssues {
                    repo: RepoSelector::Query("test".into()),
                    params: crate::issue_query::IssueQuery::default(),
                    page: 1,
                    count: 50,
                })
                .build(),
            Command::builder()
                .action(CommandAction::QueryIssueFetchByIds {
                    repo: RepoSelector::Path(PathBuf::from("/repo")),
                    ids: vec!["1".into(), "2".into()],
                })
                .build(),
            Command::builder()
                .action(CommandAction::QueryIssueOpenInBrowser { repo: RepoSelector::Path(PathBuf::from("/repo")), id: "42".into() })
                .build(),
        ];

        for cmd in cases {
            assert_json_roundtrip(&cmd);
            // Its operation is its kind as the wire has it.
            let wire = serde_json::to_value(&cmd.action).expect("action");
            assert_eq!(cmd.action.operation(), format!("command {}", wire["action"].as_str().expect("tagged")));
        }
    }

    #[test]
    fn command_value_roundtrip_covers_all_variants() {
        let cases = vec![
            CommandValue::Ok,
            CommandValue::CrewFollowUpDelivered,
            CommandValue::ConvoyBriefDelivered { displaced: Some("older instruction".into()) },
            CommandValue::ConvoyBriefQueued { displaced: Some("older instruction".into()), waiting: None },
            CommandValue::ConvoyBriefWithdrawn { withdrawn: Some("latest instruction".into()) },
            CommandValue::RepoTracked {
                path: PathBuf::from("/new/repo"),
                resolved_from: None,
                identity_change: Some(RepositoryIdentityChange {
                    previous_display: "local".to_string(),
                    current_display: "https://github.com/flotilla-org/flotilla".to_string(),
                }),
            },
            CommandValue::RepoUntracked { path: PathBuf::from("/old/repo") },
            CommandValue::Refreshed {
                repository_count: 2,
                repos: vec![PathBuf::from("/repo-a"), PathBuf::from("/repo-b")],
                identity_changes: Vec::new(),
            },
            CommandValue::CheckoutCreated {
                branch: "feat-new".into(),
                path: QualifiedPath::host(HostId::new("host-a"), "/repos/project/wt-1"),
            },
            CommandValue::CheckoutRemoved { branch: "feat-old".into() },
            CommandValue::HostAdaptersAccepted {
                host: "desktop".into(),
                dropped: ["codex".to_string()].into(),
                expected: ["claude-code".to_string()].into(),
            },
            CommandValue::BranchNameGenerated { name: "feat/cool-thing".into(), issue_ids: vec![("gh".into(), "1".into())] },
            CommandValue::CheckoutStatus(Box::new(CheckoutStatus {
                branch: "old".into(),
                change_request_status: Some("merged".into()),
                merge_commit_sha: Some("abc123".into()),
                unpushed_commits: vec!["def456".into()],
                has_uncommitted: true,
                uncommitted_files: vec!["M  src/main.rs".into(), "?? TODO.txt".into()],
                unpushed_commits_error: Some("warning text".into()),
                uncommitted_files_error: Some("status failed".into()),
                change_request_error: Some("gh failed".into()),
            })),
            CommandValue::Error { message: "something failed".into() },
            CommandValue::Cancelled,
            CommandValue::RepositoryResolved { key: Some(crate::RepositoryKey("widgets".into())) },
            CommandValue::RepositoryResolved { key: None },
            CommandValue::RepoProviders(Box::new(RepoProvidersResponse {
                repository: crate::RepositoryKey("repository".into()),
                path: Some(PathBuf::from("/repo")),
                slug: Some("owner/repo".into()),
                host_discovery: vec![],
                repo_discovery: vec![],
                providers: vec![],
                unmet_requirements: vec![],
            })),
            CommandValue::HostList(Box::new(HostListResponse {
                hosts: vec![HostListEntry {
                    environment_id: Some(EnvironmentId::host(HostId::new("desktop-host"))),
                    host_name: crate::HostName::new("desktop"),
                    node: Some(NodeInfo::new(NodeId::new("desktop"), "Desktop")),
                    is_local: true,
                    linked: true,
                    has_summary: true,
                    repo_count: 1,
                    stopped_controllers: vec!["manifest controller exhausted its budget".into()],
                }],
            })),
            CommandValue::ProjectList(Box::new(crate::ProjectListResponse { projects: vec![] })),
            CommandValue::HostStatus(Box::new(HostStatusResponse {
                change_stream: None,
                environment_id: EnvironmentId::host(HostId::new("desktop-host")),
                host_name: crate::HostName::new("desktop"),
                node: NodeInfo::new(NodeId::new("desktop"), "Desktop"),
                is_local: true,
                linked: true,
                summary: Some(HostSummary {
                    environment_id: EnvironmentId::host(HostId::new("desktop-host")),
                    host_name: Some(crate::HostName::new("desktop")),
                    node: NodeInfo::new(NodeId::new("desktop"), "Desktop"),
                    system: SystemInfo {
                        home_dir: Some("/home/dev".into()),
                        os: Some("linux".into()),
                        arch: Some("aarch64".into()),
                        cpu_count: Some(8),
                        memory_total_mb: Some(16384),
                        environment: HostEnvironment::Unknown,
                    },
                    inventory: ToolInventory::default(),
                    providers: vec![HostProviderStatus {
                        category: "vcs".into(),
                        name: "Git".into(),
                        implementation: "git".into(),
                        healthy: true,
                        disabled_reason: None,
                    }],
                    environments: vec![],
                }),
                visible_environments: vec![],
                repo_count: 1,
                blob_sync: None,
            })),
            CommandValue::HostProviders(Box::new(HostProvidersResponse {
                environment_id: EnvironmentId::host(HostId::new("desktop-host")),
                host_name: crate::HostName::new("desktop"),
                node: NodeInfo::new(NodeId::new("desktop"), "Desktop"),
                is_local: true,
                linked: true,
                summary: HostSummary {
                    environment_id: EnvironmentId::host(HostId::new("desktop-host")),
                    host_name: Some(crate::HostName::new("desktop")),
                    node: NodeInfo::new(NodeId::new("desktop"), "Desktop"),
                    system: SystemInfo::default(),
                    inventory: ToolInventory::default(),
                    providers: vec![],
                    environments: vec![],
                },
                visible_environments: vec![],
            })),
            CommandValue::FleetList(Box::new(FleetListResponse {
                fleet_project: None,
                declaration_attention: Vec::new(),
                rows: vec![FleetListRow::builder()
                    .convoy("convoy-a")
                    .vessel("vessel-a")
                    .authority("adopted")
                    .crew("implement/main")
                    .crew_state("running")
                    .host(crate::HostName::new("desktop"))
                    .namespace("dev")
                    .staleness(FleetStaleness::Local)
                    .build()],
                replicas: vec![FleetReplicaStatus {
                    change_stream: None,
                    host: crate::HostName::new("feta"),
                    reachable: false,
                    last_sync: None,
                    generation: None,
                    message: Some("not synced".into()),
                }],
            })),
            CommandValue::CrewList(Box::new(CrewListResponse {
                project: None,
                project_error: None,
                convoy: "convoy-a".into(),
                vessel_ref: "convoy-a-implement".into(),
                vessel: "implement".into(),
                members: vec![CrewListMember {
                    role: "coder".into(),
                    kind: "agent".into(),
                    state: "active".into(),
                    vessel: None,
                    reason: None,
                    attention: None,
                    waiting_for: Some("checks on team/one!7".into()),
                    adapter: Some("codex".into()),
                    model: None,
                    stance: Some("trusted-implicit".into()),
                }],
                credential_alerts: Vec::new(),
            })),
            CommandValue::ResourceRead(Box::new(ResourceReadEnvelope {
                api_version: "flotilla.work/v1".into(),
                resource_kind: "Convoy".into(),
                plural: "convoys".into(),
                namespace: "flotilla".into(),
                cursor: ResourceCursor::from_position("1", None),
                records: vec![ResourceReadRecord {
                    record_type: ResourceRecordType::Current,
                    provenance: ResourceRecordProvenance::Local { node_id: crate::NodeId::new("desktop") },
                    object: Some(serde_json::json!({
                        "apiVersion": "flotilla.work/v1",
                        "kind": "Convoy",
                        "metadata": { "name": "demo" },
                        "spec": {}
                    })),
                }],
            })),
            CommandValue::ResourceObject(Box::new(ResourceJsonResponse {
                kind: "Convoy".into(),
                plural: "convoys".into(),
                namespace: "flotilla".into(),
                value: serde_json::json!({
                    "apiVersion": "flotilla.work/v1",
                    "kind": "Convoy",
                    "metadata": { "name": "demo" },
                    "spec": {}
                }),
                replica_origin: None,
            })),
            CommandValue::ResourceWatchEvent(Box::new(ResourceReadEnvelope {
                api_version: "flotilla.work/v1".into(),
                resource_kind: "Convoy".into(),
                plural: "convoys".into(),
                namespace: "flotilla".into(),
                cursor: ResourceCursor::from_position("7", None),
                records: vec![ResourceReadRecord {
                    record_type: ResourceRecordType::Added,
                    provenance: ResourceRecordProvenance::Local { node_id: crate::NodeId::new("desktop") },
                    object: Some(serde_json::json!({
                        "apiVersion": "flotilla.work/v1",
                        "kind": "Convoy",
                        "metadata": { "name": "demo" },
                        "spec": {}
                    })),
                }],
            })),
            CommandValue::IssuePage(crate::issue_query::IssueResultPage { items: vec![], total: Some(10), has_more: true }),
            CommandValue::IssuesByIds { items: vec![] },
            CommandValue::ConvoyCreated { name: "my-convoy".into() },
            CommandValue::ConvoyAbandoned { name: "my-convoy".into() },
            CommandValue::StandingRolesDeclared {
                changes: vec!["governor@app opened".into()],
                unapplied: vec!["scout@app lives on kiwi".into()],
            },
            CommandValue::AccountRebound {
                convoy: "my-convoy".into(),
                role: "coder".into(),
                credential: "claude-jseo-oauth".into(),
                account: Some("someone@example.com".into()),
                selection: "pinned by convoy rebind --account".into(),
            },
            CommandValue::WorkflowTemplateApplied { name: "scratch".into() },
            CommandValue::ProjectAdded { name: "my-project".into() },
            CommandValue::ProjectApplied { name: "my-project".into() },
            CommandValue::DrydockRoom { room: crate::provider::Room::Yes },
            CommandValue::DrydockRoom { room: crate::provider::Room::No { reason: "0 B free".into(), lasting: false } },
            CommandValue::DrydockRoom { room: crate::provider::Room::Unknown { reason: "no quota".into() } },
        ];

        for result in cases {
            assert_json_roundtrip(&result);
        }
    }

    #[test]
    fn command_result_uses_snake_case_tag() {
        let result = CommandValue::CheckoutCreated { branch: "x".into(), path: QualifiedPath::host(HostId::new("host-a"), "/tmp/x") };
        let json = serde_json::to_value(&result).expect("serialize");
        assert_eq!(json.get("kind").and_then(|v| v.as_str()), Some("checkout_created"));
    }

    #[test]
    fn repo_selector_identity_roundtrip() {
        assert_json_roundtrip(&RepoSelector::Identity(repo_identity()));
    }

    #[test]
    fn issue_selector_json_is_stable_and_roundtrips_all_variants() {
        let cases = [
            (IssueSelector::Id("834".into()), json!({"kind": "id", "value": "834"})),
            (
                IssueSelector::Alias { alias: "zellij".into(), id: "12".into() },
                json!({"kind": "alias", "value": {"alias": "zellij", "id": "12"}}),
            ),
            (
                IssueSelector::Reference(IssueRef {
                    source: crate::IssueSource { service: "https://github.com".into(), scope: "flotilla-org/flotilla".into() },
                    id: "834".into(),
                }),
                json!({
                    "kind": "reference",
                    "value": {
                        "source": {"service": "https://github.com", "scope": "flotilla-org/flotilla"},
                        "id": "834"
                    }
                }),
            ),
        ];

        for (selector, expected_json) in cases {
            assert_eq!(serde_json::to_value(&selector).expect("serialize"), expected_json);
            assert_json_roundtrip(&selector);
        }
    }

    #[test]
    fn step_status_roundtrip() {
        use crate::test_helpers::assert_roundtrip;

        let cases = vec![
            StepStatus::Skipped,
            StepStatus::Started,
            StepStatus::Succeeded,
            StepStatus::Produced { value: Box::new(CommandValue::Ok) },
            StepStatus::Failed { message: "workspace creation failed".into() },
        ];
        for case in cases {
            assert_roundtrip(&case);
        }
    }

    #[test]
    fn checkout_status_default() {
        let info = CheckoutStatus::default();
        assert_eq!(info.branch, "");
        assert!(info.change_request_status.is_none());
        assert!(info.merge_commit_sha.is_none());
        assert!(info.unpushed_commits.is_empty());
        assert!(!info.has_uncommitted);
        assert!(info.uncommitted_files.is_empty());
        assert!(info.unpushed_commits_error.is_none());
        assert!(info.uncommitted_files_error.is_none());
        assert!(info.change_request_error.is_none());
    }

    #[test]
    fn checkout_status_roundtrip_preserves_fields() {
        let info = CheckoutStatus {
            branch: "old-feat".into(),
            change_request_status: Some("closed".into()),
            merge_commit_sha: Some("deadbeef".into()),
            unpushed_commits: vec!["aaa".into(), "bbb".into()],
            has_uncommitted: true,
            uncommitted_files: vec!["M  src/lib.rs".into()],
            unpushed_commits_error: Some("ambiguous base".into()),
            uncommitted_files_error: Some("not a work tree".into()),
            change_request_error: Some("HTTP 502".into()),
        };
        assert_json_roundtrip(&info);
    }

    #[test]
    fn command_description_covers_all_variants() {
        let cases: Vec<Command> = vec![
            Command::builder()
                .action(CommandAction::Checkout {
                    repo: RepoSelector::Query("repo".into()),
                    target: CheckoutTarget::Branch("b".into()),
                    issue_ids: vec![],
                })
                .build(),
            Command::builder().action(CommandAction::RemoveCheckout { checkout: CheckoutSelector::Query("b".into()) }).build(),
            Command::builder()
                .action(CommandAction::FetchCheckoutStatus { branch: "b".into(), checkout_path: None, change_request_id: None })
                .build(),
            Command::builder()
                .action(CommandAction::OpenChangeRequest { id: "1".into() })
                .context_repo(RepoSelector::Path(PathBuf::from("/tmp")))
                .build(),
            Command::builder()
                .action(CommandAction::CloseChangeRequest { id: "1".into() })
                .context_repo(RepoSelector::Path(PathBuf::from("/tmp")))
                .build(),
            Command::builder()
                .action(CommandAction::MergeChangeRequest { id: "1".into(), confirmed: true })
                .context_repo(RepoSelector::Path(PathBuf::from("/tmp")))
                .build(),
            Command::builder()
                .action(CommandAction::OpenIssue { id: "1".into() })
                .context_repo(RepoSelector::Path(PathBuf::from("/tmp")))
                .build(),
            Command::builder()
                .action(CommandAction::LinkIssuesToChangeRequest { change_request_id: "1".into(), issue_ids: vec![] })
                .context_repo(RepoSelector::Path(PathBuf::from("/tmp")))
                .build(),
            Command::builder()
                .action(CommandAction::ArchiveSession { session_id: "s".into() })
                .context_repo(RepoSelector::Path(PathBuf::from("/tmp")))
                .build(),
            Command::builder()
                .action(CommandAction::GenerateBranchName { issue_keys: vec![] })
                .context_repo(RepoSelector::Path(PathBuf::from("/tmp")))
                .build(),
            Command::builder().action(CommandAction::TrackRepoPath { path: PathBuf::from("/tmp") }).build(),
            Command::builder().action(CommandAction::UntrackRepo { repo: RepoSelector::Path(PathBuf::from("/tmp")) }).build(),
            Command::builder().action(CommandAction::Refresh { repo: None }).build(),
            Command::builder().action(CommandAction::HostAcceptAdapters {}).build(),
            Command::builder().action(CommandAction::QueryResolveRepository { repo: RepoSelector::Query("widgets".into()) }).build(),
            Command::builder().action(CommandAction::QueryRepoProviders { repo: RepoSelector::Path(PathBuf::from("/tmp")) }).build(),
            Command::builder().action(CommandAction::QueryHostList {}).build(),
            Command::builder().action(CommandAction::QueryProjectList {}).build(),
            Command::builder()
                .action(CommandAction::QueryHostStatus { target_environment_id: EnvironmentId::host(HostId::new("desktop-host")) })
                .build(),
            Command::builder()
                .action(CommandAction::QueryHostProviders { target_environment_id: EnvironmentId::host(HostId::new("desktop-host")) })
                .build(),
            Command::builder()
                .action(CommandAction::QueryIssues {
                    repo: RepoSelector::Query("test".into()),
                    params: crate::issue_query::IssueQuery::default(),
                    page: 1,
                    count: 50,
                })
                .build(),
            Command::builder()
                .action(CommandAction::QueryIssueFetchByIds { repo: RepoSelector::Path(PathBuf::from("/repo")), ids: vec!["1".into()] })
                .build(),
            Command::builder()
                .action(CommandAction::QueryIssueOpenInBrowser { repo: RepoSelector::Path(PathBuf::from("/repo")), id: "42".into() })
                .build(),
        ];
        for cmd in cases {
            let desc = cmd.description();
            assert!(!desc.is_empty(), "empty description for {:?}", cmd);
        }
    }

    #[test]
    fn query_issues_roundtrip() {
        let cmd = CommandAction::QueryIssues {
            repo: RepoSelector::Query("test".into()),
            params: crate::issue_query::IssueQuery::default(),
            page: 1,
            count: 50,
        };
        assert_json_roundtrip(&cmd);
    }

    #[test]
    fn issue_page_value_roundtrip() {
        let val = CommandValue::IssuePage(crate::issue_query::IssueResultPage { items: vec![], total: Some(10), has_more: true });
        assert_json_roundtrip(&val);
    }

    #[test]
    fn resource_cursor_is_opaque_and_roundtrips_its_position() {
        let cursor = ResourceCursor::from_position("42", Some("observed-generation".to_string()));

        assert!(!cursor.to_string().contains("42"));
        assert_eq!(cursor.position().expect("decode cursor"), ("42".to_string(), Some("observed-generation".to_string())));
        assert_eq!(cursor.to_string().parse::<ResourceCursor>().expect("parse cursor"), cursor);
    }

    #[test]
    fn resource_read_envelope_uses_the_stable_script_shape() {
        let envelope = ResourceReadEnvelope {
            api_version: "flotilla.work/v1".into(),
            resource_kind: "Convoy".into(),
            plural: "convoys".into(),
            namespace: "flotilla".into(),
            cursor: ResourceCursor::from_position("1", None),
            records: vec![ResourceReadRecord {
                record_type: ResourceRecordType::Current,
                provenance: ResourceRecordProvenance::Local { node_id: crate::NodeId::new("feta") },
                object: Some(serde_json::json!({"metadata": {"name": "demo"}})),
            }],
        };

        let value = serde_json::to_value(&envelope).expect("serialize resource envelope");
        assert_eq!(value["apiVersion"], "flotilla.work/v1");
        assert_eq!(value["resourceKind"], "Convoy");
        assert!(value["cursor"].is_string());
        assert_eq!(value["records"][0]["type"], "CURRENT");
        assert_eq!(value["records"][0]["provenance"]["source"], "local");
        assert_json_roundtrip(&envelope);
    }
}
