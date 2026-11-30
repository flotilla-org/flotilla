//! Artifacts as the engine holds them: the port an artifact's readers use by its name, served over
//! the decided store. There is no listing.

use futures::stream::BoxStream;

use crate::{engine_records::Record, Artifact};

/// The Artifact port. A name several homes hold reads as this home's record, else the lexically
/// first home's.
#[async_trait::async_trait]
pub trait ArtifactRecords: Send + Sync {
    /// The artifact named `name`.
    async fn artifact(&self, name: &str) -> Result<Option<Record<Artifact>>, String>;
    /// Ticks as artifacts change, from now on.
    async fn changes(&self) -> Result<BoxStream<'_, ()>, String>;
}
