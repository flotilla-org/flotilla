//! The vessels listed from the engine's records.

use std::sync::Arc;

use flotilla_engine_convoys_testkit::{convoy, single_agent, EngineConvoysHome};
use flotilla_provisioning_testkit::{EngineFixture, OtherHome};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{vessel_reads, vessel_records::VesselStep, Convoy, ConvoySpec};

const NAMESPACE: &str = "flotilla";

// Behaviour (#3108): a launch that ended is listed while its convoy is live, a convoy's end already
// in the log is read by the next listing, and a released launch is listed no more, though each is
// still read by name.
#[tokio::test(start_paused = true)]
async fn a_listing_leaves_out_ended_work_a_read_by_name_finds() {
    let store = OtherHome::open("home");
    let engine = EngineFixture::over_service(store.service());
    let surface = ResourceReads::new();
    surface.serve_in(NAMESPACE);
    let clock = Arc::new(flotilla_store_testkit::PausedClock::start());
    let convoys = EngineConvoysHome::over(store.service(), NAMESPACE, &surface, clock, engine.reads());
    let reads = convoys.reads().as_ref();
    let listed = || {
        let vessels = vessel_reads::listed(reads).expect("list");
        vessels.into_iter().map(|vessel| vessel.launch.name).collect::<Vec<_>>()
    };
    let admit = |name: &'static str| {
        let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("workflow".into()).build();
        convoys.launch(convoy(NAMESPACE, name, spec, single_agent("coder")))
    };

    let launch = admit("convoy-a").await;
    let lost = engine.vessels.request(&launch, "work", "host");
    engine.vessels.ready(&lost, "env");
    engine.vessels.step(&lost, VesselStep::Lost { reason: "gone".into() });
    assert_eq!(listed(), std::slice::from_ref(&lost), "a lost launch is listed while its convoy is live");
    let ended = surface.keyed::<Convoy>().get(NAMESPACE, &launch).await.expect("convoy");
    convoys.path().abandon(&ended, "operator", "abandoned").await.expect("abandon");
    assert!(listed().is_empty(), "the convoy's end is read at the listing");

    let released = engine.vessels.request(&admit("convoy-b").await, "work", "host");
    assert_eq!(listed(), std::slice::from_ref(&released), "the requested launch is listed");
    engine.vessels.step(&released, VesselStep::Released);
    assert!(listed().is_empty(), "a released launch is not listed, though its convoy is live");
    for launch in [lost, released] {
        assert!(vessel_reads::get(reads, &launch).expect("read").is_some(), "a read by name still finds {launch}");
    }
}
