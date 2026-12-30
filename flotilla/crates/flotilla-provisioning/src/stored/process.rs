//! Process: one non-terminal process an agent session runs in, held for a
//! vessel. Its only kind is a feeder, which a vessel's Fearnought server runs.
//!
//! Declared beside TerminalSession for the same reason: a process refers to
//! its Environment by `Ref`, which only a crate holding that kind can name.

use flotilla_protocol::result_set::{AGENT_VIEW_PUBLICATION_LABEL, FEARNOUGHT_PUBLICATION_NAME};
use flotilla_resources::TerminalBrief;
use flotilla_schema::{Described, Frozen, IndexQuery, Part, Ref, Stored, Text};
use flotilla_state_machines::{
    launch_name,
    machines::{
        agent_session::AgentSession,
        lifecycle::{Lifecycle, LifecycleKind, LifecycleState},
    },
    Resource,
};

use super::{environment::Environment, Holder};

const NO_THREAD_REASON: &str = "no observed thread for this feeder's session";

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
    const DESCRIBED: &'static [Described] = &[
        Described::Titled {
            title: "Background processes",
            holds: "The processes run beside an agent, such as its feeder, and whether each is running.",
        },
        Described::FacetOf("agent_session"),
        Described::Role { column: "harness", role: "badge" },
        Described::Role { column: "model", role: "badge" },
        Described::Role { column: "shape", role: "badge" },
        // Its AgentSession is named and homed as the launch.
        Described::Joined { table: "agent_session", on: None, columns: &[("thread", "thread_id")] },
        // The Tender publication of its vessel's Fearnought server, and the thread inside it.
        Described::Computed {
            column: "scope",
            parts: &[Part::Text("vessel/"), Part::Field { field: "holder", after: "vessel:", until: None }],
        },
        Described::Computed { column: "name", parts: &[Part::Present("scope"), Part::Text(FEARNOUGHT_PUBLICATION_NAME)] },
        Described::Computed { column: "label", parts: &[Part::Present("name"), Part::Text(AGENT_VIEW_PUBLICATION_LABEL)] },
        // Reachable only while it runs and its thread is observed.
        Described::Computed {
            column: "openable",
            parts: &[Part::Present("thread"), Part::Field { field: "state", after: "", until: None }],
        },
        // How it ended, else that its thread is not yet observed.
        Described::Computed {
            column: "unreachable",
            parts: &[Part::Otherwise { field: "ending", parts: &[Part::Absent("thread"), Part::Text(NO_THREAD_REASON)] }],
        },
        Described::Facet {
            recipe: "agent-session",
            label: "Conversation",
            endpoint: &[("scope", "scope"), ("name", "name"), ("label", "label"), ("thread", "thread")],
            state: "openable",
            reachable: &["Realised"],
            reason: "unreachable",
            presentation: Some("conversation"),
        },
    ];
}

impl super::Launches for ProcessKind {
    fn by_launch(of: &str) -> IndexQuery<'_, ProcessRequest> {
        ProcessRequest::by_launch(of)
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
    // Live launches (Requested, Realised or Releasing), oldest state first: a home's live set.
    index(name = "live", order(state_since), when(state in [Requested, Realised, Releasing])),
    index(name = "by_environment", eq(environment)),
    index(name = "by_holder", eq(holder)),
    // A name's launches in launch order: the newest is the last.
    index(name = "by_launch", eq(launch_of), order(launch)),
    index(name = "by_agent_session", eq(agent_session), when(agent_session is_some))
)]
pub struct ProcessRequest {
    /// The name this is a launch of (`feeder-<vessel>-<role>`), interned (domain `ln`).
    #[store(intern = "ln")]
    pub launch_of: Text,
    /// The home sequence the launch's create took; 0 until its log numbers it.
    pub launch: u64,
    pub kind: ProcessKindTag,
    pub environment: Ref<Resource<Environment>>,
    /// The vessel it is held for (`vessel:<name>`).
    pub holder: Holder,
    /// The vessel's workspace, where the feeder runs.
    pub cwd: Text,
    /// Set by `numbered`, so present on every stored launch.
    pub agent_session: Option<Ref<Resource<AgentSession>>>,
    #[store(intern = "ad")]
    pub harness: Text,
    /// Absent where neither the choice nor the connector names one: the harness's own default.
    pub model: Option<Text>,
    pub shape: Text,
    /// Absent until a connector declares effort levels.
    pub effort: Option<Text>,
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
