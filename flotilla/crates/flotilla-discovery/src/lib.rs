//! Provider discovery: detector runs, static factory-list assembly and the
//! typed provider registry.
//!
//! Detectors probe the host and repo for available tools, producing
//! `EnvironmentAssertion` values collected into an `EnvironmentBag`. Factories
//! from each provider type crate consume the bag to construct typed provider
//! instances, assembled here into a [`registry::ProviderRegistry`].
//! [`environment_manager::EnvironmentManager`] keeps the per-environment
//! runners, bags and registries behind the [`environments`] ports.
//!
//! ADR 0060 (`docs/adr/0060-component-crates-and-composition-root.md`): this
//! component depends only on base crates, the discovery API, provider runtime
//! and provider type crates; never on core, storage, capability crates or
//! composition roots. The boundary
//! check (ci/boundaries) enforces the upward-dependency prohibition.

use flotilla_agent::account_access::AccountDeclarations;
use flotilla_agent::adapter::{built_in_harnesses, AgentAdapterFactory, AgentAdapterRegistry, Harness};
use flotilla_discovery_api::provider_config::ProviderConfigView;
use flotilla_discovery_api::EnvironmentAssertion;
use flotilla_discovery_api::EnvironmentBag;
use flotilla_discovery_api::NoAnswer;
use flotilla_discovery_api::VcsKind;
use flotilla_discovery_api::{Factory, HostDetector, ProviderCategory, ProviderDescriptor, RepoDetector, UnmetRequirement};
use flotilla_provider_runtime::{execution_context::AccountVariables, EnvVars, ProcessEnvVars};
use futures::StreamExt;

use flotilla_environment::environment::EnvironmentProvider;
pub use flotilla_vcs::anonymous_reads;

pub mod detectors;
pub mod environment_manager;
pub mod environments;
pub mod factories;
pub mod generation_turnover;
pub mod observation_credentials;
pub mod registry;

use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};

use flotilla_change_request::ChangeRequestTracker;
use flotilla_protocol::EnvironmentId;
use futures::stream;
use tokio::sync::OnceCell as AsyncOnceCell;

use crate::registry::ProviderRegistry;
use crate::registry::ProviderSet;
use flotilla_ai_utility::AiUtility;
use flotilla_cloud_agent::CloudAgentService;
use flotilla_issue_tracker::IssueProvider;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_provider_runtime::available_space::{system_available_space_probe, AvailableSpaceProbe};
use flotilla_provider_runtime::{command_timeout_message, CommandRunner};
use flotilla_terminal::{scan_cache::SharedTerminalPool, TerminalPool};
use flotilla_vcs::vcs::Vcs;

pub type ProviderFactory<T> = dyn Factory<Descriptor = ProviderDescriptor, Output = T>;
pub type VcsFactory = ProviderFactory<dyn Vcs>;
pub type ChangeRequestFactory = ProviderFactory<dyn ChangeRequestTracker>;
pub type IssueProviderFactory = ProviderFactory<dyn IssueProvider>;
pub type CloudAgentFactory = ProviderFactory<dyn CloudAgentService>;
pub type AiUtilityFactory = ProviderFactory<dyn AiUtility>;
pub type TerminalPoolFactory = ProviderFactory<dyn TerminalPool>;
pub type EnvironmentProviderFactory = ProviderFactory<dyn EnvironmentProvider>;

// ---------------------------------------------------------------------------
// Factory registry
// ---------------------------------------------------------------------------

pub struct FactoryRegistry {
    pub vcs: Vec<Box<VcsFactory>>,
    pub change_requests: Vec<Box<ChangeRequestFactory>>,
    pub issue_trackers: Vec<Box<IssueProviderFactory>>,
    pub cloud_agents: Vec<Box<CloudAgentFactory>>,
    pub ai_utilities: Vec<Box<AiUtilityFactory>>,
    pub terminal_pools: Vec<Box<TerminalPoolFactory>>,
    pub environment_providers: Vec<Box<EnvironmentProviderFactory>>,
    /// Adapters beyond the built-in harnesses, probed in every environment.
    pub agent_adapters: Vec<Arc<dyn AgentAdapterFactory>>,
}

impl FactoryRegistry {
    /// The account-state declarations of every registered family: provider
    /// factories, the built-in harnesses and installed harness factories.
    pub fn account_variables(&self) -> AccountVariables {
        let declared = self
            .vcs
            .iter()
            .filter_map(|factory| factory.account_state())
            .chain(self.change_requests.iter().filter_map(|factory| factory.account_state()))
            .chain(self.issue_trackers.iter().filter_map(|factory| factory.account_state()))
            .chain(self.cloud_agents.iter().filter_map(|factory| factory.account_state()))
            .chain(self.ai_utilities.iter().filter_map(|factory| factory.account_state()))
            .chain(self.terminal_pools.iter().filter_map(|factory| factory.account_state()))
            .chain(self.environment_providers.iter().filter_map(|factory| factory.account_state()))
            .chain(AgentAdapterRegistry::built_in_account_state().iter().copied())
            .chain(self.agent_adapters.iter().filter_map(|factory| factory.account_state()))
            .collect::<Vec<_>>();
        AccountVariables::from_families(&declared)
    }

    /// The built-in harnesses `env` enables and those installed adapter factories contribute.
    pub fn harnesses(&self, env: &dyn EnvVars) -> Vec<Harness> {
        let mut harnesses = built_in_harnesses(env).collect::<Vec<_>>();
        for harness in self.agent_adapters.iter().filter_map(|factory| factory.harness()) {
            if !harnesses.iter().any(|known| known.adapter == harness.adapter) {
                harnesses.push(harness);
            }
        }
        harnesses
    }

    /// Probe all factory categories against an environment bag and return a
    /// populated `ProviderRegistry`, where detectors have already run and the
    /// bag is pre-built.
    pub async fn probe_all(
        &self,
        env: &EnvironmentBag,
        config: &dyn ProviderConfigView,
        repo_root: &ExecutionEnvironmentPath,
        runner: Arc<dyn CommandRunner>,
    ) -> ProviderRegistry {
        let mut registry = ProviderRegistry::new();
        self.activate(&mut registry, env, config, repo_root, &runner).await;
        registry
    }

    /// What the registry of a vessel is read for, probed from its `env`: what runs its sessions and
    /// the harnesses it has. Nothing else is looked for there; its checkouts, forges, cloud sessions
    /// and the rest are reached through its host's registry.
    pub async fn probe_vessel(
        &self,
        env: &EnvironmentBag,
        config: &dyn ProviderConfigView,
        repo_root: &ExecutionEnvironmentPath,
        runner: Arc<dyn CommandRunner>,
    ) -> ProviderRegistry {
        let mut registry = ProviderRegistry::new();
        self.activate_vessel(&mut registry, env, config, repo_root, &runner).await;
        registry
    }

