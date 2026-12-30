//! One kind's engine port as the read surface reads and writes it: every home's records, each with
//! its home as provenance, the kind's built-ins beside them, and the kind's own write path.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak},
};

use flotilla_protocol::NodeId;
use flotilla_resources::{
    builtins,
    engine_records::{Change, IndexCover, KindRecords, PatchStatus, Record, WriteError},
    unreadable::{self, UnreadableRecord},
    FleetDesignation, InputMeta, ObjectMeta, Project, ProjectHierarchy, ReadResourceObject, ReplicationClass, Resource, ResourceError,
    ResourceObject, ResourceProvenance, FLEET_DESIGNATION_NAME,
};
use flotilla_schema::reads::{self, ReadShape};
use flotilla_store::{
    kind_ports::{ApplyMeta, KindKeyed, KindListed, KindQueried},
    MessageQuery, QueryIndex, StoreQuery,
};

use crate::Serving;

/// The resource version of a built-in, which never changes.
pub const BUILTIN_VERSION: &str = "builtin";

/// What follows a kind's name in the port's read counts.
const PORT: &str = " port";

/// One kind's engine port, served in the namespace the surface serves.
pub struct KindReads<R: Resource> {
    pub(crate) records: Arc<dyn KindRecords<R>>,
    pub(crate) serving: Weak<Serving>,
}

impl<R: Resource> Clone for KindReads<R> {
    fn clone(&self) -> Self {
        Self { records: Arc::clone(&self.records), serving: Weak::clone(&self.serving) }
    }
}

fn counted<R: Resource, T>(shape: ReadShape, read: Result<Vec<T>, String>) -> Result<Vec<T>, ResourceError> {
    let kind = format!("{}{PORT}", R::API_PATHS.kind);
    reads::read(&kind, shape);
    if let Ok(records) = &read {
        reads::rows(&kind, records.len());
    }
    read.map_err(ResourceError::other)
}

/// The kind's built-ins in `namespace`, each as a local read.
fn builtin_reads<R: Resource>(namespace: &str, name: Option<&str>) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
    let kind = R::API_PATHS.kind;
    builtins::builtin_definitions(kind)
        .map_err(ResourceError::invalid)?
        .iter()
        .filter(|builtin| name.is_none_or(|name| builtin.name == name))
        .map(|builtin| {
            let spec = serde_json::from_value::<R::Spec>(builtin.spec.clone())
                .map_err(|error| ResourceError::decode(format!("built-in {kind} `{}`: {error}", builtin.name)))?;
            let object = ResourceObject {
                metadata: ObjectMeta {
                    name: builtin.name.clone(),
                    namespace: namespace.to_owned(),
                    resource_version: BUILTIN_VERSION.to_owned(),
                    labels: builtin.labels.clone(),
                    annotations: BTreeMap::new(),
                    owner_references: Vec::new(),
                    finalizers: Vec::new(),
                    deletion_timestamp: None,
                    creation_timestamp: chrono::DateTime::<chrono::Utc>::UNIX_EPOCH,
                    merge: None,
                },
                spec,
                status: None,
            };
            Ok(ReadResourceObject { object, provenance: ResourceProvenance::Local })
        })
        .collect()
}

fn is_builtin<R: Resource>(name: &str) -> bool {
    builtins::is_builtin(R::API_PATHS.kind, name)
}

fn write_error(name: &str, error: WriteError) -> ResourceError {
    match error {
        WriteError::Stale => ResourceError::conflict(name, "stale resourceVersion"),
        WriteError::Failed(reason) => ResourceError::other(reason),
    }
}

impl<R: Resource> KindReads<R> {
    fn serving(&self) -> Result<Arc<Serving>, ResourceError> {
        self.serving.upgrade().ok_or_else(|| ResourceError::other("the read surface is gone"))
    }

    /// Whether `namespace` holds the kind's records: the one the surface serves, or any while it
    /// serves none.
    fn holds(&self, namespace: &str) -> bool {
        self.serving().is_ok_and(|serving| serving.namespace().is_none_or(|served| served == namespace))
    }

