//! Flotilla's view of drydock's provider API: the operations this adapter
//! calls, and their wire shapes as far as it reads them, serialized as
//! drydock serializes them. The composition root supplies the implementation.
use std::{collections::BTreeMap, net::SocketAddr};

use async_trait::async_trait;
use futures::stream::BoxStream;
use serde::{Deserialize, Serialize};

pub use crate::platform::Platform;

pub type ApiResult<T> = Result<T, ApiError>;
pub type ObservationStream = BoxStream<'static, ApiResult<ObserveRecord>>;
pub use rigging_stream::ByteStream;

#[async_trait]
pub trait ProviderApi: Send + Sync {
    async fn hello(&self) -> ApiResult<Hello>;
    /// The instances it serves.
    async fn providers(&self) -> ApiResult<Vec<Instance>>;
    async fn provider(&self, provider: &str) -> ApiResult<ProviderDeclaration>;
    async fn prepare(&self, provider: &str, request: &PrepareRequest) -> ApiResult<Prepared>;
    async fn provision(&self, provider: &str, request: &ProvisionRequest) -> Result<Provisioned, ProvisionError>;
    /// Whether a provision asking for this would be taken now; nothing is made or held. Not found at
    /// a drydockd older than the question.
    async fn can_take(&self, _provider: &str, _request: &CanTakeRequest) -> ApiResult<CanTake> {
        Err(ApiError::not_found("unknown route"))
    }
    async fn list(&self, provider: &str) -> ApiResult<Vec<Environment>>;
    async fn inspect(&self, provider: &str, id: &str) -> ApiResult<Environment>;
    async fn destroy(&self, provider: &str, id: &str) -> ApiResult<()>;
    /// Every provider's events after `since`, starting with a snapshot.
    async fn observe(&self, since: Option<&str>) -> ApiResult<ObservationStream>;
    /// A record each time room may have opened on a machine. A host that
    /// reports none answers that it has no such route.
    async fn room(&self) -> ApiResult<BoxStream<'static, ApiResult<RoomFreed>>> {
        Err(ApiError::not_found("unknown route"))
    }
    async fn put_inward(&self, provider: &str, id: &str, name: &str, request: &InwardRequest) -> ApiResult<Inward>;
    async fn inward(&self, provider: &str, id: &str, name: &str) -> ApiResult<Inward>;
    async fn put_outward(&self, provider: &str, id: &str, name: &str, request: &OutwardRequest) -> ApiResult<Outward>;
    async fn outward(&self, provider: &str, id: &str, name: &str) -> ApiResult<Outward>;
    /// How drydock reaches the vessel, by kind alone.
    async fn reach_kind(&self, provider: &str, id: &str) -> ApiResult<ReachKind>;
    /// A connection to the vessel's agent that drydock's host carries (a relay reach).
    async fn relay(&self, provider: &str, id: &str) -> ApiResult<ByteStream>;
    /// Suspend the vessel; drydockd answers once the vendor has stopped it.
    async fn suspend(&self, _provider: &str, _id: &str) -> ApiResult<ResumeToken> {
        Err(ApiError::not_found("unknown route"))
    }
    /// Resume a suspended vessel; drydockd answers once the vendor runs it again.
    async fn resume(&self, _provider: &str, _id: &str, _token: &ResumeToken) -> ApiResult<()> {
        Err(ApiError::not_found("unknown route"))
    }
    /// Capture the vessel's egress to a proxy on drydock's machine.
    async fn put_egress(&self, _provider: &str, _id: &str, _request: &EgressCaptureRequest) -> ApiResult<EgressCapture> {
        Err(ApiError::not_found("unknown route"))
    }
}

