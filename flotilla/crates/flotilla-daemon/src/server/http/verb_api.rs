//! `POST /verbs/{name}` (#4182 ruling 6): one invocation of a native verb, answered with an
//! outcome per subject. The caller is the user or a crew (#4967), resolved as the command routes
//! resolve theirs and named on the invocation's span; each subject is checked against it before
//! any runs, and a subject it may not reach refuses the invocation (`403 unauthorized`, naming the
//! subject and why). A subject homed elsewhere runs at its home, called on the caller's behalf.
//! `GET /verbs` lists the catalog to the same callers.
use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Response,
    Extension,
};
use flotilla_protocol::verbs::Invocation;
use rigging_http_wire::{Encoding, Wire};

use super::{auth::VerbCaller, RouterState};
use crate::server::{
    caller::agent_caller,
    verbs::{Arrival, Refusal, Verbs},
};

/// An invocation names subjects and a few parameters; a larger body is not one.
const BODY_LIMIT: usize = 1024 * 1024;

pub(super) async fn invoke(
    Extension(verbs): Extension<Arc<Verbs>>,
    Path(name): Path<String>,
    encoding: Encoding,
    // The caller is checked and resolved before `Wire` reads the body.
    State(RouterState(router)): State<RouterState>,
    VerbCaller { caller, agent, namespace }: VerbCaller,
    Wire(request): Wire<Invocation, BODY_LIMIT>,
) -> Response {
    // An agent's session is attached while its call runs; one that only reads needs none.
    let agent = agent.filter(|_| verbs.changes(&name)).zip(router.daemon.as_ref());
    let (caller, _attached) = match agent {
        None => (caller, None),
        Some((agent, daemon)) => match agent_caller(daemon, &caller, agent).await {
            Ok(called) => called,
            Err(refusal) => return encoding.error_code(StatusCode::BAD_REQUEST, "invalid_request", refusal),
        },
    };
    match verbs.invoke(Arrival::Client, &caller, &namespace, &name, request).await {
        Ok(invoked) => encoding.render(StatusCode::OK, invoked),
        Err(Refusal::UnknownVerb(name)) => encoding.error_code(StatusCode::NOT_FOUND, "not_found", format!("no verb `{name}`")),
        Err(Refusal::Invalid(message)) => encoding.error_code(StatusCode::BAD_REQUEST, "invalid_request", message),
        Err(Refusal::Conflict(message)) => encoding.error_code(StatusCode::CONFLICT, "conflict", message),
        Err(refusal @ Refusal::Unauthorized { .. }) => encoding.error_code(StatusCode::FORBIDDEN, "unauthorized", refusal.to_string()),
    }
}

/// The catalog as `flotilla verb list` shows it: each verb's declaration and how a crew reaches
/// its subjects, the `verbs` table's rows without its presentation columns.
pub(super) async fn list(Extension(verbs): Extension<Arc<Verbs>>, encoding: Encoding, VerbCaller { .. }: VerbCaller) -> Response {
    encoding.render(StatusCode::OK, verbs.listing())
}
