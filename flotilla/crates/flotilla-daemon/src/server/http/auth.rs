//! How a listener authenticated the caller. Each listener attaches one [`CallerAuth`] to the
//! request before routing; routes read it and never inspect the transport (ADR 0065).

#[cfg(test)]
use std::collections::HashMap;
use std::{collections::BTreeMap, sync::Arc};

use axum::{
    extract::FromRequestParts,
    http::{request::Parts, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use flotilla_core::in_process::{sides_heard::Side, InProcessDaemon};
use flotilla_protocol::{versions::Interface, AgentHookTerminalRef, By, CallerCrew, CallerHost, CommandCaller, EnvironmentId, SessionOpen};
use rigging_http_wire::Encoding;

use super::{login::SessionId, session_api, HttpRouter, RouterState};
use crate::server::{
    caller::{self, CallerResolution, PeerCredential},
    environment_connection, CallerPerson, GIVES_BACK_ONLY,
};

/// Test double only for the kernel/procfs evidence boundary; resolution remains real. A test
/// puts it in the request's extensions in place of the peer's own, and the test router's
/// [`inject_evidence`] layer hands it to the main-socket resolution.
#[cfg(test)]
pub(super) struct PeerEvidence {
    pub caller: CommandCaller,
    pub claims: HashMap<String, String>,
    pub mounts: Option<String>,
}

#[cfg(test)]
tokio::task_local! {
    static INJECTED_EVIDENCE: Arc<PeerEvidence>;
}

/// The test router's layer: runs the request with the peer evidence its extensions carry, if any,
/// in place of the kernel's.
#[cfg(test)]
pub(super) async fn inject_evidence(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    match request.extensions().get::<Arc<PeerEvidence>>().cloned() {
        Some(evidence) => INJECTED_EVIDENCE.scope(evidence, next.run(request)).await,
        None => next.run(request).await,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::server) enum CallerAuth {
    /// The main Unix socket, a full-trust context: the caller acts as the user. The kernel
    /// supplies the peer credential when it can.
    Socket(Option<PeerCredential>),
    /// A per-environment socket: the caller acts only as that environment.
    Environment { environment: EnvironmentId, peer: Option<PeerCredential> },
    /// Loopback TCP carrying the file token; the caller is the user.
    Bearer,
    /// Loopback TCP carrying a browser session cookie; the caller is the user's browser.
    Session(SessionId),
    /// Loopback TCP carrying a hook token: an agent in this managed terminal. It reaches
    /// only the hook routes, and only as that terminal.
    Hook { terminal: AgentHookTerminalRef, generation: String },
    /// Loopback TCP without credentials. It reaches only the login exchange.
    Anonymous,
    /// Another host's flotillad, arriving through this host's front door as Tender names it. It
    /// reaches only the calls one host makes of another.
    Host(CallerHost),
    /// A person of the fleet, arriving through this host's front door from one of their Tender
    /// instances (#4981): the caller acts as that person, with the fleet-level control every person
    /// of the fleet has.
    Person(CallerPerson),
    /// An instance this host trusts and can't name, having lost its fleet's roster: it reaches only
    /// the exchange that gives it back ([`super::gives_back_only`] refuses it the rest).
    GivingBack(CallerHost),
}

impl CallerAuth {
    /// Which side of which interface calls a verb or reads a table, where old names may still be
    /// sent for it. A program on this machine that states no version is not one of the fleet's.
    pub(super) fn side(&self, states_versions: bool) -> Option<(Side, Interface)> {
        let side = match self {
            Self::Environment { environment, .. } => return Some((Side::Vessel(environment.as_str().to_owned()), Interface::Vessel)),
            Self::Socket(_) if states_versions => Side::Client("flotilla's programs".into()),
            Self::Socket(_) => Side::Outside("a program on this machine".into()),
            Self::Bearer => Side::Outside("a program with this daemon's token".into()),
            Self::Session(_) => Side::Outside("a browser".into()),
            Self::Person(person) => Side::Outside(format!("{}'s machine", person.name)),
            Self::Hook { .. } | Self::Anonymous | Self::Host(_) | Self::GivingBack(_) => return None,
        };
        Some((side, Interface::ClientSocket))
    }

    /// The refusal for a caller that does not act as the user: an environment or an
    /// anonymous caller.
    pub(super) fn user_refusal(&self) -> Option<(StatusCode, String)> {
        match self {
            Self::Socket(_) | Self::Bearer | Self::Session(_) | Self::Person(_) => None,
            Self::Environment { .. } => Some((StatusCode::FORBIDDEN, "this route is not available to an environment".into())),
            Self::Hook { .. } => Some((StatusCode::FORBIDDEN, "a hook token reaches only the hook routes".into())),
            Self::Anonymous => Some((StatusCode::UNAUTHORIZED, "authentication required".into())),
            Self::Host(host) => Some((StatusCode::FORBIDDEN, format!("this route is not available to host:{}", host.name))),
            Self::GivingBack(_) => Some((StatusCode::FORBIDDEN, GIVES_BACK_ONLY.into())),
        }
    }
    /// The refusal for a caller of the read-only fleet data: a trusted host reads what it already
    /// replicates, so only a host is let in beyond what [`Self::user_refusal`] allows. The table routes
    /// let a crew in besides ([`table_reader`]).
    pub(super) fn table_refusal(&self) -> Option<(StatusCode, String)> {
        match self {
            Self::Host(_) => None,
            _ => self.user_refusal(),
        }
    }
    pub(super) fn refusal_unless_user(&self) -> Option<Response> {
        self.user_refusal()
            .map(|(status, message)| if status == StatusCode::UNAUTHORIZED { unauthenticated() } else { refusal(status, &message) })
    }

    /// The refusal for an anonymous caller, or a hook token outside the hook routes.
    pub(super) fn refusal_unless_authenticated(&self) -> Option<Response> {
        match self {
            Self::Anonymous => Some(unauthenticated()),
            Self::Hook { .. } => Some(refusal(StatusCode::FORBIDDEN, "a hook token reaches only the hook routes")),
            _ => None,
        }
    }
}

/// The negotiated encoding for a refusal, or the error encoding when negotiation fails.
fn refusal_encoding(headers: &HeaderMap) -> Encoding {
    Encoding::negotiate(headers).unwrap_or_else(|_| Encoding::for_errors(headers))
}

/// A caller of the verb route (#4967): the user (the main socket, a bearer token or a browser
/// session) or a crew, resolved as [`command_caller`] resolves it, with the provisioning namespace
/// it was resolved in. A crew on an environment socket may state its claims in the
/// [`flotilla_protocol::CREW_CLAIMS_HEADER`], which narrow, never widen, the crews placed there.
/// The user on the main socket may name the session an agent flotilla did not start calls as
/// ([`flotilla_protocol::SESSION_HEADER`]), which its caller then carries.
/// Another host calls a verb through its front door's command call, a hook token reaches only the
/// hook routes, and an anonymous caller only the login exchange: each is refused in the
/// negotiated error encoding, before a later extractor such as `Wire` reads the body.
pub(super) struct VerbCaller {
    pub caller: CommandCaller,
    /// The agent the client runs in ([`flotilla_protocol::AGENT_HEADER`]), where it is no crew and
    /// calls as no session.
    pub agent: Option<SessionOpen>,
    pub namespace: String,
}

impl FromRequestParts<RouterState> for VerbCaller {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &RouterState) -> Result<Self, Self::Rejection> {
        let encoding = refusal_encoding(&parts.headers);
        let authenticated = parts.extensions.get::<CallerAuth>().cloned().unwrap_or(CallerAuth::Anonymous);
        if let CallerAuth::Hook { .. } | CallerAuth::Anonymous | CallerAuth::Host(_) | CallerAuth::GivingBack(_) = authenticated {
            let (status, message) = authenticated.user_refusal().expect("refused callers are not the user");
            return Err(encoding.error_code(status, "unauthorized", message));
        }
        let in_band = stated_claims(&parts.headers, encoding)?;
        let RouterState(router) = state;
        let Some(daemon) = router.daemon.as_ref() else {
            return Err(encoding.error(StatusCode::SERVICE_UNAVAILABLE, "the daemon is unavailable"));
        };
        let namespace = daemon.provisioning_namespace().await;
        match command_caller_claiming(daemon, &authenticated, &in_band).await {
            Ok(resolved) => {
                let (mut caller, mut agent) = (resolved.caller, None);
                // A crew's own claims win: it is known by its own session.
                if caller.crew.is_none() {
                    match session_api::named_session(daemon, &authenticated, &parts.headers).await {
                        Ok(Some(session)) => caller = CommandCaller { by: By::known(&session), hears: true, ..caller },
                        Ok(None) => {
                            match parts.headers.get(flotilla_protocol::AGENT_HEADER).map(|named| serde_json::from_slice(named.as_bytes())) {
                                Some(Err(error)) => {
                                    let message = format!("the {} header: {error}", flotilla_protocol::AGENT_HEADER);
                                    return Err(encoding.error_code(StatusCode::BAD_REQUEST, "invalid_request", message));
                                }
                                named => agent = named.and_then(Result::ok),
                            }
                        }
                        Err((status, message)) => return Err(encoding.error_code(status, "session", message)),
                    }
                }
                Ok(Self { caller, agent, namespace })
            }
            Err(refused) => Err(unresolved(refused, encoding)),
        }
    }
}

/// The claims a caller states in the [`flotilla_protocol::CREW_CLAIMS_HEADER`].
fn stated_claims(headers: &HeaderMap, encoding: Encoding) -> Result<BTreeMap<String, String>, Response> {
    let Some(value) = headers.get(flotilla_protocol::CREW_CLAIMS_HEADER) else { return Ok(BTreeMap::new()) };
    value.to_str().ok().and_then(|text| serde_json::from_str(text).ok()).ok_or_else(|| {
        let message = format!("{} is a JSON object of claims", flotilla_protocol::CREW_CLAIMS_HEADER);
        encoding.error_code(StatusCode::BAD_REQUEST, "invalid_request", message)
    })
}

/// The refusal for a caller [`command_caller`] did not resolve.
fn unresolved((status, message): (StatusCode, String), encoding: Encoding) -> Response {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => encoding.error_code(status, "unauthorized", message),
        _ => encoding.error(status, message),
    }
}

/// Whether `crew` may read the described tables: every crew may, each with the rows the user sees
/// (#4345). A privilege only some crews hold would be asked for here.
fn reads_tables(_crew: &CallerCrew) -> bool {
    true
}

/// Refuses a caller that may not read the described tables. A caller in a vessel may once its
/// evidence and claims name one crew there, as [`VerbCaller`] resolves it.
pub(super) async fn table_reader(
    router: &HttpRouter,
    caller: &CallerAuth,
    headers: &HeaderMap,
    encoding: Encoding,
) -> Result<(), Response> {
    if let (CallerAuth::Environment { .. }, Some(daemon)) = (caller, &router.daemon) {
        let claims = stated_claims(headers, encoding)?;
        let resolved = command_caller_claiming(daemon, caller, &claims).await.map_err(|refused| unresolved(refused, encoding))?;
        if resolved.caller.crew.as_ref().is_some_and(reads_tables) {
            return Ok(());
        }
    }
    caller.table_refusal().map_or(Ok(()), |(status, message)| Err(encoding.error_code(status, "unauthorized", message)))
}

/// Who an authenticated caller is to the command and verb routes: a crew when its evidence names
/// one, else a person; `Err` carries the refusal's
/// status and message. An environment's crew is transport-bound, as is a contained crew on the
/// main socket.
pub(super) async fn command_caller(
    daemon: &Arc<InProcessDaemon>,
    authenticated: &CallerAuth,
) -> Result<CallerResolution, (StatusCode, String)> {
    command_caller_claiming(daemon, authenticated, &Default::default()).await
}

/// [`command_caller`], with the claims an environment's caller states in-band beside its peer's.
async fn command_caller_claiming(
    daemon: &Arc<InProcessDaemon>,
    authenticated: &CallerAuth,
    in_band: &BTreeMap<String, String>,
) -> Result<CallerResolution, (StatusCode, String)> {
    match authenticated {
        CallerAuth::Socket(Some(peer)) => main_socket_caller(daemon, *peer).await,
        CallerAuth::Socket(None) => Err((StatusCode::FORBIDDEN, "CallerIdentityUnavailable: socket peer credentials unavailable".into())),
        CallerAuth::Environment { environment, peer } => {
            let crews =
                environment_connection::environment_crews(daemon, environment).await.map_err(|error| (StatusCode::FORBIDDEN, error))?;
            let peer = *peer;
            let claims = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || caller::claims_from_peer(peer)))
                .await
                .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
            let claims = caller::combine_claims(claims, in_band).map_err(|error| (StatusCode::FORBIDDEN, error))?;
            let crew = caller::check_claims(crews, &claims).map_err(|error| (StatusCode::FORBIDDEN, error))?;
            Ok(CallerResolution { caller: caller::crew_caller(daemon, crew), transport_bound: true })
        }
        // The file token and a browser session are given out on this account alone.
        CallerAuth::Bearer | CallerAuth::Session(_) => {
            Ok(CallerResolution { caller: caller::account_caller(daemon).await, transport_bound: false })
        }
        CallerAuth::Hook { .. } => Err((StatusCode::FORBIDDEN, "a hook token reaches only the hook routes".into())),
        CallerAuth::Anonymous => Err((StatusCode::UNAUTHORIZED, "authentication required".into())),
        CallerAuth::Person(person) => Ok(CallerResolution { caller: caller::person_caller(person.clone()), transport_bound: false }),
        CallerAuth::GivingBack(_) => Err((StatusCode::FORBIDDEN, GIVES_BACK_ONLY.into())),
        CallerAuth::Host(host) => Ok(CallerResolution { caller: caller::host_caller(host.clone()), transport_bound: false }),
    }
}

