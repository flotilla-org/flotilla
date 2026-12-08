//! The control API: JSON over a Unix socket, every object put whole.

use std::sync::Arc;

use axum::{
    Router,
    body::Bytes,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, put},
};
use purser_types::{BINDINGS, CLIENTS, CREDENTIALS, Lease, STATUS, Status};
use rigging_http_wire::Encoding;
use serde::de::DeserializeOwned;

use crate::{Shared, registry::PutError};

type Proxy = State<Arc<Shared>>;

const JSON: Encoding = Encoding::Json;

pub fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route(STATUS, get(status))
        .route(&format!("{CLIENTS}/{{id}}"), put(put_client).delete(delete_client))
        .route(&format!("{CREDENTIALS}/{{id}}"), put(put_credential).delete(delete_credential))
        .route(&format!("{BINDINGS}/{{id}}"), put(put_binding).delete(delete_binding))
        .with_state(shared)
}

async fn status(State(shared): Proxy) -> Response {
    JSON.ok(Status { boot_id: shared.boot_id.clone(), version: env!("CARGO_PKG_VERSION").into() }).into_response()
}

async fn put_client(State(shared): Proxy, Path(id): Path<String>, body: Bytes) -> Response {
    let client = match decode(&body, true) {
        Ok(client) => client,
        Err(refused) => return refused.into_response(),
    };
    match shared.registry.put_client(&id, client) {
        Ok(lease_expires_at) => JSON.ok(Lease { lease_expires_at }).into_response(),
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

/// A body that is not the object its route puts.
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
    }
}
