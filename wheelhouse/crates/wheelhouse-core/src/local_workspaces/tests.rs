//! Local workspaces published by the core (drag-model.md, "Sections and
//! groups as data"): each open local workspace is the host's `.workspace`
//! entity, placed by its one home and ordered by its tab, and follows the
//! tabs, the Lives and the local groups as they change.
use super::*;
use crate::lifecycle::{Home, HomeEdit};
use crate::locals::{Edit, NewGroup, DEFAULT_ID};
use crate::scaling_tests::CONFIG;
use crate::sidebar::{Intent, IntentReceipt, Sidebar, Workspace};
use crate::{tab_workspace_id, FactMap};

const HOST: &str = "wheelhouse";

fn tab(n: u64, position: usize, name: &str) -> Workspace {
    Workspace { id: tab_workspace_id(n), position, name: name.into(), selected: position == 0 }
}

fn facts(sidebar: &Sidebar, n: u64) -> FactMap {
    sidebar.controller_state().entity_facts(&EntityRef::new(HOST, system::WORKSPACE, tab_workspace_id(n).to_string()))
}

fn text(facts: &FactMap, key: &str) -> Option<String> {
    match facts.get(key)? {
        MetadataValue::Text(text) => Some(text.to_string()),
        _ => None,
    }
}

fn group(facts: &FactMap) -> Option<String> {
    match facts.get(system::GROUP)? {
        MetadataValue::EntityRefs(refs) => refs.first().map(|r| r.id.clone()),
        _ => None,
    }
}

fn accept(sidebar: &mut Sidebar, intent: Intent) {
    let receipt = sidebar.apply_intent(intent);
    assert!(matches!(receipt, IntentReceipt::Accepted { .. }), "{receipt:?}");
}

fn sidebar() -> Sidebar {
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    sidebar.set_keeps_default_group(true);
    sidebar.publish_local_workspaces(HOST).unwrap();
    for n in [1, 2] {
        sidebar.register_workspace(tab_workspace_id(n));
    }
    sidebar.observe(vec![tab(1, 0, "One"), tab(2, 1, "Two")], vec![]);
    sidebar
}

// An open local workspace is published with its tab's name and its place
// among the local workspaces, in its home: the default group when it has
// none of its own, else its group or its project.
#[test]
fn an_open_local_workspace_is_published_in_its_home() {
    let mut sidebar = sidebar();
    let one = facts(&sidebar, 1);
    assert_eq!((text(&one, "display.label").as_deref(), text(&one, ".position").as_deref()), (Some("One"), Some("0")));
    assert_eq!(group(&one).as_deref(), Some(DEFAULT_ID));
    assert_eq!(text(&facts(&sidebar, 2), ".position").as_deref(), Some("1"));
    let tab_facts = sidebar.controller_state().tab_facts(tab_workspace_id(1));
    assert_eq!(text(&tab_facts, system::HOST_KIND).as_deref(), Some(system::WORKSPACE));
    assert_eq!(text(&tab_facts, system::HOST_ID), Some(tab_workspace_id(1).to_string()));

    let new_group = Some(NewGroup { id: "builds".into(), label: "Builds".into() });
    accept(&mut sidebar, Intent::EditLocals(Edit::AddSection { section: "ci".into(), group: new_group }));
    let workspace = tab_workspace_id(2);
    accept(&mut sidebar, Intent::SetWorkspaceHome { workspace, edit: HomeEdit::Group("builds".into()) });
    assert_eq!(group(&facts(&sidebar, 2)).as_deref(), Some("builds"));
    accept(&mut sidebar, Intent::SetWorkspaceHome { workspace, edit: HomeEdit::Project(Some("flotilla".into())) });
    let two = facts(&sidebar, 2);
    assert_eq!((text(&two, "flotilla.project").as_deref(), group(&two)), (Some("flotilla"), None), "one home: the project");
    accept(&mut sidebar, Intent::SetWorkspaceHome { workspace, edit: HomeEdit::Group("builds".into()) });
    accept(&mut sidebar, Intent::EditLocals(Edit::DeleteGroup { group: "builds".into() }));
    let two = facts(&sidebar, 2);
    assert_eq!(
        (group(&two).as_deref(), text(&two, "flotilla.project")),
        (Some(DEFAULT_ID), None),
        "its group gone, it lives in the default"
    );
}

