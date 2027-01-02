//! A client whose daemon stops answering, or goes away as it is asked. The
//! daemon here is the test's own, so that it stops where the test says.
use std::{
    fs,
    io::{Read, Write},
    process::{Command, Output, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use cleat::{
    platform::ipc::{bind_session_listener, set_listener_nonblocking, set_stream_nonblocking, SessionStream},
    runtime::RuntimeLayout,
};
use cleat_protocol::{
    packet::{
        ChannelRole, ControlHello, DirectoryEntry, DirectorySnapshot, PacketFrame, RenderPacket, RoleState, CHANNEL_CONTROL,
        MSG_CONTROL_DIRECTORY_SNAPSHOT, MSG_CONTROL_HELLO, MSG_SESSION_RENDER, MSG_SESSION_ROLE, PROTOCOL_VERSION,
    },
    provider::TerminalRenderUpdate,
};

/// What the daemon does with a request.
enum Answer {
    /// Send this, then close the connection.
    Close(Vec<u8>),
    /// Send this, close after a while.
    CloseAfter(Vec<u8>, Duration),
    /// Say nothing, and keep the connection.
    Silence,
}

struct Daemon {
    root: tempfile::TempDir,
    stop: Arc<AtomicBool>,
}

impl Daemon {
    /// Has the session `alpha`, with a recording.
    fn new(answer: impl Fn(&str) -> Answer + Send + Sync + 'static) -> Self {
        let root = tempfile::tempdir().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let answer = Arc::new(answer);
        for name in ["default", "other"] {
            let layout = RuntimeLayout::new(root.path().to_owned()).with_daemon(name.into()).unwrap();
            fs::create_dir_all(layout.sessions_dir()).unwrap();
            if name == "default" {
                fs::create_dir_all(layout.session_dir("alpha")).unwrap();
                fs::write(layout.session_dir("alpha").join("session.cast"), "{\"version\":3}\n").unwrap();
            }
            let listener = bind_session_listener(&layout.socket_path()).unwrap();
            set_listener_nonblocking(&listener, true).unwrap();
            let (stop, answer) = (stop.clone(), answer.clone());
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let (stop, answer) = (stop.clone(), answer.clone());
                            thread::spawn(move || serve(stream, &*answer, &stop));
                        }
                        Err(_) => thread::sleep(Duration::from_millis(2)),
                    }
                }
            });
        }
        Self { root, stop }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cleat"));
        command
            // Nothing here may start a real daemon.
            .env("CARGO_BIN_EXE_cleat", self.root.path().join("must-not-start"))
            .env("CLEAT_RUNTIME_DIR", self.root.path())
            .env("XDG_STATE_HOME", self.root.path().join("state"))
            .env("HOME", self.root.path().join("home"))
            .env_remove("CLEAT_DAEMON")
            .env_remove("CLEAT_SESSION")
            .env_remove("CLEAT_DEADLINE")
            .arg("--runtime-root")
            .arg(self.root.path())
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        // Standard input stays open for as long as the command runs.
        let mut child = self.command(args).spawn().unwrap();
        let input = child.stdin.take();
        let output = child.wait_with_output().unwrap();
        drop(input);
        output
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn serve(mut stream: SessionStream, answer: &dyn Fn(&str) -> Answer, stop: &AtomicBool) {
    set_stream_nonblocking(&stream, false).unwrap();
    let mut request = Vec::new();
    let mut byte = [0];
    while !request.ends_with(b"\r\n\r\n") {
        // A client that only sees whether something listens says nothing.
        if !matches!(stream.read(&mut byte), Ok(1)) {
            return;
        }
        request.push(byte[0]);
    }
    // Closing over unread bytes would reset the connection.
    let request = String::from_utf8(request).unwrap();
    let length = request.lines().find_map(|line| line.strip_prefix("Content-Length: ")).map_or(0, |length| length.parse().unwrap());
    if stream.read_exact(&mut vec![0; length]).is_err() {
        return;
    }
    match answer(request.lines().next().unwrap()) {
        Answer::Close(bytes) => {
            let _ = stream.write_all(&bytes);
            // After the directory the client opens a channel and gives its
            // size. Take both, so that it is reading when the connection ends.
            if bytes.starts_with(b"HTTP/1.1 101") && bytes.len() >= opening()[..3].concat().len() {
                for _ in 0..2 {
                    let _ = PacketFrame::read(&mut stream);
                }
            }
        }
        Answer::CloseAfter(bytes, after) => {
            let _ = stream.write_all(&bytes);
            thread::sleep(after);
        }
        Answer::Silence => {
            while !stop.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn json(body: &str) -> Vec<u8> {
    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).into_bytes()
}

fn inspect(vt_engine: &str) -> Vec<u8> {
    json(&format!(
        r#"{{"session":{{"id":"alpha","state":"detached","vt_engine":"{vt_engine}"}},"terminal":{{"rows":24,"cols":80}},
            "process":{{"leader_pid":1}},"attachments":[],"recording":{{"active":true,"bytes_written":18,"markers":{{}}}}}}"#
    ))
}

