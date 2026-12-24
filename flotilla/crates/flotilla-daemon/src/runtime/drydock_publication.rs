//! The scope of a drydockd's publication that `daemon.toml` leaves out: this host's Tender
//! instance's own, which Tender alone knows. Tender may start after this daemon, so the scope is
//! read whenever its control socket changes, and the instances served are named by it from then on.

use std::sync::Arc;

use flotilla_config::drydock::DrydockConfig;
use flotilla_discovery::registry::ProviderRegistry;
use flotilla_resources::{ConditionValue, HostCondition, DRYDOCKD_CONDITION_PREFIX};
use flotilla_store::load_metrics::{attributed, caller};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};
use tracing::{info, warn};

use super::{discovery::observe_provider_advertisements, health::RuntimeHealth, tender_link::TenderLink};

pub(super) struct OwnScope {
    tender: TenderLink,
    health: RuntimeHealth,
    /// What the drydock instances published under it name themselves by.
    scope: watch::Sender<Option<String>>,
    providers: Arc<ProviderRegistry>,
}

/// Whether some publication of `drydock` is under this Tender instance's own scope.
pub(super) fn leaves_scope_out(drydock: &DrydockConfig) -> bool {
    drydock.drydockd.iter().filter_map(|named| named.publication.as_ref()).any(|publication| publication.scope.is_none())
}

impl OwnScope {
    pub(super) fn new(
        tender: TenderLink,
        health: RuntimeHealth,
        scope: watch::Sender<Option<String>>,
        providers: Arc<ProviderRegistry>,
    ) -> Self {
        Self { tender, health, scope, providers }
    }

    /// Reads the scope now, and again whenever Tender's control socket appears or goes.
    pub(super) async fn follow(&self) {
        let (wake, mut woken) = mpsc::unbounded_channel();
        // Held here too, so that a host without a Tender waits rather than ends.
        let mut watch = self.tender.watch(wake.clone());
        loop {
            // Before the look, so that no start of Tender falls between the two.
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

    async fn pass(&self) {
        let condition_type = format!("{DRYDOCKD_CONDITION_PREFIX}Publication");
        match self.tender.instance().await {
            Ok((_, scope)) => {
                if self.scope.send_if_modified(|held| held.replace(scope.0.clone()).as_ref() != Some(&scope.0)) {
                    info!(scope = %scope.0, "drydock instances are published under this Tender instance's own scope");
                    let advertised = observe_provider_advertisements(&self.providers).await;
                    self.health.host_observations.record_provider_advertisements(advertised).await;
                    self.health.failures.lock().expect("runtime health lock poisoned").remove(&condition_type);
                    self.health.heartbeat_now.notify_one();
                }
            }
            // A scope once read stands: an instance keeps its identity while it is down.
            Err(_) if self.scope.borrow().is_some() => {}
            Err(reason) => {
                warn!(%reason, "Tender has not named its own scope; no drydock kind is placed on the instances published under it");
                let condition = HostCondition::builder()
                    .condition_type(condition_type.clone())
                    .value(ConditionValue::False)
                    .reason("TenderUnreachable")
                    .message(format!(
                        "no Tender names the scope of the drydockd publications without one, \
                         so no drydock kind is placed on their instances until it answers: {reason}"
                    ))
                    .observed_at(flotilla_resources::clock::now())
                    .blocks_readiness(false)
                    .blocks_forge_observation(false)
                    .build();
                self.health.failures.lock().expect("runtime health lock poisoned").insert(condition_type, condition);
                self.health.heartbeat_now.notify_one();
            }
        }
    }
}

pub(super) fn spawn_own_scope(own: Arc<OwnScope>) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("drydock publication scope"), async move { own.follow().await }))
}
