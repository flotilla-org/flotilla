//! A crew's sessions at every home it has run at, and the messages waiting for it at each.
//!
//! A message stays at the home that admitted it, which alone closes it. The crew's newest session
//! is given it wherever it is stored, once every earlier session is seen to have ended with no
//! receipt for it: a home writes a session's end after the last receipt it can hold, so a replica
//! that followed its log to the end has the receipts, and a session's snapshot carries those a
//! reader elsewhere may still need ([`needs_receipts`]).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use flotilla_address::{Address, Kind as AddressKind};
use flotilla_engine_store::{
    store::{Snapshot, StoreError},
    stream::Service,
};
use flotilla_engine_store::{views::ViewRead, StoreLog};
use flotilla_inbox::{InboxBackend, Observations, Rules};
use flotilla_resources::convoy::engine::{convoy_records, seat_address, standing_name};
use flotilla_schema::{
    read::{EngineRead, HeldRecord, Record, RefIn},
    reads::carry,
    By, CreatedAt, ReadError, Timestamp,
};
use flotilla_state_machines::{
    machines::{
        agent_session::{AgentSessionLabel, AgentSessionSpec, AgentSessionState},
        consumer::Receiver,
        convoy::{Convoy, ConvoySpec},
        message::{Deliver, Message, MessageLabel, MessageRef, MessageRefusal, MessageSpec, MessageState, Receipts},
    },
    Ref, Resource, Source, Transport, WriteError,
};

use super::{sweep::ended_seat, MessagePrimitives};

/// One session of a crew.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrewSession {
    pub name: String,
    /// The home of the host it runs at.
    pub home: String,
    pub created_at: CreatedAt,
    /// When it ended, if it has.
    pub ended: Option<Timestamp>,
}

/// A message waiting for a crew.
#[derive(Clone, Debug)]
pub struct Waiting {
    /// It, at the home that stores it.
    pub message: MessageRef,
    pub resource: Resource<Message>,
    /// Who sent it.
    pub made_by: By,
}

/// A message that an earlier turn to a crew may have carried: one that waits still, or one that waited
/// as the first of those was sent.
#[derive(Clone, Debug)]
pub struct Carriable {
    pub message: Waiting,
    pub sent: DateTime<Utc>,
    /// When it was received or dropped, where its record says so.
    pub until: Option<DateTime<Utc>>,
    /// Whether it waits still.
    pub waits: bool,
}

/// What waits for a crew session.
#[derive(Debug, Default)]
pub struct Due {
    /// Those to type, in the order they were sent.
    pub turns: Vec<Waiting>,
    /// Those typed already, which are held.
    pub held: Vec<MessageRef>,
}

/// The sessions of `role`'s crew in the convoy `convoy` at `home`, at every home, oldest first;
/// refused while one that may be of it cannot be read, as whether that ended is not known.
pub fn sessions_of(read: &impl EngineRead, convoy: RefIn<'_, Resource<Convoy>>, role: &str) -> Result<Vec<CrewSession>, ReadError> {
    let mut sessions = Vec::new();
    for session in read.walk(AgentSessionSpec::by_convoy(convoy))? {
        let session = session?;
        if session.get(AgentSessionSpec::ROLE)? != Some(role) {
            continue;
        }
        let ended = session.get(AgentSessionSpec::STATE)? != AgentSessionLabel::Live;
        sessions.push(CrewSession {
            name: session.name().to_owned(),
            home: session.home().to_owned(),
            created_at: session.created()?.unwrap_or(CreatedAt(0)),
            ended: ended.then(|| session.since(AgentSessionSpec::STATE)).transpose()?,
        });
    }
    sessions.sort_by_key(|session| session.created_at);
    Ok(sessions)
}

