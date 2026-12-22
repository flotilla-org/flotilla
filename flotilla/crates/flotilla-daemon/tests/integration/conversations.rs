//! Ad hoc long-lived conversations (#4958): a `conversation` convoy is admitted like any convoy
//! and lives until it ends, Landed and not Abandoned, in one of three ways: a person ends it, its
//! own crew ends it, or a promise passed at its start is kept. It may run in a project with no
//! repositories, and declaring an ensure at its address promotes it to standing in place.

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{self, DUMMY_FULFILMENT_KIND},
    DUMMY_AGENT_ADAPTER, SCRIPT_LINE_PREFIX,
};
use flotilla_protocol::{
    commands::{ConvoyAutoAttach, ConvoyStartIntent, DispatchPromiseRequest},
    CommandAction, CommandValue,
};
use flotilla_resources::{
    ClaimExit, Convoy, ConvoyEnsure, ConvoyEnsureSpec, ConvoyPhase, ExitDeclaration, ResourceObject, CONVERSATION_WORKFLOW,
};

/// A project with no repositories, as `flotilla project apply` registers one.
const CHATS: &str = "chats";

/// Starts conversation `name` in `project` as the operator, its crew running `script` and
/// holding `promises`; returns its record name.
async fn converse(fleet: &TestDaemon, project: &str, name: &str, script: &str, promises: Vec<DispatchPromiseRequest>) -> String {
    let intent = ConvoyStartIntent::builder()
        .project_ref(project.into())
        .name(name.into())
        .workflow_ref(CONVERSATION_WORKFLOW.into())
        .instruction(format!("Talk {name} through the fleet.\n{SCRIPT_LINE_PREFIX} {script}"))
        .placement_policy(DUMMY_FULFILMENT_KIND.into())
        .agent_overrides(vec![DUMMY_AGENT_ADAPTER.parse().expect("the dummy harness")])
        .promises(promises)
        .auto_attach(ConvoyAutoAttach::Never)
        .build();
    let started = fleet.execute(CommandAction::ConvoyStart { intent: Box::new(intent) }).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {name}: {started:?}");
    let convoy = fleet.wait("the conversation admitted", |convoy: &ResourceObject<Convoy>| convoy.spec.role == name).await;
    convoy.metadata.name
}

fn phase(name: &str, phase: ConvoyPhase) -> impl Fn(&ResourceObject<Convoy>) -> bool + '_ {
    move |convoy| convoy.metadata.name == name && convoy.status.as_ref().is_some_and(|status| status.phase == phase)
}

/// Waits for convoy `name` to land and returns its disposition.
async fn landed(fleet: &TestDaemon, name: &str) -> Option<String> {
    let convoy = fleet.wait("Landed", phase(name, ConvoyPhase::Landed)).await;
    convoy.status.and_then(|status| status.disposition)
}

/// Registers the repository-less project [`CHATS`].
async fn chats(fleet: &TestDaemon) {
    let applied = fleet
        .execute(CommandAction::ProjectApply { name: CHATS.into(), spec_yaml: "display_name: Chats\nrepositories: []\n".into() })
        .await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "a project with no repositories registers: {applied:?}");
}

// Behaviour (#4958): a conversation is admitted with no exit and no promise, its one crew briefed
// with what it is for; it keeps running across a daemon restart; the operator ends it through the
// `convoy.end` verb, and it lands with disposition `ended`, not abandoned; the verb no longer
// applies to it once it has ended.
#[tokio::test(start_paused = true)]
async fn an_operator_ends_a_conversation_that_survived_a_restart() {
    let fleet = TestDaemon::builder().start().await;
    let name = converse(&fleet, catalog::FLEET_PROJECT, "grill", "supervisor", Vec::new()).await;
    let active = fleet.wait("Active", phase(&name, ConvoyPhase::Active)).await;
    let status = active.status.expect("status");
    let snapshot = status.workflow_snapshot.expect("the frozen workflow");
    assert_eq!(snapshot.exit, Some(ExitDeclaration::Claim(ClaimExit)), "a conversation has no exit table");
    assert!(status.promises.values().flat_map(|roles| roles.values()).all(Vec::is_empty), "{:?}", status.promises);

    let fleet = fleet.restart().await;
    let after = fleet.wait("Active after the restart", phase(&name, ConvoyPhase::Active)).await;
    assert_eq!(after.metadata.name, name, "the conversation is the same convoy");

    let directory = tempfile::Builder::new().prefix("fc-").tempdir_in("/tmp").expect("socket directory");
    let socket = directory.path().join("flotilla.sock");
    let _serving = fleet.serve_socket(&socket);
    let subject = format!("project:{}/convoy:grill", catalog::FLEET_PROJECT);
    let end = || {
        flotilla_daemon_testkit::front_door::invoke_verb(
            &socket,
            "convoy.end",
            &subject,
            serde_json::json!({ "reason": "the grilling is done" }),
        )
    };
    let (status, answer) = end().await;
    assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &serde_json::json!("done")), "convoy.end: {answer}");
    assert_eq!(landed(&fleet, &name).await.as_deref(), Some("ended"));
    // An ended conversation is no longer one the verb applies to.
    let (status, answer) = end().await;
    assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &serde_json::json!("not_applicable")), "convoy.end: {answer}");
}

