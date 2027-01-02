//! A crew seat's session, whichever way its agent runs. What judges, lists, addresses, resumes or
//! grants anything to a crew asks these, so a crew is treated the same however it runs, and a new
//! way to run one is added here and in the records it is read from, not in its readers.
//!
//! Two reads, by cost. A [`CrewLaunch`] is one launch as its record reads, with nothing joined: a
//! read of launches costs a keyed or indexed read of each record set and no more, and a launch
//! that does not read costs only itself where the set is not named by it. A [`CrewSession`] is a
//! session's newest launch joined with the vessel launch it is held for, what this home observes of
//! it, and whether its environment can serve it.
//!
//! A launch that was released is no session's newest here, and one that ended is read only while
//! its vessel launch has not: what ended with its vessel, and an ended tool held for none, reads as
//! absent.
//!
//! What is a terminal's alone, its screen, its pool and who sits at it, is asked of
//! [`CrewSession::terminal`], which is none for a session that has no terminal. What is asked only of
//! terminals, of any session's, goes to the terminal records with a [`TerminalsOnly`] saying why.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

use chrono::{DateTime, Utc};
use flotilla_protocol::{AgentActivity, ConfiguredResourceLimits, CrewAttention, LifecycleReading};
use flotilla_schema::KindCode;
use futures::{stream::BoxStream, StreamExt};
use tokio::sync::broadcast::{self, error::RecvError};

use crate::{
    agent_activity::{agent_attention, AgentActivityView},
    background_runs::BackgroundRuns,
    convoy_reads::ConvoyRead,
    environment_records::EnvironmentRecord,
    feeder_records::{FeederRecord, FeederRecords, FEEDER_EXITED},
    launch_observations::DeliveryObservation,
    lifecycle_reads::{ChangeCursor, CursorSince, LifecycleReads, RecordChange, TerminalsOnly, Told},
    terminal_records::{launched, AgentLaunch, TerminalObservation, TerminalRecord, TerminalRecords, PROCESS_EXITED},
    vessel_records::VesselRecord,
    DeliveryRefusals, ScreenObstruction, TerminalAttentionState,
};

/// What a session's launch is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrewState {
    /// Requested, or trying again.
    Starting,
    Running,
    /// What ran it lost it.
    Lost,
    /// Its process exited, or it was released.
    Stopped,
    Failed,
}

impl CrewState {
    /// What a launch reading `reading` is doing, where one whose process exited says so in a reason
    /// starting with `exited`.
    fn of(reading: &LifecycleReading, exited: &str) -> Self {
        match reading {
            LifecycleReading::Ready { .. } => Self::Running,
            LifecycleReading::InProgress | LifecycleReading::Retrying { .. } | LifecycleReading::Exhausted { .. } => Self::Starting,
            LifecycleReading::Lost { reason: Some(reason) } if reason.starts_with(exited) => Self::Stopped,
            LifecycleReading::Lost { .. } => Self::Lost,
            LifecycleReading::Released => Self::Stopped,
            LifecycleReading::Failed { .. } | LifecycleReading::GaveUp { .. } => Self::Failed,
        }
    }
}

impl TerminalRecord {
    /// What this launch is doing, as its reading says.
    pub fn state(&self) -> CrewState {
        CrewState::of(&self.reading, PROCESS_EXITED)
    }

    /// Why it is not running, where its reading says.
    pub fn not_running(&self) -> Option<String> {
        self.reading.reason().filter(|_| !self.is_running())
    }
}

impl FeederRecord {
    /// What this launch is doing: a feeder that exited stopped, and one gone with its vessel's
    /// server was lost.
    pub fn state(&self) -> CrewState {
        CrewState::of(&self.reading, FEEDER_EXITED)
    }
}

/// One launch of a crew session, as its record reads: nothing is joined to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrewLaunch(Record);

/// The record it is kept in: private, so a reader asks the launch and not which record it is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Record {
    Terminal(Box<TerminalRecord>),
    Feeder(Box<FeederRecord>),
}

impl From<TerminalRecord> for CrewLaunch {
    fn from(record: TerminalRecord) -> Self {
        Self(Record::Terminal(Box::new(record)))
    }
}

impl From<FeederRecord> for CrewLaunch {
    fn from(record: FeederRecord) -> Self {
        Self(Record::Feeder(Box::new(record)))
    }
}

/// `$field` of the record `$launch` is kept in.
macro_rules! of_record {
    ($launch:expr, $record:ident => $field:expr) => {
        match &$launch.0 {
            Record::Terminal($record) => $field,
            Record::Feeder($record) => $field,
        }
    };
}

impl CrewLaunch {
    /// The launch: `<session>#<n>`.
    pub fn name(&self) -> &str {
        of_record!(self, record => &record.name)
    }

    /// The session it is a launch of: its name without the launch number.
    pub fn session(&self) -> &str {
        launched(self.name())
    }

    /// Its launch number, ordered within its home.
    pub fn number(&self) -> u64 {
        crate::launch_name::LaunchName::number_of(self.name())
    }

    /// The home that holds it.
    pub fn home(&self) -> &str {
        of_record!(self, record => &record.home)
    }

    /// The environment it runs in.
    pub fn environment(&self) -> &str {
        of_record!(self, record => &record.environment)
    }

    /// The home of the environment it runs in.
    pub fn environment_home(&self) -> &str {
        of_record!(self, record => &record.environment_home)
    }

    /// The vessel launch it is held for; none for a standalone tool.
    pub fn vessel(&self) -> Option<&str> {
        match &self.0 {
            Record::Terminal(record) => record.vessel.as_deref(),
            Record::Feeder(record) => Some(&record.vessel),
        }
    }

