//! flotillad's one HTTP router (ADR 0065). It is built once and served on every listener
//! through rigging-http-serve: the main socket and environment sockets ([`unix`]) and the
//! loopback TCP listener ([`tcp`]). Each listener attaches a [`CallerAuth`] before routing,
//! so routes never inspect the transport. The router takes the daemon (or, for
//! resource-handler tests, a bare read surface) and needs no listener: tests drive it
//! with `tower::ServiceExt::oneshot`.

mod answer;
mod auth;
mod call;
mod commands;
mod conversations;
#[cfg(test)]
mod hook_tests;
pub(in crate::server) mod hooks;
mod login;
pub(in crate::server) mod metrics;
mod people;
mod process_memory;
mod resource_api;
mod root;
mod session_api;
mod surface;
mod surface_socket;
#[cfg(test)]
mod surface_tests;
mod table_api;
#[cfg(test)]
mod table_catalogue_tests;
#[cfg(test)]
mod table_read_tests;
#[cfg(test)]
mod table_tests;
mod tcp;
#[cfg(test)]
mod tests;
mod unix;
mod verb_api;
#[cfg(test)]
mod verb_tests;

use std::{
    pin::Pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll},
};

use axum::{
    body::Body,
    extract::{MatchedPath, RawQuery, Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use flotilla_core::in_process::InProcessDaemon;
use flotilla_protocol::versions::{Interface, Versions, HEADER};
use futures::StreamExt;
use tracing::Instrument;

pub(in crate::server) use auth::CallerAuth;
pub(in crate::server) use commands::CREW_COMMAND_REFUSAL;
pub use hooks::{HookEndpoint, HookLaunch};
pub(in crate::server) use login::LoginStore;
use resource_api::Reply;
use rigging_http_serve::Caller;
use rigging_old_names::OldName;

use crate::server::{
    tables::{Catalog, DerivedSet, Positions, QueryFeed, SubjectTables, TableSource},
    verbs::{self, Verbs},
};

pub(in crate::server) use tcp::{ListenAddress, TcpListener};
pub(in crate::server) use unix::{is_http_preface, serve_sniffed};

/// Login and hello paths; everything else falls through to the resource API.
pub(in crate::server) const HELLO_PATH: &str = "/v1/hello";
pub(in crate::server) const LOGIN_CODES_PATH: &str = "/v1/web/login-codes";
pub(in crate::server) const LOGIN_PATH: &str = "/login";
pub(in crate::server) const LOGOUT_PATH: &str = "/logout";

/// What the router serves from. Production supplies the daemon; resource-handler tests may
/// supply only a read surface.
#[derive(bon::Builder)]
pub(in crate::server) struct HttpRouter {
    /// The generic resource read surface the resource API and the tables read.
    reads: flotilla_read_surface::ResourceReads,
    #[builder(default)]
    metrics_enabled: bool,
    load_metrics: Option<Arc<metrics::LoadMetrics>>,
    #[builder(skip)]
    commands: Option<Arc<commands::Commands>>,
    /// The command routing the convoy verbs run through, where no command route is served (an
    /// environment's front door, whose crews call verbs, #4967).
    verb_commands: Option<super::remote_commands::RemoteCommandRouter>,
    daemon: Option<Arc<InProcessDaemon>>,
    /// Where hook routes record agent state; without it they answer 503.
    agent_state_store: Option<flotilla_agent::SharedAgentStateStore>,
    table_store: Option<Arc<flotilla_engine_store::stream::Service>>,
    logins: Arc<LoginStore>,
    /// The TCP listener's origin, for login URLs; unset when no TCP listener is declared.
    #[builder(default)]
    tcp_origin: ListenerOrigin,
    /// Verifies the hook tokens environment callers carry; without its key they are refused.
    #[builder(default)]
    hooks: HookEndpoint,
    /// Where `GET /` sends a browser (`[web] link_prefix`); unset means the fleet default.
    link_prefix: Option<String>,
    /// The registered verbs and subject tables; the composition root's
    /// (`runtime::verb_registry`) unless a test supplies its own.
    registry: Option<flotilla_verbs::VerbRegistry>,
    /// The verb route's verbs; the registry's verbs over the stores unless a test supplies its
    /// own. Building the router hands them to the route.
    verbs: Option<Arc<Verbs>>,
    /// The registry's subject tables, filled in when the router is built.
    #[builder(skip)]
    subjects: SubjectTables,
    /// Tables derived from code (`verbs`), filled in when the router is built.
    #[builder(skip)]
    derived: Vec<Arc<DerivedSet>>,
    /// This daemon run: a named query's sequence numbers restart with it.
    #[builder(skip = uuid::Uuid::new_v4().to_string())]
    incarnation: String,
    /// The resource tables' positions in the decided store's log, shared by their subscriptions.
    #[builder(skip)]
    positions: Arc<Positions>,
}

/// The TCP listener's origin, known only once it binds (its port may be chosen then). The
/// router is built before that, because the Unix listeners serve it from startup.
#[derive(Clone, Default)]
pub(in crate::server) struct ListenerOrigin(Arc<OnceLock<String>>);

impl ListenerOrigin {
    #[cfg(test)]
    pub(in crate::server) fn known(origin: &str) -> Self {
        let known = Self::default();
        known.set(origin.to_owned());
        known
    }

    pub(in crate::server) fn set(&self, origin: String) {
        let _ = self.0.set(origin);
    }

    pub(in crate::server) fn get(&self) -> Option<&str> {
        self.0.get().map(String::as_str)
    }
}

#[derive(Clone)]
struct RouterState(Arc<HttpRouter>);

impl HttpRouter {
    /// The router over a running daemon.
    pub(in crate::server) fn for_daemon(daemon: Arc<InProcessDaemon>, logins: Arc<LoginStore>, tcp_origin: ListenerOrigin) -> Self {
        Self {
            reads: daemon.resource_reads(),
            metrics_enabled: false,
            load_metrics: None,
            agent_state_store: Some(Arc::clone(daemon.agent_state_store())),
            commands: None,
            verb_commands: None,
            daemon: Some(daemon),
            table_store: None,
            logins,
            tcp_origin,
            hooks: HookEndpoint::default(),
            link_prefix: None,
            registry: None,
            verbs: None,
            subjects: SubjectTables::default(),
            derived: Vec::new(),
            incarnation: uuid::Uuid::new_v4().to_string(),
            positions: Arc::default(),
        }
    }

    /// The fleet's people as the daemon holds them; none where no daemon is served.
    fn people(&self) -> Arc<flotilla_muster::People> {
        self.daemon.as_ref().map_or_else(|| Arc::new(flotilla_muster::People::in_memory()), |daemon| Arc::clone(daemon.fleet_people()))
    }

    /// The tables this router serves; named queries are read through `queries`, or a feed of
    /// their own when it is `None`.
    pub(in crate::server) fn catalog(&self, queries: Option<Arc<QueryFeed>>) -> Catalog {
        Catalog {
            reads: self.reads.clone(),
            service: table_api::store(self),
            subjects: self.subjects.clone(),
            people: self.people(),
            derived: self.derived.clone(),
            memory: self.daemon.as_ref().map(|daemon| daemon.memory_tables()).unwrap_or_default(),
            keyed: self.daemon.as_ref().map(|daemon| daemon.keyed_tables()).unwrap_or_default(),
            queries: queries.or_else(|| self.daemon.as_ref().map(|daemon| QueryFeed::new(Arc::clone(daemon), self.incarnation.clone()))),
            incarnation: self.incarnation.clone(),
            positions: Arc::clone(&self.positions),
        }
    }

    /// The old names of the verbs and tables it serves. Blocking.
    fn old_names(&self) -> Result<Vec<OldName>, String> {
        let mut names = TableSource::old_names(&self.catalog(None)).map_err(|failure| failure.to_string())?;
        names.extend(self.verbs.iter().flat_map(|verbs| verbs.catalog.entries()).flat_map(|entry| entry.declaration.old_names()));
        Ok(names)
    }

    pub(in crate::server) fn with_hooks(mut self, hooks: HookEndpoint) -> Self {
        self.hooks = hooks;
        self
    }

    pub(in crate::server) fn with_link_prefix(mut self, link_prefix: Option<String>) -> Self {
        self.link_prefix = link_prefix;
        self
    }

    pub(in crate::server) fn with_load_metrics(mut self, metrics: Arc<metrics::LoadMetrics>, enabled: bool) -> Self {
        self.load_metrics = Some(metrics);
        self.metrics_enabled = enabled;
        self
    }

    pub(in crate::server) fn with_commands(
        mut self,
        router: super::remote_commands::RemoteCommandRouter,
        shutdown: tokio::sync::mpsc::UnboundedSender<()>,
    ) -> Self {
        self.commands = Some(Arc::new(commands::Commands::new(router, shutdown)));
        self
    }

    /// Runs the convoy verbs through `router`, without serving the command route.
    pub(in crate::server) fn with_verb_commands(mut self, router: super::remote_commands::RemoteCommandRouter) -> Self {
        self.verb_commands = Some(router);
        self
    }

    pub(in crate::server) fn into_router(mut self) -> Router {
        let registry = self.registry.take().unwrap_or_else(|| {
            let router = self.commands.as_ref().map(|commands| commands.router().clone()).or_else(|| self.verb_commands.clone());
            let commands = self.daemon.as_ref().zip(router).map(|(daemon, router)| {
                Arc::new(verbs::commands::RoutedCommands { router, daemon: Arc::clone(daemon) })
                    as Arc<dyn flotilla_crew::verbs::ConvoyCommands>
            });
            crate::runtime::verb_registry(self.daemon.clone(), commands).expect("each native verb and subject table is registered once")
        });
        self.subjects = SubjectTables::new(registry.subjects());
        let verbs = self.verbs.take().unwrap_or_else(|| {
            let memory = self.daemon.as_ref().map(|daemon| daemon.memory_tables()).unwrap_or_default();
            let stores = Catalog::stores(
                self.reads.clone(),
                table_api::store(&self),
                memory,
                self.subjects.clone(),
                self.people(),
                self.incarnation.clone(),
            );
            let (subjects, undescribed) = verbs::subjects::StoredSubjects::new(stores);
            // A daemon's stores describe every registered subject table; one they cannot would
            // leave its verbs broken, so the daemon refuses to start. A router over bare stores
            // serves the subjects they hold.
            if !undescribed.is_empty() {
                let undescribed = undescribed.join("; ");
                assert!(self.daemon.is_none(), "subject tables the daemon cannot describe: {undescribed}");
                tracing::info!(%undescribed, "subject tables these stores do not hold");
            }
            let (homes, policy): (Arc<dyn verbs::Homes>, Arc<dyn verbs::Policy>) = match &self.daemon {
                Some(daemon) => (
                    Arc::new(verbs::commands::HomeCalls { daemon: Arc::clone(daemon) }),
                    Arc::new(verbs::crew::CrewPolicy { daemon: Arc::clone(daemon) }),
                ),
                None => (Arc::new(verbs::commands::NoHomes), Arc::new(verbs::AllowAll)),
            };
            Arc::new(verbs::serve(registry, Arc::new(subjects), policy, homes))
        });
        self.derived = vec![Arc::new(verbs.tables())];
        // A call to this home may carry a verb for it to run.
        self.verbs = Some(Arc::clone(&verbs));
        let daemon = self.daemon.clone();
        let state = Arc::new(self);
        if let Some(commands) = state.commands.as_ref().map(|commands| commands.router()).or(state.verb_commands.as_ref()) {
            // The router holds these commands.
            let served = Arc::downgrade(&state);
            commands.serves(Arc::new(move || served.upgrade().ok_or("the daemon is stopping")?.old_names()));
        }
        let router = Router::new()
            .route("/", get(root::handle))
            .route("/metrics", get(metrics::handle))
            .route(HELLO_PATH, get(hello))
            .route("/v1/memory", get(memory))
            .route("/v1/allocations", get(allocations))
            .route("/v1/allocations/recording", post(start_recording).delete(stop_recording))
            .route("/tables", get(table_api::list))
            .route("/tables/{table}", get(table_api::describe))
            .route("/tables/{table}/rows", get(table_api::rows))
            .route("/v1/conversations/{session}/events", get(conversations::events))
            .route(surface::PATH, get(surface::upgrade))
            .route("/verbs", get(verb_api::list).layer(Extension(Arc::clone(&verbs))))
            .route("/verbs/{name}", post(verb_api::invoke).layer(Extension(verbs)))
            .route(flotilla_protocol::SESSION_STREAM_PATH, post(session_api::open))
            .route(answer::PATH, get(answer::show).post(answer::answer))
            .route(flotilla_muster::EXCHANGE_PATH, post(people::exchange))
            .route(LOGIN_CODES_PATH, post(mint_login_code))
            .route(LOGIN_PATH, get(login))
            .route(LOGOUT_PATH, post(logout))
            .route(hooks::CLAUDE_CODE_HOOK_ROUTE, post(hooks::claude_code))
            .route(hooks::CODEX_HOOK_ROUTE, post(hooks::codex))
            .route("/v1/commands", axum::routing::any(commands_or_call))
            .route("/v1/commands/{id}", axum::routing::any(commands::handle))
            .route("/v1/status", axum::routing::any(commands::handle))
            .route("/v1/repos", axum::routing::any(commands::handle))
            .route("/v1/repos/refresh", axum::routing::any(commands::handle))
            .route("/v1/artifacts", axum::routing::any(commands::handle))
            .route("/v1/artifacts/content", axum::routing::any(commands::handle))
            .route("/v1/shutdown", axum::routing::any(commands::handle))
            .fallback(resource_api)
            .with_state(RouterState(state))
            .layer(middleware::from_fn_with_state(daemon, heard))
            .layer(middleware::from_fn(gives_back_only))
            .layer(middleware::from_fn(caller_from_listener))
            .layer(middleware::from_fn(as_operation));
        // Tests stand in for the kernel's peer evidence on the main socket.
        #[cfg(test)]
        let router = router.layer(middleware::from_fn(auth::inject_evidence));
        router
    }
}

/// `/v1/commands`: a call when the request accepts only a sequence, else the command records.
async fn commands_or_call(state: State<RouterState>, Extension(caller): Extension<CallerAuth>, request: Request) -> Response {
    if call::is_call(&request) {
        return call::handle(&state.0 .0, caller, request).await;
    }
    match rigging_http_wire::Encoding::negotiate(request.headers()) {
        Ok(encoding) => commands::handle(state, Extension(caller), encoding, request).await,
        Err(refused) => refused.respond(request.headers()),
    }
}

/// rigging-http-serve installs `Caller<CallerAuth>`; routes read the `CallerAuth` inside.
/// Every flotilla listener supplies `Caller::Custom`. An unmapped Unix peer grants no
/// application identity; it and a request with no caller reach routes anonymously.
async fn caller_from_listener(mut request: Request, next: Next) -> Response {
    if let Some(caller) = request.extensions_mut().remove::<Caller<CallerAuth>>() {
        let caller = match caller {
            Caller::Custom(caller) => caller,
            Caller::Unix(_) => CallerAuth::Anonymous,
            Caller::Bearer => CallerAuth::Bearer,
            Caller::Cookie => CallerAuth::Anonymous,
        };
        request.extensions_mut().insert(caller);
    } else if request.extensions().get::<CallerAuth>().is_none() {
        request.extensions_mut().insert(CallerAuth::Anonymous);
    }
    next.run(request).await
}

/// Notes what a caller of a verb or a table, which it names, says it speaks.
async fn heard(State(daemon): State<Option<Arc<InProcessDaemon>>>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let named = path == surface::PATH || matches!(path.split('/').nth(1), Some("verbs" | "tables"));
    if let Some((daemon, caller)) = daemon.filter(|_| named).zip(request.extensions().get::<CallerAuth>()) {
        let stated = request.headers().get(HEADER).and_then(|stated| stated.to_str().ok());
        if let Some((side, interface)) = caller.side(stated.is_some()) {
            daemon.side_said(side, stated.and_then(|stated| interface.stated_in(stated)));
        }
    }
    next.run(request).await
}

/// Refuses a caller this host can't name anything but giving its fleet's people back.
async fn gives_back_only(request: Request, next: Next) -> Response {
    let unnamed = matches!(request.extensions().get::<CallerAuth>(), Some(CallerAuth::GivingBack(_)));
    if unnamed && request.uri().path() != flotilla_muster::EXCHANGE_PATH {
        return auth::refusal(StatusCode::FORBIDDEN, crate::server::GIVES_BACK_ONLY);
    }
    next.run(request).await
}

/// Answers each request as an operation named by its method and route, its body included: the
/// connection asks for that after the response is returned.
async fn as_operation(request: Request, next: Next) -> Response {
    let route = request.extensions().get::<MatchedPath>().map_or("/apis", MatchedPath::as_str);
    let operation = flotilla_schema::reads::operation(&format!("{} {route}", request.method()));
    let response = next.run(request).instrument(operation.clone()).await;
    response.map(|body| Body::new(OperationBody { operation, body }))
}

/// A response's body, made within its request's operation.
struct OperationBody {
    operation: tracing::Span,
    body: Body,
}

impl hyper::body::Body for OperationBody {
    type Data = bytes::Bytes;
    type Error = axum::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        let Self { operation, body } = &mut *self;
        operation.in_scope(|| Pin::new(body).poll_frame(cx))
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}

/// What each of the daemon's operations has allocated.
async fn allocations(Extension(caller): Extension<CallerAuth>) -> Response {
    if let Some(refused) = caller.refusal_unless_authenticated() {
        return refused;
    }
    Json(flotilla_tracing::allocations::report()).into_response()
}

/// What each part of the daemon holds in memory now.
async fn memory(Extension(caller): Extension<CallerAuth>) -> Response {
    if let Some(refused) = caller.refusal_unless_authenticated() {
        return refused;
    }
    let heap = flotilla_heap::heap().map(|heap| flotilla_tracing::held::Heap { in_use_bytes: heap.in_use, free_bytes: heap.free });
    Json(flotilla_tracing::held::report(heap)).into_response()
}

/// Starts recording which code allocates: `every` is the mean bytes a thread allocates between two
/// samples.
async fn start_recording(
    State(router): State<RouterState>,
    Extension(caller): Extension<CallerAuth>,
    RawQuery(query): RawQuery,
) -> Response {
    if let Some(refused) = caller.refusal_unless_user() {
        return refused;
    }
    let query = query.unwrap_or_default();
    let every = url::form_urlencoded::parse(query.as_bytes()).find(|(name, _)| name == "every");
    let every = match every.map(|(_, value)| value.parse::<u64>()) {
        None => flotilla_tracing::pprof::EVERY,
        Some(Ok(every)) => every,
        Some(Err(_)) => return auth::refusal(StatusCode::BAD_REQUEST, "`every` is a number of bytes"),
    };
    match flotilla_tracing::pprof::start(every, nanos(router.0.logins.now())) {
        true => StatusCode::NO_CONTENT.into_response(),
        false => auth::refusal(StatusCode::CONFLICT, "allocations are being recorded already"),
    }
}

/// Ends the recording and answers with its profile, by address: the daemon holds no symbols.
async fn stop_recording(State(router): State<RouterState>, Extension(caller): Extension<CallerAuth>) -> Response {
    if let Some(refused) = caller.refusal_unless_user() {
        return refused;
    }
    let now = nanos(router.0.logins.now());
    let stopped = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
        flotilla_tracing::pprof::stop(now).map(|profile| profile.to_file())
    }))
    .await;
    match stopped {
        Ok(Some(Ok(file))) => ([(header::CONTENT_TYPE, "application/octet-stream")], file).into_response(),
        Ok(None) => auth::refusal(StatusCode::CONFLICT, "no allocations are being recorded"),
        Ok(Some(Err(error))) => auth::refusal(StatusCode::INTERNAL_SERVER_ERROR, &error.to_string()),
        Err(error) => auth::refusal(StatusCode::INTERNAL_SERVER_ERROR, &error.to_string()),
    }
}

