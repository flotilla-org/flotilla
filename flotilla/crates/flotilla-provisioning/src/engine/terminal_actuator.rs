//! The TerminalSession controller's provider work (#3108): the shared [`Controller`] realises a
//! terminal launch by starting it in its environment's terminal pool, and releases it by killing
//! it once its holder has ended. This home's [`TerminalProbe`] looks at its running launches at an
//! interval, the host edge that makes their facts.
//!
//! - **Realise** starts the launch's process, adopting nothing: a launch is one run, and its
//!   pool session is replaced if a stale one holds the name. It stages what the launch was given
//!   (its cleat endpoint, its harness, its build parallelism) as the launch's
//!   [`TerminalLaunchFacts`] for the Realise edge, and records the command it ran as a local
//!   observation. A launch refused for good gives up at once; its holder renews it. A launch that
//!   waits on something that may yet arrive here (its brief's body in this host's blob store, its
//!   environment's adoption after a restart, that environment's agent) stays requested, its try
//!   counted as no failure; this home's taking an environment up, or its agent's answer
//!   ([`retry_on_adoption`]), asks for the next try once nothing is missing. One that failed on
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
//!   runs is gone, as the pool says why; a screen that shows the harness refused its credential
//!   failed it. Each ends the launch, which is never revived: its holder asks for the next.
//!
//! [`Controller`]: super::controller::Controller

use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use flotilla_resources::attentions::Reclaiming;
use flotilla_resources::{
    agent_activity::ProgressFacts,
    terminal_records::{TerminalLaunchFacts as FactsView, TerminalRecord, TerminalRecords, PROCESS_EXITED},
    ScreenObstruction, TerminalAttention, TerminalAttentionState, TerminalOccupancy,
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
}

impl LaunchFailure {
    /// A launch refused for good.
    pub fn refused(message: impl Into<String>) -> Self {
        Self { message: message.into(), next: AfterFailure::GiveUp }
    }

    /// A launch that failed in a way another try may not.
    pub fn failed(message: impl Into<String>) -> Self {
        Self { message: message.into(), next: AfterFailure::Retry }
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
    /// A digest of its output: a new one is crew progress.
    pub output_digest: Option<String>,
    pub attention: Option<TerminalAttention>,
    /// What the same read says blocks an idle-looking agent (#3460).
    pub obstruction: Option<ScreenObstruction>,
    pub occupancy: TerminalOccupancy,
}

/// A launch that failed as `message` says, tried again on its kind's backoff.
pub(super) fn tried_again(message: String) -> ProviderFailure {
    let now = Timestamp::from_datetime(&flotilla_resources::clock::now());
    ProviderFailure { retry_at: Some(now), ..ProviderFailure::new(transient(message), true) }
}

/// This host's terminal pools and agent harnesses, as the TerminalSession controller uses them.
#[async_trait]
pub trait TerminalProvider: Send + Sync {
    /// The listings of its pools, each made when first asked for: a reader that hands one value to
    /// several reads has each pool listed once for them all, and an empty one has it listed anew.
    type Listings: Default + Send + Sync;
    /// What `launch` still waits for on this host before it can start, such as its brief's
    /// artifact or its environment's adoption; none once it can start.
    async fn launch_waits_for(&self, launch: &TerminalRecord) -> Result<Option<String>, String>;
    /// Starts `launch`'s process: its harness prepared, its credentials delivered, its brief
    /// written.
    async fn launch(&self, launch: &TerminalRecord) -> Result<TerminalLaunched, LaunchFailure>;
    /// Whether `launch`'s session runs, as its pool's listing in `pools` shows it.
    async fn liveness(&self, launch: &TerminalRecord, session_id: &str, pools: &Self::Listings) -> Result<TerminalLiveness, String>;
    /// The exit code an agent launch's process left in its receipt, once it exited.
    async fn exit_code(&self, launch: &TerminalRecord) -> Result<Option<i32>, String>;
    /// Why an agent that exited with `code` failed, if its harness says it did.
    async fn exit_failure(&self, launch: &TerminalRecord, session_id: &str, code: i32) -> Result<Option<String>, String>;
    /// Why an agent's settled screen says it cannot work (a refused credential), if it does.
    async fn screen_failure(&self, launch: &TerminalRecord, session_id: &str, pools: &Self::Listings) -> Result<Option<String>, String>;
    /// Why `launch`'s crew cannot reach this daemon, if it cannot.
    async fn daemon_reach(&self, launch: &TerminalRecord) -> Result<Option<String>, String>;
    /// Reads `launch`'s screen; none when it cannot be read now.
    async fn read_screen(&self, launch: &TerminalRecord, session_id: &str, pools: &Self::Listings)
        -> Result<Option<ScreenReading>, String>;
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

/// What became of a realised launch, or `None` while it runs, as `pools` shows its pool.
async fn ended<P: TerminalProvider + ?Sized>(
    provider: &P,
    record: &TerminalRecord,
    session_id: &str,
    pools: &P::Listings,
) -> Result<Option<Backing>, Cause> {
    // An agent's exit is read before its session's liveness: its session can outlive it.
    if record.is_agent() {
        if let Some(code) = provider.exit_code(record).await.map_err(transient)? {
            return Ok(Some(match provider.exit_failure(record, session_id, code).await.map_err(transient)? {
                Some(reason) => Backing::Failed { reason },
                None => Backing::Absent {
                    reason: Some(format!("{PROCESS_EXITED}: agent exited with code {code}; resume relaunches it in the existing checkout")),
                },
            }));
        }
    }
    match provider.liveness(record, session_id, pools).await.map_err(transient)? {
        TerminalLiveness::Running => {}
        TerminalLiveness::Stopped => return Ok(Some(Backing::Absent { reason: Some(PROCESS_EXITED.into()) })),
        TerminalLiveness::Lost(reason) => return Ok(Some(Backing::Absent { reason: Some(reason) })),
        TerminalLiveness::Unavailable(message) => return Err(transient(message)),
    }
    if record.is_agent() {
        if let Some(reason) = provider.screen_failure(record, session_id, pools).await.map_err(transient)? {
            return Ok(Some(Backing::Failed { reason }));
        }
    }
    Ok(None)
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
        Ok(ended(&*self.provider, &record, &session_id, &Default::default()).await?.unwrap_or(Backing::Present { identity: session_id }))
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
            Err(LaunchFailure { message, next: AfterFailure::Retry }) => Err(tried_again(message)),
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

/// How often this home's running launches are looked at. This is an edge probe: it reads the
/// pools and screens and pushes what it finds as facts; the controller itself only wakes on those
/// facts and on its log.
pub const TERMINAL_PROBE_EVERY: Duration = Duration::from_secs(5);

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

/// This home's probe of its running launches: it pushes each launch it finds ended to the
/// controller, and records what it observes of the rest (attention, the screen, the seat, the
/// crew's path back to the daemon) in memory, and their new output as crew progress.
pub struct TerminalProbe<P: ?Sized> {
    provider: Arc<P>,
    records: Arc<dyn TerminalRecords>,
    progress: Option<Arc<ProgressFacts>>,
    backings: mpsc::Sender<BackingEvent>,
}

impl<P> TerminalProbe<P>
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

    /// Looks at the running launches every `every` until the controller stops.
    pub async fn run(self, every: Duration) {
        let mut ticks = tokio::time::interval(every);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            if !self.pass().await {
                return;
            }
        }
    }

