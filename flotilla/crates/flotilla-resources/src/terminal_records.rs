//! Terminal sessions as the engine holds them (#3108): the port every terminal session reader and
//! requester uses, served over the decided store.
//!
//! A terminal session is one process in one environment's terminal pool: a crew's agent, held for
//! its vessel, or a tool. Each run of it is a launch of its own (`terminal-<vessel>-<role>#<n>`):
//! a launch that ended (exited, lost, failed) is never revived, and its holder asks for the next
//! launch. A launch's number is ordered within its home only, so a launch name is unique and
//! ordered within its home, and the newest launch of a name is read at a home.
//!
//! A crew's id is its launch name: its AgentSession is named so, and `FLOTILLA_CREW_ID` carries
//! it. Two homes can each hold a launch of the same name and number, so any lookup of a crew or an
//! AgentSession by that name also takes the home (owner's ruling, #3108).
//!
//! What a launch was given when it was realised (its cleat endpoint, its agent harness, its build
//! parallelism) is its [`TerminalLaunchFacts`], fixed for the launch. What its home observes of it
//! while it runs (attention, occupancy, the screen, its crew's path back to the daemon, the
//! command it was launched with) is a local observation: it stays in memory at that home, beside
//! the adapter, and is never replicated ([`TerminalObservations`]). Nothing here is stored in this
//! shape.

use crate::lifecycle_reads::RecordChange;
use std::{
    collections::{BTreeMap, HashMap},
    sync::Mutex,
};

use chrono::{DateTime, Utc};
use flotilla_protocol::{result_set::CleatEndpoint, ConfiguredResourceLimits, LifecycleReading};

pub use crate::clone_records::launched;
use crate::{
    ScreenObstruction, Selector, TerminalAttention, TerminalAttentionSource, TerminalAttentionState, TerminalBrief, TerminalOccupancy,
};

/// How the reason a launch was lost begins when its process exited, rather than its pool losing
/// it: a crew's exited agent waits for a person to resume it, while a lost one is relaunched.
pub const PROCESS_EXITED: &str = "process exited";

/// What a launch runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalLaunchSource {
    /// A tool's command line.
    Tool { command: String },
    /// An agent harness chosen by capability, started with its brief.
    Agent { capability: String, adapter: Option<String>, model: Option<String>, brief: TerminalBrief },
}

/// The harness an agent launch resolved to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentLaunch {
    pub adapter: String,
    pub model: Option<String>,
    /// The harness's permission stance, as its adapter names it.
    pub stance: String,
    /// The home the harness ran with, where it keeps its session logs: what the session-log
    /// shipper follows. Absent where the launch's environment named none.
    pub home: Option<String>,
    /// The harness version it ran: what its placement's harness facts observed, the stdlib pin
    /// delivered there or the version the harness reported. Absent where they observed none.
    pub version: Option<String>,
}

/// What one launch was given when it was realised, fixed for the launch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalLaunchFacts {
    /// The cleat daemon holding the session (`runtime_root`, `daemon`), when its pool is cleat.
    pub endpoint: Option<(String, String)>,
    /// The harness an agent's launch resolved to.
    pub agent: Option<AgentLaunch>,
    /// The Rust build and linker parallelism a host-direct launch was given.
    pub build_jobs: Option<u64>,
}

/// One launch of a terminal session as a reader sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalRecord {
    /// The launch: `<session>#<n>`.
    pub name: String,
    /// The home that holds it: the host of its environment.
    pub home: String,
    /// The environment it runs in, and that environment's home.
    pub environment: String,
    pub environment_home: String,
    /// The vessel it is held for, for a crew's session; none for a standalone tool.
    pub vessel: Option<String>,
    pub role: String,
    pub pool: String,
    pub cwd: String,
    /// Declared, non-secret launch values.
    pub env: BTreeMap<String, String>,
    pub source: TerminalLaunchSource,
    /// When this launch was requested.
    pub requested_at: DateTime<Utc>,
    /// When it entered its current state: realised, while running; ended, once it has.
    pub since: DateTime<Utc>,
    pub reading: LifecycleReading,
    /// What it was given when it was realised; none before.
    pub facts: Option<TerminalLaunchFacts>,
    /// The AgentSession an agent's launch is the terminal of, at its home; none for a tool's.
    pub agent_session: Option<String>,
}

