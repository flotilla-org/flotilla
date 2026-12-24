//! The engine Convoy write path under load (#3587 layer 6): ignored by default.
//!
//! ```text
//! FLOTILLA_CONVOY_BENCH_N=1000 cargo test -p flotilla-engine-convoys --release --locked --test convoy_write_bench -- --ignored --nocapture
//! ```
//!
//! `FLOTILLA_CONVOY_BENCH_N` freshly bootstrapped convoys (default 1,000), admitted on the engine
//! at this home over a temp-file decided store (WAL, as the daemon opens it). Each has two crews,
//! a deliverer `coder` with `template/pr` and a `reviewer` with nothing.
//!
//! Per-event cost, each through [`ConvoyEngine`] and so including the mapping of its record and the
//! engine edges under one writer lock: admission, the crew's `Submit`, the observed `Keep` and
//! `Deliver`. Per-query cost: one keyed read of a convoy's record.
//!
//! The write path never lists: each step is a keyed engine read; peak memory is the process's
//! `VmHWM`.

use std::{collections::BTreeMap, sync::Arc, time::Instant};

use flotilla_engine_convoys::{convoy_engine::ConvoyEngine, convoy_records::EngineConvoyRecords, convoys::Convoys};
use flotilla_engine_convoys_testkit::{convoy, workflow};
use flotilla_engine_messages::awaiting::OpenAwaiting;
use flotilla_resources::{
    convoy::engine::{Actor, EngineConvoys},
    convoy_records::{ConvoyRecord, ConvoyRecords},
    promises::{PromiseKind, PromiseOperation, PromiseSource, Submission, SubmissionVerdict},
    ConvoySpec, CrewSource, CrewSpec, Forge, ReadResourceList, VesselRequirement, WorkflowSnapshot,
};
use flotilla_schema_sqlite::stream::Service;
use flotilla_store::ViewSnapshot;
use flotilla_store_testkit::{fixed_now, VirtualClock};

const NAMESPACE: &str = "flotilla";

fn template() -> WorkflowSnapshot {
    let crew = |role: &str, deliverer| {
        CrewSpec::builder().role(role.to_string()).source(CrewSource::Tool { command: "bench".into() }).deliverer(deliverer).build()
    };
    workflow(vec![VesselRequirement::builder().name("work".to_string()).crew(vec![crew("coder", true), crew("reviewer", false)]).build()])
}

fn peak_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| {
            text.lines().find_map(|line| line.strip_prefix("VmHWM:").map(|rest| rest.trim().trim_end_matches(" kB").trim().to_owned()))
        })
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

fn report(label: &str, started: Instant, events: usize) {
    let micros = started.elapsed().as_secs_f64() * 1e6 / events.max(1) as f64;
    println!("{label:>36}: {micros:>9.1} µs/event over {events} events");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "load benchmark; run explicitly with --ignored --nocapture"]
async fn convoy_write_path_at_the_ceiling() {
    let total: usize = std::env::var("FLOTILLA_CONVOY_BENCH_N").ok().and_then(|value| value.parse().ok()).unwrap_or(1_000);
    let dir = tempfile::tempdir().expect("tempdir");
    let service = Arc::new(
        Service::open(&dir.path().join("decided.sqlite"), "home-a", flotilla_engine_store::registry().expect("registry")).expect("store"),
    );
    let convoys = Arc::new(Convoys::open("home-a", &service).expect("convoys"));
    // The built-in forges alone.
    let mut forges = ViewSnapshot::new(None);
    forges.insert::<Forge>(NAMESPACE, ReadResourceList { items: Vec::new() }).expect("forges");
    let engine = ConvoyEngine::new(Arc::clone(&convoys), forges.listed(), NAMESPACE, Arc::new(VirtualClock::new(fixed_now())));

    let stalls = OpenAwaiting::open(&service).expect("open awaiting");
    let records = EngineConvoyRecords::new("home-a", Arc::clone(&service), Arc::default(), stalls).expect("records");
    let mut local: Vec<ConvoyRecord> = (0..total)
        .map(|index| {
            let spec = ConvoySpec::builder().workflow_ref("w".to_string()).project_ref(format!("project-{}", index % 100)).build();
            ConvoyRecord { home: "home-a".into(), ..convoy(&format!("convoy-{index:05}"), spec, template()) }
        })
        .collect();

    let started = Instant::now();
    for convoy in &mut local {
        // Each convoy is admitted as its reserved launch, and read by it from then on.
        convoy.name = engine.reserve(&convoy.launch_of).await.expect("reserve");
        engine.admit_reserved(convoy, &[]).await.expect("admit");
    }
    report("admit", started, local.len());

    let submit = |number: usize| PromiseOperation::Submit {
        id: "template/pr".into(),
        kind: PromiseKind::Pr,
        source: PromiseSource::Crew,
        submission: Submission {
            reference: format!("cr/github.com/org/repo/{number}"),
            metadata: BTreeMap::new(),
            submitted_at: Some(fixed_now()),
            verdict: None,
        },
    };
    let started = Instant::now();
    for (number, convoy) in local.iter().enumerate() {
        engine.promise(convoy, "work", "coder", &submit(number + 1), Actor::Crew).await.expect("submit");
    }
    report("crew submit", started, local.len());

    let merged = PromiseOperation::Verdict {
        id: "template/pr".into(),
        reference: String::new(),
        submitted_at: Some(fixed_now()),
        verdict: SubmissionVerdict { accepted: true, who: "forge".into(), at: fixed_now(), why: "PR merged".into() },
    };
    let started = Instant::now();
    for convoy in &local {
        engine.promise(convoy, "work", "coder", &merged, Actor::Observer).await.expect("keep");
    }
    report("observed keep", started, local.len());

    let started = Instant::now();
    for convoy in &local {
        assert!(records.get(&convoy.name, None).expect("read").is_some(), "held");
    }
    report("read the convoy's record", started, local.len());

    let started = Instant::now();
    for convoy in &local {
        // The kept promise is a merged PR, so settlement delivers as merged.
        let evidence = flotilla_resources::convoy::engine::SettlementEvidence::after(engine.position().expect("position"));
        engine.deliver(convoy, "merged", &evidence).await.expect("deliver");
    }
    report("deliver", started, local.len());
    println!("{:>36}: {} KiB", "peak resident (VmHWM)", peak_kib());
}
