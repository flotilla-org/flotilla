//! The traits a harness connector implements beyond its declarations.

use std::{collections::BTreeMap, fmt};

use crate::{
    choice::{SegmentDeclaration, SegmentKind, SegmentValues, Segments},
    declaration::RouteDeclarations,
    session_log::{SessionLogs, ThreadId},
    state::StateStream,
    HarnessRef,
};

/// A way a harness can run a session, such as a TUI in cleat or a headless
/// app-server. One session may have several shapes live at once.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ShapeId(pub String);

impl ShapeId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ShapeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for ShapeId {
    fn from(id: &str) -> Self {
        Self::new(id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionShape {
    pub id: ShapeId,
    /// Whether a person can watch and type into this shape (a TUI).
    pub interactive: bool,
    /// Whether a launch of this shape can continue a thread an earlier launch left: a host asks
    /// for a resume ([`LaunchRequest::resume`]) only of a shape that says it can.
    pub resumes: bool,
}

/// What a host supplies to launch one shape of a session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchRequest {
    /// The harness's own id for the session, where the host chooses it before launch.
    pub session: String,
    pub cwd: String,
    pub model: Option<String>,
    /// Whether the session runs its tools without asking, as a contained crew does.
    pub autonomous: bool,
    pub env: BTreeMap<String, String>,
    /// The host's own arguments, after the connector's and before the prompt.
    pub args: Vec<String>,
    /// The thread an earlier launch left, which this launch continues; none starts a new one.
    pub resume: Option<ThreadId>,
    /// The project directory of the harness's home that holds the conversation's thread or memory
    /// ([`crate::SessionLog::project`]), for a harness that would otherwise name one of its own
    /// choosing and find neither.
    pub project: Option<String>,
    /// The first prompt of a shape that takes it on its command line; a fed shape takes its
    /// prompts as runs and ignores it.
    pub prompt: Option<String>,
}

/// How to start one shape: a program, its arguments and its environment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchPlan {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// The thread the launch runs: the one it resumes, or the one the host chose for a new one.
    /// Otherwise the harness picks it and the program declares it.
    pub thread: Option<String>,
}

/// Session lifecycle a hook reports. Hooks never report activity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lifecycle {
    Started,
    Ended { reason: Option<String> },
}

/// What one hook invocation says: whose session it is and its lifecycle.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookReading {
    /// The harness's own session id, when the hook names it.
    pub session: Option<String>,
    pub lifecycle: Option<Lifecycle>,
}

/// One live shape of a session, for reading its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveSession {
    pub harness: HarnessRef,
    pub shape: ShapeId,
    pub session: String,
}

/// How a harness's sessions are chosen and started: the segments a choice of it can carry, the
/// shapes it runs in, and the program each shape is.
pub trait Launcher: Send + Sync {
    /// The harness name receipts and configuration use, such as `codex`.
    fn harness(&self) -> &str;
    /// A model, any value, then the shape, one of [`Self::shapes`], its first the default.
    fn segments(&self) -> Segments {
        let shapes: Vec<String> = self.shapes().into_iter().map(|shape| shape.id.0).collect();
        let default = shapes.first().cloned();
        Segments::new(vec![
            SegmentDeclaration { kind: SegmentKind::Model, values: SegmentValues::Open, default: None },
            SegmentDeclaration { kind: SegmentKind::Shape, values: SegmentValues::Named(shapes), default },
        ])
        .expect("a model open to any value and shapes named once")
    }
    /// Its shapes; the first is its default.
    fn shapes(&self) -> Vec<SessionShape>;
    /// Whether `shape` is one of its shapes and can continue an earlier launch's thread.
    fn resumes(&self, shape: &ShapeId) -> bool {
        self.shapes().iter().any(|declared| declared.id == *shape && declared.resumes)
    }
    /// How to start `shape`: a new thread, or the one [`LaunchRequest::resume`] names. Every
    /// launch of the harness, in a terminal or fed, new or resumed, is planned here.
    fn launch(&self, shape: &ShapeId, request: &LaunchRequest) -> Result<LaunchPlan, String>;
}

/// One harness's connector. Connectors depend on this contract and never on
/// each other (#2951 ruling 1).
pub trait Connector: RouteDeclarations + Launcher + SessionLogs {
    /// Parses one hook invocation. `Ok(None)` is a hook this connector ignores.
    fn parse_hook(&self, event: &str, payload: &str) -> Result<Option<HookReading>, String>;
    fn state_stream(&self, session: &LiveSession) -> Box<dyn StateStream>;
}
