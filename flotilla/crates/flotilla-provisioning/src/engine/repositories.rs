//! Repository on the engine, its only path (#3824 layer 3a).
//!
//! [`EngineRepositories`] is the [`KindRecords`] port of Repository over the decided store. Each
//! home writes its own record of each repository it observes, through the plain-kind port; every
//! home's are read from the store's views.
//!
//! A record reads as the resource: the verification project and provenance and the superseding
//! record as the annotations their writers stamp, and the observed default branch as the status.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_engine_store::stream::Service;
use flotilla_engine_store::{
    plain::{PendingChange, PlainError, PlainLog},
    views::Found,
};
use flotilla_resources::repository::forge_service_url_key;
use flotilla_resources::{
    definition_provenance::{SUPERSEDED_BY_ANNOTATION, VERIFICATION_PROJECT_ANNOTATION, VERIFICATION_PROVENANCE_ANNOTATION},
    engine_records::{IndexCover, KindRecords, LogPosition, Record, Since, Stamps, Ticks, WriteError},
    unreadable::UnreadableRecord,
    Repository, RepositoryKey, RepositorySpec, RepositoryStatus,
};
use flotilla_schema::{Kind, KindCode, NewChange, Text, Timestamp};
use flotilla_store::{record_index_keys, ViewIndex};
use futures::stream::BoxStream;

use super::reads::{by_name, resolvable, StoreReads};
use super::watch::SharedChanges;
use crate::stored::repository::{RepositoryRecord, VerificationProvenance};
use chrono::{DateTime, Utc};

const KIND: &str = "Repository";
pub(crate) const CODE: KindCode = <RepositoryRecord as Kind>::CODE;

/// How often a write that loses a race to another writer of its name reads and tries again.
const WRITE_ATTEMPTS: usize = 3;

/// The writer the plain-kind port records for this port's writes.
const WRITER: &str = "repository-records";

/// One home's record as the resource it reads as, or why it does not.
type Held = Result<Record<Repository>, String>;

/// `record` as the resource: its ops data as annotations, its observations as the status.
fn object(name: String, home: String, version: u64, created_at: DateTime<Utc>, record: &RepositoryRecord) -> Held {
    let encode = |error: serde_json::Error| format!("{KIND} {name} at {home}: {error}");
    let mut annotations = BTreeMap::new();
    if let Some(project) = &record.verification_project {
        annotations.insert(VERIFICATION_PROJECT_ANNOTATION.to_owned(), project.to_string());
    }
    if !record.verification_provenance.is_empty() {
        annotations
            .insert(VERIFICATION_PROVENANCE_ANNOTATION.to_owned(), serde_json::to_string(&record.verification_provenance).map_err(encode)?);
    }
    if let Some(target) = &record.superseded_by {
        annotations.insert(SUPERSEDED_BY_ANNOTATION.to_owned(), target.to_string());
    }
    let status = RepositoryStatus {
        default_branch: record.default_branch.as_deref().map(String::from),
        default_branch_observations: record.default_branch_observations.clone(),
        ..Default::default()
    };
    Ok(Record { spec: record.spec().clone(), status: Some(status), name, home, version, created_at, labels: BTreeMap::new(), annotations })
}

/// `found` as the resource.
fn found(found: &Found<RepositoryRecord>) -> Held {
    object(found.name.clone(), found.home.to_string(), found.version, found.created_at.to_datetime(), &found.value)
}

/// A record that does not encode is reported and left out.
fn encoded(held: Held) -> Option<Record<Repository>> {
    held.map_err(|error| tracing::warn!(%error, "skipping a repository record that does not encode")).ok()
}

/// The repository records of the decided store at one home.
pub struct EngineRepositories {
    home: String,
    log: PlainLog,
    reads: StoreReads,
    // One follower for every watcher of these records on this daemon.
    changes: SharedChanges,
    clock: Arc<dyn flotilla_resources::Clock>,
}

impl std::fmt::Debug for EngineRepositories {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("EngineRepositories").field("home", &self.home).finish_non_exhaustive()
    }
}

impl EngineRepositories {
    /// Opens this home's repository writer over `service`.
    pub fn open(service: Arc<Service>, clock: Arc<dyn flotilla_resources::Clock>) -> Result<Self, String> {
        let log = PlainLog::new(service.store());
        let home = log.home().to_owned();
        Ok(Self {
            changes: SharedChanges::new(Arc::clone(&service), [CODE], "repositories"),
            reads: StoreReads::new(service.store()),
            home,
            log,
            clock,
        })
    }

    fn now(&self) -> Timestamp {
        Timestamp::from_datetime(&self.clock.now())
    }

