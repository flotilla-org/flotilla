//! A project's convoys are admitted, numbered and homed at the project's home, whichever host a
//! start is typed at.

use std::time::Duration;

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{table::Row, CommandAction, CommandValue};
use flotilla_resources::{Convoy, ConvoyPhase, FulfilmentKind, Host, ResourceObject};

/// `there`, the Fleet project's home since its copy of the project is the earliest, and `here`,
/// trusting each other and each holding what the other has written.
async fn here_and_there() -> (TestDaemon, TestDaemon) {
    let there = TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).start().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let here = TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start().await;
    TestDaemon::trust(&here, &there).await;
    here.at_least(&there.written()).await;
    there.at_least(&here.written()).await;
    (here, there)
}

fn start(name: &str) -> CommandAction {
    catalog::dispatch(name, CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND)
}

fn started(value: &CommandValue) -> &str {
    match value {
        CommandValue::ConvoyStarted { name, .. } => name,
        other => panic!("start: {other:?}"),
    }
}

async fn abandon(home: &TestDaemon, name: &str) {
    let abandoned = home.execute(CommandAction::ConvoyAbandon { namespace: None, name: name.into(), reason: "next".into() }).await;
    assert!(!matches!(abandoned, CommandValue::Error { .. }), "abandon {name}: {abandoned:?}");
}

/// The convoy rows `daemon` holds of role `role`, of every home.
async fn convoys(daemon: &TestDaemon, role: &str) -> Vec<Row> {
    daemon.rows("convoy", "").await.into_iter().filter(|row| row["role"] == role).collect()
}

fn home_of(row: &Row) -> &str {
    row["resource.home"].as_str().expect("a convoy row names its home")
}

#[tokio::test(start_paused = true)]
async fn starts_of_one_role_at_two_homes_at_once_leave_one_open_convoy_at_the_projects_home() {
    let (here, there) = here_and_there().await;
    let (at_here, at_there) = tokio::join!(here.execute(start("shared")), there.execute(start("shared")));
    for outcome in [&at_here, &at_there] {
        assert!(matches!(outcome, CommandValue::ConvoyStarted { .. } | CommandValue::Error { .. }), "{outcome:?}");
    }
    let open: Vec<_> = convoys(&there, "shared").await.into_iter().filter(|row| row["state"] == "Open").collect();
    assert_eq!(open.len(), 1, "one open convoy of the role: {open:#?}");
    assert_eq!(home_of(&open[0]), there.home(), "homed at the project's home");
}

#[tokio::test(start_paused = true)]
async fn launches_of_one_name_from_two_homes_take_distinct_increasing_numbers() {
    let (here, there) = here_and_there().await;
    let mut numbers = Vec::new();
    for daemon in [&here, &there, &here, &there] {
        let name = started(&daemon.execute(start("relay")).await).to_owned();
        let open: Vec<_> = convoys(&there, "relay").await.into_iter().filter(|row| row["state"] == "Open").collect();
        let [launch] = open.as_slice() else { panic!("one open launch of {name} at the project's home: {open:#?}") };
        numbers.push(launch["launch"].as_u64().expect("a launch number"));
        abandon(&there, &name).await;
    }
    assert!(numbers.windows(2).all(|pair| pair[0] < pair[1]), "launch numbers increase in launch order: {numbers:?}");
}

/// A start of `name` whose vessels the project's home, `there`, places on `here`'s host, through a kind `here` declares.
async fn placed_here(here: &TestDaemon, there: &TestDaemon, name: &str) -> CommandAction {
    let own = here.get::<FulfilmentKind>(DUMMY_FULFILMENT_KIND).await.expect("here's own kind");
    here.apply::<FulfilmentKind>("on-here", catalog::fulfilment_kind(&own.spec.host_ref)).await;
    there
        .wait("here's host probed for the kind", |host: &ResourceObject<Host>| {
            host.metadata.name == own.spec.host_ref
                && host
                    .status
                    .as_ref()
                    .and_then(|status| status.fulfilment_facts.get("on-here"))
                    .is_some_and(|facts| !facts.harnesses.is_empty())
        })
        .await;
    catalog::dispatch(name, CrewMix::Coder.workflow_name(), "on-here")
}

