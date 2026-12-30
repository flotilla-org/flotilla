//! Crew kinds load benchmark (#3629 layer 6): ignored by default, and run over a few convoys by
//! `crew_load_runs_small` wherever tests run.
//!
//! ```text
//! cargo test -p flotilla-provisioning --release --locked --test provisioning_bench crew_bench:: -- --ignored --nocapture
//! ```
//!
//! `CREW_BENCH_CONVOYS` sets the load (default 10,000), so a run can be staged upward under a
//! memory limit. The run ends by reporting the process's peak resident memory.
//!
//! Two stores in files of their own, each commit flushed: the local home and a remote one, both
//! opened with the kinds a daemon opens its store with.
//! 10,000 convoys' worth of crew kinds, nine in ten homed remotely and replicated into the local
//! store through its change stream, one in ten local. Each convoy has one vessel, leased through
//! the placement composition on one of 100 hosts and realised, and two terminal sessions in it (an
//! agent and a tool), realised.
//!
//! Per-event cost on the local home, one transaction each: a vessel's placement (the lease's
//! grant and the vessel's create), its realise, and a session's create and realise. The placement
//! ledger's rebuild from the stored live vessels, as a restart does it, is timed too. The engine's
//! write paths (layer 7) are timed: a session's launches through the terminal port, and through
//! the vessel port a pinned vessel's lease granted, realised and lost (Q6).
//!
//! Per-query reads: the read ports', and the store's typed index pages.

// The real clock: a bench reports what the work costs in wall time, which virtual time cannot.
use std::{collections::BTreeMap, env, fs, sync::Arc, time::Instant};

use flotilla_engine_store::store::{Store, StoreHandle};
use flotilla_engine_store::{views::Views, StoreLog};
use flotilla_provisioning::{
    engine::{
        terminals::EngineTerminals,
        vessel::{EngineVessels, PlacementLifecycles},
        LifecycleHome, Lifecycles, Step,
    },
    stored::{
        self,
        terminal_session::{Launch, TerminalSession, TerminalSessionKind, TerminalSessionRequest},
        Holder,
    },
};
use flotilla_resources::{
    terminal_records::{TerminalLaunchRequest, TerminalLaunchSource, TerminalRecords, TerminalRenewal, PROCESS_EXITED},
    vessel_records::{VesselLaunchRequest, VesselRecords, VesselStep},
};
use flotilla_schema::{Ref as StoredRef, Timestamp};
use flotilla_state_machines::{
    machines::{
        convoy::{ConvoyId, Priority, VesselClass},
        lifecycle::{MemoryLifecycleWorld, Observed, Realise, VanishCause},
        vessel::VesselKind,
    },
    placement::{Dimension, Host, Placements, Request, VesselId},
    Home, Ref,
};

const LOCAL_ONE_IN: usize = 10;
const HOSTS: u32 = 100;

fn convoys() -> usize {
    env::var("CREW_BENCH_CONVOYS").ok().map_or(10_000, |n| n.parse().expect("CREW_BENCH_CONVOYS is a count"))
}

fn cores() -> Dimension {
    Dimension::new("cores")
}

fn memory() -> Dimension {
    Dimension::new("memory")
}

fn hosts() -> Vec<(Host, BTreeMap<Dimension, u32>)> {
    (0..HOSTS).map(|host| (Host::new(format!("host-{host}")), BTreeMap::from([(cores(), 4_096), (memory(), 65_536)]))).collect()
}

fn convoy(n: usize, home: &str) -> ConvoyId {
    ConvoyId::new(format!("convoy-{n}"), home)
}

/// Convoy `n`'s session `which`, held for its vessel's launch `vessel`.
fn session(n: usize, which: &str, home: &str, vessel: &str) -> TerminalSessionRequest {
    TerminalSessionRequest {
        launch_of: format!("session-{n}-{which}").into(),
        launch: 0,
        environment: StoredRef::new(format!("env-{n}"), home),
        holder: Some(Holder::vessel(vessel)),
        role: which.into(),
        pool: "cleat".into(),
        cwd: "/workspace".into(),
        env: BTreeMap::from([("FLOTILLA_ROLE".into(), which.into())]),
        source: Launch::Tool { command: format!("{which} --serve").into() },
        agent_session: None,
    }
}

fn realised(name: &str) -> MemoryLifecycleWorld {
    let mut world = MemoryLifecycleWorld::default();
    world.realisations.put(&Ref::new(name), Observed { identity: name.into() });
    world
}

/// One home's crew writers over its store.
struct Crew {
    placements: Placements<StoreLog>,
    sessions: Home<TerminalSession, StoreLog>,
}

