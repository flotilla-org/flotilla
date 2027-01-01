//! Terminals: the real Cleat pool over a stand-in for the `cleat` program and its daemon, which
//! answer from the dummy fleet's sessions: the program as it is run, the daemon to who follows it.

use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use flotilla_discovery::{DiscoveryRuntime, ProviderFactory};
use flotilla_discovery_api::{provider_config::ProviderConfigView, EnvironmentBag, Factory, ProviderDescriptor, UnmetRequirement};
use flotilla_discovery_testkit::cleat_connect::{crew, observation, printing, CleatConnect};
use flotilla_dummy_fleet::{DUMMY_CLEAT_DAEMON, DUMMY_TERMINAL_POOL};
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner};
use flotilla_terminal::{
    cleat::CleatTerminalPool,
    feed::{AgentSight, PoolSight, SessionFeed, SessionSight},
    TerminalEnvVars, TerminalPool, TerminalSubmission,
};
use serde_json::{json, Value};
use tokio_util::task::AbortOnDropHandle;

use super::Did;

pub(super) fn install(discovery: &mut DiscoveryRuntime, did: &Did) {
    let factories = &mut discovery.factories;
    factories.terminal_pools = std::mem::take(&mut factories.terminal_pools)
        .into_iter()
        .map(|inner| match inner.descriptor().implementation == DUMMY_TERMINAL_POOL {
            true => Box::new(Pools { dummy: inner, vessels: Default::default(), did: did.clone() }) as _,
            false => inner,
        })
        .collect();
}

/// The dummy's pools, reached as cleat's are.
struct Pools {
    dummy: Box<ProviderFactory<dyn TerminalPool>>,
    /// The Cleat of each vessel, by its environment: one daemon, however often its pool is probed.
    vessels: tokio::sync::Mutex<HashMap<String, Arc<Cleat>>>,
    did: Did,
}

#[async_trait]
impl Factory for Pools {
    type Descriptor = ProviderDescriptor;
    type Output = dyn TerminalPool;

    fn descriptor(&self) -> ProviderDescriptor {
        self.dummy.descriptor()
    }

    async fn probe(
        &self,
        env: &EnvironmentBag,
        config: &dyn ProviderConfigView,
        repo_root: &ExecutionEnvironmentPath,
        runner: Arc<dyn CommandRunner>,
    ) -> Result<Arc<dyn TerminalPool>, Vec<UnmetRequirement>> {
        let sessions = self.dummy.probe(env, config, repo_root, runner).await?;
        let environment = env.find_env_var("FLOTILLA_ENVIRONMENT_ID").unwrap_or_default().to_owned();
        let mut vessels = self.vessels.lock().await;
        let cleat = match vessels.get(&environment) {
            Some(cleat) => Arc::clone(cleat),
            None => Arc::clone(vessels.entry(environment).or_insert(Cleat::start(sessions, self.did.clone()).await)),
        };
        Ok(Arc::new(CleatTerminalPool::new(cleat, "cleat", env)))
    }
}

/// The command of a tool that prints a line a second, as `while sleep 1; do date; done` does.
pub(crate) const PRINTS: &str = "print a line a second";

/// How long after its last output Cleat calls a screen stable, and how much later than that the next
/// line of a program that sleeps for a second comes.
const STABLE_AFTER: Duration = Duration::from_secs(1);
const LATE: Duration = Duration::from_millis(2);

/// How many more of the tools that print may: the rest say nothing.
static MAY_PRINT: AtomicUsize = AtomicUsize::new(usize::MAX);

pub(crate) fn let_print(tools: usize) {
    MAY_PRINT.store(tools, Ordering::Relaxed);
}

/// Shows `session` as Cleat does while its tool prints.
async fn print(daemon: Arc<CleatConnect>, session: String) {
    loop {
        daemon.show(printing(&session));
        tokio::time::sleep(STABLE_AFTER).await;
        daemon.show(observation(&session));
        tokio::time::sleep(LATE).await;
    }
}

/// What `cleat` was told of a session at its launch and since.
#[derive(Clone, Default)]
struct Launched {
    argv: Vec<String>,
    tags: serde_json::Map<String, Value>,
    recognizer: String,
}

/// The `cleat` program in one vessel, and its daemon.
struct Cleat {
    sessions: Arc<dyn TerminalPool>,
    launched: Arc<Mutex<HashMap<String, Launched>>>,
    daemon: Arc<CleatConnect>,
    /// The tools that print, by session.
    printing: Mutex<HashMap<String, AbortOnDropHandle<()>>>,
    did: Did,
    runtime_root: tempfile::TempDir,
    /// The daemon, telling what the dummy's sessions show.
    _told: AbortOnDropHandle<()>,
}

