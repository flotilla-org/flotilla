//! `flotilla attach` against daemons run as `flotillad` runs, each with its account's Tender: the
//! facet a reference selects, viewed over this host's Binding of its Cleat daemon's publication.
//! The cleat client and daemon are stand-ins speaking one line each over the real sockets.
#![cfg(unix)]

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use flotilla_cli::frontend::attach::{view, Attach, Ended, Reach, Seat, TerminalClient};
use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::CrewMix;
use flotilla_protocol::commands::AttachMode;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
};

/// A cleat client that sends the session it opens and reads its daemon's one-line greeting.
#[derive(Default)]
struct StandInClient {
    greetings: Arc<Mutex<Vec<String>>>,
    stopped: Arc<Mutex<bool>>,
    refuses_take: bool,
}

struct StandInSeat {
    lines: BufReader<UnixStream>,
    stopped: Arc<Mutex<bool>>,
}

#[async_trait(?Send)]
impl TerminalClient for StandInClient {
    fn name(&self) -> &str {
        "stand-in"
    }

    fn supports(&self, mode: AttachMode) -> bool {
        !(self.refuses_take && mode == AttachMode::Take)
    }

    async fn open(&self, socket: &Path, session: &str, _mode: AttachMode) -> Result<Box<dyn Seat>, String> {
        let mut stream = UnixStream::connect(socket).await.map_err(|error| format!("connect {}: {error}", socket.display()))?;
        stream.write_all(format!("{session}\n").as_bytes()).await.map_err(|error| error.to_string())?;
        let mut lines = BufReader::new(stream);
        let mut greeting = String::new();
        lines.read_line(&mut greeting).await.map_err(|error| error.to_string())?;
        self.greetings.lock().unwrap().push(greeting.trim_end().to_owned());
        Ok(Box::new(StandInSeat { lines, stopped: Arc::clone(&self.stopped) }))
    }
}

#[async_trait(?Send)]
impl Seat for StandInSeat {
    async fn ended(&mut self) -> Result<Option<i32>, String> {
        let mut rest = String::new();
        while self.lines.read_line(&mut rest).await.map_err(|error| error.to_string())? > 0 {}
        Ok(Some(0))
    }

    async fn stop(&mut self) {
        *self.stopped.lock().unwrap() = true;
    }
}

/// A Cleat daemon's socket under `root`, as the dummy fleet names its daemon: it greets each
/// client with the session it asked for, then closes when `hold` is false or keeps it open.
fn stand_in_daemon(root: &Path, hold: bool) -> tokio::task::JoinHandle<()> {
    std::fs::create_dir_all(root.join("default")).expect("daemon directory");
    let listener = UnixListener::bind(root.join("default/socket")).expect("daemon socket");
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            let mut lines = BufReader::new(stream);
            let mut session = String::new();
            if lines.read_line(&mut session).await.is_err() {
                continue;
            }
            let _ = lines.get_mut().write_all(format!("attached {}\n", session.trim_end()).as_bytes()).await;
            if hold {
                held.push(lines);
            }
        }
    })
}

async fn host_direct_kind(daemon: &TestDaemon) -> String {
    let kinds = daemon.list::<flotilla_resources::FulfilmentKind>().await;
    let kind = kinds.iter().find(|kind| kind.spec.realisation == flotilla_resources::FulfilmentRealisation::HostDirect);
    kind.expect("the host's host-direct kind").metadata.name.clone()
}

/// A directory for sockets, short enough for their paths.
fn socket_dir() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("at").tempdir_in("/tmp").expect("socket directory")
}

async fn running_session(daemon: &TestDaemon) -> String {
    let row = daemon
        .wait_row("a crew's terminal running", "terminal_session", "", |row| {
            row.get("openable").and_then(|v| v.as_str()) == Some("Realised")
        })
        .await;
    row.get("identity").and_then(|v| v.as_str()).expect("its cleat session").to_owned()
}

// A host only dialled into, with no SSH entry for the crew's host, attaches to the session the
// crew's host publishes: by the convoy's name, through its own Tender's Binding.
#[tokio::test(start_paused = true)]
async fn a_host_only_dialled_into_attaches_to_a_session_published_on_another() {
    let cleat = socket_dir();
    let crews = TestDaemon::builder()
        .host_direct(true)
        .tender(true)
        .settings("host_name = \"kiwi\"")
        .terminal(&format!("runtime_root = \"{}\"", cleat.path().display()))
        .start()
        .await;
    let viewer = TestDaemon::builder().tender(true).settings("host_name = \"feta\"").start().await;
    let _daemon = stand_in_daemon(cleat.path(), false);
    TestDaemon::trust(&crews, &viewer).await;
    let convoy = crews.dispatch(CrewMix::Coder, &host_direct_kind(&crews).await).await;
    let session = running_session(&viewer).await;
    let sockets = socket_dir();
    let _socket = viewer.serve_socket(&sockets.path().join("f.sock"));

    let client = StandInClient::default();
    let attach = Attach { reference: convoy, mode: AttachMode::Shared, follow: false };
    let reach = Reach { daemon: sockets.path().join("f.sock"), tender: viewer.tender_runtime() };
    let ended = view(&attach, &reach, &client, &mut |_| {}).await;

    assert_eq!(ended, Ok(Ended::Exited(Some(0))));
    assert_eq!(*client.greetings.lock().unwrap(), [format!("attached {session}")]);
    assert!(!viewer.config_dir().join("hosts.toml").exists());
}

