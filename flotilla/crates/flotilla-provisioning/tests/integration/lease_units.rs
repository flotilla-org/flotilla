//! What a host's home decides of the units a lease asks for, inside the lease's create (#5563).

use std::{collections::BTreeMap, sync::Arc};

use flotilla_engine_store::{store::StoreHandle, StoreLog};
use flotilla_provisioning::{
    engine::{
        leasing::LeasingLog,
        vessel::{EngineVessels, PlacementLifecycles},
    },
    stored::{
        decided_registry,
        host::{HostObservation, HostRecord},
    },
};
use flotilla_provisioning_testkit::memory_store;
use flotilla_resources::{
    vessel_records::{VesselLaunchRequest, VesselRecords, VesselStep},
    HostSpec,
};
use flotilla_schema::{engine::EntryLog as _, Kind, NewChange, Timestamp};
use flotilla_schema_sqlite::Store;
use flotilla_schema_sqlite_testkit::later_build::{Cell, LaterBuild};
use flotilla_state_machines::Home;
use hegel::generators as gs;

const HOME: &str = "alpha";
const HOST: &str = "kiwi";
/// Capabilities no code names.
const UNITS: [&str; 2] = ["test:loom", "test:kiln"];

/// The runtime the store's views are kept up on.
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().expect("runtime")
}

/// One home's leases, each decided as the daemon decides it.
struct Leases {
    store: Arc<StoreHandle>,
    vessels: EngineVessels,
}

impl Leases {
    /// The leases `store` holds, as a daemon starting on it rebuilds them.
    fn over(store: Arc<StoreHandle>) -> Self {
        let (log, caps) = LeasingLog::new(StoreLog::new(Arc::clone(&store)));
        let lifecycles = PlacementLifecycles::new(HOME, Home::with_log(HOME, log).expect("home")).expect("placements");
        let vessels = EngineVessels::new(Arc::new(lifecycles), Arc::clone(&store), || vec![HOME.to_owned()]).capped(caps);
        Self { store, vessels }
    }

    /// Writes the host's record, which allows `units`; its first write also observes room on it.
    fn host(&self, units: &BTreeMap<String, u32>) {
        let mut store = self.store.lock().expect("store");
        let mut write = store.write().expect("write");
        let change = write.open_change(&NewChange::new(HOME, Timestamp(1))).expect("change");
        let next = HostRecord::new(&HostSpec { units: units.clone(), ..HostSpec::default() });
        match write.resolve(HostRecord::CODE, HOST, HOME).expect("resolve") {
            Some(id) => {
                let current = write.load::<HostRecord>(id).expect("load").expect("host");
                if current.value != next {
                    write.update(&current, &next, change).expect("update");
                }
            }
            None => {
                write.insert(HOST, &next, change).expect("host");
                let observed = HostObservation { below_free_space_floor: Some(false), ..HostObservation::default() };
                write.insert(HOST, &observed, change).expect("observation");
            }
        }
        write.commit().expect("commit");
    }

    /// The launch `convoy` is given on the host with `units`, if the host does not hold it.
    fn request(&self, convoy: &str, units: &BTreeMap<String, u32>) -> Option<String> {
        self.vessels
            .request(&VesselLaunchRequest {
                convoy: convoy.into(),
                convoy_home: HOME.into(),
                work: "work".into(),
                host: HOST.into(),
                realisation: None,
                cap: None,
                units: units.clone(),
            })
            .expect("a held lease is no error")
    }

    fn end(&self, launch: &str) {
        self.vessels.step(launch, &VesselStep::Failed { cause: "done".into(), retryable: false }).expect("ended");
    }
}

// Behaviour: a lease is placed exactly when, for each unit it asks for, the host's live leases and
// it together hold no more than the host allows now, one where the host does not say. Its end frees
// what it held, whatever else changed meanwhile, and a restart keeps what is held.
//
// Generator: up to 24 steps over four convoys, two capabilities and 0..=3 units, so requests meet
// the limit exactly, exceed it alone, and ask for nothing; the host's allowance changes under live
// leases, to none, to unsaid, and back. A request already served, and an end of nothing, are drawn too.
#[hegel::test]
fn a_lease_is_placed_exactly_when_the_host_has_its_units_free(tc: hegel::TestCase) {
    let runtime = runtime();
    let _entered = runtime.enter();
    let mut leases = Leases::over(Arc::new(StoreHandle::new(memory_store(HOME))));
    let some = |at_least: u32| -> BTreeMap<String, u32> {
        UNITS
            .into_iter()
            .filter(|_| tc.draw(gs::booleans()))
            .map(|unit| (unit.to_owned(), tc.draw(gs::integers::<u32>().min_value(at_least).max_value(3))))
            .collect()
    };
    let mut allowed = some(0);
    leases.host(&allowed);
    let mut live = BTreeMap::<String, (String, BTreeMap<String, u32>)>::new();
    for _ in 0..tc.draw(gs::integers::<u32>().max_value(24)) {
        let convoy = format!("c{}", tc.draw(gs::integers::<u32>().max_value(3)));
        match tc.draw(gs::integers::<u32>().max_value(9)) {
            0..=4 if !live.contains_key(&convoy) => {
                let wanted = some(1);
                let free = wanted.iter().all(|(unit, count)| {
                    let held: u32 = live.values().filter_map(|(_, units)| units.get(unit)).sum();
                    held + count <= allowed.get(unit).copied().unwrap_or(1)
                });
                let launch = leases.request(&convoy, &wanted);
                assert_eq!(launch.is_some(), free, "{convoy} wants {wanted:?} beside {live:?}, allowed {allowed:?}");
                if let Some(launch) = launch {
                    let held = leases.vessels.get(&launch, None).expect("read").expect("launch").units;
                    assert_eq!(held, wanted, "the lease records what it holds");
                    live.insert(convoy, (launch, wanted));
                }
            }
            0..=4 => assert_eq!(leases.request(&convoy, &some(1)), Some(live[&convoy].0.clone()), "served already"),
            5..=7 => {
                if let Some((launch, _)) = live.remove(&convoy) {
                    leases.end(&launch);
                }
            }
            8 => {
                allowed = some(0);
                leases.host(&allowed);
            }
            _ => {
                leases = Leases::over(leases.store);
            }
        }
    }
}

// Behaviour: what an unreadable lease holds cannot be told, so it holds every unit: no lease that
// asks for one is placed beside it, and one that asks for none still is.
#[test]
fn an_unreadable_lease_holds_every_unit() {
    let runtime = runtime();
    let _entered = runtime.enter();
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("engine.sqlite");
    let registry = || decided_registry().expect("registry");
    let open = || Leases::over(Arc::new(StoreHandle::new(Store::open(&path, HOME, registry()).expect("store"))));
    let leases = open();
    leases.host(&BTreeMap::from([(UNITS[0].to_owned(), 9)]));
    leases.request("later", &BTreeMap::new()).expect("placed");
    leases.store.lock().expect("store").log().close().expect("the store closes");
    drop(leases);
    let mut later = LaterBuild::over(&path, registry());
    let [lease] = &later.records("vessel")[..] else { panic!("one lease") };
    later.write("vessel", lease, &[("priority", Cell::Int(-1))]);
    drop(later);
    let leases = open();

    assert_eq!(leases.request("needs", &BTreeMap::from([(UNITS[0].to_owned(), 1)])), None);
    assert!(leases.request("plain", &BTreeMap::new()).is_some());
}
