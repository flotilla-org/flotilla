//! In-process daemon implementation.
//!
//! `InProcessDaemon` owns repos, runs refresh loops, executes commands,
//! and broadcasts events — all within the same process.

use flotilla_admission::admission_actions::AdmissionActions;
use flotilla_admission::project_ops::{
    ProjectOperations, ProjectService, RepositoryIndex, RolesReadAt, RolesTaken, StandingRolesNotDeclared,
};
use flotilla_admission::repository_inspection::inspect_project_ops_entries as inspect_operational_entries;
use flotilla_admission::support::{
    canonical_placement_host_ref, ensure_repository_and_default_project_workflow, placement_actuator_host_ref,
};
use flotilla_agent::brief_artifact::BriefArtifactWriter;
use flotilla_observation::sources::{
    ChangeRequestQueryPort, IssueQueryPort, ProviderChangeRequestObservationSource, ProviderIssueObservationSource,
};
use flotilla_provisioning::engine::checkout_actuator::BranchLookupError;
use flotilla_resources::address::{remote_change_request_subject, same_subject};
use flotilla_resources::crew_sessions::{self, CrewSession};
#[cfg(test)]
use flotilla_resources::ProjectSpec;
use flotilla_vcs::forge_credentials::{ForgeCredentialRunner, GitHttpCredentials};
pub use repository_discovery::ProviderBagReads;
use repository_discovery::{discover_repository_change_request_with, DaemonForgeCredentials};
#[cfg(test)]
mod host_registry_tests;
mod host_summary_tests;
mod projection_ports;
mod request_keys;
use flotilla_daemon_api::action_support::empty_repo_identity;
use flotilla_discovery_api::EnvironmentAssertion;
use flotilla_discovery_api::EnvironmentBag;
use flotilla_executor::action_support::{fallback_repo_identity, AddRepoOutcome};
use flotilla_resources::{
    designation_refusal,
    engine_records::{Change, Happened},
    lifecycle_reads::{record_codes, LifecycleReads, RecordSet},
    unreadable, ResumeIntent,
};
use flotilla_schema::{by::asking, reads::carry, By};
use flotilla_store::off_frame;
pub use projection_ports::DecidedAgentSessions;

use flotilla_daemon_api::action_events;
use flotilla_daemon_api::action_namespace;
mod checkout_providers;
mod composed_attentions;
mod convoy_standing;
mod convoy_table;
mod crew_changes_count;
mod crew_table;
pub mod decided;
pub mod github_readers;
pub mod local_host;
pub mod memory_tables;
pub mod sides_heard;
mod vessel_table;
use sides_heard::{Side, SidesHeard};

use flotilla_executor::executor_actions;
use flotilla_muster::People;
use flotilla_projections::projections_actions;

mod change_stream;
pub use change_stream::HOLD as CHANGE_STREAM_HOLD;
mod environment_shell;
mod generation_turnover;
use flotilla_crew::crew_operations::{ConvoySubjects, CrewOperations};
use flotilla_crew::crew_ops::{ConvoyResumeOutcome, CrewRoutingContext, CrewService, CrewTurnDeliveryActuator, MessageAttribution};
use flotilla_crew::ports::WorkCredentialReconciler;

mod image_check;
use checkout_providers::{CheckoutProvider, CheckoutProviders};
use flotilla_admission::project_image_layers;
mod repository_operations;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Weak,
    },
    time::Duration,
};

use async_trait::async_trait;
use flotilla_admission::convoy_admission::PreparedConvoyAdmission;
use flotilla_admission::convoy_admission::{ConvoyAdmission, ConvoyStartTask, StaticFulfilmentDecider};
mod merge_check;
mod repository_discovery;
mod standing_sets;
use flotilla_change_request::ChangeRequestTracker;
use flotilla_protocol::versions::{Interface, VersionRange, Versions};
use flotilla_protocol::{
    commands::RepositoryIdentityChange, qualified_path::QualifiedPath, result_set::Rows, CanonicalHostId, CliListKind, CliListResponse,
    CliListRow, Command, CommandAction, CommandCaller, CommandValue, ConvoyExplanation, CrewCommandContext, DaemonEvent, EnvironmentId,
    FleetHealthResponse, FleetHostRow, FleetListResponse, HostListResponse, HostName, HostProviderStatus, HostProvidersResponse,
    HostStatusResponse, HostSummary, NodeId, NodeInfo, ProviderData, ProviderInfo, QueryCursor, RepoIdentity, RepoInfo,
    RepoProvidersResponse, RepoSummary, ResourceRef, StatusResponse, StreamKey, AGENT_ADAPTER_PROVIDER_CATEGORY,
    TERMINAL_POOL_PROVIDER_CATEGORY,
};
use flotilla_resources::{
    convoy::engine::standing_name,
    convoy_notes::NotePatch,
    convoy_reads::{self, ConvoyRead},
    convoy_records::ConvoyRecord,
    host_direct_environment_name, observed_change_request_subjects, ChangeRequest as ResourceChangeRequest,
    CheckoutSpec as ResourceCheckoutSpec, Clock, ConvoyRepositorySpec, CredentialConsumer, CredentialGrant, CredentialSource,
    CredentialSpec, DeclaredRole, Forge, ForgeKind, Host as ResourceHost, InputMeta, IssueSourceResolution, IssueSourceUnavailable,
    LandingCredentialScope, ObservedChangeRequestState, Project, ReadResourceObject, Repository, RepositoryIdentity, RepositoryKey,
    RepositorySpec, ResourceError, ResourceObject, ResourceProvenance, StandingAdmission, SystemClock, TurnDeliveryRung, WorkflowTemplate,
    WorkflowTemplateSpec,
};
#[cfg(test)]
use flotilla_resources::{terminal_session_name, ConditionValue};
use flotilla_store::keyed_table::KeyedTable;
use flotilla_store::kind_ports::{ApplyMeta, KindKeyed, KindListed};
use flotilla_store::resolve_project_issue_sources;
use futures::{FutureExt, StreamExt};
pub use image_check::{check_image, image_build_report, ImageCheckReads, ImageCheckSources};
use tokio::sync::{broadcast, Mutex, RwLock};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

use crate::conversations::Conversations;
use crate::host_identity::resolve_local_environment_state_dir;
use crate::host_identity::resolve_local_host_id;
use crate::host_identity::resolve_local_node_id;
use crate::host_identity::resolve_or_create_environment_id;
use crate::host_identity::resolve_or_create_remote_environment_id;
use crate::host_identity::resolve_or_create_remote_host_id;
use crate::model::repo_name;
use crate::model::RepoModel;
use crate::proven::Proven;
use crate::repo_state::RepoRootState;
use crate::repo_state::RepoState;
use crate::repository_inspection::GitRepositoryInspector;
use flotilla_admission::repository_inspection::RepositoryContinuity;
use flotilla_admission::repository_inspection::RepositoryInspection;
use flotilla_admission::repository_inspection::RepositoryInspector;
use flotilla_admission::standing::{StandingConvoyAdmission, StandingConvoyBackingInspector};
use flotilla_cloud_agent::RepoCriteria;
use flotilla_config::ConfigStore;
use flotilla_config::StaticEnvironmentConfig;
use flotilla_crew::leaf_engine::LeafSubscriptionTable;
use flotilla_daemon_api::daemon::{DaemonHandle, QuerySubscription};
use flotilla_daemon_api::event_sink::BroadcastEventSink;
use flotilla_daemon_api::event_sink::EventSink;
use flotilla_discovery::discover_checkout_with_host_scoped;
use flotilla_discovery::environment_manager::EnvironmentManager;
use flotilla_discovery::environment_manager::ResolvedEnvironment;
use flotilla_discovery::environments::{EnvironmentLifecycle, Environments};
use flotilla_discovery::registry::ProviderRegistry;
use flotilla_discovery::rerun_host_detectors;
use flotilla_discovery::DiscoveryResult;
use flotilla_discovery::DiscoveryRuntime;
use flotilla_engine_convoys::{convoy_engine::ConvoyEngine, convoy_records::EngineConvoyRecords, convoys::Convoys};
use flotilla_engine_messages::records::MessageRecords;
use flotilla_engine_store::store::StoreError;
use flotilla_environment::environment::EnvironmentHandle;
use flotilla_issue_tracker::IssueProvider;
use flotilla_paths::path_context::{canonical_or_original, ExecutionEnvironmentPath};
use flotilla_projections::aggregator_projection::AggregatorProjectionState;
use flotilla_projections::fleet::FleetService;
use flotilla_projections::host_registry::HostCounts;
use flotilla_provider_runtime::host_environment::{HostEnvironment, HostSupply};
use flotilla_provider_runtime::ssh_runner::SshCommandRunner;
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandRunner;
use flotilla_provider_runtime::EnvVars;
use flotilla_resources::checkout_path::checkout_path;
use flotilla_resources::default_branch_lookups::DefaultBranchLookups;
use flotilla_resources::discovered_checkouts::DiscoveredCheckouts;

struct ProviderChangeRequestQueryPort {
    forge_reads: flotilla_observation::forge_observation::ForgeReads,
    bag_reads: ProviderBagReads,
    config: Arc<ConfigStore>,
    discovery: Arc<DiscoveryRuntime>,
    environment_manager: Arc<EnvironmentManager>,
    local_environment_id: EnvironmentId,
    /// The engine's clones, where merges are judged, and the VCS for each.
    lifecycle_reads: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
    checkout_vcs: Arc<dyn flotilla_vcs::vcs::CheckoutVcsResolver>,
}

#[derive(bon::Builder)]
struct HostIssueProviderLease {
    bag: EnvironmentBag,
    runner: Arc<dyn CommandRunner>,
    config: serde_json::Value,
    provider: Weak<dyn IssueProvider>,
}

struct ProviderIssueQueryPort {
    forge_reads: flotilla_observation::forge_observation::ForgeReads,
    host_providers: Mutex<HashMap<flotilla_protocol::IssueSource, HostIssueProviderLease>>,
    repositories: Arc<dyn KindListed<Repository>>,
    projects: Arc<dyn KindListed<Project>>,
    bag_reads: ProviderBagReads,
    config: Arc<ConfigStore>,
    discovery: Arc<DiscoveryRuntime>,
    environment_manager: Arc<EnvironmentManager>,
    local_environment_id: EnvironmentId,
    provisioning_namespace: Arc<std::sync::RwLock<String>>,
}

#[async_trait]
impl IssueQueryPort for ProviderIssueQueryPort {
    async fn provider_for_source(&self, source: &flotilla_protocol::IssueSource) -> Result<Arc<dyn IssueProvider>, String> {
        let namespace = action_namespace::provisioning_namespace(&self.provisioning_namespace);
        let source = flotilla_resources::normalize_issue_source(source);
        // Project bindings choose portable sources; local checkout presence never
        // changes which provider or credential can serve that source.
        let projects = self.projects.definitions(&namespace).await.map_err(|error| error.to_string())?;
        let mut selected_source = source.clone();
        for project in projects {
            if let IssueSourceResolution::Available { bindings } =
                resolve_project_issue_sources(&*self.repositories, &namespace, &project.spec).await
            {
                if let Some(binding) = bindings.into_iter().find(|binding| binding.source == source) {
                    selected_source = binding.source;
                    break;
                }
            }
        }
        let declared =
            self.repositories.listed(&namespace).await.map_err(|error| error.to_string())?.into_iter().map(|source| source.object).find(
                |repository| {
                    repository.spec.issue_source_forge().is_some_and(|forge| {
                        flotilla_resources::normalize_issue_source(&flotilla_protocol::IssueSource {
                            service: forge.service_url,
                            scope: forge.repository,
                        }) == selected_source
                    })
                },
            );
        let bag = match declared {
            Some(repository) => {
                // Issue bindings can keep their canonical forge when a mirror
                // becomes the live checkout transport. Scope a copy of provider
                // intent to the source; do not rewrite the stored Repository.
                let live_source = repository.spec.forge().map(|forge| {
                    flotilla_resources::normalize_issue_source(&flotilla_protocol::IssueSource {
                        service: forge.service_url.clone(),
                        scope: forge.repository.clone(),
                    })
                });
                let intent = if live_source.as_ref() == Some(&selected_source) {
                    repository.spec
                } else {
                    repository.spec.update_remotes(format!(
                        "{}/{}",
                        selected_source.service.trim_end_matches('/'),
                        selected_source.scope
                    ))?
                };
                repository_discovery::repository_provider_bag(
                    &self.bag_reads,
                    &self.config,
                    &self.environment_manager,
                    &self.local_environment_id,
                    &namespace,
                    &intent,
                )
                .await?
            }
            None => {
                // Explicit Project bindings can name a forge source without a
                // Repository member. Use the same forge construction and
                // credential selection as repository-backed bindings.
                match RepositorySpec::remote(format!("{}/{}", selected_source.service.trim_end_matches('/'), selected_source.scope)) {
                    Ok(intent) => {
                        repository_discovery::repository_provider_bag(
                            &self.bag_reads,
                            &self.config,
                            &self.environment_manager,
                            &self.local_environment_id,
                            &namespace,
                            &intent,
                        )
                        .await?
                    }
                    Err(_) => self
                        .environment_manager
                        .environment_bag(&self.local_environment_id)
                        .ok_or_else(|| format!("environment not found: {}", self.local_environment_id))?,
                }
            }
        };
        let runner = self
            .environment_manager
            .environment_runner(&self.local_environment_id)
            .ok_or_else(|| format!("environment runner not found: {}", self.local_environment_id))?;
        let reader = self.discovery.observation_credentials.require_for_bag(runner.as_ref(), &namespace, &bag).await?;
        let (bag, runner) = (reader.assert_in(bag), reader.runner(&runner));
        // Source observers retain a strong lease. Re-resolving a host-only
        // capability must not recreate its ETag cache while that lease lives.
        // Environment or configuration changes invalidate the old capability.
        let config = serde_json::to_value(self.config.load_config()).map_err(|error| error.to_string())?;
        let mut host_providers = self.host_providers.lock().await;
        host_providers.retain(|_, lease| lease.provider.strong_count() > 0);
        if let Some(lease) = host_providers.get(&source) {
            if lease.bag.assertions() == bag.assertions() && Arc::ptr_eq(&lease.runner, &runner) && lease.config == config {
                if let Some(provider) = lease.provider.upgrade() {
                    return Ok(provider);
                }
            }
        }
        host_providers.remove(&source);
        let probe_root = ExecutionEnvironmentPath::new(self.config.base_path().as_ref());
        for factory in &self.discovery.factories.issue_trackers {
            if let Ok(provider) = factory.probe(&bag, &self.config, &probe_root, Arc::clone(&runner)).await {
                if provider.supports(&source) {
                    let provider: Arc<dyn IssueProvider> = Arc::new(flotilla_observation::forge_observation::ObservedIssueProvider {
                        inner: provider,
                        reads: {
                            let mut reads = self.forge_reads.clone();
                            reads.namespace = namespace.clone();
                            reads.credential = reader.credential().map(str::to_owned);
                            reads
                        },
                    });
                    host_providers.insert(
                        source.clone(),
                        HostIssueProviderLease::builder()
                            .bag(bag.clone())
                            .runner(runner.clone())
                            .config(config.clone())
                            .provider(Arc::downgrade(&provider))
                            .build(),
                    );
                    return Ok(provider);
                }
            }
        }
        Err(format!("no issue provider available for {} {}", source.service, source.scope))
    }
}

#[async_trait]
impl ChangeRequestQueryPort for ProviderChangeRequestQueryPort {
    async fn discover_repository_change_request(
        &self,
        namespace: &str,
        repository: &RepositorySpec,
    ) -> Result<Arc<dyn ChangeRequestTracker>, String> {
        discover_repository_change_request_with(
            &self.forge_reads,
            &self.bag_reads,
            &self.config,
            &self.discovery,
            &self.environment_manager,
            &self.local_environment_id,
            namespace,
            repository,
        )
        .await
    }

    async fn reading_credential(&self, namespace: &str, service: &str, scope: &str) -> Result<Option<String>, String> {
        let subject = flotilla_discovery::observation_credentials::ReadSubject::builder()
            .namespace(namespace)
            .service(service)
            .repository(scope)
            .build();
        Ok(self.discovery.observation_credentials.reader(&subject).await?.credential().map(str::to_owned))
    }

    fn merge_check(&self, repository: &RepositorySpec) -> Arc<dyn flotilla_change_request::MergeCheck> {
        Arc::new(merge_check::ManagedCloneMergeCheck {
            lifecycle_reads: Arc::clone(&self.lifecycle_reads),
            vcs: Arc::clone(&self.checkout_vcs),
            repository: repository.key(),
        })
    }
}

fn static_ssh_environment_id(config_key: &str) -> EnvironmentId {
    let encoded = hex::encode(config_key);
    let suffix = if encoded.is_empty() { "empty".to_string() } else { encoded };
    // Remote direct environments do not have a persisted remote identity yet.
    // Use a deterministic temporary id encoded directly from the daemon.toml
    // entry key bytes so distinct legal config keys remain injective in this tranche.
    EnvironmentId::new(format!("static-ssh-{suffix}"))
}

use flotilla_projections::read_projections;
#[cfg(test)]
mod read_projection_tests;
#[cfg(test)]
mod repository_lifecycle_tests;
#[cfg(test)]
mod tests;

#[derive(Default)]
struct StaticEnvVars {
    vars: HashMap<String, String>,
}

impl StaticEnvVars {
    fn from_bag(bag: &EnvironmentBag) -> Self {
        let mut vars = HashMap::new();
        for assertion in bag.assertions() {
            if let EnvironmentAssertion::EnvVarSet { key, value } = assertion {
                vars.insert(key.clone(), value.clone());
            }
        }
        Self { vars }
    }
}

impl EnvVars for StaticEnvVars {
    fn get(&self, key: &str) -> Option<String> {
        self.vars.get(key).cloned()
    }
}

async fn load_env_vars(runner: &dyn CommandRunner, cwd: &Path) -> HashMap<String, String> {
    let Ok(output) = runner.run("env", &[], cwd, &ChannelLabel::Default).await else {
        return HashMap::new();
    };

    output
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            Some((key.to_string(), value.to_string()))
        })
        .collect()
}

/// What an SSH host's `hosts.toml` entry declares about its capacity
/// (#3793) and tenancy (#4002); a static SSH environment declares neither.
#[derive(Clone, Debug, Default)]
struct SshHostDeclaration {
    max_vessels: Option<u32>,
    units: BTreeMap<String, u32>,
    single_tenant: bool,
}

const STATIC_SSH_REGISTRATION_TIMEOUT: Duration = Duration::from_secs(5);

/// An SSH environment this daemon's configuration names. One that could not be registered when the
/// daemon started is registered at a later look at it (#5446).
pub struct SshEnvironment {
    config_key: String,
    environment: StaticEnvironmentConfig,
    /// A host that takes crews (`hosts.toml`), not an environment of `daemon.toml`.
    host_direct: bool,
    multiplex: bool,
    declaration: SshHostDeclaration,
    /// The environment it is registered as, once it is.
    registered: std::sync::Mutex<Option<EnvironmentId>>,
    /// One look at a time registers it or detects its tools.
    looking: Mutex<()>,
    /// Told as an operator's refresh has detected its tools again.
    redetected: tokio::sync::Notify,
}

impl SshEnvironment {
    pub fn config_key(&self) -> &str {
        &self.config_key
    }

    /// Whether it is Host `name`, shown as `display_name`: by the host's own ID once it is
    /// registered, and until then by the name the configuration expects of it.
    pub fn is_host(&self, name: &str, display_name: &str) -> bool {
        match self.registered() {
            Some(id) => id.as_str() == host_direct_environment_name(name),
            None => self.environment.display_name.as_deref() == Some(display_name),
        }
    }

    /// The environment it is registered as, once it is.
    pub fn registered(&self) -> Option<EnvironmentId> {
        self.registered.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Returns once an operator's refresh has detected its tools again.
    pub async fn redetected(&self) {
        self.redetected.notified().await;
    }

    async fn register(&self, environment_manager: &EnvironmentManager, discovery: &DiscoveryRuntime) -> Result<EnvironmentId, String> {
        let id = register_static_ssh_direct_environment(environment_manager, discovery, self).await?;
        *self.registered.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(id.clone());
        Ok(id)
    }

    /// Everything a host's detectors read of its environment, and what they find.
    async fn detect(
        &self,
        discovery: &DiscoveryRuntime,
        runner: &dyn CommandRunner,
        remote_env: &StaticEnvVars,
        before: &EnvironmentBag,
    ) -> EnvironmentBag {
        let bag = rerun_host_detectors(&discovery.host_detectors, runner, remote_env, before).await;
        match &self.environment.display_name {
            Some(name) => bag.with(EnvironmentAssertion::env_var("DISPLAY_NAME", name)),
            None => bag,
        }
    }

    async fn environment_variables(&self, runner: &dyn CommandRunner) -> Result<StaticEnvVars, String> {
        let vars = tokio::time::timeout(STATIC_SSH_REGISTRATION_TIMEOUT, load_env_vars(runner, Path::new("/"))).await.unwrap_or_default();
        if vars.is_empty() {
            return Err(format!("{} did not list its environment variables", self.environment.hostname));
        }
        Ok(StaticEnvVars { vars })
    }
}

async fn register_static_ssh_direct_environment(
    environment_manager: &EnvironmentManager,
    discovery: &DiscoveryRuntime,
    ssh: &SshEnvironment,
) -> Result<EnvironmentId, String> {
    let SshEnvironment { config_key, environment, host_direct, multiplex, declaration, .. } = ssh;
    let fallback_env_id = static_ssh_environment_id(config_key);
    let destination = flotilla_config::ssh_destination(&environment.hostname, environment.user.as_deref());
    let host_environment =
        host_environment(&environment.supplies).map_err(|error| format!("host configuration error for {config_key}: {error}"))?;
    host_environment
        .check_account_state(&discovery.factories.account_variables())
        .map_err(|error| format!("host configuration error for {config_key}: {error}"))?;
    let runner = Arc::new(
        SshCommandRunner::new(destination.clone(), *multiplex, Arc::clone(&discovery.runner)).with_environment(host_environment.clone()),
    );
    tokio::time::timeout(STATIC_SSH_REGISTRATION_TIMEOUT, runner.run("true", &[], Path::new("/"), &ChannelLabel::Default))
        .await
        .map_err(|_| format!("ssh preflight timed out for {}", environment.hostname))?
        .map_err(|err| format!("ssh preflight failed for {}: {err}", environment.hostname))?;
    let remote_env = ssh.environment_variables(&*runner).await?;
    let host_id = resolve_or_create_remote_host_id(&*runner, &remote_env).await?;
    let env_id = if *host_direct {
        let host_id = host_id.as_ref().ok_or_else(|| format!("SSH host {} has no writable stable host identity", environment.hostname))?;
        EnvironmentId::new(host_direct_environment_name(host_id.as_str()))
    } else {
        resolve_or_create_remote_environment_id(&*runner, &remote_env, fallback_env_id).await?
    };
    let env_bag = ssh.detect(discovery, &*runner, &remote_env, &EnvironmentBag::new()).await;
    environment_manager.register_direct_environment(env_id.clone(), runner, env_bag, host_id)?;
    environment_manager.set_direct_environment_host_environment(&env_id, host_environment)?;
    if *host_direct {
        environment_manager.set_direct_environment_ssh_destination(&env_id, destination)?;
    }
    environment_manager.set_direct_environment_declaration(
        &env_id,
        declaration.max_vessels,
        declaration.units.clone(),
        declaration.single_tenant,
    )?;
    Ok(env_id)
}

/// #3722: a host's declared supplies, validated for its SSH runner.
fn host_environment(supplies: &[flotilla_config::HostSupply]) -> Result<HostEnvironment, String> {
    HostEnvironment::new(
        supplies
            .iter()
            .map(|supply| HostSupply {
                name: supply.name.clone(),
                path: supply.path.clone(),
                env: supply.env.iter().map(|(name, value)| (name.clone(), value.clone())).collect(),
            })
            .collect(),
    )
}

/// The SSH environments `config` names, and whether `hosts.toml` was read: where it was not, a host
/// that is not among them may still be named there.
fn configured_ssh_environments(config: &ConfigStore) -> (Vec<Arc<SshEnvironment>>, bool) {
    let daemon_config = match config.load_daemon_config() {
        Ok(config) => config,
        Err(err) => {
            warn!(%err, "failed to load daemon config for static SSH environments; continuing with local startup only");
            return (Vec::new(), false);
        }
    };
    let named = |config_key: &str, environment, host_direct, multiplex, declaration| {
        Arc::new(SshEnvironment {
            config_key: config_key.to_owned(),
            environment,
            host_direct,
            multiplex,
            declaration,
            registered: Default::default(),
            looking: Mutex::new(()),
            redetected: Default::default(),
        })
    };
    let mut named_environments: Vec<_> = daemon_config
        .environments
        .iter()
        .map(|(config_key, environment)| named(config_key, environment.clone(), false, true, SshHostDeclaration::default()))
        .collect();
    let hosts_read = match config.load_hosts_file() {
        Ok(hosts) => {
            let read = hosts.is_some();
            let hosts = hosts.unwrap_or_default();
            for (label, remote) in hosts.hosts.iter().filter(|(_, host)| host.ssh_host) {
                let environment = StaticEnvironmentConfig {
                    hostname: remote.hostname.clone(),
                    user: remote.user.clone(),
                    display_name: Some(remote.expected_host_name.clone()),
                    flotilla_command: None,
                    supplies: remote.supplies.clone(),
                };
                let declaration = SshHostDeclaration {
                    max_vessels: remote.max_vessels,
                    units: remote.units.clone(),
                    single_tenant: remote.single_tenant,
                };
                named_environments.push(named(label, environment, true, hosts.resolved_ssh_multiplex(label), declaration));
            }
            read
        }
        Err(err) => {
            warn!(%err, "failed to load SSH hosts");
            false
        }
    };
    (named_environments, hosts_read)
}

async fn forge_for_remote(
    forges: &dyn KindListed<Forge>,
    namespace: &str,
    remote: &str,
) -> Result<Option<flotilla_resources::ForgeSpec>, String> {
    let forges = forges.definitions(namespace).await.map_err(|error| error.to_string())?;
    let mut matching = Vec::new();
    for forge in forges {
        if forge.spec.repository_path(remote)?.is_some() {
            if forge.metadata.name != forge.spec.forge_id {
                return Err(format!("Forge {} must use its forge_id as its resource name", forge.metadata.name));
            }
            matching.push(forge.spec);
        }
    }
    if matching.len() > 1 {
        return Err("repository remote matches multiple Forge definitions".into());
    }
    Ok(matching.into_iter().next())
}

/// The local environment's runner, whose Git signs in to each forge as the daemon's identity for it.
fn with_forge_identities(runner: Arc<dyn CommandRunner>, forge_credentials: &Arc<dyn GitHttpCredentials>) -> Arc<dyn CommandRunner> {
    Arc::new(ForgeCredentialRunner::new(runner, Arc::clone(forge_credentials)))
}

#[allow(clippy::too_many_arguments)]
async fn discover_vcs_for_checkout(
    environment_manager: &EnvironmentManager,
    discovery: &DiscoveryRuntime,
    config: &ConfigStore,
    local_environment_id: &EnvironmentId,
    environment_id: &EnvironmentId,
    checkout_path: &Path,
    repository_url: Option<&str>,
    forge_credentials: &Arc<dyn GitHttpCredentials>,
) -> Result<CheckoutProvider, String> {
    let mut runner = environment_manager
        .environment_runner(environment_id)
        .ok_or_else(|| format!("command runner unavailable for environment {environment_id}"))?;
    // The daemon's forge identities live in this host's files; Git elsewhere cannot read them.
    if environment_id == local_environment_id {
        runner = with_forge_identities(runner, forge_credentials);
    }
    let host_bag = environment_manager
        .environment_bag(environment_id)
        .ok_or_else(|| format!("discovery environment unavailable: {environment_id}"))?;
    let remote_env = StaticEnvVars::from_bag(&host_bag);
    let env: &dyn EnvVars = if environment_id == local_environment_id { &*discovery.env } else { &remote_env };
    let checkout = ExecutionEnvironmentPath::new(checkout_path);
    let mut bag = host_bag;
    for detector in &discovery.repo_detectors {
        bag = bag.extend(detector.detect(&checkout, &*runner, env).await);
    }
    // A path not yet cloned has no remote to detect; its record names the repository it is for.
    if bag.remote_hosts().is_empty() {
        if let Some(remote) = repository_url.and_then(|url| flotilla_vcs::providers::detection::remote_assertion(url, "origin")) {
            bag = bag.with(remote);
        }
    }
    let mut unmet = Vec::new();
    for factory in &discovery.factories.vcs {
        match factory.probe(&bag, config, &checkout, Arc::clone(&runner)).await {
            Ok(provider) => return Ok(CheckoutProvider { descriptor: factory.descriptor(), vcs: provider }),
            Err(requirements) => unmet.extend(requirements),
        }
    }
    Err(format!("no VCS provider discovered for {} in {environment_id}: {unmet:?}", checkout.as_path().display()))
}

#[allow(clippy::too_many_arguments)]
pub async fn discover_repo_for_environment(
    environment_manager: &EnvironmentManager,
    discovery: &DiscoveryRuntime,
    config: &ConfigStore,
    bag_reads: &ProviderBagReads,
    namespace: &str,
    local_environment_id: &EnvironmentId,
    environment_id: &EnvironmentId,
    repo_path: &Path,
    repository_spec: Option<&RepositorySpec>,
) -> Result<DiscoveryResult, String> {
    let environment_bag =
        environment_manager.environment_bag(environment_id).ok_or_else(|| format!("environment not found: {environment_id}"))?;
    let runner =
        environment_manager.environment_runner(environment_id).ok_or_else(|| format!("environment runner not found: {environment_id}"))?;
    let mut host_bag = environment_bag.clone();
    if let Some(spec) = repository_spec {
        host_bag =
            repository_discovery::repository_provider_bag(bag_reads, config, environment_manager, environment_id, namespace, spec).await?;
    }
    let ee_path = ExecutionEnvironmentPath::new(repo_path);
    let remote_env = StaticEnvVars::from_bag(&host_bag);
    let env: &dyn EnvVars = if environment_id == local_environment_id { &*discovery.env } else { &remote_env };

    // Host-scoped providers are probed from the environment's own facts, never a repository's.
    let host_scoped = discovery.discover_host_scoped(environment_id, &environment_bag, config, &ee_path, Arc::clone(&runner)).await;
    Ok(discover_checkout_with_host_scoped(
        &host_bag,
        &ee_path,
        &discovery.repo_detectors,
        &discovery.factories,
        config,
        runner,
        env,
        &host_scoped,
    )
    .await)
}

use flotilla_resources::definition_provenance::SUPERSEDED_BY_ANNOTATION;

/// The caller crew verb work that is not a command counts for when whoever sent it names none.
const COMMANDS: &str = "commands";

/// How many events a slow client may fall behind by. What one that lags has missed, a command's steps
/// among it, is not told again, so this is well above what a client that keeps up needs.
const EVENTS: usize = 256;

/// The caller the daemon's composition and its runtime's start read as.
pub const DAEMON_STARTUP: &str = "daemon startup";

/// The blobs this host holds in its own tiers.
#[async_trait]
pub trait HeldBlobs: Send + Sync {
    /// `digest`'s bytes, if this host's tiers hold them; never asked of another host in turn.
    async fn held(&self, digest: &str) -> Result<Option<Vec<u8>>, String>;
}

/// The environment providers this host serves now.
pub trait ServedProviders: Send + Sync {
    fn provider(&self, instance: &str) -> Option<Arc<dyn flotilla_environment::environment::EnvironmentProvider>>;
}

/// What [`SessionLogReads::list`] answers: the stores' threads, and the crews not being saved.
pub type SessionLogsListed = (Vec<flotilla_protocol::SessionLogListing>, Vec<flotilla_protocol::SessionLogUnsaved>);

/// The session logs shipped to the fleet's stores, and the turns of a seat's conversation (#4960,
/// #4971): the runtime's, which holds the stores and follows the crews it runs.
#[async_trait]
pub trait SessionLogReads: Send + Sync {
    /// The threads the stores hold, and the crews running on this host whose logs it is not
    /// saving; with `convoy`, only its sessions' and its crews.
    async fn list(&self, convoy: Option<&str>) -> Result<SessionLogsListed, String>;
    /// A page of `harness`'s thread `thread` from cursor `from`; with `convoy`, only a thread its
    /// sessions ran.
    async fn read(
        &self,
        harness: &str,
        thread: &str,
        from: Option<&str>,
        convoy: Option<&str>,
    ) -> Result<flotilla_protocol::SessionLogPage, String>;
    /// The last `count` turns of the conversation seat `role` of convoy `convoy` holds: its newest
    /// identified session's thread, from the live thread while its crew runs here, else from the
    /// shipped log. None when no session of the seat names a thread.
    async fn recent_turns(&self, convoy: &str, role: &str, count: usize) -> Result<Option<RecentTurns>, String>;
}

/// The last turns of a seat's conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentTurns {
    pub harness: String,
    pub thread: String,
    /// Read from the live thread, not the shipped log.
    pub live: bool,
    pub turns: Vec<RecentTurn>,
}

/// One turn: who spoke (`user` or `assistant`), what they said, and when, as the harness wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentTurn {
    pub speaker: String,
    pub text: String,
    pub at: Option<String>,
}

