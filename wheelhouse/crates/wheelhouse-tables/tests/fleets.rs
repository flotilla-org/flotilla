//! A person of several fleets sees them in one Dashboard, each through its
//! own subscription. What they do to a row happens in the row's own fleet,
//! whatever the other calls its projects.

mod support;

use binnacle_described::Listing;
use support::*;
use wheelhouse_core::lifecycle::Home;
use wheelhouse_core::picker::{Choices, ConvoyStart};
use wheelhouse_core::sidebar::{Action, HostEffect, Workspace};
use wheelhouse_core::{tab_workspace_id, EntityRef, Sidebar, WorkspaceId};
use wheelhouse_tables::Subjects;

const LAB: [&str; 2] = ["--daemon", "tender/ab12:flotilla/http/lab/feta"];
const HOME: [&str; 2] = ["--socket", "/home/me/.config/flotilla/run/flotilla.sock"];

/// What a subscription to `daemon`'s fleet publishes: a failed convoy `c1`,
/// and its session, in a project `wheelhouse`.
fn publish(sidebar: &mut Sidebar, provider: &str, daemon: [&str; 2]) {
    let mut fleet = Fleet::new();
    let subjects = std::mem::replace(&mut fleet.subjects, Subjects::new(&Listing::default()));
    fleet.subjects = subjects.read_from(daemon.map(str::to_owned).to_vec());
    fleet.rows("projects", vec![project("wheelhouse", "Wheelhouse")]);
    fleet.rows("convoys", vec![convoy("c1", "wheelhouse", "coder", "Failed")]);
    fleet.rows("agent_session", vec![session("s1", "c1", "coder", "Running")]);
    sidebar.apply(2_000, provider, fleet.subjects.snapshot()).unwrap();
}

fn command(effects: Result<Vec<HostEffect>, String>) -> Vec<String> {
    match effects.unwrap().as_slice() {
        [HostEffect::RunCommand { argv }] => argv.clone(),
        other => panic!("expected a command: {other:?}"),
    }
}

/// A picker opened in project `wheelhouse`, from a row of `provider`'s when given.
fn picker(sidebar: &mut Sidebar, tab: u64, provider: Option<&str>) -> WorkspaceId {
    let id = tab_workspace_id(tab);
    let home = Home { group: None, project: Some("project:wheelhouse".into()) };
    sidebar.dispatch(Action::NewWorkspace { workspace: id, name: None, home }).unwrap();
    sidebar.observe(vec![Workspace { id, position: 0, name: "New…".into(), selected: true }], vec![]);
    if let Some(provider) = provider {
        sidebar.picker_opened_from(id, provider.into());
    }
    id
}

fn start(sidebar: &mut Sidebar, workspace: WorkspaceId) -> Result<Vec<HostEffect>, String> {
    let start =
        ConvoyStart { project: "wheelhouse".into(), workflow: "task".into(), brief: "Go".into(), choices: Choices::new(Vec::new()) };
    sidebar.dispatch(Action::StartConvoy { workspace, start })
}

#[test]
fn each_rows_commands_go_to_its_own_fleet() {
    let mut sidebar = Sidebar::new(TEMPLATE).unwrap();
    publish(&mut sidebar, "one", LAB);
    publish(&mut sidebar, "two", HOME);
    for (tab, provider, daemon) in [(1, "one", LAB), (2, "two", HOME)] {
        let entity = EntityRef::new(provider, "convoy", "project:wheelhouse/convoy:c1");
        // A dismissal is asked on the subscription its convoy was read from.
        let dismiss = sidebar.dispatch(Action::DismissConvoy { entity: entity.clone() }).unwrap();
        assert!(matches!(&dismiss[..], [HostEffect::InvokeVerb { entity: asked, .. }] if *asked == entity), "{dismiss:?}");

        let workspace = picker(&mut sidebar, tab, Some(provider));
        let started = command(start(&mut sidebar, workspace));
        assert_eq!(started[..5], ["flotilla", daemon[0], daemon[1], "convoy", "start"]);
    }
}

/// With no row to say which of two projects of one name is meant, nothing
/// is started in either.
#[test]
fn a_start_in_a_project_two_fleets_have_is_never_guessed() {
    let mut sidebar = Sidebar::new(TEMPLATE).unwrap();
    publish(&mut sidebar, "one", LAB);
    let workspace = picker(&mut sidebar, 1, None);
    assert_eq!(sidebar.picker_daemon(workspace).unwrap(), LAB, "the only one there is");
    publish(&mut sidebar, "two", HOME);
    assert!(start(&mut sidebar, workspace).is_err());
    assert_eq!(sidebar.started_convoy(workspace), None);
}

/// A home publishes `flotilla attach`, not knowing how it is reached from
/// here; what runs here names it.
#[test]
fn a_sessions_attach_goes_to_its_own_fleet() {
    let mut sidebar = Sidebar::new(TEMPLATE).unwrap();
    publish(&mut sidebar, "one", LAB);
    let address = session_address("s1", "c1", "coder");
    let recipe = sidebar.subject_text(&EntityRef::new("one", "session", &address), "action.primary.recipe");
    assert_eq!(recipe, Some(format!("flotilla {} {} attach {address}", LAB[0], LAB[1])));
}
