//! Artifact on the engine, its only path: each artifact is written at its home, the
//! convoy's home for a crew's put and the builder's for a build log.

use flotilla_resources::{Artifact, ArtifactSpec};

use super::plain_records::{PlainKind, PlainRecords};
use crate::stored::artifact::ArtifactRecord;

/// The artifact records of the decided store at one home.
pub type EngineArtifacts = PlainRecords<ArtifactRecord>;

impl PlainKind for ArtifactRecord {
    type Resource = Artifact;

    const WRITER: &'static str = "artifact-records";

    fn spec(&self) -> Result<ArtifactSpec, String> {
        ArtifactRecord::spec(self)
    }

    fn from_spec(spec: ArtifactSpec) -> Result<Self, String> {
        ArtifactRecord::from_spec(&spec)
    }
}

/// The artifact port, over the resident map.
#[async_trait::async_trait]
impl flotilla_resources::artifact_records::ArtifactRecords for EngineArtifacts {
    async fn artifact(&self, name: &str) -> Result<Option<flotilla_resources::engine_records::Record<Artifact>>, String> {
        flotilla_resources::engine_records::KindRecords::<Artifact>::get(self, name).await
    }

    async fn changes(&self) -> Result<futures::stream::BoxStream<'_, ()>, String> {
        flotilla_resources::engine_records::KindRecords::<Artifact>::changes(self).await
    }
}
