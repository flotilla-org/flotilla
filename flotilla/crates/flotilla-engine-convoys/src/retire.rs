//! Retiring this home's ended convoys (#3108 retirement): the convoy's home is Retire's one
//! writer. It tries an ended convoy when it ends, and again whenever a record of a hold kind
//! naming it is written, so no timer runs. The ended convoys still held here are kept in memory,
//! and a write of a hold kind is mapped to the convoy its record names; when nothing is held,
//! no record is read for it. A dependent deleted outright names nothing any more, so its
//! deletion tries every held convoy. A write of a convoy, at any home, tries the held ones of its
//! project and role, which it may have replaced, and a write of a ConvoyEnsure tries every held one,
//! whose role it may have withdrawn. A rescan of the log, which passes over the entries
//! written since the last pass, tries every ended convoy homed here, as the start does.
//!
//! The archive removes a retired convoy, and its delete and its expunge are each a write of that
//! convoy (#4691): the try it wakes finds the convoy gone, which is never held.

use std::{collections::BTreeSet, sync::Arc};

use flotilla_engine_messages::address_in;
use flotilla_engine_store::{
    follow::Followed,
    store::StoreError,
    views::{ViewRead, Views},
    watch::EngineWatch,
};
use flotilla_provisioning::stored::{
    account::{AccountBinding, BindingSpec},
    checkout::{Checkout, CheckoutRequest},
    definition::ConvoyEnsureDefinition,
    environment::{Environment, EnvironmentRequest},
    Holder,
};
use flotilla_resources::{
    access_delivery::convoy_of_access, account_access::requester_parts, convoy::engine::convoy_records, AccessDeliverySpec, Clock,
};
use flotilla_schema::{
    read::{EngineRead, Recorded},
    reads, Identity, Kind, KindCode, ReadError, Timestamp,
};
use flotilla_state_machines::{
    machines::{
        awaiting_reply::{AwaitingReply, AwaitingReplySpec},
        convoy::{Convoy, ConvoySpec},
        message::Message,
        vessel::{Vessel, VesselSpec},
    },
    Resource,
};

use super::{
    convoys::{Convoys, Retirement},
    reads::{ended_at, role},
};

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
    let ended =
        reads::within(&caller, || Ok(ended_at(&views.read()?.in_place(), &home)?)).map_err(|error: StoreError| error.to_string())?;
    // Tried before the follower starts, so what is held at the start is known when it does.
    let mut held = Held::default();
    held.keep(reads::within(&caller, || retire_each(&convoys, Timestamp::from_datetime(&clock.now()), ended)));
    Ok(tokio::spawn(reads::attributed(caller, async move {
        // What a pass took and could not read, read at the next.
        let mut unread = Vec::new();
        loop {
            watch.woken().await;
            unread.extend(watch.take());
            match views.read() {
                Ok(read) => {
                    let names = candidates(&read, std::mem::take(&mut unread), &home, &held.names).names(&held.names);
                    try_retire(&convoys, &clock, names, &mut held).await
                }
                Err(error) => tracing::warn!(%error, "the convoys' holds could not be read from the views; retrying at the next write"),
            }
        }
    })))
}

/// The caller the follower's reads count for.
const FOLLOWER: &str = "Convoy retirement";

/// The ended convoys still held here.
#[derive(Default)]
struct Held {
    names: BTreeSet<String>,
    /// Those whose last try failed, which was said then.
    failed: BTreeSet<String>,
}

impl Held {
    /// Keeps the convoys `tried` found still held.
    fn keep(&mut self, tried: Vec<(Result<Retirement, String>, String)>) {
        for (retirement, name) in tried {
            match retirement {
                Ok(Retirement::Held(_)) => {
                    self.failed.remove(&name);
                    self.names.insert(name);
                }
                Ok(Retirement::NotEnded | Retirement::Retired | Retirement::Gone) => self.forget([&name]),
                // Kept: the next write of a hold kind tries it again.
                Err(error) => {
                    if self.failed.insert(name.clone()) {
                        tracing::warn!(convoy = %name, %error, "a convoy could not be retired; it is tried again as what may hold it changes");
                    } else {
                        tracing::debug!(convoy = %name, %error, "a convoy could still not be retired");
                    }
                    self.names.insert(name);
                }
            }
        }
    }

