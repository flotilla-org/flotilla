//! Process: one non-terminal process an agent session runs in, held for a
//! vessel. Its only kind is a feeder, which a vessel's Fearnought server runs.
//!
//! Declared beside TerminalSession for the same reason: a process refers to
//! its Environment by `Ref`, which only a crate holding that kind can name.

use flotilla_resources::TerminalBrief;
use flotilla_schema::{Frozen, IndexQuery, Ref, Stored};
use flotilla_state_machines::{
    launch_name,
    machines::{
        agent_session::AgentSession,
        lifecycle::{Lifecycle, LifecycleKind, LifecycleState},
    },
    Resource,
};

use super::{environment::Environment, Holder};

/// Processes as a lifecycle kind: Requested while starting, Realised under
/// the server's feeder id while running, then Gone (Released when stopped,
/// Lost with its server, Failed with the reason) or GaveUp.
pub struct ProcessKind;

impl LifecycleKind for ProcessKind {
    const NAME: &'static str = "Process";
    type Request = ProcessRequest;
    fn launch(request: &ProcessRequest) -> Option<(&str, u64)> {
        Some((&request.launch_of, request.launch))
    }
    /// A feeder's launch is the AgentSession named as the launch.
    fn numbered(request: ProcessRequest, launch: u64) -> ProcessRequest {
        let agent_session = Some(Ref::new(launch_name(&request.launch_of, launch), request.environment.home.clone()));
        ProcessRequest { launch, agent_session, ..request }
    }
}

impl super::Launches for ProcessKind {
    fn by_launch(of: &str) -> IndexQuery<ProcessRequest> {
        ProcessRequest::by_launch(&of.to_owned())
    }
}

/// The Process machine: the shared lifecycle over its request.
pub type Process = Lifecycle<ProcessKind>;

/// What a Process runs, where, and for which session. It declares the stored
/// Process (kind code `pc`), homed at its environment's host. The agent
/// choice is the one that ran, every segment the connector declares filled.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(
    kind = "Process",
    code = "pc",
    state = LifecycleState,
    index(name = "by_environment", eq(environment)),
    index(name = "by_holder", eq(holder)),
    // A name's launches in launch order: the newest is the last.
    index(name = "by_launch", eq(launch_of), order(launch)),
    index(name = "by_agent_session", eq(agent_session), when(agent_session is_some))
)]
pub struct ProcessRequest {
    /// The name this is a launch of (`feeder-<vessel>-<role>`), interned (domain `ln`).
    #[store(intern = "ln")]
    pub launch_of: String,
    /// The home sequence the launch's create took; 0 until its log numbers it.
    pub launch: u64,
    pub kind: ProcessKindTag,
    pub environment: Ref<Resource<Environment>>,
    /// The vessel it is held for (`vessel:<name>`).
    pub holder: Holder,
    /// The vessel's workspace, where the feeder runs.
    pub cwd: String,
    /// Set by `numbered`, so present on every stored launch.
    pub agent_session: Option<Ref<Resource<AgentSession>>>,
    #[store(intern = "ad")]
    pub harness: String,
    /// Absent where neither the choice nor the connector names one: the harness's own default.
    pub model: Option<String>,
    pub shape: String,
    /// Absent until a connector declares effort levels.
    pub effort: Option<String>,
    /// The brief, the conversation's first run: its path, body and copies, stored once by
    /// content hash, as a terminal launch's is.
    #[store(frozen)]
    pub brief: Frozen<TerminalBrief>,
}

/// Which kind of process. Terminal sessions join as a second kind later.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Stored)]
pub enum ProcessKindTag {
    #[store(code = "fd")]
    Feeder,
}
