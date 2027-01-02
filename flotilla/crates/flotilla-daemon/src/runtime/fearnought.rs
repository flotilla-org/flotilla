//! Each vessel's Fearnought server, started on demand before its first feeder launches and stopped
//! once its last feeder is gone, and the feeders the Process controller runs on it.
//!
//! - **Where it runs.** A host-direct vessel's server runs on this host, from the `fearnought` its
//!   discovery found; a provisioned vessel's runs aboard, from the one on the vessel's PATH,
//!   started through its vessel agent and reached through sockets the agent forwards.
//! - **Its sockets.** Conversations are served on one, which is published through Tender; feeders
//!   are started, listed and stopped on the other, its control socket, which only this daemon
//!   uses and nothing publishes.
//! - **What marks it.** Its directory holds its sockets, its process id and its log; nothing about
//!   it is stored. Whether it runs is asked of its control socket, then of its process. Its log,
//!   where its feeders' stderr goes, is kept as an artifact of its vessel's convoy when it stops, as
//!   it does after its last feeder, a failed launch's included.
//! - **A feeder.** Its program is its connector's launch of the shape; its environment is the
//!   role's agent material and the crew's identity. Its launch returns once the feeder has
//!   declared its thread: the one the host chose, where it chose one. Its AgentSession is
//!   identified with the thread, and its brief is the conversation's first run.

use std::{
    collections::{BTreeSet, HashMap},
    future::Future,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use async_trait::async_trait;
use conversation_events::{Event, Page, Role};
use flotilla_agent::{
    account_access::{CLAUDE_LOGIN_MISSING, CLAUDE_OAUTH_TOKEN_FILE_ENV},
    adapter::{
        may_run_unattended, restart_notice, AgentAdapter, AgentAdapterRegistry, BriefShape, CLAUDE_CODE_ACCOUNT_STATE,
        TRUSTED_IMPLICIT_STANCE,
    },
};
use flotilla_agent_connector::{LaunchRequest, ShapeId};
use flotilla_credentials::crew_git_identity_environment;
use flotilla_crew::crew_capabilities::CardSeat;
use flotilla_environment::environment::{VesselAgent, VesselError};
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::{
    agent_choice::{launcher, FEARNOUGHT},
    arg::shell_quote,
    EnvironmentId,
};
use flotilla_provider_runtime::execution_context::BoundLayer;
use flotilla_provider_runtime::{ChannelLabel, CommandRunner, HttpClient, ReqwestHttpClient, StreamingBody};
use flotilla_provisioning::engine::{
    feeder_actuator::{FeederLaunched, FeederLiveness, FeederProvider},
    terminal_actuator::{AfterFailure, LaunchFailure},
};
use flotilla_resources::{
    crew_sessions,
    feeder_records::{launched, FeederRecord, FEEDER_EXITED, FEEDER_EXITED_UNUSED},
    terminal_records::AgentLaunch,
    vessel_reads,
    vessel_records::VesselRecord,
    Artifact, ArtifactSpec, InputMeta, ResourceError, TerminalBrief, VesselRequirement, LOCAL_RETRY_BACKOFF,
};
use flotilla_store::kind_ports::KindKeyed;
use flotilla_vcs::vcs::CheckoutVcsResolver as _;
use reqwest::{Method, Request, StatusCode};
use rigging_http_wire::Encoding;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::{
    broadcast::{self, error::RecvError},
    Mutex,
};
use tracing::{debug, info, warn};

use super::{
    access_layer::{deliver_access, deliver_host_account, AccessDelivered, AccessLaunch, DeliveredHarness},
    account_access::AccountLaunch,
    agent_exit::{exited_at_every_launch, gave_up},
    crew_launch::{added, brief_body, complete_brief, crew_environment, launched_version, place_adapter, place_environment, BriefedCrew},
    environment_waits::EnvironmentWaits,
    environments::{asked_of, not_removed},
    feeder_activity::{turn_ended, FEEDER_EXITED_CODE},
    feeder_runs::FeederRuns,
    given_turns::{newest, Again, Unshown},
    last_output::last_output,
    launch_asks::{after_failure, connection, FeederAsk},
    primitives::Channel,
    restore::{log_fresh_thread, rebuild_home, tell_anew, Launching, Rebuilt},
    ssh_host_vessels::{compose_session_environment, vessel_base, VesselAccess},
    state::{ControllerRuntimeState, OnHost},
    terminal::{declare_claude_shell, TerminalControllerRuntime, TerminalDeliveryOutcome},
};
use crate::{blobs::BlobStore, kind_reads::card_records};

/// The variable the Claude Agent SDK reads an account's OAuth token from.
const CLAUDE_CODE_OAUTH_TOKEN_ENV: &str = "CLAUDE_CODE_OAUTH_TOKEN";

/// The kind of the artifact a stopped server's log is kept as, and for how long.
const SERVER_LOG: &str = "server-log";
const SERVER_LOG_KEPT_DAYS: i64 = 30;

/// What a feeder's server says of it, from `GET /feeders`.
#[derive(Clone, Debug, Deserialize)]
pub(super) struct FeederEntry {
    pub id: u64,
    #[serde(default)]
    pub argv: Vec<String>,
    #[serde(default)]
    pub threads: Vec<DeclaredThread>,
    #[serde(flatten)]
    pub state: FeederState,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeclaredThread {
    pub thread_id: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub(super) enum FeederState {
    Starting,
    Running {
        #[serde(default)]
        capabilities: Capabilities,
    },
    Exited {
        why: String,
    },
}

/// What a feeder declared it takes, in its `Hello`.
#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct Capabilities {
    #[serde(default)]
    pub input: bool,
    #[serde(default)]
    pub modes: Vec<String>,
}

impl FeederEntry {
    pub fn live(&self) -> bool {
        !matches!(self.state, FeederState::Exited { .. })
    }
}

/// The id its brief's run is given with.
fn brief_id(record: &FeederRecord) -> String {
    format!("{}-brief", record.name)
}

/// The exit status `why` a feeder ended names, as its server says it; a stop or a signal names none.
fn exit_code(why: &str) -> Option<i32> {
    why.strip_prefix("exit status: ")?.parse().ok()
}

/// What a feeder's agent did since it was given its brief, as its thread shows.
#[derive(Debug, Default, PartialEq)]
struct Did {
    /// It wrote something, called a tool or finished a turn.
    worked: bool,
    /// How the last turn it shows stands: begun, or failed in the harness's own words.
    last_turn: Option<Result<(), String>>,
}

/// How many of a thread's events its server keeps: fewer than this read back to its start.
const KEPT_EVENTS: usize = 100_000;

impl Did {
    /// Reads `events`, oldest first.
    fn read(events: &[Event]) -> Self {
        let mut did = Self::default();
        for event in events {
            match event {
                Event::RunStarted(_) => did.last_turn = Some(Ok(())),
                Event::RunError(error) if error.code.as_deref() != Some(FEEDER_EXITED_CODE) => {
                    did.last_turn = Some(Err(error.message.clone()));
                }
                Event::TextMessageStart(start) => did.worked |= start.role == Role::Assistant,
                Event::ReasoningMessageStart(_) | Event::ToolCallStart(_) => did.worked = true,
                event => did.worked |= turn_ended(event),
            }
        }
        did
    }

    /// What a thread's agent did since its user message `brief`; `page` reads the page of its events
    /// before a sequence number. A thread that never shows its brief shows only what earlier launches
    /// did, unless so much was done since that its server no longer keeps it: so work on a newer page
    /// is this launch's only once an older one shows the brief.
    async fn since<F: Future<Output = Result<Page, String>>>(brief: &str, page: impl Fn(u64) -> F) -> Result<Self, String> {
        let (mut did, mut before, mut read) = (Self::default(), u64::MAX, 0);
        loop {
            let page = page(before).await?;
            let given = page.events.iter().position(|event| matches!(event, Event::TextMessageStart(start) if start.message_id == brief));
            let earlier = Self::read(&page.events[given.unwrap_or(0)..]);
            did = Self { worked: did.worked || earlier.worked, last_turn: did.last_turn.or(earlier.last_turn) };
            read += page.events.len();
            if given.is_some() {
                return Ok(did);
            }
            if page.events.is_empty() || page.oldest_seq >= before {
                return Ok(if read >= KEPT_EVENTS { did } else { Self::default() });
            }
            before = page.oldest_seq;
        }
    }
}

/// Where a vessel's server lives.
struct Place {
    /// How commands reach it: this host's own runner, or the vessel's agent.
    at: At,
    /// Its directory, as the place sees it.
    dir: PathBuf,
}

enum At {
    /// This host, with the `fearnought` its discovery found, if any.
    Host {
        runner: Arc<dyn CommandRunner>,
        binary: Option<PathBuf>,
    },
    Vessel(Arc<dyn VesselAgent>),
}

impl Place {
    /// The socket it serves conversations on.
    fn socket(&self) -> PathBuf {
        self.dir.join("s")
    }

    /// The socket its feeders are controlled on.
    fn control_socket(&self) -> PathBuf {
        self.dir.join("c")
    }

    fn runner(&self) -> Arc<dyn CommandRunner> {
        match &self.at {
            At::Host { runner, .. } => Arc::clone(runner),
            At::Vessel(agent) => agent.commands(),
        }
    }

    fn program(&self) -> Result<PathBuf, String> {
        match &self.at {
            At::Host { binary, .. } => binary.clone().ok_or_else(|| "`fearnought` is not on this host's PATH".to_owned()),
            At::Vessel(_) => Ok(PathBuf::from(FEARNOUGHT)),
        }
    }

    /// The socket this daemon reaches the server's conversations at.
    async fn conversations(&self) -> Result<PathBuf, String> {
        match &self.at {
            At::Host { .. } => Ok(self.socket()),
            At::Vessel(agent) => Ok(agent.fearnought_socket(&self.socket()).await?),
        }
    }

    /// The socket this daemon controls the server's feeders at.
    async fn controls(&self) -> Result<PathBuf, VesselError> {
        match &self.at {
            At::Host { .. } => Ok(self.control_socket()),
            At::Vessel(agent) => agent.fearnought_control_socket(&self.control_socket()).await,
        }
    }

    /// The server's answer on its control socket, asked for `record`'s crew.
    async fn control(&self, record: &FeederRecord, method: Method, path: &str, body: Option<Value>) -> Result<bytes::Bytes, ControlError> {
        let error = match request(&self.controls().await?, method, path, body).await {
            Ok(answer) => return Ok(answer),
            Err(error) => error,
        };
        // A server started before control had a socket of its own (#5547) lists its feeders among
        // its conversations, where one started since has no such route.
        if request(&self.conversations().await?, Method::GET, "/feeders", None).await.is_err() {
            return Err(ControlError::Failed(error));
        }
        Err(ControlError::Older(format!(
            "the Fearnought server of vessel {} was started by an older build of flotilla and has no control socket: this build can \
             neither start, message nor stop its crew {} until that server's process ends (its id is in {})",
            record.vessel,
            FearnoughtServers::role(record).unwrap_or(&record.name),
            self.dir.join("pid").display()
        )))
    }

    /// The server's feeders.
    async fn feeders(&self, record: &FeederRecord) -> Result<Vec<FeederEntry>, ControlError> {
        Ok(read_json("/feeders", &self.control(record, Method::GET, "/feeders", None).await?)?)
    }

    async fn sh(&self, script: &str) -> Result<String, String> {
        let dir = self.dir.display().to_string();
        let program = self.program()?.display().to_string();
        self.runner().run("sh", &["-c", script, "fearnought", &dir, &program], Path::new("/"), &ChannelLabel::Default).await
    }

    /// The path of its `fearnought` where that serves no control socket, as one older than this
    /// flotilla does not. Every build so far gives one version, so it is asked what it takes.
    async fn older_program(&self) -> Result<Option<String>, String> {
        let script = r#"path=$(command -v "$2") && help=$("$path" serve --help) || exit 1
case "$help" in *--control-socket*) ;; *) echo "$path" ;; esac"#;
        let path = self.sh(script).await?;
        Ok(Some(path.trim().to_owned()).filter(|path| !path.is_empty()))
    }

    /// Starts the server detached in its directory, after the image's preludes as a terminal crew's
    /// agent starts, and returns once it listens on both its sockets. It fails with the server's log,
    /// where a prelude's own words are, if a prelude or the server exits first, if the preludes take
    /// over [`PRELUDES_WAIT`] or the server over [`LISTEN_WAIT`] after them. The waits run in the
    /// script, so the runtime waits on them as on any child. The script's shell is the parent of what
    /// it started and collects it on each turn, so there `kill -0` alone tells that it has exited.
    ///
    /// The server carries its directory in its environment, as everything it starts inherits it,
    /// so a server that was lost is reaped whole before another starts: a harness left running
    /// would hold the thread a relaunch resumes. What its preludes leave running carries
    /// [`PRELUDES_MARK`] instead, and is left to the next server, whose preludes find it or start it
    /// again: a terminal crew may be using it.
    async fn start(&self) -> Result<(), String> {
        let server = shell_quote(&serve());
        let script = format!(
            r#"set -e
{REAP}
dir=$1
# started SECONDS WHY TEST...: waits for TEST while what was started runs.
started() {{
    tries=$(($1 * 20)) why=$2
    shift 2
    until "$@"; do
        if ! kill -0 "$server" 2>/dev/null; then cat "$dir/log" >&2; exit 1; fi
        if [ "$tries" -eq 0 ]; then cat "$dir/log" >&2; echo "$why" >&2; exit 1; fi
        tries=$((tries - 1))
        sleep 0.05
    done
}}
listening() {{ [ -S "$dir/s" ] && [ -S "$dir/c" ]; }}
mkdir -p "$dir" && chmod 700 "$dir"
reap {SERVER_MARK} "$dir"
rm -f "$dir/s" "$dir/c" "$dir/pid"
{SERVER_MARK}="$dir" nohup sh -c {server} fearnought "$dir" "$2" </dev/null >"$dir/log" 2>&1 &
server=$!
started {PRELUDES_WAIT} "the image's preludes did not finish within {PRELUDES_WAIT}s" [ -s "$dir/pid" ]
started {LISTEN_WAIT} "the server did not listen within {LISTEN_WAIT}s" listening"#
        );
        self.sh(&script).await.map(drop)
    }

    /// The end of its log, where its feeders' stderr goes: what a feeder that failed said last.
    async fn log_tail(&self) -> String {
        self.sh(r#"tail -n 20 "$1/log""#).await.unwrap_or_else(|error| format!("its log is unreadable: {error}"))
    }

    /// Whether its recorded process still runs, as its place answers. One that has exited is gone,
    /// though it keeps its id, and takes signals, until its parent collects it: the first process
    /// of a vessel may collect nothing.
    async fn running(&self) -> Result<bool, String> {
        let script = r#"pid=$(cat "$1/pid")
if ! kill -0 "$pid" 2>/dev/null; then echo gone; exit; fi
if [ -r "/proc/$pid/status" ]; then
    state=$(sed -n 's/^State:[[:space:]]*//p' "/proc/$pid/status" 2>/dev/null)
else
    state=$(ps -o stat= -p "$pid" 2>/dev/null)
fi
case "$state" in [ZX]*) echo gone ;; *) echo running ;; esac"#;
        let answer = self.sh(script).await?;
        match answer.trim() {
            "running" => Ok(true),
            "gone" => Ok(false),
            answer => Err(format!("whether the server runs was answered {answer:?}")),
        }
    }

    /// Ends the server, with whatever it started, and removes its directory. What its preludes left
    /// running ends after it, once nothing is connected to it, unless it is `shared` with a crew that
    /// goes on: then it ends with the vessel, or with the vessel's next server. The recorded process
    /// is also signalled, as before #4742, for a server started before servers carried their mark.
    async fn stop(&self, shared: bool) -> Result<(), String> {
        let preludes = if shared { String::new() } else { format!("reap {PRELUDES_MARK} \"$1\"\n") };
        let script = format!(
            r#"{REAP}
kill "$(cat "$1/pid" 2>/dev/null)" 2>/dev/null
reap {SERVER_MARK} "$1"
{preludes}rm -rf "$1""#
        );
        self.sh(&script).await.map(drop)
    }
}

