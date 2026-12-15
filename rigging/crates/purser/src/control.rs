//! The control API: JSON over a Unix socket, every object put whole, and
//! each controller's held event stream.

use std::{collections::HashSet, convert::Infallible, sync::Arc};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
    routing::{get, put},
};
use futures_util::stream;
use purser_types::{BINDINGS, CLIENTS, CONTROLLERS, CREDENTIALS, ClientSet, Connected, EVENTS, STATUS, Status};
use rigging_http_wire::Encoding;
use serde::{Deserialize, de::DeserializeOwned};

use crate::{Shared, registry::PutError};

type Proxy = State<Arc<Shared>>;

const JSON: Encoding = Encoding::Json;

pub fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route(STATUS, get(status))
        .route(EVENTS, get(events))
        .route(&format!("{CONTROLLERS}/{{id}}/clients"), put(put_controller_clients))
        .route(&format!("{CLIENTS}/{{id}}"), put(put_client).delete(delete_client))
        .route(&format!("{CREDENTIALS}/{{id}}"), put(put_credential).delete(delete_credential))
        .route(&format!("{BINDINGS}/{{id}}"), put(put_binding).delete(delete_binding))
        .with_state(shared)
}

async fn status(State(shared): Proxy) -> Response {
    let status = Status { boot_id: shared.boot_id.clone(), version: env!("CARGO_PKG_VERSION").into(), ca_pem: shared.ca_pem.clone() };
    JSON.ok(status).into_response()
}

#[derive(Deserialize)]
struct EventsQuery {
    controller: String,
}

/// Holds the controller's clients while the stream is open: from the
/// handler, so a put that follows the first event finds the controller
/// connected, until the body is dropped, which the connection's end does.
struct Held {
    shared: Arc<Shared>,
    controller: String,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.shared.registry.controller_closed(&self.controller);
    }
}

/// JSON Lines: `{ "boot_id" }`, then nothing until the proxy stops.
async fn events(State(shared): Proxy, query: Result<Query<EventsQuery>, QueryRejection>) -> Response {
    let query = match query {
        Ok(Query(query)) if !query.controller.is_empty() => query,
        _ => return BadBody("the query needs controller=<id>".into()).into_response(),
    };
    let first = match JSON.encode_item(&Connected { boot_id: shared.boot_id.clone() }) {
        Ok(first) => first,
        Err(error) => return JSON.error_code(StatusCode::INTERNAL_SERVER_ERROR, "encoding", error),
    };
    shared.registry.controller_opened(&query.controller);
    let stopping = shared.stopping.clone();
    let held = Held { shared, controller: query.controller };
    let body = stream::unfold((Some(first), held, stopping), |(first, held, mut stopping)| async move {
        if let Some(first) = first {
            return Some((Ok::<_, Infallible>(first), (None, held, stopping)));
        }
        // The control server waits for its connections when it stops, so the stream ends then.
        let _ = stopping.wait_for(Option::is_some).await;
        None
    });
    ([(CONTENT_TYPE, JSON.sequence_type())], Body::from_stream(body)).into_response()
}

async fn put_controller_clients(State(shared): Proxy, Path(id): Path<String>, body: Bytes) -> Response {
    let set: ClientSet = match decode(&body, true) {
        Ok(set) => set,
        Err(refused) => return refused.into_response(),
    };
    shared.registry.reconcile(&id, &set.clients.into_iter().collect::<HashSet<_>>());
    JSON.ok(()).into_response()
}

async fn put_client(State(shared): Proxy, Path(id): Path<String>, body: Bytes) -> Response {
    let client = match decode(&body, true) {
        Ok(client) => client,
        Err(refused) => return refused.into_response(),
    };
    match shared.registry.put_client(&id, client) {
        Ok(()) => JSON.ok(()).into_response(),
        Err(error) => refusal(error),
    }
}

async fn delete_client(State(shared): Proxy, Path(id): Path<String>) -> Response {
    deleted(shared.registry.delete_client(&id))
}

async fn put_credential(State(shared): Proxy, Path(id): Path<String>, body: Bytes) -> Response {
    // A decoding error may quote the body, which holds the material.
    let credential = match decode(&body, false) {
        Ok(credential) => credential,
        Err(refused) => return refused.into_response(),
    };
    match shared.registry.put_credential(&id, credential) {
        Ok(()) => JSON.ok(()).into_response(),
        Err(error) => refusal(error),
    }
}

async fn delete_credential(State(shared): Proxy, Path(id): Path<String>) -> Response {
    deleted(shared.registry.delete_credential(&id))
}

async fn put_binding(State(shared): Proxy, Path(id): Path<String>, body: Bytes) -> Response {
    let binding = match decode(&body, true) {
        Ok(binding) => binding,
        Err(refused) => return refused.into_response(),
    };
    match shared.registry.put_binding(&id, binding) {
        Ok(()) => JSON.ok(()).into_response(),
        Err(error) => refusal(error),
    }
}

async fn delete_binding(State(shared): Proxy, Path(id): Path<String>) -> Response {
    deleted(shared.registry.delete_binding(&id))
}

/// A body or query that is not what its route takes.
struct BadBody(String);

impl IntoResponse for BadBody {
    fn into_response(self) -> Response {
        JSON.error_code(StatusCode::BAD_REQUEST, "invalid_body", self.0)
    }
}

fn decode<T: DeserializeOwned>(body: &[u8], explain: bool) -> Result<T, BadBody> {
    serde_json::from_slice(body)
        .map_err(|error| BadBody(if explain { error.to_string() } else { "the body is not a valid object of this kind".into() }))
}

fn deleted(found: bool) -> Response {
    if found { JSON.ok(()).into_response() } else { JSON.error_code(StatusCode::NOT_FOUND, "not_found", "no such object") }
}

fn refusal(error: PutError) -> Response {
    match error {
        PutError::Invalid(message) => JSON.error_code(StatusCode::BAD_REQUEST, "invalid", message),
        PutError::Conflict(message) => JSON.error_code(StatusCode::CONFLICT, "stale_generation", message),
        PutError::OtherController => {
            JSON.error_code(StatusCode::CONFLICT, "other_controller", "the client id belongs to another controller")
        }
        PutError::NotConnected => {
            JSON.error_code(StatusCode::CONFLICT, "controller_not_connected", "the client's controller has no event stream open")
        }
    }
}
