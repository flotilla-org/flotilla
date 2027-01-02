//! A scripted feeder for the server's tests, and the smallest example of the
//! interface (docs/feeders.md). Synthetic content only: the repo is public.
//!
//! fearnought-test-feeder [--thread ID]... [--history TURNS] [--prompt TEXT]... [--watch-only]
//!   [--title-env VAR] [--ignore-term] [--start-after MS] [--no-withdraw]
//!   [--resume] [--undeclared] [--with-child ADDRESS]
//!
//! A prompt is echoed back, except `ask`, which waits on an approval;
//! `task`, which starts task `k1`; `hang`, which leaves its run open until
//! it is stopped, so a prompt queued behind it waits, never to start, until
//! it is withdrawn or the stop drops it;
//! `spawn`, which declares a subagent's thread; one with a line `fail JSON`,
//! which ends its run in a `RunError` of those fields; one with a line
//! `exit STATUS`, which exits with it mid-run; `flood`, which writes
//! thousands of events; `late` and `late no`, taken and refused only as the
//! next control but a withdraw comes; `show`, a turn of one of each thing a harness reports,
//! which ends waiting on a call's approval; `form`, which asks for more than a
//! choice; `stream`, which writes a long answer in small pieces; `uneven`, one of short
//! and long lines; `/compact` and `/compact docs`, which it runs as its own command and never echoes;
//! `/compact later`, taken with the thread idle and run only as a task
//! is stopped; `/compact refused`, shown as run at once and
//! refused as `late no` is; and `exit`, which exits mid-run with 3. An answer of `slow` is refused after a second, and
//! task `cut`'s output fails after its first part.
use std::collections::{HashMap, HashSet};
use std::env::{args, current_exe, var};
use std::io::{stdin, stdout, BufRead, Write};
use std::mem::forget;
use std::net::TcpStream;
use std::process::{exit, Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

use fearnought::feeder::{Control, ControlKind, RefusalKind, Reply};
#[cfg(unix)]
use libc::{signal, SIGTERM, SIG_IGN};
use serde::Serialize;
use serde_json::{json, to_writer, Value};

struct Feeder {
    runs: u64,
    /// Interrupts waiting for an answer, as (thread, id).
    waiting: HashSet<(String, String)>,
    /// Each thread's run left open, by run id.
    hanging: HashMap<String, String>,
    /// Prompts queued behind a hanging run, as (thread, message id).
    queued: Vec<(String, String)>,
    /// The run to answer as the next control but a withdraw comes: its
    /// control's id, its thread and its input.
    late: Option<(String, String, Value)>,
    /// The thread to run `/compact later` in as a task is stopped.
    compact_later: Option<String>,
}

fn write(line: &impl Serialize) {
    let mut out = stdout().lock();
    let _ = to_writer(&mut out, line);
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

fn emit(thread: &str, kind: &str, mut fields: Value) {
    fields["type"] = Value::from(kind);
    fields["threadId"] = Value::from(thread);
    write(&fields);
}

fn message(thread: &str, id: &str, role: &str, text: &str) {
    emit(thread, "TextMessageStart", json!({"messageId": id, "role": role}));
    emit(thread, "TextMessageContent", json!({"messageId": id, "delta": text}));
    emit(thread, "TextMessageEnd", json!({"messageId": id}));
}

struct Call<'a> {
    id: &'a str,
    kind: &'a str,
    title: &'a str,
    args: Value,
}

impl Call<'_> {
    fn start(&self, thread: &str) {
        let (id, delta) = (self.id, self.args.to_string());
        emit(
            thread,
            "ToolCallStart",
            json!({"toolCallId": id, "toolCallName": self.kind, "kind": self.kind, "title": self.title, "timestamp": 1_000}),
        );
        emit(thread, "ToolCallArgs", json!({"toolCallId": id, "delta": delta}));
        emit(thread, "ToolCallEnd", json!({"toolCallId": id}));
    }

    fn end(&self, thread: &str, media: &str, content: &str) {
        self.start(thread);
        let result = json!({"toolCallId": self.id, "messageId": self.id, "content": content, "mediaType": media, "status": "ok", "timestamp": 1_250});
        emit(thread, "ToolCallResult", result);
    }
}

