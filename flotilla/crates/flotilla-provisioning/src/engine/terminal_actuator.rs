//! The TerminalSession controller's provider work (#3108): the shared [`Controller`] realises a
//! terminal launch by starting it in its environment's terminal pool, and releases it by killing
//! it once its holder has ended. This home's [`TerminalFollower`] takes what its pools see of its
//! running launches, the host edge that makes their facts.
//!
//! - **Realise** starts the launch's process, adopting nothing: a launch is one run, and its
//!   pool session is replaced if a stale one holds the name. It stages what the launch was given
//!   (its cleat endpoint, its harness, its build parallelism) as the launch's
//!   [`TerminalLaunchFacts`] for the Realise edge, and records the command it ran as a local
//!   observation. A launch refused for good gives up at once; its holder renews it. A launch that
//!   waits on something that may yet arrive here (its brief's body in this host's blob store, its
//!   environment's adoption after a restart, that environment's agent) stays requested, its try
//!   counted as no failure; this home's taking an environment up, or its agent's answer
//!   ([`retry_on_adoption`]), asks for the next try once nothing is missing. One that met a full
//!   disk stays requested too, its try not counted, and is tried again as its controller hears of
//!   room. One that failed on
//!   something else that may pass, such as a refused store write, is a counted try, made again on
//!   the kind's backoff.
//! - **Usable** only while its environment is realised and, for an agent whose brief is an
//!   artifact, while that artifact's body can be read here: put here, or uploaded by its writer.
//!   The artifact's commit wakes the launch.
//! - **Holder**: a crew's session is held for its vessel's lease, homed here, and for that
//!   vessel's convoy; a tool's for its environment. Any ending releases the launch. A launch is
//!   usable only while its environment is realised.
//! - **Release** kills the process, unless the environment has ended and taken it with it. A turn
//!   already typed into it settles first, so its receipt is recorded. The launch's exit receipt and
//!   its harness's files go with it. The launch ends once that teardown has succeeded.
//! - **Backing**: an agent whose exit receipt is written has exited; a session the pool no longer
//!   runs is gone, as the pool says why; a screen that shows the harness's login expired failed it. Each ends the launch, which is never revived: its holder asks for the next.
//!
//! [`Controller`]: super::controller::Controller

use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flotilla_resources::attentions::Reclaiming;
use flotilla_resources::{
    agent_activity::ProgressFacts,
    terminal_records::{TerminalLaunchFacts as FactsView, TerminalRecord, TerminalRecords, PROCESS_EXITED},
    ScreenObstruction, TerminalAttention, TerminalAttentionSource, TerminalAttentionState, TerminalOccupancy,
};
use flotilla_schema::{
    read::{EngineRead, Record},
    reads::carry,
    Identity, Kind, KindCode, ReadError as Unread, Ref, Text, Timestamp,
};
use flotilla_state_machines::{
    machines::{
        convoy::{Convoy, ConvoyLabel, ConvoySpec},
        lifecycle::Lifecycle,
        vessel::{VesselKind, VesselSpec},
    },
    Cause, CauseCategory, Resource,
};
use futures::{Stream, StreamExt as _};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use super::{
    clone_actuator::disk_full,
    controller::{Actuator, Backing, BackingEvent, Holding, ProviderFailure, Usability},
    environment_actuator::{environment_realised, has_ended},
    environments::RecipeOf,
    launch_log::StagedFacts,
    reads::{ReadError, Reading, StoreReads},
    terminals::{holder_vessel, stored_facts},
};
use crate::stored::{
    artifact::ArtifactRecord,
    environment::EnvironmentKind,
    terminal_facts::TerminalLaunchFacts,
    terminal_session::{Launch, TerminalSessionKind, TerminalSessionRequest},
};

/// Whether a launch's pool session runs, as its pool reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalLiveness {
    Running,
    /// Its process exited.
    Stopped,
    /// The pool could not be asked: no evidence the session is gone.
    Unavailable(String),
    /// Positive evidence the session is gone for good, and why.
    Lost(String),
}

/// What starting a launch gave it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalLaunched {
    /// The pool session it runs as: the launch's identity.
    pub session_id: String,
    pub facts: FactsView,
}