    /// Refuses a write through a namespace other than the one the surface serves: the kind's
    /// records can be in no other.
    fn refuse_write_elsewhere(&self, namespace: &str) -> Result<(), ResourceError> {
        match self.serving()?.namespace() {
            Some(served) if served != namespace => {
                Err(ResourceError::invalid(format!("{} is served in namespace {served}", R::API_PATHS.kind)))
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn holds_namespace(&self, namespace: &str) -> bool {
        self.holds(namespace)
    }

    pub(crate) fn read_in(&self, namespace: &str, record: Record<R>) -> ReadResourceObject<R> {
        self.read(namespace, record)
    }

    /// `record` as a read: this home's as local, another home's as a replica of that home.
    fn read(&self, namespace: &str, record: Record<R>) -> ReadResourceObject<R> {
        let provenance = if record.home == self.records.home() {
            ResourceProvenance::Local
        } else {
            ResourceProvenance::Replica { origin_root: NodeId::new(record.home.clone()), last_synced_at: flotilla_resources::clock::now() }
        };
        ReadResourceObject { object: record.into_object(namespace), provenance }
    }

    /// `records` as reads, followed by the built-ins (those named `name`, when given).
    fn reads(&self, namespace: &str, records: Vec<Record<R>>, name: Option<&str>) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        let mut reads: Vec<_> = records.into_iter().map(|record| self.read(namespace, record)).collect();
        reads.extend(builtin_reads::<R>(namespace, name)?);
        Ok(reads)
    }

    /// Every home's record of every name, read whole.
    pub(crate) async fn source_records(&self, namespace: &str) -> Result<Vec<Record<R>>, ResourceError> {
        if !self.holds(namespace) {
            return Ok(Vec::new());
        }
        counted::<R, _>(ReadShape::WholeKind, self.records.sources().await)
    }

    /// The record `change` is of, as a listing holds it.
    pub(crate) async fn listed_change(&self, change: &Change) -> Result<Option<Record<R>>, ResourceError> {
        let copies = counted::<R, _>(ReadShape::Keyed, self.records.sources_changed(change).await)?;
        Ok(copies.into_iter().find(|copy| copy.home == change.home))
    }

    /// This home's own records: no built-in and no other home's.
    pub async fn local(&self, namespace: &str) -> Result<Vec<ResourceObject<R>>, ResourceError> {
        let home = self.records.home();
        Ok(self
            .source_records(namespace)
            .await?
            .into_iter()
            .filter(|record| record.home == home && !is_builtin::<R>(&record.name))
            .map(|record| record.into_object(namespace))
            .collect())
    }

    /// Every home's copy of every record, with the built-ins.
    pub async fn sources(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        let records = self.source_records(namespace).await?;
        self.reads(namespace, records, None)
    }

    /// One record of each name, as the port resolves the homes holding it, with the built-ins.
    pub async fn resolved(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        let records = if self.holds(namespace) { counted::<R, _>(ReadShape::WholeKind, self.records.list().await)? } else { Vec::new() };
        self.reads(namespace, records, None)
    }

    /// The reads a listing including replicas holds: a definition once per name, any other kind
    /// every home's copy.
    pub async fn listed(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        match R::REPLICATION_CLASS {
            ReplicationClass::Definitions => self.resolved(namespace).await,
            // A home-local kind's records are this home's alone.
            ReplicationClass::None => Ok(self.local_reads(namespace).await?),
            _ => self.sources(namespace).await,
        }
    }

    async fn local_reads(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        let local = self.local(namespace).await?;
        Ok(local.into_iter().map(|object| ReadResourceObject { object, provenance: ResourceProvenance::Local }).collect())
    }

    /// The kind's records held here, at any home, that this build cannot decode.
    pub async fn unreadable(&self) -> Result<Vec<UnreadableRecord>, ResourceError> {
        self.records.unreadable().await.map_err(ResourceError::other)
    }

    /// Every home's copy of `name`, with a built-in of that name. Refused while one that is there is
    /// unreadable and so not among them.
    pub async fn copies(&self, namespace: &str, name: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        if !self.holds(namespace) {
            return self.reads(namespace, Vec::new(), Some(name));
        }
        // Read on both sides of the copies: one that turned unreadable, or readable, between them
        // is not missed.
        let mut unread = self.unreadable().await?;
        let records = counted::<R, _>(ReadShape::Keyed, self.records.copies(name).await)?;
        unread.extend(self.unreadable().await?);
        let missing = |unread: &UnreadableRecord| unread.name == name && !records.iter().any(|copy| copy.home == unread.home);
        unreadable::none(unread.into_iter().filter(missing)).map_err(ResourceError::other)?;
        self.reads(namespace, records, Some(name))
    }

    /// The record `name` the port chooses among the homes holding one, else a built-in of the name;
    /// this home's first.
    pub async fn chosen(&self, namespace: &str, name: &str) -> Result<Option<ReadResourceObject<R>>, ResourceError> {
        let chosen = match self.holds(namespace) {
            true => {
                let record = self.records.get(name).await.map_err(ResourceError::other)?;
                reads::read(&format!("{}{PORT}", R::API_PATHS.kind), ReadShape::Keyed);
                record
            }
            false => None,
        };
        let mut reads = self.reads(namespace, chosen.into_iter().collect(), Some(name))?;
        let local = reads.iter().position(|read| matches!(read.provenance, ResourceProvenance::Local));
        Ok(match local {
            Some(index) => Some(reads.swap_remove(index)),
            None => reads.into_iter().next(),
        })
    }

    /// This home's own record `name`: no built-in and no other home's.
    async fn own(&self, namespace: &str, name: &str) -> Result<Option<ResourceObject<R>>, ResourceError> {
        let own = |read: &ReadResourceObject<R>| matches!(read.provenance, ResourceProvenance::Local) && !is_builtin::<R>(name);
        if let Some(read) = self.chosen(namespace, name).await?.filter(own) {
            return Ok(Some(read.object));
        }
        Ok(self.copies(namespace, name).await?.into_iter().find(own).map(|read| read.object))
    }

    /// Record `name` as a get reads it: a definition as the homes declaring it resolve it, any
    /// other kind's this home's own.
    pub async fn get(&self, namespace: &str, name: &str) -> Result<ResourceObject<R>, ResourceError> {
        if R::REPLICATION_CLASS == ReplicationClass::Definitions {
            return self.chosen(namespace, name).await?.map(|read| read.object).ok_or_else(|| ResourceError::not_found(name));
        }
        self.own(namespace, name).await?.ok_or_else(|| ResourceError::not_found(name))
    }

    /// Record `name` as a read including replicas finds it, with its provenance: an observed
    /// kind's best copy by its rank, any other the port's choice, this home's first.
    pub async fn get_read(&self, namespace: &str, name: &str) -> Result<ReadResourceObject<R>, ResourceError> {
        if R::REPLICATION_CLASS == ReplicationClass::None {
            let object = self.own(namespace, name).await?.ok_or_else(|| ResourceError::not_found(name))?;
            return Ok(ReadResourceObject { object, provenance: ResourceProvenance::Local });
        }
        if R::RANKED_REPLICA_READS {
            let copies = self.copies(namespace, name).await?;
            return flotilla_resources::pick_replica_read(copies, |read| {
                (&read.object, matches!(read.provenance, ResourceProvenance::Local))
            })
            .ok_or_else(|| ResourceError::not_found(name));
        }
        self.chosen(namespace, name).await?.ok_or_else(|| ResourceError::not_found(name))
    }

    /// The newest record at any home whose labels hold `labels`, a retired one included where the
    /// port holds one; none for a definition kind, or where the port reads no records so.
    pub async fn newest_labelled(
        &self,
        namespace: &str,
        labels: &BTreeMap<String, String>,
    ) -> Result<Option<ReadResourceObject<R>>, ResourceError> {
        if R::REPLICATION_CLASS == ReplicationClass::Definitions || !self.holds(namespace) {
            return Ok(None);
        }
        match self.records.newest_labelled(labels).await {
            Some(newest) => Ok(newest.map_err(ResourceError::other)?.map(|record| self.read(namespace, record))),
            None => Ok(None),
        }
    }

    /// Every visible copy of `name`: a definition's one resolved read, any other kind every home's.
    pub async fn get_all(&self, namespace: &str, name: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        if matches!(R::REPLICATION_CLASS, ReplicationClass::Definitions | ReplicationClass::None) {
            return match self.get_read(namespace, name).await {
                Ok(read) => Ok(vec![read]),
                Err(ResourceError::NotFound { .. }) => Ok(Vec::new()),
                Err(error) => Err(error),
            };
        }
        self.copies(namespace, name).await
    }

    /// Where a reading of the kind's records now starts, as a resource version a watch resumes
    /// from.
    pub async fn position(&self) -> Result<String, ResourceError> {
        self.records.position().await.map(|position| position.encode()).map_err(ResourceError::other)
    }

    /// The reads `query` selects. A query for one receiver's open messages, or one whose rows the
    /// port's index keys cover, reads them through the port's index; any other reads them all. A
    /// merged read yields one definition per name and the built-ins once.
    pub async fn query(&self, namespace: &str, query: &StoreQuery) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        // The records are selected by declared fields alone: the rest are refused first.
        query.validate(flotilla_store::ResourceKind::of::<R>())?;
        let reads = self.reads_for(namespace, query).await?;
        let reads = select_reads(reads, query)?;
        match query.merged_definitions {
            true => {
                let (builtins, stored): (Vec<_>, Vec<_>) = reads.into_iter().partition(|read| is_builtin::<R>(&read.object.metadata.name));
                let merged = flotilla_store::merge_cached_definitions(stored, &NodeId::new(self.records.home()))?;
                Ok(merged
                    .into_iter()
                    .map(|object| ReadResourceObject { object, provenance: ResourceProvenance::Local })
                    .chain(builtins)
                    .collect())
            }
            false => Ok(reads),
        }
    }

    async fn reads_for(&self, namespace: &str, query: &StoreQuery) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        if !self.holds(namespace) {
            return self.reads(namespace, Vec::new(), None);
        }
        if let Some(receiver) = query.message.as_ref().and_then(MessageQuery::open_receiver) {
            if let Some(open) = self.records.open_to(receiver).await {
                return self.reads(namespace, counted::<R, _>(ReadShape::Index, open)?, None);
            }
        }
        if let Some(cover) = self.cover(namespace, query).await? {
            // A query of this home's rows reads none of another home's.
            if let Some(held) = self.records.covered(&cover, !query.include_replicas).await {
                return self.reads(namespace, counted::<R, _>(ReadShape::Index, held)?, None);
            }
        }
        self.sources(namespace).await
    }

