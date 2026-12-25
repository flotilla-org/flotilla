//! Each vessel's Cleat daemon, published through the Tender instance of the account this daemon
//! runs as (#4401), and each daemon of the sessions here in no vessel, under that instance's own
//! scope; and each vessel's Fearnought server while it runs a feeder, as `agent-view/fearnought`
//! in the vessel's scope. A pass compares the endpoints this home's launches run with this
//! instance's own `cleat` and `agent-view` publications as Tender lists them, so a Tender restart
//! (which withdraws every API publication under a new epoch) and a vessel that ended or left here
//! are settled alike. A pass runs when a terminal or feeder launch here changes, when an
//! environment's handle is registered, and when Tender's control socket appears or goes.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_protocol::result_set::{CleatEndpoint, AGENT_VIEW_PUBLICATION_LABEL, CLEAT_PUBLICATION_LABEL, FEARNOUGHT_PUBLICATION_NAME};
use flotilla_resources::{
    feeder_records::FeederRecord,
    lifecycle_reads::{RecordChange, TerminalsOnly},
    terminal_records::TerminalRecord,
    unreadable::UnreadableRecord,
};
use flotilla_store::load_metrics::{attributed, caller};
use tender_types::{
    api::{PublicationEntry, PublishEndpoint},
    Availability, Label, Publication, PublicationId, Scope,
};
use tokio::{
    sync::{
        broadcast::{self, error::RecvError},
        mpsc, watch,
    },
    task::JoinHandle,
};
use tracing::{debug, info, warn};

use super::{
    health::RuntimeHealth,
    state::ControllerRuntimeState,
    tender_link::{ControlError, TenderLink},
};

/// One endpoint a launch here runs: a Cleat daemon, and the generation that holds its sessions,
/// or a vessel's Fearnought server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CarriedDaemon {
    /// The Vessel resource it runs for; none for sessions in no vessel, which this instance
    /// publishes under its own scope.
    pub vessel: Option<String>,
    pub name: String,
    pub display: String,
    pub endpoint: Endpoint,
    pub environment: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Endpoint {
    Cleat(CleatEndpoint),
    Fearnought,
}

impl CarriedDaemon {
    /// Its publication's identity, given this instance's own scope.
    pub fn id(&self, instance: &Scope) -> PublicationId {
        let scope = self.vessel.as_ref().map_or_else(|| instance.clone(), |vessel| Scope(format!("vessel/{vessel}")));
        PublicationId { scope, name: self.name.clone() }
    }

    fn label(&self) -> &'static str {
        match self.endpoint {
            Endpoint::Cleat(_) => CLEAT_PUBLICATION_LABEL,
            Endpoint::Fearnought => AGENT_VIEW_PUBLICATION_LABEL,
        }
    }
}

/// The Fearnought server of each vessel with a feeder running in `records`.
pub(super) fn carried_servers(records: impl IntoIterator<Item = FeederRecord>) -> Vec<CarriedDaemon> {
    let mut servers = BTreeMap::new();
    for record in records.into_iter().filter(FeederRecord::is_running) {
        servers.entry(record.vessel.clone()).or_insert_with(|| CarriedDaemon {
            display: format!("Fearnought server of vessel {}", record.vessel),
            vessel: Some(record.vessel),
            name: FEARNOUGHT_PUBLICATION_NAME.to_owned(),
            endpoint: Endpoint::Fearnought,
            environment: record.environment,
        });
    }
    servers.into_values().collect()
}

/// The daemons the running launches at `home` in `records` name, one per vessel (or none) and
/// logical daemon: the newest launch's generation, which is the one a handover moved its
/// sessions to.
pub(super) fn carried(records: impl IntoIterator<Item = TerminalRecord>, home: &str) -> Vec<CarriedDaemon> {
    let mut newest = BTreeMap::<(Option<String>, String), (u64, CarriedDaemon)>::new();
    for record in records {
        let Some(endpoint) = record.cleat_endpoint() else { continue };
        let (name, display) = match &record.vessel {
            Some(vessel) => (endpoint.publication(vessel).name, format!("Cleat daemon {} of vessel {vessel}", endpoint.logical_daemon())),
            None => (endpoint.home_publication_name(home), format!("Cleat daemon {} of {home}'s sessions", endpoint.logical_daemon())),
        };
        let key = (record.vessel.clone(), name.clone());
        let launch = record.launch_number();
        if newest.get(&key).is_some_and(|(held, _)| *held >= launch) {
            continue;
        }
        let daemon = CarriedDaemon {
            vessel: record.vessel.clone(),
            name,
            display,
            endpoint: Endpoint::Cleat(endpoint),
            environment: record.environment.clone(),
        };
        newest.insert(key, (launch, daemon));
    }
    newest.into_values().map(|(_, daemon)| daemon).collect()
}

