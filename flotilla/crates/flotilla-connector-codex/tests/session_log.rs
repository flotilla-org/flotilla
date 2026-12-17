//! Codex's session log against a recorded run of the real harness. `REPLAY=record` drives
//! `codex app-server` (or `$CODEX app-server`) at the version the stdlib layer pins and rewrites
//! that version's fixture; otherwise the fixtures are read, the pinned version's and any earlier
//! one's still declared. The model is a local stand-in serving one canned reply, so
//! recording needs no account; it notes whether a request carried the word the first turn held.

use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, OnceLock,
    },
    thread,
    time::Duration,
};

use flotilla_agent_connector::{SessionLog, SessionLogs, ThreadId};
use flotilla_connector_codex::{Codex, HARNESS};
use flotilla_session_log_testkit::{
    check_compaction, check_early_identity, check_fork, check_replacements, check_restores, check_resume, check_whole_lines, fixtures,
    pinned_version, restore_into, Fixture, LiveHome, Recorder, Restore, StepKind,
};
use serde_json::{json, Value};

const WORD: &str = "heron";

fn log(version: &str) -> &'static dyn SessionLog {
    Codex.session_log(version).expect("every recorded version is declared")
}

/// The pinned version's fixture and each earlier version's still kept.
fn recorded() -> &'static [Fixture] {
    static FIXTURES: OnceLock<Vec<Fixture>> = OnceLock::new();
    FIXTURES.get_or_init(|| fixtures(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"), HARNESS, record))
}

#[test]
fn a_thread_is_identified_from_its_rollout_path() {
    for fixture in recorded() {
        check_early_identity(fixture, log(&fixture.version));
    }
}

#[test]
fn resuming_a_thread_appends_to_its_rollout() {
    for fixture in recorded() {
        check_resume(fixture, log(&fixture.version));
    }
}

#[test]
fn compaction_appends_to_the_rollout() {
    for fixture in recorded() {
        check_compaction(fixture, log(&fixture.version));
    }
}

#[test]
fn a_fork_references_its_parents_rollout() {
    for fixture in recorded() {
        check_fork(fixture, log(&fixture.version));
    }
}

#[test]
fn a_revert_writes_a_new_rollout_for_the_same_thread() {
    for fixture in recorded() {
        check_replacements(fixture, log(&fixture.version));
    }
}

#[test]
fn rollouts_end_in_whole_lines() {
    for fixture in recorded() {
        check_whole_lines(fixture, log(&fixture.version));
    }
}

#[test]
fn a_thread_resumes_from_its_restore_set_alone() {
    for fixture in recorded() {
        check_restores(fixture, log(&fixture.version));
    }
}

#[test]
fn only_a_recorded_version_has_a_session_log() {
    assert!(Codex.session_log("0.159.0").is_none());
}

/// A stand-in for the Responses API: every request gets one assistant message.
struct Model {
    port: u16,
    heard: Arc<AtomicBool>,
}

impl Model {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the stand-in model");
        let port = listener.local_addr().expect("its address").port();
        let heard = Arc::new(AtomicBool::new(false));
        let noted = heard.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream);
                let mut length = 0;
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = header.split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") {
                            length = value.trim().parse().unwrap_or(0);
                        }
                    }
                }
                let mut body = vec![0; length];
                if reader.read_exact(&mut body).is_err() {
                    continue;
                }
                if String::from_utf8_lossy(&body).contains(WORD) {
                    noted.store(true, Ordering::SeqCst);
                }
                let mut stream = reader.into_inner();
                let _ = stream.write_all(reply().as_bytes());
            }
        });
        Self { port, heard }
    }

    fn config(&self) -> String {
        format!(
            "model = \"gpt-5\"\nmodel_provider = \"stand-in\"\ncheck_for_update_on_startup = false\n\n\
             [model_providers.stand-in]\nname = \"stand-in\"\nbase_url = \"http://127.0.0.1:{}/v1\"\nwire_api = \"responses\"\n",
            self.port
        )
    }
}

fn reply() -> String {
    let item = json!({"type": "message", "role": "assistant", "id": "msg_stand_in", "status": "completed",
        "content": [{"type": "output_text", "text": "OK", "annotations": []}]});
    let usage = json!({"input_tokens": 10, "output_tokens": 1, "total_tokens": 11});
    let events = [
        ("response.created", json!({"type": "response.created", "response": {"id": "resp_stand_in"}})),
        ("response.output_item.done", json!({"type": "response.output_item.done", "output_index": 0, "item": item})),
        ("response.completed", json!({"type": "response.completed", "response": {"id": "resp_stand_in", "usage": usage}})),
    ];
    let body: String = events.iter().map(|(event, data)| format!("event: {event}\ndata: {data}\n\n")).collect();
    format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}", body.len())
}

