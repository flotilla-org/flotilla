//! The dummy fleet (#3206) drives convoys end to end through the real daemon
//! runtime: admission, placement, the environment, checkout, terminal-session,
//! message and convoy controllers, and change-request observation. Only the
//! providers at the seams are dummies.

use std::{collections::BTreeMap, time::Duration};

use flotilla_daemon::runtime::RuntimeOptions;
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND},
    CrewScript, DummyFleetSnapshot, SCRIPT_LINE_PREFIX,
};
use flotilla_protocol::{
    commands::{CommandValue, CrewSupervisionAction},
    CommandAction, ConvoyNaming,
};
use flotilla_resources::{
    Convoy, ConvoyPhase, ConvoyStatus, CrewWorkPhase, FleetDesignation, FleetDesignationSpec, Host, Resource, ResourceObject, StatusPatch,
    TerminalSession, WorkflowTemplate, FLEET_DESIGNATION_NAME,
};

/// Long runners' turns in the harness's `[dummy_fleet.agent]`.
const LONG_RUNNER_TURNS: u32 = 2;

/// The convoy named `name`, once `done` holds for its status.
fn convoy<'a>(name: &'a str, done: impl Fn(&ConvoyStatus) -> bool + 'a) -> impl Fn(&ResourceObject<Convoy>) -> bool + 'a {
    move |convoy| convoy.metadata.name == name && convoy.status.as_ref().is_some_and(&done)
}

fn in_phase(name: &str, phase: ConvoyPhase) -> impl Fn(&ResourceObject<Convoy>) -> bool + '_ {
    convoy(name, move |status| status.phase == phase)
}

/// A crew stall a supervisor can act on: the crew's work and the convoy's
/// stall condition, both published by the crew and maintained by the leaf engine.
fn stalled(name: &str) -> impl Fn(&ResourceObject<Convoy>) -> bool + '_ {
    convoy(name, |status| status.stalled.is_some())
}

/// The promises of `vessel`'s `role` in convoy `name`, as explain reads them: the engine's.
async fn promises(fleet: &TestDaemon, name: &str, vessel: &str, role: &str) -> Vec<flotilla_resources::promises::Promise> {
    let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: name.into() };
    let CommandValue::ConvoyExplanation(explained) = fleet.execute(explain).await else { panic!("an explanation") };
    explained
        .promises
        .into_iter()
        .map(|promise| serde_json::from_value::<flotilla_resources::promises::Promise>(promise).expect("promise"))
        .filter(|promise| promise.vessel == vessel && promise.role == role)
        .collect()
}

/// Dispatch a convoy of `mix` onto the dummy kind and wait for it to land.
async fn deliver(fleet: &TestDaemon, mix: CrewMix) -> (ResourceObject<Convoy>, DummyFleetSnapshot) {
    let name = fleet.dispatch(mix, DUMMY_FULFILMENT_KIND).await;
    let landed = fleet.wait("Landed", in_phase(&name, ConvoyPhase::Landed)).await;
    (landed, fleet.counts())
}

#[tokio::test(start_paused = true)]
async fn a_lone_coder_keeps_its_change_request_promise_and_lands() {
    let fleet = TestDaemon::builder().start().await;
    let (convoy, snapshot) = deliver(&fleet, CrewMix::Coder).await;
    assert_eq!((snapshot.crews_completed, snapshot.change_requests_opened, snapshot.crews_failed), (1, 1, 0));
    let promises = promises(&fleet, &convoy.metadata.name, "coder", "coder").await;
    let status = convoy.status.expect("status");
    let promise = promises.iter().find(|p| p.kind == flotilla_resources::promises::PromiseKind::Pr).expect("pr promise");
    assert_eq!(promise.state, flotilla_resources::promises::PromiseState::Kept);
    assert_eq!(promise.id, "template/pr");
    assert_eq!(promise.source, flotilla_resources::promises::PromiseSource::Template);
    let done = &status.crew_work["coder"]["coder"];
    assert_eq!(done.completion_authority, flotilla_resources::WorkCompletionAuthority::Promises);
    // A seat whose promises are kept is Done, finished when they were kept.
    assert_eq!(done.phase, flotilla_resources::CrewWorkPhase::Done);
    assert!(done.finished_at.is_some());
}

// Behaviour: a convoy's branch is scanned for its change request, and the one its crew opens there
// is linked as what the convoy produces, as the forge observer's branch probe records it.
#[tokio::test(start_paused = true)]
async fn a_convoys_branch_change_request_is_linked_as_what_it_produces() {
    let fleet = TestDaemon::builder().start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet
        .wait(
            "the branch's change request linked",
            convoy(&name, |status| {
                status.branch_subject_scan_at.is_some()
                    && status.subjects.iter().any(|entry| {
                        entry.subject.kind == flotilla_protocol::SubjectKind::ChangeRequest
                            && entry.relationship == flotilla_protocol::Relationship::Produces
                    })
            }),
        )
        .await;
}

// Behaviour (#4602): the forge observer names its record of a convoy's change request by the address
// the convoy links it by, so the change request table, filtered by that address, reads the record.
#[tokio::test(start_paused = true)]
async fn a_linked_change_requests_record_is_read_by_the_links_address() {
    let fleet = TestDaemon::builder().start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let text = |row: &flotilla_protocol::table::Row, field: &str| row.get(field).and_then(serde_json::Value::as_str).map(str::to_owned);
    let link = fleet
        .wait_row("the convoy's change request linked", "convoy_subjects", "", |row| {
            text(row, "resource.name").as_deref() == Some(name.as_str())
                && text(row, "subject").is_some_and(|subject| subject.contains("/cr:"))
        })
        .await;
    let subject = text(&link, "subject").expect("the link's subject");
    let record = fleet
        .wait_row("its observed record", "change_request", &format!("address == {subject:?}"), |row| {
            text(row, "address").as_deref() == Some(subject.as_str())
        })
        .await;
    assert_eq!(text(&record, "resource.name"), Some(subject));
}

// A convoy dispatched into the Fleet project has its project, so explain scores its dispatch, and
// both it and one created from a template that authors its vessels record that their operator
// named them.
#[tokio::test(start_paused = true)]
async fn a_named_convoy_records_its_naming_and_has_its_project() {
    let fleet = TestDaemon::builder().start().await;
    let dispatched = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    // A create does not allocate, so its template authors its vessel.
    let mut authored = CrewMix::Coder.workflow(LONG_RUNNER_TURNS);
    let crew = std::mem::take(&mut authored.roles);
    authored.vessels = vec![flotilla_resources::VesselRequirement::builder().name("implement".into()).crew(crew).build()];
    fleet.apply::<WorkflowTemplate>("authored-coder", authored).await;
    let created = fleet
        .execute(CommandAction::ConvoyCreate {
            name: "created-from-a-template".into(),
            workflow_ref: "authored-coder".into(),
            inputs: Vec::new(),
            r#ref: Some("main".into()),
            project_ref: catalog::FLEET_PROJECT.into(),
            placement_policy: Some(DUMMY_FULFILMENT_KIND.into()),
            adopted_checkout: None,
        })
        .await;
    assert!(matches!(created, CommandValue::ConvoyCreated { .. }), "{created:?}");
    let created = convoy_named(&fleet, "created-from-a-template").await;
    let explain = |name: &str| CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: name.into() };
    let CommandValue::ConvoyExplanation(explained) = fleet.execute(explain(&dispatched)).await else { panic!("an explanation") };
    assert_eq!(explained.naming, Some(ConvoyNaming::Explicit));
    assert_eq!(explained.dispatch_score_error, None);
    let found = fleet.get::<Convoy>(&dispatched).await.expect("the dispatched convoy");
    assert_eq!(found.spec.project_ref, catalog::FLEET_PROJECT);
    let CommandValue::ConvoyExplanation(explained) = fleet.execute(explain(&created)).await else { panic!("an explanation") };
    assert_eq!(explained.naming, Some(ConvoyNaming::Explicit));
}

#[tokio::test(start_paused = true)]
async fn a_reviewed_coder_lands_after_its_reviewer_answers() {
    let fleet = TestDaemon::builder().start().await;
    let (convoy, snapshot) = deliver(&fleet, CrewMix::CoderReviewer).await;
    assert_eq!(snapshot.crews_completed, 2, "{snapshot:?}");
    assert_eq!(snapshot.turns_received, 2, "the review request and its answer are delivered turns: {snapshot:?}");
    let promises = promises(&fleet, &convoy.metadata.name, "coder", "coder").await;
    let status = convoy.status.unwrap();
    let pr = promises.iter().find(|p| p.kind == flotilla_resources::promises::PromiseKind::Pr).unwrap();
    assert_eq!(pr.id, "template/pr");
    assert_eq!(pr.state, flotilla_resources::promises::PromiseState::Kept);
    assert!(status.crew_work.values().flat_map(|crew| crew.values()).all(|work| work.phase == CrewWorkPhase::Done));
}

// Behaviour: a crew keeps its own role's promises through a handoff (#3574 decision 3). A
// co-located coder and reviewer, with change requests merged at once, each settle their own
// promises after the review exchange: none is refused, each delivers its two turns, and every
// convoy lands. Many convoys at once give the merge many chances to come before the handoff.
#[tokio::test(start_paused = true)]
async fn co_located_reviewed_coders_settle_their_own_promises() {
    use flotilla_resources::promises::{PromiseKind, PromiseState};

    const CONVOYS: usize = 24;
    let fleet = TestDaemon::builder().start().await;
    let mut names = Vec::new();
    for _ in 0..CONVOYS {
        names.push(fleet.dispatch(CrewMix::CoderReviewer, DUMMY_FULFILMENT_KIND).await);
    }
    for name in &names {
        fleet.wait("Landed", in_phase(name, ConvoyPhase::Landed)).await;
        // Each role's promises are its own and kept: the change request stays with the coder.
        for (role, holds_pr) in [("coder", true), ("reviewer", false)] {
            let held = promises(&fleet, name, "coder", role).await;
            assert!(held.iter().all(|promise| promise.state == PromiseState::Kept), "{name} {role}: {held:?}");
            assert!(held.iter().any(|promise| promise.kind == PromiseKind::DecisionLedger), "{name} {role}: {held:?}");
            assert_eq!(held.iter().any(|promise| promise.kind == PromiseKind::Pr), holds_pr, "{name} {role}: {held:?}");
        }
    }
    let snapshot = fleet.counts();
    assert_eq!(snapshot.command_errors, 0, "{snapshot:?}");
    assert_eq!((snapshot.crews_completed, snapshot.turns_received), (2 * CONVOYS as u64, 2 * CONVOYS as u64), "{snapshot:?}");
}

// Behaviour: a handoff reassigns only promises its sender names, each its own and open; naming one
// that is not the sender's refuses the handoff, naming the promise.
#[tokio::test(start_paused = true)]
async fn a_handoff_refuses_to_reassign_a_promise_not_the_senders() {
    let fleet = TestDaemon::builder().agent("turn_delay_ms = 600000").start().await;
    let name = fleet.dispatch(CrewMix::CoderReviewer, DUMMY_FULFILMENT_KIND).await;
    let session = fleet.wait("the coder's session", |session: &ResourceObject<TerminalSession>| session.spec.role == "coder").await;
    let flotilla_resources::TerminalSessionSource::Agent { context: session_context, .. } = session.spec.source else { panic!("agent") };
    let context = flotilla_protocol::query::CrewCommandContext {
        namespace: Some(NAMESPACE.into()),
        convoy: Some(name.clone()),
        vessel_ref: Some(session_context.vessel_ref),
        role: Some("coder".into()),
        ..Default::default()
    };
    let refused = fleet
        .execute(CommandAction::CrewHandoff {
            context,
            target: "reviewer".into(),
            message: "Review this.".into(),
            carries: Vec::new(),
            reassign: vec!["template/pr".into(), "the-reviewers".into()],
        })
        .await;
    let CommandValue::Error { message } = refused else { panic!("refused: {refused:?}") };
    assert!(message.contains("`the-reviewers`"), "{message}");
    assert_eq!(fleet.counts().turns_received, 0, "a refused handoff delivers nothing");
}

#[tokio::test(start_paused = true)]
async fn a_long_runner_exchanges_its_turns_before_landing() {
    let fleet = TestDaemon::builder().start().await;
    let (_, snapshot) = deliver(&fleet, CrewMix::LongRunner).await;
    assert_eq!(snapshot.crews_completed, 2, "{snapshot:?}");
    assert_eq!(snapshot.turns_received, u64::from(2 * LONG_RUNNER_TURNS), "every task and reply is a delivered turn: {snapshot:?}");
}

// A long runner's governor and aide sit in separate vessels: `crew list` shows the governor the
// aide with its vessel, beside its own crew. (The brief's rendering of the same members is
// covered in flotilla-agent; the dummy environment holds the written brief out of reach.)
#[tokio::test(start_paused = true)]
async fn a_crew_sees_the_convoys_other_vessels_crew() {
    let fleet = TestDaemon::builder().agent("turn_delay_ms = 600000").start().await;
    let name = fleet.dispatch(CrewMix::LongRunner, DUMMY_FULFILMENT_KIND).await;
    let session = fleet
        .wait("the governor's session", |session: &ResourceObject<TerminalSession>| {
            session.spec.role == "governor" && session.metadata.labels.get("flotilla.work/convoy") == Some(&name)
        })
        .await;
    let flotilla_resources::TerminalSessionSource::Agent { context: session_context, .. } = session.spec.source else { panic!("agent") };
    let vessels = fleet.get::<Convoy>(&name).await.expect("convoy").status.expect("status").workflow_snapshot.expect("workflow").vessels;
    let aide = vessels.iter().find(|vessel| vessel.crew.iter().any(|crew| crew.role == "aide")).expect("the aide's vessel").name.clone();
    let governor = vessels.iter().find(|vessel| vessel.crew.iter().any(|crew| crew.role == "governor")).expect("governor's").name.clone();
    assert_ne!(aide, governor, "the aide sits in another vessel");
    let context = flotilla_protocol::query::CrewCommandContext {
        namespace: Some(NAMESPACE.into()),
        convoy: Some(name.clone()),
        vessel_ref: Some(session_context.vessel_ref),
        role: Some("governor".into()),
        ..Default::default()
    };
    let CommandValue::CrewList(list) = fleet.execute(CommandAction::QueryCrewList { context }).await else { panic!("a crew list") };
    let members = list.members.iter().map(|member| (member.role.as_str(), member.vessel.as_deref())).collect::<Vec<_>>();
    assert_eq!(members, [("governor", None), ("aide", Some(aide.as_str()))]);
}

// An environment its provider cannot make fails its convoy, whose explanation gives the
// provider's own reason.
#[tokio::test(start_paused = true)]
async fn an_environment_that_fails_to_realise_fails_its_convoy() {
    let fleet = TestDaemon::builder().environment("failure_rate = 1.0").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet
        .wait("Failed, with its reason", |found: &ResourceObject<Convoy>| {
            in_phase(&name, ConvoyPhase::Failed)(found) && found.status.as_ref().is_some_and(|status| status.message.is_some())
        })
        .await;
    assert_eq!(fleet.counts().sessions_launched, 0);
    let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name };
    let CommandValue::ConvoyExplanation(explanation) = fleet.execute(explain).await else { panic!("an explanation") };
    let message = explanation.message.expect("why it failed");
    assert!(message.contains("failed to realise (configured failure rate)"), "{message}");
}

fn supervise(convoy: &str, operation: CrewSupervisionAction) -> CommandAction {
    CommandAction::CrewSupervise {
        namespace: Some(NAMESPACE.into()),
        convoy: convoy.into(),
        vessel: "coder".into(),
        role: "coder".into(),
        operation,
        message: "Supervisor decision.".into(),
        actor_crew_id: None,
    }
}

// A crew cannot fail its own work; it stalls proposing failure, and a
// supervisor's decision fails the convoy.
#[tokio::test(start_paused = true)]
async fn a_failing_crew_proposes_failure_and_its_supervisor_fails_the_convoy() {
    let fleet = TestDaemon::builder().agent("fail_rate = 1.0").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    // The crew publishes its stall before the script records its failure. Wait for
    // accounting before supervision can tear down the crew session.
    fleet.wait("failure accounting", |_: &ResourceObject<Convoy>| fleet.counts().crews_failed > 0).await;
    assert_eq!(fleet.counts().crews_failed, 1);
    fleet.wait("a supervisable stall", stalled(&name)).await;
    let failed = fleet.execute(supervise(&name, CrewSupervisionAction::Fail)).await;
    assert!(!matches!(failed, CommandValue::Error { .. }), "{failed:?}");
    let crew_failed = |status: &ConvoyStatus| status.crew_work["coder"]["coder"].phase == CrewWorkPhase::Failed;
    fleet.wait("coder Failed", convoy(&name, crew_failed)).await;
    // A supervisor's failure decision ends the convoy, not just the crew.
    let ended = fleet.wait("Failed", in_phase(&name, ConvoyPhase::Failed)).await;
    assert!(ended.status.as_ref().expect("status").stalled.is_none(), "terminal convoys have no stall");
}

