use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use flotilla_discovery_api::EnvironmentBag;
use flotilla_protocol::result_set::CleatEndpoint;
use serde::Deserialize;

use super::{
    environment::ControlledTerminalEnvironment, DraftClear, ScreenActivity, SessionListing, TerminalEnvVars, TerminalPool, TerminalSession,
    TerminalSessionLiveness, TerminalSessionTag, TerminalSize, TerminalSubmission,
};
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_provider_runtime::run;
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandRunner;

const ENDPOINT_CACHE_TTL: Duration = Duration::from_secs(1);
/// Matches a recognized composer that holds no draft.
const EMPTY_COMPOSER: &str = "composer[value='']";
/// Matches a recognized composer that holds text.
const HELD_COMPOSER: &str = "composer:not([value=''])";
/// Matches no screen: a value is not two values.
const NO_COMPOSER: &str = "composer[value='a'][value='b']";
const RECORDING_PRUNE_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// `$1`/`$2` name the daemon; the rest are the session directories cleat lists for it.
/// Cleat does not list a session that ended normally, but leaves an `ended` file in its
/// directory until the session is launched again. A recording marked under an older cleat,
/// which did list those, may be one.
///
/// Shim `cleat-numbered-daemons`: a daemon named with an `@` is one dead generation, whose
/// registered PID must still be dead.
const RECORDING_PRUNE_SCRIPT: &str = r#"pid=
case "$2" in *@*)
  pid=$(cat "$1/$2/daemon.pid" 2>/dev/null) || exit 0
  case "$pid" in *[!0-9]*|"") exit 0 ;; esac
esac
sessions="$1/$2/sessions/"
shift 2
if [ -z "$pid" ]; then
  for ended in "$sessions"*/ended; do
    [ ! -f "$ended" ] || set -- "$@" "${ended%/ended}"
  done
fi
for session in "$@"; do
  case "$session" in "$sessions"*) ;; *) continue ;; esac
  marker="$session/.flotilla-recovered"
  [ -f "$marker" ] && [ ! -L "$marker" ] || continue
  [ -n "$(find "$marker" -prune -mtime +6 -print)" ] || continue
  if [ -n "$pid" ]; then
    # Cleat and its runner share a PID namespace. PID reuse and EPERM both
    # conservatively retain the recording.
    if signal_error=$(kill -0 "$pid" 2>&1); then continue; fi
    case "$signal_error" in *[Pp]ermiss*|*permitted*) continue ;; esac
  fi
  rm -rf -- "$session"
done"#;
/// Each argument is a session directory cleat lists.
const RECORDING_RETAIN_SCRIPT: &str = r#"for session in "$@"; do
  if [ -f "$session/session.cast" ]; then touch "$session/.flotilla-recovered"; fi
done"#;

/// What flotilla reads of a session cleat lists. What it runs is left out: a crew's whole launch
/// script, all but a few hundred bytes of each entry.
#[derive(Debug, Deserialize)]
struct SessionInfo {
    id: String,
    cwd: Option<std::path::PathBuf>,
    status: SessionStatus,
    screen_activity: Option<ScreenActivityWire>,
    #[serde(default)]
    error: Option<String>,
    /// Where cleat keeps the session (cleat#4374's cleat change); absent from an older cleat.
    #[serde(default)]
    directory: Option<std::path::PathBuf>,
    /// Absent from a cleat that sets no draft aside.
    #[serde(default)]
    draft_set_aside: bool,
}