/// One `codex app-server` over stdio.
struct AppServer {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<Value>,
    next: u64,
}

impl AppServer {
    fn start(program: &str, home: &Path, cwd: &Path) -> Self {
        let mut child = Command::new(program)
            .arg("app-server")
            .current_dir(cwd)
            .env_clear()
            .env("HOME", home)
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("CODEX_HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start codex app-server");
        let stdout = child.stdout.take().expect("piped stdout");
        let (send, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(message) = serde_json::from_str(&line) {
                    if send.send(message).is_err() {
                        break;
                    }
                }
            }
        });
        let stdin = child.stdin.take().expect("piped stdin");
        let mut server = Self { child, stdin, lines, next: 0 };
        server.request(
            "initialize",
            json!({"clientInfo": {"name": "flotilla-session-log", "version": "0"}, "capabilities": {"experimentalApi": true}}),
        );
        server.send(json!({"method": "initialized"}));
        server
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").expect("write to app-server");
    }

    fn receive(&self) -> Value {
        self.lines.recv_timeout(Duration::from_secs(120)).expect("app-server answers")
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.send(json!({"id": id, "method": method, "params": params}));
        loop {
            let message = self.receive();
            if message["id"] == id && message.get("method").is_none() {
                assert!(message.get("error").is_none(), "{method}: {message}");
                return message["result"].clone();
            }
        }
    }

    fn until(&self, method: &str) {
        while self.receive()["method"] != method {}
    }

    /// Runs a turn to its end and returns its id.
    fn turn(&mut self, thread: &str, text: &str) -> String {
        let started = self.request("turn/start", json!({"threadId": thread, "input": [{"type": "text", "text": text}]}));
        self.until("turn/completed");
        started["turn"]["id"].as_str().expect("a turn id").to_owned()
    }

    fn stop(mut self) {
        drop(self.stdin);
        let _ = self.child.wait();
    }
}

fn thread_of(result: &Value) -> String {
    result["thread"]["id"].as_str().expect("a thread id").to_owned()
}

fn fresh(dir: &Path) -> PathBuf {
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir).expect("create a fresh directory");
    dir.to_owned()
}

fn record() -> Fixture {
    let pinned = pinned_version(HARNESS);
    let program = std::env::var("CODEX").unwrap_or_else(|_| "codex".into());
    let version = Command::new(&program).arg("--version").output().expect("run codex --version");
    assert_eq!(String::from_utf8_lossy(&version.stdout).trim(), format!("codex-cli {pinned}"), "record against the pinned version");
    let root = Path::new("/tmp/flotilla-session-log-codex");
    let (home, cwd) = (fresh(&root.join("home")), fresh(&root.join("work")));
    let model = Model::start();
    fs::write(home.join("config.toml"), model.config()).expect("write config.toml");
    let mut recorder = Recorder::new(&home);

    let mut server = AppServer::start(&program, &home, &cwd);
    let thread = thread_of(&server.request("thread/start", json!({"cwd": cwd})));
    server.turn(&thread, &format!("Remember the word {WORD}."));
    recorder.step(StepKind::Start, &thread, None);
    server.stop();

    let mut server = AppServer::start(&program, &home, &cwd);
    server.request("thread/resume", json!({"threadId": thread}));
    let second = server.turn(&thread, "Reply OK again.");
    recorder.step(StepKind::Resume, &thread, None);
    let fork = thread_of(&server.request("thread/fork", json!({"threadId": thread})));
    recorder.step(StepKind::Fork, &fork, Some(&thread));
    server.request("thread/compact/start", json!({"threadId": thread}));
    server.until("turn/completed");
    recorder.step(StepKind::Compact, &thread, None);
    server.request("thread/revert", json!({"threadId": thread, "beforeTurnId": second}));
    recorder.step(StepKind::Revert, &thread, None);
    server.stop();

    let restores = [fork, thread]
        .into_iter()
        .map(|resumed| {
            let files: BTreeSet<String> = log(&pinned).restore_set(&ThreadId::new(&resumed).expect("a thread id"), &LiveHome(&home));
            let restored = fresh(&root.join("restored"));
            fs::write(restored.join("config.toml"), model.config()).expect("write config.toml");
            restore_into(&home, &restored, &files);
            let mut server = AppServer::start(&program, &restored, &cwd);
            server.request("thread/resume", json!({"threadId": resumed}));
            model.heard.store(false, Ordering::SeqCst);
            server.turn(&resumed, "Which word did I ask you to remember?");
            server.stop();
            Restore { thread: resumed, files, recalled: model.heard.load(Ordering::SeqCst) }
        })
        .collect();
    recorder.finish(HARNESS, &pinned, restores)
}