// A reference matching several live sessions selects none and lists them.
#[tokio::test(start_paused = true)]
async fn an_ambiguous_reference_lists_its_matches() {
    let daemon = TestDaemon::builder().host_direct(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    for _ in 0..2 {
        daemon.dispatch(CrewMix::Coder, &kind).await;
    }
    let first = running_session(&daemon).await;
    let realised = |row: &flotilla_protocol::table::Row| row.get("openable").and_then(|v| v.as_str()) == Some("Realised");
    let text = |row: &flotilla_protocol::table::Row, column: &str| row.get(column).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    daemon
        .wait_row("the other crew's terminal running", "terminal_session", "", |row| realised(row) && text(row, "identity") != first)
        .await;
    let mut addresses = Vec::new();
    for terminal in daemon.rows("terminal_session", "").await.iter().filter(|row| realised(row)) {
        let session = text(terminal, "agent_session");
        let agent = daemon.wait_row("its agent session", "agent_session", "", |row| text(row, "resource.name") == session).await;
        addresses.push(text(&agent, "address"));
    }
    let sockets = socket_dir();
    let _socket = daemon.serve_socket(&sockets.path().join("d.sock"));

    let attach = Attach { reference: "coder".into(), mode: AttachMode::Shared, follow: false };
    let reach = Reach { daemon: sockets.path().join("d.sock"), tender: PathBuf::from("/nonexistent") };
    let refused = view(&attach, &reach, &StandInClient::default(), &mut |_| {}).await.expect_err("no clear winner");

    assert!(refused.starts_with("coder matches 2 terminal sessions"), "{refused}");
    for address in &addresses {
        assert!(refused.contains(address.as_str()), "{refused} lists {address}");
    }
}

// The facet ending stops the viewer, which names what ended it.
#[tokio::test(start_paused = true)]
async fn a_facet_ending_stops_the_viewer_and_names_why() {
    let cleat = socket_dir();
    let daemon = TestDaemon::builder()
        .host_direct(true)
        .tender(true)
        .terminal(&format!("runtime_root = \"{}\"", cleat.path().display()))
        .start()
        .await;
    let _daemon = stand_in_daemon(cleat.path(), true);
    let convoy = daemon.dispatch(CrewMix::Coder, &host_direct_kind(&daemon).await).await;
    running_session(&daemon).await;
    let sockets = socket_dir();
    let _socket = daemon.serve_socket(&sockets.path().join("d.sock"));

    let client = StandInClient::default();
    let attach = Attach { reference: convoy.clone(), mode: AttachMode::Shared, follow: false };
    let reach = Reach { daemon: sockets.path().join("d.sock"), tender: daemon.tender_runtime() };
    let mut quiet = |_: flotilla_cli::frontend::attach::Note<'_>| {};
    let viewing = view(&attach, &reach, &client, &mut quiet);
    let ending = async {
        while client.greetings.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        assert!(daemon.lose_crew(&convoy, "coder"), "the crew runs");
        std::future::pending::<()>().await
    };
    let ended = tokio::select! {
        ended = viewing => ended,
        () = ending => unreachable!(),
    };

    let Ok(Ended::Facet(why)) = ended else { panic!("the facet's end stops the viewer: {ended:?}") };
    assert!(why.contains("/role:coder/session:") && why.contains("ended: "), "{why}");
    assert!(*client.stopped.lock().unwrap(), "the client was stopped");
}

// A viewer refuses, by name, a seat it does not offer, before it selects anything.
#[tokio::test(start_paused = true)]
async fn a_viewer_refuses_a_seat_it_does_not_offer() {
    let client = StandInClient { refuses_take: true, ..StandInClient::default() };
    let attach = Attach { reference: "anything".into(), mode: AttachMode::Take, follow: false };
    let reach = Reach { daemon: PathBuf::from("/nonexistent"), tender: PathBuf::from("/nonexistent") };

    assert_eq!(view(&attach, &reach, &client, &mut |_| {}).await, Err("the stand-in viewer has no take seat".to_owned()));
}
