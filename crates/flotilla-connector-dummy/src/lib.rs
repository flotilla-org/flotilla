//! The dummy fleet's harness: scripted crews in its terminal pool (`tui`, the default), or a
//! conversation fed to Fearnought by Fearnought's own test feeder (`feeder`), which echoes each
//! prompt.

use flotilla_agent_connector::{LaunchPlan, LaunchRequest, Launcher, SessionShape, ShapeId, TUI_SHAPE};

pub const HARNESS: &str = "dummy";
pub const FEEDER_SHAPE: &str = "feeder";
/// Fearnought's test feeder, installed beside `fearnought` where the dummy fleet runs feeders.
pub const TEST_FEEDER: &str = "fearnought-test-feeder";
/// How long the test feeder writes nothing after it starts: about as long as the Claude SDK
/// feeder takes to load the SDK.
const START_AFTER_MS: &str = "200";

pub struct Dummy;

impl Launcher for Dummy {
    fn harness(&self) -> &str {
        HARNESS
    }

    fn shapes(&self) -> Vec<SessionShape> {
        vec![
            SessionShape { id: ShapeId::new(TUI_SHAPE), interactive: true },
            SessionShape { id: ShapeId::new(FEEDER_SHAPE), interactive: false },
        ]
    }

    /// The test feeder serves the thread the host chose, declaring it only after a moment, as a
    /// feeder loading its harness's SDK does. The TUI is launched by its terminal adapter.
    fn launch(&self, shape: &ShapeId, request: &LaunchRequest) -> Result<LaunchPlan, String> {
        if shape.as_str() != FEEDER_SHAPE {
            return Err(format!("{HARNESS} launches only its {FEEDER_SHAPE} shape here; `{shape}` is launched by its terminal adapter"));
        }
        let mut args = vec!["--thread".to_owned(), request.session.clone(), "--start-after".to_owned(), START_AFTER_MS.to_owned()];
        // As the other connectors do; the test feeder serves no model, so it refuses one at start.
        if let Some(model) = &request.model {
            args.extend(["--model".to_owned(), model.clone()]);
        }
        Ok(LaunchPlan { program: TEST_FEEDER.to_owned(), args, env: request.env.clone(), thread: Some(request.session.clone()) })
    }
}
