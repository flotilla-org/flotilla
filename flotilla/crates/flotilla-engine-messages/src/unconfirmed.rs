//! Messages typed into a crew session that cannot confirm them: closed as failed, with one notice
//! to a person for the session.
//!
//! The notice is an [`Attention`] whose subject is the session and whose references are the
//! messages, so the store says which session each was typed into. It is sent before they are
//! closed, and one that closes later sends it again with those it names already, in its place.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_address::{Address, Kind};
use flotilla_resources::attentions::sentence;
use flotilla_schema::{read::EngineRead, ReadError};
use flotilla_state_machines::{
    machines::{
        agent_session::AgentSessionSpec,
        message::{DropReason, Message, MessageState},
    },
    Resource,
};

use super::{
    attention::{Attention, Cause, Read},
    roles::{FleetRoles, OPERATOR, TURN_RULES},
    MessagePrimitives,
};

/// A crew session that cannot confirm what was typed into it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Unconfirmable {
    /// Its AgentSession.
    pub session: String,
    pub why: String,
    pub typed: Typed,
}

/// What is known of whether the messages were typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Typed {
    Known,
    /// They may have been, before the daemon restarted.
    BeforeRestart,
    /// They may have been, at the other home the session ran at.
    Elsewhere,
}

impl Unconfirmable {
    /// Why a message closed for it failed.
    fn detail(&self) -> String {
        let Self { session, why, typed } = self;
        let how = match typed {
            Typed::Known => format!("it was typed into {session}"),
            Typed::BeforeRestart => format!("it may have been typed into {session} before the daemon restarted"),
            Typed::Elsewhere => format!("it may have been typed into {session} on another host"),
        };
        format!(
            "{how}; {why}. The crew may have taken it up, so it is not typed again: look at what the crew did, and send it again if it did not"
        )
    }
}

impl MessagePrimitives {
    /// Closes `messages`, which `crew` cannot confirm: each is recorded as failed, never as received,
    /// and no launch is typed it again. A person is told first, so that a daemon that stops in
    /// between has told of them. After an error, closing them all again finishes the rest.
    pub async fn close_unconfirmed(&self, namespace: &str, crew: &Unconfirmable, messages: &[String]) -> Result<(), String> {
        let mut closing = Vec::new();
        for message in messages {
            let message = self.message(message).await.map_err(|error| error.to_string())?;
            closing.extend(message.filter(|message| *message.state() == MessageState::Pending));
        }
        self.tell_unconfirmed(namespace, crew, closing).await?;
        for message in messages {
            self.fail(message, &crew.detail()).await?;
        }
        Ok(())
    }

    /// Tells of `closing`: a person of the messages they sent, and the person who dispatched the
    /// crew's convoy of the rest. The fleet's own roles' messages are told to nobody.
    async fn tell_unconfirmed(&self, namespace: &str, crew: &Unconfirmable, closing: Vec<Resource<Message>>) -> Result<(), String> {
        let roles = self.roles(namespace).await?;
        let closing: Vec<_> = closing.into_iter().filter(|message| roles.role_of(&message.spec().sender).is_none()).collect();
        let Some(first) = closing.first() else { return Ok(()) };
        let (seat, dispatcher) = self.seat_of(namespace, &roles, &crew.session, first).await?;
        let session = seat.address.child(Kind::Session, &crew.session).map_err(|error| format!("session `{}`: {error}", crew.session))?;
        let session = Read { address: session, revision: seat.revision };
        let people = self.person_inboxes(namespace).await?;
        let mut told = BTreeMap::<Address, Vec<_>>::new();
        for message in closing {
            let sender = &message.spec().sender;
            let person = if people.contains(sender) { sender } else { &dispatcher };
            told.entry(person.clone()).or_default().push(message);
        }
        for (person, messages) in told {
            self.tell_person(&roles, crew, &session, person, messages).await?;
        }
        Ok(())
    }

    /// The convoy role that session `session` acts for, and the person who dispatched its convoy.
    /// Where the session or its convoy is not recorded, they are the inbox `message` is in, and the
    /// fleet's operator.
    async fn seat_of(
        &self,
        namespace: &str,
        roles: &FleetRoles,
        session: &str,
        message: &Resource<Message>,
    ) -> Result<(Read, Address), String> {
        // A crew's session is recorded at the home of the host it ran on.
        let read = self.read().map_err(|error| error.to_string())?;
        let seat = seat_run(&read.in_place(), session).map_err(|error| error.to_string())?;
        if let Some((convoy, role)) = &seat {
            if let Some((held, convoy)) = self.convoy_read(convoy).await? {
                let launch = &held.convoy.launch;
                let person = self.person_inbox(namespace, roles, launch.dispatcher().as_deref(), Some(&launch.project)).await?;
                let address = convoy.address.child(Kind::Role, role).map_err(|error| format!("role `{role}`: {error}"))?;
                return Ok((Read { address, revision: convoy.revision }, person));
            }
        }
        let operator = roles.person(OPERATOR.name).ok_or("the fleet has no operator role")?;
        Ok((Read { address: message.spec().inbox.clone(), revision: message.version().0.to_string() }, operator))
    }