    pub fn role(&self) -> &str {
        match &self.0 {
            Record::Terminal(record) => &record.role,
            Record::Feeder(record) => record.role().unwrap_or_default(),
        }
    }

    /// The directory it started in.
    pub fn cwd(&self) -> &str {
        of_record!(self, record => &record.cwd)
    }

    /// When it was requested.
    pub fn requested_at(&self) -> DateTime<Utc> {
        of_record!(self, record => record.requested_at)
    }

    /// When it entered its current state.
    fn since(&self) -> DateTime<Utc> {
        of_record!(self, record => record.since)
    }

    /// When it started running, while it runs.
    pub fn started_at(&self) -> Option<DateTime<Utc>> {
        self.is_running().then(|| self.since())
    }

    pub fn reading(&self) -> &LifecycleReading {
        of_record!(self, record => &record.reading)
    }

    /// What it is doing, as its reading says.
    pub fn state(&self) -> CrewState {
        of_record!(self, record => record.state())
    }

    pub fn is_running(&self) -> bool {
        matches!(self.reading(), LifecycleReading::Ready { .. })
    }

    /// Whether it runs or is still to: neither ended nor given up.
    pub fn is_live(&self) -> bool {
        matches!(self.state(), CrewState::Starting | CrewState::Running)
    }

    /// Whether its process exited of itself, rather than being released or lost.
    pub fn exited(&self) -> bool {
        self.state() == CrewState::Stopped && *self.reading() != LifecycleReading::Released
    }

    /// Why it is not running, where its reading says.
    pub fn not_running(&self) -> Option<String> {
        self.reading().reason().filter(|_| !self.is_running())
    }

    /// What keeps it from starting: what its last try waits on, or why that failed.
    pub fn waiting(&self) -> Option<&str> {
        of_record!(self, record => record.waiting.as_deref())
    }

    /// Whether it runs an agent rather than a tool.
    pub fn is_agent(&self) -> bool {
        match &self.0 {
            Record::Terminal(record) => record.is_agent(),
            Record::Feeder(_) => true,
        }
    }

    /// The harness it ran, fixed once it is realised; none for a tool's.
    pub fn agent(&self) -> Option<&AgentLaunch> {
        match &self.0 {
            Record::Terminal(record) => record.agent(),
            Record::Feeder(record) => record.agent.as_ref(),
        }
    }

    /// Its crew's id, for an agent's: its AgentSession's name. Unique only within its home.
    pub fn crew_id(&self) -> Option<&str> {
        of_record!(self, record => record.agent_session.as_deref())
    }

    /// The build parallelism it was given, as limits, where it was given its own.
    pub fn limits(&self) -> Option<ConfiguredResourceLimits> {
        self.terminal()?.limits()
    }

    /// Whether its harness reports the agent's turns by calling a hook, rather than what runs it
    /// reading them.
    pub fn reports_by_hook(&self) -> bool {
        matches!(&self.0, Record::Terminal(record) if record.is_agent())
    }

    /// What it runs as, while it runs: the name its terminal pool or its feeder's server knows it by.
    pub fn identity(&self) -> Option<&str> {
        match self.reading() {
            LifecycleReading::Ready { identity } => Some(identity),
            _ => None,
        }
    }

    /// What a person calls it, by what runs it and its session's name.
    pub fn described(&self) -> String {
        let kind = match &self.0 {
            Record::Terminal(_) => "terminal session",
            Record::Feeder(_) => "feeder",
        };
        format!("{kind} {}", self.session())
    }

    /// Its terminal's record, for what is asked of a terminal alone; none where it has none.
    pub fn terminal(&self) -> Option<&TerminalRecord> {
        match &self.0 {
            Record::Terminal(record) => Some(record),
            Record::Feeder(_) => None,
        }
    }

    /// Its feeder's record, for what is asked of a Fearnought conversation alone; none where it is
    /// not one.
    pub fn feeder(&self) -> Option<&FeederRecord> {
        match &self.0 {
            Record::Terminal(_) => None,
            Record::Feeder(record) => Some(record),
        }
    }

    /// Why `environment`, the one it runs in, cannot serve it, if it cannot: it ended, or it is not
    /// ready while the launch waits on it. A launch that has itself ended has nothing to be served,
    /// and an environment with no record here says nothing.
    fn environment_unavailable(&self, environment: Option<&EnvironmentRecord>) -> Option<String> {
        let environment = environment?;
        let unavailable = match self.state() {
            CrewState::Running => environment.reading.ended(),
            CrewState::Starting => !environment.reading.is_ready(),
            CrewState::Lost | CrewState::Stopped | CrewState::Failed => false,
        };
        unavailable
            .then(|| format!("environment {}: {}", environment.name, environment.reading.reason().unwrap_or_else(|| "unavailable".into())))
    }
}

/// What a session's terminal alone has.
#[derive(Clone, Copy, Debug)]
pub struct SessionTerminal<'a> {
    pub launch: &'a TerminalRecord,
    /// What this home observes of it; nothing for another home's.
    pub observation: &'a TerminalObservation,
}

/// The session of one crew seat, or of a standalone tool, as its newest launch at one home reads
/// here. Read, and built only by what stands in for a read.
#[derive(Clone, Debug, PartialEq, bon::Builder)]
pub struct CrewSession {
    #[builder(into)]
    launch: CrewLaunch,
    here: bool,
    holder: Option<VesselRecord>,
    /// What became of the turns this home offered it.
    #[builder(default)]
    pub(crate) delivery: DeliveryObservation,
    /// What this home observes of its terminal, where it has one.
    #[builder(default)]
    pub(crate) observation: TerminalObservation,
    environment_unavailable: Option<String>,
}

impl CrewSession {
    /// Its launch.
    pub fn launch(&self) -> &CrewLaunch {
        &self.launch
    }

