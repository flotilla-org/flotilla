use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use conversation_events::CONTRACT;
use rigging_process::helper::{Ended, Helper, Log, Run, Runs, Spec, Why};
use serde::Serialize;
use serde_json::{from_str, from_value, json, to_string, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdout;
use tokio::sync::{mpsc, watch, Notify};
use tokio::time::sleep;
use tokio::{join, select};

use crate::feeder::{Control, ControlKind, Reply};
use crate::server::Server;

/// How long a feeder that has closed its stdout has to exit.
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
        /// The last it wrote to stderr, where it failed. Kept out of `why`, which the
        /// conversation's readers are told.
        #[serde(skip_serializing_if = "String::is_empty")]
        output: String,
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

/// A feeder's stderr, which is the server's.
struct Stderr;

impl Log for Stderr {
    fn output(&mut self, line: &str) {
        eprintln!("{line}");
    }

    /// Its end is told with its number.
    fn note(&mut self, _: &str) {}
}

impl Feeder {
    /// Starts `argv` and serves what it writes. Its stderr is the server's, and
    /// its environment is the server's with `env` added. It ends, with whatever
    /// it started, when the server does.
    pub async fn spawn(
        server: &Arc<Server>,
        argv: Vec<String>,
        cwd: Option<PathBuf>,
        env: HashMap<String, String>,
    ) -> Result<Arc<Feeder>, String> {
        let (program, args) = argv.split_first().ok_or("no command")?;
        let mut spec = Spec::new(program);
        spec.args = args.iter().map(Into::into).collect();
        spec.folder = cwd;
        spec.env = env.into_iter().map(|(name, value)| (name.into(), Some(value.into()))).collect();
        (spec.stdin, spec.stdout) = (true, true);
        let (helper, mut runs) = Helper::start(spec, Stderr);
        let mut run = match runs.next().await {
            Some(Ok(run)) => run,
            Some(Err(ended)) => return Err(describe(ended).0),
            None => return Err("it was stopped".into()),
        };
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
        if let Some(mut stdin) = run.stdin.take() {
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
            let (why, output) = serving.serve(&server, helper, runs, run).await;
            eprintln!("fearnought: feeder {} exited: {why}", serving.id);
            *serving.state.lock().unwrap() = FeederState::Exited { why: why.clone(), output };
            serving.close_stdin();
            serving.pending.lock().unwrap().clear();
            server.feeder_exited(&serving, &why);
            serving.done.send_replace(true);
        });
        Ok(feeder)
    }

    /// Serves the feeder's stdout until the feeder has ended, and says why it did, and
    /// what it said last where it failed.
    async fn serve(self: &Arc<Self>, server: &Server, helper: Helper, mut runs: Runs, mut run: Run) -> (String, String) {
        let stdout = run.stdout.take();
        let reading = async {
            let refusal = match stdout {
                Some(stdout) => self.read(server, stdout).await,
                None => None,
            };
            match refusal {
                Some(refusal) => run.refuse(refusal),
                // A feeder that closed its stdout can write nothing more, so it
                // is not left running as though it could.
                None => select! {
                    () = run.over() => {}
                    () = sleep(GRACE) => run.refuse("it closed its stdout"),
                },
            }
            // What it wrote has been read, so its end waits no longer for that.
            drop(run);
        };
        let ending = async {
            select! {
                ended = runs.next() => ended.and_then(Result::err).map_or_else(stopped, describe),
                // Its stdin closed, it is asked to end and then made to.
                () = self.stop.notified() => {
                    self.close_stdin();
                    helper.stop().await;
                    stopped()
                }
            }
        };
        // Its end comes once this has read what it wrote, or something it
        // started has held its stdout open too long after it.
        select! {
            why = ending => why,
            ((), never) = async { join!(reading, std::future::pending()) } => never,
        }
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
            FeederState::Exited { why, .. } => Err(why.clone()),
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
            if let FeederState::Exited { why, .. } = &*state {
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

    /// Ends the feeder: closes its stdin, asks it and what it started to
    /// terminate, and kills them if they don't within the grace. Returns once it
    /// has exited and its threads are settled.
    pub async fn stop(&self) {
        self.stop.notify_one();
        self.until_exited().await;
    }

    /// Returns once the feeder has exited and its threads are settled.
    pub async fn until_exited(&self) {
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

/// Why a feeder ended, and the last it said where that wasn't as it should.
fn describe(ended: Ended) -> (String, String) {
    match ended.why {
        Why::Exited(status) if status.success() => (status.to_string(), String::new()),
        Why::Exited(status) => (status.to_string(), ended.output),
        Why::Refused(why) | Why::NotStarted(why) => (why, ended.output),
        Why::Stopped => stopped(),
    }
}

fn stopped() -> (String, String) {
    ("it was stopped".into(), String::new())
}
