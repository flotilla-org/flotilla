//! The Claude Code connector: a session in its TUI (the default), or a conversation through the
//! Claude Agent SDK fed to Fearnought (`sdk`), on the account's OAuth credentials.

use flotilla_agent_connector::{
    Fork, FormatTraits, LaunchPlan, LaunchRequest, Launcher, LogFilePattern, LogRole, SessionLog, SessionLogs, SessionShape, ShapeId,
    ThreadId, TUI_SHAPE,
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
        let args = vec!["--new".to_owned(), "--session-id".to_owned(), request.session.clone()];
        Ok(feeder(args, request, &request.session))
    }
}

fn feeder(mut args: Vec<String>, request: &LaunchRequest, thread: &str) -> LaunchPlan {
    args.extend(["--cwd".to_owned(), request.cwd.clone()]);
    if let Some(model) = &request.model {
        args.extend(["--model".to_owned(), model.clone()]);
    }
    if request.autonomous {
        args.extend(["--permission-mode".to_owned(), "bypassPermissions".to_owned()]);
    }
    args.extend(request.args.iter().cloned());
    // The Claude Code the SDK runs never updates itself.
    let mut env = request.env.clone();
    env.insert("DISABLE_AUTOUPDATER".to_owned(), "1".to_owned());
    LaunchPlan { program: SDK_FEEDER.to_owned(), args, env, thread: Some(thread.to_owned()) }
}

impl SessionLogs for ClaudeCode {
    fn home(&self, environment: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        environment("CLAUDE_CONFIG_DIR").or_else(|| environment("HOME").map(|home| format!("{home}/.claude")))
    }

    fn session_log(&self, version: &str) -> Option<&'static dyn SessionLog> {
        match version {
            "2.1.337" => Some(&Transcripts),
            // Shim `claude-2-1-287-session-log`: retires when no host runs a 2.1.287 image.
            "2.1.287" => Some(&Transcripts),
            _ => None,
        }
    }
}

/// Claude Code 2.1.337, recorded in `tests/fixtures/claude-code-2.1.337.json`, and 2.1.287 before
/// it, recorded in `tests/fixtures/claude-code-2.1.287.json`, which wrote the same layout. A thread is a
/// session, its transcript under the project directory named from the session's working
/// directory, which a long path shortens with a digest, so the directory is matched, not derived.
/// A resume finds the transcript by session id alone. A sub-agent's `.meta.json` beside its
/// transcript is one JSON document with no closing newline, which a stream cut at line ends never
/// carries, so it is not part of the log.
struct Transcripts;

impl SessionLog for Transcripts {
    fn files(&self) -> &'static [LogFilePattern] {
        &[
            LogFilePattern { role: LogRole::Transcript, pattern: "projects/*/{thread}.jsonl" },
            LogFilePattern { role: LogRole::Sidecar, pattern: "projects/*/{thread}/subagents/*.jsonl" },
        ]
    }

    fn traits(&self) -> FormatTraits {
        FormatTraits { resume_appends: true, fork: Fork::Copies, compaction_appends: true, replacements: Vec::new() }
    }

    fn resume(&self, shape: &ShapeId, thread: &ThreadId, request: &LaunchRequest) -> Result<LaunchPlan, String> {
        if shape.as_str() != SDK_SHAPE {
            return Err(format!("{HARNESS} resumes only its {SDK_SHAPE} shape here; `{shape}` is launched by its terminal adapter"));
        }
        Ok(feeder(vec!["--session".to_owned(), thread.to_string()], request, thread.as_str()))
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
        assert_eq!(plan.env.get("DISABLE_AUTOUPDATER").map(String::as_str), Some("1"), "its Claude Code never updates itself");
        assert!(ClaudeCode.launch(&ShapeId::new(TUI_SHAPE), &request).is_err());
    }

    #[test]
    fn the_sdk_feeder_resumes_a_session_by_its_id() {
        let log = ClaudeCode.session_log(&flotilla_session_log_testkit::pinned_version(HARNESS)).expect("the pinned version is declared");
        let thread = ThreadId::new("0b9f5d0e-8f5c-4b8e-9a43-2a1c1c7b6f10").expect("a thread id");
        let request = LaunchRequest { cwd: "/workspace".into(), autonomous: true, ..LaunchRequest::default() };
        let plan = log.resume(&ShapeId::new(SDK_SHAPE), &thread, &request).expect("sdk resumes");
        assert_eq!(plan.program, SDK_FEEDER);
        assert_eq!(
            plan.args,
            ["--session", "0b9f5d0e-8f5c-4b8e-9a43-2a1c1c7b6f10", "--cwd", "/workspace", "--permission-mode", "bypassPermissions"]
        );
        assert_eq!(plan.thread.as_deref(), Some(thread.as_str()));
        assert!(log.resume(&ShapeId::new(TUI_SHAPE), &thread, &request).is_err());
    }
}
