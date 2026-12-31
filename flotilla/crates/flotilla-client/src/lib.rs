use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
pub use endpoint::{DaemonEndpoint, SshEndpoint, TenderEndpoint};
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_protocol::versions::{Interface, VersionRange, CLIENT_READS_FLEET_HOSTS};
use flotilla_protocol::{
    Command, ConnectionRole, DaemonEvent, LeafFire, LeafWaitFailure, Message, NodeId, QueryCursor, QueryId, ReplayCursor, RepoInfo,
    Request, Response, ResponseResult, StatusResponse, StreamKey, SurfaceDeclaration,
};
#[cfg(unix)]
use flotilla_transport::message::connect_unix_message_session;
use flotilla_transport::{
    message::{stream_message_session, MessageSession},
    traffic::Tracked,
};
use tokio::sync::{broadcast, oneshot, Mutex};
use tracing::{debug, error, warn};

pub mod address_context;
#[cfg(unix)]
pub mod bridge;
pub mod crew_verbs;
pub mod endpoint;
pub mod fleets;
pub mod launchd;
pub mod reconnect;
pub mod resource;
pub mod sibling;
pub mod systemd;
mod tender;
pub use flotilla_daemon_api::build_info::build_id;

/// The `--version` of `flotilla` and its siblings: `package_version (wire=<build>, client=<oldest>-<current>, ...)`,
/// with every interface's range. A release checks each sibling by its `wire=`, so they all report
/// this one form. A process is one binary, so the first call's `package_version` is the one kept.
pub fn binary_version(package_version: &str) -> &'static str {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| format!("{package_version} (wire={}, {})", build_id(), flotilla_protocol::versions::ranges()))
}

/// The interface spoken on the daemon socket at `socket`: the vessel interface on a vessel's
/// environment socket, which is the `FLOTILLA_DAEMON_SOCKET` of a process carrying
/// `FLOTILLA_CONTAINED_HOST_DAEMON`, and the client socket's on any other.
fn socket_interface(socket: &Path) -> Interface {
    let environment_socket = std::env::var_os("FLOTILLA_CONTAINED_HOST_DAEMON")
        .and(std::env::var_os("FLOTILLA_DAEMON_SOCKET"))
        .is_some_and(|environment_socket| Path::new(&environment_socket) == socket);
    if environment_socket {
        Interface::Vessel
    } else {
        Interface::ClientSocket
    }
}

/// Std RwLock for local seq tracking — the critical sections are single HashMap
/// operations (no async work while holding the lock), and using a sync lock
/// avoids the race where a spawned seq update hasn't run before the next delta
/// arrives.
type SeqMap = std::sync::RwLock<HashMap<StreamKey, u64>>;

/// Named queries this client is currently subscribed to. Recovery replays
/// selected queries without replacing the connection subscription.
type QuerySet = std::sync::RwLock<HashSet<QueryId>>;

/// Perform the client-side Hello handshake on a `MessageSession`.
///
/// Sends a `Hello` with `ConnectionRole::Client`, a fresh `session_id` and this client's version
/// range, then waits for the server's Hello reply and agrees the newest version both speak.
async fn do_client_hello(session: &MessageSession, interface: Interface) -> Result<AgreedDaemon, String> {
    do_client_hello_with_surface(session, interface, None, process_crew_claims()).await
}

/// This process's crew identity variables. Over a forwarded environment socket the daemon
/// cannot read this process's environment, so a crew client states its identity in Hello.
fn process_crew_claims() -> BTreeMap<String, String> {
    flotilla_protocol::crew_claims_from(|key| std::env::var(key).ok())
}

/// The daemon at the other end, as its Hello left it.
struct AgreedDaemon {
    build_id: Option<String>,
    /// The version of the interface this client and the daemon speak.
    version: u32,
}

async fn do_client_hello_with_surface(
    session: &MessageSession,
    interface: Interface,
    surface: Option<SurfaceDeclaration>,
    crew_claims: BTreeMap<String, String>,
) -> Result<AgreedDaemon, String> {
    let range = interface.range();
    session
        .write(Message::Hello {
            protocol_version: range.current,
            oldest_version: Some(range.oldest),
            node_id: NodeId::new("client"),
            display_name: flotilla_protocol::hello_display_name("client", build_id()),
            session_id: uuid::Uuid::new_v4(),
            connection_role: Some(ConnectionRole::Client),
            surface,
            crew_claims,
        })
        .await
        .map_err(|e| format!("failed to send Hello: {e}"))?;

    match session.read().await.map_err(|e| format!("failed to read Hello reply: {e}"))? {
        Some(Message::Hello { protocol_version, oldest_version, display_name, .. }) => {
            let daemon_build = flotilla_protocol::hello_build_id(&display_name);
            let daemon = VersionRange::from_hello(protocol_version, oldest_version);
            let them = format!("the daemon (build {})", daemon_build.unwrap_or("unknown"));
            let version =
                interface.agree(daemon, &format!("this client (build {})", build_id()), &them).map_err(|refusal| refusal.to_string())?;
            debug!(version, %daemon, "agreed daemon socket version");
            Ok(AgreedDaemon { build_id: daemon_build.map(str::to_owned), version })
        }
        Some(Message::Response { response, .. }) => match *response {
            ResponseResult::Err { message, .. } => Err(message),
            ResponseResult::Ok { .. } => Err("expected Hello reply, got a response".into()),
        },
        Some(other) => Err(format!("expected Hello reply, got: {other:?}")),
        None => Err("connection closed before Hello reply".into()),
    }
}

