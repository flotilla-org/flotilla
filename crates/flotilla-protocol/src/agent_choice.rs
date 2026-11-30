//! The harnesses whose connectors Flotilla knows, and an agent choice written against them.

use flotilla_agent_connector::{ChosenSegments, Launcher, Segments, TUI_SHAPE};
use flotilla_connector_claude_code::ClaudeCode;
use flotilla_connector_codex::Codex;

/// The launcher of `harness`'s connector.
pub fn launcher(harness: &str) -> Option<&'static dyn Launcher> {
    static CLAUDE_CODE: ClaudeCode = ClaudeCode;
    static CODEX: Codex = Codex;
    [&CLAUDE_CODE as &'static dyn Launcher, &CODEX].into_iter().find(|launcher| launcher.harness() == harness)
}

/// The segments a choice of `harness` carries; a harness with no connector takes a model only.
pub fn segments_of(harness: &str) -> Segments {
    launcher(harness).map_or_else(Segments::model_only, |launcher| launcher.segments())
}

/// What a vessel needs to run a role in a shape fed to Fearnought: its server and feeders, from
/// the image layer that provides them or a host that grants them.
pub const FEARNOUGHT_NEED: &str = "tool:fearnought";

/// Whether `harness` runs `shape` as a feeder of its vessel's Fearnought server, rather than in
/// a terminal.
pub fn fed_to_fearnought(harness: &str, shape: &str) -> bool {
    shape != TUI_SHAPE && launcher(harness).is_some_and(|launcher| launcher.shapes().iter().any(|declared| declared.id.as_str() == shape))
}

/// The shape a choice of `shape` runs `harness` in, the connector's default where it names none,
/// when that shape is fed to Fearnought; none when it runs in a terminal. Admission and seating
/// both read it, so a role admitted needing Fearnought is seated as a feeder.
pub fn fed_shape(harness: &str, shape: Option<&str>) -> Option<String> {
    let chosen = ChosenSegments { model: None, shape: shape.map(str::to_owned) };
    chosen.filled(&segments_of(harness)).shape.filter(|shape| fed_to_fearnought(harness, shape))
}
