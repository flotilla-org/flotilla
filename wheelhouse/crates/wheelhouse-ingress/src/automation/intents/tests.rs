use hegel::generators as gs;
use hegel::TestCase;
use serde_json::{json, Value};
use wheelhouse_core::{
    arrangement::{self, PanelId},
    sidebar, PlacementKey,
};

use super::*;
#[cfg(unix)]
use crate::automation::commands::tests::Endpoint;

const W: &str = "00000000-0000-0000-0000-00000000000a";
const X: &str = "00000000-0000-0000-0000-00000000000b";

fn draw_view(tc: &TestCase, owner: ViewOwner) -> ViewAddress {
    let key = tc.draw(gs::sampled_from(vec!["u:1", "u:2", "primary", "a:b"]));
    ViewAddress { owner, key: key.into(), previous: tc.draw(gs::booleans()) }
}

fn draw_panel(tc: &TestCase) -> String {
    tc.draw(gs::sampled_from(vec!["1", "2", "42", "main"])).into()
}

fn draw_dir(tc: &TestCase) -> Dir {
    Dir::ALL[tc.draw(gs::integers::<usize>().max_value(3))]
}

fn draw_entity(tc: &TestCase) -> EntityRef {
    EntityRef::new(tc.draw(gs::sampled_from(vec!["", "flotilla"])), "vessel", tc.draw(gs::sampled_from(vec!["c/w", "x y"])))
}

fn draw_workspace(tc: &TestCase) -> WorkspaceId {
    WorkspaceId::from_bytes(std::array::from_fn(|_| tc.draw(gs::integers::<u8>())))
}

fn draw_id(tc: &TestCase) -> String {
    tc.draw(gs::sampled_from(vec!["workspaces", "g-1", "wheelhouse", "a b"])).into()
}

/// A home as a body can name it: a group, a project, or none.
fn draw_edit(tc: &TestCase) -> HomeEdit {
    match tc.draw(gs::integers::<u8>().max_value(2)) {
        0 => HomeEdit::Group(draw_id(tc)),
        1 => HomeEdit::Project(Some(draw_id(tc))),
        _ => HomeEdit::Project(None),
    }
}

fn draw_lifecycle(tc: &TestCase) -> Lifecycle {
    let value = |tc: &TestCase, values: Vec<&str>| tc.draw(gs::booleans()).then(|| tc.draw(gs::sampled_from(values)).to_owned());
    match tc.draw(gs::integers::<u8>().max_value(5)) {
        0 => {
            let home = match tc.draw(gs::integers::<u8>().max_value(2)) {
                0 => lifecycle::Home { group: Some(draw_id(tc)), project: None },
                1 => lifecycle::Home { group: None, project: Some(draw_id(tc)) },
                _ => lifecycle::Home::default(),
            };
            let name = tc.draw(gs::booleans()).then(|| tc.draw(gs::sampled_from(vec!["", "Mine", "Workspace 2"])).to_owned());
            Lifecycle::NewWorkspace { name, home }
        }
        1 => Lifecycle::CloseWorkspace { workspace: draw_workspace(tc), keep: tc.draw(gs::booleans()) },
        2 => Lifecycle::SetWorkspaceHome { workspace: draw_workspace(tc), edit: draw_edit(tc) },
        3 => Lifecycle::RenameWorkspace { workspace: draw_workspace(tc), name: value(tc, vec!["", "Mine", "Build"]) },
        4 => Lifecycle::SetWorkspaceMood { workspace: draw_workspace(tc), mood: value(tc, vec!["", "grove", "solarized_dark"]) },
        _ => Lifecycle::RemoveEnded { entity: draw_entity(tc) },
    }
}