// Reordering the tabs reorders the published workspaces; renaming one
// renames it; closing one retracts it, and reopening publishes it again.
#[test]
fn published_workspaces_follow_the_tabs() {
    let mut sidebar = sidebar();
    sidebar.observe(vec![tab(2, 0, "Second"), tab(1, 1, "One")], vec![]);
    let (one, two) = (facts(&sidebar, 1), facts(&sidebar, 2));
    assert_eq!((text(&one, ".position").as_deref(), text(&two, ".position").as_deref()), (Some("1"), Some("0")));
    assert_eq!(text(&two, "display.label").as_deref(), Some("Second"));
    sidebar.observe(vec![tab(1, 0, "One")], vec![]);
    assert!(facts(&sidebar, 2).is_empty(), "a closed workspace is retracted");
    assert_eq!(text(&facts(&sidebar, 1), ".position").as_deref(), Some("0"));
    sidebar.observe(vec![tab(1, 0, "One"), tab(2, 1, "Two")], vec![]);
    assert_eq!(text(&facts(&sidebar, 2), "display.label").as_deref(), Some("Two"));
}

// Nothing is published until the host asks; an unregistered tab is not a
// local workspace and takes no place among them; a registered one is
// published once registered.
#[test]
fn only_registered_local_workspaces_are_published_once_asked() {
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    sidebar.register_workspace(tab_workspace_id(1));
    sidebar.observe(vec![tab(2, 0, "Two"), tab(1, 1, "One")], vec![]);
    assert!(facts(&sidebar, 1).is_empty());
    assert!(sidebar.publish_local_workspaces(crate::LOCAL_PROVIDER).is_err());
    sidebar.publish_local_workspaces(HOST).unwrap();
    assert_eq!(text(&facts(&sidebar, 1), ".position").as_deref(), Some("0"), "first among the local workspaces");
    assert!(facts(&sidebar, 2).is_empty());
    sidebar.register_workspace(tab_workspace_id(2));
    assert_eq!(text(&facts(&sidebar, 2), ".position").as_deref(), Some("0"));
    assert_eq!(text(&facts(&sidebar, 1), ".position").as_deref(), Some("1"));
    let seeded = sidebar.seed_life(tab_workspace_id(2), false, Home { group: None, project: Some("p".into()) });
    assert_eq!(seeded, Ok(true));
    assert_eq!(text(&facts(&sidebar, 2), "flotilla.project").as_deref(), Some("p"));
}

// Only what changed is sent: the patches between two publications are the
// changed entities (and a new one's tab), then the retractions.
#[test]
fn only_what_changed_is_sent() {
    let (a, b, c) = (tab_workspace_id(1), tab_workspace_id(2), tab_workspace_id(3));
    let published = |name: &str, position| Published { name: name.into(), position, home: EffectiveHome::Group(DEFAULT_ID.into()) };
    let sent = BTreeMap::from([(a, published("A", 0)), (b, published("B", 1))]);
    assert!(patches(&sent, &sent).is_empty());
    let next = BTreeMap::from([(a, published("A", 0)), (c, published("C", 1))]);
    assert_eq!(patches(&sent, &next), vec![entity_patch(c, &next[&c]), tab_patch(c), retract_patch(b)]);
    let renamed = BTreeMap::from([(a, published("A2", 0)), (b, published("B", 1))]);
    assert_eq!(patches(&sent, &renamed), vec![entity_patch(a, &renamed[&a])]);
}
