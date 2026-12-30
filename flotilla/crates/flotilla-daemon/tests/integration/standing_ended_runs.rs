//! A standing role's ended runs leave the fleet once a newer run replaces them, whichever home
//! either ran at and however the older one ended; the newest ended run stays until then. A run that
//! ended Failed is written to a stopped home's store, as the builds before a role relaunched its
//! crew in place ended one.

use std::time::Duration;

use flotilla_charter::ops_entry::{MATERIALIZED_PROJECT_ANNOTATION, SOURCE_COMMIT_ANNOTATION, SOURCE_REPOSITORY_ANNOTATION};
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_engine_convoys::convoys::Convoys;
use flotilla_engine_store::stream::Service;
use flotilla_protocol::{commands::CommandValue, CommandAction, QueryId, ResultSet, StandingRoleHold, StandingRoleRow};
use flotilla_resources::{
    convoy_reads::ConvoyRead, ConvoyEnsure, ConvoyEnsureSpec, ConvoyPhase, Forge, Project, ProjectRepositorySpec, WorkflowTemplate,
};
use flotilla_schema::Timestamp;
use flotilla_state_machines::{
    machines::convoy::{Abandon, AbandonCause, SeatName},
    Ref,
};

use crate::{dummy_fleet::apply_annotated, later_build::store_file};

const ENSURE: &str = "standing-governor";
pub(crate) const WORKFLOW: &str = "governor-workflow";

pub(crate) async fn host(name: &str) -> TestDaemon {
    let daemon = TestDaemon::builder().settings(&format!("host_name = \"{name}\"\n")).tender(true).start().await;
    declare_workflow(&daemon, WORKFLOW).await;
    daemon
}

async fn declare_workflow(daemon: &TestDaemon, name: &str) {
    let mut standing = CrewMix::Coder.workflow(1_000);
    standing.exit = None;
    daemon.apply::<WorkflowTemplate>(name, standing).await;
}

/// Declares the fleet project's governor at `daemon`, running `workflow`, as project operations do.
pub(crate) async fn declare(daemon: &TestDaemon, workflow: &str) {
    let forge = catalog::forge(&daemon.get::<Forge>(catalog::DUMMY_FORGE_ID).await.expect("dummy forge").spec.https_url);
    let repository = catalog::repository(&forge).expect("repository").key();
    let mut project = daemon.get::<Project>("fleet").await.expect("project").spec;
    project.repositories = vec![ProjectRepositorySpec::builder().repo(repository.clone()).build()];
    daemon.apply::<Project>("fleet", project).await;
    let source = repository.to_string();
    let annotations = [
        (MATERIALIZED_PROJECT_ANNOTATION, "fleet"),
        (SOURCE_REPOSITORY_ANNOTATION, source.as_str()),
        (SOURCE_COMMIT_ANNOTATION, "fixture"),
    ];
    let ensure = ConvoyEnsureSpec::builder()
        .project_ref("fleet".into())
        .role("governor".into())
        .workflow_ref(workflow.into())
        .placement_policy(DUMMY_FULFILMENT_KIND.into())
        .repositories(vec![repository])
        .build();
    apply_annotated::<ConvoyEnsure>(daemon, ENSURE, &annotations, ensure).await;
}

/// The role's run `daemon` holds in `phase` at `home`.
pub(crate) async fn run_at(daemon: &TestDaemon, home: &str, phase: ConvoyPhase) -> String {
    let run = daemon.wait_convoy("the role's run", |run: &ConvoyRead| {
        run.launch.ensured_from() == Some(ENSURE) && run.launch.home == home && run.phase == phase
    });
    run.await.launch.name
}

/// The role's runs in `daemon`'s listing, each by its name and home, with its phase.
fn listed(daemon: &TestDaemon) -> Vec<((String, String), ConvoyPhase)> {
    let runs = daemon.convoys().into_iter().filter(|run| run.launch.ensured_from() == Some(ENSURE));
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
            let (by, reason) = (SeatName::new("operator", "controller"), "work failed".into());
            Ok((vec![Abandon { by: Some(by), cause: AbandonCause::Failed, reason, authority: Ref::new("fail") }.into()], ()))
        },
    );
    ended.expect("the run ends Failed");
    drop(service);
    stopped.start().await
}

/// The role's row at `daemon`, once `done`.
async fn role(daemon: &TestDaemon, done: impl Fn(&StandingRoleRow) -> bool) -> StandingRoleRow {
    let found =
        |set: &ResultSet| set.rows.as_standing_roles().into_iter().flatten().find(|row| row.resource.name == ENSURE && done(row)).cloned();
    let set = daemon.wait_query(QueryId::StandingRoles { scope: None }, |set| found(set).is_some()).await;
    found(&set).expect("the role's row")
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
    let new = (run_at(&there, &there.home(), ConvoyPhase::Active).await, there.home());
    for daemon in [&here, &there] {
        gone(daemon, &old).await;
        assert_eq!(only_open(daemon), std::slice::from_ref(&new), "the current run stays at {}", daemon.host_name());
    }
}

// Behaviour: a role's new home counts the failure of the run its earlier home left, once, so two more
// failed crew launches reach the limit of three; the failed run leaves every listing.
#[tokio::test(start_paused = true)]
async fn a_failed_run_at_the_earlier_home_leaves_and_counts_once_towards_the_restart_limit() {
    let (here, there, old) = moved_home().await;
    // Every crew launch from here on fails.
    there.vendor().refuse_provisioning(true);
    let here = failed_while_stopped(here, &old.0).await;
    let held = role(&there, |row| row.hold == Some(StandingRoleHold::RestartLimit)).await;
    let new = held.convoy_ref.expect("the convoy the role is held on");
    assert_eq!(held.strikes, 3);
    let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: new.clone() };
    let CommandValue::ConvoyExplanation(explained) = there.execute(explain).await else { panic!("an explanation") };
    assert_eq!(explained.launches.len(), 2, "the failed run and two crew launches make three: {:?}", explained.launches);
    for daemon in [&here, &there] {
        gone(daemon, &old).await;
        assert_eq!(only_open(daemon), [(new.clone(), there.home())], "at {}", daemon.host_name());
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
    // One more write numbers this home's run apart from the other's: a checkout names its holder
    // without its home, so the running run's would hold a namesake too.
    declare_workflow(&here, "unused").await;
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
    // The role cannot be admitted again while the workflow it now declares is not there.
    declare(&fleet, "governor-workflow-next").await;
    let fleet = failed_while_stopped(fleet, &run.0).await;
    let failed = [(run.clone(), ConvoyPhase::Failed)];
    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    assert_eq!(listed(&fleet), failed, "nothing has replaced it");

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

    declare_workflow(&fleet, "governor-workflow-next").await;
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
    declare(&fleet, "governor-workflow-next").await;
    let fleet = failed_while_stopped(fleet, &run.0).await;
    // Its teardown has settled, so only the declaration's withdrawal is left to release it.
    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    assert_eq!(listed(&fleet), [(run.clone(), ConvoyPhase::Failed)]);
    let withdraw = CommandAction::ResourceDelete {
        namespace: NAMESPACE.into(),
        kind: "ConvoyEnsure".into(),
        name: ENSURE.into(),
        replica_origin: None,
    };
    let withdrawn = fleet.execute(withdraw).await;
    assert!(!matches!(withdrawn, CommandValue::Error { .. }), "{withdrawn:?}");
    gone(&fleet, &run).await;
}
