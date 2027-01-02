#[cfg(unix)]
use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
use std::{path::PathBuf, sync::Arc};

use axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode, Uri, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use rigging_http_wire::{Encoding, Wire};
use serde::Serialize;

use super::{Inner, NotLetBack, NotSet, NotSigned, TrustError, events, joining::JoinError};
use crate::{
    Error, PublicationId,
    api::{
        self, ApproveReply, ConfirmInvite, Diagnostics, LetBack, MakeInvite, OpenInvite, PublishEndpoint, ReadReply, SetAudience, SetHub,
        SignDevice, TrustedInstance, Untrust,
    },
};

type Daemon = State<Arc<Inner>>;

pub(super) fn router(inner: Arc<Inner>) -> Router {
    Router::new()
        .route(api::IDENTITY, get(identity))
        .route(api::SIGN_DEVICE, post(sign_device))
        .route(api::PUBLICATIONS, get(publications))
        .route(api::PUBLISH, post(publish))
        .route(api::WITHDRAW, post(withdraw))
        .route(api::AUDIENCE, post(audience))
        .route(api::TRUSTED, get(trusted).post(trust))
        .route(api::UNTRUST, post(untrust))
        .route(api::INVITES, post(make_invite))
        .route(api::OPEN_INVITE, post(open_invite))
        .route(api::CONFIRM_INVITE, post(confirm_invite))
        .route(api::READ_REPLY, post(read_reply))
        .route(api::APPROVE_REPLY, post(approve_reply))
        .route(api::HUB, get(hub).post(set_hub))
        .route(api::LEAVE_HUB, post(leave_hub))
        .route(api::LET_BACK, post(let_back))
        .route(api::DIAGNOSTICS, get(diagnostics))
        .route(api::BINDINGS, get(bindings))
        // The socket is the rest of the path, which may be empty.
        .route(&format!("{}/", api::CALLERS), get(caller))
        .route(&format!("{}/{{*socket}}", api::CALLERS), get(caller))
        .route(api::EVENTS, get(feed))
        .with_state(inner)
}

async fn identity(State(inner): Daemon, encoding: Encoding) -> Response {
    encoding.ok(inner.instance()).into_response()
}

async fn sign_device(State(inner): Daemon, encoding: Encoding, Wire(request): Wire<SignDevice>) -> Response {
    match inner.sign_device(&request) {
        Ok(signature) => encoding.ok(signature).into_response(),
        Err(NotSigned::Refused(why)) => encoding.error_code(StatusCode::BAD_REQUEST, "not_a_device", why),
        Err(NotSigned::NotListed) => {
            encoding.error_code(StatusCode::FORBIDDEN, "not_listed", "the device does not list this instance's key")
        }
    }
}

async fn publications(State(inner): Daemon, encoding: Encoding) -> Response {
    encoding.ok(inner.publications().await).into_response()
}

async fn publish(State(inner): Daemon, encoding: Encoding, Wire(request): Wire<PublishEndpoint>) -> Response {
    // A relative path would resolve against the daemon's directory, not the caller's.
    if request.endpoint.is_relative() {
        return encoding.error_code(StatusCode::BAD_REQUEST, "relative_endpoint", "the endpoint must be an absolute path");
    }
    match inner.publish(request).await {
        Ok(publication) => encoding.ok(publication).into_response(),
        Err(error) => refusal(encoding, error),
    }
}

async fn withdraw(State(inner): Daemon, encoding: Encoding, Wire(id): Wire<PublicationId>) -> Response {
    match inner.withdraw(&id).await {
        Ok(()) => encoding.ok(()).into_response(),
        Err(error) => refusal(encoding, error),
    }
}

async fn audience(State(inner): Daemon, encoding: Encoding, Wire(request): Wire<SetAudience>) -> Response {
    match inner.set_audience(request).await {
        Ok(publication) => encoding.ok(publication).into_response(),
        Err(error) => refusal(encoding, error),
    }
}

async fn trusted(State(inner): Daemon, encoding: Encoding) -> Response {
    encoding.ok(inner.trusted().await).into_response()
}

async fn trust(State(inner): Daemon, encoding: Encoding, Wire(instance): Wire<TrustedInstance>) -> Response {
    match inner.trust(instance).await {
        Ok(member) => encoding.ok(member).into_response(),
        Err(error) => trust_refusal(encoding, error),
    }
}

