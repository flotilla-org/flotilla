//! A home's Tender being on the fleet's hub, where the designation names one (rigging#123). Tender
//! tells the hub itself whom it accepts, which is whom it trusts. While the designation can't be
//! read, or lists no home, Tender stays as it is.
//!
//! A pass runs as the designation or this account's Tender changes.

use flotilla_store::load_metrics::{attributed, caller};
use futures::StreamExt;
use tokio::{sync::mpsc, task::JoinHandle};
use tracing::warn;

use super::tender_link::TenderLink;
use crate::fleet_members::FleetMembers;

async fn pass(tender: &TenderLink, members: &FleetMembers) -> Result<(), String> {
    let (control, scope) = tender.instance().await?;
    let own = scope.owner().ok_or("this host's Tender has no instance")?;
    match members.hub(&own).await? {
        Some(hub) => control.set_hub(&hub).await.map_err(|error| format!("this host's Tender does not take the fleet's hub: {error}")),
        // A Tender from before hubs is on none.
        None => match control.hub().await {
            Ok(Some(_)) => control.leave_hub().await.map_err(|error| format!("this host's Tender is still on a hub: {error}")),
            _ => Ok(()),
        },
    }
}

async fn follow(tender: TenderLink, members: FleetMembers) {
    let (wake, mut woken) = mpsc::unbounded_channel();
    let mut watch = tender.watch(wake.clone());
    let mut changes = match members.changes().await {
        Ok(changes) => changes,
        Err(reason) => return warn!(%reason, "this host's Tender does not follow the fleet's hub"),
    };
    loop {
        if let Some(watch) = watch.as_mut() {
            watch.arm();
        }
        if let Err(reason) = pass(&tender, &members).await {
            tracing::debug!(%reason, "the fleet's hub is as it was last set");
        }
        tokio::select! {
            changed = changes.next() => if changed.is_none() { return },
            tender = woken.recv() => if tender.is_none() { return },
        }
        while woken.try_recv().is_ok() {}
    }
}

/// Has this account's Tender be a home on the fleet's hub until the task is aborted.
pub(super) fn spawn_fleet_hub(tender: TenderLink, members: FleetMembers) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("fleet hub"), follow(tender, members)))
}
