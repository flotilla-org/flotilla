//! A View that follows another View's selection
//! (docs/core/sidebar-design/following-panels.md).
mod common;
use common::{entity, list, patch, text, worker, Feed, CONFIG};
use hegel::generators as gs;
use hegel::TestCase;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use wheelhouse_core::following::{FollowState, Selection, Showing};
use wheelhouse_core::managed::ContentState;
use wheelhouse_core::records::RecordName;
use wheelhouse_core::sidebar::{Action, Workspace};
use wheelhouse_core::suggested_layout::{Content, LocalRecipe, RebindPolicy, ViewSpec};
use wheelhouse_core::{EntityRef, Sidebar};

const LIST: &str = "u:0";
/// Its View's kind: no table.
const VIEW: &str = "scroll_region_fixture";

/// A sidebar with a local workspace whose list has a panel following it, and
/// two vessels that open.
fn session() -> (Sidebar, String) {
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    let opens = |id: &str| {
        let facts = [
            ("workspace.primary.state", text("ready")),
            ("workspace.primary.target", text(id)),
            ("action.primary.recipe", text(&format!("attach {id}"))),
        ];
        patch(entity("vessel", id), &facts)
    };
    sidebar.feed(100, [opens("a"), opens("b")]);
    sidebar.dispatch(Action::NewWorkspace { workspace: worker(), name: Some("Desk".into()), home: Default::default() }).unwrap();
    observe(&mut sidebar);
    let list = ViewSpec { content: Content::Local(LocalRecipe::Url { url: format!("wheelhouse:{VIEW}") }), presentation: None, role: None };
    sidebar.set_slot(worker(), LIST, list, RebindPolicy::Replace).unwrap();
    let panel = sidebar.add_following_slot(worker(), LIST, VIEW, 0).unwrap();
    (sidebar, panel)
}

fn observe(sidebar: &mut Sidebar) {
    sidebar.observe(vec![Workspace { id: worker(), position: 0, name: "Desk".into(), selected: true }], vec![]);
}

fn select(sidebar: &mut Sidebar, item: &str, about: &[EntityRef]) -> bool {
    sidebar.select(worker(), LIST, "cell", Some(&Selection { item, title: item, about, text: &format!("# {item}") }))
}

/// What the panel shows, once the host has applied it: a command's line or
/// the item's text.
fn shows(sidebar: &mut Sidebar, panel: &str) -> Option<String> {
    let plan = sidebar.plan_slot(worker(), panel, "").unwrap();
    match plan.update?.resolution.recipe {
        LocalRecipe::Command { line, .. } => Some(line.shell_line()),
        LocalRecipe::Text { markdown } => Some(markdown),
        other => panic!("{other:?}"),
    }
}

// Behaviour: the panel shows the first thing the selected item is about that
// opens, or the item's own text, in the one slot, whatever it showed before.
#[hegel::test]
fn the_panel_shows_the_best_of_what_is_selected(tc: TestCase) {
    let (mut sidebar, panel) = session();
    let slots = sidebar.slots(worker()).unwrap().len();
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(6)) {
        let about = tc.draw(gs::vecs(gs::sampled_from(&["a", "b", "gone", "lost"])).max_size(3));
        let item = tc.draw(gs::sampled_from(&["one", "two"]));
        let entities: Vec<_> = about.iter().map(|id| entity("vessel", id)).collect();
        select(&mut sidebar, item, &entities);
        let best = about.iter().find(|id| ["a", "b"].contains(*id));
        assert_eq!(shows(&mut sidebar, &panel), Some(best.map_or(format!("# {item}"), |id| format!("attach {id}"))));
        assert_eq!(sidebar.slots(worker()).unwrap().len(), slots);
    }
}

