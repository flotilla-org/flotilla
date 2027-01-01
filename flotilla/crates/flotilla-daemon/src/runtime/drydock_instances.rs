//! The drydockds `[drydock]` of `daemon.toml` names, and their provider instances. Each drydockd's
//! [`Connection`] is followed for as long as the daemon runs, and asked which instances it serves as
//! it is made: one that answers late, or returns with others configured, is served without a restart
//! (#6195).

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use flotilla_config::drydock::{DrydockConfig, Drydockd as Named};
use flotilla_discovery::registry::ProviderRegistry;
use flotilla_discovery_api::{ProviderCategory, ProviderDescriptor};
use flotilla_environment::environment::{
    agent::client::AgentLink,
    drydock::{
        api::{Instance, ProviderApi},
        Connection, DrydockEnvironmentProvider, Listing,
    },
    EnvironmentProvider, InstanceCapture,
};
use flotilla_protocol::provider::PublicationId;
use flotilla_resources::{drydockd_unreachable_condition_type, ConditionValue, HostCondition, DRYDOCKD_CONDITION_PREFIX};
use futures::{stream::BoxStream, StreamExt};
use tokio::sync::watch;
use tracing::{info, warn};

use super::health::RuntimeHealth;

/// How long a start, which serves nobody meanwhile, waits for the drydockds to list their instances.
/// Socket activation may be starting one, and its start waits for its hosts; one that has not answered
/// by then is reported, and served once it does.
const DRYDOCKD_ANSWER: Duration = Duration::from_secs(30);

/// The condition naming the instances not registered because another provider holds the name.
const DRYDOCKD_INSTANCE_NAMES: &str = "InstanceNames";

/// This Tender instance's own scope, once Tender has named it.
type OwnScope = watch::Receiver<Option<String>>;

/// The drydockds this daemon drives.
pub(super) struct Drydockds {
    settings: DrydockConfig,
    own_scope: OwnScope,
    named: Vec<Drydockd>,
    /// Which of `named` each instance registered is served by.
    registered: Mutex<BTreeMap<String, usize>>,
}

struct Drydockd {
    socket: String,
    publication: Option<(OwnScope, String)>,
    /// Or why no client of it could be made.
    link: Result<Link, String>,
}

struct Link {
    api: Arc<dyn ProviderApi>,
    /// How the agents of its vessels are reached.
    vessels: Arc<dyn AgentLink>,
    connection: Arc<Connection>,
    listing: watch::Receiver<Listing>,
}

/// The drydockds that do not answer now.
#[derive(Debug, Clone, Default)]
pub(super) struct Away {
    /// Each, and why.
    drydockds: Vec<String>,
    /// The instances registered here that they serve.
    instances: BTreeSet<String>,
}

impl Away {
    /// What an environment of provider `instance`, which is `registered` here or not, waits for: one
    /// not registered may be any absent drydockd's, which has yet to say what it serves.
    pub(super) fn awaited(&self, instance: &str, registered: bool) -> Option<String> {
        let its = if registered { self.instances.contains(instance) } else { !self.drydockds.is_empty() };
        its.then(|| format!("its drydockd does not answer: {}", self.drydockds.join("; ")))
    }
}

/// What a pass over the drydockds found.
#[derive(Default)]
pub(super) struct Found {
    pub(super) away: Away,
    conditions: Vec<HostCondition>,
}

impl Found {
    /// Puts what stands in the way in `health`, in place of what an earlier pass put there.
    pub(super) fn publish(&self, health: &RuntimeHealth) {
        let mut failures = health.failures.lock().expect("runtime health lock poisoned");
        let (unreachable, names) = (drydockd_unreachable_condition_type(None), instance_names());
        failures.retain(|held, _| !held.starts_with(&unreachable) && *held != names);
        failures.extend(self.conditions.iter().map(|condition| (condition.condition_type.clone(), condition.clone())));
    }
}

fn instance_names() -> String {
    format!("{DRYDOCKD_CONDITION_PREFIX}{DRYDOCKD_INSTANCE_NAMES}")
}

fn condition(condition_type: String, reason: &str, message: String) -> HostCondition {
    HostCondition::builder()
        .condition_type(condition_type)
        .value(ConditionValue::False)
        .reason(reason)
        .message(message)
        .observed_at(flotilla_resources::clock::now())
        // The host's other providers serve without them.
        .blocks_readiness(false)
        .blocks_forge_observation(false)
        .build()
}

impl Drydockds {
    /// Connects to each drydockd `settings` names, and waits for their first answers.
    pub(super) async fn connect(settings: DrydockConfig, own_scope: OwnScope) -> Self {
        let mut named: Vec<_> = settings.drydockd.iter().map(|named| Drydockd::connect(named, &own_scope)).collect();
        let answers = named.iter_mut().filter_map(|drydockd| drydockd.link.as_mut().ok()).map(|link| async {
            // An error is a connection that ended, which none does before its daemon.
            _ = link.listing.wait_for(|listing| *listing != Listing::Unasked).await;
        });
        _ = tokio::time::timeout(DRYDOCKD_ANSWER, futures::future::join_all(answers)).await;
        Self { settings, own_scope, named, registered: Mutex::default() }
    }