/// How long a convoy start waits for its project's home: to be reached, and once reached, to hear
/// from the homes it links. A start whose home is not reached within it is refused, saying so.
pub const START_HOME_WAIT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingConvoyTarget {
    pub home: HostName,
    pub node_id: NodeId,
    pub namespace: String,
    pub record_name: String,
    pub last_seen_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl ExistingConvoyTarget {
    pub fn unreachable_message(&self, cause: &str) -> String {
        convoy_home_unreachable_message(&self.namespace, &self.record_name, &self.home, self.last_seen_at, cause)
    }
}

fn convoy_home_unreachable_message(
    namespace: &str,
    record_name: &str,
    home: &HostName,
    last_seen_at: Option<chrono::DateTime<chrono::Utc>>,
    cause: &str,
) -> String {
    let last_seen = last_seen_at.map_or_else(|| "unknown".to_string(), |timestamp| timestamp.to_rfc3339());
    format!(
        "convoy {namespace}/{record_name} is homed at {home}, last seen {last_seen}; home is unreachable: {cause}. \
         Break glass: on {home}, run flotilla convoy abandon {record_name} --reason <why>"
    )
}

#[async_trait::async_trait]
impl flotilla_vcs::vcs::CheckoutVcsResolver for InProcessDaemon {
    async fn vcs_for(&self, environment: Option<&EnvironmentId>, path: &Path) -> Result<Arc<dyn flotilla_vcs::vcs::Vcs>, String> {
        self.vcs_for_checkout(environment.unwrap_or(&self.local_environment_id), path).await
    }

    async fn vcs_for_env_ref(&self, env_ref: &str, path: &Path) -> Result<Arc<dyn flotilla_vcs::vcs::Vcs>, String> {
        self.checkout_providers.vcs_for_env_ref(env_ref, path).await
    }
}

const ENVIRONMENT_ADOPTION_DEADLINE: std::time::Duration = std::time::Duration::from_secs(120);

pub struct InProcessDaemon(Proven<DaemonState>);

impl std::ops::Deref for InProcessDaemon {
    type Target = DaemonState;

    fn deref(&self) -> &DaemonState {
        &self.0
    }
}

/// What an [`InProcessDaemon`] holds.
pub struct DaemonState {
    change_stream_rounds: change_stream::Rounds,
    decided_store: Arc<flotilla_engine_store::stream::Service>,
    /// How far the views this daemon's reads are answered from have reached.
    reached: Arc<dyn flotilla_resources::reached::Reached>,
    /// The views every reader reads, built from the decided log.
    views: flotilla_engine_store::views::Views,
    /// How far behind each home's commits the views are.
    views_metrics: Arc<flotilla_store::load_metrics::ViewsLoadMetrics>,
    /// The decided store's holds as load metrics: each lock's wait and time held, as a read or a write.
    decided_store_metrics: Arc<flotilla_store::load_metrics::StoreLoadMetrics>,
    change_request_branches: std::sync::OnceLock<Arc<dyn flotilla_resources::engine_records::ChangeRequestBranches>>,
    /// The forge observations' records (ChangeRequest and Issue), whose changes wake the aggregator.
    observation_records: std::sync::OnceLock<Arc<dyn flotilla_resources::engine_records::KindRecords<flotilla_resources::ChangeRequest>>>,
    /// Which home writes each record: work about one is asked of its owner.
    owners: Arc<dyn flotilla_resources::ownership::Owners>,
    /// The way to another home, once the runtime installs it.
    owner_calls: std::sync::OnceLock<Arc<dyn crate::owner_calls::OwnerCalls>>,
    /// The fleet `daemon.toml` names, once the runtime reads it (#4980).
    fleet_name: std::sync::OnceLock<String>,
    /// The versions this daemon speaks, where those are not this build's.
    versions: std::sync::OnceLock<Versions>,
    /// The blobs this host holds, read for another host, once the runtime installs its store.
    held_blobs: std::sync::OnceLock<Arc<dyn HeldBlobs>>,
    /// The providers this host serves, once the runtime has composed them.
    served_providers: std::sync::OnceLock<Arc<dyn ServedProviders>>,
    /// The shipped session logs and the seats' turns, once the runtime installs its reader.
    session_logs: std::sync::OnceLock<Arc<dyn SessionLogReads>>,
    /// The agent sessions' conversations, once the runtime installs its reader.
    conversations: std::sync::OnceLock<Arc<dyn Conversations>>,
    /// What admits a message at its receiver's home; the crew refers to it weakly.
    message_publisher: std::sync::OnceLock<Arc<dyn flotilla_crew::leaf_engine::ResourceIntentPublisher>>,
    /// The engine's provisioning readings (#3629 layer 4), installed with the decided store's
    /// provisioning homes; none before.
    lifecycle_reads: Arc<flotilla_projections::ports::LateLifecycleReads>,
    /// The account kinds' records (#3824 layer 1): the engine's.
    accounts: Arc<dyn flotilla_resources::account_access::AccountRecords>,
    /// The Host records, the planners' Host port (#4413): the engine's.
    hosts: Arc<flotilla_provisioning::engine::hosts::EngineHosts>,
    forges: Arc<dyn flotilla_resources::forge_records::ForgeRecords>,
    repositories: Arc<dyn flotilla_resources::repository_records::RepositoryRecords>,
    artifacts: Arc<dyn flotilla_resources::artifact_records::ArtifactRecords>,
    projects: Arc<dyn flotilla_resources::project_records::ProjectRecords>,
    repository_observations: Arc<dyn flotilla_resources::repository_records::RepositoryObservations>,
    credentials: Arc<dyn flotilla_resources::credential_records::CredentialRecords>,
    manifest_roots: Arc<dyn flotilla_resources::manifest_roots::ManifestRoots>,
    /// The forge observers, which write only what they observe once the engine's observation records are installed.
    change_request_observer: flotilla_observation::change_request_observer::ChangeRequestRefresher,
    issue_observer: flotilla_observation::issue_observer::IssueRefresher,
    /// Which home observes each forge source: every reader of it shares the elections it holds.
    forge_ownership: flotilla_observation::forge_observation::SourceOwnership,
    /// The crew commands running, which a stop waits for: each writes this daemon's store.
    crew_commands: tokio_util::task::TaskTracker,
    repos: Arc<RwLock<HashMap<flotilla_protocol::RepoIdentity, RepoState>>>,
    repo_order: RwLock<Vec<flotilla_protocol::RepoIdentity>>,
    event_source: Arc<BroadcastEventSink>,
    event_sink: Arc<dyn EventSink>,
    config: Arc<ConfigStore>,
    next_command_id: AtomicU64,
    node_id: NodeId,
    host_name: HostName,
    #[cfg(test)]
    change_request_observation_source: Arc<ProviderChangeRequestObservationSource>,
    host_registry: flotilla_projections::host_registry::HostRegistry,
    sides_heard: SidesHeard,
    /// The other homes linked now, for whatever waits on a home's route.
    linked_homes: tokio::sync::watch::Sender<std::collections::BTreeSet<NodeId>>,
    /// The homes the fleet's designation lists, while every one of them is known.
    fleet_homes: tokio::sync::watch::Sender<Option<std::collections::BTreeSet<String>>>,
    /// The Tender instance of the account this daemon runs as, once Tender has said.
    own_instance: std::sync::Mutex<Option<String>>,
    /// The fleet's people as Muster has them (#5370).
    fleet_people: Arc<People>,
    local_environment_id: EnvironmentId,
    environment_manager: Arc<EnvironmentManager>,
    turnover_report: Mutex<Option<flotilla_terminal::generation::RollReport>>,
    pool_turnovers: Vec<flotilla_discovery::generation_turnover::PoolTurnover>,
    environment_adoption: tokio::sync::watch::Sender<bool>,
    /// Discovery dependencies and configuration used for all daemon-side
    /// provider detection, both at startup and for later repo additions.
    discovery: Arc<DiscoveryRuntime>,
    issue_query_port: Arc<dyn IssueQueryPort>,
    forge_budgets: flotilla_forge_github::forge_budget::ForgeBudgets,
    /// What mints the tokens granted projects' GitHub is read with, once the runtime installs it.
    github_tokens: github_readers::InstalledSource,
    /// What the fleet charter's repository is fetched with; `None` for the host's own Git
    /// credentials.
    charter_git_tokens: Option<Arc<dyn flotilla_vcs::vcs::GitTokens>>,
    /// Set once by the daemon runtime: this daemon's version, start time and blob sync reading.
    local_host_identity: std::sync::OnceLock<local_host::LocalHostIdentity>,
    adapter_acceptance: std::sync::OnceLock<Arc<dyn local_host::AdapterAcceptance>>,
    /// The tables the daemon runtime serves from this host's memory.
    memory_tables: std::sync::Mutex<Vec<Arc<dyn memory_tables::MemoryTable>>>,
    /// The changes the convoy, vessel and crew tables count.
    crew_changes: Arc<crew_changes_count::CrewChangesCount>,
    keyed_tables: std::sync::Mutex<Vec<Arc<dyn KeyedTable>>>,
    /// VCS capabilities are selected once for each checkout in its execution environment.
    checkout_providers: Arc<CheckoutProviders>,
    repository_providers: Mutex<HashMap<(String, RepositoryKey), Arc<repository_operations::RepositoryProviderLease>>>,
    /// Running commands, keyed by command ID, for cancellation.
    active_commands: Arc<Mutex<HashMap<u64, CancellationToken>>>,
    /// Keyed requests, so a retried request follows its first execution.
    request_keys: std::sync::Mutex<request_keys::RequestKeys>,
    /// The convoy starts each client session asked for, cancelled when it ends: nothing waiting
    /// to be admitted is admitted for a caller that has gone.
    session_starts: std::sync::Mutex<HashMap<uuid::Uuid, Vec<u64>>>,
    self_weak: Weak<InProcessDaemon>,
    admission: ConvoyAdmission,
    /// The standing-convoy controller, composed over this daemon's ports.
    standing: flotilla_admission::reconcilers::standing::StandingReconciler,
    /// The standing roles this host last read of each project's git, for its home (#5633).
    standing_sets: standing_sets::StandingSets,
    crew: Arc<CrewService>,
    leaf_subscription_diagnostics: projection_ports::LeafSubscriptionDiagnostics,
    /// The engine's Message path over the decided store, opened at composition.
    messages: Arc<flotilla_engine_messages::MessagePrimitives>,
    /// What this daemon has seen of its crews' progress beside their AgentSessions: in memory
    /// only, for its stall check and delivery confirmation (#3108).
    crew_progress: Arc<flotilla_resources::agent_activity::ProgressFacts>,
    account_usage: Arc<flotilla_resources::account_usage::AccountUsage>,
    /// The engine's Convoys (#3587 layer 6), as crew code and the convoy reconciler reach them.
    convoy_engine_path: flotilla_resources::convoy::engine::EngineConvoyPath,
    /// The engine Convoys behind that path, for readers of its records and its home's memory.
    engine_convoys: Arc<Convoys>,
    /// The engine's convoys as their readers read them.
    convoy_records: Arc<EngineConvoyRecords>,
    message_receivers: projection_ports::MessageReceivers,
    brief_artifact_writer: Arc<RwLock<Option<Arc<dyn BriefArtifactWriter>>>>,
    /// Unique identity for this daemon instance, generated at startup, which its Hello states.
    session_id: uuid::Uuid,
    agent_state_store: flotilla_agent::SharedAgentStateStore,
    /// Socket path for the daemon server — set by the daemon after startup.
    /// Used to inject FLOTILLA_DAEMON_SOCKET into managed terminal sessions.
    daemon_socket_path: RwLock<Option<PathBuf>>,
    /// The generic resource read surface: the resource verbs' and the Aggregator's reads, and
    /// the source of every port the composition hands its readers.
    resource_reads: flotilla_read_surface::ResourceReads,
    /// The engine Message path's attentions, once installed; refused before.
    attentions: Arc<composed_attentions::ComposedAttentions>,
    clock: Arc<dyn Clock>,
    /// The checkouts this host's refresh discovered: local facts, in memory.
    discovered_checkouts: DiscoveredCheckouts,
    default_branch_lookups: DefaultBranchLookups,
    /// Serializes observed Checkout publication with repository removal so a
    /// refresh captured before untracking cannot recreate deleted resources.
    /// Admission cleanup and resource deletion share this lock with adoption.
    observed_checkout_reconciliation: Arc<Mutex<()>>,
    aggregator_projection_state: AggregatorProjectionState,
    /// Project image-layer refusal state, retained across periodic reconciliations.
    image_layer_refresh: Arc<Mutex<project_image_layers::LayerRefreshState>>,
    /// Provisioning namespace used by daemon-side resource operations (e.g.
    /// looking up the Convoy whose task is being marked complete). Set by the
    /// daemon runtime at startup; defaults to [`DEFAULT_PROVISIONING_NAMESPACE`].
    provisioning_namespace: Arc<std::sync::RwLock<String>>,
    checkout_namespace_changes: tokio::sync::watch::Sender<()>,
    fleet: Arc<FleetService>,
    repository_inspector: RwLock<Option<Arc<dyn RepositoryInspector>>>,
    /// The heads of the charter sources this host's reconciliation reads.
    charter_heads: Arc<flotilla_charter::charter_heads::CharterHeads>,
    /// The locks this daemon's charter authors (project registration and refresh, and manifest
    /// reconciliation) share; another daemon in the process holds its own (#4807).
    charter_authoring: flotilla_charter::charter_store::AuthoringLocks,
    operator_reconciler: RwLock<Option<Arc<dyn OperatorReconciler>>>,
    /// The convoy launches an operator asks the Convoy controller to reconcile now: a launch is
    /// admitted on the engine, not written, so the wake is its name, sent here (#3108).
    convoy_wakes: tokio::sync::broadcast::Sender<String>,
    /// Sessions on SSH hosts run in their vessels' agents (#3792).
    ssh_host_vessels: std::sync::RwLock<Option<Arc<dyn SshHostVesselAccess>>>,
    /// The SSH environments the configuration names, registered or not.
    ssh_environments: Vec<Arc<SshEnvironment>>,
    /// Whether `hosts.toml` was there and read as this daemon started.
    hosts_file_read: bool,
    /// The host's providers from startup and those activated since, independent of tracked-root
    /// membership. Heartbeats publish these into Host status, and wait on no probe for them.
    local_provider_statuses: RwLock<Vec<HostProviderStatus>>,
    local_placement_provider_statuses: RwLock<Vec<HostProviderStatus>>,
}

/// Default provisioning namespace used until [`InProcessDaemon::set_provisioning_namespace`]
/// is called. Matches `RuntimeOptions::namespace`'s default so tests that construct
/// the daemon directly hit the same namespace the runtime uses.
pub const DEFAULT_PROVISIONING_NAMESPACE: &str = "flotilla";

/// What the decided store is opened against during composition: the identity its records are
/// homed at, known only once the daemon has resolved it.
pub struct EngineIdentity {
    pub node_id: NodeId,
    pub host_id: flotilla_protocol::qualified_path::HostId,
    pub clock: Arc<dyn Clock>,
}

/// The decided store, opened before anything reads a resource (#3108): the
/// store, the ports serving its kinds on the read surface, and the forge observations' failures.
pub struct ComposedEngine {
    pub service: Arc<flotilla_engine_store::stream::Service>,
    /// Installed on the read surface before the daemon composes anything that reads.
    pub records: Vec<Arc<dyn flotilla_store::ServesKinds>>,
    /// ChangeRequest and Issue, which the forge observers write only on change.
    pub observations: Arc<flotilla_provisioning::engine::observations::EngineObservations>,
    pub observation_failures: Arc<dyn flotilla_resources::engine_records::ObservationFailures>,
    /// The change requests the forge observers found on their repositories' own branches (#3108).
    pub change_request_branches: Arc<dyn flotilla_resources::engine_records::ChangeRequestBranches>,
    /// The owners of records, which the observation records consult before a write: the daemon
    /// installs its resolver once composed.
    pub owners: Arc<flotilla_resources::ownership::LateOwners>,
    pub accounts: Arc<dyn flotilla_resources::account_access::AccountRecords>,
    pub forges: Arc<dyn flotilla_resources::forge_records::ForgeRecords>,
    pub repositories: Arc<dyn flotilla_resources::repository_records::RepositoryRecords>,
    pub artifacts: Arc<dyn flotilla_resources::artifact_records::ArtifactRecords>,
    pub projects: Arc<dyn flotilla_resources::project_records::ProjectRecords>,
    pub repository_observations: Arc<dyn flotilla_resources::repository_records::RepositoryObservations>,
    pub credentials: Arc<dyn flotilla_resources::credential_records::CredentialRecords>,
    pub manifest_roots: Arc<dyn flotilla_resources::manifest_roots::ManifestRoots>,
    /// Host, which the planners read through its port alone (#4413).
    pub hosts: Arc<flotilla_provisioning::engine::hosts::EngineHosts>,
}

/// Opens the decided store once the daemon's identity is resolved; the composition root supplies it.
pub type EngineOpener = Box<dyn FnOnce(EngineIdentity) -> futures::future::BoxFuture<'static, Result<ComposedEngine, String>> + Send>;

/// What a daemon is composed for.
enum Purpose {
    Run,
    /// To be read as `home`'s: its node key is not read, and nothing that writes on its own starts.
    Load {
        home: NodeId,
    },
}

/// The project a command admits a convoy of, and the repositories its standing role selects.
struct AwaitedBranches {
    namespace: String,
    project_ref: String,
    selected: Option<Vec<RepositoryKey>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RepositoryRefreshFailurePolicy {
    BestEffort,
    Strict,
}

#[async_trait]
impl StandingConvoyAdmission for InProcessDaemon {
    async fn prepare(&self, namespace: &str, standing: &StandingAdmission) -> Result<(StandingAdmission, PreparedConvoyAdmission), String> {
        self.admission.prepare_standing_convoy(self, namespace, standing).await
    }
    async fn start(
        &self,
        namespace: &str,
        convoy: &ConvoyRecord,
        standing: &StandingAdmission,
        admission: PreparedConvoyAdmission,
    ) -> Result<(), String> {
        self.admission.start_standing_convoy(namespace, convoy, standing, admission).await
    }
    async fn roll(
        &self,
        namespace: &str,
        convoy: &ConvoyRecord,
        standing: &StandingAdmission,
        admission: PreparedConvoyAdmission,
        changes: &str,
    ) -> Result<Vec<String>, String> {
        self.admission.roll_standing_convoy(namespace, convoy, standing, admission, changes).await
    }
    async fn relaunch(
        &self,
        convoy: &ConvoyRecord,
        works: &[String],
        cause: flotilla_resources::convoy::engine::RelaunchCause,
        reason: &str,
    ) -> Result<Vec<String>, String> {
        let engine = &self.convoy_engine_path;
        if !engine.holds(convoy) {
            return Err(format!("convoy `{}` is not held at this home", convoy.name));
        }
        engine.relaunch(convoy, works, cause, reason, None, &[]).await
    }
    async fn crew_launches(&self, convoy: &ConvoyRecord) -> Result<Vec<flotilla_resources::relaunches::CrewLaunch>, String> {
        let (reads, name) = (self.lifecycle_reads(), convoy.name.clone());
        tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
            flotilla_resources::relaunches::crew_launches(&*reads, &name, None)
        }))
        .await
        .map_err(|error| error.to_string())?
        .map(Option::unwrap_or_default)
    }
}

/// Runtime-owned reconciliation entry points which need collaborators that do
/// not belong in the surface-independent core daemon.
#[async_trait]
pub trait OperatorReconciler: Send + Sync {
    async fn reconcile_now(&self, namespace: &str, kind: &str, name: &str) -> Result<String, String>;
}

/// #3792: a session on an SSH host runs in its vessel's drydock agent,
/// which the daemon runtime owns. Its files go through that agent; each
/// method answers `None` for a session elsewhere.
#[async_trait]
pub trait SshHostVesselAccess: Send + Sync {
    /// The runner for commands and files in the session's vessel.
    async fn runner(&self, environment: &str, vessel: Option<&str>) -> Option<Result<Arc<dyn CommandRunner>, String>>;
}

#[async_trait]
impl StandingConvoyBackingInspector for InProcessDaemon {
    async fn verify_backing_dead(&self, convoy: &ConvoyRecord) -> Result<(), String> {
        flotilla_admission::standing::ResourceStandingConvoyBackingInspector::new(self.lifecycle_reads()).verify_backing_dead(convoy).await
    }
}

/// The move of the Repositories split from one forge identity onto it, as this home writes it
/// (#4809): planned whole before any write, and holding only this home's own records.
struct ForgeMove {
    target: RepositoryKey,
    merged: RepositorySpec,
    target_meta: InputMeta,
    /// This home's record of the target, when it holds one.
    own_target: Option<ResourceObject<Repository>>,
    replacements: BTreeSet<RepositoryKey>,
    projects: Vec<(InputMeta, flotilla_resources::ProjectSpec)>,
    templates: Vec<(InputMeta, WorkflowTemplateSpec)>,
    grants: Vec<(InputMeta, <CredentialGrant as flotilla_resources::Resource>::Spec)>,
    /// This home's records of replaced keys that no other home's definition names.
    retired: Vec<ResourceObject<Repository>>,
}

/// This home's definitions among `reads` that `rewrite` moves off `replacements`, rewritten; each
/// replaced key a definition homed elsewhere names is added to `retained`, and that definition is
/// left to its home.
fn definition_rewrites<T: flotilla_resources::Resource>(
    reads: Vec<flotilla_resources::ReadResourceObject<T>>,
    replacements: &BTreeSet<RepositoryKey>,
    retained: &mut BTreeSet<RepositoryKey>,
    rewrite: impl Fn(&ResourceObject<T>, &BTreeSet<RepositoryKey>) -> Result<Option<(InputMeta, T::Spec)>, String>,
) -> Result<Vec<(InputMeta, T::Spec)>, String> {
    let mut updates = Vec::new();
    for read in reads {
        if matches!(read.provenance, ResourceProvenance::Local) {
            updates.extend(rewrite(&read.object, replacements)?);
            continue;
        }
        for key in replacements {
            // A definition that names the key, or that could not be moved off it, still names it.
            if !matches!(rewrite(&read.object, &BTreeSet::from([key.clone()])), Ok(None)) {
                retained.insert(key.clone());
            }
        }
    }
    Ok(updates)
}

/// `project` with each member and annotation naming one of `replacements` moved onto `target`,
/// members that then name one Repository merged; `None` when it names none of them.
fn rewrite_project_repositories(
    project: &ResourceObject<Project>,
    replacements: &BTreeSet<RepositoryKey>,
    target: &RepositoryKey,
) -> Result<Option<(InputMeta, flotilla_resources::ProjectSpec)>, String> {
    let mut spec = project.spec.clone();
    let mut meta = InputMeta::from(&project.metadata);
    let mut changed = false;
    for member in &mut spec.repositories {
        if replacements.contains(&member.repo) {
            member.repo = target.clone();
            changed = true;
        }
    }
    changed |= rewrite_repository_annotations(&mut meta, replacements, &target.to_string());
    if !changed {
        return Ok(None);
    }
    let mut by_repository = BTreeMap::new();
    for member in spec.repositories.drain(..) {
        let key = (member.repo.clone(), member.subpath.clone());
        match by_repository.entry(key) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(member);
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                let prior: &mut flotilla_resources::ProjectRepositorySpec = entry.get_mut();
                if prior.alias.is_some() && member.alias.is_some() && prior.alias != member.alias {
                    return Err(format!(
                        "Project {} has aliases `{}` and `{}` for the same forge Repository {}; resolve the aliases before migration",
                        project.metadata.name,
                        prior.alias.as_deref().expect("alias checked"),
                        member.alias.as_deref().expect("alias checked"),
                        target
                    ));
                }
                if prior.default_branch.is_some() && member.default_branch.is_some() && prior.default_branch != member.default_branch {
                    return Err(format!(
                        "Project {} has conflicting default branches for forge Repository {}; resolve them before migration",
                        project.metadata.name, target
                    ));
                }
                prior.alias = prior.alias.take().or(member.alias);
                prior.default_branch = prior.default_branch.take().or(member.default_branch);
                prior.roles.extend(member.roles);
            }
        }
    }
    spec.repositories = by_repository.into_values().collect();
    Ok(Some((meta, spec)))
}

fn rewrite_repository_annotations(meta: &mut InputMeta, replacements: &BTreeSet<RepositoryKey>, target_name: &str) -> bool {
    let mut changed = false;
    for value in meta.annotations.values_mut() {
        if replacements.contains(&RepositoryKey(value.clone())) {
            *value = target_name.to_string();
            changed = true;
        }
    }
    changed
}

fn rewrite_repository_keys(keys: &mut Vec<RepositoryKey>, replacements: &BTreeSet<RepositoryKey>, target: &RepositoryKey) -> bool {
    if !keys.iter().any(|key| replacements.contains(key)) {
        return false;
    }
    let mut changed = false;
    let mut seen = BTreeSet::new();
    keys.retain_mut(|key| {
        if replacements.contains(key) {
            *key = target.clone();
            changed = true;
        }
        if !seen.insert(key.clone()) {
            changed = true;
            return false;
        }
        true
    });
    changed
}

fn rewrite_repository_set(keys: &mut BTreeSet<RepositoryKey>, replacements: &BTreeSet<RepositoryKey>, target: &RepositoryKey) -> bool {
    if !keys.iter().any(|key| replacements.contains(key)) {
        return false;
    }
    keys.retain(|key| !replacements.contains(key));
    keys.insert(target.clone());
    true
}

