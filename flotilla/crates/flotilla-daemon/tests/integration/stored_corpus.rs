//! The decided store's part of the stored-record corpus (ADR 0047, #4395), against a store the
//! daemon wrote: each resource is captured as the feed a follower receives for it, and replays
//! through this build's read paths.

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_provisioning_testkit::store_corpus;
use flotilla_resources::convoy_reads::ConvoyRead;
use flotilla_resources::ConvoyPhase;

use crate::later_build::store_file;

// Behaviour: after convoys land (crews, their sessions and turns, messages, the convoy's records),
// every resource of the daemon's decided store, captured from a copy, replays into an empty store:
// its snapshot restores and decodes as its kind, its entries from creation apply in order and
// leave rows that decode, and each edge entry's arguments decode as the kind's edge. The live
// store itself is refused.
#[tokio::test(start_paused = true)]
async fn every_stored_resource_replays_through_this_build() {
    let fleet = TestDaemon::builder().start().await;
    for mix in [CrewMix::CoderReviewer, CrewMix::LongRunner] {
        let name = fleet.dispatch(mix, DUMMY_FULFILMENT_KIND).await;
        fleet.wait_convoy("Landed", |convoy: &ConvoyRead| convoy.launch.name == name && convoy.phase == ConvoyPhase::Landed).await;
    }
    let live = store_file(&fleet.config_dir()).expect("the engine's store");
    let refused = store_corpus::capture(&live).expect_err("the live store is refused");
    assert!(refused.contains("-wal"), "{refused}");

    let scratch = tempfile::tempdir().expect("scratch");
    let copy = scratch.path().join("copy.sqlite");
    rusqlite::Connection::open_with_flags(&live, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|store| store.execute("VACUUM INTO ?1", [copy.to_str().expect("UTF-8")]))
        .expect("copy the store");
    let captured = store_corpus::capture(&copy).expect("captures");
    assert_eq!(captured.unregistered, Default::default(), "every stored kind is registered");
    for kind in ["Message", "Convoy", "Vessel", "TerminalSession", "AgentSession"] {
        assert!(captured.feeds.contains_key(kind), "a {kind} is captured: {:?}", captured.feeds.keys().collect::<Vec<_>>());
    }

    let registry = store_corpus::registry();
    let mut failures = Vec::new();
    let (mut snapshots, mut applied, mut arguments) = (0, 0, 0);
    for (kind, feeds) in &captured.feeds {
        for feed in feeds {
            match store_corpus::replay(feed, &registry) {
                Ok(replayed) => {
                    snapshots += usize::from(replayed.snapshot);
                    applied += replayed.applied;
                    arguments += replayed.arguments;
                }
                Err(error) => failures.push(format!("{kind}: {error}")),
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    assert!(snapshots > 0 && applied > 0 && arguments > 0, "snapshots {snapshots}, entries {applied}, arguments {arguments}");
}