/// Stop an existing daemon whose client socket shares a version with this client.
pub async fn shutdown_existing(socket_path: &Path) -> Result<(), String> {
    let session = connect_unix_message_session(socket_path).await?;
    tokio::time::timeout(HELLO_HANDSHAKE_TIMEOUT, do_client_hello(&session, socket_interface(socket_path))).await.map_err(|_| {
        format!(
            "daemon at {} accepted the connection but did not complete the Hello handshake within {}s",
            socket_path.display(),
            HELLO_HANDSHAKE_TIMEOUT.as_secs()
        )
    })??;

    const REQUEST_ID: u64 = 1;
    const SHUTDOWN_ACK_TIMEOUT: Duration = Duration::from_secs(30);
    session.write(Message::Request { id: REQUEST_ID, request: Request::Shutdown }).await?;
    let response = tokio::time::timeout(SHUTDOWN_ACK_TIMEOUT, session.read())
        .await
        .map_err(|_| format!("daemon did not acknowledge shutdown within {}s", SHUTDOWN_ACK_TIMEOUT.as_secs()))??;
    match response {
        Some(Message::Response { id: REQUEST_ID, response }) => match into_success_response(*response)? {
            Response::Shutdown => Ok(()),
            other => Err(format!("unexpected shutdown response: {other:?}")),
        },
        Some(other) => Err(format!("expected shutdown response, got: {other:?}")),
        None => Err("connection closed before shutdown acknowledgement".into()),
    }
}

/// Result of a shutdown probe; acknowledgement precedes process exit.
#[derive(Debug, PartialEq, Eq)]
pub enum ShutdownOutcome {
    NotRunning,
    Requested,
}

/// Stop the daemon, if one runs. A daemon that owns its lifecycle lock but has not
/// published a socket is still starting (or unreachable), not absent. Report
/// that state distinctly so callers can retry within their own deadline.
pub async fn shutdown_existing_or_absent(socket_path: &Path, state_dir: &Path) -> Result<ShutdownOutcome, String> {
    #[cfg(not(unix))]
    let _ = state_dir;
    if !socket_path.exists() {
        #[cfg(unix)]
        ensure_no_live_daemon_without_socket(state_dir, socket_path)
            .map_err(|error| format!("daemon is starting or unreachable; retry shutdown: {error}"))?;
        return Ok(ShutdownOutcome::NotRunning);
    }
    shutdown_existing(socket_path).await?;
    Ok(ShutdownOutcome::Requested)
}

/// How a connection-owned wait ended: its condition fired, or the wait failed and why.
pub type WaitEnd = Result<LeafFire, LeafWaitFailure>;

pub struct SocketDaemon {
    session: Arc<MessageSession>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<ResponseResult>>>>,
    event_tx: broadcast::WeakSender<DaemonEvent>,
    wait_event_tx: broadcast::WeakSender<WaitEnd>,
    next_id: Arc<AtomicU64>,
    reader_task: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Local snapshot seq per repo, for gap detection.
    /// Updated by replay_since (seeding) and the background reader (live events).
    local_seqs: Arc<SeqMap>,
    subscribed_queries: Arc<QuerySet>,
    initial_sync_complete: Arc<AtomicBool>,
    agreed: AgreedDaemon,
}

impl SocketDaemon {
    pub async fn artifact_put(
        &self,
        kind: String,
        subject: String,
        summary: std::collections::BTreeMap<String, serde_json::Value>,
        media_type: String,
        source_path: std::path::PathBuf,
    ) -> Result<(String, String, Option<String>), String> {
        match into_success_response(self.request(Request::ArtifactPut { kind, subject, summary, media_type, source_path }).await?)? {
            Response::ArtifactPut { address, digest, view_url } => Ok((address, digest, view_url)),
            other => Err(format!("unexpected artifact put response: {other:?}")),
        }
    }

    pub async fn artifact_get(&self, reference: String, destination_path: std::path::PathBuf) -> Result<(u64, Option<String>), String> {
        match into_success_response(self.request(Request::ArtifactGet { reference, destination_path }).await?)? {
            Response::ArtifactGet { size, view_url } => Ok((size, view_url)),
            other => Err(format!("unexpected artifact get response: {other:?}")),
        }
    }

    pub async fn artifact_list(
        &self,
        convoy: Option<String>,
        kind: Option<String>,
        subject: Option<String>,
    ) -> Result<Vec<serde_json::Value>, String> {
        match into_success_response(self.request(Request::ArtifactList { convoy, kind, subject }).await?)? {
            Response::ArtifactList { items } => Ok(items),
            other => Err(format!("unexpected artifact list response: {other:?}")),
        }
    }
    /// One archived engine resource, read from its bundle (#3939).
    pub async fn archive_read(&self, kind: String, name: String, home: Option<String>) -> Result<serde_json::Value, String> {
        match into_success_response(self.request(Request::ArchiveRead { kind, name, home }).await?)? {
            Response::ArchiveRead { resource } => Ok(resource),
            other => Err(format!("unexpected archive read response: {other:?}")),
        }
    }
    /// Connect to a running daemon at the given Unix socket path.
    ///
    /// Requires a bounded, stateful Hello handshake before starting the shared
    /// client reader/pending-request machinery. This makes protocol-version
    /// validation part of every real socket connection rather than an opt-in
    /// call-site choice.
    pub async fn connect(socket_path: &Path) -> Result<Arc<Self>, String> {
        let session = connect_unix_message_session(socket_path).await?;
        from_session_stateful_bounded(socket_path, session, None).await
    }

    /// Execute `command`, keyed by `request_key` when given: a retry with the same key, as the
    /// same caller, follows the first execution's outcome instead of running the command again.
    pub async fn execute_keyed(&self, command: Command, request_key: Option<String>) -> Result<u64, String> {
        match into_success_response(
            self.request(Request::Execute { command, request_key, trace_context: flotilla_tracing::inject() }).await?,
        )? {
            Response::Execute { command_id } => Ok(command_id),
            other => Err(format!("unexpected response for execute: {other:?}")),
        }
    }

    /// Connect as a crew process whose identity variables are `crew_claims` rather than this
    /// process's own environment: the claims [`crew_claims_from`](flotilla_protocol::crew_claims_from)
    /// takes from a crew's launch environment. `interface` is the one the socket serves: a crew in a
    /// vessel speaks [`Interface::Vessel`] on its environment socket, as the CLI pushed there does.
    pub async fn connect_with_crew_claims(
        socket_path: &Path,
        interface: Interface,
        crew_claims: BTreeMap<String, String>,
    ) -> Result<Arc<Self>, String> {
        let session = connect_unix_message_session(socket_path).await?;
        let hello = do_client_hello_with_surface(&session, interface, None, crew_claims);
        let agreed = tokio::time::timeout(HELLO_HANDSHAKE_TIMEOUT, hello).await.map_err(|_| {
            format!(
                "daemon at {} accepted the connection but did not complete the Hello handshake within {}s",
                socket_path.display(),
                HELLO_HANDSHAKE_TIMEOUT.as_secs()
            )
        })??;
        Self::from_agreed_session(session, agreed)
    }

