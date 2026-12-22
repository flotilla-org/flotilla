//! drydockd's API socket, published through the account's Tender to the
//! audience its configuration names, and who is behind each connection Tender
//! makes to it.
//!
//! Tender withdraws what was published through its API when it starts, and
//! its change feed ends when it stops: each end of the feed is answered by
//! publishing again.
use crate::config::Publication;
use drydock_protocol::Caller;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tender_client::{ControlError, TenderControl};
use tender_types::{Availability, Label, PublicationId, Scope, api::PublishEndpoint};

/// How long a call on Tender's control socket may take.
const ANSWER: Duration = Duration::from_secs(10);

/// Who connects from `socket`, a name the client bound for its own end:
/// Tender binds one for each connection it relays, and says whose that is.
/// Any other is refused, as nothing says who it is.
pub(super) async fn caller(tender: &Result<PathBuf, String>, socket: &Path) -> Result<Caller, String> {
    let control = TenderControl::open(tender.as_ref().map_err(Clone::clone)?)?;
    let asked = tokio::time::timeout(ANSWER, control.caller(socket)).await.map_err(|_| "Tender did not answer who it is")?;
    let caller = asked.map_err(|error| error.to_string())?.ok_or("Tender names no caller there")?;
    format!("tender-{}", caller.instance.0).parse().map_err(str::to_owned)
}

pub(super) struct Publisher {
    pub(super) tender: PathBuf,
    pub(super) publication: Publication,
    pub(super) socket: PathBuf,
    pub(super) retry: Duration,
}
impl Publisher {
    /// Publishes, and again whenever Tender starts, until dropped.
    pub(super) async fn follow(&self) {
        let mut said = None;
        loop {
            match self.published().await {
                Ok(()) => {
                    said = None;
                    tracing::info!("Tender stopped; the drydock API is published again when it starts");
                }
                Err(reason) => {
                    if said.as_ref() != Some(&reason) {
                        tracing::warn!(%reason, "the drydock API is not published; trying again");
                    }
                    said = Some(reason);
                }
            }
            tokio::time::sleep(self.retry).await;
        }
    }
    /// Publishes, and returns once Tender's feed ends.
    async fn published(&self) -> Result<(), String> {
        let control = TenderControl::open(&self.tender)?;
        // Opened first, so that no restart falls between the two.
        let mut feed = control.events().await.map_err(|error| error.to_string())?;
        tokio::time::timeout(ANSWER, self.publish(&control)).await.map_err(|_| "Tender did not answer")??;
        while let Ok(Some(_)) = feed.chunk().await {}
        Ok(())
    }
    async fn publish(&self, control: &TenderControl) -> Result<(), String> {
        let said = |error: ControlError| error.to_string();
        let id = self.id(control).await.map_err(said)?;
        // Tender keeps a live publication's socket and audience, and does not
        // tell the audience: one an earlier drydockd left is replaced.
        if self.live(control, &id).await.map_err(said)?.is_some() {
            control.withdraw(&id).await.map_err(said)?;
        }
        let request = PublishEndpoint {
            id,
            label: Label("drydock".into()),
            display: "drydock provider API".into(),
            endpoint: self.socket.clone(),
            audience: Some(self.publication.audience.clone()),
        };
        let publication = control.publish(&request).await.map_err(said)?;
        tracing::info!(publication = %publication.id, audience = self.publication.audience.len(), "published the drydock API");
        Ok(())
    }
    /// Withdraws the publication, unless it is of another socket by now.
    pub(super) async fn withdraw(&self) {
        let withdrawn = tokio::time::timeout(ANSWER, async {
            let control = TenderControl::open(&self.tender)?;
            let said = |error: ControlError| error.to_string();
            let id = self.id(&control).await.map_err(said)?;
            if self.live(&control, &id).await.map_err(said)?.as_ref() == Some(&self.socket) {
                control.withdraw(&id).await.map_err(said)?;
            }
            Ok::<_, String>(())
        });
        if let Err(reason) = withdrawn.await.unwrap_or_else(|_| Err("Tender did not answer".into())) {
            tracing::warn!(%reason, "the drydock API's publication is not withdrawn");
        }
    }
    async fn id(&self, control: &TenderControl) -> Result<PublicationId, ControlError> {
        let scope = match &self.publication.scope {
            Some(scope) => Scope(scope.clone()),
            None => Scope::instance(&control.identity().await?.fingerprint),
        };
        Ok(PublicationId { scope, name: self.publication.name.clone() })
    }
    /// The socket this instance publishes as `id` now.
    async fn live(&self, control: &TenderControl, id: &PublicationId) -> Result<Option<PathBuf>, ControlError> {
        let listed = control.publications().await?.publications.into_iter();
        let mut live = listed.filter(|entry| entry.publication.id == *id && entry.publication.availability != Availability::Withdrawn);
        Ok(live.find_map(|entry| entry.endpoint))
    }
}
