//! A dummy vessel's Fearnought server: what the daemon's feeder calls meet in a backing the dummy
//! vendor holds. It serves the routes the daemon uses over a socket on this host. Its feeders
//! stand in for the dummy harness's: each declares the thread its launch chose and keeps that
//! thread's Claude Code transcript, as a dummy crew does, under the home the feeder's environment
//! gives the dummy harness. A run appends its message.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
};

use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    task::JoinHandle,
};

use super::{DummyCommandRunner, DummyFileChange};

/// The dummy connector's harness, whose home rule a feeder's transcript follows.
const HARNESS: &str = "dummy";

/// The servers a backing runs, by their directory in it, and where this host reaches each: a
/// standing forward, there before its server starts.
#[derive(Default)]
pub(super) struct Servers {
    running: Mutex<BTreeMap<PathBuf, Server>>,
    forwards: Mutex<BTreeMap<PathBuf, PathBuf>>,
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
    fn servers(&self) -> MutexGuard<'_, BTreeMap<PathBuf, Server>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts the server in `dir` of the backing whose tree `runner` holds and whose processes
    /// run with `environment`.
    pub(super) fn start(&self, runner: Weak<DummyCommandRunner>, environment: HashMap<String, String>, dir: &Path) -> Result<(), String> {
        let socket = self.socket(dir);
        let listener = UnixListener::bind(&socket).map_err(|error| format!("bind {}: {error}", socket.display()))?;
        let feeders = Arc::new(Feeders { runner, environment, entries: Mutex::default() });
        let bound = Bound(socket);
        let serving = tokio::spawn(async move {
            let _bound = bound;
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(Arc::clone(&feeders), stream));
            }
        });
        self.servers().insert(dir.to_path_buf(), Server { serving });
        Ok(())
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
    pub(super) fn socket(&self, dir: &Path) -> PathBuf {
        let mut forwards = self.forwards.lock().unwrap_or_else(PoisonError::into_inner);
        let forward = forwards
            .entry(dir.to_path_buf())
            // Directly under /tmp, whatever TMPDIR is: a socket's path must fit in sun_path.
            .or_insert_with(|| PathBuf::from(format!("/tmp/dummy-fearnought-{}.s", &uuid::Uuid::new_v4().simple().to_string()[..16])));
        forward.clone()
    }
}

struct Feeders {
    runner: Weak<DummyCommandRunner>,
    environment: HashMap<String, String>,
    entries: Mutex<Vec<Feeder>>,
}

struct Feeder {
    argv: Vec<String>,
    thread: String,
    transcript: PathBuf,
    stopped: bool,
}

impl Feeder {
    fn entry(&self, id: usize) -> Value {
        let state = match self.stopped {
            true => json!({ "state": "exited", "why": "it was stopped" }),
            false => json!({ "state": "running", "capabilities": { "input": true, "modes": ["queue"] } }),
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

    /// Appends `line` to `transcript` in the backing's tree.
    fn append(&self, transcript: &Path, line: &Value) -> Result<(), String> {
        let runner = self.runner.upgrade().ok_or("the backing is gone")?;
        let mut written = runner.files().get(transcript).cloned().unwrap_or_default();
        written.push_str(&format!("{line}\n"));
        runner.change(DummyFileChange::Wrote { path: transcript.to_path_buf(), content: written });
        Ok(())
    }

    /// Starts the feeder `body` posts: its thread is the one its launch chose, its transcript
    /// begins as a Claude Code session's does.
    fn start(&self, body: &Value) -> Result<Value, String> {
        let argv: Vec<String> = serde_json::from_value(body["argv"].clone()).map_err(|error| format!("argv: {error}"))?;
        let thread = argv.iter().skip_while(|arg| *arg != "--thread").nth(1).cloned().ok_or("the feeder names no --thread")?;
        let cwd = body["cwd"].as_str().unwrap_or("/");
        let variable = |name: &str| body["env"][name].as_str().map(str::to_owned).or_else(|| self.environment.get(name).cloned());
        let home = flotilla_protocol::agent_choice::harness_home(HARNESS, &variable).ok_or("the feeder's environment names no home")?;
        // Claude Code names a project's directory from its working directory.
        let project: String = cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        let transcript = Path::new(&home).join("projects").join(project).join(format!("{thread}.jsonl"));
        self.append(&transcript, &json!({ "type": "session-start", "sessionId": thread, "cwd": cwd }))?;
        let mut entries = self.entries();
        entries.push(Feeder { argv, thread, transcript, stopped: false });
        Ok(entries.last().expect("just pushed").entry(entries.len()))
    }

    fn run(&self, thread: &str, body: &Value) -> Result<Value, String> {
        let transcript =
            self.entries().iter().find(|feeder| feeder.thread == thread && !feeder.stopped).map(|feeder| feeder.transcript.clone());
        let transcript = transcript.ok_or_else(|| format!("no running feeder declared {thread}"))?;
        for message in body["messages"].as_array().into_iter().flatten() {
            self.append(&transcript, &json!({ "type": "user", "sessionId": thread, "message": message }))?;
        }
        Ok(json!({}))
    }

    fn stop(&self, id: &str) -> Result<Value, String> {
        let mut entries = self.entries();
        let index = id.parse::<usize>().ok().and_then(|id| id.checked_sub(1)).filter(|index| *index < entries.len());
        let index = index.ok_or_else(|| format!("no feeder {id}"))?;
        entries[index].stopped = true;
        Ok(entries[index].entry(index + 1))
    }

    fn answer(&self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let answered = match (method, path.split('/').skip(1).collect::<Vec<_>>().as_slice()) {
            ("GET", ["feeders"]) => {
                Ok(Value::from(self.entries().iter().enumerate().map(|(index, feeder)| feeder.entry(index + 1)).collect::<Vec<_>>()))
            }
            ("POST", ["feeders"]) => self.start(body),
            ("DELETE", ["feeders", id]) => self.stop(id),
            ("POST", ["threads", thread, "run"]) => self.run(thread, body),
            _ => return (404, json!({ "error": format!("a dummy vessel's Fearnought serves no {method} {path}") })),
        };
        match answered {
            Ok(value) => (200, value),
            Err(error) => (400, json!({ "error": error })),
        }
    }
}

/// Answers one HTTP/1.1 request on `stream`, then closes it.
async fn serve(feeders: Arc<Feeders>, stream: UnixStream) {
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
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let (status, answer) = feeders.answer(method, path, &body);
    let answer = answer.to_string();
    let response = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
        if status == 200 { "OK" } else { "Error" },
        answer.len()
    );
    let _ = stream.get_mut().write_all(response.as_bytes()).await;
}
