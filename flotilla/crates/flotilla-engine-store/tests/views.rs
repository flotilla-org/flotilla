//! The views (#4662): each home's records built in memory from its log alone, a reader that asks
//! for a write's token seeing it, and another home's records moved only by what replication applied.

use std::sync::Arc;

use flotilla_engine_store::{registry, views::Views, MessageLog, StoreLog};
use flotilla_quint_testkit::agent_session::agent_session_request;
use flotilla_schema::{Address, Kind, Timestamp, Token, Tokens};
use flotilla_schema_sqlite::stream::{Follower, Service};
use flotilla_state_machines::{
    machines::{
        agent_session::{AgentSession, MemoryAgentSessionWorld},
        message::{MemoryMessageWorld, Message, MessageBody, MessageSpec, Relation},
    },
    Home, Resource,
};

fn service(dir: &tempfile::TempDir, home: &str) -> Arc<Service> {
    Arc::new(Service::open(&dir.path().join(format!("{home}.db")), home, registry().expect("registry")).expect("service"))
}

fn views(service: &Arc<Service>) -> Views {
    Views::of(&service.store()).expect("views")
}

fn message(n: usize) -> (String, MessageSpec) {
    let inbox: Address = "project:fleet/convoy:demo/role:coder".parse().expect("inbox");
    let name = Address::message(&inbox, &format!("m{n}")).expect("message address").as_str().to_owned();
    let spec = MessageSpec::new(
        "project:fleet/role:turn-rules".parse().expect("sender"),
        inbox,
        Relation::System,
        MessageBody::text("take a turn").expect("small body"),
    );
    (name, spec)
}

/// The record `name` of kind `M` at `home`, as the store holds it.
fn stored<M>(service: &Service, home: &str, name: &str) -> Option<Resource<M>>
where
    M: flotilla_state_machines::Machine,
    Resource<M>: Kind,
{
    service
        .with_reader(|store| {
            let mut read = store.read()?;
            let Some(id) = read.resolve(Resource::<M>::CODE, name, home)? else { return Ok(None) };
            Ok(read.load::<Resource<M>>(id)?.map(|loaded| loaded.value.with_identity(&loaded.name, loaded.version)))
        })
        .expect("read")
}

// Behaviour: a reader that asks for a write's token sees that write, as the store holds it: a
// create, an edge and a second kind's create, each read from the view once its token is reached.
// A view opened over a store that already holds records starts from them.
#[tokio::test]
async fn a_read_at_a_writes_token_sees_that_write() {
    let dir = tempfile::tempdir().expect("tempdir");
    let service = service(&dir, "alpha");
    let sessions = Home::<AgentSession, StoreLog>::with_log("alpha", StoreLog::new(service.store())).expect("session home");
    sessions.create("before", agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(1)).expect("session");
    let views = views(&service);
    let partition = views.partition("alpha").expect("alpha's partition");
    assert_eq!(
        partition.get::<Resource<AgentSession>>("before").expect("read").as_deref(),
        stored::<AgentSession>(&service, "alpha", "before").as_ref()
    );

    let created = sessions
        .create("session", agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(2))
        .expect("session")
        .resource
        .version();
    views.at_least(&Tokens::from_iter([Token::new("alpha", created.0)])).await;
    let held = views.partition("alpha").expect("partition").get::<Resource<AgentSession>>("session").expect("read");
    assert_eq!(held.as_deref(), stored::<AgentSession>(&service, "alpha", "session").as_ref());

    let messages = Home::<Message, MessageLog>::with_log("alpha", MessageLog::new(service.store())).expect("message home");
    let (name, spec) = message(1);
    let version = messages.create(&name, spec, &MemoryMessageWorld::default(), Timestamp(3)).expect("message").resource.version();
    views.at_least(&Tokens::from_iter([Token::new("alpha", version.0)])).await;
    let partition = views.partition("alpha").expect("partition");
    assert_eq!(partition.get::<Resource<Message>>(&name).expect("read").as_deref(), stored::<Message>(&service, "alpha", &name).as_ref());
    assert!(partition.watermark() >= version.0);
}

