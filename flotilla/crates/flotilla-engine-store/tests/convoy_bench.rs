//! Convoy load benchmark (#3587 layer 4): ignored by default.
//!
//! ```text
//! cargo test -p flotilla-engine-store --release --locked --test convoy_bench -- --ignored --nocapture
//! ```
//!
//! `CONVOY_BENCH_CONVOYS` sets the load (default 10,000).
//!
//! Two stores in files of their own, each commit flushed: the local home and a remote one.
//! 10,000 convoys, nine in ten homed remotely and replicated into the local store through its
//! change stream, one in ten local. Each convoy is admitted with two seats, two template promises,
//! and a lifetime duty over one of 100 projects, and has one submission on
//! promise 0, a change request of its own.
//!
//! Per-event cost: each local convoy takes two engine edges through `Home::apply` over the store's
//! log, one transaction each: a `submit` on promise 1 (a submission row, the promise's progress and
//! the log entry) and the observed `keep` of promise 0 (the promise's progress and the log entry).
//!
//! Per-query reads: a project's open convoys, by the `open_by_project` index.
//!
//! Promise kinds (#3587 layer 5): each admission resolves the stock kinds with a charter that
//! tightens `pr` and freezes the kind it used; the frozen document is content-addressed, so the
//! store keeps one object for all 10,000 convoys. Per event, the `pr` kind's ready and kept rules
//! are judged over in-memory observations.

use std::{env, sync::Arc, time::Instant};

use flotilla_engine_store::stream::Watermark;
use flotilla_engine_store::{convoy_registry, views::Views, StoreLog};
use flotilla_schema::{Address, Frozen, Timestamp};
use flotilla_schema_sqlite::{Store, StoreHandle};
use flotilla_state_machines::{
    kinds::{stock, Catalog, KindDefinition, Observation, Observations, Rule, Template},
    machines::convoy::{
        AdmissionBytes, AdmittedPromise, Convoy, ConvoyRequest, ConvoySpec, Duty, DutyId, DutyScope, Keep, MemoryConvoyWorld, Priority,
        PromiseId, PromiseKinds, PromiseSource, Seat, SeatName, Submit, Terms,
    },
    Home, Ref,
};

/// The ceiling: 10,000 convoys, unless `CONVOY_BENCH_CONVOYS` stages a smaller run.
fn convoys() -> usize {
    env::var("CONVOY_BENCH_CONVOYS").ok().map_or(10_000, |n| n.parse().expect("CONVOY_BENCH_CONVOYS is a count"))
}
/// One convoy in this many is local; the rest are replicas.
const LOCAL_ONE_IN: usize = 10;
const PROJECTS: usize = 100;

fn address(text: &str) -> Address {
    Address::project(text).expect("address")
}

fn project(n: usize) -> Address {
    address(&format!("project-{}", n % PROJECTS))
}

fn change(n: usize, promise: u32) -> Address {
    address(&format!("change-{n}-{promise}"))
}

fn seat(role: &str) -> SeatName {
    SeatName::new(role, "")
}

/// The stock kinds under a charter that also requires an approving review before `pr` is kept.
fn catalog() -> Catalog {
    let tightened = KindDefinition {
        name: "pr".into(),
        extends: Some("pr".into()),
        kept: vec!["$cr .review == approved".parse::<Template>().expect("template")],
        ..KindDefinition::default()
    };
    Catalog::resolve(&stock(), &[tightened]).expect("kinds resolve")
}

fn frozen_kinds() -> Frozen<PromiseKinds> {
    catalog().freeze(["pr"]).expect("freeze")
}

/// A merged, approved, passing change request.
struct Merged;

impl Observations for Merged {
    fn observe(&self, observation: Observation, _: &Address) -> Option<String> {
        let value = match observation {
            Observation::ChangeRequestState => "merged",
            Observation::ChangeRequestChecks => "pass",
            Observation::ChangeRequestReview => "approved",
            Observation::ChangeRequestMergeable => "true",
            _ => return None,
        };
        Some(value.to_owned())
    }
}

