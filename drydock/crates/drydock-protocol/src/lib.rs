//! JSON wire contract shared by the server and language hosts. No provider or HTTP runtime lives here.
//! Provider IDs are opaque; labels identify a client's environment for idempotent creation.
mod can_take;
mod device;
mod diagnostic;
mod disk;
mod exposure;
pub use can_take::*;
pub use device::*;
pub use diagnostic::DiagnosticMasker;
pub use disk::*;
pub use exposure::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::ToSchema;

pub mod openapi;
pub mod service;
pub mod validation;
pub use validation::{Cidr, HostAddress, Port, Timestamp, is_normal_path};

/// Increment when making an incompatible wire change. A mismatch is not ready.
pub const PROTOCOL_VERSION: &str = "19";

/// Secret wire string. Debug output is redacted; serialization deliberately exposes the value.
/// PartialEq is for wire-value comparisons, NOT constant-time authentication.
/// Authentication belongs to hosts, which must use constant-time token comparison.
/// This type does not promise secure erasure of strings or serialization buffers.
#[derive(Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(transparent)]
#[schema(value_type = String)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Explicit plaintext access for transport adapters. Never log this value.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Credential override for one request, passed to the host as-is. Never stored or logged.
pub const CREDENTIAL_HEADER: &str = "drydock-credential";

/// The one configuration document: the TOML file and the `PUT /v1/config` body
/// in two syntaxes. Hosts receive it with server-only keys omitted.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Configuration {
    /// Keyed by instance name, which is arbitrary: two instances of one module are normal.
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderConfiguration>,
}
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfiguration {
    pub module: String,
    /// How the module's code runs.
    #[serde(default, skip_serializing_if = "is_default")]
    pub run: Run,
    /// Non-secret vendor-specific configuration only.
    #[serde(default)]
    pub settings: BTreeMap<String, serde_json::Value>,
    /// Server only: where the server gets this provider's credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<CredentialLocation>,
    /// Whether drydock owns the vendor account or shares it.
    #[serde(default, skip_serializing_if = "is_default")]
    pub ownership: Ownership,
    /// Server only: the guarantees drydockd adds for this instance where the
    /// module's operations do not give them by themselves ([`Semantics`]).
    #[serde(default, skip_serializing_if = "is_default")]
    pub semantics: SemanticOptions,
    /// Server only: the ways in this installation reads the vendor's events
    /// through, beside or instead of the module's defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<EventsConfiguration>,
    /// Server only: the instance whose machine this one's endpoint is on, and
    /// that endpoint there. The parent opens each connection to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Parent>,
    /// Set by drydockd alone, for an instance with a parent: the socket on
    /// drydock's machine whose connections the parent carries to the
    /// instance's endpoint. A document that sets it is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<Local>,
    /// The machine whose filesystem this instance's `host_path` storage is,
    /// as the operator names it. drydock checks it against nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_host: Option<String>,
    /// Server only: how far environments of this instance may be made beyond
    /// their machine's memory. Absent, a provision that does not fit is refused.
    #[serde(default, skip_serializing_if = "is_default")]
    pub overcommit: OvercommitSetting,
    /// Server only: how the memory of the devices this instance lends is held.
    #[serde(default, skip_serializing_if = "is_default")]
    pub devices: DeviceSettings,
}
/// How a provider's module runs. A file is named, not located: it is one in
/// the folder that whoever runs drydock-host gives it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "as", rename_all = "snake_case", deny_unknown_fields)]
pub enum Run {
    /// As part of drydock-host.
    #[default]
    Compiled,
    /// From a native library, which can do whatever drydock-host can.
    Native { file: String },
    /// From a WebAssembly component.
    Wasm {
        file: String,
        /// The hosts it may reach, wherever they are. Absent: any host whose
        /// addresses are not private.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reach: Option<Vec<String>>,
        /// How long it may run each time drydock-host enters it before it is
        /// stopped. Waiting does not count.
        #[serde(default = "Run::default_limit_ms")]
        limit_ms: u64,
    },
}
impl Run {
    fn default_limit_ms() -> u64 {
        10_000
    }
}
impl ProviderConfiguration {
    /// The configuration a host receives: without the server-only keys.
    pub fn for_host(&self) -> Self {
        Self {
            credential: None,
            semantics: Default::default(),
            events: None,
            parent: None,
            overcommit: Default::default(),
            devices: Default::default(),
            ..self.clone()
        }
    }
}
/// An instance's parent, and where its endpoint is: on the parent's machine, or inside one of its environments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Parent {
    pub instance: String,
    /// The environment whose vessel agent reaches `endpoint`. Only a carried instance names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// Required in the configuration file. With `environment`, an explicit endpoint names a service
    /// inside the parent environment; left out, the module's [`Recipe`] gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<Carried>,
}
/// A carried instance, as `PUT /v1/providers/{name}` takes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Carry {
    pub module: String,
    #[serde(default)]
    pub settings: BTreeMap<String, serde_json::Value>,
    pub parent: Parent,
}
/// How a module's engine starts inside a parent environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Recipe {
    /// Started through the parent vessel's agent, as a service.
    pub service: service::Service,
    /// Where the engine answers inside the vessel once started.
    pub endpoint: Carried,
    /// Programs the parent's image needs on its PATH.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
}
/// An endpoint on a provider's machine that it can open streams to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Carried {
    /// An absolute Unix socket path.
    Unix(#[serde(deserialize_with = "validation::absolute_path")] String),
}
impl Carried {
    pub fn kind(&self) -> CarriedKind {
        match self {
            Self::Unix(_) => CarriedKind::Unix,
        }
    }
}
/// The forms of [`Carried`] a provider can open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CarriedKind {
    Unix,
}
impl std::fmt::Display for CarriedKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unix => "unix",
        })
    }
}
/// How one instance hears about its environments. Without a relay drydockd
/// lists them at the module's interval; with one it reads the relay's stream
/// and lists every `poll_seconds` to fill gaps.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EventsConfiguration {
    /// The relay install the vendor's webhooks are delivered to, such as
    /// `https://relay.flotilla.work/i/lab`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
    /// The install's source name for this vendor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The install's consumer token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<CredentialLocation>,
    /// Seconds between lists; 300 when a relay is configured, otherwise the
    /// module's own interval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll_seconds: Option<u64>,
}
fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}
/// The vendor-side tag naming the drydock instance that made a resource, on
/// a shared account.
pub const OWNER_TAG: &str = "drydock.provider";
/// The vendor-side tag holding the [`Caller`] an environment was made for.
pub const CALLER_TAG: &str = "drydock.caller";
/// The vendor-side tag holding the devices an environment was made with, for
/// the engines that keep no amount beside a device ([`GivenDevice::tag`]).
pub const DEVICES_TAG: &str = "drydock.devices";
/// Who asked drydockd for an environment, as the connection said: never a
/// field a client fills in. A string wherever it is kept or sent, of the
/// characters every vendor's tags take.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Caller {
    /// A process of drydockd's own account and machine, on its local socket.
    Local,
    /// The Tender instance with this fingerprint, through a publication.
    Tender(String),
}
const TENDER_CALLER: &str = "tender-";
impl std::fmt::Display for Caller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local => f.write_str("local"),
            Self::Tender(fingerprint) => write!(f, "{TENDER_CALLER}{fingerprint}"),
        }
    }
}
impl From<Caller> for String {
    fn from(caller: Caller) -> Self {
        caller.to_string()
    }
}
impl TryFrom<String> for Caller {
    type Error = &'static str;
    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}
