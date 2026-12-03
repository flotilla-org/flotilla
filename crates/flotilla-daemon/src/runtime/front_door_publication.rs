//! flotillad's HTTP front door, the main socket the one router serves, published through the
//! Tender instance of the account this daemon runs as, under that instance's own scope. A viewer
//! in the Trusted Group gets a Binding to it. A caller relayed through the Binding acts as the
//! user, as one on the socket does: the Trusted Group is the authority.
//!
//! A pass compares the socket with this instance's publication as Tender lists it, so a Tender
//! restart (which withdraws every API publication under a new epoch) is answered by publishing
//! again. A pass runs when Tender's control socket appears or goes.

use std::{path::PathBuf, sync::Arc};

use flotilla_protocol::result_set::{
    front_door_home, front_door_publication_name, FRONT_DOOR_PUBLICATION_LABEL, FRONT_DOOR_PUBLICATION_NAME,
};
use flotilla_store::load_metrics::{attributed, caller};
use tender_types::{api::PublishEndpoint, Availability, Label, PublicationId};
use tokio::{sync::mpsc, task::JoinHandle};
use tracing::{info, warn};

use super::tender_link::TenderLink;

pub(super) struct FrontDoorPublisher {
    tender: TenderLink,
    /// The main socket, which Tender connects to as this daemon's own account.
    socket: PathBuf,
    /// The home this front door serves: this host's node id, which names the publication.
    home: String,
}

impl FrontDoorPublisher {
    pub(super) fn new(tender: TenderLink, socket: PathBuf, home: String) -> Self {
        Self { tender, socket, home }
    }

    /// Publish the socket unless this instance already publishes exactly it.
    pub(super) async fn pass(&self) {
        let (control, instance, listing) = match self.tender.listing().await {
            Ok(found) => found,
            Err(reason) => {
                return self.tender.unreachable(reason);
            }
        };
        self.tender.reachable();
        let id = PublicationId { scope: instance.clone(), name: front_door_publication_name(&self.home) };
        // A front door of this instance under any other name is an old shape: a bare
        // `flotilla/http` from before the name carried the home, or another home's. Withdraw it, so
        // no host keeps a Binding of a door that is no longer the one.
        for stale in listing.publications.iter().filter(|entry| {
            entry.publication.id.scope == instance
                && entry.publication.id != id
                && entry.publication.availability != Availability::Withdrawn
                && is_front_door_name(&entry.publication.id.name)
        }) {
            if let Err(error) = control.withdraw(&stale.publication.id).await {
                warn!(publication = %stale.publication.id, %error, "withdrawing a stale front door failed; retrying next pass");
            }
        }
        let held = listing
            .publications
            .into_iter()
            .find(|entry| entry.publication.id == id && entry.publication.availability != Availability::Withdrawn)
            .and_then(|entry| entry.endpoint);
        match held {
            Some(published) if published == self.socket => return,
            // Tender keeps a live publication's socket: a new one replaces it by withdrawal.
            Some(_) => {
                if let Err(error) = control.withdraw(&id).await {
                    return warn!(publication = %id, %error, "withdrawing the front door's earlier socket failed; retrying next pass");
                }
            }
            None => {}
        }
        let request = PublishEndpoint {
            id: id.clone(),
            label: Label(FRONT_DOOR_PUBLICATION_LABEL.to_owned()),
            display: "flotillad HTTP front door".to_owned(),
            endpoint: self.socket.clone(),
            audience: None,
        };
        match control.publish(&request).await {
            Ok(publication) => {
                info!(publication = %publication.id, availability = ?publication.availability, "published the HTTP front door");
            }
            Err(error) => warn!(publication = %id, %error, "publishing the HTTP front door failed; retrying when Tender changes"),
        }
    }

    /// Passes once, then again at each change to Tender's control socket, until the task is aborted.
    pub(super) async fn follow(&self) {
        let (wake, mut woken) = mpsc::unbounded_channel();
        let mut watch = self.tender.watch(wake);
        loop {
            if let Some(watch) = watch.as_mut() {
                watch.arm();
            }
            self.pass().await;
            if woken.recv().await.is_none() {
                return;
            }
            while woken.try_recv().is_ok() {}
        }
    }
}

/// Whether `name` is a front door's: the bare `flotilla/http` of the old shape, or one that ends
/// with a home.
fn is_front_door_name(name: &str) -> bool {
    name == FRONT_DOOR_PUBLICATION_NAME || front_door_home(name).is_some()
}

pub(super) fn spawn_front_door_publisher(publisher: Arc<FrontDoorPublisher>) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("front door publication"), async move { publisher.follow().await }))
}