/// Tells who follows `daemon` what `feed` does.
async fn tell(daemon: Arc<CleatConnect>, launched: Arc<Mutex<HashMap<String, Launched>>>, mut feed: SessionFeed) {
    let mut told = BTreeMap::<String, SessionSight>::new();
    loop {
        let seen = match &*feed.borrow_and_update() {
            PoolSight::Seen(sessions) => sessions.clone(),
            PoolSight::Connecting | PoolSight::Unseen(_) => BTreeMap::new(),
        };
        for (session, sight) in &seen {
            if told.get(session) != Some(sight) {
                let read = launched.lock().expect("launched").get(session).is_some_and(|launched| !launched.recognizer.is_empty());
                daemon.show(match read {
                    true => crew(session, "codex", sight.agent == AgentSight::Working),
                    false => observation(session),
                });
            }
        }
        for ended in told.keys().filter(|session| !seen.contains_key(*session)) {
            daemon.remove(ended);
        }
        told = seen;
        if feed.changed().await.is_err() {
            return;
        }
    }
}

fn printed(stdout: String) -> CommandOutput {
    CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) }
}

fn failed(stderr: impl Into<String>) -> CommandOutput {
    CommandOutput { stdout: String::new(), stderr: stderr.into(), exit_code: Some(1) }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The value after `option`.
fn after<'a>(args: &[&'a str], option: &str) -> Option<&'a str> {
    let options = args.iter().position(|arg| *arg == "--").unwrap_or(args.len());
    let at = args[..options].iter().position(|arg| *arg == option)?;
    args.get(at + 1).copied()
}

impl Cleat {
    async fn start(sessions: Arc<dyn TerminalPool>, did: Did) -> Arc<Self> {
        let runtime_root = tempfile::tempdir().expect("a runtime root");
        let directory = runtime_root.path().join(DUMMY_CLEAT_DAEMON);
        std::fs::create_dir(&directory).expect("the daemon's directory");
        let in_process = Arc::new(|| Box::pin(async { Err("told in this process".to_owned()) }) as _);
        let feed = sessions.follow(in_process).await;
        let (daemon, launched) = (Arc::new(CleatConnect::listen(&directory.join("socket"))), Arc::default());
        let told = AbortOnDropHandle::new(tokio::spawn(tell(Arc::clone(&daemon), Arc::clone(&launched), feed)));
        Arc::new(Self { sessions, launched, daemon, printing: Mutex::default(), did, runtime_root, _told: told })
    }

