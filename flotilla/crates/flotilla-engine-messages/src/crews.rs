//! A crew's sessions at every home it has run at, and the messages waiting for it at each.
//!
//! A message stays at the home that admitted it, which alone closes it. The crew's newest session
//! is given it wherever it is stored, once every earlier session is seen to have ended with no
//! receipt for it: a home writes a session's end after the last receipt it can hold, so a replica
//! that has the end has the receipts.

use std::collections::BTreeSet;

use flotilla_address::{Address, Kind as AddressKind};
use flotilla_engine_store::views::{Found, ViewRead};
use flotilla_inbox::{InboxBackend, Observations, Rules};
use flotilla_resources::convoy::engine::{convoy_records, seat_address, standing_name};
use flotilla_schema::{reads::carry, CreatedAt};
use flotilla_schema_sqlite::StoreError;
use flotilla_state_machines::{
    machines::{
        agent_session::{AgentSession, AgentSessionSpec},
        consumer::Receiver,
        convoy::{Convoy, ConvoyId, ConvoySpec},
        message::{Deliver, Message, MessageLabel, MessageRef, MessageRefusal, MessageSpec, MessageState, Receipts},
    },
    Ref, Resource, Source, Transport, WriteError,
};

use futures::TryStreamExt;

use super::MessagePrimitives;

/// One session of a crew.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrewSession {
    pub name: String,
    /// The home of the host it runs at.
    pub home: String,
    pub created_at: CreatedAt,
    pub ended: bool,
}

/// A message waiting for a crew.
#[derive(Clone, Debug)]
pub struct Waiting {
    /// It, at the home that stores it.
    pub message: MessageRef,
    pub resource: Resource<Message>,
}

/// What waits for a crew session.
#[derive(Debug, Default)]
pub struct Due {
    /// Those to type, in the order they were sent.
    pub turns: Vec<Waiting>,
    /// Those typed already, which are held.
    pub held: Vec<MessageRef>,
}

/// The sessions of `role`'s crew in `convoy`, at every home, oldest first.
fn sessions_of(read: &ViewRead, convoy: &ConvoyId, role: &str) -> Result<Vec<CrewSession>, String> {
    let sessions = read
        .query::<_, Resource<AgentSession>>(&AgentSessionSpec::by_convoy(convoy))
        .map_err(|error| format!("AgentSessions of convoy {}: {error}", convoy.name))?;
    let mut sessions: Vec<_> = sessions
        .into_iter()
        .filter(|session| session.value.spec().role.as_deref() == Some(role))
        .map(|session| CrewSession {
            home: session.home.to_string(),
            created_at: session.created_at,
            ended: session.value.state().end_reason().is_some(),
            name: session.name,
        })
        .collect();
    sessions.sort_by_key(|session| session.created_at);
    Ok(sessions)
}

/// The sessions, at every home, of the crews that hold `inbox`: a convoy's seat, or a project's
/// standing role. None for any other inbox.
fn sessions_holding(read: &ViewRead, inbox: &Address) -> Result<Vec<CrewSession>, String> {
    let Some(project) = inbox.get(AddressKind::Project).filter(|_| inbox.kind() == AddressKind::Role) else { return Ok(Vec::new()) };
    let role = inbox.name();
    let convoys = if inbox.get(AddressKind::Convoy).is_some() {
        convoy_records(inbox).iter().flat_map(|name| read.named::<Resource<Convoy>>(name)).collect()
    } else {
        let address = Address::project(project).map_err(|error| error.to_string())?;
        let mut open: Vec<Found<Resource<Convoy>>> =
            read.query(&ConvoySpec::open_by_role(&address, &role.into())).map_err(|error| error.to_string())?;
        open.retain(|convoy| stands_for(convoy.value.spec(), role));
        open
    };
    let mut sessions = Vec::new();
    for convoy in convoys {
        sessions.extend(sessions_of(read, &ConvoyId::new(convoy.name.as_str(), &*convoy.home), role)?);
    }
    sessions.sort_by_key(|session| session.created_at);
    Ok(sessions)
}

/// Whether `convoy` is a generation of its project's standing role `role`.
fn stands_for(convoy: &ConvoySpec, role: &str) -> bool {
    standing_name(convoy.project.name(), role).is_ok_and(|name| name == *convoy.launch_of)
}

/// The inboxes the crew of `session` holds, or held while it ran.
pub(crate) fn inboxes_of(read: &ViewRead, session: &Resource<AgentSession>) -> Result<BTreeSet<Address>, String> {
    let spec = session.spec();
    let (Some(convoy), Some(role)) = (&spec.convoy, &spec.role) else { return Ok(BTreeSet::new()) };
    let Some(held) = read.get::<Resource<Convoy>>(&convoy.name, &convoy.home) else { return Ok(BTreeSet::new()) };
    let project = &held.spec().project;
    let mut inboxes = BTreeSet::from([seat_address(project, &convoy.name, role)?]);
    if stands_for(held.spec(), role) {
        inboxes.insert(project.child(AddressKind::Role, role).map_err(|error| error.to_string())?);
    }
    Ok(inboxes)
}

