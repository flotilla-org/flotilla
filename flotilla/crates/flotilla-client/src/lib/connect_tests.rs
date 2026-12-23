//! What a client does when it reaches this host's daemon, and when none listens.
use std::{fs, path::PathBuf};

use super::*;

/// A short config directory with its state directory and socket directory; the socket is absent.
struct Machine {
    _dir: flotilla_test_support::TestSocketDir,
    config: PathBuf,
    state: PathBuf,
    socket: PathBuf,
}

impl Machine {
    fn new() -> Self {
        let dir = flotilla_test_support::TestSocketDir::new();
        let config = dir.path().join("c");
        let state = dir.path().join("s");
        fs::create_dir_all(config.join("run")).expect("socket parent");
        fs::create_dir_all(&state).expect("state directory");
        let socket = flotilla_paths::path_policy::daemon_socket_path(&config);
        Self { _dir: dir, config, state, socket }
    }

    async fn connect(&self, ask_service: &AskService) -> Result<Arc<SocketDaemon>, String> {
        let surface = SurfaceDeclaration::focal_for_namespace("test");
        connect_or_ask_service(&self.socket, &self.config, &self.state, &surface, ask_service).await
    }

    async fn refusal(&self, ask_service: &AskService) -> String {
        match self.connect(ask_service).await {
            Ok(_) => panic!("nothing listens"),
            Err(error) => error,
        }
    }

    fn installing(&self) -> PathBuf {
        let marker = self.config.join("run").join(flotilla_daemon_api::DAEMON_INSTALL_MARKER_FILE);
        fs::write(&marker, "installer").expect("marker");
        marker
    }

    fn files(&self) -> Vec<PathBuf> {
        let list = |dir: &Path| fs::read_dir(dir).expect("entries").map(|entry| entry.expect("entry").path()).collect::<Vec<_>>();
        [list(&self.config), list(&self.config.join("run")), list(&self.state)].concat()
    }
}

/// Stands in for the daemon process: a real socket and handshake for one client.
fn listen(socket: &Path) -> tokio::task::JoinHandle<()> {
    let listener = tokio::net::UnixListener::bind(socket).expect("bind test daemon");
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept client");
        let session = flotilla_transport::message::unix_message_session(stream);
        assert!(matches!(session.read().await.expect("client hello"), Some(Message::Hello { .. })));
        session
            .write(Message::Hello {
                protocol_version: Interface::ClientSocket.range().current,
                oldest_version: None,
                node_id: NodeId::new("daemon"),
                display_name: flotilla_protocol::hello_display_name("daemon", build_id()),
                session_id: uuid::Uuid::nil(),
                connection_role: Some(ConnectionRole::Client),
                surface: None,
                crew_claims: Default::default(),
            })
            .await
            .expect("daemon hello");
        std::future::pending::<()>().await;
    })
}

fn no_service(_: &Path, _: &Path, _: &Path) -> Result<Option<&'static str>, String> {
    Ok(None)
}

// With nothing listening and no service, the client says so, names both ways on, and leaves
// nothing on disk.
#[tokio::test]
async fn no_daemon_and_no_service_names_the_two_ways_on() {
    let machine = Machine::new();
    let before = machine.files();
    let error = machine.refusal(&no_service).await;
    for said in ["no flotillad runs on this machine", "`flotilla daemon`", "service", "--daemon", "FLOTILLA_DAEMON"] {
        assert!(error.contains(said), "{said}: {error}");
    }
    assert_eq!(machine.files(), before, "the client left something behind");
}

// The installed service that owns the daemon is asked to start it, and the client connects once
// it listens; one that never does is named.
#[tokio::test(start_paused = true)]
async fn the_installed_service_is_asked_to_start_the_daemon() {
    let machine = Machine::new();
    let listener = std::sync::Mutex::new(None);
    let listener = Arc::new(listener);
    let started = Arc::clone(&listener);
    let connected = machine
        .connect(&move |socket: &Path, _: &Path, _: &Path| {
            *started.lock().expect("listener") = Some(listen(socket));
            Ok(Some("systemd unit"))
        })
        .await;
    assert!(connected.is_ok(), "the started daemon is reached: {:?}", connected.err());
    listener.lock().expect("listener").take().expect("asked").abort();

    let silent = Machine::new();
    let error = silent.refusal(&|_: &Path, _: &Path, _: &Path| Ok(Some("launchd agent"))).await;
    assert!(error.contains("timed out waiting for launchd agent"), "{error}");
}

// During an install a running daemon is still reached, for the installer's own checks, and an
// absent one is not asked for: its service would start the old generation.
#[tokio::test]
async fn an_install_in_progress_refuses_to_ask_the_service() {
    let machine = Machine::new();
    let marker = machine.installing();
    let never = |_: &Path, _: &Path, _: &Path| panic!("the service was asked during an install");
    let error = machine.refusal(&never).await;
    assert!(error.contains("install in progress") && error.contains(&marker.display().to_string()), "{error}");
    assert!(error.contains("rerun fleet-install to recover its install window"), "{error}");

    let listener = listen(&machine.socket);
    let connected = machine.connect(&never).await;
    assert!(connected.is_ok(), "the running daemon stays reachable: {:?}", connected.err());
    listener.abort();
}

// A daemon holds its lifecycle lock before it publishes a socket. In that window a client says the
// process is alive, not that none runs, and a stop reports it unreachable; once the lock is
// released both see none.
#[tokio::test]
async fn a_daemon_without_a_socket_is_not_taken_for_an_absent_one() {
    use std::os::fd::AsRawFd;
    let machine = Machine::new();
    let path = machine.state.join(flotilla_daemon_api::DAEMON_LIFECYCLE_LOCK_FILE);
    let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).expect("lock file");
    // SAFETY: the file owns the descriptor throughout this test.
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
    let error = machine.refusal(&no_service).await;
    assert!(error.contains("daemon process is alive"), "{error}");
    let error = shutdown_existing_or_absent(&machine.socket, &machine.state).await.expect_err("startup must not report stopped");
    assert!(error.contains("daemon is starting or unreachable; retry shutdown"), "{error}");
    // Unlocked, not only closed: a child another test forks holds a copy of the descriptor until it
    // execs.
    // SAFETY: as above.
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_UN) }, 0);
    assert!(machine.refusal(&no_service).await.contains("no flotillad runs"));
    assert_eq!(shutdown_existing_or_absent(&machine.socket, &machine.state).await, Ok(ShutdownOutcome::NotRunning));
}