    /// Its terminal, for what is a terminal's alone; none where it has none.
    pub fn terminal(&self) -> Option<SessionTerminal<'_>> {
        Some(SessionTerminal { launch: self.launch.terminal()?, observation: &self.observation })
    }

    /// The session's name, which each of its launches is a launch of.
    pub fn name(&self) -> &str {
        self.launch.session()
    }

    /// Its crew's id, for an agent's launch: its AgentSession's name. Unique only within its home.
    pub fn crew_id(&self) -> Option<&str> {
        self.launch.crew_id()
    }

    pub fn role(&self) -> &str {
        self.launch.role()
    }

    /// What became of the turns this home offered it; nothing for another home's.
    pub fn delivery(&self) -> &DeliveryObservation {
        &self.delivery
    }

    /// Whether this home holds it.
    pub fn here(&self) -> bool {
        self.here
    }

    /// The home that holds it, where that is not this one.
    pub fn origin(&self) -> Option<&str> {
        (!self.here).then_some(self.launch.home())
    }

    /// The vessel launch it is held for; none for a standalone tool, or where that launch is not
    /// held here.
    pub fn holder(&self) -> Option<&VesselRecord> {
        self.holder.as_ref()
    }

    /// The convoy whose crew it is.
    pub fn convoy(&self) -> Option<&str> {
        self.holder.as_ref().map(|holder| holder.convoy.as_str())
    }

    /// Whether it is `convoy`'s crew, and not that of another home's convoy of the same name.
    pub fn of(&self, convoy: &ConvoyRead) -> bool {
        self.holder.as_ref().is_some_and(|holder| holder.convoy == convoy.name() && holder.convoy_home == convoy.launch.home)
    }

    /// The work of that convoy it serves.
    pub fn work(&self) -> Option<&str> {
        self.holder.as_ref().map(VesselRecord::work)
    }

    /// Whether it is the session of `role` in work `work`.
    pub fn seats(&self, work: &str, role: &str) -> bool {
        self.work() == Some(work) && self.role() == role
    }

    /// The directory it started in.
    pub fn cwd(&self) -> &str {
        self.launch.cwd()
    }

    pub fn environment(&self) -> &str {
        self.launch.environment()
    }

    /// Why its environment cannot serve it, if it cannot.
    pub fn environment_unavailable(&self) -> Option<&str> {
        self.environment_unavailable.as_deref()
    }

    /// The agent its launch runs, fixed once it is realised.
    pub fn agent(&self) -> Option<&AgentLaunch> {
        self.launch.agent()
    }

    /// Whether it runs an agent rather than a tool.
    pub fn is_agent(&self) -> bool {
        self.launch.is_agent()
    }

    pub fn state(&self) -> CrewState {
        self.launch.state()
    }

    pub fn is_running(&self) -> bool {
        self.launch.is_running()
    }

    /// Why it is not running, where its launch says.
    pub fn not_running(&self) -> Option<String> {
        self.launch.not_running()
    }

    /// Its AgentSession, by name, and the other home it is homed at.
    pub fn agent_session(&self) -> Option<(String, Option<String>)> {
        Some((self.crew_id()?.to_owned(), self.origin().map(str::to_owned)))
    }

    /// The name its terminal's recovery commands use: its pool's, once it has one.
    fn pool_name(&self) -> Option<&str> {
        self.launch.terminal().map(|terminal| terminal.session_id().unwrap_or(self.name()))
    }

    /// The permission prompt open at its terminal while it runs: who asks for what (#6005).
    pub fn permission_asked(&self) -> Option<String> {
        self.observation.asks.describe().filter(|_| self.is_running())
    }

    /// [`Self::permission_asked`], read now. A hook's prompt is held before the session is recorded to
    /// need input, so a reader that saw that finds here what is asked, though this was read before the hook.
    /// Where the prompt was answered since, what this was read with: the session is yet to be
    /// recorded moving on, and a person told meanwhile is told what was asked.
    pub fn permission_asked_now(&self, reads: &dyn LifecycleReads) -> Option<String> {
        let now = self.is_running().then(|| observed(reads, self.here, &self.launch).asks.describe());
        now.flatten().or_else(|| self.permission_asked())
    }

    /// What its agent left running as its last turn ended, and has reported nothing of since, while it
    /// runs itself (#6114): nothing tells of the runs of an agent that has gone.
    pub fn own_runs(&self) -> Option<&BackgroundRuns> {
        self.observation.own_runs.as_ref().filter(|_| self.is_running())
    }

    /// What holds its agent's screen while it runs, for a person: a permission prompt, or what keeps
    /// an idle one from taking a turn (#3460).
    pub fn attention_obstruction(&self) -> Option<String> {
        if let Some(asked) = self.permission_asked() {
            return Some(format!("{asked}: attach with `cleat attach {}` and answer it", self.pool_name()?));
        }
        let obstruction = self.observation.attention_obstruction().filter(|_| self.is_running())?;
        Some(obstruction.describe(self.pool_name()?))
    }

    /// Why a turn cannot be given to it now, for a person: what holds its screen, else the refusals
    /// of the turns offered it (#4795).
    pub fn delivery_obstruction(&self) -> Option<String> {
        self.attention_obstruction().or_else(|| self.refusals(|_| true))
    }

    /// Why it needs a person while it runs: it keeps refusing the turns offered it (#4795).
    pub fn refusals_needing_attention(&self) -> Option<String> {
        self.refusals(DeliveryRefusals::need_attention)
    }

    /// [`Self::refusals_needing_attention`], the same however many more turns are refused.
    pub fn refusal_evidence(&self) -> Option<String> {
        let refusals = self.delivery.refusals.as_ref().filter(|refusals| self.is_running() && refusals.need_attention())?;
        Some(refusals.evidence(self.pool_name()))
    }

    fn refusals(&self, told: impl Fn(&DeliveryRefusals) -> bool) -> Option<String> {
        let refusals = self.delivery.refusals.as_ref().filter(|refusals| self.is_running() && told(refusals))?;
        Some(refusals.describe(self.pool_name()))
    }

    /// Live monitoring state for a person: delivery holds first, then what its terminal shows that
    /// needs an operator, then what the agent's AgentSession says it is doing. A session whose launch
    /// failed needs a person, for the reason [`Self::attention_reason`] gives (#5169); any other that
    /// is not running, or has no AgentSession yet, has none.
    pub fn attention(&self, agent: Option<&AgentActivityView>) -> Option<CrewAttention> {
        match self.state() {
            CrewState::Running => {}
            CrewState::Failed => return Some(CrewAttention::NeedsInput),
            CrewState::Starting | CrewState::Lost | CrewState::Stopped => return None,
        }
        if !self.observation.asks.is_empty() {
            return Some(CrewAttention::NeedsInput);
        }
        if self.delivery.unconfirmed_since.is_some() {
            return Some(CrewAttention::DeliveryUnconfirmed);
        }
        // #4795: a crew that keeps refusing every turn offered it needs a person, as an input prompt
        // does.
        if self.delivery.refusals.as_ref().is_some_and(DeliveryRefusals::need_attention) {
            return Some(CrewAttention::NeedsInput);
        }
        match self.observation.idle_obstruction() {
            Some(ScreenObstruction::ComposerText { .. }) => return Some(CrewAttention::IdleComposerText),
            Some(ScreenObstruction::ScrolledBack) => return Some(CrewAttention::IdleScrolledBack),
            Some(ScreenObstruction::HookReview) | None => {}
        }
        agent_attention(agent?)
    }

    /// Whether its agent, last heard of as `agent`, is between turns: as its terminal's screen or
    /// hooks last said, or, where it has no terminal, as its thread does.
    pub fn is_idle(&self, agent: Option<&AgentActivityView>) -> bool {
        match self.terminal() {
            Some(terminal) => {
                terminal.observation.attention.as_ref().is_some_and(|attention| attention.state == TerminalAttentionState::Idle)
            }
            None => agent
                .and_then(AgentActivityView::live_activity)
                .is_some_and(|activity| matches!(activity, AgentActivity::Idle | AgentActivity::Interrupted)),
        }
    }

    /// Whether a turn can be given to its agent now: it runs, and is known afresh to be idle.
    pub fn at_turn_boundary(&self, agent: Option<&AgentActivityView>, now: DateTime<Utc>) -> bool {
        self.is_running() && self.is_idle(agent) && !self.observation.is_stale_at(now)
    }

    /// Why [`Self::attention`] says a person is needed, or what it waits on before it can start, where
    /// the session itself says: its launch failed, a permission prompt is open, a turn it was given cannot be confirmed, or it keeps refusing the turns offered it
    /// (#5167).
    pub fn attention_reason(&self) -> Option<String> {
        match self.state() {
            CrewState::Failed => self.not_running(),
            CrewState::Running if !self.observation.asks.is_empty() => self.attention_obstruction(),
            CrewState::Running if self.delivery.unconfirmed_since.is_some() => self.delivery.unconfirmable.clone(),
            CrewState::Running => self.refusals_needing_attention(),
            CrewState::Starting => self.launch.waiting().map(str::to_owned),
            CrewState::Lost | CrewState::Stopped => None,
        }
    }
}

