//! Retiring this home's ended convoys (#3108 retirement): the convoy's home is Retire's one
//! writer. It tries an ended convoy when it ends, and again whenever a record of a hold kind
//! naming it is written, so no timer runs. The ended convoys still held here are kept in memory,
//! and a write of a hold kind is mapped to the convoy its record names; when nothing is held,
//! no record is read for it. A dependent deleted outright names nothing any more, so its
//! deletion tries every held convoy. A write of a convoy, at any home, tries the held ones of its
//! project and role, which it may have replaced, and a write of a ConvoyEnsure tries every held one,
//! whose role it may have withdrawn. A rescan of the log, which passes over the entries
//! written since the last pass, tries every ended convoy homed here, as the start does.

use std::{collections::BTreeSet, sync::Arc};

use flotilla_engine_store::{
    follow::Followed,
    views::{ViewRead, Views},
    watch::EngineWatch,
};
use flotilla_provisioning::{
    engine::terminals::holder_vessel,
    stored::{account::AccountBinding, checkout::Checkout, definition::ConvoyEnsureDefinition, environment::Environment},
};
use flotilla_resources::{
    access_delivery::convoy_of_access,
    account_access::requester_parts,
    convoy::{admission::AdmissionDocument, engine::convoy_records},
    AccessDeliverySpec, Clock,
};
use flotilla_schema::{reads, Identity, Kind, KindCode, Timestamp};
use flotilla_state_machines::{
    machines::{
        awaiting_reply::AwaitingReply,
        convoy::{Convoy, ConvoyLabel},
        message::Message,
        vessel::Vessel,
    },
    Resource,
};

use super::convoys::{Convoys, Retirement};

/// The kinds whose writes can retire a convoy: the convoy's own, which ends it and keeps or
/// returns its pr promise, and each other hold's.
fn followed_kinds() -> [KindCode; 9] {
    [
        ConvoyEnsureDefinition::CODE,
        <Resource<Convoy> as Kind>::CODE,
        <Resource<Message> as Kind>::CODE,
        <Resource<AwaitingReply> as Kind>::CODE,
        <Resource<Checkout> as Kind>::CODE,
        <Resource<Vessel> as Kind>::CODE,
        <Resource<Environment> as Kind>::CODE,
        <AccessDeliverySpec as Kind>::CODE,
        <Resource<AccountBinding> as Kind>::CODE,
    ]
}

/// Retires this home's convoys as they end and as their holds release, from the store's log.
/// Every ended convoy homed here is tried once at the start.
pub fn follow(convoys: Arc<Convoys>, clock: Arc<dyn Clock>) -> Result<tokio::task::JoinHandle<()>, String> {
    let caller = reads::caller(FOLLOWER);
    let service = convoys.service();
    let mut watch = EngineWatch::start(Arc::clone(&service), followed_kinds()).map_err(|error| error.to_string())?;
    let views = Views::of(&service.store()).map_err(|error| error.to_string())?;
    let home = convoys.home().to_owned();
    let ended = reads::within(&caller, || views.read().map(|read| ended_here(&read, &home))).map_err(|error| error.to_string())?;
    // Tried before the follower starts, so what is held at the start is known when it does.
    let mut held = BTreeSet::new();
    keep(&mut held, reads::within(&caller, || retire_each(&convoys, Timestamp::from_datetime(&clock.now()), ended)));
    Ok(tokio::spawn(reads::attributed(caller, async move {
        // What a pass took and could not read, read at the next.
        let mut unread = Vec::new();
        loop {
            watch.woken().await;
            unread.extend(watch.take());
            match views.read() {
                Ok(read) => {
                    let names = candidates(&read, std::mem::take(&mut unread), &home, &held).names(&held);
                    try_retire(&convoys, &clock, names, &mut held).await
                }
                Err(error) => tracing::warn!(%error, "the convoys' holds could not be read from the views; retrying at the next write"),
            }
        }
    })))
}

/// The caller the follower's reads count for.
const FOLLOWER: &str = "Convoy retirement";

