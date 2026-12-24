//! The storage port (#3317): the engine's Log over one Store, and receipts
//! served from `Read::about`.

use flotilla_quint_testkit::agent_session::agent_session_request;
use std::sync::Arc;

use flotilla_engine_store::{registry, MessageLog, StoreLog};
use flotilla_schema::{Address, ChangeItem, Identity, Kind, Timestamp};
use flotilla_schema_sqlite::{Store, StoreHandle};
use flotilla_state_machines::{
    machines::{
        agent_session::{AgentSession, MemoryAgentSessionWorld, Receive},
        consumer::{ConsumerKind, Receiver},
        message::{
            Deliver, DropMessage, DropReason, Expectation, InboxBinding, MemoryMessageWorld, Message, MessageBody, MessageSpec,
            MessageState, Receipts, Relation, Settle, Settlement,
        },
    },
    Home, InputRead, Log, ReadMoved, Ref, Resource, Source, Transport, Version,
};
use rusqlite::Connection;

const HOME: &str = "alpha";

fn store() -> Arc<StoreHandle> {
    Arc::new(StoreHandle::new(
        Store::open(Connection::open_in_memory().expect("SQLite"), HOME, registry().expect("registry")).expect("store"),
    ))
}

fn inbox() -> Address {
    "project:fleet/convoy:demo/role:coder".parse().expect("inbox")
}

fn spec(expectation: Expectation) -> MessageSpec {
    MessageSpec {
        expectation,
        unbound_after: 10,
        ..MessageSpec::new(
            "project:fleet/role:turn-rules".parse().expect("sender"),
            inbox(),
            Relation::System,
            MessageBody::text("take a turn").expect("small body"),
        )
    }
}

fn name(id: &str) -> String {
    Address::message(&inbox(), id).expect("message address").as_str().to_owned()
}

fn session() -> Receiver {
    Receiver { kind: ConsumerKind::AgentSession, id: "terminal-demo-coder".into(), host: HOME.into() }
}

fn last_sequence(store: &Arc<StoreHandle>) -> u64 {
    store.lock().expect("store").read().expect("read").last_sequence(HOME).expect("sequence")
}

fn stored(store: &Arc<StoreHandle>, name: &str) -> Resource<Message> {
    let mut store = store.lock().expect("store");
    let mut read = store.read().expect("read");
    let id = read.resolve(Resource::<Message>::CODE, name, HOME).expect("resolve").expect("stored");
    read.load::<Resource<Message>>(id).expect("load").expect("body").value
}

// Behaviour: create, Deliver, Settle and Drop each commit one write whose
// version is the home's sequence; admission is the create's sequence; the
// stored resource reloads equal to the engine's. Deliver's gate reads the
// receipt a real AgentSession's Receive wrote, through Read::about.
#[tokio::test]
async fn port_round_trips_every_message_edge_at_the_home_sequence() {
    let store = store();
    let log = MessageLog::new(store.clone());
    let messages = Home::<Message, MessageLog>::with_log(HOME, log.clone()).expect("message home");
    let sessions = Home::<AgentSession, StoreLog>::with_log(HOME, log.consumers()).expect("session home");
    let mut world = MemoryMessageWorld::default();
    world.binding.put(&Ref::new(inbox().as_str()), InboxBinding::Bound { consumers: [session()].into() });

    let (answered, dropped) = (name("answered"), name("dropped"));
    for (message, expectation) in [(&answered, Expectation::Reply), (&dropped, Expectation::Nothing)] {
        messages.create(message, spec(expectation), &world, Timestamp(1)).expect("create");
        let resource = messages.get(message).expect("the log reads").expect("created");
        assert_eq!(resource.version().0, last_sequence(&store), "create version is the home sequence");
        assert_eq!(resource.spec().admitted_seq, resource.version().0, "admission is the create's sequence");
        assert_eq!(&stored(&store, message), &*resource);
    }

    sessions
        .create(session().id.as_str(), agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(2))
        .expect("session");
    sessions
        .apply(
            &session().id,
            Receive { message: answered.clone(), transport: Transport::Turn },
            &MemoryAgentSessionWorld::default(),
            Timestamp(3),
        )
        .expect("receive");
    let receipts = {
        let mut locked = store.lock().expect("store");
        let mut read = locked.read().expect("read");
        log.receipt_log(&mut read, HOME, [answered.as_str(), dropped.as_str()]).expect("receipts from about")
    };
    assert_eq!(
        receipts.lookup(&Ref::<Receipts>::new(answered.as_str())).map(|(_, rows)| rows.clone()),
        Some([(session(), Transport::Turn)].into())
    );
    assert!(receipts.lookup(&Ref::<Receipts>::new(dropped.as_str())).is_none(), "no receipt about the other message");
    world.receipts = Default::default();
    world.receipts.put(&Ref::new(answered.as_str()), receipts.lookup(&Ref::new(answered.as_str())).expect("receipt").1.clone());

    messages.apply(&answered, Deliver { receiver: session(), transport: Transport::Turn }, &world, Timestamp(4)).expect("deliver");
    assert_eq!(messages.get(&answered).expect("the log reads").expect("message").version().0, last_sequence(&store));
    assert_eq!(
        *messages.get(&answered).expect("the log reads").expect("message").state(),
        MessageState::Awaiting { receiver: session(), delivered_at: Timestamp(4) }
    );

    world.reply.put(&Ref::new(answered.as_str()), ());
    messages.apply(&answered, Settle { by: Settlement::Answered }, &world, Timestamp(5)).expect("settle");
    assert_eq!(messages.get(&answered).expect("the log reads").expect("message").version().0, last_sequence(&store));
    assert_eq!(&stored(&store, &answered), &*messages.get(&answered).expect("the log reads").expect("message"));

    world.binding.put(&Ref::new(inbox().as_str()), InboxBinding::Unbound { since: Timestamp(0) });
    messages.apply(&dropped, DropMessage { reason: DropReason::Undeliverable }, &world, Timestamp(50)).expect("drop");
    let resource = messages.get(&dropped).expect("the log reads").expect("message");
    assert_eq!(resource.version().0, last_sequence(&store));
    assert!(matches!(resource.state(), MessageState::Dropped { reason: DropReason::Undeliverable, .. }));
    assert_eq!(&stored(&store, &dropped), &*resource);
}

