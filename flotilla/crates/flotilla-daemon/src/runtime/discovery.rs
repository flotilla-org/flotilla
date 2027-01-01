//! Local and SSH host discovery and fulfilment observations.

use flotilla_discovery_api::EnvironmentBag;
use flotilla_store::PlacementImageSourceStoreExt;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
    time::Duration,
};

use flotilla_config::ConfigStore;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_credentials::CredentialStore;
use flotilla_discovery::registry::ProviderRegistry;
use flotilla_discovery::DiscoveryRuntime;
use flotilla_environment::environment::EnvironmentInput;
use flotilla_environment::environment::{EnvironmentProvider, LocalImageCache, VesselError};
use flotilla_paths::path_context::DaemonHostPath;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::EnvironmentId;
use flotilla_provider_runtime::execution_context::{AccountVariables, BaseLayer, ExecutionPreparer, ObservationContext, LOCALE_VARIABLES};
use flotilla_provider_runtime::host_environment::HostEnvironment;
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandRunner;
use flotilla_provider_runtime::EnvVars;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    host_direct_environment_name, is_prepared_snapshot, CapabilityFinding, ConditionValue, FreeSpace, FulfilmentFacts, FulfilmentKind,
    FulfilmentRealisation, Host, HostCondition, HostConnection, HostSpec, HostStatusPatch, InputMeta, ModelProbeState, Platform,
    ResourceError, ResourceObject, AGENT_ADAPTERS_CAPABILITY, CREDENTIAL_EXPIRY_CAPABILITY, DOCKER_POLICY_NAME_PREFIX,
    HELD_CREDENTIALS_CAPABILITY, OWNING_DAEMON_CAPABILITY, PLACEMENT_CAPABILITY, PLACEMENT_SNAPSHOT_KIND, SSH_HOST_CAPABILITY,
    TRANSPORT_CAPABILITY,
};
use flotilla_store::{
    kind_ports::{KindKeyed, KindListed},
    Listed,
};
use serde_json::json;
use tokio::sync::{Notify, RwLock};
use tokio_util::task::AbortOnDropHandle;
use tracing::{debug, warn};

use crate::fulfilment_probe::{capability_finding, look, nothing_known, probe_kind, DetectionTarget, Known, UNFINISHED};
use crate::stdlib_image_layers::harness_session_environment;

use super::capability_images::CapabilityImages;
use super::device_probes::lent_findings;
use super::seed::{empty_meta, ensure_default_kinds, ensure_host_direct_environment_exists, kind_belongs_to_host};
use super::ssh_host_vessels::SshHostVessels;
use flotilla_drydock::host::SshAgentReach;
use flotilla_protocol::agent_choice::FEARNOUGHT_GRANTED_BY;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LocalProvisioningProfile {
    pub(super) environment_providers: Vec<flotilla_environment::environment::ProviderAdvertisement>,
    pub(super) host_id: String,
    pub(super) display_name: String,
    pub(super) repo_default_dir: String,
    /// Absent when the host has no terminal pool: it then seeds no host-direct kind.
    pub(super) host_direct_pool: Option<String>,
    pub(super) host_direct_provider: String,
    pub(super) docker_pool: String,
    pub(super) available_pools: Vec<String>,
    pub(super) available_agent_adapters: BTreeSet<String>,
    pub(super) docker_available: bool,
    /// Whether `fearnought` is on this host's PATH, for its host-direct vessels' Fearnought servers.
    pub(super) fearnought: bool,
    /// The vessels this host declares it can hold: an SSH host's from
    /// `hosts.toml` (#3793), the daemon's own host's Docker cap from
    /// `daemon.toml` (#4002).
    pub(super) limits: super::seed::HostLimits,
    /// Whether the host is offered for crews by the kinds seeded for it. The daemon's own host says
    /// so in `daemon.toml`; an SSH host is configured to take them.
    pub(super) takes_crews: bool,
}

#[derive(Clone)]
pub(super) struct SshHostProfile {
    pub(super) provisioning: LocalProvisioningProfile,
    pub(super) environment_id: EnvironmentId,
    pub(super) destination: String,
    pub(super) env_bag: EnvironmentBag,
    pub(super) runner: Arc<dyn CommandRunner>,
    /// The host's declared supplies (#3722).
    pub(super) host_environment: HostEnvironment,
    /// Where the registered families keep account state.
    pub(super) accounts: AccountVariables,
    /// The host is declared dedicated and single-tenant (#4002).
    pub(super) single_tenant: bool,
    pub(super) fulfilment_facts: Arc<RwLock<BTreeMap<String, FulfilmentFacts>>>,
    /// How its vessel agents are reached (#3792), or why they cannot be.
    pub(super) vessel_agent: Result<SshAgentReach, String>,
}

impl SshHostProfile {
    /// The host's one preparer: its probes, its vessel agents and its crews
    /// all take their base layer from here. `generation` names the
    /// directories flotilla installed for a vessel; a host probe has none.
    pub(super) fn preparer(&self, generation: Vec<String>) -> ExecutionPreparer {
        let bag = &self.env_bag;
        ExecutionPreparer::new(self.host_environment.clone(), self.accounts.clone(), bag.find_env_var("HOME"))
            .with_generation(generation)
            .with_locale(|name| bag.find_env_var(name))
            .with_settings(harness_session_environment())
    }
}

pub(super) struct BagEnvVars<'a>(pub(super) &'a EnvironmentBag);

impl EnvVars for BagEnvVars<'_> {
    fn get(&self, key: &str) -> Option<String> {
        self.0.find_env_var(key).map(ToString::to_string)
    }
}

