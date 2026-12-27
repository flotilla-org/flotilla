use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use conversation_events::CONTRACT;
use serde::Serialize;
use serde_json::{from_str, from_value, json, to_string, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};
use tokio::select;
use tokio::sync::{mpsc, watch, Notify};
use tokio::time::timeout;

use crate::feeder::{Control, ControlKind, Reply};
use crate::server::Server;

#[cfg(unix)]
use libc::{kill, SIGTERM};
#[cfg(target_os = "linux")]
use rigging_process::dies_with_parent;

/// How long a feeder has to finish one of exiting and closing its stdout
/// once it has done the other.
const GRACE: Duration = Duration::from_secs(1);

pub struct Feeder {
    pub id: u64,
    pub argv: Vec<String>,
    /// Dropped to close the feeder's stdin.
    controls: Mutex<Option<mpsc::UnboundedSender<String>>>,
    stop: Notify,
    /// True once the feeder has exited and its threads are settled.
    done: watch::Sender<bool>,
    /// Controls awaiting their replies, by id. Dropped as the feeder exits,
    /// which ends every wait.
    pending: Mutex<HashMap<String, mpsc::UnboundedSender<Reply>>>,
    next_control: AtomicU64,
    state: Mutex<FeederState>,
    /// The threads it has declared, in the order it first did.
    threads: Mutex<Vec<DeclaredThread>>,
    /// True once it has declared a thread, for whoever waits on the first.
    declared: watch::Sender<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum FeederState {
    /// Not yet declared: no `Hello` has come.
    Starting,
    Running {
        capabilities: Value,
    },
    Exited {
        why: String,
    },
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeclaredThread {
    thread_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<Value>,
}

#[derive(Serialize)]
pub struct FeederEntry {
    id: u64,
    argv: Vec<String>,
    threads: Vec<DeclaredThread>,
    #[serde(flatten)]
    state: FeederState,
}

impl Feeder {
    /// Starts `argv` and serves what it writes. Its stderr is the server's, and
    /// its environment is the server's with `env` added.
    pub fn spawn(server: &Arc<Server>, argv: Vec<String>, cwd: Option<PathBuf>, env: HashMap<String, String>) -> io::Result<Arc<Feeder>> {
        let (program, args) = argv.split_first().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no command"))?;
        let mut command = Command::new(program);
        command.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).kill_on_drop(true).envs(env);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        #[cfg(target_os = "linux")]
        dies_with_parent(&mut command);
        let mut child = command.spawn()?;
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
        let (controls, mut lines) = mpsc::unbounded_channel::<String>();
        let feeder = Arc::new(Feeder {
            id: server.next_feeder_id(),
            argv,
            controls: Mutex::new(Some(controls)),
            stop: Notify::new(),
            done: watch::channel(false).0,
            pending: Mutex::default(),
            next_control: AtomicU64::new(1),
            state: Mutex::new(FeederState::Starting),
            threads: Mutex::default(),
            declared: watch::channel(false).0,
        });
        server.add_feeder(feeder.clone());
        if let Some(mut stdin) = stdin {
            tokio::spawn(async move {
                while let Some(line) = lines.recv().await {
                    if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                        break;
                    }
                }
            });
        }
        let (server, serving) = (server.clone(), feeder.clone());
        tokio::spawn(async move {
            let why = match stdout {
                Some(stdout) => serving.serve(&server, stdout, &mut child).await,
                None => None,
            };
            let status = child.wait().await;
            let why = why.unwrap_or_else(|| describe(status));
            eprintln!("fearnought: feeder {} exited: {why}", serving.id);
            *serving.state.lock().unwrap() = FeederState::Exited { why: why.clone() };
            serving.pending.lock().unwrap().clear();
            server.feeder_exited(&serving, &why);
            serving.done.send_replace(true);
        });
        Ok(feeder)
    }

