//! flotillad's HTTP front door, the main socket the one router serves, published through the
//! Tender instance of the account this daemon runs as, under that instance's own scope. Its
//! audience is the fleet's homes and every person's instances, as the designation lists them
//! (#4981): only they get a Binding to it, and a change to them publishes it again to the new
//! audience. A caller relayed through the Binding is who the designation says its instance is.
//!
//! A pass compares the socket with this instance's publication as Tender lists it, so a Tender
//! restart (which withdraws every API publication under a new epoch) is answered by publishing
//! again. A pass runs when Tender's control socket appears or goes. Several daemons of one account
//! share its Tender, each publishing its own home's door; a daemon withdraws only its own, as a
//! clean stop does, and the retired names of its door: the bare `flotilla/http`, and its home's
//! `flotilla/http/<home>` from before the name carried the fleet (#4980).

use std::{collections::BTreeSet, path::PathBuf, sync::Arc};

use flotilla_protocol::result_set::{front_door_publication_name, FRONT_DOOR_PUBLICATION_LABEL, FRONT_DOOR_PUBLICATION_NAME};
use flotilla_store::load_metrics::{attributed, caller};
use futures::StreamExt;
use tender_types::{
    api::{PublicationList, PublishEndpoint},
    Availability, Fingerprint, Label, PublicationId,
};
use tokio::{
    sync::{mpsc, Mutex},
    task::JoinHandle,
};
use tracing::{info, warn};

use super::{
    tender_link::{TenderControl, TenderLink},
    ProcessComponent,
};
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
    /// Set by a clean stop, which withdraws the door; held across a pass, so none publishes after.
    stopped: Mutex<bool>,
}

impl FrontDoorPublisher {
    pub(super) fn new(tender: TenderLink, socket: PathBuf, fleet: String, home: String, members: FleetMembers) -> Self {
        Self { tender, socket, fleet, home, members, stopped: Mutex::new(false) }
    }

    /// Publish the socket to the fleet's members unless this instance already publishes exactly
    /// that.
    pub(super) async fn pass(&self) {
        let stopped = self.stopped.lock().await;
        if *stopped {
            return;
        }
        let (control, instance, listing) = match self.tender.listing().await {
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
        let audience = match self.members.audience().await {
            Ok(audience) => audience,
            Err(reason) => return warn!(publication = %id, %reason, "the HTTP front door's audience is unknown; retrying when it changes"),
        };
        // Tender narrows a requested audience to the Trusted Group: the door is published as it
        // should be when what it holds is that narrowing. Whether Tender counts this instance, which
        // a home's designation lists, is its own affair: the comparison leaves it out.
        let own = instance.owner();
        let (held, reaches) = match self.held_and_reaching(&control, &id, listing, own.as_ref(), audience.as_ref()).await {
            Ok(found) => found,
            Err(error) => return warn!(publication = %id, %error, "listing the Trusted Group failed; retrying when Tender changes"),
        };
        match held {
            Some((published, held)) if published == self.socket && reaches.as_ref().is_none_or(|reaches| *reaches == held) => return,
            // Tender keeps a live publication's audience: a new one replaces it by withdrawal.
            Some((published, _)) if published == self.socket => match control.withdraw(&id).await {
                Ok(()) => info!(publication = %id, "withdrew the front door to publish it to the fleet's members as they now are"),
                Err(error) => {
                    return warn!(publication = %id, %error, "withdrawing the front door for its new audience failed; retrying next pass");
                }
            },
            // Tender keeps a live publication's socket: a new one replaces it by withdrawal.
            Some((earlier, _)) => match control.withdraw(&id).await {
                Ok(()) => info!(publication = %id, earlier = %earlier.display(), "withdrew the front door's earlier socket"),
                Err(error) => {
                    return warn!(publication = %id, %error, "withdrawing the front door's earlier socket failed; retrying next pass");
                }
            },
            None => {}
        }
        let request = PublishEndpoint {
            id: id.clone(),
            label: Label(FRONT_DOOR_PUBLICATION_LABEL.to_owned()),
            display: "flotillad HTTP front door".to_owned(),
            endpoint: self.socket.clone(),
            audience,
        };
        match control.publish(&request).await {
            Ok(publication) => {
                info!(publication = %publication.id, availability = ?publication.availability, "published the HTTP front door");
            }
            Err(error) => warn!(publication = %id, %error, "publishing the HTTP front door failed; retrying when Tender changes"),
        }
    }

    /// The door as `listing` holds it (its socket and audience, this instance left out), and whom
    /// `requested` reaches in the Trusted Group. A member trusted or untrusted while the listing is
    /// read moves both: the Trusted Group is read on both sides of the listing, and the listing again
    /// until the two agree, so the pair is of one moment.
    async fn held_and_reaching(
        &self,
        control: &TenderControl,
        id: &PublicationId,
        mut listing: PublicationList,
        own: Option<&Fingerprint>,
        requested: Option<&BTreeSet<Fingerprint>>,
    ) -> Result<(Option<(PathBuf, BTreeSet<Fingerprint>)>, Option<BTreeSet<Fingerprint>>), String> {
        let trusted = || async {
            let members = control.trusted().await.map_err(|error| error.to_string())?;
            Ok::<_, String>(
                members.into_iter().map(|member| member.fingerprint).filter(|member| Some(member) != own).collect::<BTreeSet<_>>(),
            )
        };
        let mut reaching = None;
        if requested.is_some() {
            for _ in 0..3 {
                let before = trusted().await?;
                listing = control.publications().await.map_err(|error| error.to_string())?;
                let after = trusted().await?;
                let stable = before == after;
                reaching = Some(after);
                if stable {
                    break;
                }
            }
        }
        let held = listing
            .publications
            .into_iter()
            .find(|entry| entry.publication.id == *id && entry.publication.availability != Availability::Withdrawn)
            .and_then(|entry| {
                let held = entry.publication.audience.into_iter().filter(|member| Some(member) != own).collect::<BTreeSet<_>>();
                Some((entry.endpoint?, held))
            });
        let reaches =
            requested.zip(reaching).map(|(requested, trusted)| trusted.into_iter().filter(|member| requested.contains(member)).collect());
        Ok((held, reaches))
    }

    /// Withdraw the door, if this instance publishes this daemon's socket as it, and publish it no more.
    async fn withdraw(&self) {
        let mut stopped = self.stopped.lock().await;
        *stopped = true;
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
