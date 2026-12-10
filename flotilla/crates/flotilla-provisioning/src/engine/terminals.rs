//! Terminal sessions on the engine (#3108): the request a launch makes, the record a stored launch
//! shows its readers, and the [`TerminalRecords`] port over the decided store.
//!
//! Each launch of a session is a resource of its own (`terminal-<vessel>-<role>#<n>`). A request
//! while the newest launch has not ended is served by that launch; a request, or a renewal, once
//! it has ended starts the next launch. The TerminalSession controller writes every edge after the
//! request, and the launch's facts in the transaction that realises it.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use chrono::{DateTime, Utc};
use flotilla_resources::{
    terminal_records::{
        launched, AgentLaunch, TerminalChange, TerminalLaunchFacts as FactsView, TerminalLaunchRequest, TerminalLaunchSource,
        TerminalObservations, TerminalRecord, TerminalRecords, TerminalRenewal,
    },
    TerminalSession as OldTerminalSession, TerminalSessionSource,
};
use flotilla_schema::{Frozen, Kind, Ref, Text, Timestamp};
use flotilla_schema_sqlite::{stream::Service, StoreHandle};
use flotilla_state_machines::Resource;

use super::{
    reads::{indexed, keyed, latest, view, ReadError, Reading, StoreReads, View},
    EngineError, Lifecycles,
};
use crate::stored::{
    terminal_facts::{AgentLaunch as StoredAgent, TerminalLaunchFacts},
    terminal_session::{Launch, TerminalSession, TerminalSessionKind, TerminalSessionRequest},
    Holder,
};

/// The request `request` makes at `home`.
pub fn request_of(request: &TerminalLaunchRequest, home: &str) -> Result<TerminalSessionRequest, String> {
    Ok(TerminalSessionRequest {
        launch_of: request.session.as_str().into(),
        launch: 0,
        environment: Ref::new(request.environment.clone(), home),
        holder: request.vessel.as_deref().map(Holder::vessel),
        role: request.role.as_str().into(),
        pool: request.pool.as_str().into(),
        cwd: request.cwd.as_str().into(),
        env: request.env.iter().map(|(name, value)| (name.into(), value.into())).collect(),
        source: match &request.source {
            TerminalLaunchSource::Tool { command } => Launch::Tool { command: command.as_str().into() },
            TerminalLaunchSource::Agent { capability, adapter, model, brief } => Launch::Agent {
                capability: capability.as_str().into(),
                adapter: adapter.as_deref().map(Text::from),
                model: model.as_deref().map(Text::from),
                brief: Frozen::new(brief.clone()).map_err(|error| format!("freeze the brief: {error}"))?,
            },
        },
        agent_session: None,
    })
}

/// The request old TerminalSession `obj` made at `home`, for its import: a crew session is held
/// for its vessel, a tool for no one.
pub fn request_of_old(obj: &flotilla_resources::ResourceObject<OldTerminalSession>, home: &str) -> Result<TerminalSessionRequest, String> {
    let spec = &obj.spec;
    let (source, holder) = match &spec.source {
        TerminalSessionSource::Tool { command } => (Launch::Tool { command: command.as_str().into() }, None),
        TerminalSessionSource::Agent { selector, brief, context, .. } => {
            let brief = brief.clone();
            (
                Launch::Agent {
                    capability: selector.capability.as_str().into(),
                    adapter: selector.adapter.as_deref().map(Text::from),
                    model: selector.model.as_deref().map(Text::from),
                    brief: Frozen::new(brief).map_err(|error| format!("freeze the brief: {error}"))?,
                },
                Some(Holder::vessel(&context.vessel_ref)),
            )
        }
    };
    Ok(TerminalSessionRequest {
        launch_of: obj.metadata.name.as_str().into(),
        launch: 0,
        environment: Ref::new(spec.env_ref.clone(), home),
        holder,
        role: spec.role.as_str().into(),
        pool: spec.pool.as_str().into(),
        cwd: spec.cwd.as_str().into(),
        env: spec.env.iter().map(|(name, value)| (name.into(), value.into())).collect(),
        source,
        agent_session: None,
    })
}