    /// Writes this home's record `name` as `edit` makes it from the current one (or none),
    /// re-reading and trying again when another writer of the name wins the race; refused as
    /// stale instead when an `expected` version is given and the record has moved from it.
    fn write(
        &self,
        name: &str,
        expected: Option<u64>,
        edit: impl Fn(Option<RepositoryRecord>) -> Result<RepositoryRecord, String>,
    ) -> Result<Record<Repository>, WriteError> {
        for _ in 0..WRITE_ATTEMPTS {
            let current = self.log.get::<RepositoryRecord>(name, &self.home).map_err(|error| error.to_string())?;
            let version = current.as_ref().map(|current| current.version);
            WriteError::unless_at(expected, version)?;
            let value = edit(current.as_ref().map(|current| current.spec.clone()))?;
            let written = match (current, version) {
                (Some(current), Some(version)) if current.spec == value => Ok(version),
                (Some(_), Some(version)) => self.log.edit(name, version, &value, &PendingChange::new(NewChange::new(WRITER, self.now()))),
                _ => self.log.create(name, &value, &PendingChange::new(NewChange::new(WRITER, self.now()))),
            };
            match written {
                Ok(version) => {
                    let created_at =
                        self.log.created::<RepositoryRecord>(name, &self.home).map_err(|error| error.to_string())?.to_datetime();
                    return Ok(object(name.to_owned(), self.home.clone(), version, created_at, &value)?);
                }
                Err(PlainError::Conflict { .. } | PlainError::Exists { .. } | PlainError::Missing { .. }) => continue,
                Err(error) => return Err(format!("write {KIND} {name}: {error}").into()),
            }
        }
        Err(format!("write {KIND} {name}: lost {WRITE_ATTEMPTS} races with concurrent writers").into())
    }
}

impl EngineRepositories {
    /// Every home's records holding `value` at declared field `path`.
    async fn indexed(&self, path: &str, value: &str) -> Result<Vec<Record<Repository>>, String> {
        let cover = IndexCover::AnyKey(std::collections::BTreeSet::from([(format!("field:{path}"), value.to_owned())]));
        self.covered(&cover, false).await.ok_or_else(|| format!("no index covers {path}"))?
    }
}

/// The repository port, over the views.
#[async_trait::async_trait]
impl flotilla_resources::repository_records::RepositoryRecords for EngineRepositories {
    async fn repository(&self, key: &str) -> Result<Option<Record<Repository>>, String> {
        KindRecords::<Repository>::get(self, key).await
    }

    async fn on_forge(&self, service_url: &str) -> Result<Vec<Record<Repository>>, String> {
        self.indexed(flotilla_resources::repository::FORGE_SERVICE_URL_FIELD, forge_service_url_key(service_url)).await
    }

    async fn with_workspace_slug(&self, slug: &str) -> Result<Vec<Record<Repository>>, String> {
        self.indexed(flotilla_resources::repository::WORKSPACE_SLUGS_FIELD, slug).await
    }

    async fn changes(&self) -> Result<BoxStream<'_, ()>, String> {
        KindRecords::<Repository>::changes(self).await
    }
}

impl flotilla_resources::repository_records::RepositoryObservations for EngineRepositories {
    fn held_here(&self) -> Result<Vec<String>, String> {
        // One that is unreadable is observed once an entry makes it readable.
        let read = self.reads.viewed()?;
        let here = read.names(CODE, "", &self.home).filter(|name| read.unreadable(CODE, name, &self.home).is_none());
        Ok(here.map(str::to_owned).collect())
    }

    fn here(&self, name: &str) -> Result<Option<Record<Repository>>, String> {
        let held = self.reads.viewed()?.found::<RepositoryRecord>(name, &self.home).map_err(|error| error.to_string())?;
        held.map(|held| found(&held)).transpose()
    }

    fn observe(&self, name: &str, version: u64, status: &RepositoryStatus) -> Result<(), WriteError> {
        self.write_status(name, version, status).map(drop)
    }
}

impl EngineRepositories {
    fn write_status(&self, name: &str, version: u64, status: &RepositoryStatus) -> Result<Record<Repository>, WriteError> {
        self.write(name, Some(version), |current| {
            let mut record = current.ok_or_else(|| format!("{KIND} {name} is not held here"))?;
            // Checkouts by host and diagnostics have no reader and are not kept (#3824 layer 3a).
            record.default_branch = status.default_branch.as_deref().map(Text::from);
            record.default_branch_observations.clone_from(&status.default_branch_observations);
            Ok(record)
        })
    }
}

impl flotilla_store::ServesKinds for EngineRepositories {
    fn kind_ports(self: Arc<Self>) -> Vec<flotilla_resources::engine_records::KindPort> {
        vec![flotilla_resources::engine_records::KindPort::of::<Repository>(self.clone())]
    }
}

#[async_trait::async_trait]
impl KindRecords<Repository> for EngineRepositories {
    fn codes(&self) -> Vec<KindCode> {
        vec![CODE]
    }

    fn stamps(&self) -> Stamps {
        Stamps::Dropped
    }

    /// From the shared follower of the log.
    fn ticks(&self) -> Ticks {
        Ticks::Followed
    }

    fn home(&self) -> String {
        self.home.clone()
    }