impl MessagePrimitives {
    /// The sessions, at every home, of the crew that session `name` here is of, itself among them,
    /// oldest first.
    pub fn crew_sessions(&self, name: &str) -> Result<Vec<CrewSession>, String> {
        let read = self.read().map_err(|error| error.to_string())?;
        let Some(session) = read.get::<Resource<AgentSession>>(name, &self.home) else { return Ok(Vec::new()) };
        match (&session.spec().convoy, &session.spec().role) {
            (Some(convoy), Some(role)) => sessions_of(&read, convoy, role),
            _ => Ok(Vec::new()),
        }
    }

    /// The sessions, at every home, of the crews that hold `inbox`, oldest first.
    pub fn sessions_holding(&self, inbox: &Address) -> Result<Vec<CrewSession>, String> {
        sessions_holding(&self.read().map_err(|error| error.to_string())?, inbox)
    }

    /// The other homes where a crew that holds `inbox` runs now, as this one has heard.
    pub(crate) fn running_elsewhere(&self, inbox: &Address) -> Result<BTreeSet<String>, String> {
        let sessions = self.sessions_holding(inbox)?;
        Ok(sessions.into_iter().filter(|session| !session.ended && session.home != self.home).map(|session| session.home).collect())
    }

    /// The messages waiting in `inboxes` that crew session `consumer` here may be given now,
    /// whichever home stores them, in the order they were sent. While a session of its crew at
    /// another home has not ended, that session may take what it was given: until then this one is
    /// given only what this home admitted after it started, which reached the other home behind its
    /// start, and none of that ahead of an earlier message while the other home is followed, as its
    /// session's end is on the way. One that a newer session replaced is given nothing. Those `rules` only note are
    /// received here, and those `held` are only named.
    pub async fn waiting_for(
        &self,
        consumer: &Receiver,
        inboxes: &BTreeSet<Address>,
        rules: &Rules,
        held: &BTreeSet<String>,
    ) -> Result<Due, String> {
        let read = self.read().map_err(|error| error.to_string())?;
        let Some(own) = read.found::<Resource<AgentSession>>(&consumer.id, &self.home) else { return Ok(Due::default()) };
        let crew = match (&own.value.spec().convoy, &own.value.spec().role) {
            (Some(convoy), Some(role)) => sessions_of(&read, convoy, role)?,
            _ => Vec::new(),
        };
        let mut due = Due::default();
        let mut waiting = Vec::new();
        if crew.iter().any(|session| session.home != self.home) {
            let others: Vec<_> = crew.iter().filter(|session| session.home != self.home && !session.ended).collect();
            if others.iter().any(|session| session.created_at > own.created_at) {
                return Ok(due);
            }
            waiting = self.waiting_at(&read, inboxes, &crew, read.homes())?;
            let ready = |at: CreatedAt, home: &str| others.is_empty() || (home == self.home && at > own.created_at);
            if self.settling(others.iter().copied()) {
                let first_held = waiting.iter().position(|(at, waiting)| !ready(*at, &waiting.message.home));
                waiting.truncate(first_held.unwrap_or(waiting.len()));
            }
            waiting.retain(|(at, waiting)| ready(*at, &waiting.message.home));
        } else {
            // The inbox here knows every receipt for its own, as no session elsewhere has any.
            let mut latest = CreatedAt(i64::MIN);
            for inbox in inboxes {
                let mut pending = self.inbox.pending(inbox, consumer, rules).await.map_err(|error| error.to_string())?;
                while let Some(item) = pending.try_next().await.map_err(|error| error.to_string())? {
                    let message = MessageRef::new(item.message.as_str(), self.home.as_str());
                    if item.mode != Transport::Turn {
                        // Received as it was read.
                        self.note(consumer, &message, item.mode, false).await;
                    } else if held.contains(&item.message) {
                        due.held.push(message);
                    } else if let Some(resource) = self.message(&item.message).await.map_err(|error| error.to_string())? {
                        // A pending message's state is as old as it is.
                        latest = latest.max(CreatedAt(resource.since().0));
                        waiting.push((latest, Waiting { message, resource }));
                    }
                }
            }
            waiting.extend(self.waiting_at(&read, inboxes, &crew, read.homes().filter(|home| *home != self.home))?);
            waiting.sort_by_key(|(at, _)| *at);
        }
        for (_, waiting) in waiting {
            let mode = flotilla_inbox::mode_of(&waiting.message.name, waiting.resource.spec(), rules);
            if mode != Transport::Turn {
                self.note(consumer, &waiting.message, mode, true).await;
            } else if held.contains(&*waiting.message.name) {
                due.held.push(waiting.message);
            } else {
                due.turns.push(waiting);
            }
        }
        Ok(due)
    }

