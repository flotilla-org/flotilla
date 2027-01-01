//! Feeder processes as the engine holds them: the port the vessel's seating, the feeder
//! controller and message delivery use, served over the decided store.
//!
//! A feeder is a crew agent run as a conversation by its vessel's Fearnought server, rather than
//! in a terminal. Each run is a launch of its own (`feeder-<vessel>-<role>#<n>`), and its
//! AgentSession is named as the launch. The launch records the agent choice that ran it, every
//! segment filled; the thread it serves is its AgentSession's.

use crate::lifecycle_reads::RecordChange;
use chrono::{DateTime, Utc};
use flotilla_protocol::LifecycleReading;

pub use crate::clone_records::launched;
use crate::TerminalBrief;

/// What the reason of a launch whose feeder exited on its own starts with.
pub const FEEDER_EXITED: &str = "the feeder exited";

/// What that reason starts with when its agent had done nothing since it was given its brief.
pub const FEEDER_EXITED_UNUSED: &str = "the feeder exited before its agent did anything";

/// The reason a launch ended when its vessel's server exited.
pub const SERVER_EXITED: &str = "its Fearnought server exited";

/// What a crew's seat asks for: a feeder of `harness` on `model` in `shape`, for `role` aboard
/// `vessel`, in `environment`, whose conversation starts with `brief`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeederLaunchRequest {
    /// The name its launches are of: `feeder-<vessel>-<role>`.
    pub process: String,
    pub environment: String,
    pub vessel: String,
    pub role: String,
    /// The vessel's workspace, where it runs.
    pub cwd: String,
    pub harness: String,
    pub model: Option<String>,
    pub shape: String,
    pub effort: Option<String>,
    pub brief: TerminalBrief,
}

/// One launch of a feeder, as its readers see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeederRecord {
    /// Its launch name, `<process>#<n>`.
    pub name: String,
    pub home: String,
    /// The environment it runs in, and that environment's home.
    pub environment: String,
    pub environment_home: String,
    pub vessel: String,
    pub cwd: String,
    /// Its AgentSession's name, at `home`.
    pub agent_session: Option<String>,
    pub harness: String,
    pub model: Option<String>,
    pub shape: String,
    pub brief: TerminalBrief,
    /// When this launch was requested.
    pub requested_at: DateTime<Utc>,
    /// When it entered its current state.
    pub since: DateTime<Utc>,
    pub reading: LifecycleReading,
    /// What it waits on before it can start, its last try having found it missing; none where it waits
    /// on nothing, or its tries fail.
    pub waiting: Option<String>,
    /// The harness it ran, fixed when it was realised: absent before.
    pub agent: Option<crate::terminal_records::AgentLaunch>,
}

impl FeederRecord {
    /// The server's id for the running feeder.
    pub fn feeder_id(&self) -> Option<&str> {
        match &self.reading {
            LifecycleReading::Ready { identity } => Some(identity),
            _ => None,
        }
    }

    pub fn is_running(&self) -> bool {
        self.feeder_id().is_some()
    }

    /// Whether its feeder exited on its own before its agent did anything.
    pub fn exited_unused(&self) -> bool {
        self.exited_with(FEEDER_EXITED_UNUSED)
    }

    fn exited_with(&self, start: &str) -> bool {
        matches!(&self.reading, LifecycleReading::Lost { reason: Some(reason) } if reason.starts_with(start))
    }

    /// The request its next launch is made with: this one's.
    pub fn renewal(&self) -> Option<FeederLaunchRequest> {
        Some(FeederLaunchRequest {
            process: launched(&self.name).to_owned(),
            environment: self.environment.clone(),
            vessel: self.vessel.clone(),
            role: self.role()?.to_owned(),
            cwd: self.cwd.clone(),
            harness: self.harness.clone(),
            model: self.model.clone(),
            shape: self.shape.clone(),
            effort: None,
            brief: self.brief.clone(),
        })
    }

    /// The crew role it runs, from its process's name, `feeder-<vessel>-<role>`.
    pub fn role(&self) -> Option<&str> {
        launched(&self.name).strip_prefix("feeder-")?.strip_prefix(self.vessel.as_str())?.strip_prefix('-')
    }

    /// The launch number of its name, `<process>#<n>`.
    pub fn launch_number(&self) -> u64 {
        crate::launch_name::LaunchName::number_of(&self.name)
    }
}

/// The feeder port.
pub trait FeederRecords: Send + Sync {
    fn home(&self) -> &str;
    /// The stored kinds its records are read from.
    fn codes(&self) -> Vec<flotilla_schema::KindCode>;
    /// A cursor over the changes to its records in the log, at every home; none where the log
    /// cannot be followed from here.
    fn cursor(&self) -> Option<Box<dyn crate::lifecycle_reads::ChangeCursor<RecordChange>>>;
    /// Launch `name` at this home, or a name's newest launch there.
    fn get(&self, name: &str) -> Result<Option<FeederRecord>, String>;
    /// Launch `name`, or a name's newest launch, held at `home`.
    fn at(&self, name: &str, home: &str) -> Result<Option<FeederRecord>, String>;
    /// Launch `name`, or a name's newest launch, at each home holding it.
    fn named(&self, name: &str) -> Result<Vec<FeederRecord>, String>;
    /// Every launch at every home this store holds that can be read.
    fn every(&self) -> Result<Vec<FeederRecord>, String>;
    /// The launches held for `vessel`, across homes.
    fn of_vessel(&self, vessel: &str) -> Result<Vec<FeederRecord>, String>;
    /// The launches held for each of `vessels`, across homes, in one read.
    fn of_vessels(&self, vessels: &[String]) -> Result<Vec<FeederRecord>, String>;
    /// Every launch that runs in environment `environment` at this home and can be read.
    fn of_environment(&self, environment: &str) -> Result<Vec<FeederRecord>, String>;
    /// This home's live launches that can be read.
    fn live(&self) -> Result<Vec<FeederRecord>, String>;
    /// The launch serving `request`: its newest while that is live, else the next one. Its
    /// AgentSession is made with it.
    fn request(&self, request: FeederLaunchRequest) -> Result<String, String>;
    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange>;
}
