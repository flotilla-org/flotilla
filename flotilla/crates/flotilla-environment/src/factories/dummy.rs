//! Dummy environment factory (#3206). The composition root installs it only
//! when the daemon's `[dummy_fleet]` settings enable the dummy fleet.

use std::{path::PathBuf, sync::Arc};

use async_trait::async_trait;
use flotilla_discovery_api::provider_config::ProviderConfigView;
use flotilla_discovery_api::EnvironmentBag;
use flotilla_discovery_api::Factory;
use flotilla_discovery_api::ProviderCategory;
use flotilla_discovery_api::ProviderDescriptor;
use flotilla_discovery_api::UnmetRequirement;

use crate::environment::dummy::{
    DummyEnvironmentBehaviour, DummyEnvironmentCleanup, DummyEnvironmentCounts, DummyEnvironmentProvider, DummyVendorChange,
    DummyVendorJournal, LaunchAnswer, DUMMY_CLOUD_ENVIRONMENT_INSTANCE, DUMMY_ENVIRONMENT_INSTANCE, DUMMY_FLEET_ENV,
};
use crate::environment::EnvironmentProvider;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_provider_runtime::CommandRunner;

#[derive(Clone)]
pub struct DummyEnvironmentFactory {
    instance: &'static str,
    provider: Arc<DummyEnvironmentProvider>,
}

impl DummyEnvironmentFactory {
    /// Clones share the external backing inventory across daemon restarts. `journal` hears
    /// each change to it, for the next process's vendor.
    pub fn new(behaviour: DummyEnvironmentBehaviour, cleanup: DummyEnvironmentCleanup, journal: DummyVendorJournal) -> Self {
        let provider = DummyEnvironmentProvider::new(behaviour).with_cleanup(cleanup).with_journal(journal);
        Self { instance: DUMMY_ENVIRONMENT_INSTANCE, provider: Arc::new(provider) }
    }

    /// The cloud-sandbox vendor, registered as [`DUMMY_CLOUD_ENVIRONMENT_INSTANCE`].
    pub fn cloud(behaviour: DummyEnvironmentBehaviour, cleanup: DummyEnvironmentCleanup, journal: DummyVendorJournal) -> Self {
        let provider = DummyEnvironmentProvider::cloud(behaviour).with_cleanup(cleanup).with_journal(journal);
        Self { instance: DUMMY_CLOUD_ENVIRONMENT_INSTANCE, provider: Arc::new(provider) }
    }

