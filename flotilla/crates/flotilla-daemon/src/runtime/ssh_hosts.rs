//! The SSH hosts this daemon runs crews on, as they are now: a host that was down when the daemon
//! started, or a tool there whose probe gave no answer, is taken up by the host's heartbeat once it
//! answers, without a restart (#5446). One taken out of `hosts.toml` is retired: its records go once
//! no crew is on it (#6084).

use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
    time::Duration,
};

use flotilla_config::ConfigStore;
use flotilla_core::in_process::{InProcessDaemon, SshEnvironment};
use flotilla_credentials::CredentialStore;
use flotilla_protocol::{CanonicalHostId, EnvironmentId};
use flotilla_resources::{
    crew_sessions, host_direct_environment_name,
    lifecycle_reads::{LifecycleReads, RecordChange},
    ConditionValue, Host, HostCondition, HostConnection, HostStatusPatch, ResourceError, ResourceObject, CREWS_CLOSED_CONDITION_TYPE,
    LOCAL_RETRY_BACKOFF,
};
use flotilla_schema::reads::{attributed, caller};
use flotilla_store::occupancy::holds_live_work;
use futures::{stream::BoxStream, StreamExt};
use tokio::{
    sync::{
        broadcast::{self, error::RecvError},
        watch, Mutex,
    },
    task::JoinHandle,
    time::MissedTickBehavior,
};
use tracing::{error, info, warn, Instrument};

