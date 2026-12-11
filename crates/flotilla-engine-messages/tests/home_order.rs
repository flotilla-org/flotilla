//! Messages of one inbox admitted at different homes: a message's admission sequence orders it
//! only among its own home's, so no read of an inbox's messages answers by comparing two homes'
//! sequences. Each case admits so that the homes' sequences interleave or run against the order
//! the messages were created in.

use std::time::Duration;

use flotilla_address::Address;
use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_engine_messages::MessagePrimitives;
use flotilla_engine_messages_testkit::{designate_fleet, party};
use flotilla_engine_store::views::Views;
use flotilla_messaging::{Intent, IntentExpectation, IntentReference};
use flotilla_resources::MessageRelation;
use flotilla_schema::{Token, Tokens};
use flotilla_state_machines::machines::message::{DropReason, MessageLabel, MessageState};

const NAMESPACE: &str = "flotilla";
const SENDER: &str = "flotilla/checks";
const RECEIVER: &str = "flotilla/convoy/work/coder";
/// Another inbox, whose messages only move a home's sequence on.
const ELSEWHERE: &str = "flotilla/convoy/work/reviewer";

async fn home(name: &str) -> EngineHome {
    let home = EngineHome::open_in(name, NAMESPACE);
    designate_fleet(home.reads(), NAMESPACE).await;
    home
}

fn primitives(home: &EngineHome) -> &MessagePrimitives {
    home.messages.primitives()
}

/// A change request at `revision`, as the subject of a message.
fn change_request(revision: &str) -> IntentReference {
    let address = flotilla_resources::address::stored_change_request_address("github.com", "org/repo", 1, &[]).expect("change request");
    IntentReference::subject(address, flotilla_address::Revision::new(revision.to_owned()).expect("revision"))
}

fn intent(receiver: &str, body: &str) -> Intent {
    flotilla_engine_messages_testkit::intent(SENDER, receiver, MessageRelation::System, body)
}

/// A message to the receiver about the change request at `revision`, awaiting a reply.
fn asking(revision: &str) -> Intent {
    let mut asking = intent(RECEIVER, "review the change");
    asking.references = vec![change_request(revision)];
    asking.expectation = IntentExpectation::Reply;
    asking
}

fn position(home: &EngineHome, name: &str) -> u64 {
    home.service().last_sequence(name).expect("position")
}

/// Moves `home`'s sequence past `past` with messages to another inbox.
async fn advance_past(home: &EngineHome, name: &str, past: u64) {
    let mut n = 0;
    while position(home, name) <= past {
        primitives(home).admit(&format!("{name}-filler-{n}"), &intent(ELSEWHERE, "filler")).await.expect("filler");
        n += 1;
    }
}

/// Replicates beta's log into alpha and waits until alpha's views hold it.
async fn replicate(beta: &EngineHome, alpha: &EngineHome) {
    beta.replicate_to(alpha);
    let views = Views::of(&alpha.service().store()).expect("views");
    views.at_least(&Tokens::from_iter([Token::new("beta", position(beta, "beta"))])).await;
}

fn inbox() -> Address {
    party(RECEIVER)
}

fn records(
    rows: &[(String, flotilla_state_machines::Resource<flotilla_state_machines::machines::message::Message>)],
) -> Vec<(String, String)> {
    rows.iter().map(|(home, message)| (home.clone(), message.name().rsplit(':').next().expect("record").to_owned())).collect()
}

