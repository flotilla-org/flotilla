//! flotillad's HTTP front door, the main socket the one router serves, published through the
//! Tender instance of the account this daemon runs as, under that instance's own scope. Its
//! audience is the fleet's homes and every person's instances, as the designation lists them
//! (#4981): only they get a Binding to it, and it follows a change to them. A caller relayed through
//! the Binding is who the designation says its instance is. While the designation lists no home the
//! door is published to nobody, and the host is degraded saying so (#5372); while it lists others and
//! not this host's own instance, the host is degraded saying what that stops (#5546).
//!
//! A pass compares the socket with this instance's publication as Tender lists it, so a Tender
//! restart (which withdraws every API publication under a new epoch) is answered by publishing
//! again. A pass runs when Tender's control socket appears or goes. Several daemons of one account
//! share its Tender, each publishing its own home's door; a daemon withdraws only its own, as a
//! clean stop does, and the retired names of its door: the bare `flotilla/http`, and its home's
//! `flotilla/http/<home>` from before the name carried the fleet (#4980).

use std::{path::PathBuf, sync::Arc};

use flotilla_protocol::result_set::{front_door_publication_name, FRONT_DOOR_PUBLICATION_LABEL, FRONT_DOOR_PUBLICATION_NAME};
use flotilla_store::load_metrics::{attributed, caller};
use futures::StreamExt;
use tender_types::{
    api::{PublicationEntry, PublishEndpoint},
    Availability, Fingerprint, Label, Publication, PublicationId,
};
use tokio::{
    sync::{mpsc, Mutex},
    task::JoinHandle,
};
use tracing::{info, warn};

use super::{health::RuntimeHealth, tender_link::TenderLink, ProcessComponent};
use crate::fleet_members::FleetMembers;

pub(super) struct FrontDoorPublisher {
    tender: TenderLink,
    /// The main socket, which Tender connects to as this daemon's own account.
    socket: PathBuf,
    /// The fleet this host belongs to, as `daemon.toml` names it, and the home this front door
    /// serves (this host's node id): together they name the publication.
    fleet: String,
    home: String,
    /// The fleet's members, whom the door is published to.
    members: FleetMembers,
    /// Where a designation listing no home, or not this host, is reported.
    health: RuntimeHealth,
    /// Held across a pass, so passes and the stop take turns.
    turn: Mutex<Turn>,
}

/// What one pass leaves the next.
#[derive(Default)]
struct Turn {
    /// Set by a clean stop, which withdraws the door, so no pass publishes after.
    stopped: bool,
    /// The instance this host publishes through, as Tender last said: known still while Tender is
    /// out of reach.
    own: Option<Fingerprint>,
}

impl FrontDoorPublisher {
    pub(super) fn new(
        tender: TenderLink,
        socket: PathBuf,
        fleet: String,
        home: String,
        members: FleetMembers,
        health: RuntimeHealth,
    ) -> Self {
        Self { tender, socket, fleet, home, members, health, turn: Mutex::default() }
    }

