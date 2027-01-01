//! The terminal port (#3108) over a decided store: launches are requested and renewed through it,
//! stepped as the TerminalSession controller steps them, and read back through it with the facts
//! each was realised with.

use std::{
    collections::BTreeSet,
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};

use flotilla_engine_store::stream::{CommitListener, Committed};
use flotilla_protocol::LifecycleReading;
use flotilla_provisioning_testkit::{EngineFixture, EngineReads, OtherHome, TerminalsFixture};
use flotilla_resources::{
    crew_changes::{self, CrewChange},
    crew_sessions::{self, CrewState},
    environment_records::LaunchFacts,
    lifecycle_reads::LifecycleReads,
    terminal_records::{
        launched, AgentLaunch, TerminalLaunchFacts, TerminalLaunchRequest, TerminalRecord, TerminalRecords, TerminalRenewal,
    },
    vessel_records::VesselStep,
    EnvironmentSpec, HostDirectEnvironmentSpec, TerminalOccupancy,
};
use futures::{stream::BoxStream, StreamExt};

fn facts() -> TerminalLaunchFacts {
    TerminalLaunchFacts {
        endpoint: Some(("/run/cleat".into(), "daemon-1".into())),
        agent: Some(AgentLaunch {
            adapter: "claude".into(),
            model: Some("opus".into()),
            stance: "bypass".into(),
            home: Some("/home/crew/.claude".into()),
            version: Some("2.1.337".into()),
        }),
        build_jobs: Some(4),
    }
}

/// A host-direct environment on this home.
fn host_direct() -> EnvironmentSpec {
    EnvironmentSpec {
        host_direct: Some(HostDirectEnvironmentSpec { host_ref: "home".into(), repo_default_dir: "/work".into() }),
        ..EnvironmentSpec::default()
    }
}

