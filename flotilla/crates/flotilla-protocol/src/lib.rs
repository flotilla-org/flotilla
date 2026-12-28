pub mod dispatch;
pub use dispatch::{compare_dispatch_rows, DispatchScore, MissionAttributes, MissionFields, MissionWeight, Priority};
pub mod agent_choice;
pub mod arg;
pub mod call;
pub mod commands;
pub mod convoy_preview;
pub mod decisions;
pub mod delta;
pub mod environment;
pub mod framing;
mod host;
mod host_summary;
pub mod image_check;
pub mod issue_query;
pub mod leaf;
mod message_reference;
pub use message_reference::MessageReference;
mod lifecycle;
pub mod output;
pub mod path_context;
mod placement;
pub mod provider;
pub mod provider_data;
mod provisioning_target;
pub mod qualified_path;
pub mod query;
mod repository;
pub mod resource_ref;
pub mod result_set;
pub mod snapshot;
pub mod step;
pub mod subject;
pub mod versions;
pub mod view_address;

use std::fmt;

pub use environment::{
    EnvironmentExitCause, EnvironmentId, EnvironmentInfo, EnvironmentKind, EnvironmentMemoryLimits, EnvironmentRuntimeObservation,
    EnvironmentSpec, EnvironmentStatus, EnvironmentTermination, ImageId, ImageSource,
};
pub use host::{HostName, HostPath, RepoIdentity};
pub use host_summary::{
    DiscoveryFact, HostEnvironment, HostProviderStatus, HostSnapshot, HostSummary, NodeInfo, SystemInfo, ToolInventory,
    AGENT_ADAPTER_PROVIDER_CATEGORY, TERMINAL_POOL_PROVIDER_CATEGORY,
};
pub use leaf::{Leaf, LeafAddress, LeafFire, LeafKind, LeafOperator, LeafWaitFailure, WaitSubscriptionRequest};
pub use lifecycle::{LifecycleAuthority, LifecycleReading};
pub use path_context::{DaemonHostPath, ExecutionEnvironmentPath};
pub use placement::{
    CanonicalHostId, ConfiguredResourceLimits, FulfilmentAllocation, FulfilmentAllocationCandidate, PlacementDecision, PlacementRefusal,
    PlacementTargetHost, PlacementViableCandidate,
};
pub use provisioning_target::ProvisioningTarget;
pub use repository::{RepositoryKey, UNKNOWN_REPOSITORY_LABEL};
pub use step::{CheckoutIntent, Step, StepAction, StepOutcome};
pub use subject::{ReferenceContext, Relationship, RepositoryAlias, Subject, SubjectKind};
pub use view_address::ViewAddress;

/// Stable identity for a daemon node.
///
/// This names a home: the key for routing commands, replay cursors, and event
/// attribution. `HostName` remains only for display metadata and
/// legacy execution/path contexts that are not a home's identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(String);

impl NodeId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Stable reference to the human principal whose attention Flotilla may route.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, flotilla_schema::Describe)]
pub struct PrincipalRef {
    pub namespace: String,
    pub name: String,
}

impl PrincipalRef {
    pub const IMPLICIT_NAME: &'static str = "implicit";
    /// The person role a person sends as (#3938). With no person named for it in the charter, its
    /// sender is `principal:operator`: the role, not a person named "operator".
    pub const OPERATOR_ROLE: &'static str = "operator";

    pub fn implicit_for_namespace(namespace: impl Into<String>) -> Self {
        Self { namespace: namespace.into(), name: Self::IMPLICIT_NAME.to_string() }
    }
}

impl Default for PrincipalRef {
    fn default() -> Self {
        Self::implicit_for_namespace("flotilla")
    }
}

/// Auditable identity of a client that asked the daemon to mutate state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandCaller {
    pub principal_ref: PrincipalRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<CallerProcess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crew: Option<CallerCrew>,
    /// Another host's flotillad, arriving through this host's front door, acting for the person or
    /// crew named beside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<CallerHost>,
    /// The Tender instance a person of the fleet calls through, as the fleet's designation lists
    /// it for them: the principal is that person (#4981).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<CallerHost>,
    /// The session this host's daemon knows the caller by: an agent flotilla did not start, on a
    /// `flotilla mcp` connection (#5323). It may do what the principal may, and what it does is
    /// recorded as the session ([`Self::recorded`]). A crew has none here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<StartedBy>,
}

