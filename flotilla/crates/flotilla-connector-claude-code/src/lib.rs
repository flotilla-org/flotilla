//! The Claude Code connector: a session in its TUI (the default), or a conversation through the
//! Claude Agent SDK fed to Fearnought (`sdk`), on the account's OAuth credentials.

mod conversation;

use std::collections::BTreeMap;

use chrono::DateTime;
use flotilla_agent_connector::{
    push_turn, Conversation, Fork, FormatTraits, LaunchPlan, LaunchRequest, Launcher, LogFilePattern, LogRole, MemoryTree, PromptFate,
    PromptRecord, SessionLog, SessionLogs, SessionShape, ShapeId, Speaker, ThreadId, Turn, TUI_SHAPE,
};
use serde_json::Value;

pub const HARNESS: &str = "claude-code";
pub const SDK_SHAPE: &str = "sdk";
/// The Claude Agent SDK feeder, installed beside `fearnought`.
pub const SDK_FEEDER: &str = "fearnought-claude-sdk-feeder";
/// Claude Code's own program, which its TUI is.
pub const PROGRAM: &str = "claude";

pub struct ClaudeCode;

impl Launcher for ClaudeCode {
    fn harness(&self) -> &str {
        HARNESS
    }

    /// Both shapes resume a session by its id, its transcript found by that id alone.
    fn shapes(&self) -> Vec<SessionShape> {
        vec![
            SessionShape { id: ShapeId::new(TUI_SHAPE), interactive: true, resumes: true },
            SessionShape { id: ShapeId::new(SDK_SHAPE), interactive: false, resumes: true },
        ]
    }

    /// A new session starts under the id the host chose, so its thread is known before launch;
    /// a resumed one continues the thread it names.
    fn launch(&self, shape: &ShapeId, request: &LaunchRequest) -> Result<LaunchPlan, String> {
        let thread = request.resume.as_ref().map_or(request.session.as_str(), ThreadId::as_str).to_owned();
        if thread.is_empty() {
            return Err(format!("{HARNESS} starts a new session only under an id the host chose"));
        }
        match shape.as_str() {
            TUI_SHAPE => Ok(tui(request, thread)),
            SDK_SHAPE => {
                let start = match &request.resume {
                    Some(resumed) => vec!["--session".to_owned(), resumed.to_string()],
                    None => vec!["--new".to_owned(), "--session-id".to_owned(), thread.clone()],
                };
                Ok(feeder(start, request, thread))
            }
            _ => Err(format!("{HARNESS} has no shape `{shape}`")),
        }
    }
}

/// The longest project directory name Claude Code takes from [`PROJECT_DIR_NAME`]; it ignores a
/// value longer than this, or with any character outside `[A-Za-z0-9_-]`.
const PROJECT_DIR_NAME_MAX: usize = 64;
const PROJECT_DIR_NAME: &str = "CLAUDE_CODE_PROJECT_DIR_NAME";

/// The request's environment, naming the project directory it asks for where Claude Code takes it.
pub fn environment(request: &LaunchRequest) -> BTreeMap<String, String> {
    let mut env = request.env.clone();
    let taken =
        |name: &&String| name.len() <= PROJECT_DIR_NAME_MAX && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    if let Some(project) = request.project.as_ref().filter(taken) {
        env.insert(PROJECT_DIR_NAME.to_owned(), project.clone());
    }
    env
}

fn tui(request: &LaunchRequest, thread: String) -> LaunchPlan {
    let mut args = Vec::new();
    if request.autonomous {
        args.push("--dangerously-skip-permissions".to_owned());
    }
    if let Some(model) = &request.model {
        args.extend(["--model".to_owned(), model.clone()]);
    }
    match &request.resume {
        Some(resumed) => args.extend(["--resume".to_owned(), resumed.to_string()]),
        None => args.extend(["--session-id".to_owned(), thread.clone()]),
    }
    args.extend(request.args.iter().cloned());
    args.extend(request.prompt.iter().cloned());
    LaunchPlan { program: PROGRAM.to_owned(), args, env: environment(request), thread: Some(thread) }
}

