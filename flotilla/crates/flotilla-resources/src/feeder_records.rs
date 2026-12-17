//! Feeder processes as the engine holds them: the port the vessel's seating, the feeder
//! controller and message delivery use, served over the decided store.
//!
//! A feeder is a crew agent run as a conversation by its vessel's Fearnought server, rather than
//! in a terminal. Each run is a launch of its own (`feeder-<vessel>-<role>#<n>`), and its
//! AgentSession is named as the launch. The launch records the agent choice that ran it, every
//! segment filled; the thread it serves is its AgentSession's.

use flotilla_protocol::LifecycleReading;

pub use crate::clone_records::launched;
use crate::TerminalBrief;

/// The reason a launch ended when its feeder exited on its own.
pub const FEEDER_EXITED: &str = "the feeder exited";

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
    pub environment: String,
    pub vessel: String,
    pub cwd: String,
    /// Its AgentSession's name, at `home`.
    pub agent_session: Option<String>,
    pub harness: String,
    pub model: Option<String>,
    pub shape: String,
    pub brief: TerminalBrief,
    pub reading: LifecycleReading,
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

    /// Whether it ended as its feeder exited cleanly, or as it was released: stopped.
    pub fn stopped(&self) -> bool {
        matches!(&self.reading, LifecycleReading::Released)
            || matches!(&self.reading, LifecycleReading::Lost { reason: Some(reason) } if reason == FEEDER_EXITED)
    }

    /// Whether it was lost with its vessel's server.
    pub fn lost_with_its_server(&self) -> bool {
        matches!(&self.reading, LifecycleReading::Lost { reason: Some(reason) } if reason == SERVER_EXITED)
    }

    /// The crew role it runs, from its process's name, `feeder-<vessel>-<role>`.
    pub fn role(&self) -> Option<&str> {
        launched(&self.name).strip_prefix("feeder-")?.strip_prefix(self.vessel.as_str())?.strip_prefix('-')
    }

    /// The launch number of its name, `<process>#<n>`.
    pub fn launch_number(&self) -> u64 {
        self.name.rsplit_once('#').and_then(|(_, number)| number.parse().ok()).unwrap_or_default()
    }

    /// Whether it has ended: stopped, lost, failed or given up.
    pub fn has_ended(&self) -> bool {
        matches!(
            self.reading,
            LifecycleReading::Lost { .. } | LifecycleReading::Failed { .. } | LifecycleReading::Released | LifecycleReading::GaveUp { .. }
        )
    }
}

/// A change to a feeder launch at some home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeederChange {
    Changed {
        name: String,
        home: String,
    },
    /// The log could not say which: read again.
    Rescanned,
}

/// The feeder port.
pub trait FeederRecords: Send + Sync {
    fn home(&self) -> &str;
    /// The stored kinds its records are read from.
    fn codes(&self) -> Vec<flotilla_schema::KindCode>;
    /// A cursor over the changes to its records in the log, at every home; none where the log
    /// cannot be followed from here.
    fn cursor(&self) -> Option<Box<dyn crate::lifecycle_reads::ChangeCursor<FeederChange>>>;
    /// Launch `name` at this home, or a name's newest launch there.
    fn get(&self, name: &str) -> Result<Option<FeederRecord>, String>;
    /// Launch `name` held at `home`.
    fn at(&self, name: &str, home: &str) -> Result<Option<FeederRecord>, String>;
    /// The launches held for `vessel`, across homes.
    fn of_vessel(&self, vessel: &str) -> Result<Vec<FeederRecord>, String>;
    /// This home's live launches.
    fn live(&self) -> Result<Vec<FeederRecord>, String>;
    /// The launch serving `request`: its newest while that is live, else the next one. Its
    /// AgentSession is made with it.
    fn request(&self, request: FeederLaunchRequest) -> Result<String, String>;
    fn changes(&self) -> tokio::sync::broadcast::Receiver<FeederChange>;
}