/// Any intent the endpoint knows, for a workspace's or a window's owner.
fn draw_intent(tc: &TestCase) -> Intent {
    let id = draw_workspace(tc);
    let window = tc.draw(gs::booleans());
    let owner = if window { ViewOwner::Window(id) } else { ViewOwner::Workspace(id) };
    let maybe = |tc: &TestCase| tc.draw(gs::booleans());
    let kind = tc.draw(gs::integers::<u8>().max_value(15));
    if kind == 15 {
        return Intent::Lifecycle { owner, intent: draw_lifecycle(tc) };
    }
    if kind >= 9 {
        let row =
            Row { region: tc.draw(gs::sampled_from(vec!["projects", "agents"])).into(), key: PlacementKey::TOP.encode() + "8:p:x/y:z" };
        let intent = match kind {
            9 => Sidebar::CopySubjectUrl { entity: draw_entity(tc) },
            10 => Sidebar::ActivatePlacement { row },
            11 => Sidebar::Activate { entity: draw_entity(tc) },
            12 => Sidebar::TogglePlacement { row },
            13 => Sidebar::SetVariable { row, name: "density".into(), value: maybe(tc).then(|| "compact".into()) },
            _ => Sidebar::ToggleDisplayVariable { name: "show-issues".into() },
        };
        return Intent::Sidebar { owner, intent };
    }
    let other = if maybe(tc) { ViewOwner::Workspace(WorkspaceId::from_bytes([7; 16])) } else { ViewOwner::Window(id) };
    let intent = match kind {
        0 => Arrangement::SelectTab { panel: draw_panel(tc), tab: maybe(tc).then(|| draw_view(tc, owner)) },
        1 => Arrangement::MoveTab { tab: draw_view(tc, owner), to: draw_panel(tc), after: maybe(tc).then(|| draw_view(tc, owner)) },
        2 => Arrangement::CloseTab { tab: draw_view(tc, owner) },
        3 => Arrangement::DropTab {
            tab: draw_view(tc, other),
            to: draw_panel(tc),
            dir: maybe(tc).then(|| draw_dir(tc)),
            after: maybe(tc).then(|| draw_view(tc, owner)),
        },
        4 => Arrangement::SplitPanel { panel: draw_panel(tc), dir: draw_dir(tc) },
        5 => Arrangement::ClosePanel { panel: draw_panel(tc) },
        6 => Arrangement::ReorderPanel { panel: draw_panel(tc), after: maybe(tc).then(|| draw_panel(tc)) },
        7 => Arrangement::ResizePanel {
            panel: draw_panel(tc),
            delta: tc.draw(gs::floats::<f32>().min_value(-1.0).max_value(1.0)),
            floor: tc.draw(gs::floats::<f32>().min_value(0.0).max_value(0.5)),
        },
        _ => Arrangement::EqualizePanel { panel: draw_panel(tc) },
    };
    let owner = Owner { kind: if window { OwnerKind::Sidebar } else { OwnerKind::Workspace }, id };
    Intent::Arrangement { owner, intent }
}

// Every intent maps from its Automation IDs and back, through the JSON a
// client sends, under the Core's own name for it.
#[hegel::test(test_cases = 500)]
fn every_intent_maps_from_automation_ids_and_back(tc: TestCase) {
    let intent = draw_intent(&tc);
    let json = serde_json::to_value(intent.body()).unwrap();
    assert_eq!(json["intent"], intent.name());
    let body: Body = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(Intent::from_body(&body), Ok(intent.clone()), "{json}");
    // Its owner is its Automation ID, and so is every panel and tab in it.
    let owner = json["owner"].as_str().unwrap();
    assert!(ViewOwner::from_automation_id(owner).is_some(), "{owner}");
    for field in ["panel", "to"] {
        if let Some(panel) = json.get(field) {
            assert!(PanelAddress::from_automation_id(panel.as_str().unwrap()).is_some_and(|p| p.owner.automation_id() == owner), "{json}");
        }
    }
    if let Some(tab) = json.get("tab") {
        assert!(ViewAddress::from_automation_id(tab.as_str().unwrap()).is_some(), "{json}");
    }
    // A lifecycle intent's workspace is a workspace's Automation ID.
    if let Some(workspace) = json.get("workspace") {
        assert!(matches!(ViewOwner::from_automation_id(workspace.as_str().unwrap()), Some(ViewOwner::Workspace(_))), "{json}");
    }
}

