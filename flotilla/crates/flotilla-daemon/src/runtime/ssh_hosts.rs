//! The SSH hosts this daemon runs crews on, as they are now: a host that was down when the daemon
//! started, or a tool there whose probe gave no answer, is taken up by the host's heartbeat once it
//! answers, without a restart (#5446).

use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
    time::Duration,
};

use flotilla_config::ConfigStore;
use flotilla_core::in_process::{InProcessDaemon, SshEnvironment};
use flotilla_credentials::CredentialStore;
use flotilla_protocol::{CanonicalHostId, EnvironmentId};
use flotilla_schema::reads::{attributed, caller};
use futures::{stream::BoxStream, StreamExt};
use tokio::{sync::watch, task::JoinHandle, time::MissedTickBehavior};
use tracing::{info, warn, Instrument};

use super::{
    discovery::{apply_ssh_host_observation, discover_ssh_host_profile, register_ssh_host_resources, SshHostProfile},
    ssh_host_vessels::{SshHostVessels, VesselLiveness},
    state::ControllerRuntimeState,
};

type Profiles = HashMap<String, Arc<SshHostProfile>>;

/// The current profiles, by the environment each host is registered as.
pub(super) struct SshHosts(watch::Sender<Arc<Profiles>>);

impl Default for SshHosts {
    fn default() -> Self {
        Self(watch::Sender::new(Arc::default()))
    }
}

impl SshHosts {
    pub(super) fn get(&self, environment: &str) -> Option<Arc<SshHostProfile>> {
        self.0.borrow().get(environment).cloned()
    }

    pub(super) fn contains_key(&self, environment: &str) -> bool {
        self.0.borrow().contains_key(environment)
    }

    pub(super) fn every(&self) -> Vec<Arc<SshHostProfile>> {
        self.0.borrow().values().cloned().collect()
    }

    /// The Hosts they are.
    pub(super) fn refs(&self) -> BTreeSet<CanonicalHostId> {
        self.0.borrow().values().map(|profile| CanonicalHostId::resolved(&profile.provisioning.host_id)).collect()
    }

    pub(super) fn hold(&self, profile: Arc<SshHostProfile>) {
        self.0.send_modify(|held| {
            Arc::make_mut(held).insert(profile.environment_id.to_string(), profile);
        });
    }

    /// Ticks as a host is taken up or its profile changes.
    pub(super) fn changes(&self) -> BoxStream<'static, ()> {
        futures::stream::unfold(self.0.subscribe(), |mut hosts| async move { hosts.changed().await.ok().map(|()| ((), hosts)) }).boxed()
    }
}

/// Keeps [`SshHosts`], and each host's records, with what the hosts answer.
#[derive(bon::Builder)]
pub(super) struct SshHostKeeper {
    daemon: Arc<InProcessDaemon>,
    config: Arc<ConfigStore>,
    namespace: String,
    owner_host_id: String,
    credential_store: Arc<CredentialStore>,
    vessels: Option<Arc<SshHostVessels>>,
    hosts: Arc<SshHosts>,
}

impl SshHostKeeper {
    /// Publishes what is known of the host registered as `id`: its profile, its records and an
    /// observation of it. None where it takes no crews, or not yet.
    pub(super) async fn publish(&self, id: &EnvironmentId) -> Option<Arc<SshHostProfile>> {
        let profile = match self.current(id).await? {
            Ok(profile) => profile,
            Err(error) => {
                warn!(host = %id, %error, "failed to take up an SSH host; its heartbeat tries again");
                self.hosts.get(id.as_str())?
            }
        };
        let observed =
            apply_ssh_host_observation(&self.daemon, &self.namespace, &profile, Some(&self.credential_store), self.vessels.as_deref())
                .await;
        if let Err(error) = observed {
            warn!(host = %profile.provisioning.host_id, %error, "failed to publish SSH host observation");
        }
        Some(profile)
    }

