use chrono::{DateTime, Utc};
use flotilla_protocol::LifecycleReading;
use serde::{Deserialize, Serialize};

pub const ACTUATOR_SOURCE_ROOT_ANNOTATION: &str = "flotilla.work/actuator-source-root";

/// What a vessel is doing, judged from its launch and its crew's sessions; stored nowhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, flotilla_schema::Describe)]
pub enum VesselPhase {
    #[shape(level = "neutral")]
    Pending,
    #[shape(level = "warn")]
    Provisioning,
    #[shape(level = "ok")]
    Ready,
    #[shape(level = "warn")]
    Interrupted,
    #[shape(level = "warn")]
    Lost,
    #[shape(level = "critical")]
    Failed,
    /// Ended on purpose: its lease was given back. No stored record holds it; the engine's
    /// reading is its only source.
    #[shape(level = "neutral")]
    Released,
}

/// Whether a vessel's backing runs or is suspended, and since when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VesselPower {
    pub state: VesselPowerState,
    pub since: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VesselPowerState {
    Running,
    /// Suspended with its memory kept, waiting for a delivery.
    Suspended,
}

/// How a drydock vessel's checkout reached it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "storage", rename_all = "snake_case")]
pub enum VesselStorage {
    /// Its provider mounted these paths of a host worktree, each at its own path.
    HostWorktree { mounted: Vec<String> },
    /// It cloned its checkouts inside the vessel.
    Cloned,
}

impl VesselStorage {
    /// What a drydock launch's provider descriptor records of its mounts.
    pub fn of(descriptor: &crate::EnvironmentProviderDescriptor) -> Self {
        match descriptor.mounted.is_empty() {
            true => Self::Cloned,
            false => Self::HostWorktree { mounted: descriptor.mounted.clone() },
        }
    }
}

impl VesselPhase {
    /// The phase the engine's reading decides.
    pub fn from_reading(reading: &LifecycleReading) -> Self {
        match reading {
            LifecycleReading::Lost { .. } => Self::Lost,
            LifecycleReading::Released => Self::Released,
            // Exhaustion is the failed judgement; the engine's GiveUp write follows it.
            LifecycleReading::Failed { .. } | LifecycleReading::GaveUp { .. } | LifecycleReading::Exhausted { .. } => Self::Failed,
            LifecycleReading::Ready { .. } => Self::Ready,
            LifecycleReading::InProgress | LifecycleReading::Retrying { .. } => Self::Provisioning,
        }
    }
}

/// Name a convoy Vessel `<convoy>-<vessel>`: the name its work's launches are of.
pub fn vessel_resource_name(convoy_name: &str, vessel: &str) -> String {
    format!("{convoy_name}-{vessel}")
}
