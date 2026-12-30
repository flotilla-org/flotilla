//! A receiver's waiting messages and a message by name are read without loading the rest of the
//! replica (#3108): with settled messages held, each read through an inbox's index or
//! by name loads and converts only the messages it answers with. The generic verb's listing is the
//! one read that loads the whole table, and a read by a bare record name the one that looks at every
//! message for its own. A watch reads each change by the name its home stores the message under.

use flotilla_engine_messages_testkit::agent_session_request;
use std::future::Future;

use flotilla_address::Address;
use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_engine_messages::{
    inbox_view::{waiting_on, InboxView},
    records::MessageRecords,
    sweep::OpenMessages,
};
use flotilla_engine_messages_testkit::{designate_fleet, party};
use flotilla_inbox::InboxBackend;
use flotilla_messaging::Intent;
use flotilla_resources::ReadWatchEvent;
use flotilla_resources::{engine_records::KindRecords as _, Clock, MessageRelation};
use flotilla_schema::Timestamp;
use flotilla_schema_sqlite_testkit::steps::{count_steps, steps_of};
use flotilla_state_machines::{machines::message::Deliver, Transport};
use flotilla_store::kind_ports::KindListed as _;
use flotilla_store::load_metrics::{measure, measure_now, ReadCounts};
use flotilla_store_testkit::PausedClock;
use futures::StreamExt as _;
use std::sync::{Arc, RwLock};

const NAMESPACE: &str = "flotilla";
const BUSY: &str = "flotilla/coder";
const QUIET: &str = "flotilla/reviewer";
/// A person's role in no project's context: the fleet's operator.
const PERSON: &str = "fleet:lab/role:operator";
/// Settled messages held beside the open ones. Every cost below is an exact count, so a read that
/// loads more than it answers with fails at any size; the by-name reads name `settled-17`, so
/// there are at least 18.
const SETTLED: usize = 50;

fn intent(receiver: &str, body: &str) -> Intent {
    flotilla_engine_messages_testkit::intent("system:turn-rules", receiver, MessageRelation::System, body)
}

/// The Messages read and converted: the views hold each record decoded, so a read decodes none and
/// counts the records it returns.
fn cost(reads: &ReadCounts) -> (u64, u64) {
    reads.get("Message").map_or((0, 0), |counts| (counts.rows, counts.converted))
}

/// `work`'s result and the Messages it read and converted.
async fn measured<T>(work: impl Future<Output = T>) -> (T, (u64, u64)) {
    let (value, reads) = measure(work).await;
    (value, cost(&reads))
}

/// `work`'s result and the Messages it read and converted, read on this thread.
fn measured_now<T>(work: impl FnOnce() -> T) -> (T, (u64, u64)) {
    let (value, reads) = measure_now(work);
    (value, cost(&reads))
}

