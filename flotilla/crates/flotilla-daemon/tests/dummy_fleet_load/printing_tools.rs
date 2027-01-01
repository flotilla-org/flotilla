//! What flotillad spends on tool terminals whose programs print (#6148): its share of one core, and
//! what it reads, by who reads it.
//!
//! ```sh
//! FLOTILLA_LOAD_EDGES=terminals FLOTILLA_LOAD_RUNNING=24 FLOTILLA_LOAD_PRINTING=12 \
//!   buck2 run -c flotilla.release=true //flotilla:flotilla-daemon-test-dummy_fleet_load -- printing_tools --ignored --nocapture
//! ```
//!
//! `FLOTILLA_LOAD_RUNNING` (24) standing convoys run, each an agent waiting for a turn and a tool in
//! one vessel. `FLOTILLA_LOAD_PRINTING` (all) of the tools print a line a second, told over a Cleat
//! daemon's socket. With `FLOTILLA_LOAD_STALLED=true` each agent has asked a question nobody answers,
//! as one left idle has, and its stall waits for a person. After `FLOTILLA_LOAD_SETTLE_SECS` (10) it measures `FLOTILLA_LOAD_WINDOW_SECS` (20).

use std::{collections::BTreeMap, time::Duration};

use flotilla_daemon::runtime::RuntimeOptions;
use flotilla_dummy_fleet::{catalog, CrewScript, DUMMY_PRINTS};
use flotilla_protocol::{commands::CommandValue, CommandAction};
use flotilla_resources::{convoy_reads, crew_sessions, CrewSource, CrewSpec, SupervisionTarget};
use flotilla_store::load_metrics::{callers, KindReadCounts, ReadCounts};

use crate::{as_flotillad, crews_of, edge_costs::until, edges::Edges, env_or, InProcessFleet, NAMESPACE};

/// The processor time this process has used, which Linux tells in hundredths of a second.
fn processor() -> Duration {
    let stat = std::fs::read_to_string("/proc/self/stat").expect("this process's times");
    // The fields after the command's name, which may itself hold spaces.
    let fields: Vec<_> = stat.rsplit_once(')').expect("a command").1.split_whitespace().collect();
    Duration::from_millis([11, 12].into_iter().map(|field: usize| fields[field].parse::<u64>().expect("a time") * 10).sum())
}

fn reads(counts: &KindReadCounts) -> u64 {
    counts.keyed + counts.index + counts.whole_kind
}

/// Every caller's reads, the controllers' among them.
fn read_by(fleet: &InProcessFleet) -> BTreeMap<String, u64> {
    let sum = |counts: &ReadCounts| counts.values().map(reads).sum();
    let mut by: BTreeMap<String, u64> = callers().iter().map(|(name, counts)| (name.clone(), sum(counts))).collect();
    for (kind, controller) in fleet.homes[0].runtime.controller_metrics.snapshot() {
        by.insert(format!("{kind} controller"), sum(&controller.reads));
        by.insert(format!("{kind} controller's watches"), sum(&controller.watch_reads));
    }
    by
}

#[test]
#[ignore = "measurement: starts the dummy fleet"]
fn printing_tools() {
    as_flotillad(printing_tools_run());
}

async fn printing_tools_run() {
    let convoys = env_or("FLOTILLA_LOAD_RUNNING", 24usize);
    let printing = env_or("FLOTILLA_LOAD_PRINTING", convoys);
    let seconds = |name: &str, default| Duration::from_secs(env_or(name, default));
    let fleet = InProcessFleet::start(1, "", RuntimeOptions::default()).await;
    let home = &fleet.homes[0];
    assert!(Edges::chosen().terminals, "run with FLOTILLA_LOAD_EDGES=terminals");
    let stalled = env_or("FLOTILLA_LOAD_STALLED", false);
    let script = if stalled { CrewScript::Reporter { ask: Some("Which-way?".into()) } } else { CrewScript::Supervisor };
    let mut workflow = catalog::governor_workflow_running(script);
    workflow.supervision = Some(vec![SupervisionTarget::Address { address: "person:operator".into() }]);
    for (name, command) in [("printing", DUMMY_PRINTS), ("quiet", "sleep infinity")] {
        let mut workflow = workflow.clone();
        workflow.roles.push(CrewSpec::builder().role("tool".into()).source(CrewSource::Tool { command: command.into() }).build());
        let document = serde_json::json!({
            "apiVersion": "flotilla.work/v1", "kind": "WorkflowTemplate",
            "metadata": { "name": name, "namespace": NAMESPACE }, "spec": workflow,
        });
        let applied = home.operator.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
        assert!(matches!(applied, Ok(CommandValue::ResourceObject(_))), "apply the workflow: {applied:?}");
    }
    for n in 0..convoys {
        let workflow = if n < printing { "printing" } else { "quiet" };
        let started = home.operator.execute(catalog::dispatch(&format!("running-{n}"), workflow, &crews_of(0))).await;
        assert!(matches!(started, Ok(CommandValue::ConvoyStarted { .. })), "start {n}: {started:?}");
    }
    let tools = || {
        let sessions = crew_sessions::listed(home.daemon.lifecycle_reads().as_ref()).expect("the sessions");
        sessions.iter().filter(|session| session.is_running() && !session.is_agent()).count()
    };
    until(&fleet, "every tool runs", || tools() == convoys).await;
    let stalls = || {
        let held = convoy_reads::live(home.daemon.lifecycle_reads().as_ref()).expect("the convoys").convoys;
        held.iter().filter(|convoy| convoy.stalled().is_some()).count()
    };
    until(&fleet, "every stall is noted", || !stalled || stalls() == convoys).await;
    tokio::time::sleep(seconds("FLOTILLA_LOAD_SETTLE_SECS", 10)).await;

    let observed = || {
        home.daemon
            .lifecycle_reads()
            .terminals(flotilla_resources::lifecycle_reads::TerminalsOnly::FOLLOWING)
            .expect("terminals")
            .observations()
            .changed()
    };
    let (began, used, before, changes) = (std::time::Instant::now(), processor(), read_by(&fleet), observed());
    tokio::time::sleep(seconds("FLOTILLA_LOAD_WINDOW_SECS", 20)).await;
    let (used, after, changes, took) = (processor() - used, read_by(&fleet), observed() - changes, began.elapsed().as_secs_f64());

    println!(
        "{convoys} crews, {} stalled, {printing} printing: {:.1}% of one core, {:.1} changed observations a second",
        stalls(),
        used.as_secs_f64() / took * 100.0,
        changes as f64 / took
    );
    let mut by: Vec<_> = after.iter().map(|(name, reads)| (reads - before.get(name).copied().unwrap_or_default(), name)).collect();
    by.sort();
    println!("reads a second: {:.0}", by.iter().map(|(reads, _)| reads).sum::<u64>() as f64 / took);
    for (reads, name) in by.iter().rev().filter(|(reads, _)| *reads > 0) {
        println!("  {:8.1} {name}", *reads as f64 / took);
    }
}