// Behaviour (#4958): a conversation's own crew ends it with `flotilla convoy end` on its own
// convoy, on the crew's command route, and it lands with disposition `ended`.
#[tokio::test(start_paused = true)]
async fn a_conversation_ends_itself() {
    let fleet = TestDaemon::builder().start().await;
    let name = converse(&fleet, catalog::FLEET_PROJECT, "musing", "ender", Vec::new()).await;
    assert_eq!(landed(&fleet, &name).await.as_deref(), Some("ended"));
}

// Behaviour (#4958): a crew's end keeps the crew's own promise authority: while a promise its
// dispatcher passed is open, the crew's end is refused and the crew stalls on it; the operator
// can still end the conversation, retracting that promise, and it lands as `ended`.
#[tokio::test(start_paused = true)]
async fn a_crew_cannot_end_its_conversation_past_a_dispatched_promise() {
    let fleet = TestDaemon::builder().start().await;
    let ledger = DispatchPromiseRequest { kind: "decision-ledger".into(), label: "grilling-notes".into(), owner: None };
    let name = converse(&fleet, catalog::FLEET_PROJECT, "eager", "ender", vec![ledger]).await;
    let stalled = fleet
        .wait("the crew stalls on the refused end", |convoy: &ResourceObject<Convoy>| {
            convoy.metadata.name == name && convoy.status.as_ref().is_some_and(|status| status.stalled.is_some())
        })
        .await;
    assert!(!stalled.status.as_ref().expect("status").phase.is_terminal(), "the refused end leaves it open");

    let ended = fleet
        .execute(CommandAction::ConvoyEnd {
            namespace: Some(NAMESPACE.into()),
            name: name.clone(),
            reason: Some("notes not needed".into()),
        })
        .await;
    assert_eq!(ended, CommandValue::Ok);
    assert_eq!(landed(&fleet, &name).await.as_deref(), Some("ended"));
}

// Behaviour (#4958): a conversation holding a decision-ledger promise passed at its start lands,
// as any convoy lands, once its crew keeps that promise.
#[tokio::test(start_paused = true)]
async fn a_conversation_lands_when_its_promise_is_kept() {
    let fleet = TestDaemon::builder().start().await;
    // The dummy crew submits its ledger under `script-ledger-<role>`.
    let ledger = DispatchPromiseRequest { kind: "decision-ledger".into(), label: "script-ledger-conversant".into(), owner: None };
    let name = converse(&fleet, catalog::FLEET_PROJECT, "decide", "ledger", vec![ledger]).await;
    assert_eq!(landed(&fleet, &name).await.as_deref(), Some("claim"));
}

// Behaviour (#4958): a project with no repositories is registered, and a conversation in it is
// admitted with no repositories and no checkout; the operator ends it, and ending it again is done
// and changes nothing.
#[tokio::test(start_paused = true)]
async fn a_conversation_runs_in_a_project_with_no_repositories() {
    let fleet = TestDaemon::builder().start().await;
    chats(&fleet).await;
    let name = converse(&fleet, CHATS, "chat", "supervisor", Vec::new()).await;
    let active = fleet.wait("Active", phase(&name, ConvoyPhase::Active)).await;
    assert!(active.spec.repositories.is_empty(), "{:?}", active.spec.repositories);
    let launch = flotilla_resources::convoy::launch_of(&name);
    let checkouts = fleet.rows("checkout", "").await;
    assert!(
        checkouts.iter().all(|checkout| !serde_json::to_string(checkout).expect("row").contains(launch)),
        "no checkout is requested: {checkouts:?}"
    );
    let end = || fleet.execute(CommandAction::ConvoyEnd { namespace: Some(NAMESPACE.into()), name: name.clone(), reason: None });
    assert_eq!(end().await, CommandValue::Ok);
    assert_eq!(landed(&fleet, &name).await.as_deref(), Some("ended"));
    // Ending it again is done and changes nothing.
    assert_eq!(end().await, CommandValue::Ok);
    assert_eq!(landed(&fleet, &name).await.as_deref(), Some("ended"));
}

