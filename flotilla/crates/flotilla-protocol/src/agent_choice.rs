//! The harnesses whose connectors Flotilla knows, and an agent choice written against them.

pub use flotilla_agent_connector::kept;
use flotilla_agent_connector::{ChosenSegments, Launcher, Segments, SessionLog, SessionLogs, TUI_SHAPE};
use flotilla_connector_claude_code::ClaudeCode;
use flotilla_connector_codex::Codex;
use flotilla_connector_dummy::Dummy;
use flotilla_connector_opencode::OpenCode;

/// The launcher of `harness`'s connector.
pub fn launcher(harness: &str) -> Option<&'static dyn Launcher> {
    static CLAUDE_CODE: ClaudeCode = ClaudeCode;
    static CODEX: Codex = Codex;
    static DUMMY: Dummy = Dummy;
    static OPENCODE: OpenCode = OpenCode;
    [&CLAUDE_CODE as &'static dyn Launcher, &CODEX, &DUMMY, &OPENCODE].into_iter().find(|launcher| launcher.harness() == harness)
}

/// The session logs `harness`'s connector declares, where it declares them.
pub fn session_logs(harness: &str) -> Option<&'static dyn SessionLogs> {
    static CLAUDE_CODE: ClaudeCode = ClaudeCode;
    static CODEX: Codex = Codex;
    static DUMMY: Dummy = Dummy;
    static OPENCODE: OpenCode = OpenCode;
    match harness {
        _ if harness == CLAUDE_CODE.harness() => Some(&CLAUDE_CODE),
        _ if harness == CODEX.harness() => Some(&CODEX),
        _ if harness == DUMMY.harness() => Some(&DUMMY),
        _ if harness == OPENCODE.harness() => Some(&OPENCODE),
        _ => None,
    }
}

/// The session log of `harness` at `version`, where its connector recorded that version's.
pub fn session_log(harness: &str, version: &str) -> Option<&'static dyn SessionLog> {
    session_logs(harness)?.session_log(version)
}

/// The home `harness` keeps its session logs under, run with the variables `environment` gives,
/// where its connector declares session logs.
pub fn harness_home(harness: &str, environment: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    session_logs(harness)?.home(environment)
}

/// The segments a choice of `harness` carries; a harness with no connector takes a model only.
pub fn segments_of(harness: &str) -> Segments {
    launcher(harness).map_or_else(Segments::model_only, |launcher| launcher.segments())
}

/// The Fearnought server's program.
pub const FEARNOUGHT: &str = "fearnought";

/// The programs a host runs its vessels' Fearnought servers and feeders with, found on its PATH.
pub const FEARNOUGHT_PROGRAMS: [&str; 5] = [
    FEARNOUGHT,
    flotilla_connector_claude_code::SDK_FEEDER,
    flotilla_connector_codex::APP_SERVER_FEEDER,
    flotilla_connector_opencode::ACP_FEEDER,
    flotilla_connector_dummy::TEST_FEEDER,
];

/// The programs a host must have, all of them, to grant [`FEARNOUGHT_NEED`]: the server and the
/// real harnesses' feeders. The fleet release puts the server's program on every host's PATH, for
/// its conversation commands, and no feeders (#5411). The Agent Client Protocol feeder is not among
/// them, so a host without it keeps its grant for Claude Code and Codex; an OpenCode launch there
/// fails, naming the feeder it lacks (#5758).
pub const FEARNOUGHT_GRANTED_BY: [&str; 3] =
    [FEARNOUGHT, flotilla_connector_claude_code::SDK_FEEDER, flotilla_connector_codex::APP_SERVER_FEEDER];

/// What a vessel needs to run a role in a shape fed to Fearnought: its server and feeders, from
/// the image layer that provides them or a host that grants them.
pub const FEARNOUGHT_NEED: &str = "tool:fearnought";

/// The shape a choice of `shape` runs `harness` in, the connector's default where it names none,
/// when that shape is fed to Fearnought; none when it runs in a terminal. Admission and seating
/// both read it, so a role admitted needing Fearnought is seated as a feeder.
pub fn fed_shape(harness: &str, shape: Option<&str>) -> Option<String> {
    let chosen = ChosenSegments { model: None, shape: shape.map(str::to_owned) };
    chosen.filled(&segments_of(harness)).shape.filter(|shape| shape != TUI_SHAPE)
}