fn document(thread: &str, key: &str, snapshot: Value) {
    emit(thread, "StateSnapshot", json!({"key": key, "mediaType": "application/json", "snapshot": snapshot}));
}

const DIFF: &str =
    "--- a/src/parser.rs\n+++ b/src/parser.rs\n@@ -1,2 +1,2 @@\n fn span() {\n-    let end = start;\n+    let end = start + len;\n";
const REPLY: &str = "The span is **one short**. In `src/parser.rs`:\n\n1. read the 長さ first\n2. then add it\n\n| file | 行 |\n|---|---:|\n| parser.rs | 12 |\n";

/// One of each thing a harness reports, up to a call that waits on approval.
/// Returns what it asks.
fn show(thread: &str, run: &str) -> Value {
    let child = format!("{thread}-sub");
    let parent = json!({"threadId": thread, "toolCallId": format!("{run}-agent")});
    emit(&child, "Hello", json!({"contract": 2, "title": "Look for callers", "parent": parent, "capabilities": {"input": false}}));
    message(&child, "sub-1", "assistant", "Two callers found");
    status(&child, "idle");
    document(thread, "model", json!("test-model-1"));
    let step = |id: u32, status: &str| json!({"id": id.to_string(), "content": format!("Step {id}"), "status": status});
    document(
        thread,
        "checklist",
        json!([step(1, "completed"), step(2, "completed"), step(3, "in_progress"), step(4, "pending"), step(5, "pending")]),
    );
    let review = json!({"name": "review", "description": "Look over the change", "hint": "[branch]", "insert": "/review "});
    document(thread, "commands", json!([review, {"name": "compact", "description": "Sum up what was said", "insert": "/compact"}]));
    let task = |id: &str, title: &str, child: Option<&str>| json!({"id": id, "title": title, "status": "running", "startedAt": 1, "childThreadId": child});
    document(thread, "tasks", json!([task("k1", "make watch", None), task("k2", "Look for callers", Some(&child))]));
    let id = |n: u32| format!("{run}-c{n}");
    let read = |n: u32, path: &str| {
        Call { id: &id(n), kind: "read", title: path, args: json!({"path": path}) }.end(thread, "text/plain", "fn span() {}\n")
    };
    read(1, "src/lexer.rs");
    read(2, "src/parser.rs");
    let run_tests = |n: u32| (id(n), json!({"command": "cargo test"}));
    let (call, args) = run_tests(3);
    Call { id: &call, kind: "shell", title: "cargo test", args }.end(thread, "text/x-ansi", "\u{1b}[31mtest span ... FAILED\u{1b}[0m\n");
    message(thread, &format!("{run}-a"), "assistant", REPLY);
    Call { id: &id(4), kind: "edit", title: "src/parser.rs", args: json!({"path": "src/parser.rs"}) }.end(thread, "text/x-diff", DIFF);
    message(thread, &format!("{run}-b"), "assistant", "Now the tests again.");
    let (call, args) = run_tests(5);
    Call { id: &call, kind: "shell", title: "cargo test", args }.start(thread);
    let choices = json!([{"const": "allow", "title": "Approve"}, {"const": "always", "title": "Approve for this session"}, {"const": "deny", "title": "Deny"}]);
    let schema = json!({"type": "object", "required": ["decision"], "properties": {"decision": {"oneOf": choices}}});
    json!({"id": format!("{run}-i"), "reason": "approval", "toolCallId": call, "responseSchema": schema})
}

fn compact(thread: &str, args: Option<&str>) {
    let mut value = json!({"name": "compact"});
    if let Some(args) = args {
        value["args"] = Value::from(args);
    }
    emit(thread, "Custom", json!({"name": "command", "value": value}));
    status(thread, "running");
    status(thread, "idle");
}

fn status(thread: &str, value: &str) {
    emit(thread, "StateSnapshot", json!({"key": "status", "mediaType": "application/json", "snapshot": value}));
}

