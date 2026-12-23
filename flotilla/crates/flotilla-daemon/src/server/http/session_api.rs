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
use flotilla_address::{Address, Kind};
use flotilla_core::in_process::InProcessDaemon;
use flotilla_engine_messages::outside::Conversation;
use flotilla_protocol::{SessionOpen, SessionOpened, StartedBy, SESSION_HEADER};
use futures::{stream, StreamExt};
use rigging_http_wire::{Encoding, Wire};

use super::{
    auth::{CallerAuth, VerbCaller},
    streaming, RouterState,
};
use crate::fleet_members::FleetMembers;

/// A request names one conversation and one person.
const BODY_LIMIT: usize = 16 * 1024;

pub(super) async fn open(
    State(RouterState(router)): State<RouterState>,
    Extension(authenticated): Extension<CallerAuth>,
    encoding: Encoding,
    VerbCaller { caller, .. }: VerbCaller,
    Wire(open): Wire<SessionOpen, BODY_LIMIT>,
) -> Response {
    // A crew is known by its own session, and makes no second.
    if caller.crew.is_some() {
        return held(&SessionOpened { session: None, on_behalf_of: None }, ());
    }
    if !matches!(authenticated, CallerAuth::Socket(_)) {
        return encoding.error_code(StatusCode::FORBIDDEN, "unauthorized", NOT_LOCAL);
    }
    if open.harness.trim().is_empty() || open.conversation.trim().is_empty() {
        return encoding.error_code(StatusCode::BAD_REQUEST, "invalid_request", "a session names its harness and conversation");
    }
    let Some(daemon) = router.daemon.as_ref() else {
        return encoding.error(StatusCode::SERVICE_UNAVAILABLE, "the daemon is unavailable");
    };
    let on_behalf_of = match &open.on_behalf_of {
        None => None,
        Some(name) => match listed_person(&FleetMembers::new(daemon.clone()), name).await {
            Ok(person) => Some(person),
            Err(refusal) => return encoding.error_code(StatusCode::BAD_REQUEST, "invalid_request", refusal),
        },
    };
    let conversation = Conversation { harness: open.harness, id: open.conversation };
    match daemon.message_primitives().connect_outside(conversation, on_behalf_of).await {
        Ok(connection) => {
            let opened = SessionOpened {
                session: Some(connection.address.to_string()),
                on_behalf_of: connection.on_behalf_of.as_ref().map(Address::to_string),
            };
            held(&opened, connection)
        }
        Err(error) => encoding.error(StatusCode::INTERNAL_SERVER_ERROR, error),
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

/// The address of person `name` when the fleet's designation lists them, else why not.
async fn listed_person(members: &FleetMembers, name: &str) -> Result<Address, String> {
    let Some(people) = members.people().await? else {
        return Err(format!("`--for {name}`: this host holds no fleet designation, so no person is listed; leave `--for` out"));
    };
    if !people.iter().any(|person| person.name == name) {
        let listed = people.iter().map(|person| person.name.as_str()).collect::<Vec<_>>().join(", ");
        let listed = if listed.is_empty() { "nobody".to_owned() } else { listed };
        return Err(format!("`--for {name}`: the fleet's designation lists no person `{name}`; it lists {listed}"));
    }
    Address::root(Kind::Person, name).map_err(|error| format!("`--for {name}`: {error}"))
}

/// The session [`SESSION_HEADER`] names, as what its calls start records: one flotilla did not
/// start, whose stream is open on this daemon now. None without the header.
pub(super) async fn named_session(
    daemon: &InProcessDaemon,
    authenticated: &CallerAuth,
    headers: &HeaderMap,
) -> Result<Option<StartedBy>, (StatusCode, String)> {
    let Some(named) = headers.get(SESSION_HEADER) else { return Ok(None) };
    if !matches!(authenticated, CallerAuth::Socket(_)) {
        return Err((StatusCode::FORBIDDEN, NOT_LOCAL.into()));
    }
    let named = String::from_utf8_lossy(named.as_bytes()).into_owned();
    let sessions = daemon.message_primitives().sessions().clone();
    let read = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
        let name = named.parse::<Address>().ok().filter(|address| address.kind() == Kind::Session);
        let name = name.filter(|address| sessions.connected(address.name()));
        let starter = name.map(|address| sessions.as_starter(address.name())).transpose()?.flatten();
        starter
            .filter(|starter| starter.session.as_str() == named)
            .map(|starter| flotilla_engine_convoys::convoy_map::old_started_by(&starter))
            .ok_or_else(|| format!("session `{named}` is not connected to this daemon"))
    }))
    .await;
    match read {
        Ok(Ok(session)) => Ok(Some(session)),
        Ok(Err(error)) => Err((StatusCode::CONFLICT, error)),
        Err(error) => Err((StatusCode::INTERNAL_SERVER_ERROR, error.to_string())),
    }
}
