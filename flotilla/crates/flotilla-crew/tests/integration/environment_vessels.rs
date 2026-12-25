//! The vessels credential delivery reads in an environment, from the engine's records.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_engine_convoys_testkit::{convoy, single_agent, EngineConvoysHome};
use flotilla_provisioning_testkit::{
    unreadable::{unreadable, WithUnreadable},
    EngineFixture, FeedersFixture, OtherHome, TerminalsFixture,
};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    host_direct_environment_name,
    terminal_records::TerminalLaunchFacts,
    vessel_records::{environment_vessels, VesselWithoutConvoy},
    ConvoySpec, EnvironmentSpec, HostDirectEnvironmentSpec,
};

const NAMESPACE: &str = "flotilla";

/// A home's engine, with its convoys served through a read surface.
fn home() -> (OtherHome, EngineFixture, EngineConvoysHome) {
    let store = OtherHome::open("home");
    let engine = EngineFixture::over_service(store.service());
    let surface = ResourceReads::new();
    surface.serve_in(NAMESPACE);
    let convoys = EngineConvoysHome::over(
        store.service(),
        NAMESPACE,
        &surface,
        Arc::new(flotilla_store_testkit::PausedClock::start()),
        engine.reads(),
    );
    (store, engine, convoys)
}

/// Launches convoy `name` with one work, and requests that work's vessel; returns its launch.
async fn vessel(engine: &EngineFixture, convoys: &EngineConvoysHome, name: &str) -> String {
    let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("workflow".into()).build();
    let launch = convoys.launch(convoy(name, spec, single_agent("coder"))).await;
    engine.vessels.request(&launch, "work", "host")
}

fn on_host() -> EnvironmentSpec {
    EnvironmentSpec {
        host_direct: Some(HostDirectEnvironmentSpec { host_ref: "host".into(), repo_default_dir: "/work".into() }),
        ..EnvironmentSpec::default()
    }
}

fn fed(engine: &EngineFixture) -> &FeedersFixture {
    engine.feeders.as_ref().expect("a home over a service runs feeders")
}

/// [`vessel`], realised in `environment` with its agent crew requested there in a terminal.
async fn vessel_in(engine: &EngineFixture, convoys: &EngineConvoysHome, name: &str, environment: &str) -> String {
    let vessel = vessel(engine, convoys, name).await;
    engine.terminals.request(&TerminalsFixture::agent(&vessel, "coder", environment));
    engine.vessels.ready(&vessel, environment);
    vessel
}

// Behaviour: a host's own environment is held by no vessel; each vessel realised in it is found
// through the crew launches that name it, a terminal's or a feeder's, and still once they ended.
#[tokio::test(start_paused = true)]
async fn each_vessel_in_a_host_direct_environment_is_read() {
    let (_store, engine, convoys) = home();
    let shared = host_direct_environment_name("host");
    engine.environments.request(&shared, &on_host(), None);
    let first = vessel_in(&engine, &convoys, "convoy-a", &shared).await;
    let second = vessel(&engine, &convoys, "convoy-b").await;
    fed(&engine).request(&second, "coder", &shared);
    engine.vessels.ready(&second, &shared);
    let settled = vessel(&engine, &convoys, "convoy-d").await;
    let launch = fed(&engine).request(&settled, "coder", &shared);
    fed(&engine).ready(&launch);
    fed(&engine).exited(&launch);
    engine.vessels.ready(&settled, &shared);
    vessel_in(&engine, &convoys, "convoy-c", "env-c").await;

    let read = environment_vessels(convoys.reads().as_ref(), Some(&BTreeSet::from([shared.clone()]))).expect("vessels");
    let live: BTreeMap<_, _> = read.vessels.iter().map(|vessel| (vessel.name.clone(), vessel.live)).collect();
    assert_eq!(live, BTreeMap::from([(first, true), (second, true), (settled, false)]), "every vessel in the host's environment: {read:?}");
    assert!(read.vessels.iter().all(|vessel| vessel.environment == shared), "{read:?}");
    assert!(read.without_convoy.is_empty());
}

/// What a crew's session came to.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ran {
    Never,
    Starting,
    Running,
    Ended,
}