/// The vessel `holder` names, for a crew's session.
pub fn holder_vessel(holder: &Holder) -> Option<&str> {
    holder.0.strip_prefix("vessel:")
}

/// The launch request `request` shows its readers.
pub fn launch_request_of(request: &TerminalSessionRequest) -> TerminalLaunchRequest {
    TerminalLaunchRequest {
        session: request.launch_of.to_string(),
        environment: request.environment.name.to_string(),
        vessel: request.holder.as_ref().and_then(holder_vessel).map(str::to_owned),
        role: request.role.to_string(),
        pool: request.pool.to_string(),
        cwd: request.cwd.to_string(),
        env: request.env.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(),
        source: source_of(&request.source),
    }
}

fn source_of(launch: &Launch) -> TerminalLaunchSource {
    match launch {
        Launch::Tool { command } => TerminalLaunchSource::Tool { command: command.to_string() },
        Launch::Agent { capability, adapter, model, brief } => TerminalLaunchSource::Agent {
            capability: capability.to_string(),
            adapter: adapter.as_deref().map(String::from),
            model: model.as_deref().map(String::from),
            brief: brief.value().clone(),
        },
    }
}

/// The facts `facts` show their readers.
pub fn facts_view(facts: &TerminalLaunchFacts) -> FactsView {
    FactsView {
        endpoint: facts.endpoint.as_ref().map(|endpoint| (endpoint.runtime_root.to_string(), endpoint.daemon.to_string())),
        agent: facts.agent.as_ref().map(agent_view),
        build_jobs: facts.build_jobs,
    }
}

/// The stored facts `facts` make.
pub fn stored_facts(facts: &FactsView) -> TerminalLaunchFacts {
    use crate::stored::terminal_facts::TerminalEndpoint;
    TerminalLaunchFacts {
        endpoint: facts
            .endpoint
            .as_ref()
            .map(|(runtime_root, daemon)| TerminalEndpoint { runtime_root: runtime_root.as_str().into(), daemon: daemon.as_str().into() }),
        agent: facts.agent.as_ref().map(stored_agent),
        build_jobs: facts.build_jobs,
    }
}

/// The harness a launch ran, as its readers see it: a terminal's or a feeder's.
pub(crate) fn agent_view(agent: &StoredAgent) -> AgentLaunch {
    AgentLaunch {
        adapter: agent.adapter.to_string(),
        model: agent.model.as_deref().map(String::from),
        stance: agent.stance.to_string(),
        home: agent.home.as_deref().map(String::from),
        version: agent.version.as_deref().map(String::from),
    }
}

/// The stored record of the harness a launch ran.
pub(crate) fn stored_agent(agent: &AgentLaunch) -> StoredAgent {
    StoredAgent {
        adapter: agent.adapter.as_str().into(),
        model: agent.model.as_deref().map(Text::from),
        stance: agent.stance.as_str().into(),
        home: agent.home.as_deref().map(Text::from),
        version: agent.version.as_deref().map(Text::from),
    }
}

fn time(at: Timestamp) -> DateTime<Utc> {
    at.to_datetime().unwrap_or(DateTime::UNIX_EPOCH)
}

/// `view` as a reader sees it, with the facts its launch was realised with.
pub(crate) fn record(read: &Reading, view: View<TerminalSessionKind>) -> Result<TerminalRecord, ReadError> {
    let facts = read.get::<TerminalLaunchFacts>(&view.name, &view.home).map(|found| facts_view(&found.value));
    Ok(record_with(view, facts))
}

/// The facts of every launch realised at `home`, by launch: one scan, joined by the caller.
fn facts_at(read: &Reading, home: &str) -> Result<HashMap<String, FactsView>, ReadError> {
    Ok(read.every::<TerminalLaunchFacts>(home).into_iter().map(|found| (found.name, facts_view(&found.value))).collect())
}