impl TerminalRecord {
    /// The session this launch is of: its name without the launch number.
    pub fn session_name(&self) -> &str {
        launched(&self.name)
    }

    /// Its crew's id: its AgentSession's name, for an agent's launch. Unique only within its home.
    pub fn crew_id(&self) -> Option<&str> {
        self.agent_session.as_deref()
    }

    /// The pool's session id it runs under, once realised.
    pub fn session_id(&self) -> Option<&str> {
        match &self.reading {
            LifecycleReading::Ready { identity } => Some(identity),
            _ => None,
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self.reading, LifecycleReading::Ready { .. })
    }

    /// Why `environment`, the one this launch runs in, cannot serve it, if it cannot: it ended, or
    /// it is not ready while the launch waits on it. A launch that has itself ended has nothing to
    /// be served, and an environment with no record here says nothing.
    pub fn environment_unavailable(&self, environment: Option<&crate::environment_records::EnvironmentRecord>) -> Option<String> {
        let environment = environment?;
        let waiting =
            matches!(self.reading, LifecycleReading::InProgress | LifecycleReading::Retrying { .. } | LifecycleReading::Exhausted { .. });
        let unavailable = (self.is_running() && environment.reading.ended()) || (waiting && !environment.reading.is_ready());
        unavailable
            .then(|| format!("environment {}: {}", environment.name, environment.reading.reason().unwrap_or_else(|| "unavailable".into())))
    }

    /// The harness and model its crew asked for; none for a tool's.
    pub fn selector(&self) -> Option<Selector> {
        match &self.source {
            TerminalLaunchSource::Agent { capability, adapter, model, .. } => {
                Some(Selector { capability: capability.clone(), adapter: adapter.clone(), model: model.clone(), shape: None })
            }
            TerminalLaunchSource::Tool { .. } => None,
        }
    }

    /// The brief its agent starts with; none for a tool's.
    pub fn brief(&self) -> Option<&TerminalBrief> {
        match &self.source {
            TerminalLaunchSource::Agent { brief, .. } => Some(brief),
            TerminalLaunchSource::Tool { .. } => None,
        }
    }

    pub fn is_agent(&self) -> bool {
        matches!(self.source, TerminalLaunchSource::Agent { .. })
    }

    /// When it started running: its Realise, while it runs.
    pub fn started_at(&self) -> Option<DateTime<Utc>> {
        self.is_running().then_some(self.since)
    }

    /// When it ended, once it has.
    pub fn ended_at(&self) -> Option<DateTime<Utc>> {
        self.reading.ended().then_some(self.since)
    }

    /// Whether it ended because its process exited ([`PROCESS_EXITED`]).
    pub fn exited(&self) -> bool {
        matches!(&self.reading, LifecycleReading::Lost { reason: Some(reason) } if reason.starts_with(PROCESS_EXITED))
    }

    /// Why it failed: it was refused its start, for now or for good, or its harness said it could
    /// not work. A launch that ran and was lost, or was released, did not fail.
    pub fn failure(&self) -> Option<&str> {
        match &self.reading {
            LifecycleReading::Retrying { cause, .. } | LifecycleReading::Exhausted { cause } | LifecycleReading::GaveUp { cause } => {
                Some(cause)
            }
            LifecycleReading::Failed { reason } => Some(reason),
            _ => None,
        }
        .map(String::as_str)
        .filter(|reason| !reason.is_empty())
    }

    /// The cleat endpoint a direct attach connects to, while it runs in a cleat pool. Cleat holds the
    /// session under its session id as it is: attach compares the endpoint with cleat's inventory,
    /// and a direct attach passes it to `cleat attach` unchanged.
    pub fn cleat_endpoint(&self) -> Option<CleatEndpoint> {
        let session = self.session_id()?;
        let (runtime_root, daemon) = self.facts.as_ref()?.endpoint.clone()?;
        Some(CleatEndpoint { runtime_root, daemon, session: session.to_owned() })
    }