    pub async fn connect_with_surface(socket_path: &Path, surface: SurfaceDeclaration) -> Result<Arc<Self>, String> {
        let session = connect_unix_message_session(socket_path).await?;
        from_session_stateful_bounded(socket_path, session, Some(&surface)).await
    }

    /// Connect to a daemon that runs at `endpoint`.
    pub async fn connect_endpoint(endpoint: &DaemonEndpoint) -> Result<Arc<Self>, String> {
        connect_running(endpoint, None).await
    }

    /// Connect to a daemon that runs at `endpoint`, and declare the client's surface in Hello.
    pub async fn connect_endpoint_with_surface(endpoint: &DaemonEndpoint, surface: SurfaceDeclaration) -> Result<Arc<Self>, String> {
        connect_running(endpoint, Some(&surface)).await
    }

    /// Build a client from an existing `MessageSession`, performing a Hello
    /// handshake with `ConnectionRole::Client` so the server assigns cursor
    /// ownership to our `session_id`.
    pub async fn from_session_stateful(session: MessageSession) -> Result<Arc<Self>, String> {
        Self::from_session_speaking(session, Interface::ClientSocket, None).await
    }

    pub async fn from_session_stateful_with_surface(session: MessageSession, surface: SurfaceDeclaration) -> Result<Arc<Self>, String> {
        Self::from_session_speaking(session, Interface::ClientSocket, Some(surface)).await
    }

    async fn from_session_speaking(
        session: MessageSession,
        interface: Interface,
        surface: Option<SurfaceDeclaration>,
    ) -> Result<Arc<Self>, String> {
        let agreed = do_client_hello_with_surface(&session, interface, surface, process_crew_claims()).await?;
        Self::from_agreed_session(session, agreed)
    }

    pub fn from_session(session: MessageSession) -> Result<Arc<Self>, String> {
        Self::from_agreed_session(session, AgreedDaemon { build_id: None, version: Interface::ClientSocket.range().current })
    }

    fn from_agreed_session(session: MessageSession, agreed: AgreedDaemon) -> Result<Arc<Self>, String> {
        let session = Arc::new(session);

        let (event_tx, _) = broadcast::channel(256);
        let event_tx_weak = event_tx.downgrade();
        // Wait fires are one-shot and must not be displaced by unrelated
        // daemon traffic on the general event fan-out.
        let (wait_event_tx, _) = broadcast::channel(256);
        let wait_event_tx_weak = wait_event_tx.downgrade();
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<ResponseResult>>>> = Arc::new(Mutex::new(HashMap::new()));
        let next_id = Arc::new(AtomicU64::new(1));
        let local_seqs: Arc<SeqMap> = Arc::new(std::sync::RwLock::new(HashMap::new()));
        let subscribed_queries: Arc<QuerySet> = Arc::new(std::sync::RwLock::new(HashSet::new()));
        let initial_sync_complete = Arc::new(AtomicBool::new(false));

        // Spawn background reader task
        let reader_session = Arc::clone(&session);
        let reader_context = EventContext::builder()
            .local_seqs(Arc::clone(&local_seqs))
            .subscribed_queries(Arc::clone(&subscribed_queries))
            .event_tx(event_tx_weak.clone())
            .wait_event_tx(wait_event_tx_weak.clone())
            .session(Arc::clone(&session))
            .pending(Arc::clone(&pending))
            .next_id(Arc::clone(&next_id))
            .build();
        let reader_task = tokio::spawn(async move {
            let _event_channel_guard = event_tx;
            let _wait_event_channel_guard = wait_event_tx;
            loop {
                match reader_session.read().await {
                    Ok(Some(msg)) => match msg {
                        Message::Response { id, response } => {
                            let mut map = reader_context.pending.lock().await;
                            if let Some(tx) = map.remove(&id) {
                                let _ = tx.send(*response);
                            } else {
                                warn!(%id, "received response for unknown request id");
                            }
                        }
                        Message::Event { event } => {
                            handle_event(*event, &reader_context);
                        }
                        Message::Request { .. } => {
                            warn!("received unexpected request from daemon");
                        }
                        Message::Hello { .. } => {
                            warn!("received unexpected hello from daemon");
                        }
                    },
                    Ok(None) => {
                        // EOF — daemon closed connection
                        tracing::info!("daemon connection closed; notifying subscribers");
                        let mut map = reader_context.pending.lock().await;
                        for (_, tx) in map.drain() {
                            let _ = tx.send(ResponseResult::Err {
                                class: flotilla_protocol::DispatcherErrorClass::DaemonFault,
                                message: "daemon connection closed".into(),
                            });
                        }
                        break;
                    }
                    Err(e) => {
                        warn!(err = %e, "error reading from daemon session; notifying subscribers");
                        let mut map = reader_context.pending.lock().await;
                        for (_, tx) in map.drain() {
                            let _ = tx.send(ResponseResult::Err {
                                class: flotilla_protocol::DispatcherErrorClass::DaemonFault,
                                message: format!("daemon read error: {e}"),
                            });
                        }
                        break;
                    }
                }
            }
        });

        let daemon = Arc::new(Self {
            session,
            pending: Arc::clone(&pending),
            event_tx: event_tx_weak,
            wait_event_tx: wait_event_tx_weak,
            next_id: Arc::clone(&next_id),
            reader_task: std::sync::Mutex::new(Some(reader_task)),
            local_seqs: Arc::clone(&local_seqs),
            subscribed_queries: Arc::clone(&subscribed_queries),
            initial_sync_complete,
            agreed,
        });

        Ok(daemon)
    }

