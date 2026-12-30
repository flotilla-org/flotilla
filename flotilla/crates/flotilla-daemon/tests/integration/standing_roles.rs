//! A standing role as its project's git declares it (#5633): the host that reads the charter sends
//! the whole set to the project's home, whose one convoy of a role opens, waits, runs, is held and
//! ends as these tests drive it, by commands and reads alone.

use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, table::Row, CommandAction};
use flotilla_resources::{
    convoy_reads::ConvoyRead, convoy_records::ConvoyRecord, ConvoyPhase, DeclaredRole, Forge, RepositoryKey, StandingConfiguration,
    WorkflowTemplate,
};
use serde_json::json;

/// A crew that is at work for as long as a test runs.
pub(crate) const LONG_TURNS: &str = "turn_delay_ms = 86400000";

/// The dummy forge's catalog repository.
pub(crate) async fn catalog_repository(daemon: &TestDaemon) -> RepositoryKey {
    let forge = catalog::forge(&daemon.get::<Forge>(catalog::DUMMY_FORGE_ID).await.expect("dummy forge").spec.https_url);
    catalog::repository(&forge).expect("repository").key()
}

/// Standing role `role` running `workflow` over `repositories` on the dummy fleet.
pub(crate) fn role(role: &str, workflow: &str, repositories: Vec<RepositoryKey>) -> DeclaredRole {
    let configuration = StandingConfiguration::builder()
        .workflow_ref(workflow.to_owned())
        .placement_policy(DUMMY_FULFILMENT_KIND.to_owned())
        .repositories(repositories)
        .build();
    DeclaredRole { role: role.to_owned(), title: None, configuration }
}

/// Sends `roles`, every standing role `project`'s git declares, from `daemon`: what changed.
pub(crate) async fn declare_roles(daemon: &TestDaemon, project: &str, roles: Vec<DeclaredRole>) -> Vec<String> {
    let sent = daemon.execute(catalog::declare_roles(project, roles.into_iter().map(Into::into).collect())).await;
    let CommandValue::StandingRolesDeclared { changes, .. } = sent else { panic!("declare {project}'s roles: {sent:?}") };
    changes
}

/// Rolls standing convoy `convoy`: what the roll did.
pub(crate) async fn roll(daemon: &TestDaemon, convoy: &str) -> CommandValue {
    daemon.execute(CommandAction::ConvoyRoll { namespace: Some(NAMESPACE.into()), name: convoy.into() }).await
}

pub(crate) async fn rolled(daemon: &TestDaemon, convoy: &str) -> String {
    let rolled = roll(daemon, convoy).await;
    let CommandValue::ResourceReconciled { message, .. } = rolled else { panic!("roll {convoy}: {rolled:?}") };
    message
}

/// Whether `convoy` is one of standing role `role` of `project`.
pub(crate) fn holds(convoy: &ConvoyRead, project: &str, role: &str) -> bool {
    convoy.launch.standing_role() == Some((project, role))
}

/// The row of `role`'s convoy at `daemon`, once `done`.
pub(crate) async fn role_row(daemon: &TestDaemon, role: &str, done: impl Fn(&Row) -> bool) -> Row {
    daemon.wait_row("the role's convoy", "convoys", "", |row| row["spec.role"] == role && done(row)).await
}

pub(crate) async fn explain(daemon: &TestDaemon, convoy: &str) -> flotilla_protocol::ConvoyExplanation {
    let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: convoy.into() };
    let CommandValue::ConvoyExplanation(explained) = daemon.execute(explain).await else { panic!("an explanation of {convoy}") };
    *explained
}

/// The catalog's coder workflow, which runs until it is stopped, as `name`.
pub(crate) async fn standing_workflow(daemon: &TestDaemon, name: &str) {
    let mut standing = CrewMix::Coder.workflow(1_000);
    standing.exit = None;
    daemon.apply::<WorkflowTemplate>(name, standing).await;
}

/// `role`'s convoys at `daemon`, by name, with whether each has ended.
async fn convoys_of(daemon: &TestDaemon, role: &str) -> Vec<(String, bool)> {
    let every = daemon.every_convoy().await.into_iter().filter(|convoy| holds(convoy, "fleet", role));
    every.map(|convoy| (convoy.name().to_owned(), convoy.is_over())).collect()
}

async fn active(daemon: &TestDaemon, role: &str) -> String {
    let active = |convoy: &ConvoyRead| holds(convoy, "fleet", role) && convoy.phase == ConvoyPhase::Active;
    daemon.wait_convoy("the role's convoy Active", active).await.launch.name
}