    async fn get(&self, name: &str) -> Result<Option<Record<Repository>>, String> {
        let copies = self
            .reads
            .viewed()?
            .named::<RepositoryRecord>(name)
            .and_then(|held| held.resolving(&self.home))
            .map_err(|error| error.to_string())?;
        let held = copies.iter().find(|copy| *copy.home == self.home).or(copies.first());
        held.map(found).transpose()
    }

    async fn list(&self) -> Result<Vec<Record<Repository>>, String> {
        let held = resolvable::<RepositoryRecord>(&self.reads.viewed()?, &self.home).map_err(|error| error.to_string())?;
        Ok(held.iter().filter_map(|held| encoded(found(held))).collect())
    }

    async fn unreadable(&self) -> Result<Vec<UnreadableRecord>, String> {
        self.reads.unreadable(&[CODE])
    }

    async fn sources(&self) -> Result<Vec<Record<Repository>>, String> {
        Ok(self.positioned().await?.0)
    }

    async fn positioned(&self) -> Result<(Vec<Record<Repository>>, LogPosition), String> {
        let read = self.reads.viewed()?;
        let records = by_name::<RepositoryRecord>(&read)
            .map_err(|error| error.to_string())?
            .values()
            .filter_map(|held| encoded(found(held)))
            .collect();
        Ok((records, LogPosition::logged(read.watermarks())))
    }

    async fn position(&self) -> Result<LogPosition, String> {
        Ok(LogPosition::logged(self.reads.viewed()?.watermarks()))
    }

    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        self.reads.logged_since(CODE, position).await
    }

    /// Every home's record `name`.
    async fn copies(&self, name: &str) -> Result<Vec<Record<Repository>>, String> {
        let copies = self
            .reads
            .viewed()?
            .named::<RepositoryRecord>(name)
            .and_then(|held| held.resolving(&self.home))
            .map_err(|error| error.to_string())?;
        Ok(copies.iter().filter_map(|held| encoded(found(held))).collect())
    }

    /// The records `cover` selects, by the index keys each is read with: this home's alone when
    /// `local`.
    async fn covered(&self, cover: &IndexCover, local: bool) -> Option<Result<Vec<Record<Repository>>, String>> {
        let read = match self.reads.viewed() {
            Ok(read) => read,
            Err(error) => return Some(Err(error)),
        };
        let mut records = BTreeMap::new();
        let mut index = ViewIndex::default();
        let every = match by_name::<RepositoryRecord>(&read) {
            Ok(every) => every,
            Err(error) => return Some(Err(error.to_string())),
        };
        for (key, held) in every {
            if local && key.1 != self.home {
                continue;
            }
            let Some(record) = encoded(found(&held)) else { continue };
            match record_index_keys(&record) {
                Ok(keys) => index.set(&key, keys),
                Err(error) => tracing::warn!(%error, name = %key.0, home = %key.1, "a repository record is not indexed"),
            }
            records.insert(key, record);
        }
        Some(Ok(index.covered(cover).into_iter().filter_map(|key| records.remove(&key)).collect()))
    }

    async fn apply(
        &self,
        name: &str,
        version: Option<u64>,
        _labels: &BTreeMap<String, String>,
        annotations: &BTreeMap<String, String>,
        spec: &RepositorySpec,
    ) -> Result<Record<Repository>, WriteError> {
        spec.verify_key(&RepositoryKey(name.to_owned()))?;
        let verification_provenance = match annotations.get(VERIFICATION_PROVENANCE_ANNOTATION) {
            Some(json) => serde_json::from_str::<Vec<VerificationProvenance>>(json)
                .map_err(|error| format!("`{VERIFICATION_PROVENANCE_ANNOTATION}` does not decode: {error}"))?,
            None => Vec::new(),
        };
        self.write(name, version, |current| {
            // The observations stay: they are the reconciler's, written through the status.
            let mut record = RepositoryRecord::new(spec.clone())?;
            record.verification_project = annotations.get(VERIFICATION_PROJECT_ANNOTATION).map(Text::from);
            record.verification_provenance.clone_from(&verification_provenance);
            record.superseded_by = annotations.get(SUPERSEDED_BY_ANNOTATION).map(Text::from);
            if let Some(current) = current {
                record.default_branch = current.default_branch;
                record.default_branch_observations = current.default_branch_observations;
            }
            Ok(record)
        })
    }

    async fn set_status(&self, name: &str, version: u64, status: &RepositoryStatus) -> Result<Record<Repository>, WriteError> {
        self.write_status(name, version, status)
    }

    async fn delete(&self, name: &str) -> Result<(), String> {
        let Some(current) = self.log.get::<RepositoryRecord>(name, &self.home).map_err(|error| error.to_string())? else { return Ok(()) };
        match self.log.delete::<RepositoryRecord>(name, current.version, &PendingChange::new(NewChange::new(WRITER, self.now()))) {
            Ok(()) | Err(PlainError::Missing { .. }) => Ok(()),
            Err(error) => Err(format!("delete {KIND} {name}: {error}")),
        }
    }

    async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        self.changes.subscribe().map_err(|error| error.to_string())
    }
}
