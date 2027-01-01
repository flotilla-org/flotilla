//! What a client may ask of a daemon since protocol 17, through a real daemon
//! that runs in the test, by the test's own clock: typing without a vote on
//! the size, being still there, the limit of a connection, and the rows of the
//! history that a client keeps. And what is left of it where one side is older:
//! `CLEAT_TEST_PACKET_RELEASE` names the `cleat` of a release before protocol 17
//! to run those tests against, which nothing here builds.
#![cfg(all(unix, feature = "ghostty-vt"))]

use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use cleat::{
    runtime::{RuntimeLayout, TerminalSize, DEFAULT_DAEMON_NAME},
    server::SessionService,
    session::run_session_daemon_at,
};
use cleat_client::{
    client::{Action, Client, Retry, Stream},
    handshake::{self, HandshakeError, REMOTE_OUTPUT_CONTEXT},
    wire::{Received, Wire},
};
use cleat_protocol::{
    compact::{self, DaemonCodec},
    limit::{Limit, Refusal, Rights, SessionLimit},
    message::{ClientMessage, DaemonMessage},
    packet::{ChannelRole, DirectorySnapshot, PacketSubscribeRequest, Resize, SizeVote, DEFAULT_VIEW},
    protocol::AttachmentIdentity,
    provider::{
        TerminalInputEvent, TerminalMouseEvent, TerminalMouseEventKind, TerminalRenderRow, TerminalRenderUpdate,
        TerminalRenderUpdateOpKind, TerminalResizeEvent, TerminalTextEvent, ViewStatus, ViewportCommand,
    },
    vt::VtEngineKind,
};

const WAIT: Duration = Duration::from_secs(20);

/// A daemon in this process, and the time it goes by; or one in processes of
/// its own, each newer than the one before it.
struct Daemon {
    root: tempfile::TempDir,
    processes: Vec<Child>,
    passed: Arc<Mutex<Duration>>,
}

impl Daemon {
    fn start() -> Self {
        let root = tempfile::Builder::new().prefix("cleat-compact-").tempdir_in("/tmp").unwrap();
        let (began, passed) = (Instant::now(), Arc::<Mutex<Duration>>::default());
        let (path, clock) = (root.path().to_path_buf(), Arc::clone(&passed));
        std::thread::spawn(move || {
            run_session_daemon_at(&path, DEFAULT_DAEMON_NAME, false, Arc::new(move || began + *clock.lock().unwrap()))
        });
        let daemon = Self { root, processes: Vec::new(), passed };
        wait_for("the daemon", || UnixStream::connect(daemon.layout().socket_path()).ok());
        daemon
    }

    fn run_by(binary: &Path) -> Self {
        let root = tempfile::Builder::new().prefix("cleat-older-").tempdir_in("/tmp").unwrap();
        let mut daemon = Self { root, processes: Vec::new(), passed: Arc::default() };
        daemon.update(binary, &[("CLEAT_TEST_DAEMON_BUILD_SHA", "previous-build")]);
        daemon
    }

    /// Have a process of `binary` take over.
    fn update(&mut self, binary: &Path, environment: &[(&str, &str)]) {
        let mut serve = command(binary);
        serve.arg("--runtime-root").arg(self.root.path()).args(["--server", "default", "serve", "--replace"]);
        serve.envs(environment.iter().copied()).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        self.processes.push(serve.spawn().unwrap());
        let process = self.processes.last().unwrap().id().to_string();
        wait_for("the process", || (std::fs::read_to_string(self.layout().daemon_pid_path()).ok()? == process).then_some(()));
    }

    fn layout(&self) -> RuntimeLayout {
        RuntimeLayout::new(self.root.path().to_path_buf())
    }

    fn service(&self) -> SessionService {
        SessionService::new(self.layout())
    }

    fn create(&self, id: &str, command: &str) {
        let size = TerminalSize { rows: 24, cols: 80 };
        self.service().create_with_size(Some(id.into()), Some(VtEngineKind::Ghostty), None, Some(command.into()), false, size).unwrap();
    }

    fn size(&self, id: &str) -> (u16, u16) {
        let terminal = self.service().inspect(id).unwrap().terminal;
        (terminal.cols, terminal.rows)
    }

    #[track_caller]
    fn expect_size(&self, id: &str, size: (u16, u16)) {
        wait_for(&format!("{id} at {size:?}"), || (self.size(id) == size).then_some(()));
    }

    fn now(&self) -> Duration {
        *self.passed.lock().unwrap()
    }

    fn advance(&self, by: Duration) {
        *self.passed.lock().unwrap() += by;
        self.settle();
    }

    /// Let the daemon read all that was sent before this. It answers requests
    /// first in a round, so the second answer comes after a whole one.
    fn settle(&self) {
        for _ in 0..2 {
            self.service().list().unwrap();
        }
    }

    fn app(&self, subscribe: PacketSubscribeRequest) -> App<'_> {
        App::connect(self, subscribe).unwrap_or_else(|err| panic!("refused: {err:?}"))
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        for session in self.service().list().unwrap_or_default() {
            let _ = self.service().kill(&session.id);
        }
        for process in &mut self.processes {
            let _ = process.kill();
            let _ = process.wait();
        }
    }
}