/// A failed call. The text is drydock's own: a provider's explanation is
/// masked for credentials before it leaves the host.
#[derive(Debug, Clone, PartialEq)]
pub enum ApiError {
    /// The host answered with a protocol error.
    Protocol { kind: ProtocolErrorKind, reason: String, description: String },
    /// The host is not ready, for drydock's reason.
    NotReady(String),
    /// The host did not become ready in time; drydock's last readiness.
    ReadinessTimeout(String),
    /// No answer came: the wait for it ended, or the connection did. What was asked may have
    /// been done.
    Unanswered(String),
    /// The answer was not the API's, or the request could not be sent as asked.
    Other(String),
}
/// The protocol errors this adapter tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolErrorKind {
    NotFound,
    Refused,
    /// The host or its vendor cannot serve the request now, or did not finish it in its time.
    Unavailable,
    /// What was asked for is held by others now.
    QuotaExhausted,
    Other,
}
impl ApiError {
    /// A protocol error described as drydock describes one of its `class`.
    pub fn protocol(kind: ProtocolErrorKind, class: &str, reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self::Protocol { kind, description: format!("{class}: {reason}"), reason }
    }
    pub fn not_found(reason: impl Into<String>) -> Self {
        Self::protocol(ProtocolErrorKind::NotFound, "not_found", reason)
    }
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Protocol { kind: ProtocolErrorKind::NotFound, .. })
    }
}
impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Protocol { description, .. } => write!(f, "drydock provider {description}"),
            Self::NotReady(reason) => write!(f, "drydock provider not ready: {reason}"),
            Self::ReadinessTimeout(reason) => write!(f, "drydock provider readiness timed out: {reason}"),
            Self::Unanswered(reason) => write!(f, "drydock gave no answer: {reason}"),
            Self::Other(description) => f.write_str(description),
        }
    }
}