// Behaviour (#4958, #4957's one convoy per ensure): an ensure declared at an open ad hoc
// conversation's address, its project and role, adopts that convoy: the same convoy carries the
// ensure from then on, and no second convoy is admitted for the role.
#[tokio::test(start_paused = true)]
async fn an_ensure_declared_for_an_ad_hoc_conversation_adopts_it() {
    let fleet = TestDaemon::builder().start().await;
    chats(&fleet).await;
    let name = converse(&fleet, CHATS, "keeper", "supervisor", Vec::new()).await;
    fleet.wait("Active", phase(&name, ConvoyPhase::Active)).await;

    let ensure = ConvoyEnsureSpec::builder()
        .project_ref(CHATS.into())
        .role("keeper".into())
        .workflow_ref(CONVERSATION_WORKFLOW.into())
        .placement_policy(DUMMY_FULFILMENT_KIND.into())
        .repositories(Vec::new())
        .agent_overrides(vec![DUMMY_AGENT_ADAPTER.parse().expect("the dummy harness")])
        .build();
    // The ops entry is read from a repository of its own, which need not be one of the project's.
    let forge = catalog::forge(&fleet.get::<flotilla_resources::Forge>(catalog::DUMMY_FORGE_ID).await.expect("dummy forge").spec.https_url);
    let source = catalog::repository(&forge).expect("repository").key().to_string();
    let annotations: serde_json::Map<_, _> = [
        (flotilla_charter::ops_entry::MATERIALIZED_PROJECT_ANNOTATION, CHATS),
        (flotilla_charter::ops_entry::SOURCE_REPOSITORY_ANNOTATION, source.as_str()),
        (flotilla_charter::ops_entry::SOURCE_COMMIT_ANNOTATION, "fixture"),
    ]
    .iter()
    .map(|(key, value)| ((*key).to_string(), (*value).into()))
    .collect();
    let paths = <ConvoyEnsure as flotilla_resources::Resource>::API_PATHS;
    let document = serde_json::json!({
        "apiVersion": format!("{}/{}", paths.group, paths.version),
        "kind": paths.kind,
        "metadata": { "name": "keeper", "namespace": NAMESPACE, "annotations": annotations },
        "spec": ensure,
    });
    let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(matches!(applied, CommandValue::ResourceObject(_)), "apply the ensure: {applied:?}");

    let adopted = fleet
        .wait("the conversation adopted", |convoy: &ResourceObject<Convoy>| {
            convoy.metadata.name == name
                && convoy.metadata.annotations.get(flotilla_resources::ENSURED_FROM_ANNOTATION).map(String::as_str) == Some("keeper")
        })
        .await;
    let status = adopted.status.expect("status");
    assert_eq!(status.ensure_admission.map(|ensure| ensure.role), Some("keeper".to_owned()), "it carries the ensure");
    // Its ensure keeps it now, so it freezes no claim exit: kept promises no longer land it.
    assert_eq!(status.workflow_snapshot.expect("the frozen workflow").exit, None);
    assert!(!status.phase.is_terminal(), "{:?}", status.phase);
    // The role finds the adopted convoy as its own: a roll finds nothing to change in it.
    let rolled = fleet.execute(CommandAction::ConvoyEnsureRoll { namespace: NAMESPACE.into(), name: "keeper".into() }).await;
    let CommandValue::ResourceReconciled { message, .. } = rolled else { panic!("a roll: {rolled:?}") };
    assert!(message.contains("no configuration drift"), "{message}");
    let keepers: Vec<_> = fleet
        .every::<Convoy>()
        .await
        .into_iter()
        .filter(|convoy| convoy.spec.role == "keeper")
        .map(|convoy| convoy.metadata.name)
        .collect();
    assert_eq!(keepers, [name], "the role keeps the adopted convoy, and no other is admitted");
}