#[tokio::test(start_paused = true)]
async fn a_stalled_crew_resumes_on_supervision_and_lands() {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    // The crew publishes its stall before recording accounting; wait for both
    // before supervision resumes the script.
    fleet.wait("stall accounting", |_: &ResourceObject<Convoy>| fleet.counts().crews_stalled > 0).await;
    fleet.wait("a supervisable stall", stalled(&name)).await;
    assert_eq!(fleet.counts().crews_stalled, 1);
    let resumed = fleet.execute(supervise(&name, CrewSupervisionAction::Resume)).await;
    assert!(!matches!(resumed, CommandValue::Error { .. }), "{resumed:?}");
    fleet.wait("Landed", in_phase(&name, ConvoyPhase::Landed)).await;
}

// An access delivered to a convoy's crew is removed when the convoy ends, and one delivered into
// an environment when that environment ends, though neither record changes then: the convoy it
// held retires. Each record is applied while its convoy and place are live, so the reconcile its
// creation wakes keeps it.
#[tokio::test(start_paused = true)]
async fn access_deliveries_go_when_their_convoy_or_place_ends_and_the_convoy_retires() {
    use flotilla_resources::{access_delivery::access_key, AccessDelivery, AccessDeliverySpec};

    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait("a supervisable stall", stalled(&name)).await;
    let launch_of = flotilla_resources::convoy::launch_of(&name).to_owned();
    let environment = fleet
        .wait_row("the crew's environment", "environment", "", |row| {
            row["resource.name"].as_str().is_some_and(|name| name.starts_with(&format!("env-{launch_of}-")))
        })
        .await["resource.name"]
        .as_str()
        .expect("its name")
        .to_owned();
    // `env-<convoy>-<work>-<n>`: the coder's work, whose crew the access is delivered to.
    let work = environment
        .strip_prefix(&format!("env-{launch_of}-"))
        .and_then(|rest| rest.rsplit_once('-'))
        .map(|(work, _)| work.to_owned())
        .expect("the environment names its work");
    let local = fleet.list::<Host>().await.into_iter().next().expect("local host").metadata.name;
    let delivery = |access: String, place: String| AccessDeliverySpec {
        access: access.into(),
        place: place.into(),
        harness: "claude-code".into(),
        home: "/requesters/probe".into(),
        needs: Default::default(),
        retry: None,
    };
    // Its place is host-direct, which never ends: only the convoy's end removes it.
    fleet
        .apply::<AccessDelivery>(
            "to-the-crew",
            delivery(access_key("fleet", &name, &work, "coder"), flotilla_resources::host_direct_environment_name(&local)),
        )
        .await;
    // It names no convoy: only its place's end removes it.
    fleet.apply::<AccessDelivery>("into-the-environment", delivery("operator-probe".into(), environment.clone())).await;
    // Their creations' reconciles run while the convoy and the place are live, and keep both.
    tokio::time::sleep(Duration::from_secs(1)).await;
    for record in ["to-the-crew", "into-the-environment"] {
        assert!(fleet.get::<AccessDelivery>(record).await.is_some(), "{record} is kept while its convoy and place are live");
    }

    let abandoned = fleet
        .execute(CommandAction::ConvoyAbandon { namespace: Some(NAMESPACE.into()), name: name.clone(), reason: "end its accesses".into() })
        .await;
    assert!(!matches!(abandoned, CommandValue::Error { .. }), "{abandoned:?}");
    fleet.wait("Abandoned", in_phase(&name, ConvoyPhase::Abandoned)).await;
    fleet.wait_gone::<AccessDelivery>("to-the-crew").await;
    fleet.wait_gone::<AccessDelivery>("into-the-environment").await;
    retired(&fleet, &name).await;
}

// A dummy crew reaches the daemon as a real crew in its vessel does: its commands over the
// environment socket its vessel forwards, as the crew its Hello claims, and Claude Code's hooks
// over the hook route, so its attention is the hooks'. Its ledger is an artifact it put. A
// connection claiming another crew in the same environment is refused, and the fleet's crews
// were refused nothing.
#[tokio::test(start_paused = true)]
async fn a_crew_reaches_the_daemon_through_its_vessels_forward() {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait("a supervisable stall", stalled(&name)).await;
    let ours = |session: &ResourceObject<TerminalSession>| match &session.spec.source {
        flotilla_resources::TerminalSessionSource::Agent { context, .. } => {
            flotilla_resources::convoy::launch_of(&context.convoy) == flotilla_resources::convoy::launch_of(&name)
        }
        _ => false,
    };
    // The stalled crew's turn stopped: its Stop hook reports it idle.
    let hooked_idle = |session: &ResourceObject<TerminalSession>| {
        ours(session)
            && session.status.as_ref().and_then(|status| status.attention.as_ref()).is_some_and(|attention| {
                attention.state == flotilla_resources::TerminalAttentionState::Idle
                    && attention.source == flotilla_resources::TerminalAttentionSource::Hook
            })
    };
    let session = fleet.wait("the crew's hooks report it idle", hooked_idle).await;

    let socket = fleet.vendor().forward_target(&session.spec.env_ref).expect("the vessel forwards its daemon endpoint");
    let flotilla_resources::TerminalSessionSource::Agent { context, .. } = &session.spec.source else { unreachable!() };
    let forged = BTreeMap::from([
        ("FLOTILLA_NAMESPACE".to_string(), NAMESPACE.to_string()),
        ("FLOTILLA_CONVOY".to_string(), context.convoy.clone()),
        ("FLOTILLA_VESSEL".to_string(), context.vessel_ref.clone()),
        ("FLOTILLA_CREW_ROLE".to_string(), "coder".to_string()),
        ("FLOTILLA_CREW_ID".to_string(), "another-crew".to_string()),
        ("FLOTILLA_TERMINAL_SESSION".to_string(), session.metadata.name.clone()),
    ]);
    let refused = match flotilla_client::SocketDaemon::connect_with_crew_claims(
        &socket,
        flotilla_protocol::versions::Interface::Vessel,
        forged,
    )
    .await
    {
        Ok(client) => {
            let query = CommandAction::QueryCrewCapabilities { context: Default::default() };
            let command = flotilla_protocol::Command::builder().action(query).build();
            flotilla_daemon_api::daemon::DaemonHandle::execute_query(&*client, command, uuid::Uuid::new_v4()).await.is_err()
        }
        Err(_) => true,
    };
    assert!(refused, "a connection claiming a crew that is not placed here is refused");

    let resumed = fleet.execute(supervise(&name, CrewSupervisionAction::Resume)).await;
    assert!(!matches!(resumed, CommandValue::Error { .. }), "{resumed:?}");
    fleet.wait("Landed", in_phase(&name, ConvoyPhase::Landed)).await;
    let ledgers = fleet.list::<flotilla_resources::Artifact>().await;
    assert!(
        ledgers.iter().any(|artifact| artifact.spec.kind == "decision-ledger"
            && artifact.spec.producer == "coder"
            && flotilla_resources::convoy::launch_of(&artifact.spec.convoy) == flotilla_resources::convoy::launch_of(&name)),
        "the crew put its ledger: {ledgers:?}"
    );
    assert!(fleet.command_error_samples().is_empty(), "{:?}", fleet.command_error_samples());
}

// #3439: force the handoff-after-Done ordering without racing the scripts.
// A zero-task long runner finishes first; its aide then hands back work, which
// reopens the recipient; it delivers its convoy after handling that turn.
#[tokio::test(start_paused = true)]
async fn a_finished_long_runner_handles_a_late_handoff_and_lands() {
    let fleet = TestDaemon::builder().start().await;
    // Isolate the legacy same-vessel hand-back path. Normal peer tasks retain
    // their separate responsibilities on distinct vessels in the load catalog:
    // with the aide's needs equal to the governor's, allocation puts both in the
    // governor's vessel.
    let mut same_vessel = CrewMix::LongRunner.workflow(0);
    let needs = same_vessel.roles[0].needs.clone();
    same_vessel.roles[1].needs = needs;
    fleet.apply::<WorkflowTemplate>(CrewMix::LongRunner.workflow_name(), same_vessel).await;
    let name = fleet.dispatch(CrewMix::LongRunner, DUMMY_FULFILMENT_KIND).await;
    let ready = |status: &ConvoyStatus| {
        status.crew_work.get("governor").is_some_and(|crew| {
            crew.get("governor").is_some_and(|work| work.phase == CrewWorkPhase::Done)
                && crew.get("aide").is_some_and(|work| work.phase == CrewWorkPhase::Pending)
        })
    };
    fleet.wait("finished governor and available aide", convoy(&name, ready)).await;
    let session = fleet.wait("the governor's session", |session: &ResourceObject<TerminalSession>| session.spec.role == "governor").await;
    let flotilla_resources::TerminalSessionSource::Agent { context: session_context, .. } = session.spec.source else { panic!("agent") };
    let context = flotilla_protocol::query::CrewCommandContext {
        namespace: Some(NAMESPACE.into()),
        convoy: Some(name.clone()),
        vessel_ref: Some(session_context.vessel_ref),
        role: Some("aide".into()),
        ..Default::default()
    };
    let before = fleet.counts();
    let handed_off = fleet
        .execute(CommandAction::CrewHandoff {
            context: context.clone(),
            target: "governor".into(),
            message: "Done.".into(),
            carries: Vec::new(),
            reassign: Vec::new(),
        })
        .await;
    assert_eq!(handed_off, CommandValue::Ok);
    // The artificial sender is HandedBack, a terminal phase excluded from
    // derived Done. Keep this legacy handoff fixture's explicit operator override.
    let completed = fleet.execute(CommandAction::CrewComplete { context, message: None, disposition: None }).await;
    assert_eq!(completed, CommandValue::Ok);
    let landed = fleet.wait("Landed", in_phase(&name, ConvoyPhase::Landed)).await;
    assert_eq!(fleet.counts().turns_received, before.turns_received + 1, "the reopened governor receives the handoff turn");
    assert_eq!(
        landed.status.expect("status").crew_work["governor"]["governor"].completion_authority,
        flotilla_resources::WorkCompletionAuthority::Promises
    );
}

// The supervisor is eagerly launched with no claim, waits for a delivered
// review task, answers it across vessels, and reports so the convoy can land.
#[tokio::test(start_paused = true)]
async fn an_eager_supervisor_waits_for_work_and_lands_after_answering() {
    let fleet = TestDaemon::builder().start().await;
    let (_, snapshot) = deliver(&fleet, CrewMix::CoderSupervisor).await;
    assert_eq!(snapshot.crews_completed, 2, "{snapshot:?}");
    assert_eq!(snapshot.turns_received, 2, "the task and answer are delivered: {snapshot:?}");
    assert_eq!(snapshot.crews_stalled, 0, "{snapshot:?}");
}

// Behaviour: with no FleetDesignation the controllers keep running and explain names the missing
// record; once it is recorded the waiting convoy delivers without a restart. On the engine the
// Host keeps only conditions that can block, so health's diagnostic naming it is not recorded there.
#[tokio::test(start_paused = true)]
async fn a_missing_fleet_designation_waits_and_delivery_resumes_when_it_arrives() {
    let fleet = TestDaemon::builder().start().await;
    let removed = fleet
        .execute(CommandAction::ResourceDelete {
            namespace: NAMESPACE.into(),
            kind: "FleetDesignation".into(),
            name: FLEET_DESIGNATION_NAME.into(),
            replica_origin: None,
        })
        .await;
    assert!(!matches!(removed, CommandValue::Error { .. }), "{removed:?}");
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: name.clone() };
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let CommandValue::ConvoyExplanation(explained) = fleet.execute(explain.clone()).await else { panic!("an explanation") };
            if explained.warnings.iter().any(|warning| warning.contains("FleetDesignation `fleet` is missing")) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("explain names the missing FleetDesignation");
    let conditions = host_conditions(&fleet).await;
    assert!(conditions.iter().all(|c| c.condition_type != "Message/FleetDesignation"), "a diagnostic is not recorded: {conditions:?}");
    tokio::time::sleep(Duration::from_secs(1)).await;
    let conditions = host_conditions(&fleet).await;
    assert!(conditions.iter().all(|c| !c.condition_type.starts_with("Controller/")), "no controller exhausted its budget: {conditions:?}");
    let designation = FleetDesignationSpec {
        fleet: Some("lab".into()),
        project: "fleet".into(),
        image_cache: None,
        homes: Vec::new(),
        people: Vec::new(),
    };
    fleet.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation).await;
    fleet.wait("Landed", in_phase(&name, ConvoyPhase::Landed)).await;
    fleet
        .wait("health clearing the wait", |host: &ResourceObject<Host>| {
            host.status.as_ref().is_some_and(|status| status.conditions.iter().all(|c| c.condition_type != "Message/FleetDesignation"))
        })
        .await;
}

async fn host_conditions(fleet: &TestDaemon) -> Vec<flotilla_resources::HostCondition> {
    fleet.list::<Host>().await.into_iter().flat_map(|h| h.status.map(|s| s.conditions).unwrap_or_default()).collect()
}

// Behaviour (#3938): an operator sends as the operator role of the convoy's
// project. On the engine path a CLI message to a stalled crew and the
// operator's ruling each reach the crew's session, and the resumed convoy
// delivers. Each goes to its own stalled crew in its own fleet: whichever turn
// reaches a stalled crew first resumes it, and a later one may find its
// session already ended.
#[tokio::test(start_paused = true)]
async fn an_operators_message_reaches_the_crew_from_the_projects_operator() {
    operator_turn_scenario(true).await;
}

#[tokio::test(start_paused = true)]
async fn an_operators_ruling_reaches_the_crew_from_the_projects_operator() {
    operator_turn_scenario(false).await;
}

async fn operator_turn_scenario(noted: bool) {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait("a supervisable stall", stalled(&name)).await;
    let turns = fleet.counts().turns_received;
    let sent = if noted {
        fleet
            .execute(CommandAction::ConvoyResume {
                invocation: None,
                namespace: Some(NAMESPACE.into()),
                name: name.clone(),
                prompt: "Operator note: the API is stable now.".into(),
                vessel: None,
                role: None,
                reopen: false,
            })
            .await
    } else {
        fleet.execute(supervise(&name, CrewSupervisionAction::Resume)).await
    };
    assert!(!matches!(sent, CommandValue::Error { .. }), "{sent:?}");
    fleet.wait("Landed", in_phase(&name, ConvoyPhase::Landed)).await;
    assert_eq!(fleet.counts().turns_received, turns + 1, "the operator's turn reached the crew");
}

// Behaviour (regression, #4749): an operator's `convoy resume --prompt` and `convoy abandon` are
// the convoy verbs on the main socket, which flotillad builds before its runtime installs the
// engine's Convoy reads. Invoked on `ROLE@project` as the CLI invokes them, resume delivers the
// operator's turn to a stalled crew, which then lands, and abandon ends another stalled convoy:
// neither is refused as broken for want of a convoy table. Resume names its vessel by a lenient
// name, which it resolves, and answers whether the prompt was delivered or queued; a name no
// vessel of the convoy has is refused with the reason (#4760).
#[tokio::test(start_paused = true)]
async fn an_operator_resumes_and_abandons_convoys_through_their_verbs() {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let resumed = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let abandoned = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let subject = |convoy: &ResourceObject<Convoy>| format!("project:{}/convoy:{}", convoy.spec.project_ref, convoy.spec.role);
    let to_resume = subject(&fleet.wait("a supervisable stall", stalled(&resumed)).await);
    let to_abandon = subject(&fleet.wait("a supervisable stall", stalled(&abandoned)).await);
    let directory = tempfile::Builder::new().prefix("fv-").tempdir_in("/tmp").expect("socket directory");
    let socket = directory.path().join("flotilla.sock");
    let _serving = fleet.serve_socket(&socket);
    let turns = fleet.counts().turns_received;

    let prompt = "Operator note: the API is stable now.";
    let params = serde_json::json!({ "prompt": prompt, "vessel": "nowhere", "role": null });
    let (status, answer) = flotilla_daemon_testkit::front_door::invoke_verb(&socket, "convoy.resume", &to_resume, params).await;
    assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &serde_json::json!("refused")), "convoy.resume: {answer}");
    assert!(answer["outcomes"][0]["reason"].as_str().is_some_and(|reason| reason.contains("nowhere")), "convoy.resume: {answer}");
    let vessels = fleet.list::<flotilla_resources::Vessel>().await;
    let vessel = vessels.iter().find(|vessel| vessel.spec.convoy_ref == resumed).expect("the resumed convoy's vessel");
    let params = serde_json::json!({ "prompt": prompt, "vessel": vessel.spec.vessel_name, "role": null });
    let (status, answer) = flotilla_daemon_testkit::front_door::invoke_verb(&socket, "convoy.resume", &to_resume, params).await;
    assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &serde_json::json!("done")), "convoy.resume: {answer}");
    let told = &answer["outcomes"][0]["result"]["kind"];
    assert!(told == "convoy_brief_delivered" || told == "convoy_brief_queued", "convoy.resume says what became of the prompt: {answer}");
    fleet.wait("Landed", in_phase(&resumed, ConvoyPhase::Landed)).await;
    assert_eq!(fleet.counts().turns_received, turns + 1, "the operator's turn reached the crew");

    let (status, answer) = flotilla_daemon_testkit::front_door::invoke_verb(
        &socket,
        "convoy.abandon",
        &to_abandon,
        serde_json::json!({ "reason": "done with it" }),
    )
    .await;
    assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &serde_json::json!("done")), "convoy.abandon: {answer}");
    fleet.wait("Abandoned", in_phase(&abandoned, ConvoyPhase::Abandoned)).await;
}