    /// The rows `query` may select, through the port's index: its own keys, its alternatives when
    /// each of them is covered, and each relation to rows of this kind. `None` when the query
    /// selects by nothing covered, or the port keeps no index.
    fn cover<'a>(
        &'a self,
        namespace: &'a str,
        query: &'a StoreQuery,
    ) -> futures::future::BoxFuture<'a, Result<Option<IndexCover>, ResourceError>> {
        Box::pin(async move {
            let mut parts = query.index_parts();
            if let Some(alternatives) = &query.any_of {
                let mut covers = Vec::with_capacity(alternatives.len());
                for alternative in alternatives {
                    match self.cover(namespace, alternative).await? {
                        Some(cover) => covers.push(cover),
                        None => {
                            covers.clear();
                            break;
                        }
                    }
                }
                if !covers.is_empty() {
                    parts.push(IndexCover::Any(covers));
                }
            }
            for (field, selection) in &query.field_matches_query {
                if selection.source_kind.as_deref().is_none_or(|kind| kind == R::API_PATHS.kind) {
                    let Some(cover) = self.cover(namespace, &selection.query).await? else { continue };
                    let Some(related) = self.records.covered(&cover, !selection.query.include_replicas).await else { continue };
                    let related = select_reads(self.reads(namespace, related.map_err(ResourceError::other)?, None)?, &selection.query)?;
                    let source = format!("field:{}", selection.field);
                    let mut keys = BTreeSet::new();
                    for read in &related {
                        keys.extend(
                            flotilla_store::object_index_keys(&read.object)?
                                .into_iter()
                                .filter(|(key, _)| *key == source)
                                .map(|(_, value)| (format!("field:{field}"), value)),
                        );
                    }
                    parts.push(IndexCover::Any(vec![cover, IndexCover::AnyKey(keys)]));
                }
            }
            Ok(match parts.len() {
                0 => None,
                1 => parts.pop(),
                _ => Some(IndexCover::All(parts)),
            })
        })
    }

    /// Writes `spec` under `meta` at this home, through the kind's port, as `writer`. A definition
    /// is admitted first: no built-in's name, a sound project hierarchy, and its siblings' checks;
    /// a record another home holds is that home's to write.
    pub async fn apply(&self, namespace: &str, meta: ApplyMeta, spec: R::Spec) -> Result<ResourceObject<R>, ResourceError> {
        self.refuse_write_elsewhere(namespace)?;
        if R::REPLICATION_CLASS == ReplicationClass::Definitions {
            let meta = match self.get_read(namespace, &meta.name).await {
                Ok(existing) if matches!(existing.provenance, ResourceProvenance::Local) => meta.for_update(&existing.object.metadata),
                Ok(_) => return Err(self.not_held_here(namespace, &meta.name).await?),
                Err(ResourceError::NotFound { .. }) => meta.for_create(),
                Err(error) => return Err(error),
            };
            return self.admit(namespace, &meta, None, &spec).await;
        }
        match self.own(namespace, &meta.name).await? {
            Some(existing) => {
                let meta = meta.for_update(&existing.metadata);
                if !self.records.ownership().commands_write() {
                    return self.write(namespace, &meta, None, &spec).await;
                }
                let version = existing
                    .metadata
                    .resource_version
                    .parse::<u64>()
                    .map_err(|_| ResourceError::conflict(&meta.name, "stale resourceVersion"))?;
                R::validate_spec_update(&existing.spec, &spec)?;
                R::validate_spec(&meta, &spec)?;
                self.write(namespace, &meta, Some(version), &spec).await
            }
            None => match self.not_held_here(namespace, &meta.name).await? {
                ResourceError::NotFound { .. } => {
                    let meta = meta.for_create();
                    R::validate_spec(&meta, &spec)?;
                    self.write(namespace, &meta, None, &spec).await
                }
                held_elsewhere => Err(held_elsewhere),
            },
        }
    }

    async fn admit(
        &self,
        namespace: &str,
        meta: &InputMeta,
        version: Option<u64>,
        spec: &R::Spec,
    ) -> Result<ResourceObject<R>, ResourceError> {
        if is_builtin::<R>(&meta.name) {
            return Err(ResourceError::invalid(format!(
                "{} `{}` is built in and read-only; declare a variant under a new name",
                R::API_PATHS.kind,
                meta.name
            )));
        }
        let serving = self.serving()?;
        let hierarchy_kind = matches!(R::API_PATHS.kind, "Project" | "FleetDesignation");
        let _admission = match hierarchy_kind {
            true => Some(serving.hierarchy.lock().await),
            false => None,
        };
        R::validate_spec(meta, spec)?;
        if hierarchy_kind {
            self.validate_hierarchy(&serving, namespace, &meta.name, spec).await?;
        } else if R::VALIDATE_NAMESPACE_SPEC {
            let siblings: Vec<_> = self
                .resolved(namespace)
                .await?
                .into_iter()
                .map(|read| read.object)
                .filter(|object| object.metadata.name != meta.name)
                .collect();
            R::validate_spec_with_named_siblings(meta, spec, &siblings)?;
        }
        self.write(namespace, meta, version, spec).await
    }

    /// Writes this home's record `meta.name`, admitted as [`Self::apply`] admits it; a conflict
    /// when this home already holds one.
    pub async fn create(&self, namespace: &str, meta: &InputMeta, spec: R::Spec) -> Result<ResourceObject<R>, ResourceError> {
        self.refuse_write_elsewhere(namespace)?;
        if self.own(namespace, &meta.name).await?.is_some() {
            return Err(ResourceError::conflict(&meta.name, "resource already exists"));
        }
        if R::REPLICATION_CLASS == ReplicationClass::Definitions {
            return self.admit(namespace, meta, None, &spec).await;
        }
        // Another home's copy of the name does not stop this home writing its own.
        R::validate_spec(meta, &spec)?;
        self.write(namespace, meta, None, &spec).await
    }

    /// Writes `spec` over this home's record `meta.name` while it is still at `resource_version`:
    /// the port checks the version in its own order of writes, so no other write lands between.
    pub async fn update(
        &self,
        namespace: &str,
        meta: &InputMeta,
        resource_version: &str,
        spec: R::Spec,
    ) -> Result<ResourceObject<R>, ResourceError> {
        self.refuse_write_elsewhere(namespace)?;
        let Some(current) = self.own(namespace, &meta.name).await? else {
            return Err(self.not_held_here(namespace, &meta.name).await?);
        };
        if !self.records.ownership().commands_write() {
            return self.write(namespace, meta, None, &spec).await;
        }
        let version = resource_version.parse::<u64>().map_err(|_| ResourceError::conflict(&meta.name, "stale resourceVersion"))?;
        if R::REPLICATION_CLASS == ReplicationClass::Definitions {
            return self.admit(namespace, meta, Some(version), &spec).await;
        }
        R::validate_spec_update(&current.spec, &spec)?;
        R::validate_spec(meta, &spec)?;
        self.write(namespace, meta, Some(version), &spec).await
    }

    /// Whether the project hierarchy stays sound with `spec` written as `name`.
    async fn validate_hierarchy(&self, serving: &Serving, namespace: &str, name: &str, spec: &R::Spec) -> Result<(), ResourceError> {
        let projects = serving.kind::<Project>().ok_or_else(|| ResourceError::other("the surface serves no Project"))?;
        let designations =
            serving.kind::<FleetDesignation>().ok_or_else(|| ResourceError::other("the surface serves no FleetDesignation"))?;
        let mut declared: BTreeMap<_, _> =
            projects.resolved(namespace).await?.into_iter().map(|read| (read.object.metadata.name, read.object.spec.parent)).collect();
        let mut fleet = match designations.get(namespace, FLEET_DESIGNATION_NAME).await {
            Ok(designation) => Some(designation.spec.project),
            Err(ResourceError::NotFound { .. }) => None,
            Err(error) => return Err(error),
        };
        let spec = serde_json::to_value(spec).map_err(|error| ResourceError::decode(error.to_string()))?;
        if R::API_PATHS.kind == "Project" {
            let spec: flotilla_resources::ProjectSpec =
                serde_json::from_value(spec).map_err(|error| ResourceError::decode(error.to_string()))?;
            declared.insert(name.to_owned(), spec.parent);
            return ProjectHierarchy::from_declared(declared, fleet).validate_project_chain(name);
        }
        let spec: flotilla_resources::FleetDesignationSpec =
            serde_json::from_value(spec).map_err(|error| ResourceError::decode(error.to_string()))?;
        fleet = Some(spec.project);
        ProjectHierarchy::new(declared, fleet).map(|_| ())
    }

    async fn write(
        &self,
        namespace: &str,
        meta: &InputMeta,
        version: Option<u64>,
        spec: &R::Spec,
    ) -> Result<ResourceObject<R>, ResourceError> {
        let record = self
            .records
            .apply(&meta.name, version, &meta.labels, &meta.annotations, spec)
            .await
            .map_err(|error| write_error(&meta.name, error))?;
        Ok(record.into_object(namespace))
    }

    /// Why a write of `name` fails when this home holds no copy: the kind's refusal, naming the
    /// homes that hold copies; otherwise not found.
    async fn not_held_here(&self, namespace: &str, name: &str) -> Result<ResourceError, ResourceError> {
        self.refuse_write_elsewhere(namespace)?;
        let copies = counted::<R, _>(ReadShape::Keyed, self.records.copies(name).await)?;
        if copies.is_empty() {
            return Ok(ResourceError::not_found(name));
        }
        let homes = copies.iter().map(|copy| copy.home.as_str()).collect::<Vec<_>>();
        Ok(ResourceError::conflict(name, self.records.ownership().refusal(name, &homes)))
    }

    /// Replaces this home's record `name`'s status with `status`, from the version it now holds,
    /// a few times over a write that raced it.
    pub async fn replace_status(&self, namespace: &str, name: &str, status: &R::Status) -> Result<ResourceObject<R>, ResourceError> {
        self.refuse_write_elsewhere(namespace)?;
        for _ in 0..3 {
            let Some(current) = self.own(namespace, name).await? else { return Err(self.not_held_here(namespace, name).await?) };
            let version = match current.metadata.resource_version.parse::<u64>() {
                Ok(version) => version,
                Err(_) if !self.records.ownership().commands_write() => 0,
                Err(_) => return Err(ResourceError::conflict(name, "stale resourceVersion")),
            };
            match self.records.set_status(name, version, status).await {
                Ok(record) => return Ok(record.into_object(namespace)),
                Err(WriteError::Stale) => continue,
                Err(WriteError::Failed(reason)) => return Err(ResourceError::other(reason)),
            }
        }
        Err(ResourceError::conflict(name, "status patch retry budget exhausted"))
    }

    /// Writes `status` over this home's record `name` while it is still at `resource_version`.
    pub async fn set_status(
        &self,
        namespace: &str,
        name: &str,
        resource_version: &str,
        status: &R::Status,
    ) -> Result<ResourceObject<R>, ResourceError> {
        self.refuse_write_elsewhere(namespace)?;
        let version = match resource_version.parse::<u64>() {
            Ok(version) => version,
            // A port that refuses every status write refuses it for that reason, whatever version.
            Err(_) if !self.records.ownership().commands_write() => 0,
            Err(_) => return Err(ResourceError::conflict(name, "stale resourceVersion")),
        };
        match self.records.set_status(name, version, status).await {
            Ok(record) => Ok(record.into_object(namespace)),
            Err(WriteError::Stale) => Err(ResourceError::conflict(name, "stale resourceVersion")),
            Err(WriteError::Failed(reason)) => {
                // A record this home does not hold is not found, or named as another home's.
                if self.records.ownership().commands_write() && self.own(namespace, name).await?.is_none() {
                    return Err(self.not_held_here(namespace, name).await?);
                }
                Err(ResourceError::other(reason))
            }
        }
    }

    /// Deletes this home's record `name`, returning it as it read; another home's is that home's to
    /// delete. A definition that roots or parents the project hierarchy is refused.
    pub async fn delete(&self, namespace: &str, name: &str) -> Result<ResourceObject<R>, ResourceError> {
        self.refuse_write_elsewhere(namespace)?;
        if R::REPLICATION_CLASS == ReplicationClass::Definitions {
            if is_builtin::<R>(name) {
                return Err(ResourceError::invalid(format!(
                    "{} `{name}` is built in and read-only; declare a variant under a new name",
                    R::API_PATHS.kind
                )));
            }
            let serving = self.serving()?;
            let _admission = match R::API_PATHS.kind {
                "Project" | "FleetDesignation" => Some(serving.hierarchy.lock().await),
                _ => None,
            };
            if R::API_PATHS.kind == "Project" {
                let hierarchy = self.hierarchy(&serving, namespace).await?;
                if hierarchy.fleet() == Some(name) || !hierarchy.descendants(name)?.is_empty() {
                    return Err(ResourceError::invalid(format!(
                        "Project `{name}` is the fleet or has descendants; reparent before deleting"
                    )));
                }
            }
        }
        let object = match self.own(namespace, name).await? {
            Some(object) => object,
            None => {
                // The port answers a delete of a name it does not hold too, refusing it when the
                // kind takes no writes.
                self.records.delete(name).await.map_err(ResourceError::invalid)?;
                return Err(self.not_held_here(namespace, name).await?);
            }
        };
        self.records.delete(name).await.map_err(ResourceError::other)?;
        Ok(object)
    }

    async fn hierarchy(&self, serving: &Serving, namespace: &str) -> Result<ProjectHierarchy, ResourceError> {
        let projects = serving.kind::<Project>().ok_or_else(|| ResourceError::other("the surface serves no Project"))?;
        let designations =
            serving.kind::<FleetDesignation>().ok_or_else(|| ResourceError::other("the surface serves no FleetDesignation"))?;
        let declared =
            projects.resolved(namespace).await?.into_iter().map(|read| (read.object.metadata.name, read.object.spec.parent)).collect();
        let fleet = match designations.get(namespace, FLEET_DESIGNATION_NAME).await {
            Ok(designation) => Some(designation.spec.project),
            Err(ResourceError::NotFound { .. }) => None,
            Err(error) => return Err(error),
        };
        Ok(ProjectHierarchy::from_declared(declared, fleet))
    }

    /// Whether any home holds a record of the kind; `local` asks of this home's alone.
    pub(crate) async fn holds_any(&self, namespace: &str, local: bool) -> Result<bool, ResourceError> {
        if !self.records.reads() {
            return Ok(false);
        }
        let home = self.records.home();
        let records = self.source_records(namespace).await?;
        Ok(if local { records.iter().any(|record| record.home == home) } else { !records.is_empty() })
    }
}