// Behaviour: a follower that prefers a conversation shows that of what an item
// is about, though it would open on another Facet; one that prefers nothing
// shows what it opens on.
#[test]
fn a_follower_shows_the_facet_it_prefers() {
    let (mut sidebar, panel) = session();
    let facts = [
        ("workspace.primary.state", text("ready")),
        ("workspace.primary.target", text("c#1")),
        ("action.primary.recipe", text("attach c")),
        ("layout.version", text("1")),
        ("layout.slots", list(&["terminal", "conversation"])),
        ("layout.slot.terminal.state", text("ready")),
        ("layout.slot.terminal.target", text("c#1")),
        ("layout.slot.terminal.kind", text("command")),
        ("layout.slot.terminal.command", text("attach c")),
        ("layout.slot.conversation.state", text("ready")),
        ("layout.slot.conversation.target", text("c#1")),
        ("layout.slot.conversation.kind", text("agent-session")),
        ("layout.slot.conversation.endpoint", text("/run/c.sock")),
        ("layout.slot.conversation.thread", text("t1")),
    ];
    sidebar.feed(200, [patch(entity("agent", "c"), &facts)]);
    select(&mut sidebar, "one", &[entity("agent", "c")]);
    assert_eq!(shows(&mut sidebar, &panel).as_deref(), Some("attach c"));
    let prefers = Content::Variable { name: "selection".into(), prefer: Some("conversation".into()) };
    sidebar.set_slot(worker(), &panel, ViewSpec { content: prefers, presentation: None, role: None }, RebindPolicy::Replace).unwrap();
    let plan = sidebar.plan_slot(worker(), &panel, "").unwrap();
    assert!(matches!(plan.update.unwrap().resolution.recipe, LocalRecipe::AgentSession { thread, .. } if thread == "t1"));
}

// Behaviour: with nothing selected the panel waits, and says so.
#[test]
fn nothing_selected_holds_the_panel() {
    let (mut sidebar, panel) = session();
    let held = |sidebar: &mut Sidebar| {
        assert_eq!(sidebar.plan_slot(worker(), &panel, "").unwrap().state, ContentState::Held);
        assert!(matches!(sidebar.followed(worker(), &panel), Some((FollowState::Nothing, LIST, None))));
    };
    held(&mut sidebar);
    select(&mut sidebar, "one", &[]);
    assert!(sidebar.select(worker(), LIST, "cell", None));
    held(&mut sidebar);
}

// Behaviour: a panel whose list is closed keeps the item it showed, and
// says that it follows nothing any more.
#[test]
fn a_closed_list_leaves_the_panel_its_item() {
    let (mut sidebar, panel) = session();
    select(&mut sidebar, "one", &[entity("vessel", "a")]);
    sidebar.remove_slot(worker(), LIST).unwrap();
    assert_eq!(shows(&mut sidebar, &panel).as_deref(), Some("attach a"));
    let (state, _, item) = sidebar.followed(worker(), &panel).unwrap();
    assert_eq!((state, item.unwrap().item.as_str()), (FollowState::Closed, "one"));
}

// Behaviour: a panel follows a View that sets something, and not itself.
#[test]
fn a_panel_follows_only_a_view_that_sets_something() {
    let (mut sidebar, panel) = session();
    assert!(sidebar.add_following_slot(worker(), "u:99", VIEW, 0).is_err(), "no such slot");
    assert_eq!(sidebar.add_following_slot(worker(), &panel, "jackstay", 0), Err("a jackstay sets nothing to follow".into()));
    sidebar.add_following_slot(worker(), &panel, VIEW, 0).unwrap();
    let own = ViewSpec { content: Content::Variable { name: "selection-2".into(), prefer: None }, presentation: None, role: None };
    assert!(sidebar.set_slot(worker(), &panel, own, RebindPolicy::Replace).is_err());
}

// Behaviour: two panels beside one View show one variable, each as it
// prefers.
#[test]
fn two_panels_follow_one_view() {
    let (mut sidebar, panel) = session();
    let second = sidebar.add_following_slot(worker(), LIST, VIEW, 0).unwrap();
    for (item, about, both) in [("one", vec![entity("vessel", "a")], "attach a"), ("two", vec![], "# two")] {
        select(&mut sidebar, item, &about);
        assert_eq!([&panel, &second].map(|key| shows(&mut sidebar, key).unwrap()), [both, both]);
    }
    let variables = &saved(&sidebar)["slots"]["variables"];
    assert_eq!(*variables, json!({"selection": {"type": "item", "set_by": {LIST: "cell"}}}));
}

