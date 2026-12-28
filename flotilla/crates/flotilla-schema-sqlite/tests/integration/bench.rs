//! Load benchmark for Message events (WORKLOAD.md `change_events`): ignored by default.
//!
//! ```text
//! cargo test -p flotilla-schema-sqlite --release --locked --test integration bench -- --ignored --nocapture
//! ```
//!
//! A store in a temporary directory, flushing every commit, holds pre-created messages, each
//! Pending and expecting a reply. Each event is one engine edge through `Write::apply_edge`: the
//! engine's `deliver` (Pending to Awaiting, with its receiver) and then its `settle` (Awaiting to
//! Settled, on the reply), each computed by the engine's home before the timed loop. An edge moves
//! the message's state (the label, its `since` and the label's data, with the version, in the state
//! field's one statement) and appends its event to the `log`: the entry's arguments hold the edge's
//! arguments and the gate's one read, and its effect the state as one unit (#3392 G8). Events are committed in batches of 1, 10, 100 and 1000 per transaction, and each run
//! reports the mean stored size of an edge's log entry.

use std::{env, time::Instant};

use flotilla_schema::{Edge, Kind, Timestamp};
use flotilla_schema_sqlite::{Stamp, Store, StoreOptions};
use flotilla_state_machines::{
    machines::message::{Deliver, MemoryMessageWorld, Message, MessageWorld, Settle, Settlement},
    Home, Ref, Resource, Transport,
};
use rusqlite::Connection;

use crate::fixtures::{addr, engine::NAME, message, origin, registry, store, LOCAL};

/// The ceiling: 10,000 messages, unless `MESSAGE_BENCH_MESSAGES` stages a smaller run, which scales
/// each batch size's event count with it.
fn messages() -> usize {
    env::var("MESSAGE_BENCH_MESSAGES").ok().map_or(10_000, |n| n.parse().expect("MESSAGE_BENCH_MESSAGES is a count"))
}
const INBOXES: usize = 100;

fn value(n: usize) -> Resource<Message> {
    message::sample_in(addr(&format!("inbox-{}", n % INBOXES)))
}

/// The messages' stamps.
fn seed(store: &mut Store, messages: usize) -> Vec<Stamp> {
    let mut stamps = Vec::with_capacity(messages);
    for chunk in (0..messages).collect::<Vec<_>>().chunks(1_000) {
        let mut write = store.write().expect("write");
        for &n in chunk {
            stamps.push(write.insert(&format!("message-{n}"), &value(n), &origin()).expect("insert"));
        }
        write.commit().expect("commit");
    }
    stamps
}

/// Message `n`'s two events, as the engine applies them: its delivery to a session (the gate
/// reads the session's receipt) and its settlement on the reply (the gate reads the reply).
fn events(n: usize) -> [Edge<Resource<Message>>; 2] {
    let session = format!("session-{}", n % 50);
    let mut world = MemoryMessageWorld::default();
    world.receipts.put(&Ref::new(NAME), [(message::agent(&session, "consumer"), Transport::Turn)].into());
    world.reply.put(&Ref::new(NAME), ());
    let world: Box<dyn MessageWorld> = Box::new(world);
    let home = Home::<Message>::new(LOCAL).expect("valid");
    home.log().restore(value(n).with_identity(NAME, 1)).unwrap_or_else(|_| panic!("an empty home"));
    let at = Timestamp(n as i64);
    let pending = home.get(NAME).expect("the log reads").expect("present").stored_state().clone();
    let deliver = Deliver { receiver: message::agent(&session, "consumer"), transport: Transport::Turn };
    let event = home.apply(NAME, deliver, &*world, at).unwrap_or_else(|_| panic!("delivered")).clone();
    let first = home.get(NAME).expect("the log reads").expect("present").stored_edge(&pending, &event).expect("edge");
    let delivered = home.get(NAME).expect("the log reads").expect("present").stored_state().clone();
    let event =
        home.apply(NAME, Settle { by: Settlement::Answered }, &*world, at.saturating_add(1)).unwrap_or_else(|_| panic!("settled")).clone();
    let second = home.get(NAME).expect("the log reads").expect("present").stored_edge(&delivered, &event).expect("edge");
    [first, second]
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    sorted[((sorted.len() as f64 - 1.0) * p).round() as usize]
}

