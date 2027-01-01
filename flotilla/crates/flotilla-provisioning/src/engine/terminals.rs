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
use flotilla_engine_store::{store::StoreHandle, stream::Service};
use flotilla_resources::{
    lifecycle_reads::RecordChange,
    terminal_records::{
        launched, AgentLaunch, TerminalLaunchFacts as FactsView, TerminalLaunchRequest, TerminalLaunchSource, TerminalObservations,
        TerminalProgram, TerminalRecord, TerminalRecords, TerminalRenewal, TerminalStart,
    },
};
use flotilla_schema::{
    read::{EngineRead, HeldRecord, Record},
    CreatedAt, Frozen, Kind, ReadError as Unread, Ref, Text, Timestamp,
};
use flotilla_state_machines::Resource;

use super::{
    reads::{judgement_and_wait, ReadError, Reading, StoreReads},
    record_feed::{RecordFeed, EACH_CREW},
    EngineError, Lifecycles, LiveKind,
};
use crate::stored::{
    terminal_facts::{AgentLaunch as StoredAgent, TerminalEndpoint, TerminalLaunchFacts},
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

/// The vessel `holder` names, for a crew's session.
pub fn holder_vessel(holder: &Holder) -> Option<&str> {
    Holder::vessel_in(&holder.0)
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

pub(crate) fn time(at: Timestamp) -> DateTime<Utc> {
    at.to_datetime().unwrap_or(DateTime::UNIX_EPOCH)
}

/// `held` as a reader sees it, with the facts its launch was realised with.
fn record(read: &Reading, held: &Record<TerminalSessionRequest, impl HeldRecord>) -> Result<TerminalRecord, ReadError> {
    let state = read.in_place();
    let facts = state.get::<TerminalLaunchFacts>(held.name(), held.home())?;
    record_with(read, held, facts.as_ref())
}

/// `part`, which every stored `held` has: one without it does not read.
fn present<S, T>(held: &Record<S, impl HeldRecord>, field: &'static str, part: Option<T>) -> Result<T, Unread> {
    part.ok_or_else(|| Unread::Unreadable { record: held.identity(), field })
}

/// `held` as a reader sees it, with `facts`, those its launch was realised with: each field from its
/// own column, so what only starting it reads (its brief's document, its declared environment) is
/// not fetched.
fn record_with(
    read: &Reading,
    held: &Record<TerminalSessionRequest, impl HeldRecord>,
    facts: Option<&Record<TerminalLaunchFacts, impl HeldRecord>>,
) -> Result<TerminalRecord, ReadError> {
    use TerminalSessionRequest as Request;
    let program = match held.get(Request::SOURCE.then_in(Launch::CAPABILITY))? {
        Some(capability) => TerminalProgram::Agent {
            capability: capability.to_owned(),
            adapter: held.get(Request::SOURCE.then_in(Launch::ADAPTER))?.map(str::to_owned),
            model: held.get(Request::SOURCE.then_in(Launch::MODEL))?.map(str::to_owned),
        },
        None => {
            TerminalProgram::Tool { command: present(held, "command", held.get(Request::SOURCE.then_in(Launch::COMMAND))?)?.to_owned() }
        }
    };
    let environment = held.get(Request::ENVIRONMENT)?;
    let vessel = held.get(Request::HOLDER)?.and_then(|holder| Holder::vessel_in(holder.as_str())).map(str::to_owned);
    // Shim `launch-session-fallback`: an agent's launch an older build created declares no
    // session; its session is named as the launch. Retires when no stored launch lacks one.
    let agent_session = held
        .get(Request::AGENT_SESSION)?
        .map(|session| session.name.to_owned())
        .or_else(|| matches!(program, TerminalProgram::Agent { .. }).then(|| held.name().to_owned()));
    let (judgement, waiting) = judgement_and_wait::<TerminalSessionKind>(read, held)?;
    Ok(TerminalRecord {
        environment: environment.name.to_owned(),
        environment_home: environment.home.to_owned(),
        vessel,
        role: held.get(Request::ROLE)?.to_owned(),
        pool: held.get(Request::POOL)?.to_owned(),
        cwd: held.get(Request::CWD)?.to_owned(),
        program,
        requested_at: held.created()?.unwrap_or(CreatedAt(0)).to_datetime(),
        since: time(held.since(TerminalSessionKind::STATE)?),
        reading: judgement.reading(),
        waiting,
        facts: facts.map(launch_facts).transpose()?,
        agent_session,
        name: held.name().to_owned(),
        home: held.home().to_owned(),
    })
}

/// The facts `facts` show their readers.
fn launch_facts(facts: &Record<TerminalLaunchFacts, impl HeldRecord>) -> Result<FactsView, ReadError> {
    use TerminalLaunchFacts as Facts;
    let endpoint = match facts.get(Facts::ENDPOINT.then_some(TerminalEndpoint::RUNTIME_ROOT))? {
        Some(runtime_root) => {
            let daemon = present(facts, "daemon", facts.get(Facts::ENDPOINT.then_some(TerminalEndpoint::DAEMON))?)?;
            Some((runtime_root.to_owned(), daemon.to_owned()))
        }
        None => None,
    };
    let owned = |text: Option<&str>| text.map(str::to_owned);
    let agent = match facts.get(Facts::AGENT.then_some(StoredAgent::ADAPTER))? {
        Some(adapter) => Some(AgentLaunch {
            adapter: adapter.to_owned(),
            model: owned(facts.get(Facts::AGENT.then_some(StoredAgent::MODEL))?.flatten()),
            stance: present(facts, "stance", facts.get(Facts::AGENT.then_some(StoredAgent::STANCE))?)?.to_owned(),
            home: owned(facts.get(Facts::AGENT.then_some(StoredAgent::HOME))?.flatten()),
            version: owned(facts.get(Facts::AGENT.then_some(StoredAgent::VERSION))?.flatten()),
        }),
        None => None,
    };
    Ok(FactsView { endpoint, agent, build_jobs: facts.get(Facts::BUILD_JOBS)? })
}

/// Session `name`'s newest launch at `home`, or launch `name` itself.
fn launch_at(read: &Reading, name: &str, home: &str) -> Result<Option<TerminalRecord>, ReadError> {
    let state = read.in_place();
    let held = if launched(name) != name {
        state.get::<TerminalSessionRequest>(name, home)?
    } else {
        // Launch numbers are ordered within one home only.
        let mut newest = state.walk_down(TerminalSessionRequest::by_launch(name))?;
        newest.find(|held| held.as_ref().map_or(true, |held| held.home() == home)).transpose()?
    };
    held.map(|held| record(read, &held)).transpose()
}

/// Those of `launches` that read.
fn readable(launches: impl Iterator<Item = Result<TerminalRecord, ReadError>>) -> Result<Vec<TerminalRecord>, ReadError> {
    launches.filter(|launch| launch.as_ref().err().is_none_or(|error| error.unreadable.is_none())).collect()
}

/// Every launch at `home`, by name, joined with the facts of that home's launches read in one scan.
fn scan(read: &Reading, home: &str) -> Result<Vec<Result<TerminalRecord, ReadError>>, ReadError> {
    let state = read.in_place();
    let mut facts = HashMap::new();
    for held in state.every_at::<TerminalLaunchFacts>(home)? {
        let held = held?;
        facts.insert(held.name().to_owned(), held);
    }
    let launches = state.every_at(home)?;
    Ok(launches.map(|held| held.map_err(ReadError::from).and_then(|held| record_with(read, &held, facts.get(held.name())))).collect())
}

/// The [`TerminalRecords`] port over one decided store: this home's sessions through its
/// TerminalSession home, and every home's through keyed, indexed and scanned reads.
pub struct EngineTerminals {
    lifecycles: Arc<dyn Lifecycles<TerminalSessionKind>>,
    reads: StoreReads,
    homes: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
    feed: RecordFeed,
    observations: TerminalObservations,
    /// Launches read into records by listing, index and scan reads, the cost of those reads.
    launches_read: AtomicU64,
}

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
            feed: RecordFeed::new([<Resource<TerminalSession> as Kind>::CODE, TerminalLaunchFacts::CODE], EACH_CREW),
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
        self.feed.follow(service)
    }

    fn now() -> Timestamp {
        Timestamp::from_datetime(&flotilla_resources::clock::now())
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
        super::serve_launch(
            &*self.lifecycles,
            session,
            request,
            |held| {
                (held.environment != request.environment || held.holder != request.holder)
                    .then(|| format!("terminal session {session} is held in environment {} for {:?}", held.environment.name, held.holder))
            },
            "terminal session",
        )
    }
}