impl Crew {
    fn new(home: &str, store: &Arc<StoreHandle>) -> Self {
        let log = || StoreLog::new(store.clone());
        let (placements, unplaced) = Placements::new(Home::with_log(home, log()).expect("declaration"), hosts()).expect("hosts");
        assert!(unplaced.is_empty());
        Crew { placements, sessions: Home::with_log(home, log()).expect("declaration") }
    }

    /// Convoy `n`'s vessel placed and realised, and its two sessions realised. Returns the
    /// vessel's launch name.
    fn seed(&mut self, n: usize, home: &str, at: i64) -> String {
        let id = VesselId::new(format!("vessel-{n}"));
        let request = Request {
            convoy: convoy(n, home),
            class: VesselClass::new("crew"),
            shape: BTreeMap::from([(cores(), 4), (memory(), 8)]),
            priority: Priority(1),
        };
        self.placements.request(id.clone(), request).expect("request");
        let vessel = self.placements.place(&id, Host::new(format!("host-{}", (n as u32) % HOSTS)), Timestamp(at)).expect("placed");
        let id = VesselId::new(vessel.name());
        self.placements
            .apply(
                &id,
                Realise { identity: id.0.to_string(), observed: Ref::new(id.0.as_str()) }.into(),
                &realised(&id.0),
                Timestamp(at + 1),
            )
            .expect("realised");
        for which in ["agent", "tool"] {
            let name = format!("session-{n}-{which}");
            let created = self.sessions.create(&name, session(n, which, home, &id.0), &MemoryLifecycleWorld::default(), Timestamp(at));
            let name = created.expect("created").resource.name().to_owned();
            self.sessions
                .apply(&name, Realise { identity: name.clone(), observed: Ref::new(name.as_str()) }, &realised(&name), Timestamp(at + 1))
                .expect("realised");
        }
        id.0.into()
    }
}

/// Convoy `n`'s crew session, as its vessel requests it.
/// Convoy `n`'s crew session, held for its vessel's launch `vessel`.
fn crew_session(n: usize, vessel: &str) -> TerminalLaunchRequest {
    TerminalLaunchRequest {
        session: format!("terminal-vessel-{n}-coder"),
        environment: format!("env-{n}"),
        vessel: Some(vessel.to_owned()),
        role: "coder".into(),
        pool: "cleat".into(),
        cwd: "/workspace".into(),
        env: BTreeMap::new(),
        source: TerminalLaunchSource::Tool { command: "claude".into() },
    }
}

/// Local convoy `n`'s pinned vessel launch, on one of the hosts.
fn pinned(n: usize) -> VesselLaunchRequest {
    VesselLaunchRequest {
        convoy: format!("convoy-{n}"),
        convoy_home: "local".into(),
        work: "implement".into(),
        host: format!("host-{}", (n as u32) % HOSTS),
        realisation: None,
        cap: None,
        units: Default::default(),
    }
}

fn per_event(what: &str, count: usize, started: Instant, writes: &str) {
    eprintln!("{what:>40}: {:>8.1} µs/event ({writes})", started.elapsed().as_secs_f64() * 1e6 / count as f64);
}

fn peak_resident_kib() -> Option<u64> {
    fs::read_to_string("/proc/self/status").ok().and_then(|status| {
        status.lines().find_map(|line| line.strip_prefix("VmHWM:").and_then(|kib| kib.trim().trim_end_matches("kB").trim().parse().ok()))
    })
}

// Behaviour (#3629 layer 6): the 10,000-convoy load of crew kinds, mostly replicas: per-event
// cost of placements, lifecycle and attempt writes through the decided store, the ledger's
// rebuild, and keyed or indexed reads that scan no table.
#[tokio::test]
#[ignore = "benchmark; run with --release --ignored --nocapture"]
async fn crew_load() {
    load(convoys());
}

// Behaviour: the benchmark's every step runs, at a load small enough for each test run, so a change
// that breaks it fails here and not in the night's run.
#[tokio::test]
async fn crew_load_runs_small() {
    load(2 * LOCAL_ONE_IN);
}

