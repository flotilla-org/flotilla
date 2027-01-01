//! This host's providers and profile, kept with what its detectors find while the daemon runs: a
//! probe that gave no answer at startup, or a detection an operator asked for again, activates what
//! it finds without a restart (#4378), and so does a drydockd that answers late (#6195).

use std::sync::Arc;

use flotilla_config::ConfigStore;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_credentials::CredentialStore;
use flotilla_discovery::{registry::ProviderRegistry, status::provider_statuses_from_registries};
use flotilla_environment::environment::{docker_image::HostImages, OwnedBuilderSettings};
use flotilla_resources::FulfilmentKind;
use flotilla_schema::reads::{attributed, caller};
use futures::StreamExt;
use tokio::{sync::watch, task::JoinHandle};
use tracing::info;

use super::{
    discovery::{build_local_profile, provider_probe_root, LocalProvisioningProfile},
    drydock_instances::{Away, Drydockds, Found},
    health::RuntimeHealth,
    seed::{ensure_default_kinds, own_kinds, past_unreadable},
    tasks::pass_on_changes,
};

/// What this host can run now.
pub(super) struct LocalHost {
    pub(super) registry: Arc<ProviderRegistry>,
    pub(super) profile: LocalProvisioningProfile,
    /// Its image store and builder; none while it has no Docker CLI.
    pub(super) images: Option<HostImages>,
    /// The drydockds it drives that do not answer.
    pub(super) away: Away,
}

/// The current [`LocalHost`], read by each pass that needs it.
pub(super) type LocalHostReads = watch::Receiver<Arc<LocalHost>>;

/// The providers of the host as it is now.
pub(super) struct Served(pub(super) LocalHostReads);

impl flotilla_core::in_process::ServedProviders for Served {
    fn provider(&self, instance: &str) -> Option<Arc<dyn flotilla_environment::environment::EnvironmentProvider>> {
        let host = self.0.borrow();
        host.registry.environment_providers.select(instance).map(|(_, provider)| Arc::clone(provider))
    }
}

impl LocalHost {
    /// The host as startup found it, with the end its follower publishes changes through.
    pub(super) fn published(
        registry: Arc<ProviderRegistry>,
        profile: LocalProvisioningProfile,
        images: Option<HostImages>,
        away: Away,
    ) -> watch::Sender<Arc<LocalHost>> {
        watch::Sender::new(Arc::new(Self { registry, profile, images, away }))
    }

    /// A host that does not change.
    #[cfg(test)]
    pub(super) fn fixed(registry: Arc<ProviderRegistry>, profile: LocalProvisioningProfile) -> LocalHostReads {
        Self::published(registry, profile, None, Away::default()).subscribe()
    }
}

/// Activates what this host's detectors find after startup.
#[derive(bon::Builder)]
pub(super) struct LocalHostFollower {
    daemon: Arc<InProcessDaemon>,
    config: Arc<ConfigStore>,
    namespace: String,
    credential_store: Arc<CredentialStore>,
    runtime_health: RuntimeHealth,
    host: watch::Sender<Arc<LocalHost>>,
    /// What the host's own image builder is set up with; none where its images are a stand-in's.
    builder: Option<OwnedBuilderSettings>,
    /// The local environment's facts, followed since before the startup providers were built from
    /// them, so no change between the two is lost.
    facts: watch::Receiver<()>,
    /// The drydockds `daemon.toml` names, followed since startup registered what they serve.
    drydockds: Option<Arc<Drydockds>>,
}

impl LocalHostFollower {
    pub(super) fn spawn(self) -> JoinHandle<()> {
        tokio::spawn(attributed(caller("local host facts"), async move {
            // Startup has activated what was known by now. The changes end with the environment
            // manager, which lives as long as the daemon.
            let facts =
                futures::stream::unfold(self.facts.clone(), |mut facts| async move { facts.changed().await.ok().map(|()| ((), facts)) });
            let drydockds = self.drydockds.as_ref().map_or_else(|| futures::stream::pending().boxed(), |drydockds| drydockds.changes());
            let mut changes = futures::stream::select(Box::pin(facts), drydockds);
            if changes.next().await.is_none() {
                return;
            }
            let follower = Arc::new(self);
            pass_on_changes("activate what this host's detectors found", changes, || {
                let follower = Arc::clone(&follower);
                async move { follower.activate().await }
            })
            .await;
        }))
    }

    /// Add the providers the host's facts now allow, and publish them. A provider already active
    /// stays: the crews it runs are not stopped by a probe.
    async fn activate(&self) -> Result<(), String> {
        let daemon = &self.daemon;
        let before = Arc::clone(&self.host.borrow());
        let bag = daemon.local_environment_bag().ok_or("local environment bag unavailable")?;
        let runner = daemon.local_command_runner().ok_or("local command runner unavailable")?;
        let root = provider_probe_root(daemon).await;
        let mut registry = (*before.registry).clone();
        daemon.discovery_runtime().factories.activate(&mut registry, &bag, self.config.as_ref(), &root, &runner).await;
        let drydock = match &self.drydockds {
            Some(drydockds) => drydockds.register(&mut registry).await,
            None => Found::default(),
        };
        let mut profile = build_local_profile(daemon, &registry).await?;
        profile.limits = before.profile.limits.clone();
        profile.takes_crews = before.profile.takes_crews;

        // The image store and builder already in use stay in use.
        let found = self.builder.clone().and_then(|settings| HostImages::of(&bag, Arc::clone(&runner), settings));
        let images = match (before.images.clone(), found) {
            (Some(held), Some(found)) => Some(HostImages { builder: held.builder.clone().or(found.builder), ..held }),
            (held, found) => held.or(found),
        };
        self.credential_store.set_host_bag(bag);
        daemon.set_local_placement_capabilities(&profile.available_agent_adapters, &profile.available_pools).await;
        // The host-scoped providers that are no placement capability; what else it holds, startup
        // does not report either.
        let mut reported = ProviderRegistry::new();
        reported.cloud_agents = registry.cloud_agents.clone();
        reported.ai_utilities = registry.ai_utilities.clone();
        daemon.add_local_providers(provider_statuses_from_registries([&reported])).await;
        let lifecycles = daemon.lifecycle_reads();
        let kinds = daemon.resource_reads().keyed::<FulfilmentKind>();
        let seeded = ensure_default_kinds(&*kinds, &self.namespace, &profile, std::env::consts::OS).await;
        past_unreadable(lifecycles.as_ref(), &own_kinds(lifecycles.as_ref()), "ensure_default_kinds", seeded)?;
        info!(pools = ?profile.available_pools, adapters = ?profile.available_agent_adapters, "this host's detected tools changed");
        self.runtime_health.host_observations.record_provider_advertisements(profile.environment_providers.clone()).await;
        drydock.publish(&self.runtime_health);
        self.host.send_replace(Arc::new(LocalHost { registry: Arc::new(registry), profile, images, away: drydock.away }));
        self.runtime_health.heartbeat_now.notify_one();
        Ok(())
    }
}