impl std::str::FromStr for Caller {
    type Err = &'static str;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.strip_prefix(TENDER_CALLER) {
            None if text == "local" => Ok(Self::Local),
            Some(name) if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric()) => Ok(Self::Tender(name.to_owned())),
            _ => Err("a caller is `local`, or `tender-` and an instance's fingerprint"),
        }
    }
}
impl Caller {
    /// The caller a vendor's tags name; none for tags that name none.
    pub fn tagged(tags: Option<&BTreeMap<String, String>>) -> Option<Self> {
        tags?.get(CALLER_TAG)?.parse().ok()
    }
    /// Whether what `recorded` made is `self`'s. What nobody is recorded for
    /// was made before callers were, all of it through the local socket of
    /// the machine's own account, so it is the local caller's.
    pub fn owns(&self, recorded: Option<&Self>) -> bool {
        recorded.unwrap_or(&Self::Local) == self
    }
}
/// Who else uses the vendor account an instance works in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Ownership {
    /// Others use the account too: what the instance makes carries
    /// [`OWNER_TAG`], and the instance lists and acts by id only on what
    /// does.
    #[default]
    SharedAccount,
    /// Drydock owns the whole account: nothing is tagged, filtered or refused.
    OwnedAccount,
}
/// What drydockd adds to a module's operations, for one instance. Each applies
/// only where the module's [`Semantics`] do not already give it; with both
/// off, a module's verbs are its own operations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SemanticOptions {
    /// Provision and resume answer once drydockd observes the environment
    /// running, and suspend and pause once it observes it stopped. drydockd
    /// waits on its own observation of the provider, which watches the environment
    /// closely until the vendor says it has settled. A provision whose
    /// wait fails has still made its environment, which `list` shows under
    /// the client's label.
    pub settle: bool,
    /// Resume of a running or starting environment succeeds without a vendor
    /// call, as does suspend of a stopped or stopping one when the module's
    /// resume token is the environment id; without `settle`, such a call can
    /// answer while the transition is still under way. Destroy of an absent
    /// environment, or one already being destroyed, succeeds.
    pub idempotent: bool,
    /// The longest provision, suspend or resume waits.
    pub wait_seconds: u64,
}
impl Default for SemanticOptions {
    fn default() -> Self {
        Self { settle: true, idempotent: true, wait_seconds: 120 }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum CredentialLocation {
    /// A file's contents, or one top-level string field of a JSON file.
    File {
        file: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        json_field: Option<String>,
    },
    Env {
        env: String,
    },
}
/// Delivered in memory over the authenticated host connection; never persisted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CredentialRefresh {
    #[serde(deserialize_with = "validation::nonempty_secret")]
    #[schema(value_type = String, format = Password, min_length = 1)]
    pub value: Secret,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Hello {
    pub protocol_version: String,
    pub host_version: String,
    /// Modules this server or host can configure.
    #[serde(default)]
    pub loadable_modules: Vec<LoadableModule>,
    /// Server only: how drydockd's own publication through Tender stands;
    /// absent when its configuration asks for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication: Option<OwnPublication>,
    /// Server only: whether `/v1/events` carries [`EventKind::Declared`], so
    /// that nobody has to ask again what a provider declares.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tells_declarations: bool,
}
/// The Tender publication drydockd serves its API under, as its last try left
/// it. It tries when it starts and whenever Tender starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OwnPublication {
    /// Absent while it is the Tender instance's own and Tender has not said
    /// who that is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub name: String,
    #[serde(flatten)]
    pub state: PublicationState,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PublicationState {
    /// The first try has not ended.
    Pending,
    Published,
    /// Not published, and why: Tender refused it or does not answer.
    Failed {
        reason: String,
    },
}
impl Hello {
    /// Whether this host speaks exactly the client's current wire version.
    /// Callers must still inspect per-provider readiness before placement.
    pub fn is_compatible(&self) -> bool {
        self.protocol_version == PROTOCOL_VERSION
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct LoadableModule {
    pub name: String,
    pub version: String,
    /// Smallest supported resource request, used when the caller has no default.
    pub smallest_size: Size,
    /// The module's instances can be given their endpoint as
    /// [`ProviderConfiguration::endpoint`], so they can have a parent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub takes_endpoint: bool,
    /// How the module's engine starts in a parent environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe: Option<Recipe>,
}
/// A configured provider, the same on the server and on hosts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ProviderDeclaration {
    pub provider: String,
    pub module: String,
    pub capabilities: Capabilities,
    pub readiness: Readiness,
    pub rate_limits: Vec<RateLimit>,
    /// How long the declarer may take over an operation, where it says: see [`time_limit`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub time_limits: Vec<TimeLimit>,
    pub ports: Ports,
    /// The ways the vendor offers to hear about environments; absent when
    /// the provider's host did not declare them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ways_in: Option<Vec<WayIn>>,
    /// Server only: for an instance with a parent, the socket drydockd made
    /// for its endpoint, which a client can open too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<Local>,
    /// Server only: the instance's parent, configured or carried into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Parent>,
    /// The configured [`ProviderConfiguration::storage_host`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_host: Option<String>,
    /// The devices it can lend.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<OfferedDevice>,
    /// Server only: how their memory is held, where it lends any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_choices: Option<DeviceChoices>,
    /// Server only: how far environments may be made beyond the machine's
    /// memory, where it declares `machine_memory`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overcommit: Option<OvercommitChoice>,
}
/// Which optional operations exist.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Ports {
    pub exec: bool,
    pub suspend_resume: bool,
    /// Pauses an environment in place; resume continues it.
    #[serde(default)]
    pub pause: bool,
    pub export: bool,
    pub usage: bool,
    pub quota: bool,
    /// Writes a file into a guest: how drydock puts the agent in a vessel on
    /// [`BootstrapRoute::Upload`].
    #[serde(default)]
    pub files: bool,
    /// Mints push access to the provider's own registry, for the
    /// [`ImageRoute::ProviderPush`] route.
    #[serde(default)]
    pub push_access: bool,
    /// Opens the vendor's event stream: the [`WayIn::Feed`] way in.
    #[serde(default)]
    pub feed: bool,
    /// Opens a stream to an endpoint on the provider's machine, of a form in
    /// [`Capabilities::carries`]: what makes the provider a parent.
    #[serde(default)]
    pub streams: bool,
    /// Reads the journal of the provider's machine, for the environments that
    /// run there.
    #[serde(default)]
    pub journal: bool,
}
/// One way a vendor offers to hear about its environments. The installation
/// chooses which drydockd uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "way", rename_all = "snake_case")]
pub enum WayIn {
    /// drydockd lists every environment, every `interval_ms`.
    Poll { interval_ms: u64 },
    /// The vendor posts these events to a receiver the installation runs;
    /// drydockd reads them from a relay and the module translates each.
    /// `registration` lists every way the vendor offers to register the
    /// webhook; drydockd registers none itself.
    Webhook { registration: Vec<WebhookRegistration>, events: Vec<String>, delivery: DeliveryGuarantee },
    /// The vendor pushes its events on a stream drydockd opens through the
    /// module's feed port, and the module translates each line. drydockd
    /// lists after each open, since events before it are not on the stream,
    /// and opens it again whenever it ends. `heartbeat_ms` is how often the
    /// vendor writes to a stream with nothing else to say, when it says: a
    /// stream silent for three heartbeats is opened again.
    Feed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        heartbeat_ms: Option<u64>,
    },
}
/// Where a webhook is registered with the vendor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WebhookRegistration {
    /// By hand, in the vendor's dashboard.
    Dashboard,
    /// Through the vendor's API.
    Api,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryGuarantee {
    /// Each event arrives once or more.
    AtLeastOnce,
}
/// One delivery from the vendor, as drydockd received it, for the module to read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VendorDelivery {
    /// The vendor's event name.
    pub event: String,
    pub delivery_id: String,
    /// When the receiver got the delivery.
    #[schema(format = DateTime)]
    pub received_at: Timestamp,
    /// The vendor's body, unchanged.
    #[schema(value_type = Object)]
    pub body: serde_json::Value,
}
/// What a delivery says of one environment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VendorObservation {
    pub id: String,
    /// Absent when the delivery states no state drydock classes, such as a
    /// creation that gives only the vendor's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Observation>,
    pub vendor: VendorState,
    /// When the vendor says the environment got there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub timestamp: Option<Timestamp>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct RateLimit {
    pub operation: String,
    pub requests: u32,
    pub period_seconds: u64,
}
/// An operation a [`TimeLimit`] can be of. drydockd states one of each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Prepare,
    Provision,
    Reach,
    Suspend,
    Pause,
    Resume,
    Export,
    Files,
    Destroy,
}
impl Operation {
    pub const ALL: [Self; 9] =
        [Self::Prepare, Self::Provision, Self::Reach, Self::Suspend, Self::Pause, Self::Resume, Self::Export, Self::Files, Self::Destroy];
}
/// How long one `operation` of a provider may take. A module declares what its
/// own settings allow; drydockd declares what it allows in all, its own steps
/// included, and that is how long a client waits for the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeLimit {
    pub operation: Operation,
    pub seconds: u64,
}
impl TimeLimit {
    pub fn new(operation: Operation, seconds: u64) -> Self {
        Self { operation, seconds }
    }
}
/// How long an operation may take where nothing declares longer. A destroy
/// alone has the time of an ordinary call.
pub const LONG_OPERATION_SECONDS: u64 = 600;
/// How long `operation` may take at a declarer of `declared`: at least
/// [`LONG_OPERATION_SECONDS`], but for a destroy, of which there is none
/// where nothing is declared.
pub fn time_limit(declared: &[TimeLimit], operation: Operation) -> Option<std::time::Duration> {
    let long = (operation != Operation::Destroy).then_some(LONG_OPERATION_SECONDS);
    let declared = declared.iter().filter(|limit| limit.operation == operation).map(|limit| limit.seconds).max();
    long.max(declared).map(std::time::Duration::from_secs)
}
/// `parent_not_ready`: the instance's parent is not ready, and `reason` is
/// the parent's readiness; nothing reaches the instance's endpoint until it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Readiness {
    Ready,
    MissingTool { reason: String },
    MissingCredential { reason: String },
    VersionMismatch { reason: String },
    Unknown { reason: String },
    ParentNotReady { parent: String, reason: String },
}
impl std::fmt::Display for Readiness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ready => write!(f, "ready"),
            Self::MissingTool { reason } => write!(f, "missing tool: {reason}"),
            Self::MissingCredential { reason } => write!(f, "missing credential: {reason}"),
            Self::VersionMismatch { reason } => write!(f, "version mismatch: {reason}"),
            Self::Unknown { reason } => write!(f, "unknown: {reason}"),
            Self::ParentNotReady { parent, reason } => write!(f, "parent {parent} not ready: {reason}"),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Capabilities {
    pub workspace_root: String,
    pub suspend_resume: bool,
    /// Whether suspend retains running processes/memory, when supported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suspend_preserves_memory: Option<bool>,
    /// What a stopped environment can have kept, one entry for each
    /// alternative the module's observations report as
    /// [`Observation::Stopped`]'s `kept`. More than one entry: a stop does
    /// not always keep the same, whoever stopped the environment, and each
    /// observation says which it kept. Empty: observations do not say.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stop_keeps: Vec<Kept>,
    /// A second way to stop an environment, beside suspend: pause stops its
    /// CPUs and keeps it, memory and all, resident where it runs, holding
    /// what it holds while running; resume continues it at once. Suspend
    /// stores it away and gives those up. Needs `suspend_resume` for resume.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pause: bool,
    pub export: bool,
    pub egress: EgressCapability,
    pub fallback_runner: bool,
    pub bootstrap: BootstrapRoute,
    /// Vessels run the drydock agent from the tools image. Launch reports
    /// success only after the agent's current hello over the SSH reach.
    #[serde(default)]
    pub agent: bool,
    /// The guest TCP port the provider's vessels are reached through, when
    /// they are; it needs `agent`. On the upload route drydock starts the
    /// agent listening on loopback there, with its token file at the fixed
    /// path `drydock::launch::AGENT_TCP_TOKEN_FILE`. The provider writes no
    /// bootstrap of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<u16>, minimum = 1, maximum = 65535)]
    pub agent_tcp_port: Option<std::num::NonZeroU16>,
    /// Platforms this provider can run, preferred first. A prepare request
    /// that names none gets the first; one naming another is refused.
    #[serde(default)]
    pub platforms: Vec<Platform>,
    /// How a vessel image reaches this provider, preferred first. A prepare
    /// request that names no route gets the first; one naming another is refused.
    #[serde(default)]
    pub image_routes: Vec<ImageRoute>,
    pub usage: bool,
    pub quota: bool,
    /// Its environments share the memory of a machine of the user's own,
    /// which its quota states ([`Quota::machine_memory`]): drydockd grants no
    /// more than the machine has.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub machine_memory: bool,
    /// Vessels run on the host's own filesystem, shared with the host and with
    /// one another: a guest path is a host path. A client lays each vessel out
    /// below paths it can write, never at fixed guest locations.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub host_filesystem: bool,
    /// Vessels are processes on the host's own machine: the host's user and PID
    /// namespace, with nothing between a vessel and the host. The provider is
    /// not a sandbox, and nothing may treat it as one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub host_processes: bool,
    /// Provision of a label that names an environment returns it, concurrent
    /// provisions included: the module refuses a second sandbox for a label.
    /// Without it a label is only the client's name for what it made, and
    /// every provision may create an environment. drydockd states it for every
    /// instance; where the module does not, it holds within that drydockd
    /// only, not at the vendor.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exclusive_label: bool,
    /// The ways, beyond the guest's own egress, that a vessel can reach a
    /// destination, preferred first. A client chooses among them per
    /// destination; the guest's own egress (public destinations, under the
    /// egress policy) stays described by `egress`.
    #[serde(default)]
    pub reach_ways: Vec<ReachWay>,
    /// What the module's operations guarantee by themselves.
    #[serde(default)]
    pub semantics: Semantics,
    /// The endpoints on its machine the provider opens streams to, for the
    /// instances it is the parent of; nonempty exactly when it has the
    /// `streams` port.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub carries: Vec<CarriedKind>,
    /// The kinds of storage a request may mount, one entry each. Empty: the
    /// module mounts nothing.
    #[serde(default)]
    pub storage: Vec<StorageDeclaration>,
    /// Whether the engine maps the guest's users to others on its machine,
    /// as the engine states it; absent where it does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaps_users: Option<bool>,
    /// The vendor deletes only a stopped environment. Destroy of a live one
    /// asks the vendor to stop it and answers unavailable, with a
    /// `retry_after`, until the vendor can delete it; with `settle`, drydockd
    /// destroys again until it does or its wait runs out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub destroys_stopped_only: bool,
}
impl Capabilities {
    pub fn storage(&self, kind: StorageKind) -> Option<&StorageDeclaration> {
        self.storage.iter().find(|s| s.kind == kind)
    }
    /// Whether some kind can be attached to a running environment.
    pub fn attaches_running(&self) -> bool {
        self.storage.iter().any(|s| s.attach.contains(&Attach::Running))
    }
}
/// Nothing: no image route, storage or optional port; open egress,
/// unfiltered; Bake bootstrap. Modules state what differs.
impl Default for Capabilities {
    fn default() -> Self {
        Self {
            workspace_root: String::new(),
            suspend_resume: false,
            suspend_preserves_memory: None,
            stop_keeps: vec![],
            pause: false,
            export: false,
            egress: EgressCapability { routes: vec![EgressRoute::Open], model: EgressModel::unfiltered() },
            fallback_runner: false,
            bootstrap: BootstrapRoute::Bake,
            agent: false,
            agent_tcp_port: None,
            platforms: vec![],
            image_routes: vec![],
            usage: false,
            quota: false,
            machine_memory: false,
            host_filesystem: false,
            host_processes: false,
            exclusive_label: false,
            reach_ways: vec![],
            semantics: Semantics::default(),
            carries: vec![],
            storage: vec![],
            remaps_users: None,
            destroys_stopped_only: false,
        }
    }
}
/// What a module's operations guarantee by themselves. Each defaults to
/// false: no guarantee. A module states what its own operations do, and
/// drydockd adds what the instance's [`SemanticOptions`] ask for; the
/// declaration a client reads says what the operations guarantee with
/// drydockd's additions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct Semantics {
    /// Provision and resume answer once the environment runs, suspend once it
    /// has stopped, and prepare once the prepared form can be used. Otherwise
    /// each answers when the request was accepted, and prepare answers
    /// unavailable while the form is being built.
    pub settles: bool,
    /// Suspend, resume or destroy of an environment already in that state (or
    /// gone) succeeds.
    pub idempotent: bool,
    /// List and destroy reach only what this instance made: the module checks
    /// its own ownership. Otherwise the module tags what it makes with
    /// [`OWNER_TAG`] on a shared account and reports the tags in
    /// [`VendorState`], and drydockd applies the instance's [`Ownership`].
    pub owner_scoped: bool,
    /// The resume token is the environment id and resume ignores it.
    pub token_is_id: bool,
}
/// One way, beyond the guest's own egress, that a vessel can reach a destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReachWay {
    /// Drydock carries the connection from the vessel to drydockd's side
    /// under the destination's own name and port, as an outward exposure.
    /// Present when the module runs the agent.
    OutwardExposure,
    /// The vessel shares drydockd's host network, so a destination reachable
    /// from that host is reachable from the vessel.
    HostNetwork,
}
/// One kind of storage a module mounts, and how.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StorageDeclaration {
    pub kind: StorageKind,
    /// When it can be attached.
    pub attach: Vec<Attach>,
    /// Whether a read-only mount is honoured.
    pub read_only: bool,
    /// Whether several environments may mount it at once; absent where the
    /// engine or vendor does not document it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<Sharing>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Attach {
    /// In the provision that makes the environment.
    Provision,
    /// To a running environment.
    Running,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Sharing {
    pub read_write: bool,
    pub read_only: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StorageKind {
    HostPath,
    Volume,
}
impl std::fmt::Display for StorageKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::HostPath => "host_path",
            Self::Volume => "volume",
        })
    }
}
/// Storage that already exists, named in the engine's or vendor's terms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Storage {
    /// A path on the engine's or host's machine: the provider's `storage_host`.
    HostPath {
        #[serde(deserialize_with = "validation::absolute_path")]
        #[schema(pattern = "^/")]
        path: String,
    },
    Volume {
        #[serde(deserialize_with = "validation::nonempty_string")]
        #[schema(min_length = 1)]
        name: String,
    },
}
impl Storage {
    pub fn kind(&self) -> StorageKind {
        match self {
            Self::HostPath { .. } => StorageKind::HostPath,
            Self::Volume { .. } => StorageKind::Volume,
        }
    }
}
impl std::fmt::Display for Storage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HostPath { path } => write!(f, "host_path {path}"),
            Self::Volume { name } => write!(f, "volume {name}"),
        }
    }
}
/// Storage at a guest path. The target identifies the mount within its environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Mount {
    pub storage: Storage,
    #[serde(deserialize_with = "validation::normal_path")]
    #[schema(pattern = "^/")]
    pub target: String,
    #[serde(default)]
    pub read_only: bool,
}
/// A mount as the engine or vendor reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Mounted {
    #[serde(flatten)]
    pub mount: Mount,
    /// The storage's owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Owner>,
    /// The other environments it is attached to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub others: Option<Vec<String>>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Owner {
    pub uid: u32,
    pub gid: u32,
}
/// Who a process runs as: `uid:gid`, in numbers.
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
/// How a vessel's agent gets into it. On Upload a provider with the files and
/// exec ports has drydockd put the agent in each vessel and start it, after
/// provision and resume: its module starts none, so a caller that bypasses
/// drydockd gets a vessel without one. One without those ports places and
/// starts its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BootstrapRoute {
    Bake,
    Upload,
}
/// One way a vessel image gets into a provider. Clients choose among declared
/// routes by these properties and their own policy, never by provider name; a
/// provider's limits stay properties of its own declaration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "route", rename_all = "snake_case")]
pub enum ImageRoute {
    /// The image goes into the provider's own registry first. With the
    /// push-access port drydockd copies it there with access the provider
    /// mints, and the module is handed that copy by digest.
    ProviderPush {
        protocol: PushProtocol,
        /// How long one minted push credential stays valid, when it expires.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        credential_lifetime_seconds: Option<u64>,
        tools_layer: ToolsLayer,
        /// The largest image the provider takes (compressed bytes, a lower
        /// bound on its size); a larger one is refused before any upload.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_image_bytes: Option<u64>,
        /// The most bytes one upload request carries, when the registry or
        /// the link calls for other than drydockd's default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chunk_bytes: Option<u64>,
    },
    /// The provider pulls the base image from a registry it can reach.
    RegistryPull {
        auth: RegistryAuthKind,
        registration: CredentialRegistration,
        /// Whether the provider accepts `name@sha256:…` references.
        digest_references: bool,
        tools_layer: ToolsLayer,
    },
    /// The provider builds the image from a recipe the host sends.
    RemoteBuild { input: BuildInput, multi_stage: bool, tools_layer: ToolsLayer },
}
impl ImageRoute {
    pub fn kind(&self) -> ImageRouteKind {
        match self {
            Self::ProviderPush { .. } => ImageRouteKind::ProviderPush,
            Self::RegistryPull { .. } => ImageRouteKind::RegistryPull,
            Self::RemoteBuild { .. } => ImageRouteKind::RemoteBuild,
        }
    }
    pub fn tools_layer(&self) -> ToolsLayer {
        match self {
            Self::ProviderPush { tools_layer, .. } | Self::RegistryPull { tools_layer, .. } | Self::RemoteBuild { tools_layer, .. } => {
                *tools_layer
            }
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImageRouteKind {
    ProviderPush,
    RegistryPull,
    RemoteBuild,
}
impl std::str::FromStr for ImageRouteKind {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "provider_push" => Ok(Self::ProviderPush),
            "registry_pull" => Ok(Self::RegistryPull),
            "remote_build" => Ok(Self::RemoteBuild),
            _ => Err(format!("unknown image route {s:?}; expected provider_push, registry_pull or remote_build")),
        }
    }
}
impl std::fmt::Display for ImageRouteKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::ProviderPush => "provider_push",
            Self::RegistryPull => "registry_pull",
            Self::RemoteBuild => "remote_build",
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PushProtocol {
    /// The OCI distribution protocol (`/v2/` blob uploads and manifest puts).
    OciDistribution,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RegistryAuthKind {
    Anonymous,
    /// Username and password or token.
    Basic,
}
/// How the provider learns the credential for a private registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CredentialRegistration {
    NotRequired,
    /// Registered once, out of band, through the provider's own API.
    ProviderApi,
    /// Supplied alongside each image reference.
    PerRequest,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BuildInput {
    Dockerfile,
}
/// Where the drydock tools layer joins the base image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolsLayer {
    /// The provider adds it, for example in its own build.
    Provider,
    /// The host appends it to the base image's manifest before handing it over.
    Host,
    /// None joins the image: it is the base alone, and drydock uploads the
    /// agent at launch ([`BootstrapRoute::Upload`]). An image staged for it is
    /// copied as it is.
    Upload,
}
/// Pull access to one registry. Hosts send it only to the registry that the
/// reference it accompanies names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct RegistryCredential {
    pub username: String,
    #[schema(value_type = String, format = Password)]
    pub secret: Secret,
}
/// Push access to a provider's own registry, minted for one prepare.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PushAccess {
    /// `host/path`: images go under it, by digest.
    pub repository: String,
    pub credential: RegistryCredential,
    /// When the credential stops working, if it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
}
/// Why a provider cannot take an image. Stable codes for client policy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "cause", rename_all = "snake_case")]
pub enum ImageRefusal {
    /// The provider, or the image, offers nothing for this platform.
    UnsupportedPlatform { platform: Platform },
    /// The image is larger than the provider accepts. `bytes` is a lower bound.
    TooLarge { bytes: u64, limit_bytes: u64 },
    /// A minted push credential expired before the upload finished. Retrying
    /// mints a new one and resumes from the blobs already uploaded.
    PushCredentialExpired,
    /// The staging registry drydock copies the image into, so this provider
    /// can pull it, refused the copy. `registry` is its configured name, or
    /// the provider's for its own registry; the reason says why
    /// (authentication, permission, quota).
    StagingRefused { registry: String },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EgressCapability {
    /// How a guest's traffic can leave: not at all, through a proxy the client
    /// configures, or directly. Routes say nothing about filtering.
    pub routes: Vec<EgressRoute>,
    /// The policies the vendor filters that traffic with.
    pub model: EgressModel,
}
/// What a module states about its vendor's egress control, from the vendor's
/// documentation. A claim, never a verification: drydockd owns the verdict.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EgressModel {
    /// Policy shapes the module can apply. It refuses requests outside them.
    pub shapes: Vec<EgressShape>,
    /// Where the vendor applies a policy.
    pub enforced: EnforcementSite,
    /// Documented effects of a policy beyond what it requests.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub side_effects: Vec<EgressSideEffect>,
    /// Whether the vendor can change the policy of a running sandbox.
    pub mutable_while_running: bool,
    /// Vendor documentation the declaration rests on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
}
impl EgressModel {
    /// No policy and nothing enforcing one: egress is the guest's own network.
    pub fn unfiltered() -> Self {
        Self {
            shapes: vec![EgressShape::Open],
            enforced: EnforcementSite::None,
            side_effects: vec![],
            mutable_while_running: false,
            sources: vec![],
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EgressShape {
    /// No policy: egress is unfiltered, as an `open` request asks.
    Open,
    DenyAll,
    /// Allow listed IP addresses or CIDRs.
    AllowAddresses,
    /// Allow listed domain names.
    AllowDomains,
    ExplicitProxy,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EnforcementSite {
    /// Nothing enforces a policy.
    None,
    /// The vendor's network or a proxy, beyond the reach of guest root.
    OutsideGuest,
    /// Inside the guest, where guest root can undo it.
    InsideGuest,
}
/// A documented effect of applying any of `shapes`. `opens` lists the
/// destinations it also allows, when the vendor names them; `note` says the rest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EgressSideEffect {
    pub shapes: Vec<EgressShape>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opens: Vec<Destination>,
    pub note: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EgressRoute {
    None,
    ExplicitProxy,
    TransparentProxy,
    Open,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Enforcement {
    Enforced,
    Advisory,
}
/// Deny all is the default. Providers must refuse unrepresentable destinations, never widen them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum EgressRequest {
    DenyAll {
        #[serde(default)]
        direct: Vec<Destination>,
    },
    Open,
}
impl Default for EgressRequest {
    fn default() -> Self {
        Self::DenyAll { direct: Vec::new() }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Destination {
    /// All ports to this host name; how the provider enforces the name is the provider's choice.
    Host {
        host: HostAddress,
    },
    HostPort {
        host: HostAddress,
        port: Port,
    },
    Cidr {
        cidr: Cidr,
    },
}
/// Preparation is look-up-or-build at the provider. On Bake bootstrap, append
/// the tools image's files under /opt/drydock to the base, preserving its
/// entrypoint, command and init; on Upload, make the base alone available, and
/// drydock puts the agent in each vessel at launch. tools_digest is the
/// build-selected bootstrap agent OCI index reference. The agent it carries is
/// only a cache: the host always upgrades the vessel's agent to its own build
/// at the first hello, so a matching agent saves an upload and any other is
/// replaced. Build at the provider where possible, otherwise append its layer.
/// Modules choose their own provider-recorded key from the image digest and
/// any prepare-time constraints (Daytona also includes size). The tools
/// digest is not part of it, nor is configuration. Provision must match the
/// recorded prepared form. See ADR 0070 Vessel tools.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PrepareRequest {
    pub size: Size,
    /// Omitted: the provider's first declared platform. Hosts resolve it before
    /// a module prepares, so modules always receive a declared platform.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
    /// Omitted: the provider's first declared image route. Hosts resolve it
    /// before a module prepares, so modules always receive a declared route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<ImageRouteKind>,
    /// Pull access to `image_digest`'s registry, for routes where the host reads
    /// the base image itself. Never sent anywhere else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_pull: Option<RegistryCredential>,
    #[serde(deserialize_with = "validation::nonempty_string")]
    #[schema(min_length = 1)]
    pub image_digest: String,
    #[serde(deserialize_with = "validation::nonempty_string")]
    #[schema(min_length = 1)]
    pub tools_digest: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Prepared {
    pub provider: String,
    pub id: String,
    /// The platform this prepared form was built for; part of the module's key.
    pub platform: Platform,
    #[serde(deserialize_with = "validation::nonempty_string")]
    #[schema(min_length = 1)]
    pub image_digest: String,
    /// The tools image the prepare request named. Not part of the key: a
    /// prepared form made with another tools image is reused, and its agent
    /// is upgraded at the first hello.
    #[serde(deserialize_with = "validation::nonempty_string")]
    #[schema(min_length = 1)]
    pub tools_digest: String,
    /// The user the image declares, as an environment's `image_user`, for a
    /// provision to report and keep: a provision has no login to a private
    /// image's registry. Absent where the module did not learn it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_user: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Size {
    #[serde(deserialize_with = "validation::positive_cpus")]
    #[schema(exclusive_minimum = 0)]
    pub cpus: f64,
    pub memory_bytes: u64,
    /// In a request, absent asks for no disk; in a grant, absent is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_bytes: Option<u64>,
}
/// Repeated creation with the same label returns the existing environment (200).
/// Prepared forms belong to one provider; cross-provider use is Refused.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ProvisionRequest {
    #[serde(deserialize_with = "validation::nonempty_string")]
    #[schema(min_length = 1)]
    pub label: String,
    pub prepared: Prepared,
    pub size: Size,
    #[serde(default)]
    pub egress: EgressRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_public_key: Option<String>,
    /// Storage to mount, each already made, in the module's terms.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mounts: Vec<Mount>,
    /// The devices to lend it; it is given no other.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceRequest>,
    /// How far beyond the machine's memory it may be made: one the instance
    /// allows; absent, its default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overcommit: Option<Overcommit>,
    /// Who asks, as drydockd tells its hosts, for the module to record with
    /// the environment. drydockd takes it from the connection and refuses a
    /// client's request that states one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>, pattern = "^(local|tender-[A-Za-z0-9]+)$")]
    pub caller: Option<Caller>,
}
impl ProvisionRequest {
    /// Whether `environment` is the one this request names: its label, made
    /// for the same caller.
    pub fn names(&self, environment: &Environment) -> bool {
        environment.label.as_deref() == Some(self.label.as_str()) && self.owns(environment.caller.as_ref())
    }
    /// Whether what `recorded` made is this request's caller's.
    pub fn owns(&self, recorded: Option<&Caller>) -> bool {
        self.caller.as_ref().unwrap_or(&Caller::Local).owns(recorded)
    }
    /// What a name or an id made from the label is made from. Labels are each
    /// caller's own, so another Tender instance's same label makes another
    /// name; the local caller's is the label alone, as it was before callers
    /// were recorded.
    pub fn holder(&self) -> String {
        holder(&self.label, self.caller.as_ref())
    }
}
/// See [`ProvisionRequest::holder`]: the same, of an environment's label and caller.
pub fn holder(label: &str, caller: Option<&Caller>) -> String {
    match caller {
        None | Some(Caller::Local) => label.to_owned(),
        Some(caller) => format!("{label}\0{caller}"),
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Environment {
    pub id: String,
    /// Unlabelled resources are listable, inspectable and destroyable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Who it was made for. Absent when that is not known: it was made before
    /// drydock recorded callers, or not by drydock, or where the vendor keeps
    /// no record of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>, pattern = "^(local|tender-[A-Za-z0-9]+)$")]
    pub caller: Option<Caller>,
    pub provider: String,
    pub state: Observation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted_size: Option<Size>,
    pub egress: Enforcement,
    /// The platform the environment runs, when the provider records it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
    /// True only when this observation measured the egress claim.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub egress_measured: bool,
    /// Opaque effective-policy identity, when the provider supports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress_policy: Option<String>,
    /// When the provider observed this state, if it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub timestamp: Option<Timestamp>,
    /// What the vendor itself reports, beside the coarse `state`, from
    /// modules that report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<VendorState>,
    /// What the engine or vendor reports mounted; absent where the module
    /// cannot observe mounts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mounts: Option<Vec<Mounted>>,
    /// The user the environment's image declares (its config's `User`), as the
    /// image writes it: a name or a uid, with an optional `:group`. Empty where
    /// the image declares none; absent where the module does not report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_user: Option<String>,
    /// The resources its engine reports it runs with and has used, on an
    /// inspect; absent where the module reads none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<Resources>,
    /// The devices it was given.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<GivenDevice>,
    /// The room on its filesystems, as its agent last said. Server only, and
    /// absent while the server holds no connection to that agent: it holds one
    /// to a vessel with a standing exposure or captured egress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<DiskReport>,
}
/// What an engine reports of one environment's resources. Each is absent when
/// the engine does not state it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Resources {
    /// Memory in use now, its page cache included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_limit_bytes: Option<u64>,
    /// Swap it may use beside its memory limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_limit_bytes: Option<u64>,
    /// Its CPU weight beside others on the machine, as Docker's CPU shares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_shares: Option<u64>,
    /// The systemd slice it runs in, when it was put in one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice: Option<String>,
    /// Whether a process of it was killed for memory since it last started,
    /// under its own limit or one above it. It may run on: a build in it can
    /// be killed without its main process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_of_memory: Option<bool>,
    /// The exit code of its main process, once it has exited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    /// The systemd unit it ran in, once its main process was killed and its
    /// engine does not say why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killed_unit: Option<String>,
    /// The words of its machine's journal that systemd-oomd killed that unit,
    /// as it does when the machine or a slice runs short of memory. Server
    /// only, and absent where the journal says nothing or cannot be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oomd_kill: Option<String>,
}
/// A systemd unit whose processes were killed, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EndedUnit {
    pub unit: String,
    pub at: Timestamp,
}
/// An environment in the vendor's own words.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct VendorState {
    /// The vendor's state name, as it gives it.
    pub state: String,
    /// The vendor's explanation of that state, when it gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The vendor-side tags, as read back; absent when they were not read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<BTreeMap<String, String>>,
}
impl Environment {
    /// The observation without its evidence fields, for comparing states.
    pub fn without_evidence(&self) -> Self {
        Self { egress_measured: false, egress_policy: None, timestamp: None, resources: None, disk: None, ..self.clone() }
    }
    /// Neither gone nor being destroyed. A vendor may keep listing an
    /// environment in either state for a while.
    pub fn live(&self) -> bool {
        !matches!(self.state, Observation::Gone { .. } | Observation::Transitioning { phase: TransitionPhase::Destroying })
    }
}
/// An OCI platform: `os` and `architecture` by OCI names (`linux`, `amd64`,
/// `arm64`), each 1 to 32 lowercase letters or digits. They become agent build
/// file and variable names, so decoding refuses anything else.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
pub struct Platform {
    #[serde(deserialize_with = "validation::platform_part")]
    #[schema(pattern = "^[a-z0-9]{1,32}$")]
    pub os: String,
    #[serde(deserialize_with = "validation::platform_part")]
    #[schema(pattern = "^[a-z0-9]{1,32}$")]
    pub architecture: String,
}
impl Platform {
    pub fn new(os: impl Into<String>, architecture: impl Into<String>) -> Self {
        Self { os: os.into(), architecture: architecture.into() }
    }
    /// The platform this executable was built for. Rust target names without
    /// an OCI equivalent pass through unchanged.
    pub fn current() -> Self {
        let os = match std::env::consts::OS {
            "macos" => "darwin",
            os => os,
        };
        let architecture = match std::env::consts::ARCH {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            architecture => architecture,
        };
        Self::new(os, architecture)
    }
    /// Whether both names are plain OCI names (see the type's docs).
    pub fn is_plain(&self) -> bool {
        validation::is_platform_part(&self.os) && validation::is_platform_part(&self.architecture)
    }
}
impl std::fmt::Display for Platform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.os, self.architecture)
    }
}
impl std::str::FromStr for Platform {
    type Err = String;
    /// Parses `os/architecture`, for example `linux/amd64`.
    fn from_str(text: &str) -> Result<Self, String> {
        let platform = text.split_once('/').map(|(os, architecture)| Self::new(os, architecture));
        platform.filter(Platform::is_plain).ok_or_else(|| format!("platform {text:?} must be os/architecture in lowercase OCI names"))
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reach {
    Ssh {
        endpoint: String,
        /// May contain a short-lived gateway token; always redact diagnostics.
        user: Secret,
        host_key: String,
        /// Whether this SSH server accepts remote (reverse) Unix-socket forwards.
        /// Drydock reaches the agent through a local forward alone, so it does
        /// not depend on this.
        #[serde(default)]
        reverse_forwards: bool,
    },
    /// The agent's token-gated TCP listener behind a provider's HTTP edge:
    /// drydock opens `url` (`https://`, or `http://` to a loopback address)
    /// and asks for the agent's handshake at its path and query with `token`
    /// as the Bearer; the bytes after the agent's 101 are its socket's. A
    /// credential the edge wants rides in `url`'s query or in `headers`,
    /// neither of which drydock ever shows.
    Dial {
        url: String,
        /// The agent's TCP token.
        token: Secret,
        /// Headers of the edge's own, sent with the handshake, for an edge
        /// that takes its credential in one (E2B's
        /// `e2b-traffic-access-token`). They may not replace the handshake's
        /// own (`Host`, `Connection`, `Upgrade`, `Authorization`,
        /// `Sec-WebSocket-Key`, `Sec-WebSocket-Version`).
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, Secret>,
        /// When `url`'s credential stops working, when the vendor says;
        /// absent when it does not. drydock asks for a fresh reach for each
        /// connection.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schema(format = DateTime)]
        expires_at: Option<Timestamp>,
    },
    Relay {
        path: String,
    },
}
impl Reach {
    /// Relay through the public relay route of this provider and environment.
    pub fn relay(provider: &str, id: &str) -> Self {
        let segment = |s: &str| percent_encoding::utf8_percent_encode(s, diagnostic::URL_RESERVED).to_string();
        Self::Relay { path: format!("/v1/providers/{}/environments/{}/relay", segment(provider), segment(id)) }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Observation {
    Running,
    /// `cause` is absent when the vendor does not say why, and `kept` when it
    /// does not say what the stop kept.
    Stopped {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<StopCause>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kept: Option<Kept>,
    },
    /// `cause` is absent when the vendor does not say why.
    Gone {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<GoneCause>,
    },
    Transitioning {
        phase: TransitionPhase,
    },
    Unknown {
        reason: UnknownReason,
    },
}
/// Generic phases describe progress, not billing transitions. The host retains
/// its last stable billing observation until another stable observation arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransitionPhase {
    Preparing,
    Starting,
    Stopping,
    Reconfiguring,
    Destroying,
}

/// What a stopped environment kept, as the vendor states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Kept {
    /// Its memory and its disk: resume continues its processes where they
    /// stopped.
    Memory,
    /// Its disk only: resume boots it again from its disk, and its processes
    /// and what they held in memory are gone.
    Disk,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StopCause {
    SuspendedByRequest,
    /// Paused, resident, by a client's pause.
    PausedByRequest,
    PausedByProvider,
    GuestHalted,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GoneCause {
    LifetimeCapReached,
    EvictedByProvider,
    HostOutOfMemory,
    VmmExited {
        code: i32,
    },
    GuestPoweredOff,
    /// The provider explicitly reports destruction without an attributed client request.
    DestroyedAtProvider,
    /// A previously known environment is absent from an authoritative complete list.
    MissingOnList,
    /// The provider confirmed deletion requested by the client.
    DestroyedByRequest,
    /// The parent environment this environment's instance was carried into went.
    ParentGone {
        provider: String,
        environment: String,
    },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UnknownReason {
    /// The provider explicitly reports an unknown state, without an API failure.
    ProviderStateUnknown,
    HostUnreachable,
    ProviderApiError,
    GuestUnresponsive,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TimestampSource {
    Provider,
    Adaptor,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Event {
    /// Opaque cursor to send as `since` on reconnect; resume is exclusive.
    pub cursor: String,
    pub id: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Who the environment was made for, absent when that is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>, pattern = "^(local|tender-[A-Za-z0-9]+)$")]
    pub caller: Option<Caller>,
    /// RFC 3339 timestamp.
    #[schema(format = DateTime)]
    pub timestamp: Timestamp,
    pub timestamp_source: TimestampSource,
    pub event: EventKind,
    /// The vendor's own state and reason for this transition, verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<VendorState>,
    /// How drydockd learnt of it. Absent on drydockd's own exposure events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<ObservedBy>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ObservedBy {
    pub way: ObservedWay,
    /// The vendor's delivery, for a webhook.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_id: Option<String>,
}
/// A `poll` or `reconstruction` event compares two lists: transitions
/// between them may be missed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObservedWay {
    Webhook,
    /// A line of the vendor's event stream ([`WayIn::Feed`]).
    Feed,
    VendorLog,
    LongPoll,
    Poll,
    /// A list made because events may have been lost.
    Reconstruction,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventKind {
    Created,
    /// The environment became running. The size is the vendor's, absent
    /// when it states none.
    Running {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        granted_size: Option<Size>,
    },
    /// The vendor stated a granted size for a running environment that it had
    /// not stated before, or that differs from the one it stated before. Not a
    /// state change. A size no longer stated is not a change and emits nothing.
    SizeChanged {
        granted_size: Size,
    },
    /// `kept` is what the stop kept, as [`Observation::Stopped`] states it.
    Stopped {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<StopCause>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kept: Option<Kept>,
    },
    /// Explicit pause transition, distinct from the more general stopped observation.
    Paused {
        cause: StopCause,
    },
    Resumed,
    Gone {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<GoneCause>,
    },
    /// The vendor reports a state drydock classes as on the way to another,
    /// such as stopping or destroying. Only events from the vendor carry it.
    Transitioning {
        phase: TransitionPhase,
    },
    /// Server only: an exposure was set or removed, or its `ready` changed.
    /// Live only: a replay from `since` does not repeat it, so read the
    /// exposure routes for the current state.
    Exposure {
        direction: Direction,
        name: String,
        ready: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<ExposureError>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        removed: bool,
    },
    /// Server only: egress capture was set or turned off, or its `ready`
    /// changed, as after the agent restarted and was configured again. Live
    /// only, as an exposure's is: read `…/egress` for the current state.
    Egress {
        ready: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<ExposureError>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        removed: bool,
    },
    /// Server only: one of the vessel's filesystems became low on space, or
    /// stopped being so; its `low` says which. Sent for the vessels whose
    /// [`Environment::disk`] is stated. Live only, as an exposure's is: read
    /// that for the current state.
    DiskSpace {
        #[serde(default)]
        filesystem: Filesystem,
    },
    /// Server only: what the event's provider declares changed, its readiness
    /// and the devices it lends included, or the provider came or went. It is
    /// about no environment, so the event's `id` is empty. Live only, as an
    /// exposure's is: read the provider for what it declares now.
    Declared,
}
/// Server only, on `GET /v1/room`: something a machine held for an environment
/// was given up, so a provision refused there for want of room may fit now.
/// It names no environment, so every caller that sees the instance is told,
/// whoever's environment went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomFreed {
    /// An instance on that machine.
    pub provider: String,
}

/// Hosts unable to replay emit a snapshot marking the gap. Inventory is complete
/// only for providers absent from `unavailable_providers`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
// Records are read one at a time off a stream; boxing the event buys nothing.
#[allow(clippy::large_enum_variant)]
pub enum ObserveRecord {
    Event {
        event: Event,
    },
    Snapshot {
        cursor: String,
        environments: Vec<Environment>,
        /// Providers omitted from this snapshot. Preserve their previous inventory;
        /// omission must not be interpreted as deletion or a billing transition.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        unavailable_providers: BTreeMap<String, ProtocolError>,
    },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(try_from = "UncheckedPeriod")]
pub struct Period {
    #[schema(format = DateTime)]
    start: Timestamp,
    #[schema(format = DateTime)]
    end: Timestamp,
}
/// Initial provider-neutral vocabulary. Adding a resource is a protocol change,
/// rather than inventing provider-specific encodings inside resource names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResourceKind {
    Cpu,
    Memory,
    Disk,
    Gpu,
    SnapshotStorage,
    VolumeStorage,
    Environments,
}

impl ResourceKind {
    /// Initial vocabulary's capacity and integrated-usage UCUM units.
    pub fn accepts_unit(self, unit: &str) -> bool {
        match self {
            Self::Cpu => matches!(unit, "{vCPU}" | "{vCPU}.s"),
            Self::Memory | Self::Disk | Self::SnapshotStorage | Self::VolumeStorage => matches!(unit, "By" | "By.s"),
            // A device's own memory is a row of its own, its class the device's name.
            Self::Gpu => matches!(unit, "{GPU}" | "{GPU}.s" | "By" | "By.s"),
            Self::Environments => matches!(unit, "1" | "s"),
        }
    }
}
/// UCUM code. Providers use `By`, `By.s`, `{vCPU}`, `{vCPU}.s`,
/// `{GPU}.s`, and `1` for dimensionless counts. New resource variants require
/// a protocol version bump; scope ids are opaque to consumers.
pub type ResourceUnit = String;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Quantity {
    pub amount: f64,
    pub unit: ResourceUnit,
}

/// Currency is explicit, e.g. USD or EUR; the field name fixes no currency.
/// A missing cost is unknown, whereas an amount of zero is a known zero cost.
/// The amount is the vendor's own number text, which may carry an exponent
/// (`1.5e-7`); it never passes through binary floating point.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Cost {
    #[serde(deserialize_with = "decimal_amount")]
    pub amount: String,
    pub currency: String,
}

/// Aggregated usage must say what population it measured. In particular,
/// organisation totals cannot prove that one suspended environment stopped billing.
/// Organization and environment IDs are provider-opaque; consumers only compare them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UsageScope {
    Provider,
    Organization { id: String },
    Environment { id: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct UsageMeasurements {
    pub scope: UsageScope,
    pub resources: BTreeMap<ResourceKind, Quantity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
}

/// Retain the original sandbox-hours-by-size slice. Optional measurements can
/// reconcile other provider data without fabricating a distribution over sizes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Usage {
    pub period: Period,
    pub environment_hours: Vec<SizeUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurements: Option<UsageMeasurements>,
}

/// Scope is data, never an opaque "region/class/resource" string. Missing scope
/// components mean the provider reports the resource at a broader scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct QuotaKey {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    pub resource: ResourceKind,
}

/// The same unit applies to current use and limit. Unknown limits stay unknown.
/// A vector of these rows keeps structured keys representable as ordinary JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ResourceQuota {
    pub key: QuotaKey,
    pub unit: ResourceUnit,
    /// Absent when not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_use: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
}

/// Nonnegative decimal money, as a JSON number's text: digits, an optional
/// fraction and an optional exponent. Never NaN or a binary float.
fn decimal_amount<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = String::deserialize(d)?;
    let (mantissa, exponent) = value.split_once(['e', 'E']).unwrap_or((&value, "0"));
    let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
    if !valid_decimal(mantissa) || exponent.is_empty() || !exponent.bytes().all(|b| b.is_ascii_digit()) {
        return Err(serde::de::Error::custom("expected a nonnegative decimal number"));
    }
    Ok(value)
}
pub fn valid_decimal(value: &str) -> bool {
    let mut parts = value.split('.');
    let integer = parts.next().unwrap_or("");
    !integer.is_empty()
        && integer.bytes().all(|b| b.is_ascii_digit())
        && parts.next().is_none_or(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        && parts.next().is_none()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SizeUsage {
    pub size: Size,
    pub hours: f64,
}
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Quota {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<ResourceQuota>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits_remaining: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit_unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency_in_use: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency_limit: Option<u64>,
    /// The memory of the machine the environments run on, from an instance
    /// that declares `machine_memory`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_memory: Option<MachineMemory>,
}
/// What a machine of the user's own has for environments to share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MachineMemory {
    /// The most memory every environment on the machine may hold together.
    pub limit_bytes: u64,
    /// An environment here gets the whole machine, whatever size it asks for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
}
impl Quota {
    /// The CPU and memory rows of a machine with these environments on it:
    /// the sizes granted to those drydock made, running or not, as in use. A
    /// size nobody can read leaves its sum unstated rather than short.
    pub fn granted<'a>(environments: impl IntoIterator<Item = &'a Environment>, cpus: Option<f64>, memory_bytes: Option<u64>) -> Self {
        let made = environments.into_iter().filter(|e| e.label.is_some() && !matches!(e.state, Observation::Gone { .. }));
        let sizes: Option<Vec<&Size>> = made.map(|e| e.granted_size.as_ref()).collect();
        let row = |resource, unit: &str, in_use: Option<f64>, limit| ResourceQuota {
            key: QuotaKey { region: None, class: None, resource },
            unit: unit.into(),
            in_use,
            limit,
        };
        let sum = |of: fn(&Size) -> f64| sizes.as_ref().map(|sizes| sizes.iter().map(|s| of(s)).sum());
        Self {
            resources: vec![
                row(ResourceKind::Cpu, "{vCPU}", sum(|s| s.cpus), cpus),
                row(ResourceKind::Memory, "By", sum(|s| s.memory_bytes as f64), memory_bytes.map(|bytes| bytes as f64)),
            ],
            ..Self::default()
        }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ExecRequest {
    #[serde(deserialize_with = "validation::command")]
    #[schema(min_items = 1)]
    pub command: Vec<String>,
    /// Who the process runs as, `uid:gid`; absent, root in the vessel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>, pattern = "^[0-9]+:[0-9]+$")]
    pub user: Option<User>,
}
/// Where the files port puts one file in a guest: an absolute, normal path
/// (parents are made, an existing file is replaced) and its read, write and
/// execute bits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(try_from = "validation::UncheckedGuestFile")]
pub struct GuestFile {
    #[schema(pattern = "^/")]
    pub path: String,
    #[schema(maximum = 511)]
    pub mode: u32,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ResumeToken {
    pub token: Secret,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Export {
    pub reference: String,
}
/// The answer to a failed provision: the error, and what it left at the
/// vendor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProvisionFailure {
    #[serde(flatten)]
    pub error: ProtocolError,
    pub left: Left,
}
/// What a failed provision left at the vendor. Nothing removes what it left:
/// it stays listed under the request's label, a provision under that label
/// takes it up, and destroy removes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Left {
    /// The vendor made this environment before a later step failed. It names
    /// its provider, as the request path did, so that it is the whole of what
    /// destroy needs.
    Made { provider: String, id: String },
    /// A carry started this service in its parent environment; it runs until the client stops it.
    Service(Box<LeftService>),
    /// The vendor made nothing.
    None,
    /// Whether the vendor made anything cannot be known: its answer to the
    /// create was lost.
    Unknown,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LeftService {
    pub provider: String,
    pub id: String,
    pub name: String,
}
impl ProvisionFailure {
    pub fn made(error: ProtocolError, provider: &str, id: &str) -> Self {
        Self { error, left: Left::Made { provider: provider.to_owned(), id: id.to_owned() } }
    }
    pub fn unknown(error: ProtocolError) -> Self {
        Self { error, left: Left::Unknown }
    }
    /// The failure of the vendor call that creates the environment: a
    /// refusal, a rate limit or quota included, made nothing, and any other
    /// failure may have.
    pub fn creating(error: ProtocolError) -> Self {
        match error {
            ProtocolError::NotFound { .. }
            | ProtocolError::MethodNotAllowed { .. }
            | ProtocolError::Conflict { .. }
            | ProtocolError::Refused { .. }
            | ProtocolError::ImageRefused { .. }
            | ProtocolError::RateLimited { .. }
            | ProtocolError::QuotaExhausted { .. }
            | ProtocolError::CredentialRejected { .. } => error.into(),
            ProtocolError::StorageFull { .. }
            | ProtocolError::Unavailable { .. }
            | ProtocolError::CommandFailed { .. }
            | ProtocolError::Internal { .. } => Self::unknown(error),
        }
    }
}
/// A failure before the vendor was asked to create anything.
impl From<ProtocolError> for ProvisionFailure {
    fn from(error: ProtocolError) -> Self {
        Self { error, left: Left::None }
    }
}
impl std::fmt::Display for ProvisionFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.error, self.left)
    }
}
/// What a failure's text adds after the error: nothing when nothing was left.
impl std::fmt::Display for Left {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Left::Made { provider, id } => write!(f, "; left environment {id} of provider {provider}"),
            Left::Service(s) => write!(f, "; left service {} running in environment {} of provider {}", s.name, s.id, s.provider),
            Left::None => Ok(()),
            Left::Unknown => write!(f, "; whether the vendor made an environment is unknown"),
        }
    }
}
/// Adaptors never retry. Internal preserves the vendor's raw error text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProtocolError {
    NotFound {
        reason: String,
        /// What was not found, where the route says.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        missing: Option<Missing>,
    },
    MethodNotAllowed {
        reason: String,
    },
    /// Something else is already where the request puts its own.
    Conflict {
        reason: String,
    },
    Refused {
        reason: String,
    },
    /// The vessel's disk has no room for what the request writes there. The
    /// same request may succeed once there is.
    StorageFull {
        reason: String,
    },
    /// A refusal of the image itself, or of how it was to reach the provider.
    ImageRefused {
        reason: String,
        refusal: ImageRefusal,
    },
    Unavailable {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_after: Option<u64>,
        /// Bounded provider/transport detail, masked for credentials by the host.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        // Plain text has no type-level redaction: host boundaries must apply
        // DiagnosticMasker before serializing or logging provider explanations.
        provider_error: Option<String>,
    },
    RateLimited {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_after: Option<u64>,
    },
    QuotaExhausted {
        reason: String,
        /// What there was no room for, dimension by dimension, where the
        /// refuser counts it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        refusals: Vec<RefusedDimension>,
    },
    CredentialRejected {
        reason: String,
    },
    /// A completed guest command failed, distinct from a vendor/transport outage.
    CommandFailed {
        reason: String,
        exit_code: i32,
        /// Vendor-merged guest output. Sensitive diagnostics; never log it.
        output: Secret,
    },
    Internal {
        reason: String,
        /// Provider explanation, masked for credentials before leaving the host.
        // Plain text has no type-level redaction: host boundaries must apply
        // DiagnosticMasker before serializing or logging provider explanations.
        provider_error: String,
    },
}

