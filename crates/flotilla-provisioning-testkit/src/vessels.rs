//! Vessels on a real decided store, for the tests of their readers: each launch is requested
//! through the vessel port and stepped as its home's vessel planner would step it.

use std::sync::Arc;

use flotilla_engine_store::StoreLog;
use flotilla_provisioning::engine::{
    reads::{LifecycleReadPort, StoreReads},
    vessel::{EngineVessels, PlacementLifecycles},
    Lifecycles,
};
use flotilla_resources::{
    checkout_records::CheckoutRecords,
    lifecycle_reads::LifecycleReads,
    vessel_records::{VesselLaunchRequest, VesselRecords, VesselStep},
};
use flotilla_schema::Timestamp;
use flotilla_schema_sqlite::{stream::Service, StoreHandle};
use flotilla_state_machines::{
    machines::{
        lifecycle::{Attempted, Lifecycle, MemoryLifecycleWorld},
        vessel::VesselKind,
    },
    Cause, CauseCategory, Home, Outcome,
};

use crate::CheckoutFixture;

/// One home's vessels on a decided store, served through the engine's readings.
pub struct VesselsFixture {
    pub home: String,
    pub store: Arc<StoreHandle>,
    pub lifecycles: Arc<dyn Lifecycles<VesselKind>>,
    pub vessels: Arc<EngineVessels>,
    /// The checkouts on the same store, which an ended convoy's launches wait on.
    pub checkouts: CheckoutFixture,
    /// The engine's readings, serving [`Self::vessels`] and [`Self::checkouts`].
    pub reads: Arc<dyn LifecycleReads>,
}

impl Default for VesselsFixture {
    fn default() -> Self {
        Self::at("home")
    }
}

impl VesselsFixture {
    /// A fixture whose vessels are homed at `home`.
    pub fn at(home: &str) -> Self {
        Self::over(home, Arc::new(StoreHandle::new(crate::memory_store(home))))
    }

    /// A fixture over `store`, whose home is `home`.
    pub fn over(home: &str, store: Arc<StoreHandle>) -> Self {
        let owned = home.to_owned();
        Self::over_homes(home, store, move || vec![owned.clone()])
    }

    /// A fixture over `service`'s store and home, reading every home it holds.
    pub fn over_service(service: &Arc<Service>) -> Self {
        let homes = Arc::clone(service);
        Self::over_homes(service.home(), service.store(), move || homes.homes())
    }

    fn over_homes(home: &str, store: Arc<StoreHandle>, homes: impl Fn() -> Vec<String> + Send + Sync + 'static) -> Self {
        let log = StoreLog::new(Arc::clone(&store));
        let lifecycles: Arc<dyn Lifecycles<VesselKind>> =
            Arc::new(PlacementLifecycles::new(home, Home::with_log(home, log).expect("vessel home")).expect("vessel placements"));
        let vessels = Arc::new(EngineVessels::new(Arc::clone(&lifecycles), Arc::clone(&store), homes));
        let checkouts = CheckoutFixture::over(home, Arc::clone(&store));
        let reads = Arc::new(
            LifecycleReadPort::new(StoreReads::new(Arc::clone(&store)), home.to_owned())
                .with_vessels(Arc::clone(&vessels) as Arc<dyn VesselRecords>)
                .with_checkouts(Arc::clone(&checkouts.checkouts) as Arc<dyn CheckoutRecords>),
        );
        Self { home: home.to_owned(), store, lifecycles, vessels, checkouts, reads }
    }

    /// The launch that serves `work` of `convoy` (homed here) on `host`.
    pub fn request(&self, convoy: &str, work: &str, host: &str) -> String {
        self.request_for(&VesselLaunchRequest {
            convoy: convoy.to_owned(),
            convoy_home: self.home.clone(),
            work: work.to_owned(),
            host: host.to_owned(),
        })
    }

    /// The launch that serves `request`.
    pub fn request_for(&self, request: &VesselLaunchRequest) -> String {
        self.vessels.request(request).expect("vessel requested")
    }

    /// Realises launch `launch` in environment `environment`.
    pub fn ready(&self, launch: &str, environment: &str) {
        self.step(launch, VesselStep::Realised { environment: environment.to_owned() });
    }

    /// Writes `step` on launch `launch`.
    pub fn step(&self, launch: &str, step: VesselStep) {
        self.vessels.step(launch, &step).expect("vessel stepped");
    }

    /// Writes launch `launch`'s last try spent and no give-up, as a restart between the two leaves
    /// it: it reads Exhausted until its home writes the give-up.
    pub fn exhaust_before_give_up(&self, launch: &str, cause: &str) {
        let mut home = Home::<Lifecycle<VesselKind>, _>::with_log(&self.home, StoreLog::new(Arc::clone(&self.store))).expect("vessel home");
        home.restore(self.lifecycles.get(launch).expect("requested launch")).expect("restore");
        home.apply(
            launch,
            Attempted { outcome: Outcome::Failed { cause: Cause::new(CauseCategory::Refused, cause), retryable: false } },
            &MemoryLifecycleWorld::default(),
            Timestamp::from_datetime(&flotilla_resources::clock::now()),
        )
        .expect("durable spent try");
    }

    /// Poisons the store's lock, so every read through it fails.
    pub fn poison(&self) {
        crate::poison_store(Arc::clone(&self.store));
    }
}
