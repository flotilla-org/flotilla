//! Retiring this home's ended AgentSessions (#4604): the session home is Retire's one writer. It
//! tries a session when it ends, and again whenever a record of a hold kind naming it is written,
//! so no timer runs. The ended sessions still held are kept by name with their seat, and a write
//! of a hold kind is mapped to the held sessions its record names; when nothing is held, no record
//! is read for it. A dependent deleted outright names nothing any more, so its deletion tries every
//! held session, as does a change of the homes the fleet is known to list. A rescan of the log,
//! which passes over the entries written since the last pass, tries every ended session at this
//! home, as the start does.
//!
//! A session flotilla did not start (#5323) ends here too: nothing else observes its end. Once
//! disconnected it is tried as an ended one is, and ends, then retires, when no convoy it started
//! is open and no message to it waits.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_address::{Address, Kind as AddressKind};
use flotilla_engine_messages::{outside_address, SessionRetirement, Sessions};
use flotilla_engine_store::stream::Service;
use flotilla_engine_store::{
    follow::Followed,
    views::{ViewRead, Views},
    watch::EngineWatch,
};
use flotilla_provisioning::stored::{process::Process, terminal_session::TerminalSession};
use flotilla_resources::{convoy::engine::convoy_records, Clock};
use flotilla_schema::{reads, Identity, Kind, KindCode, Text, Timestamp};
use flotilla_state_machines::{
    machines::{
        agent_session::AgentSession,
        awaiting_reply::AwaitingReply,
        consumer::ConsumerKind,
        convoy::{Convoy, ConvoyId},
        message::{Message, MessageRef},
    },
    Resource,
};

use super::reads::in_place;
use super::session_holds::{holds, holds_disconnected, started_by};

/// The homes the fleet lists, as this host knows them: `None` while it does not know them all.
pub type FleetHomes = tokio::sync::watch::Receiver<Option<BTreeSet<String>>>;

/// The kinds whose writes can retire a session: its own, which ends it, and each hold's.
fn followed_kinds() -> [KindCode; 6] {
    [
        <Resource<AgentSession> as Kind>::CODE,
        <Resource<Convoy> as Kind>::CODE,
        <Resource<Message> as Kind>::CODE,
        <Resource<AwaitingReply> as Kind>::CODE,
        <Resource<TerminalSession> as Kind>::CODE,
        <Resource<Process> as Kind>::CODE,
    ]
}

/// A held session's seat, as its record names it: absent on a session an earlier build created.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Seat {
    /// A crew's: its convoy and role.
    Crew { convoy: ConvoyId, role: Text },
    /// A session flotilla did not start holds no seat: its own address.
    Outside(Address),
}

impl Seat {
    fn of(session: &Resource<AgentSession>, home: &str) -> Option<Self> {
        let spec = session.spec();
        match (&spec.convoy, &spec.role) {
            (Some(convoy), Some(role)) => Some(Seat::Crew { convoy: convoy.clone(), role: role.clone() }),
            _ => outside_address(home, session.name()).map(Seat::Outside),
        }
    }

    /// Whether `address` is this seat or names it: a crew's address carries its convoy and role.
    fn named_by(&self, address: &Address) -> bool {
        match self {
            Seat::Crew { convoy, role } => {
                address.get(AddressKind::Role) == Some(role.as_str()) && convoy_records(address).iter().any(|name| *name == convoy.name)
            }
            Seat::Outside(own) => own == address,
        }
    }
}