async fn untrust(State(inner): Daemon, encoding: Encoding, Wire(untrust): Wire<Untrust>) -> Response {
    match inner.remove(&untrust.fingerprint).await {
        Ok(()) => encoding.ok(()).into_response(),
        Err(error) => trust_refusal(encoding, error),
    }
}

async fn hub(State(inner): Daemon, encoding: Encoding) -> Response {
    encoding.ok(inner.hub.status()).into_response()
}

async fn set_hub(State(inner): Daemon, encoding: Encoding, Wire(set): Wire<SetHub>) -> Response {
    match inner.set_hub(set) {
        Ok(()) => encoding.ok(()).into_response(),
        Err(NotSet::NotAHome) => encoding.error_code(StatusCode::BAD_REQUEST, "not_a_home", "this instance is not among the fleet's homes"),
        Err(NotSet::Storage(error)) => encoding.error_code(StatusCode::SERVICE_UNAVAILABLE, "storage", error.to_string()),
    }
}

async fn leave_hub(State(inner): Daemon, encoding: Encoding) -> Response {
    match inner.hub.leave() {
        Ok(()) => encoding.ok(()).into_response(),
        Err(error) => encoding.error_code(StatusCode::SERVICE_UNAVAILABLE, "storage", error.to_string()),
    }
}

async fn let_back(State(inner): Daemon, encoding: Encoding, Wire(request): Wire<LetBack>) -> Response {
    match inner.hub.let_back(request.key).await {
        Ok(()) => encoding.ok(()).into_response(),
        Err(NotLetBack::NoHub) => {
            encoding.error_code(StatusCode::CONFLICT, "no_hub", "this instance is a home on no hub, so run this on one that is")
        }
        Err(NotLetBack::NotListed) => encoding.error_code(
            StatusCode::CONFLICT,
            "not_listed",
            "the fleet's list here doesn't have that key. Put it back in the list first",
        ),
        Err(NotLetBack::Hub(cause)) => {
            encoding.error_code(StatusCode::SERVICE_UNAVAILABLE, "no_hub_connection", format!("the hub wasn't told: {cause}. Try again"))
        }
    }
}

async fn make_invite(State(inner): Daemon, encoding: Encoding, Wire(request): Wire<MakeInvite>) -> Response {
    joined(encoding, inner.make_invite(request).await)
}

async fn open_invite(State(inner): Daemon, encoding: Encoding, Wire(request): Wire<OpenInvite>) -> Response {
    joined(encoding, inner.open_invite(request).await)
}

async fn confirm_invite(State(inner): Daemon, encoding: Encoding, Wire(request): Wire<ConfirmInvite>) -> Response {
    joined(encoding, inner.confirm_invite(&request).await)
}

async fn read_reply(State(inner): Daemon, encoding: Encoding, Wire(request): Wire<ReadReply>) -> Response {
    joined(encoding, inner.read_reply(&request.reply).await)
}

async fn approve_reply(State(inner): Daemon, encoding: Encoding, Wire(request): Wire<ApproveReply>) -> Response {
    joined(encoding, inner.approve_reply(request).await)
}

fn joined<T: Serialize>(encoding: Encoding, result: Result<T, JoinError>) -> Response {
    let (status, code, message) = match result {
        Ok(value) => return encoding.ok(value).into_response(),
        Err(JoinError::Invalid(reason)) => (StatusCode::BAD_REQUEST, "invalid_message", reason),
        Err(JoinError::UnknownInvite) => (
            StatusCode::NOT_FOUND,
            "unknown_invite",
            "this reply is to no invite made here. It is for another machine, or a message was altered on its way: make a new invite".into(),
        ),
        Err(JoinError::CheckMismatch) => (
            StatusCode::CONFLICT,
            "check_mismatch",
            "that is not the check number here, so a message may have been altered on its way. Nothing was changed. If it was typed right, start again with a new invite".into(),
        ),
        Err(JoinError::Ssh(reason)) => (StatusCode::SERVICE_UNAVAILABLE, "ssh", reason),
        Err(JoinError::Trust(error)) => return trust_refusal(encoding, error),
    };
    encoding.error_code(status, code, message)
}

