//! The Vessel kind's home: each launch of a convoy's work, leased on the host it is placed on.
//!
//! Until a capacity model is ruled, a vessel's lease is the host its work was placed on at convoy
//! admission, recorded as granted: the engine judges no capacity, class or priority. A work
//! admitted with no placement is leased on the host of the home that admitted it.
//! [`PlacementLifecycles`] is the Vessel kind's home behind the engine's [`Lifecycles`] port. A
//! request queues the lease at the [`Placements`] ledger and places it on its pinned host at once,
//! which the ledger admits: the host joins with room for whatever units the lease holds, and
//! its convoy is uncapped for the one class every pinned lease takes. The vessel resource is
//! created with the lease as its spec, and Gone frees the lease, as `vessel.qnt` composes them.
//!
//! [`EngineVessels`] is the [`VesselRecords`] port over it: a home's vessel requester requests
//! each launch, and its vessel planner, the single writer of its edges, steps it.
//!
//! | Planner's finding | Step | Edge |
//! |---|---|---|
//! | the vessel runs in its environment, first | [`VesselStep::Realised`] | Realise, under that environment |
//! | its provisioning failed before readiness | [`VesselStep::Failed`] | Attempted; GiveUp once the attempts run out |
//! | its environment disappeared, once realised | [`VesselStep::Lost`] | Vanish: Gone(Lost) |
//! | it broke, once realised | [`VesselStep::Broke`] | Vanish: Gone(Failed) |
//! | its convoy no longer needs it (the requester) | [`VesselStep::Released`] | BeginRelease, on its convoy's end; then Release |
//! | its standing convoy relaunched its crew in place (the requester) | [`VesselStep::Replaced`] | BeginRelease, its convoy's checkouts kept; then Release |
//!
//! An ended launch is never provisioned again; a replacement is the work's next launch.

use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, PoisonError,
    },
};

use chrono::DateTime;
use flotilla_engine_store::{store::StoreHandle, stream::Service};
use flotilla_resources::{
    attentions::Reclaiming,
    checkout_records::CheckoutHolder,
    lifecycle_reads::RecordChange,
    vessel_records::{LeaseRealisation, VesselLaunchRequest, VesselRecord, VesselRecords, VesselStep},
};
use flotilla_schema::{
    read::{EngineRead, RefIn},
    Identity, Kind, Timestamp,
};
use flotilla_state_machines::{
    machines::{
        convoy::{Convoy, ConvoyId, ConvoySpec, Priority, VesselClass},
        lifecycle::{BeginRelease, Lifecycle, LifecycleEdge, Realise, Release, Vanish, VanishCause},
        vessel::{live_leases, Vessel, VesselKind, VesselSpec},
    },
    placement::{Dimension, Host, LedgerError, PlacementError, Placements, Units, VesselId},
    Cause, CauseCategory, Home, Log, Outcome, Ref, Resource, WriteError,
};

use super::{
    checkouts::holder_of,
    environment_actuator::live,
    evidence,
    leasing::{self, realisation, Caps, Leasing},
    reads::{indexed, keyed, newest_of, scan, view, ReadError, Reading, Scan, StoreReads, View},
    record_feed::{RecordFeed, EACH_CREW},
    viewed_read, EngineError, Gather, Lifecycles, LiveKind, ReleaseEvidence, Step,
};
use crate::stored::checkout::{CheckoutKind, CheckoutRequest};

/// The one class every pinned lease takes: the engine judges no class until a capacity model is
/// available.
pub const PINNED_CLASS: &str = "pinned";

/// The Vessel kind's home as the engine's [`Lifecycles`]: each request is placed on its pinned
/// host at once (see the module docs), and each step is a leased vessel's edge.
pub struct PlacementLifecycles<L: Log<Vessel>> {
    name: String,
    placements: Mutex<Placements<L>>,
}

