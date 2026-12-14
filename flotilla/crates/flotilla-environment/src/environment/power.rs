//! Suspending a vessel's backing with its processes and memory kept, and resuming it.

use async_trait::async_trait;

pub use super::agent::client::{Activity, ProcessTree};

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