fn nanos(at: chrono::DateTime<chrono::Utc>) -> i64 {
    at.timestamp_nanos_opt().unwrap_or_default()
}

/// The daemon's build identity and the version range of each interface it serves.
async fn hello(State(RouterState(state)): State<RouterState>, Extension(caller): Extension<CallerAuth>) -> Response {
    if let Some(refused) = caller.refusal_unless_authenticated() {
        return refused;
    }
    Json(serde_json::json!({
        "build_id": flotilla_daemon_api::build_info::build_id(),
        "versions": state.daemon.as_ref().map_or(Versions::BUILD, |daemon| daemon.versions()).by_name(),
    }))
    .into_response()
}

/// Mint a one-time login URL. Only the main Unix socket may: a browser session or a bearer
/// token must not be able to mint further sessions.
async fn mint_login_code(State(RouterState(state)): State<RouterState>, Extension(caller): Extension<CallerAuth>) -> Response {
    match caller {
        CallerAuth::Socket(_) => {}
        CallerAuth::Anonymous => return auth::unauthenticated(),
        _ => return auth::refusal(StatusCode::FORBIDDEN, "login codes are minted over the main Unix socket"),
    }
    let Some(origin) = state.tcp_origin.get() else {
        return auth::refusal(StatusCode::CONFLICT, "no HTTP listener is configured");
    };
    match state.logins.mint_code() {
        Ok(code) => (
            StatusCode::CREATED,
            Json(serde_json::json!({
                "url": format!("{origin}{LOGIN_PATH}?code={}", code.code),
                "expires_at": code.expires_at.to_rfc3339(),
            })),
        )
            .into_response(),
        Err(error) => auth::refusal(StatusCode::INTERNAL_SERVER_ERROR, &error),
    }
}

