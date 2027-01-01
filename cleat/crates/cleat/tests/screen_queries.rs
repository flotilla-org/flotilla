#![cfg(unix)]

use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

#[cfg(feature = "ghostty-vt")]
use cleat::runtime::TerminalSize;
use cleat::{runtime::RuntimeLayout, server::SessionService};
use cleat_protocol::vt::VtEngineKind;
use serde_json::{json, Value};

struct Fixture {
    temp: tempfile::TempDir,
    daemon: Child,
    service: SessionService,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let daemon = Command::new(env!("CARGO_BIN_EXE_cleat"))
            .args(["--runtime-root", temp.path().to_str().unwrap(), "serve"])
            .env_remove("CLEAT_DAEMON")
            .env_remove("CLEAT_SESSION")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let service = SessionService::new(RuntimeLayout::new(temp.path().into()));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !temp.path().join("default/socket").exists() {
            assert!(Instant::now() < deadline, "daemon did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        Self { temp, daemon, service }
    }
    fn cli(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_cleat"))
            .args(["--runtime-root", self.temp.path().to_str().unwrap()])
            .args(args)
            .env_remove("CLEAT_DAEMON")
            .env_remove("CLEAT_SESSION")
            .output()
            .unwrap()
    }
    fn http(&self, id: &str, method: &str, query: &str, body: Value) -> (u16, Value) {
        let mut stream = UnixStream::connect(cleat::session::session_socket_path(self.temp.path(), id)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let body = body.to_string();
        write!(
            stream,
            "{method} /sessions/{id}/{query} HTTP/1.1\r\nHost: cleat\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        (head.split_whitespace().nth(1).unwrap().parse().unwrap(), serde_json::from_str(body).unwrap())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.service.kill("screen");
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

// No-VT screen queries must fail explicitly, including selector waits that
// would otherwise remain pending. Malformed selectors are client errors.
#[test]
fn unsupported_screen_queries() {
    let f = Fixture::new();
    f.service.create(Some("screen".into()), Some(VtEngineKind::Passthrough), None, Some("sleep 120".into()), false).unwrap();
    for query in ["screen", "screen?tree=1", "screen?select=region"] {
        let (status, body) = f.http("screen", "GET", query, json!(null));
        assert_eq!(status, 409);
        assert_eq!(body["error"]["code"], "unsupported");
    }
    let (status, body) = f.http("screen", "GET", "screen?select=%3Ainvalid", json!(null));
    assert_eq!(status, 400);
    assert_eq!(body["error"]["code"], "invalid_selector");
    let start = Instant::now();
    let output = f.cli(&["wait", "screen", "--select", "region", "--timeout", "60"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(String::from_utf8_lossy(&output.stderr).contains("unsupported"));
}

// Replay the #312 Claude and Codex recordings through real daemon sessions.
// CLI and HTTP select the graph composer/footer regions, both with an attached
// packet watcher and without one; no role recognizer is required.
#[cfg(feature = "ghostty-vt")]
#[test]
fn recorded_sessions_select_regions_and_wait() {
    for (cast, composer, footer) in [
        (include_str!("../../../docs/design/semantic-prompt-evidence/osc133-codex-normal.cast"), "draft probe", "GPT-6.1-Sol"),
        (include_str!("../../../docs/design/semantic-prompt-evidence/osc133-claude-ready-normal.cast"), "draft probe", "auto mode on"),
    ] {
        let f = Fixture::new();
        let mut lines = cast.lines();
        let header: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        let output: String = lines
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|event| event[1] == "o")
            .map(|event| event[2].as_str().unwrap().to_string())
            .collect();
        let path = f.temp.path().join("output");
        std::fs::write(&path, output).unwrap();
        f.service
            .create_with_size(
                Some("screen".into()),
                Some(VtEngineKind::Ghostty),
                None,
                Some(format!("stty raw -echo; cat {}; sleep 120", path.display())),
                false,
                TerminalSize {
                    cols: header["term"]["cols"].as_u64().unwrap() as u16,
                    rows: header["term"]["rows"].as_u64().unwrap() as u16,
                },
            )
            .unwrap();
        assert_eq!(f.cli(&["wait", "screen", "--text", composer, "--timeout", "10"]).status.code(), Some(0));
        let (mut packets, _) = f.service.connect_packets("screen").unwrap();
        packets.open_channel(1, "screen", cleat_protocol::packet::ChannelRole::Watcher).unwrap();
        let _ = packets.read_render(1).unwrap();
        // Keep a legacy HTTP attachment alive alongside the packet watcher.
        let mut http_watch = UnixStream::connect(cleat::session::session_socket_path(f.temp.path(), "screen")).unwrap();
        http_watch.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let body = json!({"cols":header["term"]["cols"],"rows":header["term"]["rows"],"capabilities":{"color_level":"true_color","kitty_keyboard":true}}).to_string();
        write!(http_watch, "POST /sessions/screen/watch HTTP/1.1\r\nHost: cleat\r\nContent-Length: {}\r\nConnection: Upgrade\r\nUpgrade: cleat-attach/1\r\nx-cleat-output-context: {{\"version\":1,\"context\":{{\"kind\":\"external\"}}}}\r\n\r\n{body}", body.len()).unwrap();
        let mut response = Vec::new();
        while !response.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            http_watch.read_exact(&mut byte).unwrap();
            response.push(byte[0]);
        }
        assert!(String::from_utf8_lossy(&response).starts_with("HTTP/1.1 101"), "{}", String::from_utf8_lossy(&response));
        for text in [composer, footer] {
            let select = format!("region:has-text('{text}'):last-match");
            let cli = f.cli(&["inspect", "screen", "--screen", "--select", &select]);
            assert!(cli.status.success(), "{}", String::from_utf8_lossy(&cli.stderr));
            let cli: Value = serde_json::from_slice(&cli.stdout).unwrap();
            let encoded: String = select.bytes().map(|b| format!("%{b:02X}")).collect();
            let (status, http) = f.http("screen", "GET", &format!("screen?select={encoded}"), json!(null));
            assert_eq!(status, 200);
            assert_eq!(cli, http);
            let node = &cli["nodes"][0];
            assert_eq!(node["element"], "region", "selector {select}: {cli}; screen={:?}", f.service.capture("screen"));
            assert!(node["text"].as_str().unwrap().contains(text));
            assert_eq!(node["attributes"]["provenance"], "graph");
            assert!(node["confidence"].is_number());
            assert!(node["bounds"]["width"].as_u64().unwrap() > 0);
            let ready = f.cli(&["wait", "screen", "--select", &select, "--timeout", "0", "--json"]);
            assert_eq!(ready.status.code(), Some(0));
            assert_eq!(serde_json::from_slice::<Value>(&ready.stdout).unwrap()["condition"], json!({"kind":"select","select":select}));
        }
        let (_, raw) = f.http("screen", "GET", "screen", json!(null));
        let text = f.cli(&["inspect", "screen", "--screen", "--text-only"]);
        assert_eq!(String::from_utf8(text.stdout).unwrap(), format!("{}\n", raw["text"].as_str().unwrap()));
        drop(packets);
        let (_, ready) = f.http("screen", "POST", "wait", json!({"select":"region","timeout_ms":0}));
        assert_eq!(ready["condition"]["kind"], "select");
        let timeout = f.cli(&["wait", "screen", "--select", "dialog", "--timeout", "0.05", "--json"]);
        assert_eq!(timeout.status.code(), Some(1));
        assert_eq!(serde_json::from_slice::<Value>(&timeout.stdout).unwrap()["status"], "timeout");
        let invalid = f.cli(&["wait", "screen", "--select", "region:nth-match(0)"]);
        assert_eq!(invalid.status.code(), Some(2));
    }
}

// An unmatched selector stays pending, then fires on new output; it ORs with
// existing conditions and reports the actual winner through HTTP and the CLI.
#[cfg(feature = "ghostty-vt")]
#[test]
fn selector_wait_observes_later_output_and_ors() {
    let f = Fixture::new();
    f.service
        .create(
            Some("screen".into()),
            Some(VtEngineKind::Ghostty),
            None,
            Some("stty raw -echo; printf initial; dd bs=1 count=1 >/dev/null 2>&1; printf '\\r\\nready'; sleep 120".into()),
            false,
        )
        .unwrap();
    assert_eq!(f.cli(&["wait", "screen", "--text", "initial", "--timeout", "10"]).status.code(), Some(0));
    std::thread::scope(|scope| {
        let (sender, receiver) = std::sync::mpsc::channel();
        let f = &f;
        scope.spawn(move || {
            sender
                .send(f.cli(&["wait", "screen", "--select", "region:has-text('ready')", "--idle-time", "30", "--timeout", "5", "--json"]))
                .unwrap();
        });
        assert!(
            matches!(receiver.recv_timeout(Duration::from_millis(200)), Err(std::sync::mpsc::RecvTimeoutError::Timeout)),
            "unmatched selector returned early"
        );
        f.service.send_keys("screen", b"x").unwrap();
        let output = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
        let ready: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(ready["condition"]["kind"], "select");
    });
    let (status, ready) =
        f.http("screen", "POST", "wait", json!({"select":"dialog","conditions":[{"kind":"output_idle","quiet_ms":0}],"timeout_ms":1000}));
    assert_eq!(status, 200);
    assert_eq!(ready["condition"]["kind"], "output_idle");
    let (status, ready) =
        f.http("screen", "POST", "wait", json!({"select":"dialog","conditions":[{"kind":"text_match","text":"ready"}],"timeout_ms":1000}));
    assert_eq!(status, 200);
    assert_eq!(ready["condition"]["kind"], "text_match");
    for select in ["", "region:nth-child(2n+1)", "region:nth-match(0)"] {
        let (status, invalid) = f.http("screen", "POST", "wait", json!({"select":select,"timeout_ms":1000}));
        assert_eq!(status, 400);
        assert_eq!(invalid["error"]["code"], "invalid_selector");
    }
}

// Retained exited sessions have no active selector wait. Report session_gone
// before reading a tree, while retaining the existing program-status semantics.
#[cfg(feature = "ghostty-vt")]
#[test]
fn selector_wait_on_retained_exit_is_session_gone() {
    let f = Fixture::new();
    f.service
        .create(
            Some("screen".into()),
            Some(VtEngineKind::Ghostty),
            None,
            Some("printf '\\033]7501;state=done:id=finished\\007'".into()),
            false,
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !f.service.inspect("screen").is_ok_and(|result| result.session.state == "exited") {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = f.cli(&["wait", "screen", "--select", "screen", "--json", "--timeout", "0"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(serde_json::from_slice::<Value>(&output.stdout).unwrap()["status"], "session_gone");
}

// The bundled Claude recognizer reaches the public CLI screen selector after
// replaying a real draft; the PTY child is the recorded application boundary.
#[cfg(feature = "ghostty-vt")]
#[test]
fn claude_composer_inspect_end_to_end() {
    let f = Fixture::new();
    let cast = include_str!("../../../recognizers/fixtures/claude-code/auth-80x24.cast");
    let mut output = String::new();
    for line in cast.lines().skip(1) {
        let event: Value = serde_json::from_str(line).unwrap();
        if event[1] == "m" && event[2] == "draft" {
            break;
        }
        if event[1] == "o" {
            output.push_str(event[2].as_str().unwrap());
        }
    }
    let path = f.temp.path().join("output");
    std::fs::write(&path, output).unwrap();
    f.service
        .create_with_options(
            Some("screen".into()),
            Some(VtEngineKind::Ghostty),
            None,
            Some(format!("stty raw -echo; cat {}; sleep 120", path.display())),
            cleat::session::SessionStartOptions {
                initial_size: TerminalSize { cols: 80, rows: 24 },
                tags: vec!["recognizer:claude-code".into()],
                ..Default::default()
            },
        )
        .unwrap();
    let ready = f.cli(&["wait", "screen", "--select", "composer[value='Describe the throwaway file.']", "--timeout", "10"]);
    assert!(ready.status.success(), "{:?}\n{:?}", f.service.inspect("screen"), f.service.capture("screen"));
    let result = f.cli(&["inspect", "screen", "--screen", "--select", "composer"]);
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let result: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(result["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(result["nodes"][0]["attributes"]["value"], "Describe the throwaway file.");
}

// flotilla-org/flotilla#5917: Claude Code answers typed spaces by moving the cursor and drawing
// nothing. The child replays the recorded prompt, waits for the spaces, then replays the answer.
#[cfg(feature = "ghostty-vt")]
#[test]
fn a_send_guarded_on_an_empty_composer_is_refused_after_only_the_cursor_moved() {
    use std::io::BufRead;
    let f = Fixture::new();
    let cast = include_str!("../../../recognizers/fixtures/claude-code/crew-cursor-shown-2.1.354-200x50.cast");
    let (mut prompt, mut answer, mut marker) = (String::new(), String::new(), String::new());
    for line in cast.lines().skip(1) {
        let event: Value = serde_json::from_str(line).unwrap();
        let data = event[2].as_str().unwrap();
        match event[1].as_str().unwrap() {
            "m" if data == "draft-space" => break,
            "m" => marker = data.into(),
            "o" if marker == "cleared" => answer.push_str(data),
            "o" => prompt.push_str(data),
            _ => {}
        }
    }
    assert_eq!(answer, "\x1b[?2026h\x1b[?25l\x1b[3C\x1b[?25h\x1b[?2026l");
    let path = |name: &str| f.temp.path().join(name).display().to_string();
    std::fs::write(path("prompt"), prompt).unwrap();
    std::fs::write(path("answer"), answer).unwrap();
    nix::unistd::mkfifo(path("steps").as_str(), nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR).unwrap();
    let (step, steps) = std::sync::mpsc::channel();
    let fifo = path("steps");
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(std::fs::File::open(fifo).unwrap()).lines() {
            let _ = step.send(line.unwrap());
        }
    });
    // The answer to a cursor-position query, which ends in `R`, says Cleat has read all before it.
    let script = format!(
        "stty raw -echo; exec 3>'{}'; \
         seen() {{ printf '\\033[6n'; while [ \"$(dd bs=1 count=1 2>/dev/null)\" != R ]; do :; done; echo \"$1\" >&3; }}; \
         cat '{}'; seen prompt; dd bs=1 count=3 >/dev/null 2>&1; cat '{}'; seen answer; sleep 120",
        path("steps"),
        path("prompt"),
        path("answer")
    );
    f.service
        .create_with_options(
            Some("screen".into()),
            Some(VtEngineKind::Ghostty),
            None,
            Some(script),
            cleat::session::SessionStartOptions {
                initial_size: TerminalSize { cols: 200, rows: 50 },
                tags: vec!["recognizer:claude-code".into()],
                ..Default::default()
            },
        )
        .unwrap();
    let await_step = |name: &str| assert_eq!(steps.recv_timeout(Duration::from_secs(20)).as_deref(), Ok(name));
    let composer = || {
        let output = f.cli(&["inspect", "screen", "--screen", "--select", "composer"]);
        let screen: Value = serde_json::from_slice(&output.stdout).unwrap();
        screen["nodes"][0]["attributes"]["value"].as_str().map(str::to_owned)
    };
    await_step("prompt");
    assert_eq!(composer().as_deref(), Some(""));
    assert!(f.cli(&["send", "screen", "--no-enter", "   "]).status.success());
    await_step("answer");
    let sent = f.cli(&["send", "screen", "--submit", "--if", "composer[value='']", "too early"]);
    let refusal = String::from_utf8_lossy(&sent.stderr);
    assert_eq!(sent.status.code(), Some(1), "{refusal}");
    assert!(refusal.contains("not-matched"), "{refusal}");
    assert_eq!(composer().as_deref(), Some("   "));
}

/// A child that writes `parts` one at a time, each when it has read a byte, and the first at
/// once. `await_part` returns when Cleat has read all of the part and what came before it.
#[cfg(feature = "ghostty-vt")]
struct Replay {
    steps: std::sync::mpsc::Receiver<String>,
}
#[cfg(feature = "ghostty-vt")]
impl Replay {
    fn start(f: &Fixture, recognizer: &str, size: TerminalSize, parts: &[String]) -> Self {
        use std::io::BufRead;
        let path = |name: &str| f.temp.path().join(name).display().to_string();
        for (index, part) in parts.iter().enumerate() {
            std::fs::write(path(&format!("part-{index}")), part).unwrap();
        }
        nix::unistd::mkfifo(path("steps").as_str(), nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR).unwrap();
        let (step, steps) = std::sync::mpsc::channel();
        let fifo = path("steps");
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(std::fs::File::open(fifo).unwrap()).lines() {
                let _ = step.send(line.unwrap());
            }
        });
        // `go` is the test's byte. The answer to a cursor-position query, which ends in `R`, says
        // that Cleat has read all before it; the recording's own queries are answered before that.
        let script = format!(
            "stty raw -echo; exec 3>'{}'; until_byte() {{ while [ \"$(dd bs=1 count=1 2>/dev/null)\" != \"$1\" ]; do :; done; }}; \
             i=0; while [ $i -lt {} ]; do [ $i = 0 ] || until_byte G; cat '{}'$i; printf '\\033[6n'; until_byte R; echo $i >&3; i=$((i+1)); done; \
             sleep 120",
            path("steps"),
            parts.len(),
            path("part-")
        );
        f.service
            .create_with_options(
                Some("screen".into()),
                Some(VtEngineKind::Ghostty),
                None,
                Some(script),
                cleat::session::SessionStartOptions {
                    initial_size: size,
                    tags: vec![format!("recognizer:{recognizer}")],
                    ..Default::default()
                },
            )
            .unwrap();
        let replay = Self { steps };
        replay.await_part(0);
        replay
    }
    fn await_part(&self, index: usize) {
        assert_eq!(self.steps.recv_timeout(Duration::from_secs(20)), Ok(index.to_string()));
    }
    fn next(&self, f: &Fixture, index: usize) {
        f.service.send_keys("screen", b"G").unwrap();
        self.await_part(index);
    }
}

/// The composer's value and first row, as `inspect --screen` gives them.
#[cfg(feature = "ghostty-vt")]
fn composer(f: &Fixture) -> (Option<String>, Option<u64>) {
    let output = f.cli(&["inspect", "screen", "--screen", "--select", "composer"]);
    let screen: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
    let node = &screen["nodes"][0];
    (node["attributes"]["value"].as_str().map(str::to_owned), node["bounds"]["row"].as_u64())
}

/// When the screen last changed other than by animation or typing, as an observing client
/// that connects now is told.
#[cfg(feature = "ghostty-vt")]
fn output_changed_at(f: &Fixture) -> Option<u64> {
    let (wake, woken) = std::sync::mpsc::channel();
    let wake = std::sync::Arc::new(move || {
        let _ = wake.send(());
    });
    let opener = Box::new(cleat_client::transport::Socket(cleat::session::session_socket_path(f.temp.path(), "screen")));
    let connection = cleat_client::connection::Connection::open_observing(opener, Vec::new(), wake);
    let changed = loop {
        let known = connection.read(|client| {
            client.observations().sessions.get("screen").filter(|known| known.whole).map(|known| known.session.output_changed_at_unix_ms)
        });
        if let Some(changed) = known {
            break changed;
        }
        woken.recv_timeout(Duration::from_secs(20)).expect("the session is observed");
    };
    connection.shutdown();
    changed
}

/// A recording's output, one string for each write, with the markers between them.
#[cfg(feature = "ghostty-vt")]
fn recorded(cast: &str) -> Vec<(bool, String)> {
    let events = cast.lines().skip(1).map(|line| serde_json::from_str::<Value>(line).unwrap());
    events
        .filter(|event| event[1] == "o" || event[1] == "m")
        .map(|event| (event[1] == "m", event[2].as_str().unwrap().to_owned()))
        .collect()
}

// flotilla-org/flotilla#6092: Codex sends some frames as several writes, the drawing in one of
// its own while the cursor is hidden. Cleat reads each of the recorded writes by itself here.
#[cfg(feature = "ghostty-vt")]
#[test]
fn a_frame_read_in_parts_keeps_the_last_reading_and_is_not_output() {
    // Cleat ends a batch that is open for a second, so a look that took as long says nothing.
    const BATCH_ENDS: Duration = Duration::from_secs(1);
    let writes: Vec<String> = recorded(include_str!("../../../recognizers/fixtures/codex/codex-80x24.cast"))
        .into_iter()
        .filter(|(marker, _)| !marker)
        .map(|(_, output)| output)
        .collect();
    // The frame that changes the seconds on the working line, which its second write draws.
    let drawn = (1..writes.len() - 1)
        .find(|&at| {
            writes[at - 1] == "\x1b[?2026h\x1b[?25l" && writes[at].contains("\x1b[11;13H") && writes[at + 1].starts_with("\x1b[?25h")
        })
        .unwrap();
    assert_eq!(writes[drawn + 1..drawn + 3].concat(), "\x1b[?25h\x1b[?2026l");
    let parts = [writes[..drawn - 1].concat(), writes[drawn - 1..=drawn].concat(), writes[drawn + 1..drawn + 3].concat()];
    let completed_in_time = (0..5).any(|_| {
        let f = Fixture::new();
        let replay = Replay::start(&f, "codex", TerminalSize { cols: 80, rows: 24 }, &parts);
        let (before, output) = (composer(&f), output_changed_at(&f));
        assert_eq!(before.0.as_deref(), Some(""));
        let opened = Instant::now();
        replay.next(&f, 1);
        let during = composer(&f);
        let refused = f.cli(&["send", "screen", "--submit", "--if", "composer[value='']", "GR"]);
        assert_eq!(refused.status.code(), Some(1), "a reading of an older screen admits nothing");
        replay.next(&f, 2);
        let in_time = opened.elapsed() < BATCH_ENDS;
        if in_time {
            assert_eq!(during, before);
            assert!(String::from_utf8_lossy(&refused.stderr).contains("not-matched"), "{refused:?}");
            assert_eq!(output_changed_at(&f), output, "a tick of the working line is not output");
        }
        assert_eq!(composer(&f), before);
        let sent = f.cli(&["send", "screen", "--no-enter", "--if", "composer[value='']", "x"]);
        assert!(sent.status.success(), "{sent:?}");
        in_time
    });
    assert!(completed_in_time, "no frame was completed in time");
}

// flotilla-org/flotilla#6093: the program has not drawn anything since, and the recorded draft
// is where the new size put it.
#[cfg(feature = "ghostty-vt")]
#[test]
fn an_attach_at_another_size_has_the_screen_recognized_again() {
    let events = recorded(include_str!("../../../recognizers/fixtures/codex/codex-80x24.cast"));
    let drawn: String =
        events.iter().take_while(|event| **event != (true, "draft".into())).filter(|(marker, _)| !marker).map(|(_, o)| &**o).collect();
    let f = Fixture::new();
    Replay::start(&f, "codex", TerminalSize { cols: 80, rows: 24 }, &[drawn]);
    let draft = "Describe the throwaway file.";
    assert_eq!(composer(&f), (Some(draft.into()), Some(18)));
    // Fewer rows move it up, and fewer columns wrap it.
    for (cols, rows, shown) in [(80, 20, (draft, 17)), (20, 20, ("Describe the throw\nay file.", 13))] {
        let mut stream = UnixStream::connect(cleat::session::session_socket_path(f.temp.path(), "screen")).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let body = json!({
            "cols": cols,
            "rows": rows,
            "capabilities": {"color_level": "sixteen", "kitty_keyboard": false},
            "take": true
        })
        .to_string();
        write!(
            stream,
            "POST /sessions/screen/attach HTTP/1.1\r\nHost: cleat\r\nContent-Length: {}\r\nConnection: Upgrade\r\nUpgrade: cleat-attach/1\r\n\
             x-cleat-output-context: {{\"version\":1,\"context\":{{\"kind\":\"external\"}}}}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut status = [0; 12];
        stream.read_exact(&mut status).unwrap();
        assert_eq!(&status, b"HTTP/1.1 101");
        assert_eq!(composer(&f), (Some(shown.0.into()), Some(shown.1)), "{cols}x{rows}");
    }
    let refused = f.cli(&["send", "screen", "--no-enter", "--if", &format!("composer[value='{draft}']"), "x"]);
    assert!(String::from_utf8_lossy(&refused.stderr).contains("not-matched"), "{refused:?}");
}

// #352: public CLI selectors observe the Codex composer in a replayed session,
// and the empty-composer wait matches the recorded empty checkpoint.
#[cfg(feature = "ghostty-vt")]
#[test]
fn codex_roles_inspect_and_wait_end_to_end() {
    let f = Fixture::new();
    let cast = include_str!("../../../recognizers/fixtures/codex/codex-80x24.cast");
    let mut output = String::new();
    for line in cast.lines().skip(1) {
        let event: Value = serde_json::from_str(line).unwrap();
        if event[1] == "o" {
            output.push_str(event[2].as_str().unwrap());
        }
        if event[1] == "m" && event[2] == "empty" {
            break;
        }
    }
    let path = f.temp.path().join("output");
    std::fs::write(&path, output).unwrap();
    f.service
        .create_with_options(
            Some("screen".into()),
            Some(VtEngineKind::Ghostty),
            None,
            Some(format!("stty raw -echo; cat {}; sleep 120", path.display())),
            cleat::session::SessionStartOptions {
                initial_size: TerminalSize { cols: 80, rows: 24 },
                tags: vec!["recognizer:codex".into()],
                ..Default::default()
            },
        )
        .unwrap();
    let wait = f.cli(&["wait", "screen", "--select", "composer[value='']", "--timeout", "10", "--json"]);
    assert!(
        wait.status.success(),
        "stdout={} stderr={} inspect={:?} capture={:?}",
        String::from_utf8_lossy(&wait.stdout),
        String::from_utf8_lossy(&wait.stderr),
        f.service.inspect("screen"),
        f.service.capture("screen")
    );
    let inspect = f.cli(&["inspect", "screen", "--screen", "--select", "composer"]);
    assert!(inspect.status.success(), "{}", String::from_utf8_lossy(&inspect.stderr));
    let screen: Value = serde_json::from_slice(&inspect.stdout).unwrap();
    assert_eq!(screen["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(screen["nodes"][0]["attributes"]["value"], "");
}
