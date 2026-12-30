//! Artifacts as the engine holds them: the port an artifact's readers use by its name, and the
//! changes their followers hear, served over the decided store. A follower is told which convoy's
//! artifact changed and reads what it needs by key. There is no listing.

use futures::stream::BoxStream;

use crate::{engine_records::Record, Artifact};

/// The Artifact port. A name several homes hold reads as this home's record, else the lexically
/// first home's.
#[async_trait::async_trait]
pub trait ArtifactRecords: Send + Sync {
    /// The artifact named `name`.
    async fn artifact(&self, name: &str) -> Result<Option<Record<Artifact>>, String>;

    /// The names of this home's artifacts whose body is `digest`, or any where none is given, and is
    /// not recorded uploaded. One that does not read is left out.
    fn awaiting_upload(&self, digest: Option<&str>) -> Result<Vec<String>, String>;
}

/// What a write of an artifact names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtifactChange {
    /// An artifact of this convoy was written. One that is gone names no convoy, and its absence
    /// is no change.
    Convoy(String),
    /// A home's records moved without entries to read: any convoy's may have changed.
    Rescanned,
}

/// The Artifact changes port.
pub trait ArtifactChanges: Send + Sync {
    /// Each artifact written from now on, at any home, by its convoy. A read of the log that
    /// fails is an item, and the next write is read again.
    fn changes(&self) -> Result<BoxStream<'static, Result<ArtifactChange, String>>, String>;
}
