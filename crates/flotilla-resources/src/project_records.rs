//! Projects as the engine holds them: the port a project's readers use by its name, served over
//! the decided store. There is no listing.

use crate::{engine_records::Record, Project};

/// The Project port. A name several homes declare reads as this home's declaration, else the
/// lexically first home's.
#[async_trait::async_trait]
pub trait ProjectRecords: Send + Sync {
    /// The project declared as `name`.
    async fn project(&self, name: &str) -> Result<Option<Record<Project>>, String>;
}
