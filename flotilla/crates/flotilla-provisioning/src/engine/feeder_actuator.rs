//! The Process controller's provider work for feeders: the shared [`Controller`] realises a
//! feeder launch by starting it on its vessel's Fearnought server, and releases it by stopping it
//! there once its holder has ended.
//!
//! - **Realise** starts the vessel's server if none runs, then the feeder, and gives it its brief
//!   as the conversation's first run. Its identity is the server's feeder id.
//! - **Usable** only while its environment is realised.
//! - **Holder**: its vessel's lease, its environment and its AgentSession. Any ending releases it.
//! - **Release** stops the feeder; the server stops after its last feeder.
//! - **Backing**: a feeder that exited is lost with that reason, one whose agent cannot be
//!   launched again is failed, and every feeder of a server that exited is lost. [`FeederExits`] pushes each as
//!   it happens.
//!
//! [`Controller`]: super::controller::Controller

use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use flotilla_resources::attentions::Reclaiming;
use flotilla_resources::{
    feeder_records::{FeederRecord, FeederRecords, SERVER_EXITED},
    terminal_records::AgentLaunch,
    LOCAL_RETRY_BACKOFF,
};
use flotilla_schema::{
    read::{EngineRead, Record},
    reads::carry,
    Identity, Kind, KindCode, Text,
};
use flotilla_state_machines::{
    machines::{
        agent_session::{AgentSession, AgentSessionLabel, AgentSessionSpec},
        lifecycle::Lifecycle,
        vessel::VesselKind,
    },
    Cause, CauseCategory, Resource,
};

use futures::{
    future::{AbortHandle, Abortable, BoxFuture},
    stream::FuturesUnordered,
    FutureExt as _, StreamExt as _,
};
use tokio::sync::{
    broadcast::error::{RecvError, TryRecvError},
    mpsc,
};
use tracing::{debug, warn};

use super::{
    controller::{Actuator, Backing, BackingEvent, Holding, ProviderFailure, Usability},
    environment_actuator::{environment_realised, has_ended},
    launch_log::StagedFacts,
    reads::{ReadError, Reading, StoreReads},
    terminal_actuator::{environment_teardown, retried_after, tried_again, AfterFailure, LaunchFailure},
    terminals::{holder_vessel, stored_agent},
};
use crate::stored::{
    environment::EnvironmentKind,
    process::{ProcessKind, ProcessRequest},
    process_facts::ProcessLaunchFacts,
};

/// Whether a launch's feeder runs, as its server reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeederLiveness {
    Running,
    /// It exited, and its agent may be launched again: the reason, which starts with
    /// [`flotilla_resources::feeder_records::FEEDER_EXITED`].
    Exited(String),
    /// It exited, and its agent is not launched again, for the reason given.
    Failed(String),
    /// Its server is gone, and it with it.
    ServerGone,
    /// The server could not be asked: no evidence it is gone.
    Unavailable(String),
}

/// A started feeder: the server's id for it, and the harness it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeederLaunched {
    pub feeder: String,
    pub agent: AgentLaunch,
}

/// This host's Fearnought servers, as the Process controller uses them.
#[async_trait]
pub trait FeederProvider: Send + Sync {
    /// Starts `record`'s feeder, starting its vessel's server first if none runs, and gives it its
    /// brief.
    async fn launch(&self, record: &FeederRecord) -> Result<FeederLaunched, LaunchFailure>;
    async fn liveness(&self, record: &FeederRecord, feeder: &str) -> FeederLiveness;
    /// How feeder `feeder` ended, once it has: neither [`FeederLiveness::Running`] nor
    /// [`FeederLiveness::Unavailable`]. While its server cannot be reached it goes on trying.
    async fn until_ended(&self, record: &FeederRecord, feeder: &str) -> FeederLiveness;
    /// Stops feeder `feeder`, and its server once it was the last.
    async fn stop(&self, record: &FeederRecord, feeder: &str) -> Result<(), String>;
    /// `record`'s feeder ended on its own: its server stops once it runs no other.
    async fn ended(&self, record: &FeederRecord);
}

/// The Process kind's [`Actuator`] over this host's Fearnought servers.
pub struct FeederActuator<P: ?Sized> {
    provider: Arc<P>,
    records: Arc<dyn FeederRecords>,
    reads: StoreReads,
    home: String,
    /// The facts each launch's Realise edge writes.
    staged: StagedFacts<ProcessLaunchFacts>,
}

impl<P: ?Sized> FeederActuator<P> {
    pub fn new(
        provider: Arc<P>,
        records: Arc<dyn FeederRecords>,
        reads: StoreReads,
        home: impl Into<String>,
        staged: StagedFacts<ProcessLaunchFacts>,
    ) -> Self {
        Self { provider, records, reads, home: home.into(), staged }
    }