impl CommandCaller {
    /// Whom what this caller does is recorded as: its session, by address, when it has one, else
    /// its principal.
    pub fn recorded(&self) -> PrincipalRef {
        match &self.session {
            Some(session) => PrincipalRef { namespace: self.principal_ref.namespace.clone(), name: session.session.clone() },
            None => self.principal_ref.clone(),
        }
    }
}

/// The thread and tool call that started a convoy or a session (#4959), as the resource API and
/// commands carry it: the harness thread that asked (its `StreamKey`'s harness and thread id), the
/// tool call within it when one asked, and the starter's AgentSession address. The engine stores
/// the same shape on Convoy and AgentSession.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StartedBy {
    pub harness: String,
    pub thread: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<String>,
    /// The starter's AgentSession address.
    pub session: String,
}

/// The calling host, or the instance a person calls through, as this host's Tender names the
/// instance a connection came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallerHost {
    /// The name this host's Trusted Group gives that instance.
    pub name: String,
    /// The instance's fingerprint.
    pub instance: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct CallerProcess {
    pub pid: u32,
    pub uid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct CallerCrew {
    pub namespace: String,
    pub convoy: String,
    pub vessel: String,
    pub role: String,
    pub crew_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_session: Option<String>,
    /// What this crew records as a starter (#4959), as the host the crew called read it from the
    /// crew's AgentSession. Only a host forwarding a call on the crew's behalf carries it, since
    /// the home it calls does not hold the crew's session. Any other caller's is never read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_by: Option<crate::StartedBy>,
}

impl fmt::Display for CommandCaller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(via) = &self.via {
            write!(f, "{} via {}", self.principal_ref.name, via.name)?;
            return match &self.host {
                Some(host) => write!(f, " from host:{}", host.name),
                None => Ok(()),
            };
        }
        if let Some(host) = &self.host {
            return write!(f, "host:{}", host.name);
        }
        if let Some(crew) = &self.crew {
            return write!(f, "crew:{}/{}/{}/{}#{}", crew.namespace, crew.convoy, crew.vessel, crew.role, crew.crew_id);
        }
        if let Some(session) = &self.session {
            return f.write_str(&session.session);
        }
        if let Some(process) = &self.process {
            return write!(f, "{} (uid={}, pid={})", self.principal_ref.name, process.uid, process.pid);
        }
        write!(f, "{}/{}", self.principal_ref.namespace, self.principal_ref.name)
    }
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use serde::{de::DeserializeOwned, Serialize};

    /// Assert JSON roundtrip via re-serialization (for types without PartialEq).
    pub fn assert_json_roundtrip<T: Serialize + DeserializeOwned + std::fmt::Debug>(value: &T) {
        let json = serde_json::to_string(value).expect("serialize");
        let decoded: T = serde_json::from_str(&json).expect("deserialize");
        let json2 = serde_json::to_string(&decoded).expect("re-serialize");
        assert_eq!(json2, json, "JSON roundtrip mismatch");
    }

    /// Assert JSON roundtrip via PartialEq (for types that derive it).
    pub fn assert_roundtrip<T: Serialize + DeserializeOwned + std::fmt::Debug + PartialEq>(value: &T) {
        let json = serde_json::to_string(value).expect("serialize");
        let decoded: T = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded, *value);
    }
}

