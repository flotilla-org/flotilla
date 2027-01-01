//! A standing role's ended convoys leave the fleet once a newer run replaces them, whichever home
//! either ran at and however the older one ended; the newest ended run stays until then. A run that
//! ended Failed is written to a stopped home's store, as the builds before a role relaunched its
//! crew in place ended one.

use std::time::Duration;

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_engine_convoys::convoys::Convoys;
use flotilla_engine_store::stream::Service;
use flotilla_protocol::{commands::CommandValue, CommandAction};
use flotilla_resources::{convoy_reads::ConvoyRead, ConvoyPhase, Project, ProjectRepositorySpec};
use flotilla_schema::Timestamp;
use flotilla_state_machines::{
    machines::convoy::{Abandon, AbandonCause},
    Ref,
};

use crate::{
    later_build::store_file,
    standing_roles::{catalog_repository, declare_roles, holds, role, rolled, standing_workflow, LONG_TURNS},
};

pub(crate) const WORKFLOW: &str = "governor-workflow";

pub(crate) async fn host(name: &str) -> TestDaemon {
    let daemon = TestDaemon::builder().agent(LONG_TURNS).settings(&format!("host_name = \"{name}\"\n")).tender(true).start().await;
    standing_workflow(&daemon, WORKFLOW).await;
    daemon
}

/// Declares the fleet project's governor at `daemon`, running `workflow`, as the host that reads
/// its git does.
pub(crate) async fn declare(daemon: &TestDaemon, workflow: &str) {
    let repository = catalog_repository(daemon).await;
    let mut project = daemon.get::<Project>("fleet").await.expect("project").spec;
    project.repositories = vec![ProjectRepositorySpec::builder().repo(repository.clone()).build()];
    daemon.apply::<Project>("fleet", project).await;
    declare_roles(daemon, "fleet", vec![role("governor", workflow, vec![repository])]).await;
}

/// The role's run `daemon` holds in `phase` at `home`.
pub(crate) async fn run_at(daemon: &TestDaemon, home: &str, phase: ConvoyPhase) -> String {
    let run = daemon
        .wait_convoy("the role's run", |run: &ConvoyRead| holds(run, "fleet", "governor") && run.launch.home == home && run.phase == phase);
    run.await.launch.name
}

/// The role's runs in `daemon`'s listing, each by its name and home, with its phase.
fn listed(daemon: &TestDaemon) -> Vec<((String, String), ConvoyPhase)> {
    let runs = daemon.convoys().into_iter().filter(|run| holds(run, "fleet", "governor"));
    runs.map(|run| ((run.launch.name, run.launch.home), run.phase)).collect()
}

/// The role's runs in `daemon`'s listing that have not ended, when no ended one is listed.
fn only_open(daemon: &TestDaemon) -> Vec<(String, String)> {
    let listed = listed(daemon);
    assert!(listed.iter().all(|(_, phase)| !phase.is_terminal()), "{listed:?}");
    listed.into_iter().map(|(run, _)| run).collect()
}

