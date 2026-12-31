use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) mod retention;

use async_trait::async_trait;
use chrono::Duration;
use flotilla_address::held_subject;
use flotilla_agent::brief_artifact::BriefArtifactWriter;
use flotilla_protocol::CallerCrew;
use flotilla_resources::unreadable;
use flotilla_resources::{
    address::artifact_slot_record_name,
    artifact_records::ArtifactRecords,
    crew_sessions::{self, CrewSession},
    lifecycle_reads::LifecycleReads,
    terminal_records::launched,
    Artifact, ArtifactSpec, InputMeta, ResourceError, ResourceObject,
};
use flotilla_store::kind_ports::{KindKeyed, KindListed};

use self::retention::Retention;
use crate::blobs::{BlobDigest, BlobStore, TieredBlobStore};

const DEFAULT_RETENTION_DAYS: u64 = 30;
const MAX_SUMMARY_BYTES: usize = 4096;
const MAX_DECISION_LEDGER_BYTES: usize = 32 * 1024;

pub(crate) fn validate_decision_ledger(body: &[u8]) -> Result<(), String> {
    if body.is_empty() {
        return Err("decision ledger is empty".to_string());
    }
    if body.len() > MAX_DECISION_LEDGER_BYTES {
        return Err(format!("decision ledger exceeds {MAX_DECISION_LEDGER_BYTES} bytes"));
    }
    let text = std::str::from_utf8(body).map_err(|_| "decision ledger must be UTF-8".to_string())?;
    let mut lines = text.lines().map(str::trim).enumerate().filter(|(_, line)| !line.is_empty());
    if lines.next().map(|(_, line)| line) != Some("## Decision ledger") {
        return Err("decision ledger must start with `## Decision ledger`".to_string());
    }
    let mut entries = 0;
    while let Some((_, line)) = lines.next() {
        // Friction is optional trailing prose; complete decisions remain mandatory.
        if line == "### Friction" {
            break;
        }
        entries += 1;
        let prefix = format!("{entries}. **Brief silence:** ");
        if !line.starts_with(&prefix) || line[prefix.len()..].trim().is_empty() {
            return Err(format!("decision ledger entry {entries} must start with `**Brief silence:**`"));
        }
        for field in ["Choice", "Alternative", "If asking were free"] {
            let prefix = format!("- **{field}:** ");
            let (_, value) = lines.next().ok_or_else(|| format!("decision ledger entry {entries} is missing `{field}`"))?;
            if !value.starts_with(&prefix) || value[prefix.len()..].trim().is_empty() {
                return Err(format!("decision ledger entry {entries} needs a nonempty `{field}` field"));
            }
        }
    }
    if entries == 0 {
        return Err("decision ledger needs at least one numbered entry".to_string());
    }
    // Nothing reads past the friction heading, so a decision there would be lost.
    if let Some((index, _)) = lines.find(|(_, line)| is_decision_start(line)) {
        return Err(format!("decision ledger line {} is a decision after `### Friction`; decisions go before it", index + 1));
    }
    Ok(())
}