/// The sessions of the crew that `session` is of, itself among them, oldest first; none for one of no
/// crew.
fn crew_of(read: &impl EngineRead, session: &Record<AgentSessionSpec, impl HeldRecord>) -> Result<Vec<CrewSession>, ReadError> {
    match (session.get(AgentSessionSpec::CONVOY)?, session.get(AgentSessionSpec::ROLE)?) {
        (Some(convoy), Some(role)) => sessions_of(read, convoy, role),
        _ => Ok(Vec::new()),
    }
}

/// The sessions, at every home, of the crews that hold `inbox`: a convoy's seat, or a project's
/// standing role. None for any other inbox.
pub fn sessions_holding(read: &impl EngineRead, inbox: &Address) -> Result<Vec<CrewSession>, String> {
    let Some(project) = inbox.get(AddressKind::Project).filter(|_| inbox.kind() == AddressKind::Role) else { return Ok(Vec::new()) };
    let role = inbox.name();
    let project = Address::project(project).map_err(|error| error.to_string())?;
    let holding = || {
        let mut sessions = Vec::new();
        if inbox.get(AddressKind::Convoy).is_some() {
            for name in convoy_records(inbox) {
                for convoy in read.named::<ConvoySpec>(&name)? {
                    let convoy = convoy?;
                    sessions.extend(sessions_of(read, RefIn::new(convoy.name(), convoy.home()), role)?);
                }
            }
            return Ok(sessions);
        }
        for convoy in read.walk(ConvoySpec::open_by_role(&project, role))? {
            let convoy = convoy?;
            if stands_for(&project, convoy.get(ConvoySpec::LAUNCH_OF)?, role) {
                sessions.extend(sessions_of(read, RefIn::new(convoy.name(), convoy.home()), role)?);
            }
        }
        Ok(sessions)
    };
    let mut sessions = holding().map_err(|error: ReadError| format!("the crews holding {inbox}: {error}"))?;
    sessions.sort_by_key(|session| session.created_at);
    Ok(sessions)
}

/// Whether a convoy that is a launch of `launch_of` is a generation of `project`'s standing role `role`.
fn stands_for(project: &Address, launch_of: &str, role: &str) -> bool {
    standing_name(project.name(), role).is_ok_and(|name| name == launch_of)
}

/// The inboxes the crew of `session` holds, or held while it ran.
pub(crate) fn inboxes_of(read: &impl EngineRead, session: &Record<AgentSessionSpec, impl HeldRecord>) -> Result<BTreeSet<Address>, String> {
    let unread = |error: ReadError| error.to_string();
    let of = (session.get(AgentSessionSpec::CONVOY).map_err(unread)?, session.get(AgentSessionSpec::ROLE).map_err(unread)?);
    let (Some(convoy), Some(role)) = of else { return Ok(BTreeSet::new()) };
    let Some(held) = read.get::<ConvoySpec>(convoy.name, convoy.home).map_err(unread)? else { return Ok(BTreeSet::new()) };
    let project = held.get(ConvoySpec::PROJECT).map_err(unread)?.as_str();
    let project: Address = project.parse().map_err(|error| format!("convoy {}'s project: {error}", convoy.name))?;
    let mut inboxes = BTreeSet::from([seat_address(&project, convoy.name, role)?]);
    if stands_for(&project, held.get(ConvoySpec::LAUNCH_OF).map_err(unread)?, role) {
        inboxes.insert(project.child(AddressKind::Role, role).map_err(|error| error.to_string())?);
    }
    Ok(inboxes)
}

/// A message waiting, with when it was sent.
type Dated = (CreatedAt, MessageRef);