fn feeder(mut args: Vec<String>, request: &LaunchRequest, thread: String) -> LaunchPlan {
    args.extend(["--cwd".to_owned(), request.cwd.clone()]);
    if let Some(model) = &request.model {
        args.extend(["--model".to_owned(), model.clone()]);
    }
    if request.autonomous {
        args.extend(["--permission-mode".to_owned(), "bypassPermissions".to_owned()]);
    }
    args.extend(request.args.iter().cloned());
    // The Claude Code the SDK runs never updates itself.
    let mut env = environment(request);
    env.insert("DISABLE_AUTOUPDATER".to_owned(), "1".to_owned());
    LaunchPlan { program: SDK_FEEDER.to_owned(), args, env, thread: Some(thread) }
}

impl SessionLogs for ClaudeCode {
    fn home(&self, environment: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        environment("CLAUDE_CONFIG_DIR").or_else(|| environment("HOME").map(|home| format!("{home}/.claude")))
    }

    fn session_log(&self, version: &str) -> Option<&'static dyn SessionLog> {
        match version {
            "2.1.354" => Some(&Transcripts),
            // Shim `claude-2-1-337-session-log`: retires when no host runs a 2.1.337 image.
            "2.1.337" => Some(&Transcripts),
            _ => None,
        }
    }

    fn latest(&self) -> &'static dyn SessionLog {
        &Transcripts
    }

    /// `UserPromptSubmit` fires as a prompt is queued, naming the turn under way, and no hook fires
    /// as it is taken up.
    fn records_prompts(&self) -> bool {
        true
    }
}

/// Claude Code 2.1.354, recorded in `tests/fixtures/claude-code-2.1.354.json`, and 2.1.337 before
/// it, recorded in `tests/fixtures/claude-code-2.1.337.json`, which wrote the same layout. A thread is a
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

    /// A turn is a `user` or `assistant` line's text: its `message.content` when that is a
    /// string, else its `text` blocks. Tool calls, tool results and thinking are not text, a
    /// sidechain's lines are a sub-agent's, and a meta line is the harness's own; every other
    /// line type is the harness's bookkeeping.
    fn turns(&self, transcript: &[u8]) -> Vec<Turn> {
        let mut turns = Vec::new();
        for line in transcript.split(|byte| *byte == b'\n') {
            let Ok(line) = serde_json::from_slice::<Value>(line) else { continue };
            let speaker = match line["type"].as_str() {
                Some("user") => Speaker::User,
                Some("assistant") => Speaker::Assistant,
                _ => continue,
            };
            if line["isSidechain"] == true || line["isMeta"] == true {
                continue;
            }
            let Some(text) = text_of(&line["message"]["content"]) else { continue };
            push_turn(&mut turns, speaker, &text, line["timestamp"].as_str());
        }
        turns
    }

    fn conversation(&self) -> Option<&'static dyn Conversation> {
        Some(&conversation::Transcript)
    }

    /// A prompt typed to an idle session is a `user` line. One typed behind a turn is queued
    /// (`enqueue`), then either put into that turn as its tools finish (a `queued_command`
    /// attachment) or given a turn of its own once it ends (a `user` line). The `remove` before an
    /// attachment and the `dequeue` before a `user` line, which names no prompt, say no more than
    /// those lines do; `popAll` returns the prompt to the composer.
    ///
    /// A prompt sent while no turn could take it, as while an earlier prompt's `UserPromptSubmit`
    /// hooks run or behind `/compact`, is queued before its own hooks have run. Its `enqueue` and
    /// `popAll` then have no `content`, and its hooks run as it gets a turn of its own. That turn's
    /// `sentAtMs` is its `enqueue`'s time; an attachment's time is when its prompt was sent too.
    fn prompt(&self, line: &[u8]) -> Option<PromptRecord> {
        let line = serde_json::from_slice::<Value>(line).ok()?;
        if line["isSidechain"] == true || line["isMeta"] == true || line["isCompactSummary"] == true {
            return None;
        }
        let queue_operation = line["type"] == "queue-operation";
        let (fate, content) = match line["type"].as_str()? {
            "queue-operation" => match line["operation"].as_str()? {
                "enqueue" => (PromptFate::Queued, &line["content"]),
                "popAll" => (PromptFate::Withdrawn, &line["content"]),
                "remove" if line["reason"] != "absorbed_mid_turn" => (PromptFate::Withdrawn, &line["content"]),
                _ => return None,
            },
            "attachment" if line["attachment"]["type"] == "queued_command" => {
                (PromptFate::TakenUp { queued: true }, &line["attachment"]["prompt"])
            }
            "user" => (PromptFate::TakenUp { queued: line["promptSource"] == "queued" }, &line["message"]["content"]),
            _ => return None,
        };
        let text = text_of(content).map(|text| unpasted(&text).to_owned());
        // Without its text, a lone `remove` does not say which prompt left; `popAll` is of them all.
        if text.is_none() && (!queue_operation || line["operation"] == "remove") {
            return None;
        }
        let sent = line["sentAtMs"].as_i64().and_then(DateTime::from_timestamp_millis);
        let at = sent.or_else(|| line["timestamp"].as_str()?.parse().ok());
        let id = line["promptId"].as_str().filter(|_| line["type"] == "user").map(str::to_owned);
        Some(PromptRecord { fate, text, at, id })
    }

    /// Auto memory is a project's (`projects/<project>/memory/`: `MEMORY.md`, loaded at a session's
    /// start, and the topic files it names; https://code.claude.com/docs/en/memory). A sub-agent
    /// that declares `memory: user` keeps its own under `agent-memory/<name>/`
    /// (https://code.claude.com/docs/en/sub-agents).
    fn memory(&self) -> &'static [MemoryTree] {
        &[MemoryTree { root: "projects/*/memory", except: &[] }, MemoryTree { root: "agent-memory", except: &[] }]
    }

    fn project<'a>(&self, path: &'a str) -> Option<&'a str> {
        path.strip_prefix("projects/")?.split_once('/').map(|(project, _)| project)
    }
}

