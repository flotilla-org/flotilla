use std::cmp::Ordering;

use chrono::{DateTime, Utc};
use indexmap::IndexMap;
use rigging_alloc::held::HeapBytes;
use serde::{Deserialize, Serialize};

use crate::{qualified_path::QualifiedPath, EnvironmentId, HostName};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkout {
    pub branch: String,
    pub is_main: bool,
    pub trunk_ahead_behind: Option<AheadBehind>,
    pub remote_ahead_behind: Option<AheadBehind>,
    pub working_tree: Option<WorkingTreeStatus>,
    pub last_commit: Option<CommitInfo>,
    #[serde(default)]
    pub host_name: Option<HostName>,
    #[serde(default)]
    pub environment_id: Option<EnvironmentId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AheadBehind {
    pub ahead: i64,
    pub behind: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitInfo {
    pub short_sha: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkingTreeStatus {
    pub staged: usize,
    pub modified: usize,
    pub untracked: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
pub struct ChangeRequest {
    pub title: String,
    pub branch: String,
    pub status: ChangeRequestStatus,
    pub body: Option<String>,
    #[serde(default)]
    pub provider_name: String,
    #[serde(default)]
    pub provider_display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Describe, HeapBytes)]
pub enum ChangeRequestStatus {
    Open,
    #[shape(level = "neutral")]
    Draft,
    #[shape(level = "ok")]
    Merged,
    #[shape(level = "neutral")]
    Closed,
}

impl std::fmt::Display for ChangeRequestStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Open => write!(f, "open"),
            Self::Draft => write!(f, "draft"),
            Self::Merged => write!(f, "merged"),
            Self::Closed => write!(f, "closed"),
        }
    }
}

#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    flotilla_schema::Describe,
    flotilla_schema::Shaped,
    HeapBytes,
)]
pub struct IssueSource {
    #[shape(title = "Service")]
    pub service: String,
    #[shape(title = "Repository")]
    pub scope: String,
}

#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    flotilla_schema::Describe,
    flotilla_schema::Shaped,
    HeapBytes,
)]
pub struct IssueRef {
    pub source: IssueSource,
    #[shape(title = "Issue")]
    pub id: String,
}

impl IssueRef {
    /// Compare issue references for the default issue-panel order: newest ID
    /// first. Numeric IDs sort before opaque IDs; each bucket sorts descending
    /// numerically or lexically. The source is a deterministic tie-breaker.
    pub fn cmp_id_desc(&self, other: &Self) -> Ordering {
        let by_id = match (self.id.parse::<u64>(), other.id.parse::<u64>()) {
            (Ok(left), Ok(right)) => right.cmp(&left),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => other.id.cmp(&self.id),
        };
        by_id.then_with(|| self.source.cmp(&other.source))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, flotilla_schema::Shaped)]
#[serde(rename_all = "snake_case")]
#[derive(flotilla_schema::Describe, HeapBytes)]
pub enum IssueState {
    Open,
    #[shape(level = "neutral")]
    Closed,
}

#[derive(
    Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder, flotilla_schema::Describe, flotilla_schema::Shaped, HeapBytes,
)]
pub struct Issue {
    #[shape(role = "identity")]
    pub reference: IssueRef,
    #[shape(title = "Title", role = "caption")]
    pub title: String,
    #[shape(title = "Body")]
    pub body: Option<String>,
    #[shape(title = "State", role = "state")]
    pub state: IssueState,
    #[shape(child)]
    pub labels: Vec<String>,
    #[serde(default)]
    #[builder(default)]
    #[shape(child)]
    pub assignees: Vec<String>,
    /// When the external source last changed the issue.
    #[shape(title = "Updated")]
    pub as_of: DateTime<Utc>,
    /// When Flotilla observed this exact snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub provider_name: String,
    #[serde(default)]
    pub provider_display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, HeapBytes)]
