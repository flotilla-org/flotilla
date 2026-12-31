mod caller;
pub mod change_stream;
mod client_connection;
mod environment_connection;
pub mod environment_sockets;
mod http;
pub mod remote_commands;
mod request_dispatch;
mod tables;
mod tender_callers;
mod verbs;

pub use http::{HookEndpoint, HookLaunch};
pub use tender_callers::{main_socket_caller, CallerPerson, MainSocketCaller};

use std::{
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use flotilla_agent::SharedAgentStateStore;
use flotilla_config::{ConfigStore, DaemonConfig};
use flotilla_core::in_process::{decided, InProcessDaemon};
use flotilla_discovery::DiscoveryRuntime;
use flotilla_protocol::{
    versions::{Interface, VersionRange},
    ConnectionRole, EnvironmentId, HostName, Message, NodeId,
};
use flotilla_schema::reads::operation;
use flotilla_store::load_metrics::{attributed, caller as reads_caller};
use flotilla_transport::message::{unix_message_session_with_prefix, MessageSession};
use rigging_process::atomic_write::{write_atomic, Durability};
use tokio::{
    net::UnixListener,
    sync::{mpsc, watch, Notify},
    task::JoinSet,
};
use tokio_util::task::TaskTracker;
use tracing::{debug, error, info, warn, Instrument};

pub use self::remote_commands::RemoteCommandRouter;
use self::{client_connection::ClientConnection, environment_sockets::EnvironmentSocketRegistry};
use crate::{
    startup::{phase, result_phase},
    DAEMON_SOCKET_DISCOVERY_RELATIVE_PATH,
};

const CONNECTION_PREFACE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long HTTP connections may finish once shutdown begins. Watch and change-stream
/// responses never end on their own, so they are cut at this deadline.
const HTTP_DRAIN_DEADLINE: Duration = Duration::from_secs(2);
const HELLO_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const ACCEPT_ERROR_INITIAL_BACKOFF: Duration = Duration::from_millis(100);
const ACCEPT_ERROR_MAX_BACKOFF: Duration = Duration::from_secs(5);

struct BoundSocketGuard {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl BoundSocketGuard {
    fn new(path: PathBuf) -> Result<Self, String> {
        let metadata =
            std::fs::symlink_metadata(&path).map_err(|error| format!("failed to identify bound socket {}: {error}", path.display()))?;
        Ok(Self { path, device: metadata.dev(), inode: metadata.ino() })
    }
}

impl Drop for BoundSocketGuard {
    fn drop(&mut self) {
        let still_owned = std::fs::symlink_metadata(&self.path)
            .map(|metadata| metadata.dev() == self.device && metadata.ino() == self.inode)
            .unwrap_or(false);
        if still_owned {
            if let Err(error) = std::fs::remove_file(&self.path) {
                warn!(path = %self.path.display(), %error, "failed to remove owned socket file on shutdown");
            }
        } else {
            warn!(path = %self.path.display(), "daemon socket path no longer names this server's socket; leaving it untouched");
        }
    }
}

#[derive(Debug)]
struct AcceptErrorBackoff {
    next: Duration,
}

impl Default for AcceptErrorBackoff {
    fn default() -> Self {
        Self { next: ACCEPT_ERROR_INITIAL_BACKOFF }
    }
}

impl AcceptErrorBackoff {
    fn reset(&mut self) {
        self.next = ACCEPT_ERROR_INITIAL_BACKOFF;
    }

    fn next_delay(&mut self) -> Duration {
        let delay = self.next;
        self.next = self.next.saturating_mul(2).min(ACCEPT_ERROR_MAX_BACKOFF);
        delay
    }
}

pub fn build_remote_command_router(daemon: &Arc<InProcessDaemon>) -> RemoteCommandRouter {
    RemoteCommandRouter::new(Arc::clone(daemon))
}

/// A declared loopback HTTP listen address, resolved and checked at startup (ADR 0065).
pub struct HttpListenAddress(http::ListenAddress);

impl HttpListenAddress {
    /// Resolve `host:port` without blocking, refusing unless every address is loopback.
    pub async fn resolve(spec: &str) -> Result<Self, String> {
        http::ListenAddress::resolve(spec).await.map(Self)
    }
}

/// Resolves once the daemon begins shutting down (or its shutdown sender is gone).
async fn shutdown_signal(mut shutdown: watch::Receiver<bool>) {
    let _ = shutdown.wait_for(|stopping| *stopping).await;
}

/// Serve one HTTP connection or listener until it ends, or until shutdown plus
/// [`HTTP_DRAIN_DEADLINE`]: rigging drains in-flight requests, and this bounds the drain.
async fn serve_until_drained(serving: impl std::future::Future<Output = std::io::Result<()>>, shutdown: watch::Receiver<bool>, what: &str) {
    tokio::select! {
        result = serving => if let Err(error) = result {
            warn!(%error, "{what} HTTP serving failed");
        },
        () = async {
            shutdown_signal(shutdown).await;
            tokio::time::sleep(HTTP_DRAIN_DEADLINE).await;
        } => {}
    }
}

/// The daemon server that listens on a Unix socket and dispatches requests
/// to an `InProcessDaemon`.
#[derive(bon::Builder)]
#[builder(builder_type(vis = "pub(in crate::server)"))]
pub struct DaemonServer {
    daemon: Arc<InProcessDaemon>,
    socket_path: PathBuf,
    socket_discovery_path: PathBuf,
    idle_timeout: Duration,
    client_count: Arc<AtomicUsize>,
    client_notify: Arc<Notify>,
    shutdown_request_tx: mpsc::UnboundedSender<()>,
    shutdown_request_rx: Option<mpsc::UnboundedReceiver<()>>,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
    startup_ready: watch::Sender<bool>,
    remote_command_router: RemoteCommandRouter,
    agent_state_store: SharedAgentStateStore,
    /// Registry of per-environment sockets, populated by provisioning/adoption
    /// and retired by teardown through EnvironmentSocketService.
    pub environment_sockets: Arc<tokio::sync::Mutex<EnvironmentSocketRegistry>>,
    environment_serving: TaskTracker,
    /// The one HTTP router (ADR 0065), served on the main socket, environment sockets and
    /// the optional loopback TCP listener.
    http_router: axum::Router,
    load_metrics: Arc<http::metrics::LoadMetrics>,
    logins: Arc<http::LoginStore>,
    tcp_origin: http::ListenerOrigin,
    hook_endpoint: http::HookEndpoint,
    http_listen: Option<http::ListenAddress>,
    /// Where the TCP listener's token file lives.
    state_dir: PathBuf,
    /// This account's Tender runtime directory, or why there is none: Tender names the callers
    /// that reach the main socket through this host's front door.
    tender_runtime: Arc<Result<PathBuf, String>>,
}

struct ClientActivityLease {
    count: Arc<AtomicUsize>,
    notify: Arc<Notify>,
}

impl ClientActivityLease {
    fn acquire(count: Arc<AtomicUsize>, notify: Arc<Notify>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        notify.notify_one();
        Self { count, notify }
    }
}

impl Drop for ClientActivityLease {
    fn drop(&mut self) {
        self.count.fetch_sub(1, Ordering::SeqCst);
        self.notify.notify_one();
    }
}

/// What every connection to an environment socket is served with: the framed crew transport
/// and the HTTP router, with the same caller rules, client-activity lease and shutdown. The
/// daemon server owns one; a harness that composes a daemon without its main socket builds one
/// for the environment sockets alone.
#[derive(Clone)]
pub struct EnvironmentFrontDoor {
    daemon: Arc<InProcessDaemon>,
    router: RemoteCommandRouter,
    http_router: axum::Router,
    client_count: Arc<AtomicUsize>,
    client_notify: Arc<Notify>,
    shutdown: watch::Receiver<bool>,
    sockets: Arc<tokio::sync::Mutex<EnvironmentSocketRegistry>>,
    /// The sockets' accept loops, each of which ends once it has answered what reached it.
    serving: TaskTracker,
    directory: flotilla_protocol::DaemonHostPath,
}

impl EnvironmentFrontDoor {
    /// A front door for `daemon` alone, whose sockets live under `directory`: its HTTP router
    /// serves the hook routes with `hooks`.
    pub fn for_daemon(
        daemon: &Arc<InProcessDaemon>,
        hooks: HookEndpoint,
        directory: flotilla_protocol::DaemonHostPath,
        shutdown: watch::Receiver<bool>,
    ) -> Self {
        let router = build_remote_command_router(daemon);
        let logins = Arc::new(http::LoginStore::new(daemon.clock_for_scenarios()));
        // Its crews call verbs as themselves (#4967), run through the daemon's command routing.
        let http_router = http::HttpRouter::for_daemon(Arc::clone(daemon), logins, http::ListenerOrigin::default())
            .with_hooks(hooks)
            .with_verb_commands(router.clone())
            .into_router();
        Self {
            daemon: Arc::clone(daemon),
            router,
            http_router,
            client_count: Arc::new(AtomicUsize::new(0)),
            client_notify: Arc::new(Notify::new()),
            shutdown,
            sockets: Arc::new(tokio::sync::Mutex::new(EnvironmentSocketRegistry::new())),
            serving: TaskTracker::new(),
            directory,
        }
    }

    pub fn install_blob_store(&self, store: Arc<crate::blobs::TieredBlobStore>) -> Result<(), String> {
        self.router.install_blob_store(store)
    }

    /// What reads made while serving an environment socket's connection count for: the crew
    /// transport's identity checks and requests, and hook posts' caller resolution.
    const ENVIRONMENT_CONNECTIONS: &str = "environment connections";

    pub fn socket_service(&self) -> environment_sockets::EnvironmentSocketService {
        let front_door = self.clone();
        environment_sockets::EnvironmentSocketService::new(
            self.sockets.clone(),
            self.directory.clone(),
            move |listener, environment, reach| {
                let front_door = front_door.clone();
                let mut shutdown = front_door.shutdown.clone();
                front_door.serving.clone().spawn(async move {
                    let mut connections = JoinSet::new();
                    let serve = |stream| {
                        let serving = front_door.clone().serve(stream, environment.clone(), reach);
                        attributed(reads_caller(Self::ENVIRONMENT_CONNECTIONS), serving)
                    };
                    let stopping = loop {
                        tokio::select! {
                            result = listener.accept() => match result {
                                Ok((stream, _)) => { connections.spawn(serve(stream)); }
                                Err(error) => { warn!(%error, "environment socket accept failed"); return; }
                            },
                            stopping = shutdown.wait_for(|stopping| *stopping) => break stopping.is_ok(),
                            _ = connections.join_next(), if !connections.is_empty() => {},
                        }
                    };
                    // A server that went without saying so answers nothing more.
                    if !stopping {
                        return;
                    }
                    // A crew whose hook or verb had reached the daemon is answered, as on the main
                    // socket: dropping the connections would cut it off.
                    match accepted_already(listener) {
                        Ok(streams) => streams.into_iter().for_each(|stream| {
                            connections.spawn(serve(stream));
                        }),
                        Err(error) => warn!(%error, "environment socket's waiting connections were not taken"),
                    }
                    let drained = async { while connections.join_next().await.is_some() {} };
                    if tokio::time::timeout(HTTP_DRAIN_DEADLINE, drained).await.is_err() {
                        debug!("environment socket connections cut at the drain deadline");
                    }
                })
            },
        )
    }

    /// Resolves once every environment socket has answered what had reached it when shutdown
    /// began, within [`HTTP_DRAIN_DEADLINE`]. Before shutdown begins it does not resolve while a
    /// socket is served.
    pub async fn drained(&self) {
        self.serving.close();
        self.serving.wait().await;
    }

    /// Serve one connection to `environment`'s socket: HTTP when its first byte starts a
    /// request line, otherwise the framed crew transport.
    async fn serve(self, mut stream: tokio::net::UnixStream, environment: EnvironmentId, reach: environment_sockets::SocketReach) {
        let Self { daemon, router, http_router, client_count, client_notify, shutdown, .. } = self;
        let _lease = ClientActivityLease::acquire(client_count, client_notify);
        let peer = caller::reach_evidence(reach, caller::socket_peer_credential(&stream));
        let Some(first_byte) = read_preface(&mut stream).await else { return };
        if http::is_http_preface(first_byte) {
            // The socket binds the caller to its environment, as the framed protocol does.
            let caller =
                move |kernel_peer| http::CallerAuth::Environment { environment, peer: caller::reach_evidence(reach, Some(kernel_peer)) };
            let serving = http::serve_sniffed(stream, first_byte, http_router, caller, shutdown_signal(shutdown));
            if let Err(error) = serving.await {
                warn!(%error, "environment socket HTTP serving failed");
            }
            return;
        }
        let claims = match tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || caller::claims_from_peer(peer))).await {
            Ok(claims) => Some(claims),
            Err(error) => {
                warn!(%error, "environment peer evidence unavailable");
                return;
            }
        };
        let session = unix_message_session_with_prefix(stream, vec![first_byte]);
        environment_connection::serve(session, daemon, router, environment, claims).await;
    }
}