    /// Ticks as what a drydockd serves, or whether it answers, or what its instances are named by
    /// changes from what [`Self::connect`] waited for.
    pub(super) fn changes(&self) -> BoxStream<'static, ()> {
        let listings = self.named.iter().filter_map(|drydockd| drydockd.link.as_ref().ok()).map(|link| each(link.listing.clone()));
        let scope = each(self.own_scope.clone());
        futures::stream::select_all(listings.chain([scope])).boxed()
    }

    /// Registers each instance the drydockds list that `registry` does not hold yet, driven through
    /// their API sockets, and says what stood in the way: a drydockd that does not answer, and an
    /// instance named like another provider. Neither is guessed past. What an absent drydockd served
    /// stays registered, for its return.
    pub(super) async fn register(&self, registry: &mut ProviderRegistry) -> Found {
        let mut found = Found::default();
        let mut unreachable = BTreeMap::<String, Vec<String>>::new();
        let mut clashes = Vec::new();
        for (index, drydockd) in self.named.iter().enumerate() {
            let socket = &drydockd.socket;
            let listed = drydockd.link.as_ref().map_err(String::clone).and_then(|link| match link.listing.borrow().clone() {
                Listing::Listed(instances) => Ok((link, instances)),
                Listing::Away(reason) => Err(reason),
                Listing::Unasked => Err(format!("no answer within {}s", DRYDOCKD_ANSWER.as_secs())),
            });
            let (link, instances) = match listed {
                Ok(listed) => listed,
                Err(reason) => {
                    warn!(drydockd = %socket, %reason, "drydockd does not answer; its instances are served once it does");
                    found.away.drydockds.push(format!("{socket}: {reason}"));
                    let registered = self.registered.lock().expect("registered instances");
                    found.away.instances.extend(registered.iter().filter(|(_, by)| **by == index).map(|(name, _)| name.clone()));
                    let condition_type = drydockd_unreachable_condition_type(drydockd.publication().as_ref());
                    unreachable.entry(condition_type).or_default().push(format!("{socket}: {reason}"));
                    continue;
                }
            };
            for instance in instances {
                let name = instance.name.clone();
                if registry.environment_providers.contains_key(&name) {
                    if self.registered.lock().expect("registered instances").get(&name) != Some(&index) {
                        warn!(drydockd = %socket, instance = %name, "drydock instance named like a provider already registered; not served");
                        clashes.push(format!("{name} (from {socket})"));
                    }
                    continue;
                }
                info!(drydockd = %socket, instance = %name, "drydock instance served");
                let adapter = self.adapter(drydockd, link, instance);
                adapter.detect_readiness().await;
                let descriptor = ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, &name);
                registry.environment_providers.insert(name.clone(), descriptor, adapter);
                self.registered.lock().expect("registered instances").insert(name, index);
            }
        }
        found.conditions.extend(unreachable.into_iter().map(|(condition_type, reasons)| {
            let message = format!("no drydockd answers, so its instances are served once it does: {}", reasons.join("; "));
            condition(condition_type, "DrydockdUnreachable", message)
        }));
        if !clashes.is_empty() {
            let message = format!("drydock instances named like a provider already registered are not served: {}", clashes.join(", "));
            found.conditions.push(condition(instance_names(), "DuplicateInstanceName", message));
        }
        found
    }

    fn adapter(&self, drydockd: &Drydockd, link: &Link, instance: Instance) -> Arc<dyn EnvironmentProvider> {
        let Instance { name, module } = instance;
        let reach = self.settings.lab_reach(&name).map(|reach| (reach.hostname.clone(), reach.port));
        let capture = self.settings.capture(&name);
        let capture = capture.map(|capture| InstanceCapture { purser: capture.purser.clone(), private: capture.private.clone() });
        Arc::new(
            DrydockEnvironmentProvider::new(Arc::clone(&link.api), Arc::clone(&link.vessels), name, module)
                .with_connection(Arc::clone(&link.connection))
                .with_publication(drydockd.publication.clone())
                .with_lab_reach(reach)
                .with_capture(capture),
        )
    }
}

impl Drydockd {
    fn connect(named: &Named, own_scope: &OwnScope) -> Self {
        let publication = named.publication.as_ref().map(|named| {
            let scope = named.scope.clone().map_or_else(|| own_scope.clone(), |scope| watch::Sender::new(Some(scope)).subscribe());
            (scope, named.name.clone())
        });
        let link = client(&named.socket).map(|(api, vessels)| {
            let connection = Connection::start(Arc::clone(&api));
            Link { listing: connection.listing(), connection, api, vessels }
        });
        Self { socket: named.socket.display().to_string(), publication, link }
    }

    /// What drydock kinds name it by, once its scope is known.
    fn publication(&self) -> Option<PublicationId> {
        let (scope, name) = self.publication.as_ref()?;
        Some(PublicationId { scope: scope.borrow().clone()?, name: name.clone() })
    }
}

/// A drydockd's API, and how the agents of its vessels are reached.
type Client = (Arc<dyn ProviderApi>, Arc<dyn AgentLink>);

#[cfg(unix)]
fn client(socket: &Path) -> Result<Client, String> {
    let client = drydock::client::Client::local(socket).map_err(|error| error.to_string())?;
    Ok((flotilla_drydock::api::provider_api(Arc::new(client)), flotilla_drydock::agent::link()))
}

#[cfg(not(unix))]
fn client(_: &Path) -> Result<Client, String> {
    Err("a drydockd is driven on Unix alone".into())
}

/// Ticks as `watched` changes from what was last seen of it.
fn each<T: Send + Sync + 'static>(watched: watch::Receiver<T>) -> BoxStream<'static, ()> {
    futures::stream::unfold(watched, |mut watched| async move { watched.changed().await.ok().map(|()| ((), watched)) }).boxed()
}