/// Why a launch did not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchFailure {
    pub message: String,
    pub next: AfterFailure,
}

/// What follows a launch that did not start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterFailure {
    /// The launch gives up, and its holder renews it.
    GiveUp,
    /// It is tried again on its kind's backoff, and each try counts.
    Retry,
    /// It waits, its try not counted, on something that may yet arrive on this host and asks for
    /// the next try when it does, such as its environment's adoption or its agent.
    Wait,
    /// It waits as [`Self::Wait`] does, on something that may not tell when it arrives: it is tried
    /// again after this long where nothing asks for the next try sooner.
    WaitOrRetry(std::time::Duration),
    /// A disk was full: it waits, its try not counted, until its controller hears of room.
    NoRoom,
}

impl LaunchFailure {
    /// A launch refused for good, unless `message` says a disk was full.
    pub fn refused(message: impl Into<String>) -> Self {
        Self::unless_full(message.into(), AfterFailure::GiveUp)
    }

    /// A launch that failed in a way another try may not.
    pub fn failed(message: impl Into<String>) -> Self {
        Self::unless_full(message.into(), AfterFailure::Retry)
    }

    fn unless_full(message: String, next: AfterFailure) -> Self {
        let next = if disk_full(&message) { AfterFailure::NoRoom } else { next };
        Self { message, next }
    }

    /// A launch that waits on what `message` names, whose arrival asks for its next try.
    pub fn waits(message: impl Into<String>) -> Self {
        Self { message: message.into(), next: AfterFailure::Wait }
    }
}

impl From<String> for LaunchFailure {
    fn from(message: String) -> Self {
        Self::refused(message)
    }
}

/// One read of a running launch's screen and controller seat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenReading {
    /// When its output last changed, animation apart: crew progress.
    pub output_changed_at: Option<DateTime<Utc>>,
    pub attention: Option<TerminalAttention>,
    /// What the same read says blocks an idle-looking agent (#3460).
    pub obstruction: Option<ScreenObstruction>,
    pub occupancy: TerminalOccupancy,
    /// Why the screen says the agent cannot work, if it does.
    pub failure: Option<String>,
}

/// What a running launch's pool sees of its session now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalSight {
    Seen(ScreenReading),
    /// Its pool, or it in its pool, is not seen: it may have ended.
    Unseen,
}

/// A launch that failed as `message` says, tried again on its kind's backoff.
pub(super) fn tried_again(message: String) -> ProviderFailure {
    let now = Timestamp::from_datetime(&flotilla_resources::clock::now());
    ProviderFailure { retry_at: Some(now), ..ProviderFailure::new(transient(message), true) }
}

/// `waiting`, tried again `after` this long if nothing asks for it sooner.
pub(super) fn retried_after(after: std::time::Duration, waiting: ProviderFailure) -> ProviderFailure {
    let at = flotilla_resources::clock::now() + after;
    ProviderFailure { retry_at: Some(Timestamp::from_datetime(&at)), ..waiting }
}

/// This host's terminal pools and agent harnesses, as the TerminalSession controller uses them.
#[async_trait]
pub trait TerminalProvider: Send + Sync {
    /// What `launch` still waits for on this host before it can start, such as its brief's
    /// artifact or its environment's adoption; none once it can start.
    async fn launch_waits_for(&self, launch: &TerminalRecord) -> Result<Option<String>, String>;
    /// Starts `launch`'s process: its harness prepared, its credentials delivered, its brief
    /// written.
    async fn launch(&self, launch: &TerminalRecord) -> Result<TerminalLaunched, LaunchFailure>;
    /// Whether `launch`'s session runs, as its pool answers now.
    async fn liveness(&self, launch: &TerminalRecord, session_id: &str) -> Result<TerminalLiveness, String>;
    /// The exit code an agent launch's process left in its receipt, once it exited.
    async fn exit_code(&self, launch: &TerminalRecord) -> Result<Option<i32>, String>;
    /// Why an agent that exited with `code` failed, if its harness says it did.
    async fn exit_failure(&self, launch: &TerminalRecord, session_id: &str, code: i32) -> Result<Option<String>, String>;
    /// Why `launch`'s crew cannot reach this daemon, if it cannot.
    async fn daemon_reach(&self, launch: &TerminalRecord) -> Result<Option<String>, String>;
    /// Waits, within the provider's bound, for a turn already typed into `session_id` to settle.
    async fn settle_turn(&self, session_id: &str);
    async fn kill(&self, launch: &TerminalRecord, session_id: &str) -> Result<(), String>;
    /// Removes `launch`'s exit receipt, named by its launch.
    async fn remove_exit_receipt(&self, launch: &TerminalRecord) -> Result<(), String>;
    /// Removes the files `launch`'s harness was prepared with.
    async fn cleanup_artifacts(&self, launch: &TerminalRecord) -> Result<(), String>;
    /// Drops what this daemon keeps of launch `name`'s hooks: it is over, and reports no more.
    fn forget(&self, _name: &str) {}
    /// The sessions `launch`'s pool runs now, by session id.
    async fn pool_sessions(&self, launch: &TerminalRecord) -> Result<Vec<String>, String>;
}