/// Whether the host `bag` describes can run its vessels' roles as feeders of Fearnought.
fn runs_feeders(bag: &EnvironmentBag) -> bool {
    FEARNOUGHT_GRANTED_BY.iter().all(|program| bag.find_binary(program).is_some())
}

pub(super) async fn discover_ssh_host_profile(
    daemon: &Arc<InProcessDaemon>,
    config: &ConfigStore,
    environment_id: EnvironmentId,
    direct: flotilla_discovery::environment_manager::DirectEnvironmentState,
) -> Result<SshHostProfile, String> {
    let host_id = direct.host_id.as_ref().expect("SSH host environment has a host ID").to_string();
    let home = direct.env_bag.find_env_var("HOME").ok_or_else(|| format!("SSH host {host_id} has no HOME"))?;
    let probe_root = ExecutionEnvironmentPath::new(home);
    let remote_state_root =
        direct.env_bag.find_env_var("XDG_STATE_HOME").map(str::to_string).unwrap_or_else(|| format!("{home}/.local/state"));
    let remote_config = ConfigStore::new(config.base_path().clone(), DaemonHostPath::new(format!("{remote_state_root}/flotilla")));
    // A provider already active stays, as on the daemon's own host.
    let mut registry = direct.registry.as_deref().cloned().unwrap_or_default();
    let factories = &daemon.discovery_runtime().factories;
    factories.activate(&mut registry, &direct.env_bag, &remote_config, &probe_root, &direct.runner).await;
    let registry = Arc::new(registry);
    let pool = ["cleat"]
        .into_iter()
        .find(|name| registry.terminal_pools.contains_key(name))
        .ok_or_else(|| format!("SSH host {host_id} has no persistent terminal pool (cleat)"))?
        .to_string();
    let available_pools = registry.terminal_pools.iter().map(|(description, _)| description.implementation.clone()).collect();
    let provisioning = LocalProvisioningProfile {
        host_direct_provider: registry
            .environment_providers
            .select_legacy_input(EnvironmentInput::HostDirect, None)
            .map(|(_, provider)| registry.environment_providers.instance_name(provider).expect("registered provider").to_string())
            .unwrap_or_else(|| "host-direct".into()),
        environment_providers: observe_provider_advertisements(&registry).await,
        host_id,
        display_name: direct.display_name.unwrap_or_else(|| environment_id.to_string()),
        repo_default_dir: format!("{home}/{DEFAULT_REPO_DIR_SUFFIX}"),
        host_direct_pool: Some(pool),
        docker_pool: "cleat".to_string(),
        available_pools,
        available_agent_adapters: registry.agent_adapters.ids().map(ToString::to_string).collect(),
        docker_available: false,
        fearnought: runs_feeders(&direct.env_bag),
        limits: super::seed::HostLimits { max_vessels: direct.max_vessels, units: direct.units.clone() },
        takes_crews: true,
    };
    daemon.environment_manager().set_direct_environment_registry(&environment_id, Arc::clone(&registry))?;
    let destination = direct.ssh_destination.ok_or_else(|| format!("SSH host {} has no destination", provisioning.host_id))?;
    let controller_home = daemon.discovery_runtime().env.get("HOME");
    let vessel_agent = vessel_agent_reach(config, &destination, &direct.env_bag, controller_home.as_deref());
    Ok(SshHostProfile {
        provisioning,
        environment_id,
        destination,
        env_bag: direct.env_bag,
        runner: direct.runner,
        host_environment: direct.host_environment,
        accounts: daemon.discovery_runtime().factories.account_variables(),
        single_tenant: direct.single_tenant,
        fulfilment_facts: Arc::new(RwLock::new(BTreeMap::new())),
        vessel_agent,
    })
}

/// #3792: the explicit SSH recipe for the host's vessel agents, from its
/// `hosts.toml` entry. Drydock's transport reads no ambient SSH configuration,
/// so an entry without one cannot take vessels; the reason says what to set.
pub(super) fn vessel_agent_reach(
    config: &ConfigStore,
    destination: &str,
    bag: &EnvironmentBag,
    controller_home: Option<&str>,
) -> Result<SshAgentReach, String> {
    let hosts = config.load_hosts().map_err(|error| format!("read hosts.toml for {destination}: {error}"))?;
    let (label, host) = hosts
        .hosts
        .iter()
        .find(|(_, host)| host.ssh_host && flotilla_config::ssh_destination(&host.hostname, host.user.as_deref()) == destination)
        .ok_or_else(|| format!("no SSH host entry in hosts.toml reaches {destination}"))?;
    let reach = host.vessel_agent.as_ref().ok_or_else(|| {
        format!(
            "hosts.toml [hosts.{label}.vessel_agent] is not set: name the identity_file and the pinned host_key flotilla reaches its vessel agents with"
        )
    })?;
    let user = host
        .user
        .clone()
        .filter(|user| !user.is_empty())
        .or_else(|| bag.find_env_var("USER").map(str::to_string))
        .ok_or_else(|| format!("hosts.toml [hosts.{label}] needs a user for its vessel agents"))?;
    let identity_file = match (reach.identity_file.strip_prefix("~"), controller_home) {
        (Ok(rest), Some(home)) => Path::new(home).join(rest),
        (Ok(_), None) => return Err(format!("hosts.toml [hosts.{label}.vessel_agent] identity_file needs HOME to expand `~`")),
        (Err(_), _) => reach.identity_file.clone(),
    };
    Ok(SshAgentReach {
        address: reach.address.clone().unwrap_or_else(|| host.hostname.clone()),
        port: reach.port,
        user,
        host_key: reach.host_key.clone(),
        identity_file,
    })
}

