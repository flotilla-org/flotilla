//! What a vessel's agent says of the room on its filesystems. A size nobody
//! could read is absent, never zero, and so is anything a peer of another
//! release does not state.
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// A vessel's filesystems, as its agent last read them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DiskReport {
    /// When, in Unix milliseconds by the vessel's clock. Absent before the
    /// first reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at_ms: Option<u64>,
    /// Each filesystem that matters once, whatever it holds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filesystems: Vec<Filesystem>,
    /// The space kept for the system's own writes, or why there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserved: Option<ReservedSpace>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Filesystem {
    /// The path it was read at: that of the first thing it `holds`.
    #[serde(default)]
    pub path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<Holding>,
    /// Absent when it could not be read; `error` then says why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_bytes: Option<u64>,
    /// What a user other than root can still write. A filesystem that keeps
    /// blocks back for root has less of it than size less used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
    /// Whether it is low on space. Absent when that is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low: Option<bool>,
    /// It is low once `free_bytes` is below this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_below_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
/// What makes a filesystem matter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Holding {
    Root,
    Workspace,
    /// The agent's executable, store, and service logs.
    AgentState,
    /// Something a later release names.
    #[serde(other)]
    Other,
}
/// A small filesystem that a vessel's builds do not write to, for what must
/// be written even when its disks are full: credentials, and the state of the
/// agent and of its clients.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ReservedSpace {
    /// A directory on it. Absent when the vessel has none; `reason` then says why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}
impl ReservedSpace {
    /// Where a provider mounts it, and where an agent that may mounts its own.
    pub const PATH: &str = "/run/drydock-reserved";
}
/// What an agent is to watch, and when space is low: when less is free than
/// `low_percent` of the filesystem or than `low_bytes`, whichever is more. So
/// that a small filesystem is not low when empty, `low_bytes` counts for at
/// most half of it. Both zero, nothing is ever low.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DiskWatch {
    /// Where the vessel's work is; absent, [`DiskWatch::WORKSPACE`]. One not made yet is read where it would be.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Absent, [`DiskWatch::LOW_PERCENT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(maximum = 100)]
    pub low_percent: Option<u8>,
    /// Absent, [`DiskWatch::LOW_BYTES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_bytes: Option<u64>,
}
impl DiskWatch {
    pub const WORKSPACE: &str = "/workspace";
    pub const LOW_PERCENT: u8 = 10;
    pub const LOW_BYTES: u64 = 512 << 20;
    /// The free space below which a filesystem of `size` bytes is low.
    pub fn low_below(&self, size: u64) -> u64 {
        let share = u128::from(size) * u128::from(self.low_percent.unwrap_or(Self::LOW_PERCENT)) / 100;
        (share as u64).max(self.low_bytes.unwrap_or(Self::LOW_BYTES).min(size / 2))
    }
}