pub use commands::{
    AgentOverride, AttachBinding, CheckoutSelector, CheckoutStatus, CheckoutTarget, CliListKind, CliListResponse, CliListRow, Command,
    CommandAction, CommandValue, ConvoyAutoAttach, ConvoyContinuation, ConvoyExplanation, ConvoyNaming, ConvoyStartIntent,
    CrewSupervisionAction, DispatchPromiseRequest, EvidenceFreshness, ExplainedAccessDelivery, ExplainedAccountBinding,
    ExplainedAccountProvision, ExplainedArtifact, ExplainedChangeRequest, ExplainedCheckout, ExplainedClone, ExplainedCondition,
    ExplainedCrewDelivery, ExplainedDecisionLedger, ExplainedDecisions, ExplainedDeliveredNeed, ExplainedDeliveryRetry, ExplainedFeature,
    ExplainedHold, ExplainedLaunch, ExplainedLeafFiring, ExplainedSettlement, ExplainedSubscription, ExplainedTerminalCondition,
    ExplainedUnclaimedWork, ExplainedUnfollowedChangeRequest, ExplainedUnmetExpectation, IssueSelector, ManifestResolution, PromiseOwner,
    RepoSelector, ResourceCursor, ResourceJsonResponse, ResourceReadEnvelope, ResourceReadRecord, ResourceRecordProvenance,
    ResourceRecordType, SessionLogListing, SessionLogPage, SessionLogPart, SessionLogUnsaved, StallProposedDisposition, StallReason,
    StepStatus, TurnDeliveryRung,
};
pub use convoy_preview::{
    ConvoyPreview, PreviewClash, PreviewField, PreviewOdds, PreviewOption, PreviewRefusal, PreviewSource, SourceKind,
};
pub use delta::{Branch, BranchStatus, Change, DeltaEntry, EntryOp};
pub use provider_data::{
    Agent, AgentContext, AgentEventType, AgentHarness, AgentHookEvent, AgentHookTerminalRef, AgentStatus, AheadBehind, AttachableId,
    ChangeRequest, ChangeRequestStatus, Checkout, CloudAgentSession, CommitInfo, DispatchIssueFacts, Issue, IssueChangeset, IssueRef,
    IssueSource, IssueState, ProviderData, RemoteAccessPoint, RemoteAccessType, SessionStatus, TerminalStatus, UsageWindowReport,
    WorkingTreeStatus, Workspace,
};
pub use query::{
    BlobSyncStatus, ChangeStreamStatus, CredentialAttention, CredentialAttentionSeverity, CrewAttention, CrewCommandContext,
    CrewListMember, CrewListResponse, CrewProject, CrewProjectRepository, CrewStallRow, CrewStallsResponse, DeclarationAttentionKind,
    DeclarationAttentionRow, DiscoveryEntry, DispatchBoardDependency, DispatchBoardIssue, DispatchBoardPullRequest,
    DispatchBoardRepository, DispatchBoardResponse, DispatchQueueResponse, DispatchQueueRow, DispatchReadinessGap, DispatchReadyKey,
    FleetHealthResponse, FleetHostRow, FleetHostStaleness, FleetListResponse, FleetListRow, FleetObservationAgreement, FleetReplicaStatus,
    FleetStaleness, FleetSurfaceCounts, FulfilmentHarness, FulfilmentListResponse, FulfilmentModel, FulfilmentRow, HostListEntry,
    HostListResponse, HostProvidersResponse, HostStatusResponse, PersonInboxItem, PersonInboxResponse, ProjectListEntry,
    ProjectListRepository, ProjectListResponse, ProjectRepositoryRole, ProviderHealthMap, ProviderInfo, RepoProvidersResponse, RepoSummary,
    SleepInhibitionHealth, StallRung, StatusResponse, UnmetRequirementInfo,
};
pub use repository::{RepositoryRelation, RepositoryUpstream};
pub use resource_ref::ResourceRef;
pub use result_set::{
    AgentActivity, AgentSessionEnd, AgentSessionReading, AwarenessCounts, AwarenessEntry, AwarenessFamily, AwarenessFamilySummary,
    AwarenessGrouping, AwarenessKind, AwarenessLimit, AwarenessLink, AwarenessNode, AwarenessPhase, AwarenessState, CheckoutRow,
    ConvoyChangeRequest, ConvoyPhase, ConvoyRow, CrewMemberSummary, DemandBackedMetadata, IndependentRow, IssueRow, ProjectRepositoriesRow,
    ProjectRepositoryMembership, QueryChanges, QueryId, QueryScope, ResultDelta, ResultSet, ResultSetCondition, ResultSetState, Rows,
    Salience, SessionPhase, StandingRoleHold, StandingRoleRow, VesselRow, WorkPhase,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectionRole {
    Client,
}

/// Attention identity declared by a client surface when it connects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceDeclaration {
    pub principal_ref: PrincipalRef,
}

impl SurfaceDeclaration {
    pub fn focal_for_namespace(namespace: impl Into<String>) -> Self {
        Self { principal_ref: PrincipalRef::implicit_for_namespace(namespace) }
    }
}

pub use snapshot::{CategoryLabels, ProviderError, RepoInfo, RepoKey, RepoLabels};

const BUILD_ID_SEPARATOR: &str = "\u{1f}flotilla-build:";

/// Add this binary's diagnostic build identity to a Hello display name.
pub fn hello_display_name(label: &str, build_id: &str) -> String {
    format!("{label}{BUILD_ID_SEPARATOR}{build_id}")
}