/// Retires this home's sessions as they end and as their holds release, from the store's log.
/// Every ended session at this home is tried once at the start.
pub fn follow(
    sessions: Arc<Sessions>,
    service: Arc<Service>,
    clock: Arc<dyn Clock>,
    mut fleet: FleetHomes,
) -> Result<tokio::task::JoinHandle<()>, String> {
    let caller = reads::caller(FOLLOWER);
    let mut watch = EngineWatch::start(Arc::clone(&service), followed_kinds()).map_err(|error| error.to_string())?;
    let home = service.home().to_owned();
    let mut held = Held::new();
    sessions.detach_unconnected(Timestamp::from_datetime(&clock.now()))?;
    let ended = to_try(&sessions)?;
    // Tried before the follower starts, so what is held at the start is known when it does.
    let known = fleet.borrow_and_update().clone();
    held.keep(reads::within(&caller, || {
        retire_each(&sessions, &service, Timestamp::from_datetime(&clock.now()), known.as_ref(), Found::of(ended), &BTreeMap::new())
    }));
    let views = Views::of(&service.store()).map_err(|error| error.to_string())?;
    Ok(tokio::spawn(reads::attributed(caller, async move {
        // What a pass took and could not read, read at the next.
        let mut unread = Vec::new();
        loop {
            tokio::select! {
                () = watch.woken() => unread.extend(watch.take()),
                Ok(()) = fleet.changed() => {
                    let every_held = Found { every_held: true, ..Found::default() };
                    let known = fleet.borrow_and_update().clone();
                    try_retire(&sessions, &service, &clock, known, every_held, &mut held).await;
                    continue;
                }
            }
            match views.read() {
                Ok(read) => {
                    let found = candidates(&read, std::mem::take(&mut unread), &home, &held.seats);
                    let known = fleet.borrow().clone();
                    try_retire(&sessions, &service, &clock, known, found, &mut held).await
                }
                Err(error) => tracing::warn!(%error, "the sessions' holds could not be read from the views; retrying at the next write"),
            }
        }
    })))
}

/// Every session at this home there may be nothing left to hold: the ended ones, and those flotilla
/// did not start that are disconnected.
fn to_try(sessions: &Sessions) -> Result<Vec<String>, String> {
    let (ended, disconnected) = (sessions.ended()?, sessions.disconnected()?);
    Ok(ended.iter().chain(&disconnected).map(|session| session.name().to_owned()).collect())
}

/// The caller the follower's reads count for.
const FOLLOWER: &str = "AgentSession retirement";

/// The ended and disconnected sessions still held, by name, with their seats.
struct Held {
    seats: BTreeMap<String, Option<Seat>>,
}

impl Held {
    fn new() -> Self {
        Self { seats: BTreeMap::new() }
    }

    /// Keeps the sessions `tried` found still held.
    fn keep(&mut self, tried: Vec<Tried>) {
        for Tried { name, seat, outcome } in tried {
            match outcome {
                Ok(Some(SessionRetirement::Held(_))) | Ok(None) => {
                    self.seats.insert(name, seat);
                }
                Ok(Some(SessionRetirement::NotEnded | SessionRetirement::Retired)) => {
                    self.seats.remove(&name);
                }
                // Kept: the next write of a hold kind tries it again.
                Err(error) => {
                    tracing::warn!(session = %name, %error, "a session could not be retired");
                    self.seats.insert(name, seat);
                }
            }
        }
    }
}

/// One session tried: `None` when its holds could not be read here (its convoy's record is not).
struct Tried {
    name: String,
    seat: Option<Seat>,
    outcome: Result<Option<SessionRetirement>, String>,
}

/// What one pass of the log found to try.
#[derive(Default)]
struct Found {
    /// Sessions by name.
    sessions: Vec<String>,
    /// Messages written: each held session with a receipt for one is to be tried.
    messages: Vec<MessageRef>,
    /// Every held session is to be tried.
    every_held: bool,
    /// Every ended or disconnected session is to be tried.
    every_ended: bool,
}

impl Found {
    fn of(sessions: Vec<String>) -> Self {
        Self { sessions, ..Self::default() }
    }

    fn is_empty(&self) -> bool {
        self.sessions.is_empty() && self.messages.is_empty() && !self.every_held && !self.every_ended
    }