/// The convoys of the `task` workflow the fleet holds.
async fn task_convoys(fleet: &TestDaemon) -> Vec<ResourceObject<Convoy>> {
    fleet.list::<Convoy>().await.into_iter().filter(|convoy| convoy.spec.workflow_ref == flotilla_resources::TASK_WORKFLOW).collect()
}

// Behaviour (#4968): a start through `convoy.start` with only a brief (and the fleet's one harness) admits a `task` convoy, whose
// one worker owes one report and no PR; the convoy lands once the worker submits the Markdown report
// it put. The same invocation sent again answers with the same convoy and admits no second one.
#[tokio::test(start_paused = true)]
async fn a_start_with_only_a_brief_lands_its_task_on_the_report() {
    let fleet = TestDaemon::builder().start().await;
    let directory = tempfile::Builder::new().prefix("fv-").tempdir_in("/tmp").expect("socket directory");
    let socket = directory.path().join("flotilla.sock");
    let _serving = fleet.serve_socket(&socket);
    let project = format!("project:{}", catalog::FLEET_PROJECT);
    // The brief and the agent alone: the dummy fleet runs only its dummy harness, which a real
    // start draws from the dispatch weights.
    let params = serde_json::json!({
        "brief": format!("Find where X is decided; report file:line.\n{SCRIPT_LINE_PREFIX} reporter"),
        "workflow": flotilla_resources::TASK_WORKFLOW,
        "agent": flotilla_dummy_fleet::DUMMY_AGENT_ADAPTER,
        "placement": DUMMY_FULFILMENT_KIND,
    });
    let start = || flotilla_daemon_testkit::front_door::invoke_verb_as(&socket, "convoy.start", &project, params.clone(), "start-1");
    let (status, answer) = start().await;
    assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &serde_json::json!("done")), "convoy.start: {answer}");
    let address = answer["outcomes"][0]["result"]["convoy"].as_str().expect("the convoy's address").to_owned();
    assert!(address.starts_with(&format!("{project}/convoy:")), "{address}");
    let [convoy] = task_convoys(&fleet).await.try_into().expect("one task convoy");
    let landed = fleet.wait("Landed", in_phase(&convoy.metadata.name, ConvoyPhase::Landed)).await;
    let promises = promises(&fleet, &landed.metadata.name, "work", "worker").await;
    let kinds: Vec<_> = promises.iter().map(|promise| (promise.kind, promise.state)).collect();
    assert_eq!(kinds, [(flotilla_resources::promises::PromiseKind::Report, flotilla_resources::promises::PromiseState::Kept)]);
    assert_eq!(fleet.counts().change_requests_opened, 0, "a task opens no PR");

    let (status, again) = start().await;
    assert_eq!((status, &again["outcomes"][0]["status"]), (200, &serde_json::json!("done")), "convoy.start again: {again}");
    assert_eq!(again["outcomes"][0]["result"]["convoy"].as_str(), Some(address.as_str()), "the same convoy answers");
    assert_eq!(task_convoys(&fleet).await.len(), 1, "a repeated invocation admits no second convoy");
}

// Behaviour (#4968): a start needing what no candidate offers is refused, the refusal naming the
// need, and no convoy is left queued for it.
#[tokio::test(start_paused = true)]
async fn a_start_needing_what_no_candidate_offers_is_refused_with_its_reason() {
    let fleet = TestDaemon::builder().start().await;
    let directory = tempfile::Builder::new().prefix("fv-").tempdir_in("/tmp").expect("socket directory");
    let socket = directory.path().join("flotilla.sock");
    let _serving = fleet.serve_socket(&socket);
    let project = format!("project:{}", catalog::FLEET_PROJECT);
    let params = serde_json::json!({
        "brief": "Train the model.",
        "workflow": flotilla_resources::TASK_WORKFLOW,
        "agent": flotilla_dummy_fleet::DUMMY_AGENT_ADAPTER,
        "needs": "hardware:gpu",
    });
    let (status, answer) = flotilla_daemon_testkit::front_door::invoke_verb(&socket, "convoy.start", &project, params).await;
    assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &serde_json::json!("refused")), "convoy.start: {answer}");
    let reason = answer["outcomes"][0]["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("gpu"), "the refusal names the need: {answer}");
    assert!(task_convoys(&fleet).await.is_empty(), "nothing is queued for the refused start");
}

// Behaviour: a resume names its message from the caller's invocation, so the same
// invocation sent again, before or after a restart, finds the message it sent: the crew receives
// one turn from it, and each send answers without error.
#[tokio::test(start_paused = true)]
async fn a_repeated_resume_invocation_delivers_one_message() {
    let mut fleet = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait("a supervisable stall", stalled(&name)).await;
    let turns = fleet.counts().turns_received;
    let resume = || CommandAction::ConvoyResume {
        namespace: Some(NAMESPACE.into()),
        name: name.clone(),
        prompt: "Operator note: the API is stable now.".into(),
        vessel: None,
        role: None,
        reopen: false,
        invocation: Some("invocation-1".into()),
    };
    for restart in [false, false, true] {
        if restart {
            fleet = fleet.restart().await;
        }
        let sent = fleet.execute(resume()).await;
        assert!(!matches!(sent, CommandValue::Error { .. }), "{sent:?}");
    }
    fleet.wait("Landed", in_phase(&name, ConvoyPhase::Landed)).await;
    assert_eq!(fleet.counts().turns_received, turns + 1, "the invocation's one turn reached the crew");
}

// Behaviour (#4957): a standing role keeps its one convoy until a person abandons it; then the
// role admits a new convoy under a new name, and the abandoned one stays ended.
#[tokio::test(start_paused = true)]
async fn a_standing_ensure_readmits_after_abandon() {
    use flotilla_resources::ConvoyEnsure;

    let fleet = TestDaemon::builder().start().await;
    let mut standing = CrewMix::Coder.workflow(LONG_RUNNER_TURNS);
    standing.exit = None;
    fleet.apply::<WorkflowTemplate>("engine-standing-workflow", standing).await;
    let forge = catalog::forge(&catalog_forge_url(&fleet).await);
    let repository = catalog::repository(&forge).expect("repository");
    let mut project = fleet.get::<flotilla_resources::Project>("fleet").await.expect("project").spec;
    project.repositories = vec![flotilla_resources::ProjectRepositorySpec::builder().repo(repository.key()).build()];
    fleet.apply::<flotilla_resources::Project>("fleet", project).await;
    let ensure = flotilla_resources::ConvoyEnsureSpec::builder()
        .project_ref("fleet".into())
        .role("governor".into())
        .workflow_ref("engine-standing-workflow".into())
        .placement_policy(DUMMY_FULFILMENT_KIND.into())
        .repositories(vec![repository.key()])
        .build();
    // Project operations' stamps, as they materialise an ensure: on the engine a definition keeps
    // only the stamps of its origin, so a source commit alone reads back as an operator's.
    let source = repository.key().to_string();
    apply_annotated::<ConvoyEnsure>(
        &fleet,
        "engine-standing",
        &[
            (flotilla_charter::ops_entry::MATERIALIZED_PROJECT_ANNOTATION, "fleet"),
            (flotilla_charter::ops_entry::SOURCE_REPOSITORY_ANNOTATION, source.as_str()),
            (flotilla_charter::ops_entry::SOURCE_COMMIT_ANNOTATION, "fixture"),
        ],
        ensure,
    )
    .await;
    let first = fleet
        .wait("a first generation", |convoy: &ResourceObject<Convoy>| {
            convoy.metadata.annotations.get(flotilla_resources::ENSURED_FROM_ANNOTATION).map(String::as_str) == Some("engine-standing")
        })
        .await
        .metadata
        .name;
    let open = |status: &ConvoyStatus| !status.phase.is_terminal();
    // Abandon refuses a convoy still moving out of Pending.
    fleet.wait("the first generation Active", in_phase(&first, ConvoyPhase::Active)).await;
    let abandoned = fleet
        .execute(CommandAction::ConvoyAbandon {
            namespace: Some(NAMESPACE.into()),
            name: first.clone(),
            reason: "exercise standing re-admission".into(),
        })
        .await;
    assert!(!matches!(abandoned, CommandValue::Error { .. }), "{abandoned:?}");
    // The ended generation waits out its backoff.
    let second = fleet
        .wait("a fresh generation after abandon", |next: &ResourceObject<Convoy>| {
            ensured_from(next, "engine-standing") && next.metadata.name != first
        })
        .await
        .metadata
        .name;
    fleet.wait("the next generation admitted", convoy(&second, open)).await;
    let ended = fleet.get::<Convoy>(&first).await.expect("the abandoned convoy");
    assert_eq!(ended.status.map(|status| status.phase), Some(ConvoyPhase::Abandoned), "the abandoned convoy stays ended");
    assert_eq!(generations_of(&fleet, "engine-standing").await.len(), 2, "one new admission, beside the abandoned convoy");
}

// Behaviour (#4851 O6, #4957): rolling a standing role relaunches its crew in the same convoy on
// the same branch. The convoy keeps its checkout of the branch (Git keeps one worktree per branch,
// as the dummy VCS does), so the relaunched vessel is served by it: nothing fails, no second convoy
// is admitted, and the crew's next launch runs.
#[tokio::test(start_paused = true)]
async fn rolling_a_standing_role_relaunches_its_crew_in_the_same_convoy() {
    use flotilla_resources::{ConvoyEnsure, Project, ProjectRepositorySpec};

    let fleet = TestDaemon::builder().start().await;
    let mut standing = CrewMix::Coder.workflow(LONG_RUNNER_TURNS);
    standing.exit = None;
    fleet.apply::<WorkflowTemplate>("rolled-workflow", standing.clone()).await;
    fleet.apply::<WorkflowTemplate>("rolled-workflow-next", standing).await;
    let forge = catalog::forge(&catalog_forge_url(&fleet).await);
    let repository = catalog::repository(&forge).expect("repository");
    let mut project = fleet.get::<Project>("fleet").await.expect("project").spec;
    project.repositories = vec![ProjectRepositorySpec::builder().repo(repository.key()).build()];
    fleet.apply::<Project>("fleet", project).await;
    let source = repository.key().to_string();
    let declare = |workflow: &'static str| {
        let ensure = flotilla_resources::ConvoyEnsureSpec::builder()
            .project_ref("fleet".into())
            .role("governor".into())
            .workflow_ref(workflow.into())
            .placement_policy(DUMMY_FULFILMENT_KIND.into())
            .repositories(vec![repository.key()])
            .build();
        let source = source.clone();
        let fleet = &fleet;
        async move {
            apply_annotated::<ConvoyEnsure>(
                fleet,
                "rolled-governor",
                &[
                    (flotilla_charter::ops_entry::MATERIALIZED_PROJECT_ANNOTATION, "fleet"),
                    (flotilla_charter::ops_entry::SOURCE_REPOSITORY_ANNOTATION, source.as_str()),
                    (flotilla_charter::ops_entry::SOURCE_COMMIT_ANNOTATION, "fixture"),
                ],
                ensure,
            )
            .await
        }
    };
    declare("rolled-workflow").await;
    let first = fleet.wait("the role's convoy", |convoy: &ResourceObject<Convoy>| ensured_from(convoy, "rolled-governor")).await;
    let first = first.metadata.name;
    fleet.wait("the convoy Active", in_phase(&first, ConvoyPhase::Active)).await;
    let ready = |vessel: &ResourceObject<flotilla_resources::Vessel>| {
        vessel.spec.convoy_ref == first
            && vessel.status.as_ref().is_some_and(|status| status.phase == flotilla_resources::VesselPhase::Ready)
    };
    let launched = fleet.wait("the crew's vessel ready", ready).await.metadata.name;

    declare("rolled-workflow-next").await;
    let rolled = fleet.execute(CommandAction::ConvoyEnsureRoll { namespace: NAMESPACE.into(), name: "rolled-governor".into() }).await;
    let CommandValue::ResourceReconciled { message, .. } = &rolled else { panic!("a roll: {rolled:?}") };
    assert!(message.starts_with(&format!("ConvoyEnsure/rolled-governor relaunched convoy {first} in place as launch ")), "{message}");
    assert!(message.contains("#2: "), "the crew's second launch, with what changed: {message}");
    finish_roll(&fleet, &first, &launched).await;
}

/// Waits for standing convoy `first`'s rolled crew to run in it on a vessel launched in place of
/// `launched`, and checks no other convoy was admitted and nothing failed.
async fn finish_roll(fleet: &TestDaemon, first: &str, launched: &str) {
    let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: first.to_owned() };
    let CommandValue::ConvoyExplanation(explained) = fleet.execute(explain).await else { panic!("an explanation") };
    let why: Vec<&str> = explained.launches.iter().map(|launch| launch.why.as_str()).collect();
    assert_eq!(why, ["admitted", "roll"], "{:?}", explained.launches);
    fleet
        .wait("the rolled crew's vessel ready", |vessel: &ResourceObject<flotilla_resources::Vessel>| {
            vessel.spec.convoy_ref == first
                && vessel.metadata.name != launched
                && vessel.status.as_ref().is_some_and(|status| status.phase == flotilla_resources::VesselPhase::Ready)
        })
        .await;
    let convoys = generations_of(fleet, "rolled-governor").await;
    assert_eq!(convoys.iter().map(|convoy| convoy.metadata.name.as_str()).collect::<Vec<_>>(), [first], "the roll keeps the one convoy");
    let status = convoys[0].status.as_ref().expect("status");
    assert_eq!(status.phase, ConvoyPhase::Active, "{:?}", status.message);
}