// Each lifecycle intent is the Core's, field for field: the endpoint's
// mapped back to the Core's `sidebar::Intent` (with the Workspace ID the
// host makes for a new one) gives the same intent again.
#[hegel::test(test_cases = 300)]
fn lifecycle_intents_are_the_cores(tc: TestCase) {
    let ours = draw_lifecycle(&tc);
    let made = draw_workspace(&tc);
    let core = match ours.clone() {
        Lifecycle::NewWorkspace { name, home } => sidebar::Intent::NewWorkspace { workspace: made, name, home },
        Lifecycle::CloseWorkspace { workspace, keep } => sidebar::Intent::CloseWorkspace { workspace, keep },
        Lifecycle::SetWorkspaceHome { workspace, edit } => sidebar::Intent::SetWorkspaceHome { workspace, edit },
        Lifecycle::RenameWorkspace { workspace, name } => sidebar::Intent::RenameWorkspace { workspace, name },
        Lifecycle::SetWorkspaceMood { workspace, mood } => sidebar::Intent::SetWorkspaceMood { workspace, mood },
        Lifecycle::RemoveEnded { entity } => sidebar::Intent::RemoveEnded { entity },
    };
    assert_eq!(core.name(), ours.name());
    let back = match core {
        sidebar::Intent::NewWorkspace { workspace, name, home } => {
            assert_eq!(workspace, made);
            Lifecycle::NewWorkspace { name, home }
        }
        sidebar::Intent::CloseWorkspace { workspace, keep } => Lifecycle::CloseWorkspace { workspace, keep },
        sidebar::Intent::SetWorkspaceHome { workspace, edit } => Lifecycle::SetWorkspaceHome { workspace, edit },
        sidebar::Intent::RenameWorkspace { workspace, name } => Lifecycle::RenameWorkspace { workspace, name },
        sidebar::Intent::SetWorkspaceMood { workspace, mood } => Lifecycle::SetWorkspaceMood { workspace, mood },
        sidebar::Intent::RemoveEnded { entity } => Lifecycle::RemoveEnded { entity },
        other => panic!("{other:?} is no lifecycle intent"),
    };
    assert_eq!(back, ours);
    // A home is the Core's `HomeEdit` on the wire too.
    if let Lifecycle::SetWorkspaceHome { edit, .. } = &ours {
        assert_eq!(serde_json::to_value(Home::from(edit.clone())).unwrap(), serde_json::to_value(edit).unwrap());
    }
}

// The names are the Core's.
#[test]
fn the_names_are_the_cores() {
    let id: WorkspaceId = W.parse().unwrap();
    let owner = arrangement::Owner { kind: OwnerKind::Workspace, id };
    let (panel, tab) = (PanelId(1), "t");
    let core: Vec<arrangement::Intent<&str>> = vec![
        arrangement::Intent::SelectTab { owner, panel, tab: None },
        arrangement::Intent::MoveTab { owner, tab, to: panel, after: None },
        arrangement::Intent::CloseTab { owner, tab },
        arrangement::Intent::DropTab { owner, tab, to: panel, dir: None, after: None },
        arrangement::Intent::SplitPanel { owner, panel, dir: Dir::Left },
        arrangement::Intent::ClosePanel { owner, panel },
        arrangement::Intent::ReorderPanel { owner, panel, after: None },
        arrangement::Intent::ResizePanel { owner, panel, delta: 0.0, floor: 0.0 },
        arrangement::Intent::EqualizePanel { owner, panel },
    ];
    let view = ViewAddress { owner: ViewOwner::Workspace(id), key: "t".into(), previous: false };
    let p = || "1".to_owned();
    let ours = [
        Arrangement::SelectTab { panel: p(), tab: None },
        Arrangement::MoveTab { tab: view.clone(), to: p(), after: None },
        Arrangement::CloseTab { tab: view.clone() },
        Arrangement::DropTab { tab: view.clone(), to: p(), dir: None, after: None },
        Arrangement::SplitPanel { panel: p(), dir: Dir::Left },
        Arrangement::ClosePanel { panel: p() },
        Arrangement::ReorderPanel { panel: p(), after: None },
        Arrangement::ResizePanel { panel: p(), delta: 0.0, floor: 0.0 },
        Arrangement::EqualizePanel { panel: p() },
    ];
    assert_eq!(ours.iter().map(Arrangement::name).collect::<Vec<_>>(), core.iter().map(arrangement::Intent::name).collect::<Vec<_>>());
    let entity = EntityRef::new("p", "k", "i");
    let key = PlacementKey::TOP;
    let row = Row { region: "r".into(), key: key.encode() };
    let core = [
        sidebar::Intent::CopySubjectUrl { entity: entity.clone() },
        sidebar::Intent::ActivatePlacement { key: key.clone() },
        sidebar::Intent::Activate { entity: entity.clone() },
        sidebar::Intent::TogglePlacement { key: key.clone() },
        sidebar::Intent::SetVariable { key, name: "n".into(), value: None },
        sidebar::Intent::ToggleDisplayVariable { name: "n".into() },
    ];
    let ours = [
        Sidebar::CopySubjectUrl { entity: entity.clone() },
        Sidebar::ActivatePlacement { row: row.clone() },
        Sidebar::Activate { entity },
        Sidebar::TogglePlacement { row: row.clone() },
        Sidebar::SetVariable { row, name: "n".into(), value: None },
        Sidebar::ToggleDisplayVariable { name: "n".into() },
    ];
    assert_eq!(ours.iter().map(Sidebar::name).collect::<Vec<_>>(), core.iter().map(sidebar::Intent::name).collect::<Vec<_>>());
    let entity = EntityRef::new("p", "k", "i");
    let core = [
        sidebar::Intent::NewWorkspace { workspace: id, name: None, home: lifecycle::Home::default() },
        sidebar::Intent::CloseWorkspace { workspace: id, keep: false },
        sidebar::Intent::SetWorkspaceHome { workspace: id, edit: HomeEdit::Project(None) },
        sidebar::Intent::RenameWorkspace { workspace: id, name: None },
        sidebar::Intent::SetWorkspaceMood { workspace: id, mood: None },
        sidebar::Intent::RemoveEnded { entity: entity.clone() },
    ];
    let ours = [
        Lifecycle::NewWorkspace { name: None, home: lifecycle::Home::default() },
        Lifecycle::CloseWorkspace { workspace: id, keep: false },
        Lifecycle::SetWorkspaceHome { workspace: id, edit: HomeEdit::Project(None) },
        Lifecycle::RenameWorkspace { workspace: id, name: None },
        Lifecycle::SetWorkspaceMood { workspace: id, mood: None },
        Lifecycle::RemoveEnded { entity },
    ];
    assert_eq!(ours.iter().map(Lifecycle::name).collect::<Vec<_>>(), core.iter().map(sidebar::Intent::name).collect::<Vec<_>>());
}

