//! Artifact on the engine, its only path: each artifact is written at its home, the
//! convoy's home for a crew's put and the builder's for a build log.

use flotilla_resources::{Artifact, ArtifactSpec};

use super::plain_records::{PlainKind, PlainRecords};
use crate::stored::artifact::ArtifactRecord;

/// The stored kind an artifact is read from: its commits are its changes.
pub fn code() -> flotilla_schema::KindCode {
    <ArtifactRecord as flotilla_schema::Kind>::CODE
}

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
}

/// The artifacts' changes, followed in the decided store's log.
pub struct EngineArtifactChanges {
    service: std::sync::Arc<flotilla_schema_sqlite::stream::Service>,
}

impl EngineArtifactChanges {
    pub fn new(service: std::sync::Arc<flotilla_schema_sqlite::stream::Service>) -> Self {
        Self { service }
    }
}

impl flotilla_resources::artifact_records::ArtifactChanges for EngineArtifactChanges {
    fn changes(
        &self,
    ) -> Result<futures::stream::BoxStream<'static, Result<flotilla_resources::artifact_records::ArtifactChange, String>>, String> {
        use flotilla_engine_store::follow::Followed;
        use flotilla_resources::artifact_records::ArtifactChange;
        use futures::StreamExt;
        let watch = flotilla_engine_store::watch::EngineWatch::start(std::sync::Arc::clone(&self.service), [code()])
            .map_err(|error| error.to_string())?;
        Ok(futures::stream::unfold(watch, |mut watch| async move {
            let changed = watch
                .next(|read, followed| {
                    let mut changes = Vec::new();
                    for followed in followed {
                        match followed {
                            Followed::Changed(identity) => {
                                let Some(id) = read.resolve(code(), &identity.name, &identity.home)? else { continue };
                                if let Some(loaded) = read.load::<ArtifactRecord>(id)? {
                                    changes.push(ArtifactChange::Convoy(loaded.value.convoy.into()));
                                }
                            }
                            Followed::Rescan(_) => changes.push(ArtifactChange::Rescanned),
                        }
                    }
                    Ok(changes)
                })
                .await
                .map_err(|error| error.to_string());
            let items: Vec<Result<ArtifactChange, String>> = match changed {
                Ok(changes) => changes.into_iter().map(Ok).collect(),
                Err(error) => vec![Err(error)],
            };
            Some((futures::stream::iter(items), watch))
        })
        .flatten()
        .boxed())
    }
}
