//! Each vessel's Fearnought server, started on demand before its first feeder launches and stopped
//! once its last feeder is gone, and the feeders the Process controller runs on it.
//!
//! - **Where it runs.** A host-direct vessel's server runs on this host, from the `fearnought` its
//!   discovery found; a provisioned vessel's runs aboard, from the one on the vessel's PATH,
//!   started through its vessel agent and reached through the agent's `fearnought` socket.
//! - **What marks it.** Its directory holds its socket, its process id and its log; nothing about
//!   it is stored. Whether it runs is asked of its socket, then of its process. Its log, where its
//!   feeders' stderr goes, is kept as an artifact of its vessel's convoy when it stops, as it does
//!   after its last feeder, a failed launch's included.
//! - **A feeder.** Its program is its connector's launch of the shape; its environment is the
//!   role's agent material and the crew's identity. Its launch returns once the feeder has
//!   declared its thread: the one the host chose, where it chose one. Its AgentSession is
//!   identified with the thread, and its brief is the conversation's first run.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
};

use async_trait::async_trait;
use flotilla_agent::{
    account_access::CLAUDE_OAUTH_TOKEN_FILE_ENV,
    adapter::{may_run_unattended, TRUSTED_IMPLICIT_STANCE},
};
use flotilla_agent_connector::{LaunchRequest, ShapeId};
use flotilla_capability_contract::SessionCapabilitySource;
use flotilla_crew::crew_capabilities::{kept_promises, seat_card, CardSeat};
use flotilla_environment::environment::VesselAgent;
use flotilla_protocol::agent_choice::{launcher, FEARNOUGHT};
use flotilla_provider_runtime::{ChannelLabel, CommandRunner, HttpClient, ReqwestHttpClient};
use flotilla_provisioning::engine::{
    feeder_actuator::{FeederLaunched, FeederLiveness, FeederProvider},
    terminal_actuator::LaunchFailure,
};
use flotilla_resources::{
    feeder_records::FeederRecord, terminal_records::AgentLaunch, vessel_reads, vessel_records::VesselRecord, Artifact, ArtifactSpec,
    InputMeta, ResourceError, TerminalBrief,
};
use flotilla_store::kind_ports::KindKeyed;
use reqwest::{Method, Request};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tracing::{info, warn};

use super::{
    access_layer::{deliver_access, deliver_host_account, AccessDelivered, AccessLaunch},
    account_access::AccountLaunch,
    credentials::RuntimeSessionCapabilities,
    feeder_runs::FeederRuns,
    primitives::Channel,
    restore::{log_fresh_thread, rebuild_home, Launching, Rebuilt},
    state::ControllerRuntimeState,
    terminal::placed_harness_version,
};
use crate::{
    blobs::{BlobDigest, BlobStore},
    kind_reads::card_records,
};

