//! One checkout this build cannot decode costs itself alone (flotilla-org/flotilla#5825): starts on
//! other branches of its repository, and every reader of several checkouts, go on without it, and
//! whatever decides on what no checkout holds counts it as there. The record is written to a stopped
//! home's log as a later build with a state of its own would have written it.

use flotilla_daemon_testkit::daemon::{StoppedDaemon, TestDaemon};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND, FLEET_PROJECT};
use flotilla_protocol::{commands::CommandValue, table::Row, CliListKind, CommandAction};
use flotilla_resources::checkout_records::launched;
use flotilla_schema::Value;

use crate::{
    host_direct_kind,
    later_build::{later_build, stored, Cell},
    text,
    unreadable_records::{trusted_pair, OWN},
};

/// A crew that stays at its work.
const STAYS: &str = "stall_rate = 1.0";
/// The convoy started with no branch, and so the branch admission first guesses for it, where no
/// model names one.
const GUESSED: &str = "guessed";

/// Starts convoy `name` in `project`, placed on `kind`: on `branch`, or on one admission guesses.
async fn start(daemon: &TestDaemon, project: &str, name: &str, branch: Option<&str>, kind: &str) -> CommandValue {
    let mut start = catalog::dispatch(name, CrewMix::Coder.workflow_name(), kind);
    if let CommandAction::ConvoyStart { intent } = &mut start {
        intent.project_ref = project.to_owned();
        intent.branch = branch.map(str::to_owned);
    }
    daemon.execute(start).await
}

/// [`start`], admitted, and its checkout ready: the checkout's row.
async fn checked_out(daemon: &TestDaemon, project: &str, name: &str, branch: Option<&str>, kind: &str) -> Row {
    let started = start(daemon, project, name, branch, kind).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {name}: {started:?}");
    let convoy = daemon.wait_convoy("the convoy admitted", |convoy| convoy.role() == name).await.launch.name;
    let holder = format!("convoy:{convoy}");
    daemon
        .wait_row("its checkout ready", "checkout", "", |row| text(row, "holder").ends_with(&holder) && text(row, "state") == "Realised")
        .await
}

/// The record name of a row of a checkout or of its inspection.
fn named(checkout: &Row) -> String {
    let name = text(checkout, "resource.name");
    name.rsplit_once("checkout:").map_or(name, |(_, name)| name).to_owned()
}

/// `daemon` stopped, with checkout `name` in a state no build has.
async fn broken(daemon: TestDaemon, name: &str) -> StoppedDaemon {
    let dir = daemon.config_dir();
    let stopped = daemon.stop().await;
    broken_in(&dir, name);
    stopped
}

/// Writes checkout `name`, in the store of the stopped daemon under `dir`, in a state no build has.
pub(crate) fn broken_in(dir: &std::path::Path, name: &str) {
    let mut build = later_build(dir);
    let checkout = build.record("checkout", name);
    build.write("checkout", &checkout, &[("state", Cell::Text("zz"))]);
}

/// At `daemon`, which holds checkout `name` of branch [`GUESSED`] unreadable, a start in `project` on another
/// branch goes ahead, one on that branch is refused by the checkout's name and why, and one that
/// would guess that branch takes the next name.
async fn holds_its_own_branch_alone(daemon: &TestDaemon, project: &str, name: &str) {
    let listed = daemon.rows("unreadable", "").await;
    assert_eq!(listed.iter().map(|row| text(row, "resource.name")).collect::<Vec<_>>(), [name]);
    let next = checked_out(daemon, project, "next", Some("dummy/next"), DUMMY_FULFILMENT_KIND).await;
    assert_eq!(text(&next, "branch"), "dummy/next");
    let refused = start(daemon, project, "again", Some(GUESSED), DUMMY_FULFILMENT_KIND).await;
    let CommandValue::Error { message } = &refused else { panic!("{refused:?}") };
    for part in [GUESSED, name, "this build cannot read it", "zz"] {
        assert!(message.contains(part), "{part} is in the refusal: {message}");
    }
    let guessed = checked_out(daemon, project, GUESSED, None, DUMMY_FULFILMENT_KIND).await;
    assert_eq!(text(&guessed, "branch"), format!("{GUESSED}-2"));
}

// Behaviour: a start on the unreadable checkout's own branch is refused; every other start of its
// repository goes ahead.
#[tokio::test(start_paused = true)]
async fn an_unreadable_checkout_held_here_refuses_starts_on_its_own_branch_alone() {
    let daemon = TestDaemon::builder().agent(STAYS).start().await;
    let name = named(&checked_out(&daemon, FLEET_PROJECT, "elder", Some(GUESSED), DUMMY_FULFILMENT_KIND).await);
    let daemon = broken(daemon, &name).await.start().await;
    holds_its_own_branch_alone(&daemon, FLEET_PROJECT, &name).await;
}