pub(super) async fn register_ssh_host_resources(
    hosts: &dyn KindKeyed<Host>,
    kinds: &dyn KindKeyed<FulfilmentKind>,
    reads: Arc<dyn flotilla_projections::ports::LifecycleReads>,
    namespace: &str,
    owner_host_id: &str,
    profile: &SshHostProfile,
) -> Result<(), String> {
    let provisioning = &profile.provisioning;
    if provisioning.host_id == owner_host_id {
        return Err(format!("SSH host {} shares the owning daemon's Host identity", provisioning.host_id));
    }
    let mut spec = HostSpec {
        display_name: provisioning.display_name.clone(),
        connection: HostConnection::SshHost { owning_daemon: owner_host_id.to_string(), destination: profile.destination.clone() },
        max_vessels: provisioning.limits.max_vessels,
        units: provisioning.limits.units.clone(),
        single_tenant: profile.single_tenant,
        ..HostSpec::default()
    };
    match hosts.get(namespace, &provisioning.host_id).await {
        Ok(existing) => {
            spec.expected_concurrent_rust_crews = existing.spec.expected_concurrent_rust_crews;
            if existing.spec != spec {
                hosts
                    .update(namespace, &InputMeta::from(&existing.metadata), &existing.metadata.resource_version, spec)
                    .await
                    .map_err(|error| error.to_string())?;
            }
        }
        Err(ResourceError::NotFound { .. }) => {
            hosts.create(namespace, &empty_meta(&provisioning.host_id), spec).await.map_err(|error| error.to_string())?;
        }
        Err(error) => return Err(error.to_string()),
    }
    ensure_host_direct_environment_exists(reads, provisioning).await?;
    let platform = ssh_host_platform(profile.runner.as_ref()).await;
    ensure_default_kinds(kinds, namespace, provisioning, &platform).await
}

pub(super) async fn ssh_host_platform(runner: &dyn CommandRunner) -> String {
    let uname = tokio::time::timeout(Duration::from_secs(15), runner.run("uname", &["-s"], Path::new("/"), &ChannelLabel::Default)).await;
    match uname {
        Ok(Ok(output)) => match output.trim() {
            "Darwin" => Platform::Macos.to_string(),
            "Linux" => Platform::Linux.to_string(),
            other => other.to_ascii_lowercase(),
        },
        _ => match tokio::time::timeout(Duration::from_secs(15), runner.run("cmd", &["/c", "ver"], Path::new("/"), &ChannelLabel::Default))
            .await
        {
            Ok(Ok(output)) if output.contains("Windows") => Platform::Windows.to_string(),
            _ => "unknown".to_string(),
        },
    }
}

pub(super) async fn apply_ssh_host_observation(
    daemon: &Arc<InProcessDaemon>,
    namespace: &str,
    ssh: &SshHostProfile,
    credential_store: Option<&CredentialStore>,
    vessels: Option<&SshHostVessels>,
) -> Result<(), String> {
    let profile = &ssh.provisioning;
    let reads = daemon.resource_reads();
    let hosts = reads.keyed::<Host>();
    let probe = ssh.runner.run("mkdir", &["-p", &profile.repo_default_dir], Path::new("/"), &ChannelLabel::Default).await;
    let probe_succeeded = probe.is_ok();
    let free_bytes = if probe_succeeded {
        let output = ssh.runner.run("df", &["-Pk", &profile.repo_default_dir], Path::new("/"), &ChannelLabel::Default).await;
        output
            .ok()
            .and_then(|output| output.lines().last()?.split_whitespace().nth(3)?.parse::<u64>().ok())
            .and_then(|kib| kib.checked_mul(1024))
    } else {
        None
    };
    let ready = probe_succeeded && free_bytes.is_some();
    // Declared credentials are resolved by the owning daemon and delivered
    // through this SSH runner. Ambient login instead belongs to the remote
    // GUI user and must be observed on that host.
    let held_credentials = match credential_store {
        Some(store) => store.held_credentials().await?,
        None => BTreeSet::new(),
    };
    let mut credential_expiry = BTreeMap::new();
    if let Some(expiry) = CredentialStore::remote_ambient_claude_expiry(&ssh.env_bag, ssh.runner.as_ref()).await {
        credential_expiry.insert(flotilla_resources::AMBIENT_CLAUDE_CREDENTIAL_SCOPE.to_string(), expiry);
    }
    let mut conditions = probe
        .err()
        .map(|error| {
            vec![HostCondition::builder()
                .condition_type("Transport/SSH")
                .value(ConditionValue::False)
                .reason("Unreachable")
                .message(error)
                .observed_at(flotilla_resources::clock::now())
                // SSH host and capacity faults do not affect the owning daemon forge reader.
                .blocks_forge_observation(false)
                .build()]
        })
        .unwrap_or_default();
    if probe_succeeded && free_bytes.is_none() {
        conditions.push(
            HostCondition::builder()
                .condition_type("Capacity/FreeSpace")
                .value(ConditionValue::False)
                .reason("MeasurementUnavailable")
                .message(format!("could not measure free space at {} over SSH", profile.repo_default_dir))
                .observed_at(flotilla_resources::clock::now())
                // SSH host and capacity faults do not affect the owning daemon forge reader.
                .blocks_forge_observation(false)
                .build(),
        );
    }
    if probe_succeeded {
        let platform = ssh_host_platform(ssh.runner.as_ref()).await;
        ensure_default_kinds(&*reads.keyed::<FulfilmentKind>(), namespace, profile, &platform).await?;
    }
    let mut ready = ready;
    if probe_succeeded {
        let (vessel_conditions, takes_vessels) = ssh_host_vessel_conditions(vessels, ssh).await;
        ready &= takes_vessels;
        conditions.extend(vessel_conditions);
    }
    // The probe's facts, which the patch keeps where the Host holds facts already: the probe writes
    // them itself.
    let probed_facts = match probe_succeeded {
        true => Some(ssh.fulfilment_facts.read().await.clone()),
        false => None,
    };
    let providers = match daemon.environment_registry_for_environment(&ssh.environment_id) {
        Some(registry) => observe_provider_advertisements(&registry).await,
        None => profile
            .environment_providers
            .iter()
            .cloned()
            .map(|mut provider| {
                provider.readiness =
                    flotilla_protocol::provider::ProviderReadiness::Unknown { reason: "controlling host registry unavailable".into() };
                provider
            })
            .collect(),
    };
    let patch = HostStatusPatch::SshHost {
        capabilities: BTreeMap::from([
            (flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY.to_string(), json!(providers)),
            (AGENT_ADAPTERS_CAPABILITY.to_string(), json!(profile.available_agent_adapters)),
            (HELD_CREDENTIALS_CAPABILITY.to_string(), json!(held_credentials)),
            (CREDENTIAL_EXPIRY_CAPABILITY.to_string(), json!(credential_expiry)),
            (SSH_HOST_CAPABILITY.to_string(), json!(true)),
            (TRANSPORT_CAPABILITY.to_string(), json!("ssh")),
            (PLACEMENT_CAPABILITY.to_string(), json!("host_direct_only")),
            (OWNING_DAEMON_CAPABILITY.to_string(), json!(daemon.local_host_id().map(|id| id.to_string()))),
        ]),
        probed_facts,
        // This timestamp is the owning daemon's last successful SSH probe,
        // never a heartbeat emitted by a daemon on the target host.
        heartbeat_at: probe_succeeded.then(flotilla_resources::clock::now),
        ready,
        free_space: FreeSpace { free_bytes, floor_bytes: Some(daemon.admission().admission_free_space_floor_bytes()?) },
        conditions,
    };
    // Patched against the Host as its port holds it, so the probe's facts written meanwhile stand.
    flotilla_store::observe_status(&*hosts, namespace, &profile.host_id, &patch).await.map_err(|error| error.to_string())
}

