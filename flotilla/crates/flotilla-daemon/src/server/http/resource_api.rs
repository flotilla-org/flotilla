//! The resource API's request handling, independent of how the response is written; the
//! router renders each [`Reply`] as an axum response.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_core::in_process::InProcessDaemon;
use flotilla_read_surface::{DynamicResourceWatch, DynamicWatchRequest, ResourceReads};
use flotilla_resources::{ManifestRoot, Resource, ResourceError, WatchStart};
use flotilla_schema_sqlite::stream::Service;
use flotilla_store::REGISTERED_RESOURCE_KINDS;

/// What the resource API answers, before it is written to a connection.
pub(in crate::server) enum Reply {
    Json {
        status: u16,
        body: serde_json::Value,
    },
    /// Newline-delimited JSON watch events until the watch ends.
    Watch(DynamicResourceWatch),
    /// One encoded point read.
    Record {
        service: Arc<Service>,
        kind: String,
        name: String,
        now: flotilla_schema::Timestamp,
    },
}

impl Reply {
    fn json(status: u16, body: serde_json::Value) -> Self {
        Self::Json { status, body }
    }

    fn error(status: u16, message: &str) -> Self {
        Self::json(status, serde_json::json!({ "message": message }))
    }

    fn serialized(value: Result<serde_json::Value, String>) -> Self {
        match value {
            Ok(body) => Self::json(200, body),
            Err(error) => Self::error(500, &error),
        }
    }

    fn resource_error(error: ResourceError) -> Self {
        // A Status message, as Kubernetes sends with a 410: why the client relists.
        if let ResourceError::WatchExpired { reason, .. } = &error {
            return Self::error(410, reason);
        }
        let status = match error {
            ResourceError::WatchExpired { .. } => 410,
            ResourceError::Invalid { .. } => 400,
            ResourceError::NotFound { .. } => 404,
            ResourceError::Conflict { .. } => 409,
            ResourceError::FieldOwnership { .. } => 409,
            ResourceError::Unauthorized { .. } => 403,
            // FinalizerPending is consumed by the controller loop and cannot reach this API.
            ResourceError::Other { .. } | ResourceError::FinalizerPending | ResourceError::FinalizerWait { .. } => 500,
        };
        Self::error(status, &error.to_string())
    }
}