impl DaemonServer {
    /// The environment sockets' front door, sharing this server's routers, client count and shutdown.
    pub fn environment_front_door(&self) -> EnvironmentFrontDoor {
        EnvironmentFrontDoor {
            daemon: self.daemon.clone(),
            router: self.remote_command_router.clone(),
            http_router: self.http_router.clone(),
            client_count: self.client_count.clone(),
            client_notify: self.client_notify.clone(),
            shutdown: self.shutdown_rx.clone(),
            sockets: self.environment_sockets.clone(),
            serving: self.environment_serving.clone(),
            directory: flotilla_protocol::DaemonHostPath::new(self.socket_path.with_extension("env")),
        }
    }

    pub fn environment_socket_service(&self) -> environment_sockets::EnvironmentSocketService {
        self.environment_front_door().socket_service()
    }

    /// Attach the runtime registry before serving; controller families are absent until installed.
    /// Installing a second registry is a composition error, diagnosed in debug builds.
    /// Where following other homes' logs is counted, for the runtime that follows them.
    pub fn replication_metrics(&self) -> Arc<flotilla_store::load_metrics::ReplicationLoadMetrics> {
        Arc::clone(&self.load_metrics.replication)
    }

    pub fn install_controller_metrics(&self, metrics: Arc<flotilla_store::load_metrics::ControllerMetricsRegistry>) {
        let installed = self.load_metrics.controllers.set(metrics).is_ok();
        debug_assert!(installed, "controller metrics registry already installed");
    }

