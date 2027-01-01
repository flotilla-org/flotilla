#![cfg(unix)]
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};

use cleat::{runtime::RuntimeLayout, server::SessionService};
use cleat_protocol::{
    packet::{
        ChannelRole, ControlError, OpenChannel, PacketFrame, Resize, CHANNEL_CONTROL, MSG_CONTROL_ERROR, MSG_CONTROL_OPEN_CHANNEL,
        MSG_SESSION_RESIZE,
    },
    protocol::AttachmentIdentity,
    vt::VtEngineKind,
};

// Some tests hold the coordinator every daemon of this user shares. Isolate the
// fixtures; the simultaneous-attempt test supplies its own race.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Session {
    _root: tempfile::TempDir,
    layout: RuntimeLayout,
    service: SessionService,
}
impl Session {
    fn new(daemon: &str) -> Self {
        Self::with_engine(daemon, VtEngineKind::Passthrough)
    }
    fn with_engine(daemon: &str, engine: VtEngineKind) -> Self {
        let root = tempfile::tempdir().unwrap();
        let layout = RuntimeLayout::new(root.path().to_owned()).with_daemon(daemon.into()).unwrap();
        let service = SessionService::new(layout.clone());
        let session = Self { _root: root, layout, service };
        session.create(engine);
        session
    }
    fn create(&self, engine: VtEngineKind) {
        self.service
            .create(Some("same".into()), Some(engine), None, Some(r"printf '\033[1;1H\033[31mrepaint\033[0m'; sleep 60".into()), true)
            .unwrap();
    }
    fn context(&self) -> String {
        serde_json::json!({"version": 1, "context": {"kind": "session", "source": {
            "runtime_root": self.layout.root(), "daemon": self.layout.daemon_name(), "session": "same"
        }}})
        .to_string()
    }
    fn connect(&self, action: &str, context: Option<&str>) -> (UnixStream, String) {
        let mut stream = self.request(action, context);
        let head = read_head(&mut stream);
        (stream, head)
    }
    /// Send `action`'s request without reading the response.
    fn request(&self, action: &str, context: Option<&str>) -> UnixStream {
        let mut stream = UnixStream::connect(self.layout.socket_path()).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let (path, upgrade, body) = if action == "connect" || action == "activity" || action == "filtered-activity" {
            let body = match action {
                "activity" => r#"{"screen_activity_stable_ms":10}"#,
                "filtered-activity" => r#"{"screen_activity_stable_ms":10,"selectors":["observe"]}"#,
                _ => "{}",
            };
            ("/connect".into(), "cleat-packet/1", body.to_owned())
        } else {
            (
                format!("/sessions/same/{}", if action == "strict" { "attach" } else { action }),
                "cleat-attach/1",
                serde_json::json!({
                    "cols": 80, "rows": 1, "take": action != "strict", "strict": action == "strict",
                    "capabilities": {"color_level": "true_color", "kitty_keyboard": false}
                })
                .to_string(),
            )
        };
        let context_header = context.map(|c| format!("x-cleat-output-context: {c}\r\n")).unwrap_or_default();
        write!(stream, "POST {path} HTTP/1.1\r\nHost: cleat\r\nConnection: Upgrade\r\nUpgrade: {upgrade}\r\n{context_header}Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        stream
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.service.kill("same");
    }
}

fn read_head(stream: &mut impl Read) -> String {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    String::from_utf8(head).unwrap()
}

/// Hold the documented coordinator lock, as another daemon admitting a subscription does.
fn hold_coordinator() -> std::fs::File {
    let directory = std::path::PathBuf::from(format!("/tmp/cleat-output-{}", unsafe { libc::geteuid() }));
    std::fs::create_dir_all(&directory).unwrap();
    let lock =
        std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(directory.join("admission.lock")).unwrap();
    lock.lock().unwrap();
    lock
}

fn open_channel(packet: &mut UnixStream, channel: u32, role: ChannelRole) {
    let open =
        OpenChannel { channel, session_id: "same".into(), role, take: false, identity: AttachmentIdentity::default(), size_vote: true };
    PacketFrame::new(CHANNEL_CONTROL, MSG_CONTROL_OPEN_CHANNEL, &open).unwrap().write(packet).unwrap();
}

fn rejected(session: &Session, action: &str, context: Option<&str>, status: u16, message: &str) {
    let before = session.service.inspect("same").unwrap();
    let (mut stream, head) = session.connect(action, context);
    assert!(head.starts_with(&format!("HTTP/1.1 {status}")), "{head}");
    let mut body = String::new();
    stream.read_to_string(&mut body).unwrap();
    assert!(body.contains(message), "{body}");
    assert!(!body.contains('\x1b'), "must not replay terminal output on rejection");
    let after = session.service.inspect("same").unwrap();
    assert_eq!(before.terminal.cols, after.terminal.cols);
    assert_eq!(before.terminal.rows, after.terminal.rows);
    assert_eq!(before.attachments, after.attachments);
}

#[test]
fn output_admission_accepts_remote_subscriptions_with_warning() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let session = Session::new("default");
    for action in ["attach", "watch", "connect", "activity"] {
        let (_stream, head) = session.connect(action, Some(r#"{"version":1,"context":{"kind":"remote"}}"#));
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        assert!(head.contains("x-cleat-output-admission: 1\r\n"), "{head}");
        assert!(head.contains("x-cleat-output-warning: cycle protection does not cover remote relationships\r\n"), "{head}");
    }
    let (_stream, head) = session.connect("watch", Some(r#"{"version":1,"context":{"kind":"external"}}"#));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    assert!(!head.contains("x-cleat-output-warning"), "{head}");
}

#[test]
fn remote_cli_watch_prints_cycle_protection_warning() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let engines = [
        VtEngineKind::Passthrough,
        #[cfg(feature = "ghostty-vt")]
        VtEngineKind::Ghostty,
    ];
    for engine in engines {
        let session = Session::with_engine("remote", engine);
        let stderr = session._root.path().join("watch.stderr");
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_cleat"))
            .arg("--runtime-root")
            .arg(session.layout.root())
            .args(["--server", "remote", "watch", "same"])
            .env("SSH_CONNECTION", "192.0.2.1 1234 192.0.2.2 22")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::fs::File::create(&stderr).unwrap())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let diagnostic = loop {
            let diagnostic = std::fs::read_to_string(&stderr).unwrap();
            // The line arrives in pieces; it is complete at its newline.
            if diagnostic.split_inclusive('\n').any(|line| line.contains("cleat: warning:") && line.ends_with('\n'))
                || Instant::now() >= deadline
            {
                break diagnostic;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let _ = child.kill();
        child.wait().unwrap();
        assert!(diagnostic.contains("cleat: warning: cycle protection does not cover remote relationships"), "{diagnostic}");
    }
}

#[test]
fn output_admission_rejects_old_clients_and_one_row_self_feedback_before_side_effects() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let session = Session::new("default");
    for action in ["attach", "watch", "connect"] {
        rejected(&session, action, None, 426, "upgrade");
        rejected(&session, action, Some(r#"{"version":99,"context":{"kind":"external"}}"#), 426, "version");
        rejected(&session, action, Some(r#"{"version":1,"context":{"kind":"unknown"}}"#), 426, "invalid");
    }
    for action in ["attach", "watch"] {
        rejected(&session, action, Some(&session.context()), 409, "cycle");
    }
    let before = session.service.inspect("same").unwrap();
    let (mut packet, head) = session.connect("connect", Some(&session.context()));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    PacketFrame::read(&mut packet).unwrap();
    PacketFrame::read(&mut packet).unwrap();
    for role in [ChannelRole::Controller, ChannelRole::Watcher] {
        PacketFrame::new(
            CHANNEL_CONTROL,
            MSG_CONTROL_OPEN_CHANNEL,
            &OpenChannel {
                channel: 1,
                session_id: "same".into(),
                role,
                take: true,
                identity: AttachmentIdentity::default(),
                size_vote: true,
            },
        )
        .unwrap()
        .write(&mut packet)
        .unwrap();
        PacketFrame::new(1, MSG_SESSION_RESIZE, &Resize { cols: 80, rows: 1 }).unwrap().write(&mut packet).unwrap();
        let frame = PacketFrame::read(&mut packet).unwrap();
        assert_eq!(frame.msg_type, MSG_CONTROL_ERROR);
        assert!(frame.decode::<ControlError>().unwrap().message.contains("cycle"));
    }
    let after = session.service.inspect("same").unwrap();
    assert_eq!(before.terminal.rows, after.terminal.rows);
    assert_eq!(before.attachments, after.attachments);
}

#[test]
fn output_admission_tracks_watch_and_multihop_across_daemons_and_releases_disconnects() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Session::new("one");
    let b = Session::new("two");
    let c = Session::new("three");
    let (ab, head) = b.connect("watch", Some(&a.context()));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    let (bc, head) = c.connect("attach", Some(&b.context()));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    for action in ["attach", "watch"] {
        rejected(&a, action, Some(&c.context()), 409, "cycle");
    }
    drop(bc);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let (ca, head) = a.connect("watch", Some(&c.context()));
        if head.starts_with("HTTP/1.1 101") {
            drop(ca);
            break;
        }
        assert!(Instant::now() < deadline, "disconnected edge must be released: {head}");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(ab);
}

#[test]
fn output_admission_serializes_simultaneous_attempts_in_separate_daemons() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Session::new("one");
    let b = Session::new("two");
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            barrier.wait();
            b.connect("attach", Some(&a.context()))
        });
        let second = scope.spawn(|| {
            barrier.wait();
            a.connect("watch", Some(&b.context()))
        });
        let first = first.join().unwrap();
        let second = second.join().unwrap();
        assert_ne!(first.1.starts_with("HTTP/1.1 101"), second.1.starts_with("HTTP/1.1 101"), "{} / {}", first.1, second.1);
        assert!(first.1.starts_with("HTTP/1.1 409") || second.1.starts_with("HTTP/1.1 409"));
    });
}

#[test]
fn output_admission_client_process() {
    let Ok(socket) = std::env::var("CLEAT_TEST_OUTPUT_SOCKET") else { return };
    let context = std::env::var("CLEAT_TEST_OUTPUT_CONTEXT").unwrap();
    let mut stream = UnixStream::connect(socket).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let body = r#"{"cols":80,"rows":1,"capabilities":{"color_level":"true_color","kitty_keyboard":false}}"#;
    write!(stream, "POST /sessions/same/watch HTTP/1.1\r\nHost: cleat\r\nUpgrade: cleat-attach/1\r\nConnection: Upgrade\r\nx-cleat-output-context: {context}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    let head = read_head(&mut stream);
    // Written past the test harness's capture, for the parent to read.
    let mut stdout = std::io::stdout();
    stdout.write_all(head.as_bytes()).unwrap();
    stdout.flush().unwrap();
    if head.starts_with("HTTP/1.1 101") {
        loop {
            std::thread::park_timeout(Duration::from_secs(1));
        }
    }
}

#[test]
fn output_admission_cleans_up_killed_clients_and_verifies_linux_peer_coordinates() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Session::new("one");
    let b = Session::new("two");
    for kind in ["session", "external", "remote"] {
        let lie = kind == "external";
        if lie && !cfg!(target_os = "linux") {
            continue;
        }
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "output_admission_client_process"])
            .env("CLEAT_RUNTIME_DIR", a.layout.root())
            .env("CLEAT_DAEMON", a.layout.daemon_name())
            .env("CLEAT_SESSION", "same")
            .env("CLEAT_OUTPUT_DAEMON", a.layout.daemon_name())
            .env("CLEAT_TEST_OUTPUT_SOCKET", b.layout.socket_path())
            .env(
                "CLEAT_TEST_OUTPUT_CONTEXT",
                if kind == "session" { a.context() } else { format!(r#"{{"version":1,"context":{{"kind":"{kind}"}}}}"#) },
            )
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // Ends at the response's blank line, or at EOF when the client died;
        // the client's own panic goes to this test's stderr.
        let mut stdout = child.stdout.take().unwrap();
        let mut output = Vec::new();
        let mut byte = [0];
        while !output.ends_with(b"\r\n\r\n") && stdout.read(&mut byte).unwrap() == 1 {
            output.push(byte[0]);
        }
        let _ = child.kill();
        child.wait().unwrap();
        let output = String::from_utf8(output).unwrap();
        // The harness's own lines come first.
        let response = output.find("HTTP/1.1").map(|start| &output[start..]).unwrap_or_else(|| panic!("{kind} client ended: {output}"));
        assert!(response.starts_with(if lie { "HTTP/1.1 426" } else { "HTTP/1.1 101" }), "{response}");
        if kind == "remote" {
            assert!(response.contains("x-cleat-output-warning:"), "{response}");
        }
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let (_ba, head) = a.connect("watch", Some(&b.context()));
        if head.starts_with("HTTP/1.1 101") {
            break;
        }
        assert!(Instant::now() < deadline, "dead client left an edge: {head}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn output_admission_releases_detach_and_failed_strict_admission() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Session::new("one");
    let b = Session::new("two");
    let (_ab, head) = b.connect("attach", Some(&a.context()));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    b.service.detach("same").unwrap();
    let (ba, head) = a.connect("watch", Some(&b.context()));
    assert!(head.starts_with("HTTP/1.1 101"), "detached edge remained: {head}");
    drop(ba);
    // Wait for the watcher to be reaped before testing independent rollback.
    let deadline = Instant::now() + Duration::from_secs(3);
    while !a.service.inspect("same").unwrap().attachments.is_empty() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let external = r#"{"version":1,"context":{"kind":"external"}}"#;
    let (_controller, head) = b.connect("attach", Some(external));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    rejected(&b, "strict", Some(&a.context()), 409, "seat is held");
    let (_ba, head) = a.connect("watch", Some(&b.context()));
    assert!(head.starts_with("HTTP/1.1 101"), "failed strict admission leaked an edge: {head}");
}

#[cfg(feature = "ghostty-vt")]
#[test]
fn output_admission_packet_watcher_blocks_reverse_stream_until_channel_close() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    use cleat_protocol::packet::{CloseChannel, MSG_CONTROL_CLOSE_CHANNEL, MSG_SESSION_ROLE};
    let a = Session::new("one");
    let b = Session::with_engine("two", VtEngineKind::Ghostty);
    let (mut packet, head) = b.connect("connect", Some(&a.context()));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    PacketFrame::read(&mut packet).unwrap();
    PacketFrame::read(&mut packet).unwrap();
    open_channel(&mut packet, 1, ChannelRole::Watcher);
    assert_eq!(PacketFrame::read(&mut packet).unwrap().msg_type, MSG_SESSION_ROLE);
    rejected(&a, "watch", Some(&b.context()), 409, "cycle");
    PacketFrame::new(CHANNEL_CONTROL, MSG_CONTROL_CLOSE_CHANNEL, &CloseChannel { channel: 1, reason: None })
        .unwrap()
        .write(&mut packet)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let (_ba, head) = a.connect("watch", Some(&b.context()));
        if head.starts_with("HTTP/1.1 101") {
            break;
        }
        assert!(Instant::now() < deadline, "closed channel retained an edge: {head}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn output_admission_failed_packet_open_does_not_leave_a_lease() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Session::new("one");
    let b = Session::new("two");
    let (mut packet, head) = b.connect("connect", Some(&a.context()));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    PacketFrame::read(&mut packet).unwrap();
    PacketFrame::read(&mut packet).unwrap();
    open_channel(&mut packet, 1, ChannelRole::Watcher);
    let frame = PacketFrame::read(&mut packet).unwrap();
    assert_eq!(frame.msg_type, MSG_CONTROL_ERROR, "passthrough cannot render a packet channel");
    let (_ba, head) = a.connect("watch", Some(&b.context()));
    assert!(head.starts_with("HTTP/1.1 101"), "failed packet open retained an edge: {head}");
}

#[test]
fn output_admission_checks_activity_snapshots_and_dynamic_membership_before_events() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Session::new("one");
    rejected(&a, "activity", Some(&a.context()), 409, "cycle");
    let (mut packet, head) = a.connect("filtered-activity", Some(&a.context()));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    PacketFrame::read(&mut packet).unwrap(); // hello
    PacketFrame::read(&mut packet).unwrap(); // directory
    PacketFrame::read(&mut packet).unwrap(); // empty activity snapshot
    a.service.update_tags("same", vec!["observe".into()], vec![]).unwrap();
    loop {
        let frame = PacketFrame::read(&mut packet).unwrap();
        if frame.msg_type == MSG_CONTROL_ERROR {
            assert!(frame.decode::<ControlError>().unwrap().message.contains("cycle"));
            break;
        }
        assert_ne!(
            frame.msg_type,
            cleat_protocol::packet::MSG_CONTROL_ACTIVITY_EVENT,
            "rejected membership must not produce activity feedback"
        );
    }
}

#[test]
fn output_admission_activity_membership_retries_transient_coordinator_contention() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Session::new("one");
    let b = Session::new("two");
    let (mut packet, head) = b.connect("filtered-activity", Some(&a.context()));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    for _ in 0..3 {
        PacketFrame::read(&mut packet).unwrap();
    }

    // Hold the documented shared coordinator while a new member becomes
    // eligible. Existing clients must remain usable and receive no unadmitted
    // activity events; the next tick after unlock must complete admission.
    let lock = hold_coordinator();
    b.service.update_tags("same", vec!["observe".into()], vec![]).unwrap();
    packet.set_read_timeout(Some(Duration::from_millis(150))).unwrap();
    loop {
        match PacketFrame::read(&mut packet) {
            Ok(frame) => assert_eq!(
                frame.msg_type,
                cleat_protocol::packet::MSG_CONTROL_DIRECTORY_DELTA,
                "busy activity admission must wait without errors or activity events"
            ),
            Err(error) => {
                assert!(matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut), "{error}");
                break;
            }
        }
    }
    lock.unlock().unwrap();
    packet.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let frame = PacketFrame::read(&mut packet).unwrap();
    assert_eq!(frame.msg_type, cleat_protocol::packet::MSG_CONTROL_ACTIVITY_EVENT);
    assert!(matches!(
        frame.decode::<cleat_protocol::packet::ActivityEvent>().unwrap(),
        cleat_protocol::packet::ActivityEvent::MembershipAdded { .. }
    ));
    rejected(&a, "watch", Some(&b.context()), 409, "cycle");
}

