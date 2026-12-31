//! The Codex connector: a session in its TUI (the default), or a thread of its app-server fed to
//! Fearnought (`app-server`), the feeder starting the app-server itself.

mod conversation;

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use flotilla_agent_connector::{
    log_set, push_turn, Conversation, Fork, FormatTraits, HomeFiles, LaunchPlan, LaunchRequest, Launcher, LogFilePattern, LogRole,
    MemoryTree, PromptFate, PromptRecord, Replacement, SessionLog, SessionLogs, SessionShape, ShapeId, Speaker, ThreadId, Turn, TUI_SHAPE,
};

pub const HARNESS: &str = "codex";
pub const APP_SERVER_SHAPE: &str = "app-server";
/// The Codex app-server feeder, installed beside `fearnought`.
pub const APP_SERVER_FEEDER: &str = "fearnought-codex-feeder";
/// Codex's own program, which its TUI is.
pub const PROGRAM: &str = "codex";

/// Keep the launch environment, `PATH` included, in the TUI's tool commands (#4173).
/// At Codex 0.179.0, `allow_login_shell` (default true, codex-rs/config/src/config_toml.rs) runs
/// model commands as `$shell -lc`, and the stable `shell_snapshot` feature
/// (codex-rs/features/src/lib.rs) replays the exports of a login shell taken from passwd, `PATH`
/// included, over every command. Both are needed: the snapshot is taken with a login shell
/// whatever `allow_login_shell` says (codex-rs/core/src/environment_selection.rs).
pub const LAUNCH_ENVIRONMENT_OVERRIDES: &[&str] = &["allow_login_shell=false", "features.shell_snapshot=false"];

pub struct Codex;

impl Launcher for Codex {
    fn harness(&self) -> &str {
        HARNESS
    }

    /// Both shapes resume a thread by its id: the TUI as `codex resume`, the app-server feeder
    /// by naming the thread.
    fn shapes(&self) -> Vec<SessionShape> {
        vec![
            SessionShape { id: ShapeId::new(TUI_SHAPE), interactive: true, resumes: true },
            SessionShape { id: ShapeId::new(APP_SERVER_SHAPE), interactive: false, resumes: true },
        ]
    }

    /// A new thread's id is Codex's to pick, declared by its hooks or by the feeder; a resumed
    /// one continues the thread it names.
    fn launch(&self, shape: &ShapeId, request: &LaunchRequest) -> Result<LaunchPlan, String> {
        match shape.as_str() {
            TUI_SHAPE => Ok(tui(request)),
            APP_SERVER_SHAPE => {
                let start = match &request.resume {
                    Some(resumed) => vec!["--thread".to_owned(), resumed.to_string()],
                    None => vec!["--new".to_owned()],
                };
                Ok(feeder(start, request))
            }
            _ => Err(format!("{HARNESS} has no shape `{shape}`")),
        }
    }
}

/// `codex [options] [resume <thread>] [prompt]`: the options stay before the subcommand, where a
/// new launch has always had them, and `resume` takes them from there.
fn tui(request: &LaunchRequest) -> LaunchPlan {
    let mut args = Vec::new();
    if request.autonomous {
        args.push("--dangerously-bypass-approvals-and-sandbox".to_owned());
    }
    args.push("--no-daemon".to_owned());
    for value in LAUNCH_ENVIRONMENT_OVERRIDES {
        args.extend(["-c".to_owned(), (*value).to_owned()]);
    }
    if let Some(model) = &request.model {
        args.extend(["--model".to_owned(), model.clone()]);
    }
    args.extend(request.args.iter().cloned());
    if let Some(resumed) = &request.resume {
        args.extend(["resume".to_owned(), resumed.to_string()]);
    }
    args.extend(request.prompt.iter().cloned());
    LaunchPlan { program: PROGRAM.to_owned(), args, env: request.env.clone(), thread: request.resume.as_ref().map(ToString::to_string) }
}

fn feeder(start: Vec<String>, request: &LaunchRequest) -> LaunchPlan {
    let mut args = vec!["--spawn".to_owned()];
    args.extend(start);
    args.extend(["--cwd".to_owned(), request.cwd.clone()]);
    if let Some(model) = &request.model {
        args.extend(["--model".to_owned(), model.clone()]);
    }
    if request.autonomous {
        args.extend(["--approval".to_owned(), "never".to_owned()]);
    }
    args.extend(request.args.iter().cloned());
    LaunchPlan {
        program: APP_SERVER_FEEDER.to_owned(),
        args,
        env: request.env.clone(),
        thread: request.resume.as_ref().map(ToString::to_string),
    }
}