    /// Tells `person` of `messages`, which `session` cannot confirm, in one notice with those an open
    /// notice names already. One a notice they acknowledged names is not told again.
    async fn tell_person(
        &self,
        roles: &FleetRoles,
        crew: &Unconfirmable,
        session: &Read,
        person: Address,
        messages: Vec<Resource<Message>>,
    ) -> Result<(), String> {
        let sender = roles.address(TURN_RULES.name);
        let of_session = |(home, notice): (String, Resource<Message>)| {
            let spec = notice.spec();
            let about = spec.subject().is_some_and(|subject| subject.address == session.address);
            (home == self.home() && Some(&spec.sender) == sender.as_ref() && about).then_some(notice)
        };
        let open: Vec<_> = self.pending_in(&person)?.into_iter().filter_map(of_session).collect();
        // A notice names a message only once it is admitted, and is acknowledged after that.
        let since = messages.iter().map(|message| message.since()).min().ok_or("there is no message to tell of")?;
        let acknowledged: Vec<_> = self.settled_since(&person, since)?.into_iter().filter_map(of_session).collect();
        let named: BTreeSet<&str> = open.iter().chain(&acknowledged).flat_map(names).collect();
        let untold: Vec<_> = messages.into_iter().filter(|message| !named.contains(message.name())).collect();
        if untold.is_empty() {
            return Ok(());
        }
        let mut told = Vec::new();
        // One that a newer notice replaced may still be open, its end not yet written.
        let mut seen = BTreeSet::new();
        for message in open.iter().flat_map(names).filter(|message| seen.insert(*message)) {
            told.extend(self.message(message).await.map_err(|error| error.to_string())?.filter(unconfirmed));
        }
        told.extend(untold);
        let messages = told
            .iter()
            .map(|message| {
                let address = message.name().parse().map_err(|error| format!("message `{}`: {error}", message.name()))?;
                Ok(Read { address, revision: message.version().0.to_string() })
            })
            .collect::<Result<_, String>>()?;
        let seat = match session.address.parent() {
            Some(seat) => self.party_called(&seat).await?,
            None => String::new(),
        };
        let mut from = BTreeMap::from([(person.clone(), "you".to_owned())]);
        for message in &told {
            let sender = &message.spec().sender;
            if !from.contains_key(sender) {
                from.insert(sender.clone(), self.party_called(sender).await?);
            }
        }
        let reason = notice(&seat, session.address.name(), crew, &from, &told);
        let spec = Attention { cause: Cause::Unconfirmed { session: session.clone(), messages }, reason }.spec(roles, person)?;
        self.send_replacing(spec, &open, None).await
    }
}

/// The messages `notice` names.
fn names(notice: &Resource<Message>) -> impl Iterator<Item = &str> {
    notice.spec().references.iter().filter(|reference| !reference.subject).map(|reference| reference.address.as_str())
}

/// Whether `message`, which a notice names, is closed or still to be: it did not end otherwise.
fn unconfirmed(message: &Resource<Message>) -> bool {
    matches!(message.state(), MessageState::Pending | MessageState::Dropped { reason: DropReason::Failed { .. }, .. })
}

/// What a person reads of `messages`, whose senders `from` names, which `session` of the crew
/// they call `seat` cannot confirm.
fn notice(seat: &str, session: &str, crew: &Unconfirmable, from: &BTreeMap<Address, String>, messages: &[Resource<Message>]) -> String {
    let (missed, them) = match messages.len() {
        1 => ("a message".to_owned(), "it"),
        many => (format!("{many} messages"), "them"),
    };
    let mut text = format!(
        "{}\n\
         Why: flotilla can't tell whether its session {session} got {them}: {}.\n\
         What to do: look at what the crew did, and send again whatever it missed. Flotilla won't send {them} again.\n",
        sentence(&format!("{seat} may have missed {missed}.")),
        crew.why
    );
    for spec in messages.iter().map(Resource::spec) {
        text.push_str(&format!("\n- From {}: {}", from[&spec.sender], flotilla_inbox::beginning(spec)));
    }
    text
}

/// The convoy and role session `session` acts for, at whichever home recorded it; none for one not
/// recorded or of no crew.
pub fn seat_run(read: &impl EngineRead, session: &str) -> Result<Option<(String, String)>, ReadError> {
    let Some(session) = read.named::<AgentSessionSpec>(session)?.next().transpose()? else { return Ok(None) };
    let (convoy, role) = (session.get(AgentSessionSpec::CONVOY)?, session.get(AgentSessionSpec::ROLE)?);
    Ok(convoy.zip(role).map(|(convoy, role)| (convoy.name.to_owned(), role.to_owned())))
}
