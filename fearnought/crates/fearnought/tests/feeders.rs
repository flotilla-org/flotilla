//! The client against the real server running each converted feeder, with
//! its harness scripted. They need Node and Python, so they are ignored
//! unless asked for, as ci/test-feeders.sh asks.
mod common;

use std::env::temp_dir;
use std::fs::{copy, create_dir_all, read_dir, read_to_string, remove_dir_all, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{id, Child, Command, Stdio};

use common::{is_text, prompt, settle, waker, Served, Watcher, WITHIN};
use conversation_events::{Capabilities, Hello, TaskOutput};
use fearnought_client::{Output, PostStatus, Update};
use serde_json::{json, Value};

fn feeders() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../feeders")
}

/// A `--feeder` line: words quoted, for paths with spaces. None of these
/// words holds a quote of its own.
fn line(words: &[&str]) -> String {
    words.iter().map(|w| format!("\"{w}\"")).collect::<Vec<_>>().join(" ")
}

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn hello_of(watcher: &Watcher) -> Hello {
    watcher.seen.iter().find_map(|u| if let Update::Hello(h) = u { Some(h.clone()) } else { None }).expect("a hello")
}

/// Reads the whole of a task's output through the client.
fn output_of(served: &Served, output: &TaskOutput) -> String {
    let (wake, woken) = waker();
    let reading = Output::open(Some(&served.endpoint()), output, false, wake).unwrap();
    let mut text = String::new();
    loop {
        let read = reading.take();
        text.push_str(&read.text);
        if let Some(end) = read.end {
            end.unwrap();
            return text;
        }
        woken.recv_timeout(WITHIN).expect("the output");
    }
}

/// Two watchers answer one interrupt: one answer is taken, the other is
/// refused as answered, and both see the run the taken one started.
fn first_answer_wins(served: &Served, thread: &str, answers: [Value; 2]) -> usize {
    let (first, second) = (served.endpoint(), served.endpoint());
    let (mut one, mut two) = (Watcher::open(&first, thread), Watcher::open(&second, thread));
    let interrupted = |e: &Value| e["type"] == "RunFinished" && e["outcome"]["type"] == "interrupt";
    let finished = one.until_event("the interrupt", interrupted);
    assert_eq!(two.until_event("the interrupt, seen twice", interrupted)["seq"], finished["seq"]);
    let interrupt = finished["outcome"]["interrupts"][0]["id"].as_str().unwrap().to_owned();
    let body = |payload: &Value| {
        json!({"resume": [{"interruptId": interrupt, "status": "resolved", "payload": payload}]}).to_string().into_bytes()
    };
    let posts = [
        first.post(&format!("/threads/{thread}/run"), body(&answers[0])),
        second.post(&format!("/threads/{thread}/run"), body(&answers[1])),
    ];
    let outcomes = posts.map(settle);
    let won = outcomes.iter().position(|o| *o == PostStatus::Accepted).expect("one answer taken");
    let PostStatus::Failed(why) = &outcomes[1 - won] else { panic!("both answers taken: {outcomes:?}") };
    assert!(why.contains("answered"), "{why}");
    for watcher in [&mut one, &mut two] {
        let resumed = watcher.until_event("the answered run", |e| e["type"] == "RunStarted" && e["input"]["resume"].is_array());
        assert_eq!(resumed["input"]["resume"][0]["payload"], answers[won]);
    }
    won
}