    /// The harness its launch resolved to.
    pub fn agent(&self) -> Option<&AgentLaunch> {
        self.facts.as_ref()?.agent.as_ref()
    }

    /// The build parallelism it was given, as limits.
    pub fn limits(&self) -> Option<ConfiguredResourceLimits> {
        let jobs = self.facts.as_ref()?.build_jobs? as usize;
        Some(ConfiguredResourceLimits { build_jobs: Some(jobs), linker_threads: Some(jobs), ..Default::default() })
    }

    /// Its launch number, ordered within its home.
    pub fn launch_number(&self) -> u64 {
        crate::launch_name::LaunchName::number_of(&self.name)
    }
}

/// Each session's newest launch among `records`, by home and session name: a later launch of a
/// session at one home replaces an earlier one. Launches at different homes are never compared.
pub fn newest_launches(records: impl IntoIterator<Item = TerminalRecord>) -> BTreeMap<(String, String), TerminalRecord> {
    let mut newest = BTreeMap::<(String, String), TerminalRecord>::new();
    for record in records {
        let key = (record.home.clone(), record.session_name().to_owned());
        match newest.get(&key) {
            Some(held) if held.launch_number() >= record.launch_number() => {}
            _ => {
                newest.insert(key, record);
            }
        }
    }
    newest
}

/// What a requester asks a launch to run, at this home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalLaunchRequest {
    /// The session it is a launch of (`terminal-<vessel>-<role>`).
    pub session: String,
    /// The environment it runs in, at this home.
    pub environment: String,
    pub vessel: Option<String>,
    pub role: String,
    pub pool: String,
    pub cwd: String,
    pub env: BTreeMap<String, String>,
    pub source: TerminalLaunchSource,
}

/// What asking for a session's next launch did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalRenewal {
    /// Its newest launch had ended; this launch was requested after it.
    Started(String),
    /// Its newest launch has not ended.
    Live(Box<TerminalRecord>),
}

/// The terminal session port, served by the engine's [`crate::lifecycle_reads::LifecycleReads`].
/// Each read is keyed or indexed. [`TerminalRecords::request`] and [`TerminalRecords::renew`]
/// are the only writes, and only at this home: the TerminalSession controller writes every edge
/// after them, including the release once the holder has ended.
pub trait TerminalRecords: Send + Sync {
    /// The stored kinds these sessions are read from: a log entry of any other kind changes none.
    fn codes(&self) -> Vec<flotilla_schema::KindCode>;
    /// This home.
    fn home(&self) -> &str;
    /// `name` held at `home`, or at this home when `None`. A launch name (`<session>#<n>`) reads
    /// that launch; a session's name reads its newest launch there.
    fn get(&self, name: &str, home: Option<&str>) -> Result<Option<TerminalRecord>, String>;
    /// Session (or launch) `name` at each home holding it, read by key at each: a session's name
    /// reads its newest launch there.
    fn named(&self, name: &str) -> Result<Vec<TerminalRecord>, String>;
    /// Every launch held at `home`, ended or not; refused while one of them cannot be read.
    fn at(&self, home: &str) -> Result<Vec<TerminalRecord>, String>;
    /// This home's launches that have not ended: requested or running. Its cost follows them,
    /// not the ended launches retained beside them. One that cannot be read is left out.
    fn live(&self) -> Result<Vec<TerminalRecord>, String>;
    /// Every launch at every home this store holds that can be read.
    fn every(&self) -> Result<Vec<TerminalRecord>, String>;
    /// Every launch held for `vessel`, across homes.
    fn of_vessel(&self, vessel: &str) -> Result<Vec<TerminalRecord>, String>;
    /// Every launch held for each of `vessels`, across homes, in one read.
    fn of_vessels(&self, vessels: &[String]) -> Result<Vec<TerminalRecord>, String> {
        let mut records = Vec::new();
        for vessel in vessels {
            records.extend(self.of_vessel(vessel)?);
        }
        Ok(records)
    }
    /// Every launch that runs in environment `environment` at `home` and can be read.
    fn of_environment(&self, environment: &str, home: &str) -> Result<Vec<TerminalRecord>, String>;
    /// The launch that serves `request` at this home: the session's newest launch when that has
    /// not ended, else its next launch, requested now.
    fn request(&self, request: TerminalLaunchRequest) -> Result<String, String>;
    /// Starts session `session`'s next launch at this home, with its newest launch's request, if
    /// that launch has ended.
    fn renew(&self, session: &str) -> Result<TerminalRenewal, String>;
    /// The sessions' changes from now on, as their records are written or replicated here. Where
    /// none are followed, the channel is closed.
    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        tokio::sync::broadcast::channel(1).1
    }
    /// A cursor over the sessions' changes from now on, read from the log; none where no log is
    /// held, and a reader then reads everything afresh.
    fn cursor(&self) -> Option<Box<dyn crate::lifecycle_reads::ChangeCursor<RecordChange>>> {
        None
    }
    /// What this home observes of its own running launches, in memory.
    fn observations(&self) -> &TerminalObservations;
}