// A lifecycle intent's workspace is a workspace's Automation ID, and its home
// a group's or a project's, with nothing else in it; `keep` is false unless
// given.
#[test]
fn a_lifecycle_intents_workspace_and_home_must_be_well_formed() {
    let w = format!("workspace/{W}");
    let ok = |value: Value| named(value).is_ok();
    let body = |value: Value| serde_json::from_value::<Body>(value);
    let close = named(json!({"intent": "close-workspace", "owner": format!("window/{X}"), "workspace": w})).unwrap();
    let id: WorkspaceId = W.parse().unwrap();
    assert_eq!(
        close,
        Intent::Lifecycle {
            owner: ViewOwner::Window(X.parse().unwrap()),
            intent: Lifecycle::CloseWorkspace { workspace: id, keep: false }
        }
    );
    assert!(!ok(json!({"intent": "close-workspace", "owner": w, "workspace": format!("window/{W}")})));
    assert!(!ok(json!({"intent": "close-workspace", "owner": w, "workspace": W})));
    assert!(!ok(json!({"intent": "close-workspace", "owner": "dashboard/d", "workspace": w})));
    let new = named(json!({"intent": "new-workspace", "owner": w, "home": {"home": "group", "id": "g"}})).unwrap();
    assert_eq!(
        new,
        Intent::Lifecycle {
            owner: ViewOwner::Workspace(id),
            intent: Lifecycle::NewWorkspace { name: None, home: lifecycle::Home { group: Some("g".into()), project: None } }
        }
    );
    assert!(ok(json!({"intent": "new-workspace", "owner": w})));
    assert!(ok(json!({"intent": "set-workspace-home", "owner": w, "workspace": w, "home": {"home": "project", "id": null}})));
    // Malformed homes.
    for home in [
        json!({"home": "group"}),
        json!({"home": "group", "id": null}),
        json!({"home": "section", "id": "s"}),
        json!({"home": "group", "id": "g", "project": "p"}),
        json!("g"),
    ] {
        assert!(body(json!({"intent": "set-workspace-home", "owner": w, "workspace": w, "home": home})).is_err(), "{home}");
    }
    assert!(!ok(json!({"intent": "set-workspace-home", "owner": w, "workspace": w, "home": {"home": "group", "id": ""}})));
    assert!(!ok(json!({"intent": "new-workspace", "owner": w, "home": {"home": "project", "id": ""}})));
    assert!(body(json!({"intent": "set-workspace-home", "owner": w, "workspace": w})).is_err());
    // A name or mood absent or null clears it.
    for (value, name) in [(json!("Build"), Some("Build".to_owned())), (json!(null), None)] {
        let rename = named(json!({"intent": "rename-workspace", "owner": w, "workspace": w, "name": value})).unwrap();
        let intent = Lifecycle::RenameWorkspace { workspace: id, name: name.clone() };
        assert_eq!(rename, Intent::Lifecycle { owner: ViewOwner::Workspace(id), intent });
        let mood = named(json!({"intent": "set-workspace-mood", "owner": w, "workspace": w, "mood": value})).unwrap();
        let intent = Lifecycle::SetWorkspaceMood { workspace: id, mood: name };
        assert_eq!(mood, Intent::Lifecycle { owner: ViewOwner::Workspace(id), intent });
    }
    let cleared = Intent::Lifecycle { owner: ViewOwner::Workspace(id), intent: Lifecycle::RenameWorkspace { workspace: id, name: None } };
    assert_eq!(named(json!({"intent": "rename-workspace", "owner": w, "workspace": w})).unwrap(), cleared);
    assert!(!ok(json!({"intent": "set-workspace-mood", "owner": w, "workspace": format!("window/{W}"), "mood": "grove"})));
    assert!(body(json!({"intent": "rename-workspace", "owner": w, "name": "Build"})).is_err());
    assert!(body(json!({"intent": "set-workspace-mood", "owner": w, "workspace": w, "theme": "grove"})).is_err());
    // Fields a lifecycle intent doesn't take: the host makes a new one's ID.
    assert!(body(json!({"intent": "new-workspace", "owner": w, "workspace": w})).is_err());
    assert!(body(json!({"intent": "close-workspace", "owner": w, "workspace": w, "kept": true})).is_err());
    assert!(body(json!({"intent": "remove-ended", "owner": w, "entity": {"provider": "p", "kind": "k", "id": "i"}, "keep": true})).is_err());
}