    fn root(&self) -> std::path::Display<'_> {
        self.runtime_root.path().display()
    }

    fn launched(&self, session: &str) -> Launched {
        self.launched.lock().expect("launched").get(session).cloned().unwrap_or_default()
    }

    async fn answer(&self, args: &[&str]) -> Result<CommandOutput, String> {
        let args = match args {
            ["--runtime-root", _, "--server", _, rest @ ..] => rest,
            args => args,
        };
        self.did.cleat_runs.fetch_add(1, Ordering::Relaxed);
        match args {
            ["daemons", "--json"] => {
                Ok(printed(json!([{ "name": DUMMY_CLEAT_DAEMON, "runtime_root": self.runtime_root.path(), "alive": true }]).to_string()))
            }
            ["list", "--json"] => self.list().await,
            ["launch", rest @ ..] => self.launch(rest).await,
            ["inspect", session, "--json"] => self.inspect(session).await,
            ["recognizer", "set", session, harness] => {
                self.launched.lock().expect("launched").entry((*session).to_owned()).or_default().recognizer = (*harness).to_owned();
                Ok(printed(String::new()))
            }
            ["kill", session] => {
                self.printing.lock().expect("printing").remove(*session);
                self.sessions.kill_session(session).await?;
                self.launched.lock().expect("launched").remove(*session);
                Ok(printed(String::new()))
            }
            ["send", options @ .., "--", session, text] => self.send(options, session, text).await,
            _ => Ok(failed(format!("unsupported: this cleat answers no `{}`", args.join(" ")))),
        }
    }

    async fn list(&self) -> Result<CommandOutput, String> {
        let sessions = self.sessions.list_sessions().await?;
        let listed = sessions.into_iter().map(|session| {
            let launched = self.launched(&session.session_name);
            json!({
                "id": session.session_name, "vt_engine": "ghostty", "vt_engine_status": "functional", "functional_vt_available": true,
                "cwd": session.working_directory.map(|cwd| cwd.as_path().display().to_string()), "cmd": null, "argv": launched.argv,
                "tags": launched.tags, "status": "Detached", "last_output_at": now(),
                "directory": format!("{}/{DUMMY_CLEAT_DAEMON}/sessions/{}", self.root(), session.session_name),
            })
        });
        Ok(printed(Value::Array(listed.collect()).to_string()))
    }

    /// `launch --env-clear --json --record NAME --cwd DIR [--cmd COMMAND] [options] [-- ARGV..]`.
    async fn launch(&self, args: &[&str]) -> Result<CommandOutput, String> {
        let options = args.iter().position(|arg| *arg == "--").unwrap_or(args.len());
        let argv = args.get(options + 1..).unwrap_or_default();
        let session = after(args, "--record").ok_or("no session named")?;
        let all = |option: &str| {
            let of = args[..options].windows(2).filter(|pair| pair[0] == option).filter_map(|pair| pair[1].split_once('='));
            of.map(|(key, value)| (key.to_owned(), value.to_owned())).collect::<Vec<_>>()
        };
        let environment: TerminalEnvVars = all("--env");
        let command = after(args, "--cmd").or(argv.last().copied()).unwrap_or_default();
        let cwd = ExecutionEnvironmentPath::new(after(args, "--cwd").unwrap_or("/"));
        let launched = Launched {
            argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
            tags: all("--tag").into_iter().map(|(key, value)| (key, value.into())).collect(),
            recognizer: after(args, "--recognizer").unwrap_or_default().to_owned(),
        };
        self.launched.lock().expect("launched").insert(session.to_owned(), launched);
        self.sessions.ensure_session(session, command, &cwd, &environment, &[]).await?;
        let may_print = || MAY_PRINT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| left.checked_sub(1)).is_ok();
        if args.join(" ").contains(PRINTS) && may_print() {
            let prints = tokio::spawn(print(Arc::clone(&self.daemon), session.to_owned()));
            self.printing.lock().expect("printing").insert(session.to_owned(), AbortOnDropHandle::new(prints));
        }
        Ok(printed(json!({ "id": session, "cwd": cwd.as_path(), "status": "Detached" }).to_string()))
    }

    async fn inspect(&self, session: &str) -> Result<CommandOutput, String> {
        let Some(screen) = self.sessions.capture_screen(session).await? else { return Ok(failed(format!("no session {session}"))) };
        let launched = self.launched(session);
        let role = |role: &str, value: &str| json!({ "role": role, "value": value, "rows": { "start": 44, "end": 46 }, "columns": { "start": 2, "end": 158 }, "confidence": "exact" });
        let inspection = json!({
            "recognizer": { "id": launched.recognizer, "revision": 3, "error": null,
                "observation": { "roles": [role("composer", ""), role("status", screen.trim()), role("footer", "? for shortcuts")] } },
            "program_status": [], "program_status_available": true, "title": session, "hosting_epoch": 1,
            "session": { "id": session, "state": "running", "vt_engine": "ghostty", "vt_engine_status": "functional",
                "functional_vt_available": true, "argv": launched.argv, "cmd": null, "tags": launched.tags },
            "terminal": { "cols": 160, "rows": 48, "cursor": { "row": 45, "column": 2, "visible": true }, "alternate_screen": false },
            "process": { "pid": 4242, "foreground_pgid": 4242, "running": true, "exit_code": null }, "attachments": [],
            "recording": { "active": true, "path": format!("{}/{DUMMY_CLEAT_DAEMON}/sessions/{session}/session.cast", self.root()) },
            "screen_activity": "stable", "stable_since": now(), "last_output_at": now(), "last_controller_input_at": null,
            "controller_input_generation": 0, "controller_fence": { "generation": 0 },
        });
        Ok(printed(inspection.to_string()))
    }

    async fn send(&self, options: &[&str], session: &str, text: &str) -> Result<CommandOutput, String> {
        let key = after(options, "--key");
        if options.contains(&"--submit") {
            let Some(key) = key else {
                self.sessions.deliver(session, text).await?;
                return Ok(printed(String::new()));
            };
            return Ok(match self.sessions.guarded_deliver(session, text, key).await? {
                TerminalSubmission::Submitted { .. } => printed(String::new()),
                TerminalSubmission::AlreadySubmitted { at_unix_ms } => printed(format!("already {at_unix_ms}\n")),
                TerminalSubmission::Refused(reason) => failed(reason),
            });
        }
        // What asks only whether a key was accepted: its guard matches no screen.
        let accepted = match key {
            Some(key) => self.sessions.accepted(session, key).await?,
            None => None,
        };
        match accepted {
            Some(at_unix_ms) => Ok(printed(format!("already {at_unix_ms}\n"))),
            None => Ok(failed(format!("not-matched: {} did not match\n", after(options, "--if").unwrap_or_default()))),
        }
    }
}

#[async_trait]
impl CommandRunner for Cleat {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        let output = self.run_output(cmd, args, cwd, label).await?;
        if output.success() {
            Ok(output.stdout)
        } else {
            Err(output.stderr)
        }
    }

    /// `/usr/bin/env -i NAME=VALUE.. cleat ARGS..`, as the pool runs it.
    async fn run_output(&self, _: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
        let Some(program) = args.iter().position(|arg| *arg == "cleat" || *arg == "sh") else {
            return Err(format!("not a command of the pool's: {args:?}"));
        };
        match args[program] {
            // The pool's prune and retention scripts, over recordings this cleat does not keep.
            "sh" => Ok(printed(String::new())),
            _ => self.answer(&args[program + 1..]).await,
        }
    }

    async fn exists(&self, cmd: &str, _: &[&str]) -> bool {
        cmd == "cleat"
    }
}
