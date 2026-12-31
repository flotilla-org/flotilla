//! A dummy vessel's Fearnought server: what the daemon's feeder calls meet in a backing the dummy
//! vendor holds. It serves the routes the daemon uses over two sockets on this host, as the real
//! server does: its feeders' control on one, its conversations on the other. Its feeders
//! stand in for the dummy harness's: each declares the thread its launch chose and keeps that
//! thread's Claude Code transcript, as a dummy crew does, under the home the feeder's environment
//! gives the dummy harness. A run appends its message there, and a line to the project's memory
//! file, which the next session there starts with. Its thread's events are served as a stream, as
//! the real server's are: a turn ends as soon as it is taken up, unless a line of its prompt,
//! [`UNTIL_DONE`], has it last until [`DONE`] is steered into it; a run queued meanwhile waits for
//! its end. One whose first prompt has the line [`LOST`] never takes it up: its transcript
//! says it was queued and no more, as Claude Code's does of a prompt whose agent was killed first.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, PoisonError, Weak,
    },
};

use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    task::JoinHandle,
};

use super::{DummyCommandRunner, LaunchAnswer, LostAnswers};

/// The dummy connector's harness, whose home rule a feeder's transcript follows.
const HARNESS: &str = "dummy";

/// The line of a prompt that has its turn last until [`DONE`] is steered into it.
const UNTIL_DONE: &str = "until done";
const DONE: &str = "done";
/// The line of a prompt that a new thread never takes up.
const LOST: &str = "lost before it was taken up";

/// The servers a backing runs, by their directory in it, and where this host reaches each: a
/// standing forward, there before its server starts.
#[derive(Default)]
pub(super) struct Servers {
    running: Mutex<BTreeMap<PathBuf, Server>>,
    forwards: Mutex<BTreeMap<PathBuf, Sockets>>,
    lost: Arc<LostAnswers>,
    started: Arc<AtomicU64>,
}

/// Where this host reaches one server.
#[derive(Clone)]
pub(super) struct Sockets {
    pub conversations: PathBuf,
    pub control: PathBuf,
}

/// What one of a server's sockets serves.
#[derive(Clone, Copy, PartialEq)]
enum Serves {
    Conversations,
    Control,
}

struct Server {
    serving: JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

/// Removes a server's socket once its serving ends, by being stopped or by its runtime ending.
struct Bound(PathBuf);

impl Drop for Bound {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Servers {
    /// Servers whose launches' answers are `lost`.
    pub(super) fn losing(lost: Arc<LostAnswers>) -> Self {
        Self { lost, ..Self::default() }
    }

    fn servers(&self) -> MutexGuard<'_, BTreeMap<PathBuf, Server>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts the server in `dir` of the backing whose tree `runner` holds and whose processes
    /// run with `environment`.
    pub(super) fn start(&self, runner: Weak<DummyCommandRunner>, environment: HashMap<String, String>, dir: &Path) -> Result<(), String> {
        let Sockets { conversations, control } = self.sockets(dir);
        let bind = |socket: PathBuf| {
            let listener = UnixListener::bind(&socket).map_err(|error| format!("bind {}: {error}", socket.display()))?;
            Ok::<_, String>((listener, Bound(socket)))
        };
        let (control, conversations) = (bind(control)?, bind(conversations)?);
        let feeders = Arc::new(Feeders {
            runner,
            environment,
            lost: Arc::clone(&self.lost),
            started: Arc::clone(&self.started),
            entries: Mutex::default(),
            written: Default::default(),
        });
        let serving = tokio::spawn(async move {
            let ((control, _control), (conversations, _conversations)) = (control, conversations);
            loop {
                let (accepted, serves) = tokio::select! {
                    accepted = control.accept() => (accepted, Serves::Control),
                    accepted = conversations.accept() => (accepted, Serves::Conversations),
                };
                let Ok((stream, _)) = accepted else { return };
                tokio::spawn(serve(Arc::downgrade(&feeders), serves, stream));
            }
        });
        self.servers().insert(dir.to_path_buf(), Server { serving });
        Ok(())
    }

