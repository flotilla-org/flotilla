//! Terminals: the real Cleat pool over a stand-in for the `cleat` program, which answers from the
//! dummy fleet's sessions, and Codex's reading of its screen (the only harness whose screen
//! flotilla reads).

use std::{
    collections::HashMap,
    path::Path,
    sync::{atomic::Ordering, Arc, Mutex},
};

use async_trait::async_trait;
use flotilla_agent::adapter::{AgentAdapter, AgentAdapterFactory, AgentAdapterRegistry, AgentLaunchPlan, AgentLaunchRequest, Harness};
use flotilla_discovery::{DiscoveryRuntime, ProviderFactory};
use flotilla_discovery_api::{provider_config::ProviderConfigView, EnvironmentBag, Factory, ProviderDescriptor, UnmetRequirement};
use flotilla_dummy_fleet::{DUMMY_CLEAT_DAEMON, DUMMY_CLEAT_RUNTIME_ROOT, DUMMY_TERMINAL_POOL};
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_provider_runtime::{execution_context::AccountState, ChannelLabel, CommandOutput, CommandRunner};
use flotilla_resources::{ScreenObstruction, TerminalAttentionState, TerminalBrief};
use flotilla_terminal::{cleat::CleatTerminalPool, ScreenActivity, TerminalEnvVars, TerminalPool, TerminalSubmission};
use serde_json::{json, Value};

use super::Did;

pub(super) fn install(discovery: &mut DiscoveryRuntime, did: &Did) {
    let factories = &mut discovery.factories;
    factories.terminal_pools = std::mem::take(&mut factories.terminal_pools)
        .into_iter()
        .map(|inner| match inner.descriptor().implementation == DUMMY_TERMINAL_POOL {
            true => Box::new(Pools(inner, did.clone())) as _,
            false => inner,
        })
        .collect();
    let adapters = std::mem::take(&mut factories.agent_adapters);
    factories.agent_adapters = adapters.into_iter().map(|inner| Arc::new(Adapters(inner)) as _).collect();
}

/// The dummy's pools, reached as cleat's are.
struct Pools(Box<ProviderFactory<dyn TerminalPool>>, Did);

#[async_trait]
impl Factory for Pools {
    type Descriptor = ProviderDescriptor;
    type Output = dyn TerminalPool;

    fn descriptor(&self) -> ProviderDescriptor {
        self.0.descriptor()
    }

    async fn probe(
        &self,
        env: &EnvironmentBag,
        config: &dyn ProviderConfigView,
        repo_root: &ExecutionEnvironmentPath,
        runner: Arc<dyn CommandRunner>,
    ) -> Result<Arc<dyn TerminalPool>, Vec<UnmetRequirement>> {
        let sessions = self.0.probe(env, config, repo_root, runner).await?;
        Ok(Arc::new(CleatTerminalPool::new(Arc::new(Cleat { sessions, launched: Mutex::default(), did: self.1.clone() }), "cleat", env)))
    }
}

/// What `cleat` was told of a session at its launch and since.
#[derive(Clone, Default)]
struct Launched {
    argv: Vec<String>,
    tags: serde_json::Map<String, Value>,
    recognizer: String,
}

