//! What a daemon's process does to the dummy fleet, which ends with the process.
//!
//! Every daemon of a test runs on the test's one runtime, where a task the daemon left running on
//! its own is not ended with it, as the end of a process ends every one. Such a task reaches the
//! fleet, which outlives the daemon, through its providers: each call here goes no further once the
//! process has ended, so a daemon that died launches, delivers and destroys nothing more.

use std::{future::Future, sync::Arc, time::Duration};

use async_trait::async_trait;
use flotilla_discovery::{FactoryRegistry, ProviderFactory};
use flotilla_discovery_api::{provider_config::ProviderConfigView, EnvironmentBag, Factory, ProviderDescriptor, UnmetRequirement};
use flotilla_environment::environment::{
    EnvironmentBacking, EnvironmentDetection, EnvironmentHandle, EnvironmentInput, EnvironmentProvider, EnvironmentProvisionError,
    PrepareOpts, PreparedEnvironment, ProviderCapabilities, ProviderKind, ProviderReadiness, ProvisionOpts,
};
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::{result_set::CleatEndpoint, EnvironmentId};
use flotilla_provider_runtime::{execution_context::AccountState, CommandRunner};
use flotilla_terminal::{
    feed::{FindSocket, SessionFeed},
    DraftClear, SessionListing, TerminalEnvVars, TerminalPool, TerminalSession, TerminalSessionTag, TerminalSize, TerminalSubmission,
};
use tokio::sync::watch;

/// A daemon's process: it runs until this is dropped.
pub(crate) struct Process(watch::Sender<()>);

/// Runs calls while the process does.
#[derive(Clone)]
struct Running(watch::Receiver<()>);

impl Running {
    /// `call`'s answer; none, ever, once the process has ended, wherever the call had got to.
    async fn run<T>(&self, call: impl Future<Output = T>) -> T {
        let mut process = self.0.clone();
        tokio::select! {
            biased;
            _ = process.changed() => std::future::pending().await,
            answer = call => answer,
        }
    }
}

impl Process {
    /// A process whose terminal pools and environment providers are `factories`'.
    pub(crate) fn start(factories: &mut FactoryRegistry) -> Self {
        let (process, running) = watch::channel(());
        let running = Running(running);
        factories.terminal_pools = std::mem::take(&mut factories.terminal_pools)
            .into_iter()
            .map(|inner| Box::new(Within { inner, running: running.clone(), within: |pool, running| Arc::new(Pool(pool, running)) }) as _)
            .collect();
        factories.environment_providers = std::mem::take(&mut factories.environment_providers)
            .into_iter()
            .map(|inner| {
                Box::new(Within { inner, running: running.clone(), within: |vendor, running| Arc::new(Vendor(vendor, running)) }) as _
            })
            .collect();
        Self(process)
    }

    /// The process ends: no call goes further.
    pub(crate) fn end(self) {
        drop(self.0);
    }
}

/// A factory whose providers are called from within the process.
struct Within<T: ?Sized> {
    inner: Box<ProviderFactory<T>>,
    running: Running,
    within: fn(Arc<T>, Running) -> Arc<T>,
}

#[async_trait]
impl<T: ?Sized + Send + Sync + 'static> Factory for Within<T> {
    type Descriptor = ProviderDescriptor;
    type Output = T;

    fn descriptor(&self) -> ProviderDescriptor {
        self.inner.descriptor()
    }

    fn account_state(&self) -> Option<AccountState> {
        self.inner.account_state()
    }

    async fn probe(
        &self,
        env: &EnvironmentBag,
        config: &dyn ProviderConfigView,
        repo_root: &ExecutionEnvironmentPath,
        runner: Arc<dyn CommandRunner>,
    ) -> Result<Arc<T>, Vec<UnmetRequirement>> {
        self.inner.probe(env, config, repo_root, runner).await.map(|provider| (self.within)(provider, self.running.clone()))
    }
}

struct Pool(Arc<dyn TerminalPool>, Running);

#[async_trait]
impl TerminalPool for Pool {
    async fn retain_recovered_recording(&self, session: &str) -> Result<(), String> {
        self.1.run(self.0.retain_recovered_recording(session)).await
    }

    async fn cleat_endpoint(&self, session: &str) -> Result<Option<CleatEndpoint>, String> {
        self.1.run(self.0.cleat_endpoint(session)).await
    }

    fn tracks_session_liveness(&self) -> bool {
        self.0.tracks_session_liveness()
    }

    async fn listing(&self) -> Result<SessionListing, String> {
        self.1.run(self.0.listing()).await
    }

    async fn follow(&self, find: FindSocket) -> SessionFeed {
        self.0.follow(find).await
    }

    async fn set_recognizer(&self, session: &str, harness: &str) -> Result<(), String> {
        self.1.run(self.0.set_recognizer(session, harness)).await
    }

    async fn abandoned_draft(&self, session: &str) -> Result<Option<String>, String> {
        self.1.run(self.0.abandoned_draft(session)).await
    }

    async fn clear_draft(&self, session: &str, draft: &str) -> Result<DraftClear, String> {
        self.1.run(self.0.clear_draft(session, draft)).await
    }

    async fn restore_drafts(&self, session: &str, settle: Duration) -> Result<(), String> {
        self.1.run(self.0.restore_drafts(session, settle)).await
    }