/// Everything that opens a foreground attachment, in the pieces it can be cut into.
fn opening() -> Vec<Vec<u8>> {
    fn frame(channel: u32, msg_type: u8, value: &impl serde::Serialize) -> Vec<u8> {
        let mut bytes = Vec::new();
        PacketFrame::new(channel, msg_type, value).unwrap().write(&mut bytes).unwrap();
        bytes
    }
    let entry = DirectoryEntry {
        session_id: "alpha".into(),
        tags: Vec::new(),
        state: "running".into(),
        controller_count: 0,
        watcher_count: 0,
        controller: None,
        recreatable: false,
        cols: 80,
        rows: 24,
        epoch: None,
        protocol: cleat_protocol::packet::PROTOCOL_VERSION,
        at_prompt: false,
        running: None,
    };
    let role = RoleState {
        clipboard_writes: false,
        role: ChannelRole::Watcher,
        controller: None,
        denial_reason: None,
        participants: Vec::new(),
        exclusive: None,
        fixed_size: None,
        size_vote: Default::default(),
        limited: false,
    };
    let update = TerminalRenderUpdate { cols: 80, rows: 24, render_generation: 1, ..Default::default() };
    vec![
        b"HTTP/1.1 101 Switching Protocols\r\nx-cleat-output-admission: 1\r\n\r\n".to_vec(),
        frame(CHANNEL_CONTROL, MSG_CONTROL_HELLO, &ControlHello { version: PROTOCOL_VERSION, min_supported_version: PROTOCOL_VERSION }),
        frame(CHANNEL_CONTROL, MSG_CONTROL_DIRECTORY_SNAPSHOT, &DirectorySnapshot { daemon: None, sessions: vec![entry] }),
        frame(1, MSG_SESSION_ROLE, &role),
        frame(1, MSG_SESSION_RENDER, &RenderPacket::live(update)),
    ]
}

/// Asks for the session, then for the attachment.
const ATTACHING: [&[&str]; 2] = [&["attach", "alpha", "--no-create", "--no-record"], &["watch", "alpha"]];

#[track_caller]
fn assert_status(output: &Output, status: i32, says: &str) {
    let error = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(status), "{error}");
    assert!(error.contains(says), "{error}");
}

// The daemon lists an attachment before its client has read all of this, so a
// daemon that ends or is replaced can cut it at any point (cleat#441).
#[test]
fn a_daemon_that_goes_away_in_the_handshake_asks_for_a_fresh_connect() {
    for args in ATTACHING {
        for sent in 0..opening().len() {
            let whole = opening();
            // The next piece is cut too.
            let bytes = [whole[..sent].concat(), whole[sent][..whole[sent].len() / 2].to_vec()].concat();
            let daemon = Daemon::new(move |request| match request {
                "GET /sessions/alpha HTTP/1.1" => Answer::Close(inspect("ghostty")),
                "POST /connect HTTP/1.1" => Answer::Close(bytes.clone()),
                other => panic!("{other}"),
            });
            assert_status(&daemon.run(args), 75, "read ");
        }
        // Before it has said anything, as it is asked for the session.
        let daemon = Daemon::new(|_| Answer::Close(Vec::new()));
        assert_status(&daemon.run(args), 75, "connection closed before HTTP response headers completed");
    }
}

#[test]
fn a_daemon_that_goes_away_before_a_plain_stream_opens_asks_for_a_fresh_connect() {
    for (args, path) in ATTACHING.into_iter().zip(["attach", "watch"]) {
        for sent in [&b""[..], b"HTTP/1.1 101 Switch"] {
            let daemon = Daemon::new(move |request| match request.strip_prefix("GET ") {
                Some(_) => Answer::Close(inspect("passthrough")),
                None => {
                    assert_eq!(request, format!("POST /sessions/alpha/{path} HTTP/1.1"));
                    Answer::Close(sent.to_vec())
                }
            });
            assert_status(&daemon.run(args), 75, "upgrade response");
        }
    }
}

#[test]
fn a_refused_handshake_is_not_worth_another() {
    let refusal = b"HTTP/1.1 409 Conflict\r\n\r\n{\"error\":\"it shows its own output\"}";
    for args in ATTACHING {
        let daemon = Daemon::new(move |request| match request.strip_prefix("GET ") {
            Some(_) => Answer::Close(inspect("ghostty")),
            None => Answer::Close(refusal.to_vec()),
        });
        assert_status(&daemon.run(args), 1, "it shows its own output");
    }
}

#[test]
fn a_handshake_is_bounded_and_what_follows_it_is_not() {
    for args in ATTACHING {
        let connects = AtomicUsize::new(0);
        let open_for = Duration::from_millis(2500);
        let daemon = Daemon::new(move |request| match request.strip_prefix("GET ") {
            Some(_) => Answer::Close(inspect("ghostty")),
            // Attached for longer than the deadline. The client then connects again by itself.
            None if connects.fetch_add(1, Ordering::SeqCst) == 0 => Answer::CloseAfter(opening().concat(), open_for),
            None => Answer::Silence,
        });
        let started = Instant::now();
        let output = daemon.run(&[&["--deadline", "1s"], args].concat());
        assert_status(&output, 75, &format!("{} alpha timed out after 1s", args[0]));
        assert!(started.elapsed() >= open_for + Duration::from_secs(1), "{:?}", started.elapsed());
    }
}