#[tokio::test(start_paused = true)]
async fn reads_by_receiver_and_by_name_load_only_their_messages() {
    let clock = Arc::new(PausedClock::start());
    let home = EngineHome::open_with("home-a", NAMESPACE, Arc::clone(&clock) as Arc<dyn Clock>);
    designate_fleet(home.reads(), NAMESPACE).await;
    let primitives = home.messages.primitives();
    let inbox: Address = "project:flotilla/role:coder".parse().expect("inbox");
    let session =
        primitives.register("session-coder", agent_session_request(), Timestamp::from_datetime(&clock.now())).await.expect("register");
    primitives.inbox().bind(inbox.clone(), session.clone()).await.expect("bind");

    for n in 0..SETTLED {
        let name = format!("settled-{n}");
        primitives.admit(&name, &intent(BUSY, &name)).await.expect("admit");
        let (id, _) = primitives.locate_in(&inbox, &name).expect("locate").expect("admitted");
        primitives.inbox().receive(&session, &id, Transport::Turn).await.expect("receipt");
        primitives.inbox().deliver(&id, Deliver { receiver: session.clone(), transport: Transport::Turn }).await.expect("deliver");
    }
    // Two more settle after a mark, for the read of those settled since.
    tokio::time::advance(std::time::Duration::from_millis(1)).await;
    let mark = Timestamp::from_datetime(&clock.now());
    for n in 0..2 {
        let name = format!("late-{n}");
        primitives.admit(&name, &intent(BUSY, &name)).await.expect("admit");
        let (id, _) = primitives.locate_in(&inbox, &name).expect("locate").expect("admitted");
        primitives.inbox().receive(&session, &id, Transport::Turn).await.expect("receipt");
        primitives.inbox().deliver(&id, Deliver { receiver: session.clone(), transport: Transport::Turn }).await.expect("deliver");
    }
    for n in 0..3 {
        let name = format!("waiting-{n}");
        primitives.admit(&name, &intent(BUSY, &name)).await.expect("admit");
    }
    for n in 0..2 {
        let name = format!("quiet-{n}");
        primitives.admit(&name, &intent(QUIET, &name)).await.expect("admit");
    }
    let to_person = Intent { sender: party("system:stall-judge"), ..intent(PERSON, "stalled") };
    primitives.admit("for-a-person", &to_person).await.expect("admit");
    let total = SETTLED + 2 + 3 + 2 + 1;

    let next = intent(BUSY, "next");
    let (waiting, cost) = measured_now(|| primitives.undelivered_from(&next));
    assert_eq!(waiting.expect("pending read").expect("waiting").standing.name, "waiting-2");
    assert_eq!(cost, (3, 0), "a pending read loads only the waiting messages and converts none");

    let (settled, cost) = measured(primitives.view_to(NAMESPACE, BUSY, "settled-17")).await;
    assert_eq!(settled.expect("by-name read").expect("held").object.metadata.name, "settled-17");
    assert_eq!(cost, (1, 1), "a by-name read loads and converts one message");

    let records = MessageRecords::new(Arc::clone(primitives), Arc::new(RwLock::new(NAMESPACE.to_owned())));
    let (bare, cost) = measured(records.get("settled-17")).await;
    assert_eq!(bare.expect("bare-name read").expect("held").name, "settled-17");
    assert_eq!(cost.0, total as u64 + 1, "a bare record name says no inbox: every message's is looked at, then the one is loaded");
    let (missing, cost) = measured(records.get("17")).await;
    assert!(missing.expect("bare-name read").is_none(), "part of a name names none");
    assert_eq!(cost, (total as u64, 0), "a miss by a bare name looks at every message and converts none");

    let quiet_inbox = party(QUIET);
    let (named, cost) = measured_now(|| primitives.admitted(&quiet_inbox, "quiet-1"));
    assert_eq!(named.expect("by-name read").expect("held").superseded_by, None);
    assert_eq!(cost, (1, 0), "a by-name read for an intent loads one message and converts none");

    let (missing, cost) = measured(primitives.view_to(NAMESPACE, QUIET, "settled-17")).await;
    assert!(missing.expect("by-name read").is_none(), "another inbox holds none");
    assert_eq!(cost, (0, 0), "a miss loads nothing");

    let (held, cost) = measured(primitives.delivery_hold(NAMESPACE, BUSY)).await;
    assert!(held.expect("hold read").until.is_some(), "the waiting messages hold delivery");
    assert_eq!(cost.0, 3, "a delivery hold loads only the waiting messages");

    let ruling = intent(BUSY, "ruling");
    let about = ruling.references.iter().map(|reference| reference.address.clone()).collect::<Vec<_>>();
    let (awaited, cost) = measured_now(|| primitives.awaited_reply_from(&ruling.sender, &ruling.inbox, &about));
    assert_eq!(awaited.expect("open read"), None, "no open message expects a reply");
    assert_eq!(cost, (3, 0), "an open read loads only the open messages and converts none");

    // A seat's open messages, its newest settled and delivered (here one message), and a named one.
    let quiet = [(QUIET.to_owned(), "quiet-0".to_owned())];
    let (seat, cost) = measured(primitives.seat_messages(NAMESPACE, &[BUSY.to_owned()], &quiet)).await;
    let mut names = seat.expect("seat read").iter().map(|read| read.object.metadata.name.clone()).collect::<Vec<_>>();
    names.sort();
    assert_eq!(names, ["late-1", "quiet-0", "waiting-0", "waiting-1", "waiting-2"]);
    assert_eq!(cost, (7, 5), "a seat read loads each row it answers with once per read of it, the last delivered once more to find it");

    let (newest, cost) = measured_now(|| primitives.newest_delivered(&inbox));
    let newest = newest.expect("newest delivered").expect("delivered");
    assert!(newest.1.name().ends_with("/message:late-1"), "{}", newest.1.name());
    assert_eq!(cost.0, 2, "the newest delivered is found by its state, then read whole");

    let (late, cost) = measured_now(|| primitives.settled_since(&inbox, mark));
    assert_eq!(late.expect("settled since").len(), 2, "two settled after the mark");
    assert_eq!(cost.0, 3, "a settled-since read loads those and the one that ends it");

    let (named, cost) = measured(primitives.view_for_person(NAMESPACE, "for-a-person")).await;
    assert_eq!(named.expect("a person's message").object.metadata.name, "for-a-person");
    assert_eq!(cost, (1, 1), "a person's message by name loads and converts one");

    // The generic verb's listing is the one Message read proportional to the table.
    let (listed, cost) = measured(home.listed::<flotilla_resources::Message>().local(NAMESPACE)).await;
    assert_eq!(listed.expect("verb listing").len(), total);
    assert_eq!(cost.0, total as u64, "the verb's listing loads every message once");

    // The inbox table loads what a home holds when it first sees it, and then only what changes.
    let table = InboxView::new(Arc::clone(primitives), NAMESPACE.to_owned(), Vec::new());
    let (waiting, cost) = measured(waiting_on(table.as_ref(), "operator")).await;
    assert_eq!(waiting.expect("the person's inbox").len(), 1);
    assert_eq!(cost.0, total as u64 + 1, "the first read loads every message once, and the one it answers with again for its body");
    let (waiting, cost) = measured(waiting_on(table.as_ref(), "project:flotilla/role:coder")).await;
    assert_eq!((waiting.expect("the coder's inbox").len(), cost.0), (3, 3), "a read with nothing changed loads only what it answers with");
    primitives.admit("another", &to_person).await.expect("admit");
    let (waiting, cost) = measured(waiting_on(table.as_ref(), "operator")).await;
    assert_eq!(waiting.expect("the person's inbox").len(), 2);
    assert!(cost.0 <= 4, "a change loads the message it is of, and a read the two it answers with, for their bodies: {cost:?}");
}