/// What this home observes of one of its running launches: local observations, never replicated
/// (owner's ruling, #3108). Each change is traced where it is observed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalObservation {
    /// What the harness appears to be doing, from its hooks or its screen.
    pub attention: Option<TerminalAttention>,
    /// Why the last screen read an otherwise idle agent as unable to take a turn (#3460).
    pub screen_obstruction: Option<ScreenObstruction>,
    /// Whether a person occupies the terminal's controller seat.
    pub occupancy: TerminalOccupancy,
    /// Why its crew cannot reach this daemon, when it cannot (#3618).
    pub daemon_unreachable: Option<String>,
    /// When the turn this home typed and holds unconfirmed was submitted (#3108).
    pub delivery_unconfirmed_since: Option<DateTime<Utc>>,
    /// Why that turn's receipt cannot be confirmed at all, when it cannot.
    pub delivery_unconfirmable: Option<String>,
    /// The turns this home offered in a row that the terminal refused untyped (#4795).
    pub delivery_refusals: Option<crate::DeliveryRefusals>,
}

impl TerminalObservation {
    /// Whether `incoming` adds to what is held: fresh hook readings take precedence over the
    /// screen, and identical readings are rate-limited.
    pub fn should_record_attention(&self, incoming: &TerminalAttention) -> bool {
        self.attention.as_ref().is_none_or(|previous| previous.should_replace_with(incoming))
    }

    /// Whether this says something `before` did not. A screen re-read that confirms the held
    /// attention moves its `as_of` and says nothing new: readers judging freshness read the held
    /// `as_of` when they look, at their own deadline, so the confirmation wakes nobody. A hook
    /// reading is an event of its own, and always says something.
    fn says_more_than(&self, before: &TerminalObservation) -> bool {
        match (&self.attention, &before.attention) {
            (Some(now), Some(then))
                if now.source == TerminalAttentionSource::Screen && now.source == then.source && now.state == then.state =>
            {
                TerminalObservation { attention: before.attention.clone(), ..self.clone() } != *before
            }
            _ => self != before,
        }
    }

    /// The current screen obstruction that needs an operator, including input dialogs.
    pub fn attention_obstruction(&self) -> Option<&ScreenObstruction> {
        if self.attention.as_ref().is_some_and(|attention| {
            attention.state == TerminalAttentionState::NeedsInput && attention.source == TerminalAttentionSource::Screen
        }) && self.screen_obstruction == Some(ScreenObstruction::HookReview)
        {
            self.screen_obstruction.as_ref()
        } else {
            self.idle_obstruction()
        }
    }

    /// The obstruction behind the current screen-read `Unobservable` attention, if any: an idle
    /// agent that cannot take a turn (#3460).
    pub fn idle_obstruction(&self) -> Option<&ScreenObstruction> {
        self.attention
            .as_ref()
            .filter(|attention| {
                attention.state == TerminalAttentionState::Unobservable && attention.source == TerminalAttentionSource::Screen
            })
            .and(self.screen_obstruction.as_ref())
    }