/// The `cleat` program in one vessel.
struct Cleat {
    sessions: Arc<dyn TerminalPool>,
    launched: Mutex<HashMap<String, Launched>>,
    did: Did,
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
                Ok(printed(json!([{ "name": DUMMY_CLEAT_DAEMON, "runtime_root": DUMMY_CLEAT_RUNTIME_ROOT, "alive": true }]).to_string()))
            }
            ["list", "--json"] => self.list().await,
            ["launch", rest @ ..] => self.launch(rest).await,
            ["inspect", session, "--json"] => self.inspect(session).await,
            ["recognizer", "set", session, harness] => {
                self.launched.lock().expect("launched").entry((*session).to_owned()).or_default().recognizer = (*harness).to_owned();
                Ok(printed(String::new()))
            }
            ["capture", session] => self.capture(session).await,
            ["kill", session] => {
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
            let working = session.screen_activity == Some(ScreenActivity::Active);
            json!({
                "id": session.session_name, "vt_engine": "ghostty", "vt_engine_status": "functional", "functional_vt_available": true,
                "cwd": session.working_directory.map(|cwd| cwd.as_path().display().to_string()), "cmd": null, "argv": launched.argv,
                "tags": launched.tags, "status": "Detached", "screen_activity": if working { "active" } else { "stable" },
                "stable_since": (!working).then(now), "last_output_at": now(),
                "directory": format!("{DUMMY_CLEAT_RUNTIME_ROOT}/{DUMMY_CLEAT_DAEMON}/sessions/{}", session.session_name),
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
        self.sessions.ensure_session(session, command, &cwd, &environment, &[]).await?;
        self.launched.lock().expect("launched").insert(session.to_owned(), launched);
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
            "recording": { "active": true, "path": format!("{DUMMY_CLEAT_RUNTIME_ROOT}/{DUMMY_CLEAT_DAEMON}/sessions/{session}/session.cast") },
            "screen_activity": "stable", "stable_since": now(), "last_output_at": now(), "last_controller_input_at": null,
            "controller_input_generation": 0, "controller_fence": { "generation": 0 },
        });
        Ok(printed(inspection.to_string()))
    }

    async fn capture(&self, session: &str) -> Result<CommandOutput, String> {
        let sessions = self.sessions.list_sessions().await?;
        let Some(found) = sessions.iter().find(|found| found.session_name == session) else {
            return Ok(failed(format!("no session {session}")));
        };
        self.did.screens.fetch_add(1, Ordering::Relaxed);
        Ok(printed(codex_screen(found.screen_activity == Some(ScreenActivity::Active))))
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

/// A Codex screen of 48 rows by 160 columns, working or at its composer: about 5 KB, as cleat
/// captures one.
fn codex_screen(working: bool) -> String {
    let mut screen = String::with_capacity(8 * 1024);
    for turn in 1..=9 {
        screen.push_str(&format!(
            "• Ran buck2 test //flotilla:flotilla-daemon-test-integration -- crew_conversations::a_viewer_follows_a_crew_{turn} --nocapture\n  \
             └ Tests finished: Pass 41. Fail 0. Fatal 0. Skip 0. Build failure 0. The session log was shipped whole, and closed by its last chunk\n    \
             + 28 lines (ctrl+t to expand)\n\n• The last run passed. I'm reading the follower next, because it says when the file it read was replaced by another of its name.\n"
        ));
    }
    if working {
        screen.push_str(&format!("\n• Working ({}s • esc to interrupt)\n", now() / 1000 % 600));
    }
    screen.push_str(
        "\n\n› Ask Codex to do anything\n\n  GPT-6.1-Sol default · /workspace · Complete Flotilla crew brief\n  ? for shortcuts\n",
    );
    screen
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

/// The dummy's harness, its screen read as Codex's is.
struct Adapters(Arc<dyn AgentAdapterFactory>);

impl AgentAdapterFactory for Adapters {
    fn probe(&self, env: &EnvironmentBag, runner: Arc<dyn CommandRunner>) -> Option<Arc<dyn AgentAdapter>> {
        let dummy = self.0.probe(env, Arc::clone(&runner))?;
        let codex = AgentAdapterRegistry::delivered("codex", Path::new("/usr/bin/codex"), &[], runner).expect("Codex's adapter");
        Some(Arc::new(CodexScreen { dummy, codex }))
    }

    fn account_state(&self) -> Option<AccountState> {
        self.0.account_state()
    }

    fn harness(&self) -> Option<Harness> {
        self.0.harness()
    }
}

struct CodexScreen {
    dummy: Arc<dyn AgentAdapter>,
    codex: Arc<dyn AgentAdapter>,
}

#[async_trait]
impl AgentAdapter for CodexScreen {
    fn id(&self) -> &'static str {
        self.dummy.id()
    }

    fn classify_exit_failure(&self, exit_code: i32, screen: &str) -> Option<String> {
        self.dummy.classify_exit_failure(exit_code, screen)
    }

    async fn prepare(&self, cwd: &ExecutionEnvironmentPath, brief: &TerminalBrief) -> Result<(), String> {
        self.dummy.prepare(cwd, brief).await
    }

    fn posts_claude_code_hooks(&self) -> bool {
        self.dummy.posts_claude_code_hooks()
    }

    fn launch(&self, request: &AgentLaunchRequest) -> Result<AgentLaunchPlan, String> {
        self.dummy.launch(request)
    }

    fn reads_screens(&self) -> bool {
        self.codex.reads_screens()
    }

    fn classify_screen_attention(&self, screen: &str) -> Option<TerminalAttentionState> {
        self.codex.classify_screen_attention(screen)
    }

    fn classify_screen_obstruction(&self, screen: &str) -> Option<ScreenObstruction> {
        self.codex.classify_screen_obstruction(screen)
    }

    fn screen_output_digest(&self, screen: &str) -> Option<String> {
        self.codex.screen_output_digest(screen)
    }

    fn classify_screen_failure(&self, screen: &str) -> Option<&'static str> {
        self.codex.classify_screen_failure(screen)
    }
}