    fn record(&self, name: &str) -> Result<FeederRecord, Cause> {
        self.records
            .get(name)
            .map_err(|error| transient(format!("read feeder {name}: {error}")))?
            .ok_or_else(|| transient(format!("feeder {name} is not held here")))
    }
}

/// What `liveness` says of a running feeder.
pub fn backing(liveness: FeederLiveness, feeder: &str) -> Result<Backing, Cause> {
    match liveness {
        FeederLiveness::Running => Ok(Backing::Present { identity: feeder.to_owned() }),
        FeederLiveness::Exited(reason) => Ok(Backing::Absent { reason: Some(reason) }),
        FeederLiveness::Failed(reason) => Ok(Backing::Failed { reason }),
        FeederLiveness::ServerGone => Ok(Backing::Absent { reason: Some(SERVER_EXITED.to_owned()) }),
        FeederLiveness::Unavailable(message) => Err(transient(message)),
    }
}

#[async_trait]
impl<P> Actuator<ProcessKind> for FeederActuator<P>
where
    P: FeederProvider + ?Sized + 'static,
{
    async fn observe(&self, name: &str, _: &ProcessRequest) -> Result<Backing, Cause> {
        let record = self.record(name)?;
        // A launch never started is started now.
        let Some(feeder) = record.feeder_id().map(str::to_owned) else { return Ok(Backing::Absent { reason: None }) };
        backing(self.provider.liveness(&record, &feeder).await, &feeder)
    }

    async fn realise(&self, name: &str, request: &ProcessRequest) -> Result<String, ProviderFailure> {
        let record = self.record(name).map_err(|cause| ProviderFailure::new(cause, true))?;
        // Waiting is no failed try, as for a terminal's launch.
        let waits = |missing: String| ProviderFailure::awaiting(transient(missing), request.environment.identity());
        match self.provider.launch(&record).await {
            Ok(FeederLaunched { feeder, agent }) => {
                self.staged.stage(name, ProcessLaunchFacts { agent: stored_agent(&agent) });
                Ok(feeder)
            }
            Err(LaunchFailure { message, next: AfterFailure::Wait }) => Err(waits(message)),
            Err(LaunchFailure { message, next: AfterFailure::WaitOrRetry(after) }) => Err(retried_after(after, waits(message))),
            Err(LaunchFailure { message, next: AfterFailure::Retry }) => Err(tried_again(message)),
            Err(LaunchFailure { message, next: AfterFailure::NoRoom }) => Err(ProviderFailure::no_room(transient(message))),
            Err(LaunchFailure { message, next: AfterFailure::GiveUp }) => {
                Err(ProviderFailure::new(Cause::new(CauseCategory::External, message), false))
            }
        }
    }

    async fn release(&self, name: &str, request: &ProcessRequest, identity: Option<&str>) -> Result<(), Cause> {
        let Some(feeder) = identity else { return Ok(()) };
        // An ended container took its server and feeders with it: nothing there can be asked.
        let environment = environment_teardown(&self.reads, &request.environment)?;
        if environment.ended && environment.ends_processes {
            return Ok(());
        }
        let record = self.record(name)?;
        self.provider.stop(&record, feeder).await.map_err(transient)
    }

    fn followed(&self) -> Vec<KindCode> {
        vec![ENVIRONMENT, VESSEL, AGENT_SESSION]
    }

    fn dependencies(&self, request: &ProcessRequest) -> Vec<Identity> {
        let mut depends = vec![request.environment.identity()];
        if let Some(vessel) = holder_vessel(&request.holder) {
            depends.push(Identity { kind: VESSEL, name: vessel.to_owned(), home: self.home.clone() });
        }
        depends.extend(request.agent_session.as_ref().map(|session| session.identity()));
        depends
    }

    fn holder(&self, read: &Reading, _: &str, request: &ProcessRequest) -> Result<Holding, ReadError> {
        let environment = &request.environment;
        if has_ended::<EnvironmentKind>(read, &environment.name, &environment.home)? {
            return Ok(Holding::followed(true, environment.identity()));
        }
        if let Some(session) = &request.agent_session {
            read.readable(&session.identity())?;
            let state = |session: Record<AgentSessionSpec, _>| session.get(AgentSessionSpec::STATE);
            let state = read.in_place().get(&session.name, &session.home)?.map(state).transpose()?;
            if state.is_some_and(|state| state != AgentSessionLabel::Live) {
                return Ok(Holding::followed(true, session.identity()));
            }
        }
        let Some(vessel) = holder_vessel(&request.holder) else { return Ok(Holding::followed(false, environment.identity())) };
        let ended = has_ended::<VesselKind>(read, vessel, &self.home)?;
        Ok(Holding::followed(ended, Identity { kind: VESSEL, name: vessel.to_owned(), home: self.home.clone() }))
    }

    fn told_about(&self, read: &Reading, _: &str, request: &ProcessRequest) -> Result<Option<(String, Reclaiming)>, ReadError> {
        let Some(vessel) = holder_vessel(&request.holder) else { return Ok(None) };
        Ok(super::vessel::reclaiming(&read.in_place(), vessel, &self.home))
    }

    fn usability(&self, read: &Reading, request: &ProcessRequest) -> Result<Vec<Usability>, ReadError> {
        let environment = &request.environment;
        let realised = environment_realised(read, environment)?;
        Ok(vec![Usability { fact: environment.identity(), usable: realised }])
    }
}

