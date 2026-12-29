//! Feeder processes on the engine: the request a crew's seat makes, the record a stored launch
//! shows its readers, and the [`FeederRecords`] port over the decided store.
//!
//! A request while the newest launch of its process has not ended is served by that launch; a
//! request, or a renewal, once it has ended starts the next. The Process controller writes every
//! edge after the request.

use std::sync::Arc;

use flotilla_engine_store::stream::Service;
use flotilla_resources::{
    feeder_records::{launched, FeederLaunchRequest, FeederRecord, FeederRecords},
    lifecycle_reads::RecordChange,
    terminal_records::AgentLaunch,
};
use flotilla_schema::{Frozen, Kind, Ref, Text};
use flotilla_state_machines::Resource;

use super::{
    reads::{indexed, keyed, latest, scan, view, Joined, ReadError, Reading, Scan, StoreReads, View},
    record_feed::RecordFeed,
    terminals::{agent_view, holder_vessel, time},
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
    let agent = read.get::<ProcessLaunchFacts>(&view.name, &view.home)?.map(|found| agent_view(&found.value.agent));
    Ok(record_with(view, agent))
}

/// `view` as a reader sees it, with `agent`, the harness its launch was realised with.
fn record_with(view: View<ProcessKind>, agent: Option<AgentLaunch>) -> FeederRecord {
    let request = view.request;
    FeederRecord {
        environment: request.environment.name.to_string(),
        environment_home: request.environment.home.to_string(),
        requested_at: view.created,
        since: time(view.since),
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
    }
}

/// Launch `name`, or a name's newest launch, held at `home`.
fn held(read: &Reading, name: &str, home: &str) -> Result<Option<FeederRecord>, ReadError> {
    let view = if launched(name) != name { keyed::<ProcessKind>(read, name, home)? } else { latest::<ProcessKind>(read, name, home)? };
    view.map(|view| record(read, view)).transpose()
}

/// The [`FeederRecords`] port over one decided store, at its home.
pub struct EngineFeeders {
    lifecycles: Arc<dyn Lifecycles<ProcessKind>>,
    reads: StoreReads,
    homes: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
    sessions: SessionMaker,
    feed: RecordFeed,
}

/// How often a request that loses a race to another requester of the same process reads again.
const REQUEST_ATTEMPTS: usize = 3;

impl EngineFeeders {
    /// The port over `service`'s store, making each new launch's AgentSession with `sessions`.
    pub fn over(lifecycles: Arc<dyn Lifecycles<ProcessKind>>, service: Arc<Service>, sessions: SessionMaker) -> Self {
        let reads = StoreReads::new(service.store());
        let feed = RecordFeed::new([<Resource<Process> as Kind>::CODE, ProcessLaunchFacts::CODE]);
        Self { lifecycles, reads, homes: Arc::new(move || service.homes()), sessions, feed }
    }

    /// Follows the launches in `service`'s log, telling [`FeederRecords::changes`] of each.
    pub fn follow(&self, service: Arc<Service>) -> Result<tokio::task::JoinHandle<()>, String> {
        self.feed.follow(service)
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
        super::serve_launch(
            &*self.lifecycles,
            process,
            request,
            |held| {
                (held.environment != request.environment || held.holder != request.holder)
                    .then(|| format!("feeder {process} is held in environment {} for {:?}", held.environment.name, held.holder))
            },
            "feeder",
        )
    }
}

impl FeederRecords for EngineFeeders {
    fn home(&self) -> &str {
        self.lifecycles.home()
    }

    fn codes(&self) -> Vec<flotilla_schema::KindCode> {
        self.feed.codes()
    }

    fn cursor(&self) -> Option<Box<dyn flotilla_resources::lifecycle_reads::ChangeCursor<RecordChange>>> {
        self.feed.cursor(&self.reads)
    }

    fn get(&self, name: &str) -> Result<Option<FeederRecord>, String> {
        self.at(name, self.home())
    }

    fn at(&self, name: &str, home: &str) -> Result<Option<FeederRecord>, String> {
        self.reads.read(|read| held(read, name, home)).map_err(|error| format!("engine Process/{name}: {error}"))
    }

    fn named(&self, name: &str) -> Result<Vec<FeederRecord>, String> {
        let homes = (self.homes)();
        self.reads
            .read(|read| homes.iter().filter_map(|home| held(read, name, home).transpose()).collect())
            .map_err(|error| format!("engine Process/{name} at each home: {error}"))
    }

    fn every(&self) -> Result<Vec<FeederRecord>, String> {
        let homes = (self.homes)();
        self.reads
            .read(|read| {
                let mut records = Vec::new();
                for home in &homes {
                    let mut facts = Joined::<ProcessLaunchFacts>::at(read, home)?;
                    records.extend(scan::<ProcessKind, _>(read, home, Scan::Listing, |view| {
                        let agent = facts.take(&view.name)?.map(|found| agent_view(&found.value.agent));
                        Ok(record_with(view, agent))
                    })?);
                }
                Ok(records)
            })
            .map_err(|error| format!("engine feeders at every home: {error}"))
    }

    fn of_vessel(&self, vessel: &str) -> Result<Vec<FeederRecord>, String> {
        self.records(&format!("of vessel {vessel}"), |read| indexed(read, &ProcessRequest::by_holder(&Holder::vessel(vessel))))
    }

    fn of_vessels(&self, vessels: &[String]) -> Result<Vec<FeederRecord>, String> {
        self.records(&format!("of {} vessels", vessels.len()), |read| {
            let mut views = Vec::new();
            for vessel in vessels {
                views.extend(indexed(read, &ProcessRequest::by_holder(&Holder::vessel(vessel)))?);
            }
            Ok(views)
        })
    }

    fn of_environment(&self, environment: &str) -> Result<Vec<FeederRecord>, String> {
        // One environment's feeders may be of many convoys: one that does not read costs itself.
        let environment_ref = Ref::new(environment.to_owned(), self.home());
        let query = ProcessRequest::by_environment(&environment_ref);
        self.reads
            .read(|read| {
                let held = read.views().select::<_, Resource<Process>>(&query)?;
                let mut records = Vec::with_capacity(held.found.len());
                for found in held.found {
                    match view(read, found).and_then(|view| record(read, view)) {
                        Ok(launch) => records.push(launch),
                        Err(error) if error.unreadable.is_some() => {}
                        Err(error) => return Err(error),
                    }
                }
                Ok(records)
            })
            .map_err(|error| format!("engine feeders in environment {environment}: {error}"))
    }

    fn live(&self) -> Result<Vec<FeederRecord>, String> {
        let names: Vec<String> =
            self.lifecycles.live().map_err(|error| error.to_string())?.iter().map(|launch| launch.name().to_owned()).collect();
        let home = self.home().to_owned();
        self.reads
            .read(|read| {
                let mut records = Vec::with_capacity(names.len());
                for name in &names {
                    match keyed::<ProcessKind>(read, name, &home).and_then(|view| view.map(|view| record(read, view)).transpose()) {
                        Ok(found) => records.extend(found),
                        // Moved since to what does not read, or its launch facts do not.
                        Err(error) if error.unreadable.is_some() => {}
                        Err(error) => return Err(error),
                    }
                }
                Ok(records)
            })
            .map_err(|error| format!("engine feeders live here: {error}"))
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

    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        self.feed.changes()
    }
}
