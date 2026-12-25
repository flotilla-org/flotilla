//! A producer's intent as the engine's Message spec (#3108): the one mapping admission and the
//! import share, so a sent message and an imported one are stored alike.

use flotilla_messaging::{Intent, IntentExpectation, IntentRequest};
use flotilla_resources::MessageRelation;
use flotilla_schema::{Frozen, Timestamp};
use flotilla_state_machines::machines::message::{
    Expectation, MessageBody, MessageRef, MessageReference, MessageSpec, Relation, RequestBody,
};

/// How long an inbox may stay unbound before a message to it may be dropped
/// as undeliverable: a crew's holder can take this long to provision or
/// restart. A fleet role's inbox has no consumer yet, so replies to it drop
/// once this runs out (owner ruling 4, 2026-10-19).
pub const UNBOUND_AFTER: chrono::Duration = chrono::Duration::hours(24);

/// How long a message to a session flotilla did not start waits while the session has no
/// connection (#5459): an agent's app may be closed for days, and nothing it was sent is lost by
/// then.
pub const SESSION_UNBOUND_AFTER: chrono::Duration = chrono::Duration::days(30);

/// `intent` as the engine stores it, naming the messages it answers and replaces by the
/// references admission located for them.
pub fn engine_spec(intent: &Intent, in_reply_to: Option<MessageRef>, supersedes: Option<MessageRef>) -> Result<MessageSpec, String> {
    intent.validate()?;
    let body = match &intent.request {
        Some(request) => Frozen::new(MessageBody::Request(request_body(request))).map_err(|error| format!("request: {error}"))?,
        None => MessageBody::text(intent.body.clone()).map_err(|error| format!("body: {error}"))?,
    };
    let references = intent
        .references
        .iter()
        .map(|reference| MessageReference {
            address: reference.address.clone(),
            revision: reference.revision.as_str().into(),
            subject: reference.subject,
        })
        .collect();
    let expectation = match &intent.expectation {
        IntentExpectation::Nothing => Expectation::Nothing,
        IntentExpectation::Reply => Expectation::Reply,
        IntentExpectation::Outcome { condition } => Expectation::Outcome { condition: condition.clone() },
    };
    Ok(MessageSpec {
        references,
        in_reply_to,
        supersedes,
        expectation,
        deadline: intent.deadline.as_ref().map(Timestamp::from_datetime),
        // A service answers a request now or not at all: one whose inbox is unbound is dropped.
        unbound_after: match (&intent.request, flotilla_resources::outside_session(&intent.inbox)) {
            (Some(_), _) => 0,
            (None, Some(_)) => SESSION_UNBOUND_AFTER.num_microseconds().expect("bounded"),
            (None, None) => UNBOUND_AFTER.num_microseconds().expect("bounded"),
        },
        delivery_condition: intent.delivery_condition.clone(),
        ..MessageSpec::new(intent.sender.clone(), intent.inbox.clone(), relation(intent.relation), body)
    })
}

fn request_body(request: &IntentRequest) -> RequestBody {
    match request {
        IntentRequest::CheckoutInspection { remote } => RequestBody::CheckoutInspection { remote: *remote },
        IntentRequest::ChangeRequestBranch { branch } => RequestBody::ChangeRequestBranch { branch: branch.clone() },
    }
}

fn relation(relation: MessageRelation) -> Relation {
    match relation {
        MessageRelation::Supervisor => Relation::Supervisor,
        MessageRelation::Peer => Relation::Peer,
        MessageRelation::Dependency => Relation::Dependency,
        MessageRelation::Dependee => Relation::Dependee,
        MessageRelation::System => Relation::System,
    }
}
