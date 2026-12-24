//! A crew seat's session, whichever way its agent runs: in a terminal, or fed to its vessel's
//! Fearnought server. What judges, lists or resumes a crew asks these, so a crew is treated the same
//! in either; what is a terminal's alone, its screen and what is typed into it, is asked of
//! [`CrewSession::terminal`].

use flotilla_protocol::{CrewAttention, LifecycleReading};

use crate::{
    agent_activity::{agent_attention, crew_attention, crew_attention_reason, AgentActivityView},
    feeder_records::{launched, FeederRecord},
    lifecycle_reads::LifecycleReads,
    terminal_reads::{self, TerminalRead, TerminalState},
    terminal_records::AgentLaunch,
    vessel_records::{newest_feeder_launches, VesselRecord},
};

/// A feeder as its newest launch reads here.
#[derive(Clone, Debug, PartialEq)]
pub struct FeederRead {
    pub launch: FeederRecord,
    /// Whether this home holds the launch.
    pub here: bool,
    /// The vessel launch it is held for.
    pub holder: VesselRecord,
}

/// The session of one crew seat.
#[derive(Clone, Debug, PartialEq)]
pub enum CrewSession {
    Terminal(Box<TerminalRead>),
    Feeder(Box<FeederRead>),
}

impl From<TerminalRead> for CrewSession {
    fn from(session: TerminalRead) -> Self {
        Self::Terminal(Box::new(session))
    }
}

impl CrewSession {
    /// The terminal it runs in, if it runs in one.
    pub fn terminal(&self) -> Option<&TerminalRead> {
        match self {
            Self::Terminal(session) => Some(session),
            Self::Feeder(_) => None,
        }
    }

    /// The session's name, which each of its launches is a launch of.
    pub fn name(&self) -> &str {
        match self {
            Self::Terminal(session) => session.name(),
            Self::Feeder(feeder) => launched(&feeder.launch.name),
        }
    }

    /// Its crew's id, for an agent's launch: its AgentSession's name. Unique only within its home.
    pub fn crew_id(&self) -> Option<&str> {
        match self {
            Self::Terminal(session) => session.launch.crew_id(),
            Self::Feeder(feeder) => feeder.launch.agent_session.as_deref(),
        }
    }

    /// The name of its launch.
    pub fn launch(&self) -> &str {
        match self {
            Self::Terminal(session) => &session.launch.name,
            Self::Feeder(feeder) => &feeder.launch.name,
        }
    }

    pub fn role(&self) -> &str {
        match self {
            Self::Terminal(session) => session.role(),
            Self::Feeder(feeder) => feeder.launch.role().unwrap_or_default(),
        }
    }

    /// The vessel launch it is held for.
    pub fn holder(&self) -> Option<&VesselRecord> {
        match self {
            Self::Terminal(session) => session.holder.as_ref(),
            Self::Feeder(feeder) => Some(&feeder.holder),
        }
    }

    /// The directory its agent started in.
    pub fn cwd(&self) -> &str {
        match self {
            Self::Terminal(session) => &session.launch.cwd,
            Self::Feeder(feeder) => &feeder.launch.cwd,
        }
    }

    /// The home that holds it; none for this one.
    pub fn origin(&self) -> Option<&str> {
        match self {
            Self::Terminal(session) => session.origin(),
            Self::Feeder(feeder) => (!feeder.here).then_some(feeder.launch.home.as_str()),
        }
    }

    /// Whether it is the session of `role` in work `work`.
    pub fn seats(&self, work: &str, role: &str) -> bool {
        match self {
            Self::Terminal(session) => session.seats(work, role),
            Self::Feeder(feeder) => feeder.holder.work() == work && feeder.launch.role() == Some(role),
        }
    }

    pub fn here(&self) -> bool {
        match self {
            Self::Terminal(session) => session.here,
            Self::Feeder(feeder) => feeder.here,
        }
    }

    /// The agent its launch runs, fixed once it is realised.
    pub fn agent(&self) -> Option<&AgentLaunch> {
        match self {
            Self::Terminal(session) => session.launch.agent(),
            Self::Feeder(feeder) => feeder.launch.agent.as_ref(),
        }
    }

    /// Whether it runs an agent rather than a tool.
    pub fn is_agent(&self) -> bool {
        self.terminal().is_none_or(|session| session.launch.is_agent())
    }

    pub fn environment(&self) -> &str {
        match self {
            Self::Terminal(session) => &session.launch.environment,
            Self::Feeder(feeder) => &feeder.launch.environment,
        }
    }

    pub fn state(&self) -> TerminalState {
        match self {
            Self::Terminal(session) => session.state(),
            Self::Feeder(feeder) => feeder.launch.state(),
        }
    }

    pub fn is_running(&self) -> bool {
        self.state() == TerminalState::Running
    }

    /// Why it is not running, where its launch says.
    pub fn not_running(&self) -> Option<String> {
        match self {
            Self::Terminal(session) => session.launch.not_running(),
            Self::Feeder(feeder) => feeder.launch.reading.reason().filter(|_| !feeder.launch.is_running()),
        }
    }

    /// Its AgentSession, by name, and the other home it is homed at.
    pub fn agent_session(&self) -> Option<(String, Option<String>)> {
        match self {
            Self::Terminal(session) => session.agent_session(),
            Self::Feeder(feeder) => Some((feeder.launch.agent_session.clone()?, self.origin().map(str::to_owned))),
        }
    }

    /// Why a turn cannot be given to it now, for a person. A feeder takes one whatever it is doing.
    pub fn delivery_obstruction(&self) -> Option<String> {
        self.terminal().and_then(TerminalRead::delivery_obstruction)
    }