    async fn list_sessions(&self) -> Result<Vec<TerminalSession>, String> {
        self.1.run(self.0.list_sessions()).await
    }

    async fn ensure_session(
        &self,
        session: &str,
        command: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
        tags: &[TerminalSessionTag],
    ) -> Result<(), String> {
        self.1.run(self.0.ensure_session(session, command, cwd, env_vars, tags)).await
    }

    async fn ensure_session_with_size(
        &self,
        session: &str,
        command: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
        tags: &[TerminalSessionTag],
        size: Option<TerminalSize>,
    ) -> Result<(), String> {
        self.1.run(self.0.ensure_session_with_size(session, command, cwd, env_vars, tags, size)).await
    }

    async fn ensure_declared_session(
        &self,
        session: &str,
        script: &str,
        cwd: &ExecutionEnvironmentPath,
        env_vars: &TerminalEnvVars,
        tags: &[TerminalSessionTag],
        size: Option<TerminalSize>,
    ) -> Result<(), String> {
        self.1.run(self.0.ensure_declared_session(session, script, cwd, env_vars, tags, size)).await
    }

    async fn kill_session(&self, session: &str) -> Result<(), String> {
        self.1.run(self.0.kill_session(session)).await
    }

    async fn capture_screen(&self, session: &str) -> Result<Option<String>, String> {
        self.1.run(self.0.capture_screen(session)).await
    }

    async fn deliver(&self, session: &str, text: &str) -> Result<(), String> {
        self.1.run(self.0.deliver(session, text)).await
    }

    async fn guarded_deliver(&self, session: &str, text: &str, key: &str) -> Result<TerminalSubmission, String> {
        self.1.run(self.0.guarded_deliver(session, text, key)).await
    }

    async fn accepted(&self, session: &str, key: &str) -> Result<Option<u64>, String> {
        self.1.run(self.0.accepted(session, key)).await
    }

    async fn operator_deliver(&self, session: &str, text: &str) -> Result<(), String> {
        self.1.run(self.0.operator_deliver(session, text)).await
    }

    async fn type_without_submit(&self, session: &str, text: &str) -> Result<(), String> {
        self.1.run(self.0.type_without_submit(session, text)).await
    }
}

struct Vendor(Arc<dyn EnvironmentProvider>, Running);

#[async_trait]
impl EnvironmentProvider for Vendor {
    fn kind(&self) -> ProviderKind {
        self.0.kind()
    }

    fn capabilities(&self) -> Option<ProviderCapabilities> {
        self.0.capabilities()
    }

    fn capture(&self) -> Option<flotilla_environment::environment::InstanceCapture> {
        self.0.capture()
    }

    fn drydock(&self) -> Option<flotilla_protocol::provider::PublicationId> {
        self.0.drydock()
    }

    async fn room(&self, ask: &flotilla_protocol::provider::RoomAsk) -> flotilla_protocol::provider::Room {
        self.1.run(self.0.room(ask)).await
    }

    async fn detect_readiness(&self) -> ProviderReadiness {
        self.1.run(self.0.detect_readiness()).await
    }

    fn legacy_input(&self) -> Option<EnvironmentInput> {
        self.0.legacy_input()
    }

    fn receives_host_tools(&self) -> bool {
        self.0.receives_host_tools()
    }

    fn offered_devices(&self) -> Option<Vec<String>> {
        self.0.offered_devices()
    }

    fn detection(&self) -> Option<&dyn EnvironmentDetection> {
        self.0.detection()
    }

    fn changes(&self) -> Option<flotilla_environment::environment::EnvironmentChanges> {
        self.0.changes()
    }

    fn declarations(&self) -> Option<futures::stream::BoxStream<'static, ()>> {
        self.0.declarations()
    }

    fn room_reports(&self) -> Option<tokio::sync::broadcast::Receiver<()>> {
        self.0.room_reports()
    }

    async fn prepare(
        &self,
        spec: &flotilla_resources::EnvironmentSpec,
        opts: &PrepareOpts,
    ) -> Result<PreparedEnvironment, EnvironmentProvisionError> {
        self.1.run(self.0.prepare(spec, opts)).await
    }

    async fn provision(
        &self,
        id: EnvironmentId,
        prepared: &PreparedEnvironment,
        opts: ProvisionOpts,
    ) -> Result<EnvironmentHandle, EnvironmentProvisionError> {
        self.1.run(self.0.provision(id, prepared, opts)).await
    }

    async fn adopt(
        &self,
        id: &EnvironmentId,
        spec: &flotilla_resources::EnvironmentSpec,
        launched: &flotilla_resources::environment_records::LaunchFacts,
    ) -> Result<EnvironmentHandle, String> {
        self.1.run(self.0.adopt(id, spec, launched)).await
    }

    async fn inspect(&self, id: &EnvironmentId) -> Result<Option<EnvironmentHandle>, String> {
        self.1.run(self.0.inspect(id)).await
    }

    async fn list(&self) -> Result<Vec<EnvironmentHandle>, String> {
        self.1.run(self.0.list()).await
    }

    async fn list_backings(&self) -> Result<Vec<EnvironmentBacking>, String> {
        self.1.run(self.0.list_backings()).await
    }

    fn inventory_is_shared(&self) -> bool {
        self.0.inventory_is_shared()
    }

    async fn destroy(&self, backing: &str) -> Result<(), String> {
        self.1.run(self.0.destroy(backing)).await
    }
}