// Behaviour: a write whose step read a record at this home commits only while that record is at
// the version read, and its change names what it read; once the record has moved, or an absence
// read is now a record, the log refuses the write, naming the record, and writes nothing.
#[tokio::test]
async fn a_write_commits_only_while_the_records_its_step_read_are_as_read() {
    let store = store();
    let log = MessageLog::new(store.clone());
    let messages = Home::<Message, MessageLog>::with_log(HOME, log.clone()).expect("message home");
    let world = MemoryMessageWorld::default();
    let read = name("read");
    messages.create(&read, spec(Expectation::Nothing), &world, Timestamp(1)).expect("create");
    let version = messages.get(&read).expect("the log reads").expect("created").version();
    let reading = |version: Option<Version>| InputRead { kind: Resource::<Message>::KIND.into(), name: read.clone(), version };
    let session = |id: &str| {
        let made = Home::<AgentSession>::new(HOME).expect("scratch home");
        made.create(id, agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(2))
            .expect("session")
            .resource
            .clone()
    };
    let sessions = log.consumers();

    let created = Log::<AgentSession>::create_resource(&sessions, HOME, Timestamp(2), session("as-read"), &[reading(Some(version))])
        .expect("the read is as it was");
    let change = {
        let mut locked = store.lock().expect("store");
        let mut read = locked.read().expect("read");
        let id = read.resolve(Resource::<AgentSession>::CODE, created.name(), HOME).expect("resolve").expect("stored");
        read.last_change(id).expect("change").expect("its create's change")
    };
    assert_eq!(
        change.items,
        [ChangeItem::new(Identity { kind: Resource::<Message>::CODE, name: read.clone(), home: HOME.into() }, Some(version.0.to_string()))],
        "the change names the record its step read, at the version read"
    );

    let mut unbound = MemoryMessageWorld::default();
    unbound.binding.put(&Ref::new(inbox().as_str()), InboxBinding::Unbound { since: Timestamp(0) });
    messages.apply(&read, DropMessage { reason: DropReason::Undeliverable }, &unbound, Timestamp(50)).expect("drop");
    let moved_to = messages.get(&read).expect("the log reads").expect("message").version();
    let before = last_sequence(&store);
    for (stale, at) in [(Some(version), Some(version)), (None, None)] {
        let refused =
            Log::<AgentSession>::create_resource(&sessions, HOME, Timestamp(51), session("stale"), &[reading(stale)]).expect_err("moved");
        assert_eq!(
            refused.moved(),
            Some(&ReadMoved { kind: Resource::<Message>::KIND.into(), name: read.clone(), read: at, now: Some(moved_to) })
        );
    }
    assert_eq!(last_sequence(&store), before, "a refused write writes nothing");
    let unseen = InputRead { kind: Resource::<Message>::KIND.into(), name: name("never"), version: None };
    Log::<AgentSession>::create_resource(&sessions, HOME, Timestamp(52), session("absent"), &[unseen])
        .expect("a record still absent is as read");
}