const ENVIRONMENT: KindCode = <Resource<Lifecycle<EnvironmentKind>> as Kind>::CODE;
const VESSEL: KindCode = <Resource<Lifecycle<VesselKind>> as Kind>::CODE;
const ARTIFACT: KindCode = <ArtifactRecord as Kind>::CODE;
const CONVOY: KindCode = <Resource<Convoy> as Kind>::CODE;

fn transient(message: impl Into<Text>) -> Cause {
    Cause::new(CauseCategory::Transient, message)
}

/// What became of a realised launch, or `None` while it runs.
async fn ended<P: TerminalProvider + ?Sized>(provider: &P, record: &TerminalRecord, session_id: &str) -> Result<Option<Backing>, Cause> {
    // An agent's exit is read before its session's liveness: its session can outlive it.
    if let Some(exited) = agent_exit(provider, record, session_id).await? {
        return Ok(Some(exited));
    }
    let reason = match provider.liveness(record, session_id).await.map_err(transient)? {
        TerminalLiveness::Running => return Ok(None),
        TerminalLiveness::Stopped => PROCESS_EXITED.into(),
        TerminalLiveness::Lost(reason) => reason,
        TerminalLiveness::Unavailable(message) => return Err(transient(message)),
    };
    // And again once its session is gone: it may have exited between the two, and its receipt is
    // written before its session ends.
    Ok(Some(agent_exit(provider, record, session_id).await?.unwrap_or(Backing::Absent { reason: Some(reason) })))
}

/// What the exit of `record`'s agent left it as, or `None` where it left no receipt.
async fn agent_exit<P: TerminalProvider + ?Sized>(
    provider: &P,
    record: &TerminalRecord,
    session_id: &str,
) -> Result<Option<Backing>, Cause> {
    if !record.is_agent() {
        return Ok(None);
    }
    let Some(code) = provider.exit_code(record).await.map_err(transient)? else { return Ok(None) };
    Ok(Some(match provider.exit_failure(record, session_id, code).await.map_err(transient)? {
        Some(reason) => Backing::Failed { reason },
        None => Backing::Absent {
            reason: Some(format!("{PROCESS_EXITED}: agent exited with code {code}; resume relaunches it in the existing checkout")),
        },
    }))
}

/// The launches whose last try found something they wait for missing (their brief's body, their
/// environment's adoption), in memory: each time this home takes an environment up, each is looked
/// at again, and tried again once nothing is missing.
#[derive(Clone, Default)]
pub struct AwaitedBriefs(Arc<Mutex<BTreeSet<String>>>);

impl AwaitedBriefs {
    fn await_brief(&self, launch: &str) {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(launch.to_owned());
    }

    fn arrived(&self, launch: &str) {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(launch);
    }

