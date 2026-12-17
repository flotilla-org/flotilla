//! Feeder processes on the engine: the request a crew's seat makes, the record a stored launch
//! shows its readers, and the [`FeederRecords`] port over the decided store.
//!
//! A request while the newest launch of its process has not ended is served by that launch; a
//! request, or a renewal, once it has ended starts the next. The Process controller writes every
//! edge after the request.

use std::sync::Arc;

use flotilla_resources::feeder_records::{launched, FeederChange, FeederLaunchRequest, FeederRecord, FeederRecords};
use flotilla_schema::{Frozen, Kind, Ref, Text, Timestamp};
use flotilla_schema_sqlite::stream::Service;
use flotilla_state_machines::Resource;

use super::{
    reads::{indexed, keyed, latest, ReadError, Reading, StoreReads, View},
    terminals::{agent_view, holder_vessel},
    EngineError, Lifecycles,
};
use crate::stored::{
    process::{Process, ProcessKind, ProcessKindTag, ProcessRequest},
    process_facts::ProcessLaunchFacts,
    Holder,
};

/// What making a launch's AgentSession takes: the launch's name and the request it serves.
pub type SessionMaker = Arc<dyn Fn(&str, &FeederLaunchRequest) -> Result<(), String> + Send + Sync>;

/// The request `request` makes at `home`.
pub fn request_of(request: &FeederLaunchRequest, home: &str) -> Result<ProcessRequest, String> {
    Ok(ProcessRequest {
        launch_of: request.process.as_str().into(),
        launch: 0,
        kind: ProcessKindTag::Feeder,
        environment: Ref::new(request.environment.clone(), home),
        holder: Holder::vessel(&request.vessel),
        cwd: request.cwd.as_str().into(),
        agent_session: None,
        harness: request.harness.as_str().into(),
        model: request.model.as_deref().map(Text::from),
        shape: request.shape.as_str().into(),
        effort: request.effort.as_deref().map(Text::from),
        brief: Frozen::new(request.brief.clone()).map_err(|error| format!("freeze the brief: {error}"))?,
    })
}

/// `view` as a reader sees it, with the harness its launch was realised with.
pub(crate) fn record(read: &Reading, view: View<ProcessKind>) -> Result<FeederRecord, ReadError> {
    let agent = read.get::<ProcessLaunchFacts>(&view.name, &view.home).map(|found| agent_view(&found.value.agent));
    let request = view.request;
    Ok(FeederRecord {
        environment: request.environment.name.to_string(),
        vessel: holder_vessel(&request.holder).unwrap_or_default().to_owned(),
        cwd: request.cwd.into(),
        agent_session: request.agent_session.map(|session| session.name.into()),
        harness: request.harness.into(),
        model: request.model.map(String::from),
        shape: request.shape.into(),
        brief: request.brief.value().clone(),
        reading: view.judgement.reading(),
        name: view.name,
        home: view.home,
        agent,
    })
}

/// The [`FeederRecords`] port over one decided store, at its home.
pub struct EngineFeeders {
    lifecycles: Arc<dyn Lifecycles<ProcessKind>>,
    reads: StoreReads,
    sessions: SessionMaker,
    changes: tokio::sync::broadcast::Sender<FeederChange>,
}

/// How many changes a slow follower may fall behind by; one that lags rereads everything.
const CHANGES: usize = 256;

/// How often a request that loses a race to another requester of the same process reads again.
const REQUEST_ATTEMPTS: usize = 3;

impl EngineFeeders {
    /// The port over `service`'s store, making each new launch's AgentSession with `sessions`.
    pub fn over(lifecycles: Arc<dyn Lifecycles<ProcessKind>>, service: Arc<Service>, sessions: SessionMaker) -> Self {
        let reads = StoreReads::new(service.store());
        Self { lifecycles, reads, sessions, changes: tokio::sync::broadcast::channel(CHANGES).0 }
    }

    /// Follows the launches in `service`'s log, telling [`FeederRecords::changes`] of each.
    pub fn follow(&self, service: Arc<Service>) -> Result<tokio::task::JoinHandle<()>, String> {
        let mut watch = super::watch::EngineWatch::start(service, [<Resource<Process> as Kind>::CODE, ProcessLaunchFacts::CODE])
            .map_err(|error| error.to_string())?;
        let changes = self.changes.clone();
        Ok(tokio::spawn(async move {
            loop {
                watch.woken().await;
                // No follower is no reason to stop: one may subscribe later.
                watch.take().into_iter().map(feeder_change).for_each(|change| drop(changes.send(change)));
            }
        }))
    }

    fn now() -> Timestamp {
        Timestamp::from_datetime(&flotilla_resources::clock::now())
    }