/// What a server, and all it starts, carries in its environment: its directory.
const SERVER_MARK: &str = "FLOTILLA_FEARNOUGHT_SERVER";

/// What the processes a server's preludes start carry in its place, such as the display and the
/// database they leave running.
const PRELUDES_MARK: &str = "FLOTILLA_FEARNOUGHT_PRELUDES";

/// How long a start waits for the image's preludes, in seconds: the display's waits 10s, and
/// Postgres's makes its database before the 30s it waits for the server.
const PRELUDES_WAIT: u32 = 120;

/// How long a start then waits for the server to listen, in seconds.
const LISTEN_WAIT: u32 = 10;

/// The script a server starts with, given its directory and program: the image's preludes, then the
/// server with what they export, which records its process id as it begins.
///
/// The shell that runs the preludes was started with [`SERVER_MARK`], which stays in what `/proc`
/// shows of it, so a start cut short is reaped and never serves late; what it starts inherits
/// [`PRELUDES_MARK`] alone.
fn serve() -> String {
    let preludes = flotilla_agent::process::with_preludes(&format!(
        r#"unset {PRELUDES_MARK}
export {SERVER_MARK}="$1"
exec sh -c 'echo $$ >"$1/pid" && exec "$2" serve --socket "$1/s" --control-socket "$1/c"' fearnought "$1" "$2""#
    ));
    format!("unset {SERVER_MARK}\nexport {PRELUDES_MARK}=\"$1\"\n{preludes}")
}

/// Why a server gave no answer on its control socket.
enum ControlError {
    /// It runs, started by a build that gave it no control socket: what that means for its crew.
    Older(String),
    Failed(String),
}

impl From<String> for ControlError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

impl From<VesselError> for ControlError {
    fn from(error: VesselError) -> Self {
        Self::Failed(error.into())
    }
}

impl From<ControlError> for String {
    fn from(error: ControlError) -> Self {
        match error {
            ControlError::Older(error) | ControlError::Failed(error) => error,
        }
    }
}