impl SessionLogs for Codex {
    fn home(&self, environment: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        environment("CODEX_HOME").or_else(|| environment("HOME").map(|home| format!("{home}/.codex")))
    }

    fn session_log(&self, version: &str) -> Option<&'static dyn SessionLog> {
        match version {
            "0.179.0" => Some(&Rollouts),
            // Shim `codex-0-174-session-log`: retires when no host runs a 0.174.0 image.
            "0.174.0" => Some(&Rollouts),
            _ => None,
        }
    }

    fn latest(&self) -> &'static dyn SessionLog {
        &Rollouts
    }

    /// A prompt typed behind a turn is in no line until Codex takes it up.
    fn records_taken_up(&self) -> bool {
        true
    }
}

/// Codex 0.179.0, recorded in `tests/fixtures/codex-0.179.0.json`, and 0.174.0 before it, recorded
/// in `tests/fixtures/codex-0.174.0.json`, which wrote the same layout. A thread's rollout is created
/// at its first write, `session_meta` first, under the local date. A fork and a revert write a
/// new rollout whose `session_meta.history_base` names the rollout holding its earlier history;
/// that one is never written again. The SQLite databases beside the rollouts are rebuilt from
/// them when missing, so a resume needs only rollouts, under their own names.
///
/// Archiving, compression and the legacy-history migration move or rewrite a rollout. Crews do
/// not archive, and the other two are off unless a feature enables them, so none is declared.
struct Rollouts;

const ROLLOUT: &str = "rollout-????-??-??T??-??-??-";

impl SessionLog for Rollouts {
    fn files(&self) -> &'static [LogFilePattern] {
        &[
            LogFilePattern { role: LogRole::Transcript, pattern: "sessions/????/??/??/rollout-????-??-??T??-??-??-{thread}.jsonl" },
            LogFilePattern { role: LogRole::Transcript, pattern: "sessions/????/??/??/rollout-????-??-??T??-??-??-{thread}_*.jsonl" },
        ]
    }

    fn traits(&self) -> FormatTraits {
        FormatTraits { resume_appends: true, fork: Fork::References, compaction_appends: true, replacements: vec![Replacement::NewFile] }
    }

    fn conversation(&self) -> Option<&'static dyn Conversation> {
        Some(&conversation::Rollout)
    }

    /// A turn is a finished message, as [`message`] reads it.
    fn turns(&self, transcript: &[u8]) -> Vec<Turn> {
        let mut turns = Vec::new();
        for line in transcript.split(|byte| *byte == b'\n') {
            let Ok(line) = serde_json::from_slice::<serde_json::Value>(line) else { continue };
            let Some((speaker, text)) = message(&line) else { continue };
            push_turn(&mut turns, speaker, &text, line["timestamp"].as_str());
        }
        turns
    }

    /// A prompt is a user's message, written as Codex takes it up: at once by an idle agent, between
    /// two steps of a turn under way, or after an interrupt, which makes one prompt of all that waited.
    /// Its text is what the prompt's `UserPromptSubmit` hook is given.
    fn prompt(&self, line: &[u8]) -> Option<PromptRecord> {
        let line = serde_json::from_slice(line).ok()?;
        let (_, text) = message(&line).filter(|(speaker, _)| *speaker == Speaker::User)?;
        let at = line["timestamp"].as_str().and_then(|at| at.parse().ok());
        Some(PromptRecord { fate: PromptFate::TakenUp { queued: false }, text: Some(text), at, id: None })
    }

    fn turn_under_way(&self, line: &[u8]) -> Option<(bool, Option<DateTime<Utc>>)> {
        let line: serde_json::Value = serde_json::from_slice(line).ok()?;
        let under_way = match line["payload"]["type"].as_str().filter(|_| line["type"] == "event_msg")? {
            "task_started" => true,
            "task_complete" | "turn_aborted" => false,
            _ => return None,
        };
        Some((under_way, line["timestamp"].as_str().and_then(|at| at.parse().ok())))
    }

    fn restore_set(&self, thread: &ThreadId, home: &dyn HomeFiles) -> BTreeSet<String> {
        let paths = home.paths();
        let mut restore = BTreeSet::new();
        let mut pending: Vec<String> = log_set(self.files(), thread, &paths).into_iter().map(|(path, _)| path).collect();
        while let Some(path) = pending.pop() {
            if !restore.insert(path.clone()) {
                continue;
            }
            let Some((base, _)) = home.first_line(&path).as_deref().and_then(history_base) else { continue };
            pending.extend(paths.iter().filter(|candidate| rollout_id(candidate) == Some(base.as_str())).cloned());
        }
        restore
    }

    fn missing_history(&self, thread: &ThreadId, home: &dyn HomeFiles) -> BTreeSet<String> {
        let restore = self.restore_set(thread, home);
        let bases = restore.iter().filter_map(|path| home.first_line(path).as_deref().and_then(history_base));
        let held =
            |base: &str, end: u64| restore.iter().any(|path| rollout_id(path) == Some(base) && home.len(path).is_none_or(|len| len >= end));
        bases.filter(|(base, end)| !held(base, *end)).map(|(base, _)| base).collect()
    }

    /// Memories are off until `[features] memories` is set. They are under `memories/`, or
    /// `memories_v2/` in a home first given them by a newer version
    /// (https://developers.openai.com/codex/memories). Codex rebuilds the Git baseline and the
    /// diff it consolidates from, so neither is memory.
    fn memory(&self) -> &'static [MemoryTree] {
        const EXCEPT: &[&str] = &[".git", "phase2_workspace_diff.md"];
        &[MemoryTree { root: "memories", except: EXCEPT }, MemoryTree { root: "memories_v2", except: EXCEPT }]
    }
}