fn command(binary: &Path) -> Command {
    let mut command = Command::new(binary);
    for name in ["CLEAT_DAEMON", "CLEAT_SESSION", "CLEAT_OUTPUT_DAEMON", "CLEAT_RUNTIME_DIR"] {
        command.env_remove(name);
    }
    command
}

const THIS_BUILD: &str = env!("CARGO_BIN_EXE_cleat");

fn packet_release() -> Option<std::path::PathBuf> {
    let release = std::env::var_os("CLEAT_TEST_PACKET_RELEASE");
    if release.is_none() {
        eprintln!("skipped: CLEAT_TEST_PACKET_RELEASE names no binary");
    }
    release.map(Into::into)
}

#[track_caller]
fn wait_for<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What a view has been shown.
#[derive(Default)]
struct Screen {
    rows: Vec<TerminalRenderRow>,
    moved: usize,
}

impl Screen {
    fn show(&mut self, update: &TerminalRenderUpdate) {
        self.rows.resize_with(update.rows.into(), Default::default);
        for op in &update.ops {
            match op.kind {
                TerminalRenderUpdateOpKind::ScrollCopy => {
                    self.moved += 1;
                    let from = usize::from(op.src_row);
                    let moved = self.rows[from..from + usize::from(op.row_count)].to_vec();
                    self.rows[op.dst_row.into()..][..moved.len()].clone_from_slice(&moved);
                }
                _ => op.rows.iter().for_each(|row| self.rows[usize::from(row.row)] = row.clone()),
            }
        }
    }

    fn text(&self) -> String {
        let line = |row: &TerminalRenderRow| {
            let line: String = row
                .cells
                .iter()
                .map(|cell| cell.graphemes.iter().filter_map(|scalar| char::from_u32(*scalar)).collect::<String>())
                .map(|cell| if cell.is_empty() { " ".into() } else { cell })
                .collect();
            line.trim_end().to_string()
        };
        self.rows.iter().map(line).collect::<Vec<_>>().join("\n").trim_end().to_string()
    }
}

/// An app: the client library over a socket, at the daemon's time.
struct App<'a> {
    daemon: &'a Daemon,
    client: Client,
    wire: Wire,
    stream: UnixStream,
    screen: Screen,
    said: Vec<ClientMessage>,
    /// Whether the last frame has images.
    pictured: bool,
}

impl<'a> App<'a> {
    fn connect(daemon: &'a Daemon, subscribe: PacketSubscribeRequest) -> Result<Self, HandshakeError> {
        let mut stream = UnixStream::connect(daemon.layout().socket_path()).unwrap();
        let (wire, first) = Wire::open(&subscribe, REMOTE_OUTPUT_CONTEXT);
        stream.write_all(&first).unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
        let mut app =
            Self { daemon, client: Client::new(Retry::Always), wire, stream, screen: Screen::default(), said: Vec::new(), pictured: false };
        app.client.tick(daemon.now());
        let deadline = Instant::now() + WAIT;
        while !app.client.status().connected {
            assert!(Instant::now() < deadline, "the daemon did not answer");
            app.pump()?;
        }
        Ok(app)
    }

    fn pump(&mut self) -> Result<(), HandshakeError> {
        let mut buffer = [0; 64 * 1024];
        let received = match self.stream.read(&mut buffer) {
            Ok(0) => return Err(self.wire.closed()),
            Ok(read) => self.wire.receive(&buffer[..read])?,
            Err(_) => Vec::new(),
        };
        for received in received {
            match received {
                Received::Connected(connected) => self.client.connected(self.daemon.now(), connected),
                Received::Message(message) => self.client.received(message),
                Received::InvalidImage(invalid) => panic!("{invalid:?}"),
            }
        }
        if let Some(frame) = self.client.take_frame(1, DEFAULT_VIEW) {
            self.screen.show(&frame.update);
            self.pictured = !frame.images.is_empty();
        }
        self.say();
        Ok(())
    }

    fn say(&mut self) {
        while let Some(action) = self.client.next_action() {
            match action {
                Action::Send(message) => {
                    let bytes = self.wire.encode(&message).unwrap();
                    self.stream.write_all(&bytes).unwrap();
                    self.said.push(message);
                }
                Action::OpenImage { channel, file } => self.client.image_opened(channel, &file, None),
                _ => {}
            }
        }
    }

    #[track_caller]
    fn until(&mut self, what: &str, mut seen: impl FnMut(&Self) -> bool) {
        wait_for(what, || {
            self.pump().unwrap();
            seen(self).then_some(())
        });
    }

    /// Open a session on channel 1, and wait for the daemon's answer.
    fn attach(&mut self, session: &str, (cols, rows): (u16, u16), rights: Rights) {
        let size = TerminalResizeEvent { cols, rows, cell_width_px: 8.0, cell_height_px: 16.0 };
        let channel = self.client.attach_with(session.into(), AttachmentIdentity::default(), Some((size, rights))).unwrap();
        assert_eq!(channel, 1);
        self.until("an answer", |app| app.client.role(1, DEFAULT_VIEW).is_some() || app.client.refusal(1).is_some());
    }