/// Shell defining `reap MARK DIR`: ends every process that carries the server directory `DIR` as
/// `MARK` in its environment (by [`SERVER_MARK`], the server, its feeders and their harnesses),
/// waiting up to 5s before killing what remains; a process gone before its signal is no failure,
/// under the caller's `set -e`. It names processes by that mark, never by a recorded process id, which a process started
/// since may hold. Without `/proc` it ends nothing.
const REAP: &str = r#"reap() {
    [ -d /proc/self ] || return 0
    tries=100
    while :; do
        left=
        for d in /proc/[0-9]*; do
            if { tr '\0' '\n' <"$d/environ"; } 2>/dev/null | grep -qxF "$1=$2"; then
                left="$left ${d#/proc/}"
            fi
        done
        [ -n "$left" ] || return 0
        if [ "$tries" -eq 0 ]; then
            kill -KILL $left 2>/dev/null || :
            return 0
        fi
        if [ "$tries" -eq 100 ]; then kill -TERM $left 2>/dev/null || :; fi
        tries=$((tries - 1))
        sleep 0.05
    done
}"#;

/// What a feeder's launch prepared for it.
struct Prepared {
    env: Vec<(String, String)>,
    /// The adapter of the harness it runs.
    adapter: Option<Arc<dyn AgentAdapter>>,
    /// The pinned harness the access layer delivered, where its place carries none.
    delivered: Option<DeliveredHarness>,
}

/// The link a feeder's launch goes over: its vessel's agent on an SSH host, and the connection it
/// began on.
struct Link {
    vessel: Option<Arc<VesselAccess>>,
    before: Option<u64>,
}

/// This host's vessels' Fearnought servers.
pub(super) struct FearnoughtServers {
    state: Arc<ControllerRuntimeState>,
    /// What starts a host-direct vessel's server: a real process runner, as its server outlives
    /// every command.
    host: Arc<dyn CommandRunner>,
    /// Serialises the start and stop of each vessel's server.
    vessels: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// The launches waiting for their environments.
    waits: Arc<EnvironmentWaits>,
}

impl FearnoughtServers {
    pub(super) fn new(state: Arc<ControllerRuntimeState>, host: Arc<dyn CommandRunner>) -> Self {
        let waits = Arc::new(EnvironmentWaits::new(Arc::clone(&state)));
        Self { state, host, vessels: Mutex::default(), waits }
    }

    /// Notes that `record`'s launch waits for its environment.
    fn wait(&self, record: &FeederRecord) {
        self.waits.wait(&record.environment, &record.name);
    }

    /// What `record`'s launch needs of this host, by `look`: the launch waits while a probe that has
    /// not answered leaves it unknown.
    fn on_host<T>(&self, record: &FeederRecord, look: impl Fn() -> Result<OnHost<T>, String>) -> Result<T, LaunchFailure> {
        let mut looked = look()?;
        if let OnHost::Unknown(_) = looked {
            self.wait(record);
            // Answered meanwhile, it may have been missed by the retry.
            looked = look()?;
        }
        match looked {
            OnHost::Found(found) => Ok(found),
            OnHost::Unknown(why) => Err(LaunchFailure::waits(why)),
            OnHost::Missing(why) => Err(LaunchFailure::refused(why)),
        }
    }

    /// Asks on `rechecks` for the next try of each launch that waited for an environment
    /// ([`EnvironmentWaits::retry`]).
    pub(super) fn retry_on_take_up(&self, rechecks: tokio::sync::mpsc::Sender<String>) -> impl Future<Output = ()> + Send {
        Arc::clone(&self.waits).retry(rechecks)
    }

    /// Returns as `record`'s feeder exits, which its server tells, or as the server does, which ends
    /// the reply. Shim `feeder-exit-untold`: a server an earlier build started refuses the wait.
    async fn exit(&self, record: &FeederRecord, feeder: &str) -> Result<(), String> {
        let place = self.place(&record.environment, &record.vessel).await?;
        let socket = place.controls().await?;
        let path = format!("/feeders/{feeder}?until=exited");
        // It holds no virtual clock: the feeder may run for days.
        let request = Request::new(Method::GET, format!("http://fearnought{path}").parse().map_err(|error| format!("{path}: {error}"))?);
        let response = HttpClient::execute(&ReqwestHttpClient::local(&socket)?, request, &ChannelLabel::Default).await?;
        match response.status() {
            status if status.is_success() => Ok(()),
            status => Err(refusal(&path, status, response.body())),
        }
    }

    async fn place(&self, environment: &str, vessel: &str) -> Result<Place, String> {
        place(&self.state, Arc::clone(&self.host), environment, vessel).await
    }

    async fn lock(&self, vessel: &str) -> Arc<Mutex<()>> {
        Arc::clone(self.vessels.lock().await.entry(vessel.to_owned()).or_default())
    }

    /// The vessel's server, started if none answers. Its caller holds the vessel's lock. One an older
    /// build started is left as it is, with the crews it runs.
    async fn ensure(&self, record: &FeederRecord) -> Result<Place, String> {
        let place = self.place(&record.environment, &record.vessel).await?;
        match place.feeders(record).await {
            Ok(_) => return Ok(place),
            Err(ControlError::Older(older)) => return Err(older),
            Err(ControlError::Failed(_)) => {}
        }
        place.start().await.map_err(|error| format!("the vessel's Fearnought server did not start: {error}"))?;
        let answered = place.feeders(record).await;
        answered.map_err(|error| format!("the vessel's Fearnought server did not answer: {}", String::from(error)))?;
        info!(vessel = %record.vessel, socket = %place.socket().display(), "started the vessel's Fearnought server");
        Ok(place)
    }

    /// Why `record`'s launch is refused before anything of it starts: no server of its vessel
    /// answers, and the `fearnought` there is too old for this flotilla to start one.
    async fn too_old(&self, record: &FeederRecord) -> Result<Option<String>, String> {
        let place = self.place(&record.environment, &record.vessel).await?;
        if !matches!(place.feeders(record).await, Err(ControlError::Failed(_))) {
            return Ok(None);
        }
        let Some(path) = place.older_program().await? else { return Ok(None) };
        // A vessel on an SSH host has that host's programs, not an image's.
        let on_host = matches!(place.at, At::Host { .. }) || self.state.ssh_host.contains_key(&record.environment);
        let (whose, remedy) = match on_host {
            true => ("the host".to_owned(), "bring the host's `fearnought` up to date with flotilla"),
            false => (
                format!("vessel {}", record.vessel),
                "start the crew again in a new vessel, whose image is built to match, or, if a layer or image of the project's own \
                 provides `fearnought`, rebuild that first",
            ),
        };
        Ok(Some(format!("the `fearnought` of {whose}, {path}, is older than this flotilla and has no control socket: {remedy}")))
    }

    /// The crew's role, from its process's name: `feeder-<vessel>-<role>`.
    fn role(record: &FeederRecord) -> Result<&str, String> {
        let process = flotilla_resources::feeder_records::launched(&record.name);
        process
            .strip_prefix(&format!("feeder-{}-", record.vessel))
            .ok_or_else(|| format!("feeder {} names no role aboard its vessel", record.name))
    }

    /// What the feeder starts with: the role's agent material, the crew's identity and its harness.
    async fn environment(
        &self,
        record: &FeederRecord,
        requirement: &VesselRequirement,
        convoy: &str,
        role: &str,
        place: &Place,
    ) -> Result<Prepared, String> {
        let namespace = self.state.namespace.clone();
        let mut env: Vec<(String, String)> = match &self.state.credential_store {
            Some(store) => {
                store
                    .prepare_scoped_with_permissions(
                        &record.environment,
                        &requirement.credential_refs,
                        &requirement.credential_scopes,
                        &requirement.credential_permissions,
                        place.runner(),
                    )
                    .await?
            }
            None if requirement.credential_refs.is_empty() => Vec::new(),
            None => return Err("host-local credential store unavailable".into()),
        };
        let git_identity = crew_git_identity_environment(&env);
        let access = self.vessel_access(record).await?;
        let mut bound_material = env.clone();
        place_environment(&self.state, &record.environment, access.as_deref(), &mut env).await;
        let vessel_access = access;
        let access = self.state.daemon.discovery_runtime().account_declarations().access(&record.harness).cloned();
        let account = AccountLaunch {
            namespace: &namespace,
            convoy,
            role,
            env_ref: &record.environment,
            ssh_host: self.state.ssh_host.contains_key(&record.environment),
        };
        let delivered = match &place.at {
            At::Host { .. } => match &access {
                Some(access) => deliver_host_account(&self.state, &account, access, &*place.runner()).await?,
                None => AccessDelivered::default(),
            },
            At::Vessel(agent) => {
                let launch = AccessLaunch {
                    account,
                    vessel_ref: &record.vessel,
                    adapter: &record.harness,
                    access: access.as_ref(),
                    carries_harness: self.carries_harness(record, vessel_access.as_deref()),
                };
                deliver_access(&self.state, &launch, Arc::clone(agent)).await?
            }
        };
        env.retain(|(key, _)| !delivered.environment.iter().any(|(name, _)| name == key));
        bound_material.retain(|(key, _)| !delivered.environment.iter().any(|(name, _)| name == key));
        bound_material.extend(delivered.environment.iter().cloned());
        // #3909: a harness the access layer delivered is the one this launch runs.
        let adapter = match &delivered.harness {
            Some(harness) => AgentAdapterRegistry::delivered(&record.harness, &harness.executable, &delivered.environment, place.runner()),
            None => place_adapter(&self.state, &record.environment, vessel_access.as_deref(), &record.harness).await?,
        };
        env.extend(delivered.environment);
        if adapter.as_ref().is_some_and(|adapter| adapter.posts_claude_code_hooks()) {
            declare_claude_shell(&*place.runner(), &mut env, &record.name).await;
        }
        crew_environment(&mut env, &record.name, git_identity, (&namespace, convoy, &record.vessel, role));
        if let (Some(profile), Some(access)) = (self.state.ssh_host.get(&record.environment), &vessel_access) {
            let bound = BoundLayer::delivered(&bound_material, &vessel_base(&profile, &access.paths)?)?;
            compose_session_environment(&mut env, &access.paths, &profile, bound)?;
        }
        Ok(Prepared { env, adapter, delivered: delivered.harness })
    }

