//! The resource documents the surface answers with: Kubernetes-shaped objects, lists and watch
//! events, a replica's copy annotated with its home and when it was read.

use flotilla_resources::{
    api_version, host::HostStatus, Host, ReadResourceObject, ReadWatchEvent, Resource, ResourceError, ResourceObject, ResourceProvenance,
    ResourceTombstone, WatchStart, ORIGIN_ROOT_ANNOTATION,
};
use flotilla_store::replica::LAST_SYNCED_AT_ANNOTATION;
use futures::{stream::BoxStream, StreamExt};
use serde_json::{json, Value};

use crate::watch::{Fed, FedStream};

#[derive(Debug, Clone)]
pub struct DynamicResourceList {
    pub kind: String,
    pub plural: String,
    pub namespace: String,
    pub value: Value,
}

#[derive(Debug, Clone)]
pub struct DynamicResourceObject {
    pub kind: String,
    pub plural: String,
    pub namespace: String,
    pub value: Value,
}

#[derive(Debug, Clone)]
pub struct DynamicResourceDelete {
    pub object: DynamicResourceObject,
    pub already_deleted: bool,
}

pub struct DynamicResourceWatch {
    pub kind: String,
    pub plural: String,
    pub namespace: String,
    pub resource_version: String,
    pub generation: Option<String>,
    pub initial: Vec<Value>,
    pub stream: BoxStream<'static, Result<Value, ResourceError>>,
}

/// What a watch is asked for.
#[derive(Clone, Debug, Default)]
pub struct DynamicWatchRequest {
    /// Where to start; none lists the current members first.
    pub start: Option<WatchStart>,
    /// Every home's copies, with their provenance, rather than one per name.
    pub include_replicas: bool,
    /// Whether the stream carries `BOOKMARK` events, each with the resourceVersion a reader that
    /// took every event before it resumes from.
    pub bookmarks: bool,
}

pub(crate) fn object<R: Resource>(namespace: &str, value: Value) -> Result<DynamicResourceObject, ResourceError> {
    Ok(DynamicResourceObject {
        kind: R::API_PATHS.kind.to_owned(),
        plural: R::API_PATHS.plural.to_owned(),
        namespace: namespace.to_owned(),
        value,
    })
}

fn list<R: Resource>(namespace: &str, items: Vec<Value>, resource_version: String) -> DynamicResourceList {
    DynamicResourceList {
        kind: R::API_PATHS.kind.to_owned(),
        plural: R::API_PATHS.plural.to_owned(),
        namespace: namespace.to_owned(),
        value: json!({
            "apiVersion": api_version(R::API_PATHS),
            "kind": format!("{}List", R::API_PATHS.kind),
            "metadata": {"resourceVersion": resource_version},
            "items": items,
        }),
    }
}

pub(crate) fn object_list<R: Resource>(
    namespace: &str,
    objects: &[ResourceObject<R>],
    resource_version: String,
) -> Result<DynamicResourceList, ResourceError> {
    Ok(list::<R>(namespace, objects.iter().map(object_value).collect::<Result<_, _>>()?, resource_version))
}

pub(crate) fn read_list<R: Resource>(
    namespace: &str,
    reads: &[ReadResourceObject<R>],
    resource_version: String,
) -> Result<DynamicResourceList, ResourceError> {
    Ok(list::<R>(namespace, reads.iter().map(read_object_value).collect::<Result<_, _>>()?, resource_version))
}

/// A query's list: the position taken before it, which a watch resumes from, and the home a
/// merged definitions query merged against.
pub(crate) fn query_document<R: Resource>(
    reads: &[ReadResourceObject<R>],
    resource_version: String,
    home: &str,
) -> Result<Value, ResourceError> {
    let items = reads
        .iter()
        .map(|read| {
            let mut value = read_object_value(read)?;
            value["apiVersion"] = json!(api_version(R::API_PATHS));
            value["kind"] = json!(R::API_PATHS.kind);
            Ok(value)
        })
        .collect::<Result<Vec<_>, ResourceError>>()?;
    Ok(json!({
        "apiVersion": api_version(R::API_PATHS),
        "kind": format!("{}List", R::API_PATHS.kind),
        "metadata": {"resourceVersion": resource_version, "localRoot": home},
        "items": items,
    }))
}

pub fn object_value<R: Resource>(object: &ResourceObject<R>) -> Result<Value, ResourceError> {
    let mut value =
        serde_json::to_value(object.to_k8s_object()).map_err(|error| ResourceError::decode(format!("encode resource object: {error}")))?;
    host_heartbeat_readiness::<R>(&mut value)?;
    Ok(value)
}

pub fn read_object_value<R: Resource>(read: &ReadResourceObject<R>) -> Result<Value, ResourceError> {
    let mut value = object_value(&read.object)?;
    let annotations = value["metadata"]["annotations"]
        .as_object_mut()
        .ok_or_else(|| ResourceError::decode("resource metadata annotations are not an object"))?;
    // Read-view metadata, never authored: a copied manifest's stays out.
    annotations.remove(ORIGIN_ROOT_ANNOTATION);
    annotations.remove(LAST_SYNCED_AT_ANNOTATION);
    if let ResourceProvenance::Replica { origin_root, last_synced_at } = &read.provenance {
        annotations.insert(ORIGIN_ROOT_ANNOTATION.to_owned(), Value::String(origin_root.to_string()));
        annotations.insert(LAST_SYNCED_AT_ANNOTATION.to_owned(), Value::String(last_synced_at.to_rfc3339()));
    }
    Ok(value)
}

