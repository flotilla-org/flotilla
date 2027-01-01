//! The OpenCode connector: a session of `opencode acp`, fed to Fearnought by its Agent Client
//! Protocol feeder. It runs in the agent view only. OpenCode keeps every session of a home in one
//! SQLite database, so its session log is a file the feeder writes beside that
//! (`fearnought/feeders/acp/logs/opencode.mjs`), and imports a session from where the home has none.

mod conversation;

use chrono::{DateTime, Utc};
use flotilla_agent_connector::{
    push_turn, Conversation, Fork, FormatTraits, LaunchPlan, LaunchRequest, Launcher, LogFilePattern, LogRole, PromptFate, PromptRecord,
    SessionLog, SessionLogs, SessionShape, ShapeId, Speaker, Turn,
};
use serde_json::Value;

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

impl SessionLogs for OpenCode {
    /// The feeder's `--home`, which it gives OpenCode as its settings home.
    fn home(&self, environment: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        environment("OPENCODE_CONFIG_DIR")
    }

    fn session_log(&self, version: &str) -> Option<&'static dyn SessionLog> {
        (version == "2.7.0").then_some(&Conversations)
    }

    fn latest(&self) -> &'static dyn SessionLog {
        &Conversations
    }
}

/// The feeder's log of OpenCode 2.7.0, recorded in `tests/fixtures/opencode-2.7.0.json`. It holds a
/// session's finished messages with its subagents' among them, so a resume needs nothing else. The
/// feeder forks no session and reverts none.
struct Conversations;

impl SessionLog for Conversations {
    fn files(&self) -> &'static [LogFilePattern] {
        &[LogFilePattern { role: LogRole::Transcript, pattern: "conversations/{thread_id}.jsonl" }]
    }

    fn traits(&self) -> FormatTraits {
        FormatTraits { resume_appends: true, fork: Fork::Copies, compaction_appends: true, replacements: Vec::new() }
    }

    fn conversation(&self) -> Option<&'static dyn Conversation> {
        Some(&conversation::Log)
    }

    fn sessions(&self) -> Option<&'static str> {
        Some("data/opencode/opencode.db")
    }

    fn turns(&self, transcript: &[u8]) -> Vec<Turn> {
        let mut turns = Vec::new();
        for message in transcript.split(|byte| *byte == b'\n').filter_map(message) {
            let at = created(&message).map(|at| at.to_rfc3339());
            match message["type"].as_str() {
                Some("user") => push_turn(&mut turns, Speaker::User, message["text"].as_str().unwrap_or_default(), at.as_deref()),
                Some("assistant") => {
                    let parts = message["content"].as_array().into_iter().flatten().filter(|part| part["type"] == "text");
                    parts
                        .filter_map(|part| part["text"].as_str())
                        .for_each(|text| push_turn(&mut turns, Speaker::Assistant, text, at.as_deref()));
                }
                _ => {}
            }
        }
        turns
    }

    fn prompt(&self, line: &[u8]) -> Option<PromptRecord> {
        let message = message(line).filter(|message| message["type"] == "user")?;
        let text = message["text"].as_str()?.to_owned();
        Some(PromptRecord { fate: PromptFate::TakenUp { queued: false }, text: Some(text), at: created(&message), id: None })
    }
}

/// The message a line has, where it is the session's own and not a subagent's.
fn message(line: &[u8]) -> Option<Value> {
    let mut line = serde_json::from_slice::<Value>(line).ok()?;
    line["parent"].is_null().then(|| line["message"].take()).filter(Value::is_object)
}

fn created(message: &Value) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(message["time"]["created"].as_i64()?)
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
