//! The vessels credential delivery reads in an environment, from the engine's records.

use std::{collections::BTreeSet, sync::Arc};

use flotilla_engine_convoys_testkit::{convoy, single_agent, EngineConvoysHome};
use flotilla_provisioning_testkit::{
    unreadable::{unreadable, WithUnreadable},
    EngineFixture, OtherHome, TerminalsFixture,
};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    host_direct_environment_name,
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

/// Launches convoy `name` with one work, and that work's vessel realised in `environment` with
/// its agent crew requested there; returns the vessel's launch.
async fn vessel_in(engine: &EngineFixture, convoys: &EngineConvoysHome, name: &str, environment: &str) -> String {
    let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("workflow".into()).build();
    let launch = convoys.launch(convoy(NAMESPACE, name, spec, single_agent("coder"))).await;
    let vessel = engine.vessels.request(&launch, "work", "host");
    engine.terminals.request(&TerminalsFixture::agent(&vessel, "coder", environment));
    engine.vessels.ready(&vessel, environment);
    vessel
}

// Behaviour: a host's own environment is held by no vessel; each vessel realised in it is found
// through the crew launches that name it.
#[tokio::test(start_paused = true)]
async fn each_vessel_in_a_host_direct_environment_is_read() {
    let (_store, engine, convoys) = home();
    let shared = host_direct_environment_name("host");
    let spec = EnvironmentSpec {
        host_direct: Some(HostDirectEnvironmentSpec { host_ref: "host".into(), repo_default_dir: "/work".into() }),
        ..EnvironmentSpec::default()
    };
    engine.environments.request(&shared, &spec, None);
    let first = vessel_in(&engine, &convoys, "convoy-a", &shared).await;
    let second = vessel_in(&engine, &convoys, "convoy-b", &shared).await;
    vessel_in(&engine, &convoys, "convoy-c", "env-c").await;

    let read = environment_vessels(convoys.reads().as_ref(), Some(&BTreeSet::from([shared.clone()]))).expect("vessels");
    let names: BTreeSet<_> = read.vessels.iter().map(|vessel| vessel.name.clone()).collect();
    assert_eq!(names, BTreeSet::from([first, second]), "both vessels in the host's environment: {read:?}");
    assert!(read.vessels.iter().all(|vessel| vessel.environment == shared && vessel.live), "{read:?}");
    assert!(read.without_convoy.is_empty());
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
    let second = vessel_in(&engine, &convoys, "convoy-b", "env-b").await;
    let reads = convoys.reads();
    let (session, vessel) = (reads.terminals().expect("terminals").codes()[0], reads.vessels().expect("vessels").codes()[0]);
    let in_a = [("environment", "env-a")];
    let cases = [
        (unreadable(session, "terminal-later#1", "home", &in_a), [true, false]),
        (unreadable(vessel, &first, "home", &[]), [true, false]),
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
