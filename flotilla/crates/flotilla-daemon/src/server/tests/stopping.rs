//! What a daemon that stops does with the crews' requests that have reached its environment sockets.

use std::{
    io::Write as _,
    path::{Path, PathBuf},
};

use flotilla_protocol::{DaemonHostPath, EnvironmentId};
use flotilla_test_support::TestSocketDir;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::UnixStream,
    sync::{watch, Semaphore},
};

use super::super::{EnvironmentFrontDoor, HookEndpoint};
use super::*;

const REQUEST: &[u8] = b"POST /hook HTTP/1.1\r\nHost: flotilla\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

/// A daemon's front door with one environment's socket, whose every request waits to be released.
struct Door {
    door: EnvironmentFrontDoor,
    socket: PathBuf,
    stopping: watch::Sender<bool>,
    /// A permit for each request that has begun.
    begun: Arc<Semaphore>,
    release: Arc<Semaphore>,
    _alias: crate::server::environment_sockets::SocketAliasGuard,
    _state: (tempfile::TempDir, TestSocketDir),
}

impl Door {
    async fn open() -> Self {
        let (config, daemon) = empty_daemon().await;
        let sockets = TestSocketDir::new();
        let directory = DaemonHostPath::new(sockets.path().join("env"));
        let alias = crate::server::environment_sockets::SocketAliasGuard::new(&directory);
        let (stopping, shutdown) = watch::channel(false);
        let mut door = EnvironmentFrontDoor::for_daemon(&daemon, HookEndpoint::default(), directory, shutdown);
        let (begun, release) = (Arc::new(Semaphore::new(0)), Arc::new(Semaphore::new(0)));
        let handling = (Arc::clone(&begun), Arc::clone(&release));
        door.http_router = axum::Router::new().fallback(move || {
            let (begun, release) = handling.clone();
            async move {
                begun.add_permits(1);
                release.acquire().await.expect("released").forget();
                "answered"
            }
        });
        let socket = door.socket_service().prepare_agent_forward(EnvironmentId::new("vessel")).await.expect("the vessel's socket");
        let socket = socket.as_path().to_path_buf();
        Self { door, socket, stopping, begun, release, _alias: alias, _state: (config, sockets) }
    }

    /// A request the daemon is working on.
    async fn begun(&self) -> UnixStream {
        let mut crew = UnixStream::connect(&self.socket).await.expect("connect");
        crew.write_all(REQUEST).await.expect("request");
        self.begun.acquire().await.expect("begun").forget();
        crew
    }
}

/// A request made while the daemon runs nothing, so its connection has not been accepted.
fn made_unseen(socket: &Path) -> UnixStream {
    let mut crew = std::os::unix::net::UnixStream::connect(socket).expect("connect");
    crew.write_all(REQUEST).expect("request");
    crew.set_nonblocking(true).expect("nonblocking");
    UnixStream::from_std(crew).expect("a stream")
}

async fn answer(mut crew: UnixStream) -> String {
    let mut answer = String::new();
    // A connection cut off may be reset rather than ended.
    let _ = crew.read_to_string(&mut answer).await;
    answer
}

#[tokio::test]
async fn requests_that_reached_the_daemon_are_answered_as_it_stops() {
    let door = Door::open().await;
    let begun = door.begun().await;
    let unseen = made_unseen(&door.socket);
    door.stopping.send_replace(true);
    // Once the socket has seen the stop, with the first request still under way.
    let release = async {
        tokio::task::yield_now().await;
        door.release.add_permits(2);
    };
    let (begun, unseen, (), ()) = tokio::join!(answer(begun), answer(unseen), release, door.door.drained());
    for answer in [begun, unseen] {
        assert!(answer.starts_with("HTTP/1.1 200") && answer.ends_with("answered"), "{answer:?}");
    }
}

// A request that never ends, such as a watch, holds up the stop no longer than the deadline.
#[tokio::test]
async fn a_request_that_does_not_end_is_cut_off_at_the_drain_deadline() {
    let door = Door::open().await;
    let begun = door.begun().await;
    tokio::time::pause();
    let stopped = tokio::time::Instant::now();
    door.stopping.send_replace(true);
    door.door.drained().await;
    assert_eq!(answer(begun).await, "");
    assert!(stopped.elapsed() <= crate::server::HTTP_DRAIN_DEADLINE + Duration::from_millis(10), "{:?}", stopped.elapsed());
}

// A daemon whose server is gone without a stop, as a crash leaves it, answers nothing more.
#[tokio::test]
async fn a_server_that_is_gone_answers_nothing() {
    let Door { door, stopping, socket, _alias, _state, .. } = Door::open().await;
    let unseen = made_unseen(&socket);
    drop(stopping);
    door.drained().await;
    assert_eq!(answer(unseen).await, "");
}
