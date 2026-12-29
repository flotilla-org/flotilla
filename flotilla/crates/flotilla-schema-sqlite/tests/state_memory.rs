//! What a store's records take in memory, and what the store says it holds. The measurement of a
//! full store is ignored by default: live bytes and allocations, load time, and allocations per
//! write.
//!
//! ```text
//! cargo test -p flotilla-schema-sqlite --release --locked --test state_memory -- --ignored --nocapture
//! ```
//!
//! A target of its own, since it counts the whole process's allocations. SQLite allocates through C
//! and is not counted. The records are fixed, so every run and every build of them holds the same.

use std::{collections::BTreeMap, time::Instant};

use flotilla_schema::{Address, ChangeItem, Identity, Kind, NewChange, Ref, State, Timestamp};
use flotilla_schema_sqlite::{Stamp, Store, StoreOptions};
use flotilla_schema_sqlite_testkit::{agent_session, convoy, message, registry, store, Convoy, Message, Vessel, LOCAL};
use flotilla_state_machines::{
    machines::{
        convoy::{Priority, VesselClass},
        lifecycle::LifecycleState,
        message::{Expectation, MessageBody, MessageSpec, MessageState, Relation},
        vessel::{Realisation, VesselSpec},
    },
    placement::{Dimension, Host},
    Resource,
};
use rigging_alloc::held;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

/// What the whole process has counted.
fn counts() -> rigging_alloc::Counts {
    rigging_alloc::process().sum()
}

const CONVOYS: usize = 1_000;
const MESSAGES: usize = 7_000;
const SESSIONS: usize = 2_000;

fn address(text: String) -> Address {
    text.parse().expect("address")
}

/// A name as long as a real convoy's.
fn convoy_name(n: usize) -> String {
    format!("convoy-{n:032x}#{}", 100_000 + n)
}

/// A change made from convoy `n`, as most of an engine's are.
fn from_convoy(n: usize) -> NewChange {
    let record = Identity { kind: <Resource<Convoy> as Kind>::CODE, name: convoy_name(n), home: LOCAL.into() };
    NewChange {
        items: vec![ChangeItem::new(record, Some((n + 1).to_string()))],
        ..NewChange::new("convoy-controller", Timestamp(n as i64))
    }
}

fn a_message(n: usize) -> Resource<Message> {
    let of = convoy_name(n % CONVOYS);
    let body = MessageBody::text(format!("The checks at head settled for change request {n}.")).expect("body");
    let (sender, inbox) = (address("project:flotilla".into()), address(format!("convoy:{}/role:coder", of.replace('#', "%23"))));
    let spec = MessageSpec { expectation: Expectation::Reply, ..MessageSpec::new(sender, inbox, Relation::System, body) };
    message::sample().with_spec(spec).with_state(State::new(MessageState::Pending, Timestamp(n as i64)))
}

fn a_vessel(n: usize) -> Resource<Vessel> {
    let spec = VesselSpec {
        launch_of: format!("{}-work", convoy_name(n)).into(),
        launch: n as u64 + 1,
        convoy: Ref::new(convoy_name(n), LOCAL),
        class: VesselClass::new("crew"),
        units: BTreeMap::from([(Dimension::new("mem:gib"), 8), (Dimension::new("cpu:cores"), 4)]),
        priority: Priority(1),
        host: Host::new("feta"),
        realisation: Some(Realisation::Drydock),
    };
    Resource::<Vessel>::stored("vessel", spec, State::new(LifecycleState::requested(), Timestamp(n as i64)), Default::default())
}

fn a_convoy(n: usize) -> Resource<Convoy> {
    convoy::linking((0..3).map(|at| address(format!("forge:github/repo:flotilla-org%2Fflotilla/issue:{}", n * 3 + at))))
}

/// One in `every` of the records a full store has.
fn seed(store: &mut Store, every: usize) {
    let mut each = |count: usize, insert: &dyn Fn(&mut flotilla_schema_sqlite::Write<'_>, usize) -> Stamp| {
        for chunk in (0..count / every).collect::<Vec<_>>().chunks(1_000) {
            let mut write = store.write().expect("write");
            for n in chunk {
                insert(&mut write, *n);
            }
            write.commit().expect("commit");
        }
    };
    each(CONVOYS, &|write, n| {
        write.insert(&convoy_name(n), &a_convoy(n), &NewChange::new("operator", Timestamp(n as i64))).expect("convoy")
    });
    each(CONVOYS, &|write, n| write.insert(&format!("{}-work", convoy_name(n)), &a_vessel(n), &from_convoy(n)).expect("vessel"));
    each(SESSIONS, &|write, n| {
        write.insert(&format!("session-{n:032x}"), &agent_session::sample(), &from_convoy(n % (CONVOYS / every))).expect("session")
    });
    each(MESSAGES, &|write, n| write.insert(&format!("message-{n:064x}"), &a_message(n), &from_convoy(n % (CONVOYS / every))).expect("message"));
}