fn named(value: Value) -> Result<Intent, String> {
    Intent::from_body(&serde_json::from_value(value).unwrap())
}

// A panel is its owner's, and so is a tab, but a dropped one; an ID that
// names nothing, or the wrong kind of thing, names no intent.
#[test]
fn an_intents_ids_must_be_its_owners() {
    let w = format!("workspace/{W}");
    let x = format!("workspace/{X}");
    let ok = |value| named(value).is_ok();
    assert!(ok(json!({"intent": "close-panel", "owner": w, "panel": format!("{w}/panel/2")})));
    assert!(!ok(json!({"intent": "close-panel", "owner": w, "panel": format!("{x}/panel/2")})));
    assert!(!ok(json!({"intent": "close-panel", "owner": w, "panel": format!("{w}/view/u:1")})));
    assert!(!ok(json!({"intent": "close-panel", "owner": "dashboard/d", "panel": format!("{w}/panel/2")})));
    assert!(ok(json!({"intent": "close-tab", "owner": w, "tab": format!("{w}/view/u:1")})));
    assert!(!ok(json!({"intent": "close-tab", "owner": w, "tab": format!("{x}/view/u:1")})));
    assert!(ok(
        json!({"intent": "drop-tab", "owner": w, "tab": format!("window/{X}/view/u:1"), "to": format!("{w}/panel/1"), "dir": "left"})
    ));
    // A window's arrangement is its sidebar's dock.
    let dock = named(json!({"intent": "equalize-panel", "owner": format!("window/{W}"), "panel": format!("window/{W}/panel/3")})).unwrap();
    assert!(matches!(dock, Intent::Arrangement { owner: Owner { kind: OwnerKind::Sidebar, .. }, .. }));
    // A sidebar's row is a section's.
    assert!(ok(json!({"intent": "toggle-placement", "owner": w, "key": "section/projects/row/4:root"})));
    assert!(!ok(json!({"intent": "toggle-placement", "owner": w, "key": "row/4:root"})));
    let endless = Body::ResizePanel { owner: w.clone(), panel: format!("{w}/panel/2"), delta: f32::INFINITY, floor: 0.0 };
    assert!(Intent::from_body(&endless).is_err());
    let unknown = Body::ResizePanel { owner: w.clone(), panel: format!("{w}/panel/2"), delta: f32::NAN, floor: 0.0 };
    assert!(Intent::from_body(&unknown).is_err());
    let unknown = Body::ResizePanel { owner: w.clone(), panel: format!("{w}/panel/2"), delta: 0.1, floor: f32::NAN };
    assert!(Intent::from_body(&unknown).is_err());
    let sunken = Body::ResizePanel { owner: w.clone(), panel: format!("{w}/panel/2"), delta: 0.1, floor: -0.1 };
    assert!(Intent::from_body(&sunken).is_err());
    // Fields an intent doesn't take, and a name the Core doesn't have.
    assert!(serde_json::from_value::<Body>(json!({"intent": "close-panel", "owner": w, "panel": "p", "tab": "t"})).is_err());
    assert!(serde_json::from_value::<Body>(json!({"intent": "close-everything", "owner": w})).is_err());
}