impl InProcessDaemon {
    fn executor_actions(&self) -> executor_actions::ExecutorActions<'_> {
        executor_actions::ExecutorActions {
            namespace: &self.provisioning_namespace,
            port: self,
            resource_reads: &self.resource_reads,
            manifest_roots: &*self.manifest_roots,
            active_commands: &self.active_commands,
            observed_checkout_reconciliation: &self.observed_checkout_reconciliation,
            discovered_checkouts: &self.discovered_checkouts,
            environment_lifecycle: Arc::clone(&self.environment_manager) as Arc<dyn EnvironmentLifecycle>,
            runner: &self.discovery.runner,
            host_name: &self.host_name,
            events: action_events::ActionEvents { node_id: &self.node_id, sink: &self.event_sink },
        }
    }

    /// The queries this host's read models answer.
    pub async fn projections_actions(&self) -> projections_actions::ProjectionsActions<'_> {
        projections_actions::ProjectionsActions {
            read: self.read_projections(),
            namespace: self.provisioning_namespace().await,
            attentions: &*self.attentions,
            resource_reads: &self.resource_reads,
            manifest_roots: &*self.manifest_roots,
            event_sink: &self.event_sink,
            node_id: &self.node_id,
            clock: &self.clock,
            config: &self.config,
            active_commands: &self.active_commands,
        }
    }

    /// Create a new in-process daemon tracking the given repo paths.
    ///
    /// Returns `Arc<Self>` because daemon-owned background controllers retain
    /// weak references to the process state.
    pub async fn new(repo_paths: Vec<PathBuf>, config: Arc<ConfigStore>, discovery: DiscoveryRuntime, host_name: HostName) -> Arc<Self> {
        Self::new_with_resource_backend_and_clock(repo_paths, config, discovery, host_name, Arc::new(SystemClock)).await
    }

    /// The same as [`Self::new`].
    pub async fn new_with_resource_backend(
        repo_paths: Vec<PathBuf>,
        config: Arc<ConfigStore>,
        discovery: DiscoveryRuntime,
        host_name: HostName,
    ) -> Arc<Self> {
        Self::new(repo_paths, config, discovery, host_name).await
    }

    pub async fn new_with_resource_backend_and_clock(
        repo_paths: Vec<PathBuf>,
        config: Arc<ConfigStore>,
        discovery: DiscoveryRuntime,
        host_name: HostName,
        clock: Arc<dyn Clock>,
    ) -> Arc<Self> {
        let engine = decided::opener(config.state_dir().as_path());
        Self::new_composed(repo_paths, config, discovery, host_name, clock, engine)
            .await
            .expect("compose the daemon with its decided store")
    }

    /// Composes the daemon, opening the decided store through `engine` as
    /// soon as the daemon's identity is resolved, so its kinds are served from it before anything
    /// reads them. Fails when the decided store cannot be opened or filled.
    #[allow(clippy::too_many_arguments)]
    pub async fn new_composed(
        repo_paths: Vec<PathBuf>,
        config: Arc<ConfigStore>,
        discovery: DiscoveryRuntime,
        host_name: HostName,
        clock: Arc<dyn Clock>,
        engine: EngineOpener,
    ) -> Result<Arc<Self>, String> {
        let composed = Self::compose(repo_paths, config, discovery, host_name, clock, engine, Purpose::Run);
        flotilla_store::load_metrics::inherit_or(DAEMON_STARTUP, composed).await
    }

    /// Composes a daemon of `home` to be read and not run, starting none of what writes on its own.
    /// It reaches and writes only what it is given: `discovery`'s runner and HTTP client, `config`'s
    /// directories and the store `engine` opens ([`decided::loader`]).
    pub async fn load(
        config: Arc<ConfigStore>,
        discovery: DiscoveryRuntime,
        host_name: HostName,
        clock: Arc<dyn Clock>,
        engine: EngineOpener,
        home: NodeId,
    ) -> Result<Arc<Self>, String> {
        let composed = Self::compose(Vec::new(), config, discovery, host_name, clock, engine, Purpose::Load { home });
        flotilla_store::load_metrics::inherit_or(DAEMON_STARTUP, composed).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn compose(
        repo_paths: Vec<PathBuf>,
        config: Arc<ConfigStore>,
        discovery: DiscoveryRuntime,
        host_name: HostName,
        clock: Arc<dyn Clock>,
        engine: EngineOpener,
        purpose: Purpose,
    ) -> Result<Arc<Self>, String> {
        use flotilla_discovery::DiscoveryResult;

        let mut discovery = discovery;
        let forge_budgets = flotilla_forge_github::forge_budget::ForgeBudgets::default();
        let unaccounted_runner = Arc::clone(&discovery.runner);
        discovery.runner =
            Arc::new(flotilla_forge_github::forge_budget::BudgetedRunner { inner: discovery.runner, budgets: forge_budgets.clone() });
        let discovery = Arc::new(discovery);
        let event_source = Arc::new(BroadcastEventSink::with_capacity(EVENTS));
        let event_sink: Arc<dyn EventSink> = event_source.clone();
        let mut repos: HashMap<flotilla_protocol::RepoIdentity, RepoState> = HashMap::new();
        let mut order = Vec::new();

        let daemon_config = config.load_daemon_config().expect("failed to load daemon config");
        let config_machine_id = daemon_config.machine_id.as_deref();
        let local_environment_state_dir =
            resolve_local_environment_state_dir(config.state_dir().as_path(), config_machine_id, &*discovery.runner).await;
        let local_node_id = match &purpose {
            Purpose::Run => resolve_local_node_id(config.base_path().as_path(), config_machine_id, &*discovery.runner)
                .await
                .expect("failed to resolve local node id"),
            Purpose::Load { home } => home.clone(),
        };
        event_source.runs_at(local_node_id.clone(), host_name.to_string());
        let discovered_checkouts = DiscoveredCheckouts::default();
        let default_branch_lookups = DefaultBranchLookups::default();
        let local_environment_id =
            resolve_or_create_environment_id(&local_environment_state_dir).expect("failed to resolve local direct environment id");
        let local_host_id = resolve_local_host_id(config.state_dir().as_path(), config_machine_id, &*discovery.runner)
            .await
            .expect("failed to resolve local host id");
        let people_dir = config.state_dir().as_path().to_path_buf();
        // A daemon only loaded writes nothing, so it makes no file where there is none.
        let held = matches!(purpose, Purpose::Run) || people_dir.join(flotilla_muster::FILE_NAME).exists();
        let fleet_people = tokio::task::spawn_blocking(move || if held { People::open(&people_dir) } else { People::in_memory() });
        let fleet_people = Arc::new(fleet_people.await.map_err(|error| error.to_string())?);
        let resource_reads = flotilla_read_surface::ResourceReads::new();
        resource_reads.serve_in(DEFAULT_PROVISIONING_NAMESPACE);
        let identity = EngineIdentity { node_id: local_node_id.clone(), host_id: local_host_id.clone(), clock: Arc::clone(&clock) };
        let engine = engine(identity).await?;
        if !engine.service.with_store(|store| Ok(store.kinds().iter().next().is_some())).map_err(|error| error.to_string())? {
            return Err("decided store has no registered kinds".into());
        }
        // The views every reader reads, built from the decided log by one materialiser (#4662).
        let views = {
            let service = Arc::clone(&engine.service);
            tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || flotilla_engine_store::views::Views::of(&service.store())))
                .await
                .map_err(|error| format!("the views did not open: {error}"))?
                .map_err(|error| format!("the views could not read the decided log: {error}"))?
        };
        let views_metrics = Arc::new(flotilla_store::load_metrics::ViewsLoadMetrics::default());
        views.observe_lag({
            let metrics = Arc::clone(&views_metrics);
            Arc::new(move |home: &str, lag: std::time::Duration| metrics.lag(home, lag))
        });
        let reached: Arc<dyn flotilla_resources::reached::Reached> =
            Arc::new(flotilla_provisioning::engine::reached::ViewsReached(views.clone()));
        resource_reads.install_reached(Arc::clone(&reached)).map_err(|error| error.to_string())?;
        // The engine's Convoy and Message paths over the decided store, at this daemon's home
        // (#3317, #3587 layer 6). Blocking: restoring the Message path reads the store.
        let (convoys, open_awaiting, messages) = {
            let home = local_node_id.as_str().to_owned();
            let service = Arc::clone(&engine.service);
            let kinds = message_kinds(&resource_reads);
            let clock = Arc::clone(&clock);
            tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
                let convoys = Arc::new(Convoys::open(&home, &service)?);
                // The store's open AwaitingReply records, held once: the convoys' readers read
                // their seats' stalls from them, and the Message path's writer keeps them.
                let open = flotilla_engine_messages::awaiting::OpenAwaiting::open(&service)?;
                let messages =
                    Arc::new(flotilla_engine_messages::MessagePrimitives::open_over(&home, service, kinds, clock, Arc::clone(&open))?);
                Ok::<_, String>((convoys, open, messages))
            }))
            .await
            .map_err(|error| format!("open the engine's Message path: {error}"))??
        };
        for records in &engine.records {
            install_engine_port(&resource_reads, Arc::clone(records))?;
        }
        install_engine_port(&resource_reads, Arc::clone(&engine.observations) as Arc<dyn flotilla_store::ServesKinds>)?;
        let github_tokens = Arc::new(std::sync::OnceLock::new());
        let charter_git_tokens = daemon_config.charter_token_repository()?.map(|repository| {
            Arc::new(github_readers::CharterGitTokens { repository, source: Arc::clone(&github_tokens) })
                as Arc<dyn flotilla_vcs::vcs::GitTokens>
        });
        discovery.observation_credentials.install_readers(Arc::new(github_readers::GrantedGithubReaders::new(
            &resource_reads,
            unaccounted_runner,
            forge_budgets.clone(),
            Arc::clone(&github_tokens),
        )));
        let attentions = Arc::new(composed_attentions::ComposedAttentions::default());
        let bag_reads = ProviderBagReads::of(&resource_reads);
        let environment_manager =
            Arc::new(EnvironmentManager::new_local(&discovery, local_environment_id.clone(), local_host_id.clone()).await);
        let (ssh_environments, hosts_file_read) = configured_ssh_environments(&config);
        for ssh in &ssh_environments {
            if let Err(err) = ssh.register(&environment_manager, &discovery).await {
                warn!(host = %ssh.config_key, hostname = %ssh.environment.hostname, %err, "failed to register SSH environment; its heartbeat tries again");
            }
        }
        let local_host_bag =
            environment_manager.environment_bag(&local_environment_id).expect("local direct environment bag should always be available");
        let local_runner = environment_manager
            .environment_runner(&local_environment_id)
            .expect("local direct environment runner should always be available");
        let local_host_discovery = discovery
            .discover_host_scoped(
                &local_environment_id,
                &local_host_bag,
                &config,
                &ExecutionEnvironmentPath::new(config.base_path().as_ref()),
                local_runner,
            )
            .await;
        let agent_state_store = flotilla_agent::shared_file_backed_agent_state_store(config.base_path());
        let provisioning_namespace = Arc::new(std::sync::RwLock::new(DEFAULT_PROVISIONING_NAMESPACE.to_string()));
        let forge_credentials: Arc<dyn GitHttpCredentials> = Arc::new(DaemonForgeCredentials {
            reads: bag_reads.clone(),
            config: Arc::clone(&config),
            provisioning_namespace: Arc::clone(&provisioning_namespace),
        });
        for path in repo_paths {
            let path = canonical_or_original(&path);
            if repos.values().any(|state| state.contains_path(&path)) {
                continue;
            }
            let initial_vcs = discover_vcs_for_checkout(
                &environment_manager,
                &discovery,
                &config,
                &local_environment_id,
                &local_environment_id,
                &path,
                None,
                &forge_credentials,
            )
            .await;
            let mut startup_inspection = match &initial_vcs {
                Ok(vcs) => {
                    GitRepositoryInspector::new(
                        discovery.runner.clone(),
                        Arc::new(flotilla_vcs::vcs::FixedVcsResolver(Arc::clone(&vcs.vcs))),
                        local_host_id.to_string(),
                    )
                    .with_probe(discovery.blocking_probe.clone())
                    .inspect_path(&path, None)
                    .await
                }
                Err(error) => Err(error.clone()),
            };
            if let Ok(inspection) = &mut startup_inspection {
                let mut spec = inspection.spec.clone();
                if let Some(live_remote) = spec.live_remote() {
                    if let Ok(repositories) = resource_reads.listed::<Repository>().listed(DEFAULT_PROVISIONING_NAMESPACE).await {
                        if let Some(declared) =
                            repositories.into_iter().find(|repository| repository.object.spec.declares_remote(live_remote))
                        {
                            spec = declared.object.spec;
                        }
                    }
                }
                inspection.spec = spec.clone();
                config.set_checkout_config(&ExecutionEnvironmentPath::new(&path), spec.vcs().clone());
            }
            let DiscoveryResult { registry, repo_slug, host_repo_bag, repo_bag: _, unmet } = discover_repo_for_environment(
                &environment_manager,
                &discovery,
                &config,
                &bag_reads,
                DEFAULT_PROVISIONING_NAMESPACE,
                &local_environment_id,
                &local_environment_id,
                &path,
                startup_inspection.as_ref().ok().map(|inspection| &inspection.spec),
            )
            .await
            .unwrap_or_else(|error| {
                warn!(repo = %path.display(), %error, "startup repository discovery failed");
                // Keep independently discovered checkout facts available. No
                // forge-dependent provider may activate after bag resolution fails.
                let mut registry = ProviderRegistry::default();
                if let Ok(vcs) = &initial_vcs {
                    registry.vcs.insert(vcs.descriptor.backend.clone(), vcs.descriptor.clone(), Arc::clone(&vcs.vcs));
                }
                DiscoveryResult::degraded(
                    registry,
                    startup_inspection.as_ref().ok().map(|inspection| inspection.spec.catalog_slug()),
                    error,
                )
            });
            if !unmet.is_empty() {
                debug!(count = unmet.len(), ?unmet, "providers not activated: missing requirements");
            }

            if let (Ok(inspection), Some(forge)) = (&mut startup_inspection, host_repo_bag.find_origin_forge()) {
                match inspection.spec.clone().on_forge(forge) {
                    Ok(spec) => inspection.spec = spec,
                    Err(error) => warn!(%error, "could not resolve startup repository forge"),
                }
            }
            let identity = startup_inspection
                .as_ref()
                .ok()
                .map(|inspection| flotilla_executor::action_support::repository_event_identity(&inspection.spec, None))
                .unwrap_or_else(|| fallback_repo_identity(&path));
            let mut repository_key = None;
            match startup_inspection {
                Ok(inspection) => {
                    // Observation roots are producers of Repository/Checkout facts.
                    // Recreate their ephemeral context before identity-based consumers run.
                    let publish = async {
                        let spec = match host_repo_bag.find_origin_forge() {
                            Some(forge) => inspection.spec.clone().on_forge(forge)?,
                            None => inspection.spec.clone(),
                        };
                        let key = spec.key();
                        flotilla_store::ensure_repository(
                            &*resource_reads.keyed::<Repository>(),
                            DEFAULT_PROVISIONING_NAMESPACE,
                            &key,
                            &spec,
                        )
                        .await
                        .map_err(|error| error.to_string())?;
                        let mut providers = ProviderData::default();
                        if let Some(vcs) = registry.vcs.preferred() {
                            for checkout in vcs.enumerate_checkouts().await? {
                                let (checkout_path, checkout) = checkout.into_provider_checkout();
                                providers
                                    .checkouts
                                    .insert(QualifiedPath::host(local_host_id.clone(), checkout_path.into_path_buf()), checkout);
                            }
                        }
                        flotilla_observation::observed_resources::reconcile_checkouts(
                            &discovered_checkouts,
                            &key,
                            &spec.catalog_slug(),
                            &providers,
                            local_host_id.as_str(),
                        );
                        Ok::<_, String>(key)
                    }
                    .await;
                    match publish {
                        Ok(key) => {
                            repository_key = Some(key);
                        }
                        Err(error) => warn!(repo = %path.display(), %error, "startup repository observation failed"),
                    }
                }
                Err(error) => {
                    warn!(repo = %path.display(), %error, "repository key is unavailable during daemon startup");
                }
            }
            let slug = repo_slug.clone();
            let model = RepoModel::new_observation(registry, Some(local_environment_id.clone()));
            let root = RepoRootState { path: path.clone(), model, slug, unmet, is_local: true };

            if let Some(state) = repos.get_mut(&identity) {
                state.add_root(root);
            } else {
                order.push(identity.clone());
                repos.insert(identity.clone(), RepoState::new(identity.clone(), root));
            }
            repos.get_mut(&identity).expect("inserted repository presentation").repository_key = repository_key;
        }

        let lifecycle_reads = Arc::new(flotilla_resources::lifecycle_reads::LateLifecycleReads::default());
        let local_provider_statuses = local_host_discovery.provider_statuses();
        let local_host_summary = flotilla_projections::host_summary::build_local_host_summary(
            &local_node_id,
            &host_name,
            EnvironmentId::host(environment_manager.local_host_id().clone()),
            &projection_ports::ProjectionEnvironmentSummaries { manager: &environment_manager, lifecycles: lifecycle_reads.as_ref() },
            local_provider_statuses.clone(),
            &*discovery.env,
        );

        let repos = Arc::new(RwLock::new(repos));
        // One per host: every provider this daemon builds shares its forge read cache.
        let ownership = source_ownership(&resource_reads, &local_node_id, Arc::clone(&engine.hosts) as _);
        let forge_reads =
            flotilla_observation::forge_observation::ForgeReads::new(ownership.clone(), DEFAULT_PROVISIONING_NAMESPACE.into())
                .with_clock(Arc::clone(&clock));
        let checkout_providers = Arc::new(
            CheckoutProviders::builder()
                .lifecycle_reads(lifecycle_reads.clone() as Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>)
                .repositories(resource_reads.keyed::<Repository>())
                .discovered_checkouts(discovered_checkouts.clone())
                .config(Arc::clone(&config))
                .discovery(Arc::clone(&discovery))
                .environment_manager(Arc::clone(&environment_manager))
                .local_environment_id(local_environment_id.clone())
                .provisioning_namespace(Arc::clone(&provisioning_namespace))
                .forge_credentials(forge_credentials)
                .build(),
        );
        let query_port: Arc<dyn ChangeRequestQueryPort> = Arc::new(ProviderChangeRequestQueryPort {
            forge_reads: forge_reads.clone(),
            bag_reads: bag_reads.clone(),
            config: Arc::clone(&config),
            discovery: Arc::clone(&discovery),
            environment_manager: Arc::clone(&environment_manager),
            local_environment_id: local_environment_id.clone(),
            lifecycle_reads: lifecycle_reads.clone() as Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
            checkout_vcs: checkout_providers.clone() as Arc<dyn flotilla_vcs::vcs::CheckoutVcsResolver>,
        });
        let crews = Arc::<flotilla_observation::change_request_observer::RequestCrews>::default();
        let observation_source = Arc::new(ProviderChangeRequestObservationSource::new(
            flotilla_observation::sources::ChangeRequestSourceReads {
                change_requests: resource_reads.listed(),
                repositories: resource_reads.listed(),
                crews: Arc::clone(&crews),
                credentials: resource_reads.listed(),
            },
            Arc::clone(&query_port),
        ));
        let change_request_refresher = flotilla_observation::change_request_observer::ChangeRequestRefresher::clocked(
            flotilla_observation::change_request_observer::ChangeRequestObserverReads {
                namespace: DEFAULT_PROVISIONING_NAMESPACE.to_owned(),
                change_requests: resource_reads.listed(),
                convoys: lifecycle_reads.clone(),
                ownership: ownership.clone(),
                crews,
            },
            local_node_id.to_string(),
            observation_source.clone(),
            flotilla_observation::change_request_observer::ChangeRequestRefreshCadence::default(),
            Arc::clone(&clock),
        );
        let issue_query_port: Arc<dyn IssueQueryPort> = Arc::new(ProviderIssueQueryPort {
            forge_reads,
            host_providers: Mutex::new(HashMap::new()),
            repositories: resource_reads.listed(),
            projects: resource_reads.listed(),
            bag_reads: bag_reads.clone(),
            config: Arc::clone(&config),
            discovery: Arc::clone(&discovery),
            environment_manager: Arc::clone(&environment_manager),
            local_environment_id: local_environment_id.clone(),
            provisioning_namespace: Arc::clone(&provisioning_namespace),
        });
        let issue_refresher = flotilla_observation::issue_observer::IssueRefresher::new(
            flotilla_observation::issue_observer::IssueObserverReads {
                namespace: DEFAULT_PROVISIONING_NAMESPACE.to_owned(),
                issues: resource_reads.listed(),
                ownership: ownership.clone(),
            },
            local_node_id.to_string(),
            Arc::new(ProviderIssueObservationSource {
                forges: resource_reads.listed(),
                convoys: lifecycle_reads.clone(),
                query_port: Arc::clone(&issue_query_port),
            }),
            flotilla_observation::issue_observer::IssueRefreshCadence::default(),
        );
        let crew_message_path: flotilla_crew::ports::MessagePath = messages.clone();
        let convoy_engine_path: flotilla_resources::convoy::engine::EngineConvoyPath =
            Arc::new(ConvoyEngine::new(Arc::clone(&convoys), resource_reads.listed(), DEFAULT_PROVISIONING_NAMESPACE, Arc::clone(&clock)));
        let change_request_observer = change_request_refresher.clone();
        let issue_observer = issue_refresher.clone();
        let leaf_subscriptions = LeafSubscriptionTable::with_issues(
            flotilla_crew::leaf_engine::LeafReads {
                home: local_node_id.clone(),
                sessions: Arc::clone(&lifecycle_reads) as Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
                change_requests: resource_reads.queried(),
                issues: resource_reads.queried(),
                artifacts: resource_reads.queried(),
                projects: resource_reads.keyed(),
                designations: resource_reads.keyed(),
                crew_defaults: resource_reads.queried(),
                followed: leaf_followed(&resource_reads),
                attentions: Arc::clone(&attentions) as Arc<dyn flotilla_resources::attentions::Attentions>,
            },
            event_sink.clone(),
            change_request_refresher,
            issue_refresher,
            lifecycle_reads.clone(),
            flotilla_crew::leaf_engine::Engines { messages: Arc::clone(&crew_message_path), convoys: Arc::clone(&convoy_engine_path) },
        )
        .with_clock(Arc::clone(&clock))
        .with_charter_brief_renderer(Arc::new(flotilla_crew::charter_notifications::LiveCharterBriefRenderer::new(
            lifecycle_reads.clone(),
            cascade_catalog(&resource_reads),
            Arc::clone(&config),
        )));
        let crew_changes = Arc::<crew_changes_count::CrewChangesCount>::default();
        let table_reads = lifecycle_reads.clone() as Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>;
        let memory_tables: Vec<Arc<dyn memory_tables::MemoryTable>> = vec![
            Arc::new(convoy_table::ConvoyTable::new(DEFAULT_PROVISIONING_NAMESPACE, Arc::clone(&table_reads), Arc::clone(&crew_changes))),
            Arc::new(vessel_table::VesselTable::new(Arc::clone(&table_reads), Arc::clone(&crew_changes))),
            Arc::new(crew_table::CrewTable::new(table_reads, Arc::clone(&crew_changes))),
            Arc::new(people_tables::PeopleTable(Arc::clone(&fleet_people))),
            Arc::new(people_tables::DevicesTable(Arc::clone(&fleet_people))),
        ];
        let admission_free_space_path = config.state_dir().as_path().to_path_buf();
        let aggregator_projection_state = AggregatorProjectionState::new();
        let repository_change_requests = Arc::new(RwLock::new(HashMap::new()));
        let brief_artifact_writer = Arc::new(RwLock::new(None));
        let admission_free_space_path = Arc::new(std::sync::RwLock::new(admission_free_space_path));
        let observed_checkout_reconciliation = Arc::new(Mutex::new(()));
        let accounts = Arc::clone(&engine.accounts);
        let forges = Arc::clone(&engine.forges);
        let repositories = Arc::clone(&engine.repositories);
        let artifacts = Arc::clone(&engine.artifacts);
        let projects = Arc::clone(&engine.projects);
        let repository_observations = Arc::clone(&engine.repository_observations);
        let credentials = Arc::clone(&engine.credentials);
        let manifest_roots = Arc::clone(&engine.manifest_roots);
        let crew = Arc::new(
            CrewService::builder()
                .lifecycle_reads(lifecycle_reads.clone() as Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>)
                .accounts(accounts.clone() as Arc<dyn flotilla_resources::account_access::AccountRecords>)
                .message_path(Arc::clone(&crew_message_path))
                .convoy_engine(Arc::clone(&convoy_engine_path))
                .capability_cards(flotilla_crew::crew_capabilities::CapabilityCardTracker::with_message_path(Arc::clone(
                    &crew_message_path,
                )))
                .reads(flotilla_crew::crew_ops::CrewReads {
                    projects: resource_reads.keyed(),
                    designations: resource_reads.keyed(),
                    crew_defaults: resource_reads.queried(),
                    repositories: resource_reads.keyed(),
                    forges: resource_reads.queried(),
                    change_requests: resource_reads.queried(),
                    artifacts: resource_reads.queried(),
                    fulfilment_kinds: resource_reads.keyed(),
                    place: flotilla_crew::seat_place::PlaceReads {
                        credentials: resource_reads.keyed(),
                        forges: Arc::clone(&engine.forges),
                    },
                    attentions: Arc::clone(&attentions) as Arc<dyn flotilla_resources::attentions::Attentions>,
                })
                .leaf_subscriptions(leaf_subscriptions.clone())
                .clock(Arc::clone(&clock))
                .provisioning_namespace(Arc::clone(&provisioning_namespace))
                .config(Arc::clone(&config))
                .brief_artifact_writer(Arc::clone(&brief_artifact_writer))
                .build(),
        );
        // Every convoy reader reads the engine's launches, with this home's notes on them; its
        // readers hear their changes from the store's log.
        let convoy_records = Arc::new(EngineConvoyRecords::new(
            local_node_id.as_str(),
            Arc::clone(&engine.service),
            Arc::clone(convoys.memory()),
            Arc::clone(&open_awaiting),
        )?);
        drop(convoy_records.follow()?);
        // The planners' wakes hear each Host change as it lands.
        let hosts = Arc::clone(&engine.hosts);
        drop(hosts.follow()?);
        let fleet_homes = tokio::sync::watch::Sender::new(None);
        if let Purpose::Run = purpose {
            // This home retires its ended convoys as their holds release,
            drop(flotilla_engine_convoys::retire::follow(Arc::clone(&convoys), Arc::clone(&clock))?);
            // and its ended sessions as theirs release.
            drop(flotilla_engine_convoys::session_retire::follow(
                Arc::clone(messages.sessions()),
                Arc::clone(&engine.service),
                Arc::clone(&clock),
                fleet_homes.subscribe(),
            )?);
        }
        let standing = flotilla_admission::reconcilers::standing::StandingReconciler::builder()
            .engine(Arc::clone(&convoy_engine_path))
            .teardown(Arc::new(CrewTeardown(Arc::clone(&crew))))
            .reads(standing_reads(&resource_reads, lifecycle_reads.clone()))
            .attentions(Arc::clone(&attentions) as Arc<dyn flotilla_resources::attentions::Attentions>)
            .home(local_node_id.clone())
            .clock(Arc::clone(&clock))
            .manifest_roots(Arc::clone(&manifest_roots))
            .build();
        // What this daemon's crews report of their accounts' usage (#5045), which the account draw
        // reads (#5046).
        let account_usage = Arc::new(flotilla_resources::account_usage::AccountUsage::default());
        let state = |self_weak: &Weak<Self>| DaemonState {
            repos: Arc::clone(&repos),
            repo_order: RwLock::new(order),
            event_source,
            event_sink: event_sink.clone(),
            config: Arc::clone(&config),
            next_command_id: AtomicU64::new(1),
            node_id: local_node_id.clone(),
            host_name: host_name.clone(),
            #[cfg(test)]
            change_request_observation_source: Arc::clone(&observation_source),
            host_registry: flotilla_projections::host_registry::HostRegistry::new(
                NodeInfo::new(local_node_id.clone(), host_name.to_string()),
                local_host_summary,
            ),
            sides_heard: SidesHeard::new(flotilla_resources::clock::now()),
            linked_homes: tokio::sync::watch::Sender::new(Default::default()),
            fleet_homes,
            own_instance: std::sync::Mutex::default(),
            fleet_people: Arc::clone(&fleet_people),
            local_environment_id: local_environment_id.clone(),
            environment_manager: Arc::clone(&environment_manager),
            turnover_report: Mutex::new(None),
            pool_turnovers: flotilla_discovery::factories::generation_turnovers(),
            environment_adoption: tokio::sync::watch::channel(true).0,
            discovery: Arc::clone(&discovery),
            issue_query_port: Arc::clone(&issue_query_port),
            forge_budgets,
            github_tokens,
            charter_git_tokens,
            local_host_identity: std::sync::OnceLock::new(),
            adapter_acceptance: std::sync::OnceLock::new(),
            memory_tables: std::sync::Mutex::new(memory_tables),
            crew_changes,
            keyed_tables: std::sync::Mutex::default(),
            checkout_providers: Arc::clone(&checkout_providers),
            checkout_namespace_changes: tokio::sync::watch::channel(()).0,
            repository_providers: Mutex::new(HashMap::new()),
            active_commands: Arc::new(Mutex::new(HashMap::new())),
            request_keys: Default::default(),
            session_starts: Default::default(),
            self_weak: self_weak.clone(),
            admission: ConvoyAdmission::builder()
                .default_branch_lookups(default_branch_lookups.clone())
                .lifecycle_reads(lifecycle_reads.clone() as Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>)
                .accounts(accounts.clone() as Arc<dyn flotilla_resources::account_access::AccountRecords>)
                .kinds(admission_kinds(&resource_reads, lifecycle_reads.clone()))
                .home(local_node_id.clone())
                .discovered_checkouts(discovered_checkouts.clone())
                .config(Arc::clone(&config))
                .discovery(Arc::clone(&discovery))
                .environments(Arc::clone(&environment_manager) as Arc<dyn Environments>)
                .local_environment_id(local_environment_id.clone())
                .provisioning_namespace(Arc::clone(&provisioning_namespace))
                .repository_change_requests(Arc::clone(&repository_change_requests))
                .change_request_port(query_port)
                .issue_port(issue_query_port)
                .change_request_observation_source(Arc::clone(&observation_source))
                .brief_artifact_writer(Arc::clone(&brief_artifact_writer))
                .admission_free_space_path(Arc::clone(&admission_free_space_path))
                .clock(Arc::clone(&clock))
                .fulfilment_decider(Arc::new(StaticFulfilmentDecider))
                .rooms(Arc::new(crate::drydock_rooms::HostDrydocks(self_weak.clone())))
                .convoys(Arc::clone(&convoy_engine_path))
                .attentions(Arc::clone(&attentions) as Arc<dyn flotilla_resources::attentions::Attentions>)
                .usage_readings(std::sync::RwLock::new(
                    Arc::clone(&account_usage) as Arc<dyn flotilla_resources::account_usage::UsageReadings>
                ))
                .build(),
            standing,
            standing_sets: Default::default(),

            crew: Arc::clone(&crew),
            leaf_subscription_diagnostics: projection_ports::LeafSubscriptionDiagnostics(leaf_subscriptions),
            message_receivers: projection_ports::MessageReceivers(Arc::clone(&messages)),
            messages,
            crew_progress: Arc::new(flotilla_resources::agent_activity::ProgressFacts::new(clock.now())),
            account_usage,
            convoy_engine_path,
            engine_convoys: convoys,
            convoy_records,
            brief_artifact_writer: Arc::clone(&brief_artifact_writer),
            session_id: uuid::Uuid::new_v4(),
            agent_state_store,
            daemon_socket_path: RwLock::new(None),
            clock: Arc::clone(&clock),
            decided_store: Arc::clone(&engine.service),
            reached,
            views,
            views_metrics,
            decided_store_metrics: Default::default(),
            change_request_branches: Default::default(),
            observation_records: Default::default(),
            owners: Arc::clone(&engine.owners) as Arc<dyn flotilla_resources::ownership::Owners>,
            message_publisher: std::sync::OnceLock::new(),
            owner_calls: std::sync::OnceLock::new(),
            fleet_name: std::sync::OnceLock::new(),
            versions: std::sync::OnceLock::new(),
            held_blobs: std::sync::OnceLock::new(),
            served_providers: std::sync::OnceLock::new(),
            session_logs: std::sync::OnceLock::new(),
            conversations: std::sync::OnceLock::new(),
            change_stream_rounds: Default::default(),
            lifecycle_reads: Arc::clone(&lifecycle_reads),
            accounts,
            forges,
            repositories,
            artifacts,
            projects,
            repository_observations,
            credentials,
            manifest_roots,
            hosts,
            change_request_observer,
            issue_observer,
            forge_ownership: ownership,
            crew_commands: tokio_util::task::TaskTracker::new(),
            resource_reads,
            attentions,
            discovered_checkouts: discovered_checkouts.clone(),
            default_branch_lookups,
            observed_checkout_reconciliation: Arc::clone(&observed_checkout_reconciliation),
            aggregator_projection_state: aggregator_projection_state.clone(),
            image_layer_refresh: Default::default(),
            provisioning_namespace: Arc::clone(&provisioning_namespace),
            fleet: Arc::new(FleetService::new(
                aggregator_projection_state.clone(),
                host_name.clone(),
                Some(CanonicalHostId::resolved(environment_manager.local_host_id().as_str())),
            )),
            repository_inspector: RwLock::new(None),
            charter_heads: Arc::default(),
            charter_authoring: Default::default(),
            operator_reconciler: RwLock::new(None),
            convoy_wakes: tokio::sync::broadcast::channel(64).0,
            ssh_host_vessels: std::sync::RwLock::new(None),
            ssh_environments,
            hosts_file_read,
            local_provider_statuses: RwLock::new(local_provider_statuses),
            local_placement_provider_statuses: RwLock::new(Vec::new()),
        };
        let daemon = Arc::new_cyclic(|self_weak| Self(Proven::new(state(self_weak))));
        daemon.observe_decided_store()?;
        daemon.install_message_path(
            Arc::clone(&engine.observations) as Arc<dyn flotilla_resources::observation_records::ObservationRecords>
        )?;
        engine.owners.install(Arc::new(flotilla_observation::forge_observation::DaemonOwners::new(
            daemon.forge_ownership(),
            Arc::clone(&daemon.provisioning_namespace),
        )))?;
        daemon.install_observation_records(engine.observations, engine.observation_failures)?;
        daemon.admission.install_change_request_branches(Arc::clone(&engine.change_request_branches))?;
        daemon
            .change_request_branches
            .set(engine.change_request_branches)
            .map_err(|_| "the change request branches are already installed".to_owned())?;
        daemon.change_request_observer.install_branch_probe(Arc::new(ForgeBranchProbe(Arc::downgrade(&daemon))))?;
        crew.set_turn_delivery_actuator(Arc::new(CrewTurnDeliveryActuator { crew: Arc::downgrade(&crew) })).await;
        let publisher: Arc<dyn flotilla_crew::leaf_engine::ResourceIntentPublisher> = Arc::new(HomeMessages(Arc::downgrade(&daemon)));
        crew.set_resource_intent_publisher(Arc::downgrade(&publisher));
        daemon.message_publisher.set(publisher).map_err(|_| "the message publisher is already installed".to_owned())?;

        let weak = Arc::downgrade(&daemon);
        let mut namespace_changes = daemon.checkout_namespace_changes.subscribe();
        tokio::spawn(flotilla_schema::reads::attributed(flotilla_schema::reads::caller("repository provider cache"), async move {
            while let Some(daemon) = weak.upgrade() {
                // Mark the current namespace before listing; a change during setup stays pending
                // and restarts the subscription below.
                namespace_changes.borrow_and_update();
                let namespace = daemon.provisioning_namespace().await;
                let repositories = daemon.resource_reads.listed::<Repository>();
                let setup = async {
                    // Watch before listing: an engine-served kind's watch cannot resume from a list.
                    let watch = repositories.record_changes(&namespace).await?;
                    let listed = repositories.local(&namespace).await?;
                    Ok::<_, flotilla_resources::ResourceError>((listed, watch))
                }
                .await;
                let (listed, mut watch) = match setup {
                    Ok(setup) => setup,
                    Err(error) => {
                        error!(%error, %namespace, "subscribe to repositories for provider cache eviction failed; subscribing again at the next namespace change");
                        drop(daemon);
                        if namespace_changes.changed().await.is_err() {
                            return;
                        }
                        continue;
                    }
                };
                let live = listed.iter().map(|repository| repository.metadata.name.as_str()).collect::<HashSet<_>>();
                daemon.admission.repository_change_requests().write().await.retain(|key, _| live.contains(key.to_string().as_str()));
                daemon
                    .repository_providers
                    .lock()
                    .await
                    .retain(|(cached_namespace, key), _| cached_namespace != &namespace || live.contains(key.to_string().as_str()));
                drop(daemon);
                loop {
                    let event = tokio::select! {
                        event = watch.next() => event,
                        changed = namespace_changes.changed() => {
                            if changed.is_err() { return; }
                            break;
                        }
                    };
                    let name = match event {
                        Some(Ok(Change { name, what: Happened::Deleted, .. })) => name,
                        Some(Ok(_)) => continue,
                        // Which repositories went is not known: they are listed again.
                        Some(Err(flotilla_resources::ResourceError::WatchExpired { .. })) => break,
                        // The watch reads the change again at the store's next commit.
                        Some(Err(error)) => {
                            warn!(%error, "repository provider cache watch could not read a change");
                            continue;
                        }
                        // Only with its store.
                        None => return,
                    };
                    let Some(daemon) = weak.upgrade() else { return };
                    daemon.admission.repository_change_requests().write().await.retain(|key, _| key.to_string() != name);
                    daemon
                        .repository_providers
                        .lock()
                        .await
                        .retain(|(cached_namespace, key), _| cached_namespace != &namespace || key.to_string() != name);
                }
            }
        }));

        Ok(daemon)
    }

    /// Returns the host name for this daemon.
    pub fn host_name(&self) -> &HostName {
        &self.host_name
    }

    pub fn node_id(&self) -> &NodeId {
        &self.node_id
    }

    /// Returns the session ID for this daemon instance.
    ///
    /// Generated once at startup via `Uuid::new_v4()`; the daemon's Hello states it.
    pub fn session_id(&self) -> uuid::Uuid {
        self.session_id
    }

    pub async fn set_local_placement_capabilities(&self, agent_adapters: &BTreeSet<String>, terminal_pools: &[String]) {
        let mut statuses = agent_adapters
            .iter()
            .map(|adapter| HostProviderStatus::available(AGENT_ADAPTER_PROVIDER_CATEGORY, adapter))
            .chain(terminal_pools.iter().map(|pool| HostProviderStatus::available(TERMINAL_POOL_PROVIDER_CATEGORY, pool)))
            .collect::<Vec<_>>();
        statuses.sort_by(|left, right| (&left.category, &left.implementation).cmp(&(&right.category, &right.implementation)));
        *self.local_placement_provider_statuses.write().await = statuses;
    }

    /// Report `providers`, activated since startup, among this host's.
    pub async fn add_local_providers(&self, providers: Vec<HostProviderStatus>) {
        let mut held = self.local_provider_statuses.write().await;
        for provider in providers {
            if !held.iter().any(|known| known.category == provider.category && known.implementation == provider.implementation) {
                held.push(provider);
            }
        }
    }

    /// Use `path` as the canonical capacity source for both local and
    /// federated convoy admission.
    pub fn set_admission_free_space_path(&self, path: PathBuf) {
        self.admission.set_free_space_path(path);
    }

    pub async fn set_brief_artifact_writer(&self, writer: Arc<dyn BriefArtifactWriter>) {
        *self.brief_artifact_writer.write().await = Some(writer);
    }

    pub fn local_environment_id(&self) -> &EnvironmentId {
        &self.local_environment_id
    }

    pub fn local_command_runner(&self) -> Option<Arc<dyn CommandRunner>> {
        self.environment_manager.environment_runner(&self.local_environment_id)
    }

    pub async fn set_repository_inspector(&self, inspector: Arc<dyn RepositoryInspector>) {
        *self.repository_inspector.write().await = Some(inspector);
    }

    pub async fn set_operator_reconciler(&self, reconciler: Arc<dyn OperatorReconciler>) {
        *self.operator_reconciler.write().await = Some(reconciler);
    }

    pub fn set_ssh_host_vessel_access(&self, access: Arc<dyn SshHostVesselAccess>) {
        *self.ssh_host_vessels.write().expect("SSH host vessels lock poisoned") = Some(access);
    }

    /// The runner for a session's files: its vessel's agent on an SSH
    /// host (#3792), otherwise its environment's runner. `None` when neither
    /// is known; an error when the vessel's agent cannot be reached.
    pub async fn command_runner_for_session(&self, session: &CrewSession) -> Option<Result<Arc<dyn CommandRunner>, String>> {
        let access = self.ssh_host_vessels.read().expect("SSH host vessels lock poisoned").clone();
        if let Some(runner) = match access {
            Some(access) => access.runner(session.environment(), session.launch().vessel()).await,
            None => None,
        } {
            return Some(runner);
        }
        self.command_runner_for_environment_ref(session.environment()).map(Ok)
    }

    pub async fn set_work_credential_reconciler(&self, reconciler: Arc<dyn WorkCredentialReconciler>) {
        self.crew.set_work_credential_reconciler(reconciler).await;
    }

    /// Where started convoys' report bodies are read (#4969).
    pub async fn set_artifact_bodies(&self, bodies: Arc<dyn flotilla_crew::children::ArtifactBodies>) {
        self.crew.set_artifact_bodies(bodies).await;
    }

    /// Where started convoys' report bodies are read: [`Self::set_artifact_bodies`]'s, or none.
    pub async fn artifact_bodies(&self) -> Arc<dyn flotilla_crew::children::ArtifactBodies> {
        self.crew.artifact_bodies().await
    }

    pub async fn set_vessel_suspension(&self, suspension: Arc<dyn flotilla_crew::ports::VesselSuspension>) {
        self.crew.set_vessel_suspension(suspension).await;
    }

    async fn repository_inspector(&self) -> Result<Arc<dyn RepositoryInspector>, String> {
        if let Some(inspector) = self.repository_inspector.read().await.clone() {
            return Ok(inspector);
        }
        let runner = self.local_command_runner().ok_or_else(|| "local repository inspector is unavailable".to_string())?;
        let host_ref = self.local_host_id().ok_or_else(|| "local Host identity is unavailable".to_string())?;
        let namespace = self.provisioning_namespace().await;
        let forges = self.listed::<Forge>().definitions(&namespace).await.map_err(|error| error.to_string())?;
        Ok(Arc::new(
            GitRepositoryInspector::new(
                runner,
                self.self_weak.upgrade().ok_or("repository inspector daemon unavailable")?
                    as Arc<dyn flotilla_vcs::vcs::CheckoutVcsResolver>,
                host_ref.to_string(),
            )
            .with_forges(forges.into_iter().map(|forge| forge.spec).collect())
            .with_charter_cache(self.charter_cache())
            .with_charter_heads(Arc::clone(&self.charter_heads))
            .with_git_tokens(self.charter_git_tokens.clone())
            .with_probe(self.discovery.blocking_probe.clone()),
        ))
    }

    pub async fn inspect_repository_path(&self, path: &Path, remote: Option<&str>) -> Result<RepositoryInspection, String> {
        let mut inspection = self.repository_inspector().await?.inspect_path(path, remote).await?;
        let spec = self.resolve_forge_identity(inspection.spec).await?;
        let (spec, replaces_prior_repository) = self.configure_inspected_repository(&inspection.checkout.path, spec).await?;
        inspection.spec = spec;
        inspection.replaces_prior_repository = replaces_prior_repository;
        Ok(inspection)
    }

    async fn configure_inspected_repository(&self, path: &Path, spec: RepositorySpec) -> Result<(RepositorySpec, bool), String> {
        let repository_key = self.observed_repository_key_for_path(path).await?;
        self.configure_repository_for_checkout(path, spec, repository_key.as_ref()).await
    }

    async fn configure_repository_for_checkout(
        &self,
        path: &Path,
        spec: RepositorySpec,
        repository_key: Option<&RepositoryKey>,
    ) -> Result<(RepositorySpec, bool), String> {
        if let Some(repository_key) = repository_key {
            let namespace = self.provisioning_namespace().await;
            let repositories = self.keyed::<Repository>();
            if let Ok(stored) = repositories.get(&namespace, &repository_key.to_string()).await {
                if !matches!(stored.spec.identity(), flotilla_resources::RepositoryIdentity::Remote { .. })
                    || !matches!(spec.identity(), flotilla_resources::RepositoryIdentity::Remote { .. })
                {
                    return self.configure_unassociated_repository(path, spec).await.map(|spec| (spec, false));
                }
                let live_remote = spec.live_remote().map(str::to_string);
                if let Some(live_remote) = live_remote.as_deref().filter(|remote| !stored.spec.declares_remote(remote)) {
                    match self.repository_inspector().await?.verify_continuity(path, &stored.spec).await {
                        RepositoryContinuity::Continuous { evidence } => {
                            info!(repo = %path.display(), old_repository = %repository_key, new_remote = %live_remote, %evidence, "preserving repository identity after continuity check");
                        }
                        RepositoryContinuity::Unproven { evidence } => {
                            info!(repo = %path.display(), old_repository = %repository_key, new_remote = %live_remote, %evidence, "minting repository identity because continuity is unproven");
                            return self.configure_unassociated_repository(path, spec).await.map(|spec| (spec, true));
                        }
                    }
                }
                let mut updated = stored.spec.clone();
                if let Some(live_remote) = live_remote {
                    updated = updated.update_remotes(live_remote)?;
                }
                if updated != stored.spec {
                    repositories
                        .update(&namespace, &InputMeta::from(&stored.metadata), &stored.metadata.resource_version, updated.clone())
                        .await
                        .map_err(|error| error.to_string())?;
                }
                return Ok((updated, false));
            }
        }
        self.configure_unassociated_repository(path, spec).await.map(|spec| (spec, false))
    }

    async fn configure_unassociated_repository(&self, _path: &Path, spec: RepositorySpec) -> Result<RepositorySpec, String> {
        self.resolve_declared_repository(spec).await
    }

    pub async fn repository_key_for_path(&self, path: &Path) -> Option<RepositoryKey> {
        self.observed_repository_key_for_path(path).await.ok().flatten()
    }

    async fn observed_repository_key_for_path(&self, path: &Path) -> Result<Option<RepositoryKey>, String> {
        let path = canonical_or_original(path);
        let namespace = self.provisioning_namespace().await;
        let checkouts = flotilla_admission::repository_addressing::local_checkouts_with_lifecycle_reads(
            &self.discovered_checkouts,
            &namespace,
            self.environment_manager.local_host_id().as_str(),
            self.lifecycle_reads.as_ref(),
        )
        .await?;
        let mut keys = checkouts
            .into_iter()
            .filter(|checkout| match &checkout.spec {
                ResourceCheckoutSpec::Observed(spec) => Path::new(&spec.path) == path,
                _ => {
                    checkout.status.as_ref().and_then(|status| status.path.as_deref()).is_some_and(|candidate| Path::new(candidate) == path)
                }
            })
            .map(|checkout| checkout.spec.repo_ref().clone())
            .collect::<BTreeSet<_>>();
        if keys.len() == 1 {
            Ok(keys.pop_first())
        } else if keys.is_empty() {
            Ok(None)
        } else {
            Err(format!("multiple repositories have an observed checkout at {}", path.display()))
        }
    }

    async fn resolve_repository_remote(&self, remote: &str) -> Result<RepositorySpec, String> {
        let spec = self.repository_inspector().await?.resolve_remote(remote).await?;
        let namespace = self.provisioning_namespace().await;
        let (spec, _) = self.plan_forge_move(&namespace, spec).await?;
        self.resolve_declared_repository(spec).await
    }

    async fn resolve_forge_identity(&self, spec: RepositorySpec) -> Result<RepositorySpec, String> {
        let namespace = self.provisioning_namespace().await;
        self.resolve_forge_identity_in(&namespace, spec).await
    }

    /// `spec` on its Forge, with the Repositories split from it moved onto it at this home.
    async fn resolve_forge_identity_in(&self, namespace: &str, spec: RepositorySpec) -> Result<RepositorySpec, String> {
        let (resolved, planned) = self.plan_forge_move(namespace, spec).await?;
        if let Some(planned) = planned {
            self.move_to_forge_identity(namespace, planned).await?;
        }
        Ok(resolved)
    }

    /// `spec` on its Forge, merged with the Repositories split from it, and what moving those onto
    /// it writes at this home; nothing is written (#4809).
    async fn plan_forge_move(&self, namespace: &str, spec: RepositorySpec) -> Result<(RepositorySpec, Option<ForgeMove>), String> {
        let Some(remote) = spec.live_remote() else {
            return Ok((spec, None));
        };
        let Some(forge) = forge_for_remote(&*self.listed::<Forge>(), namespace, remote).await? else { return Ok((spec, None)) };
        let resolved = spec.on_forge(&forge)?;
        self.plan_split_forge_repositories(namespace, &resolved, &forge).await
    }

    /// The move of every Repository whose remotes put it on `forge` as `observed`, under another
    /// key, onto `observed`'s key (#4809). It writes only what this home holds: its own record of
    /// the target, its own definitions naming a replaced key, and its own records of the replaced
    /// keys. A definition homed elsewhere moves when its home registers or refreshes it; until no
    /// home's definition names a replaced key, this home keeps its record of that key as it is.
    async fn plan_split_forge_repositories(
        &self,
        namespace: &str,
        observed: &RepositorySpec,
        forge: &flotilla_resources::ForgeSpec,
    ) -> Result<(RepositorySpec, Option<ForgeMove>), String> {
        let repositories = self.listed::<Repository>();
        let target_key = observed.key();
        let target_name = target_key.to_string();
        let mut merged = observed.clone();
        let mut old_sources = Vec::new();
        let mut old_local = Vec::new();
        let mut own_target = None;
        let mut replacements = BTreeSet::new();
        let sources = repositories.listed(namespace).await.map_err(|error| error.to_string())?;
        for source in sources {
            let local = matches!(source.provenance, ResourceProvenance::Local);
            let repository = source.object;
            let Ok(normalized) = repository.spec.clone().on_forge(forge) else { continue };
            if normalized.key() != target_key {
                continue;
            }
            merged = merged.merge_forge_migration(&normalized)?;
            if repository.metadata.name != target_name {
                replacements.insert(RepositoryKey(repository.metadata.name.clone()));
                if local {
                    old_local.push(repository.clone());
                }
                old_sources.push(repository);
            } else if local {
                own_target = Some(repository);
            }
        }
        if replacements.is_empty() {
            return Ok((merged, None));
        }
        let mut target_meta = own_target
            .as_ref()
            .map_or_else(|| InputMeta::builder().name(target_name.clone()).build(), |existing| InputMeta::from(&existing.metadata));
        for source in &old_sources {
            for (label, value) in &source.metadata.labels {
                if target_meta.labels.insert(label.clone(), value.clone()).is_some_and(|previous| previous != *value) {
                    return Err(format!("Repository metadata label `{label}` conflicts during forge identity sweep"));
                }
            }
            // Annotations are bookkeeping about each record (bootstrap commit, last sync,
            // authoring root), so split records routinely disagree. The surviving record's
            // values win; a source only fills annotations the survivor lacks.
            for (annotation, value) in &source.metadata.annotations {
                if annotation == SUPERSEDED_BY_ANNOTATION {
                    continue;
                }
                target_meta.annotations.entry(annotation.clone()).or_insert_with(|| value.clone());
            }
        }
        // The replaced keys a definition homed elsewhere still names.
        let mut retained = BTreeSet::new();
        let projects = definition_rewrites(
            self.listed::<Project>().resolved(namespace).await.map_err(|error| error.to_string())?,
            &replacements,
            &mut retained,
            |project, replacements| rewrite_project_repositories(project, replacements, &target_key),
        )?;
        let templates = definition_rewrites(
            self.listed::<WorkflowTemplate>().resolved(namespace).await.map_err(|error| error.to_string())?,
            &replacements,
            &mut retained,
            |template, replacements| {
                let mut spec = template.spec.clone();
                let mut meta = InputMeta::from(&template.metadata);
                let mut changed = rewrite_repository_annotations(&mut meta, replacements, &target_name);
                for vessel in &mut spec.vessels {
                    if let Some(refs) = &mut vessel.repository_refs {
                        changed |= rewrite_repository_keys(refs, replacements, &target_key);
                    }
                    for refs in vessel.credential_scopes.values_mut() {
                        changed |= rewrite_repository_set(refs, replacements, &target_key);
                    }
                }
                Ok(changed.then_some((meta, spec)))
            },
        )?;
        let grants = definition_rewrites(
            self.listed::<CredentialGrant>().resolved(namespace).await.map_err(|error| error.to_string())?,
            &replacements,
            &mut retained,
            |grant, replacements| {
                let mut spec = grant.spec.clone();
                let mut meta = InputMeta::from(&grant.metadata);
                let mut changed = rewrite_repository_annotations(&mut meta, replacements, &target_name);
                changed |= rewrite_repository_set(&mut spec.selector.repositories, replacements, &target_key);
                for scope in spec.landing_credentials.values_mut() {
                    if let LandingCredentialScope::Branch { repository, .. } = scope {
                        if replacements.contains(repository) {
                            *repository = target_key.clone();
                            changed = true;
                        }
                    }
                }
                Ok(changed.then_some((meta, spec)))
            },
        )?;
        old_local.retain(|source| !retained.contains(&RepositoryKey(source.metadata.name.clone())));
        let planned = ForgeMove {
            target: target_key,
            merged: merged.clone(),
            target_meta,
            own_target,
            replacements,
            projects,
            templates,
            grants,
            retired: old_local,
        };
        Ok((merged, Some(planned)))
    }

    /// Writes `planned` at this home: every record it writes is this home's own.
    async fn move_to_forge_identity(&self, namespace: &str, planned: ForgeMove) -> Result<(), String> {
        let ForgeMove { target, merged, target_meta, own_target, replacements, projects, templates, grants, retired } = planned;
        let repositories = self.listed::<Repository>();
        match own_target {
            Some(existing) if existing.spec != merged || InputMeta::from(&existing.metadata) != target_meta => {
                repositories
                    .update(namespace, &target_meta, &existing.metadata.resource_version, merged)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            None => {
                repositories.create(namespace, &target_meta, merged).await.map_err(|error| error.to_string())?;
            }
            Some(_) => {}
        }
        for state in self.repos.write().await.values_mut() {
            if state.repository_key.as_ref().is_some_and(|key| replacements.contains(key)) {
                state.repository_key = Some(target.clone());
            }
        }
        let project_records = self.listed::<Project>();
        for (meta, spec) in projects {
            project_records.apply(namespace, ApplyMeta::of(&meta), spec).await.map_err(|error| error.to_string())?;
        }
        let template_records = self.listed::<WorkflowTemplate>();
        for (meta, spec) in templates {
            template_records.apply(namespace, ApplyMeta::of(&meta), spec).await.map_err(|error| error.to_string())?;
        }
        let grant_records = self.listed::<CredentialGrant>();
        for (meta, spec) in grants {
            grant_records.apply(namespace, ApplyMeta::of(&meta), spec).await.map_err(|error| error.to_string())?;
        }
        let target_name = target.to_string();
        for source in retired {
            let key = RepositoryKey(source.metadata.name.clone());
            if self.repository_has_live_checkouts(&key).await? {
                let mut meta = InputMeta::from(&source.metadata);
                meta.annotations.insert(SUPERSEDED_BY_ANNOTATION.to_string(), target_name.clone());
                repositories
                    .update(namespace, &meta, &source.metadata.resource_version, source.spec.clone())
                    .await
                    .map_err(|error| error.to_string())?;
            } else {
                self.discovered_checkouts.forget_repository(&key);
                repositories.delete(namespace, &source.metadata.name).await.map_err(|error| error.to_string())?;
            }
        }
        Ok(())
    }

    /// Whether the engine holds a checkout of `repository` that has not ended, at any home (#3108).
    /// One that does not read may not have ended.
    async fn repository_has_live_checkouts(&self, repository: &RepositoryKey) -> Result<bool, String> {
        let reads = self.lifecycle_reads();
        let repository = repository.clone();
        let launches = tokio::task::spawn_blocking(carry(move || reads.checkouts()?.live_of(&repository, None)))
            .await
            .map_err(|error| error.to_string())??;
        let live = || flotilla_resources::checkout_records::latest_launches(&launches.found).values().any(|launch| !launch.reading.ended());
        Ok(!launches.unreadable.is_empty() || live())
    }

    async fn resolve_declared_repository(&self, observed: RepositorySpec) -> Result<RepositorySpec, String> {
        let flotilla_resources::RepositoryIdentity::Remote { canonical_remote } = observed.identity() else {
            return Ok(observed);
        };
        let namespace = self.provisioning_namespace().await;
        let matching_sources = self
            .listed::<Repository>()
            .listed(&namespace)
            .await
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|repository| repository.object)
            .filter(|repository| repository.spec.declares_remote(canonical_remote))
            .collect::<Vec<_>>();
        let mut matches_by_name = BTreeMap::<String, Vec<ResourceObject<Repository>>>::new();
        for repository in matching_sources {
            matches_by_name.entry(repository.metadata.name.clone()).or_default().push(repository);
        }
        let mut matches = Vec::with_capacity(matches_by_name.len());
        for sources in matches_by_name.into_values() {
            let declared_remotes = sources
                .iter()
                .filter(|repository| repository.spec.remotes().len() > 1)
                .map(|repository| repository.spec.remotes())
                .collect::<BTreeSet<_>>();
            if declared_remotes.len() > 1 {
                return Err(format!("remote `{canonical_remote}` has conflicting declarations for one Repository"));
            }
            matches.push(
                sources
                    .iter()
                    .find(|repository| repository.spec.remotes().len() > 1)
                    .unwrap_or_else(|| sources.first().expect("Repository source group cannot be empty"))
                    .clone(),
            );
        }
        let declared = matches.iter().filter(|repository| repository.spec.remotes().len() > 1).collect::<Vec<_>>();
        match declared.as_slice() {
            [repository] => return repository.spec.clone().update_remotes(canonical_remote),
            [_, _, ..] => return Err(format!("remote `{canonical_remote}` is declared by multiple Repositories")),
            [] => {}
        }
        match matches.as_slice() {
            [] => Ok(observed),
            [repository] => repository.spec.clone().update_remotes(canonical_remote),
            _ => Err(format!("remote `{canonical_remote}` is declared by multiple Repositories")),
        }
    }

    pub fn local_environment_bag(&self) -> Option<EnvironmentBag> {
        self.environment_manager.environment_bag(&self.local_environment_id)
    }

    pub async fn fetch_issue_by_ref(&self, reference: &flotilla_protocol::IssueRef) -> Result<flotilla_protocol::Issue, String> {
        self.issue_provider_for_source(&reference.source).await?.fetch_by_id(reference).await
    }

    /// Resolve a portable issue source to a provider capability installed on
    /// this host. Provider names and credentials remain local.
    pub async fn issue_provider_for_source(&self, source: &flotilla_protocol::IssueSource) -> Result<Arc<dyn IssueProvider>, String> {
        self.issue_query_port.provider_for_source(source).await
    }

    /// Resolve a curated query scope to external issue sources. Repository
    /// keys live in the daemon provisioning namespace; Project scopes carry
    /// their namespace explicitly.
    pub async fn resolve_issue_sources(
        &self,
        scope: &flotilla_protocol::QueryScope,
    ) -> Result<Vec<flotilla_protocol::IssueSource>, String> {
        Ok(self.resolve_issue_source_bindings(scope).await?.into_iter().map(|binding| binding.source).collect())
    }

    pub async fn resolve_issue_source_bindings(
        &self,
        scope: &flotilla_protocol::QueryScope,
    ) -> Result<Vec<flotilla_resources::ResolvedIssueSourceBinding>, String> {
        let project = self
            .keyed::<Project>()
            .get(&scope.namespace, &scope.name)
            .await
            .map_err(|error| format!("project {}/{}: {error}", scope.namespace, scope.name))?;
        match resolve_project_issue_sources(&*self.keyed::<Repository>(), &scope.namespace, &project.spec).await {
            IssueSourceResolution::Available { bindings } => Ok(bindings),
            IssueSourceResolution::Unavailable(IssueSourceUnavailable::RepositoryUnavailable { repository, message }) => {
                Err(format!("repository {repository}: {message}"))
            }
            IssueSourceResolution::Unavailable(IssueSourceUnavailable::InvalidBindings { message }) => Err(message),
            IssueSourceResolution::Unavailable(IssueSourceUnavailable::NoIssueSource) => {
                Err(format!("project {}/{} has no issue source", scope.namespace, scope.name))
            }
        }
    }

    /// Resolve a session or checkout's environment resource reference to its runner.
    pub fn command_runner_for_environment_ref(&self, env_ref: &str) -> Option<Arc<dyn CommandRunner>> {
        self.resolve_environment_ref(env_ref).map(|environment| environment.runner)
    }

    /// Marks start-up environment adoption as pending; call before clients can reach the daemon.
    pub fn begin_environment_adoption(&self) {
        self.environment_adoption.send_replace(false);
    }

    /// Records that start-up adoption has run to the end, whether or not every environment came back.
    pub fn finish_environment_adoption(&self) {
        self.environment_adoption.send_replace(true);
    }

    async fn wait_for_environment_adoption(&self) {
        let mut adopted = self.environment_adoption.subscribe();
        if tokio::time::timeout(ENVIRONMENT_ADOPTION_DEADLINE, adopted.wait_for(|adopted| *adopted)).await.is_err() {
            tracing::warn!(deadline = ?ENVIRONMENT_ADOPTION_DEADLINE, "environment adoption still pending at deadline; taking inventory anyway");
        }
    }

    /// Resolve once when a caller needs both the runner and its registered identity.
    pub fn resolve_environment_ref(&self, env_ref: &str) -> Option<ResolvedEnvironment> {
        self.environment_manager.resolve_environment_ref(env_ref)
    }

    /// VCS operations for a private charter object cache do not require a
    /// discovered checkout or a worktree registration.
    pub fn local_charter_vcs(&self) -> Result<Arc<dyn flotilla_vcs::vcs::Vcs>, String> {
        let runner = self.local_command_runner().ok_or("local charter runner unavailable")?;
        Ok(Arc::new(flotilla_vcs::vcs::FlotillaVcs::object_cache(runner).with_tokens(self.charter_git_tokens.clone())))
    }

    pub async fn local_vcs_for_checkout(&self, checkout: &Path) -> Result<Arc<dyn flotilla_vcs::vcs::Vcs>, String> {
        self.vcs_for_checkout(&self.local_environment_id, checkout).await
    }

    pub fn environment_registry_for_environment(&self, env_id: &EnvironmentId) -> Option<Arc<ProviderRegistry>> {
        self.environment_manager.environment_registry(env_id)
    }

    /// The SSH environments this daemon's configuration names, whether or not each is registered.
    pub fn ssh_environments(&self) -> &[Arc<SshEnvironment>] {
        &self.ssh_environments
    }

    /// The SSH hosts `hosts.toml` named as this daemon started, whether or not each is registered;
    /// none where the file was missing or could not be read, which says nothing of any host.
    pub fn listed_ssh_hosts(&self) -> Option<Vec<Arc<SshEnvironment>>> {
        self.hosts_file_read.then(|| self.ssh_environments.iter().filter(|ssh| ssh.host_direct).cloned().collect())
    }

    /// Registers `ssh` if it is not yet, and otherwise detects its tools again if one of their
    /// probes has not answered. The environment it is registered as.
    pub async fn look_at_ssh_environment(&self, ssh: &SshEnvironment) -> Result<EnvironmentId, String> {
        self.look_at_ssh(ssh, false).await
    }

    async fn look_at_ssh(&self, ssh: &SshEnvironment, detect_again: bool) -> Result<EnvironmentId, String> {
        let _looking = ssh.looking.lock().await;
        let Some(id) = ssh.registered() else { return ssh.register(&self.environment_manager, &self.discovery).await };
        let gone = || format!("SSH environment {id} is not registered");
        let before = self.environment_manager.environment_bag(&id).ok_or_else(gone)?;
        if detect_again || !before.unanswered().is_empty() {
            let runner = self.environment_manager.environment_runner(&id).ok_or_else(gone)?;
            let remote_env = ssh.environment_variables(&*runner).await?;
            let bag = ssh.detect(&self.discovery, &*runner, &remote_env, &before).await;
            self.environment_manager.update_direct_environment_bag(&id, bag)?;
        }
        Ok(id)
    }

    /// Direct SSH environments explicitly opted into host-direct placement.
    /// Their environment key is derived from the remote host's stable ID.
    pub fn ssh_host_environments(&self) -> Vec<(EnvironmentId, flotilla_discovery::environment_manager::DirectEnvironmentState)> {
        self.environment_manager
            .managed_environments()
            .into_iter()
            .filter_map(|(id, managed)| match managed {
                flotilla_discovery::environment_manager::ManagedEnvironmentKind::Direct(state)
                    if state.host_id.as_ref().is_some_and(|host| id.as_str() == host_direct_environment_name(host.as_str())) =>
                {
                    Some((id, state))
                }
                _ => None,
            })
            .collect()
    }

    pub fn register_provisioned_environment(
        &self,
        env_id: EnvironmentId,
        handle: EnvironmentHandle,
        env_bag: EnvironmentBag,
        registry: Option<Arc<ProviderRegistry>>,
    ) -> Result<(), String> {
        self.environment_manager.register_provisioned_environment(env_id, handle, env_bag, registry)
    }

    pub fn remove_provisioned_environment(&self, env_id: &EnvironmentId) -> bool {
        self.environment_manager.remove_provisioned_environment(env_id).is_some()
    }

    pub fn discovery_runtime(&self) -> &DiscoveryRuntime {
        &self.discovery
    }

    /// Mint the tokens granted projects' GitHub is read with from `source`. Until then their reads
    /// say that this host does not mint tokens yet.
    pub fn install_github_token_source(&self, source: Arc<dyn github_readers::GithubTokenSource>) {
        assert!(self.github_tokens.set(source).is_ok(), "one source mints GitHub read tokens");
    }

    /// The credential the `repository` (`owner/name`) of `service` is read with.
    pub async fn github_reader(
        &self,
        service: &str,
        repository: &str,
    ) -> Result<flotilla_discovery::observation_credentials::GithubReader, String> {
        let namespace = self.provisioning_namespace().await;
        let subject = flotilla_discovery::observation_credentials::ReadSubject::builder()
            .namespace(&namespace)
            .service(service)
            .repository(repository)
            .build();
        self.discovery.observation_credentials.reader(&subject).await
    }

    /// The runner of `repository`'s `gh` reads: its credential's, or this host's.
    pub async fn github_runner(&self, repository: &RepositorySpec) -> Result<Arc<dyn CommandRunner>, String> {
        let host = &self.discovery.runner;
        match repository.forge() {
            Some(forge) => Ok(self.github_reader(&forge.service_url, &forge.repository).await?.runner(host)),
            None => Ok(Arc::clone(host)),
        }
    }

    pub fn local_host_id(&self) -> Option<flotilla_protocol::qualified_path::HostId> {
        self.environment_manager.host_id_for_environment(&self.local_environment_id)
    }

    pub fn agent_state_store(&self) -> &flotilla_agent::SharedAgentStateStore {
        &self.agent_state_store
    }

    /// Stops this daemon's own work as its process stops: the forge observers' refreshes end and
    /// the crew commands running finish, for each writes this daemon's store.
    pub async fn stop(&self) {
        self.change_request_observer.stop().await;
        self.issue_observer.stop().await;
        self.crew_commands.close();
        self.crew_commands.wait().await;
    }

    pub async fn set_daemon_socket_path(&self, path: PathBuf) {
        *self.daemon_socket_path.write().await = Some(path);
    }

    pub async fn daemon_socket_path(&self) -> Option<PathBuf> {
        self.daemon_socket_path.read().await.clone()
    }

    /// Override the provisioning namespace used for daemon-side resource lookups
    /// (e.g. `ConvoyWorkForceComplete`). Called by the daemon runtime at startup with
    /// `RuntimeOptions::namespace`.
    pub async fn set_provisioning_namespace(&self, namespace: String) {
        self.resource_reads.serve_in(&namespace);
        *self.provisioning_namespace.write().expect("provisioning namespace lock poisoned") = namespace;
        self.checkout_namespace_changes.send_replace(());
    }

    pub async fn provisioning_namespace(&self) -> String {
        action_namespace::provisioning_namespace(&self.provisioning_namespace)
    }

    fn start_context_free_command(&self, command_id: u64, description: String) -> flotilla_protocol::RepoIdentity {
        action_events::ActionEvents { node_id: &self.node_id, sink: &self.event_sink }.start(command_id, description)
    }

    fn finish_context_free_command(
        &self,
        command_id: u64,
        repo_identity: flotilla_protocol::RepoIdentity,
        result: flotilla_protocol::CommandValue,
    ) {
        action_events::ActionEvents { node_id: &self.node_id, sink: &self.event_sink }.finish(command_id, repo_identity, result)
    }

    pub async fn aggregator_projection_state(&self) -> AggregatorProjectionState {
        self.aggregator_projection_state.clone()
    }

    /// Reports the decided store's serving health and lock holds, once, during composition.
    fn observe_decided_store(&self) -> Result<(), String> {
        let service = &self.decided_store;
        let fleet = Arc::clone(&self.fleet);
        let clock = Arc::clone(&self.clock);
        service.observe_serving(Arc::new(move |result| {
            use flotilla_projections::fleet::ChangeStreamUpdate;
            let update = match result {
                Ok(round) if round.snapshot => ChangeStreamUpdate::Healthy { watermark: round.watermark, at: clock.now() },
                Ok(round) => ChangeStreamUpdate::Progress(round.watermark),
                Err(error @ StoreError::ResourceLimit { .. }) => {
                    ChangeStreamUpdate::Failure { watermark: None, message: error.to_string() }
                }
                // Source health here diagnoses unservable resources only. Consumer
                // disconnects and transport errors are reported by each follower.
                Err(_) => return,
            };
            fleet.report_serving(update);
        }))?;
        let metrics = Arc::clone(&self.decided_store_metrics);
        service.store().time_holds(Arc::new(move |hold: flotilla_engine_store::store::Hold| {
            metrics.hold(&hold.caller, hold.write, hold.wait, hold.held, hold.queued);
        }))?;
        Ok(())
    }

    /// Installs the engine's provisioning readings during composition (#3629 layer 4). Their
    /// AgentSessions are this daemon's own, read from its decided store with what it has seen
    /// of its crews' progress (#3108), and so are its Convoys, the engine's launches. Cached
    /// checkout providers then follow the checkout lifetimes they read.
    pub fn install_lifecycle_reads(&self, reads: Arc<dyn flotilla_projections::ports::LifecycleReads>) -> Result<(), String> {
        let reads: Arc<dyn flotilla_projections::ports::LifecycleReads> = Arc::new(projection_ports::DecidedReads {
            reads,
            agent_sessions: DecidedAgentSessions::new(self.decided_store(), Arc::clone(&self.clock), Arc::clone(&self.crew_progress)),
            convoys: Arc::clone(&self.convoy_records),
        });
        self.lifecycle_reads.install(Arc::clone(&reads))?;
        // A convoy's change request stays demanded until the checkouts it holds are released.
        self.change_request_observer.install_lifecycle_reads(Arc::clone(&reads))?;
        if tokio::runtime::Handle::try_current().is_ok() {
            self.crew_changes.follow(Arc::clone(&reads));
        }
        // A port serving no checkouts holds no checkout lifetimes to follow; the follower runs on
        // the runtime composing this daemon.
        if reads.checkouts().is_ok() && tokio::runtime::Handle::try_current().is_ok() {
            self.follow_checkout_provider_lifetimes()?;
        }
        Ok(())
    }

    /// The attentions: the engine's once its Message path is installed; refused before.
    pub fn attentions(&self) -> Arc<dyn flotilla_resources::attentions::Attentions> {
        Arc::clone(&self.attentions) as _
    }

    /// Which home observes each forge source, as this daemon's observers judge it.
    pub fn forge_ownership(&self) -> flotilla_observation::forge_observation::SourceOwnership {
        self.forge_ownership.clone()
    }

    /// The Host port the planners read (#4413): the engine's Host records.
    pub fn host_records(&self) -> Arc<dyn flotilla_resources::host_records::HostRecords> {
        self.hosts.clone()
    }

    /// The generic resource read surface (#4412 E): the resource verbs and the Aggregator read
    /// through it, never a controller.
    pub fn resource_reads(&self) -> flotilla_read_surface::ResourceReads {
        self.resource_reads.clone()
    }

    /// `R`'s keyed reads and writes, through the read surface.
    fn keyed<R: flotilla_resources::Resource>(&self) -> Arc<dyn KindKeyed<R>> {
        self.resource_reads.keyed::<R>()
    }

    /// `R`'s whole-kind reads, through the read surface: for operator and command paths.
    fn listed<R: flotilla_resources::Resource>(&self) -> Arc<dyn KindListed<R>> {
        self.resource_reads.listed::<R>()
    }

    /// The artifacts as the engine holds them.
    pub fn artifact_records(&self) -> Arc<dyn flotilla_resources::artifact_records::ArtifactRecords> {
        Arc::clone(&self.artifacts)
    }

    /// The Forge port: keyed and indexed reads of the declared forges, with no listing.
    pub fn forge_records(&self) -> Arc<dyn flotilla_resources::forge_records::ForgeRecords> {
        self.forges.clone()
    }

    /// The Repository port: keyed and indexed reads, with no listing.
    pub fn repository_records(&self) -> Arc<dyn flotilla_resources::repository_records::RepositoryRecords> {
        self.repositories.clone()
    }

    /// What the Repository controller reads and writes of the repositories this home holds.
    pub fn repository_observations(&self) -> Arc<dyn flotilla_resources::repository_records::RepositoryObservations> {
        self.repository_observations.clone()
    }

    /// The credential declarations' and grants' changes.
    pub fn credential_records(&self) -> Arc<dyn flotilla_resources::credential_records::CredentialRecords> {
        self.credentials.clone()
    }

    /// The account kinds' records: the engine's.
    pub fn account_records(&self) -> Arc<dyn flotilla_resources::account_access::AccountRecords> {
        self.accounts.clone()
    }

    /// A tick whenever any home's change request records change: the forge observers' writes,
    /// what their branch probes find among them.
    pub async fn change_request_record_changes(&self) -> Result<futures::stream::BoxStream<'static, ()>, String> {
        self.observation_records.get().ok_or("the change request records are not installed")?.changes().await
    }

    /// Serves ChangeRequest and Issue from the engine's records, and has
    /// the observers write only what they observe. Records nothing demands after one lease are
    /// swept.
    pub fn install_observation_records(
        &self,
        records: Arc<flotilla_provisioning::engine::observations::EngineObservations>,
        failures: Arc<dyn flotilla_resources::engine_records::ObservationFailures>,
    ) -> Result<(), String> {
        install_engine_port(&self.resource_reads, Arc::clone(&records) as Arc<dyn flotilla_store::ServesKinds>)?;
        self.observation_records.set(records).map_err(|_| "the observation records are already installed".to_owned())?;
        self.change_request_observer.engine().install(Arc::clone(&failures))?;
        self.issue_observer.engine().install(failures)?;
        let (change_requests, issues) = (self.change_request_observer.clone(), self.issue_observer.clone());
        tokio::spawn(flotilla_schema::reads::attributed(flotilla_schema::reads::caller("observation sweep"), async move {
            tokio::time::sleep(change_requests.stale_after()).await;
            if let Err(error) = change_requests.sweep_undemanded().await {
                tracing::warn!(%error, "sweep undemanded change request observations");
            }
            if let Err(error) = issues.sweep_undemanded().await {
                tracing::warn!(%error, "sweep undemanded issue observations");
            }
        }));
        Ok(())
    }

    /// The ManifestRoots: the engine's.
    pub fn manifest_roots(&self) -> Arc<dyn flotilla_resources::manifest_roots::ManifestRoots> {
        self.manifest_roots.clone()
    }

    /// Refuse engine-enabled startup until its lifecycle read port is installed.
    pub fn require_lifecycle_reads_installed(&self) -> Result<(), String> {
        self.lifecycle_reads.require_installed()
    }

    /// The provisioning readings the views consult: the engine's once installed, none before.
    pub fn lifecycle_reads(&self) -> Arc<dyn flotilla_projections::ports::LifecycleReads> {
        self.lifecycle_reads.clone()
    }

    /// Installs the Message path opened at composition (#3317) into its readers: the daemon's
    /// attentions and the Message records.
    fn install_message_path(
        &self,
        observations: Arc<dyn flotilla_resources::observation_records::ObservationRecords>,
    ) -> Result<(), String> {
        let primitives = Arc::clone(&self.messages);
        primitives.install_lifecycle_reads(self.lifecycle_reads())?;
        primitives.install_record_ports(flotilla_engine_messages::keyed_reads::RecordPorts {
            forges: Arc::clone(&self.forges),
            repositories: Arc::clone(&self.repositories),
            artifacts: Arc::clone(&self.artifacts),
            projects: Arc::clone(&self.projects),
            observations,
        })?;
        let (change_request, issue) = self.crew.message_observation_staleness();
        primitives.install_observation_staleness(change_request, issue)?;
        let views = self.views().clone();
        primitives.install_person_names(Arc::new(people_tables::Names(Arc::clone(&self.fleet_people))))?;
        primitives.install_host_names(Arc::new(move |home| {
            use flotilla_provisioning::stored::host::{Connection, HostRecord};
            use flotilla_schema::read::EngineRead;
            let read = views.read().ok()?;
            let state = read.in_place();
            let mut named = None;
            for host in state.every_at::<HostRecord>(home).ok()?.flatten() {
                let (Ok(connection), Ok(name)) = (host.get(HostRecord::CONNECTION), host.get(HostRecord::DISPLAY_NAME)) else { continue };
                if connection == Connection::DAEMON && !name.is_empty() {
                    named = Some(name.to_owned());
                    break;
                }
            }
            named
        }))?;
        self.attentions.install(Arc::clone(&primitives) as Arc<dyn flotilla_resources::attentions::Attentions>);
        let records = Arc::new(MessageRecords::new(primitives, Arc::clone(&self.provisioning_namespace)));
        install_engine_port(&self.resource_reads, records)?;
        Ok(())
    }

    /// The crew's Messages: the engine's.
    pub fn crew_message_path(&self) -> flotilla_crew::ports::MessagePath {
        Arc::clone(&self.messages) as _
    }

    /// The engine Convoys at this daemon's home.
    pub fn engine_convoys(&self) -> &Arc<Convoys> {
        &self.engine_convoys
    }

    /// The engine's Convoys.
    pub fn convoy_engine_path(&self) -> flotilla_resources::convoy::engine::EngineConvoyPath {
        Arc::clone(&self.convoy_engine_path)
    }

    /// What this daemon's crews last reported of their accounts' usage windows (#5045).
    pub fn account_usage(&self) -> Arc<flotilla_resources::account_usage::AccountUsage> {
        Arc::clone(&self.account_usage)
    }

    /// What this daemon has seen of its crews' progress beside their AgentSessions.
    pub fn crew_progress(&self) -> Arc<flotilla_resources::agent_activity::ProgressFacts> {
        Arc::clone(&self.crew_progress)
    }

    /// The engine's Message path over the decided store, opened at composition.
    pub fn message_primitives(&self) -> Arc<flotilla_engine_messages::MessagePrimitives> {
        Arc::clone(&self.messages)
    }

    /// A round of this home's own log after `after`, for another host's follower: its encoded
    /// frames, ending with a keepalive or a failure. Dropping the receiver ends the round.
    pub fn open_change_stream(&self, after: Option<u64>) -> Result<tokio::sync::mpsc::Receiver<Vec<u8>>, String> {
        let clock = Arc::clone(&self.clock);
        self.change_stream_rounds.open(
            self.decided_store(),
            after,
            Arc::new(move || flotilla_schema::Timestamp::from_datetime(&clock.now())),
        )
    }

    /// The decided store's load metrics: each write it commits, local or applied from another
    /// home, with how long it ran.
    pub fn decided_store_metrics(&self) -> Arc<flotilla_store::load_metrics::StoreLoadMetrics> {
        Arc::clone(&self.decided_store_metrics)
    }

    /// The views every reader reads, built from the decided log.
    pub fn views(&self) -> &flotilla_engine_store::views::Views {
        &self.views
    }

    /// How far behind each home's commits the views have been.
    pub fn views_metrics(&self) -> Arc<flotilla_store::load_metrics::ViewsLoadMetrics> {
        Arc::clone(&self.views_metrics)
    }

    /// How far the views this daemon's reads are answered from have reached.
    pub fn reached(&self) -> Arc<dyn flotilla_resources::reached::Reached> {
        Arc::clone(&self.reached)
    }

    /// The decided store composed with this daemon.
    pub fn decided_store(&self) -> Arc<flotilla_engine_store::stream::Service> {
        Arc::clone(&self.decided_store)
    }

    pub fn config_store(&self) -> Arc<ConfigStore> {
        Arc::clone(&self.config)
    }

    pub async fn subscribe_wait(
        &self,
        connection_id: uuid::Uuid,
        request: flotilla_protocol::WaitSubscriptionRequest,
    ) -> Result<uuid::Uuid, String> {
        self.crew.subscribe_wait(connection_id, request).await
    }

    pub async fn unsubscribe_waits(&self, connection_id: uuid::Uuid) {
        self.crew.unsubscribe_waits(connection_id).await;
    }

    /// The launches operators ask the Convoy controller to reconcile now, from when it subscribes.
    pub fn convoy_wakes(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.convoy_wakes.subscribe()
    }

    /// Wakes the Convoy controller for this home's launch `name`, writing nothing; a launch
    /// this home does not hold is refused as not found. One whose crew has not started is started
    /// now, waiting out no refusal (#5633).
    async fn wake_convoy(&self, namespace: &str, name: &str) -> Result<String, String> {
        let launch = match self.engine_convoys.launch(name)? {
            Some(launch) => Some(launch),
            None => self.engine_convoys.get(name)?,
        };
        let Some(launch) = launch else { return Err(format!("Convoy/{name} not found")) };
        let unstarted = convoy_reads::here(self.lifecycle_reads().as_ref(), launch.name())?;
        if let Some(convoy) = unstarted.filter(|convoy| !convoy.launch.started() && !convoy.is_over()) {
            return self.standing.roll(self, namespace, convoy.name()).await;
        }
        if self.convoy_wakes.send(launch.name().to_owned()).is_err() {
            return Err(format!("Convoy/{name}: the Convoy controller is not running on this daemon"));
        }
        Ok(format!("Convoy/{name} woken"))
    }

    pub async fn watch_change_request_convoy_demands(&self, namespace: &str) {
        self.crew.watch_change_request_convoy_demands(namespace).await;
    }

    /// What this home's lookups of its repositories' default branches came to: written by the
    /// Repository controller, read by admission.
    pub fn default_branch_lookups(&self) -> DefaultBranchLookups {
        self.default_branch_lookups.clone()
    }

    /// The checkouts this host's refresh discovered.
    pub fn discovered_checkouts(&self) -> DiscoveredCheckouts {
        self.discovered_checkouts.clone()
    }

    /// Whether this host follows `home`'s log now, through an available Binding of its front door.
    pub fn follows_home(&self, home: &NodeId) -> bool {
        self.message_primitives().followed_homes().contains(home.as_str())
    }

    /// The other homes whose logs this host follows now.
    pub fn followed_homes(&self) -> Vec<NodeId> {
        self.message_primitives().followed_homes().into_iter().map(NodeId::new).collect()
    }

    /// Tells this host's subscribers that `home` is linked, or no longer is: replication follows it
    /// through an available Binding of its front door, or has stopped.
    pub async fn set_home_linked(&self, home: &NodeId, linked: bool) {
        self.linked_homes.send_if_modified(|homes| if linked { homes.insert(home.clone()) } else { homes.remove(home) });
        self.host_registry.set_linked(home, linked, &|event| self.event_sink.emit(event)).await;
    }

    /// Tells this host which homes its fleet's designation lists: `None` while the designation does
    /// not say, or the home of an instance it lists is not known.
    pub fn set_fleet_homes(&self, homes: Option<std::collections::BTreeSet<String>>) {
        self.fleet_homes.send_if_modified(|known| std::mem::replace(known, homes.clone()) != homes);
    }

    /// Tells this host the Tender instance of the account it runs as, by its fingerprint.
    pub fn set_own_instance(&self, instance: Option<String>) {
        *self.own_instance.lock().expect("own instance") = instance;
    }

    /// The instance [`Self::set_own_instance`] told of.
    pub fn own_instance(&self) -> Option<String> {
        self.own_instance.lock().expect("own instance").clone()
    }

    /// The fleet's people as Muster has them, and what its charter says of them.
    pub fn fleet_people(&self) -> &Arc<People> {
        &self.fleet_people
    }

    /// The homes the fleet lists, from now: each telling of others is a change.
    pub fn fleet_homes(&self) -> tokio::sync::watch::Receiver<Option<std::collections::BTreeSet<String>>> {
        self.fleet_homes.subscribe()
    }

    /// The linked homes, from now: each link or unlink of a home is a change.
    pub fn linked_homes(&self) -> tokio::sync::watch::Receiver<std::collections::BTreeSet<NodeId>> {
        self.linked_homes.subscribe()
    }

    /// Removes every record this host holds of `home`, as the change stream's follower does before
    /// it installs a home's snapshot, for a home whose front door is gone: nothing else deletes a
    /// replica. It refuses this host's own home and a home it still follows. The resident views
    /// follow each home's log forward and miss a home reset behind them, so they drop the records
    /// at the daemon's next restart.
    pub async fn forget_home(&self, home: &NodeId) -> Result<(), String> {
        if home == &self.node_id {
            return Err(format!("{home} is this host's own home; its records are deleted here one by one"));
        }
        if self.message_primitives().followed_homes().contains(home.as_str()) {
            return Err(format!("home {home} is still followed through its front door; it can be forgotten once that door is gone"));
        }
        let service = self.decided_store();
        if !service.has_watermark(home.as_str()) {
            return Err(format!("this host holds no records of home {home}"));
        }
        let home = home.to_string();
        tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
            service.with_store(|store| {
                let mut write = store.write()?;
                write.forget(&home)?;
                write.commit()
            })
        }))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
    }

    /// HostRegistry holds a presentation cache only: descriptions originate in
    /// the resource store, and links in replication.
    pub async fn refresh_resource_host_summaries(&self) -> Result<(), String> {
        self.presented_hosts().await.map(drop)
    }

    /// Every Host record, the registry presenting each as it is described there.
    async fn presented_hosts(&self) -> Result<Vec<ReadResourceObject<flotilla_resources::Host>>, String> {
        // Serialize list-and-project passes so a slower old read cannot replace a
        // newer description published by the watch or a concurrent query.
        let _projection = self.host_registry.description_projection.lock().await;
        let namespace = self.provisioning_namespace().await;
        let hosts = self.read_projections().hosts(&namespace).await?;
        // Of the homes naming one host, the one heard from last describes it.
        let mut described = BTreeMap::<&str, &flotilla_resources::HostStatus>::new();
        for ReadResourceObject { object: host, .. } in &hosts {
            let Some(status) = host.status.as_ref().filter(|_| host.metadata.deletion_timestamp.is_none()) else { continue };
            let current = described.entry(&host.metadata.name).or_insert(status);
            if current.heartbeat_at < status.heartbeat_at {
                *current = status;
            }
        }
        let mut summaries: HashMap<EnvironmentId, HostSummary> = described
            .into_values()
            .filter_map(|status| status.host_summary())
            .map(|summary| (summary.environment_id.clone(), summary))
            .collect();
        // This daemon describes its own host, whether or not a Host record of it is held yet.
        let local = self.local_host_summary().await;
        summaries.insert(local.environment_id.clone(), local);
        self.host_registry
            .sync_resource_summaries(summaries, &|event| {
                self.event_sink.emit(event);
            })
            .await;
        Ok(hosts)
    }

    pub fn report_change_stream(&self, home: &NodeId, update: flotilla_projections::fleet::ChangeStreamUpdate) {
        self.fleet.report_change_stream(home, update);
    }

    /// Where a convoy of `project` is admitted: at the project's home. A project held at no home
    /// this daemon follows is admitted here, which refuses it as unknown; one whose home is not
    /// known here yet is refused, since no other home decides in its place.
    pub async fn project_home_target(&self, namespace: &str, project: &str) -> Result<crate::command_target::TargetHost, String> {
        use flotilla_admission::homes::{project_home, DefinitionHome};
        let projects = self.listed::<flotilla_resources::Project>();
        Ok(match project_home(&*projects, &*self.manifest_roots, namespace, project, &self.node_id).await? {
            DefinitionHome::At(home) if home != self.node_id => crate::command_target::TargetHost::Node(home),
            DefinitionHome::At(_) | DefinitionHome::Unheld => crate::command_target::TargetHost::Local,
            DefinitionHome::Undecided(why) => return Err(format!("project {project}'s home is not known here: {why}")),
        })
    }

    pub async fn resolve_existing_convoy_target(
        &self,
        action: &flotilla_protocol::CommandAction,
    ) -> Result<Option<ExistingConvoyTarget>, String> {
        let (namespace, name) = match action {
            CommandAction::ConvoyRoll { namespace, name } => {
                let convoy = flotilla_store::resolve_rolled_convoy(self.lifecycle_reads().as_ref(), name)?;
                let node_id = self.convoy_home(&convoy);
                let home = if convoy.here { self.host_name.clone() } else { HostName::new(self.home_named(node_id.as_str()).await) };
                let last_seen_at = projection_ports::agent_sessions::heard_from(&self.decided_store()).remove(&node_id);
                let namespace = namespace.clone().unwrap_or(self.provisioning_namespace().await);
                return Ok(Some(ExistingConvoyTarget { home, node_id, namespace, record_name: convoy.launch.name, last_seen_at }));
            }
            flotilla_protocol::CommandAction::ConvoyLink { namespace, name, .. }
            | flotilla_protocol::CommandAction::ConvoyUnlink { namespace, name, .. }
            | flotilla_protocol::CommandAction::ConvoyRename { namespace, name, .. }
            | flotilla_protocol::CommandAction::ConvoyAbandon { namespace, name, .. }
            | flotilla_protocol::CommandAction::ConvoyEnd { namespace, name, .. }
            | flotilla_protocol::CommandAction::ConvoyRebind { namespace, name, .. }
            | flotilla_protocol::CommandAction::ConvoyResume { namespace, name, .. }
            | flotilla_protocol::CommandAction::ConvoyWithdrawPendingBrief { namespace, name }
            | flotilla_protocol::CommandAction::QueryExplainConvoy { namespace, name } => {
                (namespace.clone().unwrap_or(self.provisioning_namespace().await), name.as_str())
            }
            flotilla_protocol::CommandAction::ConvoyResolveStall { namespace, convoy, .. } => {
                (namespace.clone().unwrap_or(self.provisioning_namespace().await), convoy.as_str())
            }
            flotilla_protocol::CommandAction::ConvoyWorkForceComplete { convoy, .. }
            | flotilla_protocol::CommandAction::ConvoySettlePromise { convoy, .. } => {
                (self.provisioning_namespace().await, convoy.as_str())
            }
            flotilla_protocol::CommandAction::CrewPromise { context, .. }
            | flotilla_protocol::CommandAction::CrewComplete { context, .. }
            | CommandAction::CrewFail { context, .. }
            | flotilla_protocol::CommandAction::CrewStall { context, .. }
            | flotilla_protocol::CommandAction::CrewHandoff { context, .. }
            | flotilla_protocol::CommandAction::QueryMessageContacts { context, .. }
            | flotilla_protocol::CommandAction::QueryCrewList { context } => {
                let namespace = context.namespace.clone().unwrap_or(self.provisioning_namespace().await);
                let name = context.convoy.as_deref().ok_or_else(|| "crew command was not resolved to a convoy".to_string())?;
                (namespace, name)
            }
            _ => return Ok(None),
        };

        let result_set = self.aggregator_projection_state().await.result_set().await;
        let Rows::Convoys { rows, .. } = result_set.rows else {
            return Ok(None);
        };
        let candidates = rows.into_iter().filter(|row| row.resource.namespace == namespace).collect::<Vec<_>>();
        let identities = candidates
            .iter()
            .map(|row| flotilla_store::ConvoyIdentity {
                record: &row.resource.name,
                role: row.address_role.as_deref(),
                project: Some(&row.project_ref),
                terminal: row.is_ended(),
            })
            .collect::<Vec<_>>();
        // Routing selects as the executor's lookup does (#4272), so both choose the same record.
        let typed = flotilla_store::ConvoyName::parse(name);
        let placed = typed.placed_among(&identities)?;
        let selected = flotilla_store::ConvoyName { project: placed.as_deref(), name: typed.name }.select_indices(&identities)?;
        let homes_of = |selected: &[usize]| {
            let mut hosts = selected.iter().filter_map(|index| candidates[*index].resource.host.clone()).collect::<Vec<_>>();
            hosts.sort();
            hosts.dedup();
            hosts
        };
        // Two homes number their launches apart, so an ended launch at one may share its name with
        // the open launch at another: a standing role keeps its convoy while a superseded namesake
        // ended (#4861, #4957). The open one answers to the name.
        let mut selected = selected;
        if homes_of(&selected).len() > 1 {
            let open: Vec<usize> = selected.iter().copied().filter(|index| !identities[*index].terminal).collect();
            if homes_of(&open).len() == 1 {
                selected = open;
            }
        }
        let record_name = selected.first().map(|index| candidates[*index].resource.name.clone()).unwrap_or_else(|| name.to_string());
        let hosts = homes_of(&selected);

        let home = match hosts.as_slice() {
            [] => return Ok(None),
            [host] if host == &self.host_name => {
                return Ok(Some(ExistingConvoyTarget {
                    home: host.clone(),
                    node_id: self.node_id.clone(),
                    namespace,
                    record_name,
                    last_seen_at: None,
                }));
            }
            [host] => host.clone(),
            _ => {
                let homes = hosts.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
                return Err(format!("convoy {name} is present on multiple home hosts: {homes}"));
            }
        };

        // The record's home is the origin of the replica this host holds; this host may hold an
        // ended namesake of its own beside it.
        let reads = self.lifecycle_reads();
        let convoys = reads.convoys()?;
        let held_at = convoys.copies(&record_name)?.into_iter().map(|copy| copy.home);
        let Some(node_id) = held_at.filter(|held_at| held_at != convoys.home()).min().map(NodeId::new) else {
            return Err(convoy_home_unreachable_message(&namespace, &record_name, &home, None, "this host holds no replica of it"));
        };
        let last_seen_at = projection_ports::agent_sessions::heard_from(&self.decided_store()).remove(&node_id);
        Ok(Some(ExistingConvoyTarget { home, node_id, namespace, record_name, last_seen_at }))
    }

    pub async fn has_authoritative_convoy(&self, name: &str) -> Result<bool, String> {
        let reads = self.lifecycle_reads();
        let convoys = reads.convoys()?;
        Ok(convoys.copies(name)?.iter().any(|copy| copy.home == convoys.home()))
    }

    async fn local_host_counts(&self) -> HashMap<EnvironmentId, HostCounts> {
        let repos = self.repos.read().await;
        let repo_order = self.repo_order.read().await;
        let mut counts: HashMap<EnvironmentId, HostCounts> = HashMap::new();

        for identity in repo_order.iter() {
            let Some(state) = repos.get(identity) else { continue };
            let Some(environment_id) = state.preferred_environment_id().cloned() else {
                continue;
            };
            let entry = counts.entry(environment_id).or_default();
            entry.repo_count += 1;
        }

        counts
    }

    /// Resolve a tracked local or synthetic repo path to its stable repo identity.
    pub async fn tracked_repo_identity_for_path(&self, repo_path: &Path) -> Option<flotilla_protocol::RepoIdentity> {
        let repo_path = canonical_or_original(repo_path);
        self.repos.read().await.values().find(|state| state.contains_path(&repo_path)).map(|state| state.identity().clone())
    }

    async fn detect_repo_identity(&self, repo_path: &Path) -> flotilla_protocol::RepoIdentity {
        match self.inspect_repository_path(repo_path, None).await {
            Ok(inspection) => flotilla_executor::action_support::repository_event_identity(&inspection.spec, None),
            Err(_) => fallback_repo_identity(repo_path),
        }
    }

    /// Returns the paths of all locally tracked repos.
    ///
    /// Only local repo paths, not remote/virtual ones.
    pub async fn tracked_repo_paths(&self) -> Vec<PathBuf> {
        self.repos.read().await.values().flat_map(RepoState::local_paths).collect()
    }

    pub(crate) async fn resolve_repository_selector(
        &self,
        selector: &flotilla_protocol::RepoSelector,
    ) -> Result<Option<RepositoryKey>, String> {
        flotilla_admission::repository_addressing::resolve_repository_with_lifecycle_reads(
            &*self.listed::<Repository>(),
            &*self.listed::<Project>(),
            &self.discovered_checkouts,
            &self.provisioning_namespace().await,
            self.environment_manager.local_host_id().as_str(),
            selector,
            self.lifecycle_reads.as_ref(),
        )
        .await
    }

    fn resolve_observation_root_selector(&self, selector: &flotilla_protocol::RepoSelector) -> Result<PathBuf, String> {
        let roots = self.config.load_observation_roots()?;
        match selector {
            flotilla_protocol::RepoSelector::Path(path) => {
                let physical = canonical_or_original(path);
                roots
                    .iter()
                    .find(|root| canonical_or_original(root.as_path()) == physical)
                    .map(|root| root.as_path().to_path_buf())
                    .ok_or_else(|| format!("repo not observed: {}", path.display()))
            }
            flotilla_protocol::RepoSelector::Query(query) => {
                crate::resolve::resolve_repo(query, roots.iter().map(|root| (root.as_path(), None))).map_err(|error| error.to_string())
            }
            flotilla_protocol::RepoSelector::Identity(identity) => Err(format!("no observation root matches {identity}")),
            flotilla_protocol::RepoSelector::Repository(key) => Err(format!("no observation root matches Repository {key}")),
        }
    }

    async fn resolve_checkout_selector(&self, selector: &flotilla_protocol::CheckoutSelector) -> Result<(PathBuf, String), String> {
        let namespace = self.provisioning_namespace().await;
        let checkouts = flotilla_admission::repository_addressing::local_checkouts_with_lifecycle_reads(
            &self.discovered_checkouts,
            &namespace,
            self.environment_manager.local_host_id().as_str(),
            self.lifecycle_reads.as_ref(),
        )
        .await?;
        let physical_selector_path = match selector {
            flotilla_protocol::CheckoutSelector::Path(path) => Some(canonical_or_original(path)),
            flotilla_protocol::CheckoutSelector::Query(_) => None,
        };
        let mut matches = Vec::new();
        for checkout in checkouts {
            let Some(path) = checkout_path(&checkout) else { continue };
            let branch = checkout.spec.branch();
            let matched = match selector {
                flotilla_protocol::CheckoutSelector::Path(_) => physical_selector_path.as_deref() == Some(Path::new(path)),
                flotilla_protocol::CheckoutSelector::Query(query) => branch == query || branch.contains(query) || path.contains(query),
            };
            if !matched {
                continue;
            }
            let root = self
                .local_checkout_for_repository(checkout.spec.repo_ref())
                .await?
                .ok_or_else(|| format!("Repository {} has no observed checkout", checkout.spec.repo_ref()))?;
            matches.push((root, branch.to_string()));
        }
        match matches.len() {
            0 => Err("checkout not found".into()),
            1 => Ok(matches.remove(0)),
            _ => Err("checkout selector is ambiguous".into()),
        }
    }

    async fn resolve_repo_for_command(&self, command: &Command) -> Result<PathBuf, String> {
        use flotilla_protocol::CommandAction;

        match &command.action {
            CommandAction::Checkout { repo, .. } => executor_actions::resolve_repo_selector(self, repo).await.map_err(String::from),
            CommandAction::RemoveCheckout { checkout, .. } => {
                if let Some(selector) = command.context_repo.as_ref() {
                    executor_actions::resolve_repo_selector(self, selector).await.map_err(String::from)
                } else {
                    self.resolve_checkout_selector(checkout).await.map(|(repo, _)| repo)
                }
            }
            CommandAction::Refresh { repo: Some(selector) } => {
                executor_actions::resolve_repo_selector(self, selector).await.map_err(String::from)
            }
            CommandAction::FetchCheckoutStatus { .. } | CommandAction::ArchiveSession { .. } | CommandAction::GenerateBranchName { .. } => {
                let selector = command.context_repo.as_ref().ok_or_else(|| "command requires repo context".to_string())?;
                executor_actions::resolve_repo_selector(self, selector).await.map_err(String::from)
            }
            _ => Err("command does not resolve to a single repo".to_string()),
        }
    }

    async fn repository_has_network_forge(&self, repo_ref: &RepositoryKey) -> Result<bool, String> {
        let namespace = self.provisioning_namespace().await;
        let repository =
            self.keyed::<Repository>().get_read(&namespace, &repo_ref.to_string()).await.map_err(|error| error.to_string())?.object;
        Ok(!repository
            .spec
            .forge()
            .is_none_or(|forge| !forge.service_url.starts_with("https://") && !forge.service_url.starts_with("http://")))
    }

    /// Whether `branch` may be made new in `repo_ref`: refused when a change request merges from
    /// the repository's own branch of that name, unless `continuing` it and that request is still
    /// open (#3108). The lookup is fresh: the forge observer at the home that observes the
    /// repository's change requests is asked to look the branch up and record what it finds, and
    /// only once it has answered are the records read, through their `by_branch` index. `asking`
    /// names the question, so asking it again is the request already admitted. A fork's branch of
    /// the same name is another branch and never counts. A lookup not answered yet is not waited
    /// for (#4800): it is [`BranchLookupError::Waiting`], naming the request and the observer.
    #[tracing::instrument(name = "checkout_branch_validation", skip_all)]
    pub async fn validate_new_branch(
        &self,
        repo_ref: &RepositoryKey,
        branch: &str,
        continuing: bool,
        asking: &str,
    ) -> Result<Option<String>, BranchLookupError> {
        let failed = BranchLookupError::Failed;
        if !self.repository_has_network_forge(repo_ref).await.map_err(failed)? {
            return Ok(None);
        }
        let namespace = self.provisioning_namespace().await;
        let (repository, _) = self.repository_address_of(&namespace, repo_ref).await.map_err(failed)?;
        let records = self.observation_records.get().ok_or_else(|| failed("the change request records are not open yet".into()))?;
        let owner = self
            .owners
            .owner(&records.ownership(), flotilla_resources::ownership::Subject::Address(&repository))
            .await
            .map_err(failed)?
            .ok_or_else(|| failed(format!("no home observes the change requests of {repository}")))?;
        let (service, scope) = flotilla_resources::address::stored_service_scope(&repository)
            .ok_or_else(|| BranchLookupError::Failed(format!("{repository} names no forge repository")))?;
        let owner_named = self.home_named(&owner).await;
        let primitives = self.message_primitives();
        primitives.observe_branch(&namespace, &owner, &repository, branch, asking).await.map_err(|unanswered| match unanswered {
            flotilla_engine_messages::Unanswered::Unreached { home, reason } => {
                BranchLookupError::Unreached { home, host: owner_named.clone(), repository: format!("{service} {scope}"), reason }
            }
            flotilla_engine_messages::Unanswered::Waiting(waiting) => BranchLookupError::Waiting {
                host: owner_named.clone(),
                message: waiting.message,
                message_home: waiting.home,
                reason: waiting.reason,
            },
            flotilla_engine_messages::Unanswered::Dropped(reason) | flotilla_engine_messages::Unanswered::Failed(reason) => {
                BranchLookupError::Failed(reason)
            }
        })?;
        let found = self
            .change_request_branches()
            .map_err(failed)?
            .on_branch(&service, &scope, branch)
            .await
            .map_err(|error| BranchLookupError::Failed(error.to_string()))?;
        // One copy per change request: the owner's, which its observer has just written, before
        // another home's.
        let mut by_number = BTreeMap::<u64, flotilla_resources::engine_records::BranchChangeRequest>::new();
        for copy in found {
            let owners = copy.home == owner;
            match by_number.get(&copy.number) {
                Some(held) if held.home == owner || !owners => {}
                _ => {
                    by_number.insert(copy.number, copy);
                }
            }
        }
        let open = |copy: &flotilla_resources::engine_records::BranchChangeRequest| {
            matches!(
                copy.state,
                Some(flotilla_resources::ObservedChangeRequestState::Open | flotilla_resources::ObservedChangeRequestState::Draft)
            )
        };
        if continuing && by_number.values().any(open) {
            return Ok(None);
        }
        Ok(by_number.into_values().next().map(|copy| {
            let state = copy.state.map_or_else(|| "unobserved".to_owned(), |state| format!("{state:?}"));
            format!("checkout branch {branch} conflicts with {state} change request #{}; choose a fresh branch name", copy.number)
        }))
    }

    /// The change request branches the forge observers record, once the engine is installed.
    fn change_request_branches(&self) -> Result<&Arc<dyn flotilla_resources::engine_records::ChangeRequestBranches>, String> {
        self.change_request_branches.get().ok_or_else(|| "the change request branch records are not installed".to_owned())
    }

    /// Returns once a home other than `home` is elected to observe `repo_ref`'s change requests, so
    /// that [`Self::validate_new_branch`] would ask that one (#5497). A repository whose observer
    /// cannot be told returns at once: the next lookup reads the same and says why.
    pub async fn change_requests_observed_elsewhere(&self, repo_ref: &RepositoryKey, home: &str) {
        let namespace = self.provisioning_namespace().await;
        let Ok((repository, _)) = self.repository_address_of(&namespace, repo_ref).await else { return };
        let Some((service, scope)) = flotilla_resources::address::stored_service_scope(&repository) else { return };
        let source = flotilla_protocol::IssueSource { service, scope };
        flotilla_observation::forge_observation::elected_elsewhere(&self.forge_ownership, &namespace, &source, home).await
    }

    /// Repository `repo_ref`'s address, from the first of its remotes the namespace's Forges
    /// resolve, with those Forges.
    async fn repository_address_of(
        &self,
        namespace: &str,
        repo_ref: &RepositoryKey,
    ) -> Result<(flotilla_address::Address, Vec<flotilla_resources::ForgeSpec>), String> {
        let repository = self.keyed::<Repository>().get_read(namespace, &repo_ref.to_string()).await.map_err(|error| error.to_string())?;
        let forges = self.namespace_forges(namespace).await?;
        let address = repository
            .object
            .spec
            .remotes()
            .iter()
            .find_map(|remote| flotilla_resources::address::repository_address(remote, &forges).ok())
            .ok_or_else(|| format!("repository {repo_ref} has no remote a Forge names"))?;
        Ok((address, forges))
    }

    async fn namespace_forges(&self, namespace: &str) -> Result<Vec<flotilla_resources::ForgeSpec>, String> {
        let forges = self.listed::<Forge>().definitions(namespace).await.map_err(|error| error.to_string())?;
        Ok(forges.into_iter().map(|forge| forge.spec).collect())
    }

    /// This host's forge observer's answer to a ChangeRequestBranch request (#3108): looks for a
    /// change request from `branch` of `repository` with the repository's change request
    /// provider, which counts only the repository's own branch, and records what it finds on that
    /// change request's record here. Finding none records nothing. An error is a lookup that did
    /// not complete, so the request is not answered as if it had.
    pub async fn observe_change_request_branch(&self, repository: &flotilla_address::Address, branch: &str) -> Result<(), String> {
        let namespace = self.provisioning_namespace().await;
        let forges = self.namespace_forges(&namespace).await?;
        let repositories = self.listed::<Repository>().listed(&namespace).await.map_err(|error| error.to_string())?;
        let repo_ref = repositories
            .iter()
            .find(|item| {
                item.object
                    .spec
                    .remotes()
                    .iter()
                    .any(|remote| flotilla_resources::address::repository_address(remote, &forges).as_ref() == Ok(repository))
            })
            .map(|item| RepositoryKey(item.object.metadata.name.clone()))
            .ok_or_else(|| format!("no repository here has a remote at {repository}"))?;
        let (service, scope) = flotilla_resources::address::stored_service_scope(repository)
            .ok_or_else(|| format!("{repository} names no forge repository"))?;
        let (candidates, failures) = self.admission.repository_change_request_candidates(std::slice::from_ref(&repo_ref)).await;
        if let Some(error) = failures.into_iter().next() {
            return Err(error);
        }
        let branches = self.change_request_branches()?;
        for (_, _, provider) in candidates {
            let Some((id, request)) =
                provider.find_change_request_by_branch_for_admission(branch).await.map_err(|error| error.to_string())?
            else {
                continue;
            };
            let number = id.parse::<u64>().map_err(|_| format!("change request id `{id}` is not a number"))?;
            let address = flotilla_resources::address::stored_change_request_address(&service, &scope, number, &forges)?;
            let name = flotilla_address::record_name(&address).ok_or_else(|| format!("{address} has no record name"))?;
            let state = match request.status {
                flotilla_protocol::ChangeRequestStatus::Open => flotilla_resources::ObservedChangeRequestState::Open,
                flotilla_protocol::ChangeRequestStatus::Draft => flotilla_resources::ObservedChangeRequestState::Draft,
                flotilla_protocol::ChangeRequestStatus::Merged => flotilla_resources::ObservedChangeRequestState::Merged,
                flotilla_protocol::ChangeRequestStatus::Closed => flotilla_resources::ObservedChangeRequestState::Closed,
            };
            let found = flotilla_resources::engine_records::BranchChangeRequest {
                name,
                home: self.node_id.as_str().to_owned(),
                service: service.clone(),
                scope: scope.clone(),
                number,
                branch: branch.to_owned(),
                state: Some(state),
            };
            branches.found_on_branch(&found).await?;
        }
        Ok(())
    }

    /// Persist every branch-matching PR across the convoy's repositories.
    /// Successful lookups are written even when another repository lookup fails;
    /// the first error is returned after those writes.
    pub async fn discover_convoy_branch_subjects(&self, namespace: &str, convoy_name: &str, branch: &str) -> Result<(), String> {
        let reads = self.lifecycle_reads();
        let Some(convoy) = convoy_reads::here(reads.as_ref(), convoy_name)? else {
            // Another home's is discovered there.
            return convoy_reads::held(reads.as_ref(), convoy_name).map(drop);
        };
        self.discover_branch_subjects_of(namespace, &convoy, branch).await
    }

    /// [`Self::discover_convoy_branch_subjects`] for `convoy`, one of this home's as it reads now.
    pub async fn discover_branch_subjects_of(&self, namespace: &str, convoy: &ConvoyRead, branch: &str) -> Result<(), String> {
        let checkouts = self.crew.held_checkouts(convoy).await?;
        let checkouts = flotilla_resources::checkout_records::latest_launches(checkouts);
        let forges = self.namespace_forges(namespace).await?;
        let mut subjects = Vec::new();
        let mut errors = Vec::new();
        let adopted = convoy
            .launch
            .declared_subjects()
            .iter()
            .filter(|entry| entry.relationship == flotilla_protocol::Relationship::Adopts)
            .map(|entry| entry.subject.clone())
            .collect::<Vec<_>>();
        // Subjects keep the spelling they were recorded with; one request is
        // one subject whatever its spelling.
        let should_discover = |subject: &flotilla_protocol::Subject| {
            let same = |other: &flotilla_protocol::Subject| same_subject(other, subject, &forges);
            !adopted.iter().any(same) && !convoy.launch.unlinked.iter().any(same) && !convoy.produces_any(same)
        };
        // The forge observation's states of the change requests the checkouts' inspections name.
        let change_requests =
            if checkouts.values().any(|checkout| checkout.inspection().is_some_and(|inspection| inspection.change_request.is_some())) {
                let sources = self.listed::<ResourceChangeRequest>().listed(namespace).await.map_err(|error| error.to_string())?;
                flotilla_resources::change_request::select_change_requests(sources.iter().map(|source| &source.object))
                    .into_values()
                    .filter_map(|record| {
                        let name =
                            record.spec.address(&forges).ok().and_then(|address| flotilla_resources::address::record_name(&address))?;
                        Some((name, record))
                    })
                    .collect::<BTreeMap<_, _>>()
            } else {
                BTreeMap::new()
            };
        let state_of = |subject: &flotilla_protocol::Subject| {
            let address = flotilla_resources::address::subject_address(subject, &forges).ok()?;
            change_requests.get(&flotilla_resources::address::record_name(&address)?)?.status.as_ref()?.state.value
        };
        let observed_subjects = observed_change_request_subjects(convoy, &checkouts, &forges, &state_of)?;
        for subject in &observed_subjects {
            if should_discover(subject) {
                subjects.push((subject.clone(), flotilla_protocol::Relationship::Produces));
            }
        }
        for repository in convoy.launch.repositories() {
            // A checkout's inspection names a change request only once the convoy is associated
            // with one, and that one is then the evidence. Until then the forge observers' record
            // of the convoy's branch is all that finds a PR its crew opened and has not submitted
            // (#5193).
            let mut checked_out = false;
            let mut named = false;
            for checkout in checkouts.values().filter(|checkout| checkout.spec.repo_ref() == &repository.repo_ref) {
                checked_out = true;
                named |= checkout.inspection().is_some_and(|inspection| inspection.change_request.is_some());
            }
            if named {
                continue;
            }
            match self.admission.resolve_convoy_change_request(std::slice::from_ref(&repository.repo_ref), branch, None).await {
                Ok(Some(request))
                    if matches!(
                        request.status,
                        flotilla_protocol::ChangeRequestStatus::Open | flotilla_protocol::ChangeRequestStatus::Draft
                    ) =>
                {
                    let subject = remote_change_request_subject(&repository.url, &request.id, &forges)?;
                    if should_discover(&subject) {
                        subjects.push((subject, flotilla_protocol::Relationship::Produces));
                    }
                }
                Ok(_) => {}
                // A checkout completes the scan its landing waits for, whether or not the records read.
                Err(error) if checked_out => {
                    tracing::warn!(convoy = convoy.name(), %branch, repository = %repository.repo_ref, %error, "a checked out branch's change request record did not read");
                }
                Err(error) => errors.push(error),
            }
        }
        if !subjects.is_empty() {
            let subjects = subjects.into_iter().map(|(subject, _)| subject);
            self.link_convoy_subjects(convoy, subjects, flotilla_resources::SubjectDiscoverySource::Branch).await?;
        }
        let notes = &convoy.notes;
        if errors.is_empty() && (notes.branch_subject_scan_at.is_none() || notes.branch_subject_scan_error.is_some()) {
            let scanned = NotePatch::RecordBranchSubjectScan { at: self.clock.now() };
            flotilla_resources::convoy::engine::note(&self.convoy_engine_path, convoy, &scanned)?;
        }
        if let Some(error) = errors.into_iter().next() {
            if notes.branch_subject_scan_error.as_deref() != Some(error.as_str()) {
                let failed = NotePatch::RecordBranchSubjectScanFailure { error: error.clone() };
                flotilla_resources::convoy::engine::note(&self.convoy_engine_path, convoy, &failed)?;
            }
            return Err(error);
        }
        Ok(())
    }
    /// Links each of `subjects` to `convoy` on the engine, as `source` found them.
    async fn link_convoy_subjects(
        &self,
        convoy: &ConvoyRead,
        subjects: impl IntoIterator<Item = flotilla_protocol::Subject>,
        source: flotilla_resources::SubjectDiscoverySource,
    ) -> Result<(), String> {
        let engine = flotilla_resources::convoy::engine::deciding(&self.convoy_engine_path, convoy)
            .ok_or_else(|| format!("convoy `{}` is not held at this home", convoy.name()))?;
        for subject in subjects {
            engine.link(&convoy.launch, &subject, source).await?;
        }
        Ok(())
    }

    /// An operator's subject and title edits of this home's convoys.
    pub fn convoy_subjects(&self) -> ConvoySubjects {
        ConvoySubjects {
            reads: self.lifecycle_reads(),
            forges: self.listed(),
            projects: self.keyed(),
            repositories: self.listed(),
            engine: Arc::clone(&self.convoy_engine_path),
        }
    }

    /// Crew `crew`'s session as what asks for a call, by its address: its convoy's, as this home's
    /// records hold it, its role and its launch. It is known before its harness has reported itself
    /// (#5123). Not known where this home holds no such convoy.
    pub fn crew_by(&self, crew: &flotilla_protocol::CallerCrew) -> By {
        let convoy = convoy_reads::get(self.lifecycle_reads().as_ref(), &crew.convoy).unwrap_or_else(|error| {
            warn!(crew = %crew.crew_id, %error, "the calling crew's convoy did not read");
            None
        });
        let address = convoy
            .and_then(|convoy| flotilla_engine_messages::session_address(&convoy.launch.home, &crew.convoy, &crew.role, &crew.crew_id));
        address.map_or(By::NotKnown, |address| By::known(&address))
    }

    /// Send an arbitrary event to all subscribers.
    ///
    /// Mirrors host events into daemon-owned host state so replay/query paths
    /// can use a single authoritative source of truth.
    pub fn send_event(&self, event: DaemonEvent) {
        self.host_registry.apply_event(&event);
        self.event_sink.emit(event);
    }

    /// Publication port for background services on the daemon-wide event bus.
    pub fn event_sink(&self) -> Arc<dyn EventSink> {
        self.event_sink.clone()
    }

    /// Captures one command's completion apart from the lossy event broadcast. Capture
    /// before dispatching the command to be sure of receiving its outcome.
    pub fn capture_completion(&self) -> flotilla_daemon_api::event_sink::CompletionCapture {
        self.event_source.capture_completion()
    }

    /// Every command completion, apart from the lossy event broadcast, for a consumer that
    /// routes each outcome as it arrives.
    pub fn watch_completions(&self) -> flotilla_daemon_api::event_sink::CommandCompletions {
        self.event_source.watch_completions()
    }
}