/// `reads` that `query` selects, by its keys and its message selection.
fn select_reads<R: Resource>(reads: Vec<ReadResourceObject<R>>, query: &StoreQuery) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
    let reads: Vec<_> = reads
        .into_iter()
        .filter(|read| query.include_replicas || matches!(read.provenance, ResourceProvenance::Local))
        .filter(|read| query.merged_definitions || !is_builtin::<R>(&read.object.metadata.name))
        .collect();
    let mut index = QueryIndex::default();
    let mut messages = BTreeSet::new();
    for read in &reads {
        if query.message.as_ref().map_or(Ok(true), |message| message.selects(&read.object))? {
            messages.insert(read.object.metadata.name.clone());
        }
        index.update_object(&read.object.metadata.name, Some(&read.object))?;
    }
    let selected = index.names(query);
    Ok(reads
        .into_iter()
        .filter(|read| selected.contains(&read.object.metadata.name) && messages.contains(&read.object.metadata.name))
        .collect())
}

#[async_trait::async_trait]
impl<R: Resource> KindKeyed<R> for KindReads<R> {
    async fn unreadable(&self) -> Result<Vec<UnreadableRecord>, ResourceError> {
        KindReads::unreadable(self).await
    }

    async fn get(&self, namespace: &str, name: &str) -> Result<ResourceObject<R>, ResourceError> {
        KindReads::get(self, namespace, name).await
    }