/// `view` as a reader sees it, with `facts`, those its launch was realised with.
fn record_with(view: View<TerminalSessionKind>, facts: Option<FactsView>) -> TerminalRecord {
    let requested_at = view.created;
    let request = &view.request;
    TerminalRecord {
        environment: request.environment.name.to_string(),
        environment_home: request.environment.home.to_string(),
        vessel: request.holder.as_ref().and_then(holder_vessel).map(str::to_owned),
        role: request.role.to_string(),
        pool: request.pool.to_string(),
        cwd: request.cwd.to_string(),
        env: request.env.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(),
        source: source_of(&request.source),
        requested_at,
        since: time(view.since),
        reading: view.judgement.reading(),
        facts,
        // Shim `launch-session-fallback`: an agent's launch an older build created declares no
        // session; its session is named as the launch. Retires when no stored launch lacks one.
        agent_session: request
            .agent_session
            .as_ref()
            .map(|session| session.name.to_string())
            .or_else(|| matches!(request.source, Launch::Agent { .. }).then(|| view.name.clone())),
        name: view.name,
        home: view.home,
    }
}

/// The [`TerminalRecords`] port over one decided store: this home's sessions through its
/// TerminalSession home, and every home's through keyed, indexed and scanned reads.
pub struct EngineTerminals {
    lifecycles: Arc<dyn Lifecycles<TerminalSessionKind>>,
    reads: StoreReads,
    homes: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
    changes: tokio::sync::broadcast::Sender<TerminalChange>,
    observations: TerminalObservations,
    /// Launches read into records by listing, index and scan reads, the cost of those reads.
    launches_read: AtomicU64,
}

/// How many changes a slow follower may fall behind by; one that lags rereads everything.
const CHANGES: usize = 256;

/// How often a request that loses a race to another requester of the same session reads again.
const REQUEST_ATTEMPTS: usize = 3;

impl EngineTerminals {
    /// The port over `store`, whose homes `homes` names.
    pub fn new(
        lifecycles: Arc<dyn Lifecycles<TerminalSessionKind>>,
        store: Arc<StoreHandle>,
        homes: impl Fn() -> Vec<String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            lifecycles,
            reads: StoreReads::new(store),
            homes: Arc::new(homes),
            changes: tokio::sync::broadcast::channel(CHANGES).0,
            observations: TerminalObservations::default(),
            launches_read: AtomicU64::new(0),
        }
    }

    /// How many launches listing, index and scan reads have read, for read-cost tests.
    pub fn launches_read(&self) -> u64 {
        self.launches_read.load(Ordering::Relaxed)
    }

    /// The port over `service`'s store and homes.
    pub fn over(lifecycles: Arc<dyn Lifecycles<TerminalSessionKind>>, service: Arc<Service>) -> Self {
        let store = service.store();
        Self::new(lifecycles, store, move || service.homes())
    }

    /// Follows the sessions' records and facts in `service`'s log, at every home, telling
    /// [`TerminalRecords::changes`] of each. It runs at the store's commits.
    pub fn follow(&self, service: Arc<Service>) -> Result<tokio::task::JoinHandle<()>, String> {
        let mut watch = super::watch::EngineWatch::start(service, [<Resource<TerminalSession> as Kind>::CODE, TerminalLaunchFacts::CODE])
            .map_err(|error| error.to_string())?;
        let changes = self.changes.clone();
        Ok(tokio::spawn(async move {
            loop {
                watch.woken().await;
                // No follower is no reason to stop: one may subscribe later.
                watch.take().into_iter().map(terminal_change).for_each(|change| drop(changes.send(change)));
            }
        }))
    }

    fn now() -> Timestamp {
        Timestamp::from_datetime(&flotilla_resources::clock::now())
    }

    fn records(
        &self,
        what: &str,
        views: impl FnOnce(&Reading) -> Result<Vec<View<TerminalSessionKind>>, ReadError>,
    ) -> Result<Vec<TerminalRecord>, String> {
        let records: Vec<TerminalRecord> = self
            .reads
            .read(|read| views(read)?.into_iter().map(|view| record(read, view)).collect())
            .map_err(|error| format!("engine terminal sessions {what}: {error}"))?;
        self.launches_read.fetch_add(records.len() as u64, Ordering::Relaxed);
        Ok(records)
    }

    /// Every launch at `home`, joined with the facts of that home's launches read in one scan.
    fn scan(read: &Reading, home: &str) -> Result<Vec<TerminalRecord>, ReadError> {
        let mut held = read.every::<Resource<TerminalSession>>(home);
        held.sort_by_key(|found| found.arrival);
        let views = held.into_iter().map(|found| view::<TerminalSessionKind>(read, found)).collect::<Result<Vec<_>, _>>()?;
        let mut facts = facts_at(read, home)?;
        Ok(views
            .into_iter()
            .map(|view| {
                let launched = facts.remove(&view.name);
                record_with(view, launched)
            })
            .collect())
    }

    /// The records `scanned` reads, counted as read.
    fn scanned(
        &self,
        what: &str,
        scanned: impl FnOnce(&Reading) -> Result<Vec<TerminalRecord>, ReadError>,
    ) -> Result<Vec<TerminalRecord>, String> {
        let records = self.reads.read(scanned).map_err(|error| format!("engine terminal sessions {what}: {error}"))?;
        self.launches_read.fetch_add(records.len() as u64, Ordering::Relaxed);
        Ok(records)
    }

    /// One try at the launch that serves `request` for its session.
    fn serve(&self, request: &TerminalSessionRequest) -> Result<String, EngineError> {
        let session = &request.launch_of;
        match self.lifecycles.newest_launch(session)? {
            Some(held) if held.spec().environment != request.environment || held.spec().holder != request.holder => {
                Err(EngineError::Failed(format!(
                    "terminal session {session} is held in environment {} for {:?}",
                    held.spec().environment.name,
                    held.spec().holder
                )))
            }
            Some(held) if held.state().accepting() => Ok(held.name().to_owned()),
            Some(held) if held.state().releasing() => Err(super::releasing("terminal session", session, held.name())),
            Some(held) => self.lifecycles.replace_launch(session, held.name(), request.clone(), Self::now()),
            None => self.lifecycles.request(session, request.clone(), Self::now()).map(|created| created.name().to_owned()),
        }
    }
}