    fn type_text(&mut self, text: &str) -> Result<(), String> {
        let sent = self.client.input(1, DEFAULT_VIEW, TerminalInputEvent::Text(TerminalTextEvent { text: text.into() }));
        self.say();
        sent
    }

    fn scroll(&mut self, command: ViewportCommand) {
        self.client.scroll(1, DEFAULT_VIEW, command).unwrap();
        self.say();
    }

    /// The position of the view's first row above the live screen's.
    fn above(&self) -> u64 {
        let bar = self.client.scrollbar(1, DEFAULT_VIEW);
        bar.total_rows - u64::from(bar.viewport_rows) - bar.viewport_top_row
    }

    /// What the daemon itself draws `above` rows over the live screen.
    fn drawn(&self, above: u64) -> Screen {
        let mut old = self.daemon.app(packets());
        old.attach("alpha", (80, 24), Rights::Watch);
        old.until("a screen", |old| old.client.stream(1, DEFAULT_VIEW) == Stream::Streaming);
        if above > 0 {
            old.scroll(ViewportCommand::DeltaRows(-(above as i64)));
            old.until("its place", |old| old.above() == above);
        }
        old.screen
    }

    /// Wait for the view to show what the daemon draws for the same place.
    #[track_caller]
    fn expect_as_drawn(&mut self, when: &str) {
        let deadline = Instant::now() + WAIT;
        loop {
            self.pump().unwrap();
            let drawn = self.drawn(self.above());
            self.pump().unwrap();
            if self.screen.text() == drawn.text() {
                return;
            }
            assert!(Instant::now() < deadline, "{when}: {:?} above\n{}\n-- drawn --\n{}", self.above(), self.screen.text(), drawn.text());
        }
    }

    fn vote(&self) -> SizeVote {
        self.client.role_state(1, DEFAULT_VIEW).unwrap().size_vote
    }
}

fn compact() -> PacketSubscribeRequest {
    handshake::offer(packets())
}

/// As a daemon from before the compact format answers.
fn packets() -> PacketSubscribeRequest {
    PacketSubscribeRequest { views: true, virtual_placements: true, ..Default::default() }
}

fn limited(sessions: SessionLimit, rights: Rights) -> PacketSubscribeRequest {
    PacketSubscribeRequest { limit: Some(Limit { sessions, rights }), ..compact() }
}

#[test]
fn a_phone_types_without_sizing_the_terminal_whatever_the_daemon_speaks() {
    let daemon = Daemon::start();
    for (id, subscribe) in [("new", compact()), ("old", packets())] {
        daemon.create(id, "cat");
        let (mut desk, mut phone) = (daemon.app(compact()), daemon.app(subscribe));
        desk.attach(id, (100, 30), Rights::TypeAndSize);
        daemon.expect_size(id, (100, 30));

        phone.attach(id, (40, 90), Rights::Type);
        assert_eq!(phone.vote(), SizeVote::None);
        phone.type_text(&format!("from the phone to {id}")).unwrap();
        desk.until("what the phone typed", |desk| desk.screen.text().contains(&format!("from the phone to {id}")));
        assert_eq!(daemon.size(id), (100, 30));

        phone.client.request_rights(1, DEFAULT_VIEW, Rights::TypeAndSize, false).unwrap();
        phone.until("its vote", |phone| phone.vote() == SizeVote::Counted);
        daemon.expect_size(id, (40, 30));
        phone.client.request_rights(1, DEFAULT_VIEW, Rights::Type, false).unwrap();
        phone.until("its vote gone", |phone| phone.vote() == SizeVote::None);
        daemon.expect_size(id, (100, 30));
        phone.type_text("still typing").unwrap();
        desk.until("more of it", |desk| desk.screen.text().contains("still typing"));

        // Nobody is left to size it, and the phone does not start to.
        drop(desk);
        phone.until("the desk to go", |phone| phone.client.role_state(1, DEFAULT_VIEW).unwrap().participants.len() == 1);
        phone.type_text("alone").unwrap();
        phone.until("its own text", |phone| phone.screen.text().contains("alone"));
        assert_eq!(daemon.size(id), (100, 30));
    }
}

#[test]
fn a_client_that_vanishes_holds_the_size_no_longer() {
    let daemon = Daemon::start();
    daemon.create("alpha", "cat");
    let (mut desk, mut phone, mut old) = (daemon.app(compact()), daemon.app(compact()), daemon.app(packets()));
    desk.attach("alpha", (100, 30), Rights::TypeAndSize);
    phone.attach("alpha", (40, 50), Rights::TypeAndSize);
    old.attach("alpha", (90, 60), Rights::TypeAndSize);
    daemon.expect_size("alpha", (40, 30));

    // The desk has nothing to say but that it is there. The phone is gone, and
    // no byte of its connection says so.
    for _ in 0..3 {
        assert_eq!(daemon.size("alpha"), (40, 30));
        daemon.advance(Duration::from_secs(5));
        desk.client.tick(daemon.now());
        desk.say();
        daemon.settle();
    }
    // An old client cannot say that it is there, so it is not taken for gone.
    daemon.expect_size("alpha", (90, 30));
    assert_eq!(desk.vote(), SizeVote::Counted);

    phone.until("word of its vote", |phone| phone.vote() == SizeVote::Lapsed);
    assert_eq!(phone.client.role(1, DEFAULT_VIEW), Some(ChannelRole::Controller), "it may still type");
    phone.type_text("back").unwrap();
    phone.until("its vote again", |phone| phone.vote() == SizeVote::Counted);
    daemon.expect_size("alpha", (40, 30));
}