    fn awaited(&self) -> BTreeSet<String> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

/// The TerminalSession kind's [`Actuator`] over this host's terminal provider.
pub struct TerminalActuator<P: ?Sized> {
    provider: Arc<P>,
    records: Arc<dyn TerminalRecords>,
    reads: StoreReads,
    home: String,
    staged: StagedFacts<TerminalLaunchFacts>,
    briefs: AwaitedBriefs,
}

/// What a launch's environment does to it at teardown.
pub(super) struct EnvironmentTeardown {
    /// The environment has ended, or no record of it is left.
    pub(super) ended: bool,
    /// Its teardown ends the processes run in it, as a container's does; assumed when no record
    /// is left to say.
    pub(super) ends_processes: bool,
}

impl<P: ?Sized> TerminalActuator<P> {
    pub fn new(
        provider: Arc<P>,
        records: Arc<dyn TerminalRecords>,
        reads: StoreReads,
        home: impl Into<String>,
        staged: StagedFacts<TerminalLaunchFacts>,
    ) -> Self {
        Self { provider, records, reads, home: home.into(), staged, briefs: AwaitedBriefs::default() }
    }

    /// The launches waiting on what their last try found missing.
    pub fn awaited_briefs(&self) -> AwaitedBriefs {
        self.briefs.clone()
    }