/// Connects to `address` until this process ends.
fn hold(address: &str) {
    forget(TcpStream::connect(address).expect("the test listens"));
}

impl Feeder {
    fn run_id(&mut self) -> String {
        self.runs += 1;
        format!("r{}", self.runs)
    }

    fn is_late(&mut self, control: &Control) -> bool {
        let ControlKind::Run { thread_id, input } = &control.kind else { return false };
        let late = input["messages"][0]["content"].as_str().is_some_and(|text| matches!(text, "late" | "late no" | "/compact refused"));
        if late {
            if input["messages"][0]["content"] == "/compact refused" {
                compact(thread_id, None);
            }
            self.late = Some((control.id.clone(), thread_id.clone(), input.clone()));
        }
        late
    }

    fn answer_late(&mut self) {
        let Some((id, thread, input)) = self.late.take() else { return };
        write(&match input["messages"][0]["content"] != "late" {
            true => Reply::refused(&id, RefusalKind::Refused, "too late"),
            false => self.run(&id, &thread, &input),
        });
    }

    fn answer(&mut self, control: Control) -> Reply {
        let id = control.id.as_str();
        match control.kind {
            ControlKind::Run { thread_id, input } => self.run(id, &thread_id, &input),
            ControlKind::Stop { thread_id } => {
                if let Some(run) = self.hanging.remove(&thread_id) {
                    self.queued.retain(|(t, _)| *t != thread_id);
                    emit(&thread_id, "RunFinished", json!({"runId": run, "outcome": {"type": "cancelled"}}));
                    status(&thread_id, "idle");
                    return Reply::ok(id, json!({"stopped": true}));
                }
                let waiting: Vec<_> = self.waiting.iter().filter(|(t, _)| *t == thread_id).cloned().collect();
                if waiting.is_empty() {
                    return Reply::ok(id, json!({"stopped": false}));
                }
                let resume: Vec<Value> = waiting.iter().map(|(_, i)| json!({"interruptId": i, "status": "cancelled"})).collect();
                for entry in &waiting {
                    self.waiting.remove(entry);
                }
                let run = self.run_id();
                emit(&thread_id, "RunStarted", json!({"runId": run, "input": {"resume": resume}}));
                emit(&thread_id, "RunFinished", json!({"runId": run, "outcome": {"type": "cancelled"}}));
                status(&thread_id, "idle");
                Reply::ok(id, json!({"stopped": true}))
            }
            ControlKind::Withdraw { thread_id, message_id } => {
                let at = self.queued.iter().position(|(t, m)| *t == thread_id && *m == message_id);
                Reply::ok(id, json!({"withdrawn": at.map(|at| self.queued.remove(at)).is_some()}))
            }
            ControlKind::StopTask { task_id, .. } if task_id == "k1" => Reply::ok(id, json!({"stopped": true})),
            ControlKind::ReadOutput { task_id, .. } if task_id == "k1" => {
                write(&Reply { more: true, ..Reply::ok(id, json!({"data": "part one\n", "mediaType": "text/x-ansi"})) });
                Reply::ok(id, json!({"data": "part two\n"}))
            }
            ControlKind::ReadOutput { task_id, .. } if task_id == "cut" => {
                write(&Reply { more: true, ..Reply::ok(id, json!({"data": "part one\n"})) });
                Reply::refused(id, RefusalKind::Unavailable, "the output went away")
            }
            ControlKind::StopTask { task_id, .. } | ControlKind::ReadOutput { task_id, .. } => {
                Reply::refused(id, RefusalKind::NotFound, format!("no task {task_id}"))
            }
            ControlKind::Search { query, limit, .. } => {
                let found = [json!({"path": format!("src/{query}.rs"), "kind": "file"}), json!({"path": "src", "kind": "dir"})];
                Reply::ok(id, Value::from(found.into_iter().take(limit as usize).collect::<Vec<_>>()))
            }
        }
    }