#[test]
fn a_watching_connection_cannot_type_take_control_or_size() {
    let daemon = Daemon::start();
    daemon.create("alpha", "cat");
    let (mut desk, mut guest) = (daemon.app(compact()), daemon.app(limited(SessionLimit::All, Rights::Watch)));
    desk.attach("alpha", (100, 30), Rights::TypeAndSize);
    guest.attach("alpha", (40, 20), Rights::TypeAndSize);
    let state = |guest: &App| guest.client.role_state(1, DEFAULT_VIEW).unwrap().clone();
    assert_eq!((state(&guest).role, state(&guest).limited), (ChannelRole::Watcher, true));

    // What the library would not send, sent all the same.
    let mut say = |message: ClientMessage| {
        let bytes = guest.wire.encode(&message).unwrap();
        guest.stream.write_all(&bytes).unwrap();
    };
    let role = |take| cleat_protocol::packet::RoleRequest { role: ChannelRole::Controller, take, size_vote: true };
    let typed = TerminalInputEvent::Text(TerminalTextEvent { text: "intruder".into() });
    say(ClientMessage::Role { channel: 1, view: 0, request: role(true) });
    let open = cleat_protocol::packet::OpenView { view: 1, role: ChannelRole::Controller, take: true, size_vote: true };
    say(ClientMessage::OpenView { channel: 1, open });
    for view in [0, 1] {
        say(ClientMessage::Resize { channel: 1, view, size: Resize { cols: 20, rows: 10 } });
        say(ClientMessage::Input { channel: 1, view, event: typed.clone() });
    }
    say(ClientMessage::SizePolicy { channel: 1, fixed: Some(Resize { cols: 20, rows: 10 }) });
    daemon.settle();
    desk.type_text("desk").unwrap();
    desk.until("its own text", |desk| desk.screen.text().contains("desk"));
    assert!(!desk.screen.text().contains("intruder"), "{}", desk.screen.text());
    assert_eq!(desk.client.role(1, DEFAULT_VIEW), Some(ChannelRole::Controller));
    assert_eq!(daemon.size("alpha"), (100, 30));
    guest.until("what the desk typed", |guest| guest.screen.text().contains("desk"));
}

#[test]
fn a_connection_sees_and_opens_only_the_sessions_in_its_limit() {
    let daemon = Daemon::start();
    for id in ["alpha", "beta"] {
        daemon.create(id, "cat");
    }
    daemon.service().update_tags("alpha", vec!["share=guest".into()], vec![]).unwrap();
    let named = SessionLimit::Named(vec!["alpha".into()]);
    let tagged = SessionLimit::Tagged(vec!["share=guest".into()]);
    for sessions in [named, tagged] {
        for other in ["beta", "no-such-session"] {
            let mut guest = daemon.app(limited(sessions.clone(), Rights::TypeAndSize));
            let listed: Vec<_> = guest.client.directory().entries.values().map(|entry| entry.session_id.clone()).collect();
            assert_eq!(listed, ["alpha"]);
            guest.attach(other, (80, 24), Rights::Watch);
            assert_eq!(guest.client.refusal(1), Some(Refusal::NotAllowed), "{other}");
        }
    }

    // A session that leaves the limit is closed there and then.
    let mut guest = daemon.app(limited(SessionLimit::Tagged(vec!["share=guest".into()]), Rights::Type));
    guest.attach("alpha", (80, 24), Rights::Type);
    guest.type_text("hello").unwrap();
    guest.until("its text", |guest| guest.screen.text().contains("hello"));
    daemon.service().update_tags("alpha", vec![], vec!["share=guest".into()]).unwrap();
    guest.until("the channel to close", |guest| guest.client.stream(1, DEFAULT_VIEW) == Stream::Closed);
    assert_eq!(guest.client.refusal(1), Some(Refusal::NotAllowed));
    assert_eq!(guest.client.directory().entries.values().count(), 0);
}