impl TerminalRecords for EngineTerminals {
    fn codes(&self) -> Vec<flotilla_schema::KindCode> {
        vec![<Resource<TerminalSession> as Kind>::CODE, TerminalLaunchFacts::CODE]
    }

    fn cursor(&self) -> Option<Box<dyn flotilla_resources::lifecycle_reads::ChangeCursor<TerminalChange>>> {
        let cursor = super::kind_cursor::KindCursor::start(
            &self.reads,
            [<Resource<TerminalSession> as Kind>::CODE, TerminalLaunchFacts::CODE],
            terminal_change,
        );
        match cursor {
            Ok(cursor) => Some(Box::new(cursor)),
            Err(error) => {
                tracing::warn!(%error, "the log could not be followed from here; readers read afresh");
                None
            }
        }
    }

    fn home(&self) -> &str {
        self.lifecycles.home()
    }

    fn changes(&self) -> tokio::sync::broadcast::Receiver<TerminalChange> {
        self.changes.subscribe()
    }

    fn observations(&self) -> &TerminalObservations {
        &self.observations
    }

    fn get(&self, name: &str, home: Option<&str>) -> Result<Option<TerminalRecord>, String> {
        let home = home.unwrap_or(self.home()).to_owned();
        self.reads
            .read(|read| {
                let view = if launched(name) != name {
                    keyed::<TerminalSessionKind>(read, name, &home)?
                } else {
                    latest::<TerminalSessionKind>(read, name, &home)?
                };
                view.map(|view| record(read, view)).transpose()
            })
            .map_err(|error| format!("engine TerminalSession/{name}: {error}"))
    }

    fn named(&self, name: &str) -> Result<Vec<TerminalRecord>, String> {
        let homes = (self.homes)();
        self.reads
            .read(|read| {
                let mut records = Vec::new();
                for home in &homes {
                    let view = if launched(name) != name {
                        keyed::<TerminalSessionKind>(read, name, home)?
                    } else {
                        latest::<TerminalSessionKind>(read, name, home)?
                    };
                    if let Some(view) = view {
                        records.push(record(read, view)?);
                    }
                }
                Ok(records)
            })
            .map_err(|error| format!("engine TerminalSession/{name} at each home: {error}"))
    }

