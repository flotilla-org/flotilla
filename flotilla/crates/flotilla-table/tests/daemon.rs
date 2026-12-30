#![cfg(unix)]
//! `flotilla-table`, which `flotilla table` runs, over a daemon's socket.

use std::process::{Command, Output};

use flotilla_daemon_testkit::daemon::TestDaemon;
use serde_json::Value;

/// `flotilla table --json <args>` on `daemon`'s host. The daemon answers while the blocking pool runs it.
async fn table(daemon: &TestDaemon, args: &[&str]) -> Vec<Value> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_flotilla-table"));
    command.arg("--socket").arg(daemon.main_socket()).arg("--json").args(args);
    let profile = std::env::var_os("LLVM_PROFILE_FILE").map(|profile| ("LLVM_PROFILE_FILE", profile));
    command.env_clear().env("HOME", daemon.main_socket().parent().expect("its directory")).envs(profile);
    let run = move || command.output().expect("flotilla-table runs");
    let Output { status, stdout, stderr } = tokio::task::spawn_blocking(run).await.expect("the CLI");
    assert!(status.success(), "{args:?}: {}", String::from_utf8_lossy(&stderr));
    serde_json::from_slice(&stdout).unwrap_or_else(|error| panic!("{args:?}: {error}: {}", String::from_utf8_lossy(&stdout)))
}

// Behaviour (#5845): every `.log` table the command lists opens, showing its kind's history from the
// newest entry back.
#[tokio::test(start_paused = true)]
async fn every_log_table_listed_opens() {
    let daemon = TestDaemon::builder().tender(true).start().await;
    let listed = table(&daemon, &[]).await;
    let logs: Vec<&str> = listed.iter().filter_map(|row| row["table"].as_str()).filter(|name| name.ends_with(".log")).collect();
    assert!(logs.contains(&"access_delivery.log") && logs.contains(&"convoy.log"), "{logs:?}");
    let mut entries = 0;
    for name in logs {
        let held = daemon.rows(name, "").await;
        let shown = table(&daemon, &[name]).await;
        let keys: Vec<_> = shown.iter().map(|row| (&row["home"], &row["sequence"])).collect();
        assert!(held.iter().all(|row| keys.contains(&(&row["home"], &row["sequence"]))), "{name}: {held:?} but {shown:?}");
        let times: Vec<&str> = shown.iter().map(|row| row["at"].as_str().expect("a time")).collect();
        assert!(times.windows(2).all(|pair| pair[0] >= pair[1]), "{name}: {times:?}");
        entries += shown.len();
    }
    assert!(entries > 0, "a daemon's start writes history");
}