/// The messages pending at every home in `inboxes` for `crew`, which `own` reads: each with when it
/// was sent, in that order, a home's own in the order it admitted them. Those `held` are apart, by
/// name alone.
pub fn pending_for(
    read: &impl EngineRead,
    own: &str,
    inboxes: &BTreeSet<Address>,
    crew: &[CrewSession],
    held: &BTreeSet<String>,
) -> Result<(Vec<Dated>, Vec<MessageRef>), ReadError> {
    let mut typed = Vec::new();
    let first = crew.first().map(|session| session.created_at);
    let mut pending = Vec::new();
    for inbox in inboxes {
        // Another crew may have held a project's role before this one, where this one never ran.
        let seat = inbox.get(AddressKind::Convoy).is_some();
        for message in read.walk(MessageSpec::by_inbox(inbox, &MessageLabel::Pending))? {
            let message = message?;
            let home = message.home();
            if held.contains(message.name()) {
                typed.push(MessageRef::new(message.name(), home));
                continue;
            }
            // One that cannot be read waits for a build that can; those after it are given.
            let read = (|| Ok((message.get(MessageSpec::ADMITTED_SEQ)?, message.created()?.unwrap_or(CreatedAt(0)))))();
            let (admitted, created) = match read {
                Ok(read) => read,
                Err(ReadError::Unreadable { .. }) => continue,
                Err(error) => return Err(error),
            };
            let ran_there = || crew.iter().any(|session| session.home == home);
            if home == own || (!crew.is_empty() && (seat || ran_there() || first.is_some_and(|first| created >= first))) {
                pending.push((admitted, created, MessageRef::new(message.name(), home)));
            }
        }
    }
    Ok((in_order(pending), typed))
}

/// Messages, each with its place in its home's admission order and when it was created, in the order
/// they were sent.
fn in_order(mut messages: Vec<(u64, CreatedAt, MessageRef)>) -> Vec<Dated> {
    messages.sort_by(|(one, _, a), (other, _, b)| (&a.home, one).cmp(&(&b.home, other)));
    // A clock set back does not put a home's later message before its earlier one.
    let (mut home, mut latest) = (None, CreatedAt(i64::MIN));
    let mut dated: Vec<_> = messages
        .into_iter()
        .map(|(_, created, message)| {
            if home.as_ref() != Some(&message.home) {
                (home, latest) = (Some(message.home.clone()), CreatedAt(i64::MIN));
            }
            latest = latest.max(created);
            (latest, message)
        })
        .collect();
    dated.sort_by_key(|(at, _)| *at);
    dated
}