/// Non-trait methods that are called directly on the concrete `InProcessDaemon`
/// type by the daemon server peer-overlay code and by the `execute()` implementation.
/// The `cr/github.com/<owner>/<repo>/<number>` text of a public GitHub change request.
/// A Message document's intent: its spec in the engine's terms.
fn message_intent(document: &serde_json::Value) -> Result<flotilla_messaging::Intent, ResourceError> {
    serde_json::from_value(document.get("spec").cloned().unwrap_or_default())
        .map_err(|error| ResourceError::decode(format!("message intent: {error}")))
}

fn repository_identity_display(spec: &RepositorySpec) -> String {
    match spec.identity() {
        flotilla_resources::RepositoryIdentity::Forge { forge_ref, owner, repo_name } => format!("{forge_ref}/{owner}/{repo_name}"),
        flotilla_resources::RepositoryIdentity::Remote { canonical_remote } => canonical_remote.clone(),
        flotilla_resources::RepositoryIdentity::Local { .. } => "local".to_string(),
    }
}

fn local_repository_matches_checkout(
    spec: &RepositorySpec,
    checkout: &flotilla_admission::repository_inspection::LocalCheckoutInspection,
) -> bool {
    match spec.identity() {
        flotilla_resources::RepositoryIdentity::Local { host_ref, git_common_dir } => {
            host_ref == &checkout.host_ref && Path::new(git_common_dir).parent() == Some(checkout.path.as_path())
        }
        flotilla_resources::RepositoryIdentity::Remote { .. } | flotilla_resources::RepositoryIdentity::Forge { .. } => false,
    }
}