    fn forget<'n>(&mut self, names: impl IntoIterator<Item = &'n String>) {
        for name in names {
            self.names.remove(name);
            self.failed.remove(name);
        }
    }
}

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
async fn try_retire(convoys: &Arc<Convoys>, clock: &Arc<dyn Clock>, names: BTreeSet<String>, held: &mut Held) {
    if names.is_empty() {
        return;
    }
    tracing::debug!(convoys = ?names, "trying ended convoys");
    let (convoys, now) = (Arc::clone(convoys), Timestamp::from_datetime(&clock.now()));
    match tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || retire_each(&convoys, now, names))).await {
        Ok(tried) => held.keep(tried),
        Err(error) => tracing::warn!(%error, "retiring convoys did not finish"),
    }
}

/// Tries to retire each of `names`.
fn retire_each(convoys: &Convoys, now: Timestamp, names: BTreeSet<String>) -> Vec<(Result<Retirement, String>, String)> {
    names.into_iter().map(|name| (convoys.retire(&name, now), name)).collect()
}

/// What `followed` may have retired: each convoy homed here that was written, and each held one
/// that a written dependent names. A dependent gone without a trace tries every held one.
/// Nothing is read for a dependent while nothing is held.
///
/// A rescan restarts the follower at each home's current sequence, passing over the entries
/// written since the last pass, this home's convoy ends among them: it tries every ended convoy
/// homed here, as the start does, and every held one, which may have been removed.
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
                match of_same_role(&read.in_place(), &identity, home, held) {
                    Ok(same) => found.convoys.extend(same),
                    Err(error) => {
                        tracing::warn!(convoy = %identity.name, %error, "the runs a convoy replaced were not read; trying every held one");
                        found.every = true;
                    }
                }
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
        found.every = true;
        match ended_at(&read.in_place(), home) {
            Ok(ended) => found.convoys.extend(ended),
            Err(error) => {
                tracing::warn!(%error, "the ended convoys were not read; trying every held one")
            }
        }
    }
    found
}

/// The convoys among `held`, homed at `home`, of the project and role of launch `written`, which may
/// have replaced them. One that does not read is passed over: the write that makes it readable tries
/// it.
pub fn of_same_role(read: &impl EngineRead, written: &Identity, home: &str, held: &BTreeSet<String>) -> Result<Vec<String>, ReadError> {
    let runs = |name: &str, home: &str| -> Result<Option<(String, String)>, ReadError> {
        let Some(launch) = read.get::<ConvoySpec>(name, home)? else { return Ok(None) };
        let project = launch.get(ConvoySpec::PROJECT)?.as_str().to_owned();
        Ok(role(read, &launch)?.map(|role| (project, role.into_owned())))
    };
    let runs = |name: &str, home: &str| match runs(name, home) {
        Err(ReadError::Unreadable { .. }) => Ok(None),
        read => read,
    };
    let Some(newer) = runs(&written.name, &written.home)? else { return Ok(Vec::new()) };
    let mut same = Vec::new();
    for name in held {
        if runs(name, home)?.as_ref() == Some(&newer) {
            same.push(name.clone());
        }
    }
    Ok(same)
}

/// The convoy vessel `name` of `at` serves, when it is homed at `home`; `None` where the vessel is not
/// held.
fn convoy_here(read: &impl EngineRead, name: &str, at: &str, home: &str) -> Result<Option<Vec<String>>, ReadError> {
    let Some(vessel) = read.get::<VesselSpec>(name, at)? else { return Ok(None) };
    let convoy = vessel.get(VesselSpec::CONVOY)?;
    Ok(Some(if convoy.home == home { vec![convoy.name.to_owned()] } else { Vec::new() }))
}

/// The provisioned dependents of a convoy.
const PROVISIONED: [KindCode; 5] =
    [CheckoutRequest::RECORDED, VesselSpec::RECORDED, EnvironmentRequest::RECORDED, AccessDeliverySpec::RECORDED, BindingSpec::RECORDED];