/// The Messages a watch reads to tell of one admitted beside `held` others.
async fn told_of_one_beside(held: usize) -> u64 {
    let home = EngineHome::open_with("home-a", NAMESPACE, Arc::new(PausedClock::start()));
    designate_fleet(home.reads(), NAMESPACE).await;
    let primitives = home.messages.primitives();
    for n in 0..held {
        let name = format!("held-{n}");
        primitives.admit(&name, &intent(BUSY, &name)).await.expect("admit");
    }
    home.views_caught_up().await;
    let mut events = home.listed::<flotilla_resources::Message>().watch(NAMESPACE).await.expect("watch");
    primitives.admit("new", &intent(QUIET, "new")).await.expect("admit");
    let (event, cost) = measured(events.next()).await;
    let Some(Ok(ReadWatchEvent::Added(told))) = event else { panic!("the new message is told of: {event:?}") };
    assert_eq!(told.object.metadata.name, "new");
    cost.0
}

// Behaviour: a watch reads the message a change is of, however many others the home holds.
#[tokio::test(start_paused = true)]
async fn a_watch_reads_the_message_a_change_is_of_alone() {
    assert_eq!((told_of_one_beside(3).await, told_of_one_beside(SETTLED).await), (1, 1));
}

/// The steps SQLite took to read what one more receipt wrote, by a session that has `had` receipts.
async fn steps_of_a_receipt_after(had: usize) -> u64 {
    let clock = Arc::new(PausedClock::start());
    let home = EngineHome::open_with("home-a", NAMESPACE, Arc::clone(&clock) as Arc<dyn Clock>);
    designate_fleet(home.reads(), NAMESPACE).await;
    let primitives = home.messages.primitives();
    let inbox: Address = "project:flotilla/role:coder".parse().expect("inbox");
    let session =
        primitives.register("session-coder", agent_session_request(), Timestamp::from_datetime(&clock.now())).await.expect("register");
    primitives.inbox().bind(inbox.clone(), session.clone()).await.expect("bind");
    let mut open = OpenMessages::default();
    let mut steps = 0;
    for n in 0..=had {
        let name = format!("message-{n}");
        primitives.admit(&name, &intent(BUSY, &name)).await.expect("admit");
        let (id, _) = primitives.locate_in(&inbox, &name).expect("locate").expect("admitted");
        home.views_caught_up().await;
        open.refresh(primitives).expect("the pending message is read");
        primitives.inbox().receive(&session, &id, Transport::Turn).await.expect("receipt");
        home.views_caught_up().await;
        let (read, took) = steps_of(|| open.refresh(primitives));
        read.expect("the receipt is read");
        steps = took;
        primitives.inbox().deliver(&id, Deliver { receiver: session.clone(), transport: Transport::Turn }).await.expect("deliver");
    }
    steps
}

// Behaviour: delivery's index of the open messages reads what a receipt wrote, and none of the
// receipts its receiver had before.
#[tokio::test(start_paused = true)]
async fn a_receipt_is_read_without_those_its_receiver_had_before() {
    count_steps();
    let few = steps_of_a_receipt_after(5).await;
    assert!(few > 0, "the receipt is read from the log");
    assert_eq!(steps_of_a_receipt_after(SETTLED).await, few);
}
