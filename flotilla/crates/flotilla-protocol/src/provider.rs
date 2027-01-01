//! Data-only provider declarations shared by stored resources and runtimes.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentClass {
    HostDirect,
    Container,
    MicroVm,
    CloudSandbox,
    Dummy,
}

/// Implementation names are open; identity never selects runtime behaviour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderKind {
    pub class: EnvironmentClass,
    pub implementation: String,
}

impl ProviderKind {
    pub fn new(class: EnvironmentClass, implementation: impl Into<String>) -> Self {
        Self { class, implementation: implementation.into() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialMode {
    Frozen,
    Pushed,
    Shared,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckoutStrategy {
    HostWorktree,
    HostClone,
    CloneInVessel,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EgressRoute {
    #[default]
    None,
    ExplicitProxy,
    TransparentProxy,
    Open,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EgressEnforcement {
    Enforced,
    #[default]
    Advisory,
}

/// What a provider reports it chose to reach a vessel's agent: the provider,
/// the connection mode and where the vessel lives. Flotilla records and shows
/// it, and never branches on it (#3980 contract 9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, flotilla_schema::Shaped)]
pub struct AgentConnectionReport {
    /// The provider instance.
    pub provider: String,
    /// The provider's module, such as `daytona`.
    pub module: String,
    /// The provider's own ID for the vessel.
    pub vessel: String,
    /// The endpoint the agent is reached through, without credentials.
    pub endpoint: String,
    /// The connection mode, such as `reverse_forward` or `local_forward`.
    pub mode: String,
}

impl std::fmt::Display for AgentConnectionReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} via {} to {} vessel {} (provider {})", self.mode, self.endpoint, self.module, self.vessel, self.provider)
    }
}

/// Data consumed without branching on a runtime name or class. Unsupported
/// operations default closed. Optional operation traits remain instance-owned.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderCapabilities {
    pub material_modes: Vec<MaterialMode>,
    pub checkout_strategies: Vec<CheckoutStrategy>,
    pub workspace_root: PathBuf,
    pub reference_root: Option<PathBuf>,
    pub suspend_resume: bool,
    pub export: bool,
    pub egress_route: EgressRoute,
    pub egress_enforcement: EgressEnforcement,
    pub fallback_runner: bool,
    pub receives_host_tools: bool,
    pub per_vessel: bool,
    /// Vessels run on the controller host's own filesystem: a guest path is a
    /// host path, so each vessel's layer goes below paths it can write, never
    /// at a container's fixed locations.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub host_filesystem: bool,
    /// The flotilla host name of the machine whose filesystem the provider's host
    /// paths name, so admission can match it against a host; absent unless the
    /// provider mounts host paths.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub storage_host: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderAdvertisement {
    pub instance: String,
    pub kind: Option<ProviderKind>,
    pub capabilities: ProviderCapabilities,
    pub readiness: ProviderReadiness,
    /// The drydockd serving the instance, for a drydock provider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drydock: Option<PublicationId>,
    /// For an instance whose vessels run captured: the proxy they use, and why it cannot be used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture: Option<ProviderCapture>,
}

/// A captured instance's proxy, as its host found it when it advertised.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapture {
    /// The Tender scope the proxy publishes `purser/proxy` and `purser/control` under.
    pub purser: String,
    /// Why no vessel can be captured here: its provider cannot capture, or the scope does not
    /// resolve. Absent when it can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unmet: Option<String>,
}

/// A Tender publication's identity: a drydockd is named by the one it serves its API under.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicationId {
    pub scope: String,
    pub name: String,
}

impl std::fmt::Display for PublicationId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.scope, self.name)
    }
}

/// What a vessel asks of the drydock instance that would make it.
#[derive(Debug, Clone, Default, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct VesselAsk {
    pub cpus: u32,
    pub memory_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_bytes: Option<u64>,
    /// The devices its work takes, by the names the instance offers them under.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
}

/// Asks a drydock instance whether it has room for `vessel`, with those of `beside` made there too.
#[derive(Debug, Clone, Default, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct RoomAsk {
    pub vessel: VesselAsk,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub beside: Vec<VesselAsk>,
}

/// Whether a drydock instance would take a vessel, as its drydockd said when it was asked. Nothing
/// is held for the asker, so the provision may still come to another answer.
#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum Room {
    Yes,
    No {
        /// drydockd's own words.
        reason: String,
        /// No vessel's end would change it: the instance has less than is asked, or forbids it.
        #[serde(default)]
        lasting: bool,
    },
    /// Neither: drydockd cannot know, did not answer, or is older than the question.
    Unknown {
        reason: String,
    },
}

impl Room {
    /// Why it is not a plain yes, for a person choosing a machine.
    pub fn why_not(&self) -> Option<String> {
        match self {
            Self::Yes => None,
            Self::No { reason, .. } => Some(format!("no room: {reason}")),
            Self::Unknown { reason } => Some(format!("not known to have room: {reason}")),
        }
    }
}

/// Readiness is observed on the advertising host, including cloud credentials.
/// Omitted readiness is unknown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ProviderReadiness {
    Ready,
    MissingTool { reason: String },
    MissingCredential { reason: String },
    Unknown { reason: String },
}

impl Default for ProviderReadiness {
    fn default() -> Self {
        Self::Unknown { reason: "provider readiness not observed".into() }
    }
}