/// A failed provision: the error, and what it left at the vendor.
#[derive(Debug, Clone, PartialEq)]
pub struct ProvisionError {
    pub error: ApiError,
    pub left: Left,
}
/// A failure before the vendor was asked to create anything.
impl From<ApiError> for ProvisionError {
    fn from(error: ApiError) -> Self {
        Self { error, left: Left::None }
    }
}
impl std::fmt::Display for ProvisionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.error, self.left)
    }
}
/// What a failed provision left at the vendor, as drydock reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Left {
    /// The vendor made this environment before a later step failed.
    Made { provider: String, id: String },
    /// A carry started this service in its parent environment.
    Service(Box<LeftService>),
    /// The vendor made nothing.
    None,
    /// Whether the vendor made anything cannot be known.
    Unknown,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftService {
    pub provider: String,
    pub id: String,
    pub name: String,
}
/// What a failure's text adds after the error, as drydock words it: nothing
/// when nothing was left.
impl std::fmt::Display for Left {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Made { provider, id } => write!(f, "; left environment {id} of provider {provider}"),
            Self::Service(s) => write!(f, "; left service {} running in environment {} of provider {}", s.name, s.id, s.provider),
            Self::None => Ok(()),
            Self::Unknown => write!(f, "; whether the vendor made an environment is unknown"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hello {
    /// Whether the host speaks this build's protocol version.
    pub compatible: bool,
    pub host_version: String,
    pub loadable_modules: Vec<LoadableModule>,
    /// Whether its event stream tells of a change in what an instance declares.
    pub tells_declarations: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadableModule {
    pub name: String,
    pub version: String,
}

/// An instance a drydockd serves, and the module that serves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    pub name: String,
    pub module: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderDeclaration {
    pub module: String,
    pub capabilities: Capabilities,
    pub readiness: Readiness,
    /// The flotilla host name of the machine `host_path` storage names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_host: Option<String>,
    /// The devices of its machine the instance lends.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<OfferedDevice>,
    /// How the instance holds an amount asked of a device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_choices: Option<DeviceChoices>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferedDevice {
    pub name: String,
    /// Absent until a vessel given the device has read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
}
/// The choices in force on the instance, as far as this adapter reads them. An older drydockd
/// leaves out one that is not set, and refuses an amount there.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeviceChoices {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<HoldChoice>,
    /// Read only as stated or not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overcommit: Option<serde_json::Value>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HoldChoice {
    pub default: Hold,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hold {
    /// The vessel can use no more than it asked for.
    Limit,
    #[serde(other)]
    Other,
}
/// A device a vessel is to be given: some of its memory, or the whole device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRequest {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Capabilities {
    pub workspace_root: String,
    pub fallback_runner: bool,
    /// The vessels share the host's filesystem (drydock's `local` module).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub host_filesystem: bool,
    /// The kinds of storage a provision may mount.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub storage: Vec<StorageDeclaration>,
    /// Whether the engine maps the guest's users to others on its machine; absent where it does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaps_users: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress: Option<EgressCapability>,
    #[serde(default)]
    pub suspend_resume: bool,
    /// Whether a suspend keeps the vessel's processes and memory; absent where the module does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suspend_preserves_memory: Option<bool>,
    #[serde(default)]
    pub semantics: Semantics,
}
/// What the module's operations guarantee, as far as this adapter reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Semantics {
    /// The resume token is the environment's id, and resume ignores it.
    #[serde(default)]
    pub token_is_id: bool,
}
/// What resumes a suspended vessel. A secret: it never reaches a `Debug` rendering or the store.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeToken {
    pub token: String,
}
impl std::fmt::Debug for ResumeToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResumeToken").finish_non_exhaustive()
    }
}
/// How a guest's traffic can leave, as far as this adapter reads it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EgressCapability {
    pub routes: Vec<EgressRoute>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EgressRoute {
    /// Drydock can capture the vessel's egress to a caller's proxy.
    TransparentProxy,
    #[serde(other)]
    Other,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageDeclaration {
    pub kind: StorageKind,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageKind {
    HostPath,
    #[serde(other)]
    Other,
}
/// Storage that already exists, at a guest path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mount {
    pub storage: Storage,
    pub target: String,
    #[serde(default)]
    pub read_only: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Storage {
    /// A path on the provider's `storage_host`.
    HostPath { path: String },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Readiness {
    Ready,
    MissingTool { reason: String },
    MissingCredential { reason: String },
    VersionMismatch { reason: String },
    Unknown { reason: String },
    ParentNotReady { parent: String, reason: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Size {
    pub cpus: f64,
    pub memory_bytes: u64,
    /// In a request, absent asks for no disk; in a grant, absent is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_bytes: Option<u64>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageRouteKind {
    ProviderPush,
    RegistryPull,
    RemoteBuild,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrepareRequest {
    pub size: Size,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<ImageRouteKind>,
    /// Pull access to `image_digest`'s registry, which drydock sends nowhere else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_pull: Option<RegistryCredential>,
    pub image_digest: String,
    pub tools_digest: String,
}
/// Pull access to one registry. Its secret never reaches a `Debug` rendering.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct RegistryCredential {
    pub username: String,
    pub secret: String,
}
impl std::fmt::Debug for RegistryCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegistryCredential").field("username", &self.username).finish_non_exhaustive()
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prepared {
    pub provider: String,
    pub id: String,
    pub platform: Platform,
    pub image_digest: String,
    pub tools_digest: String,
    /// The user the image declares, which drydock learns at a prepare and reads back at the
    /// provision; absent where its module did not learn it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_user: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum EgressRequest {
    Open,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProvisionRequest {
    pub label: String,
    pub prepared: Prepared,
    pub size: Size,
    pub egress: EgressRequest,
    /// A key for the vessel; without one drydock makes and holds the vessel's key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mounts: Vec<Mount>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceRequest>,
}
/// What a provision would ask for, as far as drydockd weighs it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanTakeRequest {
    pub size: Size,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceRequest>,
    /// Vessels to come on the same instance, for which there must be room as well.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub beside: Vec<Beside>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Beside {
    pub size: Size,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceRequest>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Yes,
    No,
    Unknown,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanTake {
    pub answer: Answer,
    /// Why, unless it is yes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// A no that no environment's end would change.
    #[serde(default)]
    pub lasting: bool,
}
/// A provision's environment: created by it, or one its label already named.
#[derive(Debug, Clone, PartialEq)]
pub enum Provisioned {
    Created(Environment),
    Existing(Environment),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Environment {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub provider: String,
    pub state: Observation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
    /// What the engine reports mounted; absent where it cannot observe mounts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mounts: Option<Vec<Mounted>>,
    /// The user the environment's image declares, as the image writes it. Empty where it
    /// declares none; absent where drydock's module does not report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_user: Option<String>,
    /// What the engine reports of its resources, on an inspect; absent where it reports none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<Resources>,
    /// When it came to its state, as its engine states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
}
/// What an engine reports of one environment's resources, each absent when it does not state it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resources {
    /// Memory in use now, its page cache included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_limit_bytes: Option<u64>,
    /// Swap it may use beside its memory limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_limit_bytes: Option<u64>,
    /// Its CPU weight, as Docker's CPU shares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_shares: Option<u64>,
    /// Whether a process of it was killed for memory since it last started; it may run on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_of_memory: Option<bool>,
    /// Its main process's exit code, once it has exited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    /// The words of its machine's journal that systemd-oomd killed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oomd_kill: Option<String>,
}
/// A mount as the engine reports it, as far as this adapter reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mounted {
    pub target: String,
    /// The storage's owner, as the guest sees it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<flotilla_resources::EnvironmentUser>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Observation {
    Running,
    // Drydock states a cause only where its vendor does.
    Stopped {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<StopCause>,
    },
    Gone {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<GoneCause>,
    },
    Transitioning {},
    Unknown {
        reason: UnknownReason,
    },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopCause {
    SuspendedByRequest,
    PausedByProvider,
    GuestHalted,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GoneCause {
    LifetimeCapReached,
    EvictedByProvider,
    HostOutOfMemory,
    VmmExited {
        code: i32,
    },
    GuestPoweredOff,
    DestroyedAtProvider,
    MissingOnList,
    DestroyedByRequest,
    /// The parent environment this environment's instance was carried into went.
    ParentGone {
        provider: String,
        environment: String,
    },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownReason {
    ProviderStateUnknown,
    HostUnreachable,
    ProviderApiError,
    GuestUnresponsive,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ObserveRecord {
    Event {
        event: Event,
    },
    Snapshot {
        cursor: String,
        environments: Vec<Environment>,
        /// Providers whose environments the snapshot could not list, with why.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        unavailable_providers: BTreeMap<String, serde_json::Value>,
    },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub cursor: String,
    pub id: String,
    pub provider: String,
    pub event: EventKind,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventKind {
    Created,
    Running {},
    Stopped {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<StopCause>,
    },
    Paused {
        cause: StopCause,
    },
    Resumed,
    Gone {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<GoneCause>,
    },
    Exposure {
        name: String,
    },
    /// What the event's provider declares changed; the event is about no vessel.
    Declared,
    /// One this client does not read, such as `egress` and `disk_space`: the
    /// stream goes on past it.
    #[serde(other)]
    Other,
}

/// Room may have opened on the machine `provider`'s environments run on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomFreed {
    pub provider: String,
}

/// The kind of a vessel's reach. Its endpoint and secret stay with drydock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReachKind {
    Ssh,
    Dial,
    Relay,
}

/// What an inward exposure reaches in the vessel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InwardTarget {
    Unix(String),
    Tcp(SocketAddr),
}
/// The local end of an exposure, on drydock's machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Local {
    Unix(String),
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InwardRequest {
    pub target: InwardTarget,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inward {
    pub target: InwardTarget,
    pub local: Local,
    /// Why the exposure is not working.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ExposureError>,
}
/// The endpoint an outward exposure makes in the vessel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Guest {
    Unix {
        unix: String,
        /// Who may connect to it besides root; absent, only the agent's user.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user: Option<User>,
    },
    /// A name the vessel resolves to an address drydock gives it.
    Name { name: String, port: u16 },
}
/// A user in the vessel, as drydock spells it: `uid:gid`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct User {
    pub uid: u32,
    pub gid: u32,
}
impl TryFrom<String> for User {
    type Error = &'static str;
    fn try_from(text: String) -> Result<Self, Self::Error> {
        let number = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse().ok()).flatten();
        let (uid, gid) = text.split_once(':').ok_or("a user is uid:gid in numbers")?;
        number(uid).zip(number(gid)).map(|(uid, gid)| Self { uid, gid }).ok_or("a user is uid:gid in numbers")
    }
}
impl From<User> for String {
    fn from(user: User) -> Self {
        format!("{}:{}", user.uid, user.gid)
    }
}
impl From<flotilla_resources::EnvironmentUser> for User {
    fn from(user: flotilla_resources::EnvironmentUser) -> Self {
        Self { uid: user.uid, gid: user.gid }
    }
}
/// Where an outward exposure's connections go, on drydock's machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutwardDestination {
    Unix(String),
    Tcp(String),
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutwardRequest {
    pub guest: Guest,
    pub destination: OutwardDestination,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outward {
    pub guest: Guest,
    pub destination: OutwardDestination,
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ExposureError>,
}
/// Where a vessel's captured egress goes, on drydock's machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EgressUpstream {
    /// An absolute Unix socket path.
    Unix(String),
}
/// `PUT …/egress`.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct EgressCaptureRequest {
    pub upstream: EgressUpstream,
    /// The trust bundle drydock writes into the vessel.
    pub ca_pem: String,
    /// The proxy's client credential as `user:secret`.
    pub proxy_authorization: String,
}
impl std::fmt::Debug for EgressCaptureRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EgressCaptureRequest").field("upstream", &self.upstream).finish_non_exhaustive()
    }
}
/// A vessel's egress capture as drydock reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EgressCapture {
    pub upstream: EgressUpstream,
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ExposureError>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExposureError {
    pub code: ExposureErrorCode,
    pub reason: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExposureErrorCode {
    NotRunning,
    VesselUnreachable,
    Refused,
    Unresolved,
}