    /// Records a hook's or screen's `attention` if it adds to what is held.
    pub fn observe_attention(&mut self, attention: TerminalAttention) {
        if self.should_record_attention(&attention) {
            self.attention = Some(attention);
        }
    }

    /// Records one screen-and-seat reading: `occupancy`, `attention` if it adds to what is held,
    /// and the screen's obstruction when the screen was read (`Some`).
    pub fn observe(
        &mut self,
        attention: Option<TerminalAttention>,
        obstruction: Option<Option<ScreenObstruction>>,
        occupancy: TerminalOccupancy,
    ) {
        self.occupancy = occupancy;
        if let Some(obstruction) = obstruction {
            self.screen_obstruction = obstruction;
        }
        if let Some(attention) = attention {
            self.observe_attention(attention);
        }
    }
}

/// This home's observations of its launches, by launch name, held in memory. A change wakes the
/// readers that subscribed.
#[derive(Debug)]
pub struct TerminalObservations {
    held: Mutex<HashMap<String, TerminalObservation>>,
    changes: tokio::sync::broadcast::Sender<String>,
    /// How many times an observation changed since this home started: told and counted together.
    changed: Mutex<u64>,
}

impl Default for TerminalObservations {
    fn default() -> Self {
        Self { held: Mutex::new(HashMap::new()), changes: tokio::sync::broadcast::channel(256).0, changed: Default::default() }
    }
}

