//! A daemon's front door as another home's daemon calls it: its main socket, HTTP or the framed
//! client protocol. On the main socket the caller is the one flotillad's server names: another
//! host's flotillad through a Tender Binding, or this machine's user. A routing topology's
//! doors pass no Tender: each is served to the one host it is bound for.

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use async_trait::async_trait;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon::{
    fleet_members::FleetMembers,
    runtime::front_door_call::{FrontDoorCalls, FrontDoors},
    server::{
        account_caller, build_remote_command_router, connection_preface, home_account_caller, main_socket_caller, person_caller,
        refuse_client_session, refuse_main_socket, speaks_http, MainHttp, MainSocketCaller, RemoteCommandRouter, GIVES_BACK_ONLY,
    },
};
use flotilla_transport::{message::MessageSession, traffic::Tracked};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{mpsc, watch, Notify},
};

/// Serves one client session of `daemon`'s main socket until it ends, the caller acting as the user.
pub async fn serve_session(session: MessageSession, daemon: Arc<InProcessDaemon>) {
    let router = build_remote_command_router(&daemon);
    serve_session_as(session, daemon, router, MainSocketCaller::Local).await;
}

/// Serves one client session of `daemon`'s main socket until it ends, the caller acting as the user,
/// as another host's flotillad or as a person of the fleet.
async fn serve_session_as(session: MessageSession, daemon: Arc<InProcessDaemon>, router: RemoteCommandRouter, caller: MainSocketCaller) {
    let (_shutdown, shutdown_rx) = watch::channel(false);
    let (shutdown_request_tx, _shutdown_requests) = mpsc::unbounded_channel();
    let caller = match caller {
        MainSocketCaller::Person(person) => person_caller(person),
        MainSocketCaller::Host(host) => home_account_caller(&daemon, host).await,
        MainSocketCaller::Local => account_caller(&daemon).await,
        MainSocketCaller::GivingBack(_) => return refuse_client_session(session, GIVES_BACK_ONLY.to_owned()).await,
    };
    flotilla_daemon::server::handle_client_session_with_caller(
        session,
        daemon,
        shutdown_request_tx,
        shutdown_rx,
        router,
        Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        Arc::new(Notify::new()),
        flotilla_agent::shared_in_memory_agent_state_store(),
        None,
        caller,
    )
    .await;
}

/// Serves `daemon`'s main socket on `listener`, one session per connection, HTTP with `http`,
/// each caller named as flotillad's server names it with the account's Tender runtime directory
/// `tender` and the fleet's designation. While `unanswering` is set, each connection is closed
/// unanswered. One sent a name in `lacks` is closed, as by a build that cannot read it. Its connections close with it, as a daemon's do when its process ends.
pub async fn serve_socket(
    listener: tokio::net::UnixListener,
    daemon: Arc<InProcessDaemon>,
    http: MainHttp,
    tender: Result<PathBuf, String>,
    unanswering: watch::Receiver<bool>,
    lacks: &'static [&'static str],
) {
    let tender = Arc::new(tender);
    let members = FleetMembers::new(Arc::clone(&daemon));
    let mut connections = tokio::task::JoinSet::new();
    while let Ok((stream, _)) = listener.accept().await {
        while connections.try_join_next().is_some() {}
        if *unanswering.borrow() {
            continue;
        }
        let (daemon, http, tender, members) = (Arc::clone(&daemon), http.clone(), Arc::clone(&tender), members.clone());
        connections.spawn(async move {
            let caller = match main_socket_caller(&stream, &tender, &members).await {
                Ok(caller) => caller,
                Err(reason) => return refuse_main_socket(stream, reason).await,
            };
            let stream = if lacks.is_empty() { stream } else { without(stream, lacks) };
            caller.clone().serving(serve_connection(stream, daemon, &http, caller)).await;
        });
    }
}

/// `stream`, closed once its caller sends one of `names`.
fn without(stream: tokio::net::UnixStream, names: &'static [&'static str]) -> tokio::net::UnixStream {
    let (served, relay) = tokio::net::UnixStream::pair().expect("a socket pair");
    let (mut from_caller, mut to_caller) = tokio::io::split(Tracked::new(stream));
    let (mut from_daemon, mut to_daemon) = tokio::io::split(Tracked::new(relay));
    let read = async move {
        let (mut sent, mut piece) = (Vec::new(), vec![0; 64 * 1024]);
        while let Ok(length @ 1..) = from_caller.read(&mut piece).await {
            sent.extend_from_slice(&piece[..length]);
            if let Some(name) = names.iter().find(|name| sent.windows(name.len()).any(|bytes| bytes == name.as_bytes())) {
                tracing::error!(name, "an older build was sent a name it does not have");
                return;
            }
            // A name may end in the next piece.
            let longest = names.iter().map(|name| name.len()).max().unwrap_or_default();
            sent.drain(..sent.len().saturating_sub(longest));
            if to_daemon.write_all(&piece[..length]).await.is_err() {
                return;
            }
        }
        // The caller ended its half alone: the answer still goes back.
        let _ = to_daemon.shutdown().await;
        std::future::pending().await
    };
    let written = async move {
        let _ = tokio::io::copy(&mut from_daemon, &mut to_caller).await;
    };
    tokio::spawn(async move {
        tokio::select! {
            () = read => {}
            () = written => {}
        }
    });
    served
}