    /// The access to the vessel `record`'s feeder is aboard, where it is on an SSH host.
    async fn vessel_access(&self, record: &FeederRecord) -> Result<Option<Arc<VesselAccess>>, String> {
        match self.state.ssh_host.get(&record.environment) {
            Some(profile) => self.state.vessel_access(&profile, &record.vessel).await.map(Some),
            None => Ok(None),
        }
    }

    /// Whether the place `record` runs in has its harness: one whose discovery found none takes the
    /// pinned one (#3909).
    fn carries_harness(&self, record: &FeederRecord, vessel: Option<&VesselAccess>) -> bool {
        let runtime = TerminalControllerRuntime { state: Arc::clone(&self.state) };
        vessel.is_none()
            && runtime.registry_for_env(&record.environment).is_ok_and(|found| found.agent_adapters.get(&record.harness).is_some())
    }

    /// Whether a crew of `convoy` aboard `record`'s vessel runs its tools without asking.
    async fn autonomous(&self, record: &FeederRecord, convoy: &str) -> bool {
        let context = flotilla_resources::TerminalCrewContext {
            namespace: self.state.namespace.clone(),
            convoy: convoy.to_owned(),
            vessel_ref: record.vessel.clone(),
        };
        let grants = super::terminal::fulfilment_grants_for_terminal(
            &card_records(&self.state.daemon.resource_reads()),
            self.state.daemon.lifecycle_reads().as_ref(),
            &context,
        )
        .await;
        may_run_unattended(grants.as_ref())
    }

