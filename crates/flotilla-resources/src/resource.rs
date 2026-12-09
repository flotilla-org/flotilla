use std::{borrow::Cow, collections::BTreeMap, fmt::Debug};

use chrono::{DateTime, Utc};
pub use flotilla_protocol::versions::RESOURCE_API_VERSION as API_VERSION;
use flotilla_protocol::NodeId;
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::{
    error::ResourceError,
    labels::{LifecycleAuthority, AUTHORITY_LABEL},
    status_patch::StatusPatch,
    watch::{ResourceList, WatchEvent},
};

macro_rules! define_resource {
    ($name:ident, $plural:literal, $spec:ty, $status:ty, $patch:ty, replication = $replication:expr $(, initial_status = $initializer:path)? $(, canonicalize_spec = $canonicalizer:path)?, queryable = $fields:expr $(, indexed_values = $indexer:path)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $name;

        impl $crate::resource::Resource for $name {
            type Spec = $spec;
            type Status = $status;
            type StatusPatch = $patch;
            const QUERYABLE_FIELDS: &'static [&'static str] = $fields;

            const API_PATHS: $crate::resource::ApiPaths =
                $crate::resource::ApiPaths { group: "flotilla.work", version: $crate::resource::API_VERSION, plural: $plural, kind: stringify!($name) };
            const REPLICATION_CLASS: $crate::ReplicationClass = $replication;

            $(fn canonicalize_spec<'a>(labels: &std::collections::BTreeMap<String, String>, spec: std::borrow::Cow<'a, Self::Spec>) -> Result<std::borrow::Cow<'a, Self::Spec>, $crate::ResourceError> {
                $canonicalizer(labels, spec)
            })?

            $(fn initial_status(meta: &$crate::InputMeta) -> Result<Option<Self::Status>, $crate::ResourceError> {
                $initializer(meta)
            })?

            $(fn indexed_values(spec: &Self::Spec, path: &str) -> Option<Vec<String>> {
                $indexer(spec, path)
            })?
        }
    };
    ($name:ident, $plural:literal, $spec:ty, $status:ty, $patch:ty, replication = $replication:expr, validate_spec_update = $validator:path, queryable = $fields:expr $(, indexed_values = $indexer:path)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $name;

        impl $crate::resource::Resource for $name {
            type Spec = $spec;
            type Status = $status;
            type StatusPatch = $patch;
            const QUERYABLE_FIELDS: &'static [&'static str] = $fields;

            const API_PATHS: $crate::resource::ApiPaths =
                $crate::resource::ApiPaths { group: "flotilla.work", version: $crate::resource::API_VERSION, plural: $plural, kind: stringify!($name) };
            const REPLICATION_CLASS: $crate::ReplicationClass = $replication;

            fn validate_spec_update(current: &Self::Spec, requested: &Self::Spec) -> Result<(), $crate::ResourceError> {
                $validator(current, requested)
            }

            $(fn indexed_values(spec: &Self::Spec, path: &str) -> Option<Vec<String>> {
                $indexer(spec, path)
            })?
        }
    };
    ($name:ident, $plural:literal, $spec:ty, $status:ty, $patch:ty, replication = $replication:expr, validate_spec_update = $validator:path) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $name;

        impl $crate::resource::Resource for $name {
            type Spec = $spec;
            type Status = $status;
            type StatusPatch = $patch;
            const QUERYABLE_FIELDS: &'static [&'static str] = &["metadata.name"];

            const API_PATHS: $crate::resource::ApiPaths =
                $crate::resource::ApiPaths { group: "flotilla.work", version: $crate::resource::API_VERSION, plural: $plural, kind: stringify!($name) };
            const REPLICATION_CLASS: $crate::ReplicationClass = $replication;

            fn validate_spec_update(current: &Self::Spec, requested: &Self::Spec) -> Result<(), $crate::ResourceError> {
                $validator(current, requested)
            }
        }
    };
    ($name:ident, $plural:literal, $spec:ty, $status:ty, $patch:ty, validate_spec_update = $validator:path) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $name;

        impl $crate::resource::Resource for $name {
            type Spec = $spec;
            type Status = $status;
            type StatusPatch = $patch;
            const QUERYABLE_FIELDS: &'static [&'static str] = &["metadata.name"];

            const API_PATHS: $crate::resource::ApiPaths =
                $crate::resource::ApiPaths { group: "flotilla.work", version: $crate::resource::API_VERSION, plural: $plural, kind: stringify!($name) };

            fn validate_spec_update(current: &Self::Spec, requested: &Self::Spec) -> Result<(), $crate::ResourceError> {
                $validator(current, requested)
            }
        }
    };
    ($name:ident, $plural:literal, $spec:ty, $status:ty, $patch:ty, replication = $replication:expr, event_history = $history:expr, queryable = $fields:expr) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $name;

        impl $crate::resource::Resource for $name {
            type Spec = $spec;
            type Status = $status;
            type StatusPatch = $patch;
            const QUERYABLE_FIELDS: &'static [&'static str] = $fields;

            const API_PATHS: $crate::resource::ApiPaths =
                $crate::resource::ApiPaths { group: "flotilla.work", version: $crate::resource::API_VERSION, plural: $plural, kind: stringify!($name) };
            const REPLICATION_CLASS: $crate::ReplicationClass = $replication;
            const EVENT_HISTORY: $crate::EventHistory = $history;
        }
    };
    ($name:ident, $plural:literal, $spec:ty, $status:ty, $patch:ty, replication = $replication:expr, event_history = $history:expr) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $name;

        impl $crate::resource::Resource for $name {
            type Spec = $spec;
            type Status = $status;
            type StatusPatch = $patch;
            const QUERYABLE_FIELDS: &'static [&'static str] = &["metadata.name"];

            const API_PATHS: $crate::resource::ApiPaths =
                $crate::resource::ApiPaths { group: "flotilla.work", version: $crate::resource::API_VERSION, plural: $plural, kind: stringify!($name) };
            const REPLICATION_CLASS: $crate::ReplicationClass = $replication;
            const EVENT_HISTORY: $crate::EventHistory = $history;
        }
    };
    ($name:ident, $plural:literal, $spec:ty, $status:ty, $patch:ty, replication = $replication:expr) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $name;

        impl $crate::resource::Resource for $name {
            type Spec = $spec;
            type Status = $status;
            type StatusPatch = $patch;
            const QUERYABLE_FIELDS: &'static [&'static str] = &["metadata.name"];

            const API_PATHS: $crate::resource::ApiPaths =
                $crate::resource::ApiPaths { group: "flotilla.work", version: $crate::resource::API_VERSION, plural: $plural, kind: stringify!($name) };
            const REPLICATION_CLASS: $crate::ReplicationClass = $replication;
        }
    };
    ($name:ident, $plural:literal, $spec:ty, $status:ty, $patch:ty, immutable_spec) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $name;

        impl $crate::resource::Resource for $name {
            type Spec = $spec;
            type Status = $status;
            type StatusPatch = $patch;
            const QUERYABLE_FIELDS: &'static [&'static str] = &["metadata.name"];

            const API_PATHS: $crate::resource::ApiPaths =
                $crate::resource::ApiPaths { group: "flotilla.work", version: $crate::resource::API_VERSION, plural: $plural, kind: stringify!($name) };

            fn validate_spec_update(current: &Self::Spec, requested: &Self::Spec) -> Result<(), $crate::ResourceError> {
                let current = serde_json::to_value(current)
                    .map_err(|error| $crate::ResourceError::decode(format!("serialize current spec: {error}")))?;
                let requested = serde_json::to_value(requested)
                    .map_err(|error| $crate::ResourceError::decode(format!("serialize requested spec: {error}")))?;
                if current == requested {
                    Ok(())
                } else {
                    Err($crate::ResourceError::invalid(concat!(stringify!($name), " spec is immutable after creation")))
                }
            }
        }
    };
    ($name:ident, $plural:literal, $spec:ty, $status:ty, $patch:ty) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct $name;

        impl $crate::resource::Resource for $name {
            type Spec = $spec;
            type Status = $status;
            type StatusPatch = $patch;
            const QUERYABLE_FIELDS: &'static [&'static str] = &["metadata.name"];

            const API_PATHS: $crate::resource::ApiPaths =
                $crate::resource::ApiPaths { group: "flotilla.work", version: $crate::resource::API_VERSION, plural: $plural, kind: stringify!($name) };
        }
    };
}