    /// The instance this vendor is registered as.
    pub fn instance(&self) -> &'static str {
        self.instance
    }

    /// See [`DummyEnvironmentProvider::restore`].
    pub fn restore(&self, change: DummyVendorChange) {
        self.provider.restore(change);
    }

    /// See [`DummyEnvironmentProvider::snapshot`].
    pub fn snapshot(&self) -> Vec<DummyVendorChange> {
        self.provider.snapshot()
    }

    /// See [`DummyEnvironmentProvider::forward_target`].
    pub fn forward_target(&self, environment: &str) -> Option<PathBuf> {
        self.provider.forward_target(environment)
    }

    /// See [`DummyEnvironmentProvider::runner`].
    pub fn runner(&self, environment: &str) -> Option<Arc<dyn CommandRunner>> {
        self.provider.runner(environment)
    }

    /// See [`DummyEnvironmentProvider::daemon_runner`].
    pub fn daemon_runner(&self, environment: &str) -> Option<Arc<dyn CommandRunner>> {
        self.provider.daemon_runner(environment)
    }

    /// A process inside the backing appends to a file: see [`DummyEnvironmentProvider::append`].
    pub fn append(&self, environment: &str, path: &std::path::Path, content: &str) -> bool {
        self.provider.append(environment, path, content)
    }

    /// Act as the vendor: see [`DummyEnvironmentProvider::vanish`].
    pub fn vanish(&self, environment: &str) -> bool {
        self.provider.vanish(environment)
    }

    /// Act as the vendor: see [`DummyEnvironmentProvider::limit_room`].
    pub fn limit_room(&self, backings: Option<u64>) {
        self.provider.limit_room(backings);
    }

    /// See [`DummyEnvironmentProvider::devices`].
    pub fn devices(&self, environment: &str) -> Vec<String> {
        self.provider.devices(environment)
    }

    /// See [`DummyEnvironmentProvider::kill_for_memory`].
    pub fn kill_for_memory(&self, environment: &str) -> bool {
        self.provider.kill_for_memory(environment)
    }

    /// Act as the vendor: see [`DummyEnvironmentProvider::stop`].
    pub fn stop(&self, environment: &str) -> bool {
        self.provider.stop(environment)
    }

    /// Act as the vendor: see [`DummyEnvironmentProvider::start`].
    pub fn start(&self, environment: &str) -> bool {
        self.provider.start(environment)
    }

    /// Act as the vendor: see [`DummyEnvironmentProvider::fail_commands`].
    pub fn fail_commands(&self, environment: &str, naming: &str, times: u64) -> bool {
        self.provider.fail_commands(environment, naming, times)
    }

    /// See [`DummyEnvironmentProvider::hang_commands`].
    pub fn hang_commands(&self, environment: &str, naming: &str) -> bool {
        self.provider.hang_commands(environment, naming)
    }

    /// See [`DummyEnvironmentProvider::silence_agent`].
    pub fn silence_agent(&self, environment: &str, silent: bool) -> bool {
        self.provider.silence_agent(environment, silent)
    }

    /// See [`DummyEnvironmentProvider::end_forwards`].
    #[cfg(unix)]
    pub fn end_forwards(&self) {
        self.provider.end_forwards();
    }

    /// See [`DummyEnvironmentProvider::drop_link`].
    pub fn drop_link(&self, environment: &str, dropped: bool) -> bool {
        self.provider.drop_link(environment, dropped)
    }

    /// Act as the vendor: see [`DummyEnvironmentProvider::exit_agents`].
    pub fn exit_agents(&self, saying: Option<&str>) {
        self.provider.exit_agents(saying);
    }

    /// Act as the vendor: see [`DummyEnvironmentProvider::refuse_provisioning`].
    pub fn refuse_provisioning(&self, refuse: bool) {
        self.provider.refuse_provisioning(refuse);
    }

    /// Act as the vendor: see [`DummyEnvironmentProvider::cut_off`].
    pub fn cut_off(&self, unreachable: bool) {
        self.provider.cut_off(unreachable);
    }

    /// See [`DummyEnvironmentProvider::lose_launch_answer`].
    pub fn lose_launch_answer(&self, answer: LaunchAnswer) {
        self.provider.lose_launch_answer(answer);
    }

    /// See [`DummyEnvironmentProvider::feeders_started`].
    pub fn feeders_started(&self, environment: &str) -> Option<u64> {
        self.provider.feeders_started(environment)
    }

    /// See [`DummyEnvironmentProvider::loses`].
    pub fn loses(&self, environment: &str, answer: LaunchAnswer) -> bool {
        self.provider.loses(environment, answer)
    }

    /// See [`DummyEnvironmentProvider::hold_directories`].
    pub fn hold_directories(&self, hold: bool) {
        self.provider.hold_directories(hold);
    }

    pub fn counts(&self) -> DummyEnvironmentCounts {
        self.provider.counts()
    }
}

#[async_trait]
impl Factory for DummyEnvironmentFactory {
    type Descriptor = ProviderDescriptor;
    type Output = dyn EnvironmentProvider;

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, self.instance)
    }

    async fn probe(
        &self,
        env: &EnvironmentBag,
        _config: &dyn ProviderConfigView,
        _repo_root: &ExecutionEnvironmentPath,
        _runner: Arc<dyn CommandRunner>,
    ) -> Result<Arc<dyn EnvironmentProvider>, Vec<UnmetRequirement>> {
        // Dummy environments host crews, never further environments.
        if env.find_env_var(DUMMY_FLEET_ENV).is_some() {
            return Err(vec![UnmetRequirement::MissingConfig("dummy environments do not nest".into())]);
        }
        Ok(Arc::clone(&self.provider) as Arc<dyn EnvironmentProvider>)
    }
}