pub struct IssueChangeset {
    pub updated: Vec<Issue>,
    pub closed: Vec<IssueRef>,
    /// Whether the provider had more changes than it returned. When true,
    /// the caller should discard this changeset and perform a full re-fetch
    /// instead of applying it incrementally. This differs from
    /// query result `has_more`, which signals additional pages to paginate.
    pub has_more: bool,
}

/// Which CLI tool / runtime is running the agent.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, HeapBytes)]
pub enum AgentHarness {
    ClaudeCode,
    Codex,
    Gemini,
    OpenCode,
}

/// Fine-grained agent lifecycle status, richer than cloud session status.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, HeapBytes)]
pub enum AgentStatus {
    Idle,
    Active,
    WaitingForInput,
    WaitingForPermission,
    Errored,
}

/// Where the agent lives — local CLI process or cloud-provisioned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AgentContext {
    Local {
        attachable_id: AttachableId,
    },
    Cloud {
        provider_name: String,
        session_id: String,
        #[serde(default)]
        branch: Option<String>,
        #[serde(default)]
        repo: Option<String>,
    },
}

/// A running coding agent — local CLI or cloud-provisioned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agent {
    pub harness: AgentHarness,
    pub status: AgentStatus,
    pub model: Option<String>,
    pub context: AgentContext,
    #[serde(default)]
    pub provider_name: String,
    #[serde(default)]
    pub provider_display_name: String,
    #[serde(default)]
    pub item_noun: String,
}

/// How a remote access point can be reached.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RemoteAccessType {
    Web,
    Ssh,
}

/// A remote access wrapper around an agent (e.g., Claude Code Web session).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteAccessPoint {
    pub provider_name: String,
    pub access_point_id: String,
    pub access_type: RemoteAccessType,
    pub url: Option<String>,
}

/// Normalized event types across all harnesses.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AgentEventType {
    Started,
    Ended,
    Active,
    /// Actual tool execution, distinct from a prompt submitted for a message reply.
    ToolActive,
    Idle,
    WaitingForPermission,
    /// An observed abort; legacy attention is unchanged.
    Interrupted,
    /// The event was informational and should not change agent status.
    NoChange,
}

impl AgentEventType {
    /// Returns the agent status this event implies, or None for NoChange.
    pub fn to_status(&self) -> Option<AgentStatus> {
        match self {
            AgentEventType::Started => Some(AgentStatus::Idle),
            AgentEventType::Ended => None, // caller should remove the entry
            AgentEventType::Active | AgentEventType::ToolActive => Some(AgentStatus::Active),
            AgentEventType::Idle => Some(AgentStatus::Idle),
            AgentEventType::WaitingForPermission => Some(AgentStatus::WaitingForPermission),
            AgentEventType::NoChange | AgentEventType::Interrupted => None,
        }
    }
}