    /// Looks at each running launch once; false once the controller has stopped.
    pub async fn pass(&self) -> bool {
        // A store read, off the async workers, of the launches that can still change: only a
        // running one is looked at.
        let reads = Arc::clone(&self.records);
        let records = match tokio::task::spawn_blocking(carry(move || reads.live())).await.unwrap_or_else(|error| Err(error.to_string())) {
            Ok(records) => records,
            Err(error) => {
                warn!(%error, "terminal probe could not read this home's launches");
                return true;
            }
        };
        let pools = P::Listings::default();
        for record in records.into_iter().filter(TerminalRecord::is_running) {
            let Some(session_id) = record.session_id().map(str::to_owned) else { continue };
            match ended(&*self.provider, &record, &session_id, &pools).await {
                Ok(Some(observed)) => {
                    self.records.observations().forget(&record.name);
                    if self.backings.send(BackingEvent { name: record.name.clone(), observed }).await.is_err() {
                        return false;
                    }
                }
                Ok(None) => self.observe(&record, &session_id, &pools).await,
                Err(cause) => debug!(launch = %record.name, ?cause, "terminal probe could not tell whether the launch runs"),
            }
        }
        true
    }

    async fn observe(&self, record: &TerminalRecord, session_id: &str, pools: &P::Listings) {
        match self.provider.daemon_reach(record).await {
            Ok(unreachable) => {
                self.records.observations().update(&record.name, |observation| observation.daemon_unreachable = unreachable);
            }
            Err(error) => warn!(launch = %record.name, %error, "daemon reach observation failed"),
        }
        let now = flotilla_resources::clock::now();
        match self.provider.read_screen(record, session_id, pools).await {
            Ok(Some(reading)) => {
                let output = self.progress.as_ref().zip(record.crew_id()).zip(reading.output_digest.as_deref());
                if let Some(((progress, crew), digest)) = output {
                    progress.output(crew, digest, now);
                }
                // A screen read restates the obstruction; other evidence leaves it.
                let obstruction = reading
                    .attention
                    .as_ref()
                    .filter(|attention| attention.source == flotilla_resources::TerminalAttentionSource::Screen)
                    .map(|_| reading.obstruction.clone());
                self.records
                    .observations()
                    .update(&record.name, |observation| observation.observe(reading.attention, obstruction, reading.occupancy));
            }
            Ok(None) => {
                // Evidence that aged out says nothing any more.
                self.records.observations().update(&record.name, |observation| {
                    if let Some(attention) = observation.attention.as_mut().filter(|attention| attention.is_stale_at(now)) {
                        attention.state = TerminalAttentionState::Unobservable;
                        attention.as_of = now;
                    }
                });
            }
            Err(error) => warn!(launch = %record.name, %error, "terminal screen observation failed"),
        }
    }
}
