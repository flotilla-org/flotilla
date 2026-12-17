//! The main socket's callers through a real `DaemonServer` with the account's Tender beside it: a
//! process of this machine is still the user, and a connection from a client socket Tender does not
//! name is refused, not taken for the user.

use std::{path::PathBuf, thread::JoinHandle};

use flotilla_protocol::{Message, Request, Response, ResponseResult};
use flotilla_test_support::TestSocketDir;
use flotilla_transport::message::{unix_message_session, MessageSession};
use tender::daemon::{Daemon, Paths};
use tokio::sync::oneshot;

use super::super::DaemonServer;
use super::{complete_client_hello, current_client_hello, ok_response, read_session_message, test_config_store};
use flotilla_discovery_testkit::fake_discovery;

/// Tender on a thread and runtime of its own, as its own process runs beside flotillad.
struct Tender {
    runtime: PathBuf,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Tender {
    fn start(root: &std::path::Path) -> Self {
        let paths = Paths { config: root.join("config"), state: root.join("state"), runtime: root.join("run") };
        let runtime = paths.runtime.clone();
        let (stop, stopped) = oneshot::channel();
        let (started, ready) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("Tender's runtime");
            runtime.block_on(async move {
                let daemon = Daemon::start(paths).await.expect("Tender starts");
                started.send(()).expect("the test waits");
                let _ = stopped.await;
                daemon.shutdown().await;
            });
        });
        ready.recv().expect("Tender started");
        Self { runtime, stop: Some(stop), thread: Some(thread) }
    }
}

impl Drop for Tender {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Fixture {
    socket: PathBuf,
    server: tokio::task::JoinHandle<Result<(), String>>,
    sockets: TestSocketDir,
    _tender: Tender,
    _tmp: tempfile::TempDir,
}

impl Fixture {
    async fn start() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sockets = TestSocketDir::new();
        let tender = Tender::start(&sockets.path().join("t"));
        let socket = sockets.socket_path("main.sock");
        let config = test_config_store(tmp.path().join("config"));
        let server = DaemonServer::new(Vec::new(), config, fake_discovery(false), socket.clone(), std::time::Duration::from_secs(3600))
            .await
            .expect("create daemon server")
            .with_tender_runtime(Ok(tender.runtime.clone()));
        let server = tokio::spawn(server.run());
        while !socket.exists() {
            tokio::task::yield_now().await;
        }
        Self { socket, server, sockets, _tender: tender, _tmp: tmp }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

// A process of this machine connects without naming its socket, and is the user, as before Tender.
#[tokio::test(start_paused = true)]
async fn a_local_caller_on_the_main_socket_is_the_user() {
    let fixture = Fixture::start().await;
    let session = unix_message_session(tokio::net::UnixStream::connect(&fixture.socket).await.expect("connect"));
    complete_client_hello(&session).await;
    session.write(Message::Request { id: 7, request: Request::ListRepos }).await.expect("write request");
    assert!(matches!(ok_response(read_session_message(&session).await, 7), Response::ListRepos(_)));
}

// A connection from a named socket is Tender's; one Tender does not name is refused at its Hello,
// saying why, and never served as the user.
#[tokio::test(start_paused = true)]
async fn a_caller_tender_does_not_name_is_refused() {
    let fixture = Fixture::start().await;
    let client = tokio::net::UnixSocket::new_stream().expect("client socket");
    let named = fixture.sockets.socket_path("caller.sock");
    client.bind(&named).expect("bind the client socket");
    let session: MessageSession = unix_message_session(client.connect(&fixture.socket).await.expect("connect"));
    session.write(current_client_hello()).await.expect("write hello");
    let Message::Response { response, .. } = read_session_message(&session).await else { panic!("a refusal, not a Hello") };
    let ResponseResult::Err { message, .. } = *response else { panic!("refused") };
    assert_eq!(message, format!("the caller at {} is refused: this host's Tender instance names no caller there", named.display()));
    assert!(session.read().await.map_or(true, |next| next.is_none()), "nothing more is served");
}

// An HTTP request from a client socket Tender does not name is answered 403 with why, its request
// read first, so the caller sees the refusal rather than a reset connection.
#[tokio::test(start_paused = true)]
async fn an_http_caller_tender_does_not_name_is_answered_403_with_why() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let fixture = Fixture::start().await;
    let client = tokio::net::UnixSocket::new_stream().expect("client socket");
    let named = fixture.sockets.socket_path("http-caller.sock");
    client.bind(&named).expect("bind the client socket");
    let mut stream = client.connect(&fixture.socket).await.expect("connect");
    stream.write_all(b"GET /v1/hello HTTP/1.1\r\nHost: flotilla.local\r\nAccept: application/json\r\n\r\n").await.expect("request");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.expect("the refusal, not a reset");
    let response = String::from_utf8(response).expect("UTF-8");
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    let reason = format!("the caller at {} is refused: this host's Tender instance names no caller there", named.display());
    assert!(response.ends_with(&serde_json::json!({ "message": reason }).to_string()), "{response}");
}