// Behaviour: a panel follows one that follows, and what is chosen in the
// first says nothing of what is chosen in the second.
#[test]
fn views_follow_one_another_in_a_chain() {
    let (mut sidebar, second) = session();
    let third = sidebar.add_following_slot(worker(), &second, VIEW, 0).unwrap();
    select(&mut sidebar, "one", &[]);
    assert_eq!(sidebar.plan_slot(worker(), &third, "").unwrap().state, ContentState::Held);
    let part = Selection { item: "part", title: "Part", about: &[entity("vessel", "b")], text: "part" };
    assert!(sidebar.select(worker(), &second, "cell", Some(&part)));
    assert_eq!(shows(&mut sidebar, &third).as_deref(), Some("attach b"));
    select(&mut sidebar, "two", &[]);
    assert_eq!(shows(&mut sidebar, &second).as_deref(), Some("# two"));
    assert_eq!(shows(&mut sidebar, &third).as_deref(), Some("attach b"));
}

// Behaviour: of the Views that set one variable, it holds what was chosen
// last, and it follows until all of them have closed.
#[test]
fn a_variable_holds_what_was_chosen_last() {
    let mut record = saved(&session().0);
    record["slots"]["user"].as_array_mut().unwrap().push(json!({
        "key": "u:5", "rebind": "Replace",
        "spec": {"content": {"Local": {"File": {"path": "/other"}}}, "presentation": null, "role": null},
    }));
    record["slots"]["variables"]["selection"]["set_by"]["u:5"] = "row".into();
    let mut sidebar = reopened(&record);
    let item = |item| Selection { item, title: item, about: &[], text: item };
    let shown = |sidebar: &mut Sidebar| (shows(sidebar, "u:1").unwrap(), sidebar.followed(worker(), "u:1").unwrap().0);
    sidebar.select(worker(), LIST, "cell", Some(&item("one")));
    sidebar.select(worker(), "u:5", "row", Some(&item("two")));
    assert_eq!(shown(&mut sidebar), ("two".into(), FollowState::Showing));
    sidebar.select(worker(), LIST, "cell", Some(&item("three")));
    sidebar.remove_slot(worker(), LIST).unwrap();
    assert_eq!(shown(&mut sidebar), ("three".into(), FollowState::Showing));
    sidebar.remove_slot(worker(), "u:5").unwrap();
    assert_eq!(shown(&mut sidebar), ("three".into(), FollowState::Closed));
}

// Behaviour: what follows what is saved with the workspace. What is
// selected is the device's, so a restored panel waits until its list says.
#[test]
fn the_relation_is_saved_and_the_selection_is_not() {
    let (mut sidebar, panel) = session();
    select(&mut sidebar, "one", &[entity("vessel", "a")]);
    let name = RecordName::Workspace(worker()).to_string();
    let record = sidebar.export_record(&name).unwrap();
    let mut restored = Sidebar::new(CONFIG).unwrap();
    restored.import_record(&name, &record).unwrap();
    observe(&mut restored);
    assert_eq!(restored.plan_slot(worker(), &panel, "").unwrap().state, ContentState::Held);
    select(&mut restored, "one", &[]);
    assert_eq!(shows(&mut restored, &panel).as_deref(), Some("# one"));
}

fn saved(sidebar: &Sidebar) -> Value {
    serde_json::from_str(&sidebar.export_record(&RecordName::Workspace(worker()).to_string()).unwrap()).unwrap()
}

/// A sidebar with the workspace an earlier build saved as `record`.
fn reopened(record: &Value) -> Sidebar {
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    sidebar.import_record(&RecordName::Workspace(worker()).to_string(), &record.to_string()).unwrap();
    observe(&mut sidebar);
    sidebar
}

// Behaviour: an inbox saved when a Slot followed another by its key opens as
// it was: the same Slots and arrangement, the second showing what is chosen in
// the first. Saved again, only how it follows is written otherwise.
#[test]
fn an_inbox_saved_before_variables_opens_unchanged() {
    let before: Value = serde_json::from_str(include_str!("fixtures/inbox-following-a-slot.json")).unwrap();
    let mut sidebar = reopened(&before);
    sidebar.select(worker(), "u:3", "row", Some(&Selection { item: "one", title: "One", about: &[], text: "# one" }));
    assert_eq!(shows(&mut sidebar, "u:4").as_deref(), Some("# one"));
    let mut expected = before;
    expected["slots"]["user"][1]["spec"]["content"] = json!({"Variable": {"name": "selection", "prefer": "conversation"}});
    expected["slots"]["variables"] = json!({"selection": {"type": "item", "set_by": {"u:3": "row"}}});
    assert_eq!(saved(&sidebar), expected);
    assert_eq!(saved(&reopened(&expected)), expected, "and it reads what it writes");
}