/// Those of `pending` that no session has received, each read whole; one that cannot be waits for a
/// build that can.
fn unreceived(read: &ViewRead, service: &Service, receipts: &StoreLog, pending: Vec<Dated>) -> Result<Vec<(CreatedAt, Waiting)>, String> {
    let mut waiting = Vec::new();
    for (at, message) in pending {
        if !receivers(service, receipts, &message)?.is_empty() {
            continue;
        }
        match read.found::<Resource<Message>>(&message.name, &message.home) {
            Ok(Some(held)) => {
                waiting.push((at, Waiting { message, resource: Arc::unwrap_or_clone(held.value), made_by: held.made_by }));
            }
            Ok(None) | Err(StoreError::Unreadable { .. }) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(waiting)
}

/// Whether the message of which this is the snapshot still needs its receipts: a host given it as
/// pending without them would type it again. One this build cannot read may be pending.
pub(crate) fn needs_receipts(message: &Snapshot) -> bool {
    message.decode::<Resource<Message>>().map_or(true, |message| *message.state() == MessageState::Pending)
}

/// Who has a receipt for `message`, at any home, and by which transport.
pub(crate) fn receivers(service: &Service, receipts: &StoreLog, message: &MessageRef) -> Result<Vec<(Receiver, Transport)>, String> {
    service
        .with_reader(|store| {
            let mut read = store.read()?;
            let log =
                receipts.receipt_log(&mut read, &message.home, [&*message.name]).map_err(|error| StoreError::Stream(error.to_string()))?;
            let received = log.lookup(&Ref::<Receipts>::new(&*message.name));
            Ok(received.map(|(_, rows)| rows.iter().map(|(receiver, transport)| (receiver.clone(), *transport)).collect()))
        })
        .map(Option::unwrap_or_default)
        .map_err(|error| error.to_string())
}

impl MessagePrimitives {
    /// The sessions, at every home, of the crew that session `name` here is of, itself among them,
    /// oldest first.
    pub fn crew_sessions(&self, name: &str) -> Result<Vec<CrewSession>, String> {
        let read = self.read().map_err(|error| error.to_string())?;
        let state = read.in_place();
        let session = state.get::<AgentSessionSpec>(name, &self.home).map_err(|error| error.to_string())?;
        session.map_or(Ok(Vec::new()), |session| crew_of(&state, &session)).map_err(|error| error.to_string())
    }

    /// The sessions, at every home, of the crews that hold `inbox`, oldest first.
    pub fn sessions_holding(&self, inbox: &Address) -> Result<Vec<CrewSession>, String> {
        sessions_holding(&self.read().map_err(|error| error.to_string())?.in_place(), inbox)
    }

    /// The messages waiting in `inboxes` that crew session `consumer` here may be given now,
    /// whichever home stores them, in the order they were sent. While a session of its crew at
    /// another home has not ended, that session may take what it was given, and one here that is
    /// `unsettled` may have: until then this one is given only what this home admitted after it
    /// started, which reached the other home behind its start, and none of that ahead of an earlier
    /// message while the other home is followed, as its session's end is on the way. One that a newer
    /// session replaced is given nothing, and nothing is given to a seat whose convoy has ended. Those
    /// `rules` only note are received here, and those `held` are only named.
    pub async fn waiting_for(
        &self,
        consumer: &Receiver,
        inboxes: &BTreeSet<Address>,
        rules: &Rules,
        held: &BTreeSet<String>,
        unsettled: impl Fn(&str) -> bool,
    ) -> Result<Due, String> {
        let read = self.read().map_err(|error| error.to_string())?;
        let unread = |error: ReadError| error.to_string();
        let (began, crew) = {
            let state = read.in_place();
            let Some(own) = state.get::<AgentSessionSpec>(&consumer.id, &self.home).map_err(unread)? else { return Ok(Due::default()) };
            (own.created().map_err(unread)?.unwrap_or(CreatedAt(0)), crew_of(&state, &own).map_err(unread)?)
        };
        let mut due = Due::default();
        let running = crew.iter().filter(|session| session.ended.is_none());
        let others: Vec<_> = running.filter(|session| session.home != self.home || unsettled(&session.name)).collect();
        if others.iter().any(|session| session.created_at > began) {
            return Ok(due);
        }
        let mut open = BTreeSet::new();
        for inbox in inboxes {
            if ended_seat(&read.in_place(), inbox).map_err(unread)?.is_none() {
                open.insert(inbox.clone());
            }
        }
        let (pending, typed) = pending_for(&read.in_place(), &self.home, &open, &crew, held).map_err(unread)?;
        due.held = typed;
        let (service, receipts, views) = (Arc::clone(&self.service), self.receipts.clone(), read.clone());
        // SQLite reads: off the async workers.
        let mut waiting = tokio::task::spawn_blocking(carry(move || unreceived(&views, &service, &receipts, pending)))
            .await
            .map_err(|error| error.to_string())??;
        if !others.is_empty() {
            let ready = |at: CreatedAt, home: &str| home == self.home && at > began;
            if self.settling(others.iter().copied()) {
                let first_held = waiting.iter().position(|(at, waiting)| !ready(*at, &waiting.message.home));
                waiting.truncate(first_held.unwrap_or(waiting.len()));
            }
            waiting.retain(|(at, waiting)| ready(*at, &waiting.message.home));
        }
        for (_, waiting) in waiting {
            let mode = flotilla_inbox::mode_of(&waiting.message.name, waiting.resource.spec(), rules);
            if mode != Transport::Turn {
                self.note(consumer, &waiting.message, mode).await;
            } else {
                due.turns.push(waiting);
            }
        }
        Ok(due)
    }

    /// Whether the end of each of `sessions` can still be heard: its home is this one or is followed.
    pub(crate) fn settling<'a>(&self, mut sessions: impl Iterator<Item = &'a CrewSession>) -> bool {
        let followed = self.followed_homes();
        sessions.all(|session| session.home == self.home || followed.contains(&session.home))
    }

    /// Records the receipt and delivery of `message`, which its rule only notes.
    async fn note(&self, consumer: &Receiver, message: &MessageRef, mode: Transport) {
        let noted = match self.receive(consumer, message, mode).await {
            Ok(()) => self.record_delivery(consumer, message, mode).await,
            Err(error) => Err(error),
        };
        if let Err(error) = noted {
            tracing::warn!(message_id = %message.name, %error, "a notify or mute message was not received");
        }
    }

    /// The messages that a turn which carried some of `waiting` may have carried, in the order they were
    /// sent: those, and every other sent to `inboxes` by `by` that had not been received or dropped when
    /// the first of them was sent, but for those `known` to be in no such turn.
    pub fn carriable(
        &self,
        inboxes: &BTreeSet<Address>,
        waiting: &[Waiting],
        by: DateTime<Utc>,
        known: impl Fn(&str) -> bool,
    ) -> Result<Vec<Carriable>, String> {
        let unread = |error: ReadError| error.to_string();
        let read = self.read().map_err(|error| error.to_string())?;
        let state = read.in_place();
        let mut waits: BTreeMap<&MessageRef, &Waiting> = waiting.iter().map(|waiting| (&waiting.message, waiting)).collect();
        let mut messages = Vec::new();
        for message in waits.keys() {
            if let Some(held) = state.get::<MessageSpec>(&message.name, &message.home).map_err(unread)? {
                let created = held.created().map_err(unread)?.unwrap_or(CreatedAt(0));
                messages.push((held.get(MessageSpec::ADMITTED_SEQ).map_err(unread)?, created, (*message).clone()));
            }
        }
        let Some(first) = messages.iter().map(|(_, created, _)| *created).min() else { return Ok(Vec::new()) };
        let by = CreatedAt::from_datetime(&by);
        for inbox in inboxes {
            for label in [MessageLabel::Pending, MessageLabel::Awaiting, MessageLabel::Settled, MessageLabel::Dropped] {
                for message in state.walk(MessageSpec::by_inbox(inbox, &label)).map_err(unread)? {
                    let message = message.map_err(unread)?;
                    let reference = MessageRef::new(message.name(), message.home());
                    if waits.contains_key(&reference) || known(message.name()) {
                        continue;
                    }
                    let entry = || {
                        let ended = label != MessageLabel::Pending && CreatedAt::from(message.since(MessageSpec::STATE)?) < first;
                        let created = message.created()?.unwrap_or(CreatedAt(0));
                        Ok((!ended && created <= by).then_some((message.get(MessageSpec::ADMITTED_SEQ)?, created)))
                    };
                    match entry() {
                        Ok(Some((admitted, created))) => messages.push((admitted, created, reference)),
                        Ok(None) | Err(ReadError::Unreadable { .. }) => {}
                        Err(error) => return Err(unread(error)),
                    }
                }
            }
        }
        let mut carriable = Vec::new();
        for (sent, message) in in_order(messages) {
            let sent = sent.to_datetime();
            if let Some(waiting) = waits.remove(&message) {
                carriable.push(Carriable { message: waiting.clone(), sent, until: None, waits: true });
                continue;
            }
            let (resource, made_by) = match read.found::<Resource<Message>>(&message.name, &message.home) {
                Ok(Some(held)) => (Arc::unwrap_or_clone(held.value), held.made_by),
                Ok(None) | Err(StoreError::Unreadable { .. }) => continue,
                Err(error) => return Err(error.to_string()),
            };
            let ended = (*resource.state() != MessageState::Pending).then(|| resource.state().delivered_at().unwrap_or(resource.since()));
            if ended.is_some_and(|ended| CreatedAt::from(ended) < first) {
                continue;
            }
            let until = ended.and_then(|ended| ended.to_datetime());
            carriable.push(Carriable { message: Waiting { message, resource, made_by }, sent, until, waits: false });
        }
        Ok(carriable)
    }

    /// [`Self::carriable`], in the inboxes of the crew that session `name` here is of.
    pub fn carriable_as_it_ends(
        &self,
        name: &str,
        waiting: &[Waiting],
        by: DateTime<Utc>,
        known: impl Fn(&str) -> bool,
    ) -> Result<Vec<Carriable>, String> {
        let inboxes = {
            let read = self.read().map_err(|error| error.to_string())?;
            let state = read.in_place();
            match state.get::<AgentSessionSpec>(name, &self.home).map_err(|error| error.to_string())? {
                Some(own) => inboxes_of(&state, &own)?,
                None => return Ok(Vec::new()),
            }
        };
        self.carriable(&inboxes, waiting, by, known)
    }

    /// The messages waiting in the inboxes of the crew that session `name` here is of.
    pub fn waiting_as_it_ends(&self, name: &str) -> Result<Vec<Waiting>, String> {
        let read = self.read().map_err(|error| error.to_string())?;
        let state = read.in_place();
        let Some(own) = state.get::<AgentSessionSpec>(name, &self.home).map_err(|error| error.to_string())? else {
            return Ok(Vec::new());
        };
        let inboxes = inboxes_of(&state, &own)?;
        let crew = crew_of(&state, &own).map_err(|error| error.to_string())?;
        Ok(self.waiting_at(&read, &inboxes, &crew)?.into_iter().map(|(_, waiting)| waiting).collect())
    }

    /// The messages waiting at every home in `inboxes` for `crew`, in the order they were sent.
    fn waiting_at(&self, read: &ViewRead, inboxes: &BTreeSet<Address>, crew: &[CrewSession]) -> Result<Vec<(CreatedAt, Waiting)>, String> {
        let (pending, _) = pending_for(&read.in_place(), &self.home, inboxes, crew, &BTreeSet::new()).map_err(|error| error.to_string())?;
        unreceived(read, &self.service, &self.receipts, pending)
    }

    /// Who has a receipt for `message`, at any home, and by which transport.
    pub(crate) fn receivers(&self, message: &MessageRef) -> Result<Vec<(Receiver, Transport)>, String> {
        receivers(&self.service, &self.receipts, message)
    }

    /// Whether `message`, at whichever home, is to a seat whose convoy has ended: no launch follows there.
    pub fn to_ended_seat(&self, message: &MessageRef) -> Result<bool, String> {
        let read = self.read().map_err(|error| error.to_string())?;
        let state = read.in_place();
        let Some(held) = state.get::<MessageSpec>(&message.name, &message.home).map_err(|error| error.to_string())? else {
            return Ok(false);
        };
        let inbox = held.get(MessageSpec::INBOX).map_err(|error| error.to_string())?;
        Ok(ended_seat(&state, &inbox.as_str().parse::<Address>().map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?
            .is_some())
    }

    /// Whether no session has received `message`.
    pub fn unreceived(&self, message: &MessageRef) -> Result<bool, String> {
        Ok(self.receivers(message)?.is_empty())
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
        let held = {
            let state = read.in_place();
            let held = state.get::<MessageSpec>(&message.name, &message.home).map_err(|error| failed(error.to_string()))?;
            held.map(|held| held.get(MessageSpec::STATE)).transpose().map_err(|error| failed(error.to_string()))?
        };
        let Some(held) = held else {
            return Err(flotilla_inbox::Error::Message(WriteError::Unknown(message.name.to_string())));
        };
        let received = self.receivers(message).map_err(failed)?;
        if received.iter().any(|(receiver, _)| receiver == consumer) {
            return Ok(());
        }
        match held {
            MessageLabel::Pending => {}
            MessageLabel::Awaiting => return refused(MessageRefusal::WrongState),
            MessageLabel::Settled | MessageLabel::Dropped => return refused(MessageRefusal::Ended),
        }
        let (sessions, name, message, now) = (Arc::clone(&self.sessions), consumer.id.to_string(), message.clone(), self.world.now());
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
        let sessions = sessions_holding(&read.in_place(), &resource.spec().inbox)?;
        let mut running = sessions.iter().rev().filter(|session| session.ended.is_none());
        let Some(newest) = running.next() else { return Ok(None) };
        let earlier: Vec<_> = running.filter(|session| session.home != newest.home).collect();
        let ready = |at: CreatedAt, home: &str| home == newest.home && at > newest.created_at;
        if ready(created, home) {
            let Some(last) = earlier.first().filter(|_| self.settling(earlier.iter().copied())) else { return Ok(None) };
            let inboxes = BTreeSet::from([resource.spec().inbox.clone()]);
            let waiting = self.waiting_at(read, &inboxes, &sessions)?;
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

/// The names of the sessions homed at `home` in one of `states`, in order. No index names a session
/// by its state. One whose state does not read is not named.
pub fn sessions_in(read: &impl EngineRead, home: &str, states: &[AgentSessionLabel]) -> Result<Vec<String>, ReadError> {
    let mut names = Vec::new();
    for session in read.every_at::<AgentSessionSpec>(home)? {
        let session = session?;
        match session.get(AgentSessionSpec::STATE) {
            Ok(state) if states.contains(&state) => names.push(session.name().to_owned()),
            Ok(_) | Err(ReadError::Unreadable { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(names)
}

/// The launches `<of>#<n>` of session `of` at `home`, those numbered before `before`, identified with
/// a thread of `harness`: each one's number, name and thread. Refused at one that does not read.
pub fn threads_of_launches(
    read: &impl EngineRead,
    home: &str,
    of: &str,
    before: Option<u64>,
    harness: &str,
) -> Result<Vec<(u64, String, String)>, ReadError> {
    let prefix = format!("{of}#");
    let mut threads = Vec::new();
    for session in read.prefixed_at::<AgentSessionSpec>(&prefix, home)? {
        let session = session?;
        let number = session.name()[prefix.len()..].parse::<u64>().ok();
        let Some(number) = number.filter(|number| before.is_none_or(|before| *number < before)) else { continue };
        if session.datum(AgentSessionSpec::STATE, AgentSessionState::HARNESS)? == Some(harness) {
            let thread = session.datum(AgentSessionSpec::STATE, AgentSessionState::THREAD_ID)?;
            threads.extend(thread.map(|thread| (number, session.name().to_owned(), thread.to_owned())));
        }
    }
    Ok(threads)
}

/// The live sessions at `home` of seat `parent` in `convoy`, by name; none once the seat `role` has
/// had a session there. Refused at one of the convoy's that does not read: it may be either's.
pub fn live_parents(
    read: &impl EngineRead,
    home: &str,
    convoy: &flotilla_state_machines::machines::convoy::ConvoyId,
    role: &str,
    parent: &str,
) -> Result<Vec<String>, ReadError> {
    let mut parents = Vec::new();
    for session in read.walk(AgentSessionSpec::by_convoy(convoy))? {
        let session = session?;
        if session.home() != home {
            continue;
        }
        let of = session.get(AgentSessionSpec::ROLE)?;
        if of == Some(role) {
            return Ok(Vec::new());
        }
        if of == Some(parent) && session.get(AgentSessionSpec::STATE)? == AgentSessionLabel::Live {
            parents.push(session.name().to_owned());
        }
    }
    parents.sort_unstable();
    Ok(parents)
}