/// What a `not_found` did not find.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Missing {
    Provider,
    Environment,
    Mount,
}

#[derive(Deserialize)]
struct UncheckedPeriod {
    start: Timestamp,
    end: Timestamp,
}
impl TryFrom<UncheckedPeriod> for Period {
    type Error = &'static str;
    fn try_from(raw: UncheckedPeriod) -> Result<Self, Self::Error> {
        Self::new(raw.start, raw.end)
    }
}
impl ProtocolError {
    pub fn not_found(reason: impl Into<String>) -> Self {
        Self::NotFound { reason: reason.into(), missing: None }
    }
    /// The route's provider is not one drydock holds.
    pub fn unknown_provider() -> Self {
        Self::NotFound { reason: "unknown provider".into(), missing: Some(Missing::Provider) }
    }
    /// Retryable unavailability without sensitive provider diagnostics.
    pub fn unavailable(reason: impl Into<String>, retry_after: Option<u64>) -> Self {
        Self::Unavailable { provider_error: None, reason: reason.into(), retry_after }
    }

    /// The same error, its reason saying what was being done: `"{doing}: {reason}"`.
    pub fn context(mut self, doing: &str) -> Self {
        let reason = self.reason_mut();
        *reason = format!("{doing}: {reason}");
        self
    }
    pub fn into_reason(mut self) -> String {
        std::mem::take(self.reason_mut())
    }
    fn reason_mut(&mut self) -> &mut String {
        let (Self::NotFound { reason, .. }
        | Self::MethodNotAllowed { reason }
        | Self::Conflict { reason }
        | Self::StorageFull { reason }
        | Self::Refused { reason }
        | Self::ImageRefused { reason, .. }
        | Self::Unavailable { reason, .. }
        | Self::RateLimited { reason, .. }
        | Self::QuotaExhausted { reason, .. }
        | Self::CredentialRejected { reason }
        | Self::CommandFailed { reason, .. }
        | Self::Internal { reason, .. }) = self;
        reason
    }