    async fn get_read(&self, namespace: &str, name: &str) -> Result<ReadResourceObject<R>, ResourceError> {
        KindReads::get_read(self, namespace, name).await
    }

    async fn get_all(&self, namespace: &str, name: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        KindReads::get_all(self, namespace, name).await
    }

    async fn apply(&self, namespace: &str, meta: ApplyMeta, spec: R::Spec) -> Result<ResourceObject<R>, ResourceError> {
        KindReads::apply(self, namespace, meta, spec).await
    }

    async fn create(&self, namespace: &str, meta: &InputMeta, spec: R::Spec) -> Result<ResourceObject<R>, ResourceError> {
        KindReads::create(self, namespace, meta, spec).await
    }

    async fn update(
        &self,
        namespace: &str,
        meta: &InputMeta,
        resource_version: &str,
        spec: R::Spec,
    ) -> Result<ResourceObject<R>, ResourceError> {
        KindReads::update(self, namespace, meta, resource_version, spec).await
    }

    async fn replace_status(&self, namespace: &str, name: &str, status: &R::Status) -> Result<ResourceObject<R>, ResourceError> {
        KindReads::replace_status(self, namespace, name, status).await
    }

    async fn set_status(
        &self,
        namespace: &str,
        name: &str,
        resource_version: &str,
        status: &R::Status,
    ) -> Result<ResourceObject<R>, ResourceError> {
        KindReads::set_status(self, namespace, name, resource_version, status).await
    }