impl<L: super::LiveLog<VesselKind>> PlacementLifecycles<L> {
    /// The placements of `home`, named `name`, with the leases of its live vessels put back on
    /// their pinned hosts. Each host holds exactly the shapes leased on it, so every live lease
    /// fits again: the engine judges no capacity, whatever shape a lease was granted with. So the
    /// lease of a vessel this build cannot decode is left out, and holds nothing else up.
    pub fn new(name: impl Into<String>, home: Home<Vessel, L>) -> Result<Self, String> {
        let mut hosts: BTreeMap<Host, Units> = BTreeMap::new();
        let vessels = home.log().live().map_err(|error| format!("vessel placements: {error}"))?;
        for (_, lease) in live_leases(vessels.iter().map(Arc::as_ref)) {
            let capacity = hosts.entry(lease.host).or_default();
            for (dimension, units) in lease.request.shape {
                let held = capacity.entry(dimension).or_default();
                *held = held.saturating_add(units);
            }
        }
        let (placements, unplaced) = Placements::holding(home, hosts, &vessels).map_err(|error| format!("vessel placements: {error:?}"))?;
        if let Some((id, error)) = unplaced.first() {
            return Err(format!("vessel `{}` could not be restored to its pinned host: {error:?}", id.0));
        }
        Ok(Self { name: name.into(), placements: Mutex::new(placements) })
    }
}