    /// Whether the end of each of `sessions` can still be heard: its home is this one or is followed.
    fn settling<'a>(&self, mut sessions: impl Iterator<Item = &'a CrewSession>) -> bool {
        let followed = self.followed_homes();
        sessions.all(|session| session.home == self.home || followed.contains(&session.home))
    }

    /// Records the delivery of `message`, which its rule only notes, and its receipt where `receive`.
    async fn note(&self, consumer: &Receiver, message: &MessageRef, mode: Transport, receive: bool) {
        let received = if receive { self.receive(consumer, message, mode).await } else { Ok(()) };
        let noted = match received {
            Ok(()) => self.record_delivery(consumer, message, mode).await,
            Err(error) => Err(error),
        };
        if let Err(error) = noted {
            tracing::warn!(message_id = %message.name, %error, "a notify or mute message was not received");
        }
    }

    /// `message` as its home's records have it here.
    pub fn at_its_home(&self, message: &MessageRef) -> Result<Option<Waiting>, String> {
        let read = self.read().map_err(|error| error.to_string())?;
        let held = read.get::<Resource<Message>>(&message.name, &message.home);
        Ok(held.map(|held| Waiting { message: message.clone(), resource: Resource::clone(&held) }))
    }

    /// The messages waiting in the inboxes of the crew that session `name` here is of.
    pub fn waiting_as_it_ends(&self, name: &str) -> Result<Vec<Waiting>, String> {
        let read = self.read().map_err(|error| error.to_string())?;
        let Some(own) = read.get::<Resource<AgentSession>>(name, &self.home) else { return Ok(Vec::new()) };
        let inboxes = inboxes_of(&read, &own)?;
        let crew = match (&own.spec().convoy, &own.spec().role) {
            (Some(convoy), Some(role)) => sessions_of(&read, convoy, role)?,
            _ => Vec::new(),
        };
        Ok(self.waiting_at(&read, &inboxes, &crew, read.homes())?.into_iter().map(|(_, waiting)| waiting).collect())
    }

    /// The messages pending at `homes` in `inboxes` for `crew` that no session received, each with when it
    /// was sent, in that order: a home's own in the order it admitted them.
    fn waiting_at<'a>(
        &self,
        read: &ViewRead,
        inboxes: &BTreeSet<Address>,
        crew: &[CrewSession],
        homes: impl Iterator<Item = &'a str>,
    ) -> Result<Vec<(CreatedAt, Waiting)>, String> {
        let first = crew.first().map(|session| session.created_at);
        let mut waiting = Vec::new();
        for home in homes {
            for inbox in inboxes {
                // Another crew may have held a project's role before this one, where this one never ran.
                let seat = inbox.get(AddressKind::Convoy).is_some();
                let ran_there = home == self.home || crew.iter().any(|session| session.home == home);
                let pending = read
                    .query_at::<_, Resource<Message>>(&MessageSpec::by_inbox(inbox, &MessageLabel::Pending), home)
                    .map_err(|error| error.to_string())?;
                waiting.extend(pending.into_iter().filter(|message| {
                    home == self.home || (!crew.is_empty() && (seat || ran_there || first.is_some_and(|first| message.created_at >= first)))
                }));
            }
        }
        waiting.sort_by(|one, other| (&one.home, one.value.spec().admitted_seq).cmp(&(&other.home, other.value.spec().admitted_seq)));
        // A clock set back does not put a home's later message before its earlier one.
        let (mut home, mut latest) = (None, CreatedAt(i64::MIN));
        let mut dated: Vec<_> = waiting
            .into_iter()
            .map(|message| {
                if home.as_ref() != Some(&message.home) {
                    (home, latest) = (Some(message.home.clone()), CreatedAt(i64::MIN));
                }
                latest = latest.max(message.created_at);
                (latest, message)
            })
            .collect();
        dated.sort_by_key(|(at, _)| *at);
        let mut out = Vec::new();
        for (at, found) in dated {
            let message = MessageRef::new(found.name.as_str(), &*found.home);
            if self.receivers(&message)?.is_empty() {
                out.push((at, Waiting { message, resource: Resource::clone(&found.value) }));
            }
        }
        Ok(out)
    }

    /// Who has a receipt for `message`, at any home, and by which transport.
    pub(crate) fn receivers(&self, message: &MessageRef) -> Result<Vec<(Receiver, Transport)>, String> {
        self.service
            .with_reader(|store| {
                let mut read = store.read()?;
                let log = self
                    .receipts
                    .receipt_log(&mut read, &message.home, [&*message.name])
                    .map_err(|error| StoreError::Stream(error.to_string()))?;
                let receipts = log.lookup(&Ref::<Receipts>::new(&*message.name));
                Ok(receipts.map(|(_, rows)| rows.iter().map(|(receiver, transport)| (receiver.clone(), *transport)).collect()))
            })
            .map(Option::unwrap_or_default)
            .map_err(|error| error.to_string())
    }

    /// Whether no session has received message `name`, stored here.
    pub fn unreceived(&self, name: &str) -> Result<bool, String> {
        Ok(self.receivers(&MessageRef::new(name, self.home.as_str()))?.is_empty())
    }

    /// Records that `consumer`, a crew session here, received `message`: on the session's record,
    /// wherever the message is stored.
    pub async fn receive(&self, consumer: &Receiver, message: &MessageRef, transport: Transport) -> Result<(), flotilla_inbox::Error> {
        if *message.home == *self.home {
            return self.inbox.receive(consumer, &message.name, transport).await;
        }
        let refused = |refusal| Err(flotilla_inbox::Error::Message(WriteError::Refused(refusal)));
        let failed = flotilla_inbox::Error::Storage;
        let read = self.read().map_err(|error| failed(error.to_string()))?;
        let Some(held) = read.get::<Resource<Message>>(&message.name, &message.home) else {
            return Err(flotilla_inbox::Error::Message(WriteError::Unknown(message.name.to_string())));
        };
        let received = self.receivers(message).map_err(failed)?;
        if received.iter().any(|(receiver, _)| receiver == consumer) {
            return Ok(());
        }
        match held.state() {
            MessageState::Pending => {}
            MessageState::Awaiting { .. } => return refused(MessageRefusal::WrongState),
            MessageState::Settled { .. } | MessageState::Dropped { .. } => return refused(MessageRefusal::Ended),
        }
        let (sessions, name, message, now) =
            (std::sync::Arc::clone(&self.sessions), consumer.id.to_string(), message.clone(), self.world.now());
        // A SQLite write: off the async workers.
        tokio::task::spawn_blocking(carry(move || sessions.receive_from(&name, &message, transport, now)))
            .await
            .map_err(|error| failed(error.to_string()))?
            .map_err(flotilla_inbox::Error::Consumer)
    }

    /// Records the delivery of `message`, which `consumer` received. Another home's records it on
    /// the receipt, as it reads that home's log.
    pub async fn record_delivery(
        &self,
        consumer: &Receiver,
        message: &MessageRef,
        transport: Transport,
    ) -> Result<(), flotilla_inbox::Error> {
        if *message.home != *self.home {
            return Ok(());
        }
        self.inbox.deliver(&message.name, Deliver { receiver: consumer.clone(), transport }).await
    }

    /// What `resource`, stored at `home` since `created`, waits for, where that is a host: one where
    /// an earlier session of its crew is not seen to have ended, or the one its crew runs on now.
    pub(crate) fn waits_on_host(
        &self,
        read: &ViewRead,
        home: &str,
        created: CreatedAt,
        resource: &Resource<Message>,
    ) -> Result<Option<String>, String> {
        if *resource.state() != MessageState::Pending {
            return Ok(None);
        }
        let sessions = sessions_holding(read, &resource.spec().inbox)?;
        let mut running = sessions.iter().rev().filter(|session| !session.ended);
        let Some(newest) = running.next() else { return Ok(None) };
        let earlier: Vec<_> = running.filter(|session| session.home != newest.home).collect();
        let ready = |at: CreatedAt, home: &str| home == newest.home && at > newest.created_at;
        if ready(created, home) {
            let Some(last) = earlier.first().filter(|_| self.settling(earlier.iter().copied())) else { return Ok(None) };
            let inboxes = BTreeSet::from([resource.spec().inbox.clone()]);
            let waiting = self.waiting_at(read, &inboxes, &sessions, read.homes())?;
            let behind = waiting.iter().any(|(at, waiting)| *at < created && !ready(*at, &waiting.message.home));
            return Ok(behind.then(|| {
                let host = self.host_named(&last.home);
                format!(
                    "waiting on host {host}: a message sent before this one waits for the crew's earlier session {} there to end",
                    last.name
                )
            }));
        }
        if let Some(earlier) = earlier.first() {
            let host = self.host_named(&earlier.home);
            return Ok(Some(format!(
                "waiting on host {host}: the end of the crew's earlier session {} there is not known yet",
                earlier.name
            )));
        }
        Ok((home != newest.home).then(|| format!("waiting for its crew, which runs on host {} now", self.host_named(&newest.home))))
    }
}
