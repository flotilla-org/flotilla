//! What waits for a session flotilla did not start (#5459). Such a session asks for its messages
//! with `session.wait`, where a crew has them typed: the wait reads them through the crews' own
//! reader ([`MessagePrimitives::waiting_for`]) and what it hands over stays waiting until the
//! session's receipt, which `session.wait`'s next call, an acknowledgement or an answer writes. What
//! was handed over is held in memory: it marks a message returned again, and tells the home of a
//! convoy that asked a question whether anyone was listening. A restart forgets it, and the message
//! is returned as if for the first time.
//!
//! A question a convoy's crew asks the session that started it is a message from the crew's seat
//! expecting a reply, and an AwaitingReply record of kind [`QUESTION`] about that seat at the
//! convoy's home: beside a stall's record, which one of the seat's supervising crews may hold, so
//! neither replaces the other.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use flotilla_address::{Address, Kind};
use flotilla_inbox::Observations;
use flotilla_messaging::{AskedSession, OutsideSession, SessionQuestion};
use flotilla_resources::outside_session;
use flotilla_schema::{
    read::{EngineRead, HeldRecord, Record},
    reads::carry,
    By, ReadError, Timestamp,
};
use flotilla_state_machines::{
    machines::{
        agent_session::{AgentSessionLabel, AgentSessionSpec},
        consumer::Receiver,
        convoy::{ConvoyLabel, ConvoySpec},
        message::{Expectation, Message, MessageLabel, MessageSpec, MessageState},
    },
    Resource,
};

use super::{address_in, attentions::replied_to, awaiting::QUESTION, crews::Waiting, roles::STARTED_CONVOYS, MessagePrimitives};

impl MessagePrimitives {
    /// The messages waiting for the session at `address`, connected here, in the order they were
    /// sent: those it has not received.
    pub async fn session_waiting(&self, address: &Address) -> Result<Vec<Waiting>, String> {
        let name = address.name();
        if outside_session(address).is_none_or(|(home, _)| home != self.home) || !self.sessions.connected(name) {
            return Err(format!("session `{address}` is not connected here"));
        }
        let consumer = self.consumer(name);
        let due = self
            .waiting_for(&consumer, &BTreeSet::from([address.clone()]), &flotilla_inbox::Rules::default(), &BTreeSet::new(), |_| false)
            .await?;
        // One received, answered or withdrawn since it was handed over is remembered no longer.
        let waiting: BTreeSet<&str> = due.turns.iter().map(|turn| &*turn.message.name).collect();
        let mut handed = self.handed.lock().expect("handed messages");
        if let Some(held) = handed.get_mut(address) {
            held.retain(|message| waiting.contains(message.as_str()));
            if held.is_empty() {
                handed.remove(address);
            }
        }
        drop(handed);
        Ok(due.turns)
    }

    /// Notes that `message`, in the inbox of the session at `address`, was handed over: whether it
    /// had been before.
    pub fn hand_over(&self, address: &Address, message: &str) -> bool {
        !self.handed.lock().expect("handed messages").entry(address.clone()).or_default().insert(message.to_owned())
    }

    /// Whether a wait of the session `message` is to was handed it, or the session took it: for a
    /// message homed here, as its session's home answers a convoy's.
    pub fn was_handed(&self, message: &Address) -> Result<bool, String> {
        let Some(inbox) = message.parent() else { return Ok(false) };
        if self.handed.lock().expect("handed messages").get(&inbox).is_some_and(|held| held.contains(message.as_str())) {
            return Ok(true);
        }
        let read = self.read().map_err(|error| error.to_string())?;
        let state = read.in_place();
        let held = state.get::<MessageSpec>(message.as_str(), &self.home).map_err(|error| error.to_string())?;
        held.map_or(Ok(false), |message| taken(&message)).map_err(|error| error.to_string())
    }

    /// Whether the session `message` is to was listening: a wait of its own was handed the message,
    /// as its home knows, asked there when it is another. An open connection is not listening, nor
    /// is a home that does not answer known to be.
    pub async fn listening(&self, message: &Address) -> bool {
        let Some(home) = message.get(Kind::Host) else { return false };
        if home == self.home {
            return self.was_handed(message).unwrap_or_else(|error| {
                tracing::debug!(%message, %error, "whether a session was handed a message was not read");
                false
            });
        }
        match self.delivery.get() {
            Some(delivery) => delivery.handed(home, message).await,
            None => false,
        }
    }

