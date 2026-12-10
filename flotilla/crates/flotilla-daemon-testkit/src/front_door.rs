//! A daemon's front door as another home's daemon calls it: its main socket, HTTP or the framed
//! client protocol. On the main socket the caller is the one flotillad's server names: another
//! host's flotillad through a Tender Binding, or this machine's user. A routing topology's
//! doors pass no Tender: each is served to the one host it is bound for.

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use async_trait::async_trait;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon::{
    peer::PeerManager,
    runtime::front_door_call::{FrontDoorCalls, FrontDoors},
    server::{
        build_remote_command_router, connection_preface, main_socket_caller, refuse_main_socket, speaks_http, MainHttp, MainSocketCaller,
        PeerConnectionEvent,
    },
};
use flotilla_protocol::{CommandCaller, PrincipalRef};
use flotilla_transport::message::MessageSession;
use tokio::sync::{mpsc, watch, Notify};

/// Serves one client session of `daemon`'s main socket until it ends, the caller acting as the user.
pub async fn serve_session(session: MessageSession, daemon: Arc<InProcessDaemon>) {
    serve_session_as(session, daemon, None).await;
}

/// Serves one client session of `daemon`'s main socket until it ends, the caller acting as the user
/// or, with `host`, as that host's flotillad.
async fn serve_session_as(session: MessageSession, daemon: Arc<InProcessDaemon>, host: Option<flotilla_protocol::CallerHost>) {
    let peer_manager = Arc::new(tokio::sync::Mutex::new(PeerManager::new(daemon.node_id().clone())));
    let router = build_remote_command_router(&daemon, &peer_manager);
    let (_shutdown, shutdown_rx) = watch::channel(false);
    let (shutdown_request_tx, _shutdown_requests) = mpsc::unbounded_channel();
    let (inbound_peer_tx, _inbound_peers) = mpsc::channel(16);
    let (peer_connected_tx, _peer_connections) = mpsc::unbounded_channel::<PeerConnectionEvent>();
    let namespace = daemon.provisioning_namespace().await;
    let caller = CommandCaller { principal_ref: PrincipalRef::implicit_for_namespace(&namespace), process: None, crew: None, host };
    flotilla_daemon::server::handle_client_session_with_caller(
        session,
        daemon,
        shutdown_request_tx,
        shutdown_rx,
        inbound_peer_tx,
        peer_manager,
        router,
        Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        Arc::new(Notify::new()),
        peer_connected_tx,
        flotilla_agent::shared_in_memory_agent_state_store(),
        None,
        Some(caller),
    )
    .await;
}

/// Serves `daemon`'s main socket on `listener`, one session per connection, HTTP with `http`,
/// each caller named as flotillad's server names it with the account's Tender runtime directory
/// `tender`. While `unanswering` is set, each connection is closed unanswered.
pub async fn serve_socket(
    listener: tokio::net::UnixListener,
    daemon: Arc<InProcessDaemon>,
    http: MainHttp,
    tender: Result<PathBuf, String>,
    unanswering: watch::Receiver<bool>,
) {
    let tender = Arc::new(tender);
    while let Ok((stream, _)) = listener.accept().await {
        if *unanswering.borrow() {
            continue;
        }
        let (daemon, http, tender) = (Arc::clone(&daemon), http.clone(), Arc::clone(&tender));
        tokio::spawn(async move {
            let host = match main_socket_caller(&stream, &tender).await {
                Ok(MainSocketCaller::Local) => None,
                Ok(MainSocketCaller::Host(host)) => Some(host),
                Err(reason) => return refuse_main_socket(stream, reason).await,
            };
            serve_connection(stream, daemon, &http, host).await;
        });
    }
}

/// Serves one connection to `daemon`'s main socket, HTTP or framed, to `host`'s flotillad or, with
/// none, to this machine's user.
async fn serve_connection(
    mut stream: tokio::net::UnixStream,
    daemon: Arc<InProcessDaemon>,
    http: &MainHttp,
    host: Option<flotilla_protocol::CallerHost>,
) {
    let Some(first_byte) = connection_preface(&mut stream).await else { return };
    if speaks_http(first_byte) {
        let _ = http.serve(stream, first_byte, host).await;
        return;
    }
    let session = flotilla_transport::message::unix_message_session_with_prefix(stream, vec![first_byte]);
    serve_session_as(session, daemon, host).await;
}

/// Serves the HTTP of a daemon's main socket on `listener` with `http`, each caller this
/// machine's user.
pub async fn serve_http(listener: tokio::net::UnixListener, http: MainHttp) {
    while let Ok((mut stream, _)) = listener.accept().await {
        let http = http.clone();
        tokio::spawn(async move {
            let Some(first_byte) = connection_preface(&mut stream).await else { return };
            let _ = http.serve(stream, first_byte, None).await;
        });
    }
}

/// Serves a home's HTTP front door, its main socket's router `http`, on `listener` to `caller`'s
/// flotillad, as a Tender Binding of it on `caller`'s machine relays each connection.
pub async fn serve_http_door(listener: tokio::net::UnixListener, http: MainHttp, caller: flotilla_protocol::CallerHost) {
    while let Ok((mut stream, _)) = listener.accept().await {
        let (http, caller) = (http.clone(), caller.clone());
        tokio::spawn(async move {
            let Some(first_byte) = connection_preface(&mut stream).await else { return };
            let _ = http.serve(stream, first_byte, Some(caller)).await;
        });
    }
}

/// Other homes' front doors at the sockets a topology serves them on, one per home.
pub struct SocketDoors(pub HashMap<String, PathBuf>);

#[async_trait]
impl FrontDoors for SocketDoors {
    async fn door(&self, home: &str) -> Result<PathBuf, String> {
        self.0.get(home).cloned().ok_or_else(|| format!("{home}'s front door: no daemon of the topology is homed there"))
    }
}

/// Installs on `daemon` the way to other homes through `doors`. A daemon composed with its
/// runtime already calls through Tender, and keeps that.
pub fn install_socket_doors(daemon: &Arc<InProcessDaemon>, doors: HashMap<String, PathBuf>) {
    let _ = daemon.install_owner_calls(Arc::new(FrontDoorCalls::new(daemon, Arc::new(SocketDoors(doors)))));
}