/// The records crew sessions are kept in.
struct Sources<'a> {
    terminals: &'a dyn TerminalRecords,
    /// None at a home that runs no feeders, which serves no feeder records.
    feeders: Option<&'a dyn FeederRecords>,
}

fn sources(reads: &dyn LifecycleReads) -> Result<Sources<'_>, String> {
    Ok(Sources { terminals: reads.terminals(TerminalsOnly::CREW_SESSIONS)?, feeders: reads.feeders().ok() })
}

impl Sources<'_> {
    /// The launches `terminals` and `feeders` read of each set.
    fn launches(
        &self,
        terminals: impl FnOnce(&dyn TerminalRecords) -> Result<Vec<TerminalRecord>, String>,
        feeders: impl FnOnce(&dyn FeederRecords) -> Result<Vec<FeederRecord>, String>,
    ) -> Result<Vec<CrewLaunch>, String> {
        let mut launches: Vec<CrewLaunch> = terminals(self.terminals)?.into_iter().map(CrewLaunch::from).collect();
        if let Some(records) = self.feeders {
            launches.extend(feeders(records)?.into_iter().map(CrewLaunch::from));
        }
        Ok(launches)
    }
}

/// The stored kinds crew sessions are read from: a log entry of any other kind changes none.
pub fn codes(reads: &dyn LifecycleReads) -> Result<Vec<KindCode>, String> {
    let sources = sources(reads)?;
    Ok(sources.terminals.codes().into_iter().chain(sources.feeders.into_iter().flat_map(|feeders| feeders.codes())).collect())
}

/// Launch (or session, whose newest launch it reads) `name` held at `home`, or at this home where
/// none is named.
pub fn launch(reads: &dyn LifecycleReads, name: &str, home: Option<&str>) -> Result<Option<CrewLaunch>, String> {
    let sources = sources(reads)?;
    if let Some(record) = sources.terminals.get(name, home)? {
        return Ok(Some(record.into()));
    }
    let Some(feeders) = sources.feeders else { return Ok(None) };
    let record = match home {
        Some(home) => feeders.at(name, home)?,
        None => feeders.get(name)?,
    };
    Ok(record.map(CrewLaunch::from))
}

