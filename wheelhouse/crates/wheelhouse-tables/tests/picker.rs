//! The picker's workflow start, from Start to the convoy's own workspace,
//! and a convoy workspace's rename, against flotillad's tables as they
//! describe and send them.

mod support;

use serde_json::json;
use support::*;
use wheelhouse_core::lifecycle::Home;
use wheelhouse_core::picker::{Choices, ConvoyStart};
use wheelhouse_core::sidebar::{Action, HostEffect, Workspace};
use wheelhouse_core::{tab_workspace_id, WorkspaceId};

/// The picker's workspace: a new subjectless one, open and selected.
fn picker(fleet: &mut Fleet) -> WorkspaceId {
    let id = tab_workspace_id(7);
    // As the project row's + makes it: the project's entity ID.
    let home = Home { group: None, project: Some("project:wheelhouse".into()) };
    fleet.sidebar.dispatch(Action::NewWorkspace { workspace: id, name: Some("New…".into()), home }).unwrap();
    fleet.sidebar.observe(vec![Workspace { id, position: 0, name: "New…".into(), selected: true }], vec![]);
    id
}

fn conversation(choices: &[(&str, &str)]) -> ConvoyStart {
    ConvoyStart {
        project: "wheelhouse".into(),
        workflow: "conversation".into(),
        brief: "Let's go over the picker".into(),
        choices: Choices::new(choices.iter().map(|(field, value)| ((*field).to_owned(), vec![(*value).to_owned()]))),
        ..ConvoyStart::default()
    }
}

/// Start runs `convoy start` with the convoy's name; the picker's
/// workspace waits under that name until flotilla publishes the convoy,
/// then hands on to the convoy's own workspace.
#[test]
fn a_started_convoy_takes_over_from_the_pickers_workspace_once_published() {
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    let effects = fleet
        .sidebar
        .dispatch(Action::StartConvoy {
            workspace,
            start: conversation(&[("surface", "agent-view"), ("title", "Picker chat")]),
            stays: false,
        })
        .unwrap();
    let [HostEffect::RunCommand { argv }] = &effects[..] else { panic!("expected the start: {effects:?}") };
    let name = argv.iter().find_map(|word| word.strip_prefix("--name=")).unwrap().to_owned();
    assert!(argv.contains(&"--title=Picker chat".to_owned()), "{argv:?}");
    assert_eq!(fleet.sidebar.started_convoy(workspace), Some(format!("project:wheelhouse/convoy:{name}").as_str()));
    assert!(
        fleet.sidebar.dispatch(Action::StartConvoy { workspace, start: conversation(&[]), stays: false }).is_err(),
        "one start per picker"
    );

    assert!(!fleet.sidebar.started_convoy_published(workspace));
    assert!(fleet.sidebar.dispatch(Action::AdoptStartedConvoy { workspace, stays: false }).is_err(), "nothing to hand on to yet");

    let mut row = convoy(&name, "wheelhouse", "conversation", "Active");
    row["spec.title"] = json!("Picker chat");
    fleet.upsert("convoys", json!([name]), row);
    assert!(fleet.sidebar.started_convoy_published(workspace));
    let effects = fleet.sidebar.dispatch(Action::AdoptStartedConvoy { workspace, stays: false }).unwrap();
    match &effects[..] {
        [HostEffect::CloseWorkspace { workspace: closed, kept: false }, HostEffect::Materialize { entity, .. }] => {
            assert_eq!(*closed, workspace);
            assert_eq!(entity.kind, "convoy");
            assert_eq!(entity.id, format!("project:wheelhouse/convoy:{name}"));
        }
        other => panic!("expected the picker closed and the convoy's workspace opened: {other:?}"),
    }
    assert_eq!(fleet.sidebar.started_convoy(workspace), None);
    let remembered = fleet.sidebar.picker_memory().choices("wheelhouse", "conversation");
    assert_eq!(remembered, conversation(&[("surface", "agent-view")]).choices, "the next one opens with its choices, not its title");
}