    fn record(&self, name: &str) -> Result<TerminalRecord, Cause> {
        self.records
            .get(name, Some(&self.home))
            .map_err(|error| transient(format!("read terminal launch {name}: {error}")))?
            .ok_or_else(|| transient(format!("terminal launch {name} is not held here")))
    }
}

/// How far `environment`'s teardown is, as `reads` hold it.
pub(super) fn environment_teardown(
    reads: &StoreReads,
    environment: &Ref<Resource<Lifecycle<EnvironmentKind>>>,
) -> Result<EnvironmentTeardown, Cause> {
    let loaded = reads
        .read(|read| Ok(read.get::<Resource<Lifecycle<EnvironmentKind>>>(&environment.name, &environment.home)?.map(|found| found.value)))
        .map_err(|error| transient(format!("read environment {}: {error}", environment.name)))?;
    let Some(loaded) = loaded else {
        // An environment archived at its home took its processes with it; one this store does
        // not read is not known to have ended, and is read again.
        let identity = environment.identity();
        let archived = reads.archived(&identity).map_err(|error| transient(format!("read environment {}: {error}", environment.name)))?;
        return match archived {
            true => Ok(EnvironmentTeardown { ended: true, ends_processes: true }),
            false => Err(transient(format!("environment {} at {} is not read here", environment.name, environment.home))),
        };
    };
    let recipe =
        RecipeOf::of(loaded.spec().recipe.value()).map_err(|error| transient(format!("environment {}: {error}", environment.name)))?;
    Ok(EnvironmentTeardown { ended: !loaded.state().live(), ends_processes: recipe.teardown_ends_processes() })
}

#[async_trait]
impl<P> Actuator<TerminalSessionKind> for TerminalActuator<P>
where
    P: TerminalProvider + ?Sized + 'static,
{
    async fn observe(&self, name: &str, _: &TerminalSessionRequest) -> Result<Backing, Cause> {
        let record = self.record(name)?;
        // A launch never started is started now; a realised one is looked at.
        let Some(session_id) = record.session_id().map(str::to_owned) else { return Ok(Backing::Absent { reason: None }) };
        Ok(ended(&*self.provider, &record, &session_id).await?.unwrap_or(Backing::Present { identity: session_id }))
    }

    async fn realise(&self, name: &str, request: &TerminalSessionRequest) -> Result<String, ProviderFailure> {
        let record = self.record(name).map_err(|cause| ProviderFailure::new(cause, true))?;
        // Waiting is no failed try, however long it lasts or often this daemon restarts meanwhile.
        let waits = |missing: String| ProviderFailure::awaiting(transient(missing), request.environment.identity());
        // Awaited before it looks: an adoption signalled while this try runs finds it, and its
        // recheck is made once the try has ended.
        self.briefs.await_brief(name);
        match self.provider.launch_waits_for(&record).await {
            Ok(None) => {}
            Ok(Some(missing)) => return Err(waits(missing)),
            Err(message) => return Err(ProviderFailure::new(transient(message), true)),
        }
        match self.provider.launch(&record).await {
            Ok(launched) => {
                self.briefs.arrived(name);
                self.staged.stage(name, stored_facts(&launched.facts));
                Ok(launched.session_id)
            }
            Err(LaunchFailure { message, next: AfterFailure::Wait }) => Err(waits(message)),
            Err(LaunchFailure { message, next: AfterFailure::WaitOrRetry(after) }) => Err(retried_after(after, waits(message))),
            Err(LaunchFailure { message, next: AfterFailure::Retry }) => Err(tried_again(message)),
            Err(LaunchFailure { message, next: AfterFailure::NoRoom }) => Err(ProviderFailure::no_room(transient(message))),
            // The launch gives up: its holder renews it once what failed is fixed.
            Err(LaunchFailure { message, next: AfterFailure::GiveUp }) => {
                self.briefs.arrived(name);
                Err(ProviderFailure::new(Cause::new(CauseCategory::External, message), false))
            }
        }
    }

    async fn release(&self, name: &str, request: &TerminalSessionRequest, identity: Option<&str>) -> Result<(), Cause> {
        self.records.observations().forget(name);
        self.briefs.arrived(name);
        let environment = environment_teardown(&self.reads, &request.environment)?;
        // An ended container's teardown removed its sessions, pool and harness with it; a
        // host-direct environment's end stops nothing, so its sessions are still killed here.
        if environment.ended && environment.ends_processes {
            self.provider.forget(name);
            info!(session = name, "terminal session released: its environment's teardown ended it");
            return Ok(());
        }
        let record = self.record(name)?;
        let mut errors = Vec::new();
        if let Some(session_id) = identity {
            self.provider.settle_turn(session_id).await;
            if let Err(error) = self.provider.kill(&record, session_id).await {
                errors.push(error);
            }
        }
        // A live process could still write its receipt: it is removed once the kill succeeded.
        if errors.is_empty() && record.is_agent() {
            if let Err(error) = self.provider.remove_exit_receipt(&record).await {
                errors.push(error);
            }
        }
        if let Err(error) = self.provider.cleanup_artifacts(&record).await {
            errors.push(error);
        }
        match errors.is_empty() {
            true => {
                self.provider.forget(name);
                info!(session = name, "terminal session released");
                Ok(())
            }
            false => Err(transient(errors.join("; "))),
        }
    }

    fn vanished(&self, name: &str) {
        self.provider.forget(name);
    }

    fn followed(&self) -> Vec<KindCode> {
        vec![ENVIRONMENT, VESSEL, ARTIFACT, CONVOY]
    }

    fn dependencies(&self, request: &TerminalSessionRequest) -> Vec<Identity> {
        let mut depends = vec![request.environment.identity()];
        if let Some(vessel) = request.holder.as_ref().and_then(holder_vessel) {
            depends.push(Identity { kind: VESSEL, name: vessel.to_owned(), home: self.home.clone() });
        }
        depends
    }

    fn holder(&self, read: &Reading, _: &str, request: &TerminalSessionRequest) -> Result<Holding, ReadError> {
        let environment = &request.environment;
        // An environment or lease this store does not read has not ended: its commit wakes the
        // session once it does.
        if has_ended::<EnvironmentKind>(read, &environment.name, &environment.home)? {
            return Ok(Holding::followed(true, environment.identity()));
        }
        // A crew's vessel lease is homed here.
        let Some(vessel) = request.holder.as_ref().and_then(holder_vessel) else {
            return Ok(Holding::followed(false, environment.identity()));
        };
        let lease = Identity { kind: VESSEL, name: vessel.to_owned(), home: self.home.clone() };
        if has_ended::<VesselKind>(read, vessel, &self.home)? {
            return Ok(Holding::followed(true, lease));
        }
        // It ends with its vessel's convoy too: the convoy's checkouts are released only once its
        // crew's sessions are gone, and its vessel only once those checkouts are.
        let state = read.in_place();
        let Some(vessel) = state.get::<VesselSpec>(vessel, &self.home)? else {
            return Ok(Holding::followed(false, lease));
        };
        let convoy = vessel.get(VesselSpec::CONVOY)?;
        let record = Identity { kind: CONVOY, name: convoy.name.to_owned(), home: convoy.home.to_owned() };
        read.readable(&record)?;
        // A convoy this store does not hold yet has not ended: its entries wake the session once
        // they replicate.
        let label = |convoy: Record<ConvoySpec, _>| convoy.get(ConvoySpec::STATE);
        let label = state.get(convoy.name, convoy.home)?.map(label).transpose()?;
        let ended = label.is_some_and(|label| label != ConvoyLabel::Open);
        Ok(Holding { ended, records: vec![lease, record] })
    }

    fn told_about(&self, read: &Reading, _: &str, request: &TerminalSessionRequest) -> Result<Option<(String, Reclaiming)>, ReadError> {
        let Some(vessel) = request.holder.as_ref().and_then(holder_vessel) else { return Ok(None) };
        Ok(super::vessel::reclaiming(&read.in_place(), vessel, &self.home))
    }

    fn usability(&self, read: &Reading, request: &TerminalSessionRequest) -> Result<Vec<Usability>, ReadError> {
        let environment = &request.environment;
        let realised = environment_realised(read, environment)?;
        let mut facts = vec![Usability { fact: environment.identity(), usable: realised }];
        facts.extend(self.brief_body(read, request)?);
        Ok(facts)
    }
}

impl<P: ?Sized> TerminalActuator<P> {
    /// Whether an agent's brief artifact's body can be read here: the artifact was put here, or its
    /// writer has uploaded it. None for a launch whose brief is no artifact, or whose artifact this
    /// store does not hold: its seat is made only once the artifact has replicated here.
    fn brief_body(&self, read: &Reading, request: &TerminalSessionRequest) -> Result<Option<Usability>, ReadError> {
        let Launch::Agent { brief, .. } = &request.source else { return Ok(None) };
        let Some(digest) = brief.value().artifact_digest.as_deref() else { return Ok(None) };
        let Some(vessel) = request.holder.as_ref().and_then(holder_vessel) else { return Ok(None) };
        let Some((fact, uploaded)) = brief_artifact(&read.in_place(), vessel, &self.home, digest)? else { return Ok(None) };
        read.readable(&fact)?;
        Ok(Some(Usability { usable: fact.home == self.home || uploaded, fact }))
    }
}

/// The brief artifact of digest `digest` of the convoy that `vessel` of `home` serves, and whether its
/// writer has uploaded its body.
pub(super) fn brief_artifact(read: &impl EngineRead, vessel: &str, home: &str, digest: &str) -> Result<Option<(Identity, bool)>, Unread> {
    let Some(vessel) = read.get::<VesselSpec>(vessel, home)? else { return Ok(None) };
    for artifact in read.walk(ArtifactRecord::by_convoy(vessel.get(VesselSpec::CONVOY)?.name))? {
        let artifact = artifact?;
        if artifact.get(ArtifactRecord::ARTIFACT_KIND)? == "brief" && artifact.get(ArtifactRecord::DIGEST)? == digest {
            return Ok(Some((artifact.identity(), artifact.get(ArtifactRecord::UPLOADED)?.is_some())));
        }
    }
    Ok(None)
}

/// Each time this home takes an environment up or finds its agent answering (`arrivals`), looks
/// again at what each waiting launch lacks, and asks for its next try on `rechecks` once nothing is.
/// Ends once the controller has stopped or the signal has.
pub async fn retry_on_adoption<P>(
    provider: Arc<P>,
    records: Arc<dyn TerminalRecords>,
    awaited: AwaitedBriefs,
    mut arrivals: impl Stream<Item = ()> + Send + Unpin,
    rechecks: mpsc::Sender<String>,
) where
    P: TerminalProvider + ?Sized + 'static,
{
    while arrivals.next().await.is_some() {
        let waiting = awaited.awaited();
        if waiting.is_empty() {
            continue;
        }
        let reads = Arc::clone(&records);
        let live = match tokio::task::spawn_blocking(carry(move || reads.live())).await.unwrap_or_else(|error| Err(error.to_string())) {
            Ok(live) => live,
            Err(error) => {
                warn!(%error, "the launches waiting on an adoption could not be read");
                continue;
            }
        };
        for record in live.iter().filter(|record| waiting.contains(&record.name)) {
            // It stays awaited until a try starts it: a recheck made while one runs is made again
            // once it ends.
            match provider.launch_waits_for(record).await {
                Ok(None) => {
                    if rechecks.send(record.name.clone()).await.is_err() {
                        return;
                    }
                }
                Ok(Some(_)) => {}
                Err(error) => debug!(launch = %record.name, %error, "what the launch waits on could not be looked at"),
            }
        }
    }
}

/// Takes what this home's pools see of its running launches: it pushes each launch it finds ended
/// to the controller, and records the rest (attention, obstruction, the seat, the crew's path back
/// to the daemon) in memory, and new output as crew progress.
pub struct TerminalFollower<P: ?Sized> {
    provider: Arc<P>,
    records: Arc<dyn TerminalRecords>,
    progress: Option<Arc<ProgressFacts>>,
    backings: mpsc::Sender<BackingEvent>,
}

/// What came of taking a sight in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken {
    /// Nothing is left to do until the next.
    Settled,
    /// The session is not seen, and may end so: its launch is to be looked at again.
    Again,
    /// The controller has stopped.
    Stopped,
}