    /// The session at `address`, one flotilla did not start, as this replica holds it.
    pub fn outside_session(&self, address: &Address) -> Result<Option<OutsideSession>, String> {
        let Some((home, name)) = outside_session(address) else { return Ok(None) };
        let read = self.read().map_err(|error| error.to_string())?;
        let session = outside_at(&read.in_place(), name, home).map_err(|error| error.to_string())?;
        Ok(session.map(|session| OutsideSession { on_behalf_of: session.on_behalf_of.map(|person| self.recorded(person)), ..session }))
    }

    /// The person `by` acts for: the one the session says it works for, or whoever its convoy's
    /// makers, one after another, work for. None for a person, who acts for no one else, and where
    /// this replica does not hold what says so.
    pub fn acts_for(&self, by: &By) -> Result<Option<Address>, String> {
        let read = self.read().map_err(|error| error.to_string())?;
        Ok(acts_for(&read.in_place(), by).map_err(|error| error.to_string())?.map(|person| self.recorded(person)))
    }

    /// `person`, as a record says them, as a record made now would.
    fn recorded(&self, person: Address) -> Address {
        Address::root(Kind::Person, &self.person_names().recorded(person.name())).unwrap_or(person)
    }

    /// How question `message`, sent to a session, stands in this replica.
    pub fn asked_session(&self, message: &Address) -> Result<AskedSession, String> {
        let (Some(inbox), record) = (message.parent(), message.name()) else { return Ok(AskedSession::Gone) };
        let Some((id, home)) = self.locate_in(&inbox, record)? else { return Ok(AskedSession::Unheld) };
        let read = self.read().map_err(|error| error.to_string())?;
        asked(&read.in_place(), &id, &home).map_err(|error| error.to_string())
    }

    /// The questions homed here that sessions are asked and have not answered: each AwaitingReply
    /// record of kind [`QUESTION`] still open.
    pub fn open_questions(&self) -> Result<Vec<SessionQuestion>, String> {
        let open = self.awaiting.open_of_kind(QUESTION)?;
        Ok(open
            .into_iter()
            .filter_map(|record| {
                let spec = record.spec();
                Some(SessionQuestion {
                    message: spec.message.name.parse().ok()?,
                    seat: spec.sender.clone(),
                    asked_at: record.since().to_datetime().unwrap_or_else(flotilla_resources::clock::now),
                    text: spec.report.as_deref().map(str::to_owned).unwrap_or_default(),
                    reason: spec.stall_reason.map(super::awaiting::read_reason),
                    proposed_disposition: spec.proposed_disposition.map(super::awaiting::read_disposition),
                })
            })
            .collect())
    }

    /// Withdraws the open questions homed here from `seats`, crew roles' addresses, for `reason`:
    /// each session's home then drops its message. The records withdrawn.
    pub async fn end_questions(&self, namespace: &str, seats: &[String], reason: &str) -> Result<Vec<String>, String> {
        if seats.is_empty() || !self.awaiting.any_open(QUESTION)? {
            return Ok(Vec::new());
        }
        let roles = self.roles(namespace).await?;
        let subjects = seats.iter().map(|seat| roles.stall_subject(seat)).collect::<Result<Vec<_>, _>>()?;
        let (awaiting, reason, now) = (std::sync::Arc::clone(&self.awaiting), reason.to_owned(), self.world.now());
        tokio::task::spawn_blocking(carry(move || awaiting.end_about(QUESTION, &subjects, None, &reason, now)))
            .await
            .map_err(|error| error.to_string())?
    }

    /// The question seat `seat` has asked the session at `session` since `began`, if this replica
    /// holds it: its message and whether it was answered.
    pub(crate) fn question_to_session(
        &self,
        session: &Address,
        seat: &Address,
        began: DateTime<Utc>,
    ) -> Result<Option<(Address, bool)>, String> {
        let asks = |message: &Resource<Message>| {
            message.spec().sender == *seat && message.spec().expectation == Expectation::Reply && !message.spec().references.is_empty()
        };
        for label in [MessageLabel::Pending, MessageLabel::Awaiting] {
            if let Some((_, open)) = self.in_inbox(session, label)?.into_iter().rev().find(|(_, message)| asks(message)) {
                return Ok(Some((open.name().parse().map_err(|error| format!("message `{}`: {error}", open.name()))?, false)));
            }
        }
        for (home, settled) in self.settled_since(session, Timestamp::from_datetime(&began))? {
            if asks(&settled) && self.answered(settled.name(), home)? {
                return Ok(Some((settled.name().parse().map_err(|error| format!("message `{}`: {error}", settled.name()))?, true)));
            }
        }
        Ok(None)
    }
}

