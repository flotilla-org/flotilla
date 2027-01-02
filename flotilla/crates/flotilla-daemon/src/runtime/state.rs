//! Shared controller state and standing-convoy backing inspection.

use super::drydock_instances::Away;
use super::local_host::LocalHostReads;
use std::{
    collections::{BTreeSet, HashMap},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex, Weak},
};

use async_trait::async_trait;
use flotilla_admission::standing::StandingConvoyBackingInspector;
use flotilla_agent::adapter::AgentAdapter;
use flotilla_config::ConfigStore;
use flotilla_config::DEFAULT_CHECKOUT_REMOVAL_CONCURRENCY;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_core::proven::Proven;
use flotilla_credentials::{AgentMaterialRegistry, CredentialStore};
use flotilla_discovery::registry::{EnvironmentProviderRegistry, ProviderRegistry};
use flotilla_environment::environment::docker_image::HostImages;
use flotilla_environment::environment::{host_direct::HostVesselAgent, vessel_ops::RunnerVesselAgent, EnvironmentHandle, VesselAgent};
use flotilla_paths::path_context::DaemonHostPath;
use flotilla_protocol::{CanonicalHostId, EnvironmentId};
use flotilla_provisioning::engine::checkout_actuator::LeftBehind;
use flotilla_provisioning::engine::controller::BackingEvent;
use flotilla_provisioning::reconcilers::clone::runtime::CloneFlights;
use flotilla_provisioning::reconcilers::ForgeDefaultBranchResolver;
use flotilla_resources::environment_records::EnvironmentRecord;
use flotilla_resources::{convoy_records::ConvoyRecord, vessel_reads};
use flotilla_store::load_metrics::ControllerMetricsRegistry;
use futures::{future::BoxFuture, stream::BoxStream, FutureExt, StreamExt};
use tokio::sync::{Mutex, Semaphore};

use super::discovery::SshHostProfile;
use super::environments::ActiveProvisionedEnvironment;
use super::remotes::RemoteProbe;
use super::ssh_hosts::SshHosts;
use super::terminal::PendingTerminalDelivery;
#[cfg(test)]
use crate::server::environment_sockets::EnvironmentSocketRegistry;
use crate::server::{environment_sockets::EnvironmentSocketService, HookEndpoint};
use crate::{blobs::TieredBlobStore, environment_tools::EnvironmentToolProvisioner};

/// What this host's discovery says of something a launch here needs.
pub(super) enum OnHost<T> {
    Found(T),
    /// A probe has not answered, or what it found is not active yet: why.
    Unknown(String),
    Missing(String),
}

pub(super) struct ControllerRuntimeState(Proven<RuntimeFields>);

impl std::ops::Deref for ControllerRuntimeState {
    type Target = RuntimeFields;

    fn deref(&self) -> &RuntimeFields {
        &self.0
    }
}

impl std::ops::DerefMut for ControllerRuntimeState {
    fn deref_mut(&mut self) -> &mut RuntimeFields {
        &mut self.0
    }
}