    /// Add to a vessel's `registry` what [`Self::probe_vessel`] looks for and it does not hold yet.
    pub async fn activate_vessel(
        &self,
        registry: &mut ProviderRegistry,
        env: &EnvironmentBag,
        config: &dyn ProviderConfigView,
        repo_root: &ExecutionEnvironmentPath,
        runner: &Arc<dyn CommandRunner>,
    ) {
        registry.agent_adapters.add_missing(AgentAdapterRegistry::discover_with(env, Arc::clone(runner), &self.agent_adapters));
        activate_category(&mut registry.terminal_pools, &self.terminal_pools, env, config, repo_root, runner).await;
    }

    /// Add to `registry` the providers `env` has everything for and it does not hold yet, keeping
    /// those it holds.
    pub async fn activate(
        &self,
        registry: &mut ProviderRegistry,
        env: &EnvironmentBag,
        config: &dyn ProviderConfigView,
        repo_root: &ExecutionEnvironmentPath,
        runner: &Arc<dyn CommandRunner>,
    ) {
        self.activate_vessel(registry, env, config, repo_root, runner).await;
        activate_category(&mut registry.vcs, &self.vcs, env, config, repo_root, runner).await;
        activate_category(&mut registry.change_requests, &self.change_requests, env, config, repo_root, runner).await;
        activate_category(&mut registry.issue_trackers, &self.issue_trackers, env, config, repo_root, runner).await;
        activate_category(&mut registry.cloud_agents, &self.cloud_agents, env, config, repo_root, runner).await;
        activate_category(&mut registry.ai_utilities, &self.ai_utilities, env, config, repo_root, runner).await;
        activate_category(&mut registry.environment_providers, &self.environment_providers, env, config, repo_root, runner).await;
    }
}

/// Adds to `held` the provider of each factory that `env` has everything for and it lacks.
async fn activate_category<T: ?Sized + Send + Sync + 'static>(
    held: &mut ProviderSet<T>,
    factories: &[Box<dyn Factory<Descriptor = ProviderDescriptor, Output = T>>],
    env: &EnvironmentBag,
    config: &dyn ProviderConfigView,
    repo_root: &ExecutionEnvironmentPath,
    runner: &Arc<dyn CommandRunner>,
) {
    let already = held.clone();
    for factory in factories {
        let descriptor = factory.descriptor();
        if already.contains_key(&descriptor.implementation) {
            continue;
        }
        if let Ok(provider) = probe_factory(factory.as_ref(), env, config, repo_root, Arc::clone(runner)).await {
            held.insert(descriptor.implementation.clone(), descriptor, provider);
        }
    }
}

/// Host collaborators and discovery configuration supplied by the composition
/// root: the command runner, environment variables and free-space probe that
/// stand in for direct OS access, plus the detector and factory lists.
#[derive(bon::Builder)]
pub struct DiscoveryRuntime {
    pub runner: Arc<dyn CommandRunner>,
    #[builder(default)]
    pub observation_credentials: observation_credentials::ObservationCredentials,
    pub env: Arc<dyn EnvVars>,
    /// Whether each repository's server served it to a reader with no credential.
    #[builder(default)]
    pub anonymous_reads: anonymous_reads::AnonymousReads,
    /// Host free-space measurement for admission; injected like the runner.
    pub available_space_probe: Arc<dyn AvailableSpaceProbe>,
    /// The host's budget for blocking filesystem probes: admission's free-space reads and
    /// repository inspection's path resolution. Production shares Rigging's process-wide
    /// budget; a harness simulating a host supplies an isolated one.
    #[builder(default)]
    pub blocking_probe: flotilla_provider_runtime::blocking_probe::BlockingProbe,
    /// Outbound HTTP for host-level forge calls, such as GitHub App token minting.
    #[builder(default = Arc::new(flotilla_provider_runtime::ReqwestHttpClient::new()))]
    pub http: Arc<dyn flotilla_provider_runtime::HttpClient>,
    /// Configure before discovery; managers retain this shared detector set.
    /// Append with `Arc::get_mut` only while uniquely owned. Once shared, replace
    /// the collection to configure a new runtime; existing managers keep their set.
    pub host_detectors: Arc<Vec<Box<dyn HostDetector>>>,
    pub repo_detectors: Vec<Box<dyn RepoDetector>>,
    pub factories: FactoryRegistry,
    /// What is declared of the capabilities work can need: this release's, unless a harness
    /// declares its own.
    #[builder(default = flotilla_resources::capabilities::CapabilityDeclarations::shipped())]
    pub capabilities: Arc<flotilla_resources::capabilities::CapabilityDeclarations>,
    #[builder(skip)]
    host_scoped_providers: HostScopedProviderCache,
}

const HOST_SCAN_CACHE_TTL: Duration = Duration::from_secs(10);

type ProbedEnvironment = (EnvironmentBag, Arc<AsyncOnceCell<HostScopedDiscovery>>);

#[derive(Default)]
struct HostScopedProviderCache {
    environments: Mutex<HashMap<EnvironmentId, ProbedEnvironment>>,
}

/// Provider capabilities constructed from host detector assertions and shared
/// by every repository in that environment.
#[derive(Clone, Default, bon::Builder)]
struct HostRegistry {
    agent_adapters: AgentAdapterRegistry,
    cloud_agents: Vec<(ProviderDescriptor, Arc<dyn CloudAgentService>)>,
    ai_utilities: Vec<(ProviderDescriptor, Arc<dyn AiUtility>)>,
    terminal_pools: Vec<(ProviderDescriptor, Arc<dyn TerminalPool>)>,
    environment_providers: Vec<(ProviderDescriptor, Arc<dyn EnvironmentProvider>)>,
}

/// Host-scoped providers (agent adapters, cloud agents, AI utilities, terminal
/// pools and environment providers) discovered once per environment and
/// shared by every repository discovered there.
#[derive(Clone, Default)]
pub struct HostScopedDiscovery {
    registry: HostRegistry,
    unmet: Vec<(String, UnmetRequirement)>,
}

impl HostScopedDiscovery {
    /// Host observations come from the environment's retained discovery, never
    /// from which repositories happen to install these shared providers.
    pub fn provider_statuses(&self) -> Vec<flotilla_protocol::HostProviderStatus> {
        let mut registry = ProviderRegistry::new();
        self.install(&mut registry, &mut Vec::new());
        status::provider_statuses_from_registries([&registry])
    }

