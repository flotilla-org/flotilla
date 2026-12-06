//! Mirror of wheelhouse-core's metadata-patch wire types.
//!
//! Serde shapes follow wheelhouse-core, verified by round-trip tests against
//! generated fixtures (see `fixtures/README.md`). Regenerate fixtures from
//! Wheelhouse rather than hand-tuning serde attributes to make tests pass.
//!
//! # Flotilla fact dialect v1
//!
//! Every key the pane stamp emits has one value domain:
//!
//! | Key | Semantics |
//! | --- | --- |
//! | `source` | Producer provenance (`flotilla` here; other producers use their own stable name). |
//! | `flotilla.session` | Canonical `<host>/<session>` pane-to-catalog join identity. |
//! | `flotilla.vessel` | Vessel name bound to a pane. |
//! | `flotilla.convoy` | Canonical `<namespace>/<convoy>@<origin>` resource identity on panes and path segments. |
//! | `flotilla.namespace` | Resource namespace bound to a pane. |
//! | `flotilla.host` | Host bound to a pane. |
//! | `flotilla.crew.role` | One bound pane's crew role. |
//! | `flotilla.attach.ref` | Address accepted by `flotilla attach`. |
//! | `entity.kind` | Canonical presentation entity kind. |
//! | `entity.id` | Canonical id in that kind's single permitted dialect. |

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use crate::entity::EntityRef;

/// A metadata fact value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "kebab-case")]
pub enum MetadataValue {
    Text(String),
    Bool(bool),
    Integer(i64),
    StringList(Vec<String>),
    EntityRefs(Vec<EntityRef>),
    GroupPath(Vec<MetadataPathSegmentValue>),
}

impl MetadataValue {
    pub fn text(value: impl Into<String>) -> Self {
        MetadataValue::Text(value.into())
    }
}

/// A segment value inside a `MetadataValue::GroupPath` — like a
/// [`GroupSegment`] but restricted to non-path values.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetadataPathSegmentValue {
    pub key: String,
    pub value: MetadataPathValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl MetadataPathSegmentValue {
    pub fn text(key: impl Into<String>, value: impl Into<String>) -> Self {
        MetadataPathSegmentValue { key: key.into(), value: MetadataPathValue::Text(value.into()), label: None }
    }

    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }
}

/// Labels are presentation, not identity — mirror andamento's equality.
impl PartialEq for MetadataPathSegmentValue {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.value == other.value
    }
}

impl Eq for MetadataPathSegmentValue {}

impl std::hash::Hash for MetadataPathSegmentValue {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.key.hash(state);
        self.value.hash(state);
    }
}

impl PartialOrd for MetadataPathSegmentValue {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for MetadataPathSegmentValue {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key.cmp(&other.key).then_with(|| self.value.cmp(&other.value))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "kebab-case")]
pub enum MetadataPathValue {
    Text(String),
    Bool(bool),
    Integer(i64),
    StringList(Vec<String>),
}

/// A key=value identity node in the PM's metadata graph. Facts published
/// against an identity resolve transitively onto every pane carrying it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MetadataIdentity {
    pub key: String,
    pub value: MetadataValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "kebab-case")]
pub enum PaneTarget {
    Terminal(u32),
    Plugin(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum MetadataTarget {
    Pane(PaneTarget),
    Entity(EntityRef),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataValueUpdate {
    pub value: MetadataValue,
    pub ttl_ms: Option<u64>,
    pub precedence: Option<i64>,
    pub ordinal: Option<i64>,
}

impl MetadataValueUpdate {
    pub fn new(value: MetadataValue, ttl_ms: Option<u64>) -> Self {
        MetadataValueUpdate { value, ttl_ms, precedence: None, ordinal: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, bon::Builder)]
#[builder(on(String, into))]
pub struct MetadataPatch {
    pub target: MetadataTarget,
    pub source_id: String,
    #[serde(default)]
    #[builder(default)]
    pub set: BTreeMap<String, MetadataValueUpdate>,
    #[serde(default)]
    #[builder(default)]
    pub unset: Vec<String>,
}

impl MetadataPatch {
    /// The compact payload written to the apply-patch pipe — the
    /// patch wrapped in andamento's externally-visible message envelope.
    pub fn to_pipe_payload(&self) -> String {
        let payload = serde_json::to_string(&WireMessage::MetadataPatch(self.clone())).expect("metadata patch serializes");
        assert!(!payload.bytes().any(|byte| byte == b'\n' || byte == b'\r'), "metadata patch pipe payload must be a single line");
        payload
    }
}

/// Andamento's `ExternalMessage` envelope, mirrored only for the variant
/// flotilla emits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum WireMessage {
    MetadataPatch(MetadataPatch),
}

/// An identity the PM reports as present on at least one pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedMetadataIdentity {
    pub identity: MetadataIdentity,
    pub target_count: usize,
    pub nearest_distance: usize,
}

#[cfg(test)]
mod tests;