fn is_decision_start(line: &str) -> bool {
    line.split_once(". **Brief silence:**")
        .is_some_and(|(number, _)| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
}

pub(crate) fn read_decision_ledger(path: &Path) -> Result<Vec<u8>, String> {
    let size = std::fs::metadata(path).map_err(|error| format!("stat decision ledger: {error}"))?.len();
    if size > MAX_DECISION_LEDGER_BYTES as u64 {
        return Err(format!("decision ledger exceeds {MAX_DECISION_LEDGER_BYTES} bytes"));
    }
    let body = std::fs::read(path).map_err(|error| format!("read decision ledger: {error}"))?;
    validate_decision_ledger(&body)?;
    Ok(body)
}

/// Records, on each of this home's artifacts whose body is `digest` (every one not yet recorded
/// uploaded, when none is named) and whose upload to the fleet landed, that it did.
pub(crate) async fn record_uploaded(
    records: &dyn ArtifactRecords,
    artifacts: &dyn KindKeyed<Artifact>,
    namespace: &str,
    blobs: &TieredBlobStore,
    digest: Option<&BlobDigest>,
) -> Result<(), String> {
    for name in records.awaiting_upload(digest.map(BlobDigest::as_str))? {
        match artifacts.get(namespace, &name).await {
            Ok(artifact) => record_upload_of(artifacts, namespace, blobs, &artifact).await?,
            Err(ResourceError::NotFound { .. }) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

/// Records on `artifact` that its body is uploaded, once it is.
async fn record_upload_of(
    artifacts: &dyn KindKeyed<Artifact>,
    namespace: &str,
    blobs: &TieredBlobStore,
    artifact: &ResourceObject<Artifact>,
) -> Result<(), String> {
    if artifact.spec.uploaded.is_some() || !blobs.uploaded(&BlobDigest::parse(&artifact.spec.digest)?).await {
        return Ok(());
    }
    let spec = ArtifactSpec { uploaded: Some(flotilla_resources::clock::now()), ..artifact.spec.clone() };
    let meta = InputMeta::builder().name(artifact.metadata.name.clone()).build();
    match artifacts.update(namespace, &meta, &artifact.metadata.resource_version, spec).await {
        // Rewritten meanwhile: its writer saw the body uploaded, or a newer body is pending.
        Ok(_) | Err(ResourceError::Conflict { .. }) => Ok(()),
        Err(error) => Err(format!("record artifact {} uploaded: {error}", artifact.metadata.name)),
    }
}

/// Records each upload the fleet sync lands on the artifacts that name its body, until the blob
/// store goes.
pub(crate) async fn run_upload_records(
    records: Arc<dyn ArtifactRecords>,
    artifacts: Arc<dyn KindKeyed<Artifact>>,
    namespace: String,
    blobs: Arc<TieredBlobStore>,
) {
    let mut uploaded = blobs.follow_uploaded();
    loop {
        let digest = match uploaded.recv().await {
            Ok(digest) => Some(digest),
            // Some were missed: every artifact is looked at.
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => None,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        };
        if let Err(error) = record_uploaded(&*records, &*artifacts, &namespace, &blobs, digest.as_ref()).await {
            tracing::warn!(%error, "an artifact's upload could not be recorded");
        }
    }
}

pub struct SystemBriefArtifactWriter {
    pub artifacts: Arc<dyn KindListed<Artifact>>,
    pub blobs: Arc<TieredBlobStore>,
    pub retention_days: u64,
}

#[async_trait]
impl BriefArtifactWriter for SystemBriefArtifactWriter {
    async fn put_brief(
        &self,
        namespace: &str,
        convoy: &str,
        role: &str,
        subject: &str,
        content: &[u8],
        charter_commit: Option<&str>,
    ) -> Result<String, String> {
        let name = artifact_slot_record_name(convoy, role, "brief", subject)?;
        let prior = match self.artifacts.get(namespace, &name).await {
            Ok(prior) => Some(prior),
            Err(ResourceError::NotFound { .. }) => None,
            Err(error) => return Err(error.to_string()),
        };
        let expires_at = i64::try_from(self.retention_days)
            .ok()
            .and_then(Duration::try_days)
            .and_then(|duration| flotilla_resources::clock::now().checked_add_signed(duration))
            .ok_or_else(|| "brief retention is too large".to_string())?;
        // Put last, so only the artifact's write can fail after it.
        let digest = self.blobs.put_with_media_type(content, "text/markdown").await?;
        let spec = ArtifactSpec::builder()
            .convoy(convoy.to_string())
            .producer(role.to_string())
            .kind("brief".to_string())
            .summary(
                charter_commit.map(|commit| BTreeMap::from([("charter_commit".into(), serde_json::json!(commit))])).unwrap_or_default(),
            )
            .subject(subject.to_string())
            .digest(digest.as_str().to_string())
            .size(content.len() as u64)
            .media_type("text/markdown".to_string())
            .recorded_at(flotilla_resources::clock::now())
            .expires_at(expires_at)
            .pinned(prior.as_ref().is_some_and(|artifact| artifact.spec.pinned))
            .maybe_uploaded(
                prior.as_ref().filter(|artifact| artifact.spec.digest == digest.as_str()).and_then(|artifact| artifact.spec.uploaded),
            )
            .build();
        // The spec's convoy is the artifact's owner.
        let meta = InputMeta::builder().name(name).build();
        let written = match prior {
            Some(prior) => self.artifacts.update(namespace, &meta, &prior.metadata.resource_version, spec).await,
            None => self.artifacts.create(namespace, &meta, spec).await,
        };
        let written = match written {
            Ok(written) => written,
            Err(error) => {
                self.blobs.unwritten(&digest);
                return Err(error.to_string());
            }
        };
        // An upload that landed before the artifact was written told no one.
        if let Err(error) = record_upload_of(&*self.artifacts, namespace, &self.blobs, &written).await {
            tracing::warn!(%error, "a brief's upload could not be recorded");
        }
        Ok(digest.as_str().to_string())
    }
}

#[derive(Debug, bon::Builder)]
pub struct ArtifactPutInput {
    pub kind: String,
    pub subject: String,
    #[builder(default)]
    pub summary: BTreeMap<String, serde_json::Value>,
    pub media_type: String,
    pub body: ArtifactBody,
}

#[derive(Debug)]
pub enum ArtifactBody {
    Bytes(Vec<u8>),
    File(PathBuf),
}

/// Artifact bodies read through this host's blob tiers, by digest (#4969).
pub struct BlobArtifactBodies {
    pub blobs: Arc<dyn BlobStore>,
}

#[async_trait::async_trait]
impl flotilla_crew::children::ArtifactBodies for BlobArtifactBodies {
    async fn bytes(&self, digest: &str) -> Result<Option<Vec<u8>>, String> {
        self.blobs.get(&BlobDigest::parse(digest)?).await
    }
}

/// The daemon owns both the envelope write and every blob-store operation.
pub struct ArtifactService<'a> {
    pub artifacts: &'a dyn KindListed<Artifact>,
    pub blobs: &'a dyn BlobStore,
    pub namespace: &'a str,
}

impl ArtifactService<'_> {
    pub async fn put(
        &self,
        crews: &dyn LifecycleReads,
        caller: &CallerCrew,
        input: ArtifactPutInput,
        retention_days: &BTreeMap<String, u64>,
    ) -> Result<ResourceObject<Artifact>, String> {
        let (name, spec) = self.prepare_put(crews, caller, input, retention_days).await?;
        let written = async {
            let prior = match self.artifacts.get(self.namespace, &name).await {
                Ok(prior) => Some(prior),
                Err(ResourceError::NotFound { .. }) => None,
                Err(error) => return Err(error),
            };
            // The spec's convoy is the artifact's owner.
            let meta = InputMeta::builder().name(name).build();
            match prior {
                Some(prior) => self.artifacts.update(self.namespace, &meta, &prior.metadata.resource_version, spec.clone()).await,
                None => self.artifacts.create(self.namespace, &meta, spec.clone()).await,
            }
        };
        self.written(&spec, written.await.map_err(|error| error.to_string()))
    }

    /// `written`, the write of an artifact with `spec`; a failed one leaves its blob unreferenced.
    pub fn written<T>(&self, spec: &ArtifactSpec, written: Result<T, String>) -> Result<T, String> {
        if written.is_err() {
            if let Ok(digest) = BlobDigest::parse(&spec.digest) {
                self.blobs.unwritten(&digest);
            }
        }
        written
    }

    pub async fn prepare_put(
        &self,
        crews: &dyn LifecycleReads,
        caller: &CallerCrew,
        input: ArtifactPutInput,
        retention_days: &BTreeMap<String, u64>,
    ) -> Result<(String, ArtifactSpec), String> {
        let producer = self.caller_session(crews, caller)?.role().to_owned();
        let subject = held_subject(&input.subject).unwrap_or(input.subject);
        if input.kind.is_empty() || subject.is_empty() || input.media_type.is_empty() {
            return Err("artifact kind, subject, and media type must be nonempty".into());
        }
        if input.kind == "decision-ledger" && subject != caller.convoy {
            return Err("decision ledger subject must be its convoy".into());
        }
        if input.summary.values().any(|value| !value.is_string() && !value.is_number() && !value.is_boolean()) {
            return Err("artifact summary values must be string, number, or boolean scalars".into());
        }
        if serde_json::to_vec(&input.summary).map_err(|error| error.to_string())?.len() > MAX_SUMMARY_BYTES {
            return Err("artifact summary exceeds 4096 bytes".into());
        }
        if input.kind == "decision-ledger" {
            match &input.body {
                ArtifactBody::Bytes(bytes) => validate_decision_ledger(bytes)?,
                ArtifactBody::File(path) => {
                    read_decision_ledger(path)?;
                }
            }
        }
        let name = artifact_slot_record_name(&caller.convoy, &producer, &input.kind, &subject)?;
        let prior = match self.artifacts.get_read(self.namespace, &name).await {
            Ok(prior) => Some(prior.object),
            Err(ResourceError::NotFound { .. }) => None,
            Err(error) => return Err(error.to_string()),
        };
        let days = retention_days.get(&input.kind).copied().unwrap_or(DEFAULT_RETENTION_DAYS);
        let expires_at = i64::try_from(days)
            .ok()
            .and_then(Duration::try_days)
            .and_then(|duration| flotilla_resources::clock::now().checked_add_signed(duration))
            .ok_or_else(|| format!("artifact retention for `{}` is too large", input.kind))?;
        // The body is put last: nothing here fails after it, and a caller whose write of the
        // artifact fails tells the store (`BlobStore::unwritten`).
        let (digest, size) = match &input.body {
            ArtifactBody::Bytes(bytes) => (self.blobs.put_with_media_type(bytes, &input.media_type).await?, bytes.len() as u64),
            ArtifactBody::File(path) => self.blobs.put_file_with_media_type(path, &input.media_type).await?,
        };
        let spec = ArtifactSpec::builder()
            .convoy(caller.convoy.clone())
            .producer(producer)
            .kind(input.kind)
            .subject(subject)
            .summary(input.summary)
            .digest(digest.as_str().to_string())
            .size(size)
            .media_type(input.media_type)
            .recorded_at(flotilla_resources::clock::now())
            .expires_at(expires_at)
            .pinned(prior.as_ref().is_some_and(|object| object.spec.pinned))
            .build();
        Ok((name, spec))
    }

    /// The session of the crew calling: its crew id names the launch, which is its session's newest
    /// here and runs an agent. An agent can call before its launch is recorded as realised.
    pub fn caller_session(&self, crews: &dyn LifecycleReads, caller: &CallerCrew) -> Result<CrewSession, String> {
        if caller.namespace != self.namespace {
            return Err("crew namespace does not match daemon namespace".into());
        }
        let session = crew_sessions::get(crews, launched(&caller.crew_id))?
            .filter(|session| session.here() && session.launch().name() == caller.crew_id && session.is_agent())
            .ok_or_else(|| "calling process has no active crew session".to_string())?;
        if session.role() != caller.role
            || session.holder().is_none_or(|holder| holder.convoy != caller.convoy || holder.name != caller.vessel)
        {
            return Err("calling crew identity does not match daemon session".into());
        }
        Ok(session)
    }

    pub async fn list(
        &self,
        convoy: Option<&str>,
        kind: Option<&str>,
        subject: Option<&str>,
    ) -> Result<Vec<ResourceObject<Artifact>>, String> {
        let held = subject.and_then(held_subject);
        let subject = held.as_deref().or(subject);
        let mut items = self
            .artifacts
            .listed(self.namespace)
            .await
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|item| item.object)
            .filter(|item| convoy.is_none_or(|value| item.spec.convoy == value))
            .filter(|item| kind.is_none_or(|value| item.spec.kind == value))
            .filter(|item| subject.is_none_or(|value| item.spec.subject == value))
            .collect::<Vec<_>>();
        items.sort_by(|a, b| a.metadata.name.cmp(&b.metadata.name));
        Ok(items)
    }

    pub async fn get(&self, reference: &str) -> Result<Vec<u8>, String> {
        let digest = self.resolve_digest(reference).await?;
        self.blobs.get(&digest).await?.ok_or_else(|| format!("artifact blob {} is unavailable", digest.as_str()))
    }

    pub async fn get_to_file(&self, reference: &str, path: &Path) -> Result<u64, String> {
        let digest = self.resolve_digest(reference).await?;
        self.blobs.get_file(&digest, path).await?.ok_or_else(|| format!("artifact blob {} is unavailable", digest.as_str()))
    }

    pub async fn artifact_for_reference(&self, reference: &str) -> Result<Option<ResourceObject<Artifact>>, String> {
        if BlobDigest::parse(reference).is_ok() {
            Ok(None)
        } else {
            let name = reference.strip_prefix("artifact/").unwrap_or(reference);
            let (namespace, name) = name.split_once('/').unwrap_or((self.namespace, name));
            self.artifacts.get_read(namespace, name).await.map(|item| Some(item.object)).map_err(|error| error.to_string())
        }
    }

    /// Where a browser views `artifact`, or the blob `reference` names when it is a digest.
    pub fn view_url(
        &self,
        artifact: Option<&ResourceObject<Artifact>>,
        reference: &str,
        stores: &[flotilla_config::BlobStoreConfig],
    ) -> Option<String> {
        artifact.and_then(|artifact| flotilla_config::artifact_view_url(&artifact.spec, stores)).or_else(|| {
            let digest = BlobDigest::parse(reference).ok()?;
            flotilla_config::artifact_view_url_for_digest(digest.as_str(), stores)
        })
    }

    async fn resolve_digest(&self, reference: &str) -> Result<BlobDigest, String> {
        let digest = if let Ok(digest) = BlobDigest::parse(reference) {
            digest
        } else {
            let object = self.artifact_for_reference(reference).await?.ok_or("artifact record is unavailable")?;
            BlobDigest::parse(&object.spec.digest)?
        };
        Ok(digest)
    }

    /// What retention reads, from one listing of every home's artifacts; a blob's last reference
    /// going makes it collectable `grace` later.
    pub(crate) async fn retention(&self, grace: std::time::Duration) -> Result<Retention, String> {
        let listed = self.artifacts.sources(self.namespace).await.map_err(|error| error.to_string())?;
        Ok(Retention::of(listed, grace))
    }

    /// Refused, naming it, while an artifact held here, at any home, is unreadable.
    pub(crate) async fn every_reference_read(&self) -> Result<(), String> {
        unreadable::none(self.artifacts.unreadable().await.map_err(|error| error.to_string())?)
    }

    /// Deletes this home's artifacts `names`, each leaving `retention` as it goes. The first that
    /// fails stops it; the rest stay held.
    pub(crate) async fn delete(&self, retention: &mut Retention, names: impl IntoIterator<Item = String>) -> Result<(), String> {
        for name in names {
            match self.artifacts.delete(self.namespace, &name).await.map(drop) {
                Ok(()) | Err(ResourceError::NotFound { .. }) => retention.deleted(&name, flotilla_resources::clock::now()),
                Err(error) => return Err(format!("delete artifact {name}: {error}")),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use flotilla_engine_convoys_testkit::{single_agent, EngineHome};
    use flotilla_protocol::CallerCrew;
    use flotilla_provisioning_testkit::{EngineReads, TerminalsFixture};
    use flotilla_resources::terminal_records::{AgentLaunch, TerminalLaunchFacts};
    use flotilla_store::kind_ports::ApplyMeta;

    use super::{ArtifactBody, *};
    use crate::blobs::MemoryBlobStore;

    #[tokio::test(start_paused = true)]
    // #2719: charter revision survives with the rendered artifact across homes.
    async fn brief_reprovisions_from_fleet_digest_after_convoy_reap() {
        let home_dir = tempfile::tempdir().expect("home state");
        let remote_dir = tempfile::tempdir().expect("remote state");
        let fleet: Arc<dyn BlobStore> = Arc::new(MemoryBlobStore::default());
        let home_blobs = Arc::new(TieredBlobStore::new(home_dir.path(), vec![("fleet".into(), Arc::clone(&fleet))]));
        let remote_blobs = TieredBlobStore::new(remote_dir.path(), vec![("fleet".into(), fleet)]);
        let namespace = "flotilla";
        let home = EngineHome::open_in("home", namespace);
        let artifacts = home.reads().listed::<Artifact>();
        let launch = home
            .admit(
                "convoy-cross-host",
                flotilla_resources::ConvoySpec::builder().project_ref("flotilla".into()).workflow_ref("workflow".to_string()).build(),
                single_agent("coder"),
            )
            .await;
        let convoy = launch.as_str();
        let writer = SystemBriefArtifactWriter { artifacts: Arc::clone(&artifacts), blobs: Arc::clone(&home_blobs), retention_days: 3650 };
        let body = b"# crew brief\nExact bytes survive another host.\n";
        let digest =
            writer.put_brief(namespace, convoy, "coder", convoy, body, Some("charter-revision")).await.expect("write admission brief");
        let artifact = artifacts
            .get(
                namespace,
                &flotilla_resources::address::record_name(
                    &flotilla_resources::address::artifact_address(convoy, "coder", "brief", convoy).expect("artifact address"),
                )
                .expect("record name"),
            )
            .await
            .expect("brief envelope");
        assert_eq!(artifact.spec.summary["charter_commit"], "charter-revision");
        assert_eq!(artifact.spec.subject, convoy);
        assert_eq!(artifact.spec.digest, digest);
        home_blobs.sync_once().await.expect("sync to fleet store");
        // The launch ends; its brief outlives it.
        let ended = home.convoy(convoy);
        home.convoys.path().abandon(&ended.launch, "operator", "abandoned").await.expect("end the launch");
        assert!(artifacts.get(namespace, &artifact.metadata.name).await.is_ok());
        let fetched = remote_blobs.get(&BlobDigest::parse(&digest).expect("valid digest")).await.expect("fetch on remote host");
        assert_eq!(fetched.as_deref(), Some(body.as_slice()));
    }

    // A brief's artifact says its body was uploaded only once the fleet sync lands it, and keeps
    // saying so when the same body is put again.
    #[tokio::test(start_paused = true)]
    async fn a_brief_records_its_body_uploaded_once_the_fleet_holds_it() {
        let state = tempfile::tempdir().expect("home state");
        let fleet: Arc<dyn BlobStore> = Arc::new(MemoryBlobStore::default());
        let blobs = Arc::new(TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet)]));
        let namespace = "flotilla";
        let home = EngineHome::open_in("home", namespace);
        let artifacts = home.reads().listed::<Artifact>();
        let records = tokio::spawn(run_upload_records(
            Arc::clone(&home.engine.ports.artifacts),
            home.reads().keyed(),
            namespace.into(),
            Arc::clone(&blobs),
        ));
        tokio::task::yield_now().await;
        let writer = SystemBriefArtifactWriter { artifacts: Arc::clone(&artifacts), blobs: Arc::clone(&blobs), retention_days: 30 };
        let uploaded = || async {
            let artifacts = artifacts.local(namespace).await.expect("artifacts");
            let [artifact] = artifacts.as_slice() else { panic!("one brief: {artifacts:?}") };
            artifact.spec.uploaded
        };
        writer.put_brief(namespace, "c1", "coder", "c1", b"# brief\n", None).await.expect("put");
        assert_eq!(uploaded().await, None, "not uploaded before the sync");
        blobs.sync_once().await.expect("sync to the fleet");
        let mut changes = artifacts.watch(namespace).await.expect("watch");
        let recorded = async {
            while uploaded().await.is_none() {
                futures::StreamExt::next(&mut changes).await.expect("an artifact change").expect("read");
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(60), recorded).await.expect("recorded uploaded");
        writer.put_brief(namespace, "c1", "coder", "c1", b"# brief\n", None).await.expect("put the same body again");
        assert!(uploaded().await.is_some(), "the same body stays uploaded");
        records.abort();
    }

    // Behaviour: recording an upload builds only the artifacts it is of, however many others there
    // are, uploaded or not.
    #[tokio::test(start_paused = true)]
    async fn recording_an_upload_builds_only_its_own_artifact() {
        let decoded_among = async |others: usize| {
            let state = tempfile::tempdir().expect("home state");
            let fleet: Arc<dyn BlobStore> = Arc::new(MemoryBlobStore::default());
            let blobs = Arc::new(TieredBlobStore::new(state.path(), vec![("fleet".into(), fleet)]));
            let namespace = "flotilla";
            let home = EngineHome::open_in("home", namespace);
            let artifacts = home.reads().listed::<Artifact>();
            let writer = SystemBriefArtifactWriter { artifacts: Arc::clone(&artifacts), blobs: Arc::clone(&blobs), retention_days: 30 };
            for n in 0..others {
                let convoy = format!("c{n}");
                writer.put_brief(namespace, &convoy, "coder", &convoy, format!("# {n}\n").as_bytes(), None).await.expect("put");
            }
            let digest = writer.put_brief(namespace, "own", "coder", "own", b"# own\n", None).await.expect("put");
            blobs.sync_once().await.expect("sync to the fleet");
            let digest = BlobDigest::parse(&digest).expect("digest");
            let keyed = home.reads().keyed();
            let recording = record_uploaded(&*home.engine.ports.artifacts, &*keyed, namespace, &blobs, Some(&digest));
            let (recorded, counts) = flotilla_schema::reads::measure(recording).await;
            recorded.expect("recorded");
            let uploaded: Vec<_> =
                artifacts.local(namespace).await.expect("artifacts").into_iter().filter(|held| held.spec.uploaded.is_some()).collect();
            assert_eq!(uploaded.iter().map(|held| held.spec.subject.as_str()).collect::<Vec<_>>(), ["own"]);
            counts.values().map(|kind| kind.decoded).sum::<u64>()
        };
        assert_eq!(decoded_among(1).await, decoded_among(20).await);
    }

    #[test]
    fn decision_ledger_requires_a_complete_entry_and_bounded_content() {
        let valid = b"## Decision ledger\n\n1. **Brief silence:** The output name\n- **Choice:** report.md\n- **Alternative:** output.md\n- **If asking were free:** Which name?\n";
        assert!(validate_decision_ledger(valid).is_ok());
        assert!(validate_decision_ledger(b"/tmp/ledger.md").is_err());
        assert!(validate_decision_ledger(b"## Decision ledger\nNo decisions beyond the brief.\n").is_err());
        assert!(validate_decision_ledger(&vec![b'x'; MAX_DECISION_LEDGER_BYTES + 1]).is_err());
        let file = tempfile::NamedTempFile::new().expect("ledger file");
        std::fs::write(file.path(), valid).expect("write ledger");
        assert_eq!(read_decision_ledger(file.path()).expect("daemon reads body"), valid);
        std::fs::write(file.path(), b"/tmp/ledger.md").expect("write path text");
        assert!(read_decision_ledger(file.path()).is_err());
    }

    // #2666: trailing friction is optional and cannot replace or repair required decisions.
    #[test]
    fn decision_ledger_accepts_optional_trailing_friction() {
        let decision =
            "1. **Brief silence:** Naming\n- **Choice:** report.md\n- **Alternative:** output.md\n- **If asking were free:** Which name?\n";
        let second = decision.replacen("1.", "2.", 1);
        let multiple = format!("## Decision ledger\n{decision}{second}\n### Friction\nSlow check.");
        assert!(validate_decision_ledger(multiple.as_bytes()).is_ok());
        for friction in ["", "\n### Friction\n", "\n### Friction\nMissing command.\n\n- Slow check; retried.\n"] {
            let body = format!("## Decision ledger\n\n{decision}{friction}");
            assert!(validate_decision_ledger(body.as_bytes()).is_ok());
        }
        for invalid in [
            "## Decision ledger\n### Friction\nMissing command.",
            "## Decision ledger\n1. **Brief silence:** Naming\n### Friction\nMissing command.",
            "## Decision ledger\n1. **Brief silence:** Naming\n- **Choice:** report.md\n- **Alternative:** output.md\n- **If asking were free:** \n### Friction\nMissing command.",
        ] {
            assert!(validate_decision_ledger(invalid.as_bytes()).is_err());
        }
        let friction = "### Friction\n1. Slow check.\n";
        let late = format!("## Decision ledger\n{decision}{friction}{second}");
        assert!(validate_decision_ledger(format!("## Decision ledger\n{decision}{friction}").as_bytes()).is_ok());
        assert_eq!(
            validate_decision_ledger(late.as_bytes()),
            Err("decision ledger line 8 is a decision after `### Friction`; decisions go before it".to_string())
        );
    }

    fn input(subject: &str, summary: BTreeMap<String, serde_json::Value>, body: &[u8]) -> ArtifactPutInput {
        ArtifactPutInput::builder()
            .kind("review-round".to_string())
            .subject(subject.to_string())
            .summary(summary)
            .media_type("text/plain".to_string())
            .body(ArtifactBody::Bytes(body.to_vec()))
            .build()
    }

    // An artifact put by a crew whose session runs at the convoy's home, as the daemon serves it.
    #[tokio::test(start_paused = true)]
    async fn artifact_contract() {
        let namespace = "flotilla";
        let home = EngineHome::open_in("home", namespace);
        let artifacts = home.reads().listed::<Artifact>();
        let launch = home
            .admit(
                "demo",
                flotilla_resources::ConvoySpec::builder().project_ref("flotilla".into()).workflow_ref("workflow".into()).build(),
                single_agent("coder"),
            )
            .await;
        let engine = &home.engine.engine;
        let vessel = engine.vessels.request(&launch, "work", "home");
        let crew = engine.terminals.request(&TerminalsFixture::agent(&vessel, "coder", "env"));
        let blobs = MemoryBlobStore::default();
        let reads = home.convoys.reads().as_ref();
        let retention = BTreeMap::from([("review-round".to_string(), 10)]);
        let service = ArtifactService { artifacts: &*artifacts, blobs: &blobs, namespace };
        // The crew as its session reads: its convoy is the launch its vessel serves.
        let caller = CallerCrew::builder()
            .namespace(namespace.to_string())
            .convoy(launch.clone())
            .vessel(vessel.clone())
            .role("coder".to_string())
            .crew_id(crew.clone())
            .build();
        // Its agent may write before this home has recorded its launch as realised.
        service
            .put(reads, &caller, input("early", BTreeMap::new(), b"early"), &retention)
            .await
            .map(|early| assert_eq!(early.spec.producer, "coder"))
            .expect("a crew that has just started");
        artifacts.delete(namespace, &service.list(None, None, Some("early")).await.unwrap()[0].metadata.name).await.unwrap();
        let agent = AgentLaunch { adapter: "codex".into(), model: None, stance: "trusted".into(), home: None, version: None };
        engine.terminals.ready(&crew, "crew-session", &TerminalLaunchFacts { agent: Some(agent), ..Default::default() });
        let convoy = launch.as_str();
        for (mut invalid, expected) in [
            (input("head", BTreeMap::new(), b"body"), "kind"),
            (input("", BTreeMap::new(), b"body"), "subject"),
            (input("head", BTreeMap::new(), b"body"), "media type"),
            (input("head", BTreeMap::from([("items".into(), serde_json::json!([1, 2]))]), b"body"), "scalar"),
            (input("head", BTreeMap::from([("large".into(), serde_json::json!("x".repeat(4096)))]), b"body"), "4096"),
        ] {
            match expected {
                "kind" => invalid.kind.clear(),
                "media type" => invalid.media_type.clear(),
                _ => {}
            }
            let error = service.prepare_put(reads, &caller, invalid, &retention).await.expect_err("reject invalid artifact input");
            assert!(error.contains(expected), "unexpected validation error: {error}");
        }
        // A subject may describe a foreign convoy, commit or review; it never
        // selects artifact ownership or overwrites that convoy's envelope.
        let foreign_subject = service.put(reads, &caller, input("other-convoy", BTreeMap::new(), b"evidence"), &retention).await.unwrap();
        assert_eq!(foreign_subject.spec.convoy, convoy);
        assert_eq!(foreign_subject.spec.subject, "other-convoy");
        assert!(service.list(Some("other-convoy"), None, None).await.unwrap().is_empty());
        artifacts.delete(namespace, &foreign_subject.metadata.name).await.unwrap();
        let first = service
            .put(
                reads,
                &caller,
                input("head-1", BTreeMap::from([("disposition".into(), serde_json::json!("approve"))]), b"one"),
                &retention,
            )
            .await
            .expect("put first body");
        assert_eq!(first.spec.producer, "coder");
        assert_eq!(service.get(&format!("artifact/{}", first.metadata.name)).await.expect("get address"), b"one");
        assert_eq!(service.get(&first.spec.digest).await.expect("get digest"), b"one");
        let second = service.put(reads, &caller, input("head-1", BTreeMap::new(), b"two"), &retention).await.expect("replace latest");
        assert_eq!(second.metadata.name, first.metadata.name);
        assert_eq!(service.list(Some(convoy), Some("review-round"), Some("head-1")).await.expect("list").len(), 1);
        assert_eq!(service.get(&second.metadata.name).await.expect("get latest"), b"two");
        // An artifact about an artifact is one slot, however its subject is spelled.
        let subjects = ["of", "about"].map(|qualifier| format!("convoy:c/role:coder/artifact:report/{qualifier}:x"));
        let mut slots = std::collections::BTreeSet::new();
        for subject in &subjects {
            let put = service.put(reads, &caller, input(subject, BTreeMap::new(), b"on a report"), &retention).await.expect("put");
            assert_eq!(put.spec.subject, subjects[0]);
            slots.insert(put.metadata.name);
            assert_eq!(service.list(Some(convoy), Some("review-round"), Some(subject)).await.expect("list").len(), 1, "{subject}");
        }
        assert_eq!(slots.len(), 1, "{slots:?}");
        artifacts.delete(namespace, slots.first().expect("a slot")).await.expect("delete");
        let remote_home = EngineHome::open_in("remote", namespace);
        let (remote_name, remote_spec) = service
            .prepare_put(reads, &caller, input("head-2", BTreeMap::new(), b"remote"), &retention)
            .await
            .expect("prepare remote envelope");
        remote_home
            .reads()
            .keyed::<Artifact>()
            .apply(namespace, ApplyMeta::named(remote_name.clone()), remote_spec)
            .await
            .expect("apply envelope on convoy home");
        assert!(matches!(artifacts.get(namespace, &remote_name).await, Err(ResourceError::NotFound { .. })));
        assert_eq!(
            remote_home.reads().keyed::<Artifact>().get(namespace, &remote_name).await.expect("remote owns envelope").spec.producer,
            "coder"
        );
        let mut spoofed = caller.clone();
        spoofed.role = "reviewer".into();
        assert!(service.put(reads, &spoofed, input("head-1", BTreeMap::new(), b"spoof"), &retention).await.is_err());

        let mut expired = second.spec.clone();
        expired.expires_at = flotilla_resources::clock::now() - Duration::days(1);
        artifacts
            .update(
                namespace,
                &InputMeta::builder().name(second.metadata.name.clone()).build(),
                &second.metadata.resource_version,
                expired.clone(),
            )
            .await
            .expect("expire artifact");
        assert!(reap_expired(&service).await.referenced().is_empty());
        assert!(service.list(None, None, None).await.expect("list after reap").is_empty());

        expired.subject = "pinned-head".into();
        expired.pinned = true;
        let pinned_name = flotilla_resources::address::record_name(
            &flotilla_resources::address::artifact_address(convoy, "coder", "review-round", "pinned-head").expect("artifact address"),
        )
        .expect("record name");
        artifacts.create(namespace, &InputMeta::builder().name(pinned_name).build(), expired).await.expect("create pinned artifact");
        assert_eq!(reap_expired(&service).await.referenced().len(), 1);
        assert_eq!(service.list(None, None, None).await.expect("list pinned").len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn retention_collects_an_expired_artifacts_blob() {
        let namespace = "flotilla";
        let state = tempfile::tempdir().expect("blob state");
        let blobs = TieredBlobStore::new(state.path(), Vec::new());
        let home = EngineReads::open_in("this-home", namespace);
        let artifacts = home.listed::<Artifact>();
        let spec = |subject: &str, digest: String| {
            ArtifactSpec::builder()
                .convoy("demo".into())
                .producer("coder".into())
                .kind("review-round".into())
                .subject(subject.into())
                .digest(digest)
                .size(4)
                .media_type("text/plain".into())
                .expires_at(flotilla_resources::clock::now() - Duration::days(1))
                .build()
        };
        let name = |subject: &str| {
            flotilla_resources::address::record_name(
                &flotilla_resources::address::artifact_address("demo", "coder", "review-round", subject).expect("artifact address"),
            )
            .expect("record name")
        };
        let digest = blobs.put(b"body").await.expect("store the expired artifact's body");
        artifacts
            .create(namespace, &InputMeta::builder().name(name("expired")).build(), spec("expired", digest.as_str().to_owned()))
            .await
            .expect("expired artifact");
        let service = ArtifactService { artifacts: &*artifacts, blobs: &blobs, namespace };

        let reaped = reap_expired(&service).await;
        assert!(reaped.referenced().is_empty());
        blobs.gc_unreferenced(&reaped.referenced(), std::time::Duration::ZERO).await.expect("collect");
        assert!(!blobs.has(&digest).await.expect("blob lookup"), "the expired artifact's blob is collected");
    }

    /// Retention read from one listing, with this home's expired artifacts deleted.
    async fn reap_expired(service: &ArtifactService<'_>) -> retention::Retention {
        let mut retention = service.retention(std::time::Duration::ZERO).await.expect("list artifacts");
        let expired = retention.expired(flotilla_resources::clock::now());
        service.delete(&mut retention, expired).await.expect("reap");
        retention
    }
}