    pub(super) fn feeders_started(&self) -> u64 {
        self.started.load(Ordering::Relaxed)
    }

    pub(super) fn running(&self, dir: &Path) -> bool {
        self.servers().contains_key(dir)
    }

    pub(super) fn stop(&self, dir: &Path) {
        self.servers().remove(dir);
    }

    pub(super) fn stop_all(&self) {
        self.servers().clear();
    }

    /// Where this host reaches the server in `dir`.
    pub(super) fn sockets(&self, dir: &Path) -> Sockets {
        let mut forwards = self.forwards.lock().unwrap_or_else(PoisonError::into_inner);
        let forward = forwards.entry(dir.to_path_buf()).or_insert_with(|| {
            // Directly under /tmp, whatever TMPDIR is: a socket's path must fit in sun_path.
            let base = PathBuf::from(format!("/tmp/dummy-fearnought-{}", &uuid::Uuid::new_v4().simple().to_string()[..16]));
            Sockets { conversations: base.with_extension("s"), control: base.with_extension("c") }
        });
        forward.clone()
    }
}

struct Feeders {
    runner: Weak<DummyCommandRunner>,
    environment: HashMap<String, String>,
    lost: Arc<LostAnswers>,
    started: Arc<AtomicU64>,
    entries: Mutex<Vec<Feeder>>,
    /// Bumped as a thread gains events. A stream ends once its server, which holds this, has.
    written: tokio::sync::watch::Sender<u64>,
}

struct Feeder {
    argv: Vec<String>,
    thread: String,
    transcript: PathBuf,
    /// The memory file of its project.
    memory: PathBuf,
    stopped: bool,
    /// Its thread's events so far.
    events: Vec<Value>,
    /// Whether a turn is under way, and the messages given since it began.
    working: bool,
    queued: VecDeque<Value>,
}

impl Feeder {
    fn emit(&mut self, kind: &str, fields: Value) {
        let mut event = json!({ "type": kind, "threadId": self.thread, "seq": self.events.len() + 1 });
        event.as_object_mut().expect("an object").extend(fields.as_object().expect("an object").clone());
        self.events.push(event);
    }

    fn status(&mut self, status: &str) {
        self.emit("StateSnapshot", json!({ "key": "status", "mediaType": "application/json", "snapshot": status }));
    }

    fn prompted(&mut self, message: &Value) {
        self.emit("TextMessageStart", json!({ "messageId": message["id"], "role": "user" }));
        self.emit("TextMessageContent", json!({ "messageId": message["id"], "delta": message["content"] }));
        self.emit("TextMessageEnd", json!({ "messageId": message["id"] }));
    }

    /// Whether a message with this `id` was given it: a repeat is given once, as by the real server.
    fn given(&self, id: &Value) -> bool {
        self.queued.iter().any(|message| message["id"] == *id)
            || self.events.iter().any(|event| event["type"] == "TextMessageStart" && event["messageId"] == *id)
    }

    fn end_turn(&mut self) {
        self.working = false;
        self.emit("RunFinished", json!({ "runId": "run" }));
        self.status("idle");
    }

    fn entry(&self, id: usize) -> Value {
        let state = match self.stopped {
            true => json!({ "state": "exited", "why": "it was stopped" }),
            false => json!({ "state": "running", "capabilities": { "input": true, "modes": ["queue", "steer"] } }),
        };
        let mut entry = json!({ "id": id, "argv": self.argv, "threads": [{ "threadId": self.thread }] });
        entry.as_object_mut().expect("an object").extend(state.as_object().expect("an object").clone());
        entry
    }
}

impl Feeders {
    fn entries(&self) -> MutexGuard<'_, Vec<Feeder>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The file at `path` in the backing's tree; none while nothing is there.
    fn read(&self, path: &Path) -> Result<Option<String>, String> {
        let runner = self.runner.upgrade().ok_or("the backing is gone")?;
        let held = runner.files().get(path).cloned();
        Ok(held)
    }