/// Replays `home`'s log into `replica` from its start, as a follower of it receives it.
fn replicate(home: &Service, replica: &Service) {
    let mut frames = Vec::new();
    home.serve(Some(0), Timestamp(1), |frame| {
        frames.push(frame.to_vec());
        Ok(())
    })
    .expect("serve");
    replica
        .with_store(|store| {
            Follower::new(store).receive(home.home(), |sink| {
                for frame in &frames {
                    sink(frame)?;
                }
                Ok(())
            })
        })
        .expect("follow");
}

// Behaviour: another home's records are moved in its own partition only by what replication
// applied here, each at that home's positions; this home's partition is untouched by them.
#[tokio::test]
async fn another_homes_records_are_held_in_its_own_partition() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (alpha, beta) = (service(&dir, "alpha"), service(&dir, "beta"));
    let views = views(&alpha);
    let sessions = Home::<AgentSession, StoreLog>::with_log("beta", StoreLog::new(beta.store())).expect("session home");
    let version = sessions
        .create("remote", agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(1))
        .expect("session")
        .resource
        .version();
    replicate(&beta, &alpha);
    views.at_least(&Tokens::from_iter([Token::new("beta", version.0)])).await;
    let held = views.partition("beta").expect("beta's partition").get::<Resource<AgentSession>>("remote").expect("read");
    assert_eq!(held.as_deref(), stored::<AgentSession>(&alpha, "beta", "remote").as_ref());
    assert!(views.read().expect("read").every::<Resource<AgentSession>>("alpha").is_empty());
}

// Behaviour: a subscriber woken by the views reads what woke it: the wake names the record and
// its position, and the views it reads then hold the record at that version. A write of a kind it
// does not follow wakes it with nothing of its own.
#[tokio::test]
async fn a_woken_subscriber_reads_the_change_that_woke_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let service = service(&dir, "alpha");
    let views = views(&service);
    let mut subscription = views.subscribe([<Resource<AgentSession> as Kind>::CODE]);
    let messages = Home::<Message, MessageLog>::with_log("alpha", MessageLog::new(service.store())).expect("message home");
    let (name, spec) = message(1);
    messages.create(&name, spec, &MemoryMessageWorld::default(), Timestamp(1)).expect("message");
    let sessions = Home::<AgentSession, StoreLog>::with_log("alpha", StoreLog::new(service.store())).expect("session home");
    let version = sessions
        .create("session", agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(2))
        .expect("session")
        .resource
        .version();
    subscription.woken().await;
    let wake = subscription.take();
    let identity = flotilla_schema::Identity { kind: <Resource<AgentSession> as Kind>::CODE, name: "session".into(), home: "alpha".into() };
    assert_eq!(
        wake.changed.into_iter().collect::<Vec<_>>(),
        [(identity, version.0)],
        "a Message is no AgentSession: only the session wakes it"
    );
    let held = views.read().expect("read").get::<Resource<AgentSession>>("session", "alpha").expect("read");
    assert_eq!(held.map(|session| session.version()), Some(version));
}

