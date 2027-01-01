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
use flotilla_core::{
    conversations::{Unserved, UNKNOWN_SESSION},
    in_process::InProcessDaemon,
    owner_calls::NoAnswer,
};
use flotilla_protocol::versions::{Interface, Versions, HEADER};
use futures::{stream, StreamExt};
use rigging_http_wire::{self as wire, Encoding};
use std::{collections::HashMap, io};
use tracing::info;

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
        if let Err(refusal) = Versions::BUILD.agree_header(Interface::Hosts, stated, "this host", "the calling host") {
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
        Err(error) => {
            return refuse(StatusCode::NOT_FOUND, "unknown_session", {
                info!(%session, %error, "a conversation was asked for by no address");
                UNKNOWN_SESSION
            })
        }
    };
    let reader = state.daemon.as_ref().and_then(|daemon| Some((daemon, daemon.conversations()?)));
    let Some((daemon, conversations)) = reader else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable", "This host is still starting. Try again in a moment.");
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
        Unserved::Renumbered(why) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "renumbered", &why),
        Unserved::NotSaved(why) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "not_saved", &why),
        // A host asks only the home it finds the session at, so none passes on what another asks.
        Unserved::At(_) if matches!(caller, CallerAuth::Host(_)) => {
            refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable", "This crew ran on another host.")
        }
        Unserved::At(home) => relayed(daemon, &home, target, &headers)
            .await
            .unwrap_or_else(|why| refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable", &why)),
    }
}

/// The answer of `home`, where the crew runs, to the same request; else why there is none, for the
/// person asking.
async fn relayed(daemon: &InProcessDaemon, home: &str, target: &str, headers: &HeaderMap) -> Result<Response, String> {
    let accept = wire::accept(headers).unwrap_or("*/*");
    let named = daemon.home_named(home).await;
    // A home nothing here names is called by its id.
    let host = if named == home { "the host this crew runs on" } else { named.as_str() };
    let calls = daemon.owner_calls().map_err(|error| {
        info!(%home, %error, "a conversation was not read at its home");
        format!("This crew runs on {host}, which cannot be reached from here.")
    })?;
    let answer = calls.get(home, target, accept).await.map_err(|why| {
        info!(%home, ?why, "a conversation was not read at its home");
        match why {
            NoAnswer::Unreachable(_) => format!("Cannot reach {host}, where this crew runs. Try again once it is back."),
            NoAnswer::Incompatible(_) => {
                format!("This crew runs on {host}, whose version of flotilla does not work with this host's. Update the older one.")
            }
        }
    })?;
    let status = StatusCode::from_u16(answer.status).map_err(|error| error.to_string())?;
    // The caller was let in here: what that home refuses is this host, or a route its build lacks.
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::CONFLICT) {
        info!(%home, %status, "a conversation was refused to this host by its home");
        return Err(format!("This crew runs on {host}, which does not let this host read it. Its flotilla may be older."));
    }
    let mut response = streamed(&answer.content_type, Body::from_stream(answer.body));
    *response.status_mut() = status;
    Ok(response)
}

fn streamed(content_type: &str, body: Body) -> Response {
    wire::vary_accept(([(header::CONTENT_TYPE, content_type), (header::CACHE_CONTROL, "no-store")], body).into_response())
}
