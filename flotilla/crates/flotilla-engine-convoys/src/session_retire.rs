//! Retiring this home's ended AgentSessions (#4604): the session home is Retire's one writer. It
//! tries a session when it ends, and again whenever a record of a hold kind naming it is written,
//! so no timer runs. The ended sessions still held are kept by name with their seat, and a write
//! of a hold kind is mapped to the held sessions its record names; when nothing is held, no record
//! is read for it. A dependent deleted outright names nothing any more, so its deletion tries every
//! held session. A rescan of the log, which passes over the entries written since the last pass,
//! tries every ended session at this home, as the start does.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_address::{Address, Kind as AddressKind};
use flotilla_engine_messages::{SessionRetirement, Sessions};
use flotilla_engine_store::{
    follow::Followed,
    views::{ViewRead, Views},
    watch::EngineWatch,
};
use flotilla_provisioning::stored::{process::Process, terminal_session::TerminalSession};
use flotilla_resources::{convoy::engine::convoy_records, Clock};
use flotilla_schema::{reads, Identity, Kind, KindCode, Text, Timestamp};
use flotilla_schema_sqlite::stream::Service;
use flotilla_state_machines::{
    machines::{
        agent_session::AgentSession,
        awaiting_reply::AwaitingReply,
        consumer::ConsumerKind,
        convoy::{Convoy, ConvoyId},
        message::Message,
    },
    Resource,
};

use super::session_holds::holds;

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

/// A held session's seat, as its record names it: its convoy and role, absent on a session an
/// earlier build created.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seat {
    convoy: ConvoyId,
    role: Text,
}

impl Seat {
    fn of(session: &Resource<AgentSession>) -> Option<Self> {
        let spec = session.spec();
        Some(Seat { convoy: spec.convoy.clone()?, role: spec.role.clone()? })
    }

    /// Whether `address` is this seat or names it: a seat's address carries its convoy and role.
    fn named_by(&self, address: &Address) -> bool {
        address.get(AddressKind::Role) == Some(self.role.as_str()) && convoy_records(address).iter().any(|name| *name == self.convoy.name)
    }
}

/// Retires this home's sessions as they end and as their holds release, from the store's log.
/// Every ended session at this home is tried once at the start.
pub fn follow(sessions: Arc<Sessions>, service: Arc<Service>, clock: Arc<dyn Clock>) -> Result<tokio::task::JoinHandle<()>, String> {
    let caller = reads::caller(FOLLOWER);
    let mut watch = EngineWatch::start(Arc::clone(&service), followed_kinds()).map_err(|error| error.to_string())?;
    let home = service.home().to_owned();
    let mut held = Held::new();
    let ended = sessions.ended()?.iter().map(|session| session.name().to_owned()).collect();
    // Tried before the follower starts, so what is held at the start is known when it does.
    held.keep(reads::within(&caller, || retire_each(&sessions, &service, Timestamp::from_datetime(&clock.now()), ended)));
    let views = Views::of(&service.store()).map_err(|error| error.to_string())?;
    Ok(tokio::spawn(reads::attributed(caller, async move {
        // What a pass took and could not read, read at the next.
        let mut unread = Vec::new();
        loop {
            watch.woken().await;
            unread.extend(watch.take());
            match views.read() {
                Ok(read) => {
                    let names = candidates(&read, std::mem::take(&mut unread), &home, &held.seats).names(&held.seats, &sessions);
                    try_retire(&sessions, &service, &clock, names, &mut held).await
                }
                Err(error) => tracing::warn!(%error, "the sessions' holds could not be read from the views; retrying at the next write"),
            }
        }
    })))
}

/// The caller the follower's reads count for.
const FOLLOWER: &str = "AgentSession retirement";

/// The ended sessions still held, by name, with their seats.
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
    /// Every held session is to be tried.
    every_held: bool,
    /// Every ended session is to be tried.
    every_ended: bool,
}