async fn bindings(State(inner): Daemon, encoding: Encoding) -> Response {
    encoding.ok(inner.bindings()).into_response()
}

/// The path is the client socket's own, from `api::caller_path`, decoded
/// here so that any bytes survive; an axum path parameter must be UTF-8.
async fn caller(State(inner): Daemon, encoding: Encoding, uri: Uri) -> Response {
    let socket = api::caller_socket(uri.path()).and_then(socket_path);
    match socket.and_then(|socket| inner.caller(&socket)) {
        Some(caller) => encoding.ok(caller).into_response(),
        None => encoding.error_code(StatusCode::NOT_FOUND, "unknown_caller", "no open connection from that client socket"),
    }
}

#[cfg(unix)]
fn socket_path(bytes: Vec<u8>) -> Option<PathBuf> {
    Some(OsStr::from_bytes(&bytes).into())
}

/// No caller is recorded on Windows, so a path that is not UTF-8 is simply
/// unknown, like any other.
#[cfg(windows)]
fn socket_path(bytes: Vec<u8>) -> Option<PathBuf> {
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

/// JSON Lines, or a CBOR sequence when the client asks for one.
async fn feed(State(inner): Daemon, headers: HeaderMap) -> Response {
    match Encoding::negotiate_sequence(&headers) {
        Ok(encoding) => ([(CONTENT_TYPE, encoding.sequence_type())], Body::from_stream(events::feed(&inner, encoding))).into_response(),
        Err(refused) => refused.respond(&headers),
    }
}

async fn diagnostics(State(inner): Daemon, encoding: Encoding) -> Response {
    let publications = inner.publications().await.publications.len();
    encoding
        .ok(Diagnostics {
            instance: inner.instance(),
            publications,
            trusted: inner.trusted_count().await,
            bindings: inner.bindings().len(),
            peers: inner.peers(),
            routes: inner.routes(),
        })
        .into_response()
}

/// The wire contract for each refusal: its status and stable code.
fn refusal(encoding: Encoding, error: Error) -> Response {
    let (status, code) = match error {
        Error::Denied => (StatusCode::FORBIDDEN, "denied"),
        Error::IdentityMismatch => (StatusCode::FORBIDDEN, "identity_mismatch"),
        Error::UntrustedIntermediary => (StatusCode::FORBIDDEN, "untrusted_intermediary"),
        Error::GrantExpired => (StatusCode::FORBIDDEN, "grant_expired"),
        Error::LivePublisher => (StatusCode::CONFLICT, "live_publisher"),
        Error::StaleGeneration => (StatusCode::CONFLICT, "stale_generation"),
        Error::UnknownPublication => (StatusCode::NOT_FOUND, "unknown_publication"),
        Error::Withdrawn => (StatusCode::GONE, "withdrawn"),
        Error::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
        Error::Deadline => (StatusCode::SERVICE_UNAVAILABLE, "deadline"),
        Error::Storage => (StatusCode::SERVICE_UNAVAILABLE, "storage"),
    };
    encoding.error_code(status, code, error.to_string())
}

fn trust_refusal(encoding: Encoding, error: TrustError) -> Response {
    match error {
        TrustError::InvalidKey => encoding.error_code(StatusCode::BAD_REQUEST, "invalid_key", "key must be 32 bytes of lowercase hex"),
        TrustError::OwnKey => encoding.error_code(StatusCode::BAD_REQUEST, "own_key", "an instance cannot trust itself"),
        TrustError::InvalidRoute(reason) => encoding.error_code(StatusCode::BAD_REQUEST, "invalid_route", reason),
        TrustError::NotMember => encoding.error_code(StatusCode::NOT_FOUND, "not_member", "no such Trusted Group member"),
        TrustError::Storage(error) => encoding.error_code(StatusCode::SERVICE_UNAVAILABLE, "storage", error.to_string()),
        TrustError::LineStays(file, error) => encoding.error_code(
            StatusCode::SERVICE_UNAVAILABLE,
            "line_stays",
            format!(
                "it is not trusted, but its line is still in {}: {error}. Take the line out by hand, or remove it again",
                file.display()
            ),
        ),
        TrustError::Tender(error) => refusal(encoding, error),
    }
}