    /// Serves the feeder's stdout until it ends and the feeder has exited;
    /// Some says why it was killed.
    async fn serve(self: &Arc<Self>, server: &Server, stdout: ChildStdout, child: &mut Child) -> Option<String> {
        let reading = self.read(server, stdout);
        tokio::pin!(reading);
        let refusal = select! {
            refusal = &mut reading => refusal,
            // Its stdin closed, it is asked to end and then made to. What it
            // wrote before is still read, as when it exits by itself.
            () = self.stop.notified() => {
                self.close_stdin();
                terminate(child);
                if timeout(GRACE, child.wait()).await.is_err() {
                    let _ = child.start_kill();
                }
                timeout(GRACE, &mut reading).await.ok();
                return Some("it was stopped".into());
            }
            // What it wrote before it exited is still read, unless a process
            // it started holds its stdout open.
            _ = child.wait() => timeout(GRACE, &mut reading).await.unwrap_or(None),
        };
        if refusal.is_some() {
            let _ = child.start_kill();
            return refusal;
        }
        // A feeder that closed its stdout can write nothing more, so it is
        // not left running as though it could.
        if timeout(GRACE, child.wait()).await.is_err() {
            let _ = child.start_kill();
            return Some("it closed its stdout".into());
        }
        None
    }

    /// Reads the feeder's stdout until it ends; Some says why the feeder
    /// is refused.
    async fn read(self: &Arc<Self>, server: &Server, stdout: ChildStdout) -> Option<String> {
        let mut stdout = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match stdout.read_line(&mut line).await {
                Ok(0) => return None,
                Ok(_) => {}
                Err(error) => {
                    self.warn(&format!("stdout unreadable: {error}"));
                    return None;
                }
            }
            if line.trim().is_empty() {
                continue;
            }
            let Ok(Value::Object(object)) = from_str::<Value>(&line) else {
                self.warn("skipping a line that is not a JSON object");
                continue;
            };
            if let Err(refusal) = self.take(server, object) {
                return Some(refusal);
            }
        }
    }

    fn take(self: &Arc<Self>, server: &Server, object: Map<String, Value>) -> Result<(), String> {
        let starting = matches!(*self.state.lock().unwrap(), FeederState::Starting);
        let kind = object.get("type").and_then(Value::as_str);
        if starting {
            // The declaration comes first, as drydock's hosts answer hello
            // before anything; a contract this server doesn't speak is refused.
            if kind != Some("Hello") || object.contains_key("threadId") {
                return Err("its first line is not its Hello".into());
            }
            let contract = object.get("contract").and_then(Value::as_u64);
            if contract != Some(u64::from(CONTRACT)) {
                return Err(format!("it speaks contract {}, not {CONTRACT}", contract.map_or("none".into(), |c| c.to_string())));
            }
            let capabilities = object.get("capabilities").cloned().unwrap_or_else(|| json!({}));
            *self.state.lock().unwrap() = FeederState::Running { capabilities };
            return Ok(());
        }
        if kind.is_some() {
            if let Err(why) = server.feed(self, object) {
                self.warn(&why);
            }
            return Ok(());
        }
        match from_value::<Reply>(Value::Object(object)) {
            Ok(reply) => {
                let mut pending = self.pending.lock().unwrap();
                let more = reply.more;
                let id = reply.id.clone();
                match pending.get(&id) {
                    Some(waiting) => {
                        if waiting.send(reply).is_err() || !more {
                            pending.remove(&id);
                        }
                    }
                    None => self.warn(&format!("a reply to no control waiting: {id}")),
                }
            }
            Err(error) => self.warn(&format!("skipping a line that is neither an event nor a reply: {error}")),
        }
        Ok(())
    }

    fn warn(&self, what: &str) {
        eprintln!("fearnought: feeder {}: {what}", self.id);
    }

    /// The declared capabilities while it runs; why it can't take controls
    /// once it has exited.
    pub fn capabilities(&self) -> Result<Value, String> {
        match &*self.state.lock().unwrap() {
            // Until it declares itself it takes nothing, as a watch-only feeder.
            FeederState::Starting => Ok(json!({})),
            FeederState::Running { capabilities } => Ok(capabilities.clone()),
            FeederState::Exited { why } => Err(why.clone()),
        }
    }

    /// Records a thread's `Hello`; declaring it again keeps its place and
    /// takes the parent the later `Hello` names.
    pub fn declare(&self, thread_id: &str, parent: Option<&Value>) {
        let mut threads = self.threads.lock().unwrap();
        match threads.iter_mut().find(|t| t.thread_id == thread_id) {
            Some(thread) => thread.parent = parent.cloned().or(thread.parent.take()),
            None => threads.push(DeclaredThread { thread_id: thread_id.to_owned(), parent: parent.cloned() }),
        }
        self.declared.send_replace(true);
    }

    pub fn has_declared(&self, thread_id: &str) -> bool {
        self.threads.lock().unwrap().iter().any(|thread| thread.thread_id == thread_id)
    }

    /// Returns once the feeder has declared a thread, or has exited and its
    /// threads are settled.
    pub async fn until_declared(&self) {
        let (mut declared, mut done) = (self.declared.subscribe(), self.done.subscribe());
        select! {
            _ = declared.wait_for(|declared| *declared) => {}
            _ = done.wait_for(|done| *done) => {}
        }
    }

    pub fn entry(&self) -> FeederEntry {
        FeederEntry {
            id: self.id,
            argv: self.argv.clone(),
            threads: self.threads.lock().unwrap().clone(),
            state: self.state.lock().unwrap().clone(),
        }
    }

    /// Writes `kind` to the feeder's stdin under a new id; its replies come
    /// on the receiver, which ends early if the feeder exits.
    pub fn ask(&self, kind: ControlKind) -> Result<(String, mpsc::UnboundedReceiver<Reply>), String> {
        let id = self.next_control.fetch_add(1, Ordering::Relaxed).to_string();
        let mut line = to_string(&Control { id: id.clone(), kind }).map_err(|error| error.to_string())?;
        line.push('\n');
        let (sender, replies) = mpsc::unbounded_channel();
        {
            let state = self.state.lock().unwrap();
            if let FeederState::Exited { why } = &*state {
                return Err(why.clone());
            }
            self.pending.lock().unwrap().insert(id.clone(), sender);
        }
        let sent = self.controls.lock().unwrap().as_ref().map(|controls| controls.send(line));
        if !matches!(sent, Some(Ok(()))) {
            self.pending.lock().unwrap().remove(&id);
            return Err("its stdin is closed".into());
        }
        Ok((id, replies))
    }

    /// Ends the feeder: closes its stdin, asks it to terminate, and kills it
    /// if it doesn't within the grace. Returns once it has exited and its
    /// threads are settled.
    pub async fn stop(&self) {
        self.stop.notify_one();
        let _ = self.done.subscribe().wait_for(|done| *done).await;
    }

    fn close_stdin(&self) {
        self.controls.lock().unwrap().take();
    }

    /// Stops waiting for replies to `id`, as when they come too late.
    pub fn forget(&self, id: &str) {
        self.pending.lock().unwrap().remove(id);
    }
}

#[cfg(unix)]
fn terminate(child: &Child) {
    if let Some(pid) = child.id().and_then(|pid| i32::try_from(pid).ok()) {
        // SAFETY: kill takes only integers, and a pid that has gone is an error it returns.
        unsafe { kill(pid, SIGTERM) };
    }
}

/// Windows has no TERM: the feeder gets only its closed stdin and then the kill.
#[cfg(not(unix))]
fn terminate(_: &Child) {}

fn describe(status: io::Result<ExitStatus>) -> String {
    match status {
        Ok(status) => status.to_string(),
        Err(error) => error.to_string(),
    }
}