impl InProcessDaemon {
    /// The standing-convoy controller; its passes take this daemon as their admission.
    pub fn standing(&self) -> &flotilla_admission::reconcilers::standing::StandingReconciler {
        &self.standing
    }
    /// The daemon's injected wall clock. Placement judges Host heartbeat
    /// freshness against it, so the heartbeat stamps `heartbeat_at` from it too.
    pub fn clock(&self) -> &dyn Clock {
        self.clock.as_ref()
    }
    pub fn clock_for_scenarios(&self) -> Arc<dyn Clock> {
        self.clock.clone()
    }
    /// The fleet's dispatch weights, which the `fleet.*` verbs edit (#4783).
    pub fn dispatch_weights(&self) -> Arc<dyn flotilla_store::kind_ports::KindKeyed<flotilla_resources::DispatchWeights>> {
        self.admission.kinds().dispatch_weights.clone()
    }

    /// Replace the account draw's random source (#3884); tests fix its seed.
    pub fn set_account_random(&self, random: Arc<dyn flotilla_admission::random::RandomSource>) {
        self.admission.set_account_random(random);
    }

    async fn run_convoy_start(&self, intent: flotilla_protocol::ConvoyStartIntent) -> flotilla_protocol::CommandValue {
        let namespace = self.provisioning_namespace().await;
        let requested_namespace = intent.namespace.as_deref().unwrap_or(&namespace);
        if requested_namespace != namespace {
            return flotilla_protocol::CommandValue::Error {
                message: format!("namespace `{requested_namespace}` is not served by this daemon (configured namespace: `{namespace}`)"),
            };
        }
        match self.admission.admit_convoy_start(&namespace, &intent).await {
            Ok((_record_name, address, naming, warnings)) => {
                flotilla_protocol::CommandValue::ConvoyStarted { name: address, naming, warnings }
            }
            Err(message) => flotilla_protocol::CommandValue::Error { message },
        }
    }

    /// Admits a convoy of `intent` here, its project's home, and answers what the start came to. The
    /// admission ends though nothing waits for it, as a commanded one does.
    pub async fn start_convoy(&self, intent: flotilla_protocol::ConvoyStartIntent) -> CommandValue {
        let id = self.next_command_id.fetch_add(1, Ordering::Relaxed);
        let namespace = self.provisioning_namespace().await;
        let (outcome, admitted) = tokio::sync::oneshot::channel();
        match flotilla_admission::admission_actions::start_task(id, &namespace, &intent) {
            Ok(task) => {
                let answered = move |_: &Self, result| drop(outcome.send(result));
                if !self.spawn_supervised_start(task, answered) {
                    return CommandValue::Error { message: "convoy start worker is unavailable".into() };
                }
            }
            Err(message) => return CommandValue::Error { message },
        }
        admitted.await.unwrap_or_else(|_| CommandValue::Error { message: "the daemon stopped before the start finished".into() })
    }

    /// Runs a convoy start's admission on its own and hands `finish` what it came to. False when
    /// this daemon is shutting down, and nothing runs.
    fn spawn_supervised_start(&self, task: ConvoyStartTask, finish: impl FnOnce(&Self, CommandValue) + Send + 'static) -> bool {
        let Some(daemon) = self.self_weak.upgrade() else { return false };
        // Its admission's commits count for what the call that spawned it collects: the call's
        // answer names them (#5113). Whoever asked for the call made the convoy.
        let start = asking(By::current(), async move {
            let result = daemon.supervise_convoy_start(task).await;
            finish(&daemon, result);
        });
        tokio::spawn(flotilla_schema::reads::attributed_inheriting(flotilla_schema::reads::caller("convoy start"), start));
        true
    }

    /// What a start of `intent` would use and refuse here, its project's home.
    pub async fn preview_convoy(&self, intent: &flotilla_protocol::ConvoyStartIntent) -> Result<serde_json::Value, String> {
        flotilla_admission::admission_actions::preview(&self.admission, &self.provisioning_namespace().await, intent).await
    }

    /// Runs a convoy start's admission to its end, and answers what it came to.
    async fn supervise_convoy_start(&self, task: ConvoyStartTask) -> CommandValue {
        let ConvoyStartTask { command_id, intent } = task;
        let namespace = match &intent.namespace {
            Some(namespace) => namespace.clone(),
            None => self.provisioning_namespace().await,
        };
        let project_ref = intent.project_ref.clone();
        let ready = async {
            self.heard_from_linked_homes().await;
            self.admission.default_branches_looked_up(&namespace, &project_ref, None).await;
        };
        let started = self
            .admit_once_ready(command_id, ready, |cancelled| {
                let tell = self.telling_waits(command_id);
                // Boxed twice, so none of the admission's large future lies on the stack of what waits.
                let start = Box::pin(async move { Box::pin(self.run_convoy_start(intent)).await });
                Box::pin(async move {
                    match flotilla_admission::placement_wait::telling(tell, cancelled.clone(), start).await {
                        // A cancel that ended its wait for a host's look.
                        CommandValue::Error { .. } if cancelled.is_cancelled() => CommandValue::Cancelled,
                        result => result,
                    }
                })
            })
            .await;
        let result = started.unwrap_or_else(|stopped| stopped);
        // The caller gets the refusal; the daemon's log keeps it too.
        if let flotilla_protocol::CommandValue::Error { message } = &result {
            warn!(command_id, %message, "convoy admission refused");
        }
        result
    }

    /// Tells the client of command `command_id` what its convoy's admission waits for.
    fn telling_waits(&self, command_id: u64) -> Arc<dyn Fn(&str) + Send + Sync> {
        let (sink, node_id) = (self.event_sink(), self.node_id.clone());
        Arc::new(move |waits_for| {
            sink.emit(DaemonEvent::CommandStepUpdate {
                command_id,
                node_id: node_id.clone(),
                repo_identity: empty_repo_identity(),
                repo: None,
                step_index: 0,
                step_count: 1,
                description: waits_for.to_owned(),
                status: flotilla_protocol::StepStatus::Started,
            });
        })
    }

    /// Runs `admit` for command `command_id` once `ready`, or answers what stopped it: a cancel before
    /// it began, or its panic. `admit` is given the command's cancel, for what it waits for itself.
    async fn admit_once_ready<T, Admitted: std::future::Future<Output = T>>(
        &self,
        command_id: u64,
        ready: impl std::future::Future<Output = ()>,
        admit: impl FnOnce(CancellationToken) -> Admitted,
    ) -> Result<T, CommandValue> {
        let cancelled = CancellationToken::new();
        self.active_commands.lock().await.insert(command_id, cancelled.clone());
        let admitted = async {
            tokio::select! {
                () = cancelled.cancelled() => {}
                () = ready => {}
            }
            // A cancel answered as the wait ended still holds.
            if cancelled.is_cancelled() {
                return Err(CommandValue::Cancelled);
            }
            Ok(admit(cancelled.clone()).await)
        };
        let result = AssertUnwindSafe(admitted).catch_unwind().await.unwrap_or_else(|_| {
            warn!(command_id, "convoy admission panicked");
            Err(CommandValue::Error { message: "convoy admission panicked".into() })
        });
        self.active_commands.lock().await.remove(&command_id);
        result
    }

    /// The convoy `action` admits here in answer to the command itself, when all it lacks is default
    /// branches still being looked up. A `convoy start` waits for them in its own admission.
    async fn awaited_branches(&self, action: &CommandAction) -> Option<AwaitedBranches> {
        let awaited = match action {
            CommandAction::ConvoyCreate { project_ref, .. } => {
                AwaitedBranches { namespace: self.provisioning_namespace().await, project_ref: project_ref.clone(), selected: None }
            }
            CommandAction::ConvoyRoll { namespace, name } => {
                let namespace = match namespace {
                    Some(namespace) => namespace.clone(),
                    None => self.provisioning_namespace().await,
                };
                let convoy = flotilla_store::resolve_rolled_convoy(self.admission.kinds().crews.as_ref(), name).ok()?;
                // A roll that is refused or has nothing to apply needs no branch.
                let (project_ref, selected) = self.standing.roll_admits(self, &namespace, convoy.name()).await?;
                AwaitedBranches { namespace, project_ref, selected: Some(selected) }
            }
            _ => return None,
        };
        let AwaitedBranches { namespace, project_ref, selected } = &awaited;
        if !self.admission.awaits_default_branches(namespace, project_ref, selected.as_deref()).await {
            return None;
        }
        Some(awaited)
    }

    /// Runs command `id` once the default branches it lacks are looked up, on its own, so its
    /// client can ask for more meanwhile, and cancel it.
    async fn run_once_looked_up(&self, id: u64, command: Command, awaited: AwaitedBranches) {
        let Some(daemon) = self.self_weak.upgrade() else { return };
        // What it commits counts for the call that asked, as a convoy start's does, and is asked for by
        // whoever asked for the call.
        let run = asking(By::current(), async move {
            let AwaitedBranches { namespace, project_ref, selected } = awaited;
            info!(command_id = id, %project_ref, "the command waits for its repositories' default branches to be looked up");
            let ready = daemon.admission.default_branches_looked_up(&namespace, &project_ref, selected.as_deref());
            let admitted = daemon
                .admit_once_ready(id, ready, |cancelled| Box::pin(daemon.run_admitting(id, &command, cancelled, Default::default())))
                .await;
            daemon.finish_unadmitted(id, &command, admitted);
        });
        tokio::spawn(flotilla_schema::reads::attributed_inheriting(flotilla_schema::reads::caller("convoy start"), run));
    }

    /// Runs one of the commands [`Self::awaited_branches`] names.
    /// `waits` is told when it comes to wait for a look at a host.
    async fn run_admitting(
        &self,
        id: u64,
        command: &Command,
        cancelled: CancellationToken,
        waits: Arc<tokio::sync::Notify>,
    ) -> Result<u64, String> {
        let admission = self.admission_actions();
        match &command.action {
            CommandAction::ConvoyRoll { .. } => admission.execute_action_convoy_roll(id, command, &self.standing, self).await,
            _ => {
                let create = Box::pin(async { Box::pin(admission.execute_action_convoy_create(id, command)).await });
                let tell = self.telling_waits(id);
                let tell = move |waits_for: &str| {
                    tell(waits_for);
                    waits.notify_one();
                };
                flotilla_admission::placement_wait::telling(Arc::new(tell), cancelled, create).await
            }
        }
    }

    /// [`Self::run_admitting`] in answer to the command itself. One that comes to wait for a look at
    /// a host goes on by itself, so its client can ask for more meanwhile, and cancel it.
    async fn run_admitting_until_it_waits(&self, id: u64, command: Command) -> Result<u64, flotilla_protocol::DispatcherError> {
        let Some(daemon) = self.self_weak.upgrade() else { return Err("the daemon is shutting down".to_owned().into()) };
        let waits = Arc::new(tokio::sync::Notify::new());
        let (answer, mut answered) = tokio::sync::oneshot::channel();
        let told = Arc::clone(&waits);
        let run = asking(By::current(), async move {
            let admit = |cancelled| Box::pin(daemon.run_admitting(id, &command, cancelled, told));
            let admitted = daemon.admit_once_ready(id, std::future::ready(()), admit).await;
            let Err(unanswered) = answer.send(admitted) else { return };
            daemon.finish_unadmitted(id, &command, unanswered);
        });
        tokio::spawn(flotilla_schema::reads::attributed_inheriting(flotilla_schema::reads::caller("convoy start"), run));
        let stopped = tokio::select! {
            biased;
            admitted = &mut answered => admitted,
            () = waits.notified() => {
                // From here its end finds nobody waiting, unless it came just now.
                answered.close();
                match answered.try_recv() {
                    Ok(admitted) => Ok(admitted),
                    Err(_) => return Ok(id),
                }
            }
        };
        match stopped {
            Ok(Ok(admitted)) => admitted.map_err(flotilla_protocol::DispatcherError::from),
            Ok(Err(stopped)) => {
                let identity = self.start_context_free_command(id, "convoy admission".to_owned());
                self.finish_context_free_command(id, identity, stopped);
                Ok(id)
            }
            Err(_) => Err("convoy admission broke off".to_owned().into()),
        }
    }

    /// Ends command `id`, which nobody waits for, where its admission did not end it itself.
    fn finish_unadmitted(&self, id: u64, command: &Command, admitted: Result<Result<u64, String>, CommandValue>) {
        let refused = match admitted {
            Ok(Ok(_)) => return,
            Ok(Err(message)) => CommandValue::Error { message },
            Err(stopped) => stopped,
        };
        let identity = self.start_context_free_command(id, command.description().to_string());
        self.finish_context_free_command(id, identity, refused);
    }