/// What a [`ControllerRuntimeState`] holds.
pub(super) struct RuntimeFields {
    pub(super) daemon: Arc<InProcessDaemon>,
    pub(super) config: Arc<ConfigStore>,
    /// This host's providers as startup found them. Its environment providers do not change after.
    pub(super) local_registry: Arc<ProviderRegistry>,
    /// This host's providers as they are now, where detection is followed.
    local_host: Option<LocalHostReads>,
    /// Those the controllers started with; [`ControllerRuntimeState::environment_providers`] has the
    /// ones found since too.
    pub(super) environment_providers: EnvironmentProviderRegistry,
    pub(super) local_host_ref: String,
    pub(super) namespace: String,
    pub(super) host_direct_environment_name: String,
    /// The SSH hosts this daemon drives, as they are now.
    pub(super) ssh_host: Arc<SshHosts>,
    pub(super) environment_tools: EnvironmentToolProvisioner,
    pub(super) environment_sockets: Option<EnvironmentSocketService>,
    /// The vessel agents on SSH hosts (#3792).
    pub(super) ssh_host_vessels: Option<Arc<super::ssh_host_vessels::SshHostVessels>>,
    /// Where host-direct Claude Code crews post their hooks, when flotillad listens on TCP.
    pub(super) hook_endpoint: Option<HookEndpoint>,
    pub(super) credential_store: Option<Arc<CredentialStore>>,
    /// The pursers captured vessels' egress goes through.
    pub(super) purser: Option<Arc<super::purser::Purser>>,
    pub(super) agent_material: Option<Arc<AgentMaterialRegistry>>,
    /// Crews' skill trees, fetched on this daemon's host (#3663).
    pub(super) skill_trees: Arc<flotilla_credentials::SkillTrees>,
    pub(super) blob_store: Option<Arc<TieredBlobStore>>,
    /// Provisioned environments' handles by backing id; their subscribers wake on
    /// `environment_registered` as each is registered.
    pub(super) provisioned_environments: Mutex<HashMap<String, ActiveProvisionedEnvironment>>,
    pub(super) environment_registered: tokio::sync::watch::Sender<()>,
    /// Each running environment this daemon has taken up: what waited for it here is tried again.
    pub(super) environments_taken_up: tokio::sync::broadcast::Sender<EnvironmentId>,
    /// The environments whose vessels stopped with something still to remove in them: it is tried
    /// again as each answers.
    pub(super) removals_waiting: StdMutex<BTreeSet<EnvironmentId>>,
    /// The looks at each environment run one at a time, under its lock while some look holds it.
    pub(super) environment_looks: StdMutex<HashMap<EnvironmentId, Weak<Mutex<()>>>>,
    /// The running cloud environments not taken back here yet, and why.
    pub(super) unadopted: Arc<super::unadopted::UnadoptedEnvironments>,
    /// How each vessel's agent last looked at answered: nothing starts in an environment whose agent
    /// does not, and a person is told of one that has not for a while.
    pub(super) agent_links: super::agent_links::AgentLinks,
    /// What launches here asked their vessels to start and have no answer to.
    pub(super) session_asks: super::launch_asks::LaunchAsks<super::launch_asks::SessionAsk>,
    pub(super) feeder_asks: super::launch_asks::LaunchAsks<super::launch_asks::FeederAsk>,
    /// Each environment a reconcile found with its agent answering: what waited on it is tried again.
    pub(super) agents_answering: tokio::sync::broadcast::Sender<EnvironmentId>,
    /// Each environment whose agent answers again after it did not.
    pub(super) agents_returned: tokio::sync::broadcast::Sender<EnvironmentId>,
    /// Latched after one complete post-startup local Docker adoption pass.
    /// A fresh provider listing is still required for each absence judgement. Subscribers wake
    /// when it latches.
    pub(super) local_backing_observed: tokio::sync::watch::Sender<bool>,
    pub(super) clone_flights: Arc<CloneFlights>,
    pub(super) terminal_deliveries: StdMutex<HashMap<String, PendingTerminalDelivery>>,
    /// A graceful stop asks message delivery to settle its turns through this.
    pub(super) delivery_stop: Arc<super::primitives::DeliveryStop>,
    /// Composer drafts cleared for machinery turns and typed back after them.
    pub(super) composer_drafts: Arc<flotilla_terminal::drafts::ComposerDrafts>,
    /// The runs given to feeders and not yet read to their end.
    pub(super) feeder_runs: super::feeder_runs::FeederRuns,
    /// Serialises a launch's delivery of an account with the provision controller's withdrawal of
    /// one (#3910 review), keyed by the place and the material directory both write: a rebound
    /// requester's bindings share it (#5169).
    pub(super) account_deliveries: StdMutex<AccountDeliveryLocks>,
    /// What this home's terminals are followed by.
    pub(super) terminal_feeds: super::terminal_following::TerminalFeeds,
    pub(super) checkout_removal_concurrency: NonZeroUsize,
    pub(super) checkout_removals: Semaphore,
    /// Forge default-branch observations consulted before the GitHub CLI.
    pub(super) forge_default_branches: Option<Arc<dyn ForgeDefaultBranchResolver>>,
    /// Per-kind controller loop load metrics (#3206).
    pub(super) controller_metrics: Arc<ControllerMetricsRegistry>,
    /// What the host's probes observe of its environments' backings, for the Environment
    /// controller: the sender the probes use, and the receiver its controller takes once. It is
    /// unbounded: startup adoption reports every lost backing before the controller runs.
    pub(super) environment_backings: tokio::sync::mpsc::UnboundedSender<BackingEvent>,
    pub(super) environment_backing_events: StdMutex<Option<tokio::sync::mpsc::UnboundedReceiver<BackingEvent>>>,
    /// The checkout launches a host probe saw change, for the Checkout controller to observe
    /// again, or a person's archive ruling: the sender the probe and the ruling use, and the
    /// receiver its controller takes once.
    /// The environments the host's probe asks its controller to try again.
    pub(super) environment_rechecks: tokio::sync::mpsc::Sender<String>,
    pub(super) environment_recheck_events: StdMutex<Option<tokio::sync::mpsc::Receiver<String>>>,
    pub(super) checkout_rechecks: tokio::sync::mpsc::Sender<String>,
    pub(super) checkout_recheck_events: StdMutex<Option<tokio::sync::mpsc::Receiver<String>>>,
    /// What looks found in the checkouts that crews left here while their convoys go on.
    pub(super) left_behind: Arc<LeftBehind>,
    /// The vessel launches to plan again, as their convoys, crews' bindings or seats change: the
    /// sender the wakes and seats use, and the receiver the Vessel controller takes once.
    pub(super) vessel_rechecks: tokio::sync::mpsc::Sender<String>,
    pub(super) vessel_recheck_events: StdMutex<Option<tokio::sync::mpsc::Receiver<String>>>,
    /// The remotes this host's clones could not reach, published on its heartbeat (#3108).
    pub(super) remote_reachability: Arc<RemoteProbe>,
    /// The credential delivery controller's inbox, for crew operations and people to reach it.
    pub(super) credential_events: Arc<super::credential_delivery::CredentialEvents>,
    pub(super) rotated_credentials: super::account_access::RotatedCredentials,
    /// The homes whose front door this account's Tender says changed, which the controllers'
    /// requests that never reached a home wait for.
    pub(super) door_changes: flotilla_provisioning::engine::controller::DoorChanges,
    /// The session logs this host ships, once it ships any: a vessel's teardown waits for its
    /// feeders' logs to close.
    pub(super) session_logs: std::sync::OnceLock<Arc<super::session_logs::Shipments>>,
    /// The fleet stores session logs and memory files ship to, each named by its location: where a
    /// launch rebuilds its harness home from. Unset or empty where this host ships none.
    pub(super) session_log_stores: std::sync::OnceLock<super::session_logs::Stores>,
    /// The launches that wait for one of them to answer.
    pub(super) store_waits: super::store_waits::StoreWaits,
}