/// The diagnostic build identity a Hello display name carries, if any.
pub fn hello_build_id(display_name: &str) -> Option<&str> {
    display_name.rsplit_once(BUILD_ID_SEPARATOR).map(|(_, build_id)| build_id).filter(|build_id| !build_id.is_empty())
}

/// Key for identifying an event stream in replay cursors.
/// Each stream has its own independent sequence counter.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum StreamKey {
    #[serde(rename = "repo")]
    Repo { identity: RepoIdentity },
    #[serde(rename = "host")]
    Host { environment_id: EnvironmentId },
    #[serde(rename = "query")]
    Query { query: QueryId },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayCursor {
    pub stream: StreamKey,
    pub seq: u64,
}

/// Per-query resume point for [`Request::SubscribeQueries`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryCursor {
    pub query: QueryId,
    /// Last result-set seq the client has applied; `None` requests a full
    /// [`ResultSet`] unconditionally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
}

/// Typed client-to-daemon RPC requests.
///
/// On the wire, the tagged enum payload is encoded under `params`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "params", rename_all = "snake_case")]
pub enum Request {
    /// Ask this daemon process to finish active work and exit cleanly.
    Shutdown,
    ListRepos,
    ArtifactPut {
        kind: String,
        subject: String,
        summary: std::collections::BTreeMap<String, serde_json::Value>,
        media_type: String,
        source_path: std::path::PathBuf,
    },
    ArtifactGet {
        reference: String,
        destination_path: std::path::PathBuf,
    },
    ArtifactList {
        convoy: Option<String>,
        kind: Option<String>,
        subject: Option<String>,
    },
    /// Read one archived engine resource from its bundle in the object store (#3939): `kind` by
    /// name or code, `home` defaulting to the serving daemon's.
    ArchiveRead {
        kind: String,
        name: String,
        home: Option<String>,
    },
    Execute {
        command: Command,
        /// The caller's stable key for this request, kept across its retries. A retry with the
        /// same key, from the same caller, follows the first execution rather than repeating it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_key: Option<String>,
        /// The caller's trace, which the command's work at this daemon continues.
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        trace_context: std::collections::BTreeMap<String, String>,
    },
    Cancel {
        command_id: u64,
    },
    Refresh {
        repo: std::path::PathBuf,
    },
    AddRepo {
        path: std::path::PathBuf,
    },
    RemoveRepo {
        path: std::path::PathBuf,
    },
    ReplaySince {
        last_seen: Vec<ReplayCursor>,
    },
    /// Subscribe this connection to the given named queries, replacing any
    /// previous subscription set. For each query whose cursor is absent or
    /// stale the daemon emits a full [`ResultSet`]; thereafter the connection
    /// receives that query's events. Unsubscribed queries are not delivered.
    SubscribeQueries {
        queries: Vec<QueryCursor>,
    },
    /// Replay only these already-subscribed queries without replacing interest.
    RecoverQueries {
        queries: Vec<QueryCursor>,
    },
    /// Extend a live demand-backed result-set window. The appended rows are
    /// delivered as ordinary `ResultDelta` events.
    FetchMore {
        query: QueryId,
    },
    /// Register an ephemeral, connection-owned OR-set of condition leaves.
    SubscribeWait {
        subscription: WaitSubscriptionRequest,
    },
    GetStatus,
    AgentHook {
        event: AgentHookEvent,
    },
}

/// Typed daemon RPC success payloads.
///
/// On the wire, the tagged enum payload is encoded under `data`.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Response {
    Shutdown,
    ListRepos(Vec<RepoInfo>),
    ArtifactPut {
        address: String,
        digest: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view_url: Option<String>,
    },
    ArtifactGet {
        size: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view_url: Option<String>,
    },
    ArtifactList {
        items: Vec<serde_json::Value>,
    },
    ArchiveRead {
        resource: serde_json::Value,
    },
    Execute {
        command_id: u64,
    },
    Cancel,
    Refresh,
    AddRepo,
    RemoveRepo,
    ReplaySince(Vec<DaemonEvent>),
    /// Replay events for the newly subscribed queries: a full [`ResultSet`]
    /// per query whose cursor was absent or stale.
    SubscribeQueries(Vec<DaemonEvent>),
    RecoverQueries(Vec<DaemonEvent>),
    FetchMore,
    WaitSubscribed {
        subscription_id: uuid::Uuid,
    },
    GetStatus(StatusResponse),
    AgentHook,
    QueryResult {
        command_id: u64,
        value: commands::CommandValue,
    },
}