pub(crate) use define_resource;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiPaths {
    pub group: &'static str,
    pub version: &'static str,
    pub plural: &'static str,
    pub kind: &'static str,
}

pub trait Resource: Send + Sync + 'static {
    type Spec: Serialize + DeserializeOwned + Send + Sync + Debug + Clone;
    type Status: Serialize + DeserializeOwned + Send + Sync + Debug + Clone;
    type StatusPatch: StatusPatch<Self::Status>;

    const API_PATHS: ApiPaths;
    /// Equality-queryable serialized paths. Backends reject undeclared paths.
    /// Removing a declaration refuses new queries but retains its additive SQLite
    /// index and migration record; dropping obsolete indexes needs a named migration.
    const QUERYABLE_FIELDS: &'static [&'static str] = &["metadata.name"];
    /// Numeric fields use a text expression index so the wire equality vocabulary
    /// has the same canonical scalar representation on every backend.
    const QUERYABLE_NUMERIC_FIELDS: &'static [&'static str] = &[];
    const REPLICATION_CLASS: crate::ReplicationClass = crate::ReplicationClass::None;
    /// Resumable watch history kept per local event stream. Latest-value kinds
    /// keep one event so lagging watchers relist instead of replaying history.
    const EVENT_HISTORY: crate::EventHistory = Self::REPLICATION_CLASS.event_history();

    /// Select every visible copy using `replica_read_rank` instead of local-first reads.
    const RANKED_REPLICA_READS: bool = false;

    /// Higher ranks are better; tuples are compared lexicographically.
    /// Rank observed subjects: missing status sorts last, then observation time
    /// and authority. Shared selection adds local preference on an exact tie.
    /// Status-less copies tie on time; their creation timestamps intentionally do not participate.
    fn replica_read_rank(_object: &ResourceObject<Self>) -> (Option<DateTime<Utc>>, &str)
    where
        Self: Sized,
    {
        (None, "")
    }

    /// Opt in to sibling validation at the authoritative write boundary.
    const VALIDATE_NAMESPACE_SPEC: bool = false;

    fn validate_spec_with_siblings(_spec: &Self::Spec, _siblings: &[Self::Spec]) -> Result<(), ResourceError> {
        Ok(())
    }

    /// Named sibling view for graph invariants, checked under the local store lock.
    fn validate_spec_with_named_siblings(
        meta: &InputMeta,
        spec: &Self::Spec,
        siblings: &[ResourceObject<Self>],
    ) -> Result<(), ResourceError>
    where
        Self: Sized,
    {
        let _ = meta;
        Self::validate_spec_with_siblings(spec, &siblings.iter().map(|object| object.spec.clone()).collect::<Vec<_>>())
    }

    /// Derive creation-time status from admission metadata before publishing Added.
    /// Backends commit this with the spec under the same lock or transaction, and
    /// validate it as the first status write. Updates never rerun initialization.
    fn initial_status(_meta: &InputMeta) -> Result<Option<Self::Status>, ResourceError> {
        Ok(None)
    }

    /// Resolve legacy spec identity held in metadata labels before typed reads,
    /// canonical writes and no-op comparisons. The default moves the spec intact.
    fn canonicalize_spec<'a>(_labels: &BTreeMap<String, String>, spec: Cow<'a, Self::Spec>) -> Result<Cow<'a, Self::Spec>, ResourceError> {
        Ok(spec)
    }

    /// The values the declared query path `path` indexes for `spec` when they are derived from
    /// it rather than held at the path; `None` indexes what the path holds.
    fn indexed_values(_spec: &Self::Spec, _path: &str) -> Option<Vec<String>> {
        None
    }

    fn validate_spec(_meta: &InputMeta, _spec: &Self::Spec) -> Result<(), ResourceError> {
        Ok(())
    }

    fn validate_spec_update(_current: &Self::Spec, _requested: &Self::Spec) -> Result<(), ResourceError> {
        Ok(())
    }

    /// A lifecycle that can replace legacy phase validation for local controller observations.
    const STATUS_LIFECYCLE_KIND: Option<crate::lifecycle_reads::ProvisioningKind> = None;

    /// Non-lifecycle constraints remain in force when the engine owns the phase.
    fn validate_engine_status_update(current: Option<&Self::Status>, requested: &Self::Status) -> Result<(), ResourceError> {
        Self::validate_status_update(current, requested)
    }

    /// Validates a status write against the currently stored status after
    /// optimistic concurrency has established which version is current.
    fn validate_status_update(_current: Option<&Self::Status>, _requested: &Self::Status) -> Result<(), ResourceError> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OwnerReference {
    #[serde(rename = "apiVersion")]
    pub api_version: String,
    pub kind: String,
    pub name: String,
    pub controller: bool,
}