/// Runs the whole benchmark over `convoys` convoys.
fn load(convoys: usize) {
    let dir = tempfile::tempdir().expect("directory");
    let open = |home: &str| {
        let store =
            Store::open(&dir.path().join(format!("{home}.sqlite")), home, stored::decided_registry().expect("kinds")).expect("store");
        Arc::new(StoreHandle::new(store))
    };
    let (remote, local) = (open("remote"), open("local"));

    let started = Instant::now();
    // Held open, as a daemon holds them: a log over a store whose views nobody holds loads them at each read.
    let _remote_views = Views::of(&remote).expect("views");
    let mut remote_crew = Crew::new("remote", &remote);
    // Each convoy's vessel launch, by convoy.
    let mut vessels = BTreeMap::new();
    for n in (0..convoys).filter(|n| n % LOCAL_ONE_IN != 0) {
        vessels.insert(n, remote_crew.seed(n, "remote", 1));
    }
    let mut after = 0;
    let mut replicated = 0;
    loop {
        let (events, changes) = {
            let mut remote = remote.lock().expect("remote");
            let mut read = remote.read().expect("read");
            let events = read.changes_since("remote", after, 1_000).expect("changes");
            let changes = read.changes_of(&events).expect("their changes");
            (events, changes)
        };
        let Some(last) = events.last() else { break };
        after = last.home_seq;
        let mut store = local.lock().expect("local");
        let mut write = store.write().expect("write");
        // A receiver takes a home's entries in order, each after its change (#4024).
        let mut changes: BTreeMap<u64, _> = changes.iter().map(|change| (change.seq, change)).collect();
        for event in &events {
            if let Some(change) = changes.remove(&event.change) {
                write.record_change(change).expect("recorded");
            }
            write.apply(event).expect("replicated");
        }
        write.commit().expect("commit");
        replicated += events.len();
    }
    let locals: Vec<usize> = (0..convoys).filter(|n| n % LOCAL_ONE_IN == 0).collect();
    let _local_views = Views::of(&local).expect("views");
    let mut crew = Crew::new("local", &local);
    let seeding = Instant::now();
    for n in &locals {
        vessels.insert(*n, crew.seed(*n, "local", 1));
    }
    eprintln!(
        "{:>40}: {convoys} convoys ({} local, {} replicated through {replicated} events) in {:.1?}",
        "seeded",
        locals.len(),
        convoys - locals.len(),
        started.elapsed()
    );
    per_event("convoy seeded locally", locals.len(), seeding, "place, realise, two sessions created and realised: 6 transactions");

    // A fresh vessel per local convoy: the lease's grant and the vessel's create, then its realise.
    let ids: Vec<VesselId> = locals.iter().map(|n| VesselId::new(format!("vessel-{n}-b"))).collect();
    for (n, id) in locals.iter().zip(&ids) {
        let request = Request {
            convoy: convoy(*n, "local"),
            class: VesselClass::new("crew"),
            shape: BTreeMap::from([(cores(), 4)]),
            priority: Priority(1),
        };
        crew.placements.request(id.clone(), request).expect("request");
    }
    let started = Instant::now();
    let ids: Vec<VesselId> = locals
        .iter()
        .zip(&ids)
        .map(|(n, id)| {
            let placed = crew.placements.place(id, Host::new(format!("host-{}", (*n as u32 + 1) % HOSTS)), Timestamp(10)).expect("placed");
            VesselId::new(placed.name())
        })
        .collect();
    per_event("placement, one transaction", ids.len(), started, "the lease checked at the ledger; the vessel's row and log entry");
    let started = Instant::now();
    for id in &ids {
        crew.placements
            .apply(id, Realise { identity: id.0.to_string(), observed: Ref::new(id.0.as_str()) }.into(), &realised(&id.0), Timestamp(11))
            .expect("realised");
    }
    per_event("vessel realise, one transaction", ids.len(), started, "the state and the log entry");
    let started = Instant::now();
    for n in &locals {
        let name = format!("session-{n}-review");
        crew.sessions
            .create(&name, session(*n, "review", "local", &vessels[n]), &MemoryLifecycleWorld::default(), Timestamp(12))
            .expect("created");
    }
    per_event("session create, one transaction", locals.len(), started, "the row, its env rows, identity and log entry");

    // The crew sessions' write path (#3629 layer 7): each local convoy's crew session requested
    // and realised as the TerminalSession controller steps it, its process exited, and renewed
    // into its next launch, realised.
    let launches: Arc<dyn Lifecycles<TerminalSessionKind>> =
        Arc::new(LifecycleHome::new("local", Home::with_log("local", StoreLog::new(local.clone())).expect("declaration")));
    let terminals = EngineTerminals::new(Arc::clone(&launches), local.clone(), || vec!["local".to_owned()]);
    let requests: Vec<_> = locals.iter().map(|n| crew_session(*n, &vessels[n])).collect();
    let started = Instant::now();
    for request in &requests {
        let first = terminals.request(request.clone()).expect("requested");
        launches.step(&first, &Step::Realised { identity: format!("{first}-s1") }, Timestamp(20)).expect("realised");
        let exited = VanishCause::Lost { reason: Some(format!("{PROCESS_EXITED}: exit 0")) };
        launches.step(&first, &Step::Vanished { cause: exited }, Timestamp(21)).expect("exited");
        let TerminalRenewal::Started(second) = terminals.renew(&request.session).expect("renewed") else { panic!("the launch ended") };
        launches.step(&second, &Step::Realised { identity: format!("{second}-s2") }, Timestamp(22)).expect("realised");
    }
    per_event(
        "session run, exit, renewed run",
        requests.len() * 3,
        started,
        "launch #1 requested and realised, vanished; launch #2 requested and realised",
    );

    // The read ports (#3629 layer 8): a session's current launch by its name, and a vessel's
    // sessions (which seats it serves) through the index.
    let started = Instant::now();
    for request in &requests {
        let view = terminals.get(&request.session, None).expect("read").expect("held");
        assert_eq!(
            Some(view.name),
            launches.newest_launch(&request.session).expect("the engine reads").map(|held| held.name().to_owned()),
            "the current launch"
        );
    }
    eprintln!(
        "{:>40}: {:>8.1} µs/query",
        "port: a session's current launch",
        started.elapsed().as_secs_f64() * 1e6 / requests.len() as f64
    );
    let started = Instant::now();
    for n in &locals {
        assert!(terminals.of_vessel(&vessels[n]).expect("index").len() >= 2);
    }
    eprintln!("{:>40}: {:>8.1} µs/query", "port: a vessel's served sessions", started.elapsed().as_secs_f64() * 1e6 / locals.len() as f64);

    // The Vessel write path (#3629 layer 7, Q6): each local convoy's pinned vessel requested (its
    // lease granted), realised, then lost, through the engine's vessel port. Its lease is freed,
    // so the restart below holds only the seeded leases.
    let pinned_vessels: Arc<dyn Lifecycles<VesselKind>> = Arc::new(
        PlacementLifecycles::new("local", Home::with_log("local", StoreLog::new(local.clone())).expect("home")).expect("placements"),
    );
    let records = EngineVessels::new(pinned_vessels, local.clone(), || vec!["local".to_owned()]);
    let started = Instant::now();
    for n in &locals {
        let launch = records.request(&pinned(*n)).expect("requested").expect("uncapped");
        records.step(&launch, &VesselStep::Realised { environment: format!("env-{n}") }).expect("realised");
        records.step(&launch, &VesselStep::Lost { reason: "environment disappeared".into() }).expect("lost");
    }
    per_event(
        "pinned vessel requested, ready, lost",
        locals.len() * 3,
        started,
        "the lease granted on its pinned host; realised; vanished, the lease freed",
    );

    // The Vessel read ports (#3629 layer 8, Vessel): a vessel's launch by its name, and a work's
    // launches through the index.
    let started = Instant::now();
    for n in &locals {
        let record = records.get(&vessels[n], None).expect("read").expect("held");
        assert!(matches!(record.reading, flotilla_protocol::LifecycleReading::Ready { .. }), "{:?}", record.reading);
    }
    eprintln!("{:>40}: {:>8.1} µs/query", "port: a vessel's launch", started.elapsed().as_secs_f64() * 1e6 / locals.len() as f64);
    let started = Instant::now();
    for n in &locals {
        assert!(!records.launches(&format!("convoy-{n}"), "local", &format!("vessel-{n}"), Some("local")).expect("index").is_empty());
    }
    eprintln!("{:>40}: {:>8.1} µs/query", "port: a work's vessels", started.elapsed().as_secs_f64() * 1e6 / locals.len() as f64);

    // A restart: the vessels' home and the ledger's leases rebuilt from the store.
    let started = Instant::now();
    let home = Home::with_log("local", StoreLog::new(local.clone())).expect("home");
    let restored = home.resources().expect("the log reads").len();
    let (placements, unplaced) = Placements::new(home, hosts()).expect("hosts");
    assert!(unplaced.is_empty());
    assert_eq!(placements.ledger().leases().count(), 2 * locals.len(), "every live local vessel holds its lease again");
    eprintln!("{:>40}: {:.1?} ({restored} vessels)", "ledger rebuilt from the store", started.elapsed());

    match peak_resident_kib() {
        Some(kib) => eprintln!("{:>40}: {} MiB", "peak resident memory", kib / 1024),
        None => eprintln!("{:>40}: n/a", "peak resident memory"),
    }
}
