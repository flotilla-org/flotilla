//! What each of the [`edges`](crate::edges) adds to a daemon: held and named, held and unnamed,
//! freed and kept, and allocated a second, while the same crews run and once they have ended.

use std::{
    collections::BTreeMap,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use flotilla_daemon::runtime::RuntimeOptions;
use flotilla_dummy_fleet::catalog::{self, CrewMix};
use flotilla_load_driver::FleetTarget;
use flotilla_protocol::commands::CommandValue;
use flotilla_resources::crew_sessions;
use flotilla_tracing::allocations::{report, Report};
use serde::{Deserialize, Serialize};

use crate::{
    count_operations, crews_of,
    edges::{NAMES, SETTING},
    env_or, record_held, trace_if_asked, write_held, InProcessFleet,
};

/// The file one run leaves its figures in.
const FIGURES: &str = "FLOTILLA_LOAD_EDGE_FIGURES";

/// What the process holds, in bytes. The allocation recording's own tables are left out.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Held {
    parts: BTreeMap<String, i64>,
    unnamed: i64,
    /// Freed, and not given back by the allocator.
    kept: i64,
}

impl Held {
    fn now() -> Self {
        let report = rigging_alloc::held::report();
        let unnamed = report.unclaimed().expect("counted");
        let parts = report.parts.into_iter().filter(|part| part.name != rigging_alloc::sampling::PART);
        Self { parts: parts.map(|part| (part.name, part.bytes)).collect(), unnamed, kept: kept() }
    }

    fn named(&self) -> i64 {
        self.parts.values().sum()
    }

    fn total(&self) -> i64 {
        self.named() + self.unnamed
    }