#[test]
#[ignore = "needs Node and Python: ci/test-feeders.sh runs it"]
fn the_codex_feeder_serves_through_the_client() {
    let codex = feeders().join("codex");
    let mut app = Command::new("node").arg(codex.join("fake-app-server.mjs")).stdout(Stdio::piped()).spawn().expect("node");
    let mut url = String::new();
    BufReader::new(app.stdout.take().unwrap()).read_line(&mut url).unwrap();
    assert!(url.starts_with("ws://"), "the fake app-server didn't say where it listens: {url:?}");
    let _app = Killed(app);
    let feeder = codex.join("codex-feeder.mjs");
    let served = Served::start(&[line(&["node", feeder.to_str().unwrap(), "--url", url.trim(), "--new", "--cwd", "/w"])], &[]);
    let listed = served.until("/threads", "the main thread", |v| v[0]["title"] == "Main");
    assert_eq!(listed, json!([{"threadId": "th-main", "title": "Main", "cwd": "/w"}]));
    let endpoint = served.endpoint();
    let mut watcher = Watcher::open(&endpoint, "th-main");
    watcher.until_event("the commands", |e| e["type"] == "StateSnapshot" && e["key"] == "commands");
    let capabilities = hello_of(&watcher).capabilities.unwrap();
    assert!(capabilities.input && capabilities.commands, "{capabilities:?}");
    assert_eq!(capabilities.roots[0].search.as_deref(), Some("/threads/th-main/files"));

    assert_eq!(prompt(&endpoint, "th-main", "hello"), PostStatus::Accepted);
    watcher.until_event("the echo", is_text("echo: hello"));

    assert_eq!(prompt(&endpoint, "th-main", "ask"), PostStatus::Accepted);
    let won = first_answer_wins(&served, "th-main", [json!({"decision": "accept"}), json!({"decision": "decline"})]);
    watcher.until_event("Codex's answer", is_text(["answered: accept", "answered: decline"][won]));

    assert_eq!(prompt(&endpoint, "th-main", "task"), PostStatus::Accepted);
    let tasks = watcher.until_event("the terminal task", |e| e["type"] == "StateSnapshot" && e["key"] == "tasks");
    let output: TaskOutput = serde_json::from_value(tasks["snapshot"][0]["output"].clone()).unwrap();
    assert_eq!(output_of(&served, &output), "serving\n");
    assert_eq!(settle(endpoint.stop_task("th-main", "k1")), PostStatus::Accepted);
    assert_eq!(served.get("/threads/th-main/files?q=lib"), (200, json!([{"path": "src/lib.rs", "kind": "file"}])));

    let (status, page) = served.get(&format!("/threads/th-main/events?before={}&limit=1", u64::MAX));
    assert_eq!(status, 200);
    assert_eq!(page["events"][0]["type"], "RunStarted", "a page starts at a turn: {page:#}");
}

#[test]
#[ignore = "needs Node and Python: ci/test-feeders.sh runs it"]
fn the_claude_sdk_feeder_serves_through_the_client() {
    let sdk = feeders().join("claude-sdk");
    let fake = sdk.join("fake-sdk.mjs");
    let feeder = sdk.join("claude-sdk-feeder.mjs");
    let env = [("FEARNOUGHT_CLAUDE_SDK", fake.to_str().unwrap())];
    let served = Served::start_with(&[line(&["node", feeder.to_str().unwrap(), "--new", "--cwd", "/w"])], &[], &env);
    let listed = served.until("/threads", "the session", |v| v[0]["title"] == "Synthetic session");
    let thread = listed[0]["threadId"].as_str().unwrap().to_owned();
    let endpoint = served.endpoint();
    let mut watcher = Watcher::open(&endpoint, &thread);
    watcher.until_event("the commands", |e| e["type"] == "StateSnapshot" && e["key"] == "commands");
    let capabilities = hello_of(&watcher).capabilities.unwrap();
    assert!(capabilities.input && capabilities.commands && capabilities.roots[0].search.is_none(), "{capabilities:?}");

    assert_eq!(prompt(&endpoint, &thread, "hello"), PostStatus::Accepted);
    watcher.until_event("the echo", is_text("echo: hello"));

    assert_eq!(prompt(&endpoint, &thread, "ask"), PostStatus::Accepted);
    let won = first_answer_wins(&served, &thread, [json!({"decision": "allow"}), json!({"decision": "deny"})]);
    let result = watcher.until_event("the call's result", |e| e["type"] == "ToolCallResult");
    assert_eq!(result["status"], ["ok", "failed"][won]);

    assert_eq!(prompt(&endpoint, &thread, "task"), PostStatus::Accepted);
    let tasks = watcher.until_event("the ended task", |e| {
        e["type"] == "StateSnapshot" && e["key"] == "tasks" && e["snapshot"][0]["status"] == "completed"
    });
    let mut output: TaskOutput = serde_json::from_value(tasks["snapshot"][0]["output"].clone()).unwrap();
    // Through the server, not the file the task names.
    output.local = false;
    assert_eq!(output_of(&served, &output), "serving\n");
    assert_eq!(settle(endpoint.stop_task(&thread, "k1")), PostStatus::Accepted);
}