/// The locks of the account deliveries here, by place and material directory.
type AccountDeliveryLocks = HashMap<(String, String), Arc<Mutex<()>>>;

impl ControllerRuntimeState {
    /// The lock every delivery into and withdrawal from material directory `dir` at `place` share.
    pub(super) fn account_delivery_lock(&self, place: &str, dir: &str) -> Arc<Mutex<()>> {
        let mut locks = self.account_deliveries.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(locks.entry((place.to_string(), dir.to_string())).or_default())
    }

    pub(super) async fn provider_address(
        &self,
        name: &str,
        spec: &flotilla_resources::EnvironmentSpec,
        instance: Option<&str>,
    ) -> Result<flotilla_address::Address, String> {
        use flotilla_environment::environment::EnvironmentInput;
        let mut address = if let Some(address) = &spec.provider_address {
            flotilla_resources::validate_environment_provider_address(address)?;
            address.clone()
        } else {
            let host = spec.host_ref().ok_or_else(|| format!("environment {name} has no provider address or legacy host"))?;
            let local = CanonicalHostId::resolved(&self.local_host_ref);
            let host = canonical_runtime_host_id(&self.daemon, &self.namespace, &local, host).await?;
            self.environment_providers().resolve_legacy(host.as_str(), EnvironmentInput::of(spec)?, instance)?
        };
        // A legacy host_ref may be a display alias. Metadata-aware decoding can
        // already qualify its instance; retain the same Host authority lookup
        // for the place without ever substituting another provider instance.
        if self.environment_providers().get(&address).is_err() {
            if let Some(host) = address.get(flotilla_address::Kind::Host) {
                let local = CanonicalHostId::resolved(&self.local_host_ref);
                let canonical = canonical_runtime_host_id(&self.daemon, &self.namespace, &local, host).await?;
                address = flotilla_address::Address::root(flotilla_address::Kind::Host, canonical.as_str())
                    .and_then(|place| place.child(flotilla_address::Kind::Provider, address.name()))
                    .map_err(|error| error.to_string())?;
            }
        }
        Ok(address)
    }

    /// This home's access deliveries on the engine's write path (#4415).
    pub(super) fn access_deliveries(&self) -> flotilla_provisioning::engine::access_deliveries::AccessDeliveries {
        flotilla_provisioning::engine::access_deliveries::AccessDeliveries::new(self.daemon.decided_store().store())
    }