    fn records(
        &self,
        what: &str,
        views: impl FnOnce(&Reading) -> Result<Vec<View<ProcessKind>>, ReadError>,
    ) -> Result<Vec<FeederRecord>, String> {
        self.reads
            .read(|read| views(read)?.into_iter().map(|view| record(read, view)).collect())
            .map_err(|error| format!("engine feeders {what}: {error}"))
    }

    /// One try at the launch that serves `request` for its process.
    fn serve(&self, request: &ProcessRequest) -> Result<String, EngineError> {
        let process = &request.launch_of;
        match self.lifecycles.newest_launch(process)? {
            Some(held) if held.spec().environment != request.environment || held.spec().holder != request.holder => {
                Err(EngineError::Failed(format!(
                    "feeder {process} is held in environment {} for {:?}",
                    held.spec().environment.name,
                    held.spec().holder
                )))
            }
            Some(held) if held.state().accepting() => Ok(held.name().to_owned()),
            Some(held) if held.state().releasing() => Err(super::releasing("feeder", process, held.name())),
            Some(held) => self.lifecycles.replace_launch(process, held.name(), request.clone(), Self::now()),
            None => self.lifecycles.request(process, request.clone(), Self::now()).map(|created| created.name().to_owned()),
        }
    }
}

impl FeederRecords for EngineFeeders {
    fn home(&self) -> &str {
        self.lifecycles.home()
    }

    fn codes(&self) -> Vec<flotilla_schema::KindCode> {
        vec![<Resource<Process> as Kind>::CODE, ProcessLaunchFacts::CODE]
    }

    fn cursor(&self) -> Option<Box<dyn flotilla_resources::lifecycle_reads::ChangeCursor<FeederChange>>> {
        match super::kind_cursor::KindCursor::start(&self.reads, self.codes(), feeder_change) {
            Ok(cursor) => Some(Box::new(cursor)),
            Err(error) => {
                tracing::warn!(%error, "the log could not be followed from here; readers read afresh");
                None
            }
        }
    }

    fn get(&self, name: &str) -> Result<Option<FeederRecord>, String> {
        let home = self.home().to_owned();
        self.reads
            .read(|read| {
                let view = if launched(name) != name {
                    keyed::<ProcessKind>(read, name, &home)?
                } else {
                    latest::<ProcessKind>(read, name, &home)?
                };
                view.map(|view| record(read, view)).transpose()
            })
            .map_err(|error| format!("engine Process/{name}: {error}"))
    }

    fn at(&self, name: &str, home: &str) -> Result<Option<FeederRecord>, String> {
        self.reads
            .read(|read| keyed::<ProcessKind>(read, name, home)?.map(|view| record(read, view)).transpose())
            .map_err(|error| format!("engine Process/{name}: {error}"))
    }

    fn of_vessel(&self, vessel: &str) -> Result<Vec<FeederRecord>, String> {
        self.records(&format!("of vessel {vessel}"), |read| indexed(read, &ProcessRequest::by_holder(&Holder::vessel(vessel))))
    }

    fn live(&self) -> Result<Vec<FeederRecord>, String> {
        let names: Vec<String> =
            self.lifecycles.live().map_err(|error| error.to_string())?.iter().map(|launch| launch.name().to_owned()).collect();
        let home = self.home().to_owned();
        self.records("live here", |read| {
            let mut views = Vec::with_capacity(names.len());
            for name in &names {
                views.extend(keyed::<ProcessKind>(read, name, &home)?);
            }
            Ok(views)
        })
    }

    fn request(&self, request: FeederLaunchRequest) -> Result<String, String> {
        let process = request.process.clone();
        let stored = request_of(&request, self.home())?;
        let mut last = None;
        for _ in 0..REQUEST_ATTEMPTS {
            match self.serve(&stored) {
                Ok(launch) => {
                    (self.sessions)(&launch, &request).map_err(|error| format!("the session of feeder {launch}: {error}"))?;
                    return Ok(launch);
                }
                Err(error @ (EngineError::Refused(_) | EngineError::Unknown | EngineError::Raced { .. })) => last = Some(error),
                Err(error) => return Err(format!("request feeder {process}: {error}")),
            }
        }
        Err(format!("request feeder {process}: {}", last.map(|error| error.to_string()).unwrap_or_default()))
    }

    fn changes(&self) -> tokio::sync::broadcast::Receiver<FeederChange> {
        self.changes.subscribe()
    }
}

fn feeder_change(followed: flotilla_engine_store::follow::Followed) -> FeederChange {
    match followed {
        flotilla_engine_store::follow::Followed::Changed(identity) => FeederChange::Changed { name: identity.name, home: identity.home },
        flotilla_engine_store::follow::Followed::Rescan(_) => FeederChange::Rescanned,
    }
}