/// The kind of the artifact a stopped server's log is kept as, and for how long.
const SERVER_LOG: &str = "server-log";
const SERVER_LOG_KEPT_DAYS: i64 = 30;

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

    /// Starts the server detached in its directory, recording its process id, and returns once it
    /// listens on its socket, or fails if it exits first or does not within 10s. The wait runs in
    /// the script, so the runtime waits on it as on any child.
    ///
    /// The server carries its directory in its environment, as everything it starts inherits it,
    /// so a server that was lost is reaped whole before another starts: a harness left running
    /// would hold the thread a relaunch resumes.
    async fn start(&self) -> Result<(), String> {
        let script = format!(
            r#"set -e
{REAP}
mkdir -p "$1" && chmod 700 "$1" && rm -f "$1/s"
reap "$1"
FLOTILLA_FEARNOUGHT_SERVER="$1" nohup "$2" serve --socket "$1/s" </dev/null >"$1/log" 2>&1 &
echo $! >"$1/pid"
tries=200
until [ -S "$1/s" ]; do
    if ! kill -0 "$(cat "$1/pid")" 2>/dev/null || [ "$tries" -eq 0 ]; then cat "$1/log" >&2; exit 1; fi
    tries=$((tries - 1))
    sleep 0.05
done"#
        );
        self.sh(&script).await.map(drop)
    }

    /// The end of its log, where its feeders' stderr goes: what a feeder that failed said last.
    async fn log_tail(&self) -> String {
        self.sh(r#"tail -n 20 "$1/log""#).await.unwrap_or_else(|error| format!("its log is unreadable: {error}"))
    }

    /// `failed`, with what the server's log ends with.
    async fn failure(&self, failed: String) -> String {
        format!("{failed}; its server's log ends:\n{}", self.log_tail().await.trim_end())
    }

    /// Whether its recorded process still runs, as its place answers.
    async fn running(&self) -> Result<bool, String> {
        let answer = self.sh(r#"if kill -0 "$(cat "$1/pid")" 2>/dev/null; then echo running; else echo gone; fi"#).await?;
        match answer.trim() {
            "running" => Ok(true),
            "gone" => Ok(false),
            answer => Err(format!("whether the server runs was answered {answer:?}")),
        }
    }

    /// Ends the server, with whatever it started, and removes its directory. The recorded process
    /// is also signalled, as before #4742, for a server started before servers carried their mark.
    async fn stop(&self) -> Result<(), String> {
        self.sh(&format!("{REAP}\nkill \"$(cat \"$1/pid\" 2>/dev/null)\" 2>/dev/null\nreap \"$1\"; rm -rf \"$1\"")).await.map(drop)
    }
}

/// Shell defining `reap DIR`: ends every process that carries the server directory `DIR` in its
/// environment (the server, its feeders and their harnesses), waiting up to 5s before killing
/// what remains; a process gone before its signal is no failure, under the caller's `set -e`.
/// It names processes by that mark, never by a recorded process id, which a process started
/// since may hold. Without `/proc` it ends nothing.
const REAP: &str = r#"reap() {
    [ -d /proc/self ] || return 0
    tries=100
    while :; do
        left=
        for d in /proc/[0-9]*; do
            if { tr '\0' '\n' <"$d/environ"; } 2>/dev/null | grep -qxF "FLOTILLA_FEARNOUGHT_SERVER=$1"; then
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

/// This host's vessels' Fearnought servers.
pub(super) struct FearnoughtServers {
    state: Arc<ControllerRuntimeState>,
    /// What starts a host-direct vessel's server: a real process runner, as its server outlives
    /// every command.
    host: Arc<dyn CommandRunner>,
    /// Serialises the start and stop of each vessel's server.
    vessels: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// The launches waiting for each environment this daemon has yet to take up.
    waiting: std::sync::Mutex<HashMap<String, BTreeSet<String>>>,
}

impl FearnoughtServers {
    pub(super) fn new(state: Arc<ControllerRuntimeState>, host: Arc<dyn CommandRunner>) -> Self {
        Self { state, host, vessels: Mutex::default(), waiting: std::sync::Mutex::default() }
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, HashMap<String, BTreeSet<String>>> {
        self.waiting.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn taken_up(&self, environment: &str) -> bool {
        environment == self.state.host_direct_environment_name
            || self.state.ssh_host.contains_key(environment)
            || self.state.provisioned_environments.lock().await.values().any(|active| active.handle.id().as_str() == environment)
    }

    /// Asks on `rechecks` for the next try of each launch that waited for an environment, as this
    /// daemon takes it up. Ends once the controller has stopped.
    pub(super) async fn retry_on_take_up(self: Arc<Self>, rechecks: tokio::sync::mpsc::Sender<String>) {
        let mut registered = self.state.environment_registered.subscribe();
        while registered.changed().await.is_ok() {
            let environments = self.waiting().keys().cloned().collect::<Vec<_>>();
            for environment in environments {
                if !self.taken_up(&environment).await {
                    continue;
                }
                let launches = self.waiting().remove(&environment).unwrap_or_default();
                for launch in launches {
                    if rechecks.send(launch).await.is_err() {
                        return;
                    }
                }
            }
        }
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
        place.start().await.map_err(|error| format!("the vessel's Fearnought server did not start: {error}"))?;
        feeders(&local).await.map_err(|error| format!("the vessel's Fearnought server did not answer: {error}"))?;
        info!(vessel = %record.vessel, socket = %place.socket().display(), "started the vessel's Fearnought server");
        Ok((place, local))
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
        let requirement = vessel_reads::requirement(self.state.daemon.lifecycle_reads().as_ref(), &record.vessel)?;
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
        let grants = super::terminal::fulfilment_grants_for_terminal(&card_records(&self.state.daemon.resource_reads()), &context).await;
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

    /// The brief's body: its artifact's, from this host's blob store, where it names one.
    async fn brief(&self, brief: &TerminalBrief) -> Result<String, String> {
        let Some(digest) = &brief.artifact_digest else { return Ok(brief.content.clone()) };
        let store = self.state.blob_store.as_ref().ok_or("brief blob store unavailable")?;
        let digest = BlobDigest::parse(digest)?;
        let body = store.get(&digest).await?.ok_or_else(|| format!("brief artifact blob {} is unavailable", digest.as_str()))?;
        String::from_utf8(body).map_err(|error| format!("brief artifact is not UTF-8: {error}"))
    }

    /// Starts the feeder on the thread of its crew's earlier launch where there is one, and on a
    /// new thread when there is none or the harness cannot continue it: a resume that fails (its
    /// transcript lost, its thread still held) leaves the crew working as before #4742.
    async fn start_continued(&self, record: &FeederRecord) -> Result<FeederLaunched, String> {
        let mut rebuilt = None;
        let error = match self.start_feeder(record, &mut rebuilt).await {
            Ok(launched) => return Ok(launched),
            Err(error) => error,
        };
        let Some(home) = &mut rebuilt else { return Err(error) };
        let Some(resumed) = home.resume.take() else { return Err(error) };
        let reason = format!("{}:{} could not be resumed: {error}", record.harness, resumed.thread);
        log_fresh_thread(&record.name, &record.harness, home.conversation.as_ref(), &reason);
        self.start_feeder(record, &mut rebuilt).await
    }

    /// Starts the feeder in its crew's harness home, `rebuilt` where an earlier try already did.
    async fn start_feeder(&self, record: &FeederRecord, rebuilt: &mut Option<Rebuilt>) -> Result<FeederLaunched, String> {
        let launcher = launcher(&record.harness).ok_or_else(|| format!("no connector launches {}", record.harness))?;
        let role = Self::role(record)?.to_owned();
        self.state.start_directory(&record.environment, None, Some(&record.vessel), Path::new(&record.cwd)).await?;
        let vessel = self.vessel(record).await?;
        let convoy = vessel.convoy.clone();
        // Held until the feeder is posted: a release of the vessel's last other feeder must not
        // stop the server between its start and this feeder's.
        let lock = self.lock(&record.vessel).await;
        let held = lock.lock().await;
        let (place, local) = self.ensure(record).await?;
        let env = self.environment(record, &convoy, &role, &place).await?;
        let reads = self.state.daemon.resource_reads();
        let version = placed_harness_version(&reads, &self.state.namespace, &convoy, Some(vessel.work()), &record.harness).await;
        let declared: Vec<(String, String)> = env.clone().into_iter().collect();
        let home = self.state.launched_home(&record.environment, &declared, |environment| {
            flotilla_protocol::agent_choice::harness_home(&record.harness, environment)
        });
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
            };
            *rebuilt = Some(rebuild_home(&self.state, &launching, agent).await);
        }
        let (resume, project) = rebuilt
            .as_ref()
            .map_or((None, None), |rebuilt| (rebuilt.resume.as_ref().map(|resumed| resumed.thread.clone()), rebuilt.project()));
        let request = LaunchRequest {
            session: uuid::Uuid::new_v4().to_string(),
            cwd: record.cwd.clone(),
            model: record.model.clone(),
            autonomous: self.autonomous(record, &convoy).await,
            env,
            args: Vec::new(),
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
        // A thread takes no run until its feeder declares it, which a feeder loading its
        // harness's SDK does only after a while; the reply waits for that, or for its exit.
        let body = json!({ "argv": argv, "cwd": record.cwd, "env": plan.env, "until": "declared" });
        let started: FeederEntry = request_json(&local, Method::POST, "/feeders", Some(body)).await?;
        drop(held);
        if let FeederState::Exited { why } = &started.state {
            return Err(place.failure(format!("the feeder exited before it declared a thread: {why}")).await);
        }
        let brief = match thread(&started, plan.thread) {
            Ok(thread) => self.brief_feeder(record, &vessel, &role, &local, &started, thread).await,
            Err(failed) => Err(place.failure(failed).await),
        };
        if let Err(error) = brief {
            // A feeder that failed its launch is not left running: its Process holds no identity
            // to release it by.
            if let Err(stopping) = self::request(&local, Method::DELETE, &format!("/feeders/{}", started.id), None).await {
                warn!(feeder = %record.name, error = %stopping, "a feeder whose launch failed could not be stopped");
            }
            return Err(error);
        }
        Ok(FeederLaunched { feeder: started.id.to_string(), agent })
    }

    /// Gives the feeder its brief, then identifies its AgentSession with the thread it declared:
    /// a feeder that fails to take its brief, such as one whose resume failed, names no thread.
    async fn brief_feeder(
        &self,
        record: &FeederRecord,
        vessel: &VesselRecord,
        role: &str,
        local: &Path,
        started: &FeederEntry,
        thread: String,
    ) -> Result<(), String> {
        let mut brief = self.brief(&record.brief).await?;
        self.tell(&mut brief, record, vessel, role).await;
        let id = format!("{}-brief", record.name);
        // With no session its thread is never watched, so nothing would read the run's end.
        if record.agent_session.is_some() {
            self.state.feeder_runs.give(&thread, &id, Arc::default());
        }
        run(local, &thread, &id, &brief).await.inspect_err(|_| self.state.feeder_runs.gone(&thread))?;
        if let Some(session) = &record.agent_session {
            let sessions = Arc::clone(self.state.daemon.message_primitives().sessions());
            let (session, harness, thread, thread_given) = (session.clone(), record.harness.clone(), thread.clone(), thread.clone());
            let now = flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
            tokio::task::spawn_blocking(move || sessions.identify(&session, &harness, &thread, now))
                .await
                .map_err(|error| error.to_string())
                .flatten()
                // The launch fails, and its feeder is never watched.
                .inspect_err(|_| self.state.feeder_runs.gone(&thread_given))?;
        }
        info!(feeder = %record.name, id = started.id, %thread, "started a feeder on its vessel's Fearnought server");
        Ok(())
    }

    /// Adds to a brief what a terminal launch's adds: the crew's capabilities, and what its role
    /// already delivered when it is launched again.
    async fn tell(&self, brief: &mut String, record: &FeederRecord, vessel: &VesselRecord, role: &str) {
        let (namespace, cards) = (self.state.namespace.clone(), card_records(&self.state.daemon.resource_reads()));
        if let Some(store) = &self.state.credential_store {
            let card = async {
                let requirement = vessel_reads::requirement(self.state.daemon.lifecycle_reads().as_ref(), &record.vessel)?;
                let credentials = store.credentials(&record.environment, &requirement.credential_refs).await?;
                let endpoints =
                    RuntimeSessionCapabilities { state: Arc::downgrade(&self.state) }.endpoints(&record.environment, &record.name).await?;
                let seat = CardSeat { role, cwd: &record.cwd, env_ref: &record.environment };
                let reads = self.state.daemon.lifecycle_reads();
                seat_card(
                    &cards,
                    &namespace,
                    &vessel.convoy,
                    vessel.work(),
                    &seat,
                    &credentials,
                    &endpoints,
                    reads,
                    &*self.state.daemon.account_records(),
                )
                .await
            };
            match card.await {
                Ok(card) => {
                    brief.push_str("\n\n");
                    brief.push_str(&card);
                }
                Err(error) => warn!(feeder = %record.name, %error, "the feeder's brief carries no capability card"),
            }
        }
        let kept = kept_promises(
            &cards,
            &self.state.daemon.convoy_engine_path(),
            self.state.daemon.lifecycle_reads().as_ref(),
            &namespace,
            &vessel.convoy,
            &record.vessel,
            role,
        )
        .await;
        match kept {
            Ok(Some(kept)) => {
                brief.push_str("\n\n");
                brief.push_str(&kept);
            }
            Ok(None) => {}
            Err(error) => warn!(feeder = %record.name, %error, "failed to read the promises this crew's role has kept"),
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
        if let Err(error) = self.keep_log(record, &place).await {
            warn!(feeder = %record.name, %error, "the vessel's Fearnought server's log could not be kept");
        }
        place.stop().await?;
        info!(vessel = %record.vessel, "stopped the vessel's Fearnought server after its last feeder");
        Ok(())
    }
}

#[async_trait]
impl FeederProvider for FearnoughtServers {
    async fn launch(&self, record: &FeederRecord) -> Result<FeederLaunched, LaunchFailure> {
        // Waiting before it looks: one taken up while this try runs finds it.
        self.waiting().entry(record.environment.clone()).or_default().insert(record.name.clone());
        if !self.taken_up(&record.environment).await {
            return Err(LaunchFailure::waits(format!("environment {} is not registered on this host yet", record.environment)));
        }
        if let Some(launches) = self.waiting().get_mut(&record.environment) {
            launches.remove(&record.name);
        }
        let started = self.start_continued(record).await;
        if started.is_err() {
            self.ended(record).await;
        }
        started.map_err(LaunchFailure::refused)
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
                Some(FeederEntry { state: FeederState::Exited { why }, .. }) => match exit_liveness(&why) {
                    FeederLiveness::Failed(failed) => FeederLiveness::Failed(place.failure(failed).await),
                    ended => ended,
                },
                Some(_) => FeederLiveness::Running,
                // A server started again knows none of its predecessor's feeders.
                None => FeederLiveness::ServerGone,
            },
            Err(error) => match place.running().await {
                Ok(false) => FeederLiveness::ServerGone,
                Ok(true) => FeederLiveness::Unavailable(error),
                Err(unanswered) => FeederLiveness::Unavailable(format!("{error}; {unanswered}")),
            },
        }
    }

    async fn ended(&self, record: &FeederRecord) {
        self.forget_runs(record);
        if let Err(error) = self.stop_if_idle(record).await {
            warn!(feeder = %record.name, %error, "the vessel's Fearnought server could not be stopped after its feeder ended");
        }
    }

    async fn stop(&self, record: &FeederRecord, feeder: &str) -> Result<(), String> {
        let place = self.place(&record.environment, &record.vessel).await?;
        let local = place.local().await?;
        match request(&local, Method::DELETE, &format!("/feeders/{feeder}"), None).await {
            Ok(_) => {}
            Err(error) if place.running().await == Ok(false) => warn!(feeder = %record.name, %error, "its server was already gone"),
            Err(error) => return Err(error),
        }
        self.forget_runs(record);
        self.stop_if_idle(record).await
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
    let socket = server_socket(state, &launch.environment, &launch.vessel).await?;
    let entry = feeders(&socket).await?.into_iter().find(|entry| entry.id.to_string() == feeder);
    let Some(FeederEntry { state: FeederState::Running { capabilities }, .. }) = entry else {
        return Err(format!("feeder {} is not running on its server", launch.name));
    };
    if !capabilities.input {
        return Err(format!("feeder {} takes no input", launch.name));
    }
    let mode = ["queue", "steer"].into_iter().find(|mode| capabilities.modes.iter().any(|offered| offered == mode));
    Ok(Channel::Fearnought { socket, thread, mode })
}

/// Gives a turn to `thread` as a run with the turn's key as its message id, in `mode` where the
/// feeder takes one. `taken` is set once the thread shows the run, which a queued one does later.
pub(super) async fn run_turn(
    (runs, taken): (&FeederRuns, Arc<AtomicBool>),
    socket: &Path,
    thread: &str,
    key: &str,
    text: &str,
    mode: Option<&str>,
) -> Result<(), String> {
    let mut input = json!({ "messages": [{ "id": key, "role": "user", "content": text }] });
    if let Some(mode) = mode {
        input["mode"] = Value::from(mode);
    }
    runs.give(thread, key, taken);
    request(socket, Method::POST, &format!("/threads/{thread}/run"), Some(input)).await.map(drop).inspect_err(|_| runs.refused(thread, key))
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
