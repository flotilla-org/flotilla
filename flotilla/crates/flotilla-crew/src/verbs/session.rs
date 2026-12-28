//! The verbs on a session flotilla did not start (#5459): `session.wait`, with which such a session
//! hears its news, and `session.send`, with which any crew, person or session sends it a message.
//!
//! A crew is typed its messages; an outside session has no terminal flotilla may type into, so it
//! asks. `session.wait` acts on the session that calls it, which the route takes from its
//! connection, so an agent names nothing. It answers at once with everything waiting, oldest first,
//! else with the first message to come, else with nothing at its timeout.
//!
//! What a wait returned may never have been read: the call may be cut off, or the harness's answer
//! lost. So returning a message is no receipt. The session names what it read in its next wait's
//! `received`, which writes the receipt a crew's turn writes; answering or acknowledging a message
//! does too. A message without one is returned again, marked `again`.
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_address::{Address, Kind};
use flotilla_verbs::{Call, Duplicate, Failure, NativeVerb, Verb, VerbRegistry};
use serde_json::Value;

use super::{message::MessageCall, wait::cut_timeout, ConvoyCommands};

pub(super) fn register(registry: &mut VerbRegistry, commands: Arc<dyn ConvoyCommands>) -> Result<(), Duplicate> {
    registry.register(WaitSession { commands: Arc::clone(&commands) })?;
    registry.register(SendSession { commands })
}

/// Waits for the calling session's messages, at most `timeout` (default 50 seconds, at most 180):
/// each as `{message, from, about, text, needs_answer}`, oldest first, and `more` when others did
/// not fit.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "session.wait", subject = "session", effect = "write", idempotent, here, own_session)]
struct Wait {
    /// The messages of earlier waits you have read, as a list of the `message` addresses they gave.
    /// A message not named here, answered or acknowledged is given again.
    // JSON text too, as an older CLI sends every parameter.
    received: Option<Value>,
    /// How long to wait at most: a duration such as `90s`, `2m` or `1m 30s`, or a plain number of
    /// seconds; 50 seconds unless given. One wait is never longer than 180 seconds: a longer
    /// timeout is cut to that, and the answer's `timeout_cut` says so. Call again to keep waiting.
    timeout: Option<String>,
}

impl Wait {
    /// The messages named in `received`: a list of addresses, or its JSON text.
    fn received(&self) -> Result<Vec<Address>, Failure> {
        let refused = |what: &Value| Failure::Refused(format!("received: {what} is no list of message addresses"));
        let named = match &self.received {
            None | Some(Value::Null) => return Ok(Vec::new()),
            Some(Value::String(text)) if text.trim().is_empty() => return Ok(Vec::new()),
            Some(Value::String(text)) => serde_json::from_str::<Vec<String>>(text).map_err(|_| refused(&Value::from(text.as_str())))?,
            Some(value) => serde_json::from_value::<Vec<String>>(value.clone()).map_err(|_| refused(value))?,
        };
        named
            .iter()
            .map(|one| match one.parse::<Address>() {
                Ok(address) if address.kind() == Kind::Message => Ok(address),
                _ => Err(Failure::Refused(format!("received: `{one}` is no message address"))),
            })
            .collect()
    }
}

struct WaitSession {
    commands: Arc<dyn ConvoyCommands>,
}

#[async_trait]
impl NativeVerb for WaitSession {
    type Params = Wait;

    async fn run(&self, call: Call<'_>, params: &Wait) -> Result<Option<Value>, Failure> {
        let [session] = call.subjects else { return Err(Failure::Failed("a session waits for its own messages".into())) };
        let (timeout, cut) = cut_timeout(params.timeout.as_deref())?;
        let received = params.received()?;
        let mut answer = self.commands.session_wait(&session.address, received, timeout).await.map_err(Failure::Refused)?;
        if let Some(cut) = cut {
            answer["timeout_cut"] = Value::from(cut);
        }
        Ok(Some(answer))
    }
}

/// Sends a session flotilla did not start a message, as the caller: a crew from its own seat, a
/// session from itself, a person from the role they hold. The session reads it with its next
/// `session.wait`. The message is named from the invocation, so a repeat of the invocation is the
/// message already sent.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "session.send", subject = "session", effect = "write", invocation, here, result = "message", crew(any))]
struct Send {
    #[param(text)]
    text: String,
    /// Whether the sender awaits a reply.
    #[param(options("nothing", "reply"), default = "nothing")]
    expects: Option<String>,
}

/// A message to send to a session flotilla did not start, named from `invocation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSend {
    pub session: Address,
    pub text: String,
    pub expects_reply: bool,
    pub invocation: String,
}

struct SendSession {
    commands: Arc<dyn ConvoyCommands>,
}

#[async_trait]
impl NativeVerb for SendSession {
    type Params = Send;

    async fn run(&self, call: Call<'_>, params: &Send) -> Result<Option<Value>, Failure> {
        let [session] = call.subjects else { return Err(Failure::Failed("a message goes to one session at a time".into())) };
        let send = MessageCall::SendSession(SessionSend {
            session: session.address.clone(),
            text: params.text.clone(),
            expects_reply: params.expects.as_deref() == Some("reply"),
            invocation: call.invocation.to_owned(),
        });
        self.commands.message(call.caller, send).await.map(Some).map_err(Failure::Refused)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn received(value: Value) -> Result<Vec<String>, String> {
        let wait = Wait { received: Some(value), timeout: None };
        wait.received().map(|named| named.iter().map(ToString::to_string).collect()).map_err(|failure| format!("{failure:?}"))
    }

    // Behaviour (#5459): the messages a session read are a list of addresses, as JSON or as the
    // text a command line sends; anything else is refused rather than read as none, which would
    // have them returned forever.
    #[test]
    fn received_messages_are_addresses_as_json_or_text() {
        let (one, two) = ("host:h/session:outside-1/message:m1", "host:h/session:outside-1/message:m2");
        let both = vec![one.to_owned(), two.to_owned()];
        assert_eq!(received(json!([one, two])).unwrap(), both);
        assert_eq!(received(json!(format!("[\"{one}\", \"{two}\"]"))).unwrap(), both);
        assert!(received(json!("")).unwrap().is_empty());
        assert!(received(Value::Null).unwrap().is_empty());
        for refused in [json!([1]), json!({"message": one}), json!(["m1"]), json!("project:p/convoy:c")] {
            received(refused.clone()).expect_err(&format!("{refused} names no messages"));
        }
    }
}