// Behaviour (#5633): a declared role whose workflow is not there opens its convoy at once and is
// refused a start. The convoy is listed as not started, `explain` says why and what it wants, and
// it holds the role. It starts, the same convoy, once its workflow is there.
#[tokio::test(start_paused = true)]
async fn a_declared_role_refused_at_first_starts_later_in_the_same_convoy() {
    let fleet = TestDaemon::builder().agent(LONG_TURNS).start().await;
    let repository = catalog_repository(&fleet).await;
    let mut declared = role("governor", "governor-workflow", vec![repository]);
    declared.title = Some("Governs the fleet".into());
    let opened = declare_roles(&fleet, "fleet", vec![declared.clone()]).await;
    let waiting = role_row(&fleet, "governor", |_| true).await;
    let name = crate::text(&waiting, "metadata.name").to_owned();
    assert_eq!(opened, [format!("governor@fleet: opened convoy {name}")]);
    assert_eq!((&waiting["status.message"], &waiting["standing.started"]), (&json!(ConvoyRecord::NOT_STARTED), &json!(false)));
    assert_eq!(waiting["spec.title"], json!("Governs the fleet"), "{waiting:?}");

    tokio::time::sleep(Duration::from_secs(5 * 60)).await;
    assert!(declare_roles(&fleet, "fleet", vec![declared]).await.is_empty(), "the same set changes nothing");
    let explained = explain(&fleet, &name).await;
    let message = explained.message.expect("why it has not started");
    assert!(message.starts_with(ConvoyRecord::NOT_STARTED) && message.contains("governor-workflow"), "{message}");
    let same = fleet.execute(catalog::dispatch("governor", CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND)).await;
    assert!(matches!(&same, CommandValue::Error { message } if message.contains("governor")), "its role is held: {same:?}");

    standing_workflow(&fleet, "governor-workflow").await;
    assert_eq!(active(&fleet, "governor").await, name);
    let running = role_row(&fleet, "governor", |row| row["standing.started"] == json!(true)).await;
    assert_ne!(running["status.message"], json!(ConvoyRecord::NOT_STARTED));
    assert_eq!(convoys_of(&fleet, "governor").await, [(name, false)]);
}

// Behaviour (#5633): a changed entry is shown on the role's convoy and applied only by a roll, in
// the same convoy; a role git no longer declares has its convoy closed, for that cause.
#[tokio::test(start_paused = true)]
async fn a_changed_entry_is_shown_and_rolled_and_a_removed_one_closes_its_convoy() {
    let fleet = TestDaemon::builder().agent(LONG_TURNS).start().await;
    let repository = catalog_repository(&fleet).await;
    for workflow in ["governor-workflow", "governor-workflow-next"] {
        standing_workflow(&fleet, workflow).await;
    }
    let running = |workflow: &str| vec![role("governor", workflow, vec![repository.clone()])];
    declare_roles(&fleet, "fleet", running("governor-workflow")).await;
    let name = active(&fleet, "governor").await;

    assert_eq!(declare_roles(&fleet, "fleet", running("governor-workflow-next")).await, ["governor@fleet: its settings changed"]);
    let change = "workflow: was governor-workflow, now governor-workflow-next";
    role_row(&fleet, "governor", |row| row["standing.changes"] == json!([change])).await;
    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    let unrolled = fleet.convoy(&name).expect("the convoy").launch;
    assert_eq!(unrolled.workflow_ref.as_deref(), Some("governor-workflow"), "nothing applies it but a roll");

    let message = rolled(&fleet, "governor@fleet").await;
    assert!(message.contains(&format!("relaunched convoy {name} in place")) && message.contains(change), "{message}");
    role_row(&fleet, "governor", |row| row["standing.changes"] == json!([])).await;
    assert_eq!(active(&fleet, "governor").await, name);

    assert_eq!(declare_roles(&fleet, "fleet", Vec::new()).await, [format!("governor@fleet: closed convoy {name}, no longer declared")]);
    fleet.wait_convoy("the convoy closed", |convoy: &ConvoyRead| convoy.name() == name && convoy.is_over()).await;
    let explained = explain(&fleet, &name).await;
    assert!(explained.message.as_deref().is_some_and(|message| message.contains("no longer declares")), "{:?}", explained.message);
    assert!(matches!(roll(&fleet, &name).await, CommandValue::Error { .. }), "nothing declares it");
    declare_roles(&fleet, "fleet", running("governor-workflow")).await;
    assert_ne!(active(&fleet, "governor").await, name, "declared again, it opens another");
}

// Behaviour (#5633): a role whose convoy a person ends stays ended while git declares the same of
// it, across a restart, until a person rolls it or its entry changes.
#[tokio::test(start_paused = true)]
async fn a_declared_convoy_a_person_ends_stays_ended_until_it_is_rolled_or_its_entry_changes() {
    let mut fleet = TestDaemon::builder().agent(LONG_TURNS).start().await;
    let repository = catalog_repository(&fleet).await;
    for workflow in ["governor-workflow", "governor-workflow-next"] {
        standing_workflow(&fleet, workflow).await;
    }
    let declared = |workflow: &str| vec![role("governor", workflow, vec![repository.clone()])];
    declare_roles(&fleet, "fleet", declared("governor-workflow")).await;
    let mut last = active(&fleet, "governor").await;
    for by_roll in [true, false] {
        let abandon = CommandAction::ConvoyAbandon { namespace: Some(NAMESPACE.into()), name: last.clone(), reason: "enough".into() };
        let ended = fleet.execute(abandon).await;
        assert!(!matches!(ended, CommandValue::Error { .. }), "{ended:?}");
        fleet = fleet.restart().await;
        assert!(declare_roles(&fleet, "fleet", declared("governor-workflow")).await.is_empty());
        tokio::time::sleep(Duration::from_secs(60 * 60)).await;
        let open: Vec<_> = convoys_of(&fleet, "governor").await.into_iter().filter(|(_, over)| !over).collect();
        assert!(open.is_empty(), "it stays ended: {open:?}");

        if by_roll {
            let message = rolled(&fleet, &last).await;
            assert!(message.starts_with("governor@fleet opened again as convoy "), "{message}");
        } else {
            declare_roles(&fleet, "fleet", declared("governor-workflow-next")).await;
        }
        let next = active(&fleet, "governor").await;
        assert_ne!(next, last);
        last = next;
    }
}