    /// The environment `name`, at whichever home holds it: the engine's (#3108). The read is a
    /// store transaction, so it runs off the async workers.
    pub(super) async fn environment(&self, name: &str) -> Result<Option<EnvironmentRecord>, String> {
        let reads = self.daemon.lifecycle_reads();
        let name = name.to_owned();
        tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.environments()?.find(&name)))
            .await
            .map_err(|error| format!("read environment: {error}"))?
    }

    /// This home's environments that have not ended and read, and whether every one of its
    /// environments reads: one that does not is judged by nobody, and costs the others nothing.
    /// Of `only`, where one is named, and then whether the others read is not said.
    pub(super) async fn readable_environments(&self, only: Option<&EnvironmentId>) -> Result<(Vec<EnvironmentRecord>, bool), String> {
        let reads = self.daemon.lifecycle_reads();
        let only = only.map(ToString::to_string);
        tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
            let (environments, here) = (reads.environments()?, reads.home()?);
            if let Some(only) = only {
                let held = environments.get(&only, None).ok().flatten().filter(|held| !held.reading.ended());
                return Ok((held.into_iter().collect(), false));
            }
            let unread = reads.unreadable(&environments.codes())?;
            Ok((environments.live_readable()?, unread.iter().all(|record| record.home != here)))
        }))
        .await
        .map_err(|error| format!("read environments: {error}"))?
    }

    /// Tells the Environment controller what a probe observed of `name`'s backing.
    pub(super) async fn observe_environment_backing(&self, name: &str, observed: flotilla_provisioning::engine::controller::Backing) {
        if self.environment_backings.send(BackingEvent { name: name.to_owned(), observed }).is_err() {
            tracing::warn!(environment = name, "the Environment controller is not running; the backing observation is dropped");
        }
    }

    /// The provider instance that owns the Environment `name`.
    pub(super) async fn provider_for_environment(
        &self,
        name: &str,
    ) -> Result<Arc<dyn flotilla_environment::environment::EnvironmentProvider>, String> {
        let environment = self.environment(name).await?.ok_or_else(|| format!("environment {name} not found"))?;
        let address = self.provider_address(name, &environment.spec, None).await?;
        self.environment_providers().get(&address)
    }

    pub(super) fn with_environment_sockets(mut self, sockets: Option<EnvironmentSocketService>) -> Self {
        self.environment_sockets = sockets;
        self
    }

    /// SSH host crews reach the daemon only through their vessel agent's
    /// forward to an environment socket, so vessels exist exactly when the
    /// socket server does.
    pub(super) fn with_ssh_host_vessels(mut self, vessels: Option<Arc<super::ssh_host_vessels::SshHostVessels>>) -> Self {
        self.ssh_host_vessels = vessels;
        self
    }

    pub(super) fn with_hook_endpoint(mut self, endpoint: Option<HookEndpoint>) -> Self {
        self.hook_endpoint = endpoint;
        self
    }

    /// The prepared vessel on an SSH host (#3792).
    pub(super) async fn vessel_access(
        self: &Arc<Self>,
        profile: &SshHostProfile,
        vessel: &str,
    ) -> Result<Arc<super::ssh_host_vessels::VesselAccess>, String> {
        let vessels =
            self.ssh_host_vessels.as_ref().ok_or("EnvironmentSocketUnavailable: SSH host vessels require a crew socket server")?;
        let accessed = vessels.access(Arc::clone(self) as Arc<dyn super::ssh_host_vessels::VesselPreparer>, profile, vessel).await;
        let environment = profile.environment_id.as_str();
        match &accessed {
            Ok(_) => {
                if self.agent_links.up(environment, Some(vessel)) {
                    // No receiver is nothing waiting.
                    let _ = self.agents_answering.send(profile.environment_id.clone());
                }
            }
            Err(reason) => self.agent_links.down(environment, Some(vessel), reason),
        }
        accessed
    }

    /// Where this host's own crews' harness homes are: under the daemon's state directory. The
    /// launch places them there and the session-log shipper follows them there.
    pub(super) fn host_home_base(&self) -> &Path {
        self.config.state_dir().as_path()
    }

    /// The home `harness` keeps its session logs under when started in environment `env_ref`
    /// with `env`: each variable as `env` sets it, else as the environment's discovery found it.
    pub(super) fn launched_home(
        &self,
        env_ref: &str,
        env: &[(String, String)],
        harness_home: impl Fn(&dyn Fn(&str) -> Option<String>) -> Option<String>,
    ) -> Option<String> {
        let bag = if env_ref == self.host_direct_environment_name {
            self.daemon.local_environment_bag()
        } else {
            self.daemon
                .resolve_environment_ref(env_ref)
                .and_then(|environment| self.daemon.environment_manager().environment_bag(&environment.id))
        };
        harness_home(&|key| {
            env.iter()
                .rev()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
                .or_else(|| bag.as_ref()?.find_env_var(key).map(str::to_owned))
        })
    }

    /// The vessel agent at `env_ref` a crew's access layer runs through: its SSH host
    /// vessel's own when given, else the provisioned environment's, else, for an
    /// environment without a provisioned handle, its host's, in process through the host
    /// runner.
    pub(super) async fn vessel_agent(
        &self,
        env_ref: &str,
        vessel: Option<&super::ssh_host_vessels::VesselAccess>,
    ) -> Result<Arc<dyn VesselAgent>, String> {
        if let Some(access) = vessel {
            return Ok(access.handle.agent());
        }
        // Provisioned environments register under their resource name, so the
        // `env_ref` is their handle id; host environments fall through to the
        // resolved runner below.
        let id = EnvironmentId::new(env_ref);
        let handle = self
            .provisioned_environments
            .lock()
            .await
            .values()
            .find(|active| active.handle.id() == &id)
            .map(|active| active.handle.clone());
        let runner = |env_ref: &str| {
            self.daemon
                .command_runner_for_environment_ref(env_ref)
                .ok_or_else(|| format!("command runner unavailable for environment {env_ref}"))
        };
        Ok(match handle {
            Some(handle) => handle.agent(),
            // The host's own environment is this host: its agent reads its files here.
            None if env_ref == self.host_direct_environment_name => Arc::new(HostVesselAgent::new(runner(env_ref)?)),
            None => Arc::new(RunnerVesselAgent(runner(env_ref)?)),
        })
    }

    /// Makes ready the directory a launch in `env_ref` starts in, `cwd`, before anything of the
    /// launch runs there: the one rule for every environment kind and for terminals and feeders
    /// alike. A vessel with repositories starts among its checkouts, whose delivery
    /// made the directory; one that is gone is lost work, never replaced with an empty directory.
    /// Any other crew is given its directory here, whatever the vessel's image holds.
    pub(super) async fn start_directory(
        &self,
        env_ref: &str,
        access: Option<&super::ssh_host_vessels::VesselAccess>,
        vessel: Option<&str>,
        cwd: &Path,
    ) -> Result<(), String> {
        if let Some(vessel) = vessel {
            let read = vessel_reads::get(self.daemon.lifecycle_reads().as_ref(), vessel)?;
            if read.is_some_and(|read| without_repositories(&read)) {
                let agent = self.vessel_agent(env_ref, access).await?;
                agent.own_dir(cwd).await.map_err(|error| format!("cannot prepare working directory {}: {error}", cwd.display()))?;
            }
        }
        if env_ref == self.host_direct_environment_name {
            // cleat starts a session whose directory is missing in its own directory instead.
            flotilla_provider_runtime::check_working_directory(cwd)?;
        }
        Ok(())
    }

    /// Registers a provisioned environment's handle under its backing id.
    pub(super) async fn register_provisioned_environment(&self, backing: String, handle: EnvironmentHandle) {
        self.provisioned_environments.lock().await.insert(backing, ActiveProvisionedEnvironment { handle });
        self.environment_registered.send_replace(());
    }

    /// Registers an adopted environment's handle, keeping one already registered for its backing.
    pub(super) async fn adopt_provisioned_environment(&self, backing: String, handle: EnvironmentHandle) {
        self.provisioned_environments.lock().await.entry(backing).or_insert(ActiveProvisionedEnvironment { handle });
        self.environment_registered.send_replace(());
    }

    /// Running environment `env_id` is registered here again: its crews' credentials are delivered,
    /// and what waited for it is tried again.
    pub(super) fn environment_taken_up(&self, env_id: &EnvironmentId) {
        self.credential_events.taken_up(env_id);
        // No receiver is nothing waiting.
        let _ = self.environments_taken_up.send(env_id.clone());
    }

    /// Environment `env_id`'s agent did not answer, for `reason`: what would start there waits.
    pub(super) fn agent_silent(&self, env_id: &EnvironmentId, reason: &str) {
        self.agent_links.down(env_id.as_str(), None, reason);
    }

    /// Environment `env_id`'s agent answers: what waited for it is tried again.
    pub(super) fn agent_answers(&self, env_id: &EnvironmentId) {
        let returned = self.agent_links.up(env_id.as_str(), None);
        let awaited = self.removals_waiting().remove(env_id);
        // No receiver is nothing waiting.
        if returned || awaited {
            let _ = self.agents_returned.send(env_id.clone());
        }
        let _ = self.agents_answering.send(env_id.clone());
    }

    /// What could not be removed in environment `env_ref`, whose vessel is stopped, is tried again
    /// once it answers.
    pub(super) fn removal_waits(&self, env_ref: &str) {
        self.removals_waiting().insert(EnvironmentId::new(env_ref));
    }

    fn removals_waiting(&self) -> std::sync::MutexGuard<'_, BTreeSet<EnvironmentId>> {
        self.removals_waiting.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Forgets the agent of environment `env_id`, which is gone, and what it was asked to start.
    pub(super) fn forget_agent(&self, env_id: &EnvironmentId) {
        self.removals_waiting().remove(env_id);
        self.agent_links.forget(env_id.as_str(), None);
        self.session_asks.forget_environment(env_id.as_str());
        self.feeder_asks.forget_environment(env_id.as_str());
    }

    /// Why a launch in environment `env_ref` waits, while that environment's agent, which readies
    /// everything a launch needs there, does not answer.
    pub(super) fn waits_for_agent(&self, env_ref: &str) -> Option<String> {
        let reason = self.agent_links.silent(env_ref)?;
        Some(format!("the agent of environment {env_ref} does not answer yet: {reason}"))
    }

    /// The lock every look at environment `env_id` holds.
    pub(super) fn environment_look(&self, env_id: &EnvironmentId) -> Arc<Mutex<()>> {
        let mut looks = self.environment_looks.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        looks.retain(|_, look| look.strong_count() > 0);
        if let Some(look) = looks.get(env_id).and_then(Weak::upgrade) {
            return look;
        }
        let look = Arc::new(Mutex::new(()));
        looks.insert(env_id.clone(), Arc::downgrade(&look));
        look
    }

    pub(super) fn with_local_host(mut self, local_host: LocalHostReads) -> Self {
        self.local_host = Some(local_host);
        self
    }

    /// This host's providers, with those detection activated since startup.
    pub(super) fn current_local_registry(&self) -> Arc<ProviderRegistry> {
        match &self.local_host {
            Some(host) => Arc::clone(&host.borrow().registry),
            None => Arc::clone(&self.local_registry),
        }
    }

    /// The drydockds this host drives that do not answer now.
    pub(super) fn drydockds_away(&self) -> Away {
        self.local_host.as_ref().map(|host| host.borrow().away.clone()).unwrap_or_default()
    }

    /// The environment providers of this host and of the SSH hosts it drives, as they are now.
    pub(super) fn environment_providers(&self) -> EnvironmentProviderRegistry {
        let mut providers = self.environment_providers.clone();
        hold_providers(&mut providers, &self.local_host_ref, &self.current_local_registry());
        for profile in self.ssh_host.every() {
            if let Some(registry) = self.daemon.environment_registry_for_environment(&profile.environment_id) {
                hold_providers(&mut providers, &profile.provisioning.host_id, &registry);
            }
        }
        providers
    }

    /// Ticks as this host, or an SSH host it drives, changes: its providers may have.
    pub(super) fn host_changes(&self) -> BoxStream<'static, ()> {
        futures::stream::select(self.local_host_changes(), self.ssh_host.changes()).boxed()
    }

    /// This host's images, once it has what `ready` picks from them.
    pub(super) fn images_once<Found: Send + 'static>(
        &self,
        ready: impl Fn(&HostImages) -> Option<Found> + Send + Sync + 'static,
    ) -> BoxFuture<'static, Found> {
        let Some(mut host) = self.local_host.clone() else { return futures::future::pending().boxed() };
        async move {
            loop {
                let found = host.borrow_and_update().images.as_ref().and_then(&ready);
                match found {
                    Some(found) => return found,
                    None if host.changed().await.is_err() => return futures::future::pending().await,
                    None => {}
                }
            }
        }
        .boxed()
    }

    /// Ticks as detection activates what it finds on this host, whose current providers
    /// [`Self::current_local_registry`] then holds.
    pub(super) fn local_host_changes(&self) -> BoxStream<'static, ()> {
        let Some(host) = self.local_host.clone() else { return futures::stream::pending().boxed() };
        futures::stream::unfold(host, |mut host| async move { host.changed().await.ok().map(|()| ((), host)) }).boxed()
    }

    /// Where this host's discovery found `program`.
    pub(super) fn host_program(&self, program: &str) -> Result<OnHost<PathBuf>, String> {
        let bag = self.daemon.local_environment_bag().ok_or("this host's discovery is unavailable")?;
        Ok(match bag.find_binary(program) {
            Some(path) => OnHost::Found(path.as_path().to_path_buf()),
            None if bag.is_unanswered(program) => OnHost::Unknown(format!("whether `{program}` is on this host's PATH is not known yet")),
            None => OnHost::Missing(format!("`{program}` is not on this host's PATH")),
        })
    }

    /// The adapter `harness` runs under on this host itself.
    pub(super) fn host_adapter(&self, harness: &str) -> Result<OnHost<Arc<dyn AgentAdapter>>, String> {
        if let Some(adapter) = self.current_local_registry().agent_adapters.get(harness) {
            return Ok(OnHost::Found(Arc::clone(adapter)));
        }
        let program = flotilla_agent::adapter::harness_binary(harness).map(|program| self.host_program(program)).transpose()?;
        Ok(match program {
            Some(OnHost::Unknown(why)) => OnHost::Unknown(why),
            // Its adapter follows its program's answer.
            Some(OnHost::Found(_)) => OnHost::Unknown(format!("the agent adapter {harness} is not active on this host yet")),
            Some(OnHost::Missing(_)) | None => {
                OnHost::Missing(format!("agent adapter {harness} unavailable for environment {}", self.host_direct_environment_name))
            }
        })
    }

    /// Construct an unstarted runtime with default limits. Consuming builders
    /// configure it before it is shared with controller tasks through `Arc`.
    pub(super) fn new(
        daemon: Arc<InProcessDaemon>,
        config: Arc<ConfigStore>,
        local_registry: Arc<ProviderRegistry>,
        daemon_socket_path: Option<DaemonHostPath>,
        local_host_ref: String,
        host_direct_environment_name: String,
    ) -> Self {
        let environment_tools = EnvironmentToolProvisioner::for_local_host(&config, daemon_socket_path.clone());
        let mut environment_providers = EnvironmentProviderRegistry::default();
        hold_providers(&mut environment_providers, &local_host_ref, &local_registry);
        let skill_trees = Arc::new(flotilla_credentials::SkillTrees::new(
            Arc::new(flotilla_vcs::vcs::FlotillaVcs::object_cache(Arc::clone(&daemon.discovery_runtime().runner))),
            config.state_dir().as_path().join("skill-source-cache"),
        ));
        let (environment_backings, environment_backing_events) = tokio::sync::mpsc::unbounded_channel();
        let (environment_rechecks, environment_recheck_events) = tokio::sync::mpsc::channel(64);
        let (checkout_rechecks, checkout_recheck_events) = tokio::sync::mpsc::channel(64);
        let (vessel_rechecks, vessel_recheck_events) = tokio::sync::mpsc::channel(64);
        Self(Proven::new(RuntimeFields {
            environment_providers,
            skill_trees,
            daemon,
            config,
            local_registry,
            local_host: None,
            local_host_ref,
            namespace: flotilla_core::in_process::DEFAULT_PROVISIONING_NAMESPACE.to_string(),
            host_direct_environment_name,
            ssh_host: Arc::default(),
            environment_tools,
            environment_sockets: None,
            ssh_host_vessels: None,
            hook_endpoint: None,
            credential_store: None,
            purser: None,
            agent_material: None,
            blob_store: None,
            provisioned_environments: Mutex::new(HashMap::new()),
            environment_registered: tokio::sync::watch::Sender::new(()),
            environments_taken_up: tokio::sync::broadcast::Sender::new(64),
            environment_looks: StdMutex::default(),
            unadopted: Arc::default(),
            agent_links: Default::default(),
            session_asks: Default::default(),
            feeder_asks: Default::default(),
            agents_answering: tokio::sync::broadcast::Sender::new(64),
            agents_returned: tokio::sync::broadcast::Sender::new(64),
            removals_waiting: StdMutex::default(),
            local_backing_observed: tokio::sync::watch::Sender::new(false),
            clone_flights: Arc::new(CloneFlights::default()),
            terminal_deliveries: StdMutex::new(HashMap::new()),
            delivery_stop: Arc::default(),
            composer_drafts: Arc::default(),
            feeder_runs: Default::default(),
            account_deliveries: StdMutex::new(HashMap::new()),
            terminal_feeds: Default::default(),
            checkout_removal_concurrency: DEFAULT_CHECKOUT_REMOVAL_CONCURRENCY,
            checkout_removals: Semaphore::new(DEFAULT_CHECKOUT_REMOVAL_CONCURRENCY.get()),
            forge_default_branches: None,
            controller_metrics: Arc::default(),
            environment_backings,
            environment_backing_events: StdMutex::new(Some(environment_backing_events)),
            environment_rechecks,
            environment_recheck_events: StdMutex::new(Some(environment_recheck_events)),
            checkout_rechecks,
            checkout_recheck_events: StdMutex::new(Some(checkout_recheck_events)),
            left_behind: Arc::default(),
            vessel_rechecks,
            vessel_recheck_events: StdMutex::new(Some(vessel_recheck_events)),
            remote_reachability: Arc::new(RemoteProbe::new(super::health::RuntimeHealth::default())),
            credential_events: Arc::default(),
            rotated_credentials: Default::default(),
            door_changes: Default::default(),
            session_logs: Default::default(),
            session_log_stores: Default::default(),
            store_waits: Default::default(),
        }))
    }

    /// Captures vessels through `purser`, whose clients' credentials `credential_store` puts there.
    pub(super) fn with_purser(mut self, purser: Arc<super::purser::Purser>) -> Self {
        if let Some(store) = &self.credential_store {
            store.set_captured_egress(purser.clone());
        }
        self.purser = Some(purser);
        self
    }

    /// Publishes the remotes this host's clones cannot reach on `health`'s heartbeat.
    pub(super) fn with_runtime_health(mut self, health: super::health::RuntimeHealth) -> Self {
        self.remote_reachability = Arc::new(RemoteProbe::new(health));
        self
    }

    pub(super) fn with_controller_metrics(mut self, metrics: Arc<ControllerMetricsRegistry>) -> Self {
        self.controller_metrics = metrics;
        self
    }

    pub(super) fn with_forge_default_branches(mut self, resolver: Option<Arc<dyn ForgeDefaultBranchResolver>>) -> Self {
        self.forge_default_branches = resolver;
        self
    }

    pub(super) fn with_checkout_removal_concurrency(mut self, concurrency: NonZeroUsize) -> Self {
        self.checkout_removal_concurrency = concurrency;
        self.checkout_removals = Semaphore::new(concurrency.get());
        self
    }

    pub(super) fn with_ssh_hosts(mut self, hosts: Arc<SshHosts>) -> Self {
        self.ssh_host = hosts;
        self
    }

    #[cfg(test)]
    pub(super) fn with_ssh_host(self, profiles: Vec<SshHostProfile>) -> Self {
        for profile in profiles {
            self.ssh_host.hold(Arc::new(profile));
        }
        self
    }

    pub(super) fn with_namespace(mut self, namespace: String) -> Self {
        self.namespace = namespace;
        self
    }

    pub(super) fn with_credential_store(mut self, credential_store: Arc<CredentialStore>) -> Self {
        self.credential_store = Some(credential_store);
        self
    }

    #[cfg(test)]
    pub(super) fn with_skill_trees(mut self, skill_trees: flotilla_credentials::SkillTrees) -> Self {
        self.skill_trees = Arc::new(skill_trees);
        self
    }

    pub(super) fn with_agent_material(mut self, agent_material: Arc<AgentMaterialRegistry>) -> Self {
        self.agent_material = Some(agent_material);
        self
    }

    pub(super) fn with_blob_store(mut self, blob_store: Arc<TieredBlobStore>) -> Self {
        self.blob_store = Some(blob_store);
        self
    }

    #[cfg(test)]
    pub(super) fn with_environment_tools(mut self, environment_tools: EnvironmentToolProvisioner) -> Self {
        // Test adapter for the socket-server process seam. Provisioning still
        // binds and retires real sockets; no Docker or live host is involved.
        self.environment_sockets = Some(EnvironmentSocketService::new(
            Arc::new(Mutex::new(EnvironmentSocketRegistry::new())),
            self.config.state_dir().join("env"),
            |listener, _, _| {
                tokio::spawn(async move {
                    let _listener = listener;
                    std::future::pending::<()>().await
                })
            },
        ));
        self.environment_tools = environment_tools;
        self
    }
}