/// Exchange a login code for a session cookie, then send the browser to `/`. Socket callers
/// never hold cookies, so the exchange exists only on the TCP listener.
async fn login(
    State(RouterState(state)): State<RouterState>,
    Extension(caller): Extension<CallerAuth>,
    RawQuery(query): RawQuery,
) -> Response {
    if matches!(caller, CallerAuth::Socket(_) | CallerAuth::Environment { .. } | CallerAuth::Hook { .. }) {
        return auth::refusal(StatusCode::NOT_FOUND, "browser login is served on the HTTP listener");
    }
    let code =
        url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()).find(|(key, _)| key == "code").map(|(_, code)| code.into_owned());
    let Some(code) = code else {
        return auth::refusal(StatusCode::BAD_REQUEST, "login requires a code");
    };
    match state.logins.redeem(&code) {
        Ok(Some((_, token))) => {
            let mut response = Response::builder()
                .status(StatusCode::SEE_OTHER)
                .header(header::LOCATION, "/")
                .header(header::CACHE_CONTROL, "no-store")
                .header(header::REFERRER_POLICY, "no-referrer")
                .body(Body::empty())
                .expect("static login response");
            match HeaderValue::from_str(&login::session_cookie(&token)) {
                Ok(cookie) => response.headers_mut().insert(header::SET_COOKIE, cookie),
                Err(_) => return auth::refusal(StatusCode::INTERNAL_SERVER_ERROR, "invalid session cookie"),
            };
            response
        }
        Ok(None) => auth::refusal(StatusCode::UNAUTHORIZED, "login code is invalid, used or expired"),
        Err(error) => auth::refusal(StatusCode::INTERNAL_SERVER_ERROR, &error),
    }
}