    fn run(&mut self, id: &str, thread: &str, input: &Value) -> Reply {
        let resume = input["resume"].as_array().cloned().unwrap_or_default();
        for entry in &resume {
            let interrupt = entry["interruptId"].as_str().unwrap_or_default().to_owned();
            if !self.waiting.contains(&(thread.to_owned(), interrupt.clone())) {
                return Reply::refused(id, RefusalKind::NotFound, format!("no interrupt {interrupt}"));
            }
            if entry["payload"]["decision"] == "slow" {
                sleep(Duration::from_secs(1));
                return Reply::refused(id, RefusalKind::Refused, "too slow");
            }
            if entry["status"] != "cancelled"
                && !interrupt.ends_with("-form")
                && !matches!(entry["payload"]["decision"].as_str(), Some("allow" | "always" | "deny"))
            {
                return Reply::refused(id, RefusalKind::Refused, format!("no such choice for {interrupt}"));
            }
        }
        if !resume.is_empty() {
            for entry in &resume {
                self.waiting.remove(&(thread.to_owned(), entry["interruptId"].as_str().unwrap_or_default().to_owned()));
            }
            let run = self.run_id();
            emit(thread, "RunStarted", json!({"runId": run, "input": {"resume": resume}}));
            let decisions: Vec<&str> = resume.iter().map(|e| e["payload"]["decision"].as_str().unwrap_or("cancelled")).collect();
            let form = resume.iter().find(|entry| entry["interruptId"].as_str().is_some_and(|id| id.ends_with("-form")));
            let said = form.map_or_else(|| decisions.join(", "), |entry| entry["payload"].to_string());
            message(thread, &format!("{run}-a"), "assistant", &format!("answered: {said}"));
            emit(thread, "RunFinished", json!({"runId": run}));
            status(thread, "idle");
        }
        let messages = input["messages"].as_array().cloned().unwrap_or_default();
        let Some(prompt) = messages.iter().rev().find(|m| m["role"] == "user") else { return Reply::ok(id, json!({})) };
        let text = prompt["content"].as_str().unwrap_or_default();
        if input["mode"] == "queue" && self.hanging.contains_key(thread) {
            self.queued.push((thread.to_owned(), prompt["id"].as_str().unwrap_or_default().to_owned()));
            return Reply::ok(id, json!({}));
        }
        if text == "/compact later" {
            status(thread, "idle");
            self.compact_later = Some(thread.to_owned());
            return Reply::ok(id, json!({}));
        }
        if text == "/compact" || text == "/compact docs" {
            compact(thread, text.strip_prefix("/compact "));
            return Reply::ok(id, json!({}));
        }
        let run = self.run_id();
        emit(thread, "RunStarted", json!({"runId": run}));
        status(thread, "running");
        message(thread, prompt["id"].as_str().unwrap_or(&format!("{run}-u")), "user", text);
        let failure = text.lines().find_map(|line| serde_json::from_str::<Value>(line.strip_prefix("fail ")?).ok());
        if let Some(error) = failure.filter(Value::is_object) {
            emit(thread, "RunError", error);
            status(thread, "idle");
            return Reply::ok(id, json!({}));
        }
        if let Some(code) = text.lines().find_map(|line| line.strip_prefix("exit ")?.parse().ok()) {
            write(&Reply::ok(id, json!({})));
            eprintln!("test feeder: told to exit {code}");
            exit(code);
        }
        match text {
            "ask" => {
                let interrupt = format!("{run}-i");
                self.waiting.insert((thread.to_owned(), interrupt.clone()));
                let decision = json!({"oneOf": [{"const": "allow", "title": "Approve"}, {"const": "deny", "title": "Deny"}]});
                let schema = json!({"type": "object", "required": ["decision"], "properties": {"decision": decision}});
                let interrupts = json!([{"id": interrupt, "reason": "approval", "message": "Run the tests?", "responseSchema": schema}]);
                emit(thread, "RunFinished", json!({"runId": run, "outcome": {"type": "interrupt", "interrupts": interrupts}}));
                status(thread, "requires_action");
            }
            "show" | "form" => {
                let asked = if text == "show" {
                    show(thread, &run)
                } else {
                    let colours = json!({"title": "Colour", "enum": ["red", "green", "blue", "grey"]});
                    let properties = json!({"colour": colours, "name": {"type": "string", "title": "Name"}, "loud": {"type": "boolean", "title": "Say it loudly"}});
                    let schema = json!({"type": "object", "required": ["colour", "name"], "properties": properties});
                    json!({"id": format!("{run}-form"), "reason": "question", "message": "What shall it be?", "responseSchema": schema})
                };
                self.waiting.insert((thread.to_owned(), asked["id"].as_str().unwrap_or_default().to_owned()));
                emit(thread, "RunFinished", json!({"runId": run, "outcome": {"type": "interrupt", "interrupts": [asked]}}));
                status(thread, "requires_action");
            }
            "stream" => {
                let id = format!("{run}-a");
                emit(thread, "TextMessageStart", json!({"messageId": id, "role": "assistant"}));
                for n in 0..2_000 {
                    let end = if n % 10 == 9 { "\n\n" } else { " " };
                    emit(thread, "TextMessageContent", json!({"messageId": id, "delta": format!("piece {n} 漢字{end}")}));
                }
                emit(thread, "TextMessageEnd", json!({"messageId": id}));
                emit(thread, "RunFinished", json!({"runId": run}));
                status(thread, "idle");
            }
            // One Block whose lines are of very uneven length.
            "uneven" => {
                let lines = (1..=60).map(|n| if n <= 40 { format!("line {n}\n") } else { format!("line {n} {}\n", "x".repeat(300)) });
                message(thread, &format!("{run}-a"), "assistant", &format!("```\n{}```\n", lines.collect::<String>()));
                emit(thread, "RunFinished", json!({"runId": run}));
                status(thread, "idle");
            }
            "flood" => {
                for n in 0..20_000 {
                    emit(thread, "TextMessageContent", json!({"messageId": format!("{run}-u"), "delta": format!("flood {n} ")}));
                }
                emit(thread, "RunFinished", json!({"runId": run}));
                status(thread, "idle");
            }
            "exit" => {
                write(&Reply::ok(id, json!({})));
                exit(3);
            }
            "hang" => {
                self.hanging.insert(thread.to_owned(), run.clone());
            }
            "spawn" => {
                let child = format!("{thread}-sub");
                emit(
                    &child,
                    "Hello",
                    json!({"contract": 2, "parent": {"threadId": thread, "toolCallId": "c1"}, "capabilities": {"input": false}}),
                );
                emit(thread, "RunFinished", json!({"runId": run}));
                status(thread, "idle");
            }
            "task" => {
                let output = json!({"url": format!("/threads/{thread}/tasks/k1/output"), "mediaType": "text/x-ansi"});
                let task = json!({"id": "k1", "kind": "shell", "title": "make test", "status": "running", "startedAt": 1, "awaited": false, "output": output});
                emit(
                    thread,
                    "StateSnapshot",
                    json!({"key": "tasks", "mediaType": "application/vnd.flotilla.tasks+json", "snapshot": [task]}),
                );
                emit(thread, "RunFinished", json!({"runId": run}));
                status(thread, "idle");
            }
            text => {
                message(thread, &format!("{run}-a"), "assistant", &format!("echo: {text}"));
                emit(thread, "RunFinished", json!({"runId": run}));
                status(thread, "idle");
            }
        }
        Reply::ok(id, json!({}))
    }
}

