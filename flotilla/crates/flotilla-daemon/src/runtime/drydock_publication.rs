//! The scope of a drydockd's publication that `daemon.toml` leaves out: this host's Tender
//! instance's own, which Tender alone knows. Asked once, when the daemon starts.

use std::{path::PathBuf, time::Duration};

use flotilla_config::drydock::DrydockConfig;
use flotilla_resources::{ConditionValue, HostCondition, DRYDOCKD_CONDITION_PREFIX};
use tender_types::Scope;
use tokio::sync::mpsc;
use tracing::warn;

use super::tender_link::{TenderControl, TenderWatch};

/// How long a start waits for a Tender that is itself starting.
const TENDER_ANSWER: Duration = Duration::from_secs(60);

/// Gives every publication without a scope this Tender instance's own. Where Tender does not say
/// which that is, they stay without one, so no drydock kind is placed on their instances, and the
/// host says so with the returned condition.
pub(super) async fn resolve_scopes(drydock: &mut DrydockConfig, tender: &Result<PathBuf, String>) -> Option<HostCondition> {
    let mut unscoped = drydock.drydockd.iter_mut().filter_map(|named| named.publication.as_mut()).filter(|named| named.scope.is_none());
    let first = unscoped.next()?;
    match own_scope(tender).await {
        Ok(scope) => {
            for publication in std::iter::once(first).chain(unscoped) {
                publication.scope = Some(scope.0.clone());
            }
            None
        }
        Err(reason) => {
            warn!(%reason, "Tender did not name its own scope; drydock kinds are not placed on the instances published under it");
            Some(
                HostCondition::builder()
                    .condition_type(format!("{DRYDOCKD_CONDITION_PREFIX}Publication"))
                    .value(ConditionValue::False)
                    .reason("TenderUnreachable")
                    .message(format!(
                        "no Tender named the scope of the drydockd publications without one when this daemon started, \
                         so no drydock kind is placed on their instances: {reason}"
                    ))
                    .observed_at(flotilla_resources::clock::now())
                    .blocks_readiness(false)
                    .blocks_forge_observation(false)
                    .build(),
            )
        }
    }
}

async fn own_scope(tender: &Result<PathBuf, String>) -> Result<Scope, String> {
    let runtime = tender.as_ref().map_err(Clone::clone)?;
    let control = TenderControl::open(runtime)?;
    let (wake, mut woken) = mpsc::unbounded_channel();
    let mut watch = TenderWatch::new(runtime.clone(), wake);
    let mut reason = String::new();
    let answered = async {
        loop {
            // Before the look, so that no start of Tender falls between the two.
            watch.arm();
            match control.identity().await {
                Ok(instance) => return Some(Scope::instance(&instance.fingerprint)),
                Err(error) => reason = error.to_string(),
            }
            woken.recv().await?;
            while woken.try_recv().is_ok() {}
        }
    };
    let answered = tokio::time::timeout(TENDER_ANSWER, answered).await;
    answered.ok().flatten().ok_or_else(|| format!("no answer within {}s: {reason}", TENDER_ANSWER.as_secs()))
}