impl<P> TerminalFollower<P>
where
    P: TerminalProvider + ?Sized + 'static,
{
    pub fn new(provider: Arc<P>, records: Arc<dyn TerminalRecords>, backings: mpsc::Sender<BackingEvent>) -> Self {
        Self { provider, records, progress: None, backings }
    }

    /// Records each launch's new output in `progress` (#3108).
    pub fn with_progress(mut self, progress: Arc<ProgressFacts>) -> Self {
        self.progress = Some(progress);
        self
    }

    /// Takes in what is seen of the running launch `record` now.
    pub async fn take(&self, record: &TerminalRecord, sight: TerminalSight) -> Taken {
        let Some(session_id) = record.session_id() else { return Taken::Settled };
        let reading = match sight {
            TerminalSight::Seen(reading) => reading,
            // A daemon that died took its sessions with it, and connects to nobody again.
            TerminalSight::Unseen => {
                match ended(&*self.provider, record, session_id).await {
                    Ok(Some(observed)) => return self.push(record, observed).await,
                    Ok(None) => {}
                    Err(cause) => debug!(launch = %record.name, ?cause, "whether the launch runs could not be told"),
                }
                self.unseen(record).await;
                return Taken::Again;
            }
        };
        if let Some(reason) = reading.failure {
            return self.push(record, Backing::Failed { reason }).await;
        }
        if let Some(((progress, crew), at)) = self.progress.as_ref().zip(record.crew_id()).zip(reading.output_changed_at) {
            progress.output(crew, &at.timestamp_millis().to_string(), at);
        }
        // A screen read restates the obstruction; other evidence leaves it.
        let obstruction = reading.attention.as_ref().map(|_| reading.obstruction);
        self.records.observations().update(&record.name, |observation| {
            observation.screen = reading.attention.as_ref().map(|attention| attention.state);
            observation.daemon_unreachable = None;
            observation.observe(reading.attention, obstruction, reading.occupancy);
        });
        Taken::Settled
    }

    async fn push(&self, record: &TerminalRecord, observed: Backing) -> Taken {
        self.records.observations().forget(&record.name);
        match self.backings.send(BackingEvent { name: record.name.clone(), observed }).await {
            Ok(()) => Taken::Settled,
            Err(_) => Taken::Stopped,
        }
    }

    /// What was last seen of the screen is no longer what it shows. A hook's reading ages by itself.
    async fn unseen(&self, record: &TerminalRecord) {
        let unreachable = self.provider.daemon_reach(record).await.unwrap_or_else(|error| {
            warn!(launch = %record.name, %error, "daemon reach observation failed");
            None
        });
        let now = flotilla_resources::clock::now();
        self.records.observations().update(&record.name, |observation| {
            observation.screen = None;
            observation.daemon_unreachable = unreachable;
            observation.occupancy = TerminalOccupancy::Unknown;
            observation.screen_obstruction = None;
            if let Some(attention) = observation.attention.as_mut().filter(|held| held.source == TerminalAttentionSource::Screen) {
                attention.state = TerminalAttentionState::Unobservable;
                attention.as_of = now;
            }
        });
    }
}