// Behaviour: a declared index read from the views selects and orders what the store's index
// selects: the messages pending in one inbox, in admission order, none from another inbox.
#[tokio::test]
async fn a_declared_query_of_the_views_reads_as_the_store_does() {
    use flotilla_state_machines::machines::message::MessageLabel;
    let dir = tempfile::tempdir().expect("tempdir");
    let service = service(&dir, "alpha");
    let views = views(&service);
    let messages = Home::<Message, MessageLog>::with_log("alpha", MessageLog::new(service.store())).expect("message home");
    let other: Address = "project:fleet/convoy:other/role:coder".parse().expect("inbox");
    let mut last = flotilla_state_machines::Version(0);
    let mut names = Vec::new();
    for n in 0..4 {
        let (name, mut spec) = message(n);
        if n == 2 {
            spec.inbox = other.clone();
        }
        last = messages.create(&name, spec, &MemoryMessageWorld::default(), Timestamp(n as i64)).expect("message").resource.version();
        names.push(name);
    }
    views.at_least(&Tokens::from_iter([Token::new("alpha", last.0)])).await;
    let inbox: Address = "project:fleet/convoy:demo/role:coder".parse().expect("inbox");
    let query = MessageSpec::by_inbox(&inbox, &MessageLabel::Pending);
    let viewed: Vec<String> =
        views.read().expect("read").query::<_, Resource<Message>>(&query).expect("query").into_iter().map(|found| found.name).collect();
    let stored: Vec<String> = service
        .with_reader(|store| {
            let mut read = store.read()?;
            let page = read.page(&query, None, 100)?;
            let mut names = Vec::new();
            for id in page.ids {
                names.extend(read.identity(id)?.map(|(identity, _)| identity.name));
            }
            Ok(names)
        })
        .expect("read");
    assert_eq!(viewed, stored);
    assert!(!viewed.contains(&names[2]), "another inbox's message is not selected");
    assert!(!viewed.is_empty());
}

// Behaviour (#4662): a commit reaches the views while every worker of the runtime is busy: the
// materialiser runs from the commit on a blocking thread, not behind the runtime's tasks. Here the
// test holds the runtime's only worker until the views have taken the write.
#[tokio::test]
async fn a_commit_reaches_the_views_while_the_runtime_is_busy() {
    let dir = tempfile::tempdir().expect("tempdir");
    let service = service(&dir, "alpha");
    let views = views(&service);
    let (taken, take) = std::sync::mpsc::channel();
    let taken = std::sync::Mutex::new(taken);
    views.observe_lag(Arc::new(move |home: &str, _| {
        let _ = taken.lock().expect("observer").send(home.to_owned());
    }));
    let sessions = Home::<AgentSession, StoreLog>::with_log("alpha", StoreLog::new(service.store())).expect("session home");
    let created =
        sessions.create("session", agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(1)).expect("session");
    // Blocks the only worker: a materialiser that waited for it would never run.
    assert_eq!(take.recv_timeout(std::time::Duration::from_secs(10)).as_deref(), Ok("alpha"), "the views took the write");
    assert!(views.partition("alpha").expect("partition").watermark() >= created.resource.version().0);
}

// Behaviour (#4825): a count read once the views hold a write counts that write. The materialiser
// places a partition and counts its subscribers on its own thread; a reader that finds the
// partition placed brings nothing up itself, and must still not read the count from before it,
// or a listing that trusts the count serves what it held before the write (a released crew's
// launch still placed). Each write is read the moment the materialiser places it, which is the
// moment the count could lag.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_count_read_once_the_views_hold_a_write_counts_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let service = service(&dir, "alpha");
    let views = views(&service);
    let counted = views.count([<Resource<AgentSession> as Kind>::CODE]);
    let sessions = Home::<AgentSession, StoreLog>::with_log("alpha", StoreLog::new(service.store())).expect("session home");
    for n in 0..200 {
        let before = counted.current();
        let version = sessions
            .create(format!("session-{n}"), agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(n + 1))
            .expect("session")
            .resource
            .version();
        // Waits for the materialiser to place the write, without bringing the partition up here.
        while views.partition("alpha").is_none_or(|partition| partition.watermark() < version.0) {
            std::hint::spin_loop();
        }
        assert!(counted.current() > before, "write {n} is held but not counted");
    }
}