/// A message's text: its content when that is a string, else its `text` blocks.
fn text_of(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(blocks) => Some(
            blocks
                .iter()
                .filter(|block| block["type"] == "text")
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n\n"),
        ),
        _ => None,
    }
}

/// `text` without the `pasted_content` tags put around a long paste, whose closing tag repeats the
/// opening one's id.
fn unpasted(text: &str) -> &str {
    let inner = || {
        let (id, rest) = text.trim().strip_prefix("<pasted_content id=\"")?.split_once("\">")?;
        rest.strip_suffix(&format!("</pasted_content id=\"{id}\">"))
    };
    inner().unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const THREAD: &str = "0b9f5d0e-8f5c-4b8e-9a43-2a1c1c7b6f10";

    fn request(resume: Option<&str>) -> LaunchRequest {
        LaunchRequest {
            session: "5c1d7a52-1d2e-4f43-9a5e-6f0f3d1b2c4a".into(),
            cwd: "/workspace".into(),
            model: Some("opus".into()),
            autonomous: true,
            args: vec!["--settings".into(), "overlay.json".into()],
            resume: resume.map(|thread| ThreadId::new(thread).expect("a thread id")),
            prompt: Some("Read your brief.".into()),
            ..LaunchRequest::default()
        }
    }

    // A prompt, the assistant's text around its tool calls, and the next prompt are three turns:
    // tool results, thinking, sidechains, meta lines and bookkeeping are none, and an unfinished
    // or unreadable line is passed over.
    #[test]
    fn a_transcripts_turns_are_its_prompts_and_the_assistants_text() {
        let transcript = concat!(
            r#"{"type":"mode","mode":"normal","sessionId":"s"}"#,
            "\n",
            r#"{"type":"user","message":{"role":"user","content":"Which branch?"},"timestamp":"2026-12-21T02:05:15.419Z"}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"hm"}]},"timestamp":"2026-12-21T02:05:16Z"}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Looking."},{"type":"tool_use","id":"t","name":"Bash","input":{}}]},"timestamp":"2026-12-21T02:05:17Z"}"#,
            "\n",
            r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"t","type":"tool_result","content":"main"}]},"timestamp":"2026-12-21T02:05:18Z"}"#,
            "\n",
            r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"<system-reminder>x</system-reminder>"}}"#,
            "\n",
            r#"{"type":"assistant","isSidechain":true,"message":{"role":"assistant","content":[{"type":"text","text":"a sub-agent"}]}}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"It is main."}]},"timestamp":"2026-12-21T02:05:19Z"}"#,
            "\n",
            r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"Land it."}]},"timestamp":"2026-12-21T02:06:00Z"}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assist"#,
        );
        let turns = Transcripts.turns(transcript.as_bytes());
        let read: Vec<(Speaker, &str, Option<&str>)> =
            turns.iter().map(|turn| (turn.speaker, turn.text.as_str(), turn.at.as_deref())).collect();
        assert_eq!(
            read,
            [
                (Speaker::User, "Which branch?", Some("2026-12-21T02:05:15.419Z")),
                (Speaker::Assistant, "Looking.\n\nIt is main.", Some("2026-12-21T02:05:17Z")),
                (Speaker::User, "Land it.", Some("2026-12-21T02:06:00Z")),
            ]
        );
    }

    #[test]
    fn a_new_tui_session_starts_under_the_chosen_id() {
        let plan = ClaudeCode.launch(&ShapeId::new(TUI_SHAPE), &request(None)).expect("the TUI launches");
        assert_eq!(plan.program, PROGRAM);
        assert_eq!(
            plan.args,
            [
                "--dangerously-skip-permissions",
                "--model",
                "opus",
                "--session-id",
                "5c1d7a52-1d2e-4f43-9a5e-6f0f3d1b2c4a",
                "--settings",
                "overlay.json",
                "Read your brief."
            ]
        );
        assert_eq!(plan.thread.as_deref(), Some("5c1d7a52-1d2e-4f43-9a5e-6f0f3d1b2c4a"));
    }

    #[test]
    fn a_resumed_tui_session_continues_its_thread() {
        let plan = ClaudeCode.launch(&ShapeId::new(TUI_SHAPE), &request(Some(THREAD))).expect("the TUI resumes");
        assert_eq!(
            plan.args,
            ["--dangerously-skip-permissions", "--model", "opus", "--resume", THREAD, "--settings", "overlay.json", "Read your brief."]
        );
        assert_eq!(plan.thread.as_deref(), Some(THREAD));
    }

    #[test]
    fn the_sdk_feeder_starts_a_new_session_under_the_chosen_id() {
        let plan = ClaudeCode.launch(&ShapeId::new(SDK_SHAPE), &LaunchRequest { args: Vec::new(), ..request(None) }).expect("sdk launches");
        assert_eq!(plan.program, SDK_FEEDER);
        assert_eq!(
            plan.args,
            [
                "--new",
                "--session-id",
                "5c1d7a52-1d2e-4f43-9a5e-6f0f3d1b2c4a",
                "--cwd",
                "/workspace",
                "--model",
                "opus",
                "--permission-mode",
                "bypassPermissions"
            ]
        );
        assert_eq!(plan.env.get("DISABLE_AUTOUPDATER").map(String::as_str), Some("1"), "its Claude Code never updates itself");
    }

    #[test]
    fn the_sdk_feeder_resumes_a_session_by_its_id() {
        let resumed = LaunchRequest { args: Vec::new(), model: None, ..request(Some(THREAD)) };
        let plan = ClaudeCode.launch(&ShapeId::new(SDK_SHAPE), &resumed).expect("sdk resumes");
        assert_eq!(plan.program, SDK_FEEDER);
        assert_eq!(plan.args, ["--session", THREAD, "--cwd", "/workspace", "--permission-mode", "bypassPermissions"]);
        assert_eq!(plan.thread.as_deref(), Some(THREAD));
    }
}
