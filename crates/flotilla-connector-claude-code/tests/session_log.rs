//! Claude Code's session log against a recorded run of the real harness. `REPLAY=record` drives
//! `claude` (or `$CLAUDE`) at the version the stdlib layer pins with `CLAUDE_CODE_OAUTH_TOKEN` and
//! rewrites that version's fixture; otherwise the fixtures are read, the pinned version's and any
//! earlier one's still declared.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
};

use flotilla_agent_connector::{SessionLog, SessionLogs, ThreadId};
use flotilla_connector_claude_code::{ClaudeCode, HARNESS};
use flotilla_session_log_testkit::{
    check_compaction, check_early_identity, check_fork, check_replacements, check_restores, check_resume, check_sidecars,
    check_whole_lines, fixtures, pinned_version, restore_into, Fixture, LiveHome, Recorder, Restore, StepKind,
};

fn log(version: &str) -> &'static dyn SessionLog {
    ClaudeCode.session_log(version).expect("every recorded version is declared")
}

/// The pinned version's fixture and each earlier version's still kept.
fn recorded() -> &'static [Fixture] {
    static FIXTURES: OnceLock<Vec<Fixture>> = OnceLock::new();
    FIXTURES.get_or_init(|| fixtures(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"), HARNESS, record))
}

#[test]
fn a_thread_is_identified_from_its_transcript_path() {
    for fixture in recorded() {
        check_early_identity(fixture, log(&fixture.version));
    }
}

#[test]
fn resuming_a_thread_appends_to_its_transcript() {
    for fixture in recorded() {
        check_resume(fixture, log(&fixture.version));
    }
}

#[test]
fn compaction_appends_to_the_transcript() {
    for fixture in recorded() {
        check_compaction(fixture, log(&fixture.version));
    }
}

#[test]
fn a_fork_copies_its_parents_history_into_a_transcript_of_its_own() {
    for fixture in recorded() {
        check_fork(fixture, log(&fixture.version));
    }
}

#[test]
fn a_transcript_is_never_replaced() {
    for fixture in recorded() {
        check_replacements(fixture, log(&fixture.version));
    }
}

#[test]
fn a_subagents_files_are_sidecars_of_its_thread() {
    for fixture in recorded() {
        check_sidecars(fixture, log(&fixture.version));
    }
}

#[test]
fn log_files_end_in_whole_lines() {
    for fixture in recorded() {
        check_whole_lines(fixture, log(&fixture.version));
    }
}

#[test]
fn a_thread_resumes_from_its_restore_set_alone() {
    for fixture in recorded() {
        check_restores(fixture, log(&fixture.version));
    }
}

#[test]
fn only_a_recorded_version_has_a_session_log() {
    assert!(ClaudeCode.session_log("2.1.286").is_none());
}

struct Claude {
    program: String,
    home: PathBuf,
    cwd: PathBuf,
}

impl Claude {
    /// Runs one prompt and returns the session it ran in and its result.
    fn prompt(&self, home: &Path, args: &[&str], prompt: &str) -> (String, String) {
        let token = std::env::var("CLAUDE_CODE_OAUTH_TOKEN").expect("recording needs CLAUDE_CODE_OAUTH_TOKEN");
        let output = Command::new(&self.program)
            .args(["-p", "--model", "haiku", "--output-format", "json"])
            .args(args)
            .arg(prompt)
            .current_dir(&self.cwd)
            .env_clear()
            .env("HOME", home)
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("CLAUDE_CONFIG_DIR", home)
            .env("CLAUDE_CODE_OAUTH_TOKEN", token)
            .env("DISABLE_AUTOUPDATER", "1")
            .stdin(Stdio::null())
            .output()
            .expect("run claude");
        assert!(output.status.success(), "claude failed: {}", String::from_utf8_lossy(&output.stderr));
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("claude's json result");
        let field = |name: &str| result[name].as_str().unwrap_or_else(|| panic!("claude's result has no {name}: {result}")).to_owned();
        (field("session_id"), field("result"))
    }

    fn version(&self) -> String {
        let output = Command::new(&self.program).arg("--version").output().expect("run claude --version");
        String::from_utf8_lossy(&output.stdout).split_whitespace().next().unwrap_or_default().to_owned()
    }
}

fn fresh(dir: &Path) -> PathBuf {
    let _ = fs::remove_dir_all(dir);
    fs::create_dir_all(dir).expect("create a fresh directory");
    dir.to_owned()
}

// A fixed working directory keeps the project directory's name, which Claude derives from it,
// the same in every recording.
fn record() -> Fixture {
    let pinned = pinned_version(HARNESS);
    let root = Path::new("/tmp/flotilla-session-log-claude-code");
    let claude = Claude {
        program: std::env::var("CLAUDE").unwrap_or_else(|_| "claude".into()),
        home: fresh(&root.join("home")),
        cwd: fresh(&root.join("work")),
    };
    assert_eq!(claude.version(), pinned, "record against the pinned version");
    let mut recorder = Recorder::new(&claude.home);

    let (thread, _) = claude.prompt(&claude.home, &[], "Remember the word heron. Reply with just OK.");
    recorder.step(StepKind::Start, &thread, None);
    claude.prompt(&claude.home, &["--resume", &thread], "Reply with just OK again.");
    recorder.step(StepKind::Resume, &thread, None);
    claude.prompt(
        &claude.home,
        &["--resume", &thread, "--allowedTools=Agent"],
        "Use the Agent tool to run a general-purpose subagent whose whole task is to reply PONG. Then reply with its answer.",
    );
    recorder.step(StepKind::Subagent, &thread, None);
    let (fork, _) = claude.prompt(&claude.home, &["--resume", &thread, "--fork-session"], "Reply with just FORKED.");
    recorder.step(StepKind::Fork, &fork, Some(&thread));
    claude.prompt(&claude.home, &["--resume", &thread], "/compact");
    recorder.step(StepKind::Compact, &thread, None);

    let restores = [fork, thread]
        .into_iter()
        .map(|resumed| {
            let files: BTreeSet<String> = log(&pinned).restore_set(&ThreadId::new(&resumed).expect("a thread id"), &LiveHome(&claude.home));
            let home = fresh(&root.join("restored"));
            restore_into(&claude.home, &home, &files);
            let (_, answer) = claude.prompt(
                &home,
                &["--resume", &resumed],
                "Which word did I ask you to remember at the start? Reply with that word alone.",
            );
            Restore { thread: resumed, files, recalled: answer.to_lowercase().contains("heron") }
        })
        .collect();
    recorder.finish(HARNESS, &pinned, restores)
}