    /// Deliver a one-shot agent hook through the same generation-checked
    /// connection used by CLI and TUI requests.
    pub async fn send_agent_hook(&self, event: flotilla_protocol::AgentHookEvent) -> Result<(), String> {
        let result = send_request(&self.session, &self.pending, &self.next_id, Request::AgentHook { event }).await?;
        match into_success_response(result)? {
            Response::AgentHook => Ok(()),
            other => Err(format!("unexpected agent hook response: {other:?}")),
        }
    }

    /// Register a connection-owned wait and return a receiver that was opened
    /// before admission, so an immediately true leaf cannot race delivery.
    pub async fn subscribe_wait(
        &self,
        subscription: flotilla_protocol::WaitSubscriptionRequest,
    ) -> Result<(uuid::Uuid, broadcast::Receiver<WaitEnd>), String> {
        let events = match self.wait_event_tx.upgrade() {
            Some(event_tx) => event_tx.subscribe(),
            None => {
                let (event_tx, receiver) = broadcast::channel(1);
                drop(event_tx);
                receiver
            }
        };
        match into_success_response(self.request(Request::SubscribeWait { subscription }).await?)? {
            Response::WaitSubscribed { subscription_id } => Ok((subscription_id, events)),
            other => Err(format!("unexpected response for wait subscription: {other:?}")),
        }
    }

    /// Send a request to the daemon and wait for the matching response.
    async fn request(&self, request: Request) -> Result<ResponseResult, String> {
        send_request(self.session.as_ref(), &self.pending, &self.next_id, request).await
    }
}

impl Drop for SocketDaemon {
    fn drop(&mut self) {
        if let Some(reader_task) = self.reader_task.lock().expect("reader task mutex poisoned").take() {
            reader_task.abort();
        }
    }
}

/// What [`wait_for_command`] reports while it waits.
pub enum CommandProgress<'a> {
    /// One of the command's own events: started, a step update, or finished.
    Event(&'a DaemonEvent),
    /// This many events were dropped before the waiter read them.
    Skipped(u64),
}

/// Execute a (non-query) command and wait for its `CommandFinished`, as a `flotilla` command
/// does: each of its own events goes to `progress`, a cancelled command is an error, and an
/// error outcome is the command's value.
pub async fn wait_for_command(
    daemon: &dyn DaemonHandle,
    command: Command,
    progress: impl FnMut(CommandProgress<'_>),
) -> Result<flotilla_protocol::commands::CommandValue, String> {
    wait_for_execution(daemon, daemon.execute(command), progress).await
}

/// Wait for the command `execute` starts, as [`wait_for_command`] does; `execute` runs only after
/// this has subscribed, so its completion cannot pass unseen.
pub async fn wait_for_execution(
    daemon: &dyn DaemonHandle,
    execute: impl std::future::Future<Output = Result<u64, String>>,
    mut progress: impl FnMut(CommandProgress<'_>),
) -> Result<flotilla_protocol::commands::CommandValue, String> {
    use flotilla_protocol::commands::CommandValue;
    let mut events = daemon.subscribe();
    let command_id = execute.await?;
    loop {
        match events.recv().await {
            Ok(event) => {
                let (own, finished) = match &event {
                    DaemonEvent::CommandStarted { command_id: id, .. } | DaemonEvent::CommandStepUpdate { command_id: id, .. } => {
                        (*id == command_id, None)
                    }
                    DaemonEvent::CommandFinished { command_id: id, result, .. } if *id == command_id => (true, Some(result.clone())),
                    _ => (false, None),
                };
                if own {
                    progress(CommandProgress::Event(&event));
                }
                match finished {
                    Some(CommandValue::Cancelled) => return Err("command cancelled".into()),
                    Some(result) => return Ok(result),
                    None => {}
                }
            }
            Err(broadcast::error::RecvError::Lagged(skipped)) => progress(CommandProgress::Skipped(skipped)),
            Err(broadcast::error::RecvError::Closed) => return Err("daemon disconnected".into()),
        }
    }
}

/// Connect a command or viewer to the daemon at `endpoint`. None is ever started here: running a
/// flotillad is this machine's owner's explicit act. Where its installed service owns this host's
/// daemon, the service is asked to start it. A contained client (`require_host_daemon`) asks
/// nothing: its daemon is the host's.
pub async fn connect_client(
    endpoint: &DaemonEndpoint,
    config_dir: &Path,
    state_dir: &Path,
    require_host_daemon: bool,
    surface: SurfaceDeclaration,
) -> Result<Arc<SocketDaemon>, String> {
    match endpoint {
        DaemonEndpoint::Local(socket) if require_host_daemon => connect_existing_stateful(socket, Some(&surface)).await?.ok_or_else(|| {
            format!("host daemon socket stale or unreachable at {}; this contained environment requires the host daemon", socket.display())
        }),
        #[cfg(unix)]
        DaemonEndpoint::Local(socket) => connect_or_ask_service(socket, config_dir, state_dir, &surface, &ask_service).await,
        #[cfg(not(unix))]
        DaemonEndpoint::Local(_) => {
            let _ = (config_dir, state_dir);
            SocketDaemon::connect_endpoint_with_surface(endpoint, surface).await
        }
        DaemonEndpoint::Tender(_) | DaemonEndpoint::Ssh(_) => SocketDaemon::connect_endpoint_with_surface(endpoint, surface).await,
    }
}

// Shared with retry classification on every platform, so Unix tests exercise the same error
// Windows returns.
#[doc(hidden)]
pub const UNSUPPORTED_LOCAL_DAEMON_ERROR: &str = "flotillad does not run on this platform; name the daemon to connect to with --daemon or FLOTILLA_DAEMON: tender/<fingerprint>:flotilla/http/<fleet>/<home>, or ssh://HOST (no local daemon will be spawned)";

#[cfg(not(unix))]
async fn connect_unix_message_session(_socket_path: &Path) -> Result<MessageSession, String> {
    Err(UNSUPPORTED_LOCAL_DAEMON_ERROR.to_string())
}

/// What a client says when nothing listens at `socket`: that no flotillad runs here, and the two
/// ways on.
pub fn no_daemon_error(socket: &Path) -> String {
    if cfg!(not(unix)) {
        return UNSUPPORTED_LOCAL_DAEMON_ERROR.to_string();
    }
    format!(
        "no flotillad runs on this machine (nothing listens at {}). Either run one here, with `flotilla daemon` or by installing its \
         service, or use a fleet's: pair this machine's Tender with one of its homes (`tender trust pair`), or name a daemon with \
         --daemon or FLOTILLA_DAEMON",
        socket.display()
    )
}

/// Asks the installed service that owns the daemon of these paths to start it, and names the
/// service; none when no enabled service owns it.
#[cfg(unix)]
type AskService = dyn Fn(&Path, &Path, &Path) -> Result<Option<&'static str>, String> + Send + Sync;

#[cfg(unix)]
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(unused_variables))]
fn ask_service(socket_path: &Path, config_dir: &Path, state_dir: &Path) -> Result<Option<&'static str>, String> {
    #[cfg(target_os = "macos")]
    if launchd::agent_manages_daemon(socket_path, config_dir, state_dir)? {
        launchd::kickstart_agent()?;
        return Ok(Some("launchd agent"));
    }
    #[cfg(target_os = "linux")]
    if systemd::unit_manages_daemon(socket_path, config_dir, state_dir)? {
        systemd::start_unit()?;
        return Ok(Some("systemd unit"));
    }
    Ok(None)
}