    /// The vessel launch `record` is held for.
    async fn vessel(&self, record: &FeederRecord) -> Result<VesselRecord, String> {
        let reads = self.state.daemon.lifecycle_reads();
        let vessel = record.vessel.clone();
        // A store read: off the async workers.
        let found = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.vessels()?.get(&vessel, None)))
            .await
            .map_err(|error| error.to_string())??;
        found.ok_or_else(|| format!("vessel {} is not held", record.vessel))
    }

    /// Starts the feeder on the thread of its crew's earlier launch where there is one. A resume that
    /// fails is tried again while the home holds the conversation, which an interrupted load has not
    /// lost (#6147); a new thread is started only when there is none to continue.
    /// One an earlier try started, whose answer its vessel's link lost, goes on instead.
    async fn start_continued(&self, record: &FeederRecord, link: &Link) -> Result<FeederLaunched, LaunchFailure> {
        match self.started_unheard(record, link).await {
            Ok(None) => {}
            Ok(Some(launched)) => return Ok(launched),
            Err(error) => return Err(self.after_failure(record, link, error).await),
        }
        let mut rebuilt = None;
        let error = match self.start_feeder(record, &mut rebuilt, link).await {
            Ok(launched) => return Ok(launched),
            Err(error) => self.after_failure(record, link, error).await,
        };
        // One that waits, or was cut off, says nothing of a resume.
        if error.next != AfterFailure::GiveUp {
            return Err(error);
        }
        let Some(home) = &mut rebuilt else { return Err(error) };
        let Some(resumed) = home.resume.take() else { return Err(error) };
        if home.saved {
            let message =
                format!("{}:{} could not be resumed, and its conversation is saved: {}", record.harness, resumed.thread, error.message);
            return Err(LaunchFailure { message, next: AfterFailure::Retry });
        }
        let reason = format!("{}:{} could not be resumed: {}", record.harness, resumed.thread, error.message);
        log_fresh_thread(&record.name, &record.harness, home.conversation.as_ref(), &reason);
        match self.start_feeder(record, &mut rebuilt, link).await {
            Ok(launched) => Ok(launched),
            Err(error) => Err(self.after_failure(record, link, error).await),
        }
    }

    /// [`after_failure`], of `record`'s launch over `link`.
    async fn after_failure(&self, record: &FeederRecord, link: &Link, failure: LaunchFailure) -> LaunchFailure {
        after_failure(&self.state, &record.environment, link.vessel.as_deref(), link.before, failure).await
    }

    /// The feeder an earlier try of `record`'s launch asked for and heard no more of, where its
    /// server runs it, briefed.
    async fn started_unheard(&self, record: &FeederRecord, link: &Link) -> Result<Option<FeederLaunched>, LaunchFailure> {
        let Some(ask) = self.state.feeder_asks.of(&record.name) else { return Ok(None) };
        let lock = self.lock(&record.vessel).await;
        let held = lock.lock().await;
        let place = self.place(&record.environment, &record.vessel).await?;
        // Other crews' feeders may be started alike where their harness chooses the thread, as this
        // crew's earlier ones were.
        let others: BTreeSet<String> = (self.state.daemon.lifecycle_reads().feeders()?.of_vessel(&record.vessel)?.iter())
            .filter(|other| other.name != record.name)
            .filter_map(|other| other.feeder_id().map(str::to_owned))
            .collect();
        let entries = match place.feeders(record).await {
            Ok(entries) => entries,
            Err(ControlError::Older(older)) => return Err(older.into()),
            Err(ControlError::Failed(error)) => match place.running().await? {
                true => return Err(error.into()),
                // The server went, and its feeders with it.
                false => Vec::new(),
            },
        };
        let found =
            entries.into_iter().find(|entry| entry.id > ask.after && entry.argv == ask.argv && !others.contains(&entry.id.to_string()));
        drop(held);
        let Some(entry) = found else {
            self.state.feeder_asks.forget(&record.name);
            return Ok(None);
        };
        if ask.thread.is_none() && self.state.feeder_asks.another(&record.name, &record.environment, |other| other.argv == ask.argv) {
            return Err(
                format!("feeder {} was started without an answer, as another alike was: which is whose is not known", entry.id).into()
            );
        }
        let entry = self.declared(record, &place, entry.id).await?;
        // A resume that failed is made again, as where its answer came.
        if ask.resumed && !entry.live() {
            self.state.feeder_asks.forget(&record.name);
            return Ok(None);
        }
        info!(feeder = %record.name, id = entry.id, "the feeder's start was not answered; its launch goes on with it");
        self.started(record, link, &place, &entry, ask).await.map(Some)
    }

    /// Feeder `id` of `record`'s server once it has declared its thread, or exited.
    async fn declared(&self, record: &FeederRecord, place: &Place, id: u64) -> Result<FeederEntry, String> {
        let path = format!("/feeders/{id}?until=declared");
        let entry = place.control(record, Method::GET, &path, None).await.map_err(String::from)?;
        read_json(&path, &entry)
    }

    /// Briefs the feeder `started` for `record`, as `ask` asked for it.
    async fn started(
        &self,
        record: &FeederRecord,
        link: &Link,
        place: &Place,
        started: &FeederEntry,
        ask: FeederAsk,
    ) -> Result<FeederLaunched, LaunchFailure> {
        if let FeederState::Exited { why } = &started.state {
            return Err(self.failure(record, place, format!("the feeder exited before it declared a thread: {why}")).await.into());
        }
        let brief = match thread(started, ask.thread) {
            Ok(thread) => self.brief_feeder(record, &ask.prompt, place, started, thread).await,
            Err(failed) => Err(self.failure(record, place, failed).await),
        };
        if let Err(error) = brief {
            let error = self.after_failure(record, link, error.into()).await;
            // Cut off, it may have its brief: the next try goes on with it.
            if error.next != AfterFailure::GiveUp {
                return Err(error);
            }
            // A feeder that failed its launch is not left running: its Process holds no identity
            // to release it by.
            if let Err(stopping) = place.control(record, Method::DELETE, &format!("/feeders/{}", started.id), None).await {
                let stopping = String::from(stopping);
                warn!(feeder = %record.name, error = %stopping, "a feeder whose launch failed could not be stopped");
            }
            return Err(error);
        }
        self.state.feeder_asks.forget(&record.name);
        tell_anew(&self.state, &record.name, ask.anew).await;
        Ok(FeederLaunched { feeder: started.id.to_string(), agent: ask.agent })
    }

    /// Starts the feeder in its crew's harness home, `rebuilt` where an earlier try already did.
    async fn start_feeder(
        &self,
        record: &FeederRecord,
        rebuilt: &mut Option<Rebuilt>,
        link: &Link,
    ) -> Result<FeederLaunched, LaunchFailure> {
        let launcher = launcher(&record.harness).ok_or_else(|| format!("no connector launches {}", record.harness))?;
        let role = Self::role(record)?.to_owned();
        if record.environment == self.state.host_direct_environment_name {
            self.on_host(record, || self.state.host_program(FEARNOUGHT))?;
            self.on_host(record, || self.state.host_adapter(&record.harness))?;
        }
        self.state.start_directory(&record.environment, None, Some(&record.vessel), Path::new(&record.cwd)).await?;
        let vessel = self.vessel(record).await?;
        let convoy = vessel.convoy.clone();
        // Held until the feeder is posted: a release of the vessel's last other feeder must not
        // stop the server between its start and this feeder's.
        let lock = self.lock(&record.vessel).await;
        let held = lock.lock().await;
        let place = self.ensure(record).await?;
        let requirement = vessel_reads::requirement(self.state.daemon.lifecycle_reads().as_ref(), &record.vessel)?;
        let Prepared { mut env, adapter, delivered } = self.environment(record, &requirement, &convoy, &role, &place).await?;
        let version =
            launched_version(&self.state, (&convoy, vessel.work()), &record.environment, &record.harness, delivered.as_ref()).await;
        let home = self.state.launched_home(&record.environment, &env, |environment| {
            flotilla_protocol::agent_choice::harness_home(&record.harness, environment)
        });
        let mut brief = TerminalBrief { content: brief_body(&self.state, &record.brief).await?, ..record.brief.clone() };
        let shape = BriefShape::of_seat(&requirement, &role);
        let briefed = BriefedCrew {
            session: launched(&record.name),
            vessel: &vessel,
            seat: CardSeat { role: &role, cwd: &record.cwd, env_ref: &record.environment },
            credential_refs: &requirement.credential_refs,
            shape,
        };
        let assigned = brief.content.clone();
        complete_brief(&self.state, &briefed, &env, &mut brief.content).await;
        if rebuilt.is_none() {
            let agent = match &place.at {
                At::Host { .. } => self.state.vessel_agent(&record.environment, None).await?,
                At::Vessel(agent) => Arc::clone(agent),
            };
            // Its AgentSession is named as the launch, as its earlier launches' were.
            let launching = Launching {
                launch: &record.name,
                vessel: &record.vessel,
                role: &role,
                environment: &record.environment,
                harness: &record.harness,
                shape: &record.shape,
                version: version.as_deref(),
                home: home.as_deref(),
                brief: &assigned,
                notice: restart_notice(&brief.path, added(&assigned, &brief.content)),
            };
            *rebuilt = Some(rebuild_home(&self.state, &launching, agent).await?);
        }
        let (resume, project) = rebuilt
            .as_ref()
            .map_or((None, None), |rebuilt| (rebuilt.resume.as_ref().map(|resumed| resumed.thread.clone()), rebuilt.project()));
        let mut args = Vec::new();
        if let Some(adapter) = &adapter {
            for root in self.roots(record) {
                let vcs = self.state.daemon.vcs_for_env_ref(&record.environment, root.as_path()).await?;
                let prepared = adapter.prepare_feeder(&root, &brief, &env, vcs.as_ref()).await?;
                if root.as_path() == Path::new(&record.cwd) {
                    args = prepared;
                }
            }
        }
        // A new thread is kept where its crew's launch names, as a terminal's is; a resumed one is
        // found by its id.
        let project = project.or_else(|| adapter.as_ref().filter(|_| resume.is_none())?.new_project(&record.name));
        give_account_token(&mut env, &place).await?;
        let resumed = resume.is_some();
        let request = LaunchRequest {
            session: uuid::Uuid::new_v4().to_string(),
            cwd: record.cwd.clone(),
            model: record.model.clone(),
            autonomous: self.autonomous(record, &convoy).await,
            env: env.into_iter().collect(),
            args,
            resume,
            project,
            prompt: None,
        };
        let plan = launcher.launch(&ShapeId::new(&record.shape), &request)?;
        let agent = AgentLaunch {
            adapter: record.harness.clone(),
            model: record.model.clone(),
            stance: TRUSTED_IMPLICIT_STANCE.to_owned(),
            home,
            version,
        };
        let program = match &place.at {
            // A host-direct feeder is the one this host's discovery found, beside its server.
            At::Host { .. } => self.on_host(record, || self.state.host_program(&plan.program))?.display().to_string(),
            At::Vessel(_) => plan.program.clone(),
        };
        let argv: Vec<String> = std::iter::once(program).chain(plan.args).collect();
        let notice = rebuilt.as_ref().and_then(|rebuilt| rebuilt.resume.as_ref()?.notice.clone());
        let prompt =
            notice.unwrap_or_else(|| adapter.map_or_else(|| brief.content.clone(), |adapter| adapter.feeder_prompt(&brief, shape)));
        let body = json!({ "argv": argv, "cwd": record.cwd, "env": plan.env });
        let after = place.feeders(record).await.map_err(String::from)?.iter().map(|entry| entry.id).max().unwrap_or(0);
        let anew = rebuilt.as_ref().and_then(|rebuilt| rebuilt.anew.clone());
        let ask = FeederAsk { after, argv, thread: plan.thread, resumed, prompt, agent, anew };
        self.state.feeder_asks.note(&record.name, &record.environment, ask.clone());
        let started = place.control(record, Method::POST, "/feeders", Some(body)).await.map_err(String::from)?;
        let started: FeederEntry = read_json("/feeders", &started)?;
        drop(held);
        // A thread takes no run until its feeder declares it, which one loading a long conversation does
        // only after a while; the reply waits for that, or for its exit. The vessel's other feeders do not.
        let started = self.declared(record, &place, started.id).await?;
        self.started(record, link, &place, &started, ask).await
    }

    /// Gives the feeder its brief, then identifies its AgentSession with the thread it declared:
    /// a feeder that fails to take its brief, such as one whose resume failed, names no thread.
    async fn brief_feeder(
        &self,
        record: &FeederRecord,
        brief: &str,
        place: &Place,
        started: &FeederEntry,
        thread: String,
    ) -> Result<(), String> {
        let id = brief_id(record);
        let conversations = place.conversations().await?;
        // With no session its thread is never watched, so nothing would read the run's end.
        if record.agent_session.is_some() {
            self.state.feeder_runs.give(&thread, &id, Arc::default());
        }
        run(&conversations, &thread, &id, brief).await.inspect_err(|_| self.state.feeder_runs.gone(&thread))?;
        if let Some(session) = &record.agent_session {
            let sessions = Arc::clone(self.state.daemon.message_primitives().sessions());
            let (session, harness, thread, thread_given) = (session.clone(), record.harness.clone(), thread.clone(), thread.clone());
            let now = flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
            tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || sessions.identify(&session, &harness, &thread, now)))
                .await
                .map_err(|error| error.to_string())
                .flatten()
                // The launch fails, and its feeder is never watched.
                .inspect_err(|_| self.state.feeder_runs.gone(&thread_given))?;
        }
        info!(feeder = %record.name, id = started.id, %thread, "started a feeder on its vessel's Fearnought server");
        Ok(())
    }

    /// What the exit of `record`'s feeder means, `why` as its server says it: see
    /// [`super::agent_exit`].
    async fn exited(&self, record: &FeederRecord, place: &Place, why: &str) -> Result<FeederLiveness, String> {
        let session = record.agent_session.as_deref().map(|session| self.state.daemon.message_primitives().sessions().get(session));
        // Its record is gone, so what it did is not known.
        let Some(session) = session.transpose()?.flatten() else {
            return Ok(FeederLiveness::Exited(format!("{FEEDER_EXITED}: {why}")));
        };
        let did = match session.state().identity().map(|(_, thread)| thread.to_owned()) {
            Some(thread) => {
                let conversations = place.conversations().await?;
                Did::since(&brief_id(record), |before| page(&conversations, &thread, before)).await?
            }
            None => Did::default(),
        };
        let code = exit_code(why);
        if let (Some(code), Some(Err(failure))) = (code, &did.last_turn) {
            if let Some(reason) = self.adapter(record).await?.and_then(|adapter| adapter.classify_exit_failure(code, failure)) {
                return Ok(FeederLiveness::Failed(reason));
            }
        }
        if did.worked {
            return Ok(FeederLiveness::Exited(format!("{FEEDER_EXITED}: {why}")));
        }
        let launches = self.state.daemon.lifecycle_reads().feeders()?.of_vessel(&record.vessel)?;
        let launches = launches
            .into_iter()
            .filter(|launch| launch.home == record.home && launched(&launch.name) == launched(&record.name))
            .filter(|launch| launch.launch_number() <= record.launch_number())
            .map(|launch| (launch.launch_number(), launch))
            .collect();
        if exited_at_every_launch(launches, |launch| {
            // One recorded as unused had a session to say so.
            Ok(Some(launch.name == record.name || launch.exited_unused()))
        })? {
            let exited = code.map_or_else(|| format!("exited ({why})"), |code| format!("exited with code {code}"));
            return Ok(FeederLiveness::Failed(gave_up(&record.harness, &exited, self.last_output(record, place).await?)));
        }
        Ok(FeederLiveness::Exited(format!("{FEEDER_EXITED_UNUSED}: {why}")))
    }

    /// What the vessel's server's log ends with, where its feeders' stderr goes.
    async fn last_output(&self, record: &FeederRecord, place: &Place) -> Result<Option<String>, String> {
        let delivered = match &self.state.credential_store {
            Some(store) => store.ledger_delivery_environment(&record.environment).await?,
            None => Default::default(),
        };
        Ok(last_output(&place.log_tail().await, usize::MAX, delivered.values().map(String::as_str)))
    }

    /// `failed`, with what the server's log ends with.
    async fn failure(&self, record: &FeederRecord, place: &Place, failed: String) -> String {
        match self.last_output(record, place).await {
            Ok(Some(output)) => format!("{failed}; its server's log ends:\n{output}"),
            Ok(None) => failed,
            Err(error) => format!("{failed}; its server's log could not be shown: {error}"),
        }
    }

    /// The adapter of `record`'s harness where it runs, which prepares its workspace.
    async fn adapter(&self, record: &FeederRecord) -> Result<Option<Arc<dyn AgentAdapter>>, String> {
        let access = self.vessel_access(record).await?;
        place_adapter(&self.state, &record.environment, access.as_deref(), &record.harness).await
    }

    /// The directories `record`'s brief is written in: its workspace, and each repository copied.
    fn roots(&self, record: &FeederRecord) -> BTreeSet<ExecutionEnvironmentPath> {
        std::iter::once(&record.cwd).chain(&record.brief.copies).map(ExecutionEnvironmentPath::new).collect()
    }

    /// Removes what preparing `record`'s workspace wrote there.
    async fn clean(&self, record: &FeederRecord) -> Result<(), String> {
        let Some(adapter) = self.adapter(record).await? else { return Ok(()) };
        for root in self.roots(record) {
            adapter.cleanup_feeder(&root, &record.brief).await?;
        }
        Ok(())
    }

    /// [`Self::clean`]s once `record`'s convoy is over, when no launch follows it in its workspace.
    async fn clean_if_over(&self, record: &FeederRecord) -> Result<(), String> {
        let convoy = self.vessel(record).await?.convoy;
        let reads = self.state.daemon.lifecycle_reads();
        // A store read: off the async workers.
        let read = flotilla_schema::reads::carry(move || flotilla_resources::convoy_reads::is_over(reads.as_ref(), &convoy));
        match tokio::task::spawn_blocking(read).await.map_err(|error| error.to_string())?? {
            Some(true) => self.clean(record).await,
            _ => Ok(()),
        }
    }

    /// Keeps the server's log, its feeders' stderr with its own, as an artifact of the vessel's
    /// convoy, since the server's directory goes with it.
    async fn keep_log(&self, record: &FeederRecord, place: &Place) -> Result<(), String> {
        let store = self.state.blob_store.as_ref().ok_or("no blob store")?;
        let log = place.sh(r#"cat "$1/log""#).await?;
        let convoy = self.vessel(record).await?.convoy;
        let digest = store.put_with_media_type(log.as_bytes(), "text/plain").await?;
        let now = flotilla_resources::clock::now();
        let artifact = ArtifactSpec::builder()
            .convoy(convoy)
            .producer(FEARNOUGHT.to_owned())
            .kind(SERVER_LOG.to_owned())
            .subject(record.vessel.clone())
            .digest(digest.as_str().to_owned())
            .size(log.len() as u64)
            .media_type("text/plain".to_owned())
            .recorded_at(now)
            .expires_at(now + chrono::Duration::days(SERVER_LOG_KEPT_DAYS))
            .build();
        let name = format!("fearnought-log-{}", record.name.replace('#', "-"));
        let artifacts: Arc<dyn KindKeyed<Artifact>> = self.state.daemon.resource_reads().keyed();
        match artifacts.create(&self.state.namespace, &InputMeta::builder().name(name).build(), artifact).await {
            // A server stopped again after this feeder keeps the log first kept.
            Ok(_) | Err(ResourceError::Conflict { .. }) => Ok(()),
            Err(error) => {
                store.unwritten(&digest);
                Err(error.to_string())
            }
        }
    }

    /// Lets go of the runs of a feeder that ended, perhaps before its thread was ever watched.
    fn forget_runs(&self, record: &FeederRecord) {
        let Some(session) = &record.agent_session else { return };
        match self.state.daemon.message_primitives().sessions().get(session) {
            Ok(session) => {
                if let Some((_, thread)) = session.as_ref().and_then(|session| session.state().identity()) {
                    self.state.feeder_runs.gone(thread);
                }
            }
            Err(error) => warn!(feeder = %record.name, %error, "an ended feeder's session could not be read for its runs"),
        }
    }

    /// Whether a crew that goes on in `record`'s environment may use what the preludes of its
    /// vessel's server left running: a terminal crew, whose own preludes found it there, or on a host
    /// another vessel's crew. One may where that cannot be read.
    fn shared(&self, record: &FeederRecord) -> bool {
        let others = crew_sessions::live_launches(self.state.daemon.lifecycle_reads().as_ref()).map(|launches| {
            launches.iter().any(|crew| {
                let of_server = crew.feeder().is_some_and(|feeder| feeder.vessel == record.vessel);
                crew.is_agent() && crew.environment() == record.environment && !of_server
            })
        });
        others.unwrap_or_else(|error| {
            warn!(feeder = %record.name, %error, "what the server's preludes left running is kept: who else uses it could not be read");
            true
        })
    }

    /// Stops the vessel's server once it runs no feeder.
    async fn stop_if_idle(&self, record: &FeederRecord) -> Result<(), String> {
        let lock = self.lock(&record.vessel).await;
        let _held = lock.lock().await;
        let place = self.place(&record.environment, &record.vessel).await?;
        match place.feeders(record).await {
            Ok(entries) if entries.iter().any(FeederEntry::live) => return Ok(()),
            // It may run other crews.
            Err(ControlError::Older(older)) => return Err(older),
            Ok(_) | Err(ControlError::Failed(_)) => {}
        }
        if let Err(error) = self.keep_log(record, &place).await {
            warn!(feeder = %record.name, %error, "the vessel's Fearnought server's log could not be kept");
        }
        place.stop(self.shared(record)).await?;
        info!(vessel = %record.vessel, "stopped the vessel's Fearnought server after its last feeder");
        Ok(())
    }
}