/// The convoys provisioned dependent `identity`, of a kind that names at most one, names; `None` where
/// it is not held.
pub fn provisioned_names(read: &impl EngineRead, identity: &Identity, home: &str) -> Result<Option<Vec<String>>, ReadError> {
    let (kind, name, at) = (identity.kind, identity.name.as_str(), identity.home.as_str());
    let named = if kind == CheckoutRequest::RECORDED {
        let Some(checkout) = read.get::<CheckoutRequest>(name, at)? else { return Ok(None) };
        checkout.get(CheckoutRequest::HOLDER)?.and_then(|holder| holder.as_str().strip_prefix("convoy:")).map(str::to_owned)
    } else if kind == VesselSpec::RECORDED {
        return convoy_here(read, name, at, home);
    } else if kind == EnvironmentRequest::RECORDED {
        let Some(environment) = read.get::<EnvironmentRequest>(name, at)? else { return Ok(None) };
        // Its vessel's lease is homed with it.
        let Some(vessel) = environment.get(EnvironmentRequest::HOLDER)?.and_then(|holder| Holder::vessel_in(holder.as_str())) else {
            return Ok(Some(Vec::new()));
        };
        return Ok(Some(convoy_here(read, vessel, at, home).ok().flatten().unwrap_or_default()));
    } else if kind == AccessDeliverySpec::RECORDED {
        let Some(delivery) = read.get::<AccessDeliverySpec>(name, at)? else { return Ok(None) };
        convoy_of_access(delivery.get(AccessDeliverySpec::ACCESS)?)
    } else {
        let Some(binding) = read.get::<BindingSpec>(name, at)? else { return Ok(None) };
        let requester = address_in(binding.get(BindingSpec::REQUESTER)?.as_str(), &binding, "requester")?;
        requester_parts(&requester).map(|(convoy, _)| convoy)
    };
    Ok(Some(named.into_iter().collect()))
}

/// The convoys AwaitingReply `name` of `home` is about; `None` where it is not held.
pub fn subject_names(read: &impl EngineRead, name: &str, home: &str) -> Result<Option<Vec<String>>, ReadError> {
    let Some(record) = read.get::<AwaitingReplySpec>(name, home)? else { return Ok(None) };
    let Some(subject) = record.get(AwaitingReplySpec::SUBJECT)? else { return Ok(Some(Vec::new())) };
    let subject = address_in(subject.as_str(), &record, "subject")?;
    Ok(Some(convoy_records(&subject)))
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
        subject_names(&read.in_place(), name, at).ok().flatten()
    } else if PROVISIONED.contains(&kind) {
        provisioned_names(&read.in_place(), identity, home).ok().flatten()
    } else if kind == ConvoyEnsureDefinition::CODE {
        None
    } else {
        Some(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use flotilla_engine_store::{follow::Followed, stream::Service, views::Views};
    use flotilla_log_testkit::capture;
    use flotilla_provisioning::stored::decided_registry;

    use super::{candidates, Held, Retirement};

    // Behaviour (#4691): a rescan names no write, so a held convoy that is no longer here is tried, and so
    // found gone.
    #[tokio::test]
    async fn a_rescan_tries_a_held_convoy_removed_behind_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let service = Service::open(&dir.path().join("decided.sqlite"), "home-a", decided_registry().expect("registry")).expect("store");
        let read = Views::of(&service.store()).expect("views").read().expect("read");
        let held = BTreeSet::from(["fix-it#1".to_owned()]);
        let found = candidates(&read, vec![Followed::Rescan("home-a".into())], "home-a", &held);
        assert_eq!(found.names(&held), held);
    }

    // Behaviour (#4691): a convoy whose holds do not read is kept to be tried again, and that is said once
    // however often it is tried, and again when it fails after a try that read them.
    #[test]
    fn a_failure_keeps_the_convoy_and_is_said_once() {
        let (dispatch, logs) = capture(tracing::Level::WARN);
        let mut held = Held::default();
        let mut tried = |retirement: Result<Retirement, String>| {
            tracing::dispatcher::with_default(&dispatch, || held.keep(vec![(retirement, "fix-it#1".into())]));
            (held.names.len(), logs.lines().len())
        };
        let failed = || Err("the disk is full".to_owned());
        assert_eq!([tried(failed()), tried(failed())], [(1, 1), (1, 1)]);
        assert_eq!(tried(Ok(Retirement::Held(BTreeSet::from(["checkout:ck".into()])))), (1, 1));
        assert_eq!(tried(failed()), (1, 2));
        assert_eq!(tried(Ok(Retirement::Gone)), (0, 2));
        assert_eq!(tried(failed()), (1, 3), "forgotten with the convoy");
    }
}
