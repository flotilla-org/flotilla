//! The decided store's part of the deployed stored-record corpus (ADR 0047, #4395): each
//! generation's `store/<Kind>.json`, the feeds `scripts/capture-stored-corpus` captured from a
//! copy of a fleet host's decided store and masked, one per distinct shape.

use std::{fs, path::Path};

use flotilla_provisioning_testkit::store_corpus;

// Behaviour: every resource of every generation's store part replays through this build as a
// follower receives it: each edge entry's arguments decode as its kind's edge, its snapshot
// restores into an empty store and its rows decode as its kind, and the entries a feed holds from
// the resource's creation apply in order and leave rows that decode. A failure names the kind,
// the entry and the column.
#[test]
fn the_deployed_store_replays_through_this_build() {
    let generations = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/stored-records");
    let registry = store_corpus::registry();
    let mut failures = Vec::new();
    let mut replayed = 0;
    for generation in fs::read_dir(&generations).expect("corpus") {
        let store = generation.expect("generation").path().join("store");
        if !store.is_dir() {
            continue;
        }
        for file in fs::read_dir(&store).expect("store part") {
            let path = file.expect("file").path();
            let feeds: Vec<serde_json::Value> = serde_json::from_str(&fs::read_to_string(&path).expect("feeds"))
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            for feed in &feeds {
                match store_corpus::replay(feed, &registry) {
                    Ok(_) => replayed += 1,
                    Err(error) => failures.push(format!("{}: {error}", path.display())),
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    assert!(replayed > 0, "a generation holds a store part (scripts/capture-stored-corpus --store)");
}