    fn at(&self, home: &str) -> Result<Vec<TerminalRecord>, String> {
        self.scanned(&format!("at {home}"), |read| Self::scan(read, home))
    }

    fn live(&self) -> Result<Vec<TerminalRecord>, String> {
        // The writer holds this home's live launches; each is read by key, so the read follows
        // the launches that can still change, not the history retained beside them.
        let names: Vec<String> =
            self.lifecycles.live().map_err(|error| error.to_string())?.iter().map(|launch| launch.name().to_owned()).collect();
        let home = self.home().to_owned();
        self.scanned("live here", |read| {
            let mut records = Vec::with_capacity(names.len());
            for name in &names {
                if let Some(view) = keyed::<TerminalSessionKind>(read, name, &home)? {
                    records.push(record(read, view)?);
                }
            }
            Ok(records)
        })
    }

    fn every(&self) -> Result<Vec<TerminalRecord>, String> {
        let homes = (self.homes)();
        self.scanned("at every home", |read| {
            let mut records = Vec::new();
            for home in &homes {
                records.extend(Self::scan(read, home)?);
            }
            Ok(records)
        })
    }

    fn of_vessel(&self, vessel: &str) -> Result<Vec<TerminalRecord>, String> {
        self.records(&format!("of vessel {vessel}"), |read| indexed(read, &TerminalSessionRequest::by_holder(&Holder::vessel(vessel))))
    }

    fn of_vessels(&self, vessels: &[String]) -> Result<Vec<TerminalRecord>, String> {
        self.records(&format!("of {} vessels", vessels.len()), |read| {
            let mut views = Vec::new();
            for vessel in vessels {
                views.extend(indexed(read, &TerminalSessionRequest::by_holder(&Holder::vessel(vessel)))?);
            }
            Ok(views)
        })
    }

    fn of_environment(&self, environment: &str, home: &str) -> Result<Vec<TerminalRecord>, String> {
        self.records(&format!("in environment {environment}"), |read| {
            indexed(read, &TerminalSessionRequest::by_environment(&Ref::new(environment.to_owned(), home)))
        })
    }

    fn request(&self, request: TerminalLaunchRequest) -> Result<String, String> {
        let session = request.session.clone();
        let request = request_of(&request, self.home())?;
        let mut last = None;
        for _ in 0..REQUEST_ATTEMPTS {
            match self.serve(&request) {
                Ok(launch) => return Ok(launch),
                // Another requester launched it first: read again.
                Err(error @ (EngineError::Refused(_) | EngineError::Unknown | EngineError::Raced { .. })) => last = Some(error),
                Err(error) => return Err(format!("request terminal session {session}: {error}")),
            }
        }
        Err(format!("request terminal session {session}: {}", last.map(|error| error.to_string()).unwrap_or_default()))
    }

    fn renew(&self, session: &str) -> Result<TerminalRenewal, String> {
        let held = self
            .lifecycles
            .newest_launch(session)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("terminal session {session} is not held here"))?;
        let newest = held.name().to_owned();
        if held.state().accepting() {
            let record = self.get(&newest, None)?.ok_or_else(|| format!("terminal session {newest} is not held here"))?;
            return Ok(TerminalRenewal::Live(Box::new(record)));
        }
        if held.state().releasing() {
            return Err(super::releasing("terminal session", session, &newest).to_string());
        }
        self.lifecycles
            .replace_launch(session, &newest, held.spec().clone(), Self::now())
            .map(TerminalRenewal::Started)
            .map_err(|error| format!("renew terminal session {session}: {error}"))
    }
}

/// What a followed write of the kinds tells readers.
fn terminal_change(followed: flotilla_engine_store::follow::Followed) -> TerminalChange {
    match followed {
        flotilla_engine_store::follow::Followed::Changed(identity) => TerminalChange::Changed { name: identity.name, home: identity.home },
        flotilla_engine_store::follow::Followed::Rescan(_) => TerminalChange::Rescanned,
    }
}
