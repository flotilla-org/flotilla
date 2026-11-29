//! Each vessel's Cleat daemon, published through the Tender instance of the account this daemon
//! runs as (#4401), and each daemon of the sessions here in no vessel, under that instance's own
//! scope. A pass compares the daemons this home's launches run with this instance's own `cleat`
//! publications as Tender lists them, so a Tender restart (which withdraws every API publication
//! under a new epoch) and a vessel that ended or left here are settled alike. A pass runs when a
//! launch here changes, when an environment's handle is registered, and when Tender's control
//! socket appears or goes.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_protocol::result_set::{CleatEndpoint, CLEAT_PUBLICATION_LABEL};
use flotilla_resources::terminal_records::{TerminalChange, TerminalRecord};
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

/// One Cleat daemon a launch here runs, and the generation that holds its sessions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CarriedDaemon {
    /// The Vessel resource it runs for; none for sessions in no vessel, which this instance
    /// publishes under its own scope.
    pub vessel: Option<String>,
    pub name: String,
    pub display: String,
    pub endpoint: CleatEndpoint,
    pub environment: String,
}

impl CarriedDaemon {
    /// Its publication's identity, given this instance's own scope.
    pub fn id(&self, instance: &Scope) -> PublicationId {
        let scope = self.vessel.as_ref().map_or_else(|| instance.clone(), |vessel| Scope(self.endpoint.publication(vessel).scope));
        PublicationId { scope, name: self.name.clone() }
    }
}

/// The daemons the running launches at `host` in `records` name, one per vessel (or none) and
/// logical daemon: the newest launch's generation, which is the one a handover moved its
/// sessions to.
pub(super) fn carried(records: impl IntoIterator<Item = TerminalRecord>, host: &str) -> Vec<CarriedDaemon> {
    let mut newest = BTreeMap::<(Option<String>, String), (u64, CarriedDaemon)>::new();
    for record in records {
        let Some(endpoint) = record.cleat_endpoint() else { continue };
        let (name, display) = match &record.vessel {
            Some(vessel) => (endpoint.publication(vessel).name, format!("Cleat daemon {} of vessel {vessel}", endpoint.logical_daemon())),
            None => (endpoint.host_publication_name(host), format!("Cleat daemon {} of {host}'s sessions", endpoint.logical_daemon())),
        };
        let key = (record.vessel.clone(), name.clone());
        let launch = record.launch_number();
        if newest.get(&key).is_some_and(|(held, _)| *held >= launch) {
            continue;
        }
        let daemon = CarriedDaemon { vessel: record.vessel.clone(), name, display, endpoint, environment: record.environment.clone() };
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
        let guest = daemon.endpoint.socket();
        if daemon.environment == self.host_direct_environment_name {
            return Ok(guest);
        }
        let access = match (self.ssh_host.get(&daemon.environment), &daemon.vessel) {
            (Some(profile), Some(vessel)) => Some(self.vessel_access(profile, vessel).await?),
            (Some(_), None) => return Err("an SSH host's sessions are reached through their vessels".to_owned()),
            (None, _) => None,
        };
        let agent = self.vessel_agent(&daemon.environment, access.as_deref()).await?;
        agent.cleat_socket(daemon.endpoint.logical_daemon(), &guest).await
    }
}

pub(super) struct CleatPublisher {
    tender: TenderLink,
    /// This daemon's host, which names the daemons of its sessions in no vessel.
    host: String,
}

impl CleatPublisher {
    pub(super) fn new(runtime: Result<PathBuf, String>, host: impl Into<String>, health: RuntimeHealth) -> Self {
        Self { tender: TenderLink::new(runtime, health), host: host.into() }
    }

    /// Publish every daemon in `carried` and withdraw this instance's other Cleat publications.
    pub(super) async fn pass(&self, carried: &[CarriedDaemon], sockets: &dyn CleatSockets) {
        let (control, instance, listing) = match self.tender.listing().await {
            Ok(found) => found,
            Err(reason) => return self.tender.unreachable(reason),
        };
        self.tender.reachable();
        let held = own_cleat_publications(listing.publications, &instance);
        let carried = carried.iter().map(|daemon| (daemon.id(&instance), daemon)).collect::<Vec<_>>();
        let wanted = carried.iter().map(|(id, _)| id).collect::<BTreeSet<_>>();
        for id in held.keys().filter(|id| !wanted.contains(id)) {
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
                label: Label(CLEAT_PUBLICATION_LABEL.to_owned()),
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

/// This instance's own live publications of Cleat daemons, in vessel scopes and its own, with
/// their sockets.
fn own_cleat_publications(entries: Vec<PublicationEntry>, instance: &Scope) -> BTreeMap<PublicationId, PathBuf> {
    entries
        .into_iter()
        .filter_map(|PublicationEntry { publication, endpoint }| {
            let Publication { id, label, availability, .. } = publication;
            let ours = label.0 == CLEAT_PUBLICATION_LABEL
                && (id.scope.is_vessel() || id.scope == *instance)
                && id.name.starts_with("cleat/")
                && availability != Availability::Withdrawn;
            ours.then_some((id, endpoint?))
        })
        .collect()
}

/// Publishes this home's Cleat daemons as their launches change, as environments are registered
/// and as Tender comes and goes.
pub(super) fn spawn_cleat_publisher(state: Arc<ControllerRuntimeState>, publisher: Arc<CleatPublisher>) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("cleat publications"), async move {
        let reads = state.daemon.lifecycle_reads();
        let changes = match reads.terminals() {
            Ok(terminals) => terminals.changes(),
            Err(error) => return warn!(%error, "the terminal launches cannot be followed; no vessel's Cleat daemon is published"),
        };
        let home = reads.terminals().map(|terminals| terminals.home().to_owned()).unwrap_or_default();
        let launches = || reads.terminals().and_then(|terminals| terminals.at(terminals.home()));
        let registered = state.environment_registered.subscribe();
        follow(&publisher, &home, launches, changes, registered, &state).await
    }))
}

/// Passes once, then again at each launch change at this home, each environment registered (a
/// pass before a provisioned environment's handle is back after a restart finds no socket for its
/// vessels) and each change to Tender's control socket, until the launches' feed closes.
pub(super) async fn follow(
    publisher: &CleatPublisher,
    home: &str,
    launches: impl Fn() -> Result<Vec<TerminalRecord>, String>,
    mut changes: broadcast::Receiver<TerminalChange>,
    mut registered: watch::Receiver<()>,
    sockets: &dyn CleatSockets,
) {
    let (wake, mut woken) = mpsc::unbounded_channel();
    let mut tender = publisher.tender.watch(wake.clone());
    let forward_home = home.to_owned();
    let registrations = wake.clone();
    let forward = tokio::spawn(async move {
        loop {
            match changes.recv().await {
                Ok(TerminalChange::Changed { home: changed, .. }) if changed != forward_home => {}
                Ok(_) | Err(RecvError::Lagged(_)) => drop(wake.send(())),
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
            Ok(records) => publisher.pass(&carried(records.into_iter().filter(TerminalRecord::is_running), &publisher.host), sockets).await,
            Err(error) => warn!(%error, "the terminal launches here could not be read; Cleat publications wait for the next change"),
        }
        if woken.recv().await.is_none() {
            break;
        }
        while woken.try_recv().is_ok() {}
    }
    forward.abort();
    forward_registrations.abort();
}
