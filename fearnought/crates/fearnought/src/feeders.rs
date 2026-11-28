use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use conversation_events::CONTRACT;
use serde::Serialize;
use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};
use tokio::sync::mpsc;

use crate::feeder::{Control, ControlKind, Reply};
use crate::server::Server;

/// One feeder process, which the server started because it was asked to.
pub struct Feeder {
    pub id: u64,
    pub argv: Vec<String>,
    controls: mpsc::UnboundedSender<String>,
    /// Controls awaiting their replies, by id. Dropped as the feeder exits,
    /// which ends every wait.
    pending: Mutex<HashMap<String, mpsc::UnboundedSender<Reply>>>,
    next_control: AtomicU64,
    state: Mutex<FeederState>,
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

#[derive(Serialize)]
pub struct FeederEntry {
    id: u64,
    argv: Vec<String>,
    #[serde(flatten)]
    state: FeederState,
}

impl Feeder {
    /// Starts `argv` and serves what it writes. Its stderr is the server's.
    pub fn spawn(server: &Arc<Server>, argv: Vec<String>, cwd: Option<PathBuf>) -> io::Result<Arc<Feeder>> {
        let (program, args) = argv.split_first().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no command"))?;
        let mut command = Command::new(program);
        command.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).kill_on_drop(true);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        #[cfg(target_os = "linux")]
        rigging_process::dies_with_parent(&mut command);
        let mut child = command.spawn()?;
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
        let (controls, mut lines) = mpsc::unbounded_channel::<String>();
        let feeder = Arc::new(Feeder {
            id: server.next_feeder_id(),
            argv,
            controls,
            pending: Mutex::default(),
            next_control: AtomicU64::new(1),
            state: Mutex::new(FeederState::Starting),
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
                Some(stdout) => serving.read(&server, stdout, &mut child).await,
                None => None,
            };
            let status = child.wait().await;
            let why = why.unwrap_or_else(|| describe(status));
            eprintln!("fearnought: feeder {} exited: {why}", serving.id);
            *serving.state.lock().unwrap() = FeederState::Exited { why: why.clone() };
            serving.pending.lock().unwrap().clear();
            server.feeder_exited(&serving, &why);
        });
        Ok(feeder)
    }

    /// Reads the feeder's stdout until it ends; Some says why the feeder
    /// was refused, as it is killed.
    async fn read(self: &Arc<Self>, server: &Server, stdout: ChildStdout, child: &mut Child) -> Option<String> {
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
            let Ok(Value::Object(object)) = serde_json::from_str::<Value>(&line) else {
                self.warn("skipping a line that is not a JSON object");
                continue;
            };
            if let Err(refusal) = self.take(server, object) {
                let _ = child.start_kill();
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
        match serde_json::from_value::<Reply>(Value::Object(object)) {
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
            FeederState::Starting => Ok(json!({})),
            FeederState::Running { capabilities } => Ok(capabilities.clone()),
            FeederState::Exited { why } => Err(why.clone()),
        }
    }

    pub fn entry(&self) -> FeederEntry {
        FeederEntry { id: self.id, argv: self.argv.clone(), state: self.state.lock().unwrap().clone() }
    }

    /// Writes `kind` to the feeder's stdin; its replies come on the receiver,
    /// which ends early if the feeder exits.
    pub fn ask(&self, kind: ControlKind) -> Result<mpsc::UnboundedReceiver<Reply>, String> {
        let id = self.next_control.fetch_add(1, Ordering::Relaxed).to_string();
        let mut line = serde_json::to_string(&Control { id: id.clone(), kind }).map_err(|error| error.to_string())?;
        line.push('\n');
        let (sender, replies) = mpsc::unbounded_channel();
        {
            let state = self.state.lock().unwrap();
            if let FeederState::Exited { why } = &*state {
                return Err(why.clone());
            }
            self.pending.lock().unwrap().insert(id.clone(), sender);
        }
        if self.controls.send(line).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err("its stdin is closed".into());
        }
        Ok(replies)
    }
}

fn describe(status: io::Result<ExitStatus>) -> String {
    match status {
        Ok(status) => status.to_string(),
        Err(error) => error.to_string(),
    }
}