impl super::ssh_host_vessels::VesselPreparer for ControllerRuntimeState {
    fn preparation(&self) -> super::ssh_host_vessels::VesselPreparation<'_> {
        super::ssh_host_vessels::VesselPreparation {
            tools: &self.environment_tools,
            discovery: self.daemon.discovery_runtime(),
            config: &self.config,
        }
    }
}

/// Adds to `held` the environment providers of `registry` it does not hold yet, at the places host
/// `host_id` offers them: a cloud's under its account too.
fn hold_providers(held: &mut EnvironmentProviderRegistry, host_id: &str, registry: &ProviderRegistry) {
    use flotilla_address::{Address, Kind};
    let place = Address::root(Kind::Host, host_id).expect("host identity");
    held.register_place(&place, &registry.environment_providers).expect("provider addresses");
    let account_classes = [flotilla_protocol::provider::EnvironmentClass::CloudSandbox];
    for (_, provider) in registry.environment_providers.iter().filter(|(_, provider)| account_classes.contains(&provider.kind().class)) {
        let instance = registry.environment_providers.instance_name(provider).expect("registered instance");
        let address = Address::root(Kind::Account, instance)
            .and_then(|account| account.child(Kind::Provider, instance))
            .expect("account provider address");
        if held.get(&address).is_err() {
            held.insert(address, Arc::clone(provider)).expect("an address not held");
        }
    }
}