#[async_trait]
impl FeederProvider for FearnoughtServers {
    async fn launch(&self, record: &FeederRecord) -> Result<FeederLaunched, LaunchFailure> {
        loop {
            if self.waits.missing(&record.environment).await.is_some() {
                self.wait(record);
                // There meanwhile, it may have been missed by the retry: this try goes on.
                if let Some(missing) = self.waits.missing(&record.environment).await {
                    return Err(LaunchFailure::waits(missing));
                }
            }
            // Refused before its start, it leaves nothing to end. What could not be asked, its start
            // meets and says.
            if let Ok(Some(why)) = self.too_old(record).await {
                return Err(LaunchFailure::refused(why));
            }
            let vessel = self.vessel_access(record).await.ok().flatten();
            let before = connection(&self.state, &record.environment, vessel.as_deref()).await;
            let link = Link { vessel, before };
            let failure = match self.start_continued(record, &link).await {
                Ok(started) => return Ok(started),
                Err(failure) => failure,
            };
            // One that goes on may have its feeder running already.
            if failure.next == AfterFailure::GiveUp || self.state.feeder_asks.of(&record.name).is_none() {
                self.ended(record).await;
            }
            if self.waits.missing(&record.environment).await.is_none() {
                if failure.next == AfterFailure::Wait {
                    // Its agent answered meanwhile: the next look that finds it answering asks for the next try.
                    self.wait(record);
                }
                return Err(failure);
            }
        }
    }

    async fn liveness(&self, record: &FeederRecord, feeder: &str) -> FeederLiveness {
        let place = match self.place(&record.environment, &record.vessel).await {
            Ok(place) => place,
            Err(error) => return FeederLiveness::Unavailable(error),
        };
        match place.feeders(record).await {
            Ok(entries) => match entries.into_iter().find(|entry| entry.id.to_string() == feeder) {
                Some(FeederEntry { state: FeederState::Exited { why }, .. }) => match self.exited(record, &place, &why).await {
                    Ok(exited) => exited,
                    Err(error) => FeederLiveness::Unavailable(format!("what its exited feeder did: {error}")),
                },
                Some(_) => FeederLiveness::Running,
                // A server started again knows none of its predecessor's feeders.
                None => FeederLiveness::ServerGone,
            },
            Err(ControlError::Older(older)) => FeederLiveness::Unavailable(older),
            Err(ControlError::Failed(error)) => match place.running().await {
                Ok(false) => FeederLiveness::ServerGone,
                Ok(true) => FeederLiveness::Unavailable(error),
                Err(unanswered) => FeederLiveness::Unavailable(format!("{error}; {unanswered}")),
            },
        }
    }

    async fn until_ended(&self, record: &FeederRecord, feeder: &str) -> FeederLiveness {
        // Heard from before each try, so that an answer during one is not missed.
        let mut registered = self.state.environment_registered.subscribe();
        let mut answering = self.state.agents_answering.subscribe();
        let mut failures = 0;
        loop {
            registered.mark_unchanged();
            let begun = tokio::time::Instant::now();
            // However the wait ends, what it means is asked: a reply that broke off is the server's
            // exit or its link's.
            if let Err(error) = self.exit(record, feeder).await {
                debug!(feeder = %record.name, %error, "the wait for a feeder's exit broke off");
            }
            let liveness = self.liveness(record, feeder).await;
            if !matches!(liveness, FeederLiveness::Running | FeederLiveness::Unavailable(_)) {
                return liveness;
            }
            // One that held a while was refused by no one: only what fails at once backs off.
            failures = if begun.elapsed() > LOCAL_RETRY_BACKOFF.delay(1) { 1 } else { failures + 1 };
            tokio::select! {
                () = tokio::time::sleep(LOCAL_RETRY_BACKOFF.delay(failures)) => {}
                Ok(()) = registered.changed() => {}
                () = answers(&mut answering, &record.environment) => {}
            }
        }
    }

