use crate::{
    feed::{FindSocket, SessionFeed},
    DraftClear, SessionListing, TerminalEnvVars, TerminalPool, TerminalSession, TerminalSize, TerminalSubmission,
};
use async_trait::async_trait;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::result_set::CleatEndpoint;
use flotilla_provider_runtime::scan_cache::SharedScan;
use std::{sync::Arc, time::Duration};

/// Shares discovery scans while mutations invalidate the cached session list.
pub struct SharedTerminalPool {
    inner: Arc<dyn TerminalPool>,
    sessions: SharedScan<Vec<TerminalSession>>,
}

impl SharedTerminalPool {
    pub fn new(inner: Arc<dyn TerminalPool>, ttl: Duration) -> Self {
        Self { inner, sessions: SharedScan::new(ttl) }
    }
}

#[async_trait]
impl TerminalPool for SharedTerminalPool {
    fn tracks_session_liveness(&self) -> bool {
        self.inner.tracks_session_liveness()
    }

    async fn list_sessions(&self) -> Result<Vec<TerminalSession>, String> {
        self.sessions.get_or_scan(|| self.inner.list_sessions()).await
    }

    // The terminal check and attach need the sessions as they are now, not the shared snapshot.
    async fn listing(&self) -> Result<SessionListing, String> {
        self.inner.listing().await
    }

    async fn ensure_session(
        &self,
        session_name: &str,
        command: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
        tags: &[crate::TerminalSessionTag],
    ) -> Result<(), String> {
        let result = self.inner.ensure_session(session_name, command, cwd, env_vars, tags).await;
        if result.is_ok() {
            self.sessions.invalidate();
        }
        result
    }

    async fn ensure_session_with_size(
        &self,
        session_name: &str,
        command: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
        tags: &[crate::TerminalSessionTag],
        initial_size: Option<TerminalSize>,
    ) -> Result<(), String> {
        let result = self.inner.ensure_session_with_size(session_name, command, cwd, env_vars, tags, initial_size).await;
        if result.is_ok() {
            self.sessions.invalidate();
        }
        result
    }

    async fn ensure_declared_session(
        &self,
        session_name: &str,
        script: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
        tags: &[crate::TerminalSessionTag],
        initial_size: Option<TerminalSize>,
    ) -> Result<(), String> {
        let result = self.inner.ensure_declared_session(session_name, script, cwd, env_vars, tags, initial_size).await;
        if result.is_ok() {
            self.sessions.invalidate();
        }
        result
    }

    async fn kill_session(&self, session_name: &str) -> Result<(), String> {
        let result = self.inner.kill_session(session_name).await;
        if result.is_ok() {
            self.sessions.invalidate();
        }
        result
    }

    async fn retain_recovered_recording(&self, session_id: &str) -> Result<(), String> {
        self.inner.retain_recovered_recording(session_id).await
    }

    async fn cleat_endpoint(&self, session_id: &str) -> Result<Option<CleatEndpoint>, String> {
        self.inner.cleat_endpoint(session_id).await
    }

    async fn follow(&self, find: FindSocket) -> Option<SessionFeed> {
        self.inner.follow(find).await
    }

    async fn set_recognizer(&self, session: &str, harness: &str) -> Result<(), String> {
        self.inner.set_recognizer(session, harness).await
    }

    async fn abandoned_draft(&self, session: &str) -> Result<Option<String>, String> {
        self.inner.abandoned_draft(session).await
    }

    async fn clear_draft(&self, session: &str, draft: &str) -> Result<DraftClear, String> {
        self.inner.clear_draft(session, draft).await
    }

    async fn restore_drafts(&self, session: &str, settle: Duration) -> Result<(), String> {
        self.inner.restore_drafts(session, settle).await
    }

    async fn capture_screen(&self, session_name: &str) -> Result<Option<String>, String> {
        self.inner.capture_screen(session_name).await
    }

    async fn deliver(&self, session_name: &str, text: &str) -> Result<(), String> {
        self.inner.deliver(session_name, text).await
    }

    async fn guarded_deliver(&self, session_name: &str, text: &str, key: &str) -> Result<TerminalSubmission, String> {
        self.inner.guarded_deliver(session_name, text, key).await
    }

    async fn accepted(&self, session_name: &str, key: &str) -> Result<Option<u64>, String> {
        self.inner.accepted(session_name, key).await
    }

    async fn operator_deliver(&self, session_name: &str, text: &str) -> Result<(), String> {
        self.inner.operator_deliver(session_name, text).await
    }

    async fn type_without_submit(&self, session_name: &str, text: &str) -> Result<(), String> {
        self.inner.type_without_submit(session_name, text).await
    }
}