    fn admission_actions(&self) -> AdmissionActions<'_> {
        AdmissionActions {
            namespace: &self.provisioning_namespace,
            port: self,
            admission: &self.admission,
            events: action_events::ActionEvents { node_id: &self.node_id, sink: &self.event_sink },
        }
    }

    /// Waits, up to [`START_HOME_WAIT`], until every home this daemon links has been heard from
    /// within a heartbeat's freshness: a start is decided on the evidence of its hosts' homes once
    /// this home holds it, never refused for evidence it has not received yet, as just after it is
    /// back. A home not linked is not waited for, and a wait that runs out decides on what is held.
    async fn heard_from_linked_homes(&self) {
        let Ok(mut heard) = flotilla_engine_store::watch::EngineWatch::start_hearing(self.decided_store(), []) else { return };
        let mut linked = self.linked_homes();
        let deadline = tokio::time::Instant::now() + START_HOME_WAIT;
        loop {
            let unheard = self.unheard(&linked.borrow_and_update());
            if unheard.is_empty() {
                return;
            }
            debug!(?unheard, "the start waits to hear from the homes this home links");
            tokio::select! {
                () = heard.woken() => drop(heard.take()),
                changed = linked.changed() => if changed.is_err() { return },
                () = tokio::time::sleep_until(deadline) => return,
            }
        }
    }

    /// Resolves once `home` is heard from after this call, a keepalive included; pending for ever
    /// when this home cannot hear. What it waits for is taken now, not when it is first polled.
    pub fn heard_from(&self, home: &NodeId) -> impl std::future::Future<Output = ()> + Send + 'static {
        let store = self.decided_store();
        let home = home.as_str().to_owned();
        let through =
            move |store: &flotilla_engine_store::stream::Service| store.watermark(&home).ok().map(|watermark| watermark.applied_through);
        let before = through(&store);
        let watch = flotilla_engine_store::watch::EngineWatch::start_hearing(Arc::clone(&store), []).ok();
        async move {
            let Some(mut watch) = watch else { return std::future::pending().await };
            while through(&store) == before {
                watch.woken().await;
                drop(watch.take());
            }
        }
    }

    /// The homes among `linked` not heard from within a heartbeat's freshness.
    fn unheard(&self, linked: &std::collections::BTreeSet<NodeId>) -> Vec<NodeId> {
        let now = flotilla_resources::clock::now();
        let fresh = chrono::Duration::seconds(flotilla_resources::host::HEARTBEAT_READY_TTL_SECS);
        linked
            .iter()
            .filter(|home| **home != self.node_id)
            .filter(|home| {
                let heard = self.decided_store.watermark(home.as_str()).ok().map(|watermark| watermark.applied_through);
                let heard =
                    heard.filter(|heard| *heard != flotilla_schema::Timestamp::ZERO).and_then(flotilla_schema::Timestamp::to_datetime);
                !heard.is_some_and(|heard| now.signed_duration_since(heard) <= fresh)
            })
            .cloned()
            .collect()
    }

    /// Holds convoy start `command_id` for client session `session`, which cancels it on ending.
    pub fn start_for_session(&self, session: uuid::Uuid, command_id: u64) {
        self.session_starts.lock().unwrap_or_else(std::sync::PoisonError::into_inner).entry(session).or_default().push(command_id);
    }

    /// Cancels the convoy starts client session `session` asked for that are still running: one
    /// waiting for its project's home, for that home to hear from the homes it links, or for a
    /// default branch to be looked up, admits nothing. One already deciding finishes as it would.
    pub async fn cancel_session_starts(&self, session: uuid::Uuid) {
        let starts = self.session_starts.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&session).unwrap_or_default();
        for command_id in starts {
            if self.cancel_typed(command_id).await.is_ok() {
                info!(command_id, "a convoy start is cancelled: its caller has gone");
            }
        }
    }

    fn project_service(&self) -> ProjectService<'_> {
        ProjectService {
            image_layer_refresh: Arc::clone(&self.image_layer_refresh),
            kinds: self.admission.kinds(),
            manifest_roots: &*self.manifest_roots,
            discovered_checkouts: &self.discovered_checkouts,
            clock: &self.clock,
            namespace: &self.provisioning_namespace,
            authoring: self.charter_authoring.clone(),
            repository_index: RepositoryIndex {
                lifecycle_reads: self.lifecycle_reads.as_ref(),
                discovered: &self.discovered_checkouts,
                namespace: &self.provisioning_namespace,
                host: self.environment_manager.local_host_id().as_str(),
            },
            operations: self,
        }
    }

    pub async fn snapshot_project_repositories(
        &self,
        namespace: &str,
        project_ref: &str,
        selected: Option<&[RepositoryKey]>,
    ) -> Result<Vec<ConvoyRepositorySpec>, String> {
        self.admission.snapshot_project_repositories(namespace, project_ref, selected).await.map_err(|refusal| refusal.message)
    }

    /// The locks this daemon's charter authors share: a manifest reconciler of this daemon takes
    /// them with its project registration and refresh.
    pub fn charter_authoring(&self) -> flotilla_charter::charter_store::AuthoringLocks {
        self.charter_authoring.clone()
    }

    fn charter_cache(&self) -> PathBuf {
        self.config.state_dir().join("charter-stores").into_path_buf()
    }

    /// The heads of the sources this host's charters and manifests are read from.
    pub fn charter_heads(&self) -> &Arc<flotilla_charter::charter_heads::CharterHeads> {
        &self.charter_heads
    }

    /// Fetches each followed branch once, telling each one that moved.
    pub async fn observe_charter_heads(&self) {
        let Some(runner) = self.local_command_runner() else { return };
        let vcs = flotilla_vcs::vcs::FlotillaVcs::object_cache(runner).with_tokens(self.charter_git_tokens.clone());
        for (head, error) in self.charter_heads.observe(&self.charter_cache(), &vcs).await {
            warn!(%head, %error, "a charter source's head could not be observed");
        }
    }

    pub async fn reconcile_bound_project_charters(&self) -> Result<(), String> {
        let charters = self.project_service().reconcile_bound_charters().await;
        let layers = self.project_service().reconcile_project_image_layers().await;
        if let Err(error) = &layers {
            warn!(%error, "project image layer reconciliation failed");
        }
        // A pass that read everything says which heads are still read.
        if charters.is_ok() && layers.is_ok() {
            self.charter_heads.settle(flotilla_charter::charter_heads::Reader::Projects);
        }
        // Cache retention is housekeeping and never fails the sweep.
        match ProjectOperations::repository_inspector(self).await {
            Ok(inspector) => {
                if let Err(error) = inspector.retire_unused_charter_caches().await {
                    warn!(%error, "charter cache retention failed");
                }
            }
            Err(error) => warn!(%error, "charter cache retention unavailable"),
        }
        charters
    }

    async fn reconcile_tracked_repository(
        &self,
        inspection: &flotilla_admission::repository_inspection::RepositoryInspection,
    ) -> Result<Option<RepositoryIdentityChange>, String> {
        let previous = self.observed_repository_key_for_path(&inspection.checkout.path).await?;
        self.reconcile_inspected_repository(inspection, previous.as_ref()).await
    }

    async fn reconcile_inspected_repository(
        &self,
        inspection: &RepositoryInspection,
        previous_key: Option<&RepositoryKey>,
    ) -> Result<Option<RepositoryIdentityChange>, String> {
        let namespace = self.provisioning_namespace().await;
        let repository_spec = &inspection.spec;
        let repository_key = repository_spec.key();
        let repositories = self.listed::<Repository>();
        ensure_repository_and_default_project_workflow(&*repositories, &namespace, &repository_key, repository_spec).await?;
        self.reconcile_project_checkouts(&namespace, &repository_key, repository_spec, inspection.checkout.clone()).await?;
        let stored = repositories.get(&namespace, &repository_key.to_string()).await.map_err(|error| error.to_string())?;
        if stored.spec != *repository_spec {
            // This path is authoritative for per-repository config, so it may
            // intentionally clear provenance that identity-only observations
            // preserve in `ensure_repository`.
            repositories
                .update(&namespace, &InputMeta::from(&stored.metadata), &stored.metadata.resource_version, repository_spec.clone())
                .await
                .map_err(|error| error.to_string())?;
        }

        let projects = self.listed::<Project>();
        let repository_objects = repositories.local(&namespace).await.map_err(|error| error.to_string())?;
        let repository_specs = repository_objects
            .iter()
            .map(|repository| (RepositoryKey(repository.metadata.name.clone()), repository.spec.clone()))
            .collect::<BTreeMap<_, _>>();
        let mut superseded_keys = BTreeSet::new();
        let mut declared_alias_keys = BTreeSet::new();
        let previous_tracked_key = previous_key.filter(|previous| *previous != &repository_key).cloned();
        if let Some(previous) = previous_tracked_key.as_ref().filter(|_| !inspection.replaces_prior_repository) {
            superseded_keys.insert(previous.clone());
        }
        if !inspection.replaces_prior_repository {
            for (key, spec) in &repository_specs {
                let aliases_current_repository = spec.remotes().iter().any(|remote| repository_spec.declares_remote(remote));
                if key != &repository_key && (local_repository_matches_checkout(spec, &inspection.checkout) || aliases_current_repository) {
                    superseded_keys.insert(key.clone());
                    if aliases_current_repository {
                        declared_alias_keys.insert(key.clone());
                    }
                }
            }
            for checkout in self.discovered_checkouts.all() {
                if Path::new(&checkout.spec.path) == inspection.checkout.path && checkout.spec.repo_ref != repository_key {
                    superseded_keys.insert(checkout.spec.repo_ref);
                }
            }
        } else if let Some(previous) = &previous_tracked_key {
            self.discovered_checkouts.forget_path(previous, &inspection.checkout.path);
        }

        let other_tracked_keys = flotilla_admission::repository_addressing::local_checkouts_with_lifecycle_reads(
            &self.discovered_checkouts,
            &namespace,
            self.environment_manager.local_host_id().as_str(),
            self.lifecycle_reads.as_ref(),
        )
        .await?
        .into_iter()
        .filter(|checkout| match &checkout.spec {
            ResourceCheckoutSpec::Observed(spec) => Path::new(&spec.path) != inspection.checkout.path,
            _ => checkout.status.as_ref().and_then(|status| status.path.as_deref()) != inspection.checkout.path.to_str(),
        })
        .map(|checkout| checkout.spec.repo_ref().clone())
        .collect::<BTreeSet<_>>();
        let mut migratable_keys = superseded_keys.difference(&other_tracked_keys).cloned().collect::<BTreeSet<_>>();
        migratable_keys.extend(declared_alias_keys);

        // A Project or a checkout that does not read may be of any repository (#5339): none is
        // forgotten or marked superseded while one does not.
        let codes = record_codes(self.lifecycle_reads.as_ref(), &[RecordSet::Checkouts]);
        let mut unread = projects.unreadable().await.map_err(|error| error.to_string())?;
        unread.extend(self.lifecycle_reads.unreadable(&codes)?);
        if let (false, Some(record)) = (migratable_keys.is_empty(), unread.first()) {
            warn!(%record, "superseded repositories are kept: what references them is not known");
            migratable_keys.clear();
        }
        let remaining_projects = projects.definitions(&namespace).await.map_err(|error| error.to_string())?;
        for old_key in &migratable_keys {
            let still_referenced =
                remaining_projects.iter().any(|project| project.spec.repositories.iter().any(|entry| &entry.repo == old_key));
            let has_durable_checkout = self.repository_has_live_checkouts(old_key).await?;
            if !still_referenced && !has_durable_checkout {
                self.discovered_checkouts.forget_repository(old_key);
                match repositories.delete(&namespace, &old_key.to_string()).await {
                    Ok(_) | Err(ResourceError::NotFound { .. }) => {}
                    Err(error) => return Err(error.to_string()),
                }
            } else if !still_referenced && has_durable_checkout {
                if let Some(old_repository) = repository_objects.iter().find(|repository| repository.metadata.name == old_key.to_string()) {
                    let mut meta = InputMeta::from(&old_repository.metadata);
                    meta.annotations.insert(SUPERSEDED_BY_ANNOTATION.to_string(), repository_key.to_string());
                    match repositories
                        .update(&namespace, &meta, &old_repository.metadata.resource_version, old_repository.spec.clone())
                        .await
                    {
                        Ok(_) | Err(ResourceError::NotFound { .. }) => {}
                        Err(error) => return Err(error.to_string()),
                    }
                }
            }
        }

        let previous_spec = previous_tracked_key
            .as_ref()
            .and_then(|key| repository_specs.get(key))
            .or_else(|| superseded_keys.iter().find_map(|key| repository_specs.get(key)));
        let identity_change = previous_spec.map(|previous| RepositoryIdentityChange {
            previous_display: repository_identity_display(previous),
            current_display: repository_identity_display(repository_spec),
        });
        Ok(identity_change)
    }

    async fn reconcile_repository_config(
        &self,
        namespace: &str,
        repository_key: &RepositoryKey,
        repository_spec: &RepositorySpec,
    ) -> Result<(), String> {
        let repositories = self.keyed::<Repository>();
        let stored = flotilla_store::ensure_repository(&*repositories, namespace, repository_key, repository_spec)
            .await
            .map_err(|error| error.to_string())?;
        if stored.spec != *repository_spec {
            // Unlike identity-only observations, the current per-repository
            // config is authoritative and may remove a previously set stance.
            repositories
                .update(namespace, &InputMeta::from(&stored.metadata), &stored.metadata.resource_version, repository_spec.clone())
                .await
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    async fn reconcile_project_checkouts(
        &self,
        namespace: &str,
        repository_key: &RepositoryKey,
        repository_spec: &RepositorySpec,
        checkout: flotilla_admission::repository_inspection::LocalCheckoutInspection,
    ) -> Result<(), String> {
        self.project_service().reconcile_project_checkouts(namespace, repository_key, repository_spec, checkout).await
    }

    pub async fn refresh(&self, repo: &flotilla_protocol::RepoSelector) -> Result<Option<RepositoryIdentityChange>, String> {
        self.refresh_repository(repo, RepositoryRefreshFailurePolicy::BestEffort).await
    }

    /// Refresh a Repository and surface checkout inspection failures to the caller.
    ///
    /// Operator-triggered reconciliation uses this path so a successful response
    /// means the requested refresh actually ran. Periodic background refreshes use
    /// [`Self::refresh`] and retain their best-effort behavior.
    pub async fn refresh_strict(&self, repo: &flotilla_protocol::RepoSelector) -> Result<Option<RepositoryIdentityChange>, String> {
        self.refresh_repository(repo, RepositoryRefreshFailurePolicy::Strict).await
    }

    async fn refresh_repository(
        &self,
        repo: &flotilla_protocol::RepoSelector,
        failure_policy: RepositoryRefreshFailurePolicy,
    ) -> Result<Option<RepositoryIdentityChange>, String> {
        let repository = self.repository_for_selector(repo).await?;
        let key = repository.spec.key();
        let namespace = self.provisioning_namespace().await;
        let Some(path) = self.local_checkout_for_repository(&key).await? else {
            if let Err(error) = self.repository_providers(&repository).await {
                if failure_policy == RepositoryRefreshFailurePolicy::Strict {
                    return Err(error);
                }
                warn!(repository = %key, %error, "Repository capabilities unavailable during refresh");
            }
            return Ok(None);
        };
        let inspected = async {
            let mut inspection = self.repository_inspector().await?.inspect_path(&path, None).await?;
            inspection.spec = self.resolve_forge_identity(inspection.spec).await?;
            let (spec, replaces_prior_repository) = self.configure_repository_for_checkout(&path, inspection.spec, Some(&key)).await?;
            inspection.spec = spec;
            inspection.replaces_prior_repository = replaces_prior_repository;
            Ok::<_, String>(inspection)
        }
        .await;
        match inspected {
            Ok(inspection) => {
                let changed = inspection.key() != key;
                let result = if changed {
                    self.reconcile_inspected_repository(&inspection, Some(&key)).await?
                } else {
                    self.reconcile_repository_config(&namespace, &key, &inspection.spec).await?;
                    self.reconcile_project_checkouts(&namespace, &key, &inspection.spec, inspection.checkout.clone()).await?;
                    None
                };
                if changed {
                    for state in self.repos.write().await.values_mut().filter(|state| state.contains_path(&path)) {
                        state.repository_key = Some(inspection.key());
                    }
                }
                Ok(result)
            }
            Err(error) if failure_policy == RepositoryRefreshFailurePolicy::Strict => {
                Err(format!("inspect repository {} during refresh: {error}", path.display()))
            }
            Err(error) => {
                warn!(repo = %path.display(), %error, "repository identity is unavailable during refresh");
                Ok(None)
            }
        }
    }

    /// Resolve a path that might be a git worktree to the main repo root.
    ///
    /// Returns `(resolved_path, Some(original_path))` if normalization changed
    /// the path, or `(original_path, None)` if no change was needed.
    async fn normalize_repo_path(&self, path: &Path) -> (PathBuf, Option<PathBuf>) {
        use flotilla_paths::path_context::ExecutionEnvironmentPath;
        use flotilla_vcs::providers::git::GitVcs;
        use flotilla_vcs::providers::VcsInspection;

        let vcs = GitVcs::new(self.discovery.runner.clone());
        let ee_path = ExecutionEnvironmentPath::new(path);
        match vcs.resolve_repo_root(&ee_path).await {
            Some(repo_root) => {
                let repo_root_raw = repo_root.into_path_buf();
                // Canonicalize to handle symlinks (e.g. /var -> /private/var on macOS).
                let canonical_root = self.discovery.blocking_probe.canonicalize(&repo_root_raw).await.unwrap_or(repo_root_raw);
                let canonical_path = self.discovery.blocking_probe.canonicalize(path).await.unwrap_or_else(|_| path.to_path_buf());
                if canonical_root != canonical_path {
                    debug!(
                        worktree = %path.display(),
                        repo_root = %canonical_root.display(),
                        "normalized worktree path to main repo root"
                    );
                    (canonical_root, Some(path.to_path_buf()))
                } else {
                    (canonical_root, None)
                }
            }
            None => (canonical_or_original(path), None),
        }
    }

    async fn publish_repo_info_update(&self, identity: &flotilla_protocol::RepoIdentity) {
        if let Ok(repo_infos) = self.list_repos().await {
            if let Some(info) = repo_infos.into_iter().find(|info| info.identity == *identity) {
                // RepoTracked also carries late identity enrichment: surfaces
                // treat an existing identity as an update.
                self.event_sink.emit(DaemonEvent::RepoTracked(Box::new(info)));
            }
        }
    }

    /// Add a repo to tracking and report path normalization or identity migration.
    ///
    /// If `path` is a git worktree, the main repo root is resolved via
    /// `git rev-parse --path-format=absolute --git-common-dir` and tracked
    /// instead. When the path resolves to a git repo root, the returned
    /// `tracked_path` is canonicalized and `resolved_from` is
    /// `Some(original_path)` when the repo root changes.
    pub async fn add_repo(&self, path: &Path) -> Result<AddRepoOutcome, String> {
        let (path, resolved_from) = self.normalize_repo_path(path).await;

        // Observation is host-local and intentionally precedes inspection: a
        // temporarily unavailable checkout remains adopted and is retried on
        // the next daemon start.
        self.config.add_observation_root(&ExecutionEnvironmentPath::new(&path))?;

        // Resolve fleet-agreed Repository intent before checkout provider
        // construction so provider preferences are identical on every host.
        let repository_inspection = self
            .inspect_repository_path(&path, None)
            .await
            .map_err(|error| format!("cannot adopt checkout {}: {error}", path.display()))?;
        self.config.set_checkout_config(&ExecutionEnvironmentPath::new(&path), repository_inspection.spec.vcs().clone());

        // Create the model outside the lock (spawns provider detection and refresh)
        let DiscoveryResult { registry, repo_slug, host_repo_bag: _, repo_bag: _, unmet } = discover_repo_for_environment(
            &self.environment_manager,
            &self.discovery,
            &self.config,
            &ProviderBagReads::of(&self.resource_reads),
            &self.provisioning_namespace().await,
            &self.local_environment_id,
            &self.local_environment_id,
            &path,
            Some(&repository_inspection.spec),
        )
        .await?;
        if !unmet.is_empty() {
            debug!(count = unmet.len(), ?unmet, "providers not activated: missing requirements");
        }
        let identity = flotilla_executor::action_support::repository_event_identity(&repository_inspection.spec, None);
        // Resolve the storage identity before publishing RepoTracked so a
        // surface can subscribe to issues{repository} immediately. The
        // background refresh also reconciles the Repository resource and
        // observed Checkouts.
        let repository_key = Some(repository_inspection.key());
        let identity_change = self.reconcile_tracked_repository(&repository_inspection).await?;
        if let Some(tracked_identity) = self.tracked_repo_identity_for_path(&path).await {
            if tracked_identity == identity {
                let key_became_available = {
                    let _reconciliation = self.observed_checkout_reconciliation.lock().await;
                    if self.tracked_repo_identity_for_path(&path).await.as_ref() != Some(&identity) {
                        false
                    } else if let Some(repository_key) = repository_key.as_ref() {
                        let mut repos = self.repos.write().await;
                        let state = repos.get_mut(&identity).expect("observed presentation");
                        let changed = state.repository_key.as_ref() != Some(repository_key);
                        state.repository_key = Some(repository_key.clone());
                        changed
                    } else {
                        false
                    }
                };
                if key_became_available {
                    self.publish_repo_info_update(&identity).await;
                }
                if self.tracked_repo_identity_for_path(&path).await.as_ref() == Some(&identity) {
                    return Ok(AddRepoOutcome { tracked_path: path, resolved_from, identity_change });
                }
            }
            if let Err(error) = self.remove_repo_presentation(&path, false).await {
                // Another add_repo call may have removed or migrated this path
                // after our identity lookup. Continue through the idempotent
                // insertion path unless it is still tracked elsewhere.
                if self.tracked_repo_identity_for_path(&path).await.is_some_and(|current| current != identity) {
                    return Err(error);
                }
            }
        }
        let slug = repo_slug.clone();
        let model = RepoModel::new_observation(registry, Some(self.local_environment_id.clone()));
        let root = RepoRootState { path: path.clone(), model, slug, unmet, is_local: true };

        let repo_info = RepoInfo {
            identity: identity.clone(),
            repository_key: repository_key.clone(),
            path: Some(path.clone()),
            name: repo_name(&path),
            labels: root.model.labels.clone(),
            provider_names: root
                .model
                .provider_names()
                .into_iter()
                .map(|(category, entries)| (category, entries.into_iter().map(|e| e.display_name).collect()))
                .collect(),
            provider_health: HashMap::new(),
            loading: false,
        };

        // Insert under write lock — re-check to avoid TOCTOU duplicate
        let mut added_new_identity = false;
        let _reconciliation = self.observed_checkout_reconciliation.lock().await;
        let already_tracked = self.tracked_repo_identity_for_path(&path).await.is_some();
        if already_tracked {
            return Ok(AddRepoOutcome { tracked_path: path, resolved_from, identity_change });
        }
        {
            let mut repos = self.repos.write().await;
            let mut order = self.repo_order.write().await;
            if let Some(state) = repos.get_mut(&identity) {
                state.add_root(root);
            } else {
                repos.insert(identity.clone(), RepoState::new(identity.clone(), root));
                order.push(identity.clone());
                added_new_identity = true;
            }
            repos.get_mut(&identity).expect("inserted presentation").repository_key = repository_key.clone();
        }

        // Persist to config. Tab order is Surface-owned (open-views.toml,
        // ADR 0013) — the daemon only tracks registration.
        info!(repo = %path.display(), "added repo");
        if added_new_identity {
            self.event_sink.emit(DaemonEvent::RepoTracked(Box::new(repo_info)));
        }

        Ok(AddRepoOutcome { tracked_path: path, resolved_from, identity_change })
    }

    pub async fn remove_repo(&self, path: &Path) -> Result<(), String> {
        self.remove_repo_presentation(path, true).await
    }

    // Identity migration replaces a presentation row after the resources have
    // reconciled. It must preserve those new facts and the observation root.
    async fn remove_repo_presentation(&self, path: &Path, stop_observing: bool) -> Result<(), String> {
        let path = canonical_or_original(path);
        let repo_identity = self.tracked_repo_identity_for_path(&path).await.unwrap_or_else(|| fallback_repo_identity(&path));
        let observed_reconciliation = self.observed_checkout_reconciliation.lock().await;
        let tracked = self.repos.read().await.get(&repo_identity).is_some_and(|state| state.contains_path(&path));
        // Persist first so both tracked repositories and observation roots
        // whose initial inspection failed remain removable and retryable.
        if stop_observing {
            self.config.remove_observation_root(&ExecutionEnvironmentPath::new(&path))?;
        }
        if !tracked {
            self.config.remove_checkout_config(&ExecutionEnvironmentPath::new(&path));
            return Ok(());
        }
        let repository_key = if stop_observing { self.observed_repository_key_for_path(&path).await? } else { None };
        let mut removed_identity = false;
        let removed_final_local_root;
        {
            let mut repos = self.repos.write().await;
            let mut order = self.repo_order.write().await;
            let Some(state) = repos.get_mut(&repo_identity) else {
                return Err(format!("no observed checkout at {}", path.display()));
            };
            if !state.remove_root(&path) {
                return Err(format!("no observed checkout at {}", path.display()));
            }
            removed_final_local_root = state.local_paths().is_empty();
            if state.roots.is_empty() {
                repos.remove(&repo_identity);
                order.retain(|repo| repo != &repo_identity);
                removed_identity = true;
            }
        }

        if stop_observing && removed_final_local_root {
            if let Some(repository_key) = repository_key {
                self.discovered_checkouts.forget_repository(&repository_key);
            } else {
                warn!(repo = %repo_identity.path, "could not resolve repository identity while deleting observed checkouts");
            }
        }
        self.retire_checkout_providers(None).await?;
        drop(observed_reconciliation);

        if stop_observing {
            self.config.remove_checkout_config(&ExecutionEnvironmentPath::new(&path));
        }

        info!(repo = %path.display(), "removed repo");
        if removed_identity {
            self.event_sink.emit(DaemonEvent::RepoUntracked { repo_identity, path: Some(path) });
        }

        Ok(())
    }

    // --- Internal query helpers (formerly DaemonHandle trait methods) ---

    pub async fn get_repo_providers_internal(&self, repo: &flotilla_protocol::RepoSelector) -> Result<RepoProvidersResponse, String> {
        self.repository_providers_response(repo).await
    }

    fn read_projections(&self) -> read_projections::ReadProjections<'_> {
        read_projections::ReadProjections {
            capabilities: &self.discovery_runtime().capabilities,
            message_receivers: &self.message_receivers,
            reads: read_projections::ProjectionReads::live(&self.resource_reads),
            config: &self.config,
            host_registry: &self.host_registry,
            environment_manager: self,
            host_name: &self.host_name,
            node_id: &self.node_id,
            lifecycles: self.lifecycle_reads.as_ref(),
            clock: &self.clock,
            leaf_subscriptions: &self.leaf_subscription_diagnostics,
            fleet: &self.fleet,
            convoy_engine: &self.convoy_engine_path,
            accounts: &*self.accounts,
            manifest_roots: &*self.manifest_roots,
            attentions: self.attentions(),
            decisions: self.admission.decision_documents(),
            change_request_branches: self.change_request_branches.get().map(|branches| &**branches),
        }
    }

    pub async fn list_hosts_internal(&self) -> Result<HostListResponse, String> {
        let records = self.presented_hosts().await?;
        Ok(self.read_projections().list_hosts(&self.local_host_counts().await, &records).await)
    }

    pub fn forge_budget_counter_rows(&self) -> Vec<flotilla_protocol::ForgeBudgetRow> {
        self.forge_budgets.counter_rows(self.host_name().as_str())
    }

    pub fn forge_budget_rows(&self) -> Vec<flotilla_protocol::ForgeBudgetRow> {
        self.forge_budgets.rows(self.host_name().as_str())
    }

    /// Set once, by the daemon runtime as it starts; refused a second time.
    pub fn install_local_host_identity(&self, identity: local_host::LocalHostIdentity) -> Result<(), String> {
        self.local_host_identity.set(identity).map_err(|_| "the local host identity is already installed".to_string())
    }

    /// Serve `table` from this host's memory, beside those installed before it.
    pub fn install_memory_table(&self, table: Arc<dyn memory_tables::MemoryTable>) {
        self.memory_tables.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(table);
    }

    /// Launch `convoy` as its card names it, where it is known here.
    pub fn convoy_caption(&self, convoy: &str) -> Result<Option<String>, String> {
        let address = flotilla_address::Address::convoy(convoy).map_err(|error| error.to_string())?;
        let mut tables = self.memory_tables().into_iter();
        let table = tables.find(|table| table.description().tables[0].name == flotilla_store::CONVOYS);
        table.map_or(Ok(None), |table| memory_tables::caption(table.as_ref(), &address))
    }

    /// The tables this host serves from its memory.
    pub fn memory_tables(&self) -> Vec<Arc<dyn memory_tables::MemoryTable>> {
        self.memory_tables.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Serve `table`, which this host keeps up by change, beside those installed before it.
    pub fn install_keyed_table(&self, table: Arc<dyn KeyedTable>) {
        self.keyed_tables.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(table);
    }

    /// The tables this host keeps up by change.
    pub fn keyed_tables(&self) -> Vec<Arc<dyn KeyedTable>> {
        self.keyed_tables.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// This daemon's own host as read in memory now.
    pub async fn local_host_reading(&self) -> local_host::LocalHostReading {
        let identity = self.local_host_identity.get();
        let blob_sync = match identity.and_then(|identity| identity.blob_sync.as_ref()) {
            Some(reading) => Some(reading.blob_sync().await),
            None => None,
        };
        local_host::LocalHostReading {
            disk_free_bytes: self.admission().free_space_bytes().await.ok().flatten(),
            admission_free_space_floor_bytes: self.admission().admission_free_space_floor_bytes().ok(),
            daemon_version: identity.map(|identity| identity.version.clone()),
            daemon_started_at: identity.map(|identity| identity.started_at),
            blob_sync,
        }
    }

    /// Current advisory project source refusals for the host heartbeat.
    pub async fn project_image_layer_conditions(&self) -> Vec<flotilla_resources::HostCondition> {
        self.image_layer_refresh.lock().await.conditions()
    }

    pub async fn fleet_health_internal(&self) -> Result<FleetHealthResponse, String> {
        let now = flotilla_resources::clock::now();
        let namespace = self.provisioning_namespace().await;
        let hosts = self.presented_hosts().await?;
        let host_list = self.host_registry.list_hosts(&self.local_host_counts().await).await;
        let mut response =
            self.read_projections().fleet_health(&namespace, &hosts, host_list, self.local_host_id().map(|id| id.to_string()), now).await?;
        response.forge_budgets.retain(|row| row.host != self.host_name().as_str());
        response.forge_budgets.extend(self.forge_budget_rows());
        // The answering host's live figures, read in memory; other hosts' are in their metrics.
        if let Some(row) = response.hosts.iter_mut().find(|row| row.is_local) {
            let reading = self.local_host_reading().await;
            row.disk_free_bytes = reading.disk_free_bytes;
            row.daemon_version = reading.daemon_version;
            row.daemon_uptime_seconds =
                reading.daemon_started_at.map(|started_at| now.signed_duration_since(started_at).num_seconds().max(0) as u64);
            row.daemon_started_at = reading.daemon_started_at;
            row.blob_sync = reading.blob_sync;
        }
        Ok(response)
    }

    /// [`Self::fleet_health_internal`], with the programs this home lacks looked for: asked by a
    /// person or the installer, never by a view that follows the fleet.
    async fn fleet_health_answer(&self) -> Result<FleetHealthResponse, String> {
        let mut response = self.fleet_health_internal().await?;
        if let Some(row) = response.hosts.iter_mut().find(|row| row.is_local) {
            row.missing_programs = self.missing_programs().await;
            row.degraded_conditions.extend(row.missing_programs.iter().cloned());
        }
        Ok(response)
    }

    /// Each program the projects held here need that is not on this host, and which need it.
    async fn missing_programs(&self) -> Vec<String> {
        let needed = match self.admission.needed_programs(&self.provisioning_namespace().await).await {
            Ok(needed) => needed,
            Err(error) => {
                warn!(%error, "could not read which programs this home's projects need");
                return Vec::new();
            }
        };
        let host = self.discovery.runner.as_ref();
        let git = async {
            if needed.git.is_empty() {
                None
            } else {
                flotilla_vcs::providers::detection::missing_git(host).await
            }
        };
        let gh = async {
            if needed.gh.is_empty() {
                None
            } else {
                flotilla_discovery::observation_credentials::missing_gh(host).await
            }
        };
        let (git, gh) = tokio::join!(git, gh);
        let named = |error: String, projects: BTreeSet<String>| {
            format!("{error}; needed by project {}", projects.into_iter().collect::<Vec<_>>().join(", "))
        };
        [(git, needed.git), (gh, needed.gh)].into_iter().filter_map(|(error, projects)| Some(named(error?, projects))).collect()
    }

    /// The fleet's health as a view follows it: rows that differ only when a host does.
    pub async fn settled_fleet_hosts(&self) -> Result<Vec<FleetHostRow>, String> {
        Ok(self.fleet_health_internal().await?.hosts.into_iter().map(FleetHostRow::settled).collect())
    }

    /// Raw bound fleet manifests at the current source head, for candidate-side
    /// validation. Returning raw text lets the candidate use its own decoder.
    pub async fn charter_input_inventory(&self, namespace: &str) -> Result<Vec<flotilla_charter::ops_entry::OperationalEntryFile>, String> {
        let roots = flotilla_resources::manifest_roots::ManifestRoots::roots(&*self.manifest_roots, namespace).await?;
        let vcs = self.local_charter_vcs()?;
        let mut files = Vec::new();
        for root in roots {
            if !root.local || root.spec.host != self.environment_manager.local_host_id().as_str() || root.name.starts_with("ops-") {
                continue;
            }
            let Some(source) = root.spec.binding else {
                continue;
            };
            let snapshot = flotilla_charter::charter_store::read_charter_source(&source, Path::new(&root.spec.path), Some(&*vcs)).await?;
            files.extend(
                snapshot
                    .files
                    .into_iter()
                    .filter(|(path, _)| {
                        Path::new(path).extension().and_then(|ext| ext.to_str()).is_some_and(|ext| matches!(ext, "yaml" | "yml" | "json"))
                    })
                    .map(|(path, contents)| flotilla_charter::ops_entry::OperationalEntryFile {
                        path: format!("{}/{path}", root.name),
                        contents,
                    }),
            );
        }
        Ok(files)
    }

    /// Raw ops declarations for candidate-side pre-roll validation.
    pub async fn project_operational_entry_inventory(
        &self,
        namespace: &str,
    ) -> Result<flotilla_admission::repository_inspection::OperationalEntryInventory, String> {
        let projects = self.listed::<Project>().resolved(namespace).await.map_err(|error| error.to_string())?;
        if !projects.iter().any(|project| {
            project.object.spec.repositories.iter().any(|member| member.roles.contains(&flotilla_resources::ProjectRepositoryRole::Ops))
        }) {
            return Ok(Default::default());
        }
        let mut paths = BTreeMap::<RepositoryKey, Vec<PathBuf>>::new();
        for checkout in flotilla_admission::repository_addressing::local_checkouts_with_lifecycle_reads(
            &self.discovered_checkouts,
            namespace,
            self.environment_manager.local_host_id().as_str(),
            self.lifecycle_reads.as_ref(),
        )
        .await?
        {
            let key = checkout.spec.repo_ref().clone();
            if let Some(path) = checkout_path(&checkout) {
                paths.entry(key).or_default().push(PathBuf::from(path));
            }
        }
        let inspector = self.repository_inspector().await?;
        inspect_operational_entries(&projects, &paths, &*inspector).await
    }

    pub async fn list_cli_items_internal(&self, kind: CliListKind) -> Result<CliListResponse, String> {
        let namespace = self.provisioning_namespace().await;
        let mut items = BTreeMap::new();
        match kind {
            CliListKind::Repo => {
                for source in self.listed::<Repository>().listed(&namespace).await.map_err(|error| error.to_string())? {
                    let repository = source.object;
                    let reference = repository.metadata.name;
                    let name = repository.spec.leaf_slug();
                    items.insert(
                        (String::new(), reference.clone()),
                        CliListRow { repo: Some(name.clone()), reference, name, status: "declared".into(), provider: None },
                    );
                }
            }
            CliListKind::Checkout => {
                // The engine's checkouts of every known repository, at every home, then the
                // observed ones it does not hold (#3108).
                let repositories = self
                    .listed::<Repository>()
                    .listed(&namespace)
                    .await
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .map(|source| source.object.spec.key())
                    .collect::<BTreeSet<_>>();
                let reads = self.lifecycle_reads();
                let (held, unreadable) = tokio::task::spawn_blocking(carry(move || {
                    let checkouts = reads.checkouts()?;
                    let (mut held, mut unreadable) = (Vec::new(), Vec::new());
                    for repository in &repositories {
                        let launches = checkouts.of_repository(repository)?;
                        held.extend(launches.found);
                        unreadable.extend(launches.unreadable.into_iter().map(|launch| (repository.to_string(), launch)));
                    }
                    Ok::<_, String>((flotilla_resources::checkout_records::latest_launches(held), unreadable))
                }))
                .await
                .map_err(|error| error.to_string())??;
                // One that does not read is listed by its launch's name, so that it stands beside
                // another launch of its checkout and never for it.
                for (repository, launch) in &unreadable {
                    items.insert(
                        (String::new(), launch.name.clone()),
                        CliListRow {
                            repo: Some(repository.clone()),
                            reference: launch.name.clone(),
                            name: launch.texts.get("branch").unwrap_or(&launch.name).clone(),
                            status: "unreadable".to_string(),
                            provider: None,
                        },
                    );
                }
                let unread = unreadable
                    .iter()
                    .map(|(_, launch)| flotilla_resources::checkout_records::launched(&launch.name))
                    .collect::<BTreeSet<_>>();
                for (name, checkout) in &held {
                    let status = match &checkout.reading {
                        flotilla_protocol::LifecycleReading::Ready { .. } => "ready",
                        flotilla_protocol::LifecycleReading::InProgress | flotilla_protocol::LifecycleReading::Retrying { .. } => "pending",
                        flotilla_protocol::LifecycleReading::GaveUp { .. } | flotilla_protocol::LifecycleReading::Exhausted { .. } => {
                            "failed"
                        }
                        _ => continue,
                    };
                    items.entry((String::new(), name.clone())).or_insert(CliListRow {
                        repo: Some(checkout.spec.repo_ref().to_string()),
                        reference: name.clone(),
                        name: checkout.branch().to_string(),
                        status: status.to_string(),
                        provider: None,
                    });
                }
                for checkout in self.discovered_checkouts.all() {
                    if held.contains_key(&checkout.name) || unread.contains(checkout.name.as_str()) {
                        continue;
                    }
                    items.entry((String::new(), checkout.name.clone())).or_insert(CliListRow {
                        repo: Some(checkout.spec.repo_ref.to_string()),
                        reference: checkout.name,
                        name: checkout.spec.r#ref,
                        status: "observed".to_string(),
                        provider: None,
                    });
                }
            }
            CliListKind::Cr => {
                for source in self.listed::<ResourceChangeRequest>().listed(&namespace).await.map_err(|error| error.to_string())? {
                    let change_request = source.object;
                    let Some(status) = change_request.status else { continue };
                    let state = match status.state.value {
                        Some(ObservedChangeRequestState::Open) => "open",
                        Some(ObservedChangeRequestState::Draft) => "draft",
                        _ => continue,
                    };
                    let reference = change_request.metadata.name;
                    items.insert(
                        (String::new(), reference.clone()),
                        CliListRow {
                            repo: Some(change_request.spec.scope),
                            reference,
                            name: status.title.value.unwrap_or_else(|| format!("#{}", change_request.spec.number)),
                            status: state.into(),
                            provider: Some(change_request.spec.service),
                        },
                    );
                }
            }
            CliListKind::Agent => return self.list_provider_cli_items(kind).await,
        }

        Ok(CliListResponse { list_kind: kind, items: items.into_values().collect() })
    }

    async fn list_provider_cli_items(&self, kind: CliListKind) -> Result<CliListResponse, String> {
        let mut items = BTreeMap::new();
        let mut repositories =
            self.repos.read().await.values().map(|state| (state.identity().path.clone(), state.registry())).collect::<Vec<_>>();
        repositories.sort_by(|left, right| left.0.cmp(&right.0));
        for (repo, registry) in repositories {
            if kind == CliListKind::Agent {
                let criteria = RepoCriteria { repo_slug: Some(repo.clone()) };
                for (descriptor, provider) in registry.cloud_agents.iter() {
                    let sessions = match provider.list_sessions(&criteria).await {
                        Ok(sessions) => sessions,
                        Err(error) => {
                            warn!(repo = %repo, provider = %descriptor.display_name, %error, "failed to list agent sessions");
                            continue;
                        }
                    };
                    for (reference, session) in sessions {
                        let status = match session.status {
                            flotilla_protocol::SessionStatus::Running => "running",
                            flotilla_protocol::SessionStatus::Idle => "idle",
                            flotilla_protocol::SessionStatus::Archived | flotilla_protocol::SessionStatus::Expired => continue,
                        };
                        let provider_name = descriptor.display_name.clone();
                        items.entry((provider_name.clone(), reference.clone())).or_insert(CliListRow {
                            repo: Some(repo.clone()),
                            reference,
                            name: session.title,
                            status: status.to_string(),
                            provider: Some(provider_name),
                        });
                    }
                }
            }
        }
        Ok(CliListResponse { list_kind: kind, items: items.into_values().collect() })
    }

    pub async fn get_host_status_internal(&self, environment_id: &EnvironmentId) -> Result<HostStatusResponse, String> {
        self.refresh_resource_host_summaries().await?;
        let local_summary = self.local_host_summary().await;
        let mut response = self.read_projections().get_host_status(environment_id, &self.local_host_counts().await, &local_summary).await?;
        // Blob sync is read in memory for the host answering; other hosts' is in their metrics.
        if response.is_local {
            response.blob_sync = self.local_host_reading().await.blob_sync;
        }
        Ok(response)
    }

    pub async fn get_host_providers_internal(&self, environment_id: &EnvironmentId) -> Result<HostProvidersResponse, String> {
        self.refresh_resource_host_summaries().await?;
        let local_summary = self.local_host_summary().await;
        self.read_projections().get_host_providers(environment_id, &self.local_host_counts().await, &local_summary).await
    }

    pub async fn fleet_list_internal(&self) -> Result<FleetListResponse, String> {
        let namespace = self.provisioning_namespace().await;
        self.read_projections().fleet_request(&namespace, None, None, None).await
    }

    pub async fn resolve_crew_routing_context(&self, requested: &CrewCommandContext) -> Result<CrewRoutingContext, String> {
        self.crew.resolve_crew_routing_context(requested).await
    }

    /// Where the session of the crew member `context` names runs.
    pub async fn crew_session_home(&self, context: &CrewCommandContext) -> Result<crate::command_target::TargetHost, String> {
        let routing = self.resolve_crew_routing_context(context).await?;
        let origin = self.session_origin(&routing.session_name.ok_or("capabilities requires a live crew session")?)?;
        Ok(origin.map_or(crate::command_target::TargetHost::Local, crate::command_target::TargetHost::Node))
    }

    /// Where the vessel of the crew member `context` names runs, its session started or not.
    pub fn crew_vessel_home(&self, context: &CrewCommandContext) -> Result<crate::command_target::TargetHost, String> {
        let vessel = context.vessel_ref.as_deref().ok_or("starting a crew member requires its vessel")?;
        let held = self.lifecycle_reads().vessels()?.find(vessel)?.ok_or_else(|| format!("vessel `{vessel}` is not held here"))?;
        let home = NodeId::new(held.home);
        Ok(if home == self.node_id { crate::command_target::TargetHost::Local } else { crate::command_target::TargetHost::Node(home) })
    }

    pub async fn set_session_capability_source(&self, source: Arc<dyn flotilla_capability_contract::SessionCapabilitySource>) {
        *self.crew.capability_source().write().await = Some(source);
    }

    /// Session `name`'s launch could not render its card: the next card refresh of any scope tries
    /// it again.
    pub fn retry_capability_card(&self, namespace: &str, name: &str) {
        self.crew.capability_cards().retry(namespace, name);
    }

    pub async fn observe_launch_capability_card(&self, namespace: &str, name: &str, card: &str) -> Result<(), String> {
        flotilla_crew::crew_capabilities::observe_launch_card(
            namespace,
            name,
            card,
            self.crew.capability_cards(),
            self.lifecycle_reads().as_ref(),
        )
        .await
    }

    /// Refreshes the capability cards of the running crew sessions `scope` names, and of those
    /// whose last refresh failed.
    pub async fn refresh_capability_cards(
        &self,
        namespace: &str,
        scope: &flotilla_crew::crew_capabilities::CardScope,
    ) -> Result<(), String> {
        let source = self.crew.capability_source().read().await.clone().ok_or("session capability source unavailable")?;
        flotilla_crew::crew_capabilities::refresh_cards(
            &card_records(&self.resource_reads),
            namespace,
            &*source,
            self.crew.capability_cards(),
            self.lifecycle_reads(),
            &*self.accounts,
            scope,
        )
        .await
    }

    /// A crew's turn ended (its Stop hook, #3108, or its feeder's thread): the checkouts its session works in
    /// here, those ready in its environment whose path holds its working directory, are inspected
    /// afresh through their home's checkout inspector, so their records show what the turn did.
    /// The hook does not wait for it: the inspections run on their own task.
    pub fn inspect_after_turn(self: &Arc<Self>, namespace: &str, session: &str) {
        let (daemon, namespace, session) = (Arc::clone(self), namespace.to_owned(), session.to_owned());
        tokio::spawn(flotilla_schema::reads::inherit(async move {
            if let Err(error) = daemon.inspect_session_checkouts(&namespace, &session).await {
                tracing::warn!(%session, %error, "the checkouts a turn worked in were not inspected after it");
            }
        }));
    }

    async fn inspect_session_checkouts(&self, namespace: &str, session: &str) -> Result<(), String> {
        let primitives = self.message_primitives();
        let reads = self.lifecycle_reads();
        let launch = crew_sessions::launch(reads.as_ref(), session, None)?.ok_or_else(|| format!("no crew session {session} here"))?;
        let (environment, cwd) = (launch.environment().to_owned(), launch.cwd());
        let cwd = std::path::PathBuf::from(cwd);
        let launches = tokio::task::spawn_blocking(carry(move || reads.checkouts()?.in_environment(&environment, None)))
            .await
            .map_err(|error| error.to_string())??;
        for unread in &launches.unreadable {
            if unread.texts.get("path").is_none_or(|path| cwd.starts_with(path)) {
                tracing::warn!(%session, checkout = %unread, "a checkout the turn may have worked in is not inspected");
            }
        }
        let worked_in = flotilla_resources::checkout_records::latest_launches(launches.found)
            .into_values()
            .filter(|checkout| checkout.reading.is_ready() && checkout.ready_path().is_some_and(|path| cwd.starts_with(path)));
        for checkout in worked_in {
            primitives
                .inspect_checkout(namespace, &checkout.home, checkout.checkout_name())
                .await
                .map_err(|unanswered| unanswered.to_string())?;
        }
        Ok(())
    }

    pub async fn crew_handoff_internal(&self, requested: &CrewCommandContext, target: &str, message: &str) -> Result<(), String> {
        self.crew.handoff(requested, target, message, &cascade_catalog(&self.resource_reads)).await
    }

    pub async fn convoy_resume_internal(
        &self,
        namespace: &str,
        name: &str,
        prompt: &str,
        requested_vessel: Option<&str>,
        requested_role: Option<&str>,
        intent: ResumeIntent,
    ) -> Result<ConvoyResumeOutcome, String> {
        if intent == ResumeIntent::Reminder {
            return self.crew.resume(namespace, name, prompt, requested_vessel, requested_role).await;
        }
        self.crew
            .convoy_resume_with_sender_internal(
                namespace,
                name,
                prompt,
                (requested_vessel, requested_role),
                MessageAttribution::operator(&By::current()),
                intent,
            )
            .await
    }

    pub async fn reconcile_crew_stalls_once(&self, namespace: &str) -> Result<(), String> {
        self.crew.reconcile_crew_stalls_once(namespace).await
    }

    /// The daemon Host homed at `home`: the host that home's daemon runs on, as its records say.
    pub async fn home_host(&self, home: &str) -> Result<Option<ResourceObject<flotilla_resources::Host>>, String> {
        let namespace = self.provisioning_namespace().await;
        let hosts =
            self.resource_reads.listed::<flotilla_resources::Host>().sources(&namespace).await.map_err(|error| error.to_string())?;
        Ok(hosts
            .into_iter()
            .filter(|host| matches!(host.object.spec.connection, flotilla_resources::HostConnection::Daemon))
            .find(|host| match &host.provenance {
                ResourceProvenance::Local => self.node_id.as_str() == home,
                ResourceProvenance::Replica { origin_root, .. } => origin_root.as_str() == home,
            })
            .map(|host| host.object))
    }

    /// The home of `host`'s daemon: where the Host record of that name, written by its daemon, is
    /// homed. `None` when no such record is held here.
    pub async fn home_of_host(&self, host: &flotilla_protocol::qualified_path::HostId) -> Result<Option<NodeId>, String> {
        let namespace = self.provisioning_namespace().await;
        let hosts =
            self.resource_reads.listed::<flotilla_resources::Host>().sources(&namespace).await.map_err(|error| error.to_string())?;
        Ok(hosts
            .into_iter()
            .filter(|source| matches!(source.object.spec.connection, flotilla_resources::HostConnection::Daemon))
            .find(|source| source.object.metadata.name == host.as_str())
            .map(|source| match source.provenance {
                ResourceProvenance::Local => self.node_id.clone(),
                ResourceProvenance::Replica { origin_root, .. } => NodeId::new(origin_root.as_str()),
            }))
    }

    /// The version of the host-to-host interface this daemon writes to `home` in. Where it does not
    /// know what `home` speaks, the oldest it may call: every later one reads that.
    pub async fn hosts_version_spoken_to(&self, home: &str) -> u32 {
        let (interface, ours) = (Interface::Hosts, self.versions());
        let agreed = self.home_hosts_versions(home).await.and_then(|theirs| ours.agree(interface, theirs, "this host", home).ok());
        agreed.unwrap_or(ours.range(interface).oldest)
    }

    /// What each vessel and client that called this daemon said it speaks.
    pub fn sides_heard(&self) -> &SidesHeard {
        &self.sides_heard
    }

    /// Notes that `side` called, saying it `speaks` these versions of the interface it calls in, or saying nothing.
    pub fn side_said(&self, side: Side, speaks: Option<VersionRange>) {
        self.sides_heard.heard(side, speaks, flotilla_resources::clock::now());
    }

    /// The versions this daemon speaks of each interface: those its Host record and its sockets'
    /// greetings state, and it agrees on its command calls.
    pub fn versions(&self) -> Versions {
        self.versions.get().copied().unwrap_or(Versions::BUILD)
    }

    /// Has this daemon speak `versions`, as one of a build that speaks them does. Called before it serves or calls anyone.
    pub fn speak(&self, versions: Versions) {
        self.versions.set(versions).expect("a daemon's versions are set once");
    }

    /// The range of the host-to-host interface `home`'s daemon declares in its Host record, when
    /// that record is held here and states one.
    pub async fn home_hosts_versions(&self, home: &str) -> Option<flotilla_protocol::versions::VersionRange> {
        let host = self.home_host(home).await.ok()??;
        flotilla_protocol::versions::Interface::Hosts.stated_in(host.status?.interface_versions.as_deref()?)
    }

    /// A command this daemon follows while it runs elsewhere: its id among this daemon's
    /// commands, and the token [`Self::cancel_typed`] cancels it with.
    pub async fn start_followed_command(&self) -> (u64, CancellationToken) {
        let id = self.next_command_id.fetch_add(1, Ordering::Relaxed);
        let token = CancellationToken::new();
        self.active_commands.lock().await.insert(id, token.clone());
        (id, token)
    }

    /// Ends following command `id`, once its outcome is known.
    pub async fn end_followed_command(&self, id: u64) {
        self.active_commands.lock().await.remove(&id);
    }

    /// How `home` is named to a person: its daemon's host. With no Host of it held here, the name
    /// the way to it gives (Tender's trusted-member name), and the home itself when neither is known.
    pub async fn home_named(&self, home: &str) -> String {
        if let Ok(Some(host)) = self.home_host(home).await {
            if !host.spec.display_name.is_empty() {
                return host.spec.display_name;
            }
        }
        if let Ok(calls) = self.owner_calls() {
            if let Some(name) = calls.name_of(home).await.filter(|name| !name.is_empty()) {
                return name;
            }
        }
        home.to_owned()
    }

    /// Installs the session-log reader; the first install stands.
    pub fn install_session_logs(&self, reads: Arc<dyn SessionLogReads>) {
        let _ = self.session_logs.set(reads);
    }

    /// The session-log reader, once the runtime has installed it.
    pub fn session_logs(&self) -> Result<&Arc<dyn SessionLogReads>, String> {
        self.session_logs.get().ok_or_else(|| "session logs are not read on this host: its runtime is not running".to_owned())
    }

    /// Installs the reader of agent sessions' conversations; the first install stands.
    pub fn install_conversations(&self, conversations: Arc<dyn Conversations>) {
        let _ = self.conversations.set(conversations);
    }

    /// The reader of agent sessions' conversations, once the runtime has installed it.
    pub fn conversations(&self) -> Option<&Arc<dyn Conversations>> {
        self.conversations.get()
    }

    /// A session-log query's answer; a refusal is its value's error.
    async fn session_log_query(&self, action: &CommandAction) -> Option<CommandValue> {
        let answered = match action {
            CommandAction::QuerySessionLogs { convoy } => match self.session_logs() {
                Ok(reads) => reads.list(convoy.as_deref()).await.map(|(streams, unsaved)| CommandValue::SessionLogs { streams, unsaved }),
                Err(error) => Err(error),
            },
            CommandAction::QuerySessionLog { harness, thread, from, convoy } => match self.session_logs() {
                Ok(reads) => reads
                    .read(harness, thread, from.as_deref(), convoy.as_deref())
                    .await
                    .map(|page| CommandValue::SessionLog(Box::new(page))),
                Err(error) => Err(error),
            },
            _ => return None,
        };
        Some(answered.unwrap_or_else(|message| CommandValue::Error { message }))
    }

    /// Installs the blobs this host holds; the first install stands.
    pub fn install_held_blobs(&self, blobs: Arc<dyn HeldBlobs>) {
        let _ = self.held_blobs.set(blobs);
    }

    /// Installs the providers this host serves; the first install stands.
    pub fn install_served_providers(&self, providers: Arc<dyn ServedProviders>) {
        let _ = self.served_providers.set(providers);
    }

    /// Whether the drydock instance `provider` of this host has room for a vessel, as its drydockd says.
    pub(crate) async fn drydock_room(
        &self,
        provider: &str,
        ask: &flotilla_protocol::provider::RoomAsk,
    ) -> Result<flotilla_protocol::provider::Room, String> {
        let served = self.served_providers.get().ok_or("this host's providers are not composed yet")?;
        let served = served.provider(provider).ok_or_else(|| format!("this host serves no provider {provider}"))?;
        Ok(served.room(ask).await)
    }

    /// The bytes of blob `digest` this host holds, for another host's read.
    pub async fn held_blob(&self, digest: &str) -> Result<Option<Vec<u8>>, String> {
        self.held_blobs.get().ok_or("the blob store is not running")?.held(digest).await
    }

    /// Installs the way to other homes: operator commands about their records run there, and
    /// messages to their inboxes are admitted there.
    pub fn install_owner_calls(&self, calls: Arc<dyn crate::owner_calls::OwnerCalls>) -> Result<(), String> {
        self.owner_calls.set(Arc::clone(&calls)).map_err(|_| "the way to other homes is already installed".to_owned())?;
        self.message_primitives().install_delivery(Arc::new(crate::owner_calls::CallDelivery(calls)))
    }

    /// Names the fleet this host belongs to, as `daemon.toml` does (#4980). It is named once.
    pub fn set_fleet_name(&self, fleet: String) -> Result<(), String> {
        self.fleet_name.set(fleet).map_err(|_| "this host's fleet is already named".to_owned())
    }

    /// The fleet this host belongs to, once named: what its calls to other hosts state, and what
    /// it requires of theirs.
    pub fn fleet_name(&self) -> Option<&str> {
        self.fleet_name.get().map(String::as_str)
    }

    /// The way to other homes, once installed.
    pub fn owner_calls(&self) -> Result<Arc<dyn crate::owner_calls::OwnerCalls>, String> {
        self.owner_calls.get().cloned().ok_or_else(|| "no way to other homes is installed".to_owned())
    }

    /// Sends a Message intent as producers do: deduplicated by its name and
    /// handed to the receiver's home through the receiver-home router.
    pub async fn publish_message(&self, namespace: &str, name: &str, intent: &flotilla_messaging::Intent) -> Result<ResourceRef, String> {
        self.crew.publish_message_intent(namespace, name, intent).await
    }

    pub async fn deliver_standing_turn(&self, request: &flotilla_crew::leaf_engine::CrewTurnIntent) -> Result<TurnDeliveryRung, String> {
        self.crew.deliver_turn(request).await.map(|admission| admission.rung)
    }

    /// The home root of an existing resource addressed by a mutation. New
    /// resources have no origin yet and are authored by the selected host.
    pub async fn resource_mutation_origin(&self, action: &flotilla_protocol::CommandAction) -> Result<Option<NodeId>, String> {
        use flotilla_protocol::CommandAction;

        if let CommandAction::StandingRolesDeclare { namespace, project, .. } = action {
            return match self.project_home_target(namespace, project).await? {
                crate::command_target::TargetHost::Node(home) => Ok(Some(home)),
                _ => Ok(Some(self.node_id.clone())),
            };
        }
        if let CommandAction::ResourceReconcileNow { kind, name, .. } = action {
            // The resource API holds no convoy, and its controller at its home is what is woken.
            if flotilla_store::retired_resource_kind(kind).is_some_and(|retired| retired.table == flotilla_store::CONVOYS) {
                let convoy = convoy_reads::get(self.lifecycle_reads().as_ref(), name)?;
                return Ok(convoy.map(|convoy| self.convoy_home(&convoy)));
            }
        }
        if let CommandAction::ResourceApply { namespace, document } = action {
            if document.get("kind").and_then(serde_json::Value::as_str) == Some("Message") {
                return off_frame(|| self.message_origin(namespace, document)).await;
            }
        }
        let provisioning = self.provisioning_namespace().await;
        let target = match action {
            CommandAction::ProjectRefresh { name } => Some((provisioning.as_str(), "Project", name.as_str())),
            CommandAction::ResourceDelete { namespace, kind, name, replica_origin: None }
            | CommandAction::ResourceStatusPatch { namespace, kind, name, .. }
            | CommandAction::ResourceManifestResolve { namespace, kind, name, .. }
            | CommandAction::ResourceReconcileNow { namespace, kind, name } => Some((namespace.as_str(), kind.as_str(), name.as_str())),
            CommandAction::RepositoryRemoteRemove { namespace, name, .. } => Some((namespace.as_str(), "Repository", name.as_str())),
            CommandAction::ResourceApply { namespace, document } => match (
                document.get("kind").and_then(serde_json::Value::as_str),
                document.pointer("/metadata/name").and_then(serde_json::Value::as_str),
            ) {
                (Some(kind), Some(name)) => {
                    Some((document.pointer("/metadata/namespace").and_then(serde_json::Value::as_str).unwrap_or(namespace), kind, name))
                }
                _ => None,
            },
            _ => None,
        };
        let Some((namespace, kind, name)) = target else { return Ok(None) };
        let object = match self.resource_reads.get_including_replicas(namespace, kind, name).await {
            Ok(object) => object,
            Err(ResourceError::NotFound { .. }) => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        Ok(object.value.pointer("/metadata/annotations/flotilla.work~1origin-root").and_then(serde_json::Value::as_str).map(NodeId::new))
    }

    /// A reply to a fleet role is routed by its subject (#3317): the reply to
    /// turn-rules about convoy X goes to the turn-rules handler at X's home.
    /// Its subject is the convoy it references, else the convoy whose crew
    /// the original was sent to; with neither, the original's home.
    async fn fleet_role_reply_origin(
        &self,
        primitives: &flotilla_engine_messages::MessagePrimitives,
        reply: &flotilla_messaging::Intent,
        original_id: &str,
    ) -> Result<NodeId, String> {
        // The original was sent to the replying role: its inbox names it at its home on a replica miss.
        let original = primitives
            .find_stored(original_id, &reply.sender)
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("replied-to message `{original_id}` is neither in this home's replica nor at a reachable home"))?;
        let spec = original.resource.spec();
        if reply.inbox != spec.sender {
            return Err("reply system receiver does not match the original sender".into());
        }
        let convoy = |address: &flotilla_address::Address| {
            (address.kind() == flotilla_address::Kind::Convoy).then(|| flotilla_resources::convoy::engine::convoy_records(address))
        };
        let candidates = reply
            .references
            .iter()
            .find_map(|reference| convoy(&reference.address))
            .or_else(|| spec.references.iter().find_map(|reference| convoy(&reference.address)))
            .or_else(|| {
                spec.inbox.get(flotilla_address::Kind::Convoy).map(|_| flotilla_resources::convoy::engine::convoy_records(&spec.inbox))
            })
            .unwrap_or_default();
        for name in candidates {
            if let Ok(Some(convoy)) = convoy_reads::get(self.lifecycle_reads().as_ref(), &name) {
                return Ok(self.convoy_home(&convoy));
            }
        }
        Ok(if original.home == primitives.home() { self.node_id.clone() } else { NodeId::new(original.home) })
    }

    /// The home a Message document is admitted at: the home already holding it, read by its
    /// inbox and name as admission's own repeat check reads it, else its receiver's home. A
    /// document naming no message has none.
    async fn message_origin(&self, namespace: &str, document: &serde_json::Value) -> Result<Option<NodeId>, String> {
        let Some(name) = document.pointer("/metadata/name").and_then(serde_json::Value::as_str) else { return Ok(None) };
        let intent = message_intent(document).map_err(|error| error.to_string())?;
        let primitives = self.message_primitives();
        if let Some(admitted) = primitives.admitted(&intent.inbox, name).map_err(|error| error.to_string())? {
            return Ok(Some(if admitted.home == primitives.home() { self.node_id.clone() } else { NodeId::new(admitted.home) }));
        }
        off_frame(|| self.message_creation_origin(namespace, document)).await
    }

    async fn message_creation_origin(&self, namespace: &str, document: &serde_json::Value) -> Result<Option<NodeId>, String> {
        let namespace = document.pointer("/metadata/namespace").and_then(serde_json::Value::as_str).unwrap_or(namespace);
        let intent = message_intent(document).map_err(|error| error.to_string())?;
        let primitives = self.message_primitives();
        // A person's inbox (#4720) is held at the home that sends to it, as the engine's
        // attentions to a person are admitted where they are raised: the person consumer reads
        // the person inboxes at every home it follows. A reply to a fleet role goes to its original's
        // home, below; a reply to a project role a person holds has no other route.
        let fleet_reply = intent.in_reply_to.is_some() && intent.inbox.get(flotilla_address::Kind::Fleet).is_some();
        if !fleet_reply && off_frame(|| primitives.is_person_inbox(namespace, &intent.inbox)).await? {
            return Ok(Some(self.node_id.clone()));
        }
        if intent.inbox.get(flotilla_address::Kind::Fleet).is_some() {
            let original_id = intent.in_reply_to.as_deref().ok_or("a fleet role's inbox takes only a correlated reply")?;
            return off_frame(|| self.fleet_role_reply_origin(&primitives, &intent, original_id)).await.map(Some);
        }
        let inbox = &intent.inbox;
        // A service's inbox is placed under the host whose daemon serves it.
        if let Some(home) = flotilla_resources::ownership::placed_home(inbox) {
            return Ok(Some(NodeId::new(home)));
        }
        let (Some(project), flotilla_address::Kind::Role) = (inbox.get(flotilla_address::Kind::Project), inbox.kind()) else {
            return Err(format!("inbox `{inbox}` has no declared home yet"));
        };
        let role = inbox.name();
        // The holders are read by their old receiver spelling.
        let (receiver, receiver_convoy) = if inbox.get(flotilla_address::Kind::Convoy).is_some() {
            let (convoy, vessel) = self.inbox_admitted_convoy(inbox, project, role)?;
            let receiver = vessel.as_deref().map(|vessel| flotilla_resources::crew_role_address(project, convoy.name(), vessel, role));
            (receiver, Some((convoy, vessel)))
        } else {
            (Some(format!("{project}/{role}")), None)
        };
        if let Some(receiver) = &receiver {
            let holder = flotilla_messaging::resolve_message_receiver(self.lifecycle_reads().as_ref(), receiver)
                .map_err(|error| error.to_string())?;
            if let Some(holder) = holder {
                return Ok(Some(holder.origin().map_or_else(|| self.node_id.clone(), NodeId::new)));
            }
        }
        // An admitted vessel has a home before its agent starts. This lets its
        // messages wait at the receiver while a holder is absent or provisioning.
        if let Some((convoy, vessel)) = receiver_convoy {
            return off_frame(|| self.vessel_receiver_origin(namespace, inbox, convoy, vessel.as_deref())).await;
        }
        if let Some(home) = off_frame(|| self.project_role_receiver_origin(project, role)).await? {
            return Ok(Some(home));
        }
        Err(format!("inbox `{inbox}` has no declared home yet"))
    }

    /// The admitted convoy a crew member's inbox is under, with the vessel its workflow seats the
    /// role on once frozen; refused when the inbox does not fit it.
    fn inbox_admitted_convoy(
        &self,
        inbox: &flotilla_address::Address,
        project: &str,
        role: &str,
    ) -> Result<(ConvoyRead, Option<String>), String> {
        let convoy = flotilla_messaging::inbox_convoy(self.lifecycle_reads().as_ref(), inbox)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("inbox `{inbox}` has no admitted convoy"))?;
        if convoy.launch.project != project {
            return Err(format!("inbox `{inbox}` does not belong to the convoy's project"));
        }
        if convoy.is_over() {
            return Err(format!("inbox `{inbox}` names a terminal convoy"));
        }
        let Some(vessel) = flotilla_messaging::seated_vessel(&convoy.launch, role).map(str::to_owned) else {
            return Err(format!("inbox `{inbox}` names a role of an undeclared vessel"));
        };
        Ok((convoy, Some(vessel)))
    }

    /// The home holding `convoy`.
    fn convoy_home(&self, convoy: &ConvoyRead) -> NodeId {
        convoy.origin().map_or_else(|| self.node_id.clone(), NodeId::new)
    }

    /// The home of an admitted vessel's crew receiver: its placement's host, else its convoy's home.
    async fn vessel_receiver_origin(
        &self,
        namespace: &str,
        receiver: &flotilla_address::Address,
        convoy: ConvoyRead,
        vessel: Option<&str>,
    ) -> Result<Option<NodeId>, String> {
        if let Some(pin) = vessel.and_then(|vessel| flotilla_resources::vessel_placement_pin(&convoy, vessel)) {
            let actuator = placement_actuator_host_ref(&*self.keyed::<ResourceHost>(), namespace, &pin.decision.target_host).await?;
            if self.canonical_local_host_id().as_ref() == Some(&actuator) {
                return Ok(Some(self.node_id.clone()));
            }
            let host = canonical_placement_host_ref(&*self.listed::<ResourceHost>(), namespace, actuator.as_str())
                .await?
                .ok_or_else(|| format!("receiver `{receiver}` has an unknown home host"))?;
            return self
                .host_registry
                .node_id_for_host_name(&HostName::new(host.display_name))
                .await?
                .map(Some)
                .ok_or_else(|| format!("receiver `{receiver}` home host has no route"));
        }
        Ok(Some(self.convoy_home(&convoy)))
    }

    /// The home of a project role receiver: the home of the open convoy holding the role, else of the
    /// newest that held it, where messages wait for the next one. A role no convoy held has none.
    async fn project_role_receiver_origin(&self, project: &str, role: &str) -> Result<Option<NodeId>, String> {
        if let Some(home) = self.project_role_holder_origin(project, role).await? {
            return Ok(Some(home));
        }
        let held = self.lifecycle_reads().convoys()?.launches_of(&standing_name(project, role)?, project)?;
        // Another home's, or the only one, may be one that does not read (#5339).
        unreadable::no_launch(&held.unreadable)?;
        Ok(held.records.iter().max_by(|a, b| a.standing_order().cmp(&b.standing_order())).map(|convoy| NodeId::new(&convoy.home)))
    }

    /// The home of the role's newest live generation, its current holder.
    async fn project_role_holder_origin(&self, project: &str, role: &str) -> Result<Option<NodeId>, String> {
        let convoys = convoy_reads::live_of_role(self.lifecycle_reads().as_ref(), project, role)?.convoys;
        let generations = flotilla_store::open_standing_convoys(&convoys);
        let mut holders = generations.into_values();
        let Some(holder) = holders.next() else { return Ok(None) };
        if holders.next().is_some() {
            return Err("project role has multiple holder declarations".into());
        }
        Ok(Some(self.convoy_home(holder)))
    }

    pub async fn canonical_host_id_internal(&self, namespace: &str, host_ref: &str) -> Result<CanonicalHostId, String> {
        canonical_placement_host_ref(&*self.listed::<ResourceHost>(), namespace, host_ref)
            .await?
            .map(|target| target.reference)
            .ok_or_else(|| format!("references unknown host `{host_ref}`"))
    }

    pub fn canonical_local_host_id(&self) -> Option<CanonicalHostId> {
        self.local_host_id().map(|host_id| CanonicalHostId::resolved(host_id.as_str()))
    }

    /// This host as its daemon describes it, from memory and the records here. Its Host record
    /// keeps only the architecture of a description.
    pub async fn local_host_summary(&self) -> HostSummary {
        let mut providers = self.local_provider_statuses.read().await.clone();
        for advertised in self.local_placement_provider_statuses.read().await.iter() {
            if !providers
                .iter()
                .any(|provider| provider.category == advertised.category && provider.implementation == advertised.implementation)
            {
                providers.push(advertised.clone());
            }
        }
        providers.sort_by(|left, right| (&left.category, &left.name).cmp(&(&right.category, &right.name)));
        flotilla_projections::host_summary::build_local_host_summary(
            &self.node_id,
            &self.host_name,
            EnvironmentId::host(self.environment_manager.local_host_id().clone()),
            &self.environment_summaries(),
            providers,
            &*self.discovery.env,
        )
    }

    async fn get_issue_provider_for_repository(
        &self,
        selector: &flotilla_protocol::RepoSelector,
    ) -> Result<(Arc<dyn IssueProvider>, flotilla_protocol::IssueSource), String> {
        let key = self.resolve_repository_selector(selector).await?.ok_or_else(|| {
            format!("no Repository matches '{selector}'; adopt a checkout with `flotilla repo add <path>` or declare a Project member")
        })?;
        let namespace = self.provisioning_namespace().await;
        let repository = self.keyed::<Repository>().get_read(&namespace, &key.to_string()).await.map_err(|error| error.to_string())?.object;
        let forge = repository.spec.issue_source_forge().ok_or_else(|| format!("Repository {key} has no forge issue source"))?;
        let source = flotilla_protocol::IssueSource { service: forge.service_url, scope: forge.repository };
        let provider = self.issue_provider_for_source(&source).await?;
        Ok((provider, source))
    }

    /// Cancel an active command, preserving the refusal class for dispatchers.
    pub async fn cancel_typed(&self, command_id: u64) -> Result<(), flotilla_protocol::DispatcherError> {
        let guard = self.active_commands.lock().await;
        match guard.get(&command_id) {
            Some(token) => {
                token.cancel();
                Ok(())
            }
            None => {
                Err(flotilla_protocol::DispatcherError::new(flotilla_protocol::DispatcherErrorClass::Missing, "no matching active command"))
            }
        }
    }

    pub async fn execute_for_caller(&self, command: Command, caller: Option<flotilla_protocol::CommandCaller>) -> Result<u64, String> {
        self.execute_for_caller_typed(command, caller).await.map_err(String::from)
    }

    pub async fn execute_for_caller_typed(
        &self,
        command: Command,
        caller: Option<flotilla_protocol::CommandCaller>,
    ) -> Result<u64, flotilla_protocol::DispatcherError> {
        let operation = command.action.operation();
        // What it changes is asked for by its caller; one with none is part of what runs it.
        let by = caller.as_ref().map_or_else(By::current, |caller| caller.by.clone());
        // Boxed as `Send` here, so its callers' futures do not each prove it through every layer.
        let execution: futures::future::BoxFuture<'_, _> = Box::pin(self.execute_impl(command, caller));
        let execution = asking(by, execution);
        flotilla_store::load_metrics::inherit_or(operation, execution).await
    }

    /// Runs `execute` once per `request_key` from `caller`. A retry with the same key gets its
    /// own command id and finishes with the first execution's outcome, without running it again;
    /// a refused or failed first execution releases the key. Without a key, `execute` just runs.
    pub async fn execute_keyed(
        &self,
        request_key: Option<&str>,
        caller: Option<&flotilla_protocol::CommandCaller>,
        execute: impl std::future::Future<Output = Result<u64, flotilla_protocol::DispatcherError>>,
    ) -> Result<u64, flotilla_protocol::DispatcherError> {
        let Some(request_key) = request_key else { return execute.await };
        let scope = match caller {
            Some(caller) if caller.crew.is_some() => caller.to_string(),
            Some(caller) => caller.who().to_owned(),
            None => String::new(),
        };
        let key = (scope, request_key.to_owned());
        let admission = self
            .request_keys
            .lock()
            .expect("request keys lock")
            .admit(key.clone(), tokio::time::Instant::now(), || self.next_command_id.fetch_add(1, Ordering::Relaxed));
        if let request_keys::Admission::Follow { id, outcome } = admission {
            let identity = self.start_context_free_command(id, format!("retry of request {request_key}"));
            if let Some(outcome) = outcome {
                self.finish_context_free_command(id, identity, *outcome);
            }
            return Ok(id);
        }
        // Capture before executing: the first execution may finish before it answers.
        let completion = self.event_source.capture_completion();
        let id = match execute.await {
            Ok(id) => id,
            Err(error) => {
                self.finish_followers(&key, CommandValue::Error { message: error.to_string() });
                return Err(error);
            }
        };
        let daemon = self.self_weak.clone();
        tokio::spawn(flotilla_schema::reads::inherit(async move {
            let Some(DaemonEvent::CommandFinished { result, .. }) = completion.finished(id).await else { return };
            if let Some(daemon) = daemon.upgrade() {
                daemon.finish_followers(&key, result);
            }
        }));
        Ok(id)
    }

    fn finish_followers(&self, key: &request_keys::RequestKey, outcome: CommandValue) {
        let followers = self.request_keys.lock().expect("request keys lock").settle(key, &outcome, tokio::time::Instant::now());
        for follower in followers {
            self.finish_context_free_command(follower, empty_repo_identity(), outcome.clone());
        }
    }

    async fn executor_provider_data(&self, repo_identity: &RepoIdentity, _repo_root: &Path, registry: &ProviderRegistry) -> ProviderData {
        let mut providers = ProviderData::default();

        if let Ok(vcs) = self.local_vcs_for_checkout(_repo_root).await {
            match vcs.list_checkouts().await {
                Ok(checkouts) => {
                    for (path, mut checkout) in checkouts {
                        checkout.host_name.get_or_insert_with(|| self.host_name.clone());
                        providers
                            .checkouts
                            .insert(QualifiedPath::host(self.environment_manager.local_host_id().clone(), path.into_path_buf()), checkout);
                    }
                }
                Err(error) => warn!(repo = %repo_identity, %error, "failed to read checkouts for command execution"),
            }
        }

        let criteria = RepoCriteria { repo_slug: Some(repo_identity.path.clone()) };
        for (descriptor, agent) in registry.cloud_agents.iter() {
            match agent.list_sessions(&criteria).await {
                Ok(sessions) => providers.sessions.extend(sessions),
                Err(error) => {
                    warn!(repo = %repo_identity, provider = %descriptor.display_name, %error, "failed to read sessions for command execution")
                }
            }
        }

        providers
    }

    /// Returns the admitted record, or the delivered message that suppresses it (ADR 0055). A
    /// Message is admitted only on the Message path.
    async fn apply_intent_document(
        &self,
        namespace: &str,
        document: serde_json::Value,
    ) -> Result<flotilla_read_surface::DynamicResourceObject, ResourceError> {
        if document.get("kind").and_then(serde_json::Value::as_str) == Some("FleetDesignation") {
            // A home of one fleet holds no designation of another, so none federates to its
            // fleet's other hosts (#4980), and none that would shut their front doors (#5372).
            if let Some(refusal) = designation_refusal(&document, self.fleet_name()) {
                return Err(ResourceError::invalid(format!("this FleetDesignation {refusal}")));
            }
            let roster = document.pointer("/spec/roster").and_then(serde_json::Value::as_str);
            if let Some(refusal) = self.fleet_people.charter_refusal(roster) {
                return Err(ResourceError::invalid(format!("this FleetDesignation {refusal}")));
            }
        }
        if document.get("kind").and_then(serde_json::Value::as_str) != Some("Message") {
            flotilla_store::refuse_unknown_resource_fields(&document)?;
            return self.resource_reads.apply(namespace, document).await;
        }
        self.admit_message_document(namespace, &document).await
    }

    /// Admits the Message `document` at this home, its receiver's, on the Message path: the
    /// admitted record, or the delivered message that suppresses it (ADR 0055), annotated with
    /// the home holding it. Its producers in this daemon call this directly once routing names
    /// this home; a command applying a Message reaches it too.
    #[tracing::instrument(name = "message.admit_document", skip_all)]
    pub async fn admit_message_document(
        &self,
        namespace: &str,
        document: &serde_json::Value,
    ) -> Result<flotilla_read_surface::DynamicResourceObject, ResourceError> {
        let version = document.get("apiVersion").and_then(serde_json::Value::as_str).unwrap_or_default();
        flotilla_protocol::versions::agree_api_version(version, MESSAGE_PATHS.group).map_err(ResourceError::decode)?;
        let namespace = document.pointer("/metadata/namespace").and_then(serde_json::Value::as_str).unwrap_or(namespace);
        let meta: InputMeta = serde_json::from_value(document.get("metadata").cloned().unwrap_or_default())
            .map_err(|error| ResourceError::decode(format!("message metadata: {error}")))?;
        let intent = message_intent(document)?;
        let primitives = self.message_primitives();
        let admitted = primitives.admit(&meta.name, &intent).await?;
        // The admitted record (or the one that suppressed it) and the home holding it.
        Ok(flotilla_read_surface::DynamicResourceObject {
            kind: "Message".into(),
            plural: "messages".into(),
            namespace: namespace.to_owned(),
            value: serde_json::json!({
                "apiVersion": flotilla_resources::api_version(MESSAGE_PATHS),
                "kind": "Message",
                "metadata": {
                    "name": admitted.record,
                    "namespace": namespace,
                    "annotations": { flotilla_store::replica::ORIGIN_ROOT_ANNOTATION: admitted.home },
                },
                "spec": intent,
            }),
        })
    }

    /// The crew and convoy operations of this host, which its verbs and its crew commands call.
    pub fn crew_operations(&self) -> CrewOperations {
        CrewOperations {
            crew: Arc::clone(&self.crew),
            subjects: self.convoy_subjects(),
            reads: self.lifecycle_reads(),
            catalog: cascade_catalog(&self.resource_reads),
        }
    }

    /// Runs `work`, a crew operation's or a post-install, on its own: it may reach many convoys or
    /// vessels, ends though nothing waits for it, and the daemon stops only after it. Whoever asked
    /// for this call asked for it.
    pub fn spawn_crew_work<T: Send + 'static>(
        &self,
        work: impl std::future::Future<Output = T> + Send + 'static,
    ) -> tokio::task::JoinHandle<T> {
        self.crew_commands.spawn(flotilla_store::load_metrics::inherit_or(COMMANDS, asking(By::current(), work)))
    }

    /// Accepts the command described: its id answers at once, and what `work` comes to is its
    /// `CommandFinished`.
    fn accept<F>(
        &self,
        id: u64,
        description: String,
        work: impl FnOnce(Arc<Self>) -> F + Send + 'static,
    ) -> Result<u64, flotilla_protocol::DispatcherError>
    where
        F: std::future::Future<Output = Result<CommandValue, String>> + Send + 'static,
    {
        let daemon = self.self_weak.upgrade().ok_or("daemon is shutting down")?;
        self.spawn_crew_work(async move {
            let identity = daemon.start_context_free_command(id, description);
            let ran = Box::pin(work(Arc::clone(&daemon))).await;
            daemon.finish_context_free_command(id, identity, ran.unwrap_or_else(|message| CommandValue::Error { message }));
        });
        Ok(id)
    }

    /// Accepts a post-install, for it takes as long as its slowest vessel, longer than a client
    /// waits for one answer.
    fn accept_post_install(
        &self,
        id: u64,
        description: String,
        (cleat_bin, generation, diagnostics_dir): (PathBuf, String, PathBuf),
    ) -> Result<u64, flotilla_protocol::DispatcherError> {
        self.accept(id, description, move |daemon| async move {
            let report = daemon.post_install_cleat(&cleat_bin, &generation, &diagnostics_dir).await?;
            let failed = report.failed();
            let report = serde_json::to_value(report).map_err(|error| error.to_string())?;
            Ok(CommandValue::FleetPostInstall { failed, report })
        })
    }

    /// Accepts a crew command.
    fn accept_crew_command(
        &self,
        id: u64,
        command: Command,
        caller: Option<flotilla_protocol::CommandCaller>,
    ) -> Result<u64, flotilla_protocol::DispatcherError> {
        self.accept(id, command.description().to_string(), move |daemon| async move {
            daemon.crew_operations().run_command(&command.action, caller.as_ref()).await
        })
    }

    // This executor has many async arms. Box substantial nested futures below
    // so their combined state fits on the default Tokio test-thread stack.
    #[tracing::instrument(name = "execute_impl", skip_all, fields(command = %command.description(), operation = command.action.operation()))]
    async fn execute_impl(
        &self,
        command: Command,
        caller: Option<flotilla_protocol::CommandCaller>,
    ) -> Result<u64, flotilla_protocol::DispatcherError> {
        let command_node_id = command.node_id.clone().unwrap_or_else(|| self.node_id.clone());
        debug!(
            %command_node_id, local_node = %self.node_id,
            desc = %command.description(), "execute_impl"
        );
        if command_node_id != self.node_id {
            return Err(format!("remote command routing not implemented yet for node {command_node_id}").into());
        }

        let id = self.next_command_id.fetch_add(1, Ordering::Relaxed);

        if command.action.is_query() {
            // Query commands should be dispatched through `execute_query`,
            // not through `execute`. Return an error to surface misrouting.
            let empty_identity = empty_repo_identity();
            self.event_sink.emit(DaemonEvent::CommandStarted {
                command_id: id,
                node_id: self.node_id.clone(),
                repo_identity: empty_identity.clone(),
                repo: None,
                description: command.description().to_string(),
            });
            let result = CommandValue::Error { message: "query commands should use execute_query, not execute".into() };
            self.event_sink.emit(DaemonEvent::CommandFinished {
                command_id: id,
                node_id: self.node_id.clone(),
                repo_identity: empty_identity,
                repo: None,
                result,
                ran_at: None,
            });
            return Ok(id);
        }

        if let Some(origin) = Box::pin(self.resource_mutation_origin(&command.action)).await? {
            if origin != self.node_id {
                let empty_identity = self.start_context_free_command(id, command.description().to_string());
                let host =
                    self.host_registry.host_name_for_node(&origin).await.map(|name| name.to_string()).unwrap_or_else(|| origin.to_string());
                let result = CommandValue::Error {
                    message: format!(
                        "resource is a replica on {}; its origin is {host} ({origin}). \
                         Retry when the origin is reachable",
                        self.host_name
                    ),
                };
                self.finish_context_free_command(id, empty_identity, result);
                return Ok(id);
            }
        }

        // The inner box moves each large helper future off this poll frame.
        // Boxing only the helper call still builds that future on the caller stack.
        macro_rules! boxed_action {
            (typed $future:expr) => {
                Box::pin(async { Box::pin($future).await }).await
            };
            ($future:expr) => {
                boxed_action!(typed $future).map_err(flotilla_protocol::DispatcherError::from)
            };
        }

        if let Some(awaited) = Box::pin(self.awaited_branches(&command.action)).await {
            self.run_once_looked_up(id, command, awaited).await;
            return Ok(id);
        }
        let admission = self.admission_actions();
        let projections = self.projections_actions().await;
        let executor = self.executor_actions();
        match &command.action {
            CommandAction::ResourceApply { .. } => return boxed_action!(executor.execute_action_resource_apply(id, &command)),
            CommandAction::RepositoryRemoteRemove { .. } => {
                return boxed_action!(executor.execute_action_repository_remote_remove(id, &command))
            }
            CommandAction::ResourceManifestResolve { .. } => {
                return boxed_action!(executor.execute_action_resource_manifest_resolve(id, &command))
            }
            CommandAction::ConvoyRoll { .. } | CommandAction::ConvoyCreate { .. } => {
                return boxed_action!(typed self.run_admitting_until_it_waits(id, command))
            }
            CommandAction::StandingRolesDeclare { .. } => {
                return boxed_action!(admission.execute_action_standing_roles_declare(id, &command, &self.standing))
            }
            CommandAction::ResourceReconcileNow { .. } => {
                return boxed_action!(executor.execute_action_resource_reconcile_now(id, &command))
            }
            CommandAction::PersonInbox { .. } | CommandAction::PersonAcknowledge { .. } | CommandAction::PersonAnswer { .. } => {
                return boxed_action!(self.execute_action_person(id, &command))
            }
            CommandAction::FleetPostInstall { cleat_bin, generation, diagnostics_dir } => {
                let install = (cleat_bin.clone(), generation.clone(), diagnostics_dir.clone());
                return self.accept_post_install(id, command.description().to_string(), install);
            }
            CommandAction::FleetForgetHome { .. } => return boxed_action!(executor.execute_action_fleet_forget_home(id, &command)),
            CommandAction::ResourceStatusPatch { .. } => return boxed_action!(executor.execute_action_resource_status_patch(id, &command)),
            CommandAction::ResourceDelete { .. } => return boxed_action!(executor.execute_action_resource_delete(id, &command)),
            CommandAction::ResourceWatch { .. } => {
                return boxed_action!(projections.execute_action_resource_watch(id, &command, &command_node_id))
            }
            CommandAction::Refresh { repo: None } => return boxed_action!(executor.execute_action_refresh_all(id, &command)),
            CommandAction::CrewHandoff { .. }
            | CommandAction::CrewStart { .. }
            | CommandAction::ConvoyResume { .. }
            | CommandAction::ConvoyWithdrawPendingBrief { .. }
            | CommandAction::CrewPromise { .. }
            | CommandAction::CrewComplete { .. }
            | CommandAction::CrewFail { .. }
            | CommandAction::CrewStall { .. }
            | CommandAction::ConvoyResolveStall { .. }
            | CommandAction::ConvoyLink { .. }
            | CommandAction::ConvoyUnlink { .. }
            | CommandAction::ConvoyRename { .. }
            | CommandAction::ConvoyAbandon { .. }
            | CommandAction::ConvoyEnd { .. }
            | CommandAction::ConvoyWorkForceComplete { .. }
            | CommandAction::ConvoySettlePromise { .. } => return self.accept_crew_command(id, command, caller),
            CommandAction::ConvoyStart { .. } => {
                return boxed_action!(admission.execute_action_convoy_start(id, &command));
            }
            CommandAction::ConvoyPreview { .. } => return boxed_action!(admission.execute_action_convoy_preview(id, &command)),
            CommandAction::ConvoyRebind { .. } => return boxed_action!(admission.execute_action_convoy_rebind(id, &command)),
            CommandAction::WorkflowTemplateApply { .. } => {
                return boxed_action!(admission.execute_action_workflow_template_apply(id, &command))
            }
            CommandAction::ProjectAdd { .. } => {
                return boxed_action!(admission.execute_action_project_add(id, &command, &self.project_service()))
            }
            CommandAction::ProjectApply { .. } => return boxed_action!(admission.execute_action_project_apply(id, &command)),
            CommandAction::ProjectRegister { .. } => {
                return boxed_action!(admission.execute_action_project_register(id, &command, &self.project_service()))
            }
            CommandAction::ProjectRefresh { .. } => {
                return boxed_action!(admission.execute_action_project_refresh(id, &command, &self.project_service()))
            }
            CommandAction::ProjectRolesRead { .. } => {
                return boxed_action!(admission.execute_action_project_roles_read(id, &command, &self.project_service()))
            }
            CommandAction::ImageCheck { .. } => return boxed_action!(admission.execute_action_image_check(id, &command)),
            CommandAction::ImageBuildRetry { .. } => return boxed_action!(admission.execute_action_image_build_retry(id, &command)),
            CommandAction::HostAcceptAdapters {} => return boxed_action!(self.execute_action_host_accept_adapters(id, &command)),
            CommandAction::EnvironmentShell { .. } => return boxed_action!(self.execute_action_environment_shell(id, &command)),
            CommandAction::TrackRepoPath { .. } => return boxed_action!(executor.execute_action_track_repo_path(id, &command)),
            CommandAction::UntrackRepo { .. } => return boxed_action!(typed executor.execute_action_untrack_repo(id, &command)),
            CommandAction::OpenChangeRequest { .. }
            | CommandAction::CloseChangeRequest { .. }
            | CommandAction::MergeChangeRequest { .. }
            | CommandAction::OpenIssue { .. }
            | CommandAction::LinkIssuesToChangeRequest { .. } => {
                return boxed_action!(executor.execute_action_repository_forge(id, &command))
            }
            CommandAction::Refresh { repo: Some(_) } => return boxed_action!(typed executor.execute_action_refresh_repo(id, &command)),
            _ => {}
        }

        self.executor_actions().execute_provider_action(id, command).await.map_err(Into::into)
    }
}