/// Where each carried daemon's socket is on this machine.
#[async_trait]
pub(super) trait CleatSockets: Send + Sync {
    async fn socket(&self, daemon: &CarriedDaemon) -> Result<PathBuf, String>;
}

/// A host-direct vessel's daemon is its own socket; a provisioned or SSH host vessel's is the
/// local socket its vessel agent keeps reaching it.
#[async_trait]
impl CleatSockets for Arc<ControllerRuntimeState> {
    async fn socket(&self, daemon: &CarriedDaemon) -> Result<PathBuf, String> {
        let endpoint = match &daemon.endpoint {
            Endpoint::Cleat(endpoint) => endpoint,
            Endpoint::Fearnought => {
                let vessel = daemon.vessel.as_deref().ok_or("a Fearnought server runs for a vessel")?;
                return super::fearnought::server_socket(self, &daemon.environment, vessel).await;
            }
        };
        let guest = endpoint.socket();
        if daemon.environment == self.host_direct_environment_name {
            return Ok(guest);
        }
        let access = match (self.ssh_host.get(&daemon.environment), &daemon.vessel) {
            (Some(profile), Some(vessel)) => Some(self.vessel_access(profile, vessel).await?),
            (Some(_), None) => return Err("an SSH host's sessions are reached through their vessels".to_owned()),
            (None, _) => None,
        };
        let agent = self.vessel_agent(&daemon.environment, access.as_deref()).await?;
        agent.cleat_socket(endpoint.logical_daemon(), &guest).await
    }
}

pub(super) struct CleatPublisher {
    tender: TenderLink,
    /// This daemon's home, which names the daemons of its sessions in no vessel.
    home: String,
}

impl CleatPublisher {
    pub(super) fn new(runtime: Result<PathBuf, String>, home: impl Into<String>, health: RuntimeHealth) -> Self {
        Self { tender: TenderLink::new(runtime, health), home: home.into() }
    }

    /// Publish every daemon in `carried` and withdraw this instance's other Cleat and Agent View
    /// publications, unless `unread`, a launch here that does not read, may be carried by one
    /// (#5339).
    pub(super) async fn pass(&self, carried: &[CarriedDaemon], unread: Option<&UnreadableRecord>, sockets: &dyn CleatSockets) {
        let (control, instance, listing) = match self.tender.listing().await {
            Ok(found) => found,
            Err(reason) => return self.tender.unreachable(reason),
        };
        self.tender.reachable();
        let held = own_publications(listing.publications, &instance);
        let carried = carried.iter().map(|daemon| (daemon.id(&instance), daemon)).collect::<Vec<_>>();
        let wanted = carried.iter().map(|(id, _)| id).collect::<BTreeSet<_>>();
        for id in held.keys().filter(|id| !wanted.contains(id)) {
            if let Some(unread) = unread {
                info!(publication = %id, %unread, "a publication no launch here is read to run is kept");
                continue;
            }
            match control.withdraw(id).await {
                Ok(()) => info!(publication = %id, "withdrew a Cleat daemon no launch here runs"),
                Err(ControlError::Refused { code, .. }) if matches!(code.as_str(), "denied" | "unknown_publication" | "withdrawn") => {
                    debug!(publication = %id, %code, "a Cleat publication was already withdrawn or taken over");
                }
                Err(error) => warn!(publication = %id, %error, "withdrawing a Cleat publication failed; retrying next pass"),
            }
        }
        for (id, daemon) in carried {
            let socket = match sockets.socket(daemon).await {
                Ok(socket) => socket,
                Err(error) => {
                    warn!(publication = %id, %error, "a Cleat daemon has no local socket to publish yet");
                    continue;
                }
            };
            match held.get(&id) {
                Some(published) if *published == socket => continue,
                // Tender keeps a live publication's socket: a new one replaces it by withdrawal.
                Some(_) => {
                    if let Err(error) = control.withdraw(&id).await {
                        warn!(publication = %id, %error, "withdrawing a Cleat daemon's earlier socket failed; retrying next pass");
                        continue;
                    }
                }
                None => {}
            }
            let request = PublishEndpoint {
                id: id.clone(),
                label: Label(daemon.label().to_owned()),
                display: daemon.display.clone(),
                endpoint: socket,
                audience: None,
            };
            match control.publish(&request).await {
                Ok(publication) => {
                    info!(publication = %publication.id, availability = ?publication.availability, "published a Cleat daemon")
                }
                Err(error) => warn!(publication = %id, %error, "publishing a Cleat daemon failed; retrying next pass"),
            }
        }
    }
}