/// One causally unique write in a definitions-class record.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CausalDot {
    pub author_root: NodeId,
    pub author_counter: u64,
}

/// Causal state captured when a field was last authored.
///
/// The field-local context keeps a later disjoint-field edit from
/// accidentally resolving an existing conflict in this field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldMergeMetadata {
    pub dot: CausalDot,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub seen: BTreeMap<NodeId, u64>,
    pub written_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writer: Option<crate::WriterIdentity>,
}

/// One causally-maximal value shown when a definitions field conflicts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeConflictSibling {
    pub value: serde_json::Value,
    pub dot: CausalDot,
    pub written_at: DateTime<Utc>,
}

/// Store-authored causal metadata for a definitions-class object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeMetadata {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, FieldMergeMetadata>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub seen: BTreeMap<NodeId, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub conflicts: BTreeMap<String, Vec<MergeConflictSibling>>,
}

// ADR 0047: this reserved key is retired across every kind's metadata, including
// Projects from the previous generation. Remove it one fleet roll after #2484 ships.
pub const BOOTSTRAP_PATH_ANNOTATION: &str = "flotilla.work/project-bootstrap-path";

// ADR 0047: previous-generation metadata carried a host-local bootstrap path.
// The reserved key is stripped for all resource kinds, not only Projects.
// Accept and drop it; remove this decode shim one fleet roll after #2484 ships.
fn decode_annotations<'de, D: serde::Deserializer<'de>>(decoder: D) -> Result<BTreeMap<String, String>, D::Error> {
    let mut annotations = BTreeMap::<String, String>::deserialize(decoder)?;
    annotations.remove(BOOTSTRAP_PATH_ANNOTATION);
    Ok(annotations)
}