/// Waits until `run` has left `daemon`'s listing.
async fn gone(daemon: &TestDaemon, run: &(String, String)) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10 * 60);
    while listed(daemon).iter().any(|(held, _)| held == run) {
        assert!(tokio::time::Instant::now() < deadline, "{run:?} never left {}: {:?}", daemon.host_name(), listed(daemon));
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn abandon(daemon: &TestDaemon, name: &str) -> CommandValue {
    daemon.execute(CommandAction::ConvoyAbandon { namespace: None, name: name.into(), reason: "next".into() }).await
}

/// `daemon` restarted, its run `name` ended Failed while it was stopped.
async fn failed_while_stopped(daemon: TestDaemon, name: &str) -> TestDaemon {
    let (dir, home) = (daemon.config_dir(), daemon.home());
    let stopped = daemon.stop().await;
    let kinds = flotilla_provisioning::stored::decided_registry().expect("kinds");
    let store = store_file(&dir).expect("the engine's store");
    let service = std::sync::Arc::new(Service::open(&store, &home, kinds).expect("open the store"));
    let ended = Convoys::open(&home, &service).expect("the home's convoys").edit(
        name,
        Timestamp::from_datetime(&flotilla_resources::clock::now()),
        |_, world| {
            world.authority.put(&Ref::new("fail"), true);
            let reason = "work failed".into();
            Ok((vec![Abandon { cause: AbandonCause::Failed, reason, authority: Ref::new("fail") }.into()], ()))
        },
    );
    ended.expect("the run ends Failed");
    drop(service);
    stopped.start().await
}

/// The role's home moves: `here` admitted its run while it held only its own copy of the project,
/// and `there`, whose copy is the earlier, is the project's home once the two link. Returns both
/// and that run.
async fn moved_home() -> (TestDaemon, TestDaemon, (String, String)) {
    let there = host("there").await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let here = host("here").await;
    declare(&here, WORKFLOW).await;
    let run = (run_at(&here, &here.home(), ConvoyPhase::Active).await, here.home());
    TestDaemon::trust(&here, &there).await;
    here.at_least(&there.written()).await;
    there.at_least(&here.written()).await;
    assert_eq!(run_at(&there, &here.home(), ConvoyPhase::Active).await, run.0, "the run stays where it was admitted");
    (here, there, run)
}

// Behaviour: an abandoned run leaves every listing once its role runs at another home, though the home
// it ran at never counts its end.
#[tokio::test(start_paused = true)]
async fn a_role_that_moved_home_lets_its_abandoned_run_go_once_it_runs_there() {
    let (here, there, old) = moved_home().await;
    let abandoned = abandon(&here, &old.0).await;
    assert!(!matches!(abandoned, CommandValue::Error { .. }), "{abandoned:?}");
    there.at_least(&here.written()).await;
    // It stays ended until its entry changes, which opens the role at its project's home.
    standing_workflow(&there, "governor-workflow-next").await;
    declare(&there, "governor-workflow-next").await;
    let new = (run_at(&there, &there.home(), ConvoyPhase::Active).await, there.home());
    for daemon in [&here, &there] {
        gone(daemon, &old).await;
        assert_eq!(only_open(daemon), std::slice::from_ref(&new), "the current run stays at {}", daemon.host_name());
    }
}

// Behaviour: two homes that each admitted a run before they knew of each other keep the earlier. The
// later, abandoned though it was admitted last, leaves while the earlier one runs on.
#[tokio::test(start_paused = true)]
async fn a_run_superseded_by_an_earlier_one_leaves_while_that_one_runs() {
    let there = host("there").await;
    declare(&there, WORKFLOW).await;
    let kept = (run_at(&there, &there.home(), ConvoyPhase::Active).await, there.home());
    tokio::time::advance(Duration::from_secs(1)).await;
    let here = host("here").await;
    // More writes number this home's run apart from the other's, however each host's own fell in
    // with them: a checkout names its holder without its home, so the running run's would hold a
    // namesake too.
    for unused in 0..8 {
        standing_workflow(&here, &format!("unused-{unused}")).await;
    }
    declare(&here, WORKFLOW).await;
    let later = (run_at(&here, &here.home(), ConvoyPhase::Active).await, here.home());
    assert_ne!(kept.0, later.0);
    TestDaemon::trust(&here, &there).await;
    here.at_least(&there.written()).await;
    there.at_least(&here.written()).await;
    for daemon in [&here, &there] {
        gone(daemon, &later).await;
        assert_eq!(only_open(daemon), std::slice::from_ref(&kept), "at {}", daemon.host_name());
    }
}

// Behaviour: a failed run nothing has replaced stays listed, and an abandon of it, by command or by
// verb, is refused and changes nothing. A newer run of the role releases it.
#[tokio::test(start_paused = true)]
async fn a_failed_run_stays_and_refuses_abandon_until_a_newer_run_replaces_it() {
    let fleet = host("fleet").await;
    declare(&fleet, WORKFLOW).await;
    let run = (run_at(&fleet, &fleet.home(), ConvoyPhase::Active).await, fleet.home());
    let fleet = failed_while_stopped(fleet, &run.0).await;
    let failed = [(run.clone(), ConvoyPhase::Failed)];
    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    assert_eq!(listed(&fleet), failed, "it stays ended while git declares the same of it");

    let refused = "has already ended (failed: work failed); there is nothing to abandon";
    let CommandValue::Error { message } = abandon(&fleet, &run.0).await else { panic!("abandon of an ended run is refused") };
    assert!(message.contains(&run.0) && message.contains(refused), "{message}");
    let sockets = tempfile::Builder::new().prefix("vh-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let serving = fleet.serve_socket(&socket);
    let number = run.0.rsplit('#').next().expect("a launch is numbered");
    let subject = format!("project:fleet/convoy:governor%23{number}");
    let params = serde_json::json!({ "reason": "done" });
    let (_, answer) = flotilla_daemon_testkit::front_door::invoke_verb(&socket, "convoy.abandon", &subject, params).await;
    let outcome = &answer["outcomes"][0];
    assert_eq!(outcome["status"], "refused", "{answer}");
    assert!(outcome["reason"].as_str().is_some_and(|reason| reason.contains(refused)), "{answer}");
    drop(serving);
    assert_eq!(listed(&fleet), failed, "a refused abandon changes nothing");

    let opened = rolled(&fleet, &run.0).await;
    assert!(opened.contains("opened again as convoy"), "{opened}");
    let new = (run_at(&fleet, &fleet.home(), ConvoyPhase::Active).await, fleet.home());
    gone(&fleet, &run).await;
    assert_eq!(only_open(&fleet), [new]);
}

// Behaviour: a role no longer declared will have no newer run, so its last ended one leaves.
#[tokio::test(start_paused = true)]
async fn a_failed_run_leaves_once_its_role_is_no_longer_declared() {
    let fleet = host("fleet").await;
    declare(&fleet, WORKFLOW).await;
    let run = (run_at(&fleet, &fleet.home(), ConvoyPhase::Active).await, fleet.home());
    let fleet = failed_while_stopped(fleet, &run.0).await;
    // Its teardown has settled, so only the declaration's withdrawal is left to release it.
    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    assert_eq!(listed(&fleet), [(run.clone(), ConvoyPhase::Failed)]);
    declare_roles(&fleet, "fleet", Vec::new()).await;
    gone(&fleet, &run).await;
}

// Behaviour: a role removed from git while the run a person ended is still releasing stays removed.
// The run leaves once its last checkout does, and the same entry declared again before then opens
// another.
#[tokio::test(start_paused = true)]
async fn an_ended_run_still_releasing_leaves_once_its_role_is_no_longer_declared() {
    for again in [false, true] {
        let fleet = TestDaemon::builder().agent(LONG_TURNS).vcs("failed_removals = 3").start().await;
        standing_workflow(&fleet, WORKFLOW).await;
        declare(&fleet, WORKFLOW).await;
        let run = (run_at(&fleet, &fleet.home(), ConvoyPhase::Active).await, fleet.home());
        // It is Active before its checkout is made, and one abandoned by then has nothing to remove.
        fleet.wait_row("its checkout realised", "checkout", "", |row| row["state"] == "Realised").await;
        let ended = abandon(&fleet, &run.0).await;
        assert!(!matches!(ended, CommandValue::Error { .. }), "{ended:?}");
        declare_roles(&fleet, "fleet", Vec::new()).await;
        assert_eq!(listed(&fleet), [(run.clone(), ConvoyPhase::Abandoned)], "its checkout still holds it");
        if again {
            declare(&fleet, WORKFLOW).await;
            assert_ne!(run_at(&fleet, &fleet.home(), ConvoyPhase::Active).await, run.0);
        }
        gone(&fleet, &run).await;
    }
}