/// #3792: a host this controller cannot run vessel agents on is refused at
/// placement, since its crews could neither run nor reach the daemon: no
/// agent reach, no runtime directory, or no tools for its platform. A
/// platform probe that never succeeded (an SSH blip) is diagnostic only.
pub(super) async fn ssh_host_vessel_conditions(vessels: Option<&SshHostVessels>, ssh: &SshHostProfile) -> (Vec<HostCondition>, bool) {
    // Without a crew socket server a launch is refused with that reason, as
    // for contained vessels; the host's own observation is unaffected.
    let Some(vessels) = vessels else { return (Vec::new(), true) };
    let refusals = vessels.host_refusals(ssh).await;
    let takes_vessels = !refusals.iter().any(|refusal| refusal.blocks_readiness);
    let conditions = refusals
        .into_iter()
        .map(|refusal| {
            HostCondition::builder()
                .condition_type(refusal.condition)
                .value(ConditionValue::False)
                .reason(refusal.reason)
                .message(refusal.message)
                .observed_at(flotilla_resources::clock::now())
                .blocks_readiness(refusal.blocks_readiness)
                .blocks_forge_observation(false)
                .build()
        })
        .collect();
    (conditions, takes_vessels)
}

impl LocalProvisioningProfile {
    pub(super) fn host_direct_environment_name(&self) -> String {
        host_direct_environment_name(&self.host_id)
    }

    pub(super) fn host_direct_policy_name(&self) -> String {
        host_direct_environment_name(&self.host_id)
    }

    pub(super) fn docker_policy_name(&self) -> String {
        format!("{DOCKER_POLICY_NAME_PREFIX}{}", self.host_id)
    }
}

/// This host's providers, with the conditions saying which of the drydock instances `daemon.toml`
/// names could not be registered.
pub(super) async fn probe_local_provider_registry(
    daemon: &Arc<InProcessDaemon>,
    config: &ConfigStore,
    drydock: Option<super::DrydockSettings<'_>>,
) -> Result<(Arc<ProviderRegistry>, Vec<HostCondition>), String> {
    let local_bag = daemon.local_environment_bag().ok_or_else(|| "local environment bag unavailable".to_string())?;
    let runner = daemon.local_command_runner().ok_or_else(|| "local command runner unavailable".to_string())?;
    let probe_root = provider_probe_root(daemon).await;
    let mut registry = daemon.discovery_runtime().factories.probe_all(&local_bag, config, &probe_root, runner).await;
    let conditions = super::compose_drydock(drydock, &mut registry).await;
    Ok((Arc::new(registry), conditions))
}

/// Where this host's providers are probed from.
pub(super) async fn provider_probe_root(daemon: &InProcessDaemon) -> ExecutionEnvironmentPath {
    let tracked = daemon.tracked_repo_paths().await.into_iter().next();
    tracked.map(ExecutionEnvironmentPath::new).unwrap_or_else(|| ExecutionEnvironmentPath::new("/"))
}

// Per-vessel providers that bring their own runtime do not need a host pool.
pub(super) fn crew_pool_available(host_has_pool: bool, per_vessel: bool, receives_host_tools: bool) -> bool {
    host_has_pool || (per_vessel && !receives_host_tools)
}

