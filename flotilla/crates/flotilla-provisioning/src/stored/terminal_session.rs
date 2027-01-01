//! TerminalSession: one process in one environment's terminal pool, a crew's
//! agent or a tool (#3629 Track B layer 5).
//!
//! Declared here, beside Environment, rather than beside its reconciler:
//! `flotilla-crew` must not reach the engine, and a session refers to its
//! Environment by `Ref`, which only a crate holding that kind can name.

use std::collections::BTreeMap;

use flotilla_protocol::result_set::CLEAT_PUBLICATION_LABEL;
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

const NO_ENDPOINT_REASON: &str = "no observed Cleat daemon endpoint for this session";

/// Terminal sessions as a lifecycle kind.
pub struct TerminalSessionKind;

impl LifecycleKind for TerminalSessionKind {
    const NAME: &'static str = "TerminalSession";
    type Request = TerminalSessionRequest;
    fn launch(request: &TerminalSessionRequest) -> Option<(&str, u64)> {
        Some((&request.launch_of, request.launch))
    }
    /// An agent's launch is the terminal of the AgentSession named as the launch.
    fn numbered(request: TerminalSessionRequest, launch: u64) -> TerminalSessionRequest {
        let agent_session = matches!(request.source, Launch::Agent { .. })
            .then(|| Ref::new(launch_name(&request.launch_of, launch), request.environment.home.clone()));
        TerminalSessionRequest { launch, agent_session, ..request }
    }
    const DESCRIBED: &'static [Described] = &[
        Described::Titled { title: "Terminal sessions", holds: "Each terminal an agent or a tool runs in, and how to open it." },
        Described::Link { table: "vessel", fields: &[("vessel", "resource.name")] },
        Described::FacetOf("agent_session"),
        Described::Role { column: "role", role: "caption" },
        Described::Role { column: "source_adapter", role: "badge" },
        Described::Role { column: "source_model", role: "badge" },
        Described::Joined {
            table: "terminal_launch_facts",
            on: None,
            columns: &[("runtime_root", "endpoint_runtime_root"), ("launch_daemon", "endpoint_daemon")],
        },
        // The daemon's name, as `CleatEndpoint` gives it: launches before #4811 recorded the
        // generation they started in, which a Cleat update leaves behind.
        Described::Computed { column: "daemon", parts: &[Part::Field { field: "launch_daemon", after: "", until: Some('@') }] },
        Described::Computed { column: "vessel", parts: &[Part::Field { field: "holder", after: "vessel:", until: None }] },
        // A held launch's convoy is its vessel's; a tool's launch, which no AgentSession has, is
        // its own subject under it.
        Described::Joined { table: "vessel", on: Some("vessel"), columns: &[("convoy", "convoy")] },
        Described::Joined { table: "convoy", on: Some("convoy"), columns: &[("convoy_name", "role")] },
        Described::Role { column: "convoy", role: "identity" },
        Described::Role { column: "vessel", role: "identity" },
        Described::Role { column: "cwd", role: "path" },
        Described::Heading { column: "convoy_name", title: "Convoy" },
        Described::Heading { column: "cwd", title: "Directory" },
        Described::Heading { column: "state_since", title: "Since" },
        Described::Heading { column: "source_command", title: "Command" },
        Described::Heading { column: "source_adapter", title: "Agent" },
        Described::Heading { column: "source_model", title: "Model" },
        Described::Heading { column: "name", title: "Publication" },
        Described::Parent { column: "convoy", table: "convoys", key: "metadata.name" },
        // The Tender publication of the session's Cleat daemon: a vessel's, as
        // `CleatEndpoint::publication` names it; for a session in no vessel, the home's, as
        // `CleatEndpoint::home_publication_name` names it, under that home's own instance scope,
        // which its front door's Binding names, so it has no scope here.
        Described::Computed { column: "scope", parts: &[Part::Text("vessel/"), Part::Field { field: "vessel", after: "", until: None }] },
        Described::Computed {
            column: "name",
            parts: &[
                Part::Text("cleat/"),
                Part::Unless { field: "scope", parts: &[Part::Field { field: "resource.home", after: "", until: None }, Part::Text("/")] },
                Part::Field { field: "daemon", after: "", until: None },
            ],
        },
        Described::Computed { column: "label", parts: &[Part::Present("name"), Part::Text(CLEAT_PUBLICATION_LABEL)] },
        // Reachable only while it is realised and its daemon's endpoint is observed: the
        // publication's name and the host paths both come from it.
        Described::Computed {
            column: "openable",
            parts: &[Part::Present("daemon"), Part::Field { field: "state", after: "", until: None }],
        },
        Described::Computed {
            column: "unreachable",
            parts: &[Part::Otherwise { field: "ending", parts: &[Part::Text(NO_ENDPOINT_REASON)] }],
        },
        // The host paths serve only a viewer on the session's own machine.
        Described::Facet {
            recipe: "cleat-session",
            label: "Terminal",
            endpoint: &[
                ("scope", "scope"),
                ("name", "name"),
                ("label", "label"),
                ("session", "identity"),
                ("host", "resource.home"),
                ("runtime_root", "runtime_root"),
                ("daemon", "daemon"),
            ],
            state: "openable",
            reachable: &["Realised"],
            reason: "unreachable",
            presentation: Some("terminal"),
        },
    ];
}

