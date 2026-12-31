//! The message verbs (#5002): `message.send`, `message.acknowledge`, `message.answer` and
//! `message.relaunch`, called as the caller. A person sends from the role they hold and takes a message as the person
//! consumer, as `flotilla message acknowledge` and `answer` do; a crew sends from its own seat and
//! takes a message as its own session, so the record names it, never the operator.
//!
//! A send is a create verb on the receiving crew's convoy (`message.<verb>` with a `message`
//! result): a crew reaches its own convoy's crew, the convoys it started and those it supervises.
//! An acknowledgement or answer takes the message itself as its subject, and a crew reaches only
//! a message addressed to an inbox its session holds (`crew(inbox)`).
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_address::Address;
use flotilla_verbs::{Call, Duplicate, Failure, NativeVerb, Verb, VerbRegistry};
use serde_json::{json, Value};

use super::{convoy, session::SessionSend, vessel_name, ConvoyCommands};

/// What a message verb asks the daemon to do as its caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageCall {
    /// Sends a message. Answers `{"message": <address>}`.
    Send(MessageSend),
    /// Sends a session flotilla did not start a message (#5459). Answers `{"message": <address>}`.
    SendSession(SessionSend),
    /// The caller's receipt of `message`. Answers nothing.
    Acknowledge { message: Address },
    /// The caller's receipt of `message`, then `text` as its one reply. Answers
    /// `{"reply": <address>}`.
    Answer { message: Address, text: String },
    /// Relaunches the standing role `message` says runs with old settings. Answers
    /// `{"relaunched": <what was done>}`.
    Relaunch { message: Address },
}

/// A message to send: `text` to the crew member of `convoy` (a record name in `namespace`) that
/// `vessel` and `role` select, named from `invocation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageSend {
    pub namespace: Option<String>,
    pub convoy: String,
    pub text: String,
    pub vessel: Option<String>,
    pub role: Option<String>,
    pub expects_reply: bool,
    pub invocation: String,
}

pub(super) fn register(registry: &mut VerbRegistry, commands: Arc<dyn ConvoyCommands>) -> Result<(), Duplicate> {
    registry.register(SendMessage { commands: Arc::clone(&commands) })?;
    registry.register(AcknowledgeMessage { commands: Arc::clone(&commands) })?;
    registry.register(AnswerMessage { commands: Arc::clone(&commands) })?;
    registry.register(RelaunchRole { commands })
}

/// Sends the convoy's crew member a message, as the caller: a crew from its own seat, a person
/// from the role they hold in the convoy's project. It reopens no work. The message is named from
/// the invocation, so a repeat of the invocation is the message already sent.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "message.send", subject = "convoy", effect = "write", invocation, result = "message", crew(own, started, supervised))]
struct Send {
    #[param(text)]
    text: String,
    /// The crew role; inferred when exactly one active or completed crew member matches.
    role: Option<String>,
    /// The vessel, as its address or its name in the convoy; inferred when exactly one active or
    /// completed crew member matches.
    #[param(subject = "vessel")]
    vessel: Option<String>,
    /// Whether the sender awaits a reply.
    #[param(options("nothing", "reply"), default = "nothing")]
    expects: Option<String>,
}

/// Acknowledges a message addressed to the caller: its receipt. A message expecting nothing is
/// settled; one expecting a reply awaits it.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "message.acknowledge", subject = "message", effect = "write", idempotent, crew(inbox))]
struct Acknowledge {}

/// Answers a message addressed to the caller: its receipt, then the reply, sent from the inbox the
/// message was addressed to back to its sender. One answer per message.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "message.answer", subject = "message", effect = "write", idempotent, crew(inbox))]
struct Answer {
    #[param(text)]
    text: String,
}

/// Relaunches the standing role a message says is running with old settings, in the convoy it has,
/// with the settings it is declared with now, as `flotilla convoy roll` does. The message is
/// withdrawn once the role runs with them. One already running with them is left as it is.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "message.relaunch", subject = "message", effect = "write", idempotent)]
struct Relaunch {}

struct SendMessage {
    commands: Arc<dyn ConvoyCommands>,
}

struct AcknowledgeMessage {
    commands: Arc<dyn ConvoyCommands>,
}

struct AnswerMessage {
    commands: Arc<dyn ConvoyCommands>,
}

struct RelaunchRole {
    commands: Arc<dyn ConvoyCommands>,
}

/// The one message a verb runs on.
fn message(call: &Call<'_>) -> Result<Address, Failure> {
    let [subject] = call.subjects else { return Err(Failure::Failed("a message verb runs on one message at a time".into())) };
    Ok(subject.address.clone())
}

#[async_trait]
impl NativeVerb for SendMessage {
    type Params = Send;

    async fn run(&self, call: Call<'_>, params: &Send) -> Result<Option<Value>, Failure> {
        let (namespace, name) = convoy(&call)?;
        let vessel = params.vessel.as_deref().map(|text| vessel_name(&call.subjects[0].address, text)).transpose()?;
        let send = MessageCall::Send(MessageSend {
            namespace,
            convoy: name,
            text: params.text.clone(),
            vessel,
            role: params.role.clone(),
            expects_reply: params.expects.as_deref() == Some("reply"),
            invocation: call.invocation.to_owned(),
        });
        self.commands.message(call.caller, send).await.map(Some).map_err(Failure::Refused)
    }
}

#[async_trait]
impl NativeVerb for AcknowledgeMessage {
    type Params = Acknowledge;

    async fn run(&self, call: Call<'_>, _: &Acknowledge) -> Result<Option<Value>, Failure> {
        let message = message(&call)?;
        self.commands.message(call.caller, MessageCall::Acknowledge { message }).await.map(|_| None).map_err(Failure::Refused)
    }
}

#[async_trait]
impl NativeVerb for AnswerMessage {
    type Params = Answer;

    async fn run(&self, call: Call<'_>, params: &Answer) -> Result<Option<Value>, Failure> {
        let message = message(&call)?;
        let answer = MessageCall::Answer { message, text: params.text.clone() };
        self.commands.message(call.caller, answer).await.map(Some).map_err(Failure::Refused)
    }
}

#[async_trait]
impl NativeVerb for RelaunchRole {
    type Params = Relaunch;

    async fn run(&self, call: Call<'_>, _: &Relaunch) -> Result<Option<Value>, Failure> {
        let message = message(&call)?;
        self.commands.message(call.caller, MessageCall::Relaunch { message }).await.map(Some).map_err(Failure::Refused)
    }
}

/// The answer a relaunch gives: what was done.
pub fn relaunched(done: &str) -> Value {
    json!({ "relaunched": done })
}

/// The answer a send gives: the message's address.
pub fn sent(message: &Address) -> Value {
    json!({ "message": message.to_string() })
}

/// The answer an answer gives: the reply's address.
pub fn answered(reply: &Address) -> Value {
    json!({ "reply": reply.to_string() })
}
