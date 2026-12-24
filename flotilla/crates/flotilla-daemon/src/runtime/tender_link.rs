//! The account's Tender instance as flotillad's publishers share it: its control API, the
//! host condition saying it cannot be reached, and a watch on its control socket appearing or
//! going. A Tender restart withdraws every API publication, so each publisher passes again when
//! the watch fires.

use std::path::PathBuf;

use flotilla_resources::{ConditionValue, HostCondition};
pub(crate) use tender_client::{ControlError, TenderControl, TenderWatch};
use tender_types::{api::PublicationList, paths::control_socket, Scope};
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
}

impl TenderLink {
    pub(super) fn new(runtime: Result<PathBuf, String>, health: RuntimeHealth) -> Self {
        Self { runtime, health }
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
        Ok((control, scope, listing))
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