// A client that closes with output it has not read resets its connection. That ends the
// attachment, not the session.
#[test]
fn a_client_that_leaves_with_output_unread_does_not_end_the_session() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let session = Session::new("one");
    let (mut attached, head) = session.connect("attach", Some(r#"{"version":1,"context":{"kind":"external"}}"#));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    // The terminal echoes what is typed. Of the frame that brings it, all but a byte stays unread.
    session.service.send_keys("same", b"typed").unwrap();
    attached.read_exact(&mut [0]).unwrap();
    drop(attached);
    // The second answer comes a whole pass after the connection closed.
    session.service.inspect("same").unwrap();
    let after = session.service.inspect("same").unwrap();
    assert!(after.attachments.is_empty(), "{:?}", after.attachments);
}

// While another daemon holds the coordinator, every kind of stream upgrade waits
// for its verdict instead of being refused, and the daemon goes on serving others.
#[test]
fn output_admission_waits_for_a_busy_coordinator_without_stalling_the_daemon() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Session::new("one");
    let b = Session::new("two");
    for (action, context, verdict) in [
        ("watch", a.context(), "HTTP/1.1 101"),
        ("attach", a.context(), "HTTP/1.1 101"),
        ("activity", a.context(), "HTTP/1.1 101"),
        ("watch", b.context(), "HTTP/1.1 409"),
    ] {
        let lock = hold_coordinator();
        let mut waiting = b.request(action, Some(&context));
        // Served in order, so an answer means the request before it was tried.
        b.service.inspect("same").unwrap();
        waiting.set_nonblocking(true).unwrap();
        let early = waiting.read(&mut [0]);
        assert!(matches!(&early, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock), "{action} was answered while busy: {early:?}");
        waiting.set_nonblocking(false).unwrap();
        lock.unlock().unwrap();
        let head = read_head(&mut waiting);
        assert!(head.starts_with(verdict), "{action}: {head}");
    }
}

