//! Suspending a vessel's backing with its processes and memory kept, and resuming it.

use async_trait::async_trait;

/// The agent's latest sample of process activity in the vessel: facts, judged by the caller.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    /// Whether the agent observed the vessel's processes; when not, `trees` says nothing.
    pub observed: bool,
    /// When the sample was taken, in Unix milliseconds; absent before the first.
    pub sampled_at_ms: Option<u64>,
    pub trees: Vec<ProcessTree>,
}
/// One process tree in a sample, named by its root's PID and start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessTree {
    pub pid: u32,
    pub started_at_ms: u64,
    pub argv: Vec<String>,
    /// CPU time the tree has used, in milliseconds; it drops when a process leaves the tree.
    pub cpu_ms: u64,
    /// The latest sample at which the tree had used CPU; absent is unknown, not idle.
    pub last_active_at_ms: Option<u64>,
}

/// A backing its provider can suspend with its memory kept. Each operation answers once the
/// provider has settled into its new state.
#[async_trait]
pub trait VesselPower: Send + Sync {
    /// The vessel agent's latest sample of process activity.
    async fn activity(&self) -> Result<Activity, String>;
    /// Answers once the provider has stopped the backing.
    async fn suspend(&self) -> Result<(), String>;
    /// Answers once the provider runs the backing again and its agent answers.
    async fn resume(&self) -> Result<(), String>;
}