/// What one pass of the log found to try.
#[derive(Default)]
struct Found {
    /// Convoys homed here, by name.
    convoys: BTreeSet<String>,
    /// Every held convoy is to be tried.
    every: bool,
}

impl Found {
    /// The convoys to try: those found, or every held one.
    fn names(self, held: &BTreeSet<String>) -> BTreeSet<String> {
        if self.every {
            return self.convoys.into_iter().chain(held.iter().cloned()).collect();
        }
        self.convoys
    }
}

/// Tries each of `names`, keeping the ones still held in `held`.
async fn try_retire(convoys: &Arc<Convoys>, clock: &Arc<dyn Clock>, names: BTreeSet<String>, held: &mut BTreeSet<String>) {
    if names.is_empty() {
        return;
    }
    let (convoys, now) = (Arc::clone(convoys), Timestamp::from_datetime(&clock.now()));
    match tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || retire_each(&convoys, now, names))).await {
        Ok(tried) => keep(held, tried),
        Err(error) => tracing::warn!(%error, "retiring convoys did not finish"),
    }
}

/// Tries to retire each of `names`.
fn retire_each(convoys: &Convoys, now: Timestamp, names: BTreeSet<String>) -> Vec<(Result<Retirement, String>, String)> {
    names.into_iter().map(|name| (convoys.retire(&name, now), name)).collect()
}

/// Keeps the convoys `tried` found still held in `held`.
fn keep(held: &mut BTreeSet<String>, tried: Vec<(Result<Retirement, String>, String)>) {
    for (retirement, name) in tried {
        match retirement {
            Ok(Retirement::Held(_)) => {
                held.insert(name);
            }
            Ok(Retirement::NotEnded | Retirement::Retired) => {
                held.remove(&name);
            }
            // Kept: the next write of a hold kind tries it again.
            Err(error) => {
                tracing::warn!(convoy = %name, %error, "a convoy could not be retired");
                held.insert(name);
            }
        }
    }
}

/// Every launch homed here that has ended and not retired: one that is unreadable is not known to
/// have ended, and is tried once it is written.
fn ended_here(read: &ViewRead, home: &str) -> BTreeSet<String> {
    read.every::<Resource<Convoy>>(home)
        .found
        .into_iter()
        .filter(|launch| matches!(launch.value.label(), ConvoyLabel::Delivered | ConvoyLabel::Abandoned))
        .map(|launch| launch.name)
        .collect()
}

/// What `followed` may have retired: each convoy homed here that was written, and each held one
/// that a written dependent names. A dependent gone without a trace tries every held one.
/// Nothing is read for a dependent while nothing is held.
///
/// A rescan restarts the follower at each home's current sequence, passing over the entries
/// written since the last pass, this home's convoy ends among them: it tries every ended convoy
/// homed here, as the start does, not only the held ones.
fn candidates(read: &ViewRead, followed: Vec<Followed>, home: &str, held: &BTreeSet<String>) -> Found {
    let convoy = <Resource<Convoy> as Kind>::CODE;
    let mut found = Found::default();
    let mut rescanned = false;
    for followed in followed {
        let identity = match followed {
            Followed::Changed(identity) => identity,
            Followed::Rescan(_) => {
                rescanned = true;
                continue;
            }
        };
        let unheld = held.is_empty() || found.every;
        if identity.kind == convoy {
            if !unheld {
                found.convoys.extend(of_same_role(read, &identity, home, held));
            }
            if identity.home == home {
                found.convoys.insert(identity.name);
            }
            continue;
        }
        if unheld {
            continue;
        }
        match named(read, &identity, home) {
            Some(names) => found.convoys.extend(names.into_iter().filter(|name| held.contains(name))),
            None => found.every = true,
        }
    }
    if rescanned {
        // Every held convoy among them: a held one has ended and not retired.
        found.convoys.extend(ended_here(read, home));
    }
    found
}