/// Stable error semantics shared by framed dispatch and surface adapters.
/// This is a wire type, not a stored resource shape (ADR 0047).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatcherErrorClass {
    InvalidInput,
    Forbidden,
    Missing,
    Conflict,
    DaemonFault,
}

/// A user-facing message and its independently assigned error class.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatcherError {
    pub class: DispatcherErrorClass,
    pub message: String,
}

impl DispatcherError {
    pub fn new(class: DispatcherErrorClass, message: impl Into<String>) -> Self {
        Self { class, message: message.into() }
    }
}

impl std::fmt::Display for DispatcherError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DispatcherError {}

// Unclassified infrastructure/provider errors fail closed. Never inspect prose:
// providers and caller-supplied paths can contain arbitrary status-like text.
impl From<String> for DispatcherError {
    fn from(message: String) -> Self {
        Self::new(DispatcherErrorClass::DaemonFault, message)
    }
}

impl From<DispatcherError> for String {
    fn from(error: DispatcherError) -> Self {
        error.message
    }
}

impl From<&str> for DispatcherError {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ResponseResult {
    Ok { response: Box<Response> },
    Err { class: DispatcherErrorClass, message: String },
}

/// Crew identity variables a client may claim in-band ([`Message::Hello`]).
pub const CREW_CLAIM_VARIABLES: [&str; 6] =
    ["FLOTILLA_NAMESPACE", "FLOTILLA_CONVOY", "FLOTILLA_VESSEL", "FLOTILLA_CREW_ROLE", "FLOTILLA_CREW_ID", "FLOTILLA_TERMINAL_SESSION"];

/// The HTTP header in which a crew's client states its claims in-band (#4967), as a framed
/// client's Hello does: a JSON object of [`CREW_CLAIM_VARIABLES`] to values. On a forwarded
/// environment socket the peer process is not the crew's, so these claims alone narrow the crews
/// placed in the environment to the caller; on a mounted one they must agree with the peer's.
pub const CREW_CLAIMS_HEADER: &str = "flotilla-crew-claims";

/// The path an agent's MCP server holds a stream open on while it runs, so that the daemon knows
/// the agent by a session (#5323): `POST` a [`SessionOpen`], answered with one line, a
/// [`SessionOpened`], and then nothing until either side closes. The session is connected while
/// the stream is open.
pub const SESSION_STREAM_PATH: &str = "/v1/session";

/// The HTTP header in which an artifact's content answers where a browser views it, when it has
/// such a place.
pub const ARTIFACT_VIEW_HEADER: &str = "flotilla-artifact-view-url";

/// The HTTP header in which a call on another connection names the caller's own session: a
/// [`SessionCall`], as JSON.
pub const SESSION_HEADER: &str = "flotilla-session";

/// The session a call is made as.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCall {
    /// The address its open stream was answered with.
    pub session: String,
    /// The harness's thread that makes the call, by which its session logs are kept: the
    /// conversation's own, or one of its subagents'.
    pub thread: String,
}

/// Who is on an MCP connection, as its server says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionOpen {
    /// The harness, as session logs name it: `claude-code` or `codex`.
    pub harness: String,
    /// The harness's own id for the conversation, which finds its session again.
    pub conversation: String,
    /// The name of the person it says it works for (`flotilla mcp --for`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_behalf_of: Option<String>,
}

/// What a session stream is answered with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionOpened {
    /// The session's address. None for a crew, which has its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// The crew claims present in an environment, keeping only nonempty identity variables.
pub fn crew_claims_from(lookup: impl Fn(&str) -> Option<String>) -> std::collections::BTreeMap<String, String> {
    CREW_CLAIM_VARIABLES
        .into_iter()
        .filter_map(|key| lookup(key).filter(|value| !value.is_empty()).map(|value| (key.to_string(), value)))
        .collect()
}

