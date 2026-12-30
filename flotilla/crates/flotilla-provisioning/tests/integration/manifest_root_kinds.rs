//! ManifestRoot's stored shape (#3824 layer 2c): a run of every edge through the store's log, read
//! back. Its DDL, view and statement plans are `stored_schemas`'.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_engine_store::store::{Store, StoreHandle};
use flotilla_engine_store::StoreLog;
use flotilla_provisioning::stored::manifest_root::{
    self as stored, Act, Applied, ManifestRoot, Outcome, Rebind, RequestResolution, Resolve, Retire, RootRequest, SourceFailed, Suspend,
    Unsuspend,
};
use flotilla_resources::CharterSource;
use flotilla_schema::{Change, Kind, MayLack, Timestamp};
use flotilla_state_machines::{Home, Resource};

fn open() -> Store {
    Store::in_memory("home", stored::registry().expect("registry")).expect("open")
}

// Behaviour (ADR 0064 storage): every edge's writes reach the store. After each edge, the root the
// store holds (its row, its collections and its state data) reads back as the root the home holds.
#[tokio::test]
async fn every_edge_of_a_root_reads_back_from_the_store() {
    let store = Arc::new(StoreHandle::new(open()));
    let mut home = Home::<ManifestRoot, StoreLog>::with_log("home", StoreLog::new(Arc::clone(&store))).expect("declaration");
    let at = |seconds: i64| Timestamp::from_micros(seconds * 1_000_000);
    let repository = CharterSource::Repository { repo: "project-map".into(), branch: "main".into(), path: String::new().into() };
    let request = RootRequest { host: "feta".into(), path: "/manifests".into(), source: "project-map".into(), binding: Some(repository) };
    home.create("root", request, &(), at(1)).expect("declared");
    let docs = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<BTreeSet<_>>();
    let hashes = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>();
    let read_back = |home: &Home<ManifestRoot, StoreLog>| {
        let held = home.get("root").expect("the log reads");
        let mut store = store.lock().expect("store");
        let mut read = store.read().expect("read");
        let id = read.resolve(Resource::<ManifestRoot>::CODE, "root", "home").expect("resolve").expect("stored");
        let loaded = read.load::<Resource<ManifestRoot>>(id).expect("load").expect("row");
        assert_eq!(Some(&loaded.value.with_identity(&loaded.name, loaded.version)), held.as_deref());
    };
    read_back(&home);
    let step = |home: &mut Home<ManifestRoot, StoreLog>, seconds: i64, apply: &dyn Fn(&mut Home<ManifestRoot, StoreLog>, Timestamp)| {
        apply(home, at(seconds));
        read_back(home);
    };
    step(&mut home, 2, &|home, at| {
        let pass = Applied {
            revision: "r1".into(),
            complete: true,
            reached: docs(&["a.yaml", "b.yaml"]),
            baselines: hashes(&[("a.yaml", "ha")]),
            refusals: hashes(&[("b.yaml", "unmanaged object")]),
            removals: BTreeMap::new(),
        };
        home.apply("root", pass, &(), at).expect("applied");
    });
    step(&mut home, 3, &|home, at| {
        home.apply("root", Suspend { document: "a.yaml".into() }, &(), at).expect("suspended");
    });
    step(&mut home, 4, &|home, at| {
        let request = RequestResolution { document: "b.yaml".into(), act: Act::Adopt, token: "t".into(), by: Some("operator".into()) };
        home.apply("root", request, &(), at).expect("requested");
    });
    step(&mut home, 5, &|home, at| {
        home.apply("root", Resolve { document: "b.yaml".into(), token: "t".into(), outcome: Outcome::Started }, &(), at).expect("claimed");
    });
    step(&mut home, 6, &|home, at| {
        let failed = Outcome::Failed { reason: "live spec changed while adopting".into() };
        home.apply("root", Resolve { document: "b.yaml".into(), token: "t".into(), outcome: failed }, &(), at).expect("settled");
    });
    // As a later build writes a request, whose change says who asked (#5696).
    step(&mut home, 6, &|home, at| {
        let request = RequestResolution { document: "b.yaml".into(), act: Act::Sync, token: "u".into(), by: None };
        home.apply("root", request, &(), at).expect("requested");
    });
    step(&mut home, 7, &|home, at| {
        home.apply("root", SourceFailed { error: "fetch failed".into() }, &(), at).expect("failed");
    });
    step(&mut home, 8, &|home, at| {
        home.apply("root", Unsuspend { document: "a.yaml".into() }, &(), at).expect("unsuspended");
    });
    step(&mut home, 9, &|home, at| {
        home.apply("root", Rebind { binding: None }, &(), at).expect("rebound");
    });
    step(&mut home, 10, &|home, at| {
        let pass = Applied {
            revision: "r2".into(),
            complete: true,
            reached: docs(&["a.yaml", "b.yaml"]),
            baselines: hashes(&[("a.yaml", "ha2")]),
            refusals: BTreeMap::new(),
            removals: hashes(&[("b.yaml", "r2")]),
        };
        home.apply("root", pass, &(), at).expect("removed");
    });
    step(&mut home, 11, &|home, at| {
        home.apply("root", Retire {}, &(), at).expect("retired");
    });
}

// Behaviour (#5696): a later home's resolution, whose row has no `by`, leaves its ManifestRoot
// readable here, with who asked absent.
#[tokio::test]
async fn a_followed_root_whose_resolution_names_no_one_reads() {
    let store = Arc::new(StoreHandle::new(open()));
    let home = Home::<ManifestRoot, StoreLog>::with_log("home", StoreLog::new(Arc::clone(&store))).expect("declaration");
    let request = RootRequest { host: "h".into(), path: "/m".into(), source: "s".into(), binding: None };
    home.create("root", request, &(), Timestamp(1)).expect("declared");
    let request = RequestResolution { document: "b.yaml".into(), act: Act::Adopt, token: "t".into(), by: None };
    home.apply("root", request, &(), Timestamp(2)).expect("requested");
    let events = {
        let mut store = store.lock().expect("store");
        store.read().expect("read").changes_since("home", 0, 50).expect("log")
    };
    let changes = store.lock().expect("store").read().expect("read").changes_of(&events).expect("changes");
    // As a later build writes it, the resolution's row has no `by` at all.
    let names_by = |change: &Change| matches!(change, Change::Put { values, .. } if values.contains_key("by"));
    assert!(!events.iter().flat_map(|event| &event.effect.changes).any(names_by), "{events:?}");
    let mut replica = Store::in_memory("other", stored::registry().expect("registry")).expect("open");
    let mut write = replica.write().expect("write");
    for at in 1..=events.last().expect("events").home_seq {
        if let Some(change) = changes.iter().find(|change| change.seq == at) {
            write.record_change(change).expect("change");
        }
        if let Some(event) = events.iter().find(|event| event.home_seq == at) {
            write.apply(event).expect("applied");
        }
    }
    write.commit().expect("commit");
    let mut read = replica.read().expect("read");
    let id = read.resolve(Resource::<ManifestRoot>::CODE, "root", "home").expect("resolve").expect("stored");
    let root = read.load::<Resource<ManifestRoot>>(id).expect("load").expect("row").value;
    let resolution = root.spec().resolutions.values().next().expect("the resolution");
    assert_eq!((resolution.token.as_str(), &resolution.by), ("t", &MayLack(None)));
}
