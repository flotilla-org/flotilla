//! The Codex connector: a session in its TUI (the default), or a thread of its app-server fed to
//! Fearnought (`app-server`), the feeder starting the app-server itself.

use std::collections::BTreeSet;

use flotilla_agent_connector::{
    log_set, Fork, FormatTraits, HomeFiles, LaunchPlan, LaunchRequest, Launcher, LogFilePattern, LogRole, Replacement, SessionLog,
    SessionLogs, SessionShape, ShapeId, ThreadId, TUI_SHAPE,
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
        Ok(feeder(vec!["--new".to_owned()], request, None))
    }
}

fn feeder(start: Vec<String>, request: &LaunchRequest, thread: Option<&ThreadId>) -> LaunchPlan {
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
    LaunchPlan { program: APP_SERVER_FEEDER.to_owned(), args, env: request.env.clone(), thread: thread.map(ToString::to_string) }
}

impl SessionLogs for Codex {
    fn home(&self, environment: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        environment("CODEX_HOME").or_else(|| environment("HOME").map(|home| format!("{home}/.codex")))
    }

    fn session_log(&self, version: &str) -> Option<&'static dyn SessionLog> {
        match version {
            "0.174.0" => Some(&Rollouts),
            // Shim `codex-0-160-session-log`: retires when no host runs a 0.160.0 image.
            "0.160.0" => Some(&Rollouts),
            _ => None,
        }
    }
}

/// Codex 0.174.0, recorded in `tests/fixtures/codex-0.174.0.json`, and 0.160.0 before it, recorded
/// in `tests/fixtures/codex-0.160.0.json`, which wrote the same layout. A thread's rollout is created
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

    fn restore_set(&self, thread: &ThreadId, home: &dyn HomeFiles) -> BTreeSet<String> {
        let paths = home.paths();
        let mut restore = BTreeSet::new();
        let mut pending: Vec<String> = log_set(self.files(), thread, &paths).into_iter().map(|(path, _)| path).collect();
        while let Some(path) = pending.pop() {
            if !restore.insert(path.clone()) {
                continue;
            }
            let Some(base) = home.first_line(&path).as_deref().and_then(history_base) else { continue };
            pending.extend(paths.iter().filter(|candidate| rollout_id(candidate) == Some(base.as_str())).cloned());
        }
        restore
    }

    fn resume(&self, shape: &ShapeId, thread: &ThreadId, request: &LaunchRequest) -> Result<LaunchPlan, String> {
        if shape.as_str() != APP_SERVER_SHAPE {
            return Err(format!("{HARNESS} resumes only its {APP_SERVER_SHAPE} shape here; `{shape}` is launched by its terminal adapter"));
        }
        Ok(feeder(vec!["--thread".to_owned(), thread.to_string()], request, Some(thread)))
    }
}

/// The rollout a `session_meta` line names as holding the thread's earlier history. Codex calls
/// it `thread_id`, but it is a rollout id: a reverted thread's rollout carries one of its own.
fn history_base(first_line: &[u8]) -> Option<String> {
    let line: serde_json::Value = serde_json::from_slice(first_line).ok()?;
    if line["type"] != "session_meta" {
        return None;
    }
    line["payload"]["history_base"]["thread_id"].as_str().map(str::to_owned)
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

    #[test]
    fn the_app_server_feeder_spawns_its_own_app_server_for_a_new_thread() {
        let request = LaunchRequest { cwd: "/workspace".into(), autonomous: true, ..LaunchRequest::default() };
        let plan = Codex.launch(&ShapeId::new(APP_SERVER_SHAPE), &request).expect("app-server launches");
        assert_eq!(plan.program, APP_SERVER_FEEDER);
        assert_eq!(plan.args, ["--spawn", "--new", "--cwd", "/workspace", "--approval", "never"]);
        assert!(Codex.launch(&ShapeId::new(TUI_SHAPE), &request).is_err());
    }

    #[test]
    fn the_app_server_feeder_resumes_a_thread_by_its_id() {
        let log = Codex.session_log(&flotilla_session_log_testkit::pinned_version(HARNESS)).expect("the pinned version is declared");
        let thread = ThreadId::new("01a23340-4f9e-73f3-a89f-a01dd7db0b80").expect("a thread id");
        let request = LaunchRequest { cwd: "/workspace".into(), autonomous: true, ..LaunchRequest::default() };
        let plan = log.resume(&ShapeId::new(APP_SERVER_SHAPE), &thread, &request).expect("app-server resumes");
        assert_eq!(plan.program, APP_SERVER_FEEDER);
        assert_eq!(
            plan.args,
            ["--spawn", "--thread", "01a23340-4f9e-73f3-a89f-a01dd7db0b80", "--cwd", "/workspace", "--approval", "never"]
        );
        assert_eq!(plan.thread.as_deref(), Some(thread.as_str()));
        assert!(log.resume(&ShapeId::new(TUI_SHAPE), &thread, &request).is_err());
    }
}