/// The finished message an `event_msg` line has, the user's or the agent's: an `item_completed`, or in
/// a thread kept in the older form a `user_message` or `agent_message`. The `response_item` lines
/// repeat them beside the context Codex adds itself, so they are not read.
fn message(line: &serde_json::Value) -> Option<(Speaker, String)> {
    if line["type"] != "event_msg" {
        return None;
    }
    let payload = &line["payload"];
    let (kind, separator, text) = match payload["type"].as_str() {
        Some("item_completed") => (&payload["item"]["type"], "\n", &payload["item"]["content"]),
        _ => (&payload["type"], "", &payload["message"]),
    };
    let (speaker, separator) = match kind.as_str()? {
        "UserMessage" | "user_message" => (Speaker::User, separator),
        "AgentMessage" | "agent_message" => (Speaker::Assistant, ""),
        _ => return None,
    };
    let parts = text.as_array().into_iter().flatten().filter_map(|part| part["text"].as_str());
    Some((speaker, text.as_str().map_or_else(|| parts.collect::<Vec<_>>().join(separator), str::to_owned)))
}

/// The rollout a `session_meta` line names as holding the thread's earlier history. Codex calls
/// it `thread_id`, but it is a rollout id: a reverted thread's rollout carries one of its own.
/// With it, how many of that rollout's bytes are the thread's history.
fn history_base(first_line: &[u8]) -> Option<(String, u64)> {
    let line: serde_json::Value = serde_json::from_slice(first_line).ok()?;
    if line["type"] != "session_meta" {
        return None;
    }
    let base = &line["payload"]["history_base"];
    Some((base["thread_id"].as_str()?.to_owned(), base["end_byte_offset"].as_u64().unwrap_or(0)))
}