    async fn port_patch_status(
        &self,
        namespace: &str,
        name: &str,
        patch: &PatchStatus<'_, R::Status>,
    ) -> Option<Result<bool, ResourceError>> {
        if let Err(error) = self.refuse_write_elsewhere(namespace) {
            return Some(Err(error));
        }
        Some(self.records.patch_status(name, patch).await?.map_err(ResourceError::other))
    }

    async fn delete(&self, namespace: &str, name: &str) -> Result<ResourceObject<R>, ResourceError> {
        KindReads::delete(self, namespace, name).await
    }

    async fn changes(&self) -> Result<futures::stream::BoxStream<'static, ()>, ResourceError> {
        self.records.changes().await.map_err(ResourceError::other)
    }
}

#[async_trait::async_trait]
impl<R: Resource> KindQueried<R> for KindReads<R> {
    async fn watch(
        &self,
        namespace: &str,
    ) -> Result<futures::stream::BoxStream<'static, Result<flotilla_resources::ReadWatchEvent<R>, ResourceError>>, ResourceError> {
        KindReads::watch(self, namespace).await
    }

    async fn watch_caught(
        &self,
        namespace: &str,
    ) -> Result<
        (
            futures::stream::BoxStream<'static, Result<flotilla_resources::ReadWatchEvent<R>, ResourceError>>,
            flotilla_store::kind_ports::CatchUp,
        ),
        ResourceError,
    > {
        KindReads::watch_caught(self, namespace).await
    }

    async fn record_changes(
        &self,
        namespace: &str,
    ) -> Result<futures::stream::BoxStream<'static, Result<Change, ResourceError>>, ResourceError> {
        KindReads::record_changes(self, namespace).await
    }

    async fn query(&self, namespace: &str, query: &StoreQuery) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        KindReads::query(self, namespace, query).await
    }

    async fn position(&self) -> Result<String, ResourceError> {
        KindReads::position(self).await
    }

    async fn newest_labelled(
        &self,
        namespace: &str,
        labels: &BTreeMap<String, String>,
    ) -> Result<Option<ReadResourceObject<R>>, ResourceError> {
        KindReads::newest_labelled(self, namespace, labels).await
    }
}

#[async_trait::async_trait]
impl<R: Resource> KindListed<R> for KindReads<R> {
    async fn local(&self, namespace: &str) -> Result<Vec<ResourceObject<R>>, ResourceError> {
        KindReads::local(self, namespace).await
    }

    async fn listed(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        KindReads::listed(self, namespace).await
    }

    async fn resolved(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        KindReads::resolved(self, namespace).await
    }

    async fn sources(&self, namespace: &str) -> Result<Vec<ReadResourceObject<R>>, ResourceError> {
        KindReads::sources(self, namespace).await
    }
}