/// Launch (or session, whose newest launch it reads) `name` at each home holding it.
pub fn launches_named(reads: &dyn LifecycleReads, name: &str) -> Result<Vec<CrewLaunch>, String> {
    sources(reads)?.launches(|terminals| terminals.named(name), |feeders| feeders.named(name))
}

/// The vessel launches those [`launches_named`] reads are held for.
pub fn vessels_of(reads: &dyn LifecycleReads, name: &str) -> Result<BTreeSet<String>, String> {
    let sources = sources(reads)?;
    let mut vessels: BTreeSet<String> = sources.terminals.vessels_of(name)?.into_iter().collect();
    if let Some(feeders) = sources.feeders {
        vessels.extend(feeders.named(name)?.into_iter().map(|record| record.vessel));
    }
    Ok(vessels)
}

/// This home's launches that have not ended and can be read.
pub fn live_launches(reads: &dyn LifecycleReads) -> Result<Vec<CrewLaunch>, String> {
    sources(reads)?.launches(|terminals| terminals.live(), |feeders| feeders.live())
}

/// Every launch at every home that can be read.
pub fn every_launch(reads: &dyn LifecycleReads) -> Result<Vec<CrewLaunch>, String> {
    sources(reads)?.launches(|terminals| terminals.every(), |feeders| feeders.every())
}

/// Every launch held for vessel launch `vessel`, across homes, ended or not.
pub fn launches_aboard(reads: &dyn LifecycleReads, vessel: &str) -> Result<Vec<CrewLaunch>, String> {
    sources(reads)?.launches(|terminals| terminals.of_vessel(vessel), |feeders| feeders.of_vessel(vessel))
}

/// Every launch held for each of `vessels`, across homes, in one read of each record set.
pub fn launches_aboard_each(reads: &dyn LifecycleReads, vessels: &[String]) -> Result<Vec<CrewLaunch>, String> {
    sources(reads)?.launches(|terminals| terminals.of_vessels(vessels), |feeders| feeders.of_vessels(vessels))
}

/// Every launch that runs or ran in environment `environment` of this home and can be read.
pub fn launches_in(reads: &dyn LifecycleReads, environment: &str) -> Result<Vec<CrewLaunch>, String> {
    sources(reads)?
        .launches(|terminals| terminals.of_environment(environment, terminals.home()), |feeders| feeders.of_environment(environment))
}

/// Each session's newest launch among `launches`, by home and session name. Launches at different
/// homes are never compared.
pub fn newest_launches(launches: impl IntoIterator<Item = CrewLaunch>) -> BTreeMap<(String, String), CrewLaunch> {
    let mut newest = BTreeMap::<(String, String), CrewLaunch>::new();
    for launch in launches {
        let key = (launch.home().to_owned(), launch.session().to_owned());
        if newest.get(&key).is_none_or(|held| held.number() < launch.number()) {
            newest.insert(key, launch);
        }
    }
    newest
}

/// Requests the next launch of the session `ended` was the newest launch of here, asking what
/// `ended` asked.
pub fn renew(reads: &dyn LifecycleReads, ended: &CrewLaunch) -> Result<(), String> {
    match &ended.0 {
        Record::Terminal(_) => reads.terminals(TerminalsOnly::CREW_SESSIONS)?.renew(ended.session()).map(|_| ()),
        Record::Feeder(feeder) => {
            let request = feeder.renewal().ok_or_else(|| format!("feeder {} names no role aboard its vessel", feeder.name))?;
            reads.feeders()?.request(request).map(|_| ())
        }
    }
}

/// Every session, at each home holding it.
pub fn listed(reads: &dyn LifecycleReads) -> Result<Vec<CrewSession>, String> {
    let held = reads.joins()?.read(reads, |joins| {
        let launches = newest_launches(joins.launches().cloned()).into_values();
        launches.map(|launch| (launch.vessel().and_then(|vessel| joins.holder(vessel, launch.home())).cloned(), launch)).collect()
    })?;
    Ok(join_listed(reads, held))
}

/// Session `name` at each home holding it.
pub fn named(reads: &dyn LifecycleReads, name: &str) -> Result<Vec<CrewSession>, String> {
    joined(reads, launches_named(reads, name)?)
}

/// Session `name`: this home's where it holds one, else the first other home's by name.
pub fn get(reads: &dyn LifecycleReads, name: &str) -> Result<Option<CrewSession>, String> {
    Ok(named(reads, name)?.into_iter().min_by(|a, b| a.origin().cmp(&b.origin())))
}

/// The session the crew with id `crew_id` runs as: its newest launch is that crew's.
pub fn of_crew(reads: &dyn LifecycleReads, crew_id: &str) -> Result<Option<CrewSession>, String> {
    let sessions = named(reads, launched(crew_id))?.into_iter().filter(|session| session.crew_id() == Some(crew_id));
    Ok(sessions.min_by_key(|session| !session.here()))
}

/// The sessions requested for vessel launch `vessel`, at each home, ended or not: what became of
/// each is part of what the vessel shows.
pub fn of_vessel(reads: &dyn LifecycleReads, vessel: &str) -> Result<Vec<CrewSession>, String> {
    newest_launches(launches_aboard(reads, vessel)?).into_values().map(|launch| of_launch(reads, launch)).collect()
}

/// The sessions of the crews of convoy `convoy`, at each home.
pub fn of_convoy(reads: &dyn LifecycleReads, convoy: &str) -> Result<Vec<CrewSession>, String> {
    let vessels: Vec<String> = reads.vessels()?.of_convoy(convoy)?.into_iter().map(|vessel| vessel.name).collect();
    joined(reads, launches_aboard_each(reads, &vessels)?)
}