    /// The host's profile, made again where its tools have changed since; none for an environment
    /// that takes no crews.
    async fn current(&self, id: &EnvironmentId) -> Option<Result<Arc<SshHostProfile>, String>> {
        let (_, direct) = self.daemon.ssh_host_environments().into_iter().find(|(environment, _)| environment == id)?;
        let held = self.hosts.get(id.as_str());
        if let Some(held) = held.as_ref().filter(|held| held.env_bag == direct.env_bag) {
            return Some(Ok(Arc::clone(held)));
        }
        Some(self.take_up(id, direct, held).await)
    }

    async fn take_up(
        &self,
        id: &EnvironmentId,
        direct: flotilla_discovery::environment_manager::DirectEnvironmentState,
        held: Option<Arc<SshHostProfile>>,
    ) -> Result<Arc<SshHostProfile>, String> {
        let mut profile = discover_ssh_host_profile(&self.daemon, &self.config, id.clone(), direct).await?;
        if let Some(held) = held {
            profile.fulfilment_facts = Arc::clone(&held.fulfilment_facts);
        }
        let reads = self.daemon.resource_reads();
        let lifecycles = self.daemon.lifecycle_reads();
        register_ssh_host_resources(&*reads.keyed(), &*reads.keyed(), lifecycles, &self.namespace, &self.owner_host_id, &profile).await?;
        let profile = Arc::new(profile);
        self.hosts.hold(Arc::clone(&profile));
        info!(host = %profile.provisioning.host_id, adapters = ?profile.provisioning.available_agent_adapters, "SSH host taken up");
        Ok(profile)
    }

    /// The heartbeat of `ssh`: registers it if it is not yet, asks its unanswered tools again and
    /// publishes what it finds. A refresh of the host beats it at once.
    pub(super) fn spawn_heartbeat(self: Arc<Self>, ssh: Arc<SshEnvironment>, interval: Duration) -> JoinHandle<()> {
        const NAME: &str = "ssh host heartbeat";
        tokio::spawn(attributed(caller(NAME), async move {
            let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
            ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = ticker.tick() => {}
                    () = ssh.redetected() => {}
                }
                self.beat(&ssh).instrument(tracing::info_span!("periodic", task = NAME)).await;
            }
        }))
    }

    async fn beat(&self, ssh: &SshEnvironment) {
        if let Err(error) = self.daemon.look_at_ssh_environment(ssh).await {
            warn!(host = %ssh.config_key(), %error, "an SSH environment did not answer; its next heartbeat asks again");
        }
        let Some(id) = ssh.registered() else { return };
        let Some(profile) = self.publish(&id).await else { return };
        // #3792: a removed vessel's agent goes with it, including one removed while this daemon was
        // down.
        let Some(vessels) = &self.vessels else { return };
        let retired = async {
            let reads = self.daemon.lifecycle_reads();
            let live = VesselLiveness::read(reads.as_ref(), profile.environment_id.as_str())?;
            vessels.retire_absent(&profile, &live).await
        }
        .await;
        if let Err(error) = retired {
            warn!(host = %profile.provisioning.host_id, %error, "failed to retire removed vessels' agents");
        }
    }
}

/// Tries again, as an SSH host is taken up, what waited for it: its environment's crews, and this
/// home's vessels, those placed there among them.
pub(super) fn spawn_retry_as_taken_up(state: Arc<ControllerRuntimeState>) -> JoinHandle<()> {
    let mut changes = state.ssh_host.changes();
    tokio::spawn(attributed(caller("SSH hosts taken up"), async move {
        while changes.next().await.is_some() {
            for profile in state.ssh_host.every() {
                state.environment_taken_up(&profile.environment_id);
            }
            let reads = state.daemon.lifecycle_reads();
            let live = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
                let vessels = reads.vessels()?;
                let here = vessels.home().to_owned();
                let live = vessels.every()?.into_iter().filter(|record| record.home == here && !record.reading.ended());
                Ok::<_, String>(live.map(|record| record.name).collect::<Vec<_>>())
            }))
            .await
            .map_err(|error| error.to_string())
            .and_then(|live| live);
            match live {
                Ok(live) => {
                    for vessel in live {
                        if state.vessel_rechecks.send(vessel).await.is_err() {
                            return;
                        }
                    }
                }
                Err(error) => warn!(%error, "the vessels waiting for an SSH host could not be read"),
            }
        }
    }))
}
