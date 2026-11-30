//! The Claude Code connector: a session in its TUI (the default), or a conversation through the
//! Claude Agent SDK fed to Fearnought (`sdk`), on the account's OAuth credentials.

use flotilla_agent_connector::{
    LaunchPlan, LaunchRequest, Launcher, SegmentDeclaration, SegmentKind, SegmentValues, Segments, SessionShape, ShapeId, TUI_SHAPE,
};

pub const HARNESS: &str = "claude-code";
pub const SDK_SHAPE: &str = "sdk";
/// The Claude Agent SDK feeder, installed beside `fearnought`.
pub const SDK_FEEDER: &str = "fearnought-claude-sdk-feeder";

pub struct ClaudeCode;

impl Launcher for ClaudeCode {
    fn harness(&self) -> &str {
        HARNESS
    }

    fn segments(&self) -> Segments {
        let shapes = self.shapes().into_iter().map(|shape| shape.id.0).collect();
        Segments::new(vec![
            SegmentDeclaration { kind: SegmentKind::Model, values: SegmentValues::Open, default: None },
            SegmentDeclaration { kind: SegmentKind::Shape, values: SegmentValues::Named(shapes), default: Some(TUI_SHAPE.to_owned()) },
        ])
        .expect("Claude Code declares each value in one segment")
    }

    fn shapes(&self) -> Vec<SessionShape> {
        vec![
            SessionShape { id: ShapeId::new(TUI_SHAPE), interactive: true },
            SessionShape { id: ShapeId::new(SDK_SHAPE), interactive: false },
        ]
    }

    /// The SDK feeder starts a new session under the id the host chose, so its thread is known
    /// before launch. The TUI is launched by its terminal adapter.
    fn launch(&self, shape: &ShapeId, request: &LaunchRequest) -> Result<LaunchPlan, String> {
        if shape.as_str() != SDK_SHAPE {
            return Err(format!("{HARNESS} launches only its {SDK_SHAPE} shape here; `{shape}` is launched by its terminal adapter"));
        }
        let mut args =
            vec!["--new".to_owned(), "--session-id".to_owned(), request.session.clone(), "--cwd".to_owned(), request.cwd.clone()];
        if let Some(model) = &request.model {
            args.extend(["--model".to_owned(), model.clone()]);
        }
        if request.autonomous {
            args.extend(["--permission-mode".to_owned(), "bypassPermissions".to_owned()]);
        }
        args.extend(request.args.iter().cloned());
        Ok(LaunchPlan { program: SDK_FEEDER.to_owned(), args, env: request.env.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sdk_feeder_starts_a_new_session_under_the_chosen_id() {
        let request = LaunchRequest {
            session: "0b9f5d0e-8f5c-4b8e-9a43-2a1c1c7b6f10".into(),
            cwd: "/workspace".into(),
            model: Some("opus".into()),
            autonomous: true,
            ..LaunchRequest::default()
        };
        let plan = ClaudeCode.launch(&ShapeId::new(SDK_SHAPE), &request).expect("sdk launches");
        assert_eq!(plan.program, SDK_FEEDER);
        assert_eq!(
            plan.args,
            [
                "--new",
                "--session-id",
                "0b9f5d0e-8f5c-4b8e-9a43-2a1c1c7b6f10",
                "--cwd",
                "/workspace",
                "--model",
                "opus",
                "--permission-mode",
                "bypassPermissions"
            ]
        );
        assert!(ClaudeCode.launch(&ShapeId::new(TUI_SHAPE), &request).is_err());
    }
}