// Behaviour (#5523): a vessel is live while any agent crew of it is starting or running, in a
// terminal or fed by Fearnought, in a named read and a full one. Every pair of the two is covered.
#[tokio::test(start_paused = true)]
async fn a_vessel_is_live_while_a_crew_of_either_kind_runs() {
    let (_store, engine, convoys) = home();
    let every = [Ran::Never, Ran::Starting, Ran::Running, Ran::Ended];
    let mut expected = BTreeMap::new();
    for (n, (terminal, feeder)) in every.into_iter().flat_map(|terminal| every.map(|feeder| (terminal, feeder))).enumerate() {
        let environment = format!("env-{n}");
        let vessel = vessel(&engine, &convoys, &format!("convoy-{n}")).await;
        engine.environments.request(&environment, &on_host(), Some(&vessel));
        if terminal != Ran::Never {
            let launch = engine.terminals.request(&TerminalsFixture::agent(&vessel, "reviewer", &environment));
            if terminal != Ran::Starting {
                engine.terminals.ready(&launch, &launch, &TerminalLaunchFacts::default());
            }
            if terminal == Ran::Ended {
                engine.terminals.exited(&launch, "exit 0");
            }
        }
        if feeder != Ran::Never {
            let launch = fed(&engine).request(&vessel, "coder", &environment);
            if feeder != Ran::Starting {
                fed(&engine).ready(&launch);
            }
            if feeder == Ran::Ended {
                fed(&engine).exited(&launch);
            }
        }
        engine.vessels.ready(&vessel, &environment);
        let runs = |ran| matches!(ran, Ran::Starting | Ran::Running);
        expected.insert(environment, (terminal, feeder, runs(terminal) || runs(feeder)));
    }
    for environments in [Some(expected.keys().cloned().collect()), None] {
        let read = environment_vessels(convoys.reads().as_ref(), environments.as_ref()).expect("vessels");
        assert_eq!(read.vessels.len(), expected.len(), "{read:?}");
        for vessel in &read.vessels {
            let (terminal, feeder, live) = expected[&vessel.environment];
            assert_eq!(vessel.live, live, "its terminal {terminal:?}, its feeder {feeder:?}");
        }
    }
}

// Behaviour: a vessel whose convoy's record is missing is left out and named, and the other
// vessels in its environment are still read, in a named read and a full one.
#[tokio::test(start_paused = true)]
async fn a_vessel_without_its_convoy_is_named_and_the_others_read() {
    let (_store, engine, convoys) = home();
    let kept = vessel_in(&engine, &convoys, "convoy-a", "shared").await;
    let orphan = engine.vessels.request("gone", "work", "host");
    engine.terminals.request(&TerminalsFixture::agent(&orphan, "coder", "shared"));
    engine.vessels.ready(&orphan, "shared");

    let missing = vec![VesselWithoutConvoy { vessel: orphan, convoy: "gone".into(), convoy_home: "home".into() }];
    for environments in [Some(BTreeSet::from(["shared".to_owned()])), None] {
        let read = environment_vessels(convoys.reads().as_ref(), environments.as_ref()).expect("vessels");
        assert_eq!(read.vessels.iter().map(|vessel| vessel.name.as_str()).collect::<Vec<_>>(), [kept.as_str()], "{read:?}");
        assert_eq!(read.without_convoy, missing, "the vessel and its missing convoy are named");
    }
}

// Behaviour (#5339): a session or a vessel that does not read leaves only the environment it stands
// in not wholly known, naming it, so what is delivered there waits; one that says no environment may
// stand in any. The vessels that read are read.
#[tokio::test(start_paused = true)]
async fn an_unreadable_record_leaves_only_its_environment_unknown() {
    let (_store, engine, convoys) = home();
    let first = vessel_in(&engine, &convoys, "convoy-a", "env-a").await;
    let second = vessel(&engine, &convoys, "convoy-b").await;
    fed(&engine).request(&second, "coder", "env-b");
    engine.vessels.ready(&second, "env-b");
    let reads = convoys.reads();
    let (session, vessel) = (
        reads.terminals(flotilla_resources::lifecycle_reads::TerminalsOnly::LAUNCH).expect("terminals").codes()[0],
        reads.vessels().expect("vessels").codes()[0],
    );
    let feeder = reads.feeders().expect("feeders").codes()[0];
    let in_a = [("environment", "env-a")];
    let cases = [
        (unreadable(session, "terminal-later#1", "home", &in_a), [true, false]),
        (unreadable(feeder, "feeder-later#1", "home", &in_a), [true, false]),
        (unreadable(vessel, &first, "home", &[]), [true, false]),
        (unreadable(vessel, &second, "home", &[]), [false, true]),
        (unreadable(vessel, "later#1", "home", &[]), [true, true]),
        (unreadable(session, "terminal-later#1", "elsewhere", &in_a), [false, false]),
    ];
    for (record, unknown) in cases {
        let reads = WithUnreadable { reads: Arc::clone(reads), unreadable: vec![record.clone()] };
        for environments in [Some(BTreeSet::from(["env-a".to_owned(), "env-b".to_owned()])), None] {
            let read = environment_vessels(&reads, environments.as_ref()).expect("vessels");
            let names: BTreeSet<_> = read.vessels.iter().map(|vessel| &vessel.name).collect();
            assert_eq!(names, BTreeSet::from([&first, &second]), "{read:?}");
            let told = ["env-a", "env-b"].map(|environment| read.unread_in(environment).is_some_and(|why| why.contains(&record.name)));
            assert_eq!(told, unknown, "{record:?}: {read:?}");
        }
    }
}
