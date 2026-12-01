//! A serialized object's spec and status decoded straight into the caller's resource type.
use std::borrow::Cow;

use serde::Deserialize;

use crate::{ReadResourceObject, Resource, ResourceError, ResourceObject, SerializedResource};

/// Deserialize a validated serialized object's spec and status into `T` once.
///
/// This replaces a serialize-then-deserialize round trip of the whole object:
/// metadata is already typed and moves across unchanged.
pub fn typed_object<T: Resource>(object: ResourceObject<SerializedResource>) -> Result<ResourceObject<T>, ResourceError> {
    let error = |error: serde_json::Error| {
        ResourceError::decode(format!("decode stored object {}/{}: {error}", T::API_PATHS.kind, object.metadata.name))
    };
    let spec = T::Spec::deserialize(object.spec).map_err(error)?;
    let spec = T::canonicalize_spec(&object.metadata.labels, Cow::Owned(spec))?.into_owned();
    let status = match object.status {
        Some(status) => Option::<T::Status>::deserialize(status).map_err(error)?,
        None => None,
    };
    Ok(ResourceObject { metadata: object.metadata, spec, status })
}

pub fn typed_read<T: Resource>(item: ReadResourceObject<SerializedResource>) -> Result<ReadResourceObject<T>, ResourceError> {
    Ok(ReadResourceObject { object: typed_object(item.object)?, provenance: item.provenance })
}