// Behaviour: of a workspace saved before variables, those that followed one
// Slot show one variable, and another Slot's follower another.
#[test]
fn followers_saved_before_variables_keep_what_each_followed() {
    let mut record: Value = serde_json::from_str(include_str!("fixtures/inbox-following-a-slot.json")).unwrap();
    let slots = record["slots"]["user"].as_array_mut().unwrap();
    let (list, follower) = (slots[0].clone(), slots[1].clone());
    let keyed = |slot: &Value, key: &str| {
        let mut slot = slot.clone();
        slot["key"] = key.into();
        slot
    };
    let mut other = keyed(&follower, "u:7");
    other["spec"]["content"]["Selection"]["of"] = "u:6".into();
    slots.extend([keyed(&follower, "u:5"), keyed(&list, "u:6"), other]);
    let mut sidebar = reopened(&record);
    for (slot, item) in [("u:3", "one"), ("u:6", "two")] {
        sidebar.select(worker(), slot, "row", Some(&Selection { item, title: item, about: &[], text: item }));
    }
    let shown = ["u:4", "u:5", "u:7"].map(|key| shows(&mut sidebar, key).unwrap());
    assert_eq!(shown, ["one", "one", "two"]);
}

// Behaviour: a draft stays with its item, whatever is selected meanwhile.
#[hegel::test]
fn a_draft_stays_with_its_item(tc: TestCase) {
    let (mut sidebar, _) = session();
    let mut typed = BTreeMap::new();
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(8)) {
        let item = tc.draw(gs::sampled_from(&["one", "two", "three"]));
        let text = tc.draw(gs::sampled_from(&["", "carry on", "stop"]));
        select(&mut sidebar, item, &[]);
        sidebar.set_draft(item, text);
        typed.insert(item, text);
        for (item, text) in &typed {
            assert_eq!(sidebar.draft(item), *text);
        }
    }
}

// Behaviour: without room for both, the list shows until an item is
// entered, and again when it is left or nothing is selected any more.
#[test]
fn one_shows_where_both_do_not_fit() {
    let (mut sidebar, _) = session();
    let narrow = |sidebar: &Sidebar| sidebar.following_shows(worker(), LIST, 500.0, 700.0);
    assert!(!sidebar.enter_selection(worker(), LIST, true), "nothing to enter");
    select(&mut sidebar, "one", &[]);
    assert_eq!(narrow(&sidebar), Showing::Followed, "moving the selection does not leave the list");
    assert!(sidebar.enter_selection(worker(), LIST, true));
    assert_eq!(narrow(&sidebar), Showing::Follower);
    assert_eq!(sidebar.following_shows(worker(), LIST, 700.0, 700.0), Showing::Both);
    select(&mut sidebar, "two", &[]);
    assert_eq!(narrow(&sidebar), Showing::Follower);
    sidebar.select(worker(), LIST, "cell", None);
    assert_eq!(narrow(&sidebar), Showing::Followed);
}

// Behaviour: a follower with something of its own to show can be entered with
// nothing selected, and stays in front until it is left or has it no more.
#[test]
fn a_follower_that_stands_alone_is_entered_with_nothing_selected() {
    let (mut sidebar, _) = session();
    let narrow = |sidebar: &Sidebar| sidebar.following_shows(worker(), LIST, 500.0, 700.0);
    assert!(sidebar.stand_selection(worker(), LIST, true) && !sidebar.stand_selection(worker(), LIST, true));
    assert_eq!(narrow(&sidebar), Showing::Followed);
    assert!(sidebar.enter_selection(worker(), LIST, true));
    select(&mut sidebar, "one", &[]);
    sidebar.select(worker(), LIST, "cell", None);
    assert_eq!(narrow(&sidebar), Showing::Follower);
    sidebar.stand_selection(worker(), LIST, false);
    assert_eq!(narrow(&sidebar), Showing::Followed);
    assert!(!sidebar.enter_selection(worker(), LIST, true));
}
