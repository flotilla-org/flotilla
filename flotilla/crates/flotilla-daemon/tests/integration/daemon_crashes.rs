//! A daemon killed partway through its work, and started again over what it had written (#5382).
//! [`TestDaemon::crash`] says what its crash is, and what a real kill would show that it does not.
//! Each write the daemon reported done is still there, and the work goes on where it was: each
//! convoy finishes with the one vessel, session and change request it would have had.

use std::time::Duration;

use flotilla_daemon_testkit::{daemon::TestDaemon, disk::Held};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{table::Row, CommandValue};
use flotilla_resources::WorkflowTemplate;
use flotilla_schema::{Token, Tokens};

use crate::text;

/// The kinds a convoy's work is written in.
const KINDS: [&str; 9] =
    ["convoy", "vessel", "clone", "checkout", "environment", "terminal_session", "agent_session", "message", "change_request"];

/// Every entry `daemon` reads of its log of `kind`.
async fn log(daemon: &TestDaemon, kind: &str) -> Vec<Row> {
    daemon.rows(&format!("{kind}.log"), "").await
}

/// Kills `daemon` and starts it again, checking that every entry it had shown a reader is there.
async fn crash(daemon: TestDaemon) -> TestDaemon {
    let mut shown = Vec::new();
    for kind in KINDS {
        shown.push((kind, log(&daemon, kind).await));
    }
    let daemon = daemon.crash().await.start().await;
    for (kind, entries) in shown {
        let held = log(&daemon, kind).await;
        for entry in entries {
            assert!(held.contains(&entry), "a {kind} entry read before the crash is gone: {entry:?}");
        }
    }
    daemon
}

/// Dispatches a coder's convoy for `role`, as the operator's CLI sends it.
async fn dispatch(daemon: &TestDaemon, role: &str) -> String {
    let started = daemon.execute(catalog::dispatch(role, CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND)).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "dispatch {role}: {started:?}");
    daemon.convoy_of(role).launch.name
}

/// The records of `kind` made for convoy `name`: how many its log creates.
fn made(entries: &[Row], name: &str) -> usize {
    let convoy = name.split('#').next().expect("a launch's name");
    entries.iter().filter(|entry| entry["from"].is_null() && entry["edge"].is_null() && text(entry, "name").contains(convoy)).count()
}

/// Waits until convoy `name`, of one coder, has delivered and retired, and checks that it was
/// worked once: one vessel, in one environment, holding one checkout and one crew session.
pub async fn worked_once(daemon: &TestDaemon, name: &str) {
    daemon.wait_logged("convoy", name, "Delivered").await;
    daemon.wait_logged("convoy", name, "Retired").await;
    for kind in ["convoy", "vessel", "environment", "checkout", "terminal_session", "agent_session"] {
        assert_eq!(made(&log(daemon, kind).await, name), 1, "{kind} records made for {name}");
    }
}

/// Checks that `daemon`'s fleet did the work of `convoys` coders' convoys once each, and holds none
/// of it still.
fn fleet_worked_once(daemon: &TestDaemon, convoys: u64) {
    let counts = daemon.counts();
    assert_eq!(
        (counts.environments_provisioned, counts.sessions_launched, counts.change_requests_opened, counts.crews_completed),
        (convoys, convoys, convoys, convoys),
        "each convoy's environment, session, change request and completion: {counts:?}"
    );
    assert_eq!((counts.live_environments, counts.live_sessions), (0, 0), "left running: {counts:?}");
}

/// A daemon whose crews take a second over a turn.
async fn daemon() -> TestDaemon {
    TestDaemon::builder().agent("turn_delay_ms = 1000").start().await
}

// Killed at entries of its log from the first an admission writes until its crew works. A dispatch
// the operator had no answer to is sent again only when the daemon started again holds no convoy
// for it, as an operator looks before asking again.
#[tokio::test(start_paused = true)]
async fn a_daemon_killed_while_it_admits_a_convoy_admits_it_once() {
    let mut daemon = daemon().await;
    let points = [1, 4, 8, 12, 16, 24, 32];
    for entries in points {
        let role = format!("admitted-{entries}");
        // The operator's last write, so that what follows it is this admission's.
        daemon.apply::<WorkflowTemplate>("mark", CrewMix::Coder.workflow(entries)).await;
        let reach: Tokens = daemon.written().iter().map(|token| Token::new(token.home, token.position + u64::from(entries))).collect();
        let answered = tokio::select! {
            biased;
            () = daemon.at_least(&reach) => false,
            started = daemon.execute(catalog::dispatch(&role, CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND)) => {
                assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
                true
            }
        };
        if answered {
            daemon.at_least(&reach).await;
        }
        daemon = daemon.crash().await.start().await;
        let held = daemon.every_convoy().await.into_iter().find(|convoy| convoy.role() == role);
        assert!(held.is_some() || !answered, "{role} was answered as started, and is gone");
        let name = match held {
            Some(convoy) => convoy.launch.name,
            None => dispatch(&daemon, &role).await,
        };
        worked_once(&daemon, &name).await;
    }
    fleet_worked_once(&daemon, points.len() as u64);
}