pub(super) async fn canonical_runtime_host_id(
    daemon: &InProcessDaemon,
    namespace: &str,
    local_host_id: &CanonicalHostId,
    host_ref: &str,
) -> Result<CanonicalHostId, String> {
    if host_ref == local_host_id.as_str() {
        Ok(local_host_id.clone())
    } else {
        daemon.canonical_host_id_internal(namespace, host_ref).await
    }
}

#[async_trait]
impl StandingConvoyBackingInspector for ControllerRuntimeState {
    async fn verify_backing_dead(&self, convoy: &ConvoyRecord) -> Result<(), String> {
        // The convoy's environments are those held for its works' launches; an ended one's backing was
        // torn down or observed gone.
        let vessels = &convoy.workflow().vessels;
        let works = vessels.iter().map(|requirement| requirement.name.clone()).collect::<BTreeSet<_>>();
        let (convoy_name, convoy_home) = (convoy.name.clone(), convoy.home.clone());
        let reads = self.daemon.lifecycle_reads();
        let (launched, environments) = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
            let environments = reads.environments()?;
            let vessels = reads.vessels()?.of_convoy(&convoy_name)?;
            let mut launched = false;
            let mut held = Vec::new();
            // Another home's convoy, or vessel, may have the same name.
            for vessel in vessels.iter().filter(|vessel| vessel.convoy_home == convoy_home && works.contains(vessel.work())) {
                launched = true;
                let environments = environments.held(&vessel.name)?.into_iter();
                held.extend(environments.filter(|environment| environment.home == vessel.home && !environment.reading.ended()));
            }
            Ok::<_, String>((launched, held))
        }))
        .await
        .map_err(|error| format!("could not inspect backing environments: {error}"))?
        .map_err(|error| format!("could not inspect backing environments: {error}"))?;
        if environments.is_empty() {
            if !launched {
                return Ok(());
            }
            let local_host_id = CanonicalHostId::resolved(&self.local_host_ref);
            let home = convoy.placement().map(|decision| &decision.target_host.reference);
            if home != Some(&local_host_id) || !*self.local_backing_observed.borrow() {
                return Err("no backing environment evidence is available".to_string());
            }
            // Unlike the general provisioning profile's per_vessel capability
            // test, this recovery path reads legacy Docker status. Retire its
            // input filter with the legacy-input bridge at the table move (#3108).
            let providers = self
                .current_local_registry()
                .environment_providers
                .iter()
                .filter(|(_, provider)| provider.legacy_input() == Some(flotilla_environment::environment::EnvironmentInput::Docker))
                .map(|(_, provider)| Arc::clone(provider))
                .collect::<Vec<_>>();
            if providers.is_empty() {
                return Err("Docker environment provider absent for standing-convoy liveness check".into());
            }
            // Without surviving Environment records, inspect every instance before
            // claiming death. A matching backing on any endpoint prevents cleanup.
            let mut handles = Vec::new();
            for provider in providers {
                handles.extend(provider.list().await.map_err(|error| format!("Docker backing liveness check failed: {error}"))?);
            }
            let expected_environments =
                vessels.iter().map(|requirement| format!("env-{}-{}", convoy.name, requirement.name)).collect::<BTreeSet<_>>();
            if expected_environments.is_empty() {
                return Err("backing is not verifiable: convoy has no frozen vessel names".to_string());
            }
            if handles.iter().any(|handle| expected_environments.contains(handle.id().as_str())) {
                return Err("backing is not verified dead: matching Docker container remains".to_string());
            }
            return Ok(());
        }
        // This standing-convoy expunge proof still consumes the preceding-
        // generation Docker status/host contract. Account and microVM recovery
        // is deliberately unproven here until its provider observation path is
        // wired in; refusal is never evidence that such a backing is dead.
        // The EnvironmentRuntime provisioning/teardown port has no such filter.
        if let Some(environment) = environments.iter().find(|environment| environment.spec.docker.is_none()) {
            return Err(format!("Environment/{} has no inspectable Docker backing", environment.name));
        }
        let local_host_id = CanonicalHostId::resolved(&self.local_host_ref);
        for environment in &environments {
            let host_ref = &environment.spec.docker.as_ref().expect("Docker environment checked above").host_ref;
            let canonical = canonical_runtime_host_id(&self.daemon, &self.namespace, &local_host_id, host_ref).await?;
            if canonical != local_host_id {
                return Err(format!("Environment/{} is backed by remote host {host_ref}", environment.name));
            }
        }
        for environment in environments {
            let address = self.provider_address(&environment.name, &environment.spec, None).await?;
            let provider = self.environment_providers().get(&address)?;
            let handles = provider
                .list()
                .await
                .map_err(|error| format!("Docker backing liveness check failed: {error}"))?
                .into_iter()
                .map(|handle| ((handle.id().clone(), handle.backing_id().to_string()), handle))
                .collect::<HashMap<_, _>>();
            let Some(container_id) = environment.identity().map(str::to_owned) else {
                return Err(format!("backing is not verifiable: Environment/{} has no Docker container identity", environment.name));
            };
            let key = (EnvironmentId::new(environment.name.clone()), container_id.clone());
            // Old Docker status values were transport names, before opaque IDs.
            let Some(handle) = handles.get(&key).or_else(|| {
                handles.values().find(|handle| handle.id() == &key.0 && handle.container_name() == Some(container_id.as_str()))
            }) else {
                continue;
            };
            match handle.observe().await.state {
                flotilla_environment::environment::ObservationState::Running => {
                    return Err(format!("backing is live: Docker container {container_id} for Environment/{}", environment.name))
                }
                flotilla_environment::environment::ObservationState::Stopped { .. }
                | flotilla_environment::environment::ObservationState::Gone { .. } => {}
                flotilla_environment::environment::ObservationState::Unknown { reason } => {
                    return Err(format!(
                        "backing is not verifiable: Docker container {container_id} for Environment/{}: {reason:?}",
                        environment.name
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Whether `vessel`'s work is known to have no repository.
fn without_repositories(vessel: &vessel_reads::VesselRead) -> bool {
    let scope = vessel.requirement().and_then(|requirement| requirement.repository_refs.as_ref());
    vessel.convoy.as_ref().is_some_and(|convoy| scope.map_or(convoy.repositories().is_empty(), |scope| scope.is_empty()))
}