fn encode_annotations<S: serde::Serializer>(annotations: &BTreeMap<String, String>, encoder: S) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeMap;
    let length = annotations.len() - usize::from(annotations.contains_key(BOOTSTRAP_PATH_ANNOTATION));
    let mut map = encoder.serialize_map(Some(length))?;
    for (key, value) in annotations {
        if key != BOOTSTRAP_PATH_ANNOTATION {
            map.serialize_entry(key, value)?;
        }
    }
    map.end()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, bon::Builder)]
pub struct InputMeta {
    pub name: String,
    #[builder(default)]
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[builder(default)]
    #[serde(default)]
    #[serde(deserialize_with = "decode_annotations", serialize_with = "encode_annotations")]
    pub annotations: BTreeMap<String, String>,
    #[builder(default)]
    #[serde(default, rename = "ownerReferences", skip_serializing_if = "Vec::is_empty")]
    pub owner_references: Vec<OwnerReference>,
    #[builder(default)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub finalizers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletion_timestamp: Option<DateTime<Utc>>,
}

impl InputMeta {
    pub fn lifecycle_authority(&self) -> Result<Option<LifecycleAuthority>, ResourceError> {
        self.labels
            .get(AUTHORITY_LABEL)
            .map(|value| LifecycleAuthority::from_label_value(value).map_err(ResourceError::invalid))
            .transpose()
    }

    pub fn set_lifecycle_authority(&mut self, authority: LifecycleAuthority) {
        self.labels.insert(AUTHORITY_LABEL.to_string(), authority.as_label_value().to_string());
    }

    pub fn with_lifecycle_authority(mut self, authority: LifecycleAuthority) -> Self {
        self.set_lifecycle_authority(authority);
        self
    }

    pub fn with_added_finalizer(mut self, finalizer: impl Into<String>) -> Self {
        let finalizer = finalizer.into();
        if self.finalizers.iter().all(|existing| existing != &finalizer) {
            self.finalizers.push(finalizer);
        }
        self
    }