pub(super) async fn build_local_profile(
    daemon: &Arc<InProcessDaemon>,
    local_registry: &ProviderRegistry,
) -> Result<LocalProvisioningProfile, String> {
    let host_id = daemon.local_host_id().ok_or_else(|| "local host id unavailable".to_string())?.to_string();
    let repo_default_dir = daemon
        .local_environment_bag()
        .and_then(|bag| bag.find_env_var("HOME").map(|home| format!("{home}/{DEFAULT_REPO_DIR_SUFFIX}")))
        .or_else(|| daemon.discovery_runtime().env.get("HOME").map(|home| format!("{home}/{DEFAULT_REPO_DIR_SUFFIX}")))
        .unwrap_or_else(|| "/tmp/flotilla-repos".to_string());

    let mut available_pools: Vec<_> = local_registry.terminal_pools.iter().map(|(desc, _)| desc.implementation.clone()).collect();
    available_pools.sort();
    available_pools.dedup();

    let host_direct_pool = local_registry.terminal_pools.preferred_name().map(str::to_string);
    let docker_pool = "cleat".to_string();
    // General provisioning availability follows per_vessel capability data:
    // dummy brings its own crew runtime, while other instances need host cleat.
    // This retains the legacy seed-policy availability flag. Admission uses
    // individual advertisements. Stored-Docker recovery in environments.rs/state.rs is deliberately
    // narrower because it reads docker_container_id. Remove that legacy-input
    // bridge and its recovery filters together at the generated-table move (#3108).
    let docker_available = local_registry.environment_providers.iter().any(|(_, provider)| {
        let per_vessel = provider.capabilities().is_some_and(|capabilities| capabilities.per_vessel);
        per_vessel
            && crew_pool_available(local_registry.terminal_pools.contains_key(&docker_pool), per_vessel, provider.receives_host_tools())
    });
    let available_agent_adapters = local_registry.agent_adapters.ids().map(ToString::to_string).collect();

    Ok(LocalProvisioningProfile {
        host_direct_provider: local_registry
            .environment_providers
            .select_legacy_input(EnvironmentInput::HostDirect, None)
            .map(|(_, provider)| local_registry.environment_providers.instance_name(provider).expect("registered provider").to_string())
            .unwrap_or_else(|| "host-direct".into()),
        environment_providers: observe_provider_advertisements(local_registry).await,
        host_id,
        display_name: daemon.host_name().to_string(),
        repo_default_dir,
        host_direct_pool,
        docker_pool,
        available_pools,
        available_agent_adapters,
        docker_available,
        fearnought: daemon.local_environment_bag().is_some_and(|bag| runs_feeders(&bag)),
        // The composition root sets the daemon's own cap, and whether it takes crews, from
        // `daemon.toml`.
        limits: Default::default(),
        takes_crews: true,
    })
}

/// Re-observe prerequisites on the controlling host, including credential loss.
pub(super) async fn observe_provider_advertisements(
    registry: &ProviderRegistry,
) -> Vec<flotilla_protocol::provider::ProviderAdvertisement> {
    registry
        .environment_providers
        .advertisements()
        .await
        .into_iter()
        .map(|mut provider| {
            if provider.readiness == flotilla_protocol::provider::ProviderReadiness::Ready
                && provider.capabilities.receives_host_tools
                && !registry.terminal_pools.contains_key("cleat")
            {
                provider.readiness =
                    flotilla_protocol::provider::ProviderReadiness::MissingTool { reason: "cleat required for host tool injection".into() };
            }
            provider
        })
        .collect()
}

static NO_FINDINGS: BTreeMap<String, CapabilityFinding> = BTreeMap::new();
static NO_PINNED_HARNESSES: BTreeMap<String, String> = BTreeMap::new();

pub(super) struct FulfilmentProbeContext<'a> {
    pub(super) providers: &'a ProviderRegistry,
    /// The host's local image store; `None` for a host without Docker.
    pub(super) images: Option<&'a Arc<dyn LocalImageCache>>,
    /// Where a kind that composes its image has a capability looked for; `None` where none does.
    pub(super) capability_images: Option<&'a CapabilityImages>,
    pub(super) runner: &'a dyn CommandRunner,
    pub(super) env: &'a dyn EnvVars,
    pub(super) scratch: &'a Path,
    /// The host's prepared base layer and isolation.
    pub(super) observation: &'a ObservationContext,
    pub(super) harnesses: &'a [flotilla_agent::adapter::Harness],
    /// Adapter → version of the pinned harnesses the host's crews are given (#4093);
    /// empty for a host whose crews run what it has installed.
    pub(super) pinned_harnesses: &'a BTreeMap<String, String>,
    /// The capabilities to look for in each kind's crew environment.
    pub(super) capabilities: &'a flotilla_resources::capabilities::CapabilityDeclarations,
    /// What the probe read of the store at its last pass.
    pub(super) listings: &'a mut ProbeListings,
}

/// The Hosts and kinds a fulfilment probe reads, kept between its passes and
/// read again only once their records move.
#[derive(Default)]
pub(super) struct ProbeListings {
    hosts: Listed<Host>,
    kinds: Listed<FulfilmentKind>,
    /// The passes made.
    passes: usize,
    /// What the last pass leaves to wait for.
    pub(super) probed: Probed,
    store: SilentStore,
}

impl ProbeListings {
    /// Those of a probe whose next pass `wake` begins.
    pub(super) fn waking(wake: Arc<Notify>) -> Self {
        Self { store: SilentStore { wake, waiting: None }, ..Self::default() }
    }

    /// Has the next pass made as soon as `images` answers, where it gives no answer now.
    pub(super) fn wake_when_answered(&mut self, images: &Arc<dyn LocalImageCache>) {
        self.store.follow(images);
    }
}

/// The wait for a host's image store that does not answer: a busy engine tells nobody when it is
/// back, but it then answers what it was asked meanwhile.
#[derive(Default)]
struct SilentStore {
    wake: Arc<Notify>,
    waiting: Option<AbortOnDropHandle<()>>,
}