/// The convoys among `held` of the project and role of launch `written`, which may have replaced
/// them.
fn of_same_role(read: &ViewRead, written: &Identity, home: &str, held: &BTreeSet<String>) -> Vec<String> {
    let launch = |name: &str, home: &str| read.get::<Resource<Convoy>>(name, home).ok().flatten();
    let Some(newer) = launch(&written.name, &written.home) else { return Vec::new() };
    let Some(role) = role_of(&newer) else { return Vec::new() };
    let same = |name: &&String| {
        launch(name, home).is_some_and(|held| held.spec().project == newer.spec().project && role_of(&held).as_ref() == Some(&role))
    };
    held.iter().filter(same).cloned().collect()
}

/// The role `launch` runs: the standing role its hold names ([`super::holds`]), else the one it was
/// admitted for.
fn role_of(launch: &Resource<Convoy>) -> Option<String> {
    let spec = launch.spec();
    let admission = launch.admission(|bytes| AdmissionDocument::decode(launch.name(), bytes)).ok()?;
    let stored = spec.role.as_ref().map(ToString::to_string);
    let Some(admission) = admission else { return stored };
    Some(admission.ensure_admission.as_ref().map_or_else(|| stored.unwrap_or_else(|| admission.role.clone()), |ensure| ensure.role.clone()))
}

/// The convoy `vessel` serves, when it is homed at `home`.
fn convoy_here(vessel: &Resource<Vessel>, home: &str) -> Vec<String> {
    let convoy = &vessel.spec().convoy;
    if convoy.home == home {
        vec![convoy.name.to_string()]
    } else {
        Vec::new()
    }
}

/// The convoys dependent `identity` names; `None` when it is gone or cannot be read, or is a
/// ConvoyEnsure, which names a role and not its runs.
fn named(read: &ViewRead, identity: &Identity, home: &str) -> Option<Vec<String>> {
    let (kind, name, at) = (identity.kind, identity.name.as_str(), identity.home.as_str());
    if kind == <Resource<Message> as Kind>::CODE {
        read.get::<Resource<Message>>(name, at).ok().flatten().map(|message| {
            // One to a session names the convoy it is about, whose end it may tell (#5459).
            let about = message.spec().references.iter().flat_map(|reference| convoy_records(&reference.address));
            convoy_records(&message.spec().inbox).into_iter().chain(about).collect()
        })
    } else if kind == <Resource<AwaitingReply> as Kind>::CODE {
        read.get::<Resource<AwaitingReply>>(name, at)
            .ok()
            .flatten()
            .map(|record| record.spec().subject.as_ref().map(convoy_records).unwrap_or_default())
    } else if kind == <Resource<Checkout> as Kind>::CODE {
        read.get::<Resource<Checkout>>(name, at).ok().flatten().map(|checkout| {
            let holder = checkout.spec().holder.as_ref().and_then(|holder| holder.0.strip_prefix("convoy:").map(str::to_owned));
            holder.into_iter().collect()
        })
    } else if kind == <Resource<Vessel> as Kind>::CODE {
        read.get::<Resource<Vessel>>(name, at).ok().flatten().map(|vessel| convoy_here(&vessel, home))
    } else if kind == <Resource<Environment> as Kind>::CODE {
        let environment = read.get::<Resource<Environment>>(name, at).ok().flatten()?;
        // Its vessel's lease is homed with it.
        let vessel = environment
            .spec()
            .holder
            .as_ref()
            .and_then(holder_vessel)
            .and_then(|vessel| read.get::<Resource<Vessel>>(vessel, at).ok().flatten());
        Some(vessel.map(|vessel| convoy_here(&vessel, home)).unwrap_or_default())
    } else if kind == <AccessDeliverySpec as Kind>::CODE {
        read.get::<AccessDeliverySpec>(name, at).ok().flatten().map(|delivery| convoy_of_access(&delivery.access).into_iter().collect())
    } else if kind == <Resource<AccountBinding> as Kind>::CODE {
        read.get::<Resource<AccountBinding>>(name, at)
            .ok()
            .flatten()
            .map(|binding| requester_parts(&binding.spec().requester).map(|(convoy, _)| convoy).into_iter().collect())
    } else if kind == ConvoyEnsureDefinition::CODE {
        None
    } else {
        Some(Vec::new())
    }
}