fn names(records: Vec<TerminalRecord>) -> Vec<String> {
    let mut names: Vec<_> = records.into_iter().map(|record| record.name).collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_request_is_served_by_its_live_launch_and_an_ended_one_starts_the_next() {
    let fixture = TerminalsFixture::default();
    let request = TerminalsFixture::agent("v1", "lead", "env-a");
    let first = fixture.request(&request);
    assert_eq!(launched(&first), "terminal-v1-lead");
    assert_eq!(fixture.record(&first).reading, LifecycleReading::InProgress);
    assert_eq!(fixture.request(&request), first, "a live launch serves the request");

    // One session is one environment's and one holder's.
    let elsewhere = TerminalsFixture::agent("v1", "lead", "env-b");
    assert!(fixture.terminals.request(elsewhere).is_err());

    fixture.ready(&first, "terminal-v1-lead", &facts());
    fixture.exited(&first, "exit 1");
    let second = fixture.request(&request);
    assert_ne!(second, first);
    assert_eq!(launched(&second), "terminal-v1-lead");
    assert!(fixture.record(&second).launch_number() > fixture.record(&first).launch_number());
    // The session's name reads its newest launch; a launch's name reads that launch.
    assert_eq!(fixture.terminals.get("terminal-v1-lead", None).expect("read").expect("held").name, second);
    assert!(fixture.record(&first).reading.ended());
}

#[tokio::test]
async fn a_realised_launch_reads_back_with_its_facts_through_each_index() {
    let fixture = TerminalsFixture::default();
    let lead = fixture.request(&TerminalsFixture::agent("v1", "lead", "env-a"));
    let review = fixture.request(&TerminalsFixture::agent("v1", "review", "env-a"));
    let other = fixture.request(&TerminalsFixture::agent("v2", "lead", "env-b"));
    fixture.ready(&lead, "terminal-v1-lead", &facts());

    let record = fixture.record(&lead);
    assert!(record.is_running());
    assert!(record.is_agent());
    assert_eq!(record.session_id(), Some("terminal-v1-lead"));
    assert_eq!(record.facts, Some(facts()));
    assert_eq!(record.vessel.as_deref(), Some("v1"));
    assert_eq!(record.crew_id(), Some(lead.as_str()), "a crew id is its launch name");
    assert!(record.started_at().is_some());
    // Not realised yet: no facts.
    assert_eq!(fixture.record(&review).facts, None);

    assert_eq!(names(fixture.terminals.of_vessel("v1").expect("of vessel")), names(vec![fixture.record(&lead), fixture.record(&review)]));
    assert_eq!(names(fixture.terminals.of_environment("env-b", "home").expect("of environment")), vec![other.clone()]);
    assert_eq!(names(fixture.terminals.at("home").expect("at")).len(), 3);
    assert_eq!(names(fixture.terminals.every().expect("every")).len(), 3);
    // Served through the engine's readings.
    assert!(fixture
        .reads
        .terminals(flotilla_resources::lifecycle_reads::TerminalsOnly::LAUNCH)
        .expect("served")
        .get(&other, None)
        .expect("read")
        .is_some());
}

#[tokio::test]
async fn a_renewal_starts_the_next_launch_only_once_the_newest_ended() {
    let fixture = TerminalsFixture::default();
    let first = fixture.request(&TerminalsFixture::agent("v1", "lead", "env-a"));
    fixture.ready(&first, "terminal-v1-lead", &facts());
    match fixture.terminals.renew("terminal-v1-lead").expect("renew") {
        TerminalRenewal::Live(record) => assert_eq!(record.name, first),
        TerminalRenewal::Started(name) => panic!("a live launch is not renewed: {name}"),
    }

    fixture.release(&first);
    let TerminalRenewal::Started(second) = fixture.terminals.renew("terminal-v1-lead").expect("renew") else {
        panic!("an ended launch is renewed")
    };
    assert_ne!(second, first);
    let renewed = fixture.record(&second);
    assert_eq!(renewed.environment, "env-a");
    assert_eq!(renewed.vessel.as_deref(), Some("v1"));
    assert_eq!(renewed.facts, None, "facts are each launch's own");

    let newest = crew_sessions::newest_launches(fixture.terminals.every().expect("every").into_iter().map(Into::into));
    assert_eq!(newest.len(), 1);
    assert_eq!(newest.values().next().expect("one").name(), second);
}

#[tokio::test]
async fn a_session_never_requested_here_cannot_be_renewed() {
    let fixture = TerminalsFixture::default();
    assert!(fixture.terminals.renew("terminal-v9-lead").is_err());
    assert!(fixture.terminals.get("terminal-v9-lead", None).expect("read").is_none());
}

// Behaviour (#3108): each session reads as its newest launch, with the engine's identity, state and
// ending reason. Its live Vessel launch holds an ended session for its resume; once the vessel ends
// too, nothing holds it and it is absent, listed and by name (#4421).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_reads_as_its_newest_launch() {
    let engine = EngineFixture::default();
    let fixture = &engine.terminals;
    let vessel = engine.vessels.request("c1", "v1", "host-a");
    let request = TerminalsFixture::agent(&vessel, "lead", "env-a");
    let read = || crew_sessions::get(engine.reads().as_ref(), &request.session).expect("read").expect("session");

    let first = fixture.request(&request);
    assert_eq!(read().state(), CrewState::Starting);
    fixture.ready(&first, "engine identity", &facts());
    let running = read();
    assert_eq!((running.state(), running.launch().name()), (CrewState::Running, first.as_str()));
    assert_eq!(*running.launch().reading(), LifecycleReading::Ready { identity: "engine identity".into() });
    assert_eq!((running.convoy(), running.work()), (Some("c1"), Some("v1")), "joined with its holder");
    fixture.exited(&first, "agent exited with code 0");
    assert_eq!(read().state(), CrewState::Stopped, "an exited agent waits for its resume");

    let TerminalRenewal::Started(second) = fixture.terminals.renew(&request.session).expect("renew") else { panic!("next launch") };
    assert_eq!(read().state(), CrewState::Starting, "the newest launch is read");
    fixture.ready(&second, "s2", &facts());
    fixture.failed(&second, "engine ending reason");
    let failed = read();
    assert_eq!(failed.state(), CrewState::Failed);
    assert!(failed.launch().reading().reason().expect("reason").contains("engine ending reason"));
    let listed = || crew_sessions::listed(engine.reads().as_ref()).expect("list").len();
    assert_eq!(listed(), 1, "its live vessel holds the ended session");

    // The vessel ends: nothing holds the failed launch.
    engine.vessels.step(&vessel, VesselStep::Failed { cause: "no capacity".into(), retryable: false });
    assert_eq!(listed(), 0, "an unheld ended session leaves the listing");
    assert!(crew_sessions::get(engine.reads().as_ref(), &request.session).expect("read").is_none(), "and reads by name as absent");
}