    /// Add the retained host-scoped providers and their unmet requirements.
    pub fn install(&self, registry: &mut ProviderRegistry, unmet: &mut Vec<(String, UnmetRequirement)>) {
        registry.agent_adapters = self.registry.agent_adapters.clone();
        for (descriptor, provider) in &self.registry.cloud_agents {
            registry.cloud_agents.insert(descriptor.implementation.clone(), descriptor.clone(), Arc::clone(provider));
        }
        for (descriptor, provider) in &self.registry.ai_utilities {
            registry.ai_utilities.insert(descriptor.implementation.clone(), descriptor.clone(), Arc::clone(provider));
        }

        for (descriptor, provider) in &self.registry.terminal_pools {
            registry.terminal_pools.insert(descriptor.implementation.clone(), descriptor.clone(), Arc::clone(provider));
        }
        for (descriptor, provider) in &self.registry.environment_providers {
            registry.environment_providers.insert(descriptor.implementation.clone(), descriptor.clone(), Arc::clone(provider));
        }
        unmet.extend(self.unmet.iter().cloned());
    }
}

async fn probe_host_category<T: ?Sized + Send + Sync + 'static>(
    factories: &[Box<dyn Factory<Descriptor = ProviderDescriptor, Output = T>>],
    host_bag: &EnvironmentBag,
    config: &dyn ProviderConfigView,
    probe_root: &ExecutionEnvironmentPath,
    runner: &Arc<dyn CommandRunner>,
    wrap: impl Fn(Arc<T>) -> Arc<T>,
) -> (Vec<(ProviderDescriptor, Arc<T>)>, Vec<(String, UnmetRequirement)>) {
    let mut providers = Vec::new();
    let mut unmet = Vec::new();
    for factory in factories {
        let descriptor = factory.descriptor();
        if providers.iter().any(|(existing, _): &(ProviderDescriptor, Arc<T>)| existing.implementation == descriptor.implementation) {
            continue;
        }
        match probe_factory(factory.as_ref(), host_bag, config, probe_root, Arc::clone(runner)).await {
            Ok(provider) => providers.push((descriptor, wrap(provider))),
            Err(requirements) => {
                unmet.extend(requirements.into_iter().map(|requirement| (descriptor.implementation.clone(), requirement)));
            }
        }
    }
    (providers, unmet)
}

impl HostScopedProviderCache {
    /// Probe host-scoped categories once per environment's facts and retain the provider
    /// instances for every repository discovered there; changed facts probe again. All factories in these
    /// categories are audited to depend only on the host bag, process config,
    /// and environment runner; none consumes repository detector state or root.
    async fn discover_for_environment(
        &self,
        environment_id: &EnvironmentId,
        host_bag: &EnvironmentBag,
        factories: &FactoryRegistry,
        config: &dyn ProviderConfigView,
        probe_root: &ExecutionEnvironmentPath,
        runner: Arc<dyn CommandRunner>,
    ) -> HostScopedDiscovery {
        let cell = {
            let mut environments = self.environments.lock().expect("host-scoped provider cache lock poisoned");
            match environments.get(environment_id) {
                Some((probed, cell)) if probed == host_bag => Arc::clone(cell),
                _ => {
                    let cell = Arc::new(AsyncOnceCell::new());
                    environments.insert(environment_id.clone(), (host_bag.clone(), Arc::clone(&cell)));
                    cell
                }
            }
        };

        cell.get_or_init(|| async {
            let mut unmet = Vec::new();
            let (cloud_agents, cloud_agent_unmet) =
                probe_host_category(&factories.cloud_agents, host_bag, config, probe_root, &runner, |provider| provider).await;
            unmet.extend(cloud_agent_unmet);
            let (ai_utilities, ai_utility_unmet) =
                probe_host_category(&factories.ai_utilities, host_bag, config, probe_root, &runner, |provider| provider).await;
            unmet.extend(ai_utility_unmet);
            let (terminal_pools, terminal_unmet) =
                probe_host_category(&factories.terminal_pools, host_bag, config, probe_root, &runner, |provider| {
                    Arc::new(SharedTerminalPool::new(provider, HOST_SCAN_CACHE_TTL))
                })
                .await;
            unmet.extend(terminal_unmet);
            let (environment_providers, environment_provider_unmet) =
                probe_host_category(&factories.environment_providers, host_bag, config, probe_root, &runner, |provider| provider).await;
            unmet.extend(environment_provider_unmet);

            HostScopedDiscovery {
                registry: HostRegistry::builder()
                    .agent_adapters(AgentAdapterRegistry::discover_with(host_bag, Arc::clone(&runner), &factories.agent_adapters))
                    .cloud_agents(cloud_agents)
                    .ai_utilities(ai_utilities)
                    .terminal_pools(terminal_pools)
                    .environment_providers(environment_providers)
                    .build(),
                unmet,
            }
        })
        .await
        .clone()
    }
}

impl DiscoveryRuntime {
    /// The account access every harness registered here declares (#3907), fixed once the factories
    /// are installed: admission, planning and launch all read it.
    pub fn account_declarations(&self) -> AccountDeclarations {
        AccountDeclarations::of(self.factories.harnesses(self.env.as_ref()))
    }

    /// Probe host-scoped provider categories once per environment's facts with this
    /// runtime's factories; later calls with the same facts reuse the result.
    pub async fn discover_host_scoped(
        &self,
        environment_id: &EnvironmentId,
        host_bag: &EnvironmentBag,
        config: &dyn ProviderConfigView,
        probe_root: &ExecutionEnvironmentPath,
        runner: Arc<dyn CommandRunner>,
    ) -> HostScopedDiscovery {
        self.host_scoped_providers.discover_for_environment(environment_id, host_bag, &self.factories, config, probe_root, runner).await
    }

