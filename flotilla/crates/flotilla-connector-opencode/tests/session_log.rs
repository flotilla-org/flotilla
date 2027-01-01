//! OpenCode's session log against a recorded run of the real harness, which the feeder writes as it
//! runs it. `REPLAY=record` drives the tree's feeder (Node 24) over `opencode` (or `$OPENCODE`) at
//! the version the stdlib layer pins, and rewrites that version's fixture and the log that
//! `conversation.rs` reads. The model is a local stand-in, so recording needs no account; it
//! notes whether a request carried the word the first turn held.

use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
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
use flotilla_connector_opencode::{OpenCode, HARNESS};
use flotilla_session_log_testkit::{
    check_compaction, check_early_identity, check_replacements, check_restores, check_resume, check_whole_lines, fixtures, pinned_version,
    restore_into, Fixture, LiveHome, Recorder, Restore, StepKind,
};
use serde_json::{json, Value};

const WORD: &str = "heron";

fn log(version: &str) -> &'static dyn SessionLog {
    OpenCode.session_log(version).expect("every recorded version is declared")
}

fn recorded() -> &'static [Fixture] {
    static FIXTURES: OnceLock<Vec<Fixture>> = OnceLock::new();
    FIXTURES.get_or_init(|| fixtures(&fixtures_dir(), HARNESS, record))
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

#[test]
fn a_session_is_identified_from_its_logs_path() {
    for fixture in recorded() {
        check_early_identity(fixture, log(&fixture.version));
    }
}

// The recorded resume follows a feeder killed in the middle of a turn.
#[test]
fn resuming_a_session_appends_to_its_log() {
    for fixture in recorded() {
        check_resume(fixture, log(&fixture.version));
    }
}

#[test]
fn compaction_appends_to_the_log() {
    for fixture in recorded() {
        check_compaction(fixture, log(&fixture.version));
    }
}

#[test]
fn nothing_replaces_a_log() {
    for fixture in recorded() {
        check_replacements(fixture, log(&fixture.version));
    }
}

#[test]
fn logs_end_in_whole_lines() {
    for fixture in recorded() {
        check_whole_lines(fixture, log(&fixture.version));
    }
}

#[test]
fn a_session_resumes_from_its_log_alone() {
    for fixture in recorded() {
        check_restores(fixture, log(&fixture.version));
    }
}

#[test]
fn only_a_recorded_version_has_a_session_log() {
    assert!(OpenCode.session_log("2.6.0").is_none());
}

/// A stand-in for a chat completions API, which says what the last message asks for.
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
                let noted = noted.clone();
                thread::spawn(move || answer(stream, &noted));
            }
        });
        Self { port, heard }
    }

    fn config(&self) -> String {
        let model = json!({"name": "Stand-in", "limit": {"context": 100_000, "output": 4_000}});
        let options = json!({"baseURL": format!("http://127.0.0.1:{}/v1", self.port), "apiKey": "none"});
        json!({"provider": {"stand-in": {"npm": "@ai-sdk/openai-compatible", "name": "Stand-in", "models": {"m": model}, "options": options}}})
            .to_string()
    }
}

fn answer(stream: TcpStream, heard: &AtomicBool) -> Option<()> {
    let mut reader = BufReader::new(stream);
    let mut length = 0;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).ok()? == 0 || header == "\r\n" {
            break;
        }
        if let Some((_, value)) = header.split_once(':').filter(|(name, _)| name.eq_ignore_ascii_case("content-length")) {
            length = value.trim().parse().ok()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    let holds = String::from_utf8_lossy(&body).contains(WORD);
    heard.fetch_or(holds, Ordering::SeqCst);
    let request: Value = serde_json::from_slice(&body).ok()?;
    let last = request["messages"].as_array()?.last()?;
    let parts = last["content"].as_array().into_iter().flatten().filter_map(|part| part["text"].as_str());
    let asked = last["content"].as_str().map_or_else(|| parts.collect(), str::to_owned);

    let mut stream = reader.into_inner();
    stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n").ok()?;
    let mut say = |choices: Value, more: Value| {
        let mut chunk = json!({"id": "x", "object": "chat.completion.chunk", "created": 1, "model": "m", "choices": choices});
        chunk.as_object_mut()?.extend(more.as_object()?.clone());
        write!(stream, "data: {chunk}\n\n").ok()
    };
    let mut delta = |delta: Value, finish: Option<&str>| say(json!([{"index": 0, "delta": delta, "finish_reason": finish}]), json!({}));
    let call = |name: &str, input: Value| {
        let function = json!({"name": name, "arguments": input.to_string()});
        json!({"tool_calls": [{"index": 0, "id": format!("call_{name}"), "type": "function", "function": function}]})
    };
    let finish = match asked.as_str() {
        _ if last["role"] == "tool" => delta(json!({"content": "That is done."}), None).map(|()| "stop"),
        "Run it." => delta(json!({"role": "assistant", "content": "I will run it."}), None)
            .and_then(|()| delta(call("shell", json!({"command": "echo ran", "description": "Say so"})), None))
            .map(|()| "tool_calls"),
        "Delegate it." => {
            let input = json!({"agent": "general", "description": "a child's job", "prompt": "Do the job."});
            delta(call("subagent", input), None).map(|()| "tool_calls")
        }
        "Wait." => {
            delta(json!({"role": "assistant", "content": "Waiting."}), None)?;
            thread::sleep(Duration::from_secs(30));
            None
        }
        _ if asked.contains("structured summary") => {
            let told = if holds { WORD } else { "nothing" };
            delta(json!({"role": "assistant", "content": format!("## Objective\n- {told}")}), None).map(|()| "stop")
        }
        _ => delta(json!({"role": "assistant", "content": "OK"}), None).map(|()| "stop"),
    }?;
    delta(json!({}), Some(finish))?;
    say(json!([]), json!({"usage": {"prompt_tokens": 10, "completion_tokens": 1, "total_tokens": 11}}))?;
    stream.write_all(b"data: [DONE]\n\n").ok()
}