    pub fn install_blob_store(&self, store: Arc<crate::blobs::TieredBlobStore>) -> Result<(), String> {
        self.remote_command_router.install_blob_store(store)
    }
    /// Create a new daemon server.
    ///
    /// `repo_paths` — initial repos to track.
    /// `config` — daemon configuration store, used for the hostname.
    /// `discovery` — discovery runtime used to initialize tracked repos.
    /// `socket_path` — path to the Unix domain socket.
    /// `idle_timeout` — how long to wait after the last active connection disconnects before shutting down.
    pub async fn new(
        repo_paths: Vec<PathBuf>,
        config: Arc<ConfigStore>,
        discovery: DiscoveryRuntime,
        socket_path: PathBuf,
        idle_timeout: Duration,
    ) -> Result<Self, String> {
        let socket_discovery_path = config.base_path().as_path().join(DAEMON_SOCKET_DISCOVERY_RELATIVE_PATH);
        Self::new_with_socket_discovery_path(repo_paths, config, discovery, socket_path, socket_discovery_path, idle_timeout).await
    }

    pub async fn new_with_socket_discovery_path(
        repo_paths: Vec<PathBuf>,
        config: Arc<ConfigStore>,
        discovery: DiscoveryRuntime,
        socket_path: PathBuf,
        socket_discovery_path: PathBuf,
        idle_timeout: Duration,
    ) -> Result<Self, String> {
        result_phase(
            "initialize_server",
            Self::initialize_with_socket_discovery_path(repo_paths, config, discovery, socket_path, socket_discovery_path, idle_timeout),
        )
        .await
    }

    async fn initialize_with_socket_discovery_path(
        repo_paths: Vec<PathBuf>,
        config: Arc<ConfigStore>,
        discovery: DiscoveryRuntime,
        socket_path: PathBuf,
        socket_discovery_path: PathBuf,
        idle_timeout: Duration,
    ) -> Result<Self, String> {
        let daemon_config = config.load_daemon_config()?;
        let host_name = daemon_config.host_name.clone().map(HostName::new).unwrap_or_else(HostName::local);
        let engine = crate::runtime::engine_opener(&config);
        let daemon = phase(
            "initialize_in_process_daemon",
            InProcessDaemon::new_composed(
                repo_paths,
                Arc::clone(&config),
                discovery,
                host_name.clone(),
                Arc::new(flotilla_resources::SystemClock),
                engine,
            ),
        )
        .await?;
        Self::over(daemon, &config, &daemon_config, socket_path, socket_discovery_path, idle_timeout)
    }

    /// Serves the store in `state_dir` as `home`'s, by a daemon that only loads: see
    /// [`InProcessDaemon::load`].
    pub(crate) async fn loading(
        state_dir: &Path,
        home: NodeId,
        config: Arc<ConfigStore>,
        discovery: DiscoveryRuntime,
        socket_path: PathBuf,
        socket_discovery_path: PathBuf,
        idle_timeout: Duration,
    ) -> Result<Self, String> {
        let daemon_config = config.load_daemon_config()?;
        let (clock, engine) = (Arc::new(flotilla_resources::SystemClock), decided::loader(state_dir));
        let daemon = InProcessDaemon::load(Arc::clone(&config), discovery, HostName::local(), clock, engine, home).await?;
        Self::over(daemon, &config, &daemon_config, socket_path, socket_discovery_path, idle_timeout)
    }

