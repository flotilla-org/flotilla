//! The client against the real server running each converted feeder, with
//! its harness scripted. They need Node and Python, so they run only when
//! FEARNOUGHT_FEEDER_TESTS is set, as ci/test-feeders.sh sets it.
mod common;

use std::env::var_os;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use common::{is_text, prompt, settle, waker, Served, Watcher, WITHIN};
use conversation_events::TaskOutput;
use fearnought_client::{Output, PostStatus, Update};
use serde_json::{json, Value};

fn wanted() -> bool {
    let wanted = var_os("FEARNOUGHT_FEEDER_TESTS").is_some();
    if !wanted {
        eprintln!("skipped: set FEARNOUGHT_FEEDER_TESTS to run the feeders, as ci/test-feeders.sh does");
    }
    wanted
}

fn feeders() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../feeders")
}

/// A `--feeder` line: words quoted, for paths with spaces.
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

fn hello_of(watcher: &Watcher) -> conversation_events::Hello {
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
fn the_codex_feeder_serves_through_the_client() {
    if !wanted() {
        return;
    }
    let codex = feeders().join("codex");
    let mut app = Command::new("node").arg(codex.join("fake-app-server.mjs")).stdout(Stdio::piped()).spawn().expect("node");
    let mut url = String::new();
    BufReader::new(app.stdout.take().unwrap()).read_line(&mut url).unwrap();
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