    pub fn for_process() -> Self {
        Self {
            runner: Arc::new(flotilla_provider_runtime::ProcessCommandRunner),
            observation_credentials: Default::default(),
            env: Arc::new(ProcessEnvVars),
            anonymous_reads: Default::default(),
            available_space_probe: system_available_space_probe(),
            blocking_probe: Default::default(),
            http: Arc::new(flotilla_provider_runtime::ReqwestHttpClient::new()),
            host_detectors: Arc::new(detectors::default_host_detectors()),
            repo_detectors: detectors::default_repo_detectors(),
            factories: FactoryRegistry::default_all(),
            capabilities: flotilla_resources::capabilities::CapabilityDeclarations::shipped(),
            host_scoped_providers: HostScopedProviderCache::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Discovery result and orchestrator functions
// ---------------------------------------------------------------------------

pub struct DiscoveryResult {
    pub registry: ProviderRegistry,
    pub host_repo_bag: EnvironmentBag,
    pub repo_bag: EnvironmentBag,
    pub repo_slug: Option<String>,
    pub unmet: Vec<(String, UnmetRequirement)>,
}

impl DiscoveryResult {
    /// Report failed repository discovery while retaining independently safe
    /// capabilities supplied by the caller, such as the checkout's VCS.
    pub fn degraded(registry: ProviderRegistry, repo_slug: Option<String>, error: String) -> Self {
        Self {
            registry,
            host_repo_bag: EnvironmentBag::new(),
            repo_bag: EnvironmentBag::new(),
            repo_slug,
            unmet: vec![("repository discovery".into(), UnmetRequirement::MissingConfig(error))],
        }
    }
}

/// Bound each independent provider probe; one inaccessible credential or hung
/// tool degrades that capability while discovery continues with the others.
async fn probe_factory<T: ?Sized + Send + Sync + 'static>(
    factory: &dyn Factory<Descriptor = ProviderDescriptor, Output = T>,
    env: &EnvironmentBag,
    config: &dyn ProviderConfigView,
    repo_root: &ExecutionEnvironmentPath,
    runner: Arc<dyn CommandRunner>,
) -> Result<Arc<T>, Vec<UnmetRequirement>> {
    config.load_config_for_probe().await.map_err(|error| vec![UnmetRequirement::MissingConfig(error)])?;
    tokio::time::timeout(flotilla_provider_runtime::probe::PROBE_TIMEOUT, factory.probe(env, config, repo_root, runner))
        .await
        .map_err(|_| vec![UnmetRequirement::Unanswered(factory.descriptor().implementation)])?
}

/// Delay before re-running a detector that gave no answer; doubles per attempt up to the cap.
const DETECTOR_RETRY_INITIAL: std::time::Duration = std::time::Duration::from_secs(1);
const DETECTOR_RETRY_CAP: std::time::Duration = std::time::Duration::from_secs(30);

/// One bounded run of a probe. One that does not finish in time gives no answer, as one that fails.
async fn detect_once(
    detector: &dyn HostDetector,
    runner: &dyn CommandRunner,
    env: &dyn EnvVars,
) -> Result<Vec<EnvironmentAssertion>, NoAnswer> {
    let timeout = flotilla_provider_runtime::probe::PROBE_TIMEOUT;
    let answer = tokio::time::timeout(timeout, detector.detect(runner, env))
        .await
        .unwrap_or_else(|_| Err(NoAnswer(command_timeout_message(&format!("`{}`", detector.describe()), timeout))));
    if let Err(reason) = &answer {
        tracing::warn!(detector = %detector.describe(), %reason, "host detector gave no answer; what it looks for is unknown until it does");
    }
    answer
}

/// Keep asking a probe that gave no answer, with backoff, until it does.
pub async fn detect_until_answered(
    detector: &dyn HostDetector,
    runner: &dyn CommandRunner,
    env: &dyn EnvVars,
) -> Vec<EnvironmentAssertion> {
    let mut delay = DETECTOR_RETRY_INITIAL;
    loop {
        tokio::time::sleep(delay).await;
        if let Ok(facts) = detect_once(detector, runner, env).await {
            return facts;
        }
        delay = (delay * 2).min(DETECTOR_RETRY_CAP);
    }
}

/// Each detector's answer, in the detectors' order.
pub async fn run_host_detectors_once(
    detectors: &[Box<dyn HostDetector>],
    runner: &dyn CommandRunner,
    env: &dyn EnvVars,
) -> Vec<Result<Vec<EnvironmentAssertion>, NoAnswer>> {
    detect_each(&detectors.iter().map(AsRef::as_ref).collect::<Vec<_>>(), runner, env).await
}

async fn detect_each(
    detectors: &[&dyn HostDetector],
    runner: &dyn CommandRunner,
    env: &dyn EnvVars,
) -> Vec<Result<Vec<EnvironmentAssertion>, NoAnswer>> {
    // Concurrent, so one stalled probe never delays another's answer.
    futures::future::join_all(detectors.iter().map(|detector| detect_once(*detector, runner, env))).await
}

/// What a bag holds for a detector that has given no answer.
pub(crate) fn unanswered_facts(detector: &dyn HostDetector) -> Vec<EnvironmentAssertion> {
    detector.binary().map(|name| EnvironmentAssertion::BinaryUnanswered { name: name.to_owned() }).into_iter().collect()
}

/// Repository detection reruns with every refresh, so a timed-out probe is skipped until the next one.
async fn bounded_detection<T>(future: impl std::future::Future<Output = Vec<T>>) -> Vec<T> {
    match tokio::time::timeout(flotilla_provider_runtime::probe::PROBE_TIMEOUT, future).await {
        Ok(assertions) => assertions,
        Err(_) => {
            tracing::warn!("discovery repository detector timed out; skipping probe");
            Vec::new()
        }
    }
}

pub mod status;

#[cfg(test)]
mod timeout_tests {
    use super::*;

    // The process boundary double simulates a pending privacy prompt. Other
    // detectors must still contribute capabilities after its deadline expires.
    struct PendingDetector;
    #[async_trait::async_trait]
    impl HostDetector for PendingDetector {
        async fn detect(&self, _: &dyn CommandRunner, _: &dyn EnvVars) -> Result<Vec<EnvironmentAssertion>, NoAnswer> {
            std::future::pending().await
        }
    }

    /// Finds Docker and its engine, or gives no answer.
    struct DockerAnswer(bool);

    #[async_trait::async_trait]
    impl HostDetector for DockerAnswer {
        fn binary(&self) -> Option<&str> {
            Some("docker")
        }

        async fn detect(&self, _: &dyn CommandRunner, _: &dyn EnvVars) -> Result<Vec<EnvironmentAssertion>, NoAnswer> {
            let engine = EnvironmentAssertion::ServiceEndpoint {
                name: "docker".into(),
                endpoint: "unix:///run/user/1000/docker.sock".into(),
                source: "a context".into(),
                account_certificates: false,
            };
            let found = vec![EnvironmentAssertion::binary("docker", "/usr/bin/docker"), engine];
            self.0.then_some(found).ok_or_else(|| NoAnswer("the host is loaded".into()))
        }
    }

    // Behaviour: a probe with no answer, asked again, takes away neither the program it found before
    // nor the engine the program reaches.
    #[tokio::test]
    async fn a_program_that_does_not_answer_again_keeps_its_engine() {
        use crate::testing::{DiscoveryMockRunner, TestEnvVars};
        let (runner, env) = (DiscoveryMockRunner::builder().build(), TestEnvVars::new(Vec::<(&str, &str)>::new()));
        let found = run_host_detectors(&[Box::new(DockerAnswer(true))], &runner, &env).await;
        let again = rerun_host_detectors(&[Box::new(DockerAnswer(false))], &runner, &env, &found).await;
        assert!(again.find_binary("docker").is_some());
        assert_eq!(again.find_service_endpoint("docker"), found.find_service_endpoint("docker"));
        assert!(again.find_service_endpoint("docker").is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn detector_timeout_preserves_other_capabilities() {
        let detectors: Vec<Box<dyn HostDetector>> =
            vec![Box::new(PendingDetector), Box::new(flotilla_discovery_api::detectors::EnvVarDetector::new("HOME"))];
        use crate::testing::DiscoveryMockRunner;
        use crate::testing::TestEnvVars;
        let runner = DiscoveryMockRunner::builder().build();
        let env = TestEnvVars::new([("HOME", "/safe/home")]);
        let bag = run_host_detectors(&detectors, &runner, &env).await;
        assert_eq!(bag.find_env_var("HOME"), Some("/safe/home"));
    }
}

#[cfg(test)]
mod testing;

/// Detect what answers within the probe deadline, once. What a probe with no answer looks for is
/// held as unanswered.
pub async fn run_host_detectors(detectors: &[Box<dyn HostDetector>], runner: &dyn CommandRunner, env: &dyn EnvVars) -> EnvironmentBag {
    let answers = run_host_detectors_once(detectors, runner, env).await;
    let mut unanswered = BTreeSet::new();
    let bag = detectors.iter().zip(answers).fold(EnvironmentBag::new(), |bag, (detector, answer)| {
        bag.extend(answer.unwrap_or_else(|_| {
            unanswered.insert(detector.describe());
            unanswered_facts(detector.as_ref())
        }))
    });
    bag.with_unanswered(unanswered)
}

/// Detect again what `before` holds. A probe with no answer now takes nothing away from it: the
/// binary it found then is still held, with where it reaches its server, and the probe is held as
/// unanswered.
pub async fn rerun_host_detectors(
    detectors: &[Box<dyn HostDetector>],
    runner: &dyn CommandRunner,
    env: &dyn EnvVars,
    before: &EnvironmentBag,
) -> EnvironmentBag {
    let mut bag = run_host_detectors(detectors, runner, env).await;
    let unanswered = bag.unanswered().clone();
    for binary in detectors.iter().filter(|detector| unanswered.contains(&detector.describe())).filter_map(|detector| detector.binary()) {
        if before.find_binary(binary).is_none() {
            continue;
        }
        let found = |fact: &&EnvironmentAssertion| match fact {
            EnvironmentAssertion::BinaryAvailable { name, .. } | EnvironmentAssertion::ServiceEndpoint { name, .. } => name == binary,
            _ => false,
        };
        let held = before.assertions().iter().filter(found).cloned().collect();
        bag = bag.replace(&[EnvironmentAssertion::BinaryUnanswered { name: binary.to_owned() }], held);
    }
    bag
}

/// What detection found in a provisioned environment.
pub struct ProvisionedDetection {
    pub bag: EnvironmentBag,
    /// The commands that gave no answer, each with its error. What they look for is unknown: the
    /// bag's lack of it is no evidence that it is missing.
    pub unanswered: Vec<String>,
}

/// Build a provisioned environment's host bag from its complete environment,
/// then add assertions detected through its interior command runner.
pub async fn run_provisioned_host_detectors(
    detectors: &[Box<dyn HostDetector>],
    runner: &dyn CommandRunner,
    env_vars: &HashMap<String, String>,
) -> ProvisionedDetection {
    let bag = env_vars.iter().fold(EnvironmentBag::provisioned(env_vars.clone()), |bag, (key, value)| {
        bag.with(EnvironmentAssertion::env_var(key.clone(), value.clone()))
    });
    detect_provisioned(detectors.iter().map(AsRef::as_ref).collect(), runner, env_vars, bag).await
}

/// Ask again only the probes that had not answered when `bag` was built, adding what they find.
pub async fn rerun_unanswered_detectors(
    detectors: &[Box<dyn HostDetector>],
    runner: &dyn CommandRunner,
    env_vars: &HashMap<String, String>,
    bag: EnvironmentBag,
) -> ProvisionedDetection {
    let unanswered = detectors.iter().map(AsRef::as_ref).filter(|detector| bag.unanswered().contains(&detector.describe())).collect();
    detect_provisioned(unanswered, runner, env_vars, bag).await
}

async fn detect_provisioned(
    detectors: Vec<&dyn HostDetector>,
    runner: &dyn CommandRunner,
    env_vars: &HashMap<String, String>,
    bag: EnvironmentBag,
) -> ProvisionedDetection {
    struct ProvisionedEnvVars<'a> {
        values: &'a HashMap<String, String>,
    }

    impl EnvVars for ProvisionedEnvVars<'_> {
        fn get(&self, key: &str) -> Option<String> {
            self.values.get(key).cloned()
        }
    }

    let answers = detect_each(&detectors, runner, &ProvisionedEnvVars { values: env_vars }).await;
    let (mut probes, mut unanswered) = (BTreeSet::new(), Vec::new());
    let bag = detectors.iter().zip(answers).fold(bag, |bag, (detector, answer)| {
        let unknown = unanswered_facts(*detector);
        let facts = answer.unwrap_or_else(|NoAnswer(reason)| {
            probes.insert(detector.describe());
            unanswered.push(reason);
            unknown.clone()
        });
        bag.replace(&unknown, facts.into_iter().filter(|fact| !matches!(fact, EnvironmentAssertion::EnvVarSet { .. })).collect())
    });
    ProvisionedDetection { bag: bag.with_unanswered(probes), unanswered }
}

pub async fn discover_providers(
    host_bag: &EnvironmentBag,
    repo_root: &ExecutionEnvironmentPath,
    repo_detectors: &[Box<dyn RepoDetector>],
    factories: &FactoryRegistry,
    config: &dyn ProviderConfigView,
    runner: Arc<dyn CommandRunner>,
    env: &dyn EnvVars,
) -> DiscoveryResult {
    discover_providers_inner(host_bag, repo_root, repo_detectors, factories, config, runner, env, None).await
}

/// Discover checkout-scoped providers, installing host-scoped providers from
/// the environment's retained discovery instead of probing them again.
#[allow(clippy::too_many_arguments)]
pub async fn discover_checkout_with_host_scoped(
    host_bag: &EnvironmentBag,
    repo_root: &ExecutionEnvironmentPath,
    repo_detectors: &[Box<dyn RepoDetector>],
    factories: &FactoryRegistry,
    config: &dyn ProviderConfigView,
    runner: Arc<dyn CommandRunner>,
    env: &dyn EnvVars,
    host_scoped: &HostScopedDiscovery,
) -> DiscoveryResult {
    discover_providers_inner(host_bag, repo_root, repo_detectors, factories, config, runner, env, Some(host_scoped)).await
}

#[allow(clippy::too_many_arguments)]
async fn discover_providers_inner(
    host_bag: &EnvironmentBag,
    repo_root: &ExecutionEnvironmentPath,
    repo_detectors: &[Box<dyn RepoDetector>],
    factories: &FactoryRegistry,
    config: &dyn ProviderConfigView,
    runner: Arc<dyn CommandRunner>,
    env: &dyn EnvVars,
    host_scoped: Option<&HostScopedDiscovery>,
) -> DiscoveryResult {
    let runner_ref = &*runner;
    // Phase 1: run repo detectors
    let repo_bag = stream::iter(repo_detectors)
        .fold(EnvironmentBag::new(), |bag, det| async move { bag.extend(bounded_detection(det.detect(repo_root, runner_ref, env)).await) })
        .await;
    let combined = host_bag.merge(&repo_bag);

    // Phase 2: run factories
    let mut registry = ProviderRegistry::new();
    let mut unmet = Vec::new();

    async fn probe_all<T: ?Sized + Send + Sync + 'static, F>(
        factories: &[Box<dyn Factory<Descriptor = ProviderDescriptor, Output = T>>],
        env: &EnvironmentBag,
        config: &dyn ProviderConfigView,
        repo_root: &ExecutionEnvironmentPath,
        runner: &Arc<dyn CommandRunner>,
        unmet: &mut Vec<(String, UnmetRequirement)>,
        mut insert: F,
    ) where
        F: FnMut(ProviderDescriptor, Arc<T>),
    {
        for factory in factories {
            match probe_factory(factory.as_ref(), env, config, repo_root, runner.clone()).await {
                Ok(provider) => insert(factory.descriptor(), provider),
                Err(reqs) => {
                    let name = factory.descriptor().implementation.clone();
                    unmet.extend(reqs.into_iter().map(|r| (name.clone(), r)));
                }
            }
        }
    }

    probe_all(&factories.vcs, &combined, config, repo_root, &runner, &mut unmet, |desc, provider| {
        registry.vcs.insert(desc.implementation.clone(), desc, provider);
    })
    .await;
    // The daemon's checkout discovery delegates host capabilities and never
    // constructs forge-tier providers; those are demand-selected from resources.
    if host_scoped.is_none() {
        probe_all(&factories.change_requests, &combined, config, repo_root, &runner, &mut unmet, |desc, provider| {
            registry.change_requests.insert(desc.implementation.clone(), desc, provider);
        })
        .await;
        probe_all(&factories.issue_trackers, &combined, config, repo_root, &runner, &mut unmet, |desc, provider| {
            registry.issue_trackers.insert(desc.implementation.clone(), desc, provider);
        })
        .await;
    }
    if host_scoped.is_none() {
        probe_all(&factories.cloud_agents, &combined, config, repo_root, &runner, &mut unmet, |desc, provider| {
            registry.cloud_agents.insert(desc.implementation.clone(), desc, provider);
        })
        .await;
    }
    if host_scoped.is_none() {
        probe_all(&factories.ai_utilities, &combined, config, repo_root, &runner, &mut unmet, |desc, provider| {
            registry.ai_utilities.insert(desc.implementation.clone(), desc, provider);
        })
        .await;
    }
    if host_scoped.is_none() {
        probe_all(&factories.terminal_pools, &combined, config, repo_root, &runner, &mut unmet, |desc, provider| {
            registry.terminal_pools.insert(desc.implementation.clone(), desc, provider);
        })
        .await;
    }
    if host_scoped.is_none() {
        probe_all(&factories.environment_providers, &combined, config, repo_root, &runner, &mut unmet, |desc, provider| {
            registry.environment_providers.insert(desc.implementation.clone(), desc, provider);
        })
        .await;
    }

    if let Some(host_scoped) = host_scoped {
        host_scoped.install(&mut registry, &mut unmet);
    }

    // Apply provider preferences from config, tracking unresolved preferences.
    let flotilla_config = match config.load_config_for_probe().await {
        Ok(config) => config,
        Err(error) => {
            unmet.push(("discovery".into(), UnmetRequirement::MissingConfig(error)));
            Default::default()
        }
    };

    fn apply_backend_pref(
        set: &mut ProviderSet<impl ?Sized>,
        category: ProviderCategory,
        config_backend: Option<&str>,
        unmet: &mut Vec<(String, UnmetRequirement)>,
    ) {
        if let Some(backend) = config_backend {
            if !set.prefer_by_backend(backend) {
                unmet.push((category.slug().into(), UnmetRequirement::UnknownProviderPreference { category, key: backend.into() }));
            }
        }
    }

    if host_scoped.is_none() {
        apply_backend_pref(
            &mut registry.change_requests,
            ProviderCategory::ChangeRequest,
            flotilla_config.change_request.preference.backend.as_deref(),
            &mut unmet,
        );
        apply_backend_pref(
            &mut registry.issue_trackers,
            ProviderCategory::IssueProvider,
            flotilla_config.issue_tracker.preference.backend.as_deref(),
            &mut unmet,
        );
    }
    apply_backend_pref(
        &mut registry.cloud_agents,
        ProviderCategory::CloudAgent,
        flotilla_config.cloud_agent.preference.backend.as_deref(),
        &mut unmet,
    );
    apply_backend_pref(
        &mut registry.ai_utilities,
        ProviderCategory::AiUtility,
        flotilla_config.ai_utility.preference.backend.as_deref(),
        &mut unmet,
    );
    if let Some(impl_name) = flotilla_config.ai_utility.claude.as_ref().and_then(|c| c.implementation.as_deref()) {
        if !registry.ai_utilities.prefer_by_implementation(impl_name) {
            unmet.push((
                ProviderCategory::AiUtility.slug().into(),
                UnmetRequirement::UnknownProviderPreference { category: ProviderCategory::AiUtility, key: impl_name.into() },
            ));
        }
    }
    apply_backend_pref(
        &mut registry.terminal_pools,
        ProviderCategory::TerminalPool,
        flotilla_config.terminal_pool.preference.backend.as_deref(),
        &mut unmet,
    );

    if combined.find_vcs_checkout(VcsKind::Git).is_none() {
        if let Some(descriptor) = factories.vcs.iter().map(|factory| factory.descriptor()).find(|descriptor| descriptor.backend == "git") {
            unmet.push((descriptor.implementation, UnmetRequirement::NoVcsCheckout));
        }
    }

    let repo_slug = combined.repo_slug();

    DiscoveryResult { registry, host_repo_bag: combined, repo_bag, repo_slug, unmet }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;

// ---------------------------------------------------------------------------
// Integration tests for orchestrator functions
// ---------------------------------------------------------------------------

#[cfg(test)]
mod orchestrator_tests {
    use tempfile::tempdir;

    use super::*;
    use crate::detectors;
    use crate::testing::DiscoveryMockRunner;
    use crate::testing::TestConfig;
    use crate::testing::TestEnvVars;
    use flotilla_paths::path_context::ExecutionEnvironmentPath;

    /// Build a DiscoveryMockRunner with git binary available plus
    /// git rev-parse responses for a repo at the given path.
    fn runner_with_git_repo(repo_root: &std::path::Path) -> Arc<DiscoveryMockRunner> {
        Arc::new(
            DiscoveryMockRunner::builder()
                .on_run("git", &["--version"], Ok("git version 2.40.0".into()))
                .on_run("git", &["rev-parse", "--show-toplevel"], Ok(repo_root.to_string_lossy().into_owned()))
                .on_run("git", &["rev-parse", "--is-inside-work-tree"], Ok("true".into()))
                .on_run(
                    "git",
                    &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                    Ok(repo_root.join(".git").to_string_lossy().into_owned()),
                )
                .on_run("git", &["remote"], Ok("origin".into()))
                .on_run("git", &["remote", "get-url", "origin"], Ok("git@github.com:testowner/testrepo.git".into()))
                .build(),
        )
    }

    // Behaviour: an environment's host-scoped providers follow its facts. The same facts reuse
    // the providers already probed; a fact the environment gains is probed and installed.
    #[tokio::test]
    async fn host_scoped_providers_are_probed_again_when_the_environment_facts_change() {
        let dir = tempdir().expect("tempdir");
        let config = TestConfig::new(&dir.path().join("config"));
        let runtime = DiscoveryRuntime::for_process();
        let environment = EnvironmentId::new("host");
        let root = ExecutionEnvironmentPath::new("/");
        let runner: Arc<dyn CommandRunner> = Arc::new(DiscoveryMockRunner::builder().build());
        let cleat_pool = |discovered: &HostScopedDiscovery| {
            let mut registry = ProviderRegistry::new();
            discovered.install(&mut registry, &mut Vec::new());
            registry.terminal_pools.get("cleat").map(|(_, pool)| Arc::clone(pool))
        };

        let without = EnvironmentBag::new();
        let first = runtime.discover_host_scoped(&environment, &without, &config, &root, Arc::clone(&runner)).await;
        assert!(cleat_pool(&first).is_none(), "no cleat binary, no cleat pool");

        let with = EnvironmentBag::new().with(EnvironmentAssertion::binary("cleat", "/usr/bin/cleat"));
        let gained = runtime.discover_host_scoped(&environment, &with, &config, &root, Arc::clone(&runner)).await;
        let pool = cleat_pool(&gained).expect("the gained binary is probed");

        let again = runtime.discover_host_scoped(&environment, &with, &config, &root, runner).await;
        assert!(Arc::ptr_eq(&pool, &cleat_pool(&again).expect("still discovered")), "the same facts reuse the probed pool");
    }

    // A vessel has the same tools on its path as a host, but what reaches a forge, a cloud session or a
    // model is its host's.
    #[tokio::test]
    async fn a_vessel_is_probed_for_its_sessions_and_harnesses_alone() {
        let dir = tempdir().expect("tempdir");
        let config = TestConfig::new(&dir.path().join("config"));
        let root = ExecutionEnvironmentPath::new(dir.path());
        let tools = ["claude", "cleat", "docker"];
        let bag =
            tools.iter().fold(EnvironmentBag::new(), |bag, tool| bag.with(EnvironmentAssertion::binary(*tool, format!("/usr/bin/{tool}"))));
        let runner: Arc<dyn CommandRunner> = Arc::new(DiscoveryMockRunner::builder().build());
        let factories = FactoryRegistry::default_all();

        let host = factories.probe_all(&bag, &config, &root, Arc::clone(&runner)).await;
        let mut vessel = factories.probe_vessel(&bag, &config, &root, Arc::clone(&runner)).await;
        factories.activate_vessel(&mut vessel, &bag, &config, &root, &runner).await;
        let names = |registry: &ProviderRegistry| registry.agent_adapters.ids().map(str::to_owned).collect::<Vec<_>>();

        assert!(!host.cloud_agents.is_empty() && !host.ai_utilities.is_empty(), "these tools reach Claude's services from a host");
        assert!(vessel.cloud_agents.is_empty() && vessel.ai_utilities.is_empty() && vessel.environment_providers.is_empty());
        assert!(vessel.terminal_pools.get("cleat").is_some());
        assert_eq!(names(&vessel), names(&host));
        assert!(!names(&vessel).is_empty());
    }

    #[tokio::test]
    async fn discover_providers_with_git_repo() {
        let dir = tempdir().expect("tempdir");
        let repo_root = dir.path();
        std::fs::create_dir_all(repo_root.join(".git")).expect("create .git");

        let runner = runner_with_git_repo(repo_root);
        let config = TestConfig::new(&dir.path().join("config"));
        let repo_root = ExecutionEnvironmentPath::new(repo_root);

        // Build host bag with git binary assertion
        let host_bag = EnvironmentBag::new()
            .with(EnvironmentAssertion::versioned_binary("git", "/usr/bin/git", "2.40.0"))
            .with(EnvironmentAssertion::binary("wt", "/usr/bin/wt"));

        let repo_dets = detectors::default_repo_detectors();
        let fact_reg = FactoryRegistry::default_all();

        let result = discover_providers(&host_bag, &repo_root, &repo_dets, &fact_reg, &config, runner, &TestEnvVars::default()).await;

        assert!(!result.registry.vcs.is_empty(), "expected a discovered Git VCS provider");

        // The combined bag should have both host assertions (binary) and repo assertions (checkout)
        assert!(result.host_repo_bag.find_binary("git").is_some(), "host binary should be in combined bag");
        assert!(result.host_repo_bag.find_vcs_checkout(VcsKind::Git).is_some(), "repo checkout should be in combined bag");
    }

    #[tokio::test]
    async fn discover_providers_registers_all_vcs() {
        let dir = tempdir().expect("tempdir");
        let repo_root = dir.path();
        std::fs::create_dir_all(repo_root.join(".git")).expect("create .git");

        let runner = runner_with_git_repo(repo_root);
        let config = TestConfig::new(&dir.path().join("config"));
        let repo_root = ExecutionEnvironmentPath::new(repo_root);

        // Host bag with both git and wt binaries
        let host_bag = EnvironmentBag::new()
            .with(EnvironmentAssertion::versioned_binary("git", "/usr/bin/git", "2.40.0"))
            .with(EnvironmentAssertion::binary("wt", "/usr/bin/wt"));

        let repo_dets = detectors::default_repo_detectors();
        let fact_reg = FactoryRegistry::default_all();

        let result = discover_providers(&host_bag, &repo_root, &repo_dets, &fact_reg, &config, runner, &TestEnvVars::default()).await;

        assert!(!result.registry.vcs.is_empty(), "a checkout-scoped VCS provider should be registered");
    }

    #[tokio::test]
    async fn discover_providers_collects_unmet_requirements() {
        let dir = tempdir().expect("tempdir");
        let repo_root = dir.path();
        std::fs::create_dir_all(repo_root.join(".git")).expect("create .git");

        // Runner with NO tool_exists — everything will fail
        let runner: Arc<DiscoveryMockRunner> = Arc::new(DiscoveryMockRunner::builder().build());
        let config = TestConfig::new(&dir.path().join("config"));
        let repo_root = ExecutionEnvironmentPath::new(repo_root);

        // Empty host bag — no binaries detected
        let host_bag = EnvironmentBag::new();
        let repo_dets = detectors::default_repo_detectors();
        let fact_reg = FactoryRegistry::default_all();

        let result = discover_providers(&host_bag, &repo_root, &repo_dets, &fact_reg, &config, runner, &TestEnvVars::default()).await;

        // With no binaries and no assertions, factories should report unmet
        assert!(!result.unmet.is_empty(), "expected unmet requirements when no tools available");
    }

    #[tokio::test]
    async fn checkout_discovery_does_not_infer_forge_identity_from_remotes() {
        let dir = tempdir().expect("tempdir");
        let repo_root = dir.path();
        std::fs::create_dir_all(repo_root.join(".git")).expect("create .git");

        let runner = runner_with_git_repo(repo_root);
        let config = TestConfig::new(&dir.path().join("config"));
        let repo_root = ExecutionEnvironmentPath::new(repo_root);

        // Host bag with git binary
        let host_bag = EnvironmentBag::new().with(EnvironmentAssertion::versioned_binary("git", "/usr/bin/git", "2.40.0"));

        let repo_dets = detectors::default_repo_detectors();
        // Use empty factories — we only care about the bag/slug
        let fact_reg = FactoryRegistry {
            vcs: vec![],
            change_requests: vec![],
            issue_trackers: vec![],
            cloud_agents: vec![],
            ai_utilities: vec![],
            terminal_pools: vec![],
            environment_providers: vec![],
            agent_adapters: vec![],
        };

        let result = discover_providers(&host_bag, &repo_root, &repo_dets, &fact_reg, &config, runner, &TestEnvVars::default()).await;

        // #1770: checkout discovery cannot assign repository identity by probing
        // remotes. Forge assertions must come from Repository intent.
        assert_eq!(result.repo_slug, None);
    }

    #[tokio::test]
    async fn discover_providers_empty_factories() {
        let dir = tempdir().expect("tempdir");
        let repo_root = ExecutionEnvironmentPath::new(dir.path());

        let runner: Arc<DiscoveryMockRunner> = Arc::new(DiscoveryMockRunner::builder().build());
        let config = TestConfig::new(&dir.path().join("config"));

        let host_bag = EnvironmentBag::new();
        let repo_dets: Vec<Box<dyn RepoDetector>> = vec![];
        let fact_reg = FactoryRegistry {
            vcs: vec![],
            change_requests: vec![],
            issue_trackers: vec![],
            cloud_agents: vec![],
            ai_utilities: vec![],
            terminal_pools: vec![],
            environment_providers: vec![],
            agent_adapters: vec![],
        };

        let result = discover_providers(&host_bag, &repo_root, &repo_dets, &fact_reg, &config, runner, &TestEnvVars::default()).await;

        assert!(result.registry.vcs.is_empty());
        assert!(result.registry.change_requests.is_empty());
        assert!(result.registry.issue_trackers.is_empty());
        assert!(result.registry.cloud_agents.is_empty());
        assert!(result.registry.ai_utilities.is_empty());
        assert!(result.registry.terminal_pools.is_empty());
        assert!(result.unmet.is_empty());
        assert!(result.repo_slug.is_none());
    }

    #[tokio::test]
    async fn run_host_detectors_collects_assertions() {
        let runner = Arc::new(DiscoveryMockRunner::builder().on_run("git", &["--version"], Ok("git version 2.40.0".into())).build());

        let host_dets = detectors::default_host_detectors();
        let bag = run_host_detectors(&host_dets, &*runner, &TestEnvVars::default()).await;

        // At minimum, git binary should be detected
        assert!(bag.find_binary("git").is_some(), "host detectors should find git binary");
    }

    #[tokio::test]
    async fn provisioned_host_detection_preserves_all_env_vars_and_adds_binary_assertions() {
        let runner = DiscoveryMockRunner::builder()
            .on_run("codex", &["--version"], Ok("codex-cli 1.2.3".to_string()))
            .on_run("sh", &["-c", "command -v \"$1\"", "flotilla-binary-discovery", "codex"], Ok("/usr/local/bin/codex\n".to_string()))
            .build();
        let env_vars = HashMap::from([
            ("HOME".to_string(), "/home/crew".to_string()),
            ("FLOTILLA_ENVIRONMENT_ID".to_string(), "contained-work".to_string()),
        ]);

        let bag = run_provisioned_host_detectors(&detectors::default_host_detectors(), &runner, &env_vars).await.bag;

        assert_eq!(bag.find_env_var("FLOTILLA_ENVIRONMENT_ID"), Some("contained-work"));
        assert_eq!(bag.find_env_var("HOME"), Some("/home/crew"));
        assert!(bag.find_binary("codex").is_some());
        assert_eq!(
            bag.assertions()
                .iter()
                .filter(|assertion| matches!(assertion, EnvironmentAssertion::EnvVarSet { key, .. } if key == "HOME"))
                .count(),
            1,
            "raw env vars should not be duplicated by env-var detectors"
        );
    }
}

#[cfg(test)]
mod harness_tests {
    use super::*;

    struct Contributing(&'static str);
    impl AgentAdapterFactory for Contributing {
        fn probe(&self, _env: &EnvironmentBag, _runner: Arc<dyn CommandRunner>) -> Option<Arc<dyn flotilla_agent::adapter::AgentAdapter>> {
            None
        }
        fn harness(&self) -> Option<Harness> {
            Some(Harness { adapter: self.0, binary: "contributed-crew", account_access: Some("contributed:account") })
        }
    }

    // Fulfilment probes look for the built-in harnesses and each one an installed
    // adapter contributes; a built-in adapter's own harness is never replaced.
    #[test]
    fn harnesses_are_the_built_in_ones_and_those_adapters_contribute() {
        let mut factories = FactoryRegistry::default_all();
        factories.agent_adapters = vec![Arc::new(Contributing("contributed")), Arc::new(Contributing("codex"))];
        let harnesses = factories.harnesses(&crate::testing::TestEnvVars::new([("FLOTILLA_FLEET_CANARY", "0")]));
        assert_eq!(
            harnesses,
            [
                Harness { adapter: "claude-code", binary: "claude", account_access: Some("claude:subscription") },
                Harness { adapter: "codex", binary: "codex", account_access: Some("codex:login") },
                Harness { adapter: "opencode", binary: "opencode", account_access: Some("opencode:go") },
                Harness { adapter: "contributed", binary: "contributed-crew", account_access: Some("contributed:account") },
            ]
        );
    }
}
