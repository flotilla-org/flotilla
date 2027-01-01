//! A host's first start on the engine's log, over the store the build before it left (#5081).

use std::{collections::BTreeSet, path::Path};

use flotilla_daemon::store_inspection::{rehearse_move, StoreInspection};
use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_engine_store::store::{Store, EARLIER_FILE};
use flotilla_schema_sqlite_testkit::write_kind_tables;
use rusqlite::Connection;

use crate::{daemon_crashes::worked_once, later_build::store_file};

/// Leaves the stopped daemon under `dir` the store the build before the log would have: its records
/// in their kind tables, in the one file that build knew. Returns that file.
fn as_the_build_before(dir: &Path) -> std::path::PathBuf {
    let log = store_file(dir).expect("the engine's store");
    let earlier = log.with_file_name(EARLIER_FILE);
    std::fs::remove_file(&earlier).expect("the marker");
    let kinds = flotilla_provisioning::stored::decided_registry().expect("kinds");
    let store = Store::inspect(&log, kinds).expect("read the log");
    write_kind_tables(&store, || Connection::open(&earlier).expect("the earlier store"));
    drop(store);
    for suffix in ["", "-wal", "-shm"] {
        let file = log.with_file_name(format!("{}{suffix}", log.file_name().and_then(|name| name.to_str()).expect("its name")));
        if file.exists() {
            std::fs::remove_file(file).expect("no log is left");
        }
    }
    earlier
}

/// Every record of the store under `state`, as `flotilla store show` prints it. A change is told by
/// what wrote it, when and from what: its number is not kept with another home's record, and the
/// build before kept no one who asked for it.
fn shown(state: &Path) -> BTreeSet<String> {
    let mut printed = Vec::new();
    StoreInspection::open(state).expect("opens").show(None, &mut printed).expect("prints");
    let record = |line: &str| {
        let mut record: serde_json::Value = serde_json::from_str(line).expect("JSON");
        if let Some(why) = record["why"].as_object_mut() {
            why.remove("change");
            why.remove("by");
        }
        record.as_object_mut().expect("a record").remove("made_by");
        record.to_string()
    };
    String::from_utf8(printed).expect("UTF-8").lines().map(record).collect()
}

// Behaviour: a host stopped with one convoy landed and another's crew at work starts on the log its
// store moves to. A rehearsal over that store says how long each step took and that everything
// matches, names no record, and leaves the store as it was; what the store then holds is what it held; the
// crew at work finishes its convoy, which is worked once; and the store the build before left is
// kept beside a marker that build cannot open. A second start moves nothing.
#[tokio::test(start_paused = true)]
async fn a_host_moves_its_store_on_its_first_start_and_works_on() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 60_000").start().await;
    let landed = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    worked_once(&daemon, &landed).await;
    let working = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    daemon.wait_row("its crew at work", "agent_session", "", |row| crate::text(row, "convoy") == working).await;
    let dir = daemon.config_dir();
    let stopped = daemon.stop().await;
    let state = store_file(&dir).expect("the engine's store").parent().expect("the state directory").to_owned();
    let before = shown(&state);
    assert!(before.iter().any(|record| record.contains(&working)), "the convoy at work is held");
    let earlier = as_the_build_before(&dir);

    let bytes = std::fs::read(&earlier).expect("the store");
    let mut said = Vec::new();
    let elsewhere = tempfile::tempdir().expect("tempdir");
    rehearse_move(&earlier, &elsewhere.path().join("engine.sqlite"), &mut said).expect("the rehearsal passes");
    let said = String::from_utf8(said).expect("UTF-8");
    assert!(said.contains("every record and entry matches") && said.contains(" s\n"), "{said}");
    assert!(![&landed, &working].iter().any(|name| said.contains(*name)), "a rehearsal names no record: {said}");
    assert_eq!(std::fs::read(&earlier).expect("the store"), bytes, "a rehearsal writes nothing there");
    assert_eq!(shown(elsewhere.path()), before, "the log rehearsed holds what the store did");

    let daemon = stopped.start().await;
    let kept = state.join(format!("{EARLIER_FILE}.before-5081"));
    assert_eq!(std::fs::read(&kept).expect("the earlier store is kept"), bytes);
    let marker = Connection::open(&earlier).expect("the marker");
    let changes = marker.prepare("SELECT change FROM log").map(drop).expect_err("the build before looks for a change column");
    assert!(changes.to_string().contains("change"), "{changes}");
    worked_once(&daemon, &working).await;

    let daemon = daemon.restart().await;
    assert_eq!(std::fs::read(&kept).expect("the earlier store is kept"), bytes, "nothing is moved again");
    worked_once(&daemon, &working).await;
}