/// Answer one resource API request. `target` is the raw request target (path and query).
/// The optional daemon is solely a resource-handler test seam; production always supplies it.
pub(in crate::server) async fn respond(method: &str, target: &str, reads: &ResourceReads, daemon: Option<&Arc<InProcessDaemon>>) -> Reply {
    if method != "GET" {
        return Reply::error(405, "resource API is read-only");
    }

    let (path, raw_query) = target.split_once('?').unwrap_or((target, ""));
    if path == flotilla_schema_sqlite::stream::RECORD_PATH {
        let Some(daemon) = daemon else {
            return Reply::error(503, "decided store unavailable");
        };
        let service = daemon.decided_store();
        let query = parse_query(raw_query);
        let (Some(kind), Some(name)) = (query.get("kind"), query.get("name")) else {
            return Reply::error(400, "record requires kind and name");
        };
        return Reply::Record {
            service,
            kind: kind.clone(),
            name: name.clone(),
            now: flotilla_schema::Timestamp::from_datetime(&daemon.clock().now()),
        };
    }

    let Some(versioned) = path.strip_prefix("/apis/") else {
        return Reply::error(404, "unknown resource API path");
    };
    let (stated, rest) = match versioned.split_once('/') {
        Some((group, rest)) => match rest.split_once('/') {
            Some((version, rest)) => (format!("{group}/{version}"), Some(rest)),
            None => (versioned.trim_end_matches('/').to_owned(), None),
        },
        None => return Reply::error(404, "unknown resource API path"),
    };
    if let Err(refusal) = flotilla_protocol::versions::agree_api_version(&stated, "flotilla.work") {
        return Reply::error(404, &refusal);
    }
    if rest.is_none_or(str::is_empty) {
        let mut namespaces = match reads.namespaces().await {
            Ok(namespaces) => namespaces,
            Err(error) => return Reply::resource_error(error),
        };
        // The engine holds manifest roots in the provisioning namespace; it is named when any is
        // held, so a candidate asks it for their bound charter inputs.
        if let Some(daemon) = daemon {
            let namespace = daemon.provisioning_namespace().await;
            match daemon.manifest_roots().roots(&namespace).await {
                Ok(roots) if !roots.is_empty() => {
                    let held = namespaces.entry(ManifestRoot::API_PATHS.plural.to_owned()).or_default();
                    if !held.contains(&namespace) {
                        held.push(namespace);
                    }
                }
                Ok(_) => {}
                Err(error) => return Reply::error(500, &error),
            }
        }
        return Reply::json(
            200,
            serde_json::json!({"kinds": REGISTERED_RESOURCE_KINDS.iter().map(|kind| kind.plural).collect::<Vec<_>>(), "namespaces": namespaces }),
        );
    }
    // Each segment is percent-decoded once split, so a name holding `/` stays one segment.
    let segments = match path
        .trim_matches('/')
        .split('/')
        .map(|segment| percent_encoding::percent_decode_str(segment).decode_utf8())
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(segments) => segments,
        Err(_) => return Reply::error(400, "resource API path is not UTF-8 once decoded"),
    };
    let segments = segments.iter().map(|segment| segment.as_ref()).collect::<Vec<_>>();
    let (namespace, kind, name) = match segments.as_slice() {
        ["apis", "flotilla.work", _, "namespaces", namespace, kind] => (*namespace, *kind, None),
        ["apis", "flotilla.work", _, "namespaces", namespace, kind, name] => (*namespace, *kind, Some(*name)),
        _ => return Reply::error(404, "unknown resource API path"),
    };
    // Administrative read-only inventory, alongside kind discovery on the
    // same trusted local resource API. Return raw bytes so only the candidate
    // applies its parser.
    if kind == "charterinputs" && name.is_none() {
        let Some(daemon) = daemon else {
            return Reply::error(404, "charter inventory unavailable");
        };
        return match daemon
            .charter_input_inventory(namespace)
            .await
            .and_then(|inventory| serde_json::to_value(inventory).map_err(|error| error.to_string()))
        {
            Ok(inventory) => Reply::json(200, inventory),
            Err(error) => Reply::error(422, &error),
        };
    }
    if kind == "operationalentries" && name.is_none() {
        let Some(daemon) = daemon else {
            return Reply::error(404, "ops inventory unavailable");
        };
        return match daemon
            .project_operational_entry_inventory(namespace)
            .await
            .and_then(|inventory| serde_json::to_value(inventory).map_err(|error| format!("serialize ops inventory: {error}")))
        {
            Ok(inventory) => Reply::json(200, inventory),
            Err(error) => Reply::error(422, &error),
        };
    }
    // A kind the resource API does not serve is refused before any read of it; one it no longer serves
    // is refused naming the table that holds it (#5086).
    if let Err(error) = flotilla_store::canonical_resource_kind(kind) {
        return Reply::resource_error(error);
    }
    let query = parse_query(raw_query);
    let include_replicas = query_flag(&query, &["includeReplicas", "include-replicas", "include_replicas"]);
    let replica_sources = query_flag(&query, &["replicaSources", "replica-sources", "replica_sources"]);
    let all_provenances = query_flag(&query, &["allProvenances", "all-provenances", "all_provenances"]);
    let watch = query.get("watch").is_some_and(|value| value == "true");

    if let Some(name) = name {
        if watch
            || replica_sources
            || (all_provenances && include_replicas)
            || ["storeQuery", "labelSelector", "fieldSelector", "messageQuery"].iter().any(|key| query.contains_key(*key))
        {
            return Reply::error(400, "unsupported resource point read options");
        }
        if all_provenances {
            return match reads.get_all_provenances(namespace, kind, name).await {
                Ok(listed) => Reply::json(200, listed.value),
                Err(error) => Reply::resource_error(error),
            };
        }
        let object = if include_replicas {
            reads.get_including_replicas(namespace, kind, name).await
        } else {
            reads.get(namespace, kind, name).await
        };
        return match object {
            Ok(object) => Reply::json(200, object.value),
            Err(error) => Reply::resource_error(error),
        };
    }

    if all_provenances {
        return Reply::error(400, "allProvenances requires a resource name");
    }

    if query.contains_key("storeQuery") || query.contains_key("labelSelector") || query.contains_key("fieldSelector") {
        if watch || replica_sources {
            return Reply::error(400, "declared queries require a collection read");
        }
        let mut filter: flotilla_store::StoreQuery = if let Some(encoded) = query.get("storeQuery") {
            match serde_json::from_str(encoded) {
                Ok(query) => query,
                Err(error) => return Reply::error(400, &format!("invalid store query: {error}")),
            }
        } else {
            flotilla_store::StoreQuery { include_replicas, suppress_self_origin: true, ..Default::default() }
        };
        for (parameter, fields) in [("labelSelector", &mut filter.labels), ("fieldSelector", &mut filter.fields)] {
            if let Some(selector) = query.get(parameter) {
                for expression in selector.split(',').filter(|part| !part.is_empty()) {
                    let Some((key, value)) = expression.split_once('=') else {
                        return Reply::error(400, "selectors require key=value");
                    };
                    if key.is_empty()
                        || !key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-'))
                        || (parameter == "labelSelector" && value.contains(['=', '(', ')', '!']))
                        || fields.insert(key.into(), value.into()).is_some()
                    {
                        return Reply::error(400, "unsupported selector syntax or duplicate selector key");
                    }
                }
            }
        }
        return match reads.query(namespace, kind, &filter).await {
            Ok(document) => Reply::json(200, document),
            Err(error) => Reply::resource_error(error),
        };
    }

    if let Some(encoded) = query.get("messageQuery") {
        if kind != "messages" || watch || replica_sources {
            return Reply::error(400, "messageQuery requires a Message collection read");
        }
        let filter: flotilla_store::MessageQuery = match serde_json::from_str(encoded) {
            Ok(filter) => filter,
            Err(error) => return Reply::error(400, &format!("invalid Message query: {error}")),
        };
        let query =
            flotilla_store::StoreQuery { message: Some(filter), include_replicas, suppress_self_origin: true, ..Default::default() };
        let items = match reads.of::<flotilla_resources::Message>() {
            Ok(messages) => messages.query(namespace, &query).await,
            Err(error) => Err(error),
        };
        return match items {
            Ok(items) => Reply::serialized(message_query_document(&items)),
            Err(error) => Reply::resource_error(error),
        };
    }

    if !watch {
        let listed = if replica_sources {
            reads.list_replica_sources(namespace, kind).await
        } else if include_replicas {
            reads.list_including_replicas(namespace, kind).await
        } else {
            reads.list(namespace, kind).await
        };
        return match listed {
            Ok(listed) => Reply::json(200, listed.value),
            Err(error) => Reply::resource_error(error),
        };
    }

    if replica_sources {
        return Reply::error(400, "replica sources are a collection read, not a watch");
    }
    let start = query.get("resourceVersion").map(|resource_version| match query.get("generation") {
        Some(generation) => {
            WatchStart::FromVersionInGeneration { generation: generation.clone(), resource_version: resource_version.clone() }
        }
        None => WatchStart::FromVersion(resource_version.clone()),
    });
    // An engine-served kind's include-replicas watch resumes from its list's position; any other
    // kind's is refused. Bookmarks are sent where asked for, as Kubernetes does.
    let bookmarks = query.get("allowWatchBookmarks").is_some_and(|allowed| allowed == "true");
    let watched = reads.watch(namespace, kind, DynamicWatchRequest { start, include_replicas, bookmarks }).await;

    match watched {
        Ok(watch) => Reply::Watch(watch),
        Err(error) => Reply::resource_error(error),
    }
}

/// Messages a Message query selected, as their list.
fn message_query_document(
    items: &[flotilla_resources::ReadResourceObject<flotilla_resources::Message>],
) -> Result<serde_json::Value, String> {
    let items =
        items.iter().map(flotilla_read_surface::read_object_value).collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?;
    Ok(serde_json::json!({"apiVersion":"flotilla.work/v1", "kind":"MessageList", "metadata":{"resourceVersion":"0"}, "items":items}))
}

fn parse_query(raw_query: &str) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(raw_query.as_bytes()).into_owned().collect()
}

fn query_flag(query: &BTreeMap<String, String>, names: &[&str]) -> bool {
    names.iter().filter_map(|name| query.get(*name)).any(|value| value == "true")
}

/// One watch event as its newline-terminated wire line.
pub(in crate::server) fn watch_line(event: &serde_json::Value) -> Result<Vec<u8>, String> {
    let mut encoded = serde_json::to_vec(event).map_err(|error| format!("encode resource watch event: {error}"))?;
    encoded.push(b'\n');
    Ok(encoded)
}