impl TerminalRecords for EngineTerminals {
    fn codes(&self) -> Vec<flotilla_schema::KindCode> {
        self.feed.codes()
    }

    fn cursor(&self) -> Option<Box<dyn flotilla_resources::lifecycle_reads::ChangeCursor<RecordChange>>> {
        self.feed.cursor(&self.reads)
    }

    fn home(&self) -> &str {
        self.lifecycles.home()
    }

    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        self.feed.changes()
    }

    fn observations(&self) -> &TerminalObservations {
        &self.observations
    }

    fn get(&self, name: &str, home: Option<&str>) -> Result<Option<TerminalRecord>, String> {
        let home = home.unwrap_or(self.home());
        self.reads.read(|read| launch_at(read, name, home)).map_err(|error| format!("engine TerminalSession/{name}: {error}"))
    }

    fn start(&self, launch: &str, home: Option<&str>) -> Result<Option<TerminalStart>, String> {
        let home = home.unwrap_or(self.home());
        let held = self.reads.read(|read| read.get::<Resource<TerminalSession>>(launch, home));
        let held = held.map_err(|error| format!("engine TerminalSession/{launch}: {error}"))?;
        Ok(held.map(|found| {
            let request = found.value.spec();
            TerminalStart {
                env: request.env.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(),
                brief: match &request.source {
                    Launch::Tool { .. } => None,
                    Launch::Agent { brief, .. } => Some(brief.value().clone()),
                },
            }
        }))
    }

    fn vessels_of(&self, name: &str) -> Result<Vec<String>, String> {
        // A session's name reads its newest launch at each home.
        if launched(name) == name {
            return Ok(self.named(name)?.into_iter().filter_map(|record| record.vessel).collect());
        }
        self.reads
            .read(|read| {
                let mut vessels = Vec::new();
                for held in read.in_place().named::<TerminalSessionRequest>(name)? {
                    vessels.extend(
                        held?.get(TerminalSessionRequest::HOLDER)?.and_then(|holder| Holder::vessel_in(holder.as_str())).map(str::to_owned),
                    );
                }
                Ok(vessels)
            })
            .map_err(|error| format!("engine TerminalSession/{name}: {error}"))
    }

    fn named(&self, name: &str) -> Result<Vec<TerminalRecord>, String> {
        let homes = (self.homes)();
        self.reads
            .read(|read| homes.iter().filter_map(|home| launch_at(read, name, home).transpose()).collect())
            .map_err(|error| format!("engine TerminalSession/{name} at each home: {error}"))
    }

    fn at(&self, home: &str) -> Result<Vec<TerminalRecord>, String> {
        self.scanned(&format!("at {home}"), |read| scan(read, home)?.into_iter().collect())
    }

    fn live(&self) -> Result<Vec<TerminalRecord>, String> {
        // The live index names this home's; each is read by key, so the read follows the launches that
        // can still change, not the history retained beside them.
        let home = self.home();
        self.scanned("live here", |read| {
            let names = read.views().names_at(&TerminalSessionRequest::live(), home)?;
            readable(names.into_iter().filter_map(|name| launch_at(read, name, home).transpose()))
        })
    }

    fn every(&self) -> Result<Vec<TerminalRecord>, String> {
        let homes = (self.homes)();
        self.scanned("at every home", |read| {
            let mut records = Vec::new();
            for home in &homes {
                records.extend(readable(scan(read, home)?.into_iter())?);
            }
            Ok(records)
        })
    }

    fn of_vessel(&self, vessel: &str) -> Result<Vec<TerminalRecord>, String> {
        self.of_vessels(&[vessel.to_owned()])
    }

    fn of_vessels(&self, vessels: &[String]) -> Result<Vec<TerminalRecord>, String> {
        self.scanned(&format!("of vessels {}", vessels.join(", ")), |read| {
            let state = read.in_place();
            let mut records = Vec::new();
            for vessel in vessels {
                for held in state.walk(TerminalSessionRequest::by_holder(&Holder::vessel(vessel)))? {
                    records.push(record(read, &held?)?);
                }
            }
            Ok(records)
        })
    }

    fn of_environment(&self, environment: &str, home: &str) -> Result<Vec<TerminalRecord>, String> {
        // One environment's sessions may be of many convoys: one that does not read costs itself.
        let environment_ref = Ref::new(environment.to_owned(), home);
        let query = TerminalSessionRequest::by_environment(&environment_ref);
        self.scanned(&format!("in environment {environment}"), |read| {
            readable(read.in_place().walk(query)?.map(|held| record(read, &held?)))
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