pub(crate) fn added(object: Value) -> Result<Value, ResourceError> {
    Ok(json!({"type": "ADDED", "object": object}))
}

fn tombstone_value<R: Resource>(tombstone: &ResourceTombstone) -> Value {
    json!({
        "apiVersion": api_version(R::API_PATHS),
        "kind": R::API_PATHS.kind,
        "metadata": {
            "name": tombstone.name,
            "namespace": tombstone.namespace,
            "resourceVersion": tombstone.resource_version,
            "annotations": tombstone.annotations,
        },
    })
}

/// A read event written as a one-copy watch writes it: the object, without its provenance.
pub(crate) fn object_event_value<R: Resource>(event: &ReadWatchEvent<R>) -> Result<Value, ResourceError> {
    let (event_type, read) = match event {
        ReadWatchEvent::Added(read) => ("ADDED", read),
        ReadWatchEvent::Modified(read) => ("MODIFIED", read),
        ReadWatchEvent::Deleted(read) => ("DELETED", read),
        ReadWatchEvent::DeletedByName { tombstone, .. } => {
            return Ok(json!({"type": "DELETED", "object": tombstone_value::<R>(tombstone)}))
        }
    };
    Ok(json!({"type": event_type, "object": object_value(&read.object)?}))
}

/// A read event with its copy's provenance.
pub(crate) fn read_event_value<R: Resource>(event: &ReadWatchEvent<R>) -> Result<Value, ResourceError> {
    let (event_type, read) = match event {
        ReadWatchEvent::Added(read) => ("ADDED", read),
        ReadWatchEvent::Modified(read) => ("MODIFIED", read),
        ReadWatchEvent::Deleted(read) => ("DELETED", read),
        ReadWatchEvent::DeletedByName { tombstone, provenance } => {
            let mut tombstone = tombstone.clone();
            tombstone.annotations.remove(ORIGIN_ROOT_ANNOTATION);
            tombstone.annotations.remove(LAST_SYNCED_AT_ANNOTATION);
            if let ResourceProvenance::Replica { origin_root, last_synced_at } = provenance {
                tombstone.annotations.insert(ORIGIN_ROOT_ANNOTATION.to_owned(), origin_root.to_string());
                tombstone.annotations.insert(LAST_SYNCED_AT_ANNOTATION.to_owned(), last_synced_at.to_rfc3339());
            }
            return Ok(json!({"type": "DELETED", "object": tombstone_value::<R>(&tombstone)}));
        }
    };
    Ok(json!({"type": event_type, "object": read_object_value(read)?}))
}

/// A watch's events as `event_value` writes them, with its bookmarks where `bookmarks`.
pub(crate) fn fed_values<R: Resource>(
    stream: FedStream<R>,
    bookmarks: bool,
    event_value: fn(&ReadWatchEvent<R>) -> Result<Value, ResourceError>,
) -> BoxStream<'static, Result<Value, ResourceError>> {
    stream
        .filter_map(move |fed| {
            std::future::ready(match fed {
                Ok(Fed::Event(event)) => Some(event_value(&event)),
                Ok(Fed::Bookmark(position)) => bookmarks.then(|| {
                    Ok(json!({
                        "type": "BOOKMARK",
                        "object": {
                            "apiVersion": api_version(R::API_PATHS),
                            "kind": R::API_PATHS.kind,
                            "metadata": {"resourceVersion": position},
                        },
                    }))
                }),
                Err(error) => Some(Err(error)),
            })
        })
        .boxed()
}

pub(crate) fn watch<R: Resource>(
    namespace: &str,
    resource_version: String,
    initial: Vec<Value>,
    stream: BoxStream<'static, Result<Value, ResourceError>>,
) -> DynamicResourceWatch {
    DynamicResourceWatch {
        kind: R::API_PATHS.kind.to_owned(),
        plural: R::API_PATHS.plural.to_owned(),
        namespace: namespace.to_owned(),
        resource_version,
        generation: None,
        initial,
        stream,
    }
}

/// A Host's readiness as its heartbeat now reads.
fn host_heartbeat_readiness<R: Resource>(value: &mut Value) -> Result<(), ResourceError> {
    if R::API_PATHS.kind != Host::API_PATHS.kind {
        return Ok(());
    }
    let Some(status_value) = value.get_mut("status").filter(|status| !status.is_null()) else { return Ok(()) };
    let mut status: HostStatus = serde_json::from_value(status_value.clone())
        .map_err(|error| ResourceError::decode(format!("decode Host status for heartbeat readiness: {error}")))?;
    status.apply_heartbeat_readiness(flotilla_resources::clock::now());
    *status_value = serde_json::to_value(status)
        .map_err(|error| ResourceError::decode(format!("encode Host status for heartbeat readiness: {error}")))?;
    Ok(())
}

/// New authoring must state each Host condition's observation decision.
pub(crate) fn validate_observation_decisions<R: Resource>(status: &Value) -> Result<(), ResourceError> {
    if R::API_PATHS.kind == Host::API_PATHS.kind {
        if let Some(conditions) = status.get("conditions").and_then(Value::as_array) {
            for (index, condition) in conditions.iter().enumerate() {
                if !condition.get("blocks_forge_observation").is_some_and(Value::is_boolean) {
                    return Err(ResourceError::invalid(format!(
                        "Host status.conditions[{index}].blocks_forge_observation requires an explicit boolean decision"
                    )));
                }
            }
        }
    }
    Ok(())
}