/// Top-level message envelope for the JSON protocol.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Message {
    #[serde(rename = "request")]
    Request { id: u64, request: Request },
    #[serde(rename = "response")]
    Response { id: u64, response: Box<ResponseResult> },
    #[serde(rename = "event")]
    Event { event: Box<DaemonEvent> },
    #[serde(rename = "hello")]
    Hello {
        /// The newest version this side speaks of the socket's interface ([`versions::Interface`]).
        protocol_version: u32,
        /// The oldest version this side speaks of it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        oldest_version: Option<u32>,
        node_id: NodeId,
        display_name: String,
        #[serde(default = "uuid::Uuid::nil")]
        session_id: uuid::Uuid,
        #[serde(default)]
        connection_role: Option<ConnectionRole>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        surface: Option<SurfaceDeclaration>,
        /// A crew client's own `FLOTILLA_*` identity variables, carried in-band
        /// because a forwarded environment socket's kernel peer is the
        /// controller's ssh client, not the crew. They only narrow among crews
        /// already placed in the socket's Environment; other sockets ignore them.
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        crew_claims: std::collections::BTreeMap<String, String>,
    },
}

impl Message {
    /// Build a success response.
    pub fn ok_response(id: u64, response: Response) -> Self {
        Message::Response { id, response: Box::new(ResponseResult::Ok { response: Box::new(response) }) }
    }

    /// Build an error response.
    pub fn error_response(id: u64, error: impl Into<DispatcherError>) -> Self {
        let DispatcherError { class, message } = error.into();
        Message::Response { id, response: Box::new(ResponseResult::Err { class, message }) }
    }
}

/// Where a command ran: its host, and, for a command sent to the home of the record it is about,
/// that record (`Project wheelhouse`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RanAt {
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_of: Option<String>,
}

/// Events pushed from daemon to subscribed clients.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
#[serde(tag = "kind")]
pub enum DaemonEvent {
    /// Provider delta retained for convoy change-request refresh.
    #[serde(rename = "repo_delta")]
    RepoDelta(Box<RepoDelta>),
    /// A local provider refresh cycle completed for a repo. This is distinct
    /// from snapshot/delta publication, which can also be caused by replay.
    #[serde(rename = "repo_refresh_completed")]
    RepoRefreshCompleted {
        repo_identity: RepoIdentity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<std::path::PathBuf>,
    },
    #[serde(rename = "repo_tracked")]
    RepoTracked(Box<RepoInfo>),
    #[serde(rename = "repo_untracked")]
    RepoUntracked {
        repo_identity: RepoIdentity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<std::path::PathBuf>,
    },
    #[serde(rename = "command_started")]
    CommandStarted {
        command_id: u64,
        node_id: NodeId,
        repo_identity: RepoIdentity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<std::path::PathBuf>,
        description: String,
    },
    #[serde(rename = "command_finished")]
    CommandFinished {
        command_id: u64,
        node_id: NodeId,
        repo_identity: RepoIdentity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<std::path::PathBuf>,
        result: commands::CommandValue,
        /// The host the command ran at, when the daemon reporting it knows.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ran_at: Option<RanAt>,
    },
    #[serde(rename = "command_step_update")]
    CommandStepUpdate {
        command_id: u64,
        node_id: NodeId,
        repo_identity: RepoIdentity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<std::path::PathBuf>,
        step_index: usize,
        step_count: usize,
        description: String,
        status: commands::StepStatus,
    },
    /// Full node snapshot — sent on initial connect/replay and when
    /// a node's summary or link changes.
    #[serde(rename = "host_snapshot")]
    HostSnapshot(Box<HostSnapshot>),
    /// Node stream tombstone — sent when a previously visible node disappears.
    #[serde(rename = "host_removed")]
    HostRemoved { environment_id: EnvironmentId, seq: u64 },
    /// Full result set for a subscribed named query — sent on subscribe and
    /// after seq gaps.
    #[serde(rename = "result_set")]
    ResultSet(Box<ResultSet>),
    /// Incremental result-set update for a subscribed named query.
    #[serde(rename = "result_delta")]
    ResultDelta(Box<ResultDelta>),
    /// One leaf in a connection-owned wait subscription evaluated true.
    #[serde(rename = "leaf_fired")]
    LeafFired(LeafFire),
    /// A connection-owned wait subscription failed, and why.
    #[serde(rename = "leaf_wait_failed")]
    LeafWaitFailed(LeafWaitFailure),
}

/// A delta update for the provider snapshot consumed by convoy refresh.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoDelta {
    pub seq: u64,
    pub prev_seq: u64,
    pub repo_identity: RepoIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<std::path::PathBuf>,
    pub changes: Vec<Change>,
}

#[cfg(test)]
#[path = "lib/tests.rs"]
mod tests;

pub use query::ForgeBudgetRow;

/// Self-describing tables, shared by the HTTP and surface carriers.
pub mod table;

/// The verb route's request and per-subject outcomes (#4197).
pub mod verbs;
