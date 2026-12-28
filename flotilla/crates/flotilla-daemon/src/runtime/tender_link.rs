//! The account's Tender instance as flotillad's publishers share it: its control API, the
//! host condition saying it cannot be reached, a watch on its control socket appearing or going, and
//! the one way a publication is made for the fleet's members and kept to them. A Tender restart
//! withdraws every API publication, so each publisher passes again when the watch fires.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Mutex,
};

use flotilla_resources::{ConditionValue, HostCondition};
pub(crate) use tender_client::{ControlError, TenderControl, TenderWatch};
use tender_types::{
    api::{PublicationEntry, PublicationList, PublishEndpoint},
    paths::control_socket,
    Fingerprint, Publication, PublicationId, Scope,
};
use tokio::sync::mpsc;
use tracing::{info, warn};

use super::health::RuntimeHealth;

/// The host condition saying why nothing is published, present only while Tender is unreachable.
pub(super) const TENDER_CONDITION_TYPE: &str = "Tender";

/// Where this daemon's account runs Tender, and the host's diagnostics its absence is reported to.
pub(super) struct TenderLink {
    /// The Tender runtime directory of this daemon's account, or why there is none.
    runtime: Result<PathBuf, String>,
    health: RuntimeHealth,
    /// What this link last published each identity to.
    published: Mutex<BTreeMap<PublicationId, Published>>,
}

/// Shim `tender-without-audience`: one publication as this link made it. A Tender that cannot
/// change an audience in place does not list the one requested either, so what was asked of it is
/// known to its writer alone. Tender's run (its epoch) and the generation name the publication.
struct Published {
    epoch: String,
    generation: u64,
    audience: BTreeSet<Fingerprint>,
}

impl TenderLink {
    pub(super) fn new(runtime: Result<PathBuf, String>, health: RuntimeHealth) -> Self {
        Self { runtime, health, published: Mutex::default() }
    }

    /// Wakes `wake` whenever Tender's control socket may have appeared or gone; none when the
    /// account has no runtime directory.
    pub(super) fn watch(&self, wake: mpsc::UnboundedSender<()>) -> Option<TenderWatch> {
        self.runtime.as_ref().ok().map(|runtime| TenderWatch::new(runtime.clone(), wake))
    }

    /// The control API and this instance's own scope.
    pub(super) async fn instance(&self) -> Result<(TenderControl, Scope), String> {
        let runtime = self.runtime.as_ref().map_err(|reason| format!("no Tender runtime directory: {reason}"))?;
        let control = TenderControl::open(runtime)?;
        let instance = control.identity().await.map_err(|error| format!("{}: {error}", control_socket(runtime).display()))?;
        Ok((control, Scope::instance(&instance.fingerprint)))
    }

    /// The control API, this instance's own scope and its publications.
    pub(super) async fn listing(&self) -> Result<(TenderControl, Scope, PublicationList), String> {
        let (control, scope) = self.instance().await?;
        let listing = control.publications().await.map_err(|error| format!("listing Tender's publications: {error}"))?;
        let listed: BTreeSet<_> = listing.publications.iter().map(|entry| &entry.publication.id).collect();
        self.published.lock().expect("published lock poisoned").retain(|id, _| listed.contains(id));
        Ok((control, scope, listing))
    }

    /// Publishes `request`, whose audience is the fleet's members; `epoch` is Tender's run, from
    /// its listing.
    pub(super) async fn publish(
        &self,
        control: &TenderControl,
        epoch: &str,
        request: PublishEndpoint,
    ) -> Result<Publication, ControlError> {
        let publication = control.publish(&request).await?;
        if let Some(audience) = request.audience {
            let published = Published { epoch: epoch.to_owned(), generation: publication.generation, audience };
            self.published.lock().expect("published lock poisoned").insert(request.id, published);
        }
        Ok(publication)
    }

    /// Whether this link published `id` in Tender's run `epoch`: a Tender that does not list what a
    /// publication needs was asked for all it needs, if so.
    pub(super) fn made(&self, epoch: &str, id: &PublicationId) -> bool {
        self.published.lock().expect("published lock poisoned").get(id).is_some_and(|published| published.epoch == epoch)
    }

    /// Has `entry`, a live publication of this instance's own, reach `audience` alone. Only the
    /// streams of callers no longer admitted close. A Tender too old for that publishes it again,
    /// which closes them all; there, one this link did not publish itself, such as an earlier run
    /// of this daemon's, is published again too, since whom it was for is not known.
    pub(super) async fn admit(
        &self,
        control: &TenderControl,
        epoch: &str,
        entry: &PublicationEntry,
        audience: &BTreeSet<Fingerprint>,
    ) -> Result<(), ControlError> {
        // One with no endpoint here is another publisher's, whose audience is its own to change.
        let PublicationEntry { publication, endpoint: Some(endpoint), requested_audience, needs_caller } = entry else { return Ok(()) };
        let id = &publication.id;
        let current = requested_audience.as_ref() == Some(audience)
            || self.published.lock().expect("published lock poisoned").get(id).is_some_and(|published| {
                requested_audience.is_none()
                    && published.epoch == epoch
                    && published.generation == publication.generation
                    && published.audience == *audience
            });
        if current {
            return Ok(());
        }
        if control.set_audience(id, audience).await?.is_some() {
            info!(publication = %id, members = audience.len(), "changed a publication's audience to the fleet's members as they now are");
            return Ok(());
        }
        control.withdraw(id).await?;
        let request = PublishEndpoint {
            id: id.clone(),
            label: publication.label.clone(),
            display: publication.display.clone(),
            endpoint: endpoint.clone(),
            audience: Some(audience.clone()),
            needs_caller: *needs_caller,
        };
        self.publish(control, epoch, request).await?;
        info!(publication = %id, "published again to the fleet's members as they now are: this Tender cannot change an audience in place");
        Ok(())
    }

    pub(super) fn unreachable(&self, reason: String) {
        let message = format!("no Tender instance reachable, so nothing is published through it: {reason}");
        let mut failures = self.health.failures.lock().expect("runtime health lock poisoned");
        if failures.get(TENDER_CONDITION_TYPE).is_some_and(|held| held.message == message) {
            return;
        }
        warn!(%reason, "no Tender instance reachable; nothing is published through it");
        let condition = HostCondition::builder()
            .condition_type(TENDER_CONDITION_TYPE)
            .value(ConditionValue::False)
            .reason("TenderUnreachable")
            .message(message)
            .observed_at(flotilla_resources::clock::now())
            // Vessels run and attach through flotilla without it.
            .blocks_readiness(false)
            .blocks_forge_observation(false)
            .build();
        failures.insert(TENDER_CONDITION_TYPE.to_owned(), condition);
        drop(failures);
        self.health.heartbeat_now.notify_one();
    }

    pub(super) fn reachable(&self) {
        if self.health.failures.lock().expect("runtime health lock poisoned").remove(TENDER_CONDITION_TYPE).is_some() {
            info!("a Tender instance answers again; publishing");
            self.health.heartbeat_now.notify_one();
        }
    }
}