/// The id a rollout's file name carries: its thread's, or after a revert the one after `_`.
fn rollout_id(path: &str) -> Option<&str> {
    let name = path.strip_prefix("sessions/")?.rsplit('/').next()?;
    let id = name.strip_suffix(".jsonl")?.get(ROLLOUT.len()..)?;
    name.starts_with("rollout-").then(|| id.rsplit('_').next()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    const THREAD: &str = "01a23340-4f9e-73f3-a89f-a01dd7db0b80";

    fn request(resume: Option<&str>) -> LaunchRequest {
        LaunchRequest {
            cwd: "/workspace".into(),
            autonomous: true,
            resume: resume.map(|thread| ThreadId::new(thread).expect("a thread id")),
            ..LaunchRequest::default()
        }
    }

    fn tui_request(resume: Option<&str>) -> LaunchRequest {
        LaunchRequest {
            model: Some("gpt-5".into()),
            args: vec!["-c".into(), "notify=[]".into()],
            prompt: Some("Read your brief.".into()),
            ..request(resume)
        }
    }

    const TUI_OPTIONS: [&str; 10] = [
        "--dangerously-bypass-approvals-and-sandbox",
        "--no-daemon",
        "-c",
        "allow_login_shell=false",
        "-c",
        "features.shell_snapshot=false",
        "--model",
        "gpt-5",
        "-c",
        "notify=[]",
    ];

    // A rollout's turns are its user and agent messages, in order, each agent message joined to
    // the one before it; the response items repeating them, reasoning and tool calls are none.
    #[test]
    fn a_rollouts_turns_are_its_user_and_agent_messages() {
        let rollout = concat!(
            r#"{"timestamp":"2026-12-21T02:00:00.000Z","type":"session_meta","payload":{"id":"t"}}"#,
            "\n",
            r#"{"timestamp":"2026-12-21T02:00:01.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Which branch?"}]}}"#,
            "\n",
            r#"{"timestamp":"2026-12-21T02:00:01.000Z","type":"event_msg","payload":{"type":"user_message","message":"Which branch?","images":[]}}"#,
            "\n",
            r#"{"timestamp":"2026-12-21T02:00:02.000Z","type":"event_msg","payload":{"type":"agent_reasoning","text":"hm"}}"#,
            "\n",
            r#"{"timestamp":"2026-12-21T02:00:03.000Z","type":"event_msg","payload":{"type":"agent_message","message":"Looking."}}"#,
            "\n",
            r#"{"timestamp":"2026-12-21T02:00:04.000Z","type":"response_item","payload":{"type":"function_call","name":"shell","arguments":"{}"}}"#,
            "\n",
            r#"{"timestamp":"2026-12-21T02:00:05.000Z","type":"event_msg","payload":{"type":"agent_message","message":"It is main."}}"#,
            "\n",
        );
        let turns = Rollouts.turns(rollout.as_bytes());
        let read: Vec<(Speaker, &str, Option<&str>)> =
            turns.iter().map(|turn| (turn.speaker, turn.text.as_str(), turn.at.as_deref())).collect();
        assert_eq!(
            read,
            [
                (Speaker::User, "Which branch?", Some("2026-12-21T02:00:01.000Z")),
                (Speaker::Assistant, "Looking.\n\nIt is main.", Some("2026-12-21T02:00:03.000Z")),
            ]
        );
    }

    #[test]
    fn a_new_tui_thread_is_codexs_to_pick() {
        let plan = Codex.launch(&ShapeId::new(TUI_SHAPE), &tui_request(None)).expect("the TUI launches");
        assert_eq!(plan.program, PROGRAM);
        assert_eq!(plan.args, [&TUI_OPTIONS[..], &["Read your brief."]].concat());
        assert_eq!(plan.thread, None);
    }

    #[test]
    fn a_resumed_tui_continues_its_thread() {
        let plan = Codex.launch(&ShapeId::new(TUI_SHAPE), &tui_request(Some(THREAD))).expect("the TUI resumes");
        assert_eq!(plan.args, [&TUI_OPTIONS[..], &["resume", THREAD, "Read your brief."]].concat());
        assert_eq!(plan.thread.as_deref(), Some(THREAD));
    }

    #[test]
    fn the_app_server_feeder_spawns_its_own_app_server_for_a_new_thread() {
        let plan = Codex.launch(&ShapeId::new(APP_SERVER_SHAPE), &request(None)).expect("app-server launches");
        assert_eq!(plan.program, APP_SERVER_FEEDER);
        assert_eq!(plan.args, ["--spawn", "--new", "--cwd", "/workspace", "--approval", "never"]);
    }

    #[test]
    fn the_app_server_feeder_resumes_a_thread_by_its_id() {
        let plan = Codex.launch(&ShapeId::new(APP_SERVER_SHAPE), &request(Some(THREAD))).expect("app-server resumes");
        assert_eq!(plan.program, APP_SERVER_FEEDER);
        assert_eq!(plan.args, ["--spawn", "--thread", THREAD, "--cwd", "/workspace", "--approval", "never"]);
        assert_eq!(plan.thread.as_deref(), Some(THREAD));
    }
}