    /// Live monitoring state for a person, as [`crew_attention`] gives a terminal's.
    pub fn attention(&self, agent: Option<&AgentActivityView>) -> Option<CrewAttention> {
        match (self, self.state()) {
            (Self::Terminal(session), _) => crew_attention(session, agent),
            (Self::Feeder(_), TerminalState::Running) => agent_attention(agent?),
            (Self::Feeder(_), TerminalState::Failed) => Some(CrewAttention::NeedsInput),
            (Self::Feeder(_), _) => None,
        }
    }

    /// Why [`Self::attention`] says a person is needed, where the session itself says why.
    pub fn attention_reason(&self) -> Option<String> {
        match self {
            Self::Terminal(session) => crew_attention_reason(session),
            Self::Feeder(_) => self.not_running().filter(|_| self.state() == TerminalState::Failed),
        }
    }
}

/// The feeders of vessel launch `vessel`'s crew at its home, each as its newest launch, leaving out
/// those that read as absent, as terminal sessions do: released, or ended with their vessel.
pub fn feeders_of(reads: &dyn LifecycleReads, vessel: &VesselRecord) -> Result<Vec<CrewSession>, String> {
    // A home that runs no feeders serves no feeder records.
    let Ok(feeders) = reads.feeders() else { return Ok(Vec::new()) };
    let launches: Vec<FeederRecord> = feeders.of_vessel(&vessel.name)?.into_iter().filter(|launch| launch.home == vessel.home).collect();
    let shown = newest_feeder_launches(&launches)
        .into_iter()
        .filter(|launch| launch.reading != LifecycleReading::Released)
        .filter(|launch| !launch.reading.ended() || !vessel.reading.ended());
    Ok(shown.map(|launch| fed(feeders.home(), launch.clone(), vessel.clone())).collect())
}

fn fed(here: &str, launch: FeederRecord, holder: VesselRecord) -> CrewSession {
    CrewSession::Feeder(Box::new(FeederRead { here: launch.home == here, launch, holder }))
}

/// `launches` as sessions, leaving out any whose vessel is not held.
fn joined(reads: &dyn LifecycleReads, here: &str, launches: impl IntoIterator<Item = FeederRecord>) -> Result<Vec<CrewSession>, String> {
    let vessels = reads.vessels()?;
    let mut sessions = Vec::new();
    for launch in launches {
        if let Some(holder) = vessels.get(&launch.vessel, Some(&launch.home))? {
            sessions.push(fed(here, launch, holder));
        }
    }
    Ok(sessions)
}

/// Session `name` at each home holding its terminal, and its feeder at this one.
pub fn named(reads: &dyn LifecycleReads, name: &str) -> Result<Vec<CrewSession>, String> {
    let mut sessions: Vec<CrewSession> = terminal_reads::named(reads, name)?.into_iter().map(CrewSession::from).collect();
    if let Ok(feeders) = reads.feeders() {
        sessions.extend(joined(reads, feeders.home(), feeders.get(launched(name))?)?);
    }
    Ok(sessions)
}

/// Session `name`: this home's where it holds one, else a terminal's at another home.
pub fn get(reads: &dyn LifecycleReads, name: &str) -> Result<Option<CrewSession>, String> {
    Ok(named(reads, name)?.into_iter().min_by(|a, b| a.origin().cmp(&b.origin())))
}

/// The session the crew with id `crew_id` runs as: its newest launch is that crew's.
pub fn of_crew(reads: &dyn LifecycleReads, crew_id: &str) -> Result<Option<CrewSession>, String> {
    let sessions = named(reads, launched(crew_id))?.into_iter().filter(|session| session.crew_id() == Some(crew_id));
    Ok(sessions.min_by_key(|session| !session.here()))
}

/// Every session, at each home: its terminals', and this home's live feeders. A feeder whose vessel
/// does not read costs only itself (#5339): who judges its convoy asks [`crate::unreadable`].
pub fn listed(reads: &dyn LifecycleReads) -> Result<Vec<CrewSession>, String> {
    let mut sessions: Vec<CrewSession> = terminal_reads::listed(reads)?.into_iter().map(CrewSession::from).collect();
    if let Ok(feeders) = reads.feeders() {
        for launch in feeders.live()? {
            let name = launch.name.clone();
            match joined(reads, feeders.home(), [launch]) {
                Ok(session) => sessions.extend(session),
                Err(error) => tracing::debug!(feeder = %name, %error, "a feeder is not listed while its vessel does not read"),
            }
        }
    }
    Ok(sessions)
}

/// The sessions requested for vessel launch `vessel`, at each home, ended or not.
pub fn of_vessel(reads: &dyn LifecycleReads, vessel: &str) -> Result<Vec<CrewSession>, String> {
    let mut sessions: Vec<CrewSession> = terminal_reads::of_vessel(reads, vessel)?.into_iter().map(CrewSession::from).collect();
    if let Ok(feeders) = reads.feeders() {
        let launches = feeders.of_vessel(vessel)?;
        sessions.extend(joined(reads, feeders.home(), newest_feeder_launches(&launches).into_iter().cloned())?);
    }
    Ok(sessions)
}

/// The sessions in environment `environment` of this home: its terminals', and its live feeders.
pub fn of_environment(reads: &dyn LifecycleReads, environment: &str) -> Result<Vec<CrewSession>, String> {
    let mut sessions: Vec<CrewSession> = terminal_reads::of_environment(reads, environment)?.into_iter().map(CrewSession::from).collect();
    if let Ok(feeders) = reads.feeders() {
        let live = feeders.live()?.into_iter().filter(|launch| launch.environment == environment);
        sessions.extend(joined(reads, feeders.home(), live)?);
    }
    Ok(sessions)
}