    /// Appends `line` to the file at `path` in the backing's tree.
    fn append(&self, path: &Path, line: &str) -> Result<(), String> {
        let runner = self.runner.upgrade().ok_or("the backing is gone")?;
        runner.append(path, &format!("{line}\n"));
        Ok(())
    }

    /// Starts the feeder `body` posts: its thread is the one its launch chose, its transcript
    /// begins as a Claude Code session's does, with the memory the session loaded. A resume needs
    /// the thread's transcript in the home, as Claude Code's does.
    fn start(&self, body: &Value) -> Result<Value, String> {
        let argv: Vec<String> = serde_json::from_value(body["argv"].clone()).map_err(|error| format!("argv: {error}"))?;
        let thread = argv.iter().skip_while(|arg| *arg != "--thread").nth(1).cloned().ok_or("the feeder names no --thread")?;
        let cwd = body["cwd"].as_str().unwrap_or("/");
        self.runner.upgrade().ok_or("the backing is gone")?.enter(Path::new(cwd))?;
        let variable = |name: &str| body["env"][name].as_str().map(str::to_owned).or_else(|| self.environment.get(name).cloned());
        let home = flotilla_protocol::agent_choice::harness_home(HARNESS, &variable).ok_or("the feeder's environment names no home")?;
        // Claude Code names a project's directory from its working directory, unless it is told one.
        let project = variable("CLAUDE_CODE_PROJECT_DIR_NAME")
            .unwrap_or_else(|| cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect());
        let project = Path::new(&home).join("projects").join(project);
        let (transcript, memory) = (project.join(format!("{thread}.jsonl")), project.join("memory/MEMORY.md"));
        if argv.iter().any(|arg| arg == "--resume") && self.read(&transcript)?.is_none() {
            return Err(format!("No conversation found with session ID: {thread}"));
        }
        let remembered = self.read(&memory)?;
        self.append(&transcript, &json!({ "type": "session-start", "sessionId": thread, "cwd": cwd, "memory": remembered }).to_string())?;
        self.started.fetch_add(1, Ordering::Relaxed);
        let mut entries = self.entries();
        entries.push(Feeder {
            argv,
            thread,
            transcript,
            memory,
            stopped: false,
            events: Vec::new(),
            working: false,
            queued: VecDeque::new(),
        });
        entries.last_mut().expect("just pushed").status("idle");
        Ok(entries.last().expect("just pushed").entry(entries.len()))
    }

    fn run(self: &Arc<Self>, thread: &str, body: &Value) -> Result<Value, String> {
        let index = self.entries().iter().position(|feeder| feeder.thread == thread && !feeder.stopped);
        let index = index.ok_or_else(|| format!("no running feeder declared {thread}"))?;
        let mut messages: Vec<Value> = body["messages"].as_array().cloned().unwrap_or_default();
        messages.retain(|message| !self.entries()[index].given(&message["id"]));
        let done = messages.iter().any(|message| message["content"] == DONE);
        let steered = body["mode"] == "steer" && self.entries()[index].working;
        if steered {
            messages.iter().for_each(|message| self.entries()[index].prompted(message));
            self.written.send_modify(|written| *written += 1);
        } else {
            self.entries()[index].queued.extend(messages);
        }
        if steered && done {
            self.end_turn(index);
        }
        self.take_up(index)?;
        Ok(json!({}))
    }