/// End the caller's browser session and clear its cookie. Only a session can log out; the
/// TCP policy requires the listener's Origin on this cookie-authenticated POST.
async fn logout(State(RouterState(state)): State<RouterState>, Extension(caller): Extension<CallerAuth>) -> Response {
    let session = match caller {
        CallerAuth::Session(session) => session,
        CallerAuth::Anonymous => return auth::unauthenticated(),
        _ => return auth::refusal(StatusCode::BAD_REQUEST, "only a browser session can log out"),
    };
    state.logins.end(session);
    let mut response = StatusCode::NO_CONTENT.into_response();
    match HeaderValue::from_str(&login::cleared_session_cookie()) {
        Ok(cookie) => response.headers_mut().insert(header::SET_COOKIE, cookie),
        Err(_) => return auth::refusal(StatusCode::INTERNAL_SERVER_ERROR, "invalid session cookie"),
    };
    response
}

/// The replication routes, a round of this home's log and a point read of one of its records, are
/// the calls another host's flotillad makes of this one, and the main socket's; the rest of the
/// resource API is the user's.
async fn resource_api(
    State(RouterState(state)): State<RouterState>,
    Extension(caller): Extension<CallerAuth>,
    request: Request,
) -> Response {
    let path = request.uri().path();
    let replication = path == flotilla_engine_store::stream::PATH || path == flotilla_engine_store::stream::RECORD_PATH;
    if replication {
        if let Some(refused) = caller.refusal_unless_authenticated() {
            return refused;
        }
        if !matches!(caller, CallerAuth::Socket(_) | CallerAuth::Host(_)) {
            return auth::refusal(StatusCode::FORBIDDEN, "replication reads are made by another host's flotillad");
        }
        let stated = request.headers().get(HEADER).and_then(|value| value.to_str().ok());
        match Versions::BUILD.agree_header(Interface::Hosts, stated, "this host", "the replicating host") {
            Ok(version) => tracing::debug!(version, "agreed hosts version for replication"),
            Err(refusal) => return auth::refusal(StatusCode::CONFLICT, &refusal),
        }
        if let Some(refusal) = fleet_refusal(state.daemon.as_deref(), request.headers(), "the replicating host") {
            return auth::refusal(StatusCode::FORBIDDEN, &refusal);
        }
    } else if let Some(refused) = caller.refusal_unless_user() {
        return refused;
    }
    if path == flotilla_engine_store::stream::PATH {
        if request.method() != axum::http::Method::GET {
            return auth::refusal(StatusCode::METHOD_NOT_ALLOWED, "resource API is read-only");
        }
        let Some(daemon) = &state.daemon else {
            return auth::refusal(StatusCode::SERVICE_UNAVAILABLE, "decided store unavailable");
        };
        let query = request.uri().query().unwrap_or_default();
        let after =
            match url::form_urlencoded::parse(query.as_bytes()).find(|(key, _)| key == "after").map(|(_, after)| after.parse::<u64>()) {
                None => None,
                Some(Ok(after)) => Some(after),
                Some(Err(_)) => return auth::refusal(StatusCode::BAD_REQUEST, "after is a home sequence"),
            };
        return match daemon.open_change_stream(after) {
            Ok(round) => {
                let body = Body::from_stream(super::change_stream::body(round));
                ([(super::change_stream::RUN_HEADER, state.incarnation.clone())], streaming(super::change_stream::CONTENT_TYPE, body))
                    .into_response()
            }
            Err(error) => {
                let mut busy = auth::refusal(StatusCode::SERVICE_UNAVAILABLE, &error);
                busy.headers_mut().insert(
                    axum::http::header::RETRY_AFTER,
                    axum::http::HeaderValue::from(flotilla_core::in_process::CHANGE_STREAM_HOLD.as_secs()),
                );
                busy
            }
        };
    }
    let target = request.uri().path_and_query().map_or_else(|| request.uri().path().to_owned(), |target| target.as_str().to_owned());
    let reply = resource_api::respond(request.method().as_str(), &target, &state.reads, state.daemon.as_ref()).await;
    render(reply).await
}