/// Serves one connection to `daemon`'s main socket, HTTP or framed, to `caller`.
async fn serve_connection(mut stream: tokio::net::UnixStream, daemon: Arc<InProcessDaemon>, http: &MainHttp, caller: MainSocketCaller) {
    let Some(first_byte) = connection_preface(&mut stream).await else { return };
    if speaks_http(first_byte) {
        let _ = http.serve(stream, first_byte, caller).await;
        return;
    }
    let session = flotilla_transport::message::unix_message_session_with_prefix(stream, vec![first_byte]);
    serve_session_as(session, daemon, http.commands(), caller).await;
}

/// Serves the HTTP of a daemon's main socket on `listener` with `http`, each caller this
/// machine's user. Its connections close with it, as a daemon's do when it exits.
pub async fn serve_http(listener: tokio::net::UnixListener, http: MainHttp) {
    let mut connections = tokio::task::JoinSet::new();
    while let Ok((stream, _)) = listener.accept().await {
        while connections.try_join_next().is_some() {}
        connections.spawn(serve_http_stream(stream, http.clone()));
    }
}

/// Serves one HTTP connection to a daemon's main socket with `http`, its caller this machine's user.
pub(crate) async fn serve_http_stream(mut stream: tokio::net::UnixStream, http: MainHttp) {
    let Some(first_byte) = connection_preface(&mut stream).await else { return };
    let _ = http.serve(stream, first_byte, MainSocketCaller::Local).await;
}

/// Serves a home's HTTP front door, its main socket's router `http`, on `listener` to `caller`'s
/// flotillad, as a Tender Binding of it on `caller`'s machine relays each connection.
pub async fn serve_http_door(listener: tokio::net::UnixListener, http: MainHttp, caller: flotilla_protocol::CallerHost) {
    while let Ok((mut stream, _)) = listener.accept().await {
        let (http, caller) = (http.clone(), caller.clone());
        tokio::spawn(async move {
            let Some(first_byte) = connection_preface(&mut stream).await else { return };
            let _ = http.serve(stream, first_byte, MainSocketCaller::Host(caller)).await;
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

/// Invokes `verb` on `subject` through `POST /verbs/{verb}` on the main socket at `socket`, as
/// `flotilla convoy abandon` and `convoy resume --prompt` do for an operator on this host, and
/// returns the answer's status and JSON body.
pub async fn invoke_verb(socket: &std::path::Path, verb: &str, subject: &str, params: serde_json::Value) -> (u16, serde_json::Value) {
    invoke_verb_as(socket, verb, subject, params, &uuid::Uuid::new_v4().to_string()).await
}

/// [`invoke_verb`] on several `subjects` in one invocation.
pub async fn invoke_verb_on(
    socket: &std::path::Path,
    verb: &str,
    subjects: &[&str],
    params: serde_json::Value,
) -> (u16, serde_json::Value) {
    post_invocation(socket, verb, subjects, params, &uuid::Uuid::new_v4().to_string()).await
}

/// [`invoke_verb`] under the caller's `invocation` id, as a caller repeating an invocation sends it.
pub async fn invoke_verb_as(
    socket: &std::path::Path,
    verb: &str,
    subject: &str,
    params: serde_json::Value,
    invocation: &str,
) -> (u16, serde_json::Value) {
    post_invocation(socket, verb, &[subject], params, invocation).await
}

async fn post_invocation(
    socket: &std::path::Path,
    verb: &str,
    subjects: &[&str],
    params: serde_json::Value,
    invocation: &str,
) -> (u16, serde_json::Value) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let invocation = serde_json::json!({ "invocation": invocation, "subjects": subjects, "params": params });
    let body = serde_json::to_vec(&invocation).expect("an invocation is JSON");
    let stream = tokio::net::UnixStream::connect(socket).await.expect("connect to the main socket");
    let mut stream = flotilla_transport::traffic::Tracked::new(stream);
    let head = format!(
        "POST /verbs/{verb} HTTP/1.1\r\nHost: flotilla.local\r\nAccept: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.expect("send request head");
    stream.write_all(&body).await.expect("send request body");
    let mut response = Vec::new();
    // Past the longest a verb holds its answer: `convoy.wait`'s 180 seconds.
    tokio::time::timeout(std::time::Duration::from_secs(240), stream.read_to_end(&mut response))
        .await
        .expect("an answer in time")
        .expect("read the answer");
    let split = response.windows(4).position(|window| window == b"\r\n\r\n").expect("response head");
    let head = String::from_utf8_lossy(&response[..split]).to_ascii_lowercase();
    assert!(!head.contains("transfer-encoding: chunked"), "a JSON answer has a length: {head}");
    let status = head.split_whitespace().nth(1).and_then(|code| code.parse().ok()).expect("status code");
    let body = &response[split + 4..];
    let json = serde_json::from_slice(body).unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(body).into_owned()));
    (status, json)
}