#[derive(Debug, Deserialize)]
struct DaemonInfo {
    name: String,
    runtime_root: String,
    alive: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
enum SessionStatus {
    Attached,
    Detached,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ScreenActivityWire {
    Active,
    Stable,
}

/// The shell a declared session's script runs in: `sh -c`, which reads no
/// profile. An absolute path, because the child's declared `PATH` is searched.
const DECLARED_SHELL: &str = "/bin/sh";

/// What a session runs. `Command` keeps cleat's normal terminal behaviour
/// (`$SHELL -lc`); `Declared` runs a script in [`DECLARED_SHELL`] with exactly
/// the session's environment, so no login profile rebuilds it (#4173).
#[derive(Clone, Copy)]
enum SessionProgram<'a> {
    Command(&'a str),
    Declared(&'a str),
}

pub struct CleatTerminalPool {
    runner: Arc<dyn CommandRunner>,
    binary: String,
    environment: ControlledTerminalEnvironment,
    endpoint_cache: tokio::sync::Mutex<Option<EndpointCache>>,
    last_recording_prune: tokio::sync::Mutex<Instant>,
    /// The harness whose recognizer each session is known to run. Forgotten once the session is no
    /// longer listed. A turn reads the screen by it, and inspects the session first
    /// ([`TerminalPool::abandoned_draft`]): one lost since is set again there.
    recognizers: std::sync::Mutex<HashMap<String, String>>,
}

struct EndpointCache {
    updated: Instant,
    /// Each session's physical daemon; `None` for a session more than one daemon reports.
    endpoints: HashMap<String, Option<CleatEndpoint>>,
}

impl CleatTerminalPool {
    pub fn new(runner: Arc<dyn CommandRunner>, binary: impl Into<String>, bag: &EnvironmentBag) -> Self {
        let environment = ControlledTerminalEnvironment::from_bag(bag);
        Self {
            runner: environment.runner(runner),
            binary: binary.into(),
            environment,
            endpoint_cache: tokio::sync::Mutex::new(None),
            last_recording_prune: tokio::sync::Mutex::new(Instant::now()),
            recognizers: Default::default(),
        }
    }

    /// The daemon hosting `session_id`, found by asking each generation.
    async fn hosting(&self, session_id: &str) -> Result<Option<CleatEndpoint>, String> {
        // Share one physical-daemon inventory across sessions reconciled in the
        // same burst. Expire it quickly so daemon turnover retracts stale facts. A session it does
        // not hold may have been launched since, so it is looked for afresh.
        let mut cache = self.endpoint_cache.lock().await;
        if let Some(snapshot) = cache.as_ref() {
            if let Some(endpoint) = snapshot.endpoints.get(session_id).filter(|_| snapshot.updated.elapsed() < ENDPOINT_CACHE_TTL) {
                return Ok(endpoint.clone());
            }
        }
        let output = run!(self.runner, &self.binary, &["daemons", "--json"], Path::new("/"))?;
        let daemons: Vec<DaemonInfo> = serde_json::from_str(&output).map_err(|error| format!("parse cleat daemon list: {error}"))?;
        let mut endpoints = HashMap::new();
        for daemon in daemons.into_iter().filter(|daemon| daemon.alive && Path::new(&daemon.runtime_root).is_absolute()) {
            let args = ["--runtime-root", daemon.runtime_root.as_str(), "--server", daemon.name.as_str(), "list", "--json"];
            let output = run!(self.runner, &self.binary, &args, Path::new("/"))?;
            let sessions = Self::parse_list_output(&output)?;
            for session in sessions {
                let name = session.id.clone();
                let endpoint = CleatEndpoint::new(daemon.runtime_root.as_str(), &daemon.name, session.id);
                // A duplicate session id is ambiguous even if more daemons
                // report it later in the inventory.
                endpoints.entry(name).and_modify(|existing| *existing = None).or_insert(Some(endpoint));
            }
        }
        let endpoint = endpoints.get(session_id).cloned().flatten();
        *cache = Some(EndpointCache { updated: Instant::now(), endpoints });
        Ok(endpoint)
    }

    /// One atomic guarded submission, keyed by `key` when given.
    async fn submit(&self, session_name: &str, text: &str, key: Option<&str>) -> Result<TerminalSubmission, String> {
        // Cleat owns paste encoding and Enter in the same daemon transaction.
        // End option parsing before either positional argument: raw crew text
        // can itself be an option spelling such as --help or a Markdown bullet.
        let mut args = vec!["send", "--submit", "--if", EMPTY_COMPOSER, "--controller-idle", "2s"];
        if let Some(key) = key {
            args.extend(["--key", key]);
        }
        args.extend(["--", session_name, text]);
        self.send(&args, key).await
    }

    /// One guarded `cleat send` with `args`, keyed by `key` when given.
    async fn send(&self, args: &[&str], key: Option<&str>) -> Result<TerminalSubmission, String> {
        let label = flotilla_provider_runtime::command_channel_label(&self.binary, args);
        // Inspect the raw process result. Runner/spawn errors must never be
        // mistaken for a daemon's explicit pre-write rejection, even if their
        // context happens to contain one of the refusal strings.
        let output = self.runner.run_output(&self.binary, args, Path::new("/"), &label).await?;
        if output.success() {
            // A repeated key writes nothing and answers `already <unix-ms>`.
            if let Some(at) = key.and(output.stdout.trim().strip_prefix("already ")) {
                let at_unix_ms = at.parse().map_err(|error| format!("cleat answered a repeated key with `{at}`: {error}"))?;
                return Ok(TerminalSubmission::AlreadySubmitted { at_unix_ms });
            }
            return Ok(TerminalSubmission::Submitted { keyed: key.is_some() });
        }
        let reason = output.stderr;
        match (output.exit_code, reason.trim().split_once(':').map(|(code, _)| code)) {
            (Some(1), Some("not-matched" | "role-absent" | "controller-active")) | (Some(2), Some("unsupported")) => {
                Ok(TerminalSubmission::Refused(reason))
            }
            _ => Err(reason),
        }
    }

    /// Waits for the session's screen to match `composer`.
    async fn composer_shows(&self, session: &str, composer: &str, within: Duration) -> Result<(), String> {
        let within = within.as_secs_f64().to_string();
        run!(self.runner, &self.binary, &["wait", session, "--select", composer, "--timeout", &within], Path::new("/")).map(drop)
    }

    /// Each daemon that may retain recordings of sessions no process has, with what cleat lists for
    /// it. A daemon has one directory whatever process serves it, so cleat lists such a session,
    /// with its error, while the daemon runs too.
    ///
    /// Shim `cleat-numbered-daemons`: an older cleat gives each process a directory of its own,
    /// `<name>@N`, and retains recordings only in dead ones. Listing a dead one starts nothing; a
    /// pre-generation (`@legacy`) daemon would be started, so it is left alone.
    async fn recording_daemons(runner: &dyn CommandRunner, binary: &str) -> Result<Vec<(DaemonInfo, Vec<SessionInfo>)>, String> {
        let output = runner.run(binary, &["daemons", "--json"], Path::new("/"), &ChannelLabel::Default).await?;
        let daemons: Vec<DaemonInfo> = serde_json::from_str(&output).map_err(|error| format!("parse cleat daemon list: {error}"))?;
        let mut retaining = Vec::new();
        for daemon in daemons.into_iter().filter(valid_recording_daemon) {
            let args = ["--runtime-root", daemon.runtime_root.as_str(), "--server", daemon.name.as_str(), "list", "--json"];
            let output = runner.run(binary, &args, Path::new("/"), &ChannelLabel::Default).await?;
            retaining.push((daemon, Self::parse_list_output(&output)?));
        }
        Ok(retaining)
    }

    async fn prune_retained_recordings_with(runner: &dyn CommandRunner, binary: &str) -> Result<(), String> {
        for (daemon, sessions) in Self::recording_daemons(runner, binary).await? {
            let directories = sessions.iter().filter_map(retained_directory).collect::<Vec<_>>();
            if directories.is_empty() && daemon.name.contains('@') {
                continue;
            }
            let mut args = vec!["-c", RECORDING_PRUNE_SCRIPT, "flotilla-prune-cleat-recordings", &daemon.runtime_root, &daemon.name];
            args.extend(directories);
            runner.run("sh", &args, Path::new("/"), &ChannelLabel::Default).await?;
        }
        Ok(())
    }

    #[cfg(test)]
    async fn prune_retained_recordings(&self) -> Result<(), String> {
        Self::prune_retained_recordings_with(self.runner.as_ref(), &self.binary).await
    }

    async fn prune_recordings_if_due(&self) {
        let mut last = self.last_recording_prune.lock().await;
        if last.elapsed() < RECORDING_PRUNE_INTERVAL {
            return;
        }
        *last = Instant::now();
        drop(last);
        let runner = Arc::clone(&self.runner);
        let binary = self.binary.clone();
        tokio::spawn(flotilla_provider_runtime::inherit(async move {
            if let Err(error) = Self::prune_retained_recordings_with(runner.as_ref(), &binary).await {
                tracing::warn!(%error, "prune retained cleat recordings failed");
            }
        }));
    }

    fn parse_list_output(json: &str) -> Result<Vec<SessionInfo>, String> {
        serde_json::from_str(json).map_err(|err| format!("parse session list: {err}"))
    }

    fn recognizers(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.recognizers.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The sessions cleat lists: one with an error has no process, and one it does not list its
    /// daemon does not have.
    async fn listed(&self) -> Result<SessionListing, String> {
        let output = run!(self.runner, &self.binary, &["list", "--json"], Path::new("/"))?;
        let mut listing = SessionListing { sessions: Vec::new(), ended: BTreeMap::new(), unlisted: TerminalSessionLiveness::Absent };
        for session in Self::parse_list_output(&output)? {
            if let Some(reason) = session.error {
                listing.ended.insert(session.id, TerminalSessionLiveness::Lost(reason));
                continue;
            }
            listing.sessions.push(TerminalSession {
                session_name: session.id,
                status: match session.status {
                    SessionStatus::Attached => flotilla_protocol::TerminalStatus::Running,
                    SessionStatus::Detached => flotilla_protocol::TerminalStatus::Disconnected,
                },
                working_directory: session.cwd.map(ExecutionEnvironmentPath::new),
                screen_activity: session.screen_activity.map(|activity| match activity {
                    ScreenActivityWire::Active => ScreenActivity::Active,
                    ScreenActivityWire::Stable => ScreenActivity::Stable,
                }),
                draft_set_aside: session.draft_set_aside,
            });
        }
        self.recognizers().retain(|session, _| listing.session(session).is_some());
        Ok(listing)
    }

    async fn ensure_session_at_size(
        &self,
        session_name: &str,
        program: SessionProgram<'_>,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
        tags: &[TerminalSessionTag],
        initial_size: Option<TerminalSize>,
    ) -> Result<(), String> {
        let existing = self.list_sessions().await?;
        if existing.iter().any(|session| session.session_name == session_name) {
            return Ok(());
        }

        let cwd = cwd.as_path().display().to_string();
        // A cleat older than the pin refuses these arguments, and its error is the launch's.
        let mut args = vec!["launch", "--env-clear", "--json", "--record", session_name, "--cwd", &cwd];
        let argv = match program {
            SessionProgram::Declared(script) => Some(script),
            SessionProgram::Command(command) => {
                args.extend(["--cmd", command]);
                None
            }
        };
        let encoded_size = initial_size.map(|size| size.to_string());
        if let Some(size) = &encoded_size {
            args.extend(["--size", size]);
        }
        let encoded_env =
            self.environment.session_environment(env_vars).iter().map(|(key, value)| format!("{key}={value}")).collect::<Vec<_>>();
        for variable in &encoded_env {
            args.extend(["--env", variable]);
        }
        if let Some(recognizer) = tags.iter().find(|tag| tag.key == "recognizer") {
            args.extend(["--recognizer", &recognizer.value]);
        }
        let encoded_tags =
            tags.iter().filter(|tag| tag.key != "recognizer").map(|tag| format!("{}={}", tag.key, tag.value)).collect::<Vec<_>>();
        for tag in &encoded_tags {
            args.push("--tag");
            args.push(tag);
        }
        if let Some(script) = argv {
            // Everything after `--` is the argv, verbatim: no shell parses it.
            args.extend(["--", DECLARED_SHELL, "-c", script]);
        }
        run!(self.runner, &self.binary, &args, Path::new("/"))?;
        Ok(())
    }
}

/// Whether the session inspected runs `harness`'s recognizer, without an error.
fn recognizes(inspection: &serde_json::Value, harness: &str) -> bool {
    inspection.pointer("/recognizer/id").and_then(|id| id.as_str()) == Some(harness)
        && inspection.pointer("/recognizer/error").is_none_or(|error| error.is_null())
}

/// Shim `cleat-draft-set-aside`: whether cleat refused `clear-composer --set-aside`, before writing
/// anything, because its program or the daemon that holds the session is too old to know it.
fn cannot_set_aside(refusal: &str) -> bool {
    refusal.contains("unexpected argument '--set-aside'") || refusal.contains("unknown variant `set_draft_aside`")
}

fn valid_recording_daemon(daemon: &DaemonInfo) -> bool {
    Path::new(&daemon.runtime_root).is_absolute()
        && !daemon.name.is_empty()
        && daemon.name != "."
        && daemon.name != ".."
        && !daemon.name.contains('/')
        && (!daemon.name.contains('@') || (!daemon.alive && !daemon.name.ends_with("@legacy")))
}

/// Whether `listed` is a recording of `session_id`. When cleat gathers a daemon's numbered
/// directories into one, it keeps older recordings of an id as `<id>.earlier-N`.
fn records_session(listed: &str, session_id: &str) -> bool {
    listed.strip_prefix(session_id).is_some_and(|rest| {
        rest.is_empty()
            || rest.strip_prefix(".earlier-").is_some_and(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

/// The directory of a session no process has, as cleat lists it.
fn retained_directory(session: &SessionInfo) -> Option<&str> {
    session.error.as_ref()?;
    session.directory.as_deref().filter(|directory| directory.is_absolute()).and_then(Path::to_str)
}

#[async_trait]
impl TerminalPool for CleatTerminalPool {
    async fn retain_recovered_recording(&self, session_id: &str) -> Result<(), String> {
        if session_id.is_empty() {
            return Err("invalid recovered cleat session id".to_string());
        }
        // The session may have more than one recording.
        for (_, sessions) in Self::recording_daemons(self.runner.as_ref(), &self.binary).await? {
            let directories = sessions
                .into_iter()
                .filter(|session| records_session(&session.id, session_id))
                .filter_map(|session| retained_directory(&session).map(str::to_owned))
                .collect::<Vec<_>>();
            if directories.is_empty() {
                continue;
            }
            let mut args = vec!["-c", RECORDING_RETAIN_SCRIPT, "flotilla-retain-cleat-recording"];
            args.extend(directories.iter().map(String::as_str));
            self.runner.run("sh", &args, Path::new("/"), &ChannelLabel::Default).await?;
        }
        Ok(())
    }
    async fn cleat_endpoint(&self, session_id: &str) -> Result<Option<CleatEndpoint>, String> {
        self.hosting(session_id).await
    }

    fn tracks_session_liveness(&self) -> bool {
        true
    }

    async fn list_sessions(&self) -> Result<Vec<TerminalSession>, String> {
        Ok(self.listing().await?.sessions)
    }

    async fn listing(&self) -> Result<SessionListing, String> {
        self.prune_recordings_if_due().await;
        self.listed().await
    }

    async fn ensure_session(
        &self,
        session_name: &str,
        command: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
        tags: &[TerminalSessionTag],
    ) -> Result<(), String> {
        self.ensure_session_at_size(session_name, SessionProgram::Command(command), cwd, env_vars, tags, None).await
    }

    async fn ensure_session_with_size(
        &self,
        session_name: &str,
        command: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
        tags: &[TerminalSessionTag],
        initial_size: Option<TerminalSize>,
    ) -> Result<(), String> {
        self.ensure_session_at_size(session_name, SessionProgram::Command(command), cwd, env_vars, tags, initial_size).await
    }

    async fn ensure_declared_session(
        &self,
        session_name: &str,
        script: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
        tags: &[TerminalSessionTag],
        initial_size: Option<TerminalSize>,
    ) -> Result<(), String> {
        self.ensure_session_at_size(session_name, SessionProgram::Declared(script), cwd, env_vars, tags, initial_size).await
    }

    async fn kill_session(&self, session_name: &str) -> Result<(), String> {
        run!(self.runner, &self.binary, &["kill", session_name], Path::new("/"))?;
        Ok(())
    }

    async fn ensure_recognizer(&self, session: &str, harness: &str) -> Result<(), String> {
        if self.recognizers().get(session).is_some_and(|known| known == harness) {
            return Ok(());
        }
        let raw = run!(self.runner, &self.binary, &["inspect", session, "--json"], Path::new("/"))?;
        let inspection: serde_json::Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
        if !recognizes(&inspection, harness) {
            run!(self.runner, &self.binary, &["recognizer", "set", session, harness], Path::new("/"))?;
        }
        self.recognizers().insert(session.to_owned(), harness.to_owned());
        Ok(())
    }

    async fn abandoned_draft(&self, session: &str) -> Result<Option<String>, String> {
        let raw = run!(self.runner, &self.binary, &["inspect", session, "--json"], Path::new("/"))?;
        let inspection: serde_json::Value = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
        let known = self.recognizers().get(session).cloned();
        if let Some(harness) = known.filter(|harness| !recognizes(&inspection, harness)) {
            run!(self.runner, &self.binary, &["recognizer", "set", session, &harness], Path::new("/"))?;
        }
        // No controller history also means quiet. Cleat rechecks this predicate
        // together with the exact draft when clearing, closing this read/write race.
        if inspection["last_controller_input_at"].as_i64().is_some_and(|at| {
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64 - at < 120_000
        }) {
            return Ok(None);
        }
        Ok(inspection
            .pointer("/recognizer/observation/roles")
            .and_then(|roles| roles.as_array())
            .and_then(|roles| roles.iter().find(|role| role["role"] == "composer"))
            .and_then(|role| role["value"].as_str())
            .filter(|draft| !draft.is_empty())
            .map(str::to_owned))
    }

    async fn clear_draft(&self, session: &str, draft: &str) -> Result<DraftClear, String> {
        // Bind the value to its option so a draft such as --help stays text.
        let draft = format!("--draft={draft}");
        let args = ["clear-composer", session, &draft, "--controller-idle", "2m", "--set-aside"];
        let clear = async |args: &[&str]| {
            let label = flotilla_provider_runtime::command_channel_label(&self.binary, args);
            self.runner.run_output(&self.binary, args, Path::new("/"), &label).await
        };
        let mut output = clear(&args).await?;
        let mut cleared = DraftClear::SetAside;
        if output.exit_code == Some(2) && cannot_set_aside(&output.stderr) {
            output = clear(&args[..args.len() - 1]).await?;
            cleared = DraftClear::Cleared;
        }
        if output.success() {
            // The clear's keys are written, not yet drawn: until the application redraws, the
            // composer still reads as the draft and refuses the turn (#5167). One that stays
            // undrawn is cleared all the same, and the turn's own guard refuses it.
            if let Err(error) = self.composer_shows(session, EMPTY_COMPOSER, Duration::from_secs(5)).await {
                tracing::warn!(%session, %error, "a cleared composer was not seen empty");
            }
            return Ok(cleared);
        }
        match (output.exit_code, output.stderr.trim().split_once(':').map(|(code, _)| code)) {
            (Some(1), Some("not-matched" | "role-absent" | "controller-active")) | (Some(2), Some("unsupported")) => {
                Ok(DraftClear::Changed)
            }
            _ => Err(output.stderr),
        }
    }

    async fn restore_drafts(&self, session: &str, settle: Duration) -> Result<(), String> {
        if !settle.is_zero() {
            self.composer_shows(session, EMPTY_COMPOSER, settle).await?;
        }
        run!(self.runner, &self.binary, &["restore-composer", session, "--controller-idle", "2s"], Path::new("/"))?;
        // Until the paste is drawn the composer still reads empty, and a turn would be submitted with it.
        if let Err(error) = self.composer_shows(session, HELD_COMPOSER, Duration::from_secs(1)).await {
            tracing::debug!(%session, %error, "drafts typed back were not seen in the composer");
        }
        Ok(())
    }

    async fn capture_screen(&self, session_name: &str) -> Result<Option<String>, String> {
        run!(self.runner, &self.binary, &["capture", session_name], Path::new("/")).map(Some)
    }

    async fn deliver(&self, session_name: &str, text: &str) -> Result<(), String> {
        match self.submit(session_name, text, None).await? {
            TerminalSubmission::Submitted { .. } | TerminalSubmission::AlreadySubmitted { .. } => Ok(()),
            TerminalSubmission::Refused(reason) => Err(reason),
        }
    }

    async fn guarded_deliver(&self, session_name: &str, text: &str, key: &str) -> Result<TerminalSubmission, String> {
        // Always keyed: a cleat that cannot record the key refuses the send rather than
        // risk duplicating the turn on a retype.
        self.submit(session_name, text, Some(key)).await
    }

    async fn accepted(&self, session_name: &str, key: &str) -> Result<Option<u64>, String> {
        // Cleat looks a key up before every guard, so a send whose guard no screen meets only asks.
        let args = ["send", "--paste", "--if", NO_COMPOSER, "--key", key, "--", session_name, ""];
        match self.send(&args, Some(key)).await? {
            TerminalSubmission::AlreadySubmitted { at_unix_ms } => Ok(Some(at_unix_ms)),
            TerminalSubmission::Refused(_) => Ok(None),
            TerminalSubmission::Submitted { .. } => Err("cleat accepted a send that no screen allows".into()),
        }
    }

    async fn operator_deliver(&self, session_name: &str, text: &str) -> Result<(), String> {
        run!(self.runner, &self.binary, &["send", "--submit", "--", session_name, text], Path::new("/"))?;
        Ok(())
    }

    async fn type_without_submit(&self, session_name: &str, text: &str) -> Result<(), String> {
        // Cleat paste-encodes the text and sends no Enter; the controller fence keeps it off a
        // person's input.
        run!(self.runner, &self.binary, &["send", "--paste", "--controller-idle", "2s", "--", session_name, text], Path::new("/"))?;
        Ok(())
    }
}

pub mod turnover;

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::Arc};

    use super::*;
    use flotilla_paths::path_context::ExecutionEnvironmentPath;
    use flotilla_provider_runtime::CommandRunner;
    use flotilla_replay_testkit::testing::MockRunner;

    fn test_pool(runner: Arc<dyn CommandRunner>, binary: &str) -> CleatTerminalPool {
        CleatTerminalPool::new(runner, binary, &EnvironmentBag::new())
    }

    // Check the controlled client envelope, then inspect the logical Cleat
    // operation. The baseline PATH is tested at the environment seam.
    fn logical_calls(runner: &MockRunner) -> Vec<(String, Vec<String>)> {
        runner
            .calls()
            .into_iter()
            .map(|(cmd, args)| {
                assert_eq!(cmd, "/usr/bin/env");
                assert_eq!(&args[..2], &["-i", "PATH=/usr/local/bin:/usr/bin:/bin"]);
                let binary = args[2].clone();
                let mut logical = Vec::new();
                let mut rest = args[3..].iter();
                while let Some(arg) = rest.next() {
                    if arg == "--env" {
                        let value = rest.next().expect("env value");
                        if value == "PATH=/usr/local/bin:/usr/bin:/bin" {
                            continue;
                        }
                        logical.extend([arg.clone(), value.clone()]);
                    } else {
                        logical.push(arg.clone());
                    }
                }
                (binary, logical)
            })
            .collect()
    }

    const DEAD_AND_LIVE_GENERATIONS: &str = r#"[
        {"name":"work@2","runtime_root":"/state/cleat","alive":false},
        {"name":"work@3","runtime_root":"/state/cleat","alive":true},
        {"name":"work@legacy","runtime_root":"/state/cleat","alive":false}
    ]"#;

    /// What cleat lists for a dead generation: each retained session with its error and directory.
    const RETAINED_IN_WORK_2: &str = r#"[
        {"id":"crew#1","status":"Detached","error":"daemon generation is dead; session is recreatable","directory":"/state/cleat/work@2/sessions/~crew%231"},
        {"id":"work.2352","status":"Detached","error":"daemon generation is dead; session is recreatable","directory":"/state/cleat/work@2/sessions/work.2352"}
    ]"#;

    // Only a dead generation's sessions are pruned, by the directories cleat lists for them. A
    // pre-generation daemon is not listed, since listing it would start it.
    #[tokio::test]
    async fn recording_prune_targets_only_the_directories_a_dead_generation_lists() {
        let runner =
            Arc::new(MockRunner::new(vec![Ok(DEAD_AND_LIVE_GENERATIONS.into()), Ok(RETAINED_IN_WORK_2.into()), Ok(String::new())]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");
        pool.prune_retained_recordings().await.expect("prune retained recordings");
        let calls = logical_calls(&runner);
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert_eq!(calls[0].1, ["daemons", "--json"]);
        assert_eq!(calls[1].1, ["--runtime-root", "/state/cleat", "--server", "work@2", "list", "--json"]);
        assert_eq!(calls[2].0, "sh");
        assert_eq!(
            calls[2].1[3..],
            ["/state/cleat", "work@2", "/state/cleat/work@2/sessions/~crew%231", "/state/cleat/work@2/sessions/work.2352"]
        );
    }

    // A recovered session's recordings are kept by the directory cleat lists under its name, in
    // every dead generation.
    #[tokio::test]
    async fn retain_marks_the_directory_a_dead_generation_lists_under_the_session_name() {
        let runner =
            Arc::new(MockRunner::new(vec![Ok(DEAD_AND_LIVE_GENERATIONS.into()), Ok(RETAINED_IN_WORK_2.into()), Ok(String::new())]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");
        pool.retain_recovered_recording("crew#1").await.expect("retain");
        let calls = logical_calls(&runner);
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert_eq!(calls[2].0, "sh");
        assert_eq!(calls[2].1[3..], ["/state/cleat/work@2/sessions/~crew%231"]);
    }

    const ONE_ROOT_DAEMON: &str = r#"[{"name":"default","runtime_root":"/state/cleat","alive":true}]"#;

    /// What cleat lists for a running daemon: a hosted session, then recordings no process has.
    const LISTED_BY_DEFAULT: &str = r#"[
        {"id":"crew","status":"Detached","directory":"/state/cleat/default/sessions/crew"},
        {"id":"lost","status":"Detached","error":"the process that hosted it is gone; session is recreatable","directory":"/state/cleat/default/sessions/lost"},
        {"id":"lost.earlier-1","status":"Detached","error":"the process that hosted it is gone; session is recreatable","directory":"/state/cleat/default/sessions/lost.earlier-1"},
        {"id":"lost.earlier-x","status":"Detached","error":"the process that hosted it is gone; session is recreatable","directory":"/state/cleat/default/sessions/lost.earlier-x"}
    ]"#;

    // A daemon keeps one directory across updates, so the recordings of sessions that no process
    // has are pruned while it runs; a hosted session is never a candidate.
    #[tokio::test]
    async fn recording_prune_targets_lost_sessions_of_a_running_daemon() {
        let runner = Arc::new(MockRunner::new(vec![Ok(ONE_ROOT_DAEMON.into()), Ok(LISTED_BY_DEFAULT.into()), Ok(String::new())]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");
        pool.prune_retained_recordings().await.expect("prune retained recordings");
        let calls = logical_calls(&runner);
        assert_eq!(calls[1].1, ["--runtime-root", "/state/cleat", "--server", "default", "list", "--json"]);
        let sessions = ["lost", "lost.earlier-1", "lost.earlier-x"].map(|id| format!("/state/cleat/default/sessions/{id}"));
        assert_eq!(calls[2].1[3..5], ["/state/cleat", "default"]);
        assert_eq!(calls[2].1[5..], sessions);
    }

    #[tokio::test]
    async fn retain_marks_every_recording_of_a_session_a_running_daemon_lost() {
        let runner = Arc::new(MockRunner::new(vec![Ok(ONE_ROOT_DAEMON.into()), Ok(LISTED_BY_DEFAULT.into()), Ok(String::new())]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");
        pool.retain_recovered_recording("lost").await.expect("retain");
        let calls = logical_calls(&runner);
        assert_eq!(calls[2].1[3..], ["/state/cleat/default/sessions/lost", "/state/cleat/default/sessions/lost.earlier-1"]);
    }

    #[test]
    fn expired_recovered_recordings_of_a_running_daemon_are_removed() {
        let temp = tempfile::tempdir().expect("tempdir");
        let daemon = temp.path().join("default");
        let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        // Cleat lists neither of the last two: one ended normally, the other runs again.
        for id in ["expired", "unmarked", "recent", "~ended%231", "running"] {
            let session = daemon.join("sessions").join(id);
            std::fs::create_dir_all(&session).expect("session directory");
            if id == "~ended%231" {
                std::fs::write(session.join("ended"), "").expect("cleat's note");
            }
            std::fs::write(session.join("session.cast"), "recovery evidence").expect("recording");
            if id != "unmarked" {
                let marker = std::fs::File::create(session.join(".flotilla-recovered")).expect("retention marker");
                if id != "recent" {
                    marker.set_modified(old).expect("age marker");
                }
            }
        }
        std::fs::write(daemon.join("daemon.pid"), std::process::id().to_string()).expect("live pid");
        let output = std::process::Command::new("sh")
            .args(["-c", RECORDING_PRUNE_SCRIPT, "flotilla-prune-cleat-recordings"])
            .arg(temp.path())
            .arg("default")
            .args(["expired", "unmarked", "recent"].map(|id| daemon.join("sessions").join(id)))
            .output()
            .expect("run prune script");
        assert!(output.status.success());
        assert!(!daemon.join("sessions/expired").exists());
        assert!(!daemon.join("sessions/~ended%231").exists());
        assert!(daemon.join("sessions/running/session.cast").exists());
        assert!(daemon.join("sessions/unmarked/session.cast").exists());
        assert!(daemon.join("sessions/recent/session.cast").exists());
    }

    #[test]
    fn expired_recovered_recordings_are_removed_only_after_the_daemon_pid_is_dead() {
        let temp = tempfile::tempdir().expect("tempdir");
        let daemon = temp.path().join("work@2");
        for id in ["expired", "live", "recent"] {
            let session = daemon.join("sessions").join(id);
            std::fs::create_dir_all(&session).expect("session directory");
            std::fs::write(session.join("session.cast"), "recovery evidence").expect("recording");
            std::fs::write(session.join(".flotilla-recovered"), "").expect("retention marker");
        }
        let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        for id in ["expired", "live"] {
            std::fs::File::open(daemon.join("sessions").join(id).join(".flotilla-recovered"))
                .expect("open marker")
                .set_modified(old)
                .expect("age marker");
        }
        // A listed directory outside the generation's sessions is never removed.
        let outside = temp.path().join("elsewhere");
        std::fs::create_dir_all(&outside).expect("outside directory");
        std::fs::write(outside.join(".flotilla-recovered"), "").expect("outside marker");
        std::fs::File::open(outside.join(".flotilla-recovered")).expect("open marker").set_modified(old).expect("age marker");
        std::fs::write(daemon.join("daemon.pid"), std::process::id().to_string()).expect("live pid");
        let run = || {
            std::process::Command::new("sh")
                .arg("-c")
                .arg(RECORDING_PRUNE_SCRIPT)
                .arg("flotilla-prune-cleat-recordings")
                .arg(temp.path())
                .arg("work@2")
                .args(["expired", "live", "recent"].map(|id| daemon.join("sessions").join(id)))
                .arg(&outside)
                .output()
                .expect("run prune script")
        };
        assert!(run().status.success());
        assert!(daemon.join("sessions/live/session.cast").exists(), "live daemon recording is retained");
        std::fs::write(daemon.join("daemon.pid"), "999999999").expect("dead pid");
        assert!(run().status.success());
        assert!(!daemon.join("sessions/expired").exists(), "expired recovered recording is removed");
        assert!(daemon.join("sessions/recent/session.cast").exists(), "recent recording is retained");
        assert!(outside.exists(), "a directory outside the generation's sessions is never removed");
    }

    #[tokio::test]
    async fn the_endpoint_names_the_daemon_and_not_the_generation_that_holds_the_session() {
        let inventory = r#"[
            {"name":"work@2","runtime_root":"/state/cleat","alive":true},
            {"name":"work@3","runtime_root":"/state/cleat","alive":true}
        ]"#;
        let runner = Arc::new(MockRunner::new(vec![
            Ok(inventory.into()),
            Ok("[]".into()),
            Ok(r#"[{"id":"session-42","cwd":null,"cmd":null,"status":"Detached"}]"#.into()),
        ]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");
        let endpoint = pool.cleat_endpoint("session-42").await.expect("endpoint").expect("a daemon holds it");
        assert_eq!(endpoint.runtime_root, "/state/cleat");
        assert_eq!(endpoint.daemon, "work");
        assert_eq!(endpoint.session, "session-42");
        assert_eq!(logical_calls(&runner)[2].1, vec!["--runtime-root", "/state/cleat", "--server", "work@3", "list", "--json"]);
    }

    #[tokio::test]
    async fn direct_endpoint_shares_inventory_across_sessions() {
        let runner = Arc::new(MockRunner::new(vec![
            Ok(r#"[{"name":"work@3","runtime_root":"/state/cleat","alive":true}]"#.into()),
            Ok(r#"[{"id":"first","cwd":null,"cmd":null,"status":"Detached"},{"id":"second","cwd":null,"cmd":null,"status":"Detached"}]"#
                .into()),
        ]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");

        assert_eq!(pool.cleat_endpoint("first").await.expect("first").expect("endpoint").session, "first");
        assert_eq!(pool.cleat_endpoint("second").await.expect("second").expect("endpoint").session, "second");
        assert_eq!(logical_calls(&runner).len(), 2);
    }

    // A session launched while the inventory is shared, as a tool right after its crew's agent, is
    // looked for afresh: its launch records its endpoint once, and cannot be opened without one.
    #[tokio::test]
    async fn a_session_launched_after_the_inventory_was_read_has_its_endpoint() {
        let daemons = r#"[{"name":"work","runtime_root":"/state/cleat","alive":true}]"#;
        let agent = r#"{"id":"agent","cwd":null,"cmd":null,"status":"Detached"}"#;
        let tool = r#"{"id":"tool","cwd":null,"cmd":null,"status":"Detached"}"#;
        let runner =
            MockRunner::new(vec![Ok(daemons.into()), Ok(format!("[{agent}]")), Ok(daemons.into()), Ok(format!("[{agent},{tool}]"))]);
        let pool = test_pool(Arc::new(runner), "cleat");

        assert_eq!(pool.cleat_endpoint("agent").await.expect("agent").expect("endpoint").session, "agent");
        assert_eq!(pool.cleat_endpoint("tool").await.expect("tool").expect("endpoint").session, "tool");
    }

    #[tokio::test]
    async fn list_sessions_parses_json() {
        let json = r#"[
            {"id":"sess-1","cwd":"/repo","cmd":"bash","status":"Attached","screen_activity":"active"},
            {"id":"sess-2","cwd":"/other","cmd":null,"status":"Detached","screen_activity":"stable"}
        ]"#;
        let pool = test_pool(Arc::new(MockRunner::new(vec![Ok(json.into())])), "cleat");

        let sessions = pool.list_sessions().await.expect("list sessions");

        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].session_name, "sess-1");
        assert_eq!(sessions[0].status, flotilla_protocol::TerminalStatus::Running);
        assert_eq!(sessions[0].working_directory.as_ref().map(|p| p.as_path()), Some(Path::new("/repo")));
        assert_eq!(sessions[0].screen_activity, Some(ScreenActivity::Active));
        assert_eq!(sessions[1].session_name, "sess-2");
        assert_eq!(sessions[1].status, flotilla_protocol::TerminalStatus::Disconnected);
        assert_eq!(sessions[1].working_directory.as_ref().map(|p| p.as_path()), Some(Path::new("/other")));
        assert_eq!(sessions[1].screen_activity, Some(ScreenActivity::Stable));
    }

    // One listing tells the sessions that run from those cleat holds without a process and those
    // it does not hold, for every session asked about.
    #[tokio::test]
    async fn one_listing_gives_every_sessions_liveness() {
        let json = r#"[
            {"id":"runs","cwd":"/repo","cmd":null,"argv":["/bin/sh","-c","exec claude"],"status":"Detached"},
            {"id":"lost","cwd":"/repo","cmd":null,"status":"Detached","error":"daemon exited"}
        ]"#;
        let runner = Arc::new(MockRunner::new(vec![Ok(json.into())]));
        let listing = test_pool(runner.clone(), "cleat").listing().await.expect("listing");
        assert_eq!(listing.liveness("runs"), TerminalSessionLiveness::Running);
        assert_eq!(listing.liveness("lost"), TerminalSessionLiveness::Lost("daemon exited".into()));
        assert_eq!(listing.liveness("gone"), TerminalSessionLiveness::Absent);
        assert_eq!(logical_calls(&runner).len(), 1);
    }

    #[tokio::test]
    async fn dead_daemon_generation_is_not_a_live_session() {
        let json = r#"[{"id":"sess-1","cwd":"/repo","cmd":"codex","status":"Detached","error":"daemon generation is dead; session is recreatable"}]"#;
        let pool = test_pool(Arc::new(MockRunner::new(vec![Ok(json.into()), Ok(json.into())])), "cleat");

        assert_eq!(
            pool.session_liveness("sess-1").await.expect("liveness"),
            super::TerminalSessionLiveness::Lost("daemon generation is dead; session is recreatable".into())
        );
        assert!(pool.list_sessions().await.expect("list sessions").is_empty());
    }

    #[tokio::test]
    async fn capture_screen_reads_the_rendered_terminal() {
        let runner = Arc::new(MockRunner::new(vec![Ok("Do you trust the contents of this directory?\n".into())]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");

        assert_eq!(
            pool.capture_screen("terminal-demo-work-coder").await.expect("capture screen").as_deref(),
            Some("Do you trust the contents of this directory?\n")
        );
        assert_eq!(logical_calls(&runner)[0], ("cleat".to_string(), vec!["capture".to_string(), "terminal-demo-work-coder".to_string()]));
    }

    #[tokio::test]
    async fn ensure_launches_recorded_session() {
        let create_json = r#"{"id":"my-session","cwd":"/repo","cmd":"bash","status":"Detached"}"#;
        let runner = Arc::new(MockRunner::new(vec![
            Ok("[]".into()),        // list_sessions: empty (session doesn't exist)
            Ok(create_json.into()), // launch response
        ]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");

        pool.ensure_session("my-session", "bash", &ExecutionEnvironmentPath::new("/repo"), &vec![], &[]).await.expect("ensure session");

        let calls = logical_calls(&runner);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].0, "cleat");
        assert_eq!(
            calls[1].1,
            vec!["launch", "--env-clear", "--json", "--record", "my-session", "--cwd", "/repo", "--cmd", "bash", "--env", "LANG=C.UTF-8"]
        );
    }

    // A listing that fails is not an empty pool: ensure reports it and launches nothing.
    #[tokio::test]
    async fn ensure_reports_a_failed_listing_and_launches_nothing() {
        let runner = Arc::new(MockRunner::new(vec![Err("cleat daemon unreachable".into())]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");

        let error = pool
            .ensure_session("my-session", "bash", &ExecutionEnvironmentPath::new("/repo"), &vec![], &[])
            .await
            .expect_err("the listing failed");

        assert!(error.contains("cleat daemon unreachable"), "{error}");
        assert_eq!(logical_calls(&runner).len(), 1, "no launch follows a failed listing");
    }

    // A cleat that does not take a launch argument refuses the launch, and its error is the result.
    #[tokio::test]
    async fn a_launch_cleat_refuses_reports_its_argument_error() {
        let runner = Arc::new(MockRunner::new(vec![Ok("[]".into()), Err("error: unexpected argument '--env-clear' found".into())]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");

        let error = pool
            .ensure_session("my-session", "bash", &ExecutionEnvironmentPath::new("/repo"), &vec![], &[])
            .await
            .expect_err("cleat refused the launch");

        assert!(error.contains("unexpected argument '--env-clear'"), "{error}");
        assert_eq!(logical_calls(&runner).len(), 2, "the launch itself runs, with no probe before it");
    }

    // #4173: a declared session runs its script in `sh -c` after `--`, so no
    // login shell or profile runs between the declared environment and it.
    #[tokio::test]
    async fn declared_session_runs_its_script_without_a_login_shell() {
        let runner = Arc::new(MockRunner::new(vec![
            Ok("[]".into()),
            Ok("{}".into()),
            Ok(r#"[{"id":"crew","cwd":"/repo","cmd":null,"argv":["/bin/sh","-c","exec claude --flag 'two words'"],"status":"Detached"}]"#
                .into()),
        ]));
        let pool = CleatTerminalPool::new(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat", &EnvironmentBag::new());
        let env = vec![("PATH".to_string(), "/opt/flotilla/bin:/usr/bin:/bin".to_string())];

        pool.ensure_declared_session(
            "crew",
            "exec claude --flag 'two words'",
            &ExecutionEnvironmentPath::new("/repo"),
            &env,
            &[],
            Some(TerminalSize::new(200, 50)),
        )
        .await
        .expect("declared session");

        assert_eq!(
            logical_calls(&runner)[1].1,
            vec![
                "launch",
                "--env-clear",
                "--json",
                "--record",
                "crew",
                "--cwd",
                "/repo",
                "--size",
                "200x50",
                "--env",
                "LANG=C.UTF-8",
                "--env",
                "PATH=/opt/flotilla/bin:/usr/bin:/bin",
                "--",
                "/bin/sh",
                "-c",
                "exec claude --flag 'two words'",
            ]
        );
    }

    // #4173: a caller's declared locale wins over the default, once on the argv.
    #[tokio::test]
    async fn declared_locale_replaces_the_default_on_the_launch() {
        for (name, value, expected) in
            [("LANG", "de_DE.UTF-8", vec!["LANG=de_DE.UTF-8"]), ("LC_ALL", "C", vec!["LANG=C.UTF-8", "LC_ALL=C"])]
        {
            let runner = Arc::new(MockRunner::new(vec![Ok("[]".into()), Ok("{}".into())]));
            let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");
            let env = vec![(name.to_string(), value.to_string())];
            pool.ensure_declared_session("crew", "true", &ExecutionEnvironmentPath::new("/"), &env, &[], None).await.expect("launch");
            let launch = logical_calls(&runner)[1].1.clone();
            let locale = launch
                .windows(2)
                .filter(|pair| pair[0] == "--env" && (pair[1].starts_with("LANG=") || pair[1].starts_with("LC_ALL=")))
                .map(|pair| pair[1].clone())
                .collect::<Vec<_>>();
            assert_eq!(locale, expected, "{name}");
        }
    }

    #[tokio::test]
    async fn ensure_launches_session_with_requested_initial_size() {
        let runner = Arc::new(MockRunner::new(vec![Ok("[]".into()), Ok("{}".into())]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");

        pool.ensure_session_with_size(
            "my-session",
            "bash",
            &ExecutionEnvironmentPath::new("/repo"),
            &vec![],
            &[],
            Some(TerminalSize::new(200, 50)),
        )
        .await
        .expect("ensure sized session");

        assert_eq!(
            logical_calls(&runner)[1].1,
            vec![
                "launch",
                "--env-clear",
                "--json",
                "--record",
                "my-session",
                "--cwd",
                "/repo",
                "--cmd",
                "bash",
                "--size",
                "200x50",
                "--env",
                "LANG=C.UTF-8",
            ]
        );
    }

    #[tokio::test]
    async fn ensure_session_passes_env_vars_to_launch() {
        let create_json = r#"{"id":"my-session","cwd":"/repo","cmd":"claude","status":"Detached"}"#;
        let runner = Arc::new(MockRunner::new(vec![
            Ok("[]".into()),        // list_sessions: empty
            Ok(create_json.into()), // launch response
        ]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");
        let env = vec![
            ("FOO".to_string(), "bar baz".to_string()),
            ("FLOTILLA_CREW_ID".to_string(), "crew-123".to_string()),
            ("GITHUB_TOKEN_FILE".to_string(), "/run/credentials/github-app/token".to_string()),
            ("GIT_CONFIG_GLOBAL".to_string(), "/run/credentials/gitconfig".to_string()),
        ];

        pool.ensure_session("my-session", "claude", &ExecutionEnvironmentPath::new("/repo"), &env, &[]).await.expect("ensure session");

        let calls = logical_calls(&runner);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].0, "cleat");
        let cmd_idx = calls[1].1.iter().position(|a| a == "--cmd").expect("--cmd present");
        assert_eq!(calls[1].1[cmd_idx + 1], "claude");
        assert!(calls[1].1.windows(2).any(|args| args == ["--env", "FOO=bar baz"]));
        assert!(calls[1].1.windows(2).any(|args| args == ["--env", "FLOTILLA_CREW_ID=crew-123"]));
        assert!(calls[1].1.windows(2).any(|args| args == ["--env", "GITHUB_TOKEN_FILE=/run/credentials/github-app/token"]));
        assert!(calls[1].1.windows(2).any(|args| args == ["--env", "GIT_CONFIG_GLOBAL=/run/credentials/gitconfig"]));
    }

    #[tokio::test]
    async fn ensure_session_tags_convoy_and_vessel() {
        let runner = Arc::new(MockRunner::new(vec![Ok("[]".into()), Ok("{}".into())]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");

        pool.ensure_session(
            "terminal-demo-coder",
            "codex",
            &ExecutionEnvironmentPath::new("/repo"),
            &vec![],
            &[TerminalSessionTag::new("convoy", "demo"), TerminalSessionTag::new("vessel", "demo-work")],
        )
        .await
        .expect("ensure tagged session");

        assert_eq!(
            logical_calls(&runner)[1].1,
            vec![
                "launch",
                "--env-clear",
                "--json",
                "--record",
                "terminal-demo-coder",
                "--cwd",
                "/repo",
                "--cmd",
                "codex",
                "--env",
                "LANG=C.UTF-8",
                "--tag",
                "convoy=demo",
                "--tag",
                "vessel=demo-work",
            ]
        );
    }

    #[tokio::test]
    async fn ensure_sized_session_preserves_existing_live_session() {
        let list_json = r#"[{"id":"my-session","cwd":"/repo","cmd":"claude","status":"Detached"}]"#;
        let runner = Arc::new(MockRunner::new(vec![
            Ok(list_json.into()), // list_sessions: session exists
        ]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");
        let env = vec![("FOO".to_string(), "bar".to_string())];

        pool.ensure_session_with_size(
            "my-session",
            "claude",
            &ExecutionEnvironmentPath::new("/repo"),
            &env,
            &[],
            Some(TerminalSize::new(200, 50)),
        )
        .await
        .expect("ensure session");

        let calls = logical_calls(&runner);
        assert_eq!(calls.len(), 1, "should only call list, not launch: {calls:?}");
        assert!(calls[0].1.contains(&"list".to_string()), "should be a list call: {:?}", calls[0].1);
    }

    #[tokio::test]
    async fn kill_calls_cli() {
        let runner = Arc::new(MockRunner::new(vec![Ok(String::new())]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");

        pool.kill_session("my-session").await.expect("kill session");

        let calls = logical_calls(&runner);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "cleat");
        assert_eq!(calls[0].1, vec!["kill", "my-session"]);
    }

    // Glue: raw text, including leading CLI option spellings, is always a
    // positional payload in one atomic call; cleat owns paste encoding and Enter.
    #[tokio::test(start_paused = true)]
    async fn delivery_uses_one_atomic_guarded_call_per_message() {
        let texts = ["Please review commit abc123", "handoff from coder@work\n\nPlease review", "", "--help", "- bullet", "--foo"];
        let runner = Arc::new(MockRunner::new(texts.iter().map(|_| Ok(String::new())).collect()));
        let pool = test_pool(runner.clone(), "cleat");
        for text in texts {
            let started = tokio::time::Instant::now();
            pool.deliver("reviewer-session", text).await.expect("submit");
            assert_eq!(started.elapsed(), Duration::ZERO);
        }
        let calls = logical_calls(&runner);
        assert_eq!(calls.len(), texts.len());
        for (call, text) in calls.iter().zip(texts) {
            assert_eq!(call.0, "cleat");
            assert_eq!(
                call.1,
                vec!["send", "--submit", "--if", "composer[value='']", "--controller-idle", "2s", "--", "reviewer-session", text]
            );
        }
    }

    const GUARDED_SEND: [&str; 6] = ["send", "--submit", "--if", "composer[value='']", "--controller-idle", "2s"];

    // Behaviour (cleat#411): every turn carries its key, with no probe of the client or the
    // daemon first; a repeat of the key writes nothing and comes back with when cleat first
    // accepted it.
    #[tokio::test]
    async fn a_turn_carries_its_key_and_a_repeat_reports_the_first_acceptance() {
        let runner = Arc::new(MockRunner::new(vec![Ok(String::new()), Ok("already 1763371622123\n".into())]));
        let pool = test_pool(runner.clone(), "cleat");
        assert_eq!(pool.guarded_deliver("agent", "turn", "turn-k").await, Ok(TerminalSubmission::Submitted { keyed: true }));
        assert_eq!(
            pool.guarded_deliver("agent", "turn", "turn-k").await,
            Ok(TerminalSubmission::AlreadySubmitted { at_unix_ms: 1763371622123 })
        );
        let calls = logical_calls(&runner);
        let keyed = [&GUARDED_SEND[..], &["--key", "turn-k", "--", "agent", "turn"]].concat();
        assert_eq!(calls.iter().map(|call| call.1.clone()).collect::<Vec<_>>(), vec![keyed.clone(), keyed]);
    }

    // Behaviour: asking whether a key was accepted sends no text, under a guard no screen meets.
    #[tokio::test]
    async fn a_key_is_looked_up_without_writing() {
        use flotilla_provider_runtime::CommandOutput;
        let refused = |stderr: &str, code| CommandOutput { stdout: String::new(), stderr: stderr.into(), exit_code: Some(code) };
        let runner = Arc::new(MockRunner::with_outputs(vec![
            Ok(CommandOutput { stdout: "already 1763371622123\n".into(), stderr: String::new(), exit_code: Some(0) }),
            Ok(refused("not-matched: composer did not match", 1)),
            Ok(refused("unsupported: no recognizer", 2)),
            Ok(refused("connection lost", 2)),
        ]));
        let pool = test_pool(runner.clone(), "cleat");
        assert_eq!(pool.accepted("agent", "turn-k").await, Ok(Some(1_763_371_622_123)));
        assert_eq!(pool.accepted("agent", "turn-k").await, Ok(None));
        assert_eq!(pool.accepted("agent", "turn-k").await, Ok(None));
        assert_eq!(pool.accepted("agent", "turn-k").await, Err("connection lost".into()));
        let asked = ["send", "--paste", "--if", "composer[value='a'][value='b']", "--key", "turn-k", "--", "agent", ""];
        assert!(logical_calls(&runner).iter().all(|call| call.1 == asked));
    }

    // Behaviour: a cleat that cannot record the key refuses the send, and the turn fails with
    // its reason rather than going out unkeyed.
    #[tokio::test]
    async fn a_cleat_that_cannot_record_the_key_refuses_with_its_reason() {
        let runner = Arc::new(MockRunner::new(vec![Err("error: unexpected argument '--key' found".into())]));
        let pool = test_pool(runner.clone(), "cleat");
        let error = pool.guarded_deliver("agent", "turn", "turn-k").await.expect_err("unkeyed send is refused");
        assert!(error.contains("unexpected argument '--key'"), "{error}");
        assert_eq!(logical_calls(&runner).len(), 1);
    }

    // Glue: an explicit operator attempt uses one atomic send into the same
    // child, without controller guards, clearing the composer or restarting it.
    #[tokio::test]
    async fn operator_delivery_uses_one_unguarded_atomic_send() {
        let runner = Arc::new(MockRunner::new(vec![Ok(String::new())]));
        test_pool(runner.clone(), "cleat").operator_deliver("agent", "--payload").await.unwrap();
        let calls = logical_calls(&runner);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1, vec!["send", "--submit", "--", "agent", "--payload"]);
    }

    // A restored draft is typed behind the controller fence and never submitted.
    #[tokio::test]
    async fn typing_without_submit_sends_no_enter_behind_the_controller_fence() {
        let runner = Arc::new(MockRunner::new(vec![Ok(String::new())]));
        test_pool(runner.clone(), "cleat").type_without_submit("agent", "--half a thought").await.unwrap();
        let calls = logical_calls(&runner);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1, vec!["send", "--paste", "--controller-idle", "2s", "--", "agent", "--half a thought"]);
    }

    // The production host wrapper forwards every delivery operation to cleat,
    // rather than answering with the trait's no-draft, no-endpoint defaults.
    #[tokio::test]
    async fn shared_pool_forwards_draft_and_delivery_operations() {
        let inspection = r#"{"last_controller_input_at":0,"recognizer":{"observation":{"roles":[{"role":"composer","value":"draft"}]}}}"#;
        let runner = Arc::new(MockRunner::new(vec![
            Ok(inspection.to_string()),
            Ok(String::new()),
            Ok(String::new()),
            Ok(String::new()),
            Ok(String::new()),
            Ok(String::new()),
            Ok(String::new()),
            Ok(String::new()),
        ]));
        let pool =
            crate::scan_cache::SharedTerminalPool::new(Arc::new(test_pool(runner.clone(), "cleat")), std::time::Duration::from_secs(1));
        assert_eq!(pool.abandoned_draft("agent").await.unwrap().as_deref(), Some("draft"));
        assert_eq!(pool.clear_draft("agent", "draft").await.unwrap(), DraftClear::SetAside);
        pool.restore_drafts("agent", Duration::ZERO).await.unwrap();
        assert_eq!(pool.guarded_deliver("agent", "turn", "turn-k").await.unwrap(), TerminalSubmission::Submitted { keyed: true });
        pool.operator_deliver("agent", "turn").await.unwrap();
        pool.type_without_submit("agent", "draft").await.unwrap();
        let verbs: Vec<_> = logical_calls(&runner).into_iter().map(|call| call.1[..2].join(" ")).collect();
        let drafts = ["inspect agent", "clear-composer agent", "wait agent", "restore-composer agent", "wait agent"];
        assert_eq!(verbs, [&drafts[..], &["send --submit", "send --submit", "send --paste"]].concat());
    }

    // Only explicit pre-write controller refusals establish a safe retry;
    // transport errors and unrecognized failures remain ambiguous.
    #[tokio::test]
    async fn guarded_delivery_distinguishes_refusal_from_ambiguous_failure() {
        use flotilla_provider_runtime::CommandOutput;
        // The shipped cleat has no JSON option for send. These raw process
        // results were captured from actual guarded sends, including every cause.
        for fixture in [
            include_str!("fixtures/controller-refusals/fence-pending.json"),
            include_str!("fixtures/controller-refusals/fence-settling.json"),
            include_str!("fixtures/controller-refusals/quiet-time.json"),
            include_str!("fixtures/controller-refusals/busy.json"),
            include_str!("fixtures/controller-refusals/fence-unverifiable.json"),
        ] {
            let captured: serde_json::Value = serde_json::from_str(fixture).unwrap();
            let reason = captured["stderr"].as_str().unwrap().to_string();
            let runner = Arc::new(MockRunner::with_outputs(vec![Ok(CommandOutput {
                stdout: captured["stdout"].as_str().unwrap().into(),
                stderr: reason.clone(),
                exit_code: Some(captured["exit_code"].as_i64().unwrap() as i32),
            })]));
            let result = test_pool(runner.clone(), "cleat").guarded_deliver("agent", "turn", "turn-k").await;
            assert_eq!(result, Ok(TerminalSubmission::Refused(reason)));
            assert_eq!(logical_calls(&runner).len(), 1);
        }
    }

    // Glue at the CLI process boundary: every documented selector refusal and
    // unsupported response proves no write; generic process failures do not.
    #[tokio::test]
    async fn selector_refusals_are_known_unsent() {
        use flotilla_provider_runtime::CommandOutput;
        for (code, status) in [("not-matched", 1), ("role-absent", 1), ("controller-active", 1), ("unsupported", 2)] {
            let reason = format!("{code}: selector refused");
            let runner = Arc::new(MockRunner::with_outputs(vec![Ok(CommandOutput {
                stdout: String::new(),
                stderr: reason.clone(),
                exit_code: Some(status),
            })]));
            assert_eq!(
                test_pool(runner, "cleat").guarded_deliver("agent", "wake", "wake-k").await.unwrap(),
                TerminalSubmission::Refused(reason)
            );
        }
    }

    // Glue: launch selects the declared harness; a roll installs a missing live
    // recognizer, and one known to run is not asked about again until the session is not listed.
    // One lost since is set again before a turn reads the screen by it.
    #[tokio::test]
    async fn crew_recognizer_is_selected_at_launch_and_repaired_live() {
        for harness in ["codex", "claude-code"] {
            let runner = Arc::new(MockRunner::new(vec![
                Ok("[]".into()),
                Ok(String::new()),
                Ok("{\"recognizer\":null}".into()),
                Ok(String::new()),
                Ok(format!("{{\"recognizer\":{{\"id\":\"{harness}\",\"error\":\"rules lost\"}}}}")),
                Ok(String::new()),
                Ok("[]".into()),
                Ok(format!("{{\"recognizer\":{{\"id\":\"{harness}\"}}}}")),
            ]));
            let pool = test_pool(runner.clone(), "cleat");
            pool.ensure_session(
                "agent",
                "harness",
                &ExecutionEnvironmentPath::new("/workspace"),
                &vec![],
                &[TerminalSessionTag::new("recognizer", harness)],
            )
            .await
            .unwrap();
            pool.ensure_recognizer("agent", harness).await.unwrap();
            pool.ensure_recognizer("agent", harness).await.unwrap();
            let calls = logical_calls(&runner);
            assert!(calls[1].1.windows(2).any(|pair| pair == ["--recognizer", harness]));
            assert_eq!(calls[3].1, ["recognizer", "set", "agent", harness]);
            assert_eq!(calls.len(), 4, "a recognizer known to run is not asked about");

            assert_eq!(pool.abandoned_draft("agent").await.unwrap(), None);
            pool.ensure_recognizer("agent", harness).await.unwrap();
            assert!(pool.list_sessions().await.unwrap().is_empty());
            pool.ensure_recognizer("agent", harness).await.unwrap();
            pool.ensure_recognizer("agent", harness).await.unwrap();
            let verbs = logical_calls(&runner)[4..].iter().map(|call| call.1[0].clone()).collect::<Vec<_>>();
            assert_eq!(verbs, ["inspect", "recognizer", "list", "inspect"]);
        }
    }

    // The draft is read verbatim from recognition and cleared only by cleat's
    // atomic exact-value and quiet-controller guard, including multiline text. A clear
    // answers once the composer reads empty, so a turn is not refused over a draft that is
    // gone but still drawn (#5167); one never seen empty is cleared all the same.
    #[tokio::test]
    async fn abandoned_draft_uses_guarded_clear_and_preserves_racing_input() {
        use flotilla_provider_runtime::CommandOutput;
        let draft = "--keep my 'draft'\nwith \\ and spaces ";
        for (recent, clear_matches) in [(true, false), (false, false), (false, true)] {
            // The predicate under test compares the stamp with the system clock, so a recent input is stamped from it.
            let inspection = serde_json::json!({"last_controller_input_at": if recent { Some(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64) } else { None }, "recognizer":{"observation":{"roles":[{"role":"composer","value":draft}]}}});
            let mut outputs = vec![Ok(CommandOutput { stdout: inspection.to_string(), stderr: String::new(), exit_code: Some(0) })];
            if clear_matches {
                outputs.push(Ok(CommandOutput { stdout: String::new(), stderr: "wait timed out".into(), exit_code: Some(1) }));
            }
            if !recent {
                outputs.insert(
                    1,
                    Ok(CommandOutput {
                        stdout: String::new(),
                        stderr: "not-matched: draft changed".into(),
                        exit_code: Some(if clear_matches { 0 } else { 1 }),
                    }),
                );
            }
            let runner = Arc::new(MockRunner::with_outputs(outputs));
            let pool = test_pool(runner.clone(), "cleat");
            let observed = pool.abandoned_draft("agent").await.unwrap();
            assert_eq!(observed.as_deref(), (!recent).then_some(draft));
            if let Some(draft) = observed {
                let cleared = if clear_matches { DraftClear::SetAside } else { DraftClear::Changed };
                assert_eq!(pool.clear_draft("agent", &draft).await.unwrap(), cleared);
                assert_eq!(
                    logical_calls(&runner)[1].1,
                    ["clear-composer", "agent", &format!("--draft={draft}"), "--controller-idle", "2m", "--set-aside"]
                );
                let waited: Vec<_> = logical_calls(&runner).into_iter().skip(2).map(|call| call.1).collect();
                let wait = ["wait", "agent", "--select", "composer[value='']", "--timeout", "5"].map(String::from).to_vec();
                assert_eq!(waited, if clear_matches { vec![wait] } else { vec![] });
            }
        }
    }

    // Neither an older cleat program nor an older daemon behind a newer one knows the option. Both
    // refuse it before writing, and are asked only to clear; any other failure is not asked again.
    #[tokio::test]
    async fn a_cleat_that_cannot_set_a_draft_aside_only_clears_it() {
        use flotilla_provider_runtime::CommandOutput;
        let answer = |stderr: &str, code| Ok(CommandOutput { stdout: String::new(), stderr: stderr.into(), exit_code: Some(code) });
        for refusal in [
            "error: unexpected argument '--set-aside' found\n\nUsage: cleat clear-composer",
            "parse HTTP input request: unknown variant `set_draft_aside`, expected one of `send`, `guarded_clear` at line 1 column 25",
        ] {
            let runner = Arc::new(MockRunner::with_outputs(vec![answer(refusal, 2), answer("", 0), answer("", 0)]));
            assert_eq!(test_pool(runner.clone(), "cleat").clear_draft("agent", "draft").await, Ok(DraftClear::Cleared));
            assert_eq!(logical_calls(&runner)[1].1, ["clear-composer", "agent", "--draft=draft", "--controller-idle", "2m"]);
        }
        let runner = Arc::new(MockRunner::with_outputs(vec![answer("missing session agent", 2)]));
        assert_eq!(test_pool(runner, "cleat").clear_draft("agent", "draft").await, Err("missing session agent".into()));
    }

    // A runner failure or unrelated process exit never proves a safe refusal,
    // even if its diagnostic happens to equal a known controller reason.
    #[tokio::test]
    async fn guarded_delivery_requires_a_daemon_process_refusal() {
        use flotilla_provider_runtime::CommandOutput;
        for response in [
            Err("controller input is not idle".to_string()),
            Ok(CommandOutput { stdout: String::new(), stderr: "controller input is not idle".into(), exit_code: Some(2) }),
        ] {
            let runner = Arc::new(MockRunner::with_outputs(vec![response]));
            assert_eq!(
                test_pool(runner, "cleat").guarded_deliver("agent", "turn", "turn-k").await,
                Err("controller input is not idle".into())
            );
        }
    }

    // Only a documented reason/cause pair at a normal daemon refusal exit
    // proves non-submission. Invalid, missing and future fields stay ambiguous.
    #[tokio::test]
    async fn guarded_delivery_unknown_output_stays_ambiguous() {
        use flotilla_provider_runtime::CommandOutput;
        let known = "controller-active: changed diagnostic (controller.cause=quiet-time)";
        for stderr in [
            "",
            "connection lost",
            "controller input is not idle",
            "error: diagnostic (controller.cause=busy)",
            "write failed: controller-active: diagnostic (controller.cause=busy)",
        ] {
            let runner = Arc::new(MockRunner::with_outputs(vec![Ok(CommandOutput {
                stdout: String::new(),
                stderr: stderr.into(),
                exit_code: Some(1),
            })]));
            assert_eq!(test_pool(runner, "cleat").guarded_deliver("agent", "turn", "turn-k").await, Err(stderr.into()));
        }
        // The diagnostic is deliberately different: prose is not the contract.
        let runner =
            Arc::new(MockRunner::with_outputs(vec![Ok(CommandOutput { stdout: String::new(), stderr: known.into(), exit_code: Some(1) })]));
        assert_eq!(
            test_pool(runner, "cleat").guarded_deliver("agent", "turn", "turn-k").await,
            Ok(TerminalSubmission::Refused(known.into()))
        );
        for exit_code in [None, Some(2), Some(127)] {
            let runner =
                Arc::new(MockRunner::with_outputs(vec![Ok(CommandOutput { stdout: String::new(), stderr: known.into(), exit_code })]));
            assert_eq!(test_pool(runner, "cleat").guarded_deliver("agent", "turn", "turn-k").await, Err(known.into()));
        }
        let runner = Arc::new(MockRunner::with_outputs(vec![Err(known.into())]));
        assert_eq!(test_pool(runner, "cleat").guarded_deliver("agent", "turn", "turn-k").await, Err(known.into()));
    }

    #[tokio::test]
    async fn ensure_session_preserves_explicit_terminal_identity_and_unrelated_env() {
        let runner = Arc::new(MockRunner::new(vec![Ok("[]".into()), Ok("{}".into())]));
        let pool = test_pool(Arc::clone(&runner) as Arc<dyn CommandRunner>, "cleat");
        let caller_env = vec![
            ("TERM".to_string(), "screen-256color".to_string()),
            ("TERM_PROGRAM".to_string(), "my-terminal".to_string()),
            ("TERM_PROGRAM_VERSION".to_string(), "2.0".to_string()),
            ("COLORTERM".to_string(), "truecolor".to_string()),
            ("FOO".to_string(), "bar".to_string()),
        ];

        pool.ensure_session("sess", "claude", &ExecutionEnvironmentPath::new("/repo"), &caller_env, &[]).await.expect("ensure session");

        let calls = logical_calls(&runner);
        let cmd_idx = calls[1].1.iter().position(|a| a == "--cmd").expect("--cmd present");
        assert_eq!(calls[1].1[cmd_idx + 1], "claude");
        let launch_env = calls[1].1.windows(2).filter(|args| args[0] == "--env").map(|args| args[1].clone()).collect::<Vec<_>>();
        let expected_env = caller_env
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .chain(["LANG=C.UTF-8".to_string()])
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(launch_env.into_iter().collect::<std::collections::BTreeSet<_>>(), expected_env);
    }
}

#[cfg(test)]
#[path = "cleat/environment_tests.rs"]
mod environment_tests;

#[cfg(test)]
#[path = "cleat/session_names_tests.rs"]
mod session_names_tests;