// Behaviour: a session two homes hold (its vessel placed anew) reads by name as this home's; one only
// others hold reads as the first of theirs, naming its home.
#[tokio::test(start_paused = true)]
async fn a_session_reads_by_name_as_this_homes_where_it_holds_one() {
    let store = EngineReads::open("home");
    let hold = |engine: &EngineFixture| {
        let vessel = engine.vessels.request("c", "work", "host");
        engine.terminals.request(&TerminalsFixture::agent(&vessel, "coder", "env"));
        TerminalsFixture::agent(&vessel, "coder", "env").session
    };
    let read = |session: &str| crew_sessions::get(store.lifecycle().as_ref(), session).expect("read").expect("session");
    let mut session = String::new();
    for home in ["b", "a"] {
        let other = store.other_home(home);
        session = hold(&EngineFixture::over_service(other.service()));
        store.receive(&other);
        assert_eq!(read(&session).origin(), Some(home));
    }
    assert_eq!(hold(&store.engine), session, "the same session");
    assert_eq!(read(&session).origin(), None);
}

// Behaviour (#3108): a session says when its environment cannot serve it, from the Environment's own
// record: not ready while the launch waits on it, or ended under a running launch (explained as the
// provider being unavailable; terminal_health's tests).
#[tokio::test(start_paused = true)]
async fn a_session_explains_an_environment_that_cannot_serve_it() {
    let engine = EngineFixture::default();
    let unavailable = || {
        let session = crew_sessions::get(engine.reads().as_ref(), "terminal-work-coder").expect("read").expect("session");
        session.environment_unavailable().map(str::to_owned)
    };
    engine.environments.request("env", &host_direct(), None);
    let launch = engine.terminals.request(&TerminalsFixture::agent("work", "coder", "env"));
    // Waiting on an environment still being realised.
    assert_eq!(unavailable().as_deref(), Some("environment env: being realised"));

    engine.environments.ready("env", "backing", LaunchFacts::default());
    assert_eq!(unavailable(), None, "a ready environment serves a waiting launch");
    engine.terminals.ready(&launch, "crew-session", &facts());
    assert_eq!(unavailable(), None, "a ready environment serves a running launch");

    engine.environments.lose("env", "cgroup_oom");
    assert_eq!(unavailable().as_deref(), Some("environment env: cgroup_oom"));
}

/// Every change `followed` tells until it is quiet, each once.
async fn told(followed: &mut BoxStream<'static, CrewChange>) -> BTreeSet<CrewChange> {
    let mut told = BTreeSet::new();
    while let Ok(change) = tokio::time::timeout(Duration::from_secs(5), followed.next()).await {
        told.insert(change.expect("following"));
    }
    told
}

