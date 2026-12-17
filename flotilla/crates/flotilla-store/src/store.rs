//! Kind descriptors and the serialized resource shape untyped readers hold.
use flotilla_resources::{ApiPaths, ReplicationClass, Resource, ResourceError, StatusPatch};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct SerializedResource;
pub enum SerializedStatusPatch {}
impl StatusPatch<Value> for SerializedStatusPatch {
    fn apply(&self, _: &mut Value) {
        match *self {}
    }
}
impl Resource for SerializedResource {
    type Spec = Value;
    type Status = Value;
    type StatusPatch = SerializedStatusPatch;
    const API_PATHS: ApiPaths = ApiPaths { group: "", version: "", plural: "", kind: "" };
}

pub fn transcode<A: Serialize, B: DeserializeOwned>(value: A) -> Result<B, ResourceError> {
    let value = serde_json::to_value(value).map_err(|e| ResourceError::decode(e.to_string()))?;
    serde_json::from_value(value).map_err(|e| ResourceError::decode(e.to_string()))
}

/// A kind as a query reads it: its paths and the fields it declares queryable.
#[derive(Clone, Copy)]
pub struct ResourceKind {
    pub paths: ApiPaths,
    pub replication: ReplicationClass,
    pub queryable_fields: &'static [&'static str],
    pub queryable_numeric_fields: &'static [&'static str],
}
impl std::fmt::Debug for ResourceKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResourceKind").field("paths", &self.paths).finish()
    }
}
impl ResourceKind {
    pub fn of<T: Resource>() -> Self {
        Self {
            paths: T::API_PATHS,
            replication: T::REPLICATION_CLASS,
            queryable_fields: T::QUERYABLE_FIELDS,
            queryable_numeric_fields: T::QUERYABLE_NUMERIC_FIELDS,
        }
    }
}