const ENVIRONMENT: KindCode = <Resource<Lifecycle<EnvironmentKind>> as Kind>::CODE;
const VESSEL: KindCode = <Resource<Lifecycle<VesselKind>> as Kind>::CODE;
const AGENT_SESSION: KindCode = <Resource<AgentSession> as Kind>::CODE;

fn transient(message: impl Into<Text>) -> Cause {
    Cause::new(CauseCategory::Transient, message)
}

/// Waits for the end of each of this home's running feeders, and pushes it to the controller as a
/// fact: one its server says has exited, or whose server is gone. Each is waited for from the change
/// that started it, those already running from the start.
pub struct FeederExits<P: ?Sized> {
    provider: Arc<P>,
    records: Arc<dyn FeederRecords>,
    backings: mpsc::Sender<BackingEvent>,
}

/// How a feeder ended, with its launch and how often that was pushed before.
type Ended = (FeederRecord, FeederLiveness, u32);

/// The running feeders waited for, by launch.
#[derive(Default)]
struct Waits {
    ends: FuturesUnordered<Abortable<BoxFuture<'static, Ended>>>,
    held: BTreeMap<String, AbortOnDrop>,
}

struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl<P> FeederExits<P>
where
    P: FeederProvider + ?Sized + 'static,
{
    pub fn new(provider: Arc<P>, records: Arc<dyn FeederRecords>, backings: mpsc::Sender<BackingEvent>) -> Self {
        Self { provider, records, backings }
    }

    /// Runs until the controller stops.
    pub async fn run(self) {
        let mut changes = self.records.changes();
        let mut waits = Waits::default();
        self.follow(&mut waits).await;
        loop {
            tokio::select! {
                change = changes.recv() => match change {
                    Ok(_) | Err(RecvError::Lagged(_)) => {
                        // What waits together is one reading.
                        while !matches!(changes.try_recv(), Err(TryRecvError::Empty | TryRecvError::Closed)) {}
                        self.follow(&mut waits).await;
                    }
                    Err(RecvError::Closed) => return,
                },
                Some(ended) = waits.ends.next() => {
                    // One no longer waited for has ended otherwise.
                    let Ok((record, liveness, pushed)) = ended else { continue };
                    let feeder = record.feeder_id().unwrap_or_default();
                    match backing(liveness, feeder) {
                        Ok(observed) => {
                            if self.backings.send(BackingEvent { name: record.name.clone(), observed }).await.is_err() {
                                return;
                            }
                            self.provider.ended(&record).await;
                        }
                        Err(cause) => debug!(launch = %record.name, ?cause, "a feeder's end could not be told"),
                    }
                    // Its record's change ends this wait: until then its end may not be recorded.
                    self.wait(&mut waits, record, pushed + 1);
                }
                () = self.backings.closed() => return,
            }
        }
    }

    /// Waits for the end of each running feeder not yet waited for, and no longer for the others.
    async fn follow(&self, waits: &mut Waits) {
        // A store read, off the async workers.
        let reads = Arc::clone(&self.records);
        let live = match tokio::task::spawn_blocking(carry(move || reads.live())).await.unwrap_or_else(|error| Err(error.to_string())) {
            Ok(live) => live,
            Err(error) => {
                warn!(%error, "this home's feeders could not be read; their ends wait for the next change");
                return;
            }
        };
        let running = live.into_iter().filter(FeederRecord::is_running).collect::<Vec<_>>();
        waits.held.retain(|name, _| running.iter().any(|record| record.name == *name));
        for record in running {
            if !waits.held.contains_key(&record.name) {
                self.wait(waits, record, 0);
            }
        }
    }

    /// Waits for `record`'s feeder to end, its end pushed `pushed` times before.
    fn wait(&self, waits: &mut Waits, record: FeederRecord, pushed: u32) {
        let provider = Arc::clone(&self.provider);
        let name = record.name.clone();
        let (end, handle) = futures::future::abortable(
            async move {
                if pushed > 0 {
                    tokio::time::sleep(LOCAL_RETRY_BACKOFF.delay(pushed)).await;
                }
                let feeder = record.feeder_id().unwrap_or_default().to_owned();
                let liveness = provider.until_ended(&record, &feeder).await;
                (record, liveness, pushed)
            }
            .boxed(),
        );
        waits.ends.push(end);
        waits.held.insert(name, AbortOnDrop(handle));
    }
}