// Behaviour (#3108, #5273): a follower is told of each change to what a vessel or a session reads,
// as the convoy, vessel and session that may read differently, and reads the change once told: the
// session's own edges and what is observed of it, its next launch in its place, and the end of its
// environment, which changes no record of either. What concerns neither is not told as theirs; and
// what is only observed is told as that, and not at all to a follower of records (#6148).
#[tokio::test(start_paused = true)]
async fn each_change_a_crew_reads_is_told_as_what_it_changes() {
    let store = OtherHome::open("home");
    let engine = EngineFixture::over_service(store.service());
    let _followers = [
        engine.terminals.terminals.follow(Arc::clone(store.service())).expect("follow sessions"),
        engine.environments.environments.follow(Arc::clone(store.service())).expect("follow environments"),
        engine.vessels.vessels.follow(Arc::clone(store.service())).expect("follow vessels"),
    ];
    let mut followed = crew_changes::changes(engine.reads());
    let mut records = crew_changes::recorded_changes(engine.reads());
    let session = |request: &TerminalLaunchRequest| crew_sessions::get(engine.reads().as_ref(), &request.session).expect("read");

    engine.environments.request("env", &host_direct(), None);
    engine.environments.ready("env", "backing", LaunchFacts::default());
    assert_eq!(told(&mut followed).await, BTreeSet::new(), "an environment no crew is in");
    let vessel = engine.vessels.request("c", "work", "host");
    let of_vessel = CrewChange::Vessel { vessel: vessel.clone(), convoy: Some("c".into()) };
    assert_eq!(told(&mut followed).await, BTreeSet::from([of_vessel.clone()]));

    let request = TerminalsFixture::agent(&vessel, "coder", "env");
    let of_session =
        BTreeSet::from([CrewChange::Session { session: request.session.clone(), vessel: Some(vessel.clone()), convoy: Some("c".into()) }]);
    let first = engine.terminals.request(&request);
    assert_eq!(told(&mut followed).await, of_session);
    engine.terminals.ready(&first, "sid", &facts());
    assert_eq!(told(&mut followed).await, of_session);
    assert_eq!(session(&request).expect("session").state(), CrewState::Running);
    assert!(told(&mut records).await.is_superset(&of_session));
    engine.terminals.terminals.observations().update(&first, |observation| observation.occupancy = TerminalOccupancy::Occupied);
    let seen = CrewChange::Observed { session: request.session.clone(), vessel: Some(vessel.clone()), convoy: Some("c".into()) };
    assert_eq!(told(&mut followed).await, BTreeSet::from([seen]));
    assert_eq!(told(&mut records).await, BTreeSet::new(), "no record changed");
    assert_eq!(session(&request).expect("session").terminal().expect("a terminal").observation.occupancy, TerminalOccupancy::Occupied);

    engine.environments.lose("env", "cgroup_oom");
    assert_eq!(told(&mut followed).await, of_session, "its environment's end");
    assert_eq!(session(&request).expect("session").environment_unavailable(), Some("environment env: cgroup_oom"));

    engine.terminals.exited(&first, "agent exited");
    assert_eq!(told(&mut followed).await, of_session);
    let TerminalRenewal::Started(second) = engine.terminals.terminals.renew(&request.session).expect("renew") else {
        panic!("next launch")
    };
    assert_eq!(told(&mut followed).await, of_session);
    assert_eq!(session(&request).expect("session").launch().name(), second);
    engine.terminals.release(&second);
    assert_eq!(told(&mut followed).await, of_session);
    assert!(session(&request).is_none(), "a released launch is absent");

    engine.environments.request("env-held", &host_direct(), Some(&vessel));
    assert_eq!(told(&mut followed).await, BTreeSet::from([of_vessel]), "the environment held for the vessel");
}

// Behaviour (d16 finding 1): a read made by anyone who has learned of a commit sees it. Here the
// read is made the moment the store tells its listeners of a session's realise, as a watcher woken
// by the commit reads, from a listener told before the views' own. It reads the session realised,
// never the listing published before the realise.
#[tokio::test(start_paused = true)]
async fn a_read_told_of_a_realise_commit_reads_the_session_realised() {
    type Read = Box<dyn FnOnce() + Send>;

    let state_of = |reads: &dyn LifecycleReads, session: &str| crew_sessions::get(reads, session).expect("read").map(|read| read.state());
    let store = OtherHome::open("home");
    // Listening before the views start: told of each commit before their cursors are.
    let armed: Arc<Mutex<Option<Read>>> = Arc::default();
    let listener: Arc<CommitListener> = {
        let armed = Arc::clone(&armed);
        Arc::new(move |_: &Committed<'_>| {
            let read = armed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
            if let Some(read) = read {
                read();
            }
        })
    };
    store.service().on_commit(Arc::downgrade(&listener));
    let engine = EngineFixture::over_service(store.service());
    engine.environments.request("env", &host_direct(), None);
    engine.environments.ready("env", "backing", LaunchFacts::default());
    for n in 0..8 {
        let vessel = engine.vessels.request(&format!("c{n}"), "work", "host");
        let launch = engine.terminals.request(&TerminalsFixture::agent(&vessel, "coder", "env"));
        let session = launched(&launch).to_owned();
        let requested = state_of(engine.reads().as_ref(), &session);
        assert!(requested.is_some_and(|state| state != CrewState::Running), "requested, not yet realised: {requested:?}");

        let (sent, read) = mpsc::channel();
        let (reads, session) = (engine.reads(), session.clone());
        let reader: Read = Box::new(move || {
            let (done, finished) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = sent.send(state_of(reads.as_ref(), &session));
                let _ = done.send(());
            });
            // A read served without the store's lock answers at once; one that reads the store
            // waits for this commit to return.
            let _ = finished.recv_timeout(Duration::from_millis(300));
        });
        *armed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reader);
        engine.terminals.ready(&launch, "sid", &facts());

        let state = tokio::task::spawn_blocking(move || read.recv_timeout(Duration::from_secs(30)).expect("the read answers"))
            .await
            .expect("the read");
        assert_eq!(state, Some(CrewState::Running), "a read told of the realise reads the session realised");
    }
}
