//! Each vessel's Fearnought server, started on demand before its first feeder launches and stopped
//! once its last feeder is gone, and the feeders the Process controller runs on it.
//!
//! - **Where it runs.** A host-direct vessel's server runs on this host, from the `fearnought` its
//!   discovery found; a provisioned vessel's runs aboard, from the one on the vessel's PATH,
//!   started through its vessel agent and reached through the agent's `fearnought` socket.
//! - **What marks it.** Its directory holds its socket, its process id and its log; nothing about
//!   it is stored. Whether it runs is asked of its socket, then of its process.
//! - **A feeder.** Its program is its connector's launch of the shape; its environment is the
//!   role's agent material and the crew's identity. A thread the host chooses is known before
//!   launch; any other is read from the feeder's declared threads. Its AgentSession is identified
//!   with the thread, and its brief is the conversation's first run.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use flotilla_agent::{
    account_access::{declared_account_access, CLAUDE_OAUTH_TOKEN_FILE_ENV},
    adapter::may_run_unattended,
};
use flotilla_agent_connector::{LaunchRequest, ShapeId};
use flotilla_environment::environment::VesselAgent;
use flotilla_protocol::agent_choice::{launcher, FEARNOUGHT};
use flotilla_provider_runtime::{ChannelLabel, CommandRunner, HttpClient, ReqwestHttpClient};
use flotilla_provisioning::engine::{
    feeder_actuator::{FeederLiveness, FeederProvider},
    terminal_actuator::LaunchFailure,
};
use flotilla_resources::{feeder_records::FeederRecord, TerminalBrief};
use reqwest::{Method, Request};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tracing::{info, warn};

use super::{
    access_layer::{deliver_access, deliver_host_account, AccessDelivered, AccessLaunch},
    account_access::AccountLaunch,
    state::ControllerRuntimeState,
};
use crate::blob_store::{BlobDigest, BlobStore};

/// How long a server just started has to answer on its socket, and a feeder to declare the thread
/// the harness picked. Both are real processes, so these wait in real time.
const SERVER_READY_WITHIN: Duration = Duration::from_secs(10);
const THREAD_DECLARED_WITHIN: Duration = Duration::from_secs(30);
const POLL_EVERY: Duration = Duration::from_millis(50);

/// What a feeder's server says of it, from `GET /feeders`.
#[derive(Clone, Debug, Deserialize)]
pub(super) struct FeederEntry {
    pub id: u64,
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
    Running {},
    Exited { why: String },
}

impl FeederEntry {
    pub fn live(&self) -> bool {
        !matches!(self.state, FeederState::Exited { .. })
    }
}