    async fn ended(&self, record: &FeederRecord) {
        self.state.feeder_asks.forget(&record.name);
        self.forget_runs(record);
        if let Err(error) = self.clean_if_over(record).await {
            warn!(feeder = %record.name, %error, "an ended feeder's brief and settings were not removed from its workspace");
        }
        if let Err(error) = self.stop_if_idle(record).await {
            warn!(feeder = %record.name, %error, "the vessel's Fearnought server could not be stopped after its feeder ended");
        }
    }

    async fn stop(&self, record: &FeederRecord, feeder: &str) -> Result<(), String> {
        let stopping = async {
            delete_feeder(&self.place(&record.environment, &record.vessel).await?, record, feeder).await?;
            self.forget_runs(record);
            if let Err(error) = self.clean(record).await {
                warn!(feeder = %record.name, %error, "a stopped feeder's brief and settings were not removed from its workspace");
            }
            self.stop_if_idle(record).await
        };
        match asked_of(&self.state, &record.environment, stopping).await {
            Ok(()) => Ok(()),
            Err(error) => Err(not_removed(&self.state, &record.environment, error).await),
        }
    }
}

/// Gives the feeder its bound account's token, which the SDK reads from its environment and never
/// from a file it is pointed at, as the terminal's launch does in its shell. The family's other
/// secrets would compete with that token; the feeder keeps its server's own from the harness.
async fn give_account_token(env: &mut Vec<(String, String)>, place: &Place) -> Result<(), String> {
    let Some((_, file)) = env.iter().rev().find(|(key, _)| key == CLAUDE_OAUTH_TOKEN_FILE_ENV).cloned() else { return Ok(()) };
    let token = place.runner().run("cat", &["--", &file], Path::new("/"), &ChannelLabel::Default).await?;
    let token = token.trim();
    if token.is_empty() {
        return Err(CLAUDE_LOGIN_MISSING.to_owned());
    }
    env.retain(|(name, _)| !CLAUDE_CODE_ACCOUNT_STATE.secrets.contains(&name.as_str()));
    env.push((CLAUDE_CODE_OAUTH_TOKEN_ENV.to_owned(), token.to_owned()));
    Ok(())
}

/// Ends `record`'s running feeder on its vessel's server, which tells the engine of its exit: the
/// session is stopped, its crew's work is not.
pub(super) async fn end_feeder(state: &Arc<ControllerRuntimeState>, record: &FeederRecord) -> Result<(), String> {
    let Some(feeder) = record.feeder_id() else { return Ok(()) };
    let host = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
    delete_feeder(&place(state, host, &record.environment, &record.vessel).await?, record, feeder).await
}

async fn delete_feeder(place: &Place, record: &FeederRecord, feeder: &str) -> Result<(), String> {
    match place.control(record, Method::DELETE, &format!("/feeders/{feeder}"), None).await {
        Ok(_) => Ok(()),
        Err(ControlError::Older(older)) => Err(older),
        Err(ControlError::Failed(error)) if place.running().await == Ok(false) => {
            warn!(feeder = %record.name, %error, "its server was already gone");
            Ok(())
        }
        Err(ControlError::Failed(error)) => Err(error),
    }
}

/// Returns as the agent of `environment` answers, or as answers were missed.
async fn answers(answering: &mut broadcast::Receiver<EnvironmentId>, environment: &str) {
    loop {
        match answering.recv().await {
            Ok(answered) if answered.as_str() != environment => {}
            Ok(_) | Err(RecvError::Lagged(_)) => return,
            Err(RecvError::Closed) => std::future::pending().await,
        }
    }
}

/// The thread a started feeder takes its brief on: the one planned for it, or else its first.
fn thread(started: &FeederEntry, planned: Option<String>) -> Result<String, String> {
    let declared = started.threads.iter().map(|declared| declared.thread_id.as_str());
    match planned {
        Some(thread) if declared.clone().any(|declared| declared == thread) => Ok(thread),
        Some(thread) => Err(format!("the feeder declared {:?}, not its thread {thread}", declared.collect::<Vec<_>>())),
        None => declared.clone().next().map(str::to_owned).ok_or_else(|| "the feeder declared no thread".to_owned()),
    }
}

/// Where vessel `vessel`'s server lives in `environment`; `host` starts a host-direct one.
async fn place(
    state: &Arc<ControllerRuntimeState>,
    host: Arc<dyn CommandRunner>,
    environment: &str,
    vessel: &str,
) -> Result<Place, String> {
    let short = format!("{:x}", Sha256::digest(vessel.as_bytes()));
    let short = &short[..16];
    if environment == state.host_direct_environment_name {
        let binary =
            state.daemon.local_environment_bag().and_then(|bag| bag.find_binary(FEARNOUGHT).map(|binary| binary.as_path().to_path_buf()));
        let dir = state.config.state_dir().as_path().join(FEARNOUGHT).join(short);
        return Ok(Place { at: At::Host { runner: host, binary }, dir });
    }
    let access = match state.ssh_host.get(environment) {
        Some(profile) => Some(state.vessel_access(&profile, vessel).await?),
        None => None,
    };
    let agent = state.vessel_agent(environment, access.as_deref()).await?;
    let dir = agent.writable_base().await?.join(FEARNOUGHT).join(short);
    Ok(Place { at: At::Vessel(agent), dir })
}

/// The socket this daemon reaches the conversations of vessel `vessel`'s server at, in
/// `environment`, for its publication and its readers.
pub(super) async fn server_socket(state: &Arc<ControllerRuntimeState>, environment: &str, vessel: &str) -> Result<PathBuf, String> {
    place(state, Arc::new(flotilla_provider_runtime::ProcessCommandRunner), environment, vessel).await?.conversations().await
}

/// How a turn reaches feeder `launch`: as a run of its thread on its vessel's server, queued behind
/// the run the agent is in where the feeder takes that, else steered into it. A feeder that takes
/// no input has no channel.
pub(super) async fn channel(state: &Arc<ControllerRuntimeState>, launch: &FeederRecord) -> Result<Channel, String> {
    let feeder = launch.feeder_id().ok_or_else(|| format!("feeder {} is not running", launch.name))?;
    let session = launch.agent_session.as_deref().ok_or_else(|| format!("feeder {} runs no session", launch.name))?;
    let thread = state
        .daemon
        .message_primitives()
        .sessions()
        .get(session)?
        .and_then(|session| session.state().identity().map(|(_, thread)| thread.to_owned()))
        .ok_or_else(|| format!("feeder {}'s thread is not observed yet", launch.name))?;
    let place = place(state, Arc::new(flotilla_provider_runtime::ProcessCommandRunner), &launch.environment, &launch.vessel).await?;
    let entry = place.feeders(launch).await.map_err(String::from)?.into_iter().find(|entry| entry.id.to_string() == feeder);
    let Some(FeederEntry { state: FeederState::Running { capabilities }, .. }) = entry else {
        return Err(format!("feeder {} is not running on its server", launch.name));
    };
    if !capabilities.input {
        return Err(format!("feeder {} takes no input", launch.name));
    }
    let mode = ["queue", "steer"].into_iter().find(|mode| capabilities.modes.iter().any(|offered| offered == mode));
    Ok(Channel::Fearnought { socket: place.conversations().await?, thread, mode })
}

/// Gives a turn to `thread` as a run with `id` as its message's, in `mode` where the feeder takes one.
/// `taken` is set once the thread shows the run, which a queued one does later. One offered `again`
/// that the thread shows is taken already.
pub(super) async fn run_turn(
    (runs, taken): (&FeederRuns, Arc<AtomicBool>),
    socket: &Path,
    thread: &str,
    id: &str,
    text: &str,
    mode: Option<&str>,
    again: Option<Again>,
) -> TerminalDeliveryOutcome {
    if again.as_ref().is_some_and(|again| again.shown) {
        taken.store(true, Ordering::SeqCst);
        return TerminalDeliveryOutcome::Confirmed;
    }
    let mut input = json!({ "messages": [{ "id": id, "role": "user", "content": text }] });
    if let Some(mode) = mode {
        input["mode"] = Value::from(mode);
    }
    runs.give(thread, id, Arc::clone(&taken));
    let path = format!("/threads/{thread}/run");
    let why = match respond(socket, Method::POST, &path, Some(input)).await {
        Ok((status, _)) if status.is_success() => {
            // Shown before this run was followed, it is not shown again.
            if again.is_some() && !taken.load(Ordering::SeqCst) && shows(socket, thread, id).await.unwrap_or(false) {
                taken.store(true, Ordering::SeqCst);
                runs.refused(thread, id);
            }
            return TerminalDeliveryOutcome::Confirmed;
        }
        Ok((status, body)) => {
            let why = refusal(&path, status, &body);
            // The server gave it to the feeder, or cannot tell whether it did.
            if !matches!(status, StatusCode::GATEWAY_TIMEOUT | StatusCode::SERVICE_UNAVAILABLE) {
                runs.refused(thread, id);
                return TerminalDeliveryOutcome::Deferred(why);
            }
            why
        }
        Err(why) => why,
    };
    runs.refused(thread, id);
    TerminalDeliveryOutcome::Unanswered(why)
}