fn request(n: usize) -> ConvoyRequest {
    let promise = |label: &str| AdmittedPromise {
        label: label.into(),
        kind: "pr".into(),
        target: address("target"),
        source: PromiseSource::Template,
        owner: seat("coder"),
    };
    ConvoyRequest {
        wanted: None,
        started_by: None,
        title: None,
        branches: Vec::new(),
        role: String::new(),
        launch_of: format!("c{n}"),
        workflow_ref: Some("w".into()),
        admission: Some(Frozen::new(AdmissionBytes::new(Vec::new())).expect("freeze")),
        project: project(n),
        promises: [(PromiseId(0), promise("template/pr")), (PromiseId(1), promise("l2-quint"))].into(),
        duties: [(DutyId(0), Duty { owner: seat("lead"), scope: DutyScope::Lifetime, terms: Terms::default() })].into(),
        seats: vec![
            Seat {
                failed: None,
                retired: false,
                replacements: 0,
                role: "lead".into(),
                seat: Default::default(),
                parent: None,
                supervised_by: address("supervisor"),
            },
            Seat {
                failed: None,
                retired: false,
                replacements: 0,
                role: "coder".into(),
                seat: Default::default(),
                parent: Some(seat("lead")),
                supervised_by: address("lead"),
            },
        ],
        priority: Priority(1),
        kinds: Some(frozen_kinds()),
        features: Default::default(),
    }
}

/// Every project exists, and every change request is durable.
fn world(convoys: usize) -> MemoryConvoyWorld {
    let mut world = MemoryConvoyWorld::default();
    for n in 0..PROJECTS {
        world.projects.put(&Ref::new(project(n).as_str()), ());
    }
    for n in 0..convoys {
        for promise in [0, 1] {
            world.durable.put(&Ref::new(change(n, promise).as_str()), true);
        }
    }
    world
}

fn submit(n: usize, promise: u32) -> Submit {
    let address = change(n, promise);
    let durable = Ref::new(address.as_str());
    Submit { promise: PromiseId(promise), by: seat("coder"), address, revision: "abc".into(), durable }
}

/// Admits each of `numbers` as its reserved launch at the store's home and submits promise 0 of
/// each. Returns the launches' names, in order.
fn seed(home: &mut Home<Convoy, StoreLog>, world: &MemoryConvoyWorld, numbers: impl Iterator<Item = usize>) -> Vec<String> {
    numbers
        .map(|n| {
            let launch = home.reserve_launch(&format!("c{n}"), Timestamp(1)).expect("reserved");
            let name = home.create_launch(request(n), world, Timestamp(1), launch).expect("admitted").resource.name().to_owned();
            home.apply(&name, submit(n, 0), world, Timestamp(2)).expect("submitted");
            name
        })
        .collect()
}

