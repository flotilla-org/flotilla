//! Artifact on the engine, its only path: each artifact is written at its home, the
//! convoy's home for a crew's put and the builder's for a build log.

use flotilla_resources::{engine_records::KindRecords, Artifact, ArtifactSpec};
use flotilla_schema::{
    read::{EngineRead, HeldRecord, Record},
    ReadError,
};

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

/// Whether `artifact`'s body, `digest` where one is given, is not recorded uploaded.
fn awaits_upload(artifact: &Record<ArtifactRecord, impl HeldRecord>, digest: Option<&str>) -> Result<bool, ReadError> {
    Ok(artifact.get(ArtifactRecord::UPLOADED)?.is_none()
        && match digest {
            Some(digest) => artifact.get(ArtifactRecord::DIGEST)? == digest,
            None => true,
        })
}

/// The artifact port, over the views.
#[async_trait::async_trait]
impl flotilla_resources::artifact_records::ArtifactRecords for EngineArtifacts {
    async fn artifact(&self, name: &str) -> Result<Option<flotilla_resources::engine_records::Record<Artifact>>, String> {
        flotilla_resources::engine_records::KindRecords::<Artifact>::get(self, name).await
    }

    fn awaiting_upload(&self, digest: Option<&str>) -> Result<Vec<String>, String> {
        let home = KindRecords::<Artifact>::home(self);
        let names = self.reads().read(|read| {
            let mut names = Vec::new();
            for artifact in read.in_place().every_at::<ArtifactRecord>(&home)? {
                let artifact = artifact?;
                match awaits_upload(&artifact, digest) {
                    Ok(true) => names.push(artifact.name().to_owned()),
                    Ok(false) | Err(ReadError::Unreadable { .. }) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            Ok(names)
        });
        names.map_err(|error| format!("engine artifacts awaiting upload: {error}"))
    }
}

/// The artifacts' changes, followed in the decided store's log.
pub struct EngineArtifactChanges {
    service: std::sync::Arc<flotilla_engine_store::stream::Service>,
}

impl EngineArtifactChanges {
    pub fn new(service: std::sync::Arc<flotilla_engine_store::stream::Service>) -> Self {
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
        let views = flotilla_engine_store::views::Views::of(&self.service.store()).map_err(|error| error.to_string())?;
        Ok(futures::stream::unfold((watch, views), |(mut watch, views)| async move {
            watch.woken().await;
            let followed = watch.take();
            let items: Vec<Result<ArtifactChange, String>> = match views.read() {
                Ok(read) => followed
                    .into_iter()
                    .filter_map(|followed| match followed {
                        Followed::Changed(identity) => {
                            let state = read.in_place();
                            // One whose convoy does not read names none to look at.
                            let record = state.get::<ArtifactRecord>(&identity.name, &identity.home).ok().flatten()?;
                            let convoy = record.get(ArtifactRecord::CONVOY).ok()?;
                            Some(Ok(ArtifactChange::Convoy(convoy.to_owned())))
                        }
                        Followed::Rescan(_) => Some(Ok(ArtifactChange::Rescanned)),
                    })
                    .collect(),
                Err(error) => vec![Err(error.to_string())],
            };
            Some((futures::stream::iter(items), (watch, views)))
        })
        .flatten()
        .boxed())
    }
}