fn title(thread: &str, env: Option<&str>) -> String {
    match env {
        Some(name) => var(name).unwrap_or_else(|_| format!("{name} unset")),
        None => format!("Thread {thread}"),
    }
}

fn main() {
    let (mut threads, mut history, mut watch_only, mut title_env, mut ignore_term) = (vec![], 0, false, None, false);
    let (mut start_after, mut withdraw, mut undeclared) = (0, true, false);
    let (mut with_child, mut prompts) = (None, vec![]);
    let mut args = args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--thread" => threads.extend(args.next()),
            "--history" => history = args.next().and_then(|n| n.parse().ok()).unwrap_or(0),
            // Taken as it starts, so that it comes to the same again.
            "--prompt" => prompts.extend(args.next()),
            "--watch-only" => watch_only = true,
            // Titles the threads with this variable's value, to show what the feeder inherited.
            "--title-env" => title_env = args.next(),
            "--ignore-term" => ignore_term = true,
            "--no-withdraw" => withdraw = false,
            // Tells its threads' history and never declares them, as one still telling it.
            "--undeclared" => undeclared = true,
            // Connects there, as does a child it starts, so that a test sees each end.
            "--with-child" => with_child = args.next(),
            "--child" => {
                hold(&args.next().unwrap_or_default());
                sleep(Duration::MAX);
            }
            // It keeps no transcript, so continuing its threads is declaring them again.
            "--resume" => {}
            // Writes nothing for this long, as a feeder loading its harness's SDK.
            "--start-after" => match args.next().and_then(|ms| ms.parse().ok()) {
                Some(ms) => start_after = ms,
                None => {
                    eprintln!("test feeder: --start-after takes milliseconds");
                    exit(2);
                }
            },
            _ => {
                eprintln!("test feeder: unknown argument {arg}");
                exit(2);
            }
        }
    }
    if let Some(address) = with_child {
        hold(&address);
        let child = current_exe().and_then(|feeder| {
            Command::new(feeder).args(["--child", &address]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
        });
        forget(child.expect("its child"));
    }
    if ignore_term {
        // A feeder that outlives its stdin and TERM, so only the kill ends it.
        #[cfg(unix)]
        // SAFETY: signal takes integers and SIG_IGN, and installs no handler code.
        unsafe {
            signal(SIGTERM, SIG_IGN);
        }
    }
    if threads.is_empty() {
        threads.push("t1".to_owned());
    }
    sleep(Duration::from_millis(start_after));
    if watch_only {
        // A root that would search, were the feeder taking controls.
        write(&json!({"type": "Hello", "contract": 2, "capabilities": {"input": false, "roots": [{"path": "/w", "search": true}]}}));
    } else {
        let roots = json!([{"path": "/w", "local": true, "search": true}]);
        write(
            &json!({"type": "Hello", "contract": 2, "capabilities": {"input": true, "modes": ["steer", "queue"], "withdraw": withdraw, "commands": true, "roots": roots}}),
        );
    }
    for thread in &threads {
        for turn in 1..=history {
            emit(thread, "RunStarted", json!({"runId": format!("h{turn}")}));
            message(thread, &format!("h{turn}-u"), "user", &format!("question {turn}"));
            message(thread, &format!("h{turn}-a"), "assistant", &format!("answer {turn}"));
            emit(thread, "RunFinished", json!({"runId": format!("h{turn}")}));
        }
        // After its history, by which the server knows a repeated prompt.
        if !undeclared {
            emit(thread, "Hello", json!({"contract": 2, "title": title(thread, title_env.as_deref()), "cwd": "/w"}));
        }
        status(thread, "idle");
    }
    let mut feeder = Feeder { runs: 0, waiting: HashSet::new(), hanging: HashMap::new(), queued: vec![], late: None, compact_later: None };
    for (thread, prompt) in threads.iter().flat_map(|thread| prompts.iter().map(move |prompt| (thread, prompt))) {
        feeder.run("", thread, &json!({"messages": [{"role": "user", "content": prompt}]}));
    }
    for line in stdin().lock().lines() {
        let Ok(line) = line else { break };
        if watch_only {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else { continue };
        match serde_json::from_value::<Control>(value.clone()) {
            Ok(control) => {
                if let Some(thread) = feeder.compact_later.take_if(|_| matches!(control.kind, ControlKind::StopTask { .. })) {
                    compact(&thread, Some("later"));
                }
                // A withdraw finds it not yet there.
                if !matches!(control.kind, ControlKind::Withdraw { .. }) {
                    feeder.answer_late();
                }
                if !feeder.is_late(&control) {
                    write(&feeder.answer(control));
                }
            }
            // A control this feeder doesn't know is answered all the same.
            Err(_) => write(&Reply::refused(value["id"].as_str().unwrap_or_default(), RefusalKind::NotFound, "no such control")),
        }
    }
    if ignore_term {
        loop {
            sleep(Duration::from_secs(60));
        }
    }
}