    /// Static diagnostics label; never exposes vendor error text.
    pub const fn class(&self) -> &'static str {
        match self {
            Self::NotFound { .. } => "not_found",
            Self::MethodNotAllowed { .. } => "method_not_allowed",
            Self::Conflict { .. } => "conflict",
            Self::StorageFull { .. } => "storage_full",
            Self::Refused { .. } => "refused",
            Self::ImageRefused { .. } => "image_refused",
            Self::Unavailable { .. } => "unavailable",
            Self::RateLimited { .. } => "rate_limited",
            Self::QuotaExhausted { .. } => "quota_exhausted",
            Self::CredentialRejected { .. } => "credential_rejected",
            Self::CommandFailed { .. } => "command_failed",
            Self::Internal { .. } => "internal",
        }
    }

    /// HTTP status is part of the shared wire contract, independent of a host framework.
    pub const fn status(&self) -> u16 {
        match self {
            Self::Refused { .. } | Self::ImageRefused { .. } => 422,
            Self::NotFound { .. } => 404,
            Self::MethodNotAllowed { .. } => 405,
            Self::Conflict { .. } => 409,
            Self::StorageFull { .. } => 507,
            Self::Unavailable { .. } => 503,
            Self::RateLimited { .. } => 429,
            Self::QuotaExhausted { .. } => 402,
            Self::CredentialRejected { .. } => 502,
            Self::CommandFailed { .. } => 424,
            Self::Internal { .. } => 500,
        }
    }
    pub const fn retry_after(&self) -> Option<u64> {
        match self {
            Self::Unavailable { retry_after, .. } | Self::RateLimited { retry_after, .. } => *retry_after,
            _ => None,
        }
    }
}

impl std::fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let reason = match self {
            Self::NotFound { reason, .. }
            | Self::MethodNotAllowed { reason }
            | Self::Conflict { reason }
            | Self::StorageFull { reason }
            | Self::Refused { reason }
            | Self::ImageRefused { reason, .. }
            | Self::Unavailable { reason, .. }
            | Self::RateLimited { reason, .. }
            | Self::QuotaExhausted { reason, .. }
            | Self::CredentialRejected { reason }
            | Self::CommandFailed { reason, .. }
            | Self::Internal { reason, .. } => reason,
        };
        write!(f, "{}: {}", self.class(), diagnostic::LogText(reason))?;
        match self {
            Self::Internal { provider_error, .. } => write!(f, "; {}", diagnostic::LogText(provider_error)),
            Self::Unavailable { provider_error: Some(detail), .. } => write!(f, "; {}", diagnostic::LogText(detail)),
            _ => Ok(()),
        }
    }
}