#[cfg(unix)]
async fn connect_or_ask_service(
    socket_path: &Path,
    config_dir: &Path,
    state_dir: &Path,
    surface: &SurfaceDeclaration,
    ask_service: &AskService,
) -> Result<Arc<SocketDaemon>, String> {
    // A daemon that listens but fails the handshake is reported at once, not retried: the caller
    // has to act on it.
    if let Some(daemon) = connect_existing_stateful(socket_path, Some(surface)).await? {
        return Ok(daemon);
    }
    ensure_no_install_in_progress(config_dir)?;
    if let Some(service) = ask_service(socket_path, config_dir, state_dir)? {
        return wait_for_daemon(socket_path, Some(surface), service).await;
    }
    ensure_no_live_daemon_without_socket(state_dir, socket_path)?;
    Err(no_daemon_error(socket_path))
}

#[cfg(unix)]
fn ensure_no_install_in_progress(config_dir: &Path) -> Result<(), String> {
    let marker = config_dir.join("run").join(flotilla_daemon_api::DAEMON_INSTALL_MARKER_FILE);
    match marker.try_exists() {
        Ok(false) => Ok(()),
        Ok(true) => Err(format!(
            "daemon install in progress ({}); retry after fleet-install finishes; if an installer was killed, rerun fleet-install to recover its install window",
            marker.display()
        )),
        Err(error) => Err(format!("cannot inspect daemon install marker {}: {error}", marker.display())),
    }
}

/// Poll for a daemon started through the selected owner with a 10s deadline
/// (soft: the deadline is checked between probes, and a probe can block up to
/// HELLO_HANDSHAKE_TIMEOUT). Handshake errors are retried because the daemon is
/// expected to be in its startup window. The last error is surfaced if the
/// deadline expires without a successful handshake.
#[cfg(unix)]
async fn wait_for_daemon(socket_path: &Path, surface: Option<&SurfaceDeclaration>, owner: &str) -> Result<Arc<SocketDaemon>, String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut last_handshake_error: Option<String> = None;
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        match connect_existing_stateful(socket_path, surface).await {
            Ok(Some(daemon)) => return Ok(daemon),
            Ok(None) => {}
            Err(e) => last_handshake_error = Some(e),
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(match last_handshake_error {
                Some(e) => format!("{owner} started the daemon, but its handshake kept failing until the 10s deadline; last error: {e}"),
                None => format!("timed out waiting for {owner} to start the daemon (10s)"),
            });
        }
    }
}

#[cfg(unix)]
fn ensure_no_live_daemon_without_socket(state_dir: &Path, socket_path: &Path) -> Result<(), String> {
    use std::os::fd::AsRawFd;

    let lock_path = state_dir.join(flotilla_daemon_api::DAEMON_LIFECYCLE_LOCK_FILE);
    let file = match std::fs::OpenOptions::new().read(true).write(true).open(&lock_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("failed to inspect daemon lifecycle lock {}: {error}", lock_path.display())),
    };
    // SAFETY: `file` owns this descriptor for the duration of the flock calls.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        // SAFETY: the descriptor is still valid, and explicitly unlocking keeps
        // this read-only health probe from retaining daemon lifecycle authority.
        let _ = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::EWOULDBLOCK) || error.raw_os_error() == Some(libc::EAGAIN) {
        return Err(format!(
            "daemon process is alive (lifecycle lock {} is held), but its socket is missing or unreachable at {}: it is still starting, or must be restarted",
            lock_path.display(),
            socket_path.display()
        ));
    }
    Err(format!("failed to inspect daemon lifecycle lock {}: {error}", lock_path.display()))
}

/// Deadline for a listening daemon to complete the Hello handshake. Generous
/// for a local Unix socket; only a wedged or badly stalled daemon exceeds it.
const HELLO_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Connect to an existing socket and require the client Hello handshake.
///
/// `Ok(None)` means no daemon accepted the Unix-socket connection, so the
/// caller may ask its service to start one. Once connected, handshake failures are
/// returned verbatim: a live but incompatible daemon must not be mistaken for
/// a stale socket. The handshake is bounded — a daemon that accepts the
/// connection but never replies is reported as an error rather than hanging
/// the caller.
#[cfg(unix)]
async fn connect_existing_stateful(socket_path: &Path, surface: Option<&SurfaceDeclaration>) -> Result<Option<Arc<SocketDaemon>>, String> {
    let session = match connect_unix_message_session(socket_path).await {
        Ok(session) => session,
        Err(_) => return Ok(None),
    };
    from_session_stateful_bounded(socket_path, session, surface).await.map(Some)
}

#[cfg(not(unix))]
async fn connect_existing_stateful(socket_path: &Path, _surface: Option<&SurfaceDeclaration>) -> Result<Option<Arc<SocketDaemon>>, String> {
    connect_unix_message_session(socket_path).await?;
    Ok(None)
}

