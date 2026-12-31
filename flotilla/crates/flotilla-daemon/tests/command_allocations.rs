//! #5962: what a command allocates counts for its own name, wherever it runs. Its own target: the
//! subscriber and the allocation counters are the whole process's. Each test asks its own commands.
#![cfg(unix)]

use std::sync::{Arc, Once};

use flotilla_config::{
    log_file::{DAEMON_LOG_DIRECTORY, DAEMON_LOG_FILE},
    ConfigStore,
};
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_daemon_testkit::server::{spawn_in_memory_request_mesh_unreplicated, HomedDaemon};
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::DaemonLogQuery, table::Row, Command, CommandAction, CommandValue, HostName, NodeId};
use flotilla_resources::{Host, HostSpec};
use flotilla_tracing::{allocations, SdkTracerProvider, TracerProvider as _};
use tracing::{info_span, Instrument};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

const LOGS: &str = "command query_daemon_logs";
const LINES: usize = 20_000;

/// A daemon whose log has [`LINES`] lines, and the bytes of them.
async fn host(name: &str) -> (HomedDaemon, usize) {
    let home = tempfile::tempdir().expect("home");
    std::fs::write(home.path().join("daemon.toml"), format!("machine_id = '{name}'\n")).expect("daemon.toml");
    let config = Arc::new(ConfigStore::with_base(home.path()));
    let directory = config.state_dir().as_path().join(DAEMON_LOG_DIRECTORY);
    std::fs::create_dir_all(&directory).expect("log directory");
    let line = r#"{"timestamp":"2026-01-01T00:00:00Z","level":"INFO","fields":{"message":"a pass"},"target":"flotilla_daemon::runtime"}"#;
    let log = format!("{line}\n").repeat(LINES);
    std::fs::write(directory.join(DAEMON_LOG_FILE), &log).expect("log");
    let daemon = InProcessDaemon::new(vec![], config, flotilla_discovery_testkit::fake_discovery(false), HostName::new(name)).await;
    (HomedDaemon::new(daemon, home), log.len())
}

/// Counts what each operation allocates, from the first test on.
fn count_operations() {
    static COUNTING: Once = Once::new();
    COUNTING.call_once(|| {
        let provider = SdkTracerProvider::builder().build();
        tracing_subscriber::registry()
            .with(allocations::layer())
            .with(flotilla_tracing::layer().with_tracer(provider.tracer("commands")))
            .init();
    });
}

/// How often `operation` has run, and the bytes it has allocated.
fn cost(operation: &str) -> (u64, u64) {
    let report = allocations::report();
    report.operations.iter().find(|line| line.operation == operation).map_or((0, 0), |line| (line.runs, line.allocated.bytes))
}

/// `flotilla logs` for the log of `node`: its lines, the runs it counted and the bytes.
async fn logs(client: &dyn DaemonHandle, node: Option<NodeId>, target: Option<&str>) -> (usize, u64, u64) {
    let query = DaemonLogQuery { since_seconds: None, level: None, target: target.map(str::to_owned) };
    let command = Command::builder().action(CommandAction::QueryDaemonLogs { query }).maybe_node_id(node).build();
    let before = cost(LOGS);
    // In a trace, as the CLI asks, so a call to another host carries one.
    let asked = client.execute_query(command, uuid::Uuid::new_v4()).instrument(info_span!("cli")).await;
    let after = cost(LOGS);
    let Ok(CommandValue::DaemonLogs { lines }) = asked else { panic!("{asked:?}") };
    (lines.len(), after.0 - before.0, after.1 - before.1)
}

// Behaviour: a daemon's log is read off the runtime, and what reading it allocates counts for the
// command that asked: in one run where the client's own host reads it, and by the same name where
// another host reads it for a call. A command that changes something has its own name too, and no
// figure is left under a name that covers every command.
#[tokio::test]
async fn a_command_s_allocations_count_for_its_name() {
    count_operations();
    let ((near, near_bytes), (far, _)) = (host("near").await, host("far").await);
    let far_node = far.node_id().clone();
    let mesh = spawn_in_memory_request_mesh_unreplicated(vec![near, far]).await.expect("mesh");
    let client = mesh.clients[0].as_ref();

    let (lines, runs, bytes) = logs(client, None, None).await;
    assert_eq!((lines, runs), (LINES, 1));
    assert!(bytes >= near_bytes as u64, "{bytes} bytes for a log of {near_bytes}");

    // None of its lines match, so there is only what reading each line allocates: far more than the
    // rest of the command.
    let (lines, _, here) = logs(client, None, Some("nothing")).await;
    assert_eq!(lines, 0);
    let (lines, _, there) = logs(client, Some(far_node), Some("nothing")).await;
    assert_eq!(lines, 0);
    assert!(here > 16 * LINES as u64 && there > here / 2, "{here} bytes to read a log here, {there} on another host");

    // Its answer is a run, and so is the work that goes on after it.
    let end = CommandAction::ConvoyEnd { namespace: None, name: "absent".into(), reason: None };
    let _ = client.execute(Command::builder().action(end).build()).await;
    assert!(cost("command convoy_end").0 > 0);
    for covers_all in ["client Execute", "commands", "answer", "execute_impl"] {
        assert_eq!(cost(covers_all), (0, 0), "{covers_all}");
    }
}

/// The bytes one fleet health answer allocates with `convoys` crews at work on a capped host.
async fn fleet_health_bytes(daemon: &TestDaemon) -> u64 {
    const HEALTH: &str = "command query_fleet_health";
    let before = cost(HEALTH);
    let answer = daemon.execute(CommandAction::QueryFleetHealth {}).await;
    assert!(matches!(answer, CommandValue::FleetHealth(_)), "{answer:?}");
    let after = cost(HEALTH);
    assert_eq!(after.0 - before.0, 1);
    after.1 - before.1
}

/// The most one more crew may add to a fleet health answer: under half of what reading its convoy
/// whole once takes.
const HEALTH_BYTES_A_CREW: u64 = 80 * 1024;

// Behaviour: a fleet health answer reads each convoy, vessel and environment in place, once: a crew
// more adds to it the little its counts take, on a host that declares a cap, whose free slots every
// live convoy counts against.
#[tokio::test(start_paused = true)]
async fn a_fleet_health_answer_reads_each_crew_in_place() {
    count_operations();
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 6000000").start().await;
    let host = daemon.list::<Host>().await.into_iter().next().expect("the local host");
    daemon.apply::<Host>(&host.metadata.name, HostSpec { max_vessels: Some(64), ..host.spec.clone() }).await;
    let mut bytes = Vec::new();
    for crews in [0, 4, 12] {
        while (daemon.counts().live_sessions as usize) < crews {
            let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
            let runs = |row: &Row| row["convoy"] == convoy.as_str() && row["state"] == "Realised";
            daemon.wait_row("its crew running", "terminal_session", "", runs).await;
        }
        fleet_health_bytes(&daemon).await;
        bytes.push((crews, fleet_health_bytes(&daemon).await));
    }
    let [(_, none), .., (crews, all)] = bytes[..] else { unreachable!("three measures") };
    assert!((all - none) / crews as u64 <= HEALTH_BYTES_A_CREW, "bytes by crews: {bytes:?}");
}