impl super::Launches for TerminalSessionKind {
    fn by_launch(of: &str) -> IndexQuery<'_, TerminalSessionRequest> {
        TerminalSessionRequest::by_launch(of)
    }
}

/// The TerminalSession machine: the shared lifecycle over its request.
pub type TerminalSession = Lifecycle<TerminalSessionKind>;

/// What a TerminalSession launches, where. It declares the stored
/// TerminalSession (kind code `ts`), homed at its environment's host.
///
/// Realised under the terminal pool's session id once it is observed running;
/// that id is not indexed (nothing looks a session up by it). Its pid, endpoint, launch command, screen, attention and occupancy are
/// observations. The old spec's queued crew messages are Messages (#3317),
/// never part of the request, and a pending crew completion is a Message to
/// the convoy's home.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
#[store(
    kind = "TerminalSession",
    code = "ts",
    state = LifecycleState,
    // Live launches (Requested, Realised or Releasing), oldest state first: a home's live set.
    index(name = "live", order(state_since), when(state in [Requested, Realised, Releasing])),
    index(name = "by_environment", eq(environment)),
    index(name = "by_holder", eq(holder), when(holder is_some)),
    // A name's launches in launch order: the newest is the last.
    index(name = "by_launch", eq(launch_of), order(launch)),
    index(name = "by_agent_session", eq(agent_session), when(agent_session is_some))
)]
pub struct TerminalSessionRequest {
    /// The name this is a launch of (`terminal-<vessel>-<role>`), interned (domain `ln`).
    #[store(intern = "ln")]
    pub launch_of: Text,
    /// The home sequence the launch's create took; 0 until its log numbers it.
    pub launch: u64,
    pub environment: Ref<Resource<Environment>>,
    /// The vessel it is held for (`vessel:<name>`), for a crew's session;
    /// none for a standalone tool session (owner's look-over of #3720,
    /// 2026-10-22). Its convoy is the vessel's: a convoy's sessions are its
    /// vessels by convoy, then their sessions by holder.
    pub holder: Option<Holder>,
    #[store(intern = "rl")]
    pub role: Text,
    /// The terminal pool, interned (domain `tp`).
    #[store(intern = "tp")]
    pub pool: Text,
    pub cwd: Text,
    /// Declared, non-secret launch values, replicated with the session.
    /// Credentials are delivered at launch and never stored here. At launch,
    /// credentials and adapter requirements override these values.
    #[store(child)]
    pub env: BTreeMap<Text, Text>,
    pub source: Launch,
    /// Set by `numbered` for an agent's launch; none on one an older build created (shim
    /// `launch-session-fallback`).
    pub agent_session: Option<Ref<Resource<AgentSession>>>,
}

/// What the session runs.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub enum Launch {
    /// A tool's command line.
    #[store(code = "tl")]
    Tool { command: Text },
    /// An agent harness chosen by capability, started with its brief.
    #[store(code = "ag")]
    Agent {
        #[store(intern = "cp")]
        capability: Text,
        adapter: Option<Text>,
        model: Option<Text>,
        /// The launch brief: its path, body and copies, stored once by content hash.
        #[store(frozen)]
        brief: Frozen<TerminalBrief>,
    },
}
