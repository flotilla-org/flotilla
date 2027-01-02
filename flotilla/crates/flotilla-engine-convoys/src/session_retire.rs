//! Retiring this home's ended AgentSessions (#4604): the session home is Retire's one writer. It
//! tries a session when it ends, and again whenever a record of a hold kind naming it is written.
//! The ended sessions still held are kept by name with their seat, and a write of a hold kind is
//! mapped to the held sessions its record names; when nothing is held, no record is read for it. A dependent deleted outright names nothing any more, so its deletion tries every
//! held session, as does a change of the homes the fleet is known to list. A rescan of the log,
//! which passes over the entries written since the last pass, tries every ended session at this
//! home, as the start does.
//!
//! A session flotilla did not start (#5323) ends here too: nothing else observes its end. Once
//! disconnected it is tried as an ended one is, and ends, then retires, when its client did not come
//! back in time ([`flotilla_engine_messages::outside::RETURNS_WITHIN`]), no convoy it started is open,
//! no message to it waits and it awaits no reply. The one timer here runs to the next such time.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use flotilla_address::{Address, Kind as AddressKind};
use flotilla_engine_messages::{outside::Kept, outside_address, SessionRetirement, Sessions};
use flotilla_engine_store::stream::Service;
use flotilla_engine_store::{
    archive::archived,
    follow::Followed,
    views::{ViewRead, Views},
    watch::EngineWatch,
};
use flotilla_provisioning::stored::{
    process::{Process, ProcessRequest},
    terminal_session::{TerminalSession, TerminalSessionRequest},
};
use flotilla_resources::{convoy::engine::convoy_records, Clock};
use flotilla_schema::{
    read::{EngineRead, RefIn},
    reads, Identity, Kind, KindCode, ReadError, Text, Timestamp,
};
use flotilla_state_machines::{
    machines::{
        agent_session::AgentSession,
        awaiting_reply::{AwaitingReply, AwaitingReplySpec},
        consumer::ConsumerKind,
        convoy::{Convoy, ConvoyId, ConvoySpec},
        message::{Message, MessageRef, MessageSpec},
    },
    Resource,
};

use super::reads::in_place;
use super::session_holds::{holds, holds_apart, holds_disconnected, received_by};
use flotilla_engine_messages::address_in;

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
                () = held.next_due(clock.as_ref()) => {
                    let due = Found::of(held.take_due(Timestamp::from_datetime(&clock.now())));
                    let known = fleet.borrow().clone();
                    try_retire(&sessions, &service, &clock, known, due, &mut held).await;
                    continue;
                }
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
    Ok(ended.into_iter().chain(disconnected).collect())
}

/// The caller the follower's reads count for.
const FOLLOWER: &str = "AgentSession retirement";

/// The ended and disconnected sessions still held, by name, with their seats.
struct Held {
    seats: BTreeMap<String, Option<Seat>>,
    /// Those whose clients may still come back, with until when.
    returning: BTreeMap<String, Timestamp>,
}

impl Held {
    fn new() -> Self {
        Self { seats: BTreeMap::new(), returning: BTreeMap::new() }
    }

