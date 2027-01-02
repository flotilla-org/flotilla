//! What expunging an archived record allocates. An isolated target: it installs a counting
//! allocator.

use std::sync::Arc;

use flotilla_engine_store::{
    archive::{ArchiveKinds, Archiver},
    registry, MessageLog, StoreLog,
};
use flotilla_schema::{Address, Identity, Kind, Timestamp};
use flotilla_schema_sqlite::{Store, StoreHandle};
use flotilla_state_machines::{
    machines::{
        awaiting_reply::{Awaited, AwaitingReply, AwaitingReplySpec, MemoryAwaitingReplyWorld},
        message::{
            DropMessage, DropReason, Expectation, InboxBinding, MemoryMessageWorld, Message, MessageBody, MessageRef, MessageSpec, Relation,
        },
    },
    Home, Ref, Resource,
};
use rigging_alloc::{counted, Counts};

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

const HOME: &str = "alpha";

fn inbox() -> Address {
    "project:fleet/role:infra".parse().expect("inbox")
}

fn name(n: usize) -> String {
    Address::message(&inbox(), &format!("m{n}")).expect("message address").as_str().to_owned()
}

fn identity(n: usize) -> Identity {
    Identity { kind: Resource::<Message>::CODE, name: name(n), home: HOME.to_owned() }
}

/// A store of `records` dropped messages, of which the archive has deleted the first two; a reply to
/// the first is still awaited.
fn archived(records: usize) -> (Arc<StoreHandle>, Archiver) {
    let store = Arc::new(StoreHandle::new(Store::in_memory(HOME, registry().expect("registry")).expect("store")));
    let messages = Home::<Message, MessageLog>::with_log(HOME, MessageLog::new(store.clone())).expect("message home");
    let mut world = MemoryMessageWorld::default();
    world.binding.put(&Ref::new(inbox().as_str()), InboxBinding::Unbound { since: Timestamp(0) });
    let sender: Address = "project:fleet/role:turn-rules".parse().expect("sender");
    let spec = MessageSpec {
        expectation: Expectation::Nothing,
        unbound_after: 10,
        ..MessageSpec::new(sender.clone(), inbox(), Relation::System, MessageBody::text("a standing-inbox notice").expect("body"))
    };
    for n in 0..records {
        messages.create(name(n), spec.clone(), &world, Timestamp(1)).expect("create");
        messages.apply(&name(n), DropMessage { reason: DropReason::Undeliverable }, &world, Timestamp(50)).expect("drop");
    }
    let awaited = AwaitingReplySpec {
        message: MessageRef::new(name(0), HOME),
        sender,
        recipient: inbox(),
        subject: None,
        kind: "question".into(),
        awaited: Awaited::Reply,
        deadline: None,
        report: None,
        stall_reason: None,
        proposed_disposition: None,
    };
    let replies = Home::<AwaitingReply, StoreLog>::with_log(HOME, StoreLog::new(store.clone())).expect("reply home");
    replies.create("awaited", awaited, &MemoryAwaitingReplyWorld::default(), Timestamp(2)).expect("a reply awaited");

    let archiver = Archiver::new(HOME, ArchiveKinds::new().with::<Message>().with::<AwaitingReply>());
    let mut held = store.lock().expect("store");
    for n in 0..2 {
        let mut read = held.read().expect("read");
        let id = read.resolve(identity(n).kind, &name(n), HOME).expect("resolve").expect("held");
        let version = read.version(identity(n).kind, id).expect("read").expect("live");
        drop(read);
        let target = identity(n);
        let (done, made) = counted(|| archiver.delete(&mut held, &target, version, Timestamp(60)));
        done.expect("delete");
        println!("{records} records: deleted {made:?}");
    }
    drop(held);
    (store, archiver)
}

fn expunge(store: &StoreHandle, archiver: &Archiver, n: usize) -> (bool, Counts) {
    let mut held = store.lock().expect("store");
    let target = identity(n);
    let (done, made) = counted(|| archiver.expunge(&mut held, &target, Timestamp(70)));
    (done.expect("expunge"), made)
}

// Behaviour: a record something still refers to is asked about at each pass until nothing does.
// Asking begins no change, so it copies nothing of the state.
#[tokio::test]
async fn an_expunge_refused_for_a_reference_writes_nothing() {
    let mut every = Vec::new();
    for records in [50, 500] {
        let (store, archiver) = archived(records);
        let position = || store.lock().expect("store").read().expect("read").last_sequence(HOME).expect("position");
        let before = position();
        let (done, refused) = expunge(&store, &archiver, 0);
        assert!(!done, "a reply to it is awaited");
        assert_eq!(position(), before);
        let (done, expunged) = expunge(&store, &archiver, 1);
        assert!(done);
        println!("{records} records: refused {refused:?}, expunged {expunged:?}");
        every.push(refused.allocated_bytes);
    }
    assert!(every.iter().all(|bytes| *bytes < 1024), "{every:?}");
}

// A candidate waits a week, and a busy home has thousands: each is held as its name once, and the
// times that order it.
#[tokio::test]
async fn a_candidate_is_held_once() {
    const RECORDS: usize = 200;
    let (store, mut archiver) = archived(RECORDS);
    archiver.refresh(&mut store.lock().expect("store")).expect("startup scan");
    assert_eq!(archiver.candidates().count(), RECORDS);
    let ((), given_back) = counted(|| drop(archiver));
    let each = given_back.freed_bytes / RECORDS as u64;
    println!("{each} bytes a candidate");
    assert!(each < 200, "{each} bytes a candidate");
}