impl Found {
    fn names(self, held: &BTreeMap<String, Option<Seat>>, sessions: &Sessions) -> Vec<String> {
        let mut names = self.sessions;
        if self.every_held {
            names.extend(held.keys().cloned());
        }
        if self.every_ended {
            match sessions.ended() {
                Ok(ended) => names.extend(ended.iter().map(|session| session.name().to_owned())),
                // Read again at the next pass that finds every ended session to try.
                Err(error) => tracing::warn!(%error, "the ended sessions were not read"),
            }
        }
        names.sort();
        names.dedup();
        names
    }
}

async fn try_retire(sessions: &Arc<Sessions>, service: &Arc<Service>, clock: &Arc<dyn Clock>, names: Vec<String>, held: &mut Held) {
    if names.is_empty() {
        return;
    }
    let (sessions, service, now) = (Arc::clone(sessions), Arc::clone(service), Timestamp::from_datetime(&clock.now()));
    match tokio::task::spawn_blocking(reads::carry(move || retire_each(&sessions, &service, now, names))).await {
        Ok(tried) => held.keep(tried),
        Err(error) => tracing::warn!(%error, "retiring sessions did not finish"),
    }
}

/// Reads each ended session's holds and retires it when none remain.
fn retire_each(sessions: &Sessions, service: &Service, now: Timestamp, names: Vec<String>) -> Vec<Tried> {
    let home = service.home().to_owned();
    let mut tried = Vec::new();
    for name in names {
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
        let seat = Seat::of(&session);
        let outcome = Views::of(&service.store())
            .and_then(|views| holds(&views.read()?, &session, &home))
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
        match named(read, &identity, home, held) {
            Some(names) => found.sessions.extend(names),
            None => found.every_held = true,
        }
    }
    found
}

/// The held sessions dependent `identity` names; `None` when it is gone.
fn named(read: &ViewRead, identity: &Identity, home: &str, held: &BTreeMap<String, Option<Seat>>) -> Option<Vec<String>> {
    let (kind, name, at) = (identity.kind, identity.name.as_str(), identity.home.as_str());
    if kind == <Resource<Convoy> as Kind>::CODE {
        let seated = |seat: &Seat| seat.convoy.name == identity.name && seat.convoy.home == identity.home;
        return Some(held.iter().filter(|(_, seat)| seat.as_ref().is_some_and(seated)).map(|(name, _)| name.clone()).collect());
    }
    let by_seat = |addresses: Vec<&Address>| -> Vec<String> {
        held.iter()
            .filter(|(_, seat)| seat.as_ref().is_some_and(|seat| addresses.iter().any(|address| seat.named_by(address))))
            .map(|(name, _)| name.clone())
            .collect()
    };
    if kind == <Resource<Message> as Kind>::CODE {
        read.get::<Resource<Message>>(name, at).map(|message| {
            let receiver = message.state().receiver();
            receiver
                .filter(|receiver| {
                    receiver.kind == ConsumerKind::AgentSession && receiver.host == home && held.contains_key(receiver.id.as_str())
                })
                .map(|receiver| receiver.id.to_string())
                .into_iter()
                .collect()
        })
    } else if kind == <Resource<AwaitingReply> as Kind>::CODE {
        read.get::<Resource<AwaitingReply>>(name, at).map(|record| {
            let spec = record.spec();
            by_seat([Some(&spec.sender), spec.subject.as_ref()].into_iter().flatten().collect())
        })
    } else if kind == <Resource<TerminalSession> as Kind>::CODE {
        read.get::<Resource<TerminalSession>>(name, at).map(|terminal| launched_for(terminal.spec().agent_session.as_ref(), home, held))
    } else if kind == <Resource<Process> as Kind>::CODE {
        read.get::<Resource<Process>>(name, at).map(|process| launched_for(process.spec().agent_session.as_ref(), home, held))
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