/// A picker beside other Views, in a workspace on a subject: the workspace
/// keeps its name and stays, and what the picker started opens in its own.
#[test]
fn a_picker_among_other_views_starts_a_convoy_and_stays() {
    let mut fleet = crewed();
    let workspace = tab_workspace_id(7);
    let open = Action::OpenTemplate { workspace, template: "inbox".into(), id: None, name: None };
    fleet.sidebar.dispatch(open).unwrap();
    fleet.sidebar.observe(vec![Workspace { id: workspace, position: 0, name: "Inbox".into(), selected: true }], vec![]);
    assert!(fleet.sidebar.dispatch(Action::StartConvoy { workspace, start: conversation(&[]), stays: false }).is_err());

    let named = fleet.sidebar.overlay(workspace).unwrap().name;
    let effects = fleet.sidebar.dispatch(Action::StartConvoy { workspace, start: conversation(&[]), stays: true }).unwrap();
    let [HostEffect::RunCommand { argv }] = &effects[..] else { panic!("expected the start: {effects:?}") };
    let name = argv.iter().find_map(|word| word.strip_prefix("--name=")).unwrap().to_owned();
    assert_eq!(fleet.sidebar.overlay(workspace).unwrap().name, named);

    fleet.upsert("convoys", json!([name]), convoy(&name, "wheelhouse", "conversation", "Active"));
    let effects = fleet.sidebar.dispatch(Action::AdoptStartedConvoy { workspace, stays: true }).unwrap();
    assert!(matches!(&effects[..], [HostEffect::Materialize { entity, .. }] if entity.kind == "convoy"), "{effects:?}");
    assert_eq!(fleet.sidebar.overlay(workspace).unwrap().name, named);
    fleet.sidebar.dispatch(Action::StartConvoy { workspace, start: conversation(&[]), stays: true }).expect("it can start another");
}

/// A start flotilla refuses (its command fails) stops the wait: the picker
/// takes back its name and says why, nothing is remembered, and it can
/// start again.
#[test]
fn a_start_flotilla_refuses_hands_the_picker_back_with_the_reason() {
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    let refused = conversation(&[("surface", "agentview")]);
    fleet.sidebar.dispatch(Action::StartConvoy { workspace, start: refused, stays: false }).unwrap();
    assert_ne!(fleet.sidebar.overlay(workspace).unwrap().name.as_deref(), Some("New…"), "it waits under the convoy's name");

    let reason = "error: invalid value 'agentview' for '--surface <SURFACE>'";
    fleet.sidebar.convoy_start_refused(workspace, reason.into());
    assert_eq!(fleet.sidebar.started_convoy(workspace), None, "it no longer waits");
    assert_eq!(fleet.sidebar.start_refusal(workspace), Some(reason));
    assert_eq!(fleet.sidebar.overlay(workspace).unwrap().name.as_deref(), Some("New…"));
    assert_eq!(fleet.sidebar.picker_memory().choices("wheelhouse", "conversation"), Choices::default(), "a refused start isn't remembered");

    fleet.sidebar.dispatch(Action::StartConvoy { workspace, start: conversation(&[]), stays: false }).unwrap();
    assert!(fleet.sidebar.started_convoy(workspace).is_some(), "changed, it starts again");
    assert_eq!(fleet.sidebar.start_refusal(workspace), None);
}

/// A workflow starts from a message; a refused start changes nothing.
#[test]
fn a_start_without_a_message_is_refused() {
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    let start = ConvoyStart { brief: " ".into(), ..conversation(&[]) };
    assert!(fleet.sidebar.dispatch(Action::StartConvoy { workspace, start, stays: false }).is_err());
    assert_eq!(fleet.sidebar.started_convoy(workspace), None);
}

/// Renaming a convoy's workspace, from its header or Workspace Settings,
/// renames the convoy at its home (`convoy.rename`); the title comes back
/// on its row as flotilla publishes it.
#[test]
fn renaming_a_convoys_workspace_renames_the_convoy() {
    let mut fleet = crewed();
    let convoy = fleet.entity("convoy", "project:wheelhouse/convoy:c1");
    let effects = fleet.sidebar.dispatch(Action::Activate { entity: convoy }).unwrap();
    let [HostEffect::Materialize { request_id, .. }] = effects[..] else { panic!("expected materialize: {effects:?}") };
    let workspace = tab_workspace_id(1);
    fleet.sidebar.complete(request_id, Ok(Some(workspace)));
    fleet.sidebar.observe(vec![Workspace { id: workspace, position: 0, name: "coder".into(), selected: true }], vec![]);

    let effects = fleet.sidebar.dispatch(Action::RenameWorkspace { workspace, name: Some("Wheelhouse picker".into()) }).unwrap();
    assert_eq!(
        effects,
        [HostEffect::RunCommand {
            argv: ["flotilla", "host", "feta", "convoy", "rename", "c1@wheelhouse", "Wheelhouse picker"].map(str::to_owned).to_vec()
        }]
    );
    // Clearing the name leaves the title alone: it only drops a name of the user's.
    assert_eq!(fleet.sidebar.dispatch(Action::RenameWorkspace { workspace, name: None }).unwrap(), []);
}