    /// A server of `daemon`.
    fn over(
        daemon: Arc<InProcessDaemon>,
        config: &ConfigStore,
        daemon_config: &DaemonConfig,
        socket_path: PathBuf,
        socket_discovery_path: PathBuf,
        idle_timeout: Duration,
    ) -> Result<Self, String> {
        let load_metrics = Arc::new(http::metrics::LoadMetrics::default());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (shutdown_request_tx, shutdown_request_rx) = mpsc::unbounded_channel();

        let agent_state_store = Arc::clone(daemon.agent_state_store());
        let remote_command_router = build_remote_command_router(&daemon);
        let logins = Arc::new(http::LoginStore::new(daemon.clock_for_scenarios()));
        let tcp_origin = http::ListenerOrigin::default();
        let state_dir = config.state_dir().as_path().to_path_buf();
        let hook_endpoint = http::HookEndpoint::load(&state_dir)?;
        let http_router = http::HttpRouter::for_daemon(Arc::clone(&daemon), Arc::clone(&logins), tcp_origin.clone())
            .with_hooks(hook_endpoint.clone())
            .with_link_prefix(daemon_config.web.link_prefix.clone())
            .with_load_metrics(Arc::clone(&load_metrics), daemon_config.http.metrics)
            .with_commands(remote_command_router.clone(), shutdown_request_tx.clone())
            .into_router();
        Ok(Self {
            daemon,
            load_metrics,
            socket_path,
            socket_discovery_path,
            idle_timeout,
            client_count: Arc::new(AtomicUsize::new(0)),
            client_notify: Arc::new(Notify::new()),
            shutdown_request_tx,
            shutdown_request_rx: Some(shutdown_request_rx),
            shutdown_tx,
            shutdown_rx,
            startup_ready: watch::channel(false).0,
            remote_command_router,
            agent_state_store,
            environment_sockets: Arc::new(tokio::sync::Mutex::new(EnvironmentSocketRegistry::new())),
            environment_serving: TaskTracker::new(),
            http_router,
            logins,
            tcp_origin,
            hook_endpoint,
            http_listen: None,
            state_dir,
            tender_runtime: Arc::new(Err("this daemon runs without Tender".to_owned())),
        })
    }

    /// Declare the loopback TCP listener `run` binds. Listeners come only from startup
    /// configuration; nothing opens one at runtime (ADR 0065).
    pub fn with_http_listener(mut self, address: HttpListenAddress) -> Self {
        self.http_listen = Some(address.0);
        self
    }

    /// The Tender runtime directory of the account the daemon runs as, which names the callers
    /// arriving through its front door, or why it has none.
    pub fn with_tender_runtime(mut self, runtime: Result<PathBuf, String>) -> Self {
        self.tender_runtime = Arc::new(runtime);
        self
    }

    /// The hook endpoint crew launches deliver Claude Code hooks to: through a vessel's
    /// agent forward, or, for host-direct crews, the loopback TCP listener once it binds.
    pub fn hook_endpoint(&self) -> http::HookEndpoint {
        self.hook_endpoint.clone()
    }

    /// Signals only after binding, publishing discovery, and preparing acceptance.
    /// A closed channel with no readiness means the server failed to start.
    pub fn startup_ready(&self) -> watch::Receiver<bool> {
        self.startup_ready.subscribe()
    }

    pub fn daemon(&self) -> Arc<InProcessDaemon> {
        Arc::clone(&self.daemon)
    }

