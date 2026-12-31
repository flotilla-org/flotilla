//! The stream an agent flotilla did not start holds open while it runs (#5323), so this daemon
//! knows it by a session: `POST /v1/session` ([`flotilla_protocol::SESSION_STREAM_PATH`]). The
//! session is attached while the stream is open and detached once it closes. Its other calls name
//! the session in a header ([`named_session`]).
//!
//! Whom the session works for is what the agent says, checked only to be a person the fleet's
//! designation lists. It grants nothing: the agent acts as this machine's user, as it would with no
//! session.

use axum::{
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
    Extension,
};
use flotilla_address::Address;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_protocol::{SessionCall, SessionOpen, SessionOpened, SESSION_HEADER};
use futures::{stream, StreamExt};
use rigging_http_wire::{Encoding, Wire};

use super::{
    auth::{CallerAuth, VerbCaller},
    streaming, RouterState,
};
use crate::server::caller::agent_caller;

/// A request names one conversation and one person.
const BODY_LIMIT: usize = 16 * 1024;

pub(super) async fn open(
    State(RouterState(router)): State<RouterState>,
    Extension(authenticated): Extension<CallerAuth>,
    encoding: Encoding,
    VerbCaller { caller, .. }: VerbCaller,
    Wire(open): Wire<SessionOpen, BODY_LIMIT>,
) -> Response {
    if caller.crew.is_none() && !matches!(authenticated, CallerAuth::Socket(_)) {
        return encoding.error_code(StatusCode::FORBIDDEN, "unauthorized", NOT_LOCAL);
    }
    let Some(daemon) = router.daemon.as_ref() else {
        return encoding.error(StatusCode::SERVICE_UNAVAILABLE, "the daemon is unavailable");
    };
    match agent_caller(daemon, &caller, open).await {
        Ok((_, connection)) => {
            let opened = SessionOpened { session: connection.as_ref().map(|connection| connection.address.to_string()) };
            held(&opened, connection)
        }
        Err(refusal) => encoding.error_code(StatusCode::BAD_REQUEST, "invalid_request", refusal),
    }
}

/// Why a caller away from this machine has no session here.
const NOT_LOCAL: &str = "a session is an agent's on this host, calling on the daemon's socket";

/// `opened` as one line, then nothing, keeping `connection` until the stream is closed.
fn held(opened: &SessionOpened, connection: impl Send + 'static) -> Response {
    let line = serde_json::to_string(opened).expect("an opened session is JSON") + "\n";
    let open = stream::once(async move {
        let _connection = connection;
        std::future::pending::<Result<String, std::convert::Infallible>>().await
    });
    streaming("application/x-ndjson", Body::from_stream(stream::once(async { Ok(line) }).chain(open)))
}

/// The address of the session [`SESSION_HEADER`] names: one flotilla did not start, whose stream is
/// open on this daemon now. None without the header.
pub(super) async fn named_session(
    daemon: &InProcessDaemon,
    authenticated: &CallerAuth,
    headers: &HeaderMap,
) -> Result<Option<Address>, (StatusCode, String)> {
    let Some(named) = headers.get(SESSION_HEADER) else { return Ok(None) };
    if !matches!(authenticated, CallerAuth::Socket(_)) {
        return Err((StatusCode::FORBIDDEN, NOT_LOCAL.into()));
    }
    let SessionCall { session: named, .. } = serde_json::from_slice(named.as_bytes())
        .map_err(|error| (StatusCode::BAD_REQUEST, format!("the {SESSION_HEADER} header: {error}")))?;
    let sessions = daemon.message_primitives().sessions().clone();
    let connected = |address: &Address| {
        let own = flotilla_engine_messages::outside_address(daemon.node_id().as_str(), address.name());
        own.as_ref() == Some(address) && sessions.connected(address.name())
    };
    match named.parse::<Address>().ok().filter(connected) {
        Some(session) => Ok(Some(session)),
        None => Err((StatusCode::CONFLICT, format!("session `{named}` is not connected to this daemon"))),
    }
}