/// The caller on the main socket, from its peer's kernel and process evidence.
async fn main_socket_caller(daemon: &Arc<InProcessDaemon>, peer: PeerCredential) -> Result<CallerResolution, (StatusCode, String)> {
    #[cfg(test)]
    let injected_evidence = INJECTED_EVIDENCE.try_with(Arc::clone).ok();
    let evidence = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
        #[cfg(test)]
        if let Some(evidence) = injected_evidence {
            return Ok((evidence.caller.clone(), evidence.claims.clone(), evidence.mounts.clone()));
        }
        let claims = caller::claims_from_peer(Some(peer));
        let caller = caller::caller_from_peer(Some(peer))?;
        let mounts = caller.process.as_ref().filter(|p| p.container.is_some()).map(|p| caller::mountinfo(p.pid)).transpose()?;
        Ok::<_, String>((caller, claims, mounts))
    }))
    .await;
    match evidence {
        Ok(Ok((caller, claims, mounts))) => {
            caller::resolve_main_caller(daemon, caller, &claims, mounts.as_deref()).await.map_err(|error| (StatusCode::FORBIDDEN, error))
        }
        Ok(Err(error)) => Err((StatusCode::FORBIDDEN, error)),
        Err(error) => Err((StatusCode::INTERNAL_SERVER_ERROR, error.to_string())),
    }
}

pub(super) fn unauthenticated() -> Response {
    let mut response = refusal(StatusCode::UNAUTHORIZED, "authentication required");
    response.headers_mut().insert(axum::http::header::WWW_AUTHENTICATE, axum::http::HeaderValue::from_static("Bearer"));
    response
}

/// The resource API's error body shape, shared by every route.
pub(super) fn refusal(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({ "message": message }))).into_response()
}