impl SilentStore {
    /// A store that answers this at once was not what the pass waited for, so it wakes nobody: the
    /// pass's own retry is paced.
    const AT_ONCE: Duration = Duration::from_secs(2);

    fn follow(&mut self, images: &Arc<dyn LocalImageCache>) {
        if self.waiting.as_ref().is_some_and(|waiting| !waiting.is_finished()) {
            return;
        }
        let (images, wake) = (Arc::clone(images), Arc::clone(&self.wake));
        let waiting = async move {
            if let Ok(Ok(_)) = tokio::time::timeout(Self::AT_ONCE, images.inventory()).await {
                return;
            }
            // One asked is asked again in case the engine lost the question as it restarted.
            while !matches!(tokio::time::timeout(Duration::from_secs(60), images.inventory()).await, Ok(Ok(_))) {
                tokio::time::sleep(Self::AT_ONCE).await;
            }
            wake.notify_one();
        };
        self.waiting = Some(AbortOnDropHandle::new(tokio::spawn(flotilla_schema::reads::inherit(waiting))));
    }
}

/// What a fulfilment probe's pass leaves to wait for beside the changes it is told of.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Probed {
    /// Something gave no answer, or was not written.
    pub(super) unsettled: bool,
    /// A look at a kind gave no answer, which a start may wait for: it is made again soon, however
    /// often it gave none.
    pub(super) unanswered: bool,
    /// When the first of what it saw on the host, which tells of no change, stands no longer.
    pub(super) stands_until: Option<chrono::DateTime<chrono::Utc>>,
}

impl Probed {
    /// Counts what was seen `at` a time.
    fn seen(&mut self, at: chrono::DateTime<chrono::Utc>) {
        let until = at + chrono::Duration::from_std(STANDS_FOR).expect("minutes");
        self.stands_until = Some(self.stands_until.map_or(until, |earliest| earliest.min(until)));
    }
}

/// How long what is seen of a host's own tools, or of a device, stands: they are installed, logged
/// in and driven by programs that tell flotilla nothing.
const STANDS_FOR: Duration = Duration::from_secs(300);

/// The daemon's own host declares its environment through the daemon
/// process: its probes take that `PATH` and locale as their base layer.
/// The context is made again only when those variables change; the account
/// variables come from the daemon's factories, fixed for its life.
#[derive(Default)]
pub(super) struct LocalObservation {
    made: Option<(DeclaredVariables, Arc<ObservationContext>)>,
}

/// The variables the daemon's own host declares, by name.
type DeclaredVariables = Vec<(&'static str, String)>;

impl LocalObservation {
    pub(super) fn current(&mut self, discovery: &DiscoveryRuntime) -> Result<Arc<ObservationContext>, String> {
        let declared: DeclaredVariables = std::iter::once("PATH")
            .chain(LOCALE_VARIABLES.iter().copied())
            .filter_map(|name| discovery.env.get(name).map(|value| (name, value)))
            .collect();
        if let Some((made_from, context)) = &self.made {
            if *made_from == declared {
                return Ok(Arc::clone(context));
            }
        }
        let accounts = discovery.factories.account_variables();
        let base = BaseLayer::declared(declared.iter().map(|(name, value)| (name.to_string(), value.clone())), &accounts)?;
        let context = Arc::new(ObservationContext::new(base, &accounts));
        self.made = Some((declared, Arc::clone(&context)));
        Ok(context)
    }
}

/// What a fulfilment probe reads, and the kinds whose observed grants it writes.
pub(super) struct FulfilmentReads {
    hosts: Arc<dyn KindListed<Host>>,
    kinds: Arc<dyn KindListed<FulfilmentKind>>,
}

impl FulfilmentReads {
    pub(super) fn of(reads: &ResourceReads) -> Self {
        Self { hosts: reads.listed(), kinds: reads.listed() }
    }
}

/// The provider instance `realisation` places through, where it is a drydock kind's and its drydockd
/// serves that instance here.
fn drydock_provider<'a>(providers: &'a ProviderRegistry, realisation: &FulfilmentRealisation) -> Option<&'a Arc<dyn EnvironmentProvider>> {
    let FulfilmentRealisation::Drydock { drydock, provider: instance, .. } = realisation else { return None };
    let (_, provider) = providers.environment_providers.select(instance)?;
    (provider.drydock().as_ref() == Some(drydock)).then_some(provider)
}

/// Whether what was observed `at` a time stands for this pass too.
pub(super) fn recent(at: chrono::DateTime<chrono::Utc>) -> bool {
    let age = flotilla_resources::clock::now().signed_duration_since(at);
    age.to_std().is_ok_and(|age| age < STANDS_FOR)
}

/// What is found of each capability on `host` for a kind that composes its image, each in the
/// image a crew needing it would run.
async fn composed_findings(
    probe: &FulfilmentProbeContext<'_>,
    provider: &dyn EnvironmentProvider,
    images: &CapabilityImages,
    host: &str,
) -> BTreeMap<String, CapabilityFinding> {
    let looked = probe.capabilities.probed().map(|sought| async move {
        let finding = async {
            look(&sought, probe.runner, probe.scratch).await?;
            let image = images.image(host, sought.image_gives.then(|| sought.name.to_owned())).await?;
            let target = DetectionTarget {
                image: Some(&image),
                provider,
                images: probe.images.map(Arc::as_ref),
                context: probe.observation,
                harnesses: probe.harnesses,
                pinned_harnesses: &NO_PINNED_HARNESSES,
                capabilities: probe.capabilities,
                unanswered: &Default::default(),
            };
            Ok(capability_finding(&target, &sought, probe.scratch).await)
        };
        (sought.name.to_owned(), finding.await.unwrap_or_else(|unmet: CapabilityFinding| unmet))
    });
    probe.capabilities.with_units(futures::future::join_all(looked).await.into_iter().collect())
}

