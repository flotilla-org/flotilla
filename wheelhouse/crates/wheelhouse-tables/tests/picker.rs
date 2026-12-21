//! The picker's workflow start, from Start to the convoy's own workspace,
//! and a convoy workspace's rename, against flotillad's tables as they
//! describe and send them (flotilla#4962).

mod support;

use serde_json::json;
use support::*;
use wheelhouse_core::lifecycle::Home;
use wheelhouse_core::picker::{Choices, ConvoyStart, Kind, Origin};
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

fn conversation(title: Option<&str>) -> ConvoyStart {
    ConvoyStart {
        project: "wheelhouse".into(),
        workflow: Some("interactive-single".into()),
        brief: "Let's go over the picker".into(),
        title: title.map(str::to_owned),
        choices: Choices { surface: Some("agent-view".into()), ..Choices::default() },
    }
}

/// Start runs `convoy start` with the convoy's name; the picker's
/// workspace waits under that name until flotilla publishes the convoy,
/// then hands on to the convoy's own workspace.
#[test]
fn a_started_convoy_takes_over_from_the_pickers_workspace_once_published() {
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    let effects = fleet.sidebar.dispatch(Action::StartConvoy { workspace, start: conversation(Some("Picker chat")) }).unwrap();
    let [HostEffect::RunCommand { argv }] = &effects[..] else { panic!("expected the start: {effects:?}") };
    let name = argv[argv.iter().position(|word| word == "--name").unwrap() + 1].clone();
    assert!(argv.windows(2).any(|pair| pair == ["--title", "Picker chat"]), "{argv:?}");
    assert_eq!(fleet.sidebar.started_convoy(workspace), Some(format!("project:wheelhouse/convoy:{name}").as_str()));
    assert!(fleet.sidebar.dispatch(Action::StartConvoy { workspace, start: conversation(None) }).is_err(), "one start per picker");

    assert!(!fleet.sidebar.started_convoy_published(workspace));
    assert!(fleet.sidebar.dispatch(Action::AdoptStartedConvoy { workspace }).is_err(), "nothing to hand on to yet");

    let mut row = convoy(&name, "wheelhouse", "conversation", "Active");
    row["spec.title"] = json!("Picker chat");
    fleet.upsert("convoys", json!([name]), row);
    assert!(fleet.sidebar.started_convoy_published(workspace));
    let effects = fleet.sidebar.dispatch(Action::AdoptStartedConvoy { workspace }).unwrap();
    match &effects[..] {
        [HostEffect::CloseWorkspace { workspace: closed, kept: false }, HostEffect::Materialize { entity, .. }] => {
            assert_eq!(*closed, workspace);
            assert_eq!(entity.kind, "convoy");
            assert_eq!(entity.id, format!("project:wheelhouse/convoy:{name}"));
        }
        other => panic!("expected the picker closed and the convoy's workspace opened: {other:?}"),
    }
    assert_eq!(fleet.sidebar.started_convoy(workspace), None);
    let memory = fleet.sidebar.picker_memory();
    let project = Origin::Project("wheelhouse".into());
    assert_eq!(memory.opening_kind(&project), Kind::Workflow(Some("interactive-single".into())), "the project's next picker opens on it");
    assert_eq!(memory.choices("wheelhouse", Some("interactive-single")), conversation(None).choices);
}

/// A start flotilla refuses (its command fails) stops the wait: the picker
/// takes back its name and says why, nothing is remembered, and it can
/// start again.
#[test]
fn a_start_flotilla_refuses_hands_the_picker_back_with_the_reason() {
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    let refused = ConvoyStart { choices: Choices { surface: Some("agentview".into()), ..Choices::default() }, ..conversation(None) };
    fleet.sidebar.dispatch(Action::StartConvoy { workspace, start: refused }).unwrap();
    assert_ne!(fleet.sidebar.overlay(workspace).unwrap().name.as_deref(), Some("New…"), "it waits under the convoy's name");

    let reason = "error: invalid value 'agentview' for '--surface <SURFACE>'";
    fleet.sidebar.convoy_start_refused(workspace, reason.into());
    assert_eq!(fleet.sidebar.started_convoy(workspace), None, "it no longer waits");
    assert_eq!(fleet.sidebar.start_refusal(workspace), Some(reason));
    assert_eq!(fleet.sidebar.overlay(workspace).unwrap().name.as_deref(), Some("New…"));
    let memory = fleet.sidebar.picker_memory();
    assert_eq!(memory.opening_kind(&Origin::Project("wheelhouse".into())), Kind::Workflow(None), "a refused start isn't remembered");
    assert_eq!(memory.choices("wheelhouse", Some("interactive-single")), Choices::default());

    fleet.sidebar.dispatch(Action::StartConvoy { workspace, start: conversation(None) }).unwrap();
    assert!(fleet.sidebar.started_convoy(workspace).is_some(), "changed, it starts again");
    assert_eq!(fleet.sidebar.start_refusal(workspace), None);
}

/// A workflow starts from a message; a refused start changes nothing.
#[test]
fn a_start_without_a_message_is_refused() {
    let mut fleet = crewed();
    let workspace = picker(&mut fleet);
    let start = ConvoyStart { brief: " ".into(), ..conversation(None) };
    assert!(fleet.sidebar.dispatch(Action::StartConvoy { workspace, start }).is_err());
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
