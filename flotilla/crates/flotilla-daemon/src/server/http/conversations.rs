//! `GET /v1/conversations/{session}/events`: an agent session's conversation, read as Fearnought's
//! `GET /threads/{id}/events` is, whichever host its crew runs on.

use axum::{
    body::Body,
    extract::{OriginalUri, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Extension,
};
use conversation_events::Event;
use flotilla_address::Address;
use flotilla_core::{conversations::Unserved, in_process::InProcessDaemon};
use flotilla_protocol::versions::{Interface, HEADER};
use futures::{stream, StreamExt};
use rigging_http_wire::{self as wire, Encoding};
use std::{collections::HashMap, io};

use super::{fleet_refusal, CallerAuth, RouterState};

pub(super) async fn events(
    State(RouterState(state)): State<RouterState>,
    Extension(caller): Extension<CallerAuth>,
    OriginalUri(uri): OriginalUri,
    Path(session): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let before = query.get("before");
    let encoding = if before.is_some() { Encoding::negotiate(&headers) } else { Encoding::negotiate_sequence(&headers) };
    let encoding = match encoding {
        Ok(encoding) => encoding,
        Err(refused) => return refused.respond(&headers),
    };
    let refuse = |status, code: &str, message: &str| encoding.error_code(status, code, message);
    if let Some((status, message)) = caller.table_refusal() {
        return refuse(status, "unauthorized", &message);
    }
    if matches!(caller, CallerAuth::Host(_)) {
        let stated = headers.get(HEADER).and_then(|value| value.to_str().ok());
        if let Err(refusal) = Interface::Hosts.agree_header(stated, "this host", "the calling host") {
            return refuse(StatusCode::CONFLICT, "unavailable", &refusal);
        }
        if let Some(refusal) = fleet_refusal(state.daemon.as_deref(), &headers, "the calling host") {
            return refuse(StatusCode::FORBIDDEN, "unauthorized", &refusal);
        }
    }
    let seq = |value: Option<&String>| value.map(|value| value.parse::<u64>()).transpose();
    let Ok(before) = seq(before) else { return refuse(StatusCode::BAD_REQUEST, "bad_request", "before takes a seq") };
    let Ok(after) = seq(query.get("after")) else { return refuse(StatusCode::BAD_REQUEST, "bad_request", "after takes a seq") };
    let address = match session.parse::<Address>() {
        Ok(address) => address,
        Err(error) => return refuse(StatusCode::NOT_FOUND, "unknown_session", &format!("no session {session}: {error}")),
    };
    let reader = state.daemon.as_ref().and_then(|daemon| Some((daemon, daemon.conversations()?)));
    let Some((daemon, conversations)) = reader else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable", "this host reads no conversations yet");
    };
    let target = uri.path_and_query().map_or(uri.path(), |target| target.as_str());
    let refused = match before {
        Some(before) => {
            let limit = query.get("limit").and_then(|limit| limit.parse::<u32>().ok()).filter(|limit| *limit > 0).unwrap_or(50).min(500);
            match conversations.page(&address, before, limit).await {
                Ok(page) => return encoding.render(StatusCode::OK, page),
                Err(refused) => refused,
            }
        }
        None => match conversations.watch(&address, after).await {
            Ok(watched) => {
                if let Some(home) = watched.more_at.as_ref().filter(|_| !matches!(caller, CallerAuth::Host(_))) {
                    let answer = relayed(daemon, home, target, &headers).await;
                    if let Some(answer) = answer.ok().filter(|answer| answer.status().is_success()) {
                        return answer;
                    }
                }
                let events = stream::iter([Ok(Event::Hello(watched.hello))]).chain(watched.events);
                let body = events.map(move |event| encoding.encode_item(&event?));
                return streamed(encoding.sequence_type(), Body::from_stream(body.map(|item| item.map_err(io::Error::other))));
            }
            Err(refused) => refused,
        },
    };
    match refused {
        Unserved::UnknownSession(why) => refuse(StatusCode::NOT_FOUND, "unknown_session", &why),
        Unserved::NotStarted(why) => refuse(StatusCode::NOT_FOUND, "no_conversation", &why),
        Unserved::Unsupported(why) => refuse(StatusCode::NOT_IMPLEMENTED, "not_served", &why),
        Unserved::Unavailable(why) => refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable", &why),
        Unserved::Unreadable(why) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "unreadable", &why),
        // A host asks only the home it finds the session at, so none passes on what another asks.
        Unserved::At(home) if matches!(caller, CallerAuth::Host(_)) => {
            refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable", &format!("the session is at home {home}"))
        }
        Unserved::At(home) => relayed(daemon, &home, target, &headers)
            .await
            .unwrap_or_else(|why| refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable", &why)),
    }
}

/// The answer of `home`, where the crew runs, to the same request.
async fn relayed(daemon: &InProcessDaemon, home: &str, target: &str, headers: &HeaderMap) -> Result<Response, String> {
    let accept = wire::accept(headers).unwrap_or("*/*");
    let answer = daemon.owner_calls()?.get(home, target, accept).await?;
    let status = StatusCode::from_u16(answer.status).map_err(|error| error.to_string())?;
    // The caller was let in here: what that home refuses is this host, or a route its build lacks.
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::CONFLICT) {
        return Err(format!("{} does not serve this host its conversations ({status})", daemon.home_named(home).await));
    }
    let mut response = streamed(&answer.content_type, Body::from_stream(answer.body));
    *response.status_mut() = status;
    Ok(response)
}

fn streamed(content_type: &str, body: Body) -> Response {
    wire::vary_accept(([(header::CONTENT_TYPE, content_type), (header::CACHE_CONTROL, "no-store")], body).into_response())
}