#[async_trait]
impl flotilla_projections::verbs::ConvoyExplanations for InProcessDaemon {
    async fn explain(&self, namespace: Option<&str>, name: &str) -> Result<ConvoyExplanation, String> {
        self.explain_convoy_internal(namespace, name).await
    }
}

impl InProcessDaemon {
    /// The queries this host answers from its own facts, providers and crew; the read models
    /// answer the rest. `None` when `action` is not one of them.
    async fn host_query(&self, action: &CommandAction) -> Option<Result<CommandValue, String>> {
        fn answer<T>(result: Result<T, String>, value: impl FnOnce(T) -> CommandValue) -> Option<Result<CommandValue, String>> {
            Some(Ok(result.map_or_else(|message| CommandValue::Error { message }, value)))
        }
        match action {
            CommandAction::QueryResolveRepository { repo } => {
                Some(self.resolve_repository_selector(repo).await.map(|key| CommandValue::RepositoryResolved { key }))
            }
            CommandAction::QueryRepoProviders { repo } => {
                answer(self.get_repo_providers_internal(repo).await, |v| CommandValue::RepoProviders(Box::new(v)))
            }
            CommandAction::QueryHostList {} => answer(self.list_hosts_internal().await, |v| CommandValue::HostList(Box::new(v))),
            CommandAction::QueryCliList { kind } => {
                answer(self.list_cli_items_internal(*kind).await, |v| CommandValue::CliList(Box::new(v)))
            }
            CommandAction::QueryHostStatus { target_environment_id } => {
                answer(self.get_host_status_internal(target_environment_id).await, |v| CommandValue::HostStatus(Box::new(v)))
            }
            CommandAction::QueryHostProviders { target_environment_id } => {
                answer(self.get_host_providers_internal(target_environment_id).await, |v| CommandValue::HostProviders(Box::new(v)))
            }
            CommandAction::QueryFleetHealth {} => answer(self.fleet_health_answer().await, |v| CommandValue::FleetHealth(Box::new(v))),
            CommandAction::QueryImageBuild { name } => {
                answer(image_check::image_build_report(self.lifecycle_reads(), name).await, |report| {
                    CommandValue::ImageBuild(Box::new(report))
                })
            }
            CommandAction::QuerySessionHanded { message } => Some(self.session_handed(message)),
            CommandAction::QueryDrydockRoom { provider, ask } => {
                answer(self.drydock_room(provider, ask).await, |room| CommandValue::DrydockRoom { room })
            }
            CommandAction::QueryCrewCapabilities { context } => {
                answer(self.crew.query_capabilities(context).await, |card| CommandValue::CrewCapabilities { card })
            }
            CommandAction::QueryMessageContacts { context, title } => {
                answer(self.crew_operations().contacts(context, title.as_deref()).await, |contacts| contacts)
            }
            CommandAction::QueryCrewList { context } => {
                answer(self.crew.crew_list_internal(context).await, |v| CommandValue::CrewList(Box::new(v)))
            }
            CommandAction::QueryExplainConvoy { namespace, name } => {
                answer(self.explain_convoy_internal(namespace.as_deref(), name).await, |v| CommandValue::ConvoyExplanation(Box::new(v)))
            }
            CommandAction::QueryDecisionDocument { launch } => {
                let read = read_projections::explained_decisions(&*self.admission.decision_documents(), launch).await;
                Some(Ok(CommandValue::Decisions(Box::new(read))))
            }
            CommandAction::QueryIssues { repo, params, page, count } => Some(
                async {
                    let (provider, source) = self.get_issue_provider_for_repository(repo).await?;
                    Ok(CommandValue::IssuePage(provider.query(&source, params, *page, *count).await?))
                }
                .await,
            ),
            CommandAction::QueryIssueFetchByIds { repo, ids } => Some(
                async {
                    let (provider, source) = self.get_issue_provider_for_repository(repo).await?;
                    Ok(CommandValue::IssuesByIds { items: provider.fetch_by_ids(&source, ids).await? })
                }
                .await,
            ),
            CommandAction::QueryIssueOpenInBrowser { repo, id } => Some(
                async {
                    let (provider, source) = self.get_issue_provider_for_repository(repo).await?;
                    provider.open_in_browser(&flotilla_protocol::IssueRef { source, id: id.clone() }).await?;
                    Ok(CommandValue::Ok)
                }
                .await,
            ),
            _ => None,
        }
    }

