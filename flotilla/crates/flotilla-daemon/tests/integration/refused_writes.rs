//! A store that refuses every write for a while, as on a full disk, while what it is to record goes
//! on happening: each fact is recorded, and acted on, once the store takes writes again.

use std::time::Duration;

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::table::Row;

use crate::{text, vessel_providers::MINUTE};

/// A daemon's store that refuses every write until this is told to take them again.
struct Refusing(rusqlite::Connection);

impl Refusing {
    fn of(daemon: &TestDaemon) -> Self {
        let store = rusqlite::Connection::open(daemon.config_dir().join("engine.sqlite")).expect("open the daemon's store");
        store
            .execute_batch("CREATE TRIGGER refuse BEFORE INSERT ON entry BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END")
            .expect("the store refuses");
        Self(store)
    }

    fn take_again(self) {
        self.0.execute_batch("DROP TRIGGER refuse").expect("the store takes writes");
    }
}

/// A vessel vanishes while the store refuses writes, which it does for `refused`: how long after it
/// takes them again the crew runs in another.
async fn recovered_after(kind: &str, refused: Duration) -> Duration {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
    let working = |row: &Row| text(row, "convoy") == convoy && text(row, "activity") == "Working";
    daemon.wait_row("its crew at work", "agent_session", "", working).await;
    let running =
        |row: &Row| text(row, "state") == "Realised" && text(row, "resource.name").contains(convoy.split('#').next().expect("a name"));
    let first = daemon.wait_row("its vessel", "environment", "", running).await;
    let first = text(&first, "resource.name").to_owned();
    tokio::time::sleep(MINUTE).await;

    let refusing = Refusing::of(&daemon);
    assert!(daemon.vendor().vanish(&first));
    tokio::time::sleep(refused).await;
    refusing.take_again();
    let taken = tokio::time::Instant::now();
    let second = |row: &Row| running(row) && text(row, "resource.name") != first;
    let second = daemon.wait_row("another vessel", "environment", "", second).await;
    let second = text(&second, "resource.name");
    let aboard = |row: &Row| text(row, "state") == "Realised" && text(row, "environment") == second;
    daemon.wait_row("its crew aboard", "terminal_session", "", aboard).await;
    taken.elapsed()
}

/// The longest a write waits to be tried again, and a lost crew's relaunch.
const RECOVERS_WITHIN: Duration = Duration::from_secs(2 * 60);

// A vessel's end is told once. Told while the store took nothing, it is recorded once the store does,
// and the crew is launched again, as if the vessel had ended then. The hour is longer than the retries
// that stop at a limit go on.
#[tokio::test(start_paused = true)]
async fn a_crew_whose_vessel_vanishes_while_the_store_refuses_writes_is_launched_again_once_it_takes_them() {
    for kind in [DUMMY_FULFILMENT_KIND, DUMMY_CLOUD_FULFILMENT_KIND] {
        for refused in [Duration::from_secs(25), 60 * MINUTE] {
            let recovered = recovered_after(kind, refused).await;
            assert!(recovered < RECOVERS_WITHIN, "{kind}, refused for {refused:?}: recovered after {recovered:?}");
        }
    }
}