/// The sessions in environment `environment` of this home.
pub fn of_environment(reads: &dyn LifecycleReads, environment: &str) -> Result<Vec<CrewSession>, String> {
    joined(reads, launches_in(reads, environment)?)
}

/// `session`'s AgentSession as this home reads it; none when it has none or it cannot be read.
pub fn agent_view(reads: &dyn LifecycleReads, session: &CrewSession) -> Option<AgentActivityView> {
    let (name, origin) = session.agent_session()?;
    reads
        .agent_sessions()
        .and_then(|agents| agents.read(&name, origin.as_deref()))
        .inspect_err(|error| tracing::debug!(session = %session.name(), %error, "a crew's agent activity could not be read"))
        .ok()
        .flatten()
}

/// Launch `launch` as a session of its own, whichever launch of its session it is and whether or
/// not it ended.
pub fn of_launch(reads: &dyn LifecycleReads, launch: impl Into<CrewLaunch>) -> Result<CrewSession, String> {
    let launch = launch.into();
    let holder = holder(reads, &launch)?;
    Ok(join(reads, &mut Environments::default(), launch, holder))
}

/// The seats vessel launch `vessel` serves (#3629 layer 8), by role: a role launched more than once
/// (a vessel placed anew at another home) is served by its most recently requested launch.
pub fn seats(reads: &dyn LifecycleReads, vessel: &str) -> Result<BTreeMap<String, CrewSession>, String> {
    let mut seats = BTreeMap::<String, CrewSession>::new();
    for session in of_vessel(reads, vessel)? {
        if seats.get(session.role()).is_none_or(|held| held.launch.requested_at() < session.launch.requested_at()) {
            seats.insert(session.role().to_owned(), session);
        }
    }
    Ok(seats)
}

/// The sessions of `convoy`'s crews among `sessions`, one of each name: the one on the host its
/// placement chose, else this home's, else another's. Each is judged where its vessel runs.
pub fn crew<'a>(convoy: &ConvoyRead, sessions: impl IntoIterator<Item = &'a CrewSession>) -> BTreeMap<String, CrewSession> {
    let of_convoy = sessions.into_iter().filter(|session| session.of(convoy));
    chosen(convoy, of_convoy, |session| (session.name(), session.holder(), session.here))
}

/// Of `children` of `convoy`, one of each name: by what `described` reads of each, its name, its
/// vessel launch and whether this home holds it.
pub(crate) fn chosen<'a, T: Clone + 'a>(
    convoy: &ConvoyRead,
    children: impl IntoIterator<Item = &'a T>,
    described: impl Fn(&T) -> (&str, Option<&VesselRecord>, bool),
) -> BTreeMap<String, T> {
    let target = convoy.launch.placement().map(|decision| decision.target_host.reference.as_str());
    let mut selected = BTreeMap::<String, (Reverse<u8>, &T)>::new();
    for child in children {
        let (name, vessel, here) = described(child);
        let placed_there = vessel.is_some_and(|vessel| vessel.away_from_convoy() && target == Some(vessel.host.as_str()));
        let rank = Reverse(if placed_there { 2 } else { u8::from(here) });
        if selected.get(name).is_none_or(|(held, _)| rank < *held) {
            selected.insert(name.to_owned(), (rank, child));
        }
    }
    selected.into_iter().map(|(name, (_, child))| (name, child.clone())).collect()
}

/// The newest launch of each session among `launches`, joined, leaving out those that read as
/// absent.
fn joined(reads: &dyn LifecycleReads, launches: Vec<CrewLaunch>) -> Result<Vec<CrewSession>, String> {
    let launches = newest_launches(launches).into_values();
    let held = launches.map(|launch| Ok((holder(reads, &launch)?, launch))).collect::<Result<_, String>>()?;
    Ok(join_listed(reads, held))
}

/// Each launch joined with its holder, leaving out those that read as absent: released, or ended
/// with no live vessel to show what became of it.
fn join_listed(reads: &dyn LifecycleReads, launches: Vec<(Option<VesselRecord>, CrewLaunch)>) -> Vec<CrewSession> {
    let mut environments = Environments::default();
    launches
        .into_iter()
        .filter(|(_, launch)| *launch.reading() != LifecycleReading::Released)
        .filter(|(holder, launch)| !launch.reading().ended() || holder.as_ref().is_some_and(|holder| !holder.reading.ended()))
        .map(|(holder, launch)| join(reads, &mut environments, launch, holder))
        .collect()
}

/// The vessel launch `launch` is held for: at its home, where a vessel usually runs, then at this
/// one, then wherever it is held.
pub fn holder(reads: &dyn LifecycleReads, launch: &CrewLaunch) -> Result<Option<VesselRecord>, String> {
    let Some(vessel) = launch.vessel() else { return Ok(None) };
    let vessels = reads.vessels()?;
    match vessels.get(vessel, Some(launch.home()))? {
        Some(holder) => Ok(Some(holder)),
        None => vessels.find(vessel),
    }
}

/// The environments one read's sessions run in, by name and home, each read once: none for one that
/// is ready, not held, or does not read.
#[derive(Default)]
struct Environments(BTreeMap<(String, String), Option<EnvironmentRecord>>);

impl Environments {
    /// The environment `launch` runs in, where it is not ready; one that cannot be read is of
    /// unknown health, not bad.
    fn unready(&mut self, reads: &dyn LifecycleReads, launch: &CrewLaunch) -> Option<&EnvironmentRecord> {
        let (name, home) = (launch.environment(), launch.environment_home());
        let key = (name.to_owned(), home.to_owned());
        let read = || {
            let environments = reads.environments().ok()?;
            // Only one that is not ready is read whole, for why.
            let read = environments.ready(name, home).and_then(|ready| if ready { Ok(None) } else { environments.get(name, Some(home)) });
            read.unwrap_or_else(|error| {
                tracing::debug!(environment = %launch.environment(), %error, "a crew session's environment could not be read");
                None
            })
        };
        self.0.entry(key).or_insert_with(read).as_ref()
    }
}