// An accepted intent answers with its request and the cursor of the frame
// it shows in; a refused one with 422 and why, as a receipt.
#[cfg(unix)]
#[test]
fn an_intent_answers_with_the_cores_receipt() {
    let endpoint = Endpoint::start();
    let w = format!("workspace/{W}");
    let apply = |body: Value| endpoint.request("POST", "/v1/intents/apply", &body.to_string());
    let (status, receipt) = apply(json!({"intent": "close-tab", "owner": w, "tab": format!("{w}/view/u:1")}));
    assert_eq!(status, 200, "{receipt}");
    let receipt: Receipt = serde_json::from_str(&receipt).unwrap();
    let ticket = endpoint.ui.lock().unwrap().applied[0].0;
    assert_eq!((receipt.accepted, receipt.request, receipt.reason), (true, Some(100 + ticket), None));
    assert!(endpoint.resumes_quietly(&receipt.cursor.unwrap()), "the cursor came before what the intent did");
    let refused = |(status, body): (u16, String)| (status, serde_json::from_str::<Receipt>(&body).unwrap());
    let (status, receipt) = refused(apply(json!({"intent": "close-panel", "owner": w, "panel": format!("{w}/panel/9")})));
    assert_eq!((status, receipt.accepted, receipt.reason.as_deref()), (422, false, Some("no panel 9")));
    // One that names nothing, or a field it doesn't take, is refused too.
    let (status, receipt) = refused(apply(json!({"intent": "close-panel", "owner": w, "panel": format!("workspace/{X}/panel/1")})));
    assert_eq!((status, receipt.accepted), (422, false));
    assert_eq!(refused(apply(json!({"intent": "close-panel", "owner": w, "panel": "p", "x": 1}))).0, 422);
    assert_eq!(endpoint.request("POST", "/v1/intents/apply", "{").0, 400);
    // A new workspace's receipt names the workspace the host made; no other
    // receipt names one.
    let (status, receipt) = apply(json!({"intent": "new-workspace", "owner": format!("window/{X}"), "name": "Mine"}));
    assert_eq!(status, 200, "{receipt}");
    let receipt: Receipt = serde_json::from_str(&receipt).unwrap();
    let ticket = endpoint.ui.lock().unwrap().applied[1].0;
    assert_eq!(receipt.workspace, Some(format!("workspace/{}", WorkspaceId::from_bytes([ticket as u8; 16]))));
    let (_, receipt) = apply(json!({"intent": "close-workspace", "owner": w, "workspace": w}));
    assert_eq!(serde_json::from_str::<Receipt>(&receipt).unwrap().workspace, None);
    endpoint.mode.store(crate::AUTOMATION_OBSERVE, std::sync::atomic::Ordering::SeqCst);
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(apply(json!({"intent": "close-tab", "owner": w, "tab": format!("{w}/view/u:1")})).0, 403);
    assert_eq!(apply(json!({"intent": "new-workspace", "owner": w})).0, 403);
    assert_eq!(endpoint.ui.lock().unwrap().applied.len(), 3);
}