use super::{
    discovery::{apply_ssh_host_observation, discover_ssh_host_profile, register_ssh_host_resources, SshHostProfile},
    seed::unseed_own_kind,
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
    /// Held while a host's records are made or removed, so one put back is never half removed.
    #[builder(skip)]
    records: Mutex<()>,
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
        let _records = self.records.lock().await;
        let reads = self.daemon.resource_reads();
        let lifecycles = self.daemon.lifecycle_reads();
        register_ssh_host_resources(&*reads.keyed(), &*reads.keyed(), lifecycles, &self.namespace, &self.owner_host_id, &profile).await?;
        let profile = Arc::new(profile);
        self.hosts.hold(Arc::clone(&profile));
        info!(host = %profile.provisioning.host_id, adapters = ?profile.provisioning.available_agent_adapters, "SSH host taken up");
        Ok(profile)
    }

    /// Retires each SSH host this daemon published that `hosts.toml` no longer names: its seeded
    /// kind goes at once, and its Host once no crew is on it, until when it says it is closed to
    /// them. Whether a later change may retire another. Nothing is retired where `hosts.toml` is
    /// missing or was not read, which does not say a host was taken out. One that fails keeps no
    /// other from being retired.
    pub(super) async fn retire_unlisted(&self) -> Result<bool, String> {
        let Some(listed) = self.daemon.listed_ssh_hosts() else { return Ok(false) };
        let _records = self.records.lock().await;
        let reads = self.daemon.resource_reads();
        let hosts = reads.listed::<Host>().local(&self.namespace).await.map_err(|error| error.to_string())?;
        // One without a status was declared by a person: this daemon observes each host it publishes.
        let published = hosts.into_iter().filter(|host| {
            let here = |owner: &String| *owner == self.owner_host_id;
            matches!(&host.spec.connection, HostConnection::SshHost { owning_daemon, .. } if here(owning_daemon)) && host.status.is_some()
        });
        let mut waiting = false;
        let mut unlisted = Vec::new();
        for host in published {
            match listed.iter().find(|ssh| ssh.is_host(&host.metadata.name, &host.spec.display_name)) {
                // Another machine may answer under its name, and it is then no longer listed.
                Some(ssh) => waiting |= ssh.registered().is_none(),
                None => unlisted.push(host),
            }
        }
        let mut failed = Vec::new();
        for host in unlisted {
            match self.retire(&host).await {
                Ok(gone) => waiting |= !gone,
                Err(error) => failed.push(format!("SSH host {}: {error}", host.metadata.name)),
            }
        }
        match failed.is_empty() {
            true => Ok(waiting),
            false => Err(failed.join("; ")),
        }
    }

    /// Removes `host`'s seeded kind, and `host` itself unless a live convoy's vessel is on it; whether
    /// it is gone. An ended convoy's vessel keeps it no longer: what is left of it there is removed by
    /// a daemon that reaches the host, which needs it in `hosts.toml`, not its Host.
    async fn retire(&self, host: &ResourceObject<Host>) -> Result<bool, String> {
        let (id, name) = (&host.metadata.name, &host.spec.display_name);
        let reads = self.daemon.resource_reads();
        unseed_own_kind(&*reads.listed(), &self.namespace, &host_direct_environment_name(id)).await?;
        let hosts = reads.keyed::<Host>();
        let lifecycles = self.daemon.lifecycle_reads();
        let placed = id.clone();
        let occupied = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || holds_live_work(lifecycles.as_ref(), &placed)))
            .await
            .map_err(|error| error.to_string())??;
        if occupied {
            if !host.status.as_ref().is_some_and(|status| status.conditions.iter().any(|held| held.reason == NOT_LISTED)) {
                info!(host = %id, %name, "an SSH host is no longer in hosts.toml; it is retired once the crews on it end");
            }
            let closed = HostStatusPatch::Unlisted(taken_out(name));
            flotilla_store::observe_status(&*hosts, &self.namespace, id, &closed).await.map_err(|error| error.to_string())?;
            return Ok(false);
        }
        match hosts.delete(&self.namespace, id).await {
            Ok(_) | Err(ResourceError::NotFound { .. }) => {}
            Err(error) => return Err(error.to_string()),
        }
        info!(host = %id, %name, "retired an SSH host that is no longer in hosts.toml");
        Ok(true)
    }

    /// Retires what [`Self::retire_unlisted`] left, as its vessels end and as the listed hosts answer.
    /// It ends once nothing is left that could be. A failed look is made again on
    /// [`LOCAL_RETRY_BACKOFF`].
    pub(super) fn spawn_unlisted_retirement(self: Arc<Self>) -> JoinHandle<()> {
        tokio::spawn(attributed(caller("ssh host retirement"), async move {
            // Followed from before the first look, so none is missed between them.
            let reads = self.daemon.lifecycle_reads();
            let followed = reads.vessels().and_then(|vessels| Ok([vessels.changes(), reads.convoys()?.changes()]));
            let [vessels, convoys] = match followed {
                Ok(feeds) => feeds.map(ticks),
                Err(error) => {
                    error!(%error, "vessels cannot be followed; an SSH host taken out of hosts.toml is retired at the next start");
                    return;
                }
            };
            let mut changes = futures::stream::select_all([vessels, convoys, self.hosts.changes()]).ready_chunks(64);
            let mut failures = 0;
            loop {
                failures = match self.retire_unlisted().await {
                    Ok(false) => return,
                    Ok(true) => 0,
                    Err(error) => {
                        warn!(%error, failures, "failed to retire the SSH hosts no longer in hosts.toml");
                        failures + 1
                    }
                };
                tokio::select! {
                    changed = changes.next() => if changed.is_none() { return },
                    () = tokio::time::sleep(LOCAL_RETRY_BACKOFF.delay(failures)), if failures > 0 => {}
                }
            }
        }))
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
        if let Some(id) = ssh.registered() {
            self.publish(&id).await;
        }
    }

    /// Retires the agents of `ssh`'s vessels as they are removed: looked for as the host is taken
    /// up, which finds those removed while this daemon was down, and after each change to a vessel
    /// or a crew session that may take one away or bring one back. A failed look is made again on
    /// [`LOCAL_RETRY_BACKOFF`].
    pub(super) fn spawn_vessel_retirement(self: Arc<Self>, ssh: Arc<SshEnvironment>) -> Option<JoinHandle<()>> {
        let vessels = self.vessels.clone()?;
        Some(tokio::spawn(attributed(caller("ssh vessel retirement"), async move {
            // Followed from before the first look, so none is missed between them.
            let mut hosts = self.hosts.changes();
            let mut changes = match Moved::follow(self.daemon.lifecycle_reads().as_ref()) {
                Ok(changes) => changes.ready_chunks(64),
                Err(error) => {
                    error!(%error, "vessels cannot be followed; removed ones keep their agents on SSH hosts until the daemon restarts");
                    return;
                }
            };
            let mut failures = 0;
            loop {
                failures = match self.retire_removed(&ssh, &vessels).await {
                    Ok(()) => 0,
                    Err(error) => {
                        warn!(host = %ssh.config_key(), %error, failures, "failed to retire removed vessels' agents");
                        failures + 1
                    }
                };
                let retry = LOCAL_RETRY_BACKOFF.delay(failures);
                let retry = tokio::time::sleep(retry);
                tokio::pin!(retry);
                loop {
                    tokio::select! {
                        taken_up = hosts.next() => match taken_up {
                            Some(()) => break,
                            None => return,
                        },
                        moved = changes.next() => {
                            let Some(moved) = moved else { return };
                            let Some(id) = ssh.registered() else { continue };
                            if self.concerns(&vessels, id.as_str(), &moved).await {
                                break;
                            }
                        }
                        () = &mut retry, if failures > 0 => break,
                    }
                }
            }
        })))
    }

    async fn retire_removed(&self, ssh: &SshEnvironment, vessels: &SshHostVessels) -> Result<(), String> {
        let Some(profile) = ssh.registered().and_then(|id| self.hosts.get(id.as_str())) else { return Ok(()) };
        let reads = self.daemon.lifecycle_reads();
        let live = VesselLiveness::read(reads.as_ref(), profile.environment_id.as_str())?;
        vessels.retire_absent(&profile, &live).await
    }

    /// Whether any of `moved` may have taken a vessel of `environment` away, or brought back one
    /// that was retired.
    async fn concerns(&self, vessels: &SshHostVessels, environment: &str, moved: &[Moved]) -> bool {
        let reads = self.daemon.lifecycle_reads();
        for moved in moved {
            match moved.vessel(reads.as_ref()) {
                Ok(Some(None)) => {}
                Ok(Some(Some(vessel))) if !vessels.is_retired(environment, &vessel).await => {}
                // Gone, back again, or not known.
                _ => return true,
            }
        }
        false
    }
}