// Behaviour (#5187): a subscriber that has waited for a write takes it. The materialiser places a
// partition, then tells its subscribers, on its own thread: a delivery pass that found the write
// placed took no change, and typed no turn. Each write is waited for the moment it is placed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subscriber_that_waited_for_a_write_takes_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let service = service(&dir, "alpha");
    let views = views(&service);
    let mut subscription = views.subscribe([<Resource<AgentSession> as Kind>::CODE]);
    let sessions = Home::<AgentSession, StoreLog>::with_log("alpha", StoreLog::new(service.store())).expect("session home");
    for n in 0..1000 {
        let version = sessions
            .create(format!("session-{n}"), agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(n + 1))
            .expect("session")
            .resource
            .version();
        while views.partition("alpha").is_none_or(|partition| partition.watermark() < version.0) {
            std::hint::spin_loop();
        }
        views.at_least(&Tokens::from_iter([Token::new("alpha", version.0)])).await;
        assert!(subscription.take().changed.values().any(|at| *at == version.0), "write {n} is held but was not told");
    }
}

// Behaviour (#5339): a record whose stored form does not decode, whatever part of it does not, is
// held as there and unreadable: a read of it by name or through an index it is in is refused with
// its name, a read of every record gives it beside those that read, and a read it is no part of is
// answered. Its rows are kept as stored.
#[tokio::test]
async fn a_record_that_does_not_decode_is_held_as_unreadable() {
    use flotilla_state_machines::machines::message::MessageLabel;
    let forms = [
        ("sender", "UPDATE message SET sender = (SELECT id FROM strings WHERE s = 'berth:later/role:x')", Some("berth:later/role:x")),
        ("admitted_seq", "UPDATE message SET admitted_seq = -1", None),
    ];
    for (column, rewrite, value) in forms {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = service(&dir, "alpha");
        let messages = Home::<Message, MessageLog>::with_log("alpha", MessageLog::new(home.store())).expect("message home");
        let other: Address = "project:fleet/convoy:other/role:coder".parse().expect("inbox");
        let ((name, spec), (beside, mut elsewhere)) = (message(1), message(2));
        let inbox = spec.inbox.clone();
        elsewhere.inbox = other.clone();
        messages.create(&name, spec, &MemoryMessageWorld::default(), Timestamp(1)).expect("message");
        messages.create(&beside, elsewhere, &MemoryMessageWorld::default(), Timestamp(2)).expect("message");
        drop((messages, home));
        let store = rusqlite::Connection::open(dir.path().join("alpha.db")).expect("open the store");
        store.execute("INSERT OR IGNORE INTO strings (domain, s) VALUES ('ad', 'berth:later/role:x')", []).expect("intern");
        let of = "WHERE id = (SELECT i.id FROM resource_identity i JOIN strings n ON n.id = i.name WHERE n.s = ?1)";
        assert_eq!(store.execute(&format!("{rewrite} {of}"), [&name]).expect("rewrite"), 1);

        let home = service(&dir, "alpha");
        let read = views(&home).read().expect("the views hold the store");
        let refused = read.get::<Resource<Message>>(&name, "alpha").err().expect("it does not read").to_string();
        assert!(refused.contains(&name) && refused.contains(column), "{refused}");
        let pending = |inbox: &Address| read.query::<_, Resource<Message>>(&MessageSpec::by_inbox(inbox, &MessageLabel::Pending));
        assert!(pending(&inbox).err().expect("the index holds it").to_string().contains(&name));
        assert_eq!(pending(&other).ok().expect("no part of it").len(), 1);
        let every = read.every::<Resource<Message>>("alpha");
        assert_eq!(every.found.iter().map(|found| found.name.clone()).collect::<Vec<_>>(), [beside]);
        let [held] = every.unreadable.as_slice() else { panic!("one is unreadable: {:?}", every.unreadable) };
        assert_eq!((held.identity.name.as_str(), held.reason.column()), (name.as_str(), Some(column)));
        assert!(value.is_none_or(|value| held.reason.value().as_deref() == Some(value)), "{:?}", held.reason);
        assert_eq!(held.texts.get("inbox").map(String::as_str), Some(inbox.as_str()), "what reads of it is known");
        assert!(!held.texts.contains_key(column), "and what does not is not");
    }
}