    /// Run the server, accepting connections until idle timeout or shutdown signal.
    pub async fn run(mut self) -> Result<(), String> {
        // Clean up stale socket file before binding
        if self.socket_path.exists() {
            std::fs::remove_file(&self.socket_path).map_err(|e| format!("failed to remove stale socket: {e}"))?;
        }

        // Ensure parent directory exists
        if let Some(parent) = self.socket_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("failed to create socket directory: {e}"))?;
        }

        let listener = UnixListener::bind(&self.socket_path).map_err(|e| format!("failed to bind socket: {e}"))?;
        let _socket_guard = BoundSocketGuard::new(self.socket_path.clone())?;
        // The resource API and image archives share the local administrative
        // trust boundary. Only this daemon's Unix user may access the socket.
        std::fs::set_permissions(&self.socket_path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("failed to protect daemon socket: {error}"))?;

        // A declared TCP listener that cannot bind refuses startup, before discovery
        // advertises this daemon.
        let tcp_listener = match &self.http_listen {
            Some(listen) => {
                let key = self.hook_endpoint.key().cloned().ok_or("hook key was not loaded")?;
                let listener = http::TcpListener::bind(listen, &self.state_dir, Arc::clone(&self.logins), key).await?;
                self.tcp_origin.set(listener.origin().to_owned());
                self.hook_endpoint.publish(&listener);
                Some(listener)
            }
            None => None,
        };

        publish_socket_path(&self.socket_discovery_path, &self.socket_path)?;

        info!(path = %self.socket_path.display(), "daemon listening");
        let tcp_serving = tcp_listener.map(|listener| {
            if let Ok(address) = listener.local_addr() {
                info!(%address, origin = listener.origin(), "daemon HTTP listening");
            }
            let count = self.client_count.clone();
            let notify = self.client_notify.clone();
            // TCP clients use short requests as well as persistent connections. Count
            // admitted requests and restart the idle interval when each one finishes;
            // a browser session alone must not keep an unused daemon alive forever.
            let router = self.http_router.clone().layer(axum::middleware::from_fn(move |request, next: axum::middleware::Next| {
                let count = count.clone();
                let notify = notify.clone();
                async move {
                    let _lease = ClientActivityLease::acquire(count, notify);
                    next.run(request).await
                }
            }));
            let shutdown = self.shutdown_rx.clone();
            tokio::spawn(async move {
                let serving = listener.serve(router, shutdown_signal(shutdown.clone()));
                serve_until_drained(serving, shutdown, "TCP").await;
            })
        });

        let environment_front_door = self.environment_front_door();

        // Tell the InProcessDaemon where the socket is so terminal sessions
        // can get FLOTILLA_DAEMON_SOCKET injected.
        self.daemon.set_daemon_socket_path(self.socket_path.clone()).await;

        let daemon = self.daemon;
        let client_count = self.client_count;
        let shutdown_tx = self.shutdown_tx;
        let mut shutdown_rx = self.shutdown_rx;
        let shutdown_request_tx = self.shutdown_request_tx;
        let mut shutdown_request_rx = self.shutdown_request_rx.take().expect("shutdown request receiver available once");
        let idle_timeout = self.idle_timeout;
        let client_notify = self.client_notify;
        let agent_state_store = self.agent_state_store;
        let remote_command_router = self.remote_command_router;
        let http_router = self.http_router;
        let tender_runtime = self.tender_runtime;

        let idle_client_count = Arc::clone(&client_count);
        let idle_shutdown_request_tx = shutdown_request_tx.clone();
        let idle_notify = Arc::clone(&client_notify);
        tokio::spawn(async move {
            loop {
                while idle_client_count.load(Ordering::SeqCst) != 0 {
                    idle_notify.notified().await;
                }
                info!(timeout_secs = idle_timeout.as_secs(), "no active connections, waiting before shutdown");
                tokio::select! {
                    () = tokio::time::sleep(idle_timeout) => {
                        if idle_client_count.load(Ordering::SeqCst) == 0 {
                            info!("idle timeout reached, shutting down");
                            let _ = idle_shutdown_request_tx.send(());
                            return;
                        }
                    }
                    () = idle_notify.notified() => {}
                }
            }
        });

        // SIGTERM handler
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("failed to register SIGTERM handler");

        // Accept loop
        let mut accept_error_backoff = AcceptErrorBackoff::default();
        let mut accept_retry_at = None;
        let mut connection_tasks = JoinSet::new();
        self.startup_ready.send_replace(true);
        loop {
            tokio::select! {
                accept_result = next_connection_event(async {
                    if accept_retry_at.is_none() {
                        listener.accept().await
                    } else {
                        std::future::pending().await
                    }
                }, &mut connection_tasks) => {
                    let Some(accept_result) = accept_result else { continue };
                    match accept_result {
                        Ok((stream, _addr)) => {
                            accept_error_backoff.reset();
                            let daemon = Arc::clone(&daemon);
                            let client_count = Arc::clone(&client_count);
                            let client_notify = Arc::clone(&client_notify);
                            let shutdown_rx = shutdown_rx.clone();
                            let remote_command_router = remote_command_router.clone();
                            let agent_state_store = Arc::clone(&agent_state_store);
                            let http_router = http_router.clone();
                            let tender_runtime = Arc::clone(&tender_runtime);

                            let shutdown_request_tx = shutdown_request_tx.clone();
                            let connection = async move {
                                let members = crate::fleet_members::FleetMembers::new(Arc::clone(&daemon));
                                let tender_caller = match main_socket_caller(&stream, &tender_runtime, &members).await {
                                    Ok(tender_caller) => tender_caller,
                                    Err(reason) => return refuse_main_socket(stream, reason).await,
                                };
                                // Every span of a Tender caller's connection names who it is.
                                tender_caller.clone().serving(handle_client_with_caller(
                                    stream,
                                    http_router,
                                    daemon,
                                    shutdown_request_tx,
                                    shutdown_rx,
                                    remote_command_router,
                                    client_count,
                                    client_notify,
                                    agent_state_store,
                                    None,
                                    tender_caller,
                                ))
                                .await;
                            };
                            connection_tasks.spawn(connection.instrument(operation("client connection")));
                        }
                        Err(e) => {
                            let delay = accept_error_backoff.next_delay();
                            error!(
                                err = %e,
                                delay_ms = delay.as_millis() as u64,
                                fd_exhausted = e.raw_os_error().is_some_and(|code| code == libc::EMFILE || code == libc::ENFILE),
                                "failed to accept connection; backing off"
                            );
                            accept_retry_at = Some(tokio::time::Instant::now() + delay);
                        }
                    }
                }
                () = async {
                    match accept_retry_at {
                        Some(retry_at) => tokio::time::sleep_until(retry_at).await,
                        None => std::future::pending().await,
                    }
                } => {
                    accept_retry_at = None;
                }
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        info!("shutdown signal received");
                        break;
                    }
                }
                Some(()) = shutdown_request_rx.recv() => {
                    info!("graceful shutdown request received");
                    break;
                }
                _ = tokio::signal::ctrl_c() => {
                    info!("received SIGINT — shutting down");
                    break;
                }
                _ = sigterm.recv() => {
                    info!("received SIGTERM — shutting down");
                    break;
                }
            }
        }

        // SIGINT/SIGTERM enter the common path without having touched the
        // channel. Broadcasting here closes client, handshake, and HTTP
        // connection handlers after any request they are currently serving.
        let _ = shutdown_tx.send(true);
        while let Some(result) = connection_tasks.join_next().await {
            if let Err(error) = result {
                warn!(%error, "daemon connection task failed while draining");
            }
        }
        if let Some(serving) = tcp_serving {
            if let Err(error) = serving.await {
                warn!(%error, "daemon HTTP listener task failed while draining");
            }
        }

        environment_front_door.drained().await;

        info!("daemon server stopped");
        Ok(())
    }
}

/// The connections already made to `listener` that it has not accepted, which closing it would reset.
fn accepted_already(listener: UnixListener) -> std::io::Result<Vec<tokio::net::UnixStream>> {
    // Asked of the system: Tokio learns of a new connection only when its driver next runs.
    let listener = listener.into_std()?;
    let mut streams = Vec::new();
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(true)?;
                streams.push(tokio::net::UnixStream::from_std(stream)?);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(streams),
            Err(error) => return Err(error),
        }
    }
}

