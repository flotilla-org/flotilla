//! What crosses as JSON and is not one of drydock-protocol's records.
use drydock_protocol::*;
use serde::{Deserialize, Serialize};

/// What a copy is started with.
#[derive(Serialize, Deserialize)]
pub struct Start {
    /// The module the settings ask for, which the file must hold.
    pub module: String,
    /// The configured provider's name.
    pub name: String,
    pub configuration: ProviderConfiguration,
    /// What another copy's `handover` answered.
    pub state: Option<serde_json::Value>,
    /// What to log, as `RUST_LOG` says it.
    pub log: String,
}
/// What drydock-provider's traits answer at once, so that drydock-host asks ahead.
#[derive(Clone, Serialize, Deserialize)]
pub struct Facts {
    pub capabilities: Capabilities,
    pub ways_in: Vec<WayIn>,
    pub readiness: Readiness,
    pub rate_limits: Vec<RateLimit>,
    pub devices: Vec<OfferedDevice>,
    pub time_limits: Vec<TimeLimit>,
    pub ports: Ports,
    /// The ports that `ports` does not state.
    pub mounts: bool,
    pub events: bool,
}
/// A provision's answer.
#[derive(Serialize, Deserialize)]
pub struct Provided {
    pub created: bool,
    pub environment: Environment,
}