    pub fn without_finalizer(mut self, finalizer: &str) -> Self {
        self.finalizers.retain(|existing| existing != finalizer);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectMeta {
    pub name: String,
    pub namespace: String,
    pub resource_version: String,
    pub labels: BTreeMap<String, String>,
    #[serde(deserialize_with = "decode_annotations", serialize_with = "encode_annotations")]
    pub annotations: BTreeMap<String, String>,
    #[serde(default, rename = "ownerReferences", skip_serializing_if = "Vec::is_empty")]
    pub owner_references: Vec<OwnerReference>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub finalizers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletion_timestamp: Option<DateTime<Utc>>,
    pub creation_timestamp: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge: Option<MergeMetadata>,
}

impl ObjectMeta {
    pub fn lifecycle_authority(&self) -> Result<Option<LifecycleAuthority>, ResourceError> {
        self.labels
            .get(AUTHORITY_LABEL)
            .map(|value| LifecycleAuthority::from_label_value(value).map_err(ResourceError::invalid))
            .transpose()
    }

    pub fn is_pending_finalization(&self) -> bool {
        !self.finalizers.is_empty() && self.deletion_timestamp.is_some()
    }

    pub fn set_lifecycle_authority(&mut self, authority: LifecycleAuthority) {
        self.labels.insert(AUTHORITY_LABEL.to_string(), authority.as_label_value().to_string());
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(bound(
    serialize = "T::Spec: Serialize, T::Status: Serialize",
    deserialize = "T::Spec: DeserializeOwned, T::Status: DeserializeOwned"
))]
pub struct ResourceObject<T: Resource> {
    pub metadata: ObjectMeta,
    pub spec: T::Spec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<T::Status>,
}

impl<T: Resource> ResourceObject<T> {
    pub fn matches_update(&self, meta: &InputMeta, spec: &T::Spec) -> Result<bool, ResourceError> {
        let current_spec = serde_json::to_value(T::canonicalize_spec(&self.metadata.labels, Cow::Borrowed(&self.spec))?)
            .map_err(|err| ResourceError::decode(format!("serialize current spec: {err}")))?;
        let requested_spec = serde_json::to_value(T::canonicalize_spec(&meta.labels, Cow::Borrowed(spec))?)
            .map_err(|err| ResourceError::decode(format!("serialize requested spec: {err}")))?;
        Ok(self.metadata.name == meta.name
            && self.metadata.labels == meta.labels
            && self.metadata.annotations == meta.annotations
            && self.metadata.owner_references == meta.owner_references
            && self.metadata.finalizers == meta.finalizers
            && self.metadata.deletion_timestamp == meta.deletion_timestamp
            && current_spec == requested_spec)
    }

    pub fn matches_status(&self, status: &T::Status) -> Result<bool, ResourceError> {
        let Some(current_status) = &self.status else { return Ok(false) };
        let current =
            serde_json::to_value(current_status).map_err(|err| ResourceError::decode(format!("serialize current status: {err}")))?;
        let requested = serde_json::to_value(status).map_err(|err| ResourceError::decode(format!("serialize requested status: {err}")))?;
        Ok(current == requested)
    }

    /// The object in its resource document shape, borrowed: serializes as
    /// [`to_k8s_object`](Self::to_k8s_object) does, without cloning it.
    pub fn as_k8s(&self) -> K8sResourceObjectRef<'_, T> {
        K8sResourceObjectRef {
            api_version: Cow::Owned(api_version(T::API_PATHS)),
            kind: T::API_PATHS.kind,
            metadata: (&self.metadata).into(),
            spec: &self.spec,
            status: self.status.as_ref(),
        }
    }

    pub fn to_k8s_object(&self) -> K8sResourceObject<T> {
        K8sResourceObject {
            api_version: api_version(T::API_PATHS),
            kind: T::API_PATHS.kind.to_string(),
            metadata: K8sObjectMeta::from(&self.metadata),
            spec: self.spec.clone(),
            status: self.status.clone(),
        }
    }

    pub fn from_k8s_object(value: K8sResourceObject<T>) -> Result<Self, ResourceError> {
        flotilla_protocol::versions::agree_api_version(&value.api_version, T::API_PATHS.group).map_err(ResourceError::decode)?;
        if value.kind != T::API_PATHS.kind {
            return Err(ResourceError::decode(format!("unexpected kind '{}', expected '{}'", value.kind, T::API_PATHS.kind)));
        }
        let spec = T::canonicalize_spec(&value.metadata.labels, Cow::Owned(value.spec))?.into_owned();
        Ok(Self { metadata: value.metadata.into(), spec, status: value.status })
    }
}

pub fn api_version(paths: ApiPaths) -> String {
    if paths.group.is_empty() {
        paths.version.to_string()
    } else {
        format!("{}/{}", paths.group, paths.version)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct K8sObjectMeta {
    pub name: String,
    pub namespace: String,
    #[serde(rename = "resourceVersion")]
    pub resource_version: String,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    #[serde(deserialize_with = "decode_annotations")]
    pub annotations: BTreeMap<String, String>,
    #[serde(default, rename = "ownerReferences")]
    pub owner_references: Vec<OwnerReference>,
    #[serde(default)]
    pub finalizers: Vec<String>,
    #[serde(default, rename = "deletionTimestamp")]
    pub deletion_timestamp: Option<DateTime<Utc>>,
    #[serde(rename = "creationTimestamp")]
    pub creation_timestamp: DateTime<Utc>,
    #[serde(default)]
    pub merge: Option<MergeMetadata>,
}

impl Serialize for K8sObjectMeta {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        K8sObjectMetaRef::from(self).serialize(serializer)
    }
}

impl<'a> From<&'a K8sObjectMeta> for K8sObjectMetaRef<'a> {
    fn from(value: &'a K8sObjectMeta) -> Self {
        Self {
            name: &value.name,
            namespace: &value.namespace,
            resource_version: &value.resource_version,
            labels: &value.labels,
            annotations: &value.annotations,
            owner_references: &value.owner_references,
            finalizers: &value.finalizers,
            deletion_timestamp: value.deletion_timestamp,
            creation_timestamp: value.creation_timestamp,
            merge: value.merge.as_ref(),
        }
    }
}

/// [`K8sObjectMeta`]'s document shape over borrowed metadata, which both serialize.
#[derive(Serialize)]
struct K8sObjectMetaRef<'a> {
    name: &'a str,
    namespace: &'a str,
    #[serde(rename = "resourceVersion")]
    resource_version: &'a str,
    labels: &'a BTreeMap<String, String>,
    #[serde(serialize_with = "encode_borrowed_annotations")]
    annotations: &'a BTreeMap<String, String>,
    #[serde(rename = "ownerReferences", skip_serializing_if = "is_empty")]
    owner_references: &'a [OwnerReference],
    #[serde(skip_serializing_if = "is_empty")]
    finalizers: &'a [String],
    #[serde(rename = "deletionTimestamp", skip_serializing_if = "Option::is_none")]
    deletion_timestamp: Option<DateTime<Utc>>,
    #[serde(rename = "creationTimestamp")]
    creation_timestamp: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    merge: Option<&'a MergeMetadata>,
}

impl<'a> From<&'a ObjectMeta> for K8sObjectMetaRef<'a> {
    fn from(value: &'a ObjectMeta) -> Self {
        Self {
            name: &value.name,
            namespace: &value.namespace,
            resource_version: &value.resource_version,
            labels: &value.labels,
            annotations: &value.annotations,
            owner_references: &value.owner_references,
            finalizers: &value.finalizers,
            deletion_timestamp: value.deletion_timestamp,
            creation_timestamp: value.creation_timestamp,
            merge: value.merge.as_ref(),
        }
    }
}

