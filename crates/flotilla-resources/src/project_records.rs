//! Projects as the engine holds them: the port a project's readers use by its name, served over
//! the decided store. There is no listing.

use futures::stream::BoxStream;

use crate::{engine_records::Record, Project};

/// The Project port. A name several homes declare reads as this home's declaration, else the
/// lexically first home's.
#[async_trait::async_trait]
pub trait ProjectRecords: Send + Sync {
    /// The project declared as `name`.
    async fn project(&self, name: &str) -> Result<Option<Record<Project>>, String>;
    /// Ticks as projects change, from now on.
    async fn changes(&self) -> Result<BoxStream<'_, ()>, String>;
}
