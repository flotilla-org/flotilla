//! What a client may ask of a daemon since protocol 17, through a real daemon
//! that runs in the test, by the test's own clock: typing without a vote on
//! the size, being still there, and the limit of a connection.
#![cfg(all(unix, feature = "ghostty-vt"))]

use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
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
        TerminalInputEvent, TerminalRenderRow, TerminalRenderUpdate, TerminalRenderUpdateOpKind, TerminalResizeEvent, TerminalTextEvent,
    },
    vt::VtEngineKind,
};

const WAIT: Duration = Duration::from_secs(20);

/// A daemon in this process, and the time it goes by.
struct Daemon {
    root: tempfile::TempDir,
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
        let daemon = Self { root, passed };
        wait_for("the daemon", || UnixStream::connect(daemon.layout().socket_path()).ok());
        daemon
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
    }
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
}

impl<'a> App<'a> {
    fn connect(daemon: &'a Daemon, subscribe: PacketSubscribeRequest) -> Result<Self, HandshakeError> {
        let mut stream = UnixStream::connect(daemon.layout().socket_path()).unwrap();
        let (wire, first) = Wire::open(&subscribe, REMOTE_OUTPUT_CONTEXT);
        stream.write_all(&first).unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
        let mut app = Self { daemon, client: Client::new(Retry::Always), wire, stream, screen: Screen::default() };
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
        }
        self.say();
        Ok(())
    }

    fn say(&mut self) {
        while let Some(action) = self.client.next_action() {
            if let Action::Send(message) = action {
                let bytes = self.wire.encode(&message).unwrap();
                self.stream.write_all(&bytes).unwrap();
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