/// Verbs that change something, whose outcome a silent daemon leaves unknown.
const CHANGING: &[&[&str]] = &[
    &["tag", "alpha", "+a"],
    &["recognizer", "set", "alpha", "claude"],
    &["detach", "alpha"],
    &["kill", "alpha"],
    &["send-keys", "alpha", "Enter"],
    &["signal", "alpha", "INT"],
    &["record", "alpha"],
    &["recording", "pause", "alpha"],
    &["recording", "resume", "alpha"],
    &["recording", "discard", "alpha"],
    &["mark", "alpha"],
    &["send", "alpha", "text"],
    &["send", "alpha", "text", "--submit", "--key", "k"],
    &["clear-composer", "alpha", "--draft", "text", "--controller-idle", "1s"],
    &["restore-composer", "alpha", "--controller-idle", "1s"],
    &["interrupt", "alpha"],
    &["escape", "alpha"],
    #[cfg(unix)]
    &["transfer", "alpha", "--to", "other", "--timeout", "1ms"],
    #[cfg(feature = "ghostty-vt")]
    &["launch", "alpha"],
];

const ASKING: &[&[&str]] = &[
    &["attach", "alpha", "--no-create", "--no-record"],
    &["watch", "alpha"],
    &["packets", "alpha"],
    &["capture", "alpha"],
    &["transcript", "alpha", "--since-marker", "m"],
    &["replay", "--session", "alpha", "--since-marker", "m"],
    &["inspect", "alpha"],
    &["inspect", "alpha", "--screen"],
    &["recording", "status", "alpha"],
    &["wait", "alpha", "--text", "x", "--timeout", "0"],
    &["expect", "alpha", "--text", "x", "--since", "0", "--timeout", "0"],
    &["list"],
    &["list", "--watch"],
    &["server", "handover"],
    &["version", "--daemon"],
    &["daemons"],
];

#[test]
fn a_verb_whose_daemon_says_nothing_ends_and_says_so() {
    let daemon = Daemon::new(|_| Answer::Silence);
    let cases: Vec<_> = CHANGING.iter().map(|args| (*args, true)).chain(ASKING.iter().map(|args| (*args, false))).collect();
    for cases in cases.chunks(6) {
        thread::scope(|scope| {
            for (args, changes) in cases {
                let daemon = &daemon;
                scope.spawn(move || {
                    let output = daemon.run(&[&["--deadline", "2s"], *args].concat());
                    let error = String::from_utf8_lossy(&output.stderr);
                    let status = if matches!(args[0], "attach" | "watch") { 75 } else { 124 };
                    assert_eq!(output.status.code(), Some(status), "{args:?}: {error}");
                    let words = if matches!(args[0], "recognizer" | "recording" | "server") { 2 } else { 1 };
                    let session = if error.contains(" alpha timed out") { " alpha" } else { "" };
                    assert_eq!(session.is_empty(), !args.contains(&"alpha"), "{args:?}: {error}");
                    assert!(error.contains(&format!("cleat {}{session} timed out after 2s", args[..words].join(" "))), "{args:?}: {error}");
                    assert_eq!(error.contains("its outcome is unknown"), *changes, "{args:?}: {error}");
                });
            }
        });
    }
}

// The proxy and the daemon itself only connect and then stream.
#[test]
fn every_verb_is_tried_against_a_silent_daemon() {
    let tried: Vec<_> = CHANGING.iter().chain(ASKING).map(|args| args[0]).collect();
    let left_out = ["serve", "proxy", "help", "launch", "transfer"];
    for verb in cleat::cli::command().get_subcommands() {
        let name = verb.get_name();
        assert!(tried.contains(&name) || left_out.contains(&name), "{name} is not tried against a silent daemon");
    }
}

#[test]
fn a_session_that_no_longer_answers_is_not_taken_for_ended() {
    let daemon = Daemon::new(|request| match request {
        "DELETE /sessions/alpha HTTP/1.1" => Answer::Close(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n".to_vec()),
        _ => Answer::Silence,
    });
    let output = daemon.run(&["--deadline", "1s", "kill", "alpha", "--purge"]);
    assert_status(&output, 124, "cleat kill alpha timed out after 1s; it may have taken effect: its outcome is unknown");
    let layout = RuntimeLayout::new(daemon.root.path().to_owned());
    assert!(layout.session_dir("alpha").join("session.cast").exists(), "it purged a session that may be live");
}

#[test]
fn the_environment_sets_the_deadline_and_a_wrong_one_is_refused() {
    let daemon = Daemon::new(|_| Answer::Silence);
    let output = daemon.command(&["capture", "alpha"]).env("CLEAT_DEADLINE", "300ms").output().unwrap();
    assert_status(&output, 124, "cleat capture alpha timed out after 300ms");
    for wrong in ["0s", "soon"] {
        assert_status(&daemon.run(&["--deadline", wrong, "capture", "alpha"]), 2, "--deadline");
    }
}
