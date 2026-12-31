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

use super::{Inner, NotSigned, TrustError, events};
use crate::{
    Error, PublicationId,
    api::{self, Diagnostics, PublishEndpoint, SetAudience, SignDevice, TrustedInstance, Untrust},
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
    match inner.untrust(&untrust.fingerprint).await {
        Ok(()) => encoding.ok(()).into_response(),
        Err(error) => trust_refusal(encoding, error),
    }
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
        TrustError::Tender(error) => refusal(encoding, error),
    }
}