/// Why a feeder ended, as the server says: an exit with status 0, and a stop, are clean.
fn exit_liveness(why: &str) -> FeederLiveness {
    match why {
        "exit status: 0" | "it was stopped" => FeederLiveness::Exited,
        why => FeederLiveness::Failed(format!("the feeder exited: {why}")),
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
    fn socket(&self) -> PathBuf {
        self.dir.join("s")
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

    /// The socket this daemon reaches the server at.
    async fn local(&self) -> Result<PathBuf, String> {
        match &self.at {
            At::Host { .. } => Ok(self.socket()),
            At::Vessel(agent) => agent.fearnought_socket(&self.socket()).await,
        }
    }

    async fn sh(&self, script: &str) -> Result<String, String> {
        let dir = self.dir.display().to_string();
        let program = self.program()?.display().to_string();
        self.runner().run("sh", &["-c", script, "fearnought", &dir, &program], Path::new("/"), &ChannelLabel::Default).await
    }

    /// Starts the server detached in its directory, recording its process id.
    async fn start(&self) -> Result<(), String> {
        let script = r#"set -e
mkdir -p "$1" && chmod 700 "$1" && rm -f "$1/s"
nohup "$2" serve --socket "$1/s" </dev/null >"$1/log" 2>&1 &
echo $! >"$1/pid""#;
        self.sh(script).await.map(drop)
    }

    /// Whether its recorded process still runs.
    async fn running(&self) -> bool {
        self.sh(r#"kill -0 "$(cat "$1/pid")" 2>/dev/null"#).await.is_ok()
    }

    /// Ends the server and removes its directory.
    async fn stop(&self) -> Result<(), String> {
        self.sh(r#"kill "$(cat "$1/pid" 2>/dev/null)" 2>/dev/null; rm -rf "$1""#).await.map(drop)
    }
}

/// This host's vessels' Fearnought servers.
pub(super) struct FearnoughtServers {
    state: Arc<ControllerRuntimeState>,
    /// What starts a host-direct vessel's server: a real process runner, as its server outlives
    /// every command.
    host: Arc<dyn CommandRunner>,
    /// Serialises the start and stop of each vessel's server.
    vessels: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl FearnoughtServers {
    pub(super) fn new(state: Arc<ControllerRuntimeState>, host: Arc<dyn CommandRunner>) -> Self {
        Self { state, host, vessels: Mutex::default() }
    }

    async fn place(&self, environment: &str, vessel: &str) -> Result<Place, String> {
        place(&self.state, Arc::clone(&self.host), environment, vessel).await
    }

    async fn lock(&self, vessel: &str) -> Arc<Mutex<()>> {
        Arc::clone(self.vessels.lock().await.entry(vessel.to_owned()).or_default())
    }

    /// The vessel's server's socket, starting the server if none answers. Its caller holds the
    /// vessel's lock.
    async fn ensure(&self, record: &FeederRecord) -> Result<(Place, PathBuf), String> {
        let place = self.place(&record.environment, &record.vessel).await?;
        let local = place.local().await?;
        if feeders(&local).await.is_ok() {
            return Ok((place, local));
        }
        place.start().await?;
        let deadline = std::time::Instant::now() + SERVER_READY_WITHIN;
        loop {
            match feeders(&local).await {
                Ok(_) => {
                    info!(vessel = %record.vessel, socket = %place.socket().display(), "started the vessel's Fearnought server");
                    return Ok((place, local));
                }
                Err(error) if std::time::Instant::now() >= deadline => {
                    return Err(format!("the vessel's Fearnought server did not answer: {error}"));
                }
                Err(_) => real_sleep(POLL_EVERY).await,
            }
        }
    }

    /// The crew's role, from its process's name: `feeder-<vessel>-<role>`.
    fn role(record: &FeederRecord) -> Result<&str, String> {
        let process = flotilla_resources::feeder_records::launched(&record.name);
        process
            .strip_prefix(&format!("feeder-{}-", record.vessel))
            .ok_or_else(|| format!("feeder {} names no role aboard its vessel", record.name))
    }

    /// The feeder's environment: the role's agent material and the crew's identity.
    async fn environment(
        &self,
        record: &FeederRecord,
        convoy: &str,
        role: &str,
        place: &Place,
    ) -> Result<BTreeMap<String, String>, String> {
        let namespace = self.state.namespace.clone();
        let requirement =
            flotilla_crew::reconcilers::vessel::vessel_requirement(&self.state.daemon.resource_backend(), &namespace, &record.vessel)
                .await?;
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
        let access = declared_account_access(&record.harness);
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
                    carries_harness: true,
                };
                deliver_access(&self.state, &launch, Arc::clone(agent), &env).await?
            }
        };
        env.retain(|(key, _)| !delivered.environment.iter().any(|(name, _)| name == key));
        env.extend(delivered.environment);
        // The SDK reads the account's OAuth token from its environment, never from a file it is
        // pointed at.
        if let Some((_, file)) = env.iter().find(|(key, _)| key == CLAUDE_OAUTH_TOKEN_FILE_ENV).cloned() {
            let token = place.runner().run("cat", &["--", &file], Path::new("/"), &ChannelLabel::Default).await?;
            env.push(("CLAUDE_CODE_OAUTH_TOKEN".into(), token.trim().to_owned()));
        }
        env.extend([
            ("FLOTILLA_CREW_ID".to_string(), record.name.clone()),
            ("FLOTILLA_CONVOY".to_string(), convoy.to_owned()),
            ("FLOTILLA_VESSEL".to_string(), record.vessel.clone()),
            ("FLOTILLA_CREW_ROLE".to_string(), role.to_owned()),
            ("FLOTILLA_NAMESPACE".to_string(), namespace.clone()),
        ]);
        Ok(env.into_iter().collect())
    }

    /// Whether a crew of `convoy` aboard `record`'s vessel runs its tools without asking.
    async fn autonomous(&self, record: &FeederRecord, convoy: &str) -> bool {
        let context = flotilla_resources::TerminalCrewContext {
            namespace: self.state.namespace.clone(),
            convoy: convoy.to_owned(),
            vessel_ref: record.vessel.clone(),
        };
        let grants = super::terminal::fulfilment_grants_for_terminal(&self.state.daemon.resource_backend(), &context).await;
        may_run_unattended(grants.as_ref())
    }

    /// The convoy `record`'s vessel serves.
    async fn convoy(&self, record: &FeederRecord) -> Result<String, String> {
        let reads = self.state.daemon.lifecycle_reads();
        let vessel = record.vessel.clone();
        // A store read: off the async workers.
        let found = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.vessels()?.get(&vessel, None)))
            .await
            .map_err(|error| error.to_string())??;
        found.map(|vessel| vessel.convoy).ok_or_else(|| format!("vessel {} is not held", record.vessel))
    }

    /// The brief's body: its artifact's, from this host's blob store, where it names one.
    async fn brief(&self, brief: &TerminalBrief) -> Result<String, String> {
        let Some(digest) = &brief.artifact_digest else { return Ok(brief.content.clone()) };
        let store = self.state.blob_store.as_ref().ok_or("brief blob store unavailable")?;
        let digest = BlobDigest::parse(digest)?;
        let body = store.get(&digest).await?.ok_or_else(|| format!("brief artifact blob {} is unavailable", digest.as_str()))?;
        String::from_utf8(body).map_err(|error| format!("brief artifact is not UTF-8: {error}"))
    }

    async fn start_feeder(&self, record: &FeederRecord) -> Result<String, String> {
        let launcher = launcher(&record.harness).ok_or_else(|| format!("no connector launches {}", record.harness))?;
        let role = Self::role(record)?.to_owned();
        let convoy = self.convoy(record).await?;
        // Held until the feeder is posted: a release of the vessel's last other feeder must not
        // stop the server between its start and this feeder's.
        let lock = self.lock(&record.vessel).await;
        let held = lock.lock().await;
        let (place, local) = self.ensure(record).await?;
        let env = self.environment(record, &convoy, &role, &place).await?;
        let request = LaunchRequest {
            session: uuid::Uuid::new_v4().to_string(),
            cwd: record.cwd.clone(),
            model: record.model.clone(),
            autonomous: self.autonomous(record, &convoy).await,
            env,
            args: Vec::new(),
        };
        let plan = launcher.launch(&ShapeId::new(&record.shape), &request)?;
        let program = match &place.at {
            // A host-direct feeder is the one this host's discovery found, beside its server.
            At::Host { .. } => {
                let bag = self.state.daemon.local_environment_bag().ok_or("this host's discovery is unavailable")?;
                bag.find_binary(&plan.program)
                    .ok_or_else(|| format!("`{}` is not on this host's PATH", plan.program))?
                    .as_path()
                    .display()
                    .to_string()
            }
            At::Vessel(_) => plan.program.clone(),
        };
        let argv: Vec<String> = std::iter::once(program).chain(plan.args).collect();
        let body = json!({ "argv": argv, "cwd": record.cwd, "env": plan.env });
        let started: FeederEntry = request_json(&local, Method::POST, "/feeders", Some(body)).await?;
        drop(held);
        let thread = match plan.thread {
            Some(thread) => thread,
            None => self.declared_thread(&local, started.id).await?,
        };
        if let Some(session) = &record.agent_session {
            let sessions = Arc::clone(self.state.daemon.message_primitives().sessions());
            let (session, harness, thread) = (session.clone(), record.harness.clone(), thread.clone());
            let now = flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
            tokio::task::spawn_blocking(move || sessions.identify(&session, &harness, &thread, now))
                .await
                .map_err(|error| error.to_string())??;
        }
        let brief = self.brief(&record.brief).await?;
        run(&local, &thread, &format!("{}-brief", record.name), &brief).await?;
        info!(feeder = %record.name, id = started.id, %thread, "started a feeder on its vessel's Fearnought server");
        Ok(started.id.to_string())
    }

    /// The thread feeder `id` declared, once it has.
    async fn declared_thread(&self, local: &Path, id: u64) -> Result<String, String> {
        let deadline = std::time::Instant::now() + THREAD_DECLARED_WITHIN;
        loop {
            let entry = feeders(local).await?.into_iter().find(|entry| entry.id == id).ok_or_else(|| format!("feeder {id} is gone"))?;
            if let Some(thread) = entry.threads.first() {
                return Ok(thread.thread_id.clone());
            }
            if let FeederState::Exited { why } = &entry.state {
                return Err(format!("the feeder exited before it declared a thread: {why}"));
            }
            if std::time::Instant::now() >= deadline {
                return Err("the feeder declared no thread".into());
            }
            real_sleep(POLL_EVERY).await;
        }
    }

    /// Stops the vessel's server once it runs no feeder.
    async fn stop_if_idle(&self, record: &FeederRecord) -> Result<(), String> {
        let lock = self.lock(&record.vessel).await;
        let _held = lock.lock().await;
        let place = self.place(&record.environment, &record.vessel).await?;
        let local = place.local().await?;
        if let Ok(entries) = feeders(&local).await {
            if entries.iter().any(FeederEntry::live) {
                return Ok(());
            }
        }
        place.stop().await?;
        info!(vessel = %record.vessel, "stopped the vessel's Fearnought server after its last feeder");
        Ok(())
    }
}

