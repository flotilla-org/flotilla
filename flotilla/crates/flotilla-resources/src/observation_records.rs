//! Change requests and issues as the engine holds them: the port a condition's reader uses by the
//! record's name, served over the decided store. There is no listing.

use crate::{engine_records::Record, ChangeRequest, Issue};

/// The observation port. A name several homes' observers hold reads as this home's record, else
/// the lexically first home's.
#[async_trait::async_trait]
pub trait ObservationRecords: Send + Sync {
    /// The change request recorded as `name`.
    async fn change_request(&self, name: &str) -> Result<Option<Record<ChangeRequest>>, String>;
    /// The issue recorded as `name`.
    async fn issue(&self, name: &str) -> Result<Option<Record<Issue>>, String>;
}
