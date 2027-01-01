//! The message verbs (#5002) send, acknowledge and answer as their caller: a
//! person as the person consumer, from the role they hold, and a crew as its
//! own session, from its own seat or the inbox the message was addressed to.

use std::sync::Arc;

use flotilla_address::{Address, Kind as AddressKind};
use flotilla_crew::children::{ChildQuestion, QuestionMessages};
use flotilla_crew::{crew_ops::MessageAttribution, verbs::MessageSend};
use flotilla_daemon_api::action_events::ActionEvents;
use flotilla_engine_messages::{
    inbox_view::{waiting_on, INBOX},
    Taker, PEOPLE,
};
use flotilla_messaging::{Intent, IntentReference, QuestionStanding};
use flotilla_protocol::{By, CommandCaller};
use flotilla_protocol::{Command, CommandAction, CommandValue, PersonInboxItem, PersonInboxResponse};
use flotilla_resources::{
    attentions::Attentions,
    convoy_reads::{self, ConvoyRead},
    MessageRelation,
};
use flotilla_state_machines::machines::message::MessageBody;
use flotilla_state_machines::{machines::message::Message, Resource};
use flotilla_store::{keyed_table::KeyedTable, ConvoyName};

use super::InProcessDaemon;

impl InProcessDaemon {
    pub(super) async fn execute_action_person(&self, id: u64, command: &Command) -> Result<u64, String> {
        let events = ActionEvents { node_id: &self.node_id, sink: &self.event_sink };
        let identity = events.start(id, command.description().to_string());
        let result = self.person_action(&command.action).await.unwrap_or_else(|message| CommandValue::Error { message });
        events.finish(id, identity, result);
        Ok(id)
    }

    /// The command route's inbox, for a client of another host's daemon: the `inbox` table's rows
    /// and the message verbs' own operations.
    async fn person_action(&self, action: &CommandAction) -> Result<CommandValue, String> {
        let namespace = match action {
            CommandAction::PersonInbox { namespace: Some(namespace) }
            | CommandAction::PersonAcknowledge { namespace: Some(namespace), .. }
            | CommandAction::PersonAnswer { namespace: Some(namespace), .. } => namespace.clone(),
            _ => self.provisioning_namespace().await,
        };
        match action {
            CommandAction::PersonInbox { .. } => {
                let rows = waiting_on(self.inbox_table()?.as_ref(), PEOPLE).await?;
                let items = rows.iter().filter_map(PersonInboxItem::of_row).collect();
                Ok(CommandValue::PersonInbox(Box::new(PersonInboxResponse { items })))
            }
            CommandAction::PersonAcknowledge { message, .. } => {
                let message = self.message_named(&namespace, message).await?;
                self.acknowledge_in(&namespace, &message, &self.person(&By::current())?).await?;
                Ok(CommandValue::Ok)
            }
            CommandAction::PersonAnswer { message, body, .. } => {
                let message = self.message_named(&namespace, message).await?;
                self.answer_in(&namespace, &message, &self.person(&By::current())?, body).await?;
                Ok(CommandValue::Ok)
            }
            _ => Err("a person action selected the wrong handler".into()),
        }
    }

    /// The message a person names by its address, or by its record name in one of their inboxes.
    async fn message_named(&self, namespace: &str, message: &str) -> Result<Address, String> {
        if let Some(address) = message.parse::<Address>().ok().filter(|address| address.kind() == AddressKind::Message) {
            return Ok(address);
        }
        let located = self.message_primitives().locate_for_person(namespace, message).await?;
        let (name, _) = located.ok_or_else(|| format!("message `{message}` is in no person role's inbox"))?;
        name.parse().map_err(|error| format!("message `{message}`: {error}"))
    }
}

impl InProcessDaemon {
    /// The `inbox` table this daemon serves: where what waits on anyone is read.
    pub fn inbox_table(&self) -> Result<Arc<dyn KeyedTable>, String> {
        let serves = |table: &Arc<dyn KeyedTable>| table.description().tables.iter().any(|table| table.name == INBOX);
        self.keyed_tables().into_iter().find(serves).ok_or_else(|| "this daemon serves no inbox".into())
    }