    /// The mean of `samples`, since what is held changes as work is done.
    fn mean(samples: &[Self]) -> Self {
        let mut mean = Self::default();
        for sample in samples {
            sample.parts.iter().for_each(|(part, bytes)| *mean.parts.entry(part.clone()).or_default() += bytes);
            mean.unnamed += sample.unnamed;
            mean.kept += sample.kept;
        }
        let of = samples.len() as i64;
        mean.parts.values_mut().for_each(|bytes| *bytes /= of);
        Self { unnamed: mean.unnamed / of, kept: mean.kept / of, ..mean }
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn kept() -> i64 {
    // Safety: reads the allocator's own counters.
    unsafe { libc::mallinfo2() }.fordblks as i64
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn kept() -> i64 {
    0
}

/// One run's figures.
#[derive(Debug, Serialize, Deserialize)]
struct Figures {
    crews: usize,
    /// Before any crew was asked for.
    before: Held,
    running: Held,
    after: Held,
    allocated: Allocated,
    /// What the edges did in all.
    did: BTreeMap<String, u64>,
}

/// What is allocated in a second.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Allocated {
    bytes: f64,
    allocations: f64,
    /// The bytes by operation, as `flotilla allocations` names them.
    by_operation: BTreeMap<String, f64>,
}

impl Allocated {
    fn between(before: &Report, after: &Report, seconds: f64) -> Self {
        let each = |after: u64, before: u64| after.saturating_sub(before) as f64 / seconds;
        let earlier = before.operations.iter().map(|of| (of.operation.as_str(), of.allocated.bytes)).collect::<BTreeMap<_, _>>();
        let more = after.operations.iter().map(|of| {
            let earlier = earlier.get(of.operation.as_str()).copied().unwrap_or_default();
            (of.operation.clone(), each(of.allocated.bytes, earlier))
        });
        let outside = ("in no operation".to_owned(), each(after.outside.bytes, before.outside.bytes));
        Self {
            bytes: each(after.total.bytes, before.total.bytes),
            allocations: each(after.total.allocations, before.total.allocations),
            by_operation: more.chain([outside]).filter(|(_, bytes)| *bytes > 0.0).collect(),
        }
    }
}

/// Samples what is held each second for `window`, and what is allocated over it.
async fn sampled(window: Duration) -> (Held, Allocated) {
    let (began, before) = (Instant::now(), report());
    let mut samples = Vec::new();
    while began.elapsed() < window {
        tokio::time::sleep(Duration::from_secs(1)).await;
        samples.push(Held::now());
    }
    let allocated = Allocated::between(&before, &report(), began.elapsed().as_secs_f64());
    (Held::mean(&samples), allocated)
}

/// Runs the crews with the edges chosen, then ends them.
async fn measured() -> Figures {
    match std::env::var_os("FLOTILLA_LOAD_TRACE") {
        Some(_) => trace_if_asked(),
        None => count_operations(),
    }
    // Where to write what is held by call stack, and whether once the crews have ended.
    let stacks = std::env::var("FLOTILLA_LOAD_REPORT").ok();
    let once_ended = env_or("FLOTILLA_LOAD_REPORT_ENDED", false);
    if stacks.is_some() {
        record_held();
    }
    let convoys = env_or("FLOTILLA_LOAD_RUNNING", 24usize);
    let seconds = |name: &str, default| Duration::from_secs(env_or(name, default));
    // Crews that go on exchanging turns until they are ended.
    let settings =
        format!("[dummy_fleet.agent]\nturn_delay_ms = {}\nlong_runner_turns = 100000\n", env_or("FLOTILLA_LOAD_TURN_DELAY_MS", 5_000u64));
    let options = RuntimeOptions { fulfilment_probe_interval: Duration::from_millis(500), ..RuntimeOptions::default() };
    let fleet = InProcessFleet::start(1, &settings, options).await;
    let (before, _) = sampled(Duration::from_secs(3)).await;
    let names = (0..convoys).map(|n| format!("edge-{n}")).collect::<Vec<_>>();
    let home = &fleet.homes[0];
    let daemon = &home.daemon;
    for name in &names {
        let start = catalog::dispatch(name, CrewMix::LongRunner.workflow_name(), &crews_of(0));
        let started = home.operator.execute(home.edges.dispatch(start)).await;
        assert!(matches!(started, Ok(CommandValue::ConvoyStarted { .. })), "start {name}: {started:?}");
    }
    let live = || {
        let sessions = crew_sessions::listed(daemon.lifecycle_reads().as_ref()).expect("the crews' sessions");
        let ours = sessions.iter().filter(|session| session.here() && session.launch().vessel().is_some());
        let ours = ours.filter(|session| session.is_agent() && !session.role().contains("supervisor"));
        (ours.clone().filter(|session| session.is_running()).count(), ours.count())
    };
    // The standing governor's crew is one more.
    let crews = 2 * convoys + 1;
    until(&fleet, "every crew runs", || live().0 >= crews).await;
    tokio::time::sleep(seconds("FLOTILLA_LOAD_SETTLE_SECS", 15)).await;
    let caught_up = tokio::time::timeout(Duration::from_secs(180), home.edges.caught_up(crews)).await;
    caught_up.expect("the transcripts' first part is shipped and read");
    let (running, allocated) = sampled(seconds("FLOTILLA_LOAD_WINDOW_SECS", 20)).await;
    assert_eq!(live().0, crews, "the crews ran throughout");
    if let Some(report) = stacks.clone().filter(|_| !once_ended) {
        write_held(report);
    }
    for name in &names {
        fleet.abandon(0, name, "the measurement is done").await.expect("abandoned");
    }
    until(&fleet, "every crew has ended", || live().1 <= 1).await;
    tokio::time::sleep(seconds("FLOTILLA_LOAD_ENDED_SECS", 10)).await;
    let did = home.edges.did();
    let (after, _) = sampled(Duration::from_secs(3)).await;
    if let Some(report) = stacks.filter(|_| once_ended) {
        write_held(report);
    }
    Figures { crews, before, running, after, allocated, did }
}

async fn until(fleet: &InProcessFleet, what: &str, done: impl Fn() -> bool) {
    let waited = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(env_or("FLOTILLA_LOAD_DEADLINE_SECS", 180)), waited).await;
    if waited.is_err() {
        panic!("waited too long until {what}:\n{}", fleet.stuck_report().await);
    }
}

fn mb(bytes: i64) -> String {
    format!("{:.1}", bytes as f64 / 1e6)
}

const HEAD: &str =
    "| Run | Named | Unnamed | Freed and kept | Allocated/s | Allocations/s | Still held after | Freed and kept after |\n|---|---:|---:|---:|---:|---:|---:|---:|";

/// A row of `figures`, less those of `plain` where it is given, in MB.
fn row(name: &str, figures: &Figures, plain: Option<&Figures>) -> String {
    let less = |of: &dyn Fn(&Figures) -> i64| mb(of(figures) - plain.map_or(0, of));
    let rate = figures.allocated.bytes - plain.map_or(0.0, |plain| plain.allocated.bytes);
    let blocks = figures.allocated.allocations - plain.map_or(0.0, |plain| plain.allocated.allocations);
    format!(
        "| {name} | {} | {} | {} | {:.1} | {blocks:.0} | {} | {} |",
        less(&|of| of.running.named()),
        less(&|of| of.running.unnamed),
        less(&|of| of.running.kept),
        rate / 1e6,
        less(&|of| of.after.total() - of.before.total()),
        less(&|of| of.after.kept),
    )
}

/// The parts that hold most more of what `figures` has than `plain` does, while the crews run.
fn parts(figures: &Figures, plain: &Figures) -> String {
    let of = |held: &Held, part: &str| held.parts.get(part).copied().unwrap_or_default();
    let mut added = figures.running.parts.iter().map(|(part, bytes)| (bytes - of(&plain.running, part), part)).collect::<Vec<_>>();
    added.sort();
    let added = added.iter().rev().take(5).filter(|(bytes, _)| *bytes > 50_000);
    added
        .map(|(bytes, part)| format!("{part} {}, {} after", mb(*bytes), mb(of(&figures.after, part) - of(&plain.after, part))))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The operations that allocate most more in `figures` than in `plain`, in MB a second.
fn operations(figures: &Figures, plain: &Figures) -> String {
    let of = |operation: &str| plain.allocated.by_operation.get(operation).copied().unwrap_or_default();
    let mut added = figures.allocated.by_operation.iter().map(|(name, bytes)| (bytes - of(name), name)).collect::<Vec<_>>();
    added.sort_by(|a, b| b.0.total_cmp(&a.0));
    added.iter().take(8).map(|(bytes, name)| format!("{name} {:.2}", bytes / 1e6)).collect::<Vec<_>>().join("; ")
}

/// With `FLOTILLA_LOAD_EDGES`, measures a run with those edges. Without it, runs two with none and
/// one with each, side by side in processes of their own, and prints what each edge adds.
/// `FLOTILLA_LOAD_RUNNING` is how many convoys of two crews run (24), `FLOTILLA_LOAD_WINDOW_SECS`
/// how long they are measured (20), after `FLOTILLA_LOAD_SETTLE_SECS` (15) and once what the
/// crews' transcripts began with has been shipped and read.
///
/// `FLOTILLA_LOAD_REPORT`, with `FLOTILLA_LOAD_EDGES`, names a file to write what is held to by call
/// stack: while the crews run, or with `FLOTILLA_LOAD_REPORT_ENDED=true` once they have ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "measurement: starts the dummy fleet"]
async fn load_edges() {
    let chosen = std::env::var(SETTING).unwrap_or_default();
    let file = std::env::var_os(FIGURES);
    if file.is_some() || !chosen.is_empty() {
        let figures = measured().await;
        match file {
            Some(file) => std::fs::write(file, serde_json::to_vec_pretty(&figures).expect("JSON")).expect("the figures"),
            None => println!(
                "{} crews, in MB:\n\n{HEAD}\n{}",
                figures.crews,
                row(&chosen, &figures, None) + &format!("\n\nIt did: {:?}", figures.did)
            ),
        }
        return;
    }
    let directory = tempfile::tempdir().expect("a directory");
    // Twice with none: how far two runs alike differ is how little an edge's figure can say.
    let runs = ["", ""].into_iter().chain(NAMES).enumerate().map(|(run, edge)| {
        let (figures, log) = (directory.path().join(format!("{run}.json")), directory.path().join(format!("{run}.log")));
        let output = std::fs::File::create(&log).expect("a log");
        let child = Command::new(std::env::current_exe().expect("this program"))
            .args(["edge_costs::load_edges", "--exact", "--ignored", "--nocapture"])
            .env(SETTING, edge)
            .env(FIGURES, &figures)
            .stdout(output.try_clone().expect("a log"))
            .stderr(output)
            .stdin(Stdio::null())
            .spawn()
            .expect("a run");
        (edge, Run(child), figures, log)
    });
    let mut plain = None;
    let mut told = Vec::new();
    for (edge, mut run, figures, log) in runs.collect::<Vec<_>>() {
        let ended = tokio::task::spawn_blocking(move || run.0.wait()).await.expect("waited").expect("a run's end");
        assert!(ended.success(), "the run with `{edge}` failed:\n{}", std::fs::read_to_string(log).unwrap_or_default());
        let figures: Figures = serde_json::from_slice(&std::fs::read(figures).expect("its figures")).expect("its figures");
        let Some(plain) = &plain else {
            println!("{} crews, in MB. The other rows are what each run adds to the first.\n\n{HEAD}", figures.crews);
            println!("{}", row("none", &figures, None));
            plain = Some(figures);
            continue;
        };
        if edge.is_empty() {
            println!("{}", row("none, again", &figures, Some(plain)));
            continue;
        }
        println!("{}", row(&format!("+ {edge}"), &figures, Some(plain)));
        told.push(format!(
            "\n{edge} did {:?}\n  holds more in: {}\n  allocates more a second in: {}",
            figures.did,
            parts(&figures, plain),
            operations(&figures, plain),
        ));
    }
    println!("{}", told.join("\n"));
}

/// Ended with the test, if that fails first.
struct Run(Child);

impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
