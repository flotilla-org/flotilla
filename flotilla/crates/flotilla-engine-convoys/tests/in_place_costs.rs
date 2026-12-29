//! What a read in place allocates: nothing, for an index lookup and for the readers that answer yes or
//! no. A target of its own, since it counts the whole process's allocations. `costs` prints what each
//! reader takes on a generated store, on both states; ignored by default:
//!
//! ```text
//! cargo test -p flotilla-engine-convoys --release --locked --test in_place_costs -- --ignored --nocapture
//! ```

use std::{
    hint::black_box,
    sync::Arc,
    time::{Duration, Instant},
};

use flotilla_address::Kind as AddressKind;
use flotilla_engine_convoys::{
    convoy_records::EngineConvoyRecords,
    holds::holds,
    reads::{holds_vessel, over, unretired},
};
use flotilla_engine_messages::awaiting::OpenAwaiting;
use flotilla_provisioning::stored::Holder;
use flotilla_resources::{
    access_delivery::access_key,
    account_access::requester_address,
    convoy::engine::{launch_address, seat_address},
    convoy_reads,
    convoy_records::{ConvoyRecords, Over},
};
use flotilla_schema::{
    read::{EngineRead, Record, RefIn},
    Address, State, Timestamp,
};
use flotilla_schema_sqlite::Store;
use flotilla_schema_sqlite_testkit::{convoy, engine::resource, on_both_states, origin, registry, states::BothStates};
use flotilla_state_machines::{
    machines::{
        convoy::{Convoy, ConvoyId, ConvoySpec, ConvoyState, Priority, VesselClass},
        lifecycle::{Ending, LifecycleState},
        vessel::{Vessel, VesselSpec},
    },
    placement::{Host, Lease, Request},
    Resource,
};

mod generated;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

/// How many allocations the process has made.
fn made() -> u64 {
    rigging_alloc::process().sum().allocations
}

const HERE: &str = "here";
const CONVOYS: u64 = 200;

fn a_convoy(n: u64) -> Resource<Convoy> {
    let state = match n % 4 {
        0 => ConvoyState::Open { retired_duties: Default::default() },
        1 => ConvoyState::Delivered { retired_duties: Default::default(), disposition: "merged".into() },
        _ => ConvoyState::Retired,
    };
    resource(convoy::sample().spec().clone(), State::new(state, Timestamp(n as i64)))
}

fn a_vessel(n: u64) -> Resource<Vessel> {
    let request = Request {
        convoy: ConvoyId::new(format!("c{n}#{n}"), HERE),
        class: VesselClass::new("small"),
        shape: Default::default(),
        priority: Priority(1),
    };
    let spec = VesselSpec { launch: n, ..VesselSpec::of(format!("c{n}-work"), Lease { request, host: Host::new("h") }) };
    // One ended unreleased of a convoy that delivered, so the reader looks at every one.
    let ending = if n % 4 == 1 { Ending::Lost } else { Ending::Released };
    resource(spec, State::new(LifecycleState::Gone { ending }, Timestamp(n as i64)))
}

// Behaviour: in memory, an index lookup, whether a home holds a vessel and whether a convoy is over
// allocate nothing, however many records they pass.
#[test]
fn a_yes_or_no_read_in_memory_allocates_nothing() {
    let mut store = Store::in_memory(HERE, registry()).expect("a store");
    let mut write = store.write().expect("write");
    for n in 0..CONVOYS {
        write.insert(&format!("c{n}#{n}"), &a_convoy(n), &origin()).expect("insert");
        write.insert(&format!("c{n}-work#{n}"), &a_vessel(n), &origin()).expect("insert");
    }
    write.commit().expect("commit");
    let states = BothStates::of(&mut store, &registry());
    let read = states.memory();
    let ask = || {
        let looked_up = read.walk(VesselSpec::by_launch(RefIn::new("c8#8", HERE), "c8-work")).expect("a lookup").count();
        let held = holds_vessel(&read, HERE, |_, _| Ok(false)).expect("an answer");
        (looked_up, held, over(&read, "c8#8", HERE).expect("an answer"), over(&read, "c9#9", HERE).expect("an answer"))
    };
    let expected = (1, false, Some(Over::Open), Some(Over::Ended));
    assert_eq!(ask(), expected);
    let before = made();
    assert!(before > 0, "the allocator counts");
    let answers = ask();
    let made = made() - before;
    assert_eq!((answers, made), (expected, 0));
}

/// The mean allocations `make` takes for each of `each` convoys, printed as a row.
fn allocated<T>(what: &str, each: usize, make: impl FnOnce() -> T) {
    let before = made();
    let built = make();
    let count = made() - before;
    drop(black_box(built));
    println!("| {what} | {:.1} |", count as f64 / each as f64);
}