#[async_trait]
impl FeederProvider for FearnoughtServers {
    async fn launch(&self, record: &FeederRecord) -> Result<String, LaunchFailure> {
        self.start_feeder(record).await.map_err(LaunchFailure::refused)
    }

    async fn liveness(&self, record: &FeederRecord, feeder: &str) -> FeederLiveness {
        let place = match self.place(&record.environment, &record.vessel).await {
            Ok(place) => place,
            Err(error) => return FeederLiveness::Unavailable(error),
        };
        let local = match place.local().await {
            Ok(local) => local,
            Err(error) => return FeederLiveness::Unavailable(error),
        };
        match feeders(&local).await {
            Ok(entries) => match entries.into_iter().find(|entry| entry.id.to_string() == feeder) {
                Some(FeederEntry { state: FeederState::Exited { why }, .. }) => exit_liveness(&why),
                Some(_) => FeederLiveness::Running,
                // A server started again knows none of its predecessor's feeders.
                None => FeederLiveness::ServerGone,
            },
            Err(_) if !place.running().await => FeederLiveness::ServerGone,
            Err(error) => FeederLiveness::Unavailable(error),
        }
    }

    async fn ended(&self, record: &FeederRecord) {
        if let Err(error) = self.stop_if_idle(record).await {
            warn!(feeder = %record.name, %error, "the vessel's Fearnought server could not be stopped after its feeder ended");
        }
    }