/// Why a host's request, stating its fleet in `headers`, is refused here: it names another fleet
/// than this host's (#4980). Hosts of different fleets do not federate, even where their Tenders
/// trust each other. A host that has no fleet named refuses none for it.
pub(in crate::server) fn fleet_refusal(daemon: Option<&InProcessDaemon>, headers: &axum::http::HeaderMap, caller: &str) -> Option<String> {
    let own = daemon?.fleet_name()?;
    // Shim `fleetless-host-request`: a build before #4980 states no fleet, and is admitted as
    // before.
    let stated = headers.get(flotilla_protocol::result_set::FLEET_HEADER)?;
    let stated = stated.to_str().unwrap_or("(unreadable)");
    if stated == own {
        return None;
    }
    tracing::warn!(fleet = %stated, own = %own, "refusing a host of another fleet");
    Some(format!("this host is of fleet `{own}`, and {caller} names fleet `{stated}`: hosts of different fleets do not federate"))
}

async fn render(reply: Reply) -> Response {
    match reply {
        Reply::Json { status, body } => {
            (StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), Json(body)).into_response()
        }
        Reply::Watch(watch) => {
            let initial = futures::stream::iter(watch.initial.into_iter().map(Ok::<_, String>));
            let lines = initial.chain(watch.stream.map(|event| event.map_err(|error| error.to_string()))).map(|event| {
                event.and_then(|event| resource_api::watch_line(&event)).map(bytes::Bytes::from).map_err(std::io::Error::other)
            });
            streaming("application/json", Body::from_stream(lines))
        }
        Reply::Record { service, kind, name, now } => match super::change_stream::query_record(service, &kind, &name, now).await {
            Ok(bytes) => ([(header::CONTENT_TYPE, super::change_stream::CONTENT_TYPE)], bytes).into_response(),
            Err(error) => auth::refusal(StatusCode::INTERNAL_SERVER_ERROR, &error),
        },
    }
}