/// A normalized agent hook event sent from the hook CLI to the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
pub struct AgentHookEvent {
    /// Which terminal this agent lives in (from env or allocated).
    pub attachable_id: AttachableId,
    /// Which harness produced this event.
    pub harness: AgentHarness,
    /// What happened.
    pub event_type: AgentEventType,
    /// Native hook event name, used as the cause of an activity change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_event: Option<String>,
    /// The agent's native session ID (if available).
    pub session_id: Option<String>,
    /// Model being used (if reported).
    pub model: Option<String>,
    /// Current working directory (if reported).
    pub cwd: Option<String>,
    /// Native transcript location, recorded without reading or copying the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_path: Option<String>,
    /// Distinguishes native lifecycle hooks from the one-roll notify decoder.
    #[serde(default)]
    #[builder(default)]
    pub native_codex_hook: bool,
    /// Control-plane identity injected into managed crew sessions. Legacy
    /// observer hooks omit it and continue through their old path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<AgentHookTerminalRef>,
    /// The harness's own notice that it stopped the turn on an error (#4906), verbatim: Claude
    /// Code's `StopFailure`, such as "You've hit your weekly limit · resets Dec 20, 6pm (UTC)".
    /// Absent on every other hook, and from an older hook client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_notice: Option<String>,
    /// The prompt submitted, verbatim (#5481): Codex's `UserPromptSubmit`. It tells which typed turns
    /// the agent took up, and is never stored. Absent on every other hook, and from an older hook client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// The last prompt of the turn the event is of (#6048), by the id the harness's transcript has it
    /// under: Claude Code's `prompt_id`. Never stored. Absent where the harness names none, and from an
    /// older hook client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_id: Option<String>,
    /// The usage windows the harness reported with this event (#5045), as it reported them:
    /// Claude Code's status line input carries them. Empty when it reported none, and from an
    /// older hook client.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    pub usage: Vec<UsageWindowReport>,
    /// The helper agent (subagent) the event is of (#6005): Claude Code's `agent_id`. Absent on the
    /// main agent's own hooks, and from an older hook client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper: Option<HelperAgent>,
    /// The tool call the event is about (#6005), where the harness names one. Never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call: Option<HookToolCall>,
    /// What still runs in the background as the main agent's turn ends (#6005), by id, helpers
    /// among them: Claude Code's `Stop`. Absent on every other hook, and where the harness does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Vec<String>>,
    /// What kind of run each of `background` is (#6114), in the harness's words: Claude Code's `shell`,
    /// `monitor` and `subagent`. Empty with no `background`, and from an older hook client.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[builder(default)]
    pub background_kinds: Vec<String>,
}

/// A helper agent an agent started, as its harness names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperAgent {
    pub id: String,
    /// What kind of agent it is, such as `general-purpose`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// A tool call as a hook tells of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookToolCall {
    /// A digest of the tool and its input: the hooks of one call share it.
    pub digest: String,
    /// What the call would do, in a line for a person. Present only on the hook that says its
    /// permission is asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<String>,
}

/// One usage window as a harness reported it (#5045): the vendor's own window name and figures,
/// never derived or merged with another window. A window the harness did not report has no
/// report: absent, not zero.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageWindowReport {
    /// Where the reading came from, such as `claude-code-status-line`.
    pub source: String,
    /// The vendor's name for the window, such as Claude's `five_hour` or `seven_day`, or Codex's
    /// `primary` or `secondary`.
    pub window: String,
    /// The vendor's id for the metered limit the window belongs to, when it names one: Codex's
    /// `limit_id`, such as `codex`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<String>,
    /// The window's length in minutes, when the vendor states it: Codex's `window_minutes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_minutes: Option<i64>,
    /// The model the vendor names the window for; absent when it names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The share of the window used, in percent, as the vendor wrote the number.
    pub used_percent: serde_json::Number,
    /// When the window resets, in Unix seconds, when the vendor states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentHookTerminalRef {
    pub namespace: String,
    pub session_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudAgentSession {
    pub title: String,
    pub status: SessionStatus,
    pub model: Option<String>,
    pub updated_at: Option<String>,
    #[serde(default)]
    pub provider_name: String,
    #[serde(default)]
    pub provider_display_name: String,
    /// Capitalized item noun for this provider (e.g. "Agent", "Task").
    /// Lives in the protocol (not derived in the TUI) because the TUI may
    /// receive snapshots from a remote daemon and needs display context.
    #[serde(default)]
    pub item_noun: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionStatus {
    Running,
    Idle,
    Archived,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, HeapBytes)]
#[serde(transparent)]
pub struct AttachableId(String);

impl AttachableId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for AttachableId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TerminalStatus {
    Running,
    Disconnected,
    Exited(i32),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub name: String,
}

/// Deliberate on-demand provider interchange for a single repository.
///
/// Commands use checkout/session lookup inputs; checkout observation projects this
/// data into resources consumed by the Aggregator. This is not a snapshot stream
/// or correlation pipeline. Providers and discovery retain their own interfaces.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ProviderData {
    pub checkouts: IndexMap<QualifiedPath, Checkout>,
    pub sessions: IndexMap<String, CloudAgentSession>,
}
