//! The vessel listing served from the engine's records.

use std::{sync::Arc, time::Duration};

use flotilla_engine_convoys_testkit::{convoy, single_agent, EngineConvoysHome};
use flotilla_provisioning_testkit::{EngineFixture, OtherHome};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    engine_records::KindRecords, vessel_records::VesselStep, Convoy, ConvoySpec, ReadWatchEvent, Vessel, VesselPhase,
};
use flotilla_store::VesselViews;
use futures::StreamExt;

const NAMESPACE: &str = "flotilla";

// Behaviour (#3108): a watched vessel listing reads a convoy's end already in the log, though the
// convoys' watch has not told it yet. A table's position, read before its rows, counts the convoy
// entries a vessel's view joins, so the rows must have applied every entry it counts.
#[tokio::test(start_paused = true)]
async fn a_watched_listing_reads_a_convoy_end_its_watch_has_not_told() {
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
    let views = Arc::new(VesselViews::new(surface.listed(), NAMESPACE, Arc::clone(convoys.reads())));
    flotilla_provisioning_testkit::serve(&surface, Arc::clone(&views) as _);
    let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("workflow".into()).build();
    let launch = convoys.launch(convoy(NAMESPACE, "convoy-a", spec, single_agent("coder"))).await;
    let vessel = engine.vessels.request(&launch, "work", "host");
    engine.vessels.ready(&vessel, "env");
    engine.vessels.step(&vessel, VesselStep::Lost { reason: "gone".into() });
    // Watched, as a table's feed watches it; the convoys' watch inside is never read.
    let _unread = views.changes().await.expect("watch the vessels");
    let vessels = surface.listed::<Vessel>();
    let listed =
        || async { vessels.local(NAMESPACE).await.expect("list").into_iter().map(|vessel| vessel.metadata.name).collect::<Vec<_>>() };
    assert_eq!(listed().await, std::slice::from_ref(&vessel), "a lost launch is listed while its convoy is live");

    let ended = surface.keyed::<Convoy>().get(NAMESPACE, &launch).await.expect("convoy");
    convoys.path().abandon(&ended, "operator", "abandoned").await.expect("abandon");
    assert!(listed().await.is_empty(), "the convoy's end is read from the log at the listing");
}

// Behaviour (#3108): a watcher is told a released launch is gone, as its listing leaves it out,
// though a read by name still finds it. A watcher told it changed would hold it forever: the
// sleep inhibitor would keep the host awake for a vessel long released.
#[tokio::test(start_paused = true)]
async fn a_watcher_is_told_a_released_launch_is_gone() {
    let store = OtherHome::open("home");
    let engine = EngineFixture::over_service(store.service());
    let followed = engine.vessels.vessels.follow(Arc::clone(store.service())).expect("follow the vessels");
    let surface = ResourceReads::new();
    surface.serve_in(NAMESPACE);
    let convoys = EngineConvoysHome::over(
        store.service(),
        NAMESPACE,
        &surface,
        Arc::new(flotilla_store_testkit::PausedClock::start()),
        engine.reads(),
    );
    let views = Arc::new(VesselViews::new(surface.listed(), NAMESPACE, Arc::clone(convoys.reads())));
    flotilla_provisioning_testkit::serve(&surface, Arc::clone(&views) as _);
    let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("workflow".into()).build();
    let launch = convoys.launch(convoy(NAMESPACE, "convoy-a", spec, single_agent("coder"))).await;
    let vessel = engine.vessels.request(&launch, "work", "host");
    let vessels = surface.listed::<Vessel>();
    let mut watch = vessels.watch(NAMESPACE).await.expect("watch the vessels");
    assert_eq!(vessels.local(NAMESPACE).await.expect("list").len(), 1, "the requested launch is listed");

    engine.vessels.step(&vessel, VesselStep::Released);
    let gone = loop {
        let event =
            tokio::time::timeout(Duration::from_secs(5), watch.next()).await.expect("told in time").expect("watching").expect("event");
        match event {
            ReadWatchEvent::Deleted(read) => break read.object.metadata.name,
            ReadWatchEvent::DeletedByName { tombstone, .. } => break tombstone.name,
            // The request itself, followed from the log after the watch began.
            ReadWatchEvent::Added(read) | ReadWatchEvent::Modified(read) => {
                assert_ne!(read.object.status.map(|status| status.phase), Some(VesselPhase::Released), "a released launch told as changed")
            }
        }
    };
    assert_eq!(gone, vessel);
    assert!(vessels.get(NAMESPACE, &vessel).await.is_ok(), "a read by name still finds it");
    followed.abort();
}