/// A router refusing every request with 403 and `reason`, closing the connection after it.
pub(in crate::server) fn refusing(reason: String) -> Router {
    Router::new().fallback(move || {
        let mut refused = auth::refusal(StatusCode::FORBIDDEN, &reason);
        refused.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
        std::future::ready(refused)
    })
}

fn streaming(content_type: &'static str, body: Body) -> Response {
    ([(header::CONTENT_TYPE, content_type)], body).into_response()
}

/// Test-only: serve a sniffed main-socket connection with the router over `reads` (and the
/// daemon when given), exactly as the front door does, so resource API client tests drive
/// the router through the real Unix-socket path.
#[cfg(test)]
pub(in crate::server) async fn serve_test_connection(
    stream: tokio::net::UnixStream,
    first_byte: u8,
    reads: flotilla_read_surface::ResourceReads,
    daemon: Option<Arc<InProcessDaemon>>,
) -> std::io::Result<()> {
    let logins = Arc::new(LoginStore::new(Arc::new(flotilla_resources::SystemClock)));
    let router = match daemon {
        Some(daemon) => HttpRouter::for_daemon(daemon, logins, ListenerOrigin::default()),
        None => HttpRouter::builder().reads(reads).logins(logins).build(),
    }
    .into_router();
    serve_sniffed(stream, first_byte, router, |peer| CallerAuth::Socket(Some(peer)), std::future::pending()).await
}