impl<L: Log<Vessel>> PlacementLifecycles<L> {
    /// The placements, for a read of the ledger or the home.
    pub fn with_placements<T>(&self, read: impl FnOnce(&mut Placements<L>) -> T) -> T {
        read(&mut self.placements.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl From<PlacementError> for EngineError {
    fn from(error: PlacementError) -> Self {
        match error {
            PlacementError::Write(WriteError::Log(error)) if leasing::refused(&error).is_some() => EngineError::Held(error.to_string()),
            PlacementError::Write(error) => error.into(),
            PlacementError::Ledger(LedgerError::UnknownVessel(_)) => EngineError::Unknown,
            PlacementError::Ledger(error) => EngineError::Failed(format!("placement: {error:?}")),
        }
    }
}

impl<L> Lifecycles<VesselKind> for PlacementLifecycles<L>
where
    L: super::LiveLog<VesselKind> + Send,
{
    fn home(&self) -> &str {
        &self.name
    }

    fn get(&self, name: &str) -> Result<Option<Resource<Lifecycle<VesselKind>>>, EngineError> {
        let held = self.with_placements(|placements| placements.get(&VesselId::new(name)))?;
        Ok(held.map(|vessel| Resource::clone(&vessel)))
    }

    fn live(&self) -> Result<Vec<Resource<Lifecycle<VesselKind>>>, EngineError> {
        let vessels = self.with_placements(|placements| placements.home().log().live())?;
        Ok(vessels.iter().map(|resource| Resource::clone(resource)).collect())
    }

    fn request(&self, name: &str, spec: VesselSpec, at: Timestamp) -> Result<Resource<Lifecycle<VesselKind>>, EngineError> {
        let id = VesselId::new(name);
        let lease = spec.lease();
        self.with_placements(|placements| {
            // The ledger admits the pinned lease, whatever units it holds: its host's home decides
            // those as it takes the create.
            match placements.add_host(lease.host.clone(), Units::new()) {
                Ok(()) | Err(PlacementError::Ledger(LedgerError::DuplicateHost(_))) => {}
                Err(error) => return Err(error.into()),
            }
            placements.make_room(&lease.host, &lease.request.shape)?;
            // One left waiting under this name, by a hold or a failed write, asked for what the work
            // needed then: this request takes its place.
            placements.withdraw(&id);
            placements.request(id.clone(), lease.request)?;
            Ok(placements.place_as(&id, lease.host, spec.realisation, at)?)
        })
    }

    fn newest_launch(&self, of: &str) -> Result<Option<Resource<Lifecycle<VesselKind>>>, EngineError> {
        let newest = self.with_placements(|placements| placements.home().newest_launch(of, None))?;
        Ok(newest.map(|vessel| Resource::clone(&vessel)))
    }

    fn replace_launch(&self, _: &str, _: &str, _: VesselSpec, _: Timestamp) -> Result<String, EngineError> {
        Err(EngineError::Failed("a placement has no terminal launches".into()))
    }

    fn finish_launch_request(&self, _: &str, _: Timestamp) -> Result<(), EngineError> {
        Ok(())
    }

    fn step(&self, name: &str, step: &Step, at: Timestamp) -> Result<Resource<Lifecycle<VesselKind>>, EngineError> {
        let world = evidence(name, step);
        self.with_placements(|placements| {
            let id = VesselId::new(name);
            let current = placements.get(&id)?.ok_or(EngineError::Unknown)?;
            let mut apply = |edge: LifecycleEdge| placements.apply(&id, edge, &world, at).map_err(EngineError::from);
            match step {
                Step::Attempted(outcome) | Step::Kept(outcome) => super::apply_attempt::<VesselKind, _>(
                    Resource::clone(&current),
                    outcome,
                    matches!(step, Step::Attempted(_)),
                    |_, edge| apply(edge),
                ),
                Step::FailedEarly { cause, retryable } => match super::failed_early(current.state(), cause, *retryable) {
                    Some(edge) => apply(edge.into()),
                    None => Ok(Resource::clone(&current)),
                },
                Step::Realised { identity } => apply(Realise { identity: identity.clone(), observed: Ref::new(name) }.into()),
                Step::BeginRelease(_) => apply(BeginRelease { holders: Ref::new(name), blockers: Ref::new(name) }.into()),
                Step::Released => apply(Release { teardown: Ref::new(name) }.into()),
                Step::Vanished { cause } => apply(Vanish { cause: cause.clone(), observed: Ref::new(name) }.into()),
            }
        })
    }
}

/// The [`VesselRecords`] port over one decided store: this home's launches through its Vessel
/// home, the single writer of their edges, and every home's through keyed, indexed and scanned
/// reads.
pub struct EngineVessels {
    lifecycles: Arc<dyn Lifecycles<VesselKind>>,
    /// Where a lease's cap is armed for its create; without it no lease is capped.
    caps: Option<Caps>,
    /// The store a lease's realisation is stored through, where the lease stores none.
    store: Arc<StoreHandle>,
    reads: StoreReads,
    homes: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
    feed: RecordFeed,
    /// Launches read into records by listing, index and scan reads, the cost of those reads.
    launches_read: AtomicU64,
}

impl EngineVessels {
    /// The port over `store`, whose homes `homes` names.
    pub fn new(
        lifecycles: Arc<dyn Lifecycles<VesselKind>>,
        store: Arc<StoreHandle>,
        homes: impl Fn() -> Vec<String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            lifecycles,
            caps: None,
            store: Arc::clone(&store),
            reads: StoreReads::new(store),
            homes: Arc::new(homes),
            feed: RecordFeed::new([<Resource<Vessel> as Kind>::CODE], EACH_CREW),
            launches_read: AtomicU64::new(0),
        }
    }

    /// Each request's cap decided in its lease's create, armed through `caps`.
    pub fn capped(mut self, caps: Caps) -> Self {
        self.caps = Some(caps);
        self
    }

    /// How many launches listing, index and scan reads have read, for read-cost tests.
    pub fn launches_read(&self) -> u64 {
        self.launches_read.load(Ordering::Relaxed)
    }

    /// The port over `service`'s store and homes.
    pub fn over(lifecycles: Arc<dyn Lifecycles<VesselKind>>, service: Arc<Service>) -> Self {
        let store = service.store();
        Self::new(lifecycles, store, move || service.homes())
    }

    /// Follows the vessels' records in `service`'s log, at every home, telling
    /// [`VesselRecords::changes`] of each. It runs at the store's commits.
    pub fn follow(&self, service: Arc<Service>) -> Result<tokio::task::JoinHandle<()>, String> {
        self.feed.follow(service)
    }

    fn now() -> Timestamp {
        Timestamp::from_datetime(&flotilla_resources::clock::now())
    }

    fn records(
        &self,
        what: &str,
        views: impl FnOnce(&Reading) -> Result<Vec<View<VesselKind>>, ReadError>,
    ) -> Result<Vec<VesselRecord>, String> {
        let records: Vec<VesselRecord> = self
            .reads
            .read(|read| Ok(views(read)?.into_iter().map(record).collect()))
            .map_err(|error| format!("engine vessels {what}: {error}"))?;
        self.launches_read.fetch_add(records.len() as u64, Ordering::Relaxed);
        Ok(records)
    }
}

impl VesselRecords for EngineVessels {
    fn codes(&self) -> Vec<flotilla_schema::KindCode> {
        self.feed.codes()
    }

    fn cursor(&self) -> Option<Box<dyn flotilla_resources::lifecycle_reads::ChangeCursor<RecordChange>>> {
        self.feed.cursor(&self.reads)
    }

    fn home(&self) -> &str {
        self.lifecycles.home()
    }

    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        self.feed.changes()
    }

    fn get(&self, name: &str, home: Option<&str>) -> Result<Option<VesselRecord>, String> {
        let home = home.unwrap_or(self.home()).to_owned();
        self.reads
            .read(|read| Ok(keyed::<VesselKind>(read, name, &home)?.map(record)))
            .map_err(|error| format!("engine Vessel/{name}: {error}"))
    }

    /// Read by name at this home, then at each other home: launch names are unique across homes.
    fn find(&self, name: &str) -> Result<Option<VesselRecord>, String> {
        let here = self.home().to_owned();
        let homes = (self.homes)();
        self.reads
            .read(|read| {
                for home in std::iter::once(&here).chain(homes.iter().filter(|home| **home != here)) {
                    if let Some(view) = keyed::<VesselKind>(read, name, home)? {
                        return Ok(Some(record(view)));
                    }
                }
                Ok(None)
            })
            .map_err(|error| format!("engine Vessel/{name}: {error}"))
    }

    fn convoy_of(&self, name: &str) -> Result<Option<String>, String> {
        let here = self.home();
        self.reads
            .read(|read| {
                let mut found = None;
                for held in read.in_place().named::<VesselSpec>(name)? {
                    let held = held?;
                    if found.is_none() || held.home() == here {
                        found = Some(held.get(VesselSpec::CONVOY)?.name.to_owned());
                    }
                }
                Ok(found)
            })
            .map_err(|error| format!("engine Vessel/{name}: {error}"))
    }

    /// Read by the `by_launch` index, once for each home's launch `convoy`, a work's launches
    /// together. Where no home holds a launch of that name (it is gone, or only named by its vessels'
    /// references), its vessels are found by a scan, so the launches it leaves behind are still read.
    fn of_convoy(&self, convoy: &str) -> Result<Vec<VesselRecord>, String> {
        let launches = self
            .reads
            .read(|read| {
                let mut launches = None;
                for held in read.views().in_place().named::<ConvoySpec>(convoy)? {
                    let of = ConvoyId::new(convoy, held?.home());
                    let vessels = indexed::<VesselKind, _>(read, &VesselSpec::of_convoy(&of))?;
                    launches.get_or_insert_with(Vec::new).extend(vessels.into_iter().map(record));
                }
                Ok(launches)
            })
            .map_err(|error| format!("engine vessels of convoy {convoy}: {error}"))?;
        match launches {
            Some(launches) => {
                self.launches_read.fetch_add(launches.len() as u64, Ordering::Relaxed);
                Ok(launches)
            }
            None => self.every_of(&HashSet::from([convoy.to_owned()])),
        }
    }

    fn launches(&self, convoy: &str, convoy_home: &str, launch_of: &str, home: Option<&str>) -> Result<Vec<VesselRecord>, String> {
        let home = home.unwrap_or(self.home()).to_owned();
        let of = ConvoyId::new(convoy, convoy_home);
        let query = VesselSpec::by_launch(&of, launch_of);
        let mut records = self.records(&format!("{launch_of} of convoy {convoy}@{convoy_home}"), |read| {
            read.query_at::<_, Resource<Vessel>>(&query, &home)?.into_iter().map(|found| view(read, found)).collect()
        })?;
        records.sort_by_key(VesselRecord::launch_number);
        Ok(records)
    }

    fn newest_of_each(&self, convoy: &str, launches: &[(String, String)]) -> Result<Vec<VesselRecord>, String> {
        let homes = (self.homes)();
        self.reads
            .read(|read| {
                let mut records = Vec::new();
                for (convoy_home, launch_of) in launches {
                    let of = ConvoyId::new(convoy, convoy_home);
                    let query = VesselSpec::by_launch(&of, launch_of.as_str());
                    for home in &homes {
                        records.extend(newest_of(read, &query, home)?.map(record));
                    }
                }
                Ok(records)
            })
            .map_err(|error| format!("engine Vessels of convoy {convoy} at each home: {error}"))
    }

    fn newest(&self, convoy: &str, convoy_home: &str, launch_of: &str, home: Option<&str>) -> Result<Option<VesselRecord>, String> {
        let home = home.unwrap_or(self.home());
        let of = ConvoyId::new(convoy, convoy_home);
        let query = VesselSpec::by_launch(&of, launch_of);
        self.reads
            .read(|read| Ok(newest_of(read, &query, home)?.map(record)))
            .map_err(|error| format!("engine Vessel {launch_of} of convoy {convoy}@{convoy_home}: {error}"))
    }

    fn at(&self, home: &str) -> Result<Vec<VesselRecord>, String> {
        self.records(&format!("at {home}"), |read| scan(read, home, Scan::Whole, Ok))
    }

    /// Read by the `live_by_host_realisation` index.
    fn live_on(&self, host: &str, home: &str) -> Result<Vec<VesselRecord>, String> {
        self.records(&format!("live on {host} at {home}"), |read| {
            let mut found = Vec::new();
            read.views().walk_readable::<_, Resource<Vessel>>(&VesselSpec::live_on(&Host::new(host), None), false, |vessel| {
                if *vessel.home == *home {
                    found.push(vessel);
                }
                true
            })?;
            found.into_iter().map(|vessel| view(read, vessel)).collect()
        })
    }

    /// Read by the `live` index.
    fn live(&self) -> Result<Vec<VesselRecord>, String> {
        self.records("live at every home", |read| {
            let mut found = Vec::new();
            read.views().walk_readable::<_, Resource<Vessel>>(&<VesselKind as LiveKind>::live(), false, |vessel| {
                found.push(vessel);
                true
            })?;
            found.into_iter().map(|vessel| view(read, vessel)).collect()
        })
    }

    fn every(&self) -> Result<Vec<VesselRecord>, String> {
        let homes = (self.homes)();
        self.records("at every home", |read| {
            let mut views = Vec::new();
            for home in &homes {
                views.extend(scan(read, home, Scan::Listing, Ok)?);
            }
            Ok(views)
        })
    }

    fn readable_at(&self, home: &str) -> Result<Vec<VesselRecord>, String> {
        self.records(&format!("readable at {home}"), |read| scan(read, home, Scan::Listing, Ok))
    }

    fn every_of(&self, convoys: &HashSet<String>) -> Result<Vec<VesselRecord>, String> {
        let homes = (self.homes)();
        self.records("of some convoys", |read| {
            let mut views = Vec::new();
            for home in &homes {
                let mut theirs = Vec::new();
                for vessel in serving(&read.in_place(), convoys, home)? {
                    // One this build cannot read is left out, as a listing leaves it.
                    if read.views().unreadable(vessel.kind, &vessel.name, home).is_none() {
                        theirs.extend(read.get::<Resource<Vessel>>(&vessel.name, home)?);
                    }
                }
                theirs.sort_by_key(|found| found.arrival);
                for found in theirs {
                    views.push(view(read, found)?);
                }
            }
            Ok(views)
        })
    }

    fn request(&self, request: &VesselLaunchRequest) -> Result<Option<String>, String> {
        let launch_of = request.launch_of();
        let held = self.newest(&request.convoy, &request.convoy_home, &launch_of, None)?;
        if let Some(held) = held.filter(|held| !held.reading.ended()) {
            return Ok(Some(held.name));
        }
        let spec = VesselSpec {
            launch_of: launch_of.as_str().into(),
            launch: 0,
            convoy: ConvoyId::new(request.convoy.clone(), request.convoy_home.clone()),
            class: VesselClass::new(PINNED_CLASS),
            units: request.units.iter().map(|(unit, count)| (Dimension::new(unit), *count)).collect(),
            priority: Priority(0),
            host: Host::new(request.host.clone()),
            realisation: request.realisation.map(realisation),
        };
        let _armed = self.caps.as_ref().map(|caps| caps.arm(launch_of.clone(), Leasing { cap: request.cap }));
        match self.lifecycles.request(&launch_of, spec, Self::now()) {
            Ok(launch) => Ok(Some(launch.name().to_owned())),
            Err(EngineError::Held(reason)) => {
                tracing::info!(%launch_of, %reason, "the host holds the lease");
                Ok(None)
            }
            Err(error) => Err(format!("request vessel {launch_of}: {error}")),
        }
    }

    fn realise(&self, name: &str, realisation: LeaseRealisation) -> Result<(), String> {
        let at = Timestamp::from_datetime(&flotilla_resources::clock::now());
        super::leasing::realise(&self.store, self.home(), name, super::leasing::realisation(realisation), at)
            .map_err(|error| format!("vessel {name}'s realisation: {error}"))
    }

    fn step(&self, name: &str, step: &VesselStep) -> Result<VesselRecord, String> {
        let step = match step {
            VesselStep::Realised { environment } => Step::Realised { identity: environment.clone() },
            VesselStep::Failed { cause, retryable } => {
                Step::Attempted(Outcome::Failed { cause: Cause::new(CauseCategory::External, cause), retryable: *retryable })
            }
            VesselStep::Lost { reason } => Step::Vanished { cause: VanishCause::Lost { reason: Some(reason.clone()) } },
            VesselStep::Broke { reason } => Step::Vanished { cause: VanishCause::Failed { reason: reason.clone() } },
            VesselStep::Released => {
                if !self.begin_release(name, true)? {
                    return self.get(name, None)?.ok_or_else(|| format!("vessel {name} is not held here"));
                }
                Step::Released
            }
            VesselStep::Replaced => {
                self.begin_release(name, false)?;
                Step::Released
            }
        };
        self.lifecycles.step(name, &step, Self::now()).map_err(|error| format!("vessel {name}: {error}"))?;
        self.get(name, None)?.ok_or_else(|| format!("vessel {name} is missing after its step"))
    }
}

impl EngineVessels {
    /// Decides `name`'s release, on its convoy's end as its requester judged it: the convoy, read
    /// where this store holds it, is the evidence, and, when `checkouts` (its convoy ended), the
    /// checkouts held for the convoy must be gone first; a launch its standing convoy replaced in
    /// place leaves them to its next launch (#4957). A vessel already releasing is left so. False
    /// while it waits for those checkouts.
    fn begin_release(&self, name: &str, wait_for_checkouts: bool) -> Result<bool, String> {
        let held =
            self.lifecycles.get(name).map_err(|error| error.to_string())?.ok_or_else(|| format!("vessel {name} is not held here"))?;
        if held.state().releasing() || !held.state().live() {
            return Ok(true);
        }
        let convoy = &held.spec().convoy;
        let holder = holder_of(&CheckoutHolder::Convoy(convoy.name.to_string()));
        let home = self.lifecycles.home().to_owned();
        let (read, blockers) = self
            .reads
            .read(|read| {
                let convoy = Identity { kind: Resource::<Convoy>::CODE, name: convoy.name.to_string(), home: convoy.home.to_string() };
                let convoy = viewed_read(read, &convoy, &home);
                let mut blockers = Vec::new();
                if wait_for_checkouts {
                    let checkouts = live::<CheckoutKind>(&read.in_place(), CheckoutRequest::by_holder(&holder))?;
                    blockers.extend(checkouts.iter().map(|checkout| viewed_read(read, checkout, &home)));
                }
                Ok((convoy, blockers))
            })
            .map_err(|error| format!("vessel {name}: {error}"))?;
        let blocked = !blockers.is_empty();
        let evidence = ReleaseEvidence {
            holders: Gather { reads: vec![read], value: true },
            blockers: Gather { value: blockers.len(), reads: blockers },
        };
        match self.lifecycles.step(name, &Step::BeginRelease(evidence), Self::now()) {
            Ok(_) => Ok(true),
            Err(EngineError::Refused(_)) if blocked => Ok(false),
            Err(error) => Err(format!("vessel {name}: {error}")),
        }
    }
}

/// The vessels at `home` that serve one of `convoys`; one whose convoy does not read is left out, as a
/// listing leaves it. Those of a convoy held at any home are read by its index; those of one no home
/// holds, whose home is not known, by a scan.
pub(super) fn serving(read: &impl EngineRead, convoys: &HashSet<String>, home: &str) -> Result<Vec<Identity>, flotilla_schema::ReadError> {
    let mut vessels = Vec::new();
    let mut unheld = HashSet::new();
    for convoy in convoys {
        let mut held = false;
        for copy in read.named::<ConvoySpec>(convoy)? {
            held = true;
            for vessel in read.walk(VesselSpec::of_convoy(RefIn::new(convoy, copy?.home())))? {
                let vessel = vessel?;
                if vessel.home() == home {
                    vessels.push(vessel.identity());
                }
            }
        }
        if !held {
            unheld.insert(convoy.as_str());
        }
    }
    if unheld.is_empty() {
        return Ok(vessels);
    }
    for vessel in read.every_at::<VesselSpec>(home)? {
        let vessel = vessel?;
        match vessel.get(VesselSpec::CONVOY) {
            Ok(convoy) if unheld.contains(convoy.name) => vessels.push(vessel.identity()),
            Ok(_) | Err(flotilla_schema::ReadError::Unreadable { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(vessels)
}

/// What vessel launch `vessel` at `home` serves: its convoy, and its work, as what a person is
/// told of when the release of something held for it keeps failing. None when this store does not
/// hold it, or cannot read it.
pub(crate) fn reclaiming(read: &impl EngineRead, vessel: &str, home: &str) -> Option<(String, Reclaiming)> {
    let vessel = read.get::<VesselSpec>(vessel, home).ok()??;
    let convoy = vessel.get(VesselSpec::CONVOY).ok()?.name;
    let of = format!("{}-", flotilla_resources::convoy::launch_of(convoy));
    let work = vessel.get(VesselSpec::LAUNCH_OF).ok()?.strip_prefix(&of)?;
    Some((convoy.to_owned(), Reclaiming::Vessel { vessel: work.to_owned() }))
}

/// `view` as a reader sees it.
fn record(view: View<VesselKind>) -> VesselRecord {
    let time = |at: Timestamp| at.to_datetime().unwrap_or(DateTime::UNIX_EPOCH);
    let requested_at = view.created;
    let request = view.request;
    VesselRecord {
        convoy: request.convoy.name.into(),
        convoy_home: request.convoy.home.into(),
        launch_of: request.launch_of.into(),
        host: request.host.0.into(),
        requested_at,
        since: time(view.since),
        reading: view.judgement.reading(),
        realisation: request.realisation.map(super::leasing::leased),
        units: request.units.into_iter().map(|(unit, count)| (unit.0.into(), count)).collect(),
        name: view.name,
        home: view.home,
    }
}