// A channel open sent while another daemon holds the coordinator is not
// refused, and the frames sent behind it reach the channel once it opens.
#[cfg(feature = "ghostty-vt")]
#[test]
fn output_admission_keeps_frames_behind_a_waiting_channel_open() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Session::new("one");
    let b = Session::with_engine("two", VtEngineKind::Ghostty);
    let (mut packet, head) = b.connect("connect", Some(&a.context()));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    PacketFrame::read(&mut packet).unwrap();
    PacketFrame::read(&mut packet).unwrap();
    let lock = hold_coordinator();
    open_channel(&mut packet, 1, ChannelRole::Controller);
    PacketFrame::new(1, MSG_SESSION_RESIZE, &Resize { cols: 77, rows: 13 }).unwrap().write(&mut packet).unwrap();
    // The second answer comes a whole pass after the frames were sent.
    b.service.inspect("same").unwrap();
    b.service.inspect("same").unwrap();
    lock.unlock().unwrap();
    // The channel's first frame: an error would come on the control channel.
    let frame = loop {
        let frame = PacketFrame::read(&mut packet).unwrap();
        if frame.channel == 1 || frame.msg_type == MSG_CONTROL_ERROR {
            break frame;
        }
    };
    assert_eq!(frame.msg_type, cleat_protocol::packet::MSG_SESSION_ROLE);
    let terminal = b.service.inspect("same").unwrap().terminal;
    assert_eq!((terminal.cols, terminal.rows), (77, 13));
}

// A channel open whose session ends while it waits for the coordinator fails
// and leaves no edge behind, though it was admitted.
#[test]
fn output_admission_waiting_open_for_an_ended_session_leaves_no_lease() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let a = Session::new("one");
    let b = Session::new("two");
    let (mut packet, head) = b.connect("connect", Some(&a.context()));
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    let lock = hold_coordinator();
    open_channel(&mut packet, 1, ChannelRole::Watcher);
    // The second answer comes a whole pass after the frame was sent.
    b.service.inspect("same").unwrap();
    b.service.inspect("same").unwrap();
    b.service.kill("same").unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while b.service.inspect("same").is_ok() {
        assert!(Instant::now() < deadline, "the session never ended");
        std::thread::sleep(Duration::from_millis(10));
    }
    lock.unlock().unwrap();
    while PacketFrame::read(&mut packet).unwrap().msg_type != MSG_CONTROL_ERROR {}
    b.create(VtEngineKind::Passthrough);
    let (_ba, head) = a.connect("watch", Some(&b.context()));
    assert!(head.starts_with("HTTP/1.1 101"), "the failed open retained an edge: {head}");
}