/// What this home observes now of the terminal of `launch`; nothing for another home's, or without one.
fn observed(reads: &dyn LifecycleReads, here: bool, launch: &CrewLaunch) -> TerminalObservation {
    let screen = || reads.terminals(TerminalsOnly::CREW_SESSIONS).ok()?.observations().get(launch.name());
    launch.terminal().filter(|_| here).and_then(|_| screen()).unwrap_or_default()
}

fn join(reads: &dyn LifecycleReads, environments: &mut Environments, launch: CrewLaunch, holder: Option<VesselRecord>) -> CrewSession {
    let here = reads.home().is_ok_and(|home| home == launch.home());
    let observation = observed(reads, here, &launch);
    let delivery = reads.deliveries().ok().filter(|_| here).and_then(|deliveries| deliveries.get(launch.name())).unwrap_or_default();
    let environment_unavailable = launch.environment_unavailable(environments.unready(reads, &launch));
    CrewSession { launch, here, holder, delivery, observation, environment_unavailable }
}

/// Changes to crew sessions' launches from now on, as their records are written or replicated here;
/// [`RecordChange::Rescanned`] where any were missed. It ends with the store.
pub fn changes(reads: &dyn LifecycleReads) -> Result<BoxStream<'static, RecordChange>, String> {
    let sources = sources(reads)?;
    let feeds = [Some(sources.terminals.changes()), sources.feeders.map(|feeders| feeders.changes())];
    let follow = |feed: broadcast::Receiver<RecordChange>| {
        futures::stream::unfold(feed, |mut feed| async move {
            match feed.recv().await {
                Ok(change) => Some((change, feed)),
                Err(RecvError::Lagged(_)) => Some((RecordChange::Rescanned, feed)),
                Err(RecvError::Closed) => None,
            }
        })
        .boxed()
    };
    Ok(futures::stream::select_all(feeds.into_iter().flatten().map(follow)).boxed())
}

/// A cursor over the changes to crew sessions' launches, at every home, from now on; none where any
/// of their records keeps no log, and a reader then reads everything afresh.
pub fn cursor(reads: &dyn LifecycleReads) -> Result<Option<Box<dyn ChangeCursor<RecordChange>>>, String> {
    let sources = sources(reads)?;
    let cursors = [Some(sources.terminals.cursor()), sources.feeders.map(|feeders| feeders.cursor())];
    let cursors: Option<Vec<_>> = cursors.into_iter().flatten().collect();
    Ok(cursors.map(|cursors| Box::new(Cursors(cursors)) as Box<dyn ChangeCursor<RecordChange>>))
}

/// The cursors over each set of records crew sessions are kept in, read as one.
struct Cursors(Vec<Box<dyn ChangeCursor<RecordChange>>>);

impl ChangeCursor<RecordChange> for Cursors {
    fn pass(&mut self) -> Result<Vec<RecordChange>, String> {
        let mut changes = Vec::new();
        for cursor in &mut self.0 {
            changes.extend(cursor.pass()?);
        }
        Ok(changes)
    }

    fn position(&self) -> u64 {
        self.0.iter().map(|cursor| cursor.position()).min().unwrap_or_default()
    }

    fn read_through(&self) -> BTreeMap<String, u64> {
        self.0.iter().map(|cursor| cursor.read_through()).reduce(earliest).unwrap_or_default()
    }

    fn since(&self, at: &BTreeMap<String, u64>) -> Result<CursorSince, String> {
        let (mut all, mut read) = (BTreeSet::new(), None);
        for cursor in &self.0 {
            match cursor.since(at)? {
                CursorSince::Changed { written, through } => {
                    all.extend(written);
                    read = Some(read.map_or_else(|| through.clone(), |read| earliest(read, through.clone())));
                }
                expired @ CursorSince::Expired(_) => return Ok(expired),
            }
        }
        Ok(CursorSince::Changed { written: all.into_iter().collect(), through: read.unwrap_or_default() })
    }

    fn told(&self) -> Option<Told> {
        self.0.iter().map(|cursor| cursor.told()).collect::<Option<Vec<_>>>().map(Told::together)
    }
}

/// The sequence of each home both `one` and `other` have read through.
fn earliest(one: BTreeMap<String, u64>, other: BTreeMap<String, u64>) -> BTreeMap<String, u64> {
    one.into_iter().filter_map(|(home, through)| other.get(&home).map(|also| (home, through.min(*also)))).collect()
}

/// A session whose launch reads `reading`, running nothing and held for no vessel, for tests.
#[cfg(test)]
pub(crate) fn sample(reading: LifecycleReading) -> CrewSession {
    let launch = TerminalRecord {
        name: "crew-session#1".into(),
        home: "kiwi".into(),
        environment: "env".into(),
        environment_home: "kiwi".into(),
        vessel: None,
        role: "coder".into(),
        pool: "cleat".into(),
        cwd: "/work".into(),
        program: crate::terminal_records::TerminalProgram::Tool { command: "true".into() },
        requested_at: crate::clock::fixed(),
        since: crate::clock::fixed(),
        reading,
        waiting: None,
        facts: None,
        agent_session: None,
    };
    session(launch)
}

