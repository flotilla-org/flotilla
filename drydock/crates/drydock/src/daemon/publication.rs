//! drydockd's API socket, published through the account's Tender to the
//! audience its configuration names, and who is behind each connection Tender
//! makes to it.
//!
//! Tender withdraws what was published through its API when it starts, so a
//! change of its control socket is answered by publishing again.
use crate::config::Publication;
use drydock_protocol::{Caller, OwnPublication, PublicationState};
use std::path::{Path, PathBuf};
use tender_client::{ControlError, TenderControl, TenderWatch};
use tender_types::{
    Availability, Label, PublicationId, Scope, Unnamed,
    api::{PublicationEntry, PublishEndpoint},
};
use tokio::sync::watch;

/// Who connects from `socket`, a name the client bound for its own end:
/// Tender binds one for each connection it relays, and says whose that is.
/// Any other is refused, as nothing says who it is.
pub(super) async fn caller(tender: &Result<PathBuf, String>, socket: &Path) -> Result<Caller, String> {
    let control = TenderControl::open(tender.as_ref().map_err(Clone::clone)?)?;
    let caller = control.caller(socket).await.map_err(|error| error.to_string())?.ok_or("Tender names no caller there")?;
    format!("tender-{}", caller.instance.0).parse().map_err(str::to_owned)
}

pub(super) struct Publisher {
    tender: PathBuf,
    publication: Publication,
    socket: PathBuf,
    /// How the publication stands, for a client that asks: a refusal is seen
    /// nowhere else but in the log.
    stands: watch::Sender<Option<OwnPublication>>,
}
impl Publisher {
    pub(super) fn new(tender: PathBuf, publication: Publication, socket: PathBuf, stands: watch::Sender<Option<OwnPublication>>) -> Self {
        let publisher = Self { tender, publication, socket, stands };
        publisher.stands(&publisher.publication.scope, PublicationState::Pending);
        publisher
    }
    fn stands(&self, scope: &Option<String>, state: PublicationState) {
        let (scope, name) = (scope.clone(), self.publication.name.clone());
        self.stands.send_replace(Some(OwnPublication { scope, name, state }));
    }
    /// Publishes, and again whenever Tender starts, until dropped.
    pub(super) async fn follow(&self) {
        let (wake, mut woken) = tokio::sync::mpsc::unbounded_channel();
        let mut watch = TenderWatch::new(self.tender.clone(), wake);
        let mut published = false;
        let mut scope = self.publication.scope.clone();
        loop {
            // Before the look, so that no start of Tender falls between the two.
            watch.arm();
            match self.publish(published, &mut scope).await {
                Ok(None) => {
                    published = true;
                    self.stands(&scope, PublicationState::Published);
                }
                Ok(Some(cause)) => {
                    published = true;
                    let reason = format!("Tender refuses every connection to it, as it can't name their callers: {cause}");
                    tracing::warn!(%reason, "the drydock API is published to nobody");
                    self.stands(&scope, PublicationState::Failed { reason });
                }
                Err(reason) => {
                    tracing::warn!(%reason, "the drydock API is not published until Tender's control socket changes");
                    self.stands(&scope, PublicationState::Failed { reason });
                }
            }
            if woken.recv().await.is_none() {
                return;
            }
            while woken.try_recv().is_ok() {}
        }
    }
    /// Publishes, unless what this has published already is live still, and says under which scope,
    /// and why Tender refuses its callers if it does.
    async fn publish(&self, published: bool, scope: &mut Option<String>) -> Result<Option<Unnamed>, String> {
        let control = TenderControl::open(&self.tender)?;
        let said = |error: ControlError| error.to_string();
        let id = self.id(&control).await.map_err(said)?;
        *scope = Some(id.scope.0.clone());
        let live = self.live(&control, &id).await.map_err(said)?;
        if let Some(entry) = live.as_ref().filter(|entry| published && entry.endpoint.as_ref() == Some(&self.socket)) {
            return Ok(entry.publication.unnamed);
        }
        // Tender keeps a live publication's socket and audience, and does not
        // tell the audience: one an earlier drydockd left is replaced.
        if live.is_some() {
            control.withdraw(&id).await.map_err(said)?;
        }
        let request = PublishEndpoint {
            id,
            label: Label("drydock".into()),
            display: "drydock provider API".into(),
            endpoint: self.socket.clone(),
            audience: Some(self.publication.audience.clone()),
            // A connection with no caller is taken for this machine's own.
            needs_caller: true,
        };
        let publication = control.publish(&request).await.map_err(said)?;
        tracing::info!(publication = %publication.id, audience = self.publication.audience.len(), "published the drydock API");
        Ok(publication.unnamed)
    }
    /// Withdraws the publication, unless it is of another socket by now.
    pub(super) async fn withdraw(&self) {
        let withdrawn = async {
            let control = TenderControl::open(&self.tender)?;
            let said = |error: ControlError| error.to_string();
            let id = self.id(&control).await.map_err(said)?;
            if self.live(&control, &id).await.map_err(said)?.is_some_and(|entry| entry.endpoint.as_ref() == Some(&self.socket)) {
                control.withdraw(&id).await.map_err(said)?;
            }
            Ok::<_, String>(())
        };
        if let Err(reason) = withdrawn.await {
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
    /// What this instance publishes as `id` now.
    async fn live(&self, control: &TenderControl, id: &PublicationId) -> Result<Option<PublicationEntry>, ControlError> {
        let listed = control.publications().await?.publications.into_iter();
        let mut live = listed.filter(|entry| entry.publication.id == *id && entry.publication.availability != Availability::Withdrawn);
        Ok(live.find(|entry| entry.endpoint.is_some()))
    }
}
