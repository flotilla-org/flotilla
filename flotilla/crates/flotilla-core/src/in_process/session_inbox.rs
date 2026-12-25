//! What a session flotilla did not start hears and is sent (#5459): the operations of
//! `session.wait` and `session.send`. The wait reads the session's inbox through the crews' own
//! reader and follows the inbox's changes, so it reads nothing again on a timer; a wait dropped
//! while it waits has taken nothing.

use std::time::Duration;

use flotilla_address::{Address, Kind as AddressKind};
use flotilla_crew::{leaf_engine::Party, verbs::SessionSend};
use flotilla_engine_messages::{crews::Waiting, Taker};
use flotilla_messaging::{InboxChange, Intent, IntentExpectation};
use flotilla_protocol::{CommandCaller, CommandValue};
use flotilla_resources::{outside_session, MessageRelation};
use flotilla_state_machines::machines::message::{Expectation, MessageBody};
use futures::StreamExt;
use serde_json::{json, Value};

use super::InProcessDaemon;

/// The most text one wait answers with, unless its first message alone is longer.
const ANSWER_LIMIT: usize = 64 * 1024;

impl InProcessDaemon {
    /// `session.wait` (#5459) for the session at `session`, whose own call this is: its receipt of
    /// each of `received`, then what waits for it, oldest first, at once or as soon as something
    /// does, and nothing at `timeout`. A message returned is not received: it is returned again,
    /// marked `again`, until the session's receipt.
    pub async fn session_wait(&self, session: &Address, received: &[Address], timeout: Duration) -> Result<Value, String> {
        let primitives = self.message_primitives();
        let deadline = tokio::time::Instant::now() + timeout;
        let namespace = self.provisioning_namespace().await;
        let mut refused = Vec::new();
        for message in received {
            // One that cannot be received, such as a question withdrawn since, holds up no news.
            let taker = Taker::Outside { session: session.clone() };
            if let Err(reason) = primitives.acknowledge_as(&namespace, message, &taker).await {
                refused.push(json!({ "message": message.to_string(), "reason": reason }));
            }
        }
        // Followed from before the first read, so no message between them is missed.
        let mut changes = primitives.inbox_changes().map_err(|error| error.to_string())?;
        let waiting = loop {
            let waiting = primitives.session_waiting(session).await?;
            if !waiting.is_empty() {
                break waiting;
            }
            let ours = async {
                while let Some(change) = changes.next().await {
                    match change {
                        InboxChange::Touched(inboxes) if !inboxes.contains(session) => {}
                        InboxChange::Touched(_) | InboxChange::Rescanned => return,
                    }
                }
                // The log's follower ended, as the daemon stops.
                std::future::pending().await
            };
            if tokio::time::timeout_at(deadline, ours).await.is_err() {
                break Vec::new();
            }
        };
        let fit = fitting(&waiting);
        let events: Vec<_> = waiting[..fit]
            .iter()
            .map(|waiting| {
                let again = primitives.hand_over(session, &waiting.message.name);
                event(waiting, again)
            })
            .collect();
        let mut answer = json!({ "events": events, "more": fit < waiting.len() });
        if !refused.is_empty() {
            answer["not_received"] = Value::Array(refused);
        }
        Ok(answer)
    }

    /// `session.send` (#5459): `send`'s text to a session flotilla did not start, from `caller`: a
    /// crew from its own seat, such a session from itself, anyone else from the role they hold.
    /// Named from its invocation. The message's address.
    pub async fn session_send(&self, caller: &CommandCaller, send: &SessionSend) -> Result<Address, String> {
        if send.text.trim().is_empty() {
            return Err("a message needs text".into());
        }
        let session = &send.session;
        let primitives = self.message_primitives();
        if outside_session(session).is_none() {
            return Err(format!("`{session}` is a crew's session: send its crew a message with `message.send` on its convoy"));
        }
        match primitives.outside_session(session)? {
            Some(held) if held.ended => return Err(format!("session `{session}` has ended")),
            Some(_) => {}
            None => return Err(format!("no session `{session}` is held here")),
        }
        let namespace = self.message_namespace(caller).await;
        let attribution = self.message_sender(caller)?;
        let relation = match attribution.party {
            Party::Person(_) | Party::Session(_) => MessageRelation::Supervisor,
            _ => MessageRelation::Peer,
        };
        let sender = attribution.party.inbox(primitives.as_ref(), &namespace, "").await?;
        if sender == *session {
            return Err("a session sends itself no message".into());
        }
        let mut intent = Intent::new(sender, session.clone(), relation, send.text.clone());
        intent.principal = attribution.party.principal();
        if send.expects_reply {
            intent.expectation = IntentExpectation::Reply;
        }
        let key = format!("send:invocation:{}", send.invocation);
        let name = flotilla_address::message_record_name(intent.inbox.as_str(), intent.sender.as_str(), &key);
        self.publish_message(&namespace, &name, &intent).await?;
        Address::message(&intent.inbox, &name).map_err(|error| error.to_string())
    }

    /// Whether a wait here was handed `message`, in its session's inbox, or that session took it.
    pub(super) fn session_handed(&self, message: &str) -> Result<CommandValue, String> {
        let message: Address = message.parse().map_err(|error| format!("message `{message}`: {error}"))?;
        if self.message_primitives().was_handed(&message)? {
            return Ok(CommandValue::Ok);
        }
        Ok(CommandValue::Error { message: format!("no wait was handed `{message}`") })
    }
}

/// `waiting`'s text.
fn text(waiting: &Waiting) -> &str {
    match waiting.resource.spec().body.value() {
        MessageBody::Text(text) => text,
        // No request is sent to a session.
        MessageBody::Request(_) => "",
    }
}

/// How many of `waiting` fit one answer: at least one where any wait.
fn fitting(waiting: &[Waiting]) -> usize {
    let mut size = 0;
    waiting
        .iter()
        .take_while(|waiting| {
            let first = size == 0;
            size += text(waiting).len().max(1);
            first || size <= ANSWER_LIMIT
        })
        .count()
}

/// `waiting` as `session.wait` answers it.
fn event(waiting: &Waiting, again: bool) -> Value {
    let spec = waiting.resource.spec();
    let sender = &spec.sender;
    // One of flotilla's own roles is known by its name, any other sender by its address.
    let from = if sender.get(AddressKind::Fleet).is_some() { sender.name() } else { sender.as_str() };
    let mut event = json!({
        "message": waiting.message.name.to_string(),
        "from": from,
        "text": text(waiting),
    });
    if let Some(about) = spec.references.first() {
        event["about"] = json!(about.address.to_string());
    }
    if let Some(answered) = &spec.in_reply_to {
        event["in_reply_to"] = json!(answered.name.to_string());
    }
    if spec.expectation != Expectation::Nothing {
        event["needs_answer"] = json!(waiting.message.name.to_string());
    }
    if again {
        event["again"] = json!(true);
    }
    event
}
