pub mod cleat;
pub mod drafts;
pub mod environment;
pub mod feed;
pub mod generation;

use std::{collections::BTreeMap, time::Duration};

use async_trait::async_trait;
use flotilla_protocol::{result_set::CleatEndpoint, TerminalStatus};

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
    pub working_directory: Option<ExecutionEnvironmentPath>,
    /// Whether the pool keeps drafts of this session to be typed back ([`TerminalPool::restore_drafts`]).
    #[builder(default)]
    pub draft_set_aside: bool,
}

/// What clearing a draft from a composer did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftClear {
    /// Cleared, and kept by the pool in the same step until [`TerminalPool::restore_drafts`] types it back.
    SetAside,
    /// Cleared by a pool that cannot keep it: only the caller has it now.
    Cleared,
    /// The composer had changed, and nothing was written.
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalSessionLiveness {
    Running,
    Stopped,
    Absent,
    Lost(String),
}

/// One listing of a pool: its sessions, and what became of those that no longer run.
#[derive(Debug, Clone)]
pub struct SessionListing {
    pub sessions: Vec<TerminalSession>,
    /// The sessions listed as ended, by name.
    pub ended: BTreeMap<String, TerminalSessionLiveness>,
    /// What a session it does not name is.
    pub unlisted: TerminalSessionLiveness,
}

impl SessionListing {
    pub fn session(&self, name: &str) -> Option<&TerminalSession> {
        self.sessions.iter().find(|session| session.session_name == name)
    }

    pub fn liveness(&self, name: &str) -> TerminalSessionLiveness {
        match self.session(name) {
            Some(_) => TerminalSessionLiveness::Running,
            None => self.ended.get(name).unwrap_or(&self.unlisted).clone(),
        }
    }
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

    /// What became of a session, by a listing made for the question.
    async fn session_liveness(&self, session_id: &str) -> Result<TerminalSessionLiveness, String> {
        Ok(self.listing().await?.liveness(session_id))
    }

    /// The pool's sessions with what became of those that ended, in one listing, which a wrapper
    /// asks for each time and never holds.
    async fn listing(&self) -> Result<SessionListing, String> {
        let unlisted = if self.tracks_session_liveness() { TerminalSessionLiveness::Stopped } else { TerminalSessionLiveness::Running };
        Ok(SessionListing { sessions: self.list_sessions().await?, ended: BTreeMap::new(), unlisted })
    }

    /// What the pool sees of its sessions, told as it changes, through the local socket `find` finds
    /// its daemon at; none for a pool that cannot tell.
    async fn follow(&self, _find: feed::FindSocket) -> Option<feed::SessionFeed> {
        None
    }

    /// Install the harness recognizer on an existing crew session.
    async fn set_recognizer(&self, _session: &str, _harness: &str) -> Result<(), String> {
        Ok(())
    }

    /// Read a recognizer draft only after two minutes without controller input.
    async fn abandoned_draft(&self, _session: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    /// Clear exactly the observed draft, atomically guarded against intervening input.
    async fn clear_draft(&self, _session: &str, _draft: &str) -> Result<DraftClear, String> {
        Ok(DraftClear::Changed)
    }

    /// Type the drafts the pool set aside for a session back into its composer without submitting
    /// them, once it reads empty within `settle`. Nothing is written while it holds other text or
    /// someone is typing: they stay set aside, and the error says why.
    async fn restore_drafts(&self, _session: &str, _settle: Duration) -> Result<(), String> {
        Ok(())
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

    /// When the pool first accepted `key` in this session, in Unix milliseconds, if it did: asked without writing anything. A pool that
    /// records no keys accepted none.
    async fn accepted(&self, _session_name: &str, _key: &str) -> Result<Option<u64>, String> {
        Ok(None)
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
