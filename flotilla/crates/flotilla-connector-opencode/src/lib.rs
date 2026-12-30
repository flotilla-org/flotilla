//! The OpenCode connector: a session of `opencode acp`, fed to Fearnought by its Agent Client
//! Protocol feeder. It runs in the agent view only. It declares no session log: OpenCode keeps
//! every session of a home in one SQLite database, and restoring one elsewhere is untested, so a
//! session resumes only in the home it ran in.

use flotilla_agent_connector::{LaunchPlan, LaunchRequest, Launcher, SessionShape, ShapeId};

pub const HARNESS: &str = "opencode";
pub const ACP_SHAPE: &str = "acp";
/// The Agent Client Protocol feeder, installed beside `fearnought`. It runs the harness its
/// `--harness` names.
pub const ACP_FEEDER: &str = "fearnought-acp-feeder";

pub struct OpenCode;

impl Launcher for OpenCode {
    fn harness(&self) -> &str {
        HARNESS
    }

    fn shapes(&self) -> Vec<SessionShape> {
        vec![SessionShape { id: ShapeId::new(ACP_SHAPE), interactive: false, resumes: true }]
    }

    /// A new session's id is OpenCode's to pick, declared by the feeder; a resumed one continues
    /// the session it names.
    fn launch(&self, shape: &ShapeId, request: &LaunchRequest) -> Result<LaunchPlan, String> {
        if shape.as_str() != ACP_SHAPE {
            return Err(format!("{HARNESS} has no shape `{shape}`: it runs in the agent view, as `{ACP_SHAPE}`"));
        }
        let mut args = vec!["--harness".to_owned(), HARNESS.to_owned()];
        match &request.resume {
            Some(resumed) => args.extend(["--thread".to_owned(), resumed.to_string()]),
            None => args.push("--new".to_owned()),
        }
        args.extend(["--cwd".to_owned(), request.cwd.clone()]);
        if let Some(model) = &request.model {
            args.extend(["--model".to_owned(), model.clone()]);
        }
        if request.autonomous {
            args.extend(["--approval".to_owned(), "never".to_owned()]);
        }
        args.extend(request.args.iter().cloned());
        Ok(LaunchPlan {
            program: ACP_FEEDER.to_owned(),
            args,
            env: request.env.clone(),
            thread: request.resume.as_ref().map(ToString::to_string),
        })
    }
}

#[cfg(test)]
mod tests {
    use flotilla_agent_connector::{SegmentKind, ThreadId, TUI_SHAPE};

    use super::*;

    // Behaviour (#5758): OpenCode runs in the agent view alone, through the shared feeder, on the
    // model named with its provider; a later launch continues the session by its id.
    #[test]
    fn it_launches_the_acp_feeder_on_a_new_session_or_a_resumed_one() {
        let request = LaunchRequest {
            cwd: "/workspace".into(),
            model: Some("opencode-go/kimi-k3".into()),
            autonomous: true,
            args: vec!["--home".into(), "/h".into()],
            ..LaunchRequest::default()
        };
        let launch = |request: &LaunchRequest| OpenCode.launch(&ShapeId::new(ACP_SHAPE), request).expect("a plan");
        let new = launch(&request);
        assert_eq!((new.program.as_str(), new.thread.as_deref()), ("fearnought-acp-feeder", None));
        let settings = "--cwd /workspace --model opencode-go/kimi-k3 --approval never --home /h";
        assert_eq!(new.args.join(" "), format!("--harness opencode --new {settings}"));

        let thread = "ses_d3de30274ffeXyZ";
        let resumed = launch(&LaunchRequest { resume: Some(ThreadId::new(thread).expect("a thread id")), ..request.clone() });
        assert_eq!(resumed.thread.as_deref(), Some(thread));
        assert_eq!(resumed.args.join(" "), format!("--harness opencode --thread {thread} {settings}"));

        let attended = launch(&LaunchRequest { autonomous: false, ..request.clone() });
        assert!(!attended.args.iter().any(|arg| arg == "--approval"), "{:?}", attended.args);
        assert!(OpenCode.launch(&ShapeId::new(TUI_SHAPE), &request).is_err());
        assert_eq!(OpenCode.segments().default(SegmentKind::Shape), Some(ACP_SHAPE));
    }
}
