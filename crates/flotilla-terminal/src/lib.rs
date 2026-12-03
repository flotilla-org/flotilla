pub mod cleat;
pub mod drafts;
pub mod environment;
pub mod generation;
pub mod passthrough;

use async_trait::async_trait;
use flotilla_protocol::{arg::Arg, commands::AttachMode, result_set::CleatEndpoint, TerminalStatus};

use flotilla_paths::path_context::ExecutionEnvironmentPath;

/// A key/value tag cleat records on a session, for example its convoy and vessel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalSessionTag {
    pub key: String,
    pub value: String,
}

impl TerminalSessionTag {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self { key: key.into(), value: value.into() }
    }
}

/// Environment variables to inject into the terminal session.
pub type TerminalEnvVars = Vec<(String, String)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSize {
    pub columns: u16,
    pub rows: u16,
}

impl TerminalSize {
    pub const fn new(columns: u16, rows: u16) -> Self {
        Self { columns, rows }
    }
}

impl std::fmt::Display for TerminalSize {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}x{}", self.columns, self.rows)
    }
}

/// Raw session data returned by a terminal pool CLI adapter.
/// Session names are opaque; durable TerminalSession resources own identity.
#[derive(Debug, Clone, bon::Builder)]
pub struct TerminalSession {
    pub session_name: String,
    pub status: TerminalStatus,
    pub command: Option<String>,
    pub working_directory: Option<ExecutionEnvironmentPath>,
    pub screen_activity: Option<ScreenActivity>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalSessionLiveness {
    Running,
    Stopped,
    Absent,
    Lost(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenActivity {
    Active,
    Stable,
}

/// The atomic submission result. Refusals prove no input was written; only
/// a known-unsent refusal may be rechecked without restarting the child activation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalSubmission {
    /// Written and submitted. `keyed`: the pool recorded the submission's key, so a repeat of
    /// it writes nothing; an unkeyed submission may be duplicated by a later retype.
    Submitted { keyed: bool },
    /// The pool had already accepted this key, at `at_unix_ms` as it reports it, and wrote
    /// nothing.
    AlreadySubmitted { at_unix_ms: u64 },
    /// A temporary controller refusal; keep the batch queued without a receipt.
    Refused(String),
}

/// Pure CLI adapter for terminal session management.
/// Session names are opaque provider strings; durable TerminalSessions own identity.
#[async_trait]
pub trait TerminalPool: Send + Sync {
    /// Retain a lost recording after its replacement session has launched.
    async fn retain_recovered_recording(&self, _session_id: &str) -> Result<(), String> {
        Ok(())
    }
    /// Physical Cleat daemon hosting this session, when the pool can resolve it.
    async fn cleat_endpoint(&self, _session_id: &str) -> Result<Option<CleatEndpoint>, String> {
        Ok(None)
    }

    fn tracks_session_liveness(&self) -> bool {
        false
    }

    async fn session_liveness(&self, session_id: &str) -> Result<TerminalSessionLiveness, String> {
        if !self.tracks_session_liveness() {
            return Ok(TerminalSessionLiveness::Running);
        }
        Ok(if self.list_sessions().await?.iter().any(|session| session.session_name == session_id) {
            TerminalSessionLiveness::Running
        } else {
            TerminalSessionLiveness::Stopped
        })
    }

    /// Install the harness recognizer on an existing crew session.
    async fn ensure_recognizer(&self, _session: &str, _harness: &str) -> Result<(), String> {
        Ok(())
    }

    /// Read a recognizer draft only after two minutes without controller input.
    async fn abandoned_draft(&self, _session: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    /// Clear exactly the observed draft, atomically guarded against intervening input.
    async fn clear_draft(&self, _session: &str, _draft: &str) -> Result<bool, String> {
        Ok(false)
    }

    async fn list_sessions(&self) -> Result<Vec<TerminalSession>, String>;
    async fn ensure_session(
        &self,
        session_name: &str,
        command: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
        tags: &[TerminalSessionTag],
    ) -> Result<(), String>;

    /// Ensure a session with an explicit initial terminal size when supported.
    /// Pools without launch-time sizing retain their normal behavior.
    async fn ensure_session_with_size(
        &self,
        session_name: &str,
        command: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
        tags: &[TerminalSessionTag],
        _initial_size: Option<TerminalSize>,
    ) -> Result<(), String> {
        self.ensure_session(session_name, command, cwd, env_vars, tags).await
    }

    /// Ensure a session that runs `script` in `sh -c` with exactly the given
    /// environment: no login shell, so no profile rebuilds it (#4173). Pools
    /// that cannot launch without a shell run it as an ordinary command.
    async fn ensure_declared_session(
        &self,
        session_name: &str,
        script: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
        tags: &[TerminalSessionTag],
        initial_size: Option<TerminalSize>,
    ) -> Result<(), String> {
        self.ensure_session_with_size(session_name, script, cwd, env_vars, tags, initial_size).await
    }

    /// Returns a structured `Arg` tree representing the attach command.
    /// Callers that need a flat string can use `flatten(&args, 0)`.
    fn attach_args(
        &self,
        session_name: &str,
        command: Option<&str>,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
    ) -> Result<Vec<Arg>, String>;

    /// Verify that the resolved pool supports the requested seat semantics.
    async fn preflight_attach(&self, mode: AttachMode) -> Result<(), String> {
        match mode {
            AttachMode::Shared => Ok(()),
            AttachMode::Watch | AttachMode::Strict | AttachMode::Take => {
                Err("terminal pool supports only a plain attach: no watch or controller-seat options".to_string())
            }
        }
    }

    /// Returns attach arguments for the requested controller-seat behavior.
    fn attach_args_for_mode(
        &self,
        session_name: &str,
        command: Option<&str>,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
        mode: AttachMode,
    ) -> Result<Vec<Arg>, String> {
        match mode {
            AttachMode::Shared => self.attach_args(session_name, command, cwd, env_vars),
            AttachMode::Watch | AttachMode::Strict | AttachMode::Take => {
                Err("terminal pool supports only a plain attach: no watch or controller-seat options".to_string())
            }
        }
    }

    /// Returns the attach command as a flat shell string.
    /// Default implementation calls `attach_args()` + `flatten()`.
    async fn attach_command(
        &self,
        session_name: &str,
        command: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
    ) -> Result<String, String> {
        let args = self.attach_args(session_name, Some(command), cwd, env_vars)?;
        Ok(flotilla_protocol::arg::flatten(&args, 0))
    }

    async fn kill_session(&self, session_name: &str) -> Result<(), String>;

    /// Capture the currently rendered terminal screen when the pool has a
    /// functional VT engine. This is level-triggered observation for prompts
    /// that do not emit a harness hook event.
    async fn capture_screen(&self, _session_name: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    /// Deliver and submit machinery text to a running agent session. This
    /// operation must use the pool's reliable TUI-composer submission path.
    async fn deliver(&self, _session_name: &str, _text: &str) -> Result<(), String> {
        Err("terminal pool does not support delivery".to_string())
    }

    /// Submit with any pool-owned atomic input guards, keyed by `key`: a pool that records keys
    /// writes nothing for a key it already accepted in this session and says when it did.
    /// Transport errors remain ambiguous; only an explicit refusal establishes that no text was
    /// written. A pool that cannot record keys submits unkeyed, which a retype may duplicate.
    async fn guarded_deliver(&self, session_name: &str, text: &str, _key: &str) -> Result<TerminalSubmission, String> {
        self.deliver(session_name, text).await?;
        Ok(TerminalSubmission::Submitted { keyed: false })
    }

    /// One explicitly authorized operator attempt, bypassing the controller fence.
    /// Callers persist authorization and intent first; an error may have written input.
    async fn operator_deliver(&self, _session_name: &str, _text: &str) -> Result<(), String> {
        Err("terminal pool does not support operator-authorized delivery".into())
    }

    /// Type text into the composer without submitting it, refused while the
    /// controller is active. Restores a draft cleared for a machinery turn.
    async fn type_without_submit(&self, _session_name: &str, _text: &str) -> Result<(), String> {
        Err("terminal pool does not support input without submit".into())
    }
}

pub mod factories;
pub mod scan_cache;

#[cfg(test)]
mod test_support;