// A write is still there once its writer has been told it is done, though the daemon is killed at
// that moment: nothing runs between the answer and the kill.
#[tokio::test(start_paused = true)]
async fn a_daemon_killed_as_it_answers_a_write_holds_it() {
    let mut daemon = daemon().await;
    for turn in 0..8 {
        let role = format!("answered-{turn}");
        let started = daemon.execute(catalog::dispatch(&role, CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND)).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
        daemon = daemon.crash().await.start().await;
        let held = daemon.every_convoy().await;
        assert!(held.iter().any(|convoy| convoy.role() == role), "{role} was answered as started, and is gone");
    }
}

/// A record's state, as its stored code.
const REALISED: &str = "Text(\"rl\")";
const RELEASING: &str = "Text(\"rg\")";
const GONE: &str = "Text(\"go\")";
const DELIVERED: &str = "Text(\"de\")";

/// Kills a daemon at each of `points` in the life of a convoy of its own: a record of a kind, whose
/// name holds the convoy's, reaches a state, and so many more entries are written. Each convoy
/// finishes, worked once.
///
/// The records are read again at each commit, and the kill follows the reading at once, with
/// nothing run in between. A release whose end was committed by then has been passed, and the
/// daemon dies there.
async fn killed_as(points: &[(&str, &str, u64)]) {
    let mut daemon = daemon().await;
    let home = daemon.home();
    for (turn, (kind, state, more)) in points.iter().enumerate() {
        let name = dispatch(&daemon, &format!("killed-{turn}")).await;
        let convoy = name.split('#').next().expect("a launch's name").to_owned();
        let past = |at: u64| Tokens::from_iter([Token::new(home.as_str(), at)]);
        let mut held = daemon.records();
        let reached = |held: &Held| {
            held.records.iter().any(|((_, of, name), record)| {
                of == kind && name.contains(&convoy) && (record.contains(state) || (*state == RELEASING && record.contains(GONE)))
            })
        };
        while !reached(&held) {
            daemon.at_least(&past(held.through[&home] + 1)).await;
            held = daemon.records();
        }
        if *more > 0 {
            daemon.at_least(&past(held.through[&home] + more)).await;
            held = daemon.records();
        }
        daemon = daemon.crash().await.start().await;
        assert!(daemon.records().through[&home] >= held.through[&home], "entries read before the crash are gone");
        worked_once(&daemon, &name).await;
    }
    fleet_worked_once(&daemon, points.len() as u64);
}

// Killed as the convoy's vessel is made, its crew launched, and while the crew takes its turn.
#[tokio::test(start_paused = true)]
async fn a_daemon_killed_while_a_crew_works_finishes_its_convoy() {
    killed_as(&[("Checkout", REALISED, 0), ("Environment", REALISED, 0), ("Vessel", REALISED, 0), ("TerminalSession", REALISED, 0)]).await;
}

// Killed while the change request is open, and as it has merged and the convoy delivers.
#[tokio::test(start_paused = true)]
async fn a_daemon_killed_while_its_convoy_lands_lands_it() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 1000").change_request("merge_after_ms = 60000").start().await;
    let name = dispatch(&daemon, "open").await;
    daemon.wait_row("its open change request", "change_request", "", |row| row["state"].as_str() == Some("Open")).await;
    let daemon = crash(daemon).await;
    tokio::time::sleep(Duration::from_secs(20)).await;
    let daemon = crash(daemon).await;
    worked_once(&daemon, &name).await;
    fleet_worked_once(&daemon, 1);
    killed_as(&[("Convoy", DELIVERED, 0)]).await;
}

// Killed as each thing the convoy held is let go of, and a little after.
#[tokio::test(start_paused = true)]
async fn a_daemon_killed_while_it_tears_a_convoy_down_finishes_the_teardown() {
    killed_as(&[
        ("TerminalSession", RELEASING, 0),
        ("TerminalSession", RELEASING, 2),
        ("Checkout", RELEASING, 0),
        ("Vessel", GONE, 0),
        ("Environment", RELEASING, 0),
        ("Environment", RELEASING, 1),
    ])
    .await;
}