#[test]
fn a_limit_that_the_daemon_cannot_keep_refuses_the_connection() {
    let daemon = Daemon::start();
    let refused = |upgrade: &str, body: &str| {
        let mut stream = UnixStream::connect(daemon.layout().socket_path()).unwrap();
        write!(
            stream,
            "POST /connect HTTP/1.1\r\nContent-Length: {}\r\nConnection: Upgrade\r\nUpgrade: {upgrade}\r\nx-cleat-output-context: {REMOTE_OUTPUT_CONTEXT}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut wire = Wire::open(&compact(), REMOTE_OUTPUT_CONTEXT).0;
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).unwrap();
        let _ = wire.receive(&answer);
        wire.closed().refusal().unwrap_or_else(|| panic!("no reason: {}", String::from_utf8_lossy(&answer)))
    };
    for limit in ["null", r#"{"sessions":"all","rights":"admin"}"#, r#"{"sessions":"all","rights":"watch","hours":"9-17"}"#] {
        assert_eq!(refused("cleat-packet/2", &format!(r#"{{"protocols":[17],"limit":{limit}}}"#)), Refusal::InvalidLimit);
    }
    assert_eq!(refused("cleat-packet/2", r#"{"protocols":[16]}"#), Refusal::ClientTooOld);
    assert_eq!(refused("cleat-packet/2", r#"{"protocols":[400]}"#), Refusal::DaemonTooOld);
}

#[test]
fn a_change_meant_for_an_earlier_host_is_refused() {
    let daemon = Daemon::start();
    daemon.create("alpha", "cat");
    let app = daemon.app(compact());
    let mut entry = app.client.directory().entries.values().next().unwrap().clone();
    assert!(entry.epoch.is_some());
    assert_eq!(entry.protocol, compact::VERSION);
    entry.epoch = entry.epoch.map(|epoch| epoch + 1);

    // A client whose list is from another host.
    let (mut speaker, mut hearer) = compact::client();
    let listed = DaemonMessage::Directory(DirectorySnapshot { daemon: None, sessions: vec![entry] });
    hearer.take(&mut DaemonCodec::default().encode(&listed).unwrap()).unwrap();
    let mut stale = App::connect(&daemon, compact()).unwrap();
    let open = cleat_protocol::packet::OpenChannel {
        channel: 7,
        session_id: "alpha".into(),
        role: ChannelRole::Controller,
        take: true,
        identity: AttachmentIdentity::default(),
        size_vote: true,
    };
    stale.stream.write_all(&speaker.encode(&ClientMessage::OpenChannel(open)).unwrap()).unwrap();
    wait_for("the client to look for the new host", || {
        let mut buffer = [0; 4096];
        let read = stale.stream.read(&mut buffer).unwrap_or(0);
        for received in stale.wire.receive(&buffer[..read]).unwrap() {
            if let Received::Message(DaemonMessage::ChannelError(error)) = received {
                assert_eq!((error.channel, error.reason), (7, Some(Refusal::StaleHolder)));
                return Some(());
            }
        }
        None
    });
    assert!(daemon.service().inspect("alpha").unwrap().attachments.is_empty());
}

#[test]
fn rows_that_scrolled_are_moved_and_not_sent_again() {
    let daemon = Daemon::start();
    daemon.create("alpha", "cat");
    let mut desk = daemon.app(compact());
    desk.attach("alpha", (60, 10), Rights::TypeAndSize);
    daemon.expect_size("alpha", (60, 10));
    for line in 0..30 {
        desk.type_text(&format!("line {line}\r")).unwrap();
        desk.until("the line", |desk| desk.screen.text().contains(&format!("line {line}")));
    }
    assert!(desk.screen.moved > 0, "no frame said that rows moved");
    // Another client starts from a whole frame.
    let mut fresh = daemon.app(compact());
    fresh.attach("alpha", (60, 10), Rights::Watch);
    fresh.until("its first frame", |fresh| fresh.screen.text().contains("line 29"));
    desk.until("the same screen", |desk| desk.screen.text() == fresh.screen.text());
    assert_eq!(fresh.screen.moved, 0);
}

/// A session whose history starts with 200 numbered rows, and one to type in it.
fn with_history(daemon: &Daemon) -> (App<'_>, App<'_>) {
    daemon.create("alpha", "seq -f 'row %g of the history, which is long enough to wrap' 1 200; exec cat");
    let (mut typist, mut reader) = (daemon.app(compact()), daemon.app(compact()));
    typist.attach("alpha", (80, 24), Rights::Type);
    typist.until("the rows", |typist| typist.screen.text().contains("row 200 of"));
    reader.attach("alpha", (80, 24), Rights::TypeAndSize);
    reader.until("the rows", |reader| reader.screen.text().contains("row 200 of"));
    (typist, reader)
}

#[test]
fn a_view_moves_through_rows_it_keeps() {
    let daemon = Daemon::start();
    let (mut typist, mut reader) = with_history(&daemon);
    reader.scroll(ViewportCommand::DeltaRows(-3));
    reader.until("the rows above", |reader| reader.above() == 3);
    reader.expect_as_drawn("partly over the screen");
    reader.scroll(ViewportCommand::Top);
    reader.until("the first row", |reader| reader.screen.text().starts_with("row 1 of"));
    reader.said.clear();

    // Every step shows at once, with nothing said to the daemon.
    for step in 1..=170 {
        reader.scroll(ViewportCommand::DeltaRows(1));
        let frame = reader.client.take_frame(1, DEFAULT_VIEW).expect("a frame at once");
        reader.screen.show(&frame.update);
        assert!(reader.screen.text().starts_with(&format!("row {} of", step + 1)), "step {step}:\n{}", reader.screen.text());
    }
    reader.say();
    assert_eq!(reader.said, []);

    // It stays where it is while the history grows, and is live again once its user types.
    let shown = reader.screen.text();
    let above = reader.above();
    for line in 0..30 {
        typist.type_text(&format!("more {line}\r")).unwrap();
        typist.until("the line", |typist| typist.screen.text().contains(&format!("more {line}")));
    }
    reader.until("the history to grow", |reader| reader.above() > above + 20);
    assert_eq!(reader.screen.text(), shown);
    reader.scroll(ViewportCommand::DeltaRows(20));
    reader.expect_as_drawn("rows that were on the screen when it looked away");
    reader.type_text("mine").unwrap();
    reader.until("its own typing", |reader| reader.screen.text().ends_with("mine"));
}

/// Something that leaves no row of the history as a client has kept it.
type Change = fn(&mut App, &mut App);

fn narrow(_: &mut App, reader: &mut App) {
    resize(reader, 30);
}

fn narrow_and_wide(_: &mut App, reader: &mut App) {
    resize(reader, 30);
    resize(reader, 80);
}

fn resize(reader: &mut App, cols: u16) {
    reader.client.resize(1, DEFAULT_VIEW, cols, 24);
    reader.say();
    reader.daemon.expect_size("alpha", (cols, 24));
}

fn clear(typist: &mut App, _: &mut App) {
    typist.type_text("\x1b[3J\r").unwrap();
}

fn reset(typist: &mut App, _: &mut App) {
    typist.type_text("\x1bcafter\r").unwrap();
    typist.until("the reset", |typist| typist.screen.text().starts_with("after"));
}

fn alternate(typist: &mut App, _: &mut App) {
    typist.type_text("\x1b[?1049h\r").unwrap();
    typist.until("the other screen", |typist| !typist.screen.text().contains("row 200"));
}

fn alternate_and_back(typist: &mut App, reader: &mut App) {
    alternate(typist, reader);
    typist.type_text("\x1b[?1049l\r").unwrap();
    typist.until("the first screen", |typist| typist.screen.text().contains("row 200"));
}

#[test]
fn kept_rows_go_when_the_history_does() {
    let changes: [(&str, Change); 6] = [
        ("a clear", clear),
        ("a reset", reset),
        ("another width", narrow),
        ("another width and back", narrow_and_wide),
        ("the alternate screen", alternate),
        ("the alternate screen and back", alternate_and_back),
    ];
    for (name, change) in changes {
        for up in [5, 60] {
            let daemon = Daemon::start();
            let (mut typist, mut reader) = with_history(&daemon);
            reader.scroll(ViewportCommand::DeltaRows(-up));
            reader.until("its place", |reader| reader.above() == up as u64);
            let history = |app: &App| app.client.attachment(1).unwrap().history().unwrap().id;
            let was = history(&reader);

            change(&mut typist, &mut reader);
            reader.until(name, |reader| history(reader) != was);
            reader.expect_as_drawn(name);
            if matches!(name, "a clear" | "a reset") {
                assert_eq!(reader.above(), 0, "{name}");
                assert_eq!(reader.client.view_state(1, DEFAULT_VIEW).unwrap().status, ViewStatus::Live);
            }
            // And anywhere else it goes from there.
            for to in [ViewportCommand::Top, ViewportCommand::DeltaRows(7), ViewportCommand::Bottom, ViewportCommand::DeltaRows(-9)] {
                reader.scroll(to);
                reader.expect_as_drawn(&format!("{to:?} after {name}"));
            }
        }
    }
}

#[test]
fn the_wheel_scrolls_kept_rows_unless_the_program_reads_it() {
    let daemon = Daemon::start();
    let (mut typist, mut reader) = with_history(&daemon);
    let mouse = |kind, lines| {
        TerminalInputEvent::Mouse(TerminalMouseEvent {
            kind,
            button: None,
            buttons: Default::default(),
            modifiers: Default::default(),
            cell_col: 4,
            cell_row: 4,
            x_px: 36.0,
            y_px: 72.0,
            wheel_delta_x: 0.0,
            wheel_delta_y: lines,
        })
    };
    reader.client.input(1, DEFAULT_VIEW, mouse(TerminalMouseEventKind::Wheel, 4.0)).unwrap();
    reader.until("the rows above", |reader| reader.above() == 4);
    reader.scroll(ViewportCommand::Bottom);

    typist.type_text("\x1b[?1000h\x1b[?1006h\r").unwrap();
    reader.until("the program to read the mouse", |reader| {
        reader.client.unchanged_frame(1, DEFAULT_VIEW).unwrap().terminal_modes.mouse_tracking
    });
    reader.said.clear();
    reader.client.input(1, DEFAULT_VIEW, mouse(TerminalMouseEventKind::Wheel, 4.0)).unwrap();
    reader.say();
    assert!(matches!(&reader.said[..], [ClientMessage::Input { .. }]), "{:?}", reader.said);

    // A press on rows that the program does not show is not for it.
    reader.scroll(ViewportCommand::DeltaRows(-4));
    reader.said.clear();
    reader.client.input(1, DEFAULT_VIEW, mouse(TerminalMouseEventKind::Press, 0.0)).unwrap();
    reader.client.input(1, DEFAULT_VIEW, mouse(TerminalMouseEventKind::Wheel, 1.0)).unwrap();
    reader.say();
    assert!(!reader.said.iter().any(|said| matches!(said, ClientMessage::Input { .. })), "{:?}", reader.said);
}

#[test]
fn rows_under_an_image_are_drawn_by_the_daemon() {
    let daemon = Daemon::start();
    let image = r"\033_Ga=T,f=32,s=1,v=1,c=4,r=3;ESIz/w==\033\\";
    daemon.create("alpha", &format!("seq -f 'row %g' 1 100; printf '{image}'; seq -f 'row %g' 101 200; exec cat"));
    let mut reader = daemon.app(compact());
    reader.attach("alpha", (80, 24), Rights::TypeAndSize);
    reader.until("the rows", |reader| reader.screen.text().contains("row 200"));
    let mut pictures = 0;
    // Into the image, and out again on its other side.
    for step in 0..24 {
        reader.scroll(ViewportCommand::DeltaRows(-5));
        reader.until("the step", |reader| reader.above() == 5 * (step + 1));
        reader.expect_as_drawn(&format!("step {step}"));
        pictures += usize::from(reader.pictured);
    }
    assert!((2..12).contains(&pictures), "the image was in {pictures} of the frames");
    reader.type_text("mine").unwrap();
    reader.until("its own typing", |reader| reader.screen.text().ends_with("mine"));
}

#[test]
fn a_limit_is_kept_and_told_through_the_c_interface() {
    use cleat_client::ffi::*;
    let daemon = Daemon::start();
    daemon.create("alpha", "cat");
    daemon.create("beta", "cat");
    let text = |text: &str| CleatStr { ptr: text.as_ptr(), len: text.len() };
    let socket = daemon.layout().socket_path().to_str().unwrap().to_owned();
    let desc = CleatConnectionDesc { abi_version: CLEAT_PROVIDER_ABI_VERSION, ..Default::default() };
    let transport = CleatProviderTransport {
        kind: CLEAT_TRANSPORT_UNIX_SOCKET,
        socket_path: socket.as_ptr(),
        socket_path_len: socket.len(),
        ..Default::default()
    };
    let alpha = [text("alpha")];
    let limit = CleatLimit {
        size: std::mem::size_of::<CleatLimit>(),
        sessions: CLEAT_LIMIT_NAMED_SESSIONS,
        role: CLEAT_ROLE_WATCHER,
        names: alpha.as_ptr(),
        name_count: 1,
    };
    for wrong in [
        CleatLimit { size: limit.size + 8, ..limit },
        CleatLimit { sessions: 0, ..limit },
        CleatLimit { sessions: CLEAT_LIMIT_ALL_SESSIONS, ..limit },
        CleatLimit { sessions: CLEAT_LIMIT_TAGGED_SESSIONS, name_count: 0, ..limit },
        CleatLimit { names: std::ptr::null(), ..limit },
        CleatLimit { role: CLEAT_ROLE_UNKNOWN, ..limit },
        CleatLimit { role: CLEAT_ROLE_NO_VIEW, ..limit },
    ] {
        assert!(unsafe { cleat_provider_open_transport_limited(&desc, &transport, &wrong) }.is_null(), "{wrong:?}");
    }
    assert!(unsafe { cleat_provider_open_transport_limited(&desc, &transport, std::ptr::null()) }.is_null());

    unsafe {
        let provider = cleat_provider_open_transport_limited(&desc, &transport, &limit);
        let attach = |id: &'static str| {
            let desc = CleatAttachDesc { id: id.as_ptr(), id_len: id.len(), cols: 80, rows: 24, ..Default::default() };
            cleat_session_attach(provider, &desc)
        };
        let (alpha, beta) = (attach("alpha"), attach("beta"));
        wait_for("a role", || (cleat_session_role(alpha) == CLEAT_ROLE_WATCHER).then_some(()));
        assert!(cleat_session_limited(alpha));
        assert_eq!(cleat_session_size_vote(alpha), CLEAT_SIZE_VOTE_NONE);
        wait_for("a refusal", || (cleat_session_refusal(beta) == CLEAT_REFUSAL_NOT_ALLOWED).then_some(()));
        assert_eq!(cleat_session_connection_state(beta), CLEAT_SESSION_CLOSED);
        assert_eq!((cleat_session_refusal(alpha), cleat_provider_refusal(provider)), (CLEAT_REFUSAL_NONE, CLEAT_REFUSAL_NONE));
        cleat_session_destroy(alpha);
        cleat_session_destroy(beta);
        cleat_provider_close(provider);
    }
}

/// A session with the process before the newest one, which will not have it.
fn stayed_behind(older: &Path) -> Daemon {
    let mut daemon = Daemon::run_by(older);
    daemon.create("alpha", "cat");
    daemon.service().update_tags("alpha", vec!["share=guest".into()], vec![]).unwrap();
    daemon.update(Path::new(THIS_BUILD), &[("CLEAT_TEST_TRANSFER_REFUSE_ADOPTION", "not today")]);
    let handover =
        command(Path::new(THIS_BUILD)).arg("--runtime-root").arg(daemon.root.path()).args(["server", "handover", "--json"]).output();
    assert!(String::from_utf8_lossy(&handover.unwrap().stdout).contains("not today"), "the session moved");
    daemon
}

fn votes_and_limits_hold(daemon: &Daemon) {
    let (mut desk, mut phone) = (daemon.app(compact()), daemon.app(compact()));
    desk.attach("alpha", (100, 30), Rights::TypeAndSize);
    daemon.expect_size("alpha", (100, 30));
    phone.attach("alpha", (40, 90), Rights::Type);
    assert_eq!(phone.vote(), SizeVote::None);
    phone.type_text("from the phone").unwrap();
    desk.until("what the phone typed", |desk| desk.screen.text().contains("from the phone"));
    assert_eq!(daemon.size("alpha"), (100, 30));

    let mut guest = daemon.app(limited(SessionLimit::Tagged(vec!["share=guest".into()]), Rights::Watch));
    guest.attach("alpha", (20, 10), Rights::TypeAndSize);
    guest.until("the screen", |guest| guest.screen.text().contains("from the phone"));
    let request = cleat_protocol::packet::RoleRequest { role: ChannelRole::Controller, take: true, size_vote: true };
    let event = TerminalInputEvent::Text(TerminalTextEvent { text: "intruder".into() });
    for message in [
        ClientMessage::Role { channel: 1, view: 0, request },
        ClientMessage::Resize { channel: 1, view: 0, size: Resize { cols: 20, rows: 10 } },
        ClientMessage::Input { channel: 1, view: 0, event },
    ] {
        let bytes = guest.wire.encode(&message).unwrap();
        guest.stream.write_all(&bytes).unwrap();
    }
    daemon.settle();
    desk.type_text("desk").unwrap();
    guest.until("what the desk typed", |guest| guest.screen.text().contains("desk"));
    assert!(!guest.screen.text().contains("intruder"), "{}", guest.screen.text());
    assert_eq!(daemon.size("alpha"), (100, 30));

    daemon.service().update_tags("alpha", vec![], vec!["share=guest".into()]).unwrap();
    guest.until("the channel to close", |guest| guest.client.stream(1, DEFAULT_VIEW) == Stream::Closed);
    assert_eq!(guest.client.refusal(1), Some(Refusal::NotAllowed));
    desk.type_text(" goes on").unwrap();
    desk.until("its own text", |desk| desk.screen.text().contains("desk goes on"));
}

#[test]
fn votes_and_limits_hold_for_a_session_that_an_older_process_has() {
    votes_and_limits_hold(&stayed_behind(Path::new(THIS_BUILD)));
}

#[test]
fn votes_and_limits_hold_for_a_session_that_a_packet_release_has() {
    let Some(release) = packet_release() else { return };
    votes_and_limits_hold(&stayed_behind(&release));
}

#[test]
fn a_new_client_works_with_a_packet_release_and_after_its_update() {
    let Some(release) = packet_release() else { return };
    let mut daemon = Daemon::run_by(&release);
    {
        let (mut typist, mut reader) = with_history(&daemon);
        reader.scroll(ViewportCommand::DeltaRows(-30));
        reader.until("the rows above", |reader| reader.above() == 30);
        reader.expect_as_drawn("over the screen");
        typist.type_text("before").unwrap();
        typist.until("its text", |typist| typist.screen.text().contains("before"));
        assert_eq!(typist.vote(), SizeVote::None);
        reader.client.request_rights(1, DEFAULT_VIEW, Rights::Watch, false).unwrap();
        reader.until("to watch", |reader| reader.client.role(1, DEFAULT_VIEW) == Some(ChannelRole::Watcher));
    }
    let refused = App::connect(&daemon, limited(SessionLimit::All, Rights::Watch)).err().expect("an old daemon keeps no limit");
    assert_eq!(refused.refusal(), Some(Refusal::DaemonTooOld));

    daemon.update(Path::new(THIS_BUILD), &[]);
    wait_for("the session to move", || (daemon.service().inspect("alpha").unwrap().hosting_epoch == 2).then_some(()));
    assert_eq!(daemon.size("alpha"), (80, 24));
    let mut reader = daemon.app(compact());
    reader.attach("alpha", (80, 24), Rights::Type);
    reader.until("its screen", |reader| reader.screen.text().contains("before"));
    reader.scroll(ViewportCommand::Top);
    reader.until("the first row", |reader| reader.screen.text().starts_with("row 1 of"));
    reader.expect_as_drawn("at the top");
}

#[test]
fn a_packet_release_works_as_a_client_of_this_daemon() {
    let Some(release) = packet_release() else { return };
    let daemon = Daemon::start();
    daemon.create("alpha", "cat");
    let mut desk = daemon.app(compact());
    desk.attach("alpha", (80, 24), Rights::Type);
    let mut output = tempfile::NamedTempFile::new().unwrap();
    let mut attach = command(&release)
        .args(["attach", "alpha", "--socket"])
        .arg(daemon.layout().socket_path())
        .stdin(Stdio::piped())
        .stdout(output.reopen().unwrap())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    attach.stdin.as_mut().unwrap().write_all(b"from the old client").unwrap();
    desk.until("what the old client typed", |desk| desk.screen.text().contains("from the old client"));
    desk.type_text("DESK").unwrap();
    wait_for("the old client to draw it", || {
        let mut drawn = Vec::new();
        output.read_to_end(&mut drawn).unwrap();
        String::from_utf8_lossy(&drawn).contains('K').then_some(())
    });
    daemon.service().kill("alpha").unwrap();
    wait_for("the old client to end", || attach.try_wait().unwrap());
}