/// [`sample`] of a feeder's launch, held for vessel launch `vessel#1`.
#[cfg(test)]
pub(crate) fn fed_sample(reading: LifecycleReading) -> CrewSession {
    session(FeederRecord {
        name: "feeder-vessel#1-coder#1".into(),
        home: "kiwi".into(),
        environment: "env".into(),
        environment_home: "kiwi".into(),
        vessel: "vessel#1".into(),
        cwd: "/work".into(),
        agent_session: None,
        harness: "claude".into(),
        model: None,
        shape: "feeder".into(),
        brief: crate::TerminalBrief { path: "BRIEF.md".into(), content: String::new(), artifact_digest: None, copies: Vec::new() },
        requested_at: crate::clock::fixed(),
        since: crate::clock::fixed(),
        reading,
        waiting: None,
        agent: None,
    })
}

#[cfg(test)]
fn session(launch: impl Into<CrewLaunch>) -> CrewSession {
    CrewSession {
        launch: launch.into(),
        here: true,
        holder: None,
        delivery: DeliveryObservation::default(),
        observation: TerminalObservation::default(),
        environment_unavailable: None,
    }
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::{CanonicalHostId, PlacementDecision, PlacementTargetHost};

    use super::*;
    use crate::convoy_reads::{self, sample_workflow};

    fn convoy(target: Option<&str>) -> ConvoyRead {
        let decision = target.map(|host| PlacementDecision {
            provider_instance: None,
            provider_storage_host: None,
            provider_capture: None,
            kind: "host-direct".into(),
            target_host: PlacementTargetHost { reference: CanonicalHostId::resolved(host), display_name: host.into() },
            minimal_alternatives: Vec::new(),
            escalation_reason: None,
            refused_candidates: Vec::new(),
            viable_not_selected: Vec::new(),
            allocation: None,
            provider_workspace_root: None,
        });
        let mut convoy = convoy_reads::sample("c#1", sample_workflow(&["coder"]));
        convoy.launch.admission_mut().expect("started").placement_decision = decision;
        convoy
    }

    /// `session` as `convoy`'s crew's that `home` holds, read at home `kiwi`.
    fn held(mut session: CrewSession, convoy: &str, home: &str) -> CrewSession {
        match &mut session.launch.0 {
            Record::Terminal(record) => record.home = home.into(),
            Record::Feeder(record) => record.home = home.into(),
        }
        session.here = home == "kiwi";
        session.holder = Some(VesselRecord {
            name: format!("{convoy}-work#1"),
            home: home.into(),
            convoy: convoy.into(),
            convoy_home: "kiwi".into(),
            launch_of: format!("{convoy}-work"),
            host: home.into(),
            requested_at: crate::clock::fixed(),
            since: crate::clock::fixed(),
            reading: LifecycleReading::InProgress,
            realisation: None,
            units: Default::default(),
        });
        session
    }

    const WAYS: [fn(LifecycleReading) -> CrewSession; 2] = [sample, fed_sample];

    // Two homes hold a session of one name: the host the convoy was placed on wins, else this
    // home, whichever order they are read in. Another convoy's session is none of its crew's.
    #[test]
    fn a_crews_session_is_judged_where_its_vessel_runs() {
        for way in WAYS {
            let held = |convoy: &str, home: &str| held(way(LifecycleReading::InProgress), convoy, home);
            for (target, home) in [(Some("pear"), "pear"), (Some("kiwi"), "kiwi"), (None, "kiwi")] {
                for sessions in [[held("c#1", "kiwi"), held("c#1", "pear")], [held("c#1", "pear"), held("c#1", "kiwi")]] {
                    let crew = crew(&convoy(target), &sessions);
                    let homes: Vec<_> = crew.values().map(|session| session.launch().home()).collect();
                    assert_eq!(homes, [home], "{target:?}");
                }
            }
            assert!(crew(&convoy(None), &[held("other", "kiwi")]).is_empty());
        }
    }

    #[test]
    fn the_newest_launch_is_judged_within_its_home() {
        for way in WAYS {
            let launch = |number: u64, home: &str| {
                let mut launch = held(way(LifecycleReading::InProgress), "c", home).launch;
                match &mut launch.0 {
                    Record::Terminal(record) => record.name = format!("t#{number}"),
                    Record::Feeder(record) => record.name = format!("t#{number}"),
                }
                launch
            };
            let newest = super::newest_launches([launch(9, "a"), launch(12, "a"), launch(3, "b")]);
            assert_eq!(newest[&("a".into(), "t".into())].name(), "t#12");
            assert_eq!(newest[&("b".into(), "t".into())].name(), "t#3");
        }
    }

    // A row of refusals is told of any crew while it runs, needs a person once it is long, and names
    // what a person does about a terminal only where there is one.
    #[test]
    fn a_crew_that_refuses_its_turns_says_why() {
        for way in WAYS {
            let refused = |attempts, reading| {
                let mut session = way(reading);
                session.delivery.refusals = Some(DeliveryRefusals { since: crate::clock::fixed(), attempts, reason: "it is busy".into() });
                session
            };
            let running = || LifecycleReading::Ready { identity: "pool-1".into() };
            let first = refused(1, running());
            let told = first.delivery_obstruction().expect("told while it runs");
            assert!(told.contains("1 turn in a row") && told.contains("it is busy"), "{told}");
            // The answer to a turn given over a connection may be lost: the agent may have taken it.
            assert_eq!(told.contains("did not answer"), first.terminal().is_none(), "{told}");
            assert_eq!(told.contains("cleat attach pool-1"), first.terminal().is_some(), "{told}");
            assert_eq!((first.attention(None), first.attention_reason()), (None, None), "one refusal needs no one");
            let row = refused(DeliveryRefusals::ATTENTION_AFTER, running());
            assert_eq!(row.attention(None), Some(CrewAttention::NeedsInput));
            assert_eq!(row.attention_reason(), row.delivery_obstruction());
            assert_eq!(refused(1, LifecycleReading::Released).delivery_obstruction(), None, "it takes no turn once stopped");
        }
    }
}
