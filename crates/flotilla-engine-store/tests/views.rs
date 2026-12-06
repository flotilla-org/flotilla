//! The views (#4662): each home's records built in memory from its log alone, a reader that asks
//! for a write's token seeing it, and another home's records moved only by what replication applied.

use std::sync::Arc;

use flotilla_engine_store::{
    registry,
    views::{StoreLogSource, Views},
    MessageLog, StoreLog,
};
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
    let kinds = registry().expect("registry");
    Views::open(Arc::new(StoreLogSource::new(Arc::clone(service), &kinds)), kinds).expect("views")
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
    let mut sessions = Home::<AgentSession, StoreLog>::with_log("alpha", StoreLog::new(service.store())).expect("session home");
    sessions.create("before", agent_session_request(), &MemoryAgentSessionWorld::default(), Timestamp(1)).expect("session");
    let views = views(&service);
    let partition = views.partition("alpha").expect("alpha's partition");
    assert_eq!(partition.get::<Resource<AgentSession>>("before").as_deref(), stored::<AgentSession>(&service, "alpha", "before").as_ref());

    let created = sessions
        .create("session", agent_session_request(), &MemoryAgentSessionWorld::default(), Timestamp(2))
        .expect("session")
        .resource
        .version();
    views.at_least(&Tokens::from_iter([Token::new("alpha", created.0)])).await;
    let held = views.partition("alpha").expect("partition").get::<Resource<AgentSession>>("session");
    assert_eq!(held.as_deref(), stored::<AgentSession>(&service, "alpha", "session").as_ref());

    let mut messages = Home::<Message, MessageLog>::with_log("alpha", MessageLog::new(service.store())).expect("message home");
    let (name, spec) = message(1);
    let version = messages.create(&name, spec, &MemoryMessageWorld::default(), Timestamp(3)).expect("message").resource.version();
    views.at_least(&Tokens::from_iter([Token::new("alpha", version.0)])).await;
    let partition = views.partition("alpha").expect("partition");
    assert_eq!(partition.get::<Resource<Message>>(&name).as_deref(), stored::<Message>(&service, "alpha", &name).as_ref());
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
    let mut sessions = Home::<AgentSession, StoreLog>::with_log("beta", StoreLog::new(beta.store())).expect("session home");
    let version = sessions
        .create("remote", agent_session_request(), &MemoryAgentSessionWorld::default(), Timestamp(1))
        .expect("session")
        .resource
        .version();
    replicate(&beta, &alpha);
    views.at_least(&Tokens::from_iter([Token::new("beta", version.0)])).await;
    let held = views.partition("beta").expect("beta's partition").get::<Resource<AgentSession>>("remote");
    assert_eq!(held.as_deref(), stored::<AgentSession>(&alpha, "beta", "remote").as_ref());
    assert_eq!(views.partition("alpha").map(|partition| partition.every::<Resource<AgentSession>>().count()).unwrap_or(0), 0);
}