/// Where the allocations of what holds a convoy come from: each thing it builds, built again alone.
fn sources(read: &impl EngineRead, asked: &[(String, &str)]) {
    let n = asked.len();
    let convoys: Vec<_> = asked.iter().map(|(name, home)| read.get::<ConvoySpec>(name, home).expect("reads").expect("held")).collect();
    let answers: Vec<_> = convoys.iter().map(|convoy| holds(read, convoy).expect("holds")).collect();
    let project =
        |convoy: &Record<ConvoySpec, _>| -> Address { convoy.get(ConvoySpec::PROJECT).expect("reads").as_str().parse().expect("address") };
    let projects: Vec<Address> = convoys.iter().map(project).collect();
    let vessels: Vec<Vec<_>> = convoys
        .iter()
        .map(|convoy| {
            read.walk(VesselSpec::of_convoy(RefIn::new(convoy.name(), convoy.home())))
                .expect("walks")
                .map(|vessel| vessel.expect("reads"))
                .collect()
        })
        .collect();
    let of = || convoys.iter().zip(&projects);
    let roles = ["coder", "reviewer"];
    println!("| what holds a convoy, by source | allocations |\n|---|---|");
    allocated("the answer", n, || answers.clone());
    allocated("addresses: its project, its own and its seats'", n, || {
        for (convoy, held) in of() {
            drop(black_box((
                project(convoy),
                launch_address(held, convoy.name()),
                roles.map(|role| seat_address(held, convoy.name(), role)),
            )));
        }
    });
    allocated("addresses: its crew as account requesters", n, || {
        for (convoy, held) in of() {
            let held = held.get(AddressKind::Project);
            drop(black_box(roles.map(|role| [held, None].map(|project| requester_address(project, convoy.name(), role)))));
        }
    });
    allocated("access keys", n, || {
        for ((convoy, held), vessels) in of().zip(&vessels) {
            for _ in vessels {
                black_box(roles.map(|role| access_key(held.name(), convoy.name(), "work-0", role)));
            }
        }
    });
    allocated("holders: its own and its vessels'", n, || {
        for (convoy, vessels) in convoys.iter().zip(&vessels) {
            black_box(Holder::convoy(convoy.name()));
            vessels.iter().for_each(|vessel| drop(black_box(Holder::vessel(vessel.name()))));
        }
    });
    allocated("its admission document", n, || {
        convoys
            .iter()
            .for_each(|convoy| drop(black_box(read.document(convoy.get(ConvoySpec::ADMISSION).expect("reads").expect("started")))));
    });
}

/// The median time and the mean allocations of one of the `each` answers `ask` gives, printed as a row.
fn measure<T>(what: &str, each: usize, ask: impl Fn() -> T) {
    black_box(ask());
    let (began, before, mut times) = (Instant::now(), made(), Vec::with_capacity(100_000));
    while times.len() < 5 || (began.elapsed() < Duration::from_millis(1_500) && times.len() < times.capacity()) {
        let asked = Instant::now();
        black_box(ask());
        times.push(asked.elapsed());
    }
    let made = made() - before;
    let runs = times.len();
    times.sort_unstable();
    let time = times[runs / 2].as_secs_f64() * 1e6 / each as f64;
    println!("| {what} | {time:.2} | {:.1} |", made as f64 / (runs * each) as f64);
}