/// This instance's own live publications of Cleat daemons, in vessel scopes and its own, and of
/// vessels' Fearnought servers, with their sockets.
fn own_publications(entries: Vec<PublicationEntry>, instance: &Scope) -> BTreeMap<PublicationId, PathBuf> {
    entries
        .into_iter()
        .filter_map(|PublicationEntry { publication, endpoint }| {
            let Publication { id, label, availability, .. } = publication;
            let cleat =
                label.0 == CLEAT_PUBLICATION_LABEL && (id.scope.is_vessel() || id.scope == *instance) && id.name.starts_with("cleat/");
            let server = label.0 == AGENT_VIEW_PUBLICATION_LABEL && id.scope.is_vessel() && id.name == FEARNOUGHT_PUBLICATION_NAME;
            ((cleat || server) && availability != Availability::Withdrawn).then_some((id, endpoint?))
        })
        .collect()
}

/// Publishes this home's Cleat daemons and Fearnought servers as their launches change, as
/// environments are registered and as Tender comes and goes.
pub(super) fn spawn_cleat_publisher(state: Arc<ControllerRuntimeState>, publisher: Arc<CleatPublisher>) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("cleat publications"), async move {
        let reads = state.daemon.lifecycle_reads();
        let (changes, feeder_changes) = match (reads.terminals(TerminalsOnly::POOL_DAEMONS), reads.feeders()) {
            (Ok(terminals), Ok(feeders)) => (terminals.changes(), feeders.changes()),
            (Err(error), _) | (_, Err(error)) => {
                return warn!(%error, "the launches cannot be followed; no vessel's Cleat daemon or Fearnought server is published")
            }
        };
        let home = reads.terminals(TerminalsOnly::POOL_DAEMONS).map(|terminals| terminals.home().to_owned()).unwrap_or_default();
        let launches = || {
            let terminals = reads.terminals(TerminalsOnly::POOL_DAEMONS)?;
            let feeders = reads.feeders()?;
            let codes = terminals.codes().into_iter().chain(feeders.codes()).collect::<Vec<_>>();
            let unread = reads.unreadable(&codes)?.into_iter().find(|record| record.home == terminals.home());
            let daemons = carried(terminals.live()?.into_iter().filter(TerminalRecord::is_running), &publisher.home);
            Ok((daemons.into_iter().chain(carried_servers(feeders.live()?)).collect(), unread))
        };
        let registered = state.environment_registered.subscribe();
        follow(&publisher, &home, launches, changes, feeder_changes, registered, &state).await
    }))
}

/// Passes once, then again at each terminal or feeder launch change at this home, each
/// environment registered (a pass before a provisioned environment's handle is back after a
/// restart finds no socket for its vessels) and each change to Tender's control socket, until the
/// launches' feeds close.
pub(super) async fn follow(
    publisher: &CleatPublisher,
    home: &str,
    launches: impl Fn() -> Result<(Vec<CarriedDaemon>, Option<UnreadableRecord>), String>,
    mut changes: broadcast::Receiver<RecordChange>,
    mut feeder_changes: broadcast::Receiver<RecordChange>,
    mut registered: watch::Receiver<()>,
    sockets: &dyn CleatSockets,
) {
    let (wake, mut woken) = mpsc::unbounded_channel();
    let mut tender = publisher.tender.watch(wake.clone());
    let forward_home = home.to_owned();
    let registrations = wake.clone();
    let feeder_wake = wake.clone();
    let forward = tokio::spawn(async move {
        loop {
            match changes.recv().await {
                Ok(RecordChange::Changed { home: changed, .. }) if changed != forward_home => {}
                Ok(_) | Err(RecvError::Lagged(_)) => drop(wake.send(())),
                Err(RecvError::Closed) => return,
            }
        }
    });
    let feeder_home = home.to_owned();
    let forward_feeders = tokio::spawn(async move {
        loop {
            match feeder_changes.recv().await {
                Ok(RecordChange::Changed { home: changed, .. }) if changed != feeder_home => {}
                Ok(_) | Err(RecvError::Lagged(_)) => drop(feeder_wake.send(())),
                Err(RecvError::Closed) => return,
            }
        }
    });
    registered.mark_unchanged();
    let forward_registrations = tokio::spawn(async move {
        while registered.changed().await.is_ok() {
            let _ = registrations.send(());
        }
    });
    loop {
        if let Some(tender) = tender.as_mut() {
            tender.arm();
        }
        match launches() {
            Ok((carried, unread)) => publisher.pass(&carried, unread.as_ref(), sockets).await,
            Err(error) => warn!(%error, "the launches here could not be read; publications wait for the next change"),
        }
        if woken.recv().await.is_none() {
            break;
        }
        while woken.try_recv().is_ok() {}
    }
    forward.abort();
    forward_feeders.abort();
    forward_registrations.abort();
}
