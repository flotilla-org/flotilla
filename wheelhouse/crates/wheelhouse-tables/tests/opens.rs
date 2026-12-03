//! A subject's opens, from the Facets its row and its Facet rows describe,
//! grouped by the presentation each opens: the first presentation
//! Wheelhouse can open is its primary, and nothing else is a Slot.

mod support;

use serde_json::json;
use support::*;
use wheelhouse_core::sidebar::{Action, HostEffect, Workspace};
use wheelhouse_core::suggested_layout::{CommandLine, LocalRecipe};
use wheelhouse_core::{EntityRef, WorkspaceId};

/// Opens `subject`'s workspace as the host does.
fn open(fleet: &mut Fleet, subject: &EntityRef) -> WorkspaceId {
    let effects = fleet.sidebar.dispatch(Action::Activate { entity: subject.clone() }).unwrap();
    let [HostEffect::Materialize { request_id, .. }] = effects[..] else { panic!("expected materialize: {effects:?}") };
    let workspace = wheelhouse_core::tab_workspace_id(1);
    fleet.sidebar.complete(request_id, Ok(Some(workspace)));
    fleet.sidebar.observe(vec![Workspace { id: workspace, position: 0, name: subject.id.clone(), selected: true }], vec![]);
    workspace
}

/// The workspace's slots, and what its primary opens now.
fn opened(fleet: &mut Fleet, workspace: WorkspaceId) -> (Vec<String>, LocalRecipe) {
    let slots = fleet.sidebar.slots(workspace).unwrap().into_iter().map(|slot| slot.key).collect();
    let plan = fleet.sidebar.plan_slot(workspace, "primary", "").unwrap();
    (slots, plan.update.expect("the primary opens").resolution.recipe)
}

fn attaching(address: &str) -> LocalRecipe {
    LocalRecipe::Command { line: CommandLine::Shell(format!("flotilla attach {address}")), cwd: None }
}

#[test]
fn a_subject_opens_through_its_attach_command() {
    let mut fleet = crewed();
    let address = session_address("s1", "c1", "coder");
    let subject = fleet.entity("session", &address);
    assert_eq!(fleet.sidebar.detail_card(&subject).unwrap().primary_label, "Attach");
    let workspace = open(&mut fleet, &subject);
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], attaching(&address)));
}

/// A session's terminal has two routes, its Attach command and its Cleat
/// session's Tender publication; it opens once, through whichever the
/// Direct Cleat Attach setting prefers.
#[test]
fn a_sessions_terminal_opens_once_through_the_binding_or_the_command_as_direct_cleat_attach_says() {
    let mut fleet = crewed();
    fleet.rows("terminal_session", vec![terminal("t1", "s1", "Realised")]);
    let address = session_address("s1", "c1", "coder");
    let subject = fleet.entity("session", &address);
    let workspace = open(&mut fleet, &subject);
    let binding =
        LocalRecipe::CleatBinding { scope: "vessel/v1".into(), name: "vessel/v1/cleat/default".into(), session: "cleat-t1".into() };
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], binding));
    fleet.sidebar.set_direct_attach(false);
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], attaching(&address)));
}

/// A terminal in no vessel has no publication, only its host's paths,
/// which open nothing from another machine.
#[test]
fn a_terminal_with_no_publication_leaves_its_session_opening_through_its_command() {
    let mut fleet = crewed();
    fleet.rows("terminal_session", vec![host_terminal("t1", "s1", "Realised")]);
    let address = session_address("s1", "c1", "coder");
    let subject = fleet.entity("session", &address);
    let workspace = open(&mut fleet, &subject);
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], attaching(&address)));
}

/// A presentation with no route Wheelhouse can open gives way to the next,
/// and isn't offered beside it.
#[test]
fn a_subject_opens_its_first_presentation_wheelhouse_can_open() {
    let mut fleet = Fleet::new();
    let mut schema = description("agent_session");
    let conversation = json!({"recipe": "agent-session", "label": "Conversation", "presentation": "conversation",
        "endpoint": {"thread": "resource.name"}});
    schema["facets"] = json!([conversation, attach("terminal")]);
    fleet.send("agent_session", json!({"type": "table", "schema": schema}));
    fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    fleet.rows("convoys", vec![convoy("c1", "wheelhouse", "coder", "Active")]);
    fleet.rows("agent_session", vec![session("s1", "c1", "coder", "Live")]);
    let address = session_address("s1", "c1", "coder");
    let subject = fleet.entity("session", &address);
    let workspace = open(&mut fleet, &subject);
    assert_eq!(opened(&mut fleet, workspace), (vec!["primary".to_owned()], attaching(&address)));
}