/// Whether `thread` shows prompt `id`, which its server took: one still listed as given is not read for.
async fn shows(socket: &Path, thread: &str, id: &str) -> Result<bool, String> {
    if unshown(socket, thread).await?.is_some_and(|unshown| unshown.lists(id)) {
        return Ok(false);
    }
    Ok(newest(|before| page(socket, thread, before), &[id.to_owned()], 0).await?.0.is_some())
}

/// The prompts `thread` was given and does not show yet; none from an older server, which does not
/// know the route.
pub(super) async fn unshown(local: &Path, thread: &str) -> Result<Option<Unshown>, String> {
    let path = format!("/threads/{thread}/given");
    let (status, body) = respond(local, Method::GET, &path, None).await?;
    match status {
        StatusCode::NOT_FOUND => Ok(None),
        status if status.is_success() => read_json(&path, &body).map(|unshown: Unshown| unshown.repeats.then_some(unshown)),
        status => Err(refusal(&path, status, &body)),
    }
}

/// The page of `thread`'s events before number `before`.
pub(super) async fn page(local: &Path, thread: &str, before: u64) -> Result<Page, String> {
    page_of(local, thread, before, 500).await
}

/// [`page`], of at least `limit` items or all there are.
pub(super) async fn page_of<T: serde::de::DeserializeOwned>(local: &Path, thread: &str, before: u64, limit: u32) -> Result<T, String> {
    let path = format!("/threads/{thread}/events?before={before}&limit={limit}");
    read_json(&path, &request(local, Method::GET, &path, None).await?)
}

/// `thread`'s events as they come, and how they are written: after number `after` where the server can go on from it.
pub(super) async fn watch(local: &Path, thread: &str, after: Option<u64>) -> Result<(StreamingBody, Encoding), String> {
    let after = after.map(|after| format!("?after={after}")).unwrap_or_default();
    let path = format!("/threads/{thread}/events{after}");
    let client = ReqwestHttpClient::local(local)?;
    let mut request = Request::new(Method::GET, format!("http://fearnought{path}").parse().map_err(|error| format!("{path}: {error}"))?);
    let accept = reqwest::header::HeaderValue::from_static(Encoding::Cbor.sequence_type());
    request.headers_mut().insert(reqwest::header::ACCEPT, accept);
    let response = {
        // The server is a real process: the runtime waits on it as its own work.
        let _busy = rigging_process::busy::busy();
        client.execute_streaming(request, &ChannelLabel::Default).await?
    };
    let kind = response.headers().get(reqwest::header::CONTENT_TYPE).and_then(|kind| kind.to_str().ok());
    let encoding = kind.and_then(Encoding::of_sequence);
    match response.status() {
        status if status.is_success() => {
            let encoding = encoding.ok_or_else(|| format!("{path}: no sequence this build reads"))?;
            Ok((response.into_body(), encoding))
        }
        status => Err(refusal(&path, status, &response.into_body().whole().await?)),
    }
}

/// Posts `text` to `thread` as a user message: a run, queued behind any the agent is in.
pub(super) async fn run(local: &Path, thread: &str, id: &str, text: &str) -> Result<(), String> {
    let input = json!({ "messages": [{ "id": id, "role": "user", "content": text }] });
    request(local, Method::POST, &format!("/threads/{thread}/run"), Some(input)).await.map(drop)
}

/// Reads the JSON the server answered `path` with.
fn read_json<T: serde::de::DeserializeOwned>(path: &str, answer: &[u8]) -> Result<T, String> {
    serde_json::from_slice(answer).map_err(|error| format!("the Fearnought server's answer to {path}: {error}"))
}

async fn request(local: &Path, method: Method, path: &str, body: Option<Value>) -> Result<bytes::Bytes, String> {
    match respond(local, method, path, body).await? {
        (status, body) if status.is_success() => Ok(body),
        (status, body) => Err(refusal(path, status, &body)),
    }
}

fn refusal(path: &str, status: StatusCode, body: &[u8]) -> String {
    format!("{path}: {status} {}", String::from_utf8_lossy(body))
}

/// The server's answer, whatever it is; an error where none came.
async fn respond(local: &Path, method: Method, path: &str, body: Option<Value>) -> Result<(StatusCode, bytes::Bytes), String> {
    let client = ReqwestHttpClient::local(local)?;
    let mut request = Request::new(method, format!("http://fearnought{path}").parse().map_err(|error| format!("{path}: {error}"))?);
    if let Some(body) = body {
        request.headers_mut().insert(reqwest::header::CONTENT_TYPE, reqwest::header::HeaderValue::from_static("application/json"));
        *request.body_mut() = Some(serde_json::to_vec(&body).map_err(|error| error.to_string())?.into());
    }
    // The server is a real process: the runtime waits on it as its own work.
    let _busy = rigging_process::busy::busy();
    let response = HttpClient::execute(&client, request, &ChannelLabel::Default).await?;
    Ok((response.status(), response.into_body()))
}

#[cfg(test)]
mod tests {
    use hegel::generators;

    use super::*;

    // Behaviour: a server that has exited reads as gone whether or not its parent has collected it,
    // and one that runs reads as running. The server is this test's child, so nothing else can
    // collect it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_that_has_exited_is_gone_before_it_is_collected() {
        let dir = tempfile::tempdir().expect("a directory");
        let runner = Arc::new(flotilla_provider_runtime::ProcessCommandRunner);
        let place = Place { at: At::Host { runner, binary: Some(FEARNOUGHT.into()) }, dir: dir.path().to_owned() };
        let mut server = std::process::Command::new("sleep").arg("600").spawn().expect("a process");
        std::fs::write(dir.path().join("pid"), server.id().to_string()).expect("its id");
        assert_eq!(place.running().await, Ok(true));

        server.kill().expect("end it");
        // SAFETY: `ended` is a valid place for what `waitid` reports.
        let waited = unsafe {
            let mut ended = std::mem::zeroed::<libc::siginfo_t>();
            libc::waitid(libc::P_PID, server.id() as libc::id_t, &mut ended, libc::WEXITED | libc::WNOWAIT)
        };
        assert_eq!(waited, 0, "it has exited, and is left uncollected");
        assert_eq!(place.running().await, Ok(false), "not collected");
        server.wait().expect("collect it");
        assert_eq!(place.running().await, Ok(false), "collected");
    }

    // Behaviour (#5410): a feeder's agent did something only where its thread shows work after its
    // own launch's brief: what a resumed thread replays from before it, and a turn that failed or
    // was cancelled, are not work. Its failure is its last turn's: one that a later turn followed
    // is over, and its feeder's exit is not one. Neither depends on how the thread is paged.
    // Covers threads with and without the brief, empty ones, failed turns with and without a turn
    // after them, and pages from one event to all.
    #[hegel::test(test_cases = 1000)]
    fn only_what_follows_its_own_brief_is_a_launchs_work(tc: hegel::TestCase) {
        // Each event, whether it is work, and how it leaves the last turn, if it says.
        let kinds = [
            (json!({ "type": "TextMessageStart", "messageId": "other", "role": "user" }), false, None),
            (json!({ "type": "StateSnapshot", "key": "status", "snapshot": "running" }), false, None),
            (json!({ "type": "RunStarted", "runId": "r" }), false, Some(Ok(()))),
            (json!({ "type": "RunError", "message": "stopped" }), false, Some(Err("stopped"))),
            (json!({ "type": "RunError", "message": "logged out" }), false, Some(Err("logged out"))),
            (json!({ "type": "RunError", "message": "exited", "code": FEEDER_EXITED_CODE }), false, None),
            (json!({ "type": "RunFinished", "runId": "r", "outcome": { "type": "cancelled" } }), false, None),
            (json!({ "type": "TextMessageStart", "messageId": "a", "role": "assistant" }), true, None),
            (json!({ "type": "ToolCallStart", "toolCallId": "c", "toolCallName": "Bash" }), true, None),
            (json!({ "type": "RunFinished", "runId": "r" }), true, None),
        ];
        let some = |most: usize| -> Vec<usize> {
            tc.draw(generators::vecs(generators::integers::<usize>().min_value(0).max_value(kinds.len() - 1)).max_size(most))
        };
        let (replayed, since) = (some(12), some(12));
        let briefed = tc.draw(generators::booleans());
        let mut written: Vec<Value> = replayed.iter().map(|kind| kinds[*kind].0.clone()).collect();
        if briefed {
            written.push(json!({ "type": "TextMessageStart", "messageId": "brief", "role": "user" }));
            written.extend(since.iter().map(|kind| kinds[*kind].0.clone()));
        }
        let events: Vec<Event> = written.into_iter().map(|event| serde_json::from_value(event).expect("a contract event")).collect();
        let size = tc.draw(generators::integers::<usize>().min_value(1).max_value(12));
        // Event n of the thread has sequence number n + 1.
        let page = |before: u64| {
            let end = usize::try_from(before - 1).unwrap_or(usize::MAX).min(events.len());
            let start = end.saturating_sub(size);
            std::future::ready(Ok(Page { events: events[start..end].to_vec(), earlier_items: 0, oldest_seq: start as u64 + 1 }))
        };
        let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
        let did = runtime.block_on(Did::since("brief", page)).expect("the pages are read");
        let since = if briefed { since } else { Vec::new() };
        let last_turn = since.iter().rev().find_map(|kind| kinds[*kind].2);
        let expected =
            Did { worked: since.iter().any(|kind| kinds[*kind].1), last_turn: last_turn.map(|turn| turn.map_err(str::to_owned)) };
        assert_eq!(did, expected);
    }
}