#[tokio::test(start_paused = true)]
async fn a_start_waits_while_the_projects_home_is_down_and_is_admitted_there_once_it_is_back() {
    let (here, there) = here_and_there().await;
    let there_home = there.home();
    let patient = placed_here(&here, &there, "patient").await;
    let stopped = there.stop().await;
    let here = std::sync::Arc::new(here);
    let pending = tokio::spawn({
        let here = std::sync::Arc::clone(&here);
        async move { here.execute(patient).await }
    });
    // Longer than the home holds the heartbeat of here's host fresh: once back, it hears from here
    // before it decides, and is not refused for evidence it has not received yet.
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert!(!pending.is_finished(), "the start neither fails nor is decided elsewhere while the home is down");
    assert!(convoys(&here, "patient").await.is_empty(), "no convoy is opened here in the home's place");
    let there = stopped.start().await;
    started(&pending.await.expect("the start"));
    let open: Vec<_> = convoys(&there, "patient").await.into_iter().filter(|row| row["state"] == "Open").collect();
    let [convoy] = open.as_slice() else { panic!("one open convoy at the project's home: {open:#?}") };
    assert_eq!(home_of(convoy), there_home, "admitted at the project's home once it is back");
}

/// `there`, the project's home once the two link, and `here`, which opened `role`'s convoy while it
/// held only its own copy of the project: an open convoy homed away from the project's home, as
/// one admitted before every convoy met at the project's home is.
async fn open_away_from_the_home(role: &str) -> (TestDaemon, TestDaemon, String) {
    let there = TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).start().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let here = TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start().await;
    let name = started(&here.execute(start(role)).await).to_owned();
    TestDaemon::trust(&here, &there).await;
    here.at_least(&there.written()).await;
    there.at_least(&here.written()).await;
    let open: Vec<_> = convoys(&there, role).await.into_iter().filter(|row| row["state"] == "Open").collect();
    let [convoy] = open.as_slice() else { panic!("the convoy here is held at the project's home: {open:#?}") };
    assert_eq!(home_of(convoy), here.home(), "homed where it was opened");
    (here, there, name)
}

#[tokio::test(start_paused = true)]
async fn a_role_held_by_an_open_convoy_homed_away_from_the_projects_home_is_refused_there() {
    let (_here, there, _) = open_away_from_the_home("elder").await;
    let refused = there.execute(start("elder")).await;
    let CommandValue::Error { message } = &refused else { panic!("a second open convoy of the role: {refused:?}") };
    assert!(message.contains("already exists"), "{message}");
    let open: Vec<_> = convoys(&there, "elder").await.into_iter().filter(|row| row["state"] == "Open").collect();
    assert_eq!(open.len(), 1, "one open convoy of the role: {open:#?}");
}

#[tokio::test(start_paused = true)]
async fn a_role_address_verb_reaches_a_convoy_homed_away_from_the_projects_home() {
    let (here, there, _) = open_away_from_the_home("elder").await;
    let sockets = tempfile::Builder::new().prefix("vh-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = there.serve_socket(&socket);
    let subject = "project:fleet/convoy:elder";
    let (status, answer) =
        flotilla_daemon_testkit::front_door::invoke_verb(&socket, "convoy.abandon", subject, serde_json::json!({ "reason": "done" })).await;
    assert_eq!((status, &answer["outcomes"]), (200, &serde_json::json!([{ "subject": subject, "status": "done" }])), "{answer}");
    here.wait("abandoned at its home", |record: &ResourceObject<Convoy>| {
        record.spec.role == "elder" && record.status.as_ref().is_some_and(|status| status.phase == ConvoyPhase::Abandoned)
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_start_whose_projects_home_stays_down_is_refused_once_its_wait_runs_out() {
    let (here, there) = here_and_there().await;
    let _stopped = there.stop().await;
    let refused = here.execute(start("abandoned")).await;
    let CommandValue::Error { message } = &refused else { panic!("a start waiting past its deadline: {refused:?}") };
    assert!(message.contains("was not reached within 5 minutes, so nothing was started"), "{message}");
    assert!(convoys(&here, "abandoned").await.is_empty(), "nothing is opened in the home's place");
}

#[tokio::test(start_paused = true)]
async fn a_convoy_admitted_at_the_projects_home_runs_its_crew_on_the_host_its_vessels_are_placed_on() {
    let (here, there) = here_and_there().await;
    let travelled = placed_here(&here, &there, "travelled").await;
    started(&there.execute(travelled).await);
    here.wait("the crew here run its brief", |_: &ResourceObject<Convoy>| here.counts().crews_completed > 0).await;
    assert_eq!(there.counts().sessions_launched, 0, "the crew runs where its vessel is placed");
}