/// Whether a session has taken `message`.
fn taken(message: &Record<MessageSpec, impl HeldRecord>) -> Result<bool, ReadError> {
    Ok(message.datum(MessageSpec::STATE, MessageState::RECEIVER.then(Receiver::ID))?.is_some())
}

/// The session `name` at `home`, one flotilla did not start.
pub fn outside_at(read: &impl EngineRead, name: &str, home: &str) -> Result<Option<OutsideSession>, ReadError> {
    let Some(session) = read.get::<AgentSessionSpec>(name, home)? else { return Ok(None) };
    let claimed = session.get(AgentSessionSpec::ON_BEHALF_OF)?;
    Ok(Some(OutsideSession {
        on_behalf_of: claimed.map(|claimed| address_in(claimed.as_str(), &session, "on_behalf_of")).transpose()?,
        ended: session.get(AgentSessionSpec::STATE)? != AgentSessionLabel::Live,
    }))
}

/// As [`MessagePrimitives::acts_for`].
fn acts_for(read: &impl EngineRead, by: &By) -> Result<Option<Address>, ReadError> {
    let mut asker = by.address().filter(|asker| asker.kind() == Kind::Session);
    let mut convoys = BTreeSet::new();
    while let Some(session) = asker {
        if let Some((home, name)) = outside_session(&session) {
            return Ok(outside_at(read, name, home)?.and_then(|session| session.on_behalf_of));
        }
        let (Some(home), Some(convoy)) = (session.get(Kind::Host), session.get(Kind::Convoy)) else { return Ok(None) };
        if !convoys.insert((home.to_owned(), convoy.to_owned())) {
            return Ok(None);
        }
        let Some(convoy) = read.get::<ConvoySpec>(convoy, home)? else { return Ok(None) };
        asker = convoy.made_by()?.address();
        if asker.as_ref().is_some_and(|maker| maker.kind() == Kind::Person) {
            return Ok(asker);
        }
        asker = asker.filter(|asker| asker.kind() == Kind::Session);
    }
    Ok(None)
}

/// How the question `id` homed at `home`, sent to a session, stands.
pub fn asked(read: &impl EngineRead, id: &str, home: &str) -> Result<AskedSession, ReadError> {
    let Some(message) = read.get::<MessageSpec>(id, home)? else { return Ok(AskedSession::Unheld) };
    if replied_to(read, id, home)? {
        return Ok(AskedSession::Answered);
    }
    if message.get(MessageSpec::STATE)? == MessageLabel::Dropped {
        return Ok(AskedSession::Gone);
    }
    Ok(if taken(&message)? { AskedSession::Taken } else { AskedSession::Waits })
}

/// Whether `convoy`, once ended, still owes the session that started it the news of its end: a
/// session flotilla did not start, live as this replica holds it, whose inbox holds no such message
/// at any home, open or ended. The convoy does not retire and the session does not end until it is
/// sent.
pub fn owes_its_end(read: &impl EngineRead, convoy: &Record<ConvoySpec, impl HeldRecord>) -> Result<bool, ReadError> {
    if !matches!(convoy.get(ConvoySpec::STATE)?, ConvoyLabel::Delivered | ConvoyLabel::Abandoned) {
        return Ok(false);
    }
    let Some(address) = convoy.made_by()?.address() else { return Ok(false) };
    let Some((home, session)) = outside_session(&address) else { return Ok(false) };
    let Some(session) = read.get::<AgentSessionSpec>(session, home)? else { return Ok(false) };
    if session.get(AgentSessionSpec::STATE)? != AgentSessionLabel::Live {
        return Ok(false);
    }
    let Some(ended) = convoy.since(ConvoySpec::STATE)?.to_datetime() else { return Ok(false) };
    let key = flotilla_resources::child_ended_key(convoy.name(), ended);
    for label in [MessageLabel::Pending, MessageLabel::Awaiting, MessageLabel::Settled, MessageLabel::Dropped] {
        for message in read.walk(MessageSpec::by_inbox(&address, &label))? {
            let message = message?;
            let sender = message.get(MessageSpec::SENDER)?.as_str();
            // An address ends in its own name.
            if sender.strip_suffix(STARTED_CONVOYS.name).is_none_or(|kind| !kind.ends_with(':')) {
                continue;
            }
            let record = flotilla_address::message_record_name(address.as_str(), sender, &key);
            if Address::message(&address, &record).is_ok_and(|told| told.as_str() == message.name()) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