    /// The namespace a message verb acts in for `caller`: a crew's own, else this host's.
    pub(super) async fn message_namespace(&self, caller: &CommandCaller) -> String {
        match &caller.crew {
            Some(crew) => crew.namespace.clone(),
            None => self.provisioning_namespace().await,
        }
    }

    /// Who `caller` takes `message` as: a crew as its own session; an agent flotilla did not start
    /// as its session, for a message to that session; anyone else, and that agent for any other
    /// message, as the person.
    fn taker(&self, caller: &CommandCaller, message: &Address) -> Result<Taker, String> {
        if let Some(crew) = &caller.crew {
            return Ok(Taker::Crew { session: crew.crew_id.clone() });
        }
        match caller.session().filter(|own| message.parent().as_ref() == Some(own)) {
            Some(session) => Ok(Taker::Outside { session }),
            None => self.person(&caller.by),
        }
    }

    /// The person `by` takes a message as: themselves, or whom the session of an agent flotilla did
    /// not start says it works for.
    fn person(&self, by: &By) -> Result<Taker, String> {
        let person = match by.address() {
            Some(address) if address.kind() == AddressKind::Person => Some(address),
            Some(address) => self.message_primitives().outside_session(&address)?.and_then(|session| session.on_behalf_of),
            None => None,
        };
        Ok(Taker::Person(person.map(|person| person.name().to_owned())))
    }

    /// `message.send` (#5002): `send`'s text to the crew member of its convoy in `namespace` that
    /// its vessel and role select, from `caller`: a crew from its own seat, an agent flotilla did
    /// not start from its session, anyone else from the role they hold in the convoy's project. Named from
    /// its invocation. The message's address.
    pub async fn message_send(&self, caller: &CommandCaller, namespace: &str, send: &MessageSend) -> Result<Address, String> {
        let sender = self.message_sender(caller)?;
        let attribution = MessageAttribution { invocation: Some(send.invocation.clone()), ..sender };
        let target = (send.vessel.as_deref(), send.role.as_deref());
        self.crew.send_message(namespace, &send.convoy, &send.text, target, attribution, send.expects_reply).await
    }

    /// Who a message `caller` sends is from: a crew's own seat, an agent flotilla did not start's own
    /// session, else the person.
    pub(super) fn message_sender(&self, caller: &CommandCaller) -> Result<MessageAttribution, String> {
        let Some(crew) = &caller.crew else { return Ok(MessageAttribution::operator(&caller.by)) };
        let own = convoy_reads::held(self.lifecycle_reads().as_ref(), &crew.convoy)
            .map_err(|error| format!("the sending crew's convoy `{}` is not read here: {error}", crew.convoy))?;
        Ok(MessageAttribution::seat(&own.launch.project, &crew.convoy, &crew.role))
    }

    /// `message.acknowledge` (#5002): `caller`'s receipt of `message`, which must be addressed to
    /// an inbox the caller holds: a person role's for a person, the crew's seat or the standing
    /// role it holds for a crew.
    pub async fn message_acknowledge(&self, caller: &CommandCaller, message: &Address) -> Result<(), String> {
        let namespace = self.message_namespace(caller).await;
        self.acknowledge_in(&namespace, message, &self.taker(caller, message)?).await
    }

    async fn acknowledge_in(&self, namespace: &str, message: &Address, taker: &Taker) -> Result<(), String> {
        self.message_primitives().acknowledge_as(namespace, message, taker).await.map(drop)
    }

    /// `message.answer` (#5002): `caller`'s receipt of `message`, then `text` as its reply, sent
    /// from the inbox it was addressed to back to its sender, or to the stalled seat for a stall the
    /// stall-judge told of (#5060). A message from any other fleet role is refused untaken. One answer per message: repeating it
    /// is a no-op, and a different one is refused. The reply's address.
    pub async fn message_answer(&self, caller: &CommandCaller, message: &Address, text: &str) -> Result<Address, String> {
        let namespace = self.message_namespace(caller).await;
        self.answer_in(&namespace, message, &self.taker(caller, message)?, text).await
    }