    /// Publish the socket to the fleet's members unless this instance already publishes exactly
    /// that, or withdraw it while the fleet lists no home.
    pub(super) async fn pass(&self) {
        let mut turn = self.turn.lock().await;
        if turn.stopped {
            return;
        }
        // Said before Tender is read, so a host without Tender says it too.
        self.report_unlisted(turn.own.as_ref()).await;
        let listed = self.tender.listing().await;
        if let Ok((_, instance, _)) = &listed {
            let own = instance.owner();
            if turn.own != own {
                turn.own = own;
                self.members.tell_instance(turn.own.as_ref());
                self.report_unlisted(turn.own.as_ref()).await;
            }
        }
        let audience = self.members.audience().await;
        let (control, instance, listing) = match listed {
            Ok(found) => found,
            Err(reason) => {
                return self.tender.unreachable(reason);
            }
        };
        self.tender.reachable();
        let id = PublicationId { scope: instance.clone(), name: front_door_publication_name(&self.fleet, &self.home) };
        // Shim `retired-front-door-names`: the bare `flotilla/http`, from before the name carried
        // the home, and `flotilla/http/<home>`, from before it carried the fleet (#4980), are the old
        // shapes: no host should keep a Binding of them. Another home's door is another daemon's,
        // live or not.
        let unfleeted = format!("{FRONT_DOOR_PUBLICATION_NAME}/{}", self.home);
        for retired in listing.publications.iter().filter(|entry| {
            entry.publication.id.scope == instance
                && (entry.publication.id.name == FRONT_DOOR_PUBLICATION_NAME || entry.publication.id.name == unfleeted)
                && entry.publication.availability != Availability::Withdrawn
        }) {
            match control.withdraw(&retired.publication.id).await {
                Ok(()) => info!(publication = %retired.publication.id, "withdrew a retired name of the front door"),
                Err(error) => {
                    warn!(publication = %retired.publication.id, %error, "withdrawing a retired name of the front door failed; retrying next pass")
                }
            }
        }
        let audience = match audience {
            Ok(Ok(mut members)) => {
                // Only until the roster is back: they may give it, and nothing else.
                if self.members.takes_back().await.unwrap_or(false) {
                    match control.trusted().await {
                        Ok(trusted) => members.extend(trusted.into_iter().map(|member| member.fingerprint)),
                        Err(error) => {
                            warn!(%error, "this host's Tender did not list whom it trusts, so nobody new can give the fleet's people back")
                        }
                    }
                }
                members
            }
            Ok(Err(none)) => {
                let held =
                    |entry: &PublicationEntry| entry.publication.id == id && entry.publication.availability != Availability::Withdrawn;
                if listing.publications.iter().any(held) {
                    match control.withdraw(&id).await {
                        Ok(()) => info!(publication = %id, reason = %none, "withdrew the HTTP front door"),
                        Err(error) => warn!(publication = %id, %error, "withdrawing the HTTP front door failed; retrying next pass"),
                    }
                }
                return;
            }
            Err(reason) => return warn!(publication = %id, %reason, "the HTTP front door's audience is unknown; retrying when it changes"),
        };
        let epoch = listing.epoch;
        let held = listing
            .publications
            .into_iter()
            .find(|entry| entry.publication.id == id && entry.publication.availability != Availability::Withdrawn);
        match held.as_ref().and_then(|entry| Some((entry, entry.endpoint.as_ref()?))) {
            // One an earlier build published does not say that this needs its callers named.
            Some((entry, published)) if *published == self.socket && (entry.needs_caller || self.tender.made(&epoch, &id)) => {
                if let Err(error) = self.tender.admit(&control, &epoch, entry, &audience).await {
                    warn!(publication = %id, %error, "changing the front door's audience failed; retrying next pass");
                }
                return;
            }
            // Tender keeps a live publication's socket and what it needs: a new one replaces it by
            // withdrawal.
            Some((_, earlier)) => match control.withdraw(&id).await {
                Ok(()) => info!(publication = %id, earlier = %earlier.display(), "withdrew the front door's earlier publication"),
                Err(error) => {
                    return warn!(publication = %id, %error, "withdrawing the front door's earlier publication failed; retrying next pass");
                }
            },
            None => {}
        }
        let request = PublishEndpoint {
            id: id.clone(),
            label: Label(FRONT_DOOR_PUBLICATION_LABEL.to_owned()),
            display: "flotillad HTTP front door".to_owned(),
            endpoint: self.socket.clone(),
            audience: Some(audience),
            // A connection with no caller is taken for this machine's own (`server/tender_callers.rs`).
            needs_caller: true,
        };
        match self.tender.publish(&control, &epoch, request).await {
            Ok(Publication { unnamed: Some(cause), .. }) => {
                warn!(publication = %id, "this host's Tender refuses every connection to the HTTP front door, as it can't name their callers: {cause}")
            }
            Ok(publication) => {
                info!(publication = %publication.id, availability = ?publication.availability, "published the HTTP front door")
            }
            Err(error) => warn!(publication = %id, %error, "publishing the HTTP front door failed; retrying when Tender changes"),
        }
    }

    /// Reports what the designation leaves out that this host needs, whose own instance is `own`. A
    /// designation that cannot be read leaves what is reported.
    async fn report_unlisted(&self, own: Option<&Fingerprint>) {
        if let Ok(unlisted) = self.members.unlisted(own).await {
            self.health.report_unlisted(unlisted.as_ref());
        }
    }

    /// Withdraw the door, if this instance publishes this daemon's socket as it, and publish it no more.
    async fn withdraw(&self) {
        let mut turn = self.turn.lock().await;
        turn.stopped = true;
        let (control, instance, listing) = match self.tender.listing().await {
            Ok(found) => found,
            Err(reason) => return warn!(%reason, "the HTTP front door is not withdrawn: no Tender instance answers"),
        };
        let id = PublicationId { scope: instance, name: front_door_publication_name(&self.fleet, &self.home) };
        let held = listing.publications.iter().any(|entry| {
            entry.publication.id == id
                && entry.publication.availability != Availability::Withdrawn
                && entry.endpoint.as_deref() == Some(self.socket.as_path())
        });
        if !held {
            return;
        }
        match control.withdraw(&id).await {
            Ok(()) => info!(publication = %id, "withdrew the HTTP front door: the daemon stops"),
            Err(error) => warn!(publication = %id, %error, "withdrawing the HTTP front door failed"),
        }
    }

    /// Passes once, then again at each change to Tender's control socket or to the fleet's
    /// designation, until the task is aborted.
    pub(super) async fn follow(&self) {
        let (wake, mut woken) = mpsc::unbounded_channel();
        let mut watch = self.tender.watch(wake.clone());
        let designation = match self.members.changes().await {
            Ok(mut changes) => Some(tokio::spawn(async move {
                while changes.next().await.is_some() {
                    if wake.send(()).is_err() {
                        return;
                    }
                }
            })),
            Err(reason) => {
                warn!(%reason, "the HTTP front door does not follow the fleet's members; it follows Tender alone");
                None
            }
        };
        let _designation = designation.map(AbortOnDrop);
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

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[async_trait::async_trait]
impl ProcessComponent for FrontDoorPublisher {
    async fn stop(&self) {
        self.withdraw().await;
    }
}

pub(super) fn spawn_front_door_publisher(publisher: Arc<FrontDoorPublisher>) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("front door publication"), async move { publisher.follow().await }))
}