async fn from_session_stateful_bounded(
    socket_path: &Path,
    session: MessageSession,
    surface: Option<&SurfaceDeclaration>,
) -> Result<Arc<SocketDaemon>, String> {
    hello_within(&socket_path.display().to_string(), HELLO_HANDSHAKE_TIMEOUT, session, socket_interface(socket_path), surface).await
}

async fn hello_within(
    endpoint: &str,
    timeout: Duration,
    session: MessageSession,
    interface: Interface,
    surface: Option<&SurfaceDeclaration>,
) -> Result<Arc<SocketDaemon>, String> {
    let result = tokio::time::timeout(timeout, SocketDaemon::from_session_speaking(session, interface, surface.cloned())).await;
    match result {
        Ok(result) => result,
        Err(_) => Err(format!(
            "daemon at {endpoint} accepted the connection but did not complete the Hello handshake within {}s — it may be wedged; check or restart it",
            timeout.as_secs()
        )),
    }
}

async fn connect_running(endpoint: &DaemonEndpoint, surface: Option<&SurfaceDeclaration>) -> Result<Arc<SocketDaemon>, String> {
    match endpoint {
        DaemonEndpoint::Local(socket) => connect_existing_stateful(socket, surface).await?.ok_or_else(|| no_daemon_error(socket)),
        DaemonEndpoint::Tender(binding) => {
            let (reader, writer) = tokio::io::split(binding.open().await?);
            let session = stream_message_session(Tracked::new(reader), Tracked::new(writer));
            hello_within(&binding.to_string(), REMOTE_HELLO_HANDSHAKE_TIMEOUT, session, Interface::ClientSocket, surface)
                .await
                .map_err(|error| format!("cannot reach daemon at {binding}: {error}"))
        }
        DaemonEndpoint::Ssh(ssh) => connect_ssh(ssh, surface).await,
    }
}

/// Bound for the Hello handshake with a daemon on another host. Over SSH it
/// also covers connecting, authenticating and starting the remote bridge.
const REMOTE_HELLO_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// Connect through an SSH bridge. A failure reports what ssh said.
async fn connect_ssh(endpoint: &SshEndpoint, surface: Option<&SurfaceDeclaration>) -> Result<Arc<SocketDaemon>, String> {
    let (session, stderr) = endpoint.open()?;
    match hello_within(&endpoint.to_string(), REMOTE_HELLO_HANDSHAKE_TIMEOUT, session, Interface::ClientSocket, surface).await {
        Ok(daemon) => Ok(daemon),
        Err(error) => {
            // The failed handshake dropped the session, which kills ssh and
            // closes its stderr.
            let stderr = stderr.finish(Duration::from_secs(2)).await;
            if stderr.is_empty() {
                Err(format!("cannot reach daemon via {endpoint}: {error}"))
            } else {
                Err(format!("cannot reach daemon via {endpoint}: {error} (ssh: {stderr})"))
            }
        }
    }
}

/// Send a request on the wire and wait for the response.
///
/// Extracted as a free function so both the SocketDaemon methods and the
/// background recovery task can use it.
async fn send_request(
    session: &MessageSession,
    pending: &Mutex<HashMap<u64, oneshot::Sender<ResponseResult>>>,
    next_id: &AtomicU64,
    request: Request,
) -> Result<ResponseResult, String> {
    let id = next_id.fetch_add(1, Ordering::Relaxed);

    let (tx, rx) = oneshot::channel();

    {
        let mut map = pending.lock().await;
        map.insert(id, tx);
    }

    let msg = Message::Request { id, request };

    let write_result = session.write(msg).await;

    if let Err(e) = write_result {
        pending.lock().await.remove(&id);
        return Err(e);
    }

    match tokio::time::timeout(std::time::Duration::from_secs(30), rx).await {
        Ok(Ok(raw)) => Ok(raw),
        Ok(Err(_)) => {
            pending.lock().await.remove(&id);
            Err("request cancelled (sender dropped)".to_string())
        }
        Err(_) => {
            pending.lock().await.remove(&id);
            Err("request timed out after 30s".to_string())
        }
    }
}

fn encode_replay_cursors(last_seen: &HashMap<StreamKey, u64>) -> Vec<ReplayCursor> {
    last_seen.iter().map(|(stream, &seq)| ReplayCursor { stream: stream.clone(), seq }).collect()
}

fn into_success_response(result: ResponseResult) -> Result<Response, String> {
    match result {
        ResponseResult::Ok { response } => Ok(*response),
        ResponseResult::Err { message, .. } => Err(message),
    }
}

/// Shared state the background reader threads through event handling and gap
/// recovery: seq tracking, the query subscription set, in-flight recovery
/// buffers, the subscriber fan-out, and the request plumbing recovery needs.
#[derive(Clone, bon::Builder)]
struct EventContext {
    local_seqs: Arc<SeqMap>,
    subscribed_queries: Arc<QuerySet>,
    event_tx: broadcast::WeakSender<DaemonEvent>,
    wait_event_tx: broadcast::WeakSender<WaitEnd>,
    session: Arc<MessageSession>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<ResponseResult>>>>,
    next_id: Arc<AtomicU64>,
}

fn send_event(event_tx: &broadcast::WeakSender<DaemonEvent>, event: DaemonEvent) {
    if let Some(event_tx) = event_tx.upgrade() {
        let _ = event_tx.send(event);
    }
}

fn send_wait_event(event_tx: &broadcast::WeakSender<WaitEnd>, event: WaitEnd) {
    if let Some(event_tx) = event_tx.upgrade() {
        let _ = event_tx.send(event);
    }
}