// Behaviour (#3587 layer 4): the 10,000-convoy load, mostly replicas: the per-event cost of the
// engine's records edges through the store, and the reads of a project's open convoys.
#[tokio::test]
#[ignore = "benchmark; run with --release --ignored --nocapture"]
async fn convoy_load() {
    let convoys = convoys();
    let world = world(convoys);
    let dir = tempfile::tempdir().expect("directory");
    let open = |home: &str| {
        let store = Store::open(&dir.path().join(format!("{home}.sqlite")), home, convoy_registry().expect("registry")).expect("store");
        Arc::new(StoreHandle::new(store))
    };
    let (remote, local) = (open("remote"), open("local"));

    let started = Instant::now();
    // Held open, as a daemon holds them: a log over a store whose views nobody holds loads them at each read.
    let _remote_views = Views::of(&remote).expect("views");
    let mut remote_home = Home::<Convoy, StoreLog>::with_log("remote", StoreLog::new(remote.clone())).expect("declaration");
    seed(&mut remote_home, &world, (0..convoys).filter(|n| n % LOCAL_ONE_IN != 0));
    let mut after = 0;
    let mut replicated = 0;
    loop {
        let events = remote.lock().expect("remote").read().expect("read").changes_since("remote", after, 1_000).expect("changes");
        let Some(last) = events.last() else { break };
        let applied = after;
        after = last.home_seq;
        // Every change, for a launch's reservation is one that no entry names.
        let changes: Vec<_> = {
            let mut remote = remote.lock().expect("remote");
            let mut read = remote.read().expect("read");
            let between = read.change_seqs("remote", applied, after).expect("changes");
            between.into_iter().map(|seq| read.change("remote", seq).expect("read").expect("a change")).collect()
        };
        let mut store = local.lock().expect("local");
        let mut write = store.write().expect("write");
        // A receiver takes a home's entries in order, each after its change (#4024).
        let mut changes = changes.iter().peekable();
        for event in &events {
            while let Some(change) = changes.next_if(|change| change.seq < event.home_seq) {
                write.record_change(change).expect("recorded");
            }
            write.apply(event).expect("replicated");
        }
        // As replication does in the same write: the store holds, and its views load, the homes it
        // has a watermark for.
        for home_seq in applied + 1..=after {
            write.advance_watermark("remote", Watermark { home_seq, applied_through: Timestamp(2) }).expect("watermark");
        }
        write.commit().expect("commit");
        replicated += events.len();
    }
    let _local_views = Views::of(&local).expect("views");
    let mut home = Home::<Convoy, StoreLog>::with_log("local", StoreLog::new(local.clone())).expect("declaration");
    let locals: Vec<usize> = (0..convoys).filter(|n| n % LOCAL_ONE_IN == 0).collect();
    let names = seed(&mut home, &world, locals.iter().copied());
    eprintln!(
        "{:>34}: {} convoys ({} local, {} replicated through {replicated} events) in {:.1?}",
        "seeded",
        convoys,
        locals.len(),
        convoys - locals.len(),
        started.elapsed()
    );

    let started = Instant::now();
    for (n, name) in locals.iter().zip(&names) {
        home.apply(name, submit(*n, 1), &world, Timestamp(3)).expect("submitted");
    }
    let submit_micros = started.elapsed().as_secs_f64() * 1e6 / locals.len() as f64;
    let started = Instant::now();
    for name in &names {
        home.apply(name, Keep::Observed { promise: PromiseId(0), submission: 1 }, &world, Timestamp(4)).expect("kept");
    }
    let keep_micros = started.elapsed().as_secs_f64() * 1e6 / locals.len() as f64;
    eprintln!("{:>34}: {submit_micros:>8.1} µs/event (a submission row, the progress, the log entry)", "submit, one transaction");
    eprintln!("{:>34}: {keep_micros:>8.1} µs/event (the progress, the log entry)", "observed keep, one transaction");

    let page_started = Instant::now();
    let mut paged = 0;
    for n in 0..PROJECTS {
        paged += local
            .lock()
            .expect("local")
            .read()
            .expect("read")
            .page(&ConvoySpec::open_by_project(&project(n)), None, 1_000)
            .expect("page")
            .ids
            .len();
    }
    assert_eq!(paged, convoys, "every convoy is Open");
    eprintln!(
        "{:>34}: {:>8.1} µs/query ({} convoys each)",
        "open_by_project, store page",
        page_started.elapsed().as_secs_f64() * 1e6 / PROJECTS as f64,
        convoys / PROJECTS
    );

    let started = Instant::now();
    for _ in 0..convoys {
        std::hint::black_box(frozen_kinds());
    }
    let freeze_micros = started.elapsed().as_secs_f64() * 1e6 / convoys as f64;
    eprintln!("{:>34}: {freeze_micros:>8.1} µs/admission (stock and charter kinds resolved, pr frozen)", "kinds resolve and freeze");
    let pr = catalog().get("pr").expect("pr").clone();
    let started = Instant::now();
    for n in 0..convoys {
        let address = change(n, 0);
        assert_eq!(pr.holds(Rule::Kept, &address, "abc", &Merged), Some(true));
        assert_eq!(pr.holds(Rule::Ready, &address, "abc", &Merged), Some(false));
    }
    let judge_micros = started.elapsed().as_secs_f64() * 1e6 / convoys as f64;
    eprintln!("{:>34}: {judge_micros:>8.1} µs/event (pr kept and ready rules)", "kinds judged");
}