    fn names(mut self, held: &BTreeMap<String, Option<Seat>>, sessions: &Sessions, service: &Service) -> Vec<String> {
        let mut names = self.sessions;
        for message in std::mem::take(&mut self.messages) {
            match sessions.receivers_here(service, &message) {
                Ok(receivers) => names.extend(receivers.into_iter().filter(|name| held.contains_key(name))),
                Err(error) => {
                    tracing::warn!(message = %message.name, %error, "a message's receipts were not read; trying every held session");
                    self.every_held = true;
                }
            }
        }
        if self.every_held {
            names.extend(held.keys().cloned());
        }
        if self.every_ended {
            match to_try(sessions) {
                Ok(ended) => names.extend(ended),
                // Read again at the next pass that finds every ended session to try.
                Err(error) => tracing::warn!(%error, "the ended sessions were not read"),
            }
        }
        names.sort();
        names.dedup();
        names
    }
}

async fn try_retire(
    sessions: &Arc<Sessions>,
    service: &Arc<Service>,
    clock: &Arc<dyn Clock>,
    fleet: Option<BTreeSet<String>>,
    found: Found,
    held: &mut Held,
) {
    if found.is_empty() {
        return;
    }
    let (sessions, service, now) = (Arc::clone(sessions), Arc::clone(service), Timestamp::from_datetime(&clock.now()));
    let seats = held.seats.clone();
    let pass = move || retire_each(&sessions, &service, now, fleet.as_ref(), found, &seats);
    match tokio::task::spawn_blocking(reads::carry(pass)).await {
        Ok(tried) => held.keep(tried),
        Err(error) => tracing::warn!(%error, "retiring sessions did not finish"),
    }
}

/// Ends each disconnected session flotilla did not start that nothing holds, then reads each ended
/// session's holds and retires it when none remain: those `found` names, of which `held` are held.
fn retire_each(
    sessions: &Sessions,
    service: &Service,
    now: Timestamp,
    fleet: Option<&BTreeSet<String>>,
    found: Found,
    held: &BTreeMap<String, Option<Seat>>,
) -> Vec<Tried> {
    let home = service.home().to_owned();
    let mut tried = Vec::new();
    for name in found.names(held, sessions, service) {
        if let Some(address) = outside_address(&home, &name) {
            let held = sessions.end_disconnected(
                &name,
                |_| in_place(service, |read| holds_disconnected(read, &address))?.map_err(|error| error.to_string()),
                now,
            );
            let outcome = match held {
                Ok(held) if held.is_empty() => None,
                Ok(held) => Some(Ok(Some(SessionRetirement::Held(held)))),
                Err(error) => Some(Err(error)),
            };
            if let Some(outcome) = outcome {
                tried.push(Tried { name, seat: Some(Seat::Outside(address)), outcome });
                continue;
            }
        }
        let session = match sessions.ended_one(&name) {
            Ok(Some(session)) => session,
            Ok(None) => {
                tried.push(Tried { name, seat: None, outcome: Ok(Some(SessionRetirement::NotEnded)) });
                continue;
            }
            Err(error) => {
                tried.push(Tried { name, seat: None, outcome: Err(error) });
                continue;
            }
        };
        let seat = Seat::of(&session, &home);
        let outcome = Views::of(&service.store())
            .and_then(|views| holds(&views.read()?, &session, &home, &sessions.received(service, &name)?, fleet))
            .map_err(|error| format!("session `{name}`'s holds: {error}"))
            .and_then(|read| read.map(|held| sessions.retire(&name, held, now)).transpose());
        tried.push(Tried { name, seat, outcome });
    }
    tried
}