#[test]
#[ignore = "needs Node and Python: ci/test-feeders.sh runs it"]
fn the_claude_log_feeder_follows_a_transcript_through_the_client() {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../conversation-events/fixtures/claude-code");
    let case = Removed(temp_dir().join(format!("fn-log-{}", id())));
    let _ = remove_dir_all(&case.0);
    copy_dir(&fixtures.join("subagent"), &case.0);
    let case = &case.0;
    let main = "55555555-5555-4555-8555-555555555555";
    let transcript = case.join(format!("{main}.jsonl"));
    let translator = feeders().join("claude-log/claude-to-events.py");
    let served = Served::start(&[line(&["python3", translator.to_str().unwrap(), transcript.to_str().unwrap(), "--follow"])], &[]);
    let listed = served.until("/threads", "the session and its subagents", |v| v.as_array().is_some_and(|t| t.len() == 3));
    assert_eq!(listed[0]["threadId"], main);
    assert_eq!(listed[1]["parent"], json!({"threadId": main, "toolCallId": "toolu_spawn"}));
    assert_eq!(listed[2]["parent"], json!({"threadId": "agent-a1b2c3", "toolCallId": "toolu_child_spawn"}));

    // What the translator writes for each thread, the server serves.
    let golden = read_to_string(fixtures.join("subagent.events.jsonl")).unwrap();
    let golden: Vec<Value> = golden.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let endpoint = served.endpoint();
    for thread in [main, "agent-a1b2c3", "agent-d4e5f6"] {
        let texts = |events: &[Value]| -> Vec<String> {
            events
                .iter()
                .filter(|e| e["threadId"] == thread && e["type"] == "TextMessageContent")
                .map(|e| e["delta"].as_str().unwrap().to_owned())
                .collect()
        };
        let expected = texts(&golden);
        let mut watcher = Watcher::open(&endpoint, thread);
        watcher.until_event("the last message", is_text(expected.last().unwrap()));
        assert_eq!(texts(&watcher.events()), expected, "{thread}");
        assert_eq!(hello_of(&watcher).capabilities.unwrap(), Capabilities::default());
    }
    assert_eq!(prompt(&endpoint, main, "hello"), PostStatus::Failed(json!({"error": format!("thread {main} takes no input")}).to_string()));

    let mut watcher = Watcher::open(&endpoint, main);
    let record = json!({"type": "user", "uuid": "later-1", "message": {"role": "user", "content": "One more synthetic prompt."}});
    let mut file = OpenOptions::new().append(true).open(&transcript).unwrap();
    file.write_all(format!("{record}\n").as_bytes()).unwrap();
    watcher.until_event("the appended prompt, followed", is_text("One more synthetic prompt."));
}

/// A directory removed however the test ends.
struct Removed(PathBuf);

impl Drop for Removed {
    fn drop(&mut self) {
        let _ = remove_dir_all(&self.0);
    }
}

fn copy_dir(from: &Path, to: &Path) {
    create_dir_all(to).unwrap();
    for entry in read_dir(from).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &to.join(entry.file_name()));
        } else {
            copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
    }
}