pub(super) async fn observe_fulfilment_facts(
    reads: &FulfilmentReads,
    namespace: &str,
    host_ref: &str,
    available_pools: &[String],
    previous: &BTreeMap<String, FulfilmentFacts>,
    probe: FulfilmentProbeContext<'_>,
    model_probes: &mut ModelProbeState,
) -> Result<BTreeMap<String, FulfilmentFacts>, String> {
    *model_probes = ModelProbeState::default();
    let listings = &mut *probe.listings;
    // Until this pass has an answer it has none.
    listings.probed = Probed { unsettled: true, ..Probed::default() };
    let mut leaves = Probed::default();
    let hosts = listings.hosts.read(&*reads.hosts, namespace).await.map_err(|error| error.to_string())?;
    let all_kinds = listings.kinds.read(&*reads.kinds, namespace).await.map_err(|error| error.to_string())?;
    let mut kinds = Vec::new();
    for kind in all_kinds.iter() {
        if kind.metadata.deletion_timestamp.is_some() || is_prepared_snapshot(&kind.metadata.labels, PLACEMENT_SNAPSHOT_KIND) {
            continue;
        }
        let here = match &kind.spec.realisation {
            // It names no host: it is realised by the host whose provider its drydockd serves.
            FulfilmentRealisation::Drydock { .. } => drydock_provider(probe.providers, &kind.spec.realisation).is_some(),
            _ => kind_belongs_to_host(&hosts, kind, host_ref, "fact observation"),
        };
        if here {
            kinds.push(kind);
        }
    }
    // The kinds listed above are this store's own records, never replicas, so
    // writing their observed grants stays with the daemon that authors them.
    let mut facts = BTreeMap::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    // Rotate the starting kind each pass: a persistently slow kind must not always take
    // the first slice of the host-wide deadline.
    if !kinds.is_empty() {
        let offset = listings.passes % kinds.len();
        kinds.rotate_left(offset);
    }
    listings.passes += 1;
    for kind in kinds {
        let provider_of = |input| probe.providers.environment_providers.for_legacy_input(input).map(|(_, provider)| provider);
        let provider = match kind.spec.realisation {
            FulfilmentRealisation::HostDirect => provider_of(EnvironmentInput::HostDirect),
            FulfilmentRealisation::DockerPerVessel { .. } => provider_of(EnvironmentInput::Docker),
            FulfilmentRealisation::Drydock { .. } => drydock_provider(probe.providers, &kind.spec.realisation),
            FulfilmentRealisation::RetiredCloudSandbox => continue,
        };
        let pool_available = crew_pool_available(
            available_pools.contains(&kind.spec.pool),
            provider.and_then(|provider| provider.capabilities()).is_some_and(|capabilities| capabilities.per_vessel),
            provider.is_none_or(|provider| provider.receives_host_tools()),
        );
        let image = match &kind.spec.realisation {
            FulfilmentRealisation::DockerPerVessel { image: Some(image) } => match image.resolve() {
                Ok(image) => Some(image),
                Err(error) => {
                    warn!(kind = %kind.metadata.name, %error, "cannot probe unresolved fulfilment image");
                    continue;
                }
            },
            // A composed kind has no image until admission resolves each
            // vessel's layers; resolution, not a probe, covers its image needs
            // (ADR 0062). A drydock's vessel is probed in the vessel itself, before its crew
            // launches. Publish their capacity facts, and what the kind's host was found to have.
            FulfilmentRealisation::DockerPerVessel { image: None } | FulfilmentRealisation::Drydock { .. } => {
                let composed = matches!(kind.spec.realisation, FulfilmentRealisation::DockerPerVessel { .. });
                let prior = previous
                    .get(&kind.metadata.name)
                    .filter(|prior| recent(prior.observed_at) && !prior.capabilities.values().any(CapabilityFinding::is_awaited));
                let known = Known(previous.get(&kind.metadata.name));
                let mut unanswered = false;
                let (observed_at, capabilities) = match (prior, provider, probe.capability_images) {
                    (Some(prior), ..) if composed => (prior.observed_at, prior.capabilities.clone()),
                    (_, Some(provider), Some(images)) if composed => {
                        let mut found = composed_findings(&probe, provider.as_ref(), images, host_ref).await;
                        for (capability, finding) in &mut found {
                            if finding.reason == CapabilityFinding::UNANSWERED {
                                // What was found before stands; the look is made again all the same.
                                unanswered = true;
                                *finding = known.finding(capability).unwrap_or_else(|| finding.clone());
                            }
                        }
                        (if unanswered { UNFINISHED } else { flotilla_resources::clock::now() }, found)
                    }
                    (_, Some(provider), Some(images)) => {
                        // What this host last published, which a restart of its daemon keeps.
                        let host = hosts.iter().find(|host| host.metadata.name == host_ref).and_then(|host| host.status.as_ref());
                        let stood = host.and_then(|status| status.fulfilment_facts.get(&kind.metadata.name));
                        let stood = stood.map(|facts| &facts.capabilities).unwrap_or(&NO_FINDINGS);
                        let (name, realisation) = (&kind.metadata.name, &kind.spec.realisation);
                        let found = lent_findings(name, realisation, provider, images, probe.capabilities, host_ref, stood).await;
                        (flotilla_resources::clock::now(), found)
                    }
                    _ => (flotilla_resources::clock::now(), BTreeMap::new()),
                };
                unanswered |= capabilities.values().any(|finding| finding.reason == CapabilityFinding::UNANSWERED);
                leaves.unanswered |= unanswered;
                if !capabilities.is_empty() && !unanswered {
                    leaves.seen(observed_at);
                }
                facts.insert(
                    kind.metadata.name.clone(),
                    FulfilmentFacts { observed_at, crew_pool_missing: Some(!pool_available), capabilities, ..Default::default() },
                );
                continue;
            }
            FulfilmentRealisation::HostDirect => None,
            FulfilmentRealisation::RetiredCloudSandbox => continue,
        };
        // What a kind publishes when nothing could be observed of it. Unknown is not an observation,
        // so the kind's grants stay as they are.
        // A host-direct crew runs the pin; an image's crews run what it carries.
        let pinned_harnesses =
            if kind.spec.realisation == FulfilmentRealisation::HostDirect { probe.pinned_harnesses } else { &NO_PINNED_HARNESSES };
        let unknown_facts = |observed_at, error: VesselError| {
            let sought = probe.harnesses.iter().filter(|harness| !pinned_harnesses.contains_key(harness.adapter));
            FulfilmentFacts {
                image: image.clone().map(Into::into),
                observed_at,
                crew_pool_missing: Some(!pool_available),
                capabilities: nothing_known(&kind.spec, sought, probe.capabilities, &error),
                ..Default::default()
            }
        };
        let Some(provider) = provider else {
            debug!(kind = %kind.metadata.name, "cannot observe fulfilment facts without an unambiguous environment provider");
            // Absence or ambiguity cannot attest a runtime endpoint. Replace
            // stale affirmative evidence with a fresh unknown observation.
            // Unknown is not an observation, so the kind's grants stay as
            // they are.
            let error = VesselError::Refused("its host has no one environment provider to look with".into());
            facts.insert(kind.metadata.name.clone(), unknown_facts(flotilla_resources::clock::now(), error));
            continue;
        };
        let name = kind.metadata.name.clone();
        let current = previous
            .get(&name)
            .filter(|prior| prior.image.as_ref().map(|image| &image.image_ref) == image.as_ref() && recent(prior.observed_at))
            .cloned();
        let known = Known::of(previous.get(&name), image.as_deref());
        let silences = std::sync::Mutex::default();
        let observed = match current {
            Some(current) => Some(current),
            None => match tokio::time::timeout_at(
                deadline.min(tokio::time::Instant::now() + Duration::from_secs(45)),
                probe_kind(
                    &kind.spec,
                    DetectionTarget {
                        image: image.as_deref(),
                        provider: provider.as_ref(),
                        images: probe.images.map(Arc::as_ref),
                        context: probe.observation,
                        harnesses: probe.harnesses,
                        pinned_harnesses,
                        capabilities: probe.capabilities,
                        unanswered: &silences,
                    },
                    known,
                    pool_available,
                    probe.runner,
                    probe.env,
                    probe.scratch,
                    model_probes,
                ),
            )
            .await
            {
                Ok(Ok(observed)) => Some(observed),
                Ok(Err(error)) => {
                    warn!(kind = %name, %error, "fulfilment fact probe failed");
                    None
                }
                Err(_) => {
                    warn!(kind = %name, "fulfilment fact probe exceeded pass deadline");
                    None
                }
            },
        };
        let silences = silences.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
        let observed = observed.map(|mut observed| {
            if !silences.is_empty() || observed.capabilities.values().any(|finding| finding.reason == CapabilityFinding::UNANSWERED) {
                debug!(kind = %name, ?silences, "looks at a fulfilment kind gave no answer and will be made again");
                observed.observed_at = UNFINISHED;
            }
            observed
        });
        match &observed {
            Some(observed) if observed.observed_at != UNFINISHED => leaves.seen(observed.observed_at),
            _ => leaves.unanswered = true,
        }
        if let Some(mut observed) = observed.or_else(|| known.0.cloned()) {
            for harness in observed.harnesses.values_mut() {
                harness.models.clear();
            }
            leaves.unsettled |= !observe_grants(&*reads.kinds, namespace, kind, &observed).await;
            facts.insert(name, observed);
        } else {
            // A probe that failed with nothing earlier still answers, so a request waiting for this
            // kind's first facts (#4899) ends its wait on the pass, not on a timer; the answer is
            // dated at the epoch so the next pass's reuse check probes again rather than
            // keeping it as a fresh observation.
            facts.insert(name, unknown_facts(UNFINISHED, VesselError::Unanswered("its host has not finished looking".into())));
        }
    }
    leaves.unsettled |= leaves.unanswered;
    if let Some(images) = probe.images.filter(|_| leaves.unanswered) {
        probe.listings.wake_when_answered(images);
    }
    probe.listings.probed = leaves;
    Ok(facts)
}

/// Grants come from observation (#4002): a host-direct kind holds a GUI
/// session grant exactly while its host's facts report one. A failed write
/// is retried on the next pass; `false` says it failed.
async fn observe_grants(
    kinds: &dyn KindKeyed<FulfilmentKind>,
    namespace: &str,
    kind: &ResourceObject<FulfilmentKind>,
    facts: &FulfilmentFacts,
) -> bool {
    let mut spec = kind.spec.clone();
    if spec.observe_grants(facts) {
        if let Err(error) = kinds.update(namespace, &InputMeta::from(&kind.metadata), &kind.metadata.resource_version, spec).await {
            warn!(kind = %kind.metadata.name, %error, "failed to bring fulfilment grants in line with observation");
            return false;
        }
    }
    true
}

pub(super) const DEFAULT_DOCKER_IMAGE: &str = "ubuntu:24.04";

pub(super) const DEFAULT_REPO_DIR_SUFFIX: &str = "dev/flotilla-repos";