/// Handle a daemon event in the background reader: update local seq tracking,
/// forward to TUI subscribers, and spawn gap recovery if needed.
///
/// This function is non-async and never blocks the reader loop. Gap recovery
/// is spawned on a separate task to avoid deadlocking the reader (which must
/// remain free to route the recovery response).
fn handle_event(event: DaemonEvent, ctx: &EventContext) {
    let EventContext { local_seqs, event_tx, wait_event_tx, .. } = ctx;
    match &event {
        DaemonEvent::HostRemoved { environment_id, seq } => {
            local_seqs.write().expect("sequence lock poisoned").insert(StreamKey::Host { environment_id: environment_id.clone() }, *seq);
            send_event(event_tx, event);
        }
        DaemonEvent::HostSnapshot(snap) => {
            let stream_key = StreamKey::Host { environment_id: snap.environment_id.clone() };
            local_seqs.write().expect("sequence lock poisoned").insert(stream_key, snap.seq);
            send_event(event_tx, event);
        }
        DaemonEvent::ResultSet(result_set) => {
            local_seqs.write().expect("sequence lock poisoned").insert(StreamKey::Query { query: result_set.query() }, result_set.seq);
            send_event(event_tx, event);
        }
        DaemonEvent::ResultDelta(delta) => {
            let query = delta.query();
            let seq = delta.seq;
            let stream_key = StreamKey::Query { query: query.clone() };
            let local_seq = local_seqs.read().expect("sequence lock poisoned").get(&stream_key).copied();

            match local_seq {
                Some(ls) if seq == ls + 1 => {
                    local_seqs.write().expect("sequence lock poisoned").insert(stream_key, seq);
                    debug!(%query, %seq, "applied result delta");
                    send_event(event_tx, event);
                }
                Some(ls) if seq <= ls => {
                    // Already covered by the current result set — e.g. a live
                    // delta that raced ahead of the subscribe replay. Ignore.
                    debug!(%query, local_seq = ls, %seq, "ignoring stale result delta");
                }
                _ => {
                    if let Some(ls) = local_seq {
                        warn!(%query, local_seq = ls, %seq, "result seq gap, resubscribing");
                    } else {
                        warn!(%query, %seq, "received result delta for unknown query, resubscribing");
                    }

                    let ctx = ctx.clone();
                    tokio::spawn(async move {
                        recover_query_gap(&ctx, &query).await;
                    });
                }
            }
        }
        DaemonEvent::RepoDelta(_)
        | DaemonEvent::RepoTracked(_)
        | DaemonEvent::RepoUntracked { .. }
        | DaemonEvent::RepoRefreshCompleted { .. }
        | DaemonEvent::CommandStarted { .. }
        | DaemonEvent::CommandFinished { .. }
        | DaemonEvent::CommandStepUpdate { .. } => {
            send_event(event_tx, event);
        }
        DaemonEvent::LeafFired(fire) => {
            send_wait_event(wait_event_tx, Ok(fire.clone()));
            send_event(event_tx, event);
        }
        DaemonEvent::LeafWaitFailed(failure) => {
            send_wait_event(wait_event_tx, Err(failure.clone()));
            send_event(event_tx, event);
        }
    }
}

/// Read one subscribed query's held cursor without walking sibling queries.
fn query_cursor(subscribed_queries: &QuerySet, local_seqs: &SeqMap, query: &QueryId) -> Option<QueryCursor> {
    let subscribed = subscribed_queries.read().expect("subscribed queries lock poisoned");
    if !subscribed.contains(query) {
        return None;
    }
    let seqs = local_seqs.read().expect("sequence lock poisoned");
    Some(QueryCursor { query: query.clone(), since: seqs.get(&StreamKey::Query { query: query.clone() }).copied() })
}

/// Seed local seq tracking from subscribe-replay result sets, monotonically —
/// a live event may have advanced a query's seq while the request was in
/// flight.
fn seed_query_seqs(local_seqs: &SeqMap, events: &[DaemonEvent]) {
    let mut seqs = local_seqs.write().expect("sequence lock poisoned");
    for event in events {
        if let DaemonEvent::ResultSet(result_set) = event {
            let key = StreamKey::Query { query: result_set.query() };
            seqs.entry(key).and_modify(|seq| *seq = (*seq).max(result_set.seq)).or_insert(result_set.seq);
        }
    }
}

/// Replay only the gapped query; recovery never changes connection interest.
async fn recover_query_gap(ctx: &EventContext, query: &QueryId) {
    let EventContext { local_seqs, subscribed_queries, event_tx, session, pending, next_id, .. } = ctx;
    let Some(cursor) = query_cursor(subscribed_queries, local_seqs, query) else {
        return;
    };
    let resp = send_request(session.as_ref(), pending, next_id, Request::RecoverQueries { queries: vec![cursor] }).await;

    match resp {
        Ok(result) => match into_success_response(result) {
            Ok(Response::RecoverQueries(events)) => {
                debug!(event_count = events.len(), "query gap recovery: got result sets");
                seed_query_seqs(local_seqs, &events);
                for event in events {
                    send_event(event_tx, event);
                }
            }
            Ok(other) => {
                error!(response = ?other, "query gap recovery: unexpected recover_queries response");
            }
            Err(e) => {
                error!(err = %e, "query gap recovery: recover_queries returned error response");
            }
        },
        Err(e) => {
            error!(err = %e, "query gap recovery: recover_queries request failed");
        }
    }
}

#[async_trait]
impl DaemonHandle for SocketDaemon {
    fn build_id(&self) -> Option<&str> {
        self.agreed.build_id.as_deref()
    }

    fn subscribe(&self) -> broadcast::Receiver<DaemonEvent> {
        match self.event_tx.upgrade() {
            Some(event_tx) => event_tx.subscribe(),
            None => {
                let (event_tx, receiver) = broadcast::channel(1);
                drop(event_tx);
                receiver
            }
        }
    }

    async fn list_repos(&self) -> Result<Vec<RepoInfo>, String> {
        match into_success_response(self.request(Request::ListRepos).await?)? {
            Response::ListRepos(repos) => Ok(repos),
            other => Err(format!("unexpected response for list_repos: {other:?}")),
        }
    }

    async fn execute(&self, command: Command) -> Result<u64, String> {
        self.execute_keyed(command, None).await
    }