/// One feeder running OpenCode, driven as Fearnought's server drives it.
struct Feeder {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<Value>,
    thread: String,
}

impl Feeder {
    fn start(program: &str, model: &Model, root: &Path, home: &Path, resume: Option<&str>) -> Self {
        let feeder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../fearnought/feeders/acp/acp-feeder.mjs");
        let start = resume.map_or_else(|| vec!["--new"], |thread| vec!["--thread", thread]);
        let mut child = Command::new("node")
            .arg(feeder)
            .args(["--harness", HARNESS, "--program", program, "--model", "stand-in/m", "--approval", "never"])
            .arg("--cwd")
            .arg(root.join("work"))
            .arg("--home")
            .arg(home)
            .args(start)
            .env_clear()
            .env("HOME", root.join("user"))
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("OPENCODE_API_KEY", "no-key")
            .env("OPENCODE_CONFIG_CONTENT", model.config())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start the feeder");
        let stdout = child.stdout.take().expect("piped stdout");
        let (send, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if send.send(serde_json::from_str(&line).expect("an event or a reply")).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take();
        let mut feeder = Self { child, stdin, lines, thread: String::new() };
        let idle = feeder.until(|line| line["key"] == "status" && line["snapshot"] == "idle");
        feeder.thread = idle["threadId"].as_str().expect("a thread id").to_owned();
        feeder
    }

    fn until(&self, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            let line = self.lines.recv_timeout(Duration::from_secs(60)).expect("the feeder goes on");
            if wanted(&line) {
                return line;
            }
        }
    }

    fn control(&mut self, mut control: Value) {
        control["id"] = "c".into();
        control["threadId"] = self.thread.as_str().into();
        writeln!(self.stdin.as_mut().expect("its stdin"), "{control}").expect("write a control");
    }

    fn prompt(&mut self, text: &str) {
        self.control(json!({"control": "run", "input": {"messages": [{"id": "m", "role": "user", "content": text}]}}));
    }

    fn idle(&self) {
        self.until(|line| line["key"] == "status" && line["snapshot"] == "idle" && line["threadId"] == self.thread.as_str());
    }

    fn turn(&mut self, text: &str) {
        self.prompt(text);
        self.idle();
    }

    /// Starts a turn that does not end, and returns once the agent has spoken in it.
    fn wait(&mut self) {
        self.prompt("Wait.");
        self.until(|line| line["type"] == "TextMessageContent" && line["delta"] == "Waiting.");
    }

    fn stop(mut self) {
        drop(self.stdin.take());
        assert!(self.child.wait().expect("the feeder ends").success());
    }
}

fn fresh(dir: PathBuf) -> PathBuf {
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create a fresh directory");
    dir
}

fn record() -> Fixture {
    let pinned = pinned_version(HARNESS);
    let program = std::env::var("OPENCODE").unwrap_or_else(|_| "opencode".into());
    let version = Command::new(&program).arg("--version").output().expect("run opencode --version");
    assert!(String::from_utf8_lossy(&version.stdout).trim().ends_with(&format!("v{pinned}")), "record against the pinned version");
    let root = fresh("/tmp/flotilla-session-log-opencode".into());
    fresh(root.join("work"));
    fresh(root.join("user"));
    let home = fresh(root.join("home"));
    let model = Model::start();
    let start = |home: &Path, resume: Option<&str>| Feeder::start(&program, &model, &root, home, resume);
    let mut recorder = Recorder::new(&home);

    let mut feeder = start(&home, None);
    let thread = feeder.thread.clone();
    feeder.turn(&format!("Remember the word {WORD}."));
    feeder.turn("Run it.");
    feeder.stop();
    recorder.step(StepKind::Start, &thread, None);

    let mut feeder = start(&home, Some(&thread));
    feeder.wait();
    feeder.control(json!({"control": "stop"}));
    feeder.idle();
    feeder.wait();
    feeder.child.kill().expect("kill the feeder");
    feeder.child.wait().expect("the feeder is gone");
    // OpenCode ends by itself, its stdin closed.
    thread::sleep(Duration::from_secs(1));
    let mut feeder = start(&home, Some(&thread));
    feeder.turn("Go on.");
    recorder.step(StepKind::Resume, &thread, None);
    feeder.turn("Delegate it.");
    recorder.step(StepKind::Subagent, &thread, None);
    feeder.turn("/compact");
    feeder.stop();
    recorder.step(StepKind::Compact, &thread, None);

    let files: BTreeSet<String> = log(&pinned).restore_set(&ThreadId::new(&thread).expect("a thread id"), &LiveHome(&home));
    let restored = fresh(root.join("restored"));
    restore_into(&home, &restored, &files);
    let mut feeder = start(&restored, Some(&thread));
    model.heard.store(false, Ordering::SeqCst);
    feeder.turn("Which word did I ask you to remember?");
    feeder.stop();
    if std::env::var("REPLAY").as_deref() == Ok("record") {
        let conversation = fixtures_dir().join(format!("conversation/{HARNESS}-{pinned}.jsonl"));
        fs::copy(home.join(format!("conversations/{thread}.jsonl")), conversation).expect("keep the log");
    }
    let restore = Restore { thread, files, recalled: model.heard.load(Ordering::SeqCst) };
    recorder.finish(HARNESS, &pinned, vec![restore])
}