// Behaviour (#4818): a role is unique only within its project, while a repository may be a member
// of several. Two projects whose governor ensures share a repository each admit their governor, and
// both run, each on a branch naming its project.
#[tokio::test(start_paused = true)]
async fn two_projects_governors_sharing_a_repository_are_both_admitted_and_run() {
    use flotilla_resources::{ConvoyEnsure, Project, ProjectRepositorySpec};

    let fleet = TestDaemon::builder().start().await;
    let mut standing = CrewMix::Coder.workflow(LONG_RUNNER_TURNS);
    standing.exit = None;
    fleet.apply::<WorkflowTemplate>("engine-standing-workflow", standing).await;
    let forge = catalog::forge(&catalog_forge_url(&fleet).await);
    let repository = catalog::repository(&forge).expect("repository");
    let mut project = fleet.get::<Project>("fleet").await.expect("project").spec;
    project.repositories = vec![ProjectRepositorySpec::builder().repo(repository.key()).build()];
    fleet.apply::<Project>("fleet", project.clone()).await;
    project.display_name = "harbour".into();
    fleet.apply::<Project>("harbour", project).await;
    let source = repository.key().to_string();
    for project in ["fleet", "harbour"] {
        let ensure = flotilla_resources::ConvoyEnsureSpec::builder()
            .project_ref(project.into())
            .role("governor".into())
            .workflow_ref("engine-standing-workflow".into())
            .placement_policy(DUMMY_FULFILMENT_KIND.into())
            .repositories(vec![repository.key()])
            .build();
        apply_annotated::<ConvoyEnsure>(
            &fleet,
            &format!("{project}-governor"),
            &[
                (flotilla_charter::ops_entry::MATERIALIZED_PROJECT_ANNOTATION, project),
                (flotilla_charter::ops_entry::SOURCE_REPOSITORY_ANNOTATION, source.as_str()),
                (flotilla_charter::ops_entry::SOURCE_COMMIT_ANNOTATION, "fixture"),
            ],
            ensure,
        )
        .await;
    }
    for project in ["fleet", "harbour"] {
        let ensure = format!("{project}-governor");
        let governor =
            fleet.wait(&format!("{project}'s governor admitted"), |convoy: &ResourceObject<Convoy>| ensured_from(convoy, &ensure)).await;
        assert_eq!(governor.spec.r#ref.as_deref(), Some(format!("{project}/governor").as_str()), "the branch names the project");
        fleet.wait(&format!("{project}'s governor Active"), in_phase(&governor.metadata.name, ConvoyPhase::Active)).await;
    }
    assert_eq!(fleet.counts().command_errors, 0);
}

/// Apply `spec` as the `T` named `name`, with `annotations`, as `flotilla apply -f` does.
async fn apply_annotated<T: flotilla_resources::Resource>(fleet: &TestDaemon, name: &str, annotations: &[(&str, &str)], spec: T::Spec) {
    let annotations: serde_json::Map<_, _> = annotations.iter().map(|(key, value)| ((*key).to_string(), (*value).into())).collect();
    let document = serde_json::json!({
        "apiVersion": format!("{}/{}", T::API_PATHS.group, T::API_PATHS.version),
        "kind": T::API_PATHS.kind,
        "metadata": { "name": name, "namespace": NAMESPACE, "annotations": annotations },
        "spec": spec,
    });
    let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(matches!(applied, CommandValue::ResourceObject(_)), "apply {} {name}: {applied:?}", T::API_PATHS.kind);
}

/// The dummy forge's service URL, as the seeded Forge records it.
async fn catalog_forge_url(fleet: &TestDaemon) -> String {
    fleet.get::<flotilla_resources::Forge>(catalog::DUMMY_FORGE_ID).await.expect("dummy forge").spec.https_url
}

/// The generations of the standing role ensure `ensure` declares.
async fn generations_of(fleet: &TestDaemon, ensure: &str) -> Vec<ResourceObject<Convoy>> {
    fleet.every::<Convoy>().await.into_iter().filter(|convoy| ensured_from(convoy, ensure)).collect()
}

/// Whether `convoy` is a generation of the standing role ensure `ensure` declares.
fn ensured_from(convoy: &ResourceObject<Convoy>, ensure: &str) -> bool {
    convoy.metadata.annotations.get(flotilla_resources::ENSURED_FROM_ANNOTATION).map(String::as_str) == Some(ensure)
}

// A fixed admitted identity makes the dummy provider's seeded failure draw
// reproducible while the runtime still bootstraps and reconciles the convoy.
/// Requests a convoy of `workflow` with the role `role` in the Fleet project, as `flotilla
/// convoy create --project fleet` does, and returns the record name admission gave it.
async fn create_through_admission(fleet: &TestDaemon, role: &str, workflow: &str) -> String {
    let created = fleet.execute(catalog::dispatch(role, workflow, DUMMY_FULFILMENT_KIND)).await;
    assert!(matches!(created, CommandValue::ConvoyStarted { .. }), "create {role}: {created:?}");
    convoy_named(fleet, role).await
}

/// The record name of the convoy whose role is `role`.
pub(crate) async fn convoy_named(fleet: &TestDaemon, role: &str) -> String {
    fleet
        .every::<Convoy>()
        .await
        .into_iter()
        .find(|convoy| convoy.spec.role == role)
        .unwrap_or_else(|| panic!("no convoy {role}"))
        .metadata
        .name
}

// A real governor must resume a stalled coder and deliver its convoy.
#[tokio::test(start_paused = true)]
async fn crew_supervision_resumes_a_stalled_coder() {
    supervised_coder_scenario(CrewSupervisionAction::Resume).await;
}

// A failing crew proposes failure; its named governor must fail it.
#[tokio::test(start_paused = true)]
async fn crew_supervision_fails_a_failing_coder() {
    supervised_coder_scenario(CrewSupervisionAction::Fail).await;
}

async fn supervised_coder_scenario(action: CrewSupervisionAction) {
    use flotilla_environment::environment::dummy::dummy_draw;
    use flotilla_resources::SupervisionTarget;

    let (domain, agent) =
        if action == CrewSupervisionAction::Resume { ("crew-stall", "stall_rate = 0.5\n") } else { ("crew-failure", "fail_rate = 0.5\n") };
    // Explicitly cover a faulting coder and a healthy supervisor: the dummy crews draw on the
    // convoy's role, which the test chooses, not on the record name admission generates.
    let role = (0..128)
        .map(|n| format!("engine-supervised-{n}"))
        .find(|role| {
            dummy_draw(0, domain, &format!("{role}/coder/coder")) < 0.5
                && dummy_draw(0, domain, &format!("{role}/governor/governor")) >= 0.5
        })
        .expect("seeded case");
    let fleet = TestDaemon::builder().agent(agent).start().await;
    let mut workflow = CrewMix::CoderSupervisor.workflow(LONG_RUNNER_TURNS);
    workflow.supervision =
        Some(vec![SupervisionTarget::ConvoyCrew { vessel: "governor".into(), role: "governor".into() }, SupervisionTarget::Operator]);
    fleet.apply::<WorkflowTemplate>("engine-supervised", workflow).await;
    let name = create_through_admission(&fleet, &role, "engine-supervised").await;
    let supervised = |status: &ConvoyStatus| status.stalled.as_ref().is_some_and(|stall| stall.supervisor.is_some());
    fleet.wait("crew-supervised stall", convoy(&name, supervised)).await;
    let supervisor =
        fleet.wait("the governor's session", |session: &ResourceObject<TerminalSession>| session.spec.role == "governor").await;
    let actor = supervisor.status.expect("status").crew.expect("crew identity").id;
    let mut ruling = supervise(&name, action);
    if let CommandAction::CrewSupervise { actor_crew_id, .. } = &mut ruling {
        *actor_crew_id = Some(actor);
    }
    assert_eq!(fleet.execute(ruling).await, CommandValue::Ok, "the named crew supervisor can rule");
    let phase = if action == CrewSupervisionAction::Resume { ConvoyPhase::Landed } else { ConvoyPhase::Failed };
    fleet.wait("the ruling's outcome", in_phase(&name, phase)).await;
}

// Behaviour: the load fleet's standing governor, kept by its ConvoyEnsure, receives a stalled
// coder's supervision turn through the default project supervision, and resumes it with the
// command the turn gives; the coder's convoy lands with no operator ruling.
#[tokio::test(start_paused = true)]
async fn the_standing_governor_resumes_a_stalled_coder() {
    use flotilla_environment::environment::dummy::dummy_draw;

    // The governor's own draw sets the stall rate, so it never stalls; the role is one whose
    // coder does.
    let rate = dummy_draw(0, "crew-stall", &format!("{0}/{0}/{0}", catalog::GOVERNOR_ROLE));
    let role = (0..256)
        .map(|n| format!("governed-{n}"))
        .find(|role| dummy_draw(0, "crew-stall", &format!("{role}/coder/coder")) < rate)
        .expect("seeded case");
    let fleet = TestDaemon::builder().agent(&format!("stall_rate = {rate}\n")).start().await;
    for catalog::CatalogDocument { kind, name, document } in
        catalog::standing_governor_documents(&catalog_forge_url(&fleet).await).expect("governor documents")
    {
        let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
        assert!(matches!(applied, CommandValue::ResourceObject(_)), "apply {kind} {name}: {applied:?}");
    }
    let governor = fleet
        .wait("the standing governor's generation", |convoy: &ResourceObject<Convoy>| {
            convoy.metadata.annotations.get(flotilla_resources::ENSURED_FROM_ANNOTATION).map(String::as_str) == Some(catalog::GOVERNOR_ROLE)
        })
        .await
        .metadata
        .name;
    fleet.wait("the governor Active", in_phase(&governor, ConvoyPhase::Active)).await;
    let name = create_through_admission(&fleet, &role, CrewMix::Coder.workflow_name()).await;
    let governed = |status: &ConvoyStatus| {
        status.stalls.iter().filter_map(|stall| stall.supervisor.as_ref()).any(|supervisor| supervisor.convoy == governor)
    };
    fleet.wait("a stall the governor supervises", convoy(&name, governed)).await;
    fleet.wait("Landed", in_phase(&name, ConvoyPhase::Landed)).await;
    assert_eq!(fleet.counts().crews_stalled, 1, "only the coder stalled");
    assert_eq!(fleet.counts().command_errors, 0);
}

// Behaviour: a standing role's launches are named in address form (`project:P/convoy:R#n`),
// and the environment each vessel requests is named from its launch. That name becomes a
// Docker container name, a volume spec and host paths, so it must be a plain name component:
// no `:` or `/`, which Docker refuses with "too many colons".
#[tokio::test(start_paused = true)]
async fn a_standing_roles_environment_takes_a_docker_safe_name() {
    let fleet = TestDaemon::builder().start().await;
    for catalog::CatalogDocument { kind, name, document } in
        catalog::standing_governor_documents(&catalog_forge_url(&fleet).await).expect("governor documents")
    {
        let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
        assert!(matches!(applied, CommandValue::ResourceObject(_)), "apply {kind} {name}: {applied:?}");
    }
    let governor = fleet
        .wait("the standing governor's generation", |convoy: &ResourceObject<Convoy>| {
            convoy.metadata.annotations.get(flotilla_resources::ENSURED_FROM_ANNOTATION).map(String::as_str) == Some(catalog::GOVERNOR_ROLE)
        })
        .await
        .metadata
        .name;
    assert!(governor.contains(':') && governor.contains('/'), "a standing launch is named in address form: {governor}");
    fleet.wait("the governor Active", in_phase(&governor, ConvoyPhase::Active)).await;
    fleet
        .wait_row("the governor's vessel's environment", "environment", "", |row| {
            row["resource.name"].as_str().is_some_and(|name| name.contains("governor"))
        })
        .await;
    let environments: Vec<String> =
        fleet.rows("environment", "").await.into_iter().filter_map(|row| row["resource.name"].as_str().map(str::to_owned)).collect();
    // Docker's container name rule, which also keeps the name one path component.
    for name in &environments {
        let mut chars = name.chars();
        let valid = chars.next().is_some_and(|first| first.is_ascii_alphanumeric())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
        assert!(valid, "environment {name} is not a Docker-safe name; environments: {environments:?}");
    }
}

// A daemon restart restores its active convoy while the crew process survives.
// Its next submissions deliver the convoy without re-admission or a duplicate
// process launch.
#[tokio::test(start_paused = true)]
async fn a_daemon_restart_restores_an_active_convoy_and_lands() {
    let fleet = TestDaemon::builder().agent("turn_delay_ms = 3000").settings("host_name = \"restart-proof\"\n").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let before = fleet
        .wait("a launched coder before its first submission", |found: &ResourceObject<Convoy>| {
            found.metadata.name == name && fleet.counts().sessions_launched == 1
        })
        .await;
    let fleet = fleet.restart().await;
    let restored = fleet.get::<Convoy>(&name).await.expect("restored convoy");
    assert_eq!(restored.spec, before.spec, "the convoy's promises and seats survive restart");
    fleet.wait("Landed", in_phase(&name, ConvoyPhase::Landed)).await;
    assert_eq!(fleet.counts().sessions_launched, 1, "the surviving process is adopted");
}

// A convoy that ended with its change request open, before a restart, retires once the change
// request closes: the restarted daemon still resolves the ended convoy's submission.
#[tokio::test(start_paused = true)]
async fn a_convoy_ended_before_a_restart_retires_once_its_change_request_closes() {
    let fleet = TestDaemon::builder()
        .change_request("merge_after_ms = 300000\nclose_rate = 1.0")
        .settings("host_name = \"restart-proof\"\n")
        .start()
        .await;
    let name = abandoned_with_its_change_request_open(&fleet).await;
    let fleet = fleet.restart().await;
    retired(&fleet, &name).await;
}

/// A coder's convoy abandoned once its change request is submitted, while the change request is
/// still open.
async fn abandoned_with_its_change_request_open(fleet: &TestDaemon) -> String {
    let name = with_its_change_request_submitted(fleet).await;
    let abandoned = fleet
        .execute(CommandAction::ConvoyAbandon { namespace: Some(NAMESPACE.into()), name: name.clone(), reason: "end it".into() })
        .await;
    assert!(!matches!(abandoned, CommandValue::Error { .. }), "{abandoned:?}");
    fleet.wait("Abandoned", in_phase(&name, ConvoyPhase::Abandoned)).await;
    name
}

/// A coder's convoy once its change request is submitted.
async fn with_its_change_request_submitted(fleet: &TestDaemon) -> String {
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    change_request_submitted(fleet, &name).await;
    name
}

/// Waits until convoy `name`'s coder has submitted its change request.
async fn change_request_submitted(fleet: &TestDaemon, name: &str) {
    use flotilla_resources::promises::{PromiseKind, PromiseState};

    let submitted = |status: &ConvoyStatus| {
        status
            .promises
            .values()
            .flat_map(BTreeMap::values)
            .flatten()
            .any(|promise| promise.kind == PromiseKind::Pr && promise.state == PromiseState::Submitted)
    };
    fleet.wait("the coder's change request submitted", convoy(name, submitted)).await;
}

/// Waits until convoy `name` has retired.
async fn retired(fleet: &TestDaemon, name: &str) {
    fleet.wait_logged("convoy", name, "Retired").await;
}

// An ended crew session that nothing holds retires once its convoy has landed, and stays retired
// once the daemon restarts.
#[tokio::test(start_paused = true)]
async fn an_ended_session_that_nothing_holds_retires() {
    let fleet = TestDaemon::builder().start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let session = field(&session_of(&fleet, &name, "coder").await, "resource.name").expect("its name");
    fleet.wait("Landed", in_phase(&name, ConvoyPhase::Landed)).await;
    fleet.wait_logged("agent_session", &session, "Retired").await;
    let fleet = fleet.restart().await;
    fleet.wait_logged("agent_session", &session, "Retired").await;
    assert_eq!(session_state(&fleet, &session).await, None, "a retired session is not listed");
}

// A crew session whose change request is open stays Ended once its convoy is abandoned and its
// terminal gone, and retires when the change request closes.
#[tokio::test(start_paused = true)]
async fn a_session_whose_change_request_is_open_retires_once_it_closes() {
    let fleet = TestDaemon::builder().change_request("merge_after_ms = 300000\nclose_rate = 1.0").start().await;
    let name = abandoned_with_its_change_request_open(&fleet).await;
    let ended = session_reached(&fleet, &name, "coder", "Ended").await;
    let session = ended.get("resource.name").and_then(serde_json::Value::as_str).expect("its name").to_owned();
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(session_state(&fleet, &session).await.as_deref(), Some("Ended"), "the open change request holds it");
    fleet.wait_logged("agent_session", &session, "Retired").await;
}

// A convoy whose open change request holds it once it is abandoned stays in the `convoy` and
// `convoy_subjects` tables, as a binnacle-described client watching them reads them. When the change
// request closes the convoy retires: its rows leave both tables and the client's watches, and it
// still reads by name.
#[tokio::test(start_paused = true)]
async fn a_retired_convoy_leaves_the_described_tables_and_their_watches() {
    let fleet = TestDaemon::builder().change_request("merge_after_ms = 300000\nclose_rate = 1.0").start().await;
    let name = abandoned_with_its_change_request_open(&fleet).await;
    let mut convoys = Described::watch(&fleet, "convoy").await;
    let mut subjects = Described::watch(&fleet, "convoy_subjects").await;
    assert_eq!(convoys.rows_of(&name), 1, "the held convoy is listed");
    assert!(subjects.rows_of(&name) > 0, "its change request is listed");

    retired(&fleet, &name).await;
    convoys.until_none_of(&name).await;
    subjects.until_none_of(&name).await;
    let listed = |rows: Vec<flotilla_protocol::table::Row>| rows.iter().any(|row| field(row, "resource.name").as_deref() == Some(&name));
    assert!(!listed(fleet.rows("convoy", "").await), "a retired convoy is not listed");
    assert!(!listed(fleet.rows("convoy_subjects", "").await), "nor are its subjects");
    let read = fleet.get::<Convoy>(&name).await.expect("a retired convoy reads by name");
    assert_eq!(read.status.expect("status").phase, ConvoyPhase::Abandoned);
    let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: name.clone() };
    assert!(matches!(fleet.execute(explain).await, CommandValue::ConvoyExplanation(_)), "and explains");
}

/// A binnacle-described client of one table, fed by an operator's watch of it.
struct Described {
    source: binnacle_described::DescribedSource,
    watch: flotilla_daemon_testkit::daemon::TableWatch,
}

impl Described {
    /// The client once the watch has sent the table's rows.
    async fn watch(fleet: &TestDaemon, table: &str) -> Self {
        let mut source = binnacle_described::DescribedSource::new(table, binnacle_described::Scope::new(NAMESPACE));
        source.poll_request();
        let mut described = Self { source, watch: fleet.watch_table(table).await };
        while !matches!(described.next().await, flotilla_protocol::table::Message::Synced { .. }) {}
        described
    }

    /// The next message, as the client receives it.
    async fn next(&mut self) -> flotilla_protocol::table::Message {
        let message = self.watch.next().await;
        let line = serde_json::to_vec(&message).expect("a table message encodes");
        self.source.receive(binnacle_described::decode_json_line(&line).expect("a described message"));
        while self.source.poll_request().is_some() {}
        message
    }

    /// How many of the client's rows are record `name`'s.
    fn rows_of(&self, name: &str) -> usize {
        let schema = self.source.schema().expect("a schema");
        let field = schema.fields.iter().find(|field| field.name == "resource.name").expect("a record name field");
        let column = self.source.column_key(&field.name).expect("its column");
        let named = binnacle_described::typed(field, &binnacle_described::Wire::Text(name.into()));
        self.source.row_keys().iter().filter(|row| self.source.cell(**row, column) == Some(&named)).count()
    }