fn is_empty<T>(items: &&[T]) -> bool {
    items.is_empty()
}

fn encode_borrowed_annotations<S: serde::Serializer>(annotations: &&BTreeMap<String, String>, encoder: S) -> Result<S::Ok, S::Error> {
    encode_annotations(annotations, encoder)
}

impl From<&ObjectMeta> for K8sObjectMeta {
    fn from(value: &ObjectMeta) -> Self {
        Self {
            name: value.name.clone(),
            namespace: value.namespace.clone(),
            resource_version: value.resource_version.clone(),
            labels: value.labels.clone(),
            annotations: value.annotations.clone(),
            owner_references: value.owner_references.clone(),
            finalizers: value.finalizers.clone(),
            deletion_timestamp: value.deletion_timestamp,
            creation_timestamp: value.creation_timestamp,
            merge: value.merge.clone(),
        }
    }
}

impl From<K8sObjectMeta> for ObjectMeta {
    fn from(value: K8sObjectMeta) -> Self {
        Self {
            name: value.name,
            namespace: value.namespace,
            resource_version: value.resource_version,
            labels: value.labels,
            annotations: value.annotations,
            owner_references: value.owner_references,
            finalizers: value.finalizers,
            deletion_timestamp: value.deletion_timestamp,
            creation_timestamp: value.creation_timestamp,
            merge: value.merge,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(bound(deserialize = "T::Spec: DeserializeOwned, T::Status: DeserializeOwned"))]
pub struct K8sResourceObject<T: Resource> {
    #[serde(rename = "apiVersion")]
    pub api_version: String,
    pub kind: String,
    pub metadata: K8sObjectMeta,
    pub spec: T::Spec,
    #[serde(default)]
    pub status: Option<T::Status>,
}

impl<T: Resource> Serialize for K8sResourceObject<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        K8sResourceObjectRef::<T> {
            api_version: Cow::Borrowed(&self.api_version),
            kind: &self.kind,
            metadata: (&self.metadata).into(),
            spec: &self.spec,
            status: self.status.as_ref(),
        }
        .serialize(serializer)
    }
}