    /// Keeps the sessions `tried` found still held.
    fn keep(&mut self, tried: Vec<Tried>) {
        for Tried { name, seat, outcome } in tried {
            self.returning.remove(&name);
            match outcome {
                Ok(Outcome::Returning(until)) => {
                    self.returning.insert(name.clone(), until);
                    self.seats.insert(name, seat);
                }
                Ok(Outcome::Unread | Outcome::Tried(SessionRetirement::Held(_))) => {
                    self.seats.insert(name, seat);
                }
                Ok(Outcome::Tried(SessionRetirement::NotEnded | SessionRetirement::Retired)) => {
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

    /// Resolves when the first client still to come back is out of time; never while there is none.
    async fn next_due(&self, clock: &dyn Clock) {
        let Some(until) = self.returning.values().min() else { return std::future::pending().await };
        let left = until.since(Timestamp::from_datetime(&clock.now()));
        tokio::time::sleep(Duration::from_micros(left.try_into().unwrap_or_default())).await;
    }

    /// The sessions whose clients are out of time at `now`.
    fn take_due(&mut self, now: Timestamp) -> Vec<String> {
        self.returning.extract_if(.., |_, until| *until <= now).map(|(name, _)| name).collect()
    }
}

/// One session tried.
struct Tried {
    name: String,
    seat: Option<Seat>,
    outcome: Result<Outcome, String>,
}

/// What trying a session came to.
enum Outcome {
    Tried(SessionRetirement),
    /// It is disconnected, and its client may come back until then.
    Returning(Timestamp),
    /// Its holds could not be read here: its convoy's record is not, and was not archived.
    Unread,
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

/// Ends each disconnected session flotilla did not start that nothing holds and whose client is out of
/// time, then reads each ended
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
            let kept = sessions.end_disconnected(
                &name,
                |_| in_place(service, |read| holds_disconnected(read, &address))?.map_err(|error| error.to_string()),
                now,
            );
            let kept = kept.map(|kept| {
                kept.map(|kept| match kept {
                    Kept::Until(until) => Outcome::Returning(until),
                    Kept::Held(holds) => Outcome::Tried(SessionRetirement::Held(holds)),
                })
            });
            if let Some(outcome) = kept.transpose() {
                tried.push(Tried { name, seat: Some(Seat::Outside(address)), outcome });
                continue;
            }
        }
        let session = match sessions.ended_one(&name) {
            Ok(Some(session)) => session,
            Ok(None) => {
                tried.push(Tried { name, seat: None, outcome: Ok(Outcome::Tried(SessionRetirement::NotEnded)) });
                continue;
            }
            Err(error) => {
                tried.push(Tried { name, seat: None, outcome: Err(error) });
                continue;
            }
        };
        let seat = Seat::of(&session, &home);
        let outcome = sessions
            .received(service, &name)
            .map_err(|error| error.to_string())
            .and_then(|received| {
                let held = in_place(service, |read| holds(read, &session, &home, &received, fleet))?;
                if let Some(held) = held.map_err(|error| error.to_string())? {
                    return Ok(Some(held));
                }
                if !convoy_archived(service, &session)? {
                    return Ok(None);
                }
                let apart = in_place(service, |read| holds_apart(read, &name, &home, &received, fleet))?;
                apart.map(Some).map_err(|error| error.to_string())
            })
            .map_err(|error| format!("session `{name}`'s holds: {error}"))
            .and_then(|read| match read {
                Some(held) => sessions.retire(&name, held, now).map(Outcome::Tried),
                None => Ok(Outcome::Unread),
            });
        tried.push(Tried { name, seat, outcome });
    }
    tried
}

/// Whether the convoy `session` worked for was archived: it is gone for good, not yet to come here.
fn convoy_archived(service: &Service, session: &Resource<AgentSession>) -> Result<bool, String> {
    let Some(convoy) = &session.spec().convoy else { return Ok(false) };
    let identity = Identity { kind: <Resource<Convoy> as Kind>::CODE, name: convoy.name.to_string(), home: convoy.home.to_string() };
    let archived = service.with_reader(|store| archived(&mut store.read()?, &identity));
    archived.map_err(|error| format!("convoy `{}`'s archive: {error}", identity.name))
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
    match names(&read.in_place(), identity, home, held) {
        Ok(names) => names,
        Err(error) => {
            tracing::debug!(%error, "what holds a session was not read; trying every held one");
            None
        }
    }
}

/// [`named`], a dependent that does not read refused.
fn names(
    read: &impl EngineRead,
    identity: &Identity,
    home: &str,
    held: &BTreeMap<String, Option<Seat>>,
) -> Result<Option<Vec<String>>, ReadError> {
    let (kind, name, at) = (identity.kind, identity.name.as_str(), identity.home.as_str());
    let where_seat = |named: &dyn Fn(&Seat) -> bool| -> Vec<String> {
        held.iter().filter(|(_, seat)| seat.as_ref().is_some_and(named)).map(|(name, _)| name.clone()).collect()
    };
    let here = |session: &str, at: &str| at == home && held.contains_key(session);
    if kind == <Resource<Convoy> as Kind>::CODE {
        let convoy = read.get::<ConvoySpec>(name, at)?;
        // Who started one that does not read is not known: every held session is tried.
        let starter = match &convoy {
            Some(convoy) if held.values().flatten().any(|seat| matches!(seat, Seat::Outside(_))) => convoy.made_by()?.address(),
            _ => None,
        };
        return Ok(Some(where_seat(&|seat| match seat {
            Seat::Crew { convoy, .. } => convoy.name == identity.name && convoy.home == identity.home,
            Seat::Outside(address) => starter.as_ref() == Some(address),
        })));
    }
    if kind == <Resource<Message> as Kind>::CODE {
        let Some(message) = read.get::<MessageSpec>(name, at)? else { return Ok(None) };
        let receiver = received_by(&message)?;
        let receiver = receiver.filter(|(kind, id, host)| *kind == ConsumerKind::AgentSession && here(id, host));
        // A message to a session flotilla did not start holds it before anyone takes it.
        let inbox = message.get(MessageSpec::INBOX)?;
        let mut names = where_seat(&|seat| matches!(seat, Seat::Outside(own) if inbox == *own));
        names.extend(receiver.map(|(_, id, _)| id.to_owned()));
        return Ok(Some(names));
    }
    if kind == <Resource<AwaitingReply> as Kind>::CODE {
        let Some(record) = read.get::<AwaitingReplySpec>(name, at)? else { return Ok(None) };
        let sender = address_in(record.get(AwaitingReplySpec::SENDER)?.as_str(), &record, "sender")?;
        let subject = record.get(AwaitingReplySpec::SUBJECT)?;
        let subject = subject.map(|subject| address_in(subject.as_str(), &record, "subject")).transpose()?;
        return Ok(Some(where_seat(&|seat| seat.named_by(&sender) || subject.as_ref().is_some_and(|subject| seat.named_by(subject)))));
    }
    // The held session a launch was made for, when it is homed here.
    let launched_for = |session: Option<RefIn<'_, Resource<AgentSession>>>| {
        session.filter(|session| here(session.name, session.home)).map(|session| session.name.to_owned()).into_iter().collect()
    };
    if kind == <Resource<TerminalSession> as Kind>::CODE {
        let Some(terminal) = read.get::<TerminalSessionRequest>(name, at)? else { return Ok(None) };
        return Ok(Some(launched_for(terminal.get(TerminalSessionRequest::AGENT_SESSION)?)));
    }
    if kind == <Resource<Process> as Kind>::CODE {
        let Some(process) = read.get::<ProcessRequest>(name, at)? else { return Ok(None) };
        return Ok(Some(launched_for(process.get(ProcessRequest::AGENT_SESSION)?)));
    }
    Ok(Some(Vec::new()))
}