/// Ticks at each change `feed` tells of, or may have missed.
fn ticks(feed: broadcast::Receiver<RecordChange>) -> BoxStream<'static, ()> {
    futures::stream::unfold(feed, |mut feed| async move {
        match feed.recv().await {
            Ok(_) | Err(RecvError::Lagged(_)) => Some(((), feed)),
            Err(RecvError::Closed) => None,
        }
    })
    .boxed()
}

/// The reason of the conditions [`taken_out`] gives.
const NOT_LISTED: &str = "NotInHostsToml";

/// What SSH host `name` says between being taken out of `hosts.toml` and its last crew's end. The
/// first gives the reason to whoever asks for its kind, and the second keeps every kind on it from
/// being offered, one somebody else declared among them.
fn taken_out(name: &str) -> Vec<HostCondition> {
    let message = format!(
        "host `{name}` was taken out of this daemon's hosts.toml: it takes no new crews, and is retired once those on it end; \
         put back there, it takes crews again once it answers"
    );
    let condition = |condition_type: &str, value, blocks_readiness| {
        HostCondition::builder()
            .condition_type(condition_type)
            .value(value)
            .reason(NOT_LISTED)
            .message(message.clone())
            .observed_at(flotilla_resources::clock::now())
            .blocks_readiness(blocks_readiness)
            .blocks_forge_observation(false)
            .build()
    };
    vec![condition(CREWS_CLOSED_CONDITION_TYPE, ConditionValue::True, false), condition("Transport/SSH", ConditionValue::False, true)]
}

/// A change to what keeps a vessel's agent: its own record, or a session in it.
enum Moved {
    Vessel(RecordChange),
    Session(RecordChange),
}

impl Moved {
    fn follow(reads: &dyn LifecycleReads) -> Result<BoxStream<'static, Self>, String> {
        let vessels = futures::stream::unfold(reads.vessels()?.changes(), |mut changes| async move {
            match changes.recv().await {
                Ok(change) => Some((Self::Vessel(change), changes)),
                Err(RecvError::Lagged(_)) => Some((Self::Vessel(RecordChange::Rescanned), changes)),
                Err(RecvError::Closed) => None,
            }
        });
        Ok(futures::stream::select(vessels.boxed(), crew_sessions::changes(reads)?.map(Self::Session)).boxed())
    }

    /// The vessel, if any, of the record that changed; none where that record is gone, or may be.
    fn vessel(&self, reads: &dyn LifecycleReads) -> Result<Option<Option<String>>, String> {
        Ok(match self {
            Self::Vessel(RecordChange::Changed { name, .. }) => reads.vessels()?.find(name)?.map(|_| Some(name.clone())),
            Self::Session(RecordChange::Changed { name, home }) => {
                crew_sessions::launch(reads, name, Some(home))?.map(|launch| launch.vessel().map(str::to_owned))
            }
            Self::Vessel(RecordChange::Rescanned) | Self::Session(RecordChange::Rescanned) => None,
        })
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