// Behaviour: the same of a checkout another home holds, which only its newer build can read.
#[tokio::test(start_paused = true)]
async fn an_unreadable_checkout_of_another_home_refuses_starts_on_its_own_branch_alone() {
    let (here, there) = trusted_pair().await;
    let name = named(&checked_out(&there, FLEET_PROJECT, "elder", Some(GUESSED), DUMMY_FULFILMENT_KIND).await);
    let there = broken(there, &name).await.start().await;
    checked_out(&there, FLEET_PROJECT, "after", Some("dummy/after"), DUMMY_FULFILMENT_KIND).await;
    here.at_least(&there.written()).await;
    holds_its_own_branch_alone(&here, OWN, &name).await;
}

// Behaviour: the CLI's list of checkouts has the others, and names the one that does not read.
#[tokio::test(start_paused = true)]
async fn an_unreadable_checkout_is_named_beside_the_others_of_its_repository() {
    let daemon = TestDaemon::builder().agent(STAYS).start().await;
    let elder = named(&checked_out(&daemon, FLEET_PROJECT, "elder", Some("dummy/elder"), DUMMY_FULFILMENT_KIND).await);
    let other = checked_out(&daemon, FLEET_PROJECT, "other", Some("dummy/other"), DUMMY_FULFILMENT_KIND).await;
    let other = launched(&named(&other)).to_owned();
    let daemon = broken(daemon, &elder).await.start().await;

    let list = daemon.execute(CommandAction::QueryCliList { kind: CliListKind::Checkout }).await;
    let CommandValue::CliList(list) = list else { panic!("{list:?}") };
    let mut rows: Vec<_> = list.items.iter().map(|row| (row.reference.as_str(), row.name.as_str(), row.status.as_str())).collect();
    rows.sort_unstable();
    let mut expected = [(elder.as_str(), "dummy/elder", "unreadable"), (other.as_str(), "dummy/other", "ready")];
    expected.sort_unstable();
    assert_eq!(rows, expected);
}

// Behaviour: a turn's end has the checkout it worked in inspected, though another in the same
// environment does not read.
#[tokio::test(start_paused = true)]
async fn a_turn_beside_an_unreadable_checkout_has_its_own_inspected() {
    let daemon = TestDaemon::builder().agent(STAYS).host_direct(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let elder = checked_out(&daemon, FLEET_PROJECT, "elder", Some("dummy/elder"), &kind).await;
    let daemon = broken(daemon, &named(&elder)).await.start().await;
    let next = checked_out(&daemon, FLEET_PROJECT, "next", Some("dummy/next"), &kind).await;
    assert_eq!(text(&next, "environment"), text(&elder, "environment"), "they share an environment");
    // The crew's first turn stalls and stops, which its harness's hook reports.
    let name = named(&next);
    daemon.wait_row("its checkout's inspection", "checkout_integration", "", |row| named(row) == name).await;
}

// Behaviour: an environment that is gone is recorded lost though a checkout in it does not read, and
// that checkout is among those named as still holding work.
#[tokio::test(start_paused = true)]
async fn an_environment_lost_with_an_unreadable_checkout_names_it_as_retained() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
    let _captured = tracing::dispatcher::set_default(&dispatch);
    let daemon = TestDaemon::builder().agent(STAYS).start().await;
    let elder = checked_out(&daemon, FLEET_PROJECT, "elder", Some("dummy/elder"), DUMMY_CLOUD_FULFILMENT_KIND).await;
    let name = named(&elder);
    let dir = daemon.config_dir();
    let mut held = stored(&dir);
    let record = held.record("checkout", &name);
    let Value::Ref(environment) = held.column("checkout", &record, "environment") else { panic!("a checkout names its environment") };
    let Value::Text(path) = held.column("checkout", &record, "path") else { panic!("a checkout has a path") };
    drop(held);
    let daemon = broken(daemon, &name).await.start().await;
    assert!(daemon.vendor().vanish(&environment.name), "the vendor holds {}", environment.name);
    daemon
        .wait_row("the environment lost", "environment", "", |row| {
            text(row, "resource.name").ends_with(&environment.name) && text(row, "state") == "Gone"
        })
        .await;
    let lost: Vec<_> = logs.lines().into_iter().filter(|line| line.contains("retained checkout")).collect();
    assert!(lost.iter().any(|line| line.contains(&path)), "{path} is named: {lost:?}");
}
