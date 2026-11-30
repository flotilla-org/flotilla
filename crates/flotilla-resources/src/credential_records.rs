//! Credential declarations and grants as the engine holds them: the port their controllers follow,
//! served over the decided store.
//!
//! A follower is told what changed and reads what it needs by key. There is no listing.

use futures::stream::BoxStream;

use crate::{CredentialGrantSpec, CredentialSpecSpec};

/// A credential declaration or grant declared, changed or withdrawn, as it last read: a withdrawn
/// one carries the declaration it had.
#[derive(Debug, Clone, PartialEq)]
pub enum CredentialChange {
    Spec { name: String, spec: CredentialSpecSpec },
    Grant { name: String, spec: CredentialGrantSpec },
}

/// The credential port. A name several homes declare reads as this home's declaration, else the
/// lexically first home's.
#[async_trait::async_trait]
pub trait CredentialRecords: Send + Sync {
    /// Each declaration and grant that changed from now on. A read that fails is an item, and the
    /// follower is told.
    async fn changes(&self) -> Result<BoxStream<'_, Result<CredentialChange, String>>, String>;
}