/// What `followed` may have retired: each session at this home that was written, and each held
/// one that a written dependent names. A dependent gone without a trace tries every held one.
/// Nothing is read for a dependent while nothing is held.
fn candidates(read: &ViewRead, followed: Vec<Followed>, home: &str, held: &BTreeMap<String, Option<Seat>>) -> Found {
    let session = <Resource<AgentSession> as Kind>::CODE;
    let mut found = Found::default();
    for followed in followed {
        let identity = match followed {
            Followed::Changed(identity) => identity,
            Followed::Rescan(_) => {
                found.every_ended = true;
                continue;
            }
        };
        if identity.kind == session {
            if identity.home == home {
                found.sessions.push(identity.name);
            }
            continue;
        }
        if held.is_empty() || found.every_held {
            continue;
        }
        if identity.kind == <Resource<Message> as Kind>::CODE {
            found.messages.push(MessageRef::new(identity.name.as_str(), identity.home.as_str()));
        }
        match named(read, &identity, home, held) {
            Some(names) => found.sessions.extend(names),
            None => found.every_held = true,
        }
    }
    found
}

/// The held sessions dependent `identity` names; `None` when it is gone or cannot be read.
fn named(read: &ViewRead, identity: &Identity, home: &str, held: &BTreeMap<String, Option<Seat>>) -> Option<Vec<String>> {
    let (kind, name, at) = (identity.kind, identity.name.as_str(), identity.home.as_str());
    if kind == <Resource<Convoy> as Kind>::CODE {
        // Who started one that does not read is not known: every held session is tried.
        let written = match held.values().flatten().any(|seat| matches!(seat, Seat::Outside(_))) {
            true => read.get::<Resource<Convoy>>(name, at).ok()?,
            false => None,
        };
        let seated = |seat: &Seat| match seat {
            Seat::Crew { convoy, .. } => convoy.name == identity.name && convoy.home == identity.home,
            Seat::Outside(address) => written.as_ref().is_some_and(|convoy| started_by(convoy, address)),
        };
        return Some(held.iter().filter(|(_, seat)| seat.as_ref().is_some_and(seated)).map(|(name, _)| name.clone()).collect());
    }
    let by_seat = |addresses: Vec<&Address>| -> Vec<String> {
        held.iter()
            .filter(|(_, seat)| seat.as_ref().is_some_and(|seat| addresses.iter().any(|address| seat.named_by(address))))
            .map(|(name, _)| name.clone())
            .collect()
    };
    if kind == <Resource<Message> as Kind>::CODE {
        read.get::<Resource<Message>>(name, at).ok().flatten().map(|message| {
            let receiver = message.state().receiver();
            let receiver = receiver
                .filter(|receiver| {
                    receiver.kind == ConsumerKind::AgentSession && receiver.host == home && held.contains_key(receiver.id.as_str())
                })
                .map(|receiver| receiver.id.to_string());
            // A message to a session flotilla did not start holds it before anyone takes it.
            let inbox = &message.spec().inbox;
            let addressed = held.iter().filter(|(_, seat)| matches!(seat, Some(Seat::Outside(own)) if own == inbox));
            receiver.into_iter().chain(addressed.map(|(name, _)| name.clone())).collect()
        })
    } else if kind == <Resource<AwaitingReply> as Kind>::CODE {
        read.get::<Resource<AwaitingReply>>(name, at).ok().flatten().map(|record| {
            let spec = record.spec();
            by_seat([Some(&spec.sender), spec.subject.as_ref()].into_iter().flatten().collect())
        })
    } else if kind == <Resource<TerminalSession> as Kind>::CODE {
        read.get::<Resource<TerminalSession>>(name, at)
            .ok()
            .flatten()
            .map(|terminal| launched_for(terminal.spec().agent_session.as_ref(), home, held))
    } else if kind == <Resource<Process> as Kind>::CODE {
        read.get::<Resource<Process>>(name, at)
            .ok()
            .flatten()
            .map(|process| launched_for(process.spec().agent_session.as_ref(), home, held))
    } else {
        Some(Vec::new())
    }
}

/// The held session a launch was made for, when it is homed here.
fn launched_for(
    session: Option<&flotilla_schema::Ref<Resource<AgentSession>>>,
    home: &str,
    held: &BTreeMap<String, Option<Seat>>,
) -> Vec<String> {
    session
        .filter(|session| session.home == home && held.contains_key(session.name.as_str()))
        .map(|session| session.name.to_string())
        .into_iter()
        .collect()
}