// Behaviour: an inbox's messages at several homes are listed a home at a time, each home's in its
// admission order, however the homes' sequences interleave.
#[tokio::test(start_paused = true)]
async fn an_inbox_lists_each_homes_messages_together_in_its_admission_order() {
    let (alpha, beta) = (home("alpha").await, home("beta").await);
    primitives(&alpha).admit("a-1", &intent(RECEIVER, "first here")).await.expect("admit");
    advance_past(&beta, "beta", position(&alpha, "alpha")).await;
    primitives(&beta).admit("b-1", &intent(RECEIVER, "first there")).await.expect("admit");
    advance_past(&alpha, "alpha", position(&beta, "beta")).await;
    primitives(&alpha).admit("a-2", &intent(RECEIVER, "second here")).await.expect("admit");
    advance_past(&beta, "beta", position(&alpha, "alpha")).await;
    primitives(&beta).admit("b-2", &intent(RECEIVER, "second there")).await.expect("admit");
    replicate(&beta, &alpha).await;

    let listed = records(&primitives(&alpha).pending_in(&inbox()).expect("pending"));
    let mut runs: Vec<&str> = listed.iter().map(|(home, _)| home.as_str()).collect();
    runs.dedup();
    assert_eq!(runs.len(), 2, "each home's messages are listed together: {listed:?}");
    let at = |home: &str| listed.iter().filter(|(at, _)| at == home).map(|(_, record)| record.as_str()).collect::<Vec<_>>();
    assert_eq!(at("alpha"), ["a-1", "a-2"]);
    assert_eq!(at("beta"), ["b-1", "b-2"]);
}

// Behaviour: the latest message from a sender waiting in an inbox, and the latest awaiting its
// reply, is of one home's the last it admitted and across homes the one created last: a home
// whose sequence runs higher does not make its older message the latest.
#[tokio::test(start_paused = true)]
async fn the_latest_message_from_a_sender_is_the_one_created_last_across_homes() {
    let (alpha, beta) = (home("alpha").await, home("beta").await);
    advance_past(&beta, "beta", position(&alpha, "alpha") + 20).await;
    primitives(&beta).admit("earlier", &asking("one")).await.expect("admit");
    tokio::time::advance(Duration::from_secs(1)).await;
    primitives(&alpha).admit("later", &asking("two")).await.expect("admit");
    assert!(position(&alpha, "alpha") < position(&beta, "beta"), "the later message has the lower sequence");
    replicate(&beta, &alpha).await;

    let alpha = primitives(&alpha);
    let undelivered = alpha.undelivered_from(&asking("three")).expect("undelivered").expect("one waits");
    assert_eq!(undelivered.standing.name, "later");
    let about = [change_request("three").address];
    let awaited = alpha.awaited_reply_from(&party(SENDER), &inbox(), &about).expect("awaited");
    assert_eq!(awaited.as_deref(), Some("later"));
}

// Behaviour: a notice that a later revision replaces supersedes the newest open one from its
// sender about its subject admitted at its own home, not another home's whose sequence runs
// higher.
#[tokio::test(start_paused = true)]
async fn a_succeeding_notice_supersedes_its_own_homes_newest() {
    let (alpha, beta) = (home("alpha").await, home("beta").await);
    primitives(&alpha).admit_succeeding("own", &asking("one")).await.expect("admit");
    advance_past(&beta, "beta", position(&alpha, "alpha") + 20).await;
    primitives(&beta).admit_succeeding("remote", &asking("one")).await.expect("admit");
    replicate(&beta, &alpha).await;

    primitives(&alpha).admit_succeeding("next", &asking("two")).await.expect("admit");
    let (id, home) = primitives(&alpha).locate_in(&inbox(), "own").expect("locate").expect("admitted");
    assert_eq!(home, "alpha");
    let own = primitives(&alpha).message(&id).await.expect("load").expect("held");
    assert!(matches!(own.state(), MessageState::Dropped { reason: DropReason::Superseded { .. }, .. }), "{:?}", own.state());
}

// Behaviour: no one message is the last admitted among an inbox's settled messages across homes,
// so each home's last settled is read.
#[tokio::test(start_paused = true)]
async fn each_homes_last_settled_message_is_read() {
    let (alpha, beta) = (home("alpha").await, home("beta").await);
    for (home, name) in [(&alpha, "alpha"), (&beta, "beta")] {
        for n in 0..2 {
            let record = format!("{name}-{n}");
            primitives(home).admit(&record, &intent(RECEIVER, "take a turn")).await.expect("admit");
            home.messages.deliver_turn(RECEIVER, &record, &format!("session-{name}-{n}")).await;
        }
    }
    replicate(&beta, &alpha).await;

    let mut newest = records(&primitives(&alpha).newest_in(&inbox(), MessageLabel::Settled).expect("newest"));
    newest.sort();
    assert_eq!(newest, [("alpha".to_owned(), "alpha-1".to_owned()), ("beta".to_owned(), "beta-1".to_owned())]);
}
