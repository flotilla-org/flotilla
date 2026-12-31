//! This home's Tender trusting the devices of its fleet's people, as the fleet's Muster roster has
//! them (#5370). A device that appears there is trusted here without anyone pairing it, and one that
//! goes is no longer: its links close at once. A member Muster never listed, such as a home or one
//! someone paired by hand, is left alone, and so is everyone while this home can't read the roster.
//!
//! A pass runs as the fleet's people, its homes or this account's Tender change.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_muster::{FleetHome, People};
use flotilla_store::load_metrics::{attributed, caller};
use futures::StreamExt;
use tender_types::{api::TrustedInstance, Fingerprint, PublicKey};
use tokio::{sync::mpsc, task::JoinHandle};
use tracing::{debug, info, warn};

use super::tender_link::TenderLink;
use crate::fleet_members::FleetMembers;

pub(super) struct PeopleTrust {
    tender: TenderLink,
    members: FleetMembers,
    people: Arc<People>,
}

impl PeopleTrust {
    pub(super) fn new(tender: TenderLink, members: FleetMembers, people: Arc<People>) -> Self {
        Self { tender, members, people }
    }

    pub(super) async fn pass(&self) -> Result<(), String> {
        let homes = match self.members.designation().await? {
            Ok(designation) => designation.homes,
            // With no home listed, nobody says whose devices these are.
            Err(_) => return Ok(()),
        };
        let (control, _) = self.tender.instance().await?;
        let own = control.identity().await.map_err(|error| error.to_string())?;
        let trusted = control.trusted().await.map_err(|error| format!("Tender did not list whom it trusts: {error}"))?;
        let trusted: BTreeMap<_, _> = trusted.into_iter().map(|member| (member.fingerprint.0, member.instance)).collect();
        let home = |fingerprint: &String| {
            let (name, key) = match trusted.get(fingerprint) {
                Some(member) => (member.name.clone(), &member.key),
                None if *fingerprint == own.fingerprint.0 => (String::new(), &own.key),
                None => return None,
            };
            Some(FleetHome { name, key: key.0.clone() })
        };
        self.people.tell_homes(homes.iter().filter_map(home).collect());
        let keys = self.people.keys();
        for (fingerprint, (key, name)) in keys.wanted {
            if fingerprint == own.fingerprint.0 || trusted.contains_key(&fingerprint) {
                continue;
            }
            let Some(key) = key.to_string().strip_prefix("ed25519:").map(|key| PublicKey(key.to_owned())) else { continue };
            match control.trust(&TrustedInstance { key, name: name.clone(), route: None }).await {
                Ok(_) => info!(%name, %fingerprint, "trusted a device of someone in the fleet"),
                Err(error) => warn!(%name, %fingerprint, %error, "a device of someone in the fleet is not trusted"),
            }
        }
        for fingerprint in keys.gone {
            if fingerprint == own.fingerprint.0 || homes.contains(&fingerprint) || !trusted.contains_key(&fingerprint) {
                continue;
            }
            match control.untrust(&Fingerprint(fingerprint.clone())).await {
                Ok(_) => info!(%fingerprint, "stopped trusting a device that is nobody's in the fleet any more"),
                Err(error) => warn!(%fingerprint, %error, "a device that is nobody's in the fleet any more is still trusted"),
            }
        }
        Ok(())
    }

    async fn follow(&self) {
        let (wake, mut woken) = mpsc::unbounded_channel();
        let mut watch = self.tender.watch(wake.clone());
        let mut changes = match self.members.changes().await {
            Ok(changes) => changes,
            Err(reason) => return warn!(%reason, "Tender's trust does not follow the fleet's people"),
        };
        loop {
            if let Some(watch) = watch.as_mut() {
                watch.arm();
            }
            if let Err(reason) = self.pass().await {
                debug!(%reason, "Tender's trust was not compared with the fleet's people");
            }
            tokio::select! {
                changed = changes.next() => if changed.is_none() { return },
                tender = woken.recv() => if tender.is_none() { return },
            }
            while woken.try_recv().is_ok() {}
        }
    }
}

/// Has this account's Tender trust the fleet's people's devices until the task is aborted.
pub(super) fn spawn_people_trust(trust: PeopleTrust) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("people trust"), async move { trust.follow().await }))
}

/// Keeps what this home's charter says of its people known, for whatever names a person, until the
/// task is aborted.
pub(super) fn spawn_charter_reading(members: FleetMembers) -> JoinHandle<()> {
    let read = async move {
        let mut changes = match members.changes().await {
            Ok(changes) => changes,
            Err(reason) => return warn!(%reason, "the fleet's people go by the charter as it was read last"),
        };
        loop {
            if let Err(reason) = members.take_charter().await {
                warn!(%reason, "the fleet's people go by the charter as it was read last");
            }
            if changes.next().await.is_none() {
                return;
            }
        }
    };
    tokio::spawn(attributed(caller("fleet charter"), read))
}