/// Read a connection's first byte, which chooses HTTP or the framed protocol. A peer that
/// sends nothing within [`CONNECTION_PREFACE_TIMEOUT`] is dropped.
async fn read_preface(stream: &mut tokio::net::UnixStream) -> Option<u8> {
    // Accepting the connection was traffic, as reading its first byte is.
    flotilla_transport::traffic::moved();
    let mut stream = flotilla_transport::traffic::Tracked::new(stream);
    let mut first_byte = [0_u8; 1];
    match tokio::time::timeout(CONNECTION_PREFACE_TIMEOUT, tokio::io::AsyncReadExt::read_exact(&mut stream, &mut first_byte)).await {
        Err(_) => {
            warn!(timeout_secs = CONNECTION_PREFACE_TIMEOUT.as_secs(), "connection timed out before sending a preface");
            None
        }
        Ok(Ok(_)) => Some(first_byte[0]),
        // A peer that connects and closes without a byte (a liveness probe) is not a fault.
        Ok(Err(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
            debug!("connection closed before sending a preface");
            None
        }
        Ok(Err(error)) => {
            warn!(%error, "failed to read connection preface");
            None
        }
    }
}

/// Wait for an accept or a completed connection, including during accept backoff.
/// Returning `None` lets the accept loop continue after releasing a task allocation.
async fn next_connection_event<T>(accept: impl std::future::Future<Output = T>, connection_tasks: &mut JoinSet<()>) -> Option<T> {
    tokio::select! {
        result = accept => Some(result),
        result = connection_tasks.join_next(), if !connection_tasks.is_empty() => {
            if let Some(Err(error)) = result {
                warn!(%error, "daemon connection task failed");
            }
            None
        }
    }
}

fn publish_socket_path(discovery_path: &Path, socket_path: &Path) -> Result<(), String> {
    let parent =
        discovery_path.parent().ok_or_else(|| format!("daemon socket discovery path has no parent: {}", discovery_path.display()))?;
    std::fs::create_dir_all(parent).map_err(|error| format!("failed to create daemon socket discovery directory: {error}"))?;
    let advertised_path = socket_path.strip_prefix(parent).unwrap_or(socket_path);
    write_atomic(discovery_path, format!("{}\n", advertised_path.display()).as_bytes(), None, Durability::Unsynced)
        .map_err(|error| format!("failed to publish daemon socket path at {}: {error}", discovery_path.display()))
}

/// Handle a single client connection.
///
/// `environment_context` — when `Some(id)`, this connection was accepted on a
/// per-environment socket; if the Hello message carries a mismatched
/// `environment_id` the connection is dropped.  `None` means the main socket
/// (forward-compatible with HTTP transport).
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
async fn handle_client(
    stream: tokio::net::UnixStream,
    daemon: Arc<InProcessDaemon>,
    shutdown_request_tx: mpsc::UnboundedSender<()>,
    shutdown_rx: watch::Receiver<bool>,
    remote_command_router: RemoteCommandRouter,
    client_count: Arc<AtomicUsize>,
    client_notify: Arc<Notify>,
    agent_state_store: SharedAgentStateStore,
    environment_context: Option<EnvironmentId>,
) {
    let logins = Arc::new(http::LoginStore::new(daemon.clock_for_scenarios()));
    let http_router = http::HttpRouter::for_daemon(Arc::clone(&daemon), logins, http::ListenerOrigin::default()).into_router();
    handle_client_with_caller(
        stream,
        http_router,
        daemon,
        shutdown_request_tx,
        shutdown_rx,
        remote_command_router,
        client_count,
        client_notify,
        agent_state_store,
        environment_context,
        MainSocketCaller::Local,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn handle_client_with_caller(
    mut stream: tokio::net::UnixStream,
    http_router: axum::Router,
    daemon: Arc<InProcessDaemon>,
    shutdown_request_tx: mpsc::UnboundedSender<()>,
    shutdown_rx: watch::Receiver<bool>,
    remote_command_router: RemoteCommandRouter,
    client_count: Arc<AtomicUsize>,
    client_notify: Arc<Notify>,
    agent_state_store: SharedAgentStateStore,
    environment_context: Option<EnvironmentId>,
    tender_caller: MainSocketCaller,
) {
    let Some(first_byte) = read_preface(&mut stream).await else { return };
    if http::is_http_preface(first_byte) {
        // The main socket is a full-trust context (ADR 0065) for this machine's processes; a
        // per-environment context binds the caller to that environment, another host's
        // flotillad arriving through the front door is that host, and a person of the fleet
        // arriving through it is that person.
        let caller = move |peer| match (environment_context, tender_caller) {
            (Some(environment), _) => http::CallerAuth::Environment { environment, peer: Some(peer) },
            (None, MainSocketCaller::Host(host)) => http::CallerAuth::Host(host),
            (None, MainSocketCaller::Person(person)) => http::CallerAuth::Person(person),
            (None, MainSocketCaller::Local) => http::CallerAuth::Socket(Some(peer)),
        };
        let serving = http::serve_sniffed(stream, first_byte, http_router, caller, shutdown_signal(shutdown_rx.clone()));
        serve_until_drained(serving, shutdown_rx, "main socket").await;
        return;
    }
    let identity = match tender_caller {
        MainSocketCaller::Host(host) => {
            let principal_ref = flotilla_protocol::PrincipalRef::implicit_for_namespace(daemon.provisioning_namespace().await);
            let caller =
                flotilla_protocol::CommandCaller { principal_ref, process: None, crew: None, host: Some(host), via: None, session: None };
            CallerIdentity::Supplied(Some(Box::new(caller)))
        }
        MainSocketCaller::Person(person) => {
            CallerIdentity::Supplied(Some(Box::new(person_caller(daemon.provisioning_namespace().await, person))))
        }
        MainSocketCaller::Local => {
            let peer = caller::socket_peer_credential(&stream);
            CallerIdentity::UnixPeer { peer }
        }
    };
    handle_client_session_with_identity(
        unix_message_session_with_prefix(stream, vec![first_byte]),
        daemon,
        shutdown_request_tx,
        shutdown_rx,
        remote_command_router,
        client_count,
        client_notify,
        agent_state_store,
        environment_context,
        identity,
    )
    .await;
}

/// Refuses a connection to the main socket whose caller is not known, saying why: an HTTP
/// request is answered 403, and a framed client's Hello with the reason.
pub async fn refuse_main_socket(mut stream: tokio::net::UnixStream, reason: String) {
    warn!(%reason, "main socket caller refused");
    let Some(first_byte) = read_preface(&mut stream).await else { return };
    if http::is_http_preface(first_byte) {
        // Served, so the request is read before it is refused: a connection closed with its
        // request unread is reset, and the caller never sees why.
        let _ =
            http::serve_sniffed(stream, first_byte, http::refusing(reason), |_| http::CallerAuth::Anonymous, std::future::pending()).await;
        return;
    }
    refuse_client_session(unix_message_session_with_prefix(stream, vec![first_byte]), reason).await;
}

/// Answers a framed client's Hello on `session` with `reason`, the refusal of a caller that is not
/// known, and ends the session.
pub async fn refuse_client_session(session: MessageSession, reason: String) {
    if let Ok(Ok(Some(Message::Hello { .. }))) = tokio::time::timeout(HELLO_HANDSHAKE_TIMEOUT, session.read()).await {
        let _ = session.write(Message::error_response(0, reason)).await;
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
async fn handle_client_session(
    session: MessageSession,
    daemon: Arc<InProcessDaemon>,
    shutdown_request_tx: mpsc::UnboundedSender<()>,
    shutdown_rx: watch::Receiver<bool>,
    remote_command_router: RemoteCommandRouter,
    client_count: Arc<AtomicUsize>,
    client_notify: Arc<Notify>,
    agent_state_store: SharedAgentStateStore,
    environment_context: Option<EnvironmentId>,
) {
    handle_client_session_with_caller(
        session,
        daemon,
        shutdown_request_tx,
        shutdown_rx,
        remote_command_router,
        client_count,
        client_notify,
        agent_state_store,
        environment_context,
        None,
    )
    .await;
}

/// Serve one HTTP connection on `stream` as the main socket serves it: the same router, the caller
/// `host`'s flotillad when Tender names one behind the connection, else this machine's user, as
/// the operator's own process (`curl --unix-socket`) is. For harnesses that serve the main socket.
pub async fn serve_local_http(
    mut stream: tokio::net::UnixStream,
    daemon: Arc<InProcessDaemon>,
    host: Option<flotilla_protocol::CallerHost>,
) -> std::io::Result<()> {
    let Some(first_byte) = read_preface(&mut stream).await else { return Ok(()) };
    serve_main_http(stream, first_byte, daemon, host).await
}

/// A connection to the main socket's first byte, which chooses HTTP or the framed protocol; none
/// when the caller sends nothing. For harnesses that serve both on one socket.
pub async fn connection_preface(stream: &mut tokio::net::UnixStream) -> Option<u8> {
    read_preface(stream).await
}

/// Whether a connection opening with `first_byte` speaks HTTP rather than the framed protocol.
pub fn speaks_http(first_byte: u8) -> bool {
    http::is_http_preface(first_byte)
}

/// [`serve_local_http`] for a connection whose first byte, `first_byte`, has been read.
pub async fn serve_main_http(
    stream: tokio::net::UnixStream,
    first_byte: u8,
    daemon: Arc<InProcessDaemon>,
    host: Option<flotilla_protocol::CallerHost>,
) -> std::io::Result<()> {
    let logins = Arc::new(http::LoginStore::new(daemon.clock_for_scenarios()));
    let router = http::HttpRouter::for_daemon(daemon, logins, http::ListenerOrigin::default()).into_router();
    let caller = move |peer| match host {
        Some(host) => http::CallerAuth::Host(host),
        None => http::CallerAuth::Socket(Some(peer)),
    };
    http::serve_sniffed(stream, first_byte, router, caller, std::future::pending()).await
}

/// The main socket's HTTP router, built once as flotillad's server builds it: before the runtime
/// starts, with the hook routes and with the command routes and the verbs they serve. A harness
/// that composes a daemon without [`DaemonServer`] serves its main socket with this.
#[derive(Clone)]
pub struct MainHttp(axum::Router, RemoteCommandRouter);

impl MainHttp {
    /// `daemon`'s router, serving hooks with `hooks`, and `/metrics` where its `[http] metrics` says
    /// so, as flotillad's own; a shutdown its commands ask for goes nowhere.
    pub fn for_daemon(daemon: &Arc<InProcessDaemon>, hooks: HookEndpoint) -> Self {
        let commands = build_remote_command_router(daemon);
        let (shutdown_requests, _) = mpsc::unbounded_channel();
        let logins = Arc::new(http::LoginStore::new(daemon.clock_for_scenarios()));
        let metrics = daemon.config_store().load_daemon_config().is_ok_and(|config| config.http.metrics);
        let router = http::HttpRouter::for_daemon(Arc::clone(daemon), logins, http::ListenerOrigin::default())
            .with_hooks(hooks)
            .with_load_metrics(Arc::default(), metrics)
            .with_commands(commands.clone(), shutdown_requests)
            .into_router();
        Self(router, commands)
    }

    /// The router of the commands it serves, which the socket's framed sessions share.
    pub fn commands(&self) -> RemoteCommandRouter {
        self.1.clone()
    }

    /// Serves artifacts from `store`, once the daemon's runtime has opened it.
    pub fn install_blob_store(&self, store: Arc<crate::blobs::TieredBlobStore>) -> Result<(), String> {
        self.1.install_blob_store(store)
    }

    /// Serves one HTTP connection whose first byte, `first_byte`, has been read, to `caller`: another
    /// host's flotillad, a person of the fleet, or this machine's user.
    pub async fn serve(&self, stream: tokio::net::UnixStream, first_byte: u8, caller: MainSocketCaller) -> std::io::Result<()> {
        let caller = move |peer| match caller {
            MainSocketCaller::Host(host) => http::CallerAuth::Host(host),
            MainSocketCaller::Person(person) => http::CallerAuth::Person(person),
            MainSocketCaller::Local => http::CallerAuth::Socket(Some(peer)),
        };
        http::serve_sniffed(stream, first_byte, self.0.clone(), caller, std::future::pending()).await
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_client_session_with_caller(
    session: MessageSession,
    daemon: Arc<InProcessDaemon>,
    shutdown_request_tx: mpsc::UnboundedSender<()>,
    shutdown_rx: watch::Receiver<bool>,
    remote_command_router: RemoteCommandRouter,
    client_count: Arc<AtomicUsize>,
    client_notify: Arc<Notify>,
    agent_state_store: SharedAgentStateStore,
    environment_context: Option<EnvironmentId>,
    caller: Option<flotilla_protocol::CommandCaller>,
) {
    handle_client_session_with_identity(
        session,
        daemon,
        shutdown_request_tx,
        shutdown_rx,
        remote_command_router,
        client_count,
        client_notify,
        agent_state_store,
        environment_context,
        CallerIdentity::Supplied(caller.map(Box::new)),
    )
    .await;
}

/// The command caller a person of the fleet is: that person of `namespace`, through their instance.
pub fn person_caller(namespace: String, person: CallerPerson) -> flotilla_protocol::CommandCaller {
    let principal_ref = flotilla_protocol::PrincipalRef { namespace, name: person.person };
    flotilla_protocol::CommandCaller { principal_ref, process: None, crew: None, host: None, via: Some(person.via), session: None }
}

fn bind_surface_principal(
    surface: &mut flotilla_protocol::SurfaceDeclaration,
    caller: &flotilla_protocol::CommandCaller,
    transport_bound: bool,
) {
    // A person acts as themselves, whatever principal their client declares.
    if transport_bound || caller.via.is_some() {
        surface.principal_ref = caller.principal_ref.clone();
    }
}

enum CallerIdentity {
    // In-process callers have already crossed their authentication boundary.
    Supplied(Option<Box<flotilla_protocol::CommandCaller>>),
    UnixPeer { peer: Option<caller::PeerCredential> },
}

#[allow(clippy::too_many_arguments)]
async fn handle_client_session_with_identity(
    session: MessageSession,
    daemon: Arc<InProcessDaemon>,
    shutdown_request_tx: mpsc::UnboundedSender<()>,
    mut shutdown_rx: watch::Receiver<bool>,
    remote_command_router: RemoteCommandRouter,
    client_count: Arc<AtomicUsize>,
    client_notify: Arc<Notify>,
    agent_state_store: SharedAgentStateStore,
    environment_context: Option<EnvironmentId>,
    identity: CallerIdentity,
) {
    let session = Arc::new(session);
    let first_msg = tokio::select! {
        message_result = tokio::time::timeout(HELLO_HANDSHAKE_TIMEOUT, session.read()) => {
            match message_result {
                Ok(Ok(msg)) => msg,
                Ok(Err(e)) => {
                    error!(err = %e, "error reading first message from client");
                    None
                }
                Err(_) => {
                    warn!(timeout_secs = HELLO_HANDSHAKE_TIMEOUT.as_secs(), "connection timed out before completing Hello handshake");
                    None
                }
            }
        }
        _ = shutdown_rx.changed() => None,
    };

    let build_id = flotilla_daemon_api::build_info::build_id();

    let Some(first_msg) = first_msg else {
        return;
    };

    match first_msg {
        // The main socket derives identity from kernel peer evidence; in-band
        // claims are honoured only by environment sockets.
        Message::Hello {
            protocol_version,
            oldest_version,
            node_id,
            display_name,
            session_id,
            connection_role,
            surface,
            crew_claims: _,
        } => {
            if environment_context.is_some() {
                warn!("client hello on per-environment socket is unsupported");
                return;
            }

            if connection_role == Some(ConnectionRole::Client) {
                // Only framed clients use crew identity; HTTP authority stays on its own path.
                let (caller, transport_bound) = match identity {
                    CallerIdentity::UnixPeer { peer } => {
                        let namespace = daemon.provisioning_namespace().await;
                        let evidence = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
                            let claims = caller::claims_from_peer(peer);
                            let caller = caller::caller_from_peer(peer, &namespace)?;
                            let mounts = caller
                                .process
                                .as_ref()
                                .filter(|process| process.container.is_some())
                                .map(|process| caller::mountinfo(process.pid))
                                .transpose()?;
                            Ok::<_, String>((caller, claims, mounts))
                        }))
                        .await;
                        let resolved = match evidence {
                            Ok(Ok((evidence, claims, mounts))) => {
                                caller::resolve_main_caller(&daemon, evidence, &claims, mounts.as_deref()).await
                            }
                            Ok(Err(error)) => Err(error),
                            Err(error) => Err(format!("CallerIdentityUnavailable: {error}")),
                        };
                        match resolved {
                            // A contained crew calls verbs as itself (#4967): no framed client
                            // session, and so no command, reaches the daemon from a crew's container.
                            Ok(resolution) if resolution.transport_bound => {
                                let refusal = http::CREW_COMMAND_REFUSAL;
                                warn!(%refusal, "main socket crew refused");
                                let _ = session.write(Message::error_response(0, refusal)).await;
                                return;
                            }
                            Ok(resolution) => (Some(resolution.caller), resolution.transport_bound),
                            Err(error) => {
                                warn!(%error, "main socket caller refused");
                                let _ = session.write(Message::error_response(0, error)).await;
                                return;
                            }
                        }
                    }
                    CallerIdentity::Supplied(caller) => (caller.map(|caller| *caller), false),
                };
                // Stateful client handshake: reply with server Hello, then enter
                // stateful client loop (session_id used for cursor ownership).
                // The reply carries this daemon's range even when no version is
                // shared, so the client can name both ranges.
                let range = Interface::ClientSocket.range();
                if session
                    .write(Message::Hello {
                        protocol_version: range.current,
                        oldest_version: Some(range.oldest),
                        node_id: daemon.node_id().clone(),
                        display_name: flotilla_protocol::hello_display_name(daemon.host_name().as_str(), build_id),
                        session_id: daemon.session_id(),
                        connection_role: Some(ConnectionRole::Client),
                        surface: None,
                        crew_claims: Default::default(),
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                let client = format!("client {node_id} (build {})", flotilla_protocol::hello_build_id(&display_name).unwrap_or("unknown"));
                match Interface::ClientSocket.agree(VersionRange::from_hello(protocol_version, oldest_version), "this daemon", &client) {
                    Ok(version) => debug!(version, %node_id, "agreed client socket version"),
                    Err(refusal) => {
                        warn!(%refusal, "refusing client");
                        return;
                    }
                }
                let mut surface = match surface {
                    Some(surface) => surface,
                    None => flotilla_protocol::SurfaceDeclaration::focal_for_namespace(daemon.provisioning_namespace().await),
                };
                let caller = caller
                    .map(|mut caller| {
                        bind_surface_principal(&mut surface, &caller, transport_bound);
                        caller.principal_ref = surface.principal_ref.clone();
                        caller
                    })
                    .unwrap_or_else(|| flotilla_protocol::CommandCaller {
                        principal_ref: surface.principal_ref.clone(),
                        process: None,
                        crew: None,
                        host: None,
                        via: None,
                        session: None,
                    });
                ClientConnection::new(
                    daemon,
                    shutdown_request_tx,
                    shutdown_rx,
                    remote_command_router,
                    client_count,
                    client_notify,
                    agent_state_store,
                    caller,
                )
                .run_stateful(Arc::clone(&session), session_id, surface)
                .await;
            } else {
                // Hosts reach each other through their front doors, never this framed protocol.
                let refusal = format!("{node_id} said Hello as no client: only clients speak the framed protocol");
                warn!(%refusal, "main socket caller refused");
                let _ = session.write(Message::error_response(0, refusal)).await;
            }
        }
        other => {
            warn!(msg = ?other, "rejecting connection without Hello handshake");
            let _ = session.write(Message::error_response(0, "a connection begins with Hello")).await;
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use tests::dispatch_request_with_state;
