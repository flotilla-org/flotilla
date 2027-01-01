//! The exchange that keeps every home's copy of the fleet's people the same (#5370): another home, a
//! person's machine or this machine's own account gives the changes it has, and is answered with
//! those it lacks. Whoever calls, each change is checked as Muster checks it.

use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Extension,
};
use flotilla_muster::{decode, encode, Asker, Exchange, BODY_LIMIT};
use flotilla_protocol::versions::{Interface, Versions, HEADER};

use super::{auth, auth::CallerAuth, RouterState};

/// The messages' content type.
pub(in crate::server) const CONTENT_TYPE: &str = "application/cbor";

pub(super) async fn exchange(
    State(RouterState(state)): State<RouterState>,
    Extension(caller): Extension<CallerAuth>,
    request: Request,
) -> Response {
    let Some(daemon) = &state.daemon else {
        return auth::refusal(StatusCode::SERVICE_UNAVAILABLE, "the daemon is unavailable");
    };
    let from = match &caller {
        CallerAuth::Socket(_) => match auth::command_caller(daemon, &caller).await {
            Ok(resolved) if resolved.caller.crew.is_none() => Asker::Account,
            Ok(_) => return auth::refusal(StatusCode::FORBIDDEN, "the fleet's people are not a crew's to give or read"),
            Err((status, message)) => return auth::refusal(status, &message),
        },
        CallerAuth::Host(_) => {
            let stated = request.headers().get(HEADER).and_then(|value| value.to_str().ok());
            if let Err(refusal) = Versions::BUILD.agree_header(Interface::Hosts, stated, "this host", "the calling host") {
                return auth::refusal(StatusCode::CONFLICT, &refusal);
            }
            Asker::Member
        }
        CallerAuth::Person(_) => Asker::Member,
        CallerAuth::GivingBack(_) => Asker::GivingBack,
        other => {
            return other.refusal_unless_user().unwrap_or_else(|| {
                auth::refusal(StatusCode::FORBIDDEN, "the fleet's people are exchanged over this machine's socket or a front door")
            })
        }
    };
    if let Some(refusal) = super::fleet_refusal(Some(daemon), request.headers(), "the caller") {
        return auth::refusal(StatusCode::FORBIDDEN, &refusal);
    }
    let body = match axum::body::to_bytes(request.into_body(), BODY_LIMIT).await {
        Ok(body) => body,
        Err(error) => return auth::refusal(StatusCode::PAYLOAD_TOO_LARGE, &error.to_string()),
    };
    let asked = match decode::<Exchange>(&body) {
        Ok(asked) => asked,
        Err(error) => return auth::refusal(StatusCode::BAD_REQUEST, &format!("not an exchange of people: {error}")),
    };
    // What the charter says decides whose changes are taken.
    if let Err(error) = crate::fleet_members::FleetMembers::new(daemon.clone()).take_charter().await {
        return auth::refusal(StatusCode::SERVICE_UNAVAILABLE, &error);
    }
    let people = daemon.fleet_people().clone();
    let answered = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || encode(&people.exchange(from, asked)?))).await;
    match answered {
        Ok(Ok(answer)) => ([(header::CONTENT_TYPE, CONTENT_TYPE)], answer).into_response(),
        Ok(Err(error)) => auth::refusal(StatusCode::SERVICE_UNAVAILABLE, &error),
        Err(error) => auth::refusal(StatusCode::INTERNAL_SERVER_ERROR, &error.to_string()),
    }
}