    /// Execute a query command and return the result directly.
    ///
    /// The `session_id` parameter is ignored by `SocketDaemon` because cursor
    /// ownership uses the Hello-handshake session_id assigned on the server
    /// side. The parameter exists on the `DaemonHandle` trait for
    /// `InProcessDaemon`'s use, where there is no Hello handshake.
    async fn execute_query(&self, command: Command, _session_id: uuid::Uuid) -> Result<flotilla_protocol::commands::CommandValue, String> {
        match into_success_response(
            self.request(Request::Execute { command, request_key: None, trace_context: flotilla_tracing::inject() }).await?,
        )? {
            Response::QueryResult { value, .. } => Ok(value),
            Response::Execute { command_id } => Err(format!("expected QueryResult, got Execute response for command {command_id}")),
            other => Err(format!("unexpected response for query: {other:?}")),
        }
    }

    async fn cancel(&self, command_id: u64) -> Result<(), String> {
        match into_success_response(self.request(Request::Cancel { command_id }).await?)? {
            Response::Cancel => Ok(()),
            other => Err(format!("unexpected response for cancel: {other:?}")),
        }
    }

    async fn replay_since(&self, last_seen: &HashMap<StreamKey, u64>) -> Result<Vec<DaemonEvent>, String> {
        let last_seen = encode_replay_cursors(last_seen);
        let events = match into_success_response(self.request(Request::ReplaySince { last_seen }).await?)? {
            Response::ReplaySince(events) => events,
            other => return Err(format!("unexpected response for replay_since: {other:?}")),
        };

        // Seed local_seqs from replay events so the background reader
        // doesn't trigger spurious gap recovery for the first live delta.
        // Use monotonic update: a live event processed between subscribe and
        // replay_since may have already advanced the seq further.
        {
            let mut seqs = self.local_seqs.write().expect("sequence lock poisoned");
            for event in &events {
                let (stream_key, seq) = match event {
                    DaemonEvent::HostSnapshot(snap) => (StreamKey::Host { environment_id: snap.environment_id.clone() }, snap.seq),
                    DaemonEvent::HostRemoved { environment_id, seq } => (StreamKey::Host { environment_id: environment_id.clone() }, *seq),
                    DaemonEvent::RepoDelta(_)
                    | DaemonEvent::RepoTracked(_)
                    | DaemonEvent::RepoRefreshCompleted { .. }
                    | DaemonEvent::RepoUntracked { .. }
                    | DaemonEvent::CommandStarted { .. }
                    | DaemonEvent::CommandFinished { .. }
                    | DaemonEvent::CommandStepUpdate { .. }
                    | DaemonEvent::ResultSet(_)
                    | DaemonEvent::ResultDelta(_)
                    | DaemonEvent::LeafFired(_)
                    | DaemonEvent::LeafWaitFailed(_) => continue,
                };
                seqs.entry(stream_key).and_modify(|s| *s = (*s).max(seq)).or_insert(seq);
            }
        }
        self.initial_sync_complete.store(true, Ordering::Release);

        Ok(events)
    }

    async fn subscribe_queries(&self, _subscriber_id: uuid::Uuid, queries: &[QueryCursor]) -> Result<Vec<DaemonEvent>, String> {
        // A daemon that cannot read a query's name ends the connection: its views go without.
        let known = |query: &QueryId| *query != QueryId::FleetHosts || self.agreed.version >= CLIENT_READS_FLEET_HOSTS;
        let queries: Vec<QueryCursor> = queries.iter().filter(|cursor| known(&cursor.query)).cloned().collect();
        // Record the subscription before sending so a delta racing ahead of
        // the response finds the query known and recovery can re-subscribe.
        {
            let mut subscribed = self.subscribed_queries.write().expect("subscribed queries lock poisoned");
            *subscribed = queries.iter().map(|cursor| cursor.query.clone()).collect();
        }
        let events = match into_success_response(self.request(Request::SubscribeQueries { queries }).await?)? {
            Response::SubscribeQueries(events) => events,
            other => return Err(format!("unexpected response for subscribe_queries: {other:?}")),
        };
        seed_query_seqs(&self.local_seqs, &events);
        self.initial_sync_complete.store(true, Ordering::Release);
        Ok(events)
    }

    async fn recover_queries(&self, queries: &[QueryCursor]) -> Result<Vec<DaemonEvent>, String> {
        let events = match into_success_response(self.request(Request::RecoverQueries { queries: queries.to_vec() }).await?)? {
            Response::RecoverQueries(events) => events,
            other => return Err(format!("unexpected response for recover_queries: {other:?}")),
        };
        seed_query_seqs(&self.local_seqs, &events);
        Ok(events)
    }

    async fn unsubscribe_queries(&self, _subscriber_id: uuid::Uuid) {
        // The server owns this SocketDaemon connection's subscriber identity
        // and tears it down when the connection closes.
    }

    async fn fetch_more(&self, query: &QueryId) -> Result<(), String> {
        match into_success_response(self.request(Request::FetchMore { query: query.clone() }).await?)? {
            Response::FetchMore => Ok(()),
            other => Err(format!("unexpected response for fetch-more: {other:?}")),
        }
    }

    async fn get_status(&self) -> Result<StatusResponse, String> {
        match into_success_response(self.request(Request::GetStatus).await?)? {
            Response::GetStatus(status) => Ok(status),
            other => Err(format!("unexpected response for get_status: {other:?}")),
        }
    }
}

#[cfg(all(test, unix))]
#[path = "lib/tests.rs"]
mod tests;

#[cfg(all(test, unix))]
#[path = "lib/connect_tests.rs"]
mod connect_tests;

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    // Windows clients refuse local daemon access without deleting a stale
    // socket or leaving anything on disk (#2468).
    #[tokio::test]
    async fn local_connection_is_refused_and_preserves_socket() {
        let dir = tempfile::tempdir().expect("tempdir");
        let socket = dir.path().join("flotilla.sock");
        std::fs::write(&socket, "sentinel").expect("seed socket path");
        let surface = SurfaceDeclaration::focal_for_namespace("test");
        let refused = connect_client(&DaemonEndpoint::Local(socket.clone()), dir.path(), dir.path(), false, surface).await;
        assert!(refused.is_err(), "local daemon connection must be refused");
        assert_eq!(std::fs::read_to_string(&socket).expect("socket preserved"), "sentinel");
        assert_eq!(std::fs::read_dir(dir.path()).expect("entries").count(), 1);
    }
}