/// The mean allocations of `count` writes, each committed alone.
fn per_write(store: &mut Store, count: usize, mut each: impl FnMut(&mut flotilla_schema_sqlite::Write<'_>, usize)) -> f64 {
    let before = counts();
    for n in 0..count {
        let mut write = store.write().expect("write");
        each(&mut write, n);
        write.commit().expect("commit");
    }
    counts().since(&before).allocations as f64 / count as f64
}

/// Each record of `K`'s stamp, up to `count`.
fn stamps<K: Kind>(store: &mut Store, count: u32) -> Vec<Stamp> {
    let mut read = store.read().expect("read");
    let ids = read.scan::<K>(LOCAL, None, count).expect("scan").ids;
    ids.into_iter().map(|id| read.load::<K>(id).expect("load").expect("held").stamp()).collect()
}

// Measurement, not a pass/fail behaviour: what the store holds in memory once opened from its log
// and from a snapshot of it, how long that takes, and what a write allocates.
#[test]
#[ignore = "measurement: run in release with --ignored --nocapture"]
fn state_memory() {
    let empty = counts();
    let mut store = store();
    seed(&mut store, 1);
    let restart = |store: Store| store.restarted(LOCAL, registry(), StoreOptions::default()).expect("restart");
    eprintln!("{} records", CONVOYS * 2 + SESSIONS + MESSAGES);
    eprintln!("| opened from | ms (median of 5) | live MiB | live allocations | allocations made |\n|---|---:|---:|---:|---:|");
    for from in ["its log", "a snapshot"] {
        let mut taken = Vec::new();
        let mut row = String::new();
        for _ in 0..5 {
            let before = counts();
            let began = Instant::now();
            store = restart(store);
            taken.push(began.elapsed().as_secs_f64() * 1e3);
            let now = counts();
            let mib = (now.live_bytes() - empty.live_bytes()) as f64 / (1024.0 * 1024.0);
            row = format!("{mib:.2} | {} | {}", now.live_allocations() - empty.live_allocations(), now.since(&before).allocations);
        }
        taken.sort_by(f64::total_cmp);
        eprintln!("| {from} | {:.0} | {row} |", taken[2]);
        store.snapshot_now().expect("snapshot");
    }
    let (messages, convoys) = (stamps::<Resource<Message>>(&mut store, 1_000), stamps::<Resource<Convoy>>(&mut store, 1_000));
    let (new, value) = ((0..1_000).map(|n| format!("new-{n:064x}")).collect::<Vec<_>>(), a_message(0));
    eprintln!("| write | allocations |\n|---|---:|");
    let made = per_write(&mut store, 1_000, |write, n| {
        write.insert(&new[n], &value, &from_convoy(n)).expect("insert");
    });
    eprintln!("| a message created | {made:.0} |");
    let made = per_write(&mut store, 1_000, |write, n| {
        write.touch::<Resource<Message>>(messages[n], &from_convoy(n)).expect("touch");
    });
    eprintln!("| a message rewritten | {made:.0} |");
    let made = per_write(&mut store, 1_000, |write, n| {
        write.touch::<Resource<Convoy>>(convoys[n], &from_convoy(n)).expect("touch");
    });
    eprintln!("| a convoy rewritten | {made:.0} |");
}

// Behaviour: what a store says it holds, by part, is what dropping it frees: as it was written, once
// records were rewritten and deleted, and opened again.
#[test]
fn a_store_claims_what_dropping_it_frees() {
    let claimed = || held::report().claimed();
    let elsewhere = claimed();
    let check = |store: Store, what: &str| {
        let (claimed, before) = (claimed() - elsewhere, counts());
        let parts = held::report().parts;
        drop(store);
        let freed = before.live_bytes() - counts().live_bytes();
        eprintln!("{what}: claimed {claimed}, freed {freed}");
        assert!((claimed - freed).abs() * 10 <= freed, "{what}: claimed {claimed}, freed {freed}, of {parts:#?}");
        assert_eq!(held::report().claimed(), elsewhere, "{what}: nothing is claimed of a store dropped");
    };
    let filled = || {
        let mut store = store();
        seed(&mut store, 4);
        store
    };
    check(filled(), "written");
    let rewritten = || {
        let mut store = filled();
        let (messages, convoys) = (stamps::<Resource<Message>>(&mut store, 1_000), stamps::<Resource<Convoy>>(&mut store, 100));
        let mut write = store.write().expect("write");
        for (n, stamp) in messages.into_iter().enumerate() {
            match n % 3 {
                0 => drop(write.touch::<Resource<Message>>(stamp, &from_convoy(n)).expect("touch")),
                _ => drop(write.delete::<Resource<Message>>(stamp, &from_convoy(n)).expect("delete")),
            }
        }
        convoys.into_iter().enumerate().for_each(|(n, stamp)| drop(write.touch::<Resource<Convoy>>(stamp, &from_convoy(n)).expect("touch")));
        write.commit().expect("commit");
        store
    };
    check(rewritten(), "rewritten");
    check(rewritten().restarted(LOCAL, registry(), StoreOptions::default()).expect("restart"), "opened again");
}
