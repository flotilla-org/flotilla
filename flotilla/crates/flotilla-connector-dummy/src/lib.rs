//! The dummy fleet's harness: scripted crews in its terminal pool (`tui`, the default), or a
//! conversation fed to Fearnought by Fearnought's own test feeder (`feeder`), which echoes each
//! prompt. Its crews keep Claude Code's transcripts, as the harness they stand in for does.

use flotilla_agent_connector::{LaunchPlan, LaunchRequest, Launcher, SessionLog, SessionLogs, SessionShape, ShapeId, TUI_SHAPE};
use flotilla_connector_claude_code::{environment, ClaudeCode};

pub const HARNESS: &str = "dummy";
pub const FEEDER_SHAPE: &str = "feeder";
/// Fearnought's test feeder, installed beside `fearnought` where the dummy fleet runs feeders.
pub const TEST_FEEDER: &str = "fearnought-test-feeder";
/// How long the test feeder writes nothing after it starts: about as long as the Claude SDK
/// feeder takes to load the SDK.
const START_AFTER_MS: &str = "200";
/// The scripted crew a dummy TUI runs; the dummy environment vendor installs it under this name.
pub const CREW: &str = "flotilla-dummy-crew";
/// The version the dummy crew reports, as a harness's `--version` does.
pub const VERSION: &str = "1.0.0";
/// The Claude Code version whose transcripts a dummy crew writes.
const TRANSCRIBED: &str = "2.1.337";

pub struct Dummy;

impl Launcher for Dummy {
    fn harness(&self) -> &str {
        HARNESS
    }

    fn shapes(&self) -> Vec<SessionShape> {
        vec![
            // A scripted crew starts its script afresh at every launch: it has no thread to resume.
            SessionShape { id: ShapeId::new(TUI_SHAPE), interactive: true, resumes: false },
            // The test feeder serves whichever thread it is told to, a resumed one as a new one.
            SessionShape { id: ShapeId::new(FEEDER_SHAPE), interactive: false, resumes: true },
        ]
    }

    /// The scripted crew takes its script from its environment, as its terminal adapter puts it
    /// there. The test feeder serves the thread the host chose, or the one it resumes, declaring
    /// it only after a moment, as a feeder loading its harness's SDK does.
    fn launch(&self, shape: &ShapeId, request: &LaunchRequest) -> Result<LaunchPlan, String> {
        match shape.as_str() {
            TUI_SHAPE if request.resume.is_some() => Err(format!("{HARNESS}'s {TUI_SHAPE} cannot resume a thread")),
            TUI_SHAPE => Ok(LaunchPlan { program: CREW.to_owned(), args: Vec::new(), env: request.env.clone(), thread: None }),
            FEEDER_SHAPE => {
                let thread = request.resume.as_ref().map_or_else(|| request.session.clone(), ToString::to_string);
                let mut args = vec!["--thread".to_owned(), thread.clone(), "--start-after".to_owned(), START_AFTER_MS.to_owned()];
                if request.resume.is_some() {
                    args.push("--resume".to_owned());
                }
                // As the other connectors do; the test feeder serves no model, so it refuses one at start.
                if let Some(model) = &request.model {
                    args.extend(["--model".to_owned(), model.clone()]);
                }
                // It keeps its home as Claude Code does, so it is told a project directory the same way.
                Ok(LaunchPlan { program: TEST_FEEDER.to_owned(), args, env: environment(request), thread: Some(thread) })
            }
            _ => Err(format!("{HARNESS} has no shape `{shape}`")),
        }
    }
}

impl SessionLogs for Dummy {
    fn home(&self, environment: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        ClaudeCode.home(environment)
    }

    fn session_log(&self, version: &str) -> Option<&'static dyn SessionLog> {
        match version {
            VERSION => ClaudeCode.session_log(TRANSCRIBED),
            _ => None,
        }
    }

    fn latest(&self) -> &'static dyn SessionLog {
        ClaudeCode.latest()
    }

    fn records_prompts(&self) -> bool {
        ClaudeCode.records_prompts()
    }
}
