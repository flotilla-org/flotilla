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
//!   launched again is failed, and every feeder of a server that exited is lost. [`FeederProbe`] pushes each as it
//!   finds it.
//!
//! [`Controller`]: super::controller::Controller

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use flotilla_resources::attentions::Reclaiming;
use flotilla_resources::{
    feeder_records::{FeederRecord, FeederRecords, SERVER_EXITED},
    terminal_records::AgentLaunch,
};
use flotilla_schema::{
    read::{EngineRead, Record},
    reads::carry,
    Identity, Kind, KindCode, Text,
};
use flotilla_state_machines::{
    machines::{
        agent_session::{AgentSession, AgentSessionLabel, AgentSessionSpec},
        lifecycle::{Lifecycle, LifecycleState},
        vessel::VesselKind,
    },
    Cause, CauseCategory, Resource,
};

use tokio::sync::mpsc;
use tracing::{debug, warn};

use super::{
    controller::{Actuator, Backing, BackingEvent, Holding, ProviderFailure, Usability},
    environment_actuator::{has_ended, state_of},
    launch_log::StagedFacts,
    reads::{ReadError, Reading, StoreReads},
    terminal_actuator::{environment_teardown, tried_again, AfterFailure, LaunchFailure},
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
        match self.provider.launch(&record).await {
            Ok(FeederLaunched { feeder, agent }) => {
                self.staged.stage(name, ProcessLaunchFacts { agent: stored_agent(&agent) });
                Ok(feeder)
            }
            // Waiting is no failed try, as for a terminal's launch.
            Err(LaunchFailure { message, next: AfterFailure::Wait }) => {
                Err(ProviderFailure::awaiting(transient(message), request.environment.identity()))
            }
            Err(LaunchFailure { message, next: AfterFailure::Retry }) => Err(tried_again(message)),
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
            let state = read.views().in_place().get(&session.name, &session.home)?.map(state).transpose()?;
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
        Ok(super::vessel::reclaiming(read, vessel, &self.home))
    }

    fn usability(&self, read: &Reading, request: &ProcessRequest) -> Result<Vec<Usability>, ReadError> {
        let environment = &request.environment;
        let realised =
            matches!(state_of::<EnvironmentKind>(read, &environment.name, &environment.home)?, Some(LifecycleState::Realised { .. }));
        Ok(vec![Usability { fact: environment.identity(), usable: realised }])
    }
}

const ENVIRONMENT: KindCode = <Resource<Lifecycle<EnvironmentKind>> as Kind>::CODE;
const VESSEL: KindCode = <Resource<Lifecycle<VesselKind>> as Kind>::CODE;
const AGENT_SESSION: KindCode = <Resource<AgentSession> as Kind>::CODE;

fn transient(message: impl Into<Text>) -> Cause {
    Cause::new(CauseCategory::Transient, message)
}

/// How often this home's running feeders are looked at. This is an edge probe: it asks each
/// vessel's server and pushes what ended as a fact; the controller only wakes on those facts and
/// on its log.
pub const FEEDER_PROBE_EVERY: Duration = Duration::from_secs(5);

/// This home's probe of its running feeders: it pushes each one its server says has ended, or
/// whose server is gone, to the controller, and stops a server left running no feeder.
pub struct FeederProbe<P: ?Sized> {
    provider: Arc<P>,
    records: Arc<dyn FeederRecords>,
    backings: mpsc::Sender<BackingEvent>,
}

impl<P> FeederProbe<P>
where
    P: FeederProvider + ?Sized + 'static,
{
    pub fn new(provider: Arc<P>, records: Arc<dyn FeederRecords>, backings: mpsc::Sender<BackingEvent>) -> Self {
        Self { provider, records, backings }
    }

    /// Looks at the running feeders every `every` until the controller stops.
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

    /// Looks at each running feeder once; false once the controller has stopped.
    pub async fn pass(&self) -> bool {
        // A store read, off the async workers.
        let reads = Arc::clone(&self.records);
        let records = match tokio::task::spawn_blocking(carry(move || reads.live())).await.unwrap_or_else(|error| Err(error.to_string())) {
            Ok(records) => records,
            Err(error) => {
                warn!(%error, "feeder probe could not read this home's launches");
                return true;
            }
        };
        for record in records {
            let Some(feeder) = record.feeder_id().map(str::to_owned) else { continue };
            let observed = match backing(self.provider.liveness(&record, &feeder).await, &feeder) {
                Ok(Backing::Present { .. }) => continue,
                Ok(observed) => observed,
                Err(cause) => {
                    debug!(launch = %record.name, ?cause, "feeder probe could not tell whether the feeder runs");
                    continue;
                }
            };
            if self.backings.send(BackingEvent { name: record.name.clone(), observed }).await.is_err() {
                return false;
            }
            self.provider.ended(&record).await;
        }
        true
    }
}