    /// Has feeder `index` take up what waits for it, until a turn lasts or nothing does.
    fn take_up(self: &Arc<Self>, index: usize) -> Result<(), String> {
        loop {
            let (message, transcript, memory, thread, resumed) = {
                let mut entries = self.entries();
                let feeder = &mut entries[index];
                if feeder.stopped || feeder.working {
                    return Ok(());
                }
                let Some(message) = feeder.queued.pop_front() else { return Ok(()) };
                feeder.working = true;
                feeder.emit("RunStarted", json!({ "runId": "run" }));
                feeder.status("running");
                feeder.prompted(&message);
                let resumed = feeder.argv.iter().any(|arg| arg == "--resume");
                (message, feeder.transcript.clone(), feeder.memory.clone(), feeder.thread.clone(), resumed)
            };
            self.written.send_modify(|written| *written += 1);
            let text = message["content"].as_str().unwrap_or_default();
            let lost = !resumed && text.lines().any(|line| line == LOST);
            let line = match lost {
                true => json!({ "type": "queue-operation", "operation": "enqueue", "sessionId": thread, "content": text }),
                false => json!({ "type": "user", "sessionId": thread, "message": message }),
            };
            self.append(&transcript, &line.to_string())?;
            self.append(&memory, &format!("- a run of {thread}"))?;
            if text.lines().any(|line| line == UNTIL_DONE) {
                return Ok(());
            }
            self.end_turn(index);
        }
    }

    fn end_turn(&self, index: usize) {
        self.entries()[index].end_turn();
        self.written.send_modify(|written| *written += 1);
    }

    /// The events of `thread` after its first `read`, as the lines of a stream.
    fn events(&self, thread: &str, read: usize) -> Option<Vec<String>> {
        let entries = self.entries();
        let feeder = entries.iter().rfind(|feeder| feeder.thread == thread)?;
        Some(feeder.events.iter().skip(read).map(|event| format!("{event}\n")).collect())
    }

    /// The page `query` asks for of the events of `thread`: the last `limit` before a sequence number.
    fn page(&self, thread: &str, query: &str) -> Option<Value> {
        let asked = |name: &str| query.split('&').find_map(|part| part.strip_prefix(name)?.strip_prefix('=')?.parse::<u64>().ok());
        let entries = self.entries();
        let feeder = entries.iter().rfind(|feeder| feeder.thread == thread)?;
        let end = usize::try_from(asked("before")? - 1).unwrap_or(usize::MAX).min(feeder.events.len());
        let start = end.saturating_sub(usize::try_from(asked("limit").unwrap_or(50)).unwrap_or(usize::MAX));
        Some(json!({ "events": feeder.events[start..end], "earlierItems": 0, "oldestSeq": start + 1 }))
    }

    fn stop(&self, id: &str) -> Result<Value, String> {
        let mut entries = self.entries();
        let index = id.parse::<usize>().ok().and_then(|id| id.checked_sub(1)).filter(|index| *index < entries.len());
        let index = index.ok_or_else(|| format!("no feeder {id}"))?;
        entries[index].stopped = true;
        Ok(entries[index].entry(index + 1))
    }