/// A resource's document shape over borrowed parts: what [`K8sResourceObject`] serializes, and
/// what [`ResourceObject::as_k8s`] serializes without cloning the object.
#[derive(Serialize)]
#[serde(bound(serialize = ""))]
pub struct K8sResourceObjectRef<'a, T: Resource> {
    #[serde(rename = "apiVersion")]
    api_version: Cow<'a, str>,
    kind: &'a str,
    metadata: K8sObjectMetaRef<'a>,
    spec: &'a T::Spec,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<&'a T::Status>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct K8sListMeta {
    #[serde(rename = "resourceVersion")]
    pub resource_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(bound(
    serialize = "T::Spec: Serialize, T::Status: Serialize",
    deserialize = "T::Spec: DeserializeOwned, T::Status: DeserializeOwned"
))]
pub struct K8sResourceList<T: Resource> {
    pub metadata: K8sListMeta,
    pub items: Vec<K8sResourceObject<T>>,
}

impl<T: Resource> K8sResourceList<T> {
    pub fn into_resource_list(self) -> Result<ResourceList<T>, ResourceError> {
        Ok(ResourceList {
            items: self.items.into_iter().map(ResourceObject::from_k8s_object).collect::<Result<_, _>>()?,
            resource_version: self.metadata.resource_version,
            generation: self.metadata.generation,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct K8sInputMetadata<'a> {
    pub name: &'a str,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: &'a BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[serde(serialize_with = "encode_annotations")]
    pub annotations: &'a BTreeMap<String, String>,
    #[serde(default, rename = "ownerReferences", skip_serializing_if = "Vec::is_empty")]
    pub owner_references: &'a Vec<OwnerReference>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub finalizers: &'a Vec<String>,
    #[serde(rename = "deletionTimestamp", skip_serializing_if = "Option::is_none")]
    pub deletion_timestamp: &'a Option<DateTime<Utc>>,
    #[serde(rename = "resourceVersion", skip_serializing_if = "Option::is_none")]
    pub resource_version: Option<&'a str>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(bound(serialize = "T::Spec: Serialize"))]
pub struct K8sInputResourceObject<'a, T: Resource> {
    #[serde(rename = "apiVersion")]
    pub api_version: String,
    pub kind: &'static str,
    pub metadata: K8sInputMetadata<'a>,
    pub spec: &'a T::Spec,
}

impl<'a, T: Resource> K8sInputResourceObject<'a, T> {
    pub fn for_spec(meta: &'a InputMeta, resource_version: Option<&'a str>, spec: &'a T::Spec) -> Self {
        Self {
            api_version: api_version(T::API_PATHS),
            kind: T::API_PATHS.kind,
            metadata: K8sInputMetadata {
                name: &meta.name,
                labels: &meta.labels,
                annotations: &meta.annotations,
                owner_references: &meta.owner_references,
                finalizers: &meta.finalizers,
                deletion_timestamp: &meta.deletion_timestamp,
                resource_version,
            },
            spec,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct K8sStatusMetadata<'a> {
    pub name: &'a str,
    #[serde(rename = "resourceVersion")]
    pub resource_version: &'a str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(bound(serialize = "T::Status: Serialize"))]
pub struct K8sStatusResourceObject<'a, T: Resource> {
    #[serde(rename = "apiVersion")]
    pub api_version: String,
    pub kind: &'static str,
    pub metadata: K8sStatusMetadata<'a>,
    pub status: &'a T::Status,
}

impl<'a, T: Resource> K8sStatusResourceObject<'a, T> {
    pub fn new(name: &'a str, resource_version: &'a str, status: &'a T::Status) -> Self {
        Self {
            api_version: api_version(T::API_PATHS),
            kind: T::API_PATHS.kind,
            metadata: K8sStatusMetadata { name, resource_version },
            status,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(bound(deserialize = "T::Spec: DeserializeOwned, T::Status: DeserializeOwned"))]
pub struct K8sWatchEvent<T: Resource> {
    #[serde(rename = "type")]
    pub event_type: String,
    pub object: K8sResourceObject<T>,
}

impl<T: Resource> K8sWatchEvent<T> {
    pub fn into_watch_event(self) -> Result<WatchEvent<T>, ResourceError> {
        let object = ResourceObject::from_k8s_object(self.object)?;
        match self.event_type.as_str() {
            "ADDED" => Ok(WatchEvent::Added(object)),
            "MODIFIED" => Ok(WatchEvent::Modified(object)),
            "DELETED" => Ok(WatchEvent::Deleted(object)),
            other => Err(ResourceError::decode(format!("unknown watch event type '{other}'"))),
        }
    }
}

impl From<&ObjectMeta> for InputMeta {
    fn from(value: &ObjectMeta) -> Self {
        Self {
            name: value.name.clone(),
            labels: value.labels.clone(),
            annotations: value.annotations.clone(),
            owner_references: value.owner_references.clone(),
            finalizers: value.finalizers.clone(),
            deletion_timestamp: value.deletion_timestamp,
        }
    }
}

#[cfg(test)]
mod retired_annotation_tests {
    use super::*;

    // ADR 0047: old metadata decodes, retired paths never reserialize, and all
    // unrelated annotations survive. Cover empty and populated maps, both
    // presence states of the retired key, and path/value lengths including zero.
    #[hegel::test]
    fn bootstrap_path_is_decode_only(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(8));
        let length = tc.draw(gs::integers::<usize>().min_value(0).max_value(256));
        let retired = tc.draw(gs::booleans());
        let mut annotations = (0..count).map(|i| (format!("example/key-{i}"), "v".repeat(length))).collect::<BTreeMap<_, _>>();
        let expected = annotations.clone();
        if retired {
            annotations.insert(BOOTSTRAP_PATH_ANNOTATION.into(), format!("/other-host/{}", "p".repeat(length)));
        }
        let old = serde_json::json!({"name": "project", "annotations": annotations});
        let decoded: InputMeta = serde_json::from_value(old).expect("old metadata decodes");
        let old_object = serde_json::json!({
            "name": "project", "namespace": "flotilla", "resource_version": "1", "resourceVersion": "1",
            "labels": {}, "annotations": annotations,
            "creation_timestamp": "2026-10-01T00:00:00Z", "creationTimestamp": "2026-10-01T00:00:00Z",
        });
        let object: ObjectMeta = serde_json::from_value(old_object.clone()).expect("old stored metadata");
        let k8s: K8sObjectMeta = serde_json::from_value(old_object).expect("old API metadata");
        assert_eq!(object.annotations, expected);
        assert_eq!(k8s.annotations, expected);
        assert_eq!(decoded.annotations, expected);
        let input = InputMeta::builder().name("project".to_string()).annotations(annotations).build();
        let written = serde_json::to_value(&input).expect("new metadata encodes");
        assert_eq!(written["annotations"], serde_json::to_value(&expected).expect("annotations"));
        let spec = crate::RepositorySpec::remote("https://github.com/example/bootstrap").expect("repository spec");
        let request = K8sInputResourceObject::<crate::Repository>::for_spec(&input, None, &spec);
        let request = serde_json::to_value(request).expect("API write request");
        let request_annotations = request["metadata"].get("annotations").cloned().unwrap_or_else(|| serde_json::json!({}));
        assert_eq!(request_annotations, serde_json::to_value(expected).expect("annotations"));
    }
}