// A benchmark measures real throughput, so it reads the real clock.
fn run(batch: usize, events: usize, count: usize) -> String {
    let mut store = store();
    let mut messages = seed(&mut store, count);
    assert!(events <= 2 * count, "each message takes two events");
    let mut pending: Vec<std::vec::IntoIter<Edge<Resource<Message>>>> =
        (0..count).map(|n| Vec::from(self::events(n)).into_iter()).collect();
    let mut transactions = Vec::new();
    let mut commits = Vec::new();
    let start = Instant::now();
    let mut n = 0;
    while n < events {
        let began = Instant::now();
        let mut write = store.write().expect("write");
        for _ in 0..batch {
            let edge = pending[n % count].next().expect("an event left");
            let stamp = &mut messages[n % count];
            *stamp = write.apply_edge(*stamp, edge.clone(), &flotilla_schema::NewChange::new("test", edge.at())).expect("edge");
            n += 1;
        }
        let committing = Instant::now();
        write.commit().expect("commit");
        commits.push(committing.elapsed().as_secs_f64() * 1e3);
        transactions.push(began.elapsed().as_secs_f64() * 1e3);
    }
    let seconds = start.elapsed().as_secs_f64();
    transactions.sort_by(f64::total_cmp);
    commits.sort_by(f64::total_cmp);
    let rate = n as f64 / seconds;
    let conn = Connection::open(store.file()).expect("the store's file");
    let entry: f64 = conn.query_row("SELECT avg(length(body)) FROM entry WHERE what = 'edge'", [], |row| row.get(0)).expect("entry size");
    format!(
        "| {batch:>5} | {n:>6} | {rate:>9.0} | {:>8.3} | {:>8.3} | {:>8.3} | {:>8.3} | {entry:>6.0} |",
        percentile(&transactions, 0.5),
        percentile(&transactions, 0.99),
        percentile(&commits, 0.5),
        percentile(&commits, 0.99),
    )
}

// Measurement, not a pass/fail behaviour: prints sustained events/s, per-transaction
// and commit latency per batch size and the mean edge entry size, to compare with WORKLOAD.md's
// 1,000 events/s sustained (~4,000 rows/s) and 10,000 events/s bursts and its log growth check.
#[test]
#[ignore = "load benchmark: run in release with --ignored --nocapture"]
fn bench_message_events() {
    let count = messages();
    let mut lines = vec![
        format!("{count} messages over {INBOXES} inboxes; each event, one engine edge through apply_edge: state move + log entry (one gate read in its arguments)"),
        "| batch | events | events/s | txn p50 ms | txn p99 ms | commit p50 ms | commit p99 ms | entry bytes |".to_owned(),
        "|---:|---:|---:|---:|---:|---:|---:|---:|".to_owned(),
    ];
    for (batch, events) in [(1, 5_000), (10, 20_000), (100, 20_000), (1_000, 20_000)] {
        // A batch never outgrows the messages, and a run is whole batches within their two events each.
        let batch = batch.min(count);
        lines.push(run(batch, (events * count / 10_000 / batch).max(1) * batch, count));
    }
    eprintln!("{}", lines.join("\n"));
}

// Measurement: how long a start takes for a log of messages each delivered and settled, replayed
// whole and then from a snapshot of it, and how long the snapshot takes.
#[test]
#[ignore = "load benchmark: run in release with --ignored --nocapture"]
fn bench_start() {
    let mut lines = vec![
        "| records | entries | replay ms | snapshot ms | start from it ms | file MiB |".to_owned(),
        "|---:|---:|---:|---:|---:|---:|".to_owned(),
    ];
    for count in [messages() / 10, messages()] {
        let mut store = store();
        let stamps = seed(&mut store, count);
        for (n, mut stamp) in stamps.into_iter().enumerate().collect::<Vec<_>>() {
            let mut write = store.write().expect("write");
            for edge in events(n) {
                stamp = write.apply_edge(stamp, edge.clone(), &flotilla_schema::NewChange::new("test", edge.at())).expect("edge");
            }
            write.commit().expect("commit");
        }
        let entries = store.read().expect("read").last_sequence(LOCAL).expect("position");
        let timed = |store: Store| {
            let began = Instant::now();
            let store = store.restarted(LOCAL, registry(), StoreOptions::default()).expect("restart");
            (store, began.elapsed().as_secs_f64() * 1e3)
        };
        let (store, replayed) = timed(store);
        let began = Instant::now();
        store.snapshot_now().expect("a snapshot");
        let saved = began.elapsed().as_secs_f64() * 1e3;
        let (store, started) = timed(store);
        let size = std::fs::metadata(store.file()).expect("the store's file").len() as f64 / f64::from(1 << 20);
        lines.push(format!("| {count} | {entries} | {replayed:.0} | {saved:.0} | {started:.0} | {size:.1} |"));
    }
    eprintln!("{}", lines.join("\n"));
}