impl TerminalObservations {
    /// How many times an observation has changed since this home started. Counted after each
    /// change is in place, so a reader that reads this before the observations sees those changes.
    pub fn changed(&self) -> u64 {
        *self.changed.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Tells the subscribers and counts the change as one step: a subscriber that reads the count
    /// and then drains its receiver has received every change counted, and one woken by the change
    /// reads a count that holds it.
    fn noted(&self, name: &str) {
        let mut changed = self.changed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = self.changes.send(name.to_owned());
        *changed = changed.saturating_add(1);
    }

    /// What is observed of launch `name`, if anything.
    pub fn get(&self, name: &str) -> Option<TerminalObservation> {
        self.lock().get(name).cloned()
    }

    /// Changes launch `name`'s observation with `change`; a change that says something new wakes
    /// the subscribers. Whether it did.
    pub fn update(&self, name: &str, change: impl FnOnce(&mut TerminalObservation)) -> bool {
        let changed = {
            let mut held = self.lock();
            let observation = held.entry(name.to_owned()).or_default();
            let before = observation.clone();
            change(observation);
            observation.says_more_than(&before)
        };
        if changed {
            self.noted(name);
        }
        changed
    }

    /// Changes launch `name`'s observation with `change` only while it is observed: an ended,
    /// forgotten launch is not observed again. Whether it said something new.
    pub fn amend(&self, name: &str, change: impl FnOnce(&mut TerminalObservation)) -> bool {
        let changed = {
            let mut held = self.lock();
            let Some(observation) = held.get_mut(name) else { return false };
            let before = observation.clone();
            change(observation);
            observation.says_more_than(&before)
        };
        if changed {
            self.noted(name);
        }
        changed
    }

    /// Forgets launch `name`, which has ended.
    pub fn forget(&self, name: &str) {
        if self.lock().remove(name).is_some() {
            self.noted(name);
        }
    }

    /// The launches whose observation changed from now on.
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.changes.subscribe()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, TerminalObservation>> {
        self.held.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str, home: &str) -> TerminalRecord {
        TerminalRecord {
            name: name.into(),
            home: home.into(),
            environment: "env".into(),
            environment_home: home.into(),
            vessel: None,
            role: "tool".into(),
            pool: "cleat".into(),
            cwd: "/".into(),
            env: BTreeMap::new(),
            source: TerminalLaunchSource::Tool { command: "sh".into() },
            requested_at: DateTime::UNIX_EPOCH,
            since: DateTime::UNIX_EPOCH,
            reading: LifecycleReading::InProgress,
            facts: None,
            agent_session: None,
        }
    }

    // An engine session id carries its vessel launch's `#`. Cleat lists the session under that id as
    // it is, so the endpoint names it unchanged, or attach finds no match in the inventory.
    #[test]
    fn the_cleat_endpoint_names_the_session_as_cleat_does() {
        let mut running = record("terminal-convoy-c-work#12007-coder#12060", "a");
        running.reading = LifecycleReading::Ready { identity: "terminal-convoy-c-work#12007-coder".into() };
        running.facts = Some(TerminalLaunchFacts {
            endpoint: Some(("/var/lib/flotilla/cleat".into(), "default@1".into())),
            agent: None,
            build_jobs: None,
        });
        let endpoint = running.cleat_endpoint().expect("a running cleat launch has an endpoint");
        assert_eq!(endpoint.session, "terminal-convoy-c-work#12007-coder");
        assert_eq!((endpoint.runtime_root.as_str(), endpoint.daemon.as_str()), ("/var/lib/flotilla/cleat", "default@1"));
    }

    #[test]
    fn the_newest_launch_is_judged_within_its_home() {
        let newest = newest_launches([record("t#9", "a"), record("t#12", "a"), record("t#3", "b")]);
        assert_eq!(newest[&("a".into(), "t".into())].name, "t#12");
        assert_eq!(newest[&("b".into(), "t".into())].name, "t#3");
    }

    #[test]
    fn an_unchanged_observation_wakes_nobody() {
        let observations = TerminalObservations::default();
        let mut changes = observations.subscribe();
        assert!(observations.update("t#1", |observation| observation.daemon_unreachable = Some("down".into())));
        assert!(!observations.update("t#1", |observation| observation.daemon_unreachable = Some("down".into())));
        assert_eq!(changes.try_recv().ok().as_deref(), Some("t#1"));
        assert!(changes.try_recv().is_err());
    }

    // The probe re-reads each screen every few seconds. A re-read that confirms the attention held
    // keeps it fresh without waking anyone; a different state, or a hook, wakes the readers.
    #[test]
    fn a_confirming_screen_read_freshens_without_waking() {
        use crate::{TerminalAttention, TerminalAttentionSource, TerminalAttentionState};
        let observations = TerminalObservations::default();
        let mut changes = observations.subscribe();
        let read = |state, seconds| TerminalAttention {
            state,
            as_of: DateTime::UNIX_EPOCH + chrono::Duration::seconds(seconds),
            source: TerminalAttentionSource::Screen,
        };
        let observe = |attention: TerminalAttention| {
            observations.update("t#1", |observation| observation.observe(Some(attention), None, TerminalOccupancy::Vacant))
        };
        assert!(observe(read(TerminalAttentionState::Idle, 0)));
        assert_eq!(changes.try_recv().ok().as_deref(), Some("t#1"));
        for seconds in [5, 10, 300] {
            assert!(!observe(read(TerminalAttentionState::Idle, seconds)), "confirmation at {seconds}s woke");
            assert!(changes.try_recv().is_err(), "confirmation at {seconds}s woke a subscriber");
            let held = observations.get("t#1").and_then(|observation| observation.attention).expect("held attention");
            assert_eq!(held.as_of, DateTime::UNIX_EPOCH + chrono::Duration::seconds(seconds), "the confirmation is held");
        }
        assert!(observe(read(TerminalAttentionState::Working, 305)));
        assert_eq!(changes.try_recv().ok().as_deref(), Some("t#1"));
        let hook = TerminalAttention {
            state: TerminalAttentionState::Working,
            as_of: DateTime::UNIX_EPOCH + chrono::Duration::seconds(310),
            source: TerminalAttentionSource::Hook,
        };
        assert!(observations.update("t#1", |observation| observation.observe_attention(hook.clone())));
        let later = TerminalAttention { as_of: hook.as_of + chrono::Duration::seconds(10), ..hook };
        assert!(observations.update("t#1", |observation| observation.observe_attention(later)), "a hook is an event");
    }
}
