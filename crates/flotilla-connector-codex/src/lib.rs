//! The Codex connector: a session in its TUI (the default), or a thread of its app-server fed to
//! Fearnought (`app-server`), the feeder starting the app-server itself.

use flotilla_agent_connector::{
    LaunchPlan, LaunchRequest, Launcher, SegmentDeclaration, SegmentKind, SegmentValues, Segments, SessionShape, ShapeId, TUI_SHAPE,
};

pub const HARNESS: &str = "codex";
pub const APP_SERVER_SHAPE: &str = "app-server";
/// The Codex app-server feeder, installed beside `fearnought`.
pub const APP_SERVER_FEEDER: &str = "fearnought-codex-feeder";

pub struct Codex;

impl Launcher for Codex {
    fn harness(&self) -> &str {
        HARNESS
    }

    fn segments(&self) -> Segments {
        let shapes = self.shapes().into_iter().map(|shape| shape.id.0).collect();
        Segments::new(vec![
            SegmentDeclaration { kind: SegmentKind::Model, values: SegmentValues::Open, default: None },
            SegmentDeclaration { kind: SegmentKind::Shape, values: SegmentValues::Named(shapes), default: Some(TUI_SHAPE.to_owned()) },
        ])
        .expect("Codex declares each value in one segment")
    }

    fn shapes(&self) -> Vec<SessionShape> {
        vec![
            SessionShape { id: ShapeId::new(TUI_SHAPE), interactive: true },
            SessionShape { id: ShapeId::new(APP_SERVER_SHAPE), interactive: false },
        ]
    }

    /// The app-server feeder starts a new thread, whose id the app-server picks and the feeder
    /// declares. The TUI is launched by its terminal adapter.
    fn launch(&self, shape: &ShapeId, request: &LaunchRequest) -> Result<LaunchPlan, String> {
        if shape.as_str() != APP_SERVER_SHAPE {
            return Err(format!(
                "{HARNESS} launches only its {APP_SERVER_SHAPE} shape here; `{shape}` is launched by its terminal adapter"
            ));
        }
        let mut args = vec!["--spawn".to_owned(), "--new".to_owned(), "--cwd".to_owned(), request.cwd.clone()];
        if let Some(model) = &request.model {
            args.extend(["--model".to_owned(), model.clone()]);
        }
        if request.autonomous {
            args.extend(["--approval".to_owned(), "never".to_owned()]);
        }
        args.extend(request.args.iter().cloned());
        Ok(LaunchPlan { program: APP_SERVER_FEEDER.to_owned(), args, env: request.env.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_server_feeder_spawns_its_own_app_server_for_a_new_thread() {
        let request = LaunchRequest { cwd: "/workspace".into(), autonomous: true, ..LaunchRequest::default() };
        let plan = Codex.launch(&ShapeId::new(APP_SERVER_SHAPE), &request).expect("app-server launches");
        assert_eq!(plan.program, APP_SERVER_FEEDER);
        assert_eq!(plan.args, ["--spawn", "--new", "--cwd", "/workspace", "--approval", "never"]);
        assert!(Codex.launch(&ShapeId::new(TUI_SHAPE), &request).is_err());
    }
}