// Behaviour: an edge taken under a version another write has since moved the resource past is
// refused as a moved read of the resource itself, naming both versions, and writes nothing.
#[tokio::test]
async fn an_edge_on_a_moved_resource_is_refused_as_a_moved_read() {
    let store = store();
    let sessions = Home::<AgentSession, StoreLog>::with_log(HOME, StoreLog::new(store.clone())).expect("session home");
    let world = MemoryAgentSessionWorld::default();
    sessions.create("s", agent_session_request().into(), &world, Timestamp(1)).expect("session");
    let read = Resource::clone(&sessions.get("s").expect("the log reads").expect("created"));
    let receive = |id: &str| Receive { message: name(id), transport: Transport::Turn };
    let (written, _) = sessions.apply_to(&read, receive("first"), &world, Timestamp(2)).expect("the first write");
    let before = last_sequence(&store);
    let refused = sessions.apply_to(&read, receive("second"), &world, Timestamp(3)).expect_err("moved");
    let flotilla_state_machines::WriteError::Log(refused) = refused else { panic!("not the log's refusal: {refused:?}") };
    assert_eq!(
        refused.moved(),
        Some(&ReadMoved {
            kind: <AgentSession as flotilla_state_machines::Machine>::NAME.into(),
            name: "s".into(),
            read: Some(read.version()),
            now: Some(written.version()),
        })
    );
    assert_eq!(last_sequence(&store), before, "a refused write writes nothing");
}

// Behaviour (#3755): a panic in one writer rolls back its rows and cached IDs;
// another kind's home can then create and apply edges, and homes can reopen.
// This deterministic scenario uses real in-memory SQLite and unwinds while the
// shared mutex and a populated write transaction are both held.
#[tokio::test]
async fn poisoned_writer_does_not_take_down_other_homes() {
    let store = store();
    let log = MessageLog::new(store.clone());
    let messages = Home::<Message, MessageLog>::with_log(HOME, log.clone()).unwrap();
    let sessions = Home::<AgentSession, StoreLog>::with_log(HOME, log.consumers()).unwrap();
    sessions.create("seed", agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(1)).unwrap();
    let seed = Resource::clone(&sessions.get("seed").expect("the log reads").unwrap());
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut locked = store.lock().unwrap();
        let mut write = locked.write().unwrap();
        write.insert("rolled-back", &seed, &flotilla_schema::NewChange::new("panicking-writer", Timestamp(2))).unwrap();
        panic!("writer panicked before commit");
    }));
    assert!(panic.is_err());
    assert!(store.is_poisoned());

    // The already-open Message home must survive another kind's writer panic.
    let message = name("after-panic");
    let mut world = MemoryMessageWorld::default();
    messages.create(&message, spec(Expectation::Nothing), &world, Timestamp(3)).unwrap();
    // The seed's change and entry took 1 and 2; this create's change and entry take 3 and 4.
    assert_eq!(messages.get(&message).expect("the log reads").unwrap().version().0, 4, "rolled-back sequence is reusable");
    world.binding.put(&Ref::new(inbox().as_str()), InboxBinding::Unbound { since: Timestamp(0) });
    messages.apply(&message, DropMessage { reason: DropReason::Undeliverable }, &world, Timestamp(50)).unwrap();

    // Reusing the rolled-back identity exercises the string and identity caches.
    sessions.create("rolled-back", agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(4)).unwrap();
    sessions
        .apply(
            "rolled-back",
            Receive { message: message.clone(), transport: Transport::Turn },
            &MemoryAgentSessionWorld::default(),
            Timestamp(5),
        )
        .unwrap();
    let reopened = Home::<AgentSession, StoreLog>::with_log(HOME, StoreLog::new(store.clone())).unwrap();
    assert_eq!(reopened.get("rolled-back").expect("the log reads"), sessions.get("rolled-back").expect("the log reads"));
    let mut locked = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut read = locked.read().unwrap();
    assert_eq!(read.last_sequence(HOME).unwrap(), 10, "five committed writes, each a change and its entry");
    let receipts = log.receipt_log(&mut read, HOME, [message.as_str()]).unwrap();
    assert!(receipts.lookup(&Ref::<Receipts>::new(message.as_str())).is_some());
}
