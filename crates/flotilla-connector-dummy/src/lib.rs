//! The dummy fleet's harness: scripted crews in its terminal pool (`tui`, the default), or a
//! conversation fed to Fearnought by Fearnought's own test feeder (`feeder`), which echoes each
//! prompt.

use flotilla_agent_connector::{
    LaunchPlan, LaunchRequest, Launcher, SegmentDeclaration, SegmentKind, SegmentValues, Segments, SessionShape, ShapeId, TUI_SHAPE,
};

pub const HARNESS: &str = "dummy";
pub const FEEDER_SHAPE: &str = "feeder";
/// Fearnought's test feeder, installed beside `fearnought` where the dummy fleet runs feeders.
pub const TEST_FEEDER: &str = "fearnought-test-feeder";

pub struct Dummy;

impl Launcher for Dummy {
    fn harness(&self) -> &str {
        HARNESS
    }

    fn segments(&self) -> Segments {
        let shapes = self.shapes().into_iter().map(|shape| shape.id.0).collect();
        Segments::new(vec![
            SegmentDeclaration { kind: SegmentKind::Model, values: SegmentValues::Open, default: None },
            SegmentDeclaration { kind: SegmentKind::Shape, values: SegmentValues::Named(shapes), default: Some(TUI_SHAPE.to_owned()) },
        ])
        .expect("the dummy harness declares each value in one segment")
    }

    fn shapes(&self) -> Vec<SessionShape> {
        vec![
            SessionShape { id: ShapeId::new(TUI_SHAPE), interactive: true },
            SessionShape { id: ShapeId::new(FEEDER_SHAPE), interactive: false },
        ]
    }

    /// The test feeder serves the thread the host chose. The TUI is launched by its terminal
    /// adapter.
    fn launch(&self, shape: &ShapeId, request: &LaunchRequest) -> Result<LaunchPlan, String> {
        if shape.as_str() != FEEDER_SHAPE {
            return Err(format!("{HARNESS} launches only its {FEEDER_SHAPE} shape here; `{shape}` is launched by its terminal adapter"));
        }
        let args = vec!["--thread".to_owned(), request.session.clone()];
        Ok(LaunchPlan { program: TEST_FEEDER.to_owned(), args, env: request.env.clone(), thread: Some(request.session.clone()) })
    }
}