    /// `message.relaunch`: relaunches the standing role `message`, in a person's inbox, says runs
    /// with old settings, as `flotilla convoy roll` does. What was done.
    pub async fn message_relaunch(&self, caller: &CommandCaller, message: &Address) -> Result<String, String> {
        let namespace = self.message_namespace(caller).await;
        let address = self.message_primitives().drifted_convoy(&namespace, message).await?;
        let convoy = ConvoyName::of(&address).lookup(self.lifecycle_reads().as_ref())?;
        let convoy = convoy.ok_or_else(|| format!("no standing convoy `{address}` is held here"))?;
        self.standing().roll(self, &namespace, convoy.name()).await
    }

    async fn answer_in(&self, namespace: &str, message: &Address, taker: &Taker, text: &str) -> Result<Address, String> {
        if text.trim().is_empty() {
            return Err("an answer needs text".into());
        }
        let primitives = self.message_primitives();
        // Where the answer goes is settled before the receipt: one no one hears stays waiting.
        let receiver = primitives.answer_receiver(namespace, message).await?;
        let original = primitives.acknowledge_as(namespace, message, taker).await?;
        self.reply(namespace, &original, message.name(), receiver, text).await
    }

    /// Sends `body` as the one answer to `original`, whose record name is `message`: from the
    /// inbox it was addressed to, to `receiver` (its sender, or the seat a stall is about), with its
    /// references. The reply's address.
    async fn reply(
        &self,
        namespace: &str,
        original: &Resource<Message>,
        message: &str,
        receiver: Address,
        body: &str,
    ) -> Result<Address, String> {
        let primitives = self.message_primitives();
        let original = original.spec();
        let references = original
            .references
            .iter()
            .map(|reference| {
                let revision = flotilla_address::Revision::new(reference.revision.clone()).map_err(|error| error.to_string())?;
                let mut answered = IntentReference::new(reference.address.clone(), revision);
                answered.subject = reference.subject;
                Ok(answered)
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut reply = Intent::new(original.inbox.clone(), receiver, MessageRelation::Supervisor, body.to_owned());
        reply.references = references;
        reply.in_reply_to = Some(message.to_owned());
        let name = flotilla_address::message_record_name(reply.inbox.as_str(), reply.sender.as_str(), &format!("answer:{message}"));
        let address = Address::message(&reply.inbox, &name).map_err(|error| error.to_string())?;
        // One answer per message: repeating it is a no-op, and a different one is refused
        // rather than dropped by the engine's keyed admission.
        if let Some(sent) = primitives.find_stored(&name, &reply.inbox).await.map_err(|error| error.to_string())? {
            if !matches!(sent.resource.spec().body.value(), MessageBody::Text(text) if *text == reply.body) {
                return Err(format!("message `{message}` was already answered as `{name}`; one answer per message"));
            }
            return Ok(address);
        }
        self.publish_message(namespace, &name, &reply).await?;
        Ok(address)
    }
}

/// The messages started convoys' questions wait in, read from this home's message path (#5060).
struct QuestionsOnTheEngine(std::sync::Arc<flotilla_engine_messages::MessagePrimitives>);

#[async_trait::async_trait]
impl QuestionMessages for QuestionsOnTheEngine {
    async fn standing(&self, namespace: &str, convoy: &ConvoyRead, question: &ChildQuestion) -> Result<QuestionStanding, String> {
        let supervisor = question.supervisor.as_ref().map(|supervisor| (supervisor.convoy.as_str(), supervisor.role.as_str()));
        let seat = (convoy.name(), question.role.as_str());
        let starter = convoy.launch.starter();
        self.0.question_standing(namespace, seat, question.began_at, question.message.as_deref(), supervisor, starter.as_ref()).await
    }

    /// The stall-judge's messages come and go without their convoy changing.
    fn changes(&self) -> Option<tokio::sync::broadcast::Receiver<()>> {
        Attentions::changes(&*self.0)
    }
}

impl InProcessDaemon {
    /// Where `convoy.wait` reads the messages started convoys' questions wait in.
    pub fn question_messages(&self) -> std::sync::Arc<dyn QuestionMessages> {
        std::sync::Arc::new(QuestionsOnTheEngine(self.message_primitives()))
    }
}