#[tokio::test]
#[ignore = "measures; run it in release"]
async fn costs() {
    let [busy, other, done, idle] = generated::homes().await;
    let asked: Vec<(String, &str)> = generated::every_unretired().map(|n| (generated::launch(n), generated::home_of(n))).collect();
    let n = asked.len();
    println!("| read, in memory through the daemon's ports | us | allocations |\n|---|---|---|");
    let (reads, records) = (busy.lifecycle().as_ref(), busy.lifecycle().convoys().expect("convoys"));
    measure("a busy home holds a vessel", 1, || convoy_reads::holds_vessel(reads));
    measure("a home that is done holds a vessel", 1, || convoy_reads::holds_vessel(done.lifecycle().as_ref()));
    measure("an idle home holds a vessel", 1, || convoy_reads::holds_vessel(idle.lifecycle().as_ref()));
    measure("list the convoys", 1, || records.unretired());
    measure("is a convoy over", n, || asked.iter().filter(|(name, _)| convoy_reads::is_over(reads, name) == Ok(Some(true))).count());
    measure("what holds a convoy", n, || asked.iter().filter(|(name, home)| records.holds(name, Some(home)).is_ok()).count());
    if let Ok(path) = std::env::var("ANSWERS") {
        let mut answers = format!(
            "{:?} {:?} {:?}\n",
            convoy_reads::holds_vessel(reads),
            convoy_reads::holds_vessel(done.lifecycle().as_ref()),
            convoy_reads::holds_vessel(idle.lifecycle().as_ref())
        );
        for convoy in records.unretired().expect("listed") {
            let read = convoy.read.expect("it reads");
            answers += &format!("{} {} {} {} {:?}\n", convoy.home, convoy.name, read.open, read.project, read.title);
        }
        for at in 0..generated::CONVOYS {
            let name = generated::launch(at);
            answers += &format!("{name} {:?} ", convoy_reads::is_over(reads, &name));
            answers += &format!("{:?}\n", records.holds(&name, Some(generated::home_of(at))));
        }
        std::fs::write(path, answers).expect("written");
    }

    let registry = flotilla_provisioning::stored::decided_registry().expect("registry");
    let mut states = BothStates::empty(&registry);
    for home in [&busy, &other, &done] {
        let taken = home.service().with_reader(|store| {
            states.take(store, home.service().home());
            Ok(())
        });
        taken.expect("the store reads");
    }
    on_both_states!(&mut states, |backend, read| {
        println!("| read, on the {backend} state | us | allocations |\n|---|---|---|");
        // An open convoy whose works decide counts as open: the works are read elsewhere.
        measure("a busy home holds a vessel", 1, || holds_vessel(read, "busy", |_, _| Ok(false)));
        measure("a home that is done holds a vessel", 1, || holds_vessel(read, "done", |_, _| Ok(false)));
        measure("an idle home holds a vessel", 1, || holds_vessel(read, "idle", |_, _| Ok(false)));
        measure("list the convoys", 1, || unretired(read));
        measure("is a convoy over", n, || asked.iter().filter(|(name, home)| over(read, name, home).is_ok()).count());
        measure("what holds a convoy", n, || {
            let held =
                asked.iter().map(|(name, home)| holds(read, &read.get::<ConvoySpec>(name, home).expect("reads").expect("held")).is_ok());
            held.count()
        });
        sources(read, &asked);
    });
}

#[tokio::test]
#[ignore = "measures; run it in release"]
async fn whole_record_costs() {
    let [busy, ..] = generated::homes().await;
    let asked: Vec<(String, &str)> = generated::every_unretired().map(|n| (generated::launch(n), generated::home_of(n))).collect();
    let n = asked.len();
    let stalls = OpenAwaiting::open(busy.service()).expect("open records");
    let records = EngineConvoyRecords::new("busy", Arc::clone(busy.service()), Arc::default(), stalls).expect("records");
    println!("| read, in memory through the daemon's ports | us | allocations |\n|---|---|---|");
    measure("read a convoy whole", n, || asked.iter().filter(|(name, home)| records.get(name, Some(home)).is_ok()).count());
    measure("list every convoy not retired, each whole", 1, || records.every().expect("listed").records.len());
    measure("list a project's open convoys, each whole", 1, || records.open_in("project-0").expect("listed").records.len());
    measure("the newest convoy of a role", 1, || records.newest_holding("role-0", None).expect("read").is_some());
    measure("the convoys that failed", 1, || records.failed_since(chrono::DateTime::UNIX_EPOCH).expect("listed").len());
    let messages = busy.messages.primitives();
    let inboxes: Vec<_> = generated::every_unretired().map(|n| generated::inbox(n, "coder")).collect();
    measure("a seat's pending messages", n, || inboxes.iter().map(|inbox| messages.pending_in(inbox).expect("read").len()).sum::<usize>());
    measure("a seat's last delivered message", n, || {
        inboxes.iter().filter(|inbox| messages.newest_delivered(inbox).expect("read").is_some()).count()
    });
    let views = flotilla_engine_store::views::Views::of(&busy.service().store()).expect("views");
    for (what, kind) in [("every convoy, as its table lays it out", "Convoy"), ("every message, as its table lays it out", "Message")] {
        let code = views.kinds().iter().find(|set| set.kind == kind).expect("a kind").code;
        measure(what, 1, || {
            let read = views.read().expect("the views");
            let records = read.every_held(code).map(|(_, _, held)| read.rows(code, held).expect("read").tables.len());
            records.count()
        });
    }
    let aboard = std::collections::BTreeSet::from([("vessel".to_owned(), "busy".to_owned())]);
    measure("a crew's newest session", n, || {
        let of = asked.iter().map(|(name, home)| messages.newest_session(&ConvoyId::new(name.as_str(), *home), "coder", &aboard));
        of.filter(|session| session.as_ref().expect("read").is_some()).count()
    });
}