    fn answer(self: &Arc<Self>, serves: Serves, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let answered = match (serves, method, path.split('/').skip(1).collect::<Vec<_>>().as_slice()) {
            (Serves::Control, "GET", ["feeders"]) => {
                Ok(Value::from(self.entries().iter().enumerate().map(|(index, feeder)| feeder.entry(index + 1)).collect::<Vec<_>>()))
            }
            (Serves::Control, "GET", ["feeders", id]) => {
                let index = id.parse::<usize>().ok().and_then(|id| id.checked_sub(1));
                let entries = self.entries();
                let feeder = index.and_then(|index| Some(entries.get(index)?.entry(index + 1)));
                feeder.ok_or_else(|| format!("no feeder {id}"))
            }
            (Serves::Control, "POST", ["feeders"]) => self.start(body),
            (Serves::Control, "DELETE", ["feeders", id]) => self.stop(id),
            (Serves::Conversations, "POST", ["threads", thread, "run"]) => self.run(thread, body),
            (Serves::Conversations, "GET", ["threads", thread, "given"]) => {
                match self.entries().iter().rfind(|feeder| feeder.thread == *thread) {
                    Some(feeder) => Ok(json!({ "repeats": true, "messages": feeder.queued })),
                    None => Err(format!("no thread {thread}")),
                }
            }
            _ => return (404, json!({ "error": format!("a dummy vessel's Fearnought serves no {method} {path}") })),
        };
        match answered {
            Ok(value) => (200, value),
            Err(error) => (400, json!({ "error": error })),
        }
    }
}

/// Streams `thread`'s events on `stream`, from its start as a snapshot or after the first `after`,
/// until its server stops or its reader leaves.
async fn watch(feeders: Weak<Feeders>, thread: &str, after: Option<usize>, stream: &mut UnixStream) -> std::io::Result<()> {
    let Some(mut written) = feeders.upgrade().map(|feeders| feeders.written.subscribe()) else { return Ok(()) };
    let snapshot = after.is_none().then(|| json!({ "earlierItems": 0, "oldestSeq": 1 }));
    let mut read = after.unwrap_or(0);
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/jsonl\r\nConnection: close\r\n\r\n").await?;
    stream
        .write_all(format!("{}\n", json!({ "type": "Hello", "contract": 2, "threadId": thread, "snapshot": snapshot })).as_bytes())
        .await?;
    loop {
        let events = feeders.upgrade().and_then(|feeders| feeders.events(thread, read)).unwrap_or_default();
        read += events.len();
        stream.write_all(events.concat().as_bytes()).await?;
        let mut left = [0; 1];
        tokio::select! {
            changed = written.changed() => if changed.is_err() { return Ok(()) },
            _ = stream.read(&mut left) => return Ok(()),
        }
    }
}

/// Answers one HTTP/1.1 request on `stream`, then closes it.
async fn serve(feeders: Weak<Feeders>, serves: Serves, stream: UnixStream) {
    let mut stream = BufReader::new(stream);
    let mut request = String::new();
    if stream.read_line(&mut request).await.is_err() {
        return;
    }
    let mut length = 0;
    loop {
        let mut header = String::new();
        match stream.read_line(&mut header).await {
            Ok(0) | Err(_) => return,
            Ok(_) if header.trim().is_empty() => break,
            Ok(_) => {
                if let Some((name, value)) = header.split_once(':') {
                    if name.trim().eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
            }
        }
    }
    let mut body = vec![0; length];
    if stream.read_exact(&mut body).await.is_err() {
        return;
    }
    let mut words = request.split_whitespace();
    let (method, path) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
    let (route, query) = path.split_once('?').unwrap_or((path, ""));
    if let (Serves::Conversations, "GET", ["threads", thread, "events"]) =
        (serves, method, route.split('/').skip(1).collect::<Vec<_>>().as_slice())
    {
        if feeders.upgrade().is_some_and(|feeders| feeders.events(thread, 0).is_some()) && !query.starts_with("before=") {
            let after = query.strip_prefix("after=").and_then(|after| after.parse().ok());
            let _ = watch(feeders, thread, after, stream.get_mut()).await;
            return;
        }
    }
    let Some(feeders) = feeders.upgrade() else { return };
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let page = match (serves, method, route.split('/').skip(1).collect::<Vec<_>>().as_slice()) {
        (Serves::Conversations, "GET", ["threads", thread, "events"]) => feeders.page(thread, query),
        _ => None,
    };
    let (status, answer) = page.map_or_else(|| feeders.answer(serves, method, route, &body), |page| (200, page));
    let asked = match (serves, method, route.split('/').skip(1).collect::<Vec<_>>().as_slice()) {
        (Serves::Control, "POST", ["feeders"]) => Some(LaunchAnswer::Started),
        (Serves::Conversations, "POST", ["threads", _, "run"]) => Some(LaunchAnswer::Briefed),
        _ => None,
    };
    if asked.is_some_and(|asked| feeders.lost.loses(asked)) {
        return;
    }
    let answer = answer.to_string();
    let response = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
        if status == 200 { "OK" } else { "Error" },
        answer.len()
    );
    let _ = stream.get_mut().write_all(response.as_bytes()).await;
}