    /// Reads the watch until the client holds none of record `name`'s rows.
    async fn until_none_of(&mut self, name: &str) {
        let removed = async {
            while self.rows_of(name) > 0 {
                self.next().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(600), removed).await.expect("the watch removes the record's rows");
    }
}

// A stalled coder whose session is lost while its governor has not answered the stall, an
// unresolved message about it, stays Ended until the governor rules, then retires.
#[tokio::test(start_paused = true)]
async fn a_session_with_an_unresolved_message_retires_once_it_is_resolved() {
    use flotilla_environment::environment::dummy::dummy_draw;
    use flotilla_resources::SupervisionTarget;

    let role = (0..128)
        .map(|n| format!("retiring-{n}"))
        .find(|role| {
            dummy_draw(0, "crew-stall", &format!("{role}/coder/coder")) < 0.5
                && dummy_draw(0, "crew-stall", &format!("{role}/governor/governor")) >= 0.5
        })
        .expect("seeded case");
    let fleet = TestDaemon::builder().agent("stall_rate = 0.5\n").start().await;
    let mut workflow = CrewMix::CoderSupervisor.workflow(LONG_RUNNER_TURNS);
    workflow.supervision =
        Some(vec![SupervisionTarget::ConvoyCrew { vessel: "governor".into(), role: "governor".into() }, SupervisionTarget::Operator]);
    fleet.apply::<WorkflowTemplate>("retiring-supervised", workflow).await;
    let name = create_through_admission(&fleet, &role, "retiring-supervised").await;
    let supervised = |status: &ConvoyStatus| status.stalled.as_ref().is_some_and(|stall| stall.supervisor.is_some());
    fleet.wait("crew-supervised stall", convoy(&name, supervised)).await;
    let open = |row: &flotilla_protocol::table::Row| field(row, "state").as_deref() == Some("Open");
    let awaited =
        field(&fleet.wait_row("the stall awaits its governor", "awaiting_reply", "", open).await, "resource.name").expect("its name");
    assert!(fleet.lose_crew(&name, "coder"), "the coder's session vanishes from its pool");
    let session = field(&session_reached(&fleet, &name, "coder", "Ended").await, "resource.name").expect("its name");
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(session_state(&fleet, &session).await.as_deref(), Some("Ended"), "the unanswered stall holds it");

    let supervisor =
        fleet.wait("the governor's session", |session: &ResourceObject<TerminalSession>| session.spec.role == "governor").await;
    let mut ruling = supervise(&name, CrewSupervisionAction::Resume);
    if let CommandAction::CrewSupervise { actor_crew_id, .. } = &mut ruling {
        *actor_crew_id = Some(supervisor.status.expect("status").crew.expect("crew identity").id);
    }
    assert_eq!(fleet.execute(ruling).await, CommandValue::Ok, "the governor rules");
    fleet.wait_logged("agent_session", &session, "Retired").await;
    let answered = log_sequence(&fleet, "awaiting_reply.log", &awaited, |state| state != "Open").await;
    let retired = log_sequence(&fleet, "agent_session.log", &session, |state| state == "Retired").await;
    assert!(answered < retired, "it retired only once the stall was answered ({answered} < {retired})");
}

/// The sequence of the first `table` log entry of record `name` into a state `to` accepts.
async fn log_sequence(fleet: &TestDaemon, table: &str, name: &str, to: impl Fn(&str) -> bool) -> u64 {
    let rows = fleet.rows(table, "").await;
    let entry =
        rows.into_iter().find(|entry| field(entry, "name").as_deref() == Some(name) && field(entry, "to").is_some_and(|state| to(&state)));
    entry
        .and_then(|entry| entry.get("sequence").and_then(serde_json::Value::as_u64))
        .unwrap_or_else(|| panic!("{table}: no entry for {name}"))
}

fn field(row: &flotilla_protocol::table::Row, name: &str) -> Option<String> {
    row.get(name).and_then(serde_json::Value::as_str).map(str::to_owned)
}

/// Waits until the session of `role` in convoy `convoy` has reached `state`.
async fn session_reached(fleet: &TestDaemon, convoy: &str, role: &str, state: &str) -> flotilla_protocol::table::Row {
    let text = |row: &flotilla_protocol::table::Row, field: &str| row.get(field).and_then(serde_json::Value::as_str).map(str::to_owned);
    fleet
        .wait_reached(state, "agent_session", state, |row| {
            text(row, "convoy").as_deref() == Some(convoy) && text(row, "role").as_deref() == Some(role)
        })
        .await
}

/// The session of `role` in convoy `convoy`, once it is listed.
async fn session_of(fleet: &TestDaemon, convoy: &str, role: &str) -> flotilla_protocol::table::Row {
    fleet
        .wait_row("listed", "agent_session", "", |row| {
            field(row, "convoy").as_deref() == Some(convoy) && field(row, "role").as_deref() == Some(role)
        })
        .await
}

/// The state of session `session`, as its listing reads it.
async fn session_state(fleet: &TestDaemon, session: &str) -> Option<String> {
    let rows = fleet.rows("agent_session", "").await;
    field(&rows.into_iter().find(|row| field(row, "resource.name").as_deref() == Some(session))?, "state")
}

// A change request that closes while no daemon runs releases its ended convoy, abandoned or
// failed, once the daemon starts again.
#[tokio::test(start_paused = true)]
async fn a_change_request_closed_before_a_restart_releases_its_abandoned_convoy() {
    released_after_a_restart(false).await;
}

#[tokio::test(start_paused = true)]
async fn a_change_request_closed_before_a_restart_releases_its_failed_convoy() {
    released_after_a_restart(true).await;
}

/// Ends a convoy once its coder submitted its change request, while that is open, then restarts
/// the daemon once the change request closed while it was down. A failed convoy's reviewer fails
/// at the start, and a supervisor fails its work.
async fn released_after_a_restart(failed: bool) {
    use flotilla_environment::environment::dummy::dummy_draw;

    // The coder's own draw sets the failure rate, so it never fails; the role is one whose
    // reviewer does.
    let rate = dummy_draw(0, "crew-failure", "ending/coder/coder");
    let role = (0..256)
        .map(|n| format!("ending-{n}"))
        .find(|role| {
            dummy_draw(0, "crew-failure", &format!("{role}/coder/reviewer")) < rate
                && dummy_draw(0, "crew-failure", &format!("{role}/coder/coder")) >= rate
        })
        .expect("seeded case");
    let agent = if failed { format!("fail_rate = {rate}\n") } else { String::new() };
    let fleet = TestDaemon::builder()
        .change_request("merge_after_ms = 300000\nclose_rate = 1.0")
        .agent(&agent)
        .settings("host_name = \"restart-proof\"\n")
        .start()
        .await;
    let name = if failed {
        let name = create_through_admission(&fleet, &role, CrewMix::CoderReviewer.workflow_name()).await;
        change_request_submitted(&fleet, &name).await;
        fleet.wait("the reviewer's stall", stalled(&name)).await;
        let fail = CommandAction::CrewSupervise {
            namespace: Some(NAMESPACE.into()),
            convoy: name.clone(),
            vessel: "coder".into(),
            role: "reviewer".into(),
            operation: CrewSupervisionAction::Fail,
            message: "Supervisor decision.".into(),
            actor_crew_id: None,
        };
        assert_eq!(fleet.execute(fail).await, CommandValue::Ok);
        fleet.wait("Failed", in_phase(&name, ConvoyPhase::Failed)).await;
        name
    } else {
        abandoned_with_its_change_request_open(&fleet).await
    };
    let stopped = fleet.stop().await;
    // The forge closes the change request while the daemon is down.
    tokio::time::sleep(Duration::from_secs(600)).await;
    let fleet = stopped.start().await;
    retired(&fleet, &name).await;
}

// An operator's retraction of an ended convoy's submitted promise is the operator's verdict on its
// submission, and the convoy it held retires.
#[tokio::test(start_paused = true)]
async fn retracting_an_ended_convoys_submitted_promise_retires_it() {
    use flotilla_resources::promises::PromiseState;

    let fleet = TestDaemon::builder().change_request("merge_after_ms = 300000").start().await;
    let name = abandoned_with_its_change_request_open(&fleet).await;
    let retracted = fleet
        .execute(CommandAction::ConvoyPromiseVerdict {
            convoy: name.clone(),
            promise: "template/pr".into(),
            keep: false,
            reason: "its PR is not going anywhere".into(),
        })
        .await;
    assert_eq!(retracted, CommandValue::Ok);
    let promises = promises(&fleet, &name, "coder", "coder").await;
    let promise = promises.iter().find(|promise| promise.id == "template/pr").expect("the pr promise");
    assert_eq!(promise.state, PromiseState::Retracted);
    let verdict = promise.submissions.last().and_then(|submission| submission.verdict.as_ref()).expect("a verdict on the submission");
    assert_eq!((verdict.accepted, verdict.who.as_str(), verdict.why.as_str()), (false, "operator", "its PR is not going anywhere"));
    retired(&fleet, &name).await;
}

// A daemon restart in the middle of a long runner's exchange, with the crews' processes
// surviving as a real harness's do, keeps one holder of each role: the crews' turns to each other
// deliver after it without a refused command.
#[tokio::test(start_paused = true)]
async fn a_long_runner_exchange_survives_a_daemon_restart() {
    let fleet = TestDaemon::builder().settings("host_name = \"restart-proof\"\n").start().await;
    let name = fleet.dispatch(CrewMix::LongRunner, DUMMY_FULFILMENT_KIND).await;
    fleet
        .wait("both crews launched and exchanging turns", |found: &ResourceObject<TerminalSession>| {
            found.spec.role == "aide" && fleet.counts().sessions_launched == 2 && fleet.counts().turns_received >= 2
        })
        .await;
    let fleet = fleet.restart().await;
    fleet.wait("Landed", in_phase(&name, ConvoyPhase::Landed)).await;
    let counts = fleet.counts();
    assert_eq!(counts.command_errors, 0, "{counts:?}: {:?}", fleet.command_error_samples());
}

// A daemon restart between a coder's change request and its reviewer's answer, with the crews'
// processes surviving, acts on each turn once: one change request, one launch of each crew, and
// the convoy lands.
#[tokio::test(start_paused = true)]
async fn a_restart_mid_review_acts_on_each_turn_once_and_lands() {
    let fleet = TestDaemon::builder().agent("turn_delay_ms = 3000").settings("host_name = \"restart-proof\"\n").start().await;
    let name = fleet.dispatch(CrewMix::CoderReviewer, DUMMY_FULFILMENT_KIND).await;
    mid_review(&fleet, &name).await;
    let fleet = fleet.restart().await;
    acted_on_each_turn_once(&fleet, &name).await;
}

// As above, but the daemon's process ends, and the dummy fleet with it: the next process's fleet
// restores the vendor's backing, the sessions and their crews, and the forge from its state file,
// as a real host's Docker, cleat and forge outlive flotillad. The crews resume where they were.
#[tokio::test(start_paused = true)]
async fn a_process_restart_mid_review_acts_on_each_turn_once_and_lands() {
    let fleet = TestDaemon::builder().agent("turn_delay_ms = 3000").settings("host_name = \"restart-proof\"\n").start().await;
    let name = fleet.dispatch(CrewMix::CoderReviewer, DUMMY_FULFILMENT_KIND).await;
    mid_review(&fleet, &name).await;
    let fleet = fleet.restart_process().await;
    acted_on_each_turn_once(&fleet, &name).await;
    assert_eq!(fleet.counts().environments_provisioned, 1, "the vendor's backing is adopted, not replaced");
}

// Behaviour: a crew relaunched into a role that has kept promises is told what its role
// delivered, and does not deliver it again. The coder's process ends after its change request is
// kept, while it waits on its review; its relaunch, briefed with the kept change request, opens
// no second one and asks for no second review, and the convoy lands on the reviewer's answer.
// The dummy forge opens one change request per branch, so the review turns tell the two apart.
#[tokio::test(start_paused = true)]
async fn a_coder_relaunched_after_its_change_request_is_kept_does_not_deliver_it_again() {
    use flotilla_resources::promises::{PromiseKind, PromiseState};

    let fleet = TestDaemon::builder().agent("turn_delay_ms = 3000").start().await;
    let name = fleet.dispatch(CrewMix::CoderReviewer, DUMMY_FULFILMENT_KIND).await;
    let kept = async {
        loop {
            let prs = promises(&fleet, &name, "coder", "coder").await;
            if prs.iter().any(|promise| promise.kind == PromiseKind::Pr && promise.state == PromiseState::Kept) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(600), kept).await.expect("the coder's change request is kept");
    assert_eq!(fleet.counts().crews_completed, 0, "the review is not yet answered: {:?}", fleet.counts());
    assert!(fleet.end_crew(&name, "coder"), "the coder's process ends");
    fleet.wait("Landed", in_phase(&name, ConvoyPhase::Landed)).await;
    let counts = fleet.counts();
    assert_eq!(
        (counts.change_requests_opened, counts.sessions_launched, counts.turns_received),
        (1, 3, 2),
        "one change request, the coder relaunched once, one review request and its answer: {counts:?}"
    );
    assert_eq!(counts.command_errors, 0, "{counts:?}: {:?}", fleet.command_error_samples());
}

// When the terminal refuses submissions, as cleat does while a composer holds text, message
// delivery keeps each turn queued and retries it: the convoy still lands with each turn acted on
// once, and no crew command fails. Turns are short (still past the second of work that confirms a
// delivery), so the retry pass fits in the wait.
#[tokio::test(start_paused = true)]
async fn refused_submissions_are_retried_and_each_turn_lands_once() {
    let fleet = TestDaemon::builder().agent("turn_delay_ms = 2000").terminal("refusal_rate = 0.5").start().await;
    let name = fleet.dispatch(CrewMix::CoderReviewer, DUMMY_FULFILMENT_KIND).await;
    acted_on_each_turn_once(&fleet, &name).await;
    assert!(fleet.counts().submissions_refused > 0, "{:?}", fleet.counts());
}

async fn mid_review(fleet: &TestDaemon, name: &str) {
    fleet
        .wait("the coder's change request, before the review is answered", |found: &ResourceObject<Convoy>| {
            let counts = fleet.counts();
            found.metadata.name == name
                && counts.change_requests_opened == 1
                && counts.sessions_launched == 2
                && counts.crews_completed == 0
        })
        .await;
}

async fn acted_on_each_turn_once(fleet: &TestDaemon, name: &str) {
    fleet.wait("Landed", in_phase(name, ConvoyPhase::Landed)).await;
    let counts = fleet.counts();
    assert_eq!((counts.change_requests_opened, counts.sessions_launched, counts.turns_received), (1, 2, 2), "{counts:?}");
    assert_eq!(counts.command_errors, 0, "{counts:?}: {:?}", fleet.command_error_samples());
    let prs = promises(fleet, name, "coder", "coder").await;
    let kept = prs.iter().filter(|p| p.kind == flotilla_resources::promises::PromiseKind::Pr).collect::<Vec<_>>();
    assert_eq!(kept.len(), 1, "one change-request promise: {kept:?}");
}

// Behaviour (#3824 layer 8b, #4957): a standing role keeps its one convoy. A crew launch whose
// vessel fails is a strike; once its backoff passes the crew is relaunched in the same convoy, and
// at the third strike the role is held, its convoy open with no crew running. The hold is an
// attention from the standing role in its project's operator inbox; the person sees it in
// `message inbox`, and acknowledging it resumes the crew in the same convoy.
#[tokio::test(start_paused = true)]
async fn a_failing_standing_crew_relaunches_in_its_convoy_until_held_and_resumes_on_acknowledgement() {
    use flotilla_charter::ops_entry::{
        MATERIALIZED_PROJECT_ANNOTATION, SOURCE_COMMIT_ANNOTATION, SOURCE_ENTRY_PATH_ANNOTATION, SOURCE_REPOSITORY_ANNOTATION,
    };
    use flotilla_protocol::StandingRoleHold;
    use flotilla_resources::{ConvoyEnsure, ConvoyEnsureSpec, Project, ProjectRepositoryRole, ProjectRepositorySpec};

    let fleet = TestDaemon::builder().start().await;
    let forge = catalog::forge(&catalog_forge_url(&fleet).await);
    let repository = catalog::repository(&forge).expect("repository").key();
    // A standing role runs until it is stopped: its workflow declares no exit.
    let mut workflow = CrewMix::Coder.workflow(LONG_RUNNER_TURNS);
    workflow.exit = None;
    fleet.apply::<WorkflowTemplate>("standing-coder", workflow).await;
    let project = flotilla_resources::ProjectSpec::builder()
        .display_name("Standing".to_string())
        .default_workflow_ref(CrewMix::Coder.workflow_name().to_string())
        .repositories(vec![ProjectRepositorySpec {
            charter_store: None,
            repo: repository.clone(),
            alias: Some("app".into()),
            roles: std::collections::BTreeSet::from([ProjectRepositoryRole::Code]),
            subpath: None,
            subpaths: Vec::new(),
            default_branch: Some("main".into()),
        }])
        .build();
    fleet.apply::<Project>("standing", project).await;
    let source = repository.to_string();
    let annotations = [
        (MATERIALIZED_PROJECT_ANNOTATION, "standing"),
        (SOURCE_REPOSITORY_ANNOTATION, source.as_str()),
        (SOURCE_COMMIT_ANNOTATION, "abc123"),
        (SOURCE_ENTRY_PATH_ANNOTATION, "ops/quartermaster.md"),
    ];
    let ensure = ConvoyEnsureSpec {
        project_ref: "standing".into(),
        role: "quartermaster".into(),
        driver_ref: None,
        workflow_ref: "standing-coder".into(),
        placement_policy: Some(DUMMY_FULFILMENT_KIND.into()),
        escalation_reason: None,
        repositories: vec![repository.clone()],
        presents_as: None,
        agent_overrides: Vec::new(),
    };
    // Each crew launch fails before provisioning, as the vendor refuses its vessel: a strike. An
    // operator's abandon would not be one (decision 78(3)).
    fleet.vendor().refuse_provisioning(true);
    apply_annotated::<ConvoyEnsure>(&fleet, "quartermaster", &annotations, ensure).await;

    let convoys = || generations_of(&fleet, "quartermaster");
    let convoy = fleet.wait("the role's convoy", |convoy: &ResourceObject<Convoy>| ensured_from(convoy, "quartermaster")).await;
    let convoy = convoy.metadata.name;
    // Each failed launch waits out its backoff, then relaunches in the convoy.
    let held = |set: &flotilla_protocol::ResultSet| {
        set.rows
            .as_standing_roles()
            .into_iter()
            .flatten()
            .any(|row| row.resource.name == "quartermaster" && row.hold == Some(StandingRoleHold::RestartLimit))
    };
    let set = fleet.wait_query(flotilla_protocol::QueryId::StandingRoles { scope: None }, held).await;
    let role = set.rows.as_standing_roles().into_iter().flatten().find(|row| row.resource.name == "quartermaster").expect("the role");
    assert_eq!((role.strikes, role.convoy_ref.as_deref()), (3, Some(convoy.as_str())), "three failed launches hold the role on its convoy");
    let held_convoys = convoys().await;
    assert_eq!(held_convoys.len(), 1, "the role keeps one convoy");
    assert!(held_convoys[0].status.as_ref().is_some_and(|status| !status.phase.is_terminal()), "the held convoy stays open");
    let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: convoy.clone() };
    let CommandValue::ConvoyExplanation(explained) = fleet.execute(explain.clone()).await else { panic!("an explanation") };
    let why: Vec<&str> = explained.launches.iter().map(|launch| launch.why.as_str()).collect();
    assert_eq!(why, ["admitted", "failure", "failure"], "each failure before the hold relaunched the crew: {:?}", explained.launches);

    let inbox = CommandAction::PersonInbox { namespace: Some(NAMESPACE.into()) };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let item = loop {
        let CommandValue::PersonInbox(listing) = fleet.execute(inbox.clone()).await else { panic!("a person inbox") };
        // The standing role may also report config drift on a generation; the hold is the one
        // that gives the restart limit's reason.
        let reason = flotilla_admission::reconcilers::convoy_ensure::restart_limit_reason(3);
        if let Some(item) = listing.items.into_iter().find(|item| item.sender == "fleet:lab/role:standing" && item.body == reason) {
            break item;
        }
        assert!(tokio::time::Instant::now() < deadline, "the hold never reached a person");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    // The charter declares no role the person holds, so the hold is in their own inbox (#4720).
    assert_eq!(item.inbox, "fleet:lab/role:operator");
    assert_eq!(item.expects, "nothing");
    // Past the backoff the next launch would have waited.
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    let CommandValue::ConvoyExplanation(explained) = fleet.execute(explain.clone()).await else { panic!("an explanation") };
    assert_eq!(explained.launches.len(), 3, "the hold holds until a person acknowledges it");

    // The standing role hears no replies: an answer is refused with why, and the hold still waits
    // (#5060).
    let answered = fleet
        .execute(CommandAction::PersonAnswer { namespace: Some(NAMESPACE.into()), message: item.message.clone(), body: "ok".into() })
        .await;
    let CommandValue::Error { message: refused } = answered else { panic!("an answer to the standing role is refused: {answered:?}") };
    assert!(refused.contains("the fleet's `standing` role, which hears no replies"), "{refused}");
    let CommandValue::PersonInbox(listing) = fleet.execute(inbox.clone()).await else { panic!("a person inbox") };
    assert!(listing.items.iter().any(|left| left.message == item.message), "a refused answer leaves the hold waiting");

    fleet.vendor().refuse_provisioning(false);
    let acknowledged =
        fleet.execute(CommandAction::PersonAcknowledge { namespace: Some(NAMESPACE.into()), message: item.message.clone() }).await;
    assert_eq!(acknowledged, CommandValue::Ok);
    // Released, the crew relaunches in the same convoy and runs.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10 * 60);
    loop {
        let CommandValue::ConvoyExplanation(explained) = fleet.execute(explain.clone()).await else { panic!("an explanation") };
        if explained.launches.last().is_some_and(|launch| launch.why == "relaunch") {
            let resumed = &explained.launches.last().expect("the resume").launches;
            assert!(resumed.len() == 1 && resumed[0].ends_with("#4"), "the crew's fourth launch: {resumed:?}");
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "the acknowledged hold never resumed the crew: {:?}", explained.launches);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    fleet
        .wait("the resumed crew running", |convoy: &ResourceObject<Convoy>| {
            convoy.metadata.name == held_convoys[0].metadata.name
                && convoy.status.as_ref().is_some_and(|status| status.phase == ConvoyPhase::Active)
        })
        .await;
    assert_eq!(convoys().await.len(), 1, "resumed, the role still keeps one convoy");
    let CommandValue::PersonInbox(listing) = fleet.execute(inbox).await else { panic!("a person inbox") };
    assert!(listing.items.iter().all(|left| left.message != item.message), "an acknowledged hold waits no more");
}

/// Applies Project `project` over the catalog repository, whose charter declares `held` roles
/// held by `principal:operator`, and creates convoy `name` in it, whose ladder ends at
/// `principal:operator`: its record name.
pub(crate) async fn stalling_convoy_in(fleet: &TestDaemon, project: &str, held: &[&str], name: &str) -> String {
    use flotilla_resources::{Project, ProjectRepositoryRole, ProjectRepositorySpec, RoleDefinition, SupervisionTarget};

    let forge = catalog::forge(&catalog_forge_url(fleet).await);
    let repository = catalog::repository(&forge).expect("repository");
    let declared = flotilla_resources::ProjectSpec::builder()
        .display_name(project.to_string())
        .default_workflow_ref(CrewMix::Coder.workflow_name().to_string())
        .repositories(vec![ProjectRepositorySpec {
            charter_store: None,
            repo: repository.key(),
            alias: Some("app".into()),
            roles: std::collections::BTreeSet::from([ProjectRepositoryRole::Code]),
            subpath: None,
            subpaths: Vec::new(),
            default_branch: Some("main".into()),
        }])
        .role_definitions(
            held.iter()
                .map(|role| ((*role).to_owned(), RoleDefinition { principal: Some("principal:operator".into()), ..Default::default() }))
                .collect(),
        )
        .build();
    fleet.apply::<Project>(project, declared).await;
    let mut workflow = CrewMix::Coder.workflow(LONG_RUNNER_TURNS);
    workflow.supervision = Some(vec![
        SupervisionTarget::ProjectCrew { convoy_role: "governor".into(), vessel: String::new(), role: "governor".into() },
        SupervisionTarget::Address { address: "principal:operator".into() },
    ]);
    fleet.apply::<WorkflowTemplate>(name, workflow).await;
    let mut start = catalog::dispatch(name, name, DUMMY_FULFILMENT_KIND);
    let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
    intent.project_ref = project.into();
    let created = fleet.execute(start).await;
    assert!(matches!(created, CommandValue::ConvoyStarted { .. }), "create {name}: {created:?}");
    convoy_named(fleet, name).await
}

/// The stall from convoy `name`'s coder waiting in the operator's `message inbox`, which lists only
/// the messages still waiting, once it is there.
async fn stall_in_person_inbox(fleet: &TestDaemon, project: &str, name: &str) -> flotilla_protocol::PersonInboxItem {
    let inbox = CommandAction::PersonInbox { namespace: Some(NAMESPACE.into()) };
    let prefix = format!("project:{project}/convoy:");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let CommandValue::PersonInbox(listing) = fleet.execute(inbox.clone()).await else { panic!("a person inbox") };
        if let Some(item) = listing.items.into_iter().find(|item| item.sender.starts_with(&prefix) && item.sender.ends_with("/role:coder"))
        {
            return item;
        }
        let stall = fleet.get::<Convoy>(name).await.and_then(|convoy| convoy.status).and_then(|status| status.stalled);
        assert!(tokio::time::Instant::now() < deadline, "the stall never reached the operator: {stall:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

// Behaviour (#4720): a crew stall whose ladder ends at a person, in a project whose
// charter declares no role that person holds, reaches the person's own inbox, the
// fleet's operator role, where `message inbox` lists it waiting with its evidence;
// the convoy's stall records no failed delivery. Was #4323's lost escalation.
#[tokio::test(start_paused = true)]
async fn a_stall_ending_at_a_person_who_holds_no_project_role_reaches_their_own_inbox() {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let name = stalling_convoy_in(&fleet, "unheld", &[], "to-the-person").await;
    fleet.wait("a stall", stalled(&name)).await;

    let item = stall_in_person_inbox(&fleet, "unheld", &name).await;
    assert_eq!(item.inbox, "fleet:lab/role:operator", "{item:?}");
    assert!(item.body.contains("Evidence: dummy crew stalled at its configured rate"), "the stall's evidence: {item:?}");
    let stall = fleet.get::<Convoy>(&name).await.and_then(|convoy| convoy.status).and_then(|status| status.stalled);
    let stall = stall.expect("still stalled");
    assert!(!stall.evidence.contains("delivery failed"), "{stall:?}");
    // The person acts on it there: acknowledged, it waits no more.
    let acknowledged =
        fleet.execute(CommandAction::PersonAcknowledge { namespace: Some(NAMESPACE.into()), message: item.message.clone() }).await;
    assert_eq!(acknowledged, CommandValue::Ok);
    let CommandValue::PersonInbox(listing) = fleet.execute(CommandAction::PersonInbox { namespace: Some(NAMESPACE.into()) }).await else {
        panic!("a person inbox")
    };
    assert!(listing.items.iter().all(|left| left.message != item.message), "{listing:?}");
}

// Behaviour (#3938, kept by #4720): when the project's charter declares the person holds a
// role there, a stall ending at that person reaches that role's inbox.
#[tokio::test(start_paused = true)]
async fn a_stall_ending_at_a_person_reaches_the_role_their_charter_declares() {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let name = stalling_convoy_in(&fleet, "held", &["owner"], "to-the-owner").await;
    fleet.wait("a stall", stalled(&name)).await;

    let item = stall_in_person_inbox(&fleet, "held", &name).await;
    assert_eq!(item.inbox, "project:held/role:owner", "{item:?}");
    assert!(item.body.contains("Evidence: dummy crew stalled at its configured rate"), "the stall's evidence: {item:?}");
    let stall = fleet.get::<Convoy>(&name).await.and_then(|convoy| convoy.status).and_then(|status| status.stalled);
    assert!(!stall.expect("still stalled").evidence.contains("delivery failed"));
}

// A lone coder delivers its convoy after the daemon runtime realises its
// environment and launches its crew, and tears the environment down after.
#[tokio::test(start_paused = true)]
async fn a_lone_coder_realises_its_resources_and_delivers() {
    let fleet = TestDaemon::builder().start().await;
    let (_, landed) = deliver(&fleet, CrewMix::Coder).await;
    assert_eq!((landed.environments_provisioned, landed.sessions_launched, landed.crews_completed), (1, 1, 1), "{landed:?}");
    fleet.wait("the environment torn down", |_: &ResourceObject<Convoy>| fleet.counts().live_environments == 0).await;
    assert_eq!(fleet.counts().environments_destroyed, 1);
}

// An environment that cannot realise fails its convoy and launches no terminal session.
#[tokio::test(start_paused = true)]
async fn an_unrealised_environment_records_failure_without_a_terminal() {
    let fleet = TestDaemon::builder().environment("failure_rate = 1.0").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait("Failed", in_phase(&name, ConvoyPhase::Failed)).await;
    assert!(fleet.list::<TerminalSession>().await.is_empty(), "no terminal launches");
    assert_eq!(fleet.counts().sessions_launched, 0);
}

// A missed event must not be hidden by the harness's 200ms resync.
#[tokio::test(start_paused = true)]
async fn a_coder_lands_at_the_production_resync_interval() {
    let fleet = TestDaemon::builder().resync(RuntimeOptions::default().controller_resync_interval).start().await;
    let (_, snapshot) = deliver(&fleet, CrewMix::Coder).await;
    assert_eq!(snapshot.command_errors, 0, "{snapshot:?}");
}

/// Replace `name`'s status with `patch` applied to what `get` read, as an
/// operator's `flotilla` status patch does.
async fn patch_status<T: Resource>(fleet: &TestDaemon, name: &str, patch: &impl StatusPatch<T::Status>)
where
    T::Status: Default,
{
    let current = fleet.get::<T>(name).await.unwrap_or_else(|| panic!("{} {name}", T::API_PATHS.kind));
    let mut status = current.status.unwrap_or_default();
    patch.apply(&mut status);
    let patched = fleet
        .execute(CommandAction::ResourceStatusPatch {
            namespace: NAMESPACE.into(),
            kind: T::API_PATHS.kind.into(),
            name: name.into(),
            status: serde_json::to_value(status).expect("status"),
        })
        .await;
    assert!(matches!(patched, CommandValue::ResourceObject(_)), "patch {} {name}: {patched:?}", T::API_PATHS.kind);
}

// Behaviour (#3824 layer 8b): the input-needed and declaration-refused Demands are gone; their
// facts are read from the records that hold them. A crew session that
// needs input raises its vessel's salience, and a refused declaration is listed by `fleet list`.
#[tokio::test(start_paused = true)]
async fn input_needed_and_declaration_refusals_are_read_from_their_records() {
    use flotilla_protocol::{
        AgentEventType, AgentHarness, AgentHookEvent, AgentHookTerminalRef, AttachableId, AwarenessGrouping, AwarenessKind,
        DeclarationAttentionKind, QueryId, ResultSet, Salience,
    };
    use flotilla_resources::{DeclarationRefusedCondition, Project, ProjectSpec, ProjectStatusPatch, TerminalAttentionState, CONVOY_LABEL};

    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait("a stall", stalled(&name)).await;
    // The stalled crew's hook reports it idle; the person's input is asked after that.
    let attention =
        |session: &ResourceObject<TerminalSession>| session.status.as_ref()?.attention.as_ref().map(|attention| attention.state);
    let session = fleet
        .wait("the crew's session idle", |session: &ResourceObject<TerminalSession>| {
            session.metadata.labels.get(CONVOY_LABEL) == Some(&name) && attention(session) == Some(TerminalAttentionState::Idle)
        })
        .await;
    let query = QueryId::Awareness { scope: None, grouping: AwarenessGrouping::Convoy, limit: Default::default() };
    let salience = |result: &ResultSet| {
        result.rows.as_awareness().and_then(|nodes| {
            nodes.iter().flat_map(|node| &node.entries).find(|entry| entry.kind == AwarenessKind::Vessel).map(|entry| entry.salience)
        })
    };
    let before = fleet.wait_query(query.clone(), |_| true).await;
    assert!(salience(&before) < Some(Salience::Attention), "the stalled vessel is not yet raised: {:?}", salience(&before));
    // The harness asks for permission: its hook records NeedsInput on the crew's AgentSession.
    let terminal = AgentHookTerminalRef { namespace: session.metadata.namespace.clone(), session_name: session.metadata.name.clone() };
    fleet
        .agent_hook(
            AgentHookEvent::builder()
                .attachable_id(AttachableId::new(format!("terminal:{}/{}", terminal.namespace, terminal.session_name)))
                .harness(AgentHarness::ClaudeCode)
                .hook_event("PermissionRequest".into())
                .event_type(AgentEventType::WaitingForPermission)
                .terminal(terminal)
                .build(),
        )
        .await;
    fleet.wait_query(query, |result| salience(result) == Some(Salience::Attention)).await;

    let refusing = ProjectSpec::builder()
        .display_name("Refusing".to_string())
        .default_workflow_ref(CrewMix::Coder.workflow_name().to_string())
        .repositories(Vec::new())
        .build();
    fleet.apply::<Project>("refusing", refusing).await;
    let now = flotilla_resources::clock::now();
    let refused = ProjectStatusPatch::DeclarationRefused {
        condition: Some(DeclarationRefusedCondition {
            entry_path: "ops/broken.md".into(),
            message: "unknown_option".into(),
            since: now,
            observed_at: now,
        }),
    };
    patch_status::<Project>(&fleet, "refusing", &refused).await;
    let listed = fleet.execute(CommandAction::QueryFleetList { project: None, crew_id: None, convoy: None }).await;
    let CommandValue::FleetList(listed) = listed else { panic!("fleet list: {listed:?}") };
    assert!(
        listed.declaration_attention.iter().any(|row| row.resource.name == "refusing"
            && row.condition == DeclarationAttentionKind::DeclarationRefused
            && row.message.contains("unknown_option")),
        "{:?}",
        listed.declaration_attention
    );
}

/// Each listed record's name and spec, with how many times it is listed.
type Inventory = BTreeMap<(String, String), usize>;

/// What `fleet` lists of `T`.
async fn inventory<T: Resource>(fleet: &TestDaemon) -> Inventory {
    let mut inventory = BTreeMap::new();
    for object in fleet.list::<T>().await {
        *inventory.entry((object.metadata.name, serde_json::to_string(&object.spec).expect("spec"))).or_default() += 1;
    }
    inventory
}

/// Every `T` the source held before peering is listed at the destination
/// beside its own. A definition is read by name, so one that both hosts define
/// alike is listed once.
async fn assert_replicated<T: Resource>(source: &Inventory, destination_before: &Inventory, destination: &TestDaemon) {
    let by_name = T::REPLICATION_CLASS == flotilla_resources::ReplicationClass::Definitions;
    let missing = |listed: &Inventory| -> Vec<String> {
        let wanted = |record, count| if by_name { 1 } else { destination_before.get(record).copied().unwrap_or(0) + count };
        let missing = source.iter().filter(|(record, count)| listed.get(*record).copied().unwrap_or(0) < wanted(*record, **count));
        missing.map(|((name, _), _)| name.clone()).collect()
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let missing = missing(&inventory::<T>(destination).await);
        if missing.is_empty() {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "{} not replicated: {missing:?}", T::API_PATHS.kind);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// No `T` the source held is listed at the destination.
async fn assert_home_local<T: Resource>(source: &Inventory, destination: &TestDaemon) {
    let listed = inventory::<T>(destination).await;
    let leaked: Vec<_> = source.keys().filter(|record| listed.contains_key(*record)).map(|(name, _)| name).collect();
    assert!(leaked.is_empty(), "home-local {} listed at its peer: {leaked:?}", T::API_PATHS.kind);
}

/// Apply the `T` named `name` from its spec's JSON.
async fn apply_json<T: Resource>(fleet: &TestDaemon, name: &str, spec: serde_json::Value)
where
    T::Spec: serde::de::DeserializeOwned,
{
    let spec = serde_json::from_value(spec).unwrap_or_else(|error| panic!("{} {name}: {error}", T::API_PATHS.kind));
    fleet.apply::<T>(name, spec).await;
}

/// The first built-in `T`'s spec.
fn builtin<T: Resource>() -> serde_json::Value {
    flotilla_resources::builtins::builtin_definitions(T::API_PATHS.kind).expect("built-ins")[0].spec.clone()
}

macro_rules! replication_kinds {
    ($($kind:ident),* $(,)?) => {
        /// Every kind's inventory on `fleet`, by kind.
        async fn inventories(fleet: &TestDaemon) -> BTreeMap<&'static str, Inventory> {
            let mut inventories = BTreeMap::new();
            $(inventories.insert(<flotilla_resources::$kind as Resource>::API_PATHS.kind, inventory::<flotilla_resources::$kind>(fleet).await);)*
            inventories
        }

        async fn assert_every_kind_replicated(
            source: &BTreeMap<&'static str, Inventory>,
            destination_before: &BTreeMap<&'static str, Inventory>,
            destination: &TestDaemon,
        ) {
            let home_local = |class| class == flotilla_resources::ReplicationClass::None;
            $(if !home_local(<flotilla_resources::$kind as Resource>::REPLICATION_CLASS) {
                let kind = <flotilla_resources::$kind as Resource>::API_PATHS.kind;
                assert_replicated::<flotilla_resources::$kind>(&source[kind], &destination_before[kind], destination).await;
            })*
            // Checked once everything else has replicated, so a leak would have arrived.
            $(if home_local(<flotilla_resources::$kind as Resource>::REPLICATION_CLASS) {
                let kind = <flotilla_resources::$kind as Resource>::API_PATHS.kind;
                assert_home_local::<flotilla_resources::$kind>(&source[kind], destination).await;
            })*
        }
    };
}

// Each kind the stalled crew and the fixtures make. Not here, as no stalled dummy crew makes
// them: AccountBinding and AccountProvision (written only by the account controllers) and
// ManifestRoot (only by a home's manifest reconciler); nor Clone, Environment, Checkout and
// ImageBuild, which the resource commands no longer serve: they are the engine's tables (#5086). Message's log following is engine_only's
// `messages_reach_a_peer_by_log_following`; a build demanded at another home is provisioning's
// `a_build_demanded_at_another_home_is_built_and_read_at_its_builder`.
replication_kinds!(
    AccessDelivery,
    Artifact,
    ChangeRequest,
    Convoy,
    ConvoyEnsure,
    CredentialGrant,
    CredentialSpec,
    CrewDefaults,
    FleetDesignation,
    Forge,
    FulfilmentKind,
    Host,
    ImageLayer,
    Issue,
    Project,
    Repository,
    TerminalSession,
    Vessel,
    WorkflowTemplate,
);

/// One record of each kind the stalled convoy does not make that an operator
/// can apply; the controllers then keep them as they keep any. The account
/// controllers and a home's manifest reconciler alone write AccountBinding,
/// AccountProvision's binding and ManifestRoot, so none is applied here. An
/// ImageBuild is a demand admission writes, not a record applied here.
async fn apply_transport_fixtures(fleet: &TestDaemon, host: &str) {
    use flotilla_resources::{
        AccessDelivery, AccessDeliverySpec, ChangeRequest, ConvoyEnsure, CredentialGrant, CredentialSpec, CrewDefaults, ImageLayer, Issue,
    };
    let local = fleet.list::<Host>().await.into_iter().next().expect("local host").metadata.name;
    let place = flotilla_resources::host_direct_environment_name(&local);
    let credential = format!("{host}-credential");
    let spec = serde_json::json!({
        "consumer": {"adapter": "claude-oauth", "account_email": format!("{host}@example.invalid")},
        "lifecycle": "static", "source": {"kind": "file", "path": "/transport/token"}
    });
    apply_json::<CredentialSpec>(fleet, &credential, spec).await;
    let grant = serde_json::json!({"credentials": [credential], "selector": {"projects": ["fleet"]}});
    apply_json::<CredentialGrant>(fleet, &format!("{host}-grant"), grant).await;
    apply_json::<CrewDefaults>(fleet, &format!("{host}-defaults"), serde_json::json!({})).await;
    apply_json::<ImageLayer>(fleet, &format!("{host}-layer"), builtin::<ImageLayer>()).await;
    apply_json::<WorkflowTemplate>(fleet, &format!("{host}-template"), builtin::<WorkflowTemplate>()).await;
    let access = format!("{host}-access");
    let delivery = AccessDeliverySpec {
        access: access.as_str().into(),
        place: place.into(),
        harness: "claude-code".into(),
        home: "/transport".into(),
        needs: Default::default(),
        retry: None,
    };
    fleet.apply::<AccessDelivery>(&access, delivery).await;
    let observed = |number: u64| serde_json::json!({"service": "https://github.com", "scope": format!("{host}/app"), "number": number, "observing_authority": local});
    // A change request or issue is written under its address, the name readers get it by.
    let change_request = flotilla_resources::address::stored_change_request_address("https://github.com", &format!("{host}/app"), 1, &[])
        .ok()
        .and_then(|address| flotilla_resources::address::record_name(&address))
        .expect("change request record name");
    apply_json::<ChangeRequest>(fleet, &change_request, observed(1)).await;
    let issue = flotilla_resources::address::stored_issue_address("https://github.com", &format!("{host}/app"), 2, &[])
        .ok()
        .and_then(|address| flotilla_resources::address::record_name(&address))
        .expect("issue record name");
    apply_json::<Issue>(fleet, &issue, observed(2)).await;
    let ensure = serde_json::json!({"project_ref": "fleet", "role": format!("{host}-standing"), "workflow_ref": CrewMix::Coder.workflow_name(), "repositories": []});
    apply_json::<ConvoyEnsure>(fleet, &format!("{host}-ensure"), ensure).await;
}

// Both hosts follow the other's real change stream. What each host made is
// listed at the other, as `flotilla get` shows it there, and home-local kinds
// stay home.
#[tokio::test(start_paused = true)]
async fn two_daemons_replicate_every_kind() {
    // Replication is under test, not missed events: the production resync
    // keeps the controller passes few.
    let resync = RuntimeOptions::default().controller_resync_interval;
    let (a, b) = tokio::join!(
        TestDaemon::builder().agent("stall_rate = 1.0").settings("host_name = \"engine-a\"\n").resync(resync).start(),
        TestDaemon::builder().agent("stall_rate = 1.0").settings("host_name = \"engine-b\"\n").resync(resync).start()
    );
    // A stalled crew keeps its vessel, environment, checkout, session and messages.
    let (stalled_a, stalled_b) =
        tokio::join!(a.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND), b.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND));
    tokio::join!(a.wait("a stall", stalled(&stalled_a)), b.wait("a stall", stalled(&stalled_b)));
    apply_transport_fixtures(&a, "engine-a").await;
    apply_transport_fixtures(&b, "engine-b").await;
    let (before_a, before_b) = tokio::join!(inventories(&a), inventories(&b));
    let unmade: Vec<_> = before_a.iter().filter(|(_, records)| records.is_empty()).map(|(kind, _)| *kind).collect();
    assert!(unmade.is_empty(), "every kind has a record to replicate: {unmade:?}");
    let _peering = TestDaemon::link(&a, &b).await;
    assert_every_kind_replicated(&before_a, &before_b, &b).await;
    assert_every_kind_replicated(&before_b, &before_a, &a).await;
}

// #4409: a coder that pushed and submitted its change request waits idle, its decision ledger
// still open, for the turn its brief promises when the PR's checks settle. The checks take five
// minutes. Before they settle the stall judge has nudged the idle seat its one time and escalated
// its stall, so no nudge will wake it: the fleet's coders waited twenty minutes on their checks,
// past the default ladder's two nudges. The stock `checks-settled` rule still hands the coder a
// turn about that head, whether the checks pass or fail, and the coder, acting on it, finishes its
// work. A failure's turn names each failing check with the link to its run. The PR is not merged
// meanwhile, so no other rule fires.
#[tokio::test(start_paused = true)]
async fn a_coder_waiting_on_its_checks_gets_a_turn_when_they_pass() {
    a_coder_waiting_on_its_checks_gets_a_turn_when_they_settle(0.0, "pass", 0).await;
}

#[tokio::test(start_paused = true)]
async fn a_coder_waiting_on_its_checks_gets_a_turn_naming_the_check_that_failed() {
    let fleet = a_coder_waiting_on_its_checks_gets_a_turn_when_they_settle(1.0, "fail:", 0).await;
    let turns = fleet.rows("message", "").await;
    let named = |row: &flotilla_protocol::table::Row| {
        let body = row.get("body").map(serde_json::Value::to_string).unwrap_or_default();
        body.contains("Failing checks") && body.contains("`dummy-ci`: http") && body.contains("/checks/")
    };
    assert!(turns.iter().any(named), "a turn names the failing check and its run: {turns:?}");
}

// A re-run of the failed check at the same head fails again at the same link: it is a new run, so
// the coder, still waiting, gets a second turn.
#[tokio::test(start_paused = true)]
async fn a_rerun_of_a_failed_check_that_fails_again_gives_the_coder_another_turn() {
    a_coder_waiting_on_its_checks_gets_a_turn_when_they_settle(1.0, "fail:", 1).await;
}

/// The coder, waiting on its checks, gets a turn when they settle as `settled`, and one more after
/// each of `reruns` re-runs of them.
async fn a_coder_waiting_on_its_checks_gets_a_turn_when_they_settle(fail_rate: f64, settled: &str, reruns: usize) -> TestDaemon {
    const CHECKS_RULE: &str = "checks-settled";
    let fleet = TestDaemon::builder()
        .change_request(&format!("merge_after_ms = 86400000\nchecks_after_ms = 300000\nchecks_fail_rate = {fail_rate}\n"))
        .start()
        .await;
    let mut workflow = CrewMix::Coder.workflow(LONG_RUNNER_TURNS);
    // The coder waits idle for a turn from the turn rules once it has submitted its PR, and one more per re-run.
    for crew in &mut workflow.roles {
        let flotilla_resources::CrewSource::Agent { prompt: Some(prompt), .. } = &mut crew.source else { panic!("a dummy agent") };
        let mut script = CrewScript::from_brief(prompt, LONG_RUNNER_TURNS).expect("the coder's script");
        let CrewScript::Coder { awaited_turns, .. } = &mut script else { panic!("a coder") };
        *awaited_turns = 1 + reruns as u32;
        *prompt = format!("Dummy crew `{}`.\n{SCRIPT_LINE_PREFIX} {}", crew.role, script.render());
    }
    let mut rule = flotilla_resources::single_agent_workflow_spec().turn_delivery.shift_remove(CHECKS_RULE).expect("the stock rule");
    rule.to.vessel = "coder".into();
    workflow.turn_delivery.insert(CHECKS_RULE.into(), rule);
    let ladder = flotilla_resources::StallNudgePolicy::builder().max_per_episode(1).idle_grace_seconds(60).build();
    workflow.stall_nudges.insert("coder/coder".into(), ladder);
    fleet.apply::<WorkflowTemplate>("shepherding-coder", workflow).await;
    let name = create_through_admission(&fleet, "shepherding-coder-0", "shepherding-coder").await;

    let escalated = |status: &ConvoyStatus| {
        status.stalls.about(Some(("coder", "coder"))).is_some_and(|stall| stall.rung != flotilla_resources::StallRung::Nudge)
            && !status.turn_deliveries.contains_key(CHECKS_RULE)
    };
    fleet.wait("the idle coder's stall escalated before its checks settle", convoy(&name, escalated)).await;
    let suffix = format!("@{settled}");
    let delivered = |turns: usize| {
        let suffix = suffix.clone();
        move |status: &ConvoyStatus| {
            status.turn_deliveries.get(CHECKS_RULE).is_some_and(|delivery| {
                let new_turns = delivery.episodes.iter().filter(|episode| {
                    episode.subject_revision.contains(&suffix)
                        && matches!(episode.outcome, flotilla_resources::TurnDeliveryOutcome::MessageAccepted { new_turn: true, .. })
                });
                new_turns.count() == turns
            })
        }
    };
    fleet.wait("the checks turn", convoy(&name, delivered(1))).await;
    for rerun in 1..=reruns {
        assert!(fleet.rerun_checks(&name, "coder"), "the coder's change request is on the dummy forge");
        fleet.wait("the re-run's checks turn", convoy(&name, delivered(1 + rerun))).await;
    }
    let answered = |_: &ResourceObject<Convoy>| fleet.counts().crews_completed == 1;
    fleet.wait("the coder acting on its checks turn", answered).await;
    fleet
}

/// Admits a coder that opens its PR on its convoy's branch and waits idle for its checks' turn
/// before submitting it, under the stock `checks-settled` rule; returns its convoy's name once the
/// PR is open.
async fn coder_holding_its_pr(fleet: &TestDaemon) -> String {
    const ROLE: &str = "holding-coder-0";
    let mut workflow = CrewMix::Coder.workflow(LONG_RUNNER_TURNS);
    for crew in &mut workflow.roles {
        let flotilla_resources::CrewSource::Agent { prompt: Some(prompt), .. } = &mut crew.source else { panic!("a dummy agent") };
        let mut script = CrewScript::from_brief(prompt, LONG_RUNNER_TURNS).expect("the coder's script");
        let CrewScript::Coder { awaited_turns, unsubmitted_on, .. } = &mut script else { panic!("a coder") };
        *awaited_turns = 1;
        // The branch `catalog::dispatch` starts the convoy on.
        *unsubmitted_on = Some(format!("dummy/{ROLE}"));
        *prompt = format!("Dummy crew `{}`.\n{SCRIPT_LINE_PREFIX} {}", crew.role, script.render());
    }
    let mut rule = flotilla_resources::single_agent_workflow_spec().turn_delivery.shift_remove("checks-settled").expect("the stock rule");
    rule.to.vessel = "coder".into();
    workflow.turn_delivery.insert("checks-settled".into(), rule);
    // No nudge wakes it: only the checks can.
    let ladder = flotilla_resources::StallNudgePolicy::builder().max_per_episode(1).idle_grace_seconds(86400).build();
    workflow.stall_nudges.insert("coder/coder".into(), ladder);
    fleet.apply::<WorkflowTemplate>("holding-coder", workflow).await;
    let name = create_through_admission(fleet, ROLE, "holding-coder").await;
    fleet.wait("the coder's PR", |_: &ResourceObject<Convoy>| fleet.counts().change_requests_opened == 1).await;
    name
}

/// How often the forge observer looks a live convoy's branch up while it produces no change
/// request: longer than the harness's own wait.
const BRANCH_LOOKUP_INTERVAL: Duration = Duration::from_secs(15 * 60);

fn produces_a_change_request(status: &ConvoyStatus) -> bool {
    status.subjects.iter().any(|entry| entry.subject.kind == flotilla_protocol::SubjectKind::ChangeRequest)
}

// Behaviour (#5193): a crew's open PR is followed whether or not the crew has submitted it: the
// forge observer's record of the convoy's branch identifies it. A coder that opened its PR, did
// not submit it and went idle gets one turn when the checks settle, whether they pass or fail, and
// then submits it. The checks take thirty minutes, so they settle after the observer's branch
// lookup finds the PR.
#[tokio::test(start_paused = true)]
async fn a_coder_holding_its_unsubmitted_pr_gets_one_turn_when_its_checks_pass() {
    a_coder_holding_its_unsubmitted_pr_gets_one_turn(0.0, "@pass").await;
}

#[tokio::test(start_paused = true)]
async fn a_coder_holding_its_unsubmitted_pr_gets_one_turn_when_its_checks_fail() {
    a_coder_holding_its_unsubmitted_pr_gets_one_turn(1.0, "@fail:").await;
}

async fn a_coder_holding_its_unsubmitted_pr_gets_one_turn(fail_rate: f64, settled: &str) {
    let fleet = TestDaemon::builder()
        .change_request(&format!("merge_after_ms = 86400000\nchecks_after_ms = 1800000\nchecks_fail_rate = {fail_rate}\n"))
        .start()
        .await;
    let name = coder_holding_its_pr(&fleet).await;
    tokio::time::sleep(BRANCH_LOOKUP_INTERVAL).await;
    fleet.wait("the unsubmitted PR followed", convoy(&name, produces_a_change_request)).await;
    assert_eq!(fleet.counts().turns_received, 0, "{settled}: nothing wakes the coder before its checks settle");

    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    let woken = |_: &ResourceObject<Convoy>| fleet.counts().crews_completed == 1;
    fleet.wait("the coder, woken, submitting its PR and finishing", woken).await;
    tokio::time::sleep(Duration::from_secs(30 * 60)).await;
    let status = fleet.get::<Convoy>(&name).await.expect("the convoy").status.expect("its status");
    let turns = status.turn_deliveries["checks-settled"]
        .episodes
        .iter()
        .filter(|episode| matches!(episode.outcome, flotilla_resources::TurnDeliveryOutcome::MessageAccepted { new_turn: true, .. }))
        .map(|episode| episode.subject_revision.clone())
        .collect::<Vec<_>>();
    assert_eq!(fleet.counts().turns_received, 1, "{settled}: the checks' turn alone");
    assert!(matches!(turns.as_slice(), [revision] if revision.contains(settled)), "one turn, for {settled}: {turns:?}");
}

// Behaviour (#5193): `convoy explain` lists a followed PR as the convoy's, and once an operator
// unlinks it, so nothing follows it, says that it is open on the branch and why it is not followed.
#[tokio::test(start_paused = true)]
async fn explain_names_an_open_pr_that_nothing_follows() {
    let fleet = TestDaemon::builder().change_request("merge_after_ms = 86400000\nchecks_after_ms = 86400000\n").start().await;
    let name = coder_holding_its_pr(&fleet).await;
    tokio::time::sleep(BRANCH_LOOKUP_INTERVAL).await;
    fleet.wait("the PR followed", convoy(&name, produces_a_change_request)).await;
    let explain = || async {
        match fleet.execute(CommandAction::QueryExplainConvoy { namespace: None, name: name.clone() }).await {
            CommandValue::ConvoyExplanation(explanation) => *explanation,
            other => panic!("explain {name}: {other:?}"),
        }
    };
    let followed = explain().await;
    assert_eq!((followed.change_requests.len(), followed.unfollowed_change_requests.len()), (1, 0), "{followed:?}");

    let subject = followed.subjects[0].short.clone();
    let unlinked = fleet.execute(CommandAction::ConvoyUnlink { namespace: None, name: name.clone(), reference: subject.clone() }).await;
    assert!(!matches!(unlinked, CommandValue::Error { .. }), "unlink {subject}: {unlinked:?}");
    // The PR's record ends with the demand for it; the branch's next lookup records it again.
    tokio::time::sleep(BRANCH_LOOKUP_INTERVAL + Duration::from_secs(60)).await;
    let unfollowed = explain().await;
    assert!(unfollowed.change_requests.is_empty(), "{unfollowed:?}");
    let [request] = unfollowed.unfollowed_change_requests.as_slice() else { panic!("one PR nothing follows: {unfollowed:?}") };
    assert_eq!(request.branch, "dummy/holding-coder-0");
    assert!(request.reason.contains("unlinked"), "{request:?}");
}

/// An operational entry holding a field this build does not declare is applied without it, and the
/// daemon logs the field by name as it writes the entry's definition.
#[tokio::test(start_paused = true)]
async fn an_ops_entry_with_a_field_this_build_does_not_declare_is_applied_and_the_field_logged() {
    use flotilla_resources::{CharterSource, CharterStoreBinding, Project, ProjectRepositoryRole, ProjectRepositorySpec};

    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let fleet = TestDaemon::builder().start().await;
    let ops = tempfile::tempdir().expect("ops directory");
    std::fs::write(
        ops.path().join("observe.md"),
        "---\nkind: workflow_template\nname: observe\n---\nvessels:\n  - name: work\n    crew: []\ncolour: blue\n",
    )
    .expect("write the entry");
    let forge = catalog::forge(&catalog_forge_url(&fleet).await);
    let repository = catalog::repository(&forge).expect("repository");
    // A charter binding names its host by the id its Host record has.
    let [host] = fleet.list::<Host>().await.try_into().expect("this daemon's Host");
    let mut project = fleet.get::<Project>("fleet").await.expect("project").spec;
    project.repositories = vec![ProjectRepositorySpec::builder()
        .repo(repository.key())
        .roles([ProjectRepositoryRole::Code, ProjectRepositoryRole::Ops].into())
        .charter_store(CharterStoreBinding {
            host: host.metadata.name,
            source: CharterSource::LocalDirectory { directory: ops.path().to_string_lossy().into_owned().into() },
        })
        .build()];
    fleet.apply::<Project>("fleet", project).await;

    let workflow = flotilla_charter::ops_entry::materialized_workflow_name("fleet", "observe");
    fleet.wait("the entry's workflow applied", |template: &ResourceObject<WorkflowTemplate>| template.metadata.name == workflow).await;
    let ignored = logs
        .lines()
        .into_iter()
        .filter(|line| line.contains("ignoring an operational entry field this build does not declare"))
        .collect::<Vec<_>>();
    assert!(
        matches!(ignored.as_slice(), [line] if line.contains(r#"entry="observe.md""#) && line.contains(r#"field="colour""#)),
        "{}",
        logs.text()
    );
}

// Behaviour (#4847 D4): a Project bound at a subpath of its repository starts its crews at
// the checkout root, which holds the whole repository, and its convoy carries the subpath
// the brief names (the rendering is covered in flotilla-agent; the dummy environment holds
// the written brief out of reach).
#[tokio::test(start_paused = true)]
async fn a_crew_of_a_project_bound_at_a_subpath_starts_at_the_checkout_root_and_is_told_the_subpath() {
    use flotilla_resources::{Convoy, Project, ProjectRepositoryRole, ProjectRepositorySpec, TerminalSessionSource};

    let fleet = TestDaemon::builder().agent("turn_delay_ms = 600000").start().await;
    let forge = catalog::forge(&catalog_forge_url(&fleet).await);
    let repository = catalog::repository(&forge).expect("repository");
    let declared = flotilla_resources::ProjectSpec::builder()
        .display_name("Api".to_string())
        .default_workflow_ref(CrewMix::Coder.workflow_name().to_string())
        .repositories(vec![ProjectRepositorySpec {
            charter_store: None,
            repo: repository.key(),
            alias: Some("api".into()),
            roles: std::collections::BTreeSet::from([ProjectRepositoryRole::Code]),
            subpath: Some("services/api".into()),
            subpaths: Vec::new(),
            default_branch: Some("main".into()),
        }])
        .build();
    fleet.apply::<Project>("api", declared).await;
    fleet.apply::<WorkflowTemplate>("in-the-subpath", CrewMix::Coder.workflow(LONG_RUNNER_TURNS)).await;
    let mut start = catalog::dispatch("in-the-subpath", "in-the-subpath", DUMMY_FULFILMENT_KIND);
    let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
    intent.project_ref = "api".into();
    let created = fleet.execute(start).await;
    assert!(matches!(created, CommandValue::ConvoyStarted { .. }), "{created:?}");

    let session = fleet.wait("the coder's session", |session: &ResourceObject<TerminalSession>| session.spec.role == "coder").await;
    let TerminalSessionSource::Agent { brief, .. } = &session.spec.source else { panic!("an agent session") };
    assert!(!brief.copies.is_empty(), "the brief is copied into the checkout");
    assert!(
        brief.copies.iter().all(|copy| copy.trim_end_matches('/') == session.spec.cwd.trim_end_matches('/')),
        "the session starts at the checkout root {:?}, not in the subpath: {}",
        brief.copies,
        session.spec.cwd
    );
    let convoy = fleet.wait("the convoy", |convoy: &ResourceObject<Convoy>| convoy.spec.project_ref == "api").await;
    assert_eq!(
        convoy.spec.repositories.iter().map(|repository| repository.subpaths.clone()).collect::<Vec<_>>(),
        vec![vec!["services/api".to_string()]],
        "the convoy carries the subpath its brief names"
    );
}

/// Admits a coder that submits its PR, then waits idle at its prompt for one more turn, as a crew
/// shepherding its PR does; returns its convoy's name once the PR is open.
async fn idle_coder(fleet: &TestDaemon) -> String {
    let mut workflow = CrewMix::Coder.workflow(LONG_RUNNER_TURNS);
    // The coder submits its PR, then waits idle at its prompt for one more turn: shepherding.
    for crew in &mut workflow.roles {
        let flotilla_resources::CrewSource::Agent { prompt: Some(prompt), .. } = &mut crew.source else { panic!("a dummy agent") };
        let mut script = CrewScript::from_brief(prompt, LONG_RUNNER_TURNS).expect("the coder's script");
        let CrewScript::Coder { awaited_turns, .. } = &mut script else { panic!("a coder") };
        *awaited_turns = 1;
        *prompt = format!("Dummy crew `{}`.\n{SCRIPT_LINE_PREFIX} {}", crew.role, script.render());
    }
    // Idle at its prompt is not stalled here: the crew is waiting on the world, as a shepherding crew does.
    let ladder = flotilla_resources::StallNudgePolicy::builder().max_per_episode(1).idle_grace_seconds(86400).build();
    workflow.stall_nudges.insert("coder/coder".into(), ladder);
    fleet.apply::<WorkflowTemplate>("idle-coder", workflow).await;
    let name = create_through_admission(fleet, "idle-coder-0", "idle-coder").await;
    fleet.wait("the coder's PR", |_: &ResourceObject<Convoy>| fleet.counts().change_requests_opened == 1).await;
    name
}

/// An operator's resume of convoy `name` with `prompt`.
fn resume_with(name: &str, prompt: &str) -> CommandAction {
    CommandAction::ConvoyResume {
        invocation: None,
        namespace: Some(NAMESPACE.into()),
        name: name.into(),
        prompt: prompt.into(),
        vessel: None,
        role: None,
        reopen: false,
    }
}

// Behaviour (#4795): an operator's brief to a crew in the middle of a turn is queued as the crew's
// pending follow-up, visible on the convoy while the turn runs, and is typed into the crew once and
// settles; the harness takes a prompt typed mid-turn when its turn ends, as Claude Code does.
#[tokio::test(start_paused = true)]
async fn a_brief_to_a_working_crew_waits_visibly_and_is_delivered_once() {
    let fleet = TestDaemon::builder().change_request("merge_after_ms = 86400000\n").agent("turn_delay_ms = 60000").start().await;
    let name = idle_coder(&fleet).await;
    // A first brief starts a turn, and the crew's session reads working.
    let turns = fleet.counts().turns_received;
    let first = fleet.execute(resume_with(&name, "Operator note: carry on.")).await;
    assert!(!matches!(first, CommandValue::Error { .. }), "{first:?}");
    let working = |session: &ResourceObject<TerminalSession>| {
        session.spec.role == "coder"
            && session
                .status
                .as_ref()
                .and_then(|status| status.attention.as_ref())
                .is_some_and(|attention| attention.state == flotilla_resources::TerminalAttentionState::Working)
    };
    fleet.wait("the coder's session working", working).await;

    let pending = |pending: bool| {
        convoy(&name, move |status| {
            status.crew_work.values().flat_map(|crew| crew.get("coder")).any(|state| state.pending_follow_up.is_some() == pending)
        })
    };
    // The brief may be continued soon after it is queued, so the convoy is watched from before
    // the resume: the wait subscribes while the resume waits a virtual millisecond.
    let (second, _) = tokio::join!(
        async {
            tokio::time::sleep(Duration::from_millis(1)).await;
            fleet.execute(resume_with(&name, "Operator note: and then this.")).await
        },
        fleet.wait("the brief pending on the convoy", pending(true)),
    );
    assert!(matches!(second, CommandValue::ConvoyBriefQueued { .. }), "{second:?}");

    fleet.wait("the pending brief continued", pending(false)).await;
    let message = fleet.wait_row("the queued brief received", "message", "", |row| {
        row.get("body").map(serde_json::Value::to_string).is_some_and(|body| body.contains("and then this"))
            && row.get("state").and_then(serde_json::Value::as_str) == Some("Settled")
    });
    message.await;
    assert_eq!(fleet.counts().turns_received, turns + 2, "each brief was typed once: {:?}", fleet.counts());
}

// Behaviour (#4795): an operator's brief to a crew idle at its prompt, long past its last turn,
// starts its turn: the brief is typed into the crew once, and its message settles received.
#[tokio::test(start_paused = true)]
async fn a_brief_to_a_crew_idle_at_its_prompt_starts_its_turn() {
    let fleet = TestDaemon::builder().change_request("merge_after_ms = 86400000\n").start().await;
    let name = idle_coder(&fleet).await;
    // Idle for an hour: its idle reading is long stale, as on feta.
    tokio::time::sleep(Duration::from_secs(3600)).await;
    let turns = fleet.counts().turns_received;
    let sent = fleet.execute(resume_with(&name, "Operator note: carry on.")).await;
    assert!(!matches!(sent, CommandValue::Error { .. }), "{sent:?}");
    fleet.wait("the brief typed into the crew", |_: &ResourceObject<Convoy>| fleet.counts().turns_received > turns).await;
    let message = fleet.wait_row("the brief received", "message", "", |row| {
        row.get("body").map(serde_json::Value::to_string).is_some_and(|body| body.contains("carry on"))
            && row.get("state").and_then(serde_json::Value::as_str) == Some("Settled")
    });
    message.await;
    assert_eq!(fleet.counts().turns_received, turns + 1, "the brief was typed once: {:?}", fleet.counts());
}

// Behaviour (#4795): an operator's brief to a crew idle at its prompt, whose screen never lets the
// composer read empty, waits, but not in silence. The dummy terminal refuses every guarded send
// `not-matched`, as cleat refused each turn while Claude Code's feedback survey sat under an idle
// crew's composer. Nothing is typed. Explain says why delivery to the crew is blocked. Once the
// bounded row of refusals has passed, the crew's vessel row needs a person and names the refusals.
// A further resume answers why its brief waits.
#[tokio::test(start_paused = true)]
async fn a_brief_to_an_idle_crew_whose_screen_refuses_every_turn_says_why_it_waits() {
    let fleet = TestDaemon::builder().change_request("merge_after_ms = 86400000\n").terminal("refusal_rate = 1.0").start().await;
    let name = idle_coder(&fleet).await;
    let turns = fleet.counts().turns_received;
    let resume = |prompt: &str| resume_with(&name, prompt);
    let first = fleet.execute(resume("Operator note: carry on.")).await;
    assert!(matches!(first, CommandValue::ConvoyBriefQueued { .. }), "{first:?}");

    let refused = |text: &str| text.contains("refused") && text.contains("selector");
    // Past the bound of refusals in a row, the crew's vessel needs a person, and says why.
    let needs_a_person = |set: &flotilla_protocol::result_set::ResultSet| {
        set.rows.as_convoys().is_some_and(|rows| {
            rows.iter().filter(|row| row.resource.name == name).flat_map(|row| &row.vessels).any(|vessel| {
                vessel.surface_state == flotilla_protocol::result_set::SurfaceState::NeedsYou
                    && vessel.message.as_deref().is_some_and(refused)
            })
        })
    };
    fleet.wait_query(flotilla_protocol::result_set::QueryId::Convoys { scope: None }, needs_a_person).await;

    // Explain names the refusals as what blocks delivery to the crew, beside the waiting brief.
    let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: name.clone() };
    let CommandValue::ConvoyExplanation(explained) = fleet.execute(explain).await else { panic!("an explanation") };
    assert!(
        explained.crew_deliveries.iter().any(|delivery| delivery.obstruction.as_deref().is_some_and(refused)),
        "explain names the refused turns: {:?}",
        explained.crew_deliveries
    );

    // A further resume answers why its brief waits.
    let second = fleet.execute(resume("Operator note: are you there?")).await;
    let CommandValue::ConvoyBriefQueued { waiting: Some(waiting), .. } = &second else {
        panic!("the resume says why it waits: {second:?}")
    };
    assert!(refused(waiting), "{waiting}");
    assert_eq!(fleet.counts().turns_received, turns, "nothing was typed: {:?}", fleet.counts());
}