    pub async fn explain_convoy_internal(&self, requested_namespace: Option<&str>, name: &str) -> Result<ConvoyExplanation, String> {
        let namespace = requested_namespace.map(ToOwned::to_owned).unwrap_or(self.provisioning_namespace().await);
        let (mut explanation, convoy) = self.read_projections().explain_convoy_with_resource(&namespace, name).await?;
        // The command runs at the convoy's home, which alone knows why it has not started (#5633).
        if let Some(waiting) = self.standing.not_started(convoy.name()).filter(|_| convoy.here && !convoy.launch.started()) {
            let next = waiting.next_attempt.map(|at| format!("; tried again at {}", at.to_rfc3339())).unwrap_or_default();
            explanation.message = Some(format!("{}: {}{next}", ConvoyRecord::NOT_STARTED, waiting.reason));
        }
        explanation.made_for =
            self.message_primitives().acts_for(&convoy.launch.made_by)?.map(|person| self.fleet_people.shown_address(person.as_str()));
        explanation.made_by = explanation.made_by.map(|by| self.fleet_people.shown_address(&by));
        let mut failures = self.discovery.observation_credentials.failures();
        if !failures.is_empty() {
            let repositories = self
                .listed::<Repository>()
                .query(
                    &namespace,
                    &flotilla_store::StoreQuery::names(
                        convoy.launch.repositories().iter().map(|repository| repository.repo_ref.to_string()),
                        true,
                    ),
                )
                .await
                .map_err(|error| error.to_string())?;
            let forges = self.namespace_forges(&namespace).await?;
            let mut services = flotilla_discovery::observation_credentials::ObservationCredentials::repository_services(
                repositories.iter().map(|repository| &repository.object.spec),
                &forges,
            )?;
            services.extend(convoy.launch.issues().map(|issue| issue.reference.source.service.trim_end_matches('/').to_string()));
            failures.retain(|failure| services.contains(&failure.service));
            // Of a service's failures, the convoy's are those of the credentials its reads use.
            let mut used = BTreeSet::new();
            for service in failures.iter().map(|failure| failure.service.clone()).collect::<BTreeSet<_>>() {
                let specs = repositories.iter().map(|repository| &repository.object.spec);
                let mut subjects = flotilla_discovery::observation_credentials::ObservationCredentials::repositories_of(specs, &service);
                let issues = convoy.launch.issues().map(|issue| &issue.reference.source);
                subjects.extend(issues.filter(|source| source.service.trim_end_matches('/') == service).map(|source| source.scope.clone()));
                for repository in subjects {
                    let reader = self.github_reader(&service, &repository).await?;
                    used.insert((service.clone(), reader.credential().map(str::to_owned)));
                }
            }
            failures.retain(|failure| used.contains(&(failure.service.clone(), failure.credential.clone())));
            explanation.warnings.extend(failures.into_iter().map(|failure| failure.error));
        }
        match self.message_primitives().delivery_wait(&namespace).await {
            Ok(wait) => explanation.warnings.extend(wait),
            Err(error) => explanation.warnings.push(format!("message delivery readiness is unknown: {error}")),
        }
        Ok(explanation)
    }

    /// Source-specific credential failures are advisory on the Host; admission checks the selected forge directly.
    pub async fn observation_credential_conditions(&self) -> Vec<flotilla_resources::HostCondition> {
        self.discovery.observation_credentials.refresh_known(self.discovery.runner.as_ref()).await;
        self.discovery
            .observation_credentials
            .failures()
            .into_iter()
            .map(|flotilla_discovery::observation_credentials::CredentialFailure { service, credential, error, unchecked }| {
                let (value, reason) = if unchecked {
                    (flotilla_resources::ConditionValue::Unknown, "ObservationCredentialUnchecked")
                } else {
                    (flotilla_resources::ConditionValue::False, "ObservationCredentialUnavailable")
                };
                let subject = credential.map_or_else(|| service.clone(), |credential| format!("{service}/{credential}"));
                flotilla_resources::HostCondition::builder()
                    .condition_type(format!("ForgeObservationCredential/{subject}"))
                    .value(value)
                    .reason(reason)
                    .message(error)
                    .observed_at(self.clock.now())
                    .blocks_readiness(false)
                    .blocks_forge_observation(false)
                    .build()
            })
            .collect()
    }
}

#[async_trait]
impl DaemonHandle for InProcessDaemon {
    fn subscribe(&self) -> broadcast::Receiver<DaemonEvent> {
        self.event_source.subscribe()
    }

    fn query_subscription(&self, subscriber_id: uuid::Uuid) -> QuerySubscription {
        let state = self.aggregator_projection_state.clone();
        QuerySubscription::new(move || state.remove_subscriber(subscriber_id))
    }

    async fn list_repos(&self) -> Result<Vec<RepoInfo>, String> {
        let repos = self.repos.read().await;
        let order = self.repo_order.read().await;
        let mut result = Vec::new();
        for identity in order.iter() {
            if let Some(state) = repos.get(identity) {
                result.push(RepoInfo {
                    identity: state.identity().clone(),
                    repository_key: state.repository_key.clone(),
                    path: Some(state.preferred_path().to_path_buf()),
                    name: repo_name(state.preferred_path()),
                    labels: state.labels().clone(),
                    provider_names: state.provider_names(),
                    provider_health: HashMap::new(),
                    loading: false,
                });
            }
        }
        Ok(result)
    }

    async fn execute(&self, command: Command) -> Result<u64, String> {
        self.execute_for_caller(command, None).await
    }

    async fn execute_query(&self, command: Command, _session_id: uuid::Uuid) -> Result<CommandValue, String> {
        flotilla_store::load_metrics::inherit_or(command.action.operation(), async move {
            if let Some(answer) = self.session_log_query(&command.action).await {
                return Ok(answer);
            }
            if let Some(answer) = self.host_query(&command.action).await {
                return answer;
            }
            self.projections_actions().await.execute_query(command).await
        })
        .await
    }

    async fn cancel(&self, command_id: u64) -> Result<(), String> {
        self.cancel_typed(command_id).await.map_err(|error| error.message)
    }

    async fn replay_since(&self, last_seen: &HashMap<StreamKey, u64>) -> Result<Vec<DaemonEvent>, String> {
        self.refresh_resource_host_summaries().await?;
        Ok(self.host_registry.replay_host_events(last_seen).await)
    }

    async fn subscribe_queries(&self, subscriber_id: uuid::Uuid, queries: &[QueryCursor]) -> Result<Vec<DaemonEvent>, String> {
        let state = self.aggregator_projection_state().await;
        let newly_materialized = state.replace_subscriber(subscriber_id, queries);
        let mut events = Vec::new();
        let mut initial_row_counts = Vec::with_capacity(queries.len());
        for cursor in queries {
            let result_set =
                state.result_set_for(&cursor.query).await.ok_or_else(|| format!("query is not materialized: {}", cursor.query))?;
            initial_row_counts.push((cursor.query.clone(), result_set.rows.len()));
            if newly_materialized.contains(&cursor.query) || cursor.since.is_none_or(|seq| seq != result_set.seq) {
                events.push(DaemonEvent::ResultSet(Box::new(result_set)));
            }
        }
        info!(
            subscriber = %subscriber_id,
            queries = ?queries,
            initial_row_counts = ?initial_row_counts,
            replayed_result_sets = events.len(),
            "query subscription initialized"
        );
        Ok(events)
    }

    async fn recover_queries(&self, queries: &[QueryCursor]) -> Result<Vec<DaemonEvent>, String> {
        let state = self.aggregator_projection_state().await;
        // Recovery reads existing materializations without changing demand.
        // Socket dispatch verifies this connection's interest before calling.
        // If demand disappears concurrently, fail the whole batch rather than
        // publish a partially recovered view. The connector discards this
        // session and its cursors; a new session subscribes to rebuild demand.
        let mut events = Vec::new();
        for cursor in queries {
            let set = state.result_set_for(&cursor.query).await.ok_or_else(|| format!("query is not materialized: {}", cursor.query))?;
            if cursor.since != Some(set.seq) {
                events.push(DaemonEvent::ResultSet(Box::new(set)));
            }
        }
        Ok(events)
    }

    async fn unsubscribe_queries(&self, subscriber_id: uuid::Uuid) {
        self.aggregator_projection_state().await.remove_subscriber(subscriber_id);
    }

    async fn fetch_more(&self, query: &flotilla_protocol::QueryId) -> Result<(), String> {
        self.aggregator_projection_state().await.request_fetch_more(query)
    }

    async fn get_status(&self) -> Result<StatusResponse, String> {
        let repos = self.repos.read().await;
        let repo_order = self.repo_order.read().await;
        let mut summaries = Vec::new();

        for identity in repo_order.iter() {
            let Some(state) = repos.get(identity) else { continue };
            summaries.push(RepoSummary {
                path: state.preferred_path().to_path_buf(),
                slug: state.slug().map(str::to_string),
                provider_health: HashMap::new(),
                unmet_requirements: state
                    .unmet()
                    .iter()
                    .map(|(factory, requirement)| crate::convert::unmet_requirement_to_proto(factory, requirement))
                    .collect(),
            });
        }
        Ok(StatusResponse { repos: summaries })
    }
}

impl InProcessDaemon {
    /// The crew service: crew outcomes, lifecycle teardown, turns and message delivery.
    pub fn crew(&self) -> &CrewService {
        &self.crew
    }

    /// Convoy admission and its host facts.
    pub fn admission(&self) -> &ConvoyAdmission {
        &self.admission
    }

    /// Access the environment collaborator used for discovery and registration.
    pub fn environment_manager(&self) -> &EnvironmentManager {
        &self.environment_manager
    }
}
mod people_tables;
mod person_inbox;
mod session_inbox;

#[async_trait]
impl executor_actions::ExecutorActionPort for InProcessDaemon {
    fn vcs_resolver(&self) -> Result<Arc<dyn flotilla_vcs::vcs::CheckoutVcsResolver>, String> {
        Ok(self.self_weak.upgrade().ok_or("VCS resolver daemon unavailable")? as Arc<dyn flotilla_vcs::vcs::CheckoutVcsResolver>)
    }
    async fn resolve_repo_for_command(&self, command: &Command) -> Result<PathBuf, String> {
        InProcessDaemon::resolve_repo_for_command(self, command).await
    }
    async fn github_runner(&self, repository: &RepositorySpec) -> Result<Arc<dyn CommandRunner>, String> {
        InProcessDaemon::github_runner(self, repository).await
    }
    async fn repository_registry(&self, repository: &ResourceObject<Repository>) -> Result<Arc<ProviderRegistry>, String> {
        Ok(Arc::clone(&InProcessDaemon::repository_providers(self, repository).await?.registry))
    }
    async fn executor_provider_data(&self, repo_identity: &RepoIdentity, _repo_root: &Path, registry: &ProviderRegistry) -> ProviderData {
        InProcessDaemon::executor_provider_data(self, repo_identity, _repo_root, registry).await
    }
    async fn execution_registry(&self, repository: &ResourceObject<Repository>, path: &Path) -> Result<Arc<ProviderRegistry>, String> {
        InProcessDaemon::execution_registry(self, repository, path).await
    }
    async fn add_repo(&self, path: &Path) -> Result<AddRepoOutcome, String> {
        InProcessDaemon::add_repo(self, path).await
    }
    async fn apply_intent_document(
        &self,
        namespace: &str,
        document: serde_json::Value,
    ) -> Result<flotilla_read_surface::DynamicResourceObject, ResourceError> {
        InProcessDaemon::apply_intent_document(self, namespace, document).await
    }
    async fn detect_repo_identity(&self, repo_path: &Path) -> flotilla_protocol::RepoIdentity {
        InProcessDaemon::detect_repo_identity(self, repo_path).await
    }
    async fn local_checkout_for_repository(&self, key: &RepositoryKey) -> Result<Option<PathBuf>, String> {
        InProcessDaemon::local_checkout_for_repository(self, key).await
    }
    async fn reconcile_now(&self, namespace: &str, kind: &str, name: &str) -> Result<String, String> {
        if matches!(kind.to_ascii_lowercase().as_str(), "convoy" | "convoys") {
            return self.wake_convoy(namespace, name).await;
        }
        let reconciler = self.operator_reconciler.read().await.clone();
        match reconciler {
            Some(reconciler) => reconciler.reconcile_now(namespace, kind, name).await,
            None => Err("operator reconciliation is unavailable before runtime startup".to_string()),
        }
    }
    async fn follows_home(&self, home: &NodeId) -> bool {
        InProcessDaemon::follows_home(self, home)
    }
    async fn forget_home(&self, home: &NodeId) -> Result<(), String> {
        InProcessDaemon::forget_home(self, home).await
    }
    async fn redetect_host(&self) {
        let ssh = futures::future::join_all(self.ssh_environments.iter().map(|ssh| async move {
            if let Err(error) = self.look_at_ssh(ssh, true).await {
                warn!(host = %ssh.config_key, %error, "an SSH environment's tools were not detected again");
            }
            ssh.redetected.notify_one();
        }));
        tokio::join!(self.environment_manager.redetect_local(&self.discovery), ssh);
    }
    async fn refresh(&self, repo: &flotilla_protocol::RepoSelector) -> Result<Option<RepositoryIdentityChange>, String> {
        InProcessDaemon::refresh(self, repo).await
    }
    async fn remove_repo(&self, path: &Path) -> Result<(), String> {
        InProcessDaemon::remove_repo(self, path).await
    }
    async fn repository_for_selector(
        &self,
        selector: &flotilla_protocol::RepoSelector,
    ) -> Result<ResourceObject<Repository>, flotilla_protocol::DispatcherError> {
        InProcessDaemon::repository_for_selector(self, selector).await
    }
    fn resolve_observation_root_selector(&self, selector: &flotilla_protocol::RepoSelector) -> Result<PathBuf, String> {
        InProcessDaemon::resolve_observation_root_selector(self, selector)
    }
    async fn tracked_repo_identity_for_path(&self, repo_path: &Path) -> Option<flotilla_protocol::RepoIdentity> {
        InProcessDaemon::tracked_repo_identity_for_path(self, repo_path).await
    }
}

#[async_trait]
impl image_check::ImageCheckSources for InProcessDaemon {
    async fn layer_snapshot(
        &self,
        source: &flotilla_resources::CharterSource,
    ) -> Result<Option<flotilla_charter::charter_store::LayerDirectorySnapshot>, String> {
        ProjectOperations::repository_inspector(self).await?.image_layer_snapshot(source).await
    }

    async fn default_harness_adapters(
        &self,
        namespace: &str,
        project_ref: &str,
        project: &flotilla_resources::ProjectSpec,
    ) -> Result<std::collections::BTreeSet<String>, String> {
        self.admission.default_workflow_harness_adapters(namespace, project_ref, project).await
    }
}

#[async_trait]
impl ProjectOperations for InProcessDaemon {
    fn remember_bootstrap_checkout(&self, inspection: &RepositoryInspection) -> Result<(), String> {
        use flotilla_paths::path_context::ExecutionEnvironmentPath;
        let path = ExecutionEnvironmentPath::new(&inspection.checkout.path);
        self.config.add_observation_root(&path)?;
        self.config.set_checkout_config(&path, inspection.spec.vcs().clone());
        Ok(())
    }

    fn followed_bootstraps(&self) -> Result<Vec<flotilla_config::FollowedBootstrap>, String> {
        self.config.load_followed_bootstraps()
    }

    fn follow_bootstrap(&self, followed: flotilla_config::FollowedBootstrap) -> Result<(), String> {
        self.config.follow_bootstrap(followed)
    }

    fn observation_roots(&self) -> Result<Vec<PathBuf>, String> {
        Ok(self.config.load_observation_roots()?.into_iter().map(|root| root.into_path_buf()).collect())
    }

    async fn repository_inspector(&self) -> Result<Arc<dyn RepositoryInspector>, String> {
        InProcessDaemon::repository_inspector(self).await
    }

    async fn inspect_repository_path(&self, path: &Path, remote: Option<&str>) -> Result<RepositoryInspection, String> {
        InProcessDaemon::inspect_repository_path(self, path, remote).await
    }

    async fn resolve_repository_remote(&self, remote: &str) -> Result<RepositorySpec, String> {
        InProcessDaemon::resolve_repository_remote(self, remote).await
    }

    async fn resolve_forge_identity_in(&self, namespace: &str, spec: RepositorySpec) -> Result<RepositorySpec, String> {
        InProcessDaemon::resolve_forge_identity_in(self, namespace, spec).await
    }

    async fn forge_identity_in(&self, namespace: &str, spec: RepositorySpec) -> Result<RepositorySpec, String> {
        Ok(InProcessDaemon::plan_forge_move(self, namespace, spec).await?.0)
    }

    async fn image_check(
        &self,
        request: &flotilla_protocol::image_check::ImageCheckRequest,
    ) -> Result<flotilla_protocol::image_check::ImageCheckReport, String> {
        let namespace = self.provisioning_namespace.read().expect("provisioning namespace lock poisoned").clone();
        let host = self.environment_manager.local_host_id().as_str().to_string();
        image_check::check_image(
            &ImageCheckReads::of(&self.resource_reads),
            &namespace,
            &host,
            self,
            request,
            self.lifecycle_reads(),
            &self.discovery_runtime().capabilities,
        )
        .await
    }
    async fn image_build_retry(&self, name: &str) -> Result<String, String> {
        let (reads, owned) = (self.lifecycle_reads(), name.to_owned());
        tokio::task::spawn_blocking(carry(move || reads.image_builds()?.retry(&owned)))
            .await
            .map_err(|error| format!("retry {name}: {error}"))?
    }
    async fn declare_standing_roles(
        &self,
        namespace: &str,
        project: &str,
        roles: Vec<DeclaredRole>,
    ) -> Result<RolesTaken, StandingRolesNotDeclared> {
        self.send_read_roles(namespace, project, roles).await
    }
    fn standing_roles_taken(&self, namespace: &str, project: &str, roles: &[DeclaredRole]) -> bool {
        self.took_standing_roles(namespace, project, roles)
    }
    async fn read_roles_elsewhere(&self, namespace: &str, project: &str) -> Result<Vec<RolesReadAt>, String> {
        self.ask_reader_of_roles(namespace, project).await
    }
    async fn home_named(&self, home: &str) -> String {
        InProcessDaemon::home_named(self, home).await
    }

    fn spawn_convoy_start(&self, task: ConvoyStartTask) -> bool {
        let id = task.command_id;
        self.spawn_supervised_start(task, move |daemon, result| daemon.finish_context_free_command(id, empty_repo_identity(), result))
    }
}
const MESSAGE_PATHS: flotilla_resources::ApiPaths = <flotilla_resources::Message as flotilla_resources::Resource>::API_PATHS;

/// Admits a Message as its producers send one: here when this is its receiver's home, and
/// otherwise through the delivery to that home.
struct HomeMessages(Weak<InProcessDaemon>);

#[async_trait]
impl flotilla_crew::leaf_engine::ResourceIntentPublisher for HomeMessages {
    async fn publish(self: Arc<Self>, namespace: &str, document: serde_json::Value) -> Result<ResourceRef, String> {
        Ok(self.publish_admitted(namespace, document).await?.0)
    }

    async fn publish_admitted(
        self: Arc<Self>,
        namespace: &str,
        document: serde_json::Value,
    ) -> Result<(ResourceRef, Option<String>), String> {
        let daemon = self.0.upgrade().ok_or("the daemon is shutting down")?;
        let apply = flotilla_protocol::CommandAction::ResourceApply { namespace: namespace.to_owned(), document };
        let home = daemon.resource_mutation_origin(&apply).await?.filter(|home| home != daemon.node_id());
        let flotilla_protocol::CommandAction::ResourceApply { namespace, document } = apply else { unreachable!("the Message apply") };
        let admitted = match home {
            None => {
                let object = daemon.admit_message_document(&namespace, &document).await.map_err(|error| error.to_string())?;
                let record =
                    object.value.pointer("/metadata/name").and_then(serde_json::Value::as_str).ok_or("the admission named no message")?;
                flotilla_messaging::Admitted { record: record.to_owned(), home: daemon.node_id().to_string() }
            }
            Some(home) => {
                daemon.message_primitives().deliver(home.as_str(), &namespace, document).await.map_err(|undelivered| match undelivered {
                    flotilla_engine_messages::ports::Undelivered::Unreachable(reason)
                    | flotilla_engine_messages::ports::Undelivered::Refused(reason) => reason,
                })?
            }
        };
        Ok((ResourceRef::new(flotilla_resources::api_version(MESSAGE_PATHS), "Message", &namespace, &admitted.record), Some(admitted.home)))
    }

    async fn message_home(self: Arc<Self>, namespace: &str, document: serde_json::Value) -> Result<Option<String>, String> {
        let daemon = self.0.upgrade().ok_or("the daemon is shutting down")?;
        let apply = CommandAction::ResourceApply { namespace: namespace.to_owned(), document };
        Ok(daemon.resource_mutation_origin(&apply).await?.map(|home| home.to_string()))
    }

    async fn start_crew(self: Arc<Self>, home: &str, context: CrewCommandContext) -> Result<(), String> {
        use crate::owner_calls::Called;
        let daemon = self.0.upgrade().ok_or("the daemon is shutting down")?;
        let role = context.role.clone().unwrap_or_default();
        let host = daemon.home_named(home).await;
        let command = Command::builder().action(CommandAction::CrewStart { context }).build();
        let call = flotilla_protocol::call::CommandCall { command, on_behalf_of: CommandCaller::asking() };
        let reason = match daemon.owner_calls()?.call(home, call, &mut |_| {}).await {
            Called::Answered(value, _) => match *value {
                CommandValue::Ok => return Ok(()),
                CommandValue::Error { message } => message,
                value => format!("unexpected answer: {value:?}"),
            },
            Called::Unreachable(reason)
            | Called::Unheard(reason)
            | Called::Incompatible(reason)
            | Called::Refused(reason)
            | Called::Lost(reason) => reason,
        };
        Err(format!("crew `{role}` could not be started on {host}: {reason}"))
    }
}

/// The forge observer's branch probe (#3108): this daemon's lookup of a branch with its
/// repository's change request provider, recorded on the change requests' records.
struct ForgeBranchProbe(Weak<InProcessDaemon>);

#[async_trait]
impl flotilla_observation::change_request_observer::BranchProbe for ForgeBranchProbe {
    async fn probe(&self, repository: &flotilla_address::Address, branch: &str) -> Result<(), String> {
        let daemon = self.0.upgrade().ok_or("branch probe daemon unavailable")?;
        daemon.observe_change_request_branch(repository, branch).await
    }
}

/// Admission's standing-convoy teardown, served by the crew service.
struct CrewTeardown(Arc<CrewService>);

#[async_trait]
impl flotilla_admission::ports::ConvoyTeardown for CrewTeardown {
    async fn abandon(&self, _namespace: &str, name: &str, reason: &str) -> Result<(), String> {
        self.0.abandon(name, reason).await
    }
    async fn withdraw(&self, namespace: &str, name: &str, reason: &str) -> Result<(), String> {
        self.0.withdraw(namespace, name, reason).await
    }
}

#[cfg(test)]
mod admission_composition_tests;

/// Installs `port`'s kinds on the generic read surface, which every reader's ports resolve through.
fn install_engine_port(reads: &flotilla_read_surface::ResourceReads, port: Arc<dyn flotilla_store::ServesKinds>) -> Result<(), String> {
    for kind in port.kind_ports() {
        reads.install_port(&kind).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// The kinds the engine's Message path reads beside its own records.
fn message_kinds(reads: &flotilla_read_surface::ResourceReads) -> flotilla_engine_messages::keyed_reads::MessageKinds {
    flotilla_engine_messages::keyed_reads::MessageKinds {
        projects: reads.keyed(),
        project_declarations: reads.listed(),
        designations: reads.keyed(),
    }
}

/// What judges which home observes a forge source.
fn source_ownership(
    reads: &flotilla_read_surface::ResourceReads,
    home: &NodeId,
    hosts: Arc<dyn flotilla_resources::host_records::ObserverHosts>,
) -> flotilla_observation::forge_observation::SourceOwnership {
    flotilla_observation::forge_observation::SourceOwnership {
        home: home.clone(),
        forges: reads.listed(),
        projects: reads.listed(),
        repositories: reads.keyed(),
        hosts,
        elections: Arc::default(),
    }
}

fn cascade_catalog(reads: &flotilla_read_surface::ResourceReads) -> flotilla_store::CascadeCatalog {
    flotilla_store::CascadeCatalog { projects: reads.listed(), designations: reads.keyed(), crew_defaults: reads.listed() }
}

/// The kinds the leaf engine's views follow.
fn leaf_followed(reads: &flotilla_read_surface::ResourceReads) -> flotilla_crew::leaf_engine::LeafFollowed {
    use flotilla_store::Followed;
    flotilla_crew::leaf_engine::LeafFollowed {
        crew_defaults: Followed::new(reads.listed()),
        designations: Followed::new(reads.listed()),
        projects: Followed::new(reads.listed()),
        change_requests: Followed::new(reads.listed()),
        forges: Followed::new(reads.listed()),
    }
}

fn card_records(reads: &flotilla_read_surface::ResourceReads) -> flotilla_crew::crew_capabilities::CardRecords {
    flotilla_crew::crew_capabilities::CardRecords { fulfilment_kinds: reads.keyed() }
}

/// What standing-convoy reconciliation reads, from the read surface.
pub fn standing_reads(
    reads: &flotilla_read_surface::ResourceReads,
    convoys: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
) -> flotilla_admission::reconcilers::standing::StandingReads {
    flotilla_admission::reconcilers::standing::StandingReads {
        projects: reads.queried(),
        repositories: reads.keyed(),
        workflows: reads.keyed(),
        fulfilment_kinds: reads.keyed(),
        hosts: reads.queried(),
        convoys,
        cascade: flotilla_store::CascadeSources { projects: reads.keyed(), designations: reads.keyed(), crew_defaults: reads.queried() },
        reached: reads.reached(),
    }
}

fn admission_kinds(
    reads: &flotilla_read_surface::ResourceReads,
    crews: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
) -> flotilla_admission::kinds::AdmissionKinds {
    flotilla_admission::kinds::AdmissionKinds {
        projects: reads.listed(),
        repositories: reads.listed(),
        forges: reads.listed(),
        hosts: reads.listed(),
        fulfilment_kinds: reads.listed(),
        workflow_templates: reads.listed(),
        crew_defaults: reads.listed(),
        designations: reads.listed(),
        credential_grants: reads.listed(),
        credentials: reads.listed(),
        image_layers: reads.listed(),
        change_requests: reads.listed(),
        crews,
        dispatch_weights: reads.listed(),
    }
}