    async fn stop(&self, record: &FeederRecord, feeder: &str) -> Result<(), String> {
        let place = self.place(&record.environment, &record.vessel).await?;
        let local = place.local().await?;
        match request(&local, Method::DELETE, &format!("/feeders/{feeder}"), None).await {
            Ok(_) => {}
            Err(error) if !place.running().await => warn!(feeder = %record.name, %error, "its server was already gone"),
            Err(error) => return Err(error),
        }
        self.stop_if_idle(record).await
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
        Some(profile) => Some(state.vessel_access(profile, vessel).await?),
        None => None,
    };
    let agent = state.vessel_agent(environment, access.as_deref()).await?;
    let dir = agent.writable_base().await?.join(FEARNOUGHT).join(short);
    Ok(Place { at: At::Vessel(agent), dir })
}

/// The socket this daemon reaches vessel `vessel`'s server at, in `environment`, for its
/// publication.
pub(super) async fn server_socket(state: &Arc<ControllerRuntimeState>, environment: &str, vessel: &str) -> Result<PathBuf, String> {
    place(state, Arc::new(flotilla_provider_runtime::ProcessCommandRunner), environment, vessel).await?.local().await
}

/// Sleeps in real time, as the runtime's own work: the server is a real process, and a paused
/// clock must not jump past it.
async fn real_sleep(duration: Duration) {
    let _ = tokio::task::spawn_blocking(move || std::thread::sleep(duration)).await;
}

/// The server's feeders.
pub(super) async fn feeders(local: &Path) -> Result<Vec<FeederEntry>, String> {
    request_json(local, Method::GET, "/feeders", None).await
}

/// Posts `text` to `thread` as a user message: a run, queued behind any the agent is in.
pub(super) async fn run(local: &Path, thread: &str, id: &str, text: &str) -> Result<(), String> {
    let input = json!({ "messages": [{ "id": id, "role": "user", "content": text }] });
    request(local, Method::POST, &format!("/threads/{thread}/run"), Some(input)).await.map(drop)
}

async fn request_json<T: serde::de::DeserializeOwned>(local: &Path, method: Method, path: &str, body: Option<Value>) -> Result<T, String> {
    let body = request(local, method, path, body).await?;
    serde_json::from_slice(&body).map_err(|error| format!("the Fearnought server's answer to {path}: {error}"))
}

async fn request(local: &Path, method: Method, path: &str, body: Option<Value>) -> Result<bytes::Bytes, String> {
    let client = ReqwestHttpClient::local(local)?;
    let mut request = Request::new(method, format!("http://fearnought{path}").parse().map_err(|error| format!("{path}: {error}"))?);
    if let Some(body) = body {
        request.headers_mut().insert(reqwest::header::CONTENT_TYPE, reqwest::header::HeaderValue::from_static("application/json"));
        *request.body_mut() = Some(serde_json::to_vec(&body).map_err(|error| error.to_string())?.into());
    }
    // The server is a real process: the runtime waits on it as its own work.
    let _busy = rigging_process::busy::busy();
    let response = HttpClient::execute(&client, request, &ChannelLabel::Default).await?;
    if !response.status().is_success() {
        return Err(format!("{path}: {} {}", response.status(), String::from_utf8_lossy(response.body())));
    }
    Ok(response.into_body())
}
