//! The model's trees, read back through `accesskit_consumer` as a platform
//! adapter would apply them.
use std::collections::HashSet;

use accesskit::{Action, Node, NodeId, Point, Role, TreeId, TreeUpdate};
use accesskit_consumer::{FilterResult, NodeRef, Tree, TreeChangeHandler};
use hegel::generators as gs;
use hegel::TestCase;

use super::*;
use crate::fixture::{draw_window, example, Tab, Walk, Window};
use crate::records::{Parts, OWNER_WORKSPACE};
use wheelhouse_core::WorkspaceId;

struct Ignore;

impl TreeChangeHandler for Ignore {
    fn node_added(&mut self, _: &NodeRef) {}
    fn node_updated(&mut self, _: &NodeRef, _: &NodeRef) {}
    fn focus_moved(&mut self, _: Option<&NodeRef>, _: Option<&NodeRef>) {}
    fn node_removed(&mut self, _: &NodeRef) {}
}

/// Every node reachable from the root: its ID, its node, and its parent's ID.
fn dump(tree: &Tree) -> Vec<(NodeId, Node, Option<NodeId>)> {
    fn walk(node: NodeRef<'_>, out: &mut Vec<(NodeId, Node, Option<NodeId>)>) {
        out.push((node.locate().0, node.data().clone(), node.parent().map(|p| p.locate().0)));
        for child in node.children() {
            walk(child, out);
        }
    }
    let mut out = Vec::new();
    walk(tree.state().root(), &mut out);
    out
}

fn by_author<'a>(tree: &'a Tree, id: &str) -> NodeRef<'a> {
    let state = tree.state();
    let found = dump(tree).into_iter().find(|(_, n, _)| n.author_id() == Some(id)).unwrap_or_else(|| panic!("no node {id}"));
    state.node_by_tree_local_id(found.0, TreeId::ROOT).unwrap()
}

fn full(window: &Window) -> (Model, TreeUpdate) {
    let walk = Walk::of(window);
    let mut model = Model::new(&window.id_string());
    assert!(model.take(&walk.records));
    let update = model.update();
    (model, update)
}

// The role table (docs/accessibility.md, "Nodes"), the tab strip read first
// in its panel.
#[test]
fn every_kind_maps_to_its_role_under_its_parent() {
    let window = example();
    let w = window.id_string();
    let ws = format!("workspace/{}", WorkspaceId::from_bytes([9; 16]));
    let (_, update) = full(&window);
    let tree = Tree::new(update, true);
    let node = |id: &str| by_author(&tree, id);
    let parent = |id: &str| node(id).parent().and_then(|p| p.data().author_id().map(str::to_owned));
    let root = tree.state().root();
    assert_eq!((root.role(), root.label().as_deref(), root.data().author_id()), (Role::Window, Some("Wheelhouse"), Some(w.as_str())));
    let panel = format!("{ws}/panel/1");
    let cases = [
        (ws.clone(), Role::Group, Some(w.clone())),
        (panel.clone(), Role::Group, Some(ws.clone())),
        (format!("{panel}/tabs"), Role::TabList, Some(panel.clone())),
        (format!("{ws}/view/u:1/tab"), Role::Tab, Some(format!("{panel}/tabs"))),
        (format!("{ws}/view/u:2"), Role::TabPanel, Some(panel.clone())),
        (format!("{w}/section/.section:workspaces"), Role::Tree, Some(w.clone())),
        (format!("{w}/section/.section:workspaces/row/1:a"), Role::TreeItem, Some(format!("{w}/section/.section:workspaces"))),
        (format!("{w}/card/card-1"), Role::Group, Some(w.clone())),
        (format!("{w}/overlay/query"), Role::Dialog, Some(w.clone())),
        (format!("{w}/overlay/query/items"), Role::ListBox, Some(format!("{w}/overlay/query"))),
        (format!("{w}/overlay/query/item/command/close_tab"), Role::ListBoxOption, Some(format!("{w}/overlay/query/items"))),
        (format!("{w}/overview"), Role::ListBox, Some(w.clone())),
        (format!("{w}/overview/tile/{}", WorkspaceId::from_bytes([10; 16])), Role::ListBoxOption, Some(format!("{w}/overview"))),
    ];
    for (id, role, up) in &cases {
        assert_eq!((node(id).role(), parent(id)), (*role, up.clone()), "{id}");
    }
    let first = node(&panel).children().next().unwrap();
    assert_eq!(first.role(), Role::TabList);
    let section = node(&format!("{w}/section/.section:workspaces"));
    assert_eq!(section.children().count(), 2);
    let bounds = section.data().bounds().unwrap();
    assert_eq!((bounds.y0, bounds.y1), (60.0, 1000.0));
    // A tab controls its View; the View is labelled by the selected tab.
    let tab = node(&format!("{ws}/view/u:2/tab"));
    assert!(tab.is_selected() == Some(true) && node(&format!("{ws}/view/u:1/tab")).is_selected() == Some(false));
    assert_eq!(tab.data().controls(), [node(&format!("{ws}/view/u:2")).locate().0]);
    assert_eq!(node(&format!("{ws}/view/u:2")).labelled_by().next().map(|n| n.locate().0), Some(tab.locate().0));
    // A panel the walk leaves unnamed takes its selected tab's name.
    assert_eq!(node(&panel).label(), tab.label());
    // Rows: level from depth, and a disclosure's state.
    let group = node(&format!("{w}/section/.section:workspaces/row/1:a"));
    let work = node(&format!("{w}/section/.section:workspaces/row/1:b"));
    assert_eq!((group.level(), group.data().is_expanded(), work.level(), work.data().is_expanded()), (Some(1), Some(true), Some(2), None));
    assert_eq!(work.is_selected(), Some(true));
    // Items in order, the repeat kept apart; the highlighted one focused.
    let items: Vec<_> = node(&format!("{w}/overlay/query/items")).children().map(|n| n.data().author_id().unwrap().to_owned()).collect();
    let item = |k: &str| format!("{w}/overlay/query/item/command/{k}");
    assert_eq!(items, [item("split_panel"), item("close_tab"), format!("{}#2", item("split_panel"))]);
    assert_eq!(node(&item("close_tab")).label().as_deref(), Some("Close Tab"));
    assert_eq!(tree.state().focus().map(|f| f.data().author_id().unwrap().to_owned()), Some(item("close_tab")));
}

#[test]
fn keyboard_tile_precedes_selection_and_yields_to_palette() {
    let mut window = example();
    for palette in [true, false] {
        if !palette {
            window.palette = None;
        }
        let mut walk = Walk::of(&window);
        let tile = walk.records.iter_mut().find(|r| r.kind == TILE && r.state & SELECTED == 0).unwrap();
        tile.state |= FOCUSED;
        let mut model = Model::new(&window.id_string());
        assert!(model.take(&walk.records));
        let tree = Tree::new(model.update(), true);
        let expected = if palette {
            format!("{}/overlay/query/item/command/close_tab", window.id_string())
        } else {
            format!("{}/overview/tile/{}", window.id_string(), WorkspaceId::from_bytes([10; 16]))
        };
        assert_eq!(tree.state().focus().unwrap().data().author_id(), Some(expected.as_str()));
    }
}

// Focus follows the Placement Tree: the palette's highlighted item, else
// the palette; without the palette, the current workspace's tile while the
// overview shows; then the focused View; without a focused View, the
// active panel... and the window when nothing holds it.
#[test]
fn focus_follows_the_focused_and_active_state() {
    let mut window = example();
    let w = window.id_string();
    let ws = format!("workspace/{}", WorkspaceId::from_bytes([9; 16]));
    let focus = |window: &Window| {
        let (_, update) = full(window);
        let tree = Tree::new(update, true);
        tree.state().focus().map(|f| f.data().author_id().unwrap().to_owned())
    };
    assert_eq!(focus(&window), Some(format!("{w}/overlay/query/item/command/close_tab")));
    window.palette.as_mut().unwrap().highlighted = None;
    assert_eq!(focus(&window), Some(format!("{w}/overlay/query")));
    window.palette = None;
    assert_eq!(focus(&window), Some(format!("{w}/overview/tile/{ws_id}", ws_id = WorkspaceId::from_bytes([9; 16]))));
    window.tiles.clear();
    assert_eq!(focus(&window), Some(format!("{ws}/view/u:2")));
    window.panels[0].tabs.clear();
    assert_eq!(focus(&window), Some(format!("{ws}/panel/1")));
    window.focused = None;
    assert_eq!(focus(&window), Some(window.id_string()));
}

/// An update applied to `tree`, as an adapter applies it.
fn apply(tree: &mut Option<Tree>, update: TreeUpdate) {
    match tree {
        Some(tree) => tree.update_and_process_changes(update, &mut Ignore),
        None => *tree = Some(Tree::new(update, true)),
    }
}

// Differential: across any sequence of frames, the tree an adapter holds
// from the updates sent is the tree the last frame alone makes. And each
// update sends only nodes that differ from what the adapter held, so an
// unchanged frame sends none: take() says nothing moved.
#[hegel::test(test_cases = 200)]
fn updates_keep_the_adapters_tree_the_last_frames(tc: TestCase) {
    let frames = tc.draw(gs::integers::<usize>().min_value(1).max_value(5));
    let mut model = Model::new(&draw_window(&tc, 1).id_string());
    let mut held: Option<Tree> = None;
    for _ in 0..frames {
        let window = draw_window(&tc, 1);
        let repeat = tc.draw(gs::booleans());
        for pass in 0..1 + usize::from(repeat) {
            let walk = Walk::of(&window);
            let before = held.as_ref().map(dump);
            let moved = model.take(&walk.records);
            if pass == 1 {
                assert!(!moved, "an unchanged frame sends nothing");
                continue;
            }
            if moved {
                let update = model.update();
                if let Some(before) = &before {
                    for (id, node) in &update.nodes {
                        assert!(!before.iter().any(|(b, n, _)| b == id && n == node), "an unchanged node was sent again: {node:?}");
                    }
                }
                apply(&mut held, update);
            }
            let (_, fresh) = full(&window);
            let fresh = Tree::new(fresh, true);
            let held = held.as_ref().unwrap();
            assert_eq!(dump(held), dump(&fresh));
            assert_eq!(held.state().focus_id_in_tree(), fresh.state().focus_id_in_tree());
        }
    }
}

// A node's ID is its Automation ID's, the same across frames and in a new
// model (a restart): every node's ID is the hash of its author ID, and no
// two nodes share one.
#[hegel::test(test_cases = 100)]
fn node_ids_are_their_automation_ids_hashed(tc: TestCase) {
    let window = draw_window(&tc, tc.draw(gs::integers::<u8>()));
    let (_, update) = full(&window);
    let tree = Tree::new(update, true);
    let nodes = dump(&tree);
    let mut seen = HashSet::new();
    for (id, node, _) in &nodes {
        let author = node.author_id().unwrap();
        assert_eq!(id.0, node_id(author.as_bytes()), "{author}");
        assert!(seen.insert(author.to_owned()), "{author} twice");
    }
}

// A renamed tab sends only that tab; selecting another tab sends only the
// two tabs whose selection flipped (and, as its View is another, the
// panel and the View); focus moving sends no node.
#[test]
fn a_changed_name_or_selected_tab_sends_only_that() {
    let mut window = example();
    window.palette = None;
    window.tiles.clear();
    window.panels[0].tabs.push(Tab { key: "u:3".into(), label: "logs".into() });
    let (mut model, _) = full(&window);
    let sent = |model: &mut Model, window: &Window| {
        let walk = Walk::of(window);
        assert!(model.take(&walk.records));
        let mut ids: Vec<String> = model.update().nodes.iter().map(|(_, n)| n.author_id().unwrap().to_owned()).collect();
        ids.sort();
        ids
    };
    let ws = format!("workspace/{}", WorkspaceId::from_bytes([9; 16]));
    window.panels[0].tabs[2].label = "log".into();
    assert_eq!(sent(&mut model, &window), [format!("{ws}/view/u:3/tab")]);
    // The selected View is the only one placed: selecting u:1 swaps it in.
    window.panels[0].selected = 0;
    let mut expected = vec![format!("{ws}/panel/1"), format!("{ws}/view/u:1"), format!("{ws}/view/u:1/tab"), format!("{ws}/view/u:2/tab")];
    expected.sort();
    assert_eq!(sent(&mut model, &window), expected);
    // Focus leaving the panel changes no node, only the update's focus.
    window.focused = None;
    let walk = Walk::of(&window);
    assert!(model.take(&walk.records));
    let update = model.update();
    assert_eq!((update.nodes.len(), update.focus), (0, NodeId(node_id(window.id_string().as_bytes()))));
}

// The palette's highlight is focus, not a node's state: moving it sends
// only the update's new focus.
#[test]
fn moving_the_highlight_sends_no_node() {
    let mut window = example();
    let (mut model, _) = full(&window);
    window.palette.as_mut().unwrap().highlighted = Some(0);
    assert!(model.take(&Walk::of(&window).records));
    let update = model.update();
    let item = format!("{}/overlay/query/item/command/split_panel", window.id_string());
    assert_eq!((update.nodes.len(), update.focus), (0, NodeId(node_id(item.as_bytes()))));
}

// Actions route by Automation ID: a tab's Click or Focus selects its View
// in its panel; a panel's focuses it, as a View's focuses its panel; a
// row's Click activates it, an item's runs it by key in its overlay, a
// tile's opens its workspace. Focus on a row, item or tile, any other
// action, and any node that has gone, route nowhere.
#[test]
fn actions_route_by_automation_id() {
    let window = example();
    let (model, _) = full(&window);
    let id = |s: &str| NodeId(node_id(s.as_bytes()));
    let w = window.id_string();
    let ws = format!("workspace/{}", WorkspaceId::from_bytes([9; 16]));
    let panel = Parts { owner: OWNER_WORKSPACE, id: [9; 16], number: 1, ..Parts::default() };
    let view = |key| Parts { owner: OWNER_WORKSPACE, id: [9; 16], key, ..Parts::default() };
    let tab = format!("{ws}/view/u:1/tab");
    for action in [Action::Click, Action::Focus] {
        assert_eq!(model.route(id(&tab), action), Some(Route::SelectTab { view: view("u:1"), panel }));
        assert_eq!(model.route(id(&format!("{ws}/panel/1")), action), Some(Route::FocusPanel { panel }));
    }
    let shown = id(&format!("{ws}/view/u:2"));
    assert_eq!(model.route(shown, Action::Focus), Some(Route::FocusPanel { panel }));
    assert_eq!(model.route(shown, Action::Click), None);
    let row = format!("{w}/section/.section:workspaces/row/1:b");
    let row_parts = Parts { id: [1; 16], key: ".section:workspaces", row: "1:b", ..Parts::default() };
    assert_eq!(model.route(id(&row), Action::Click), Some(Route::ActivateRow { row: row_parts }));
    let overlay = Parts { id: [1; 16], key: "query", ..Parts::default() };
    let repeat = format!("{w}/overlay/query/item/command/split_panel#2");
    assert_eq!(model.route(id(&repeat), Action::Click), Some(Route::RunItem { overlay, item: "command/split_panel" }));
    let tile = format!("{w}/overview/tile/{}", WorkspaceId::from_bytes([10; 16]));
    let tile_parts = Parts { id: [1; 16], other: [10; 16], ..Parts::default() };
    assert_eq!(model.route(id(&tile), Action::Click), Some(Route::OpenWorkspace { tile: tile_parts }));
    for node in [&row, &repeat, &tile] {
        assert_eq!(model.route(id(node), Action::Focus), None, "{node}");
    }
    assert_eq!(model.route(id(&tab), Action::ScrollDown), None);
    assert_eq!(model.route(id(&format!("{ws}/view/u:9/tab")), Action::Click), None);
    assert_eq!(model.route(id(&format!("{w}/section/.section:workspaces")), Action::Click), None);
}

// Every node a route takes Click on can be reached by a tool, as
// accesskit_windows 0.35.3 exposes it: Invoke for an invocable node, or
// SelectionItem (whose Select is a Click) for a selectable one in a role
// that has it. A selected Button has neither, as tiles once were. A node
// that is focused, or is the current workspace's tile, is invocable: UI
// Automation sends no Click for a Select on a node already selected.
#[hegel::test(test_cases = 50)]
fn every_clickable_node_is_invocable_or_selectable(tc: TestCase) {
    const SELECTION_ITEM: [Role; 5] = [Role::ListBoxOption, Role::ListItem, Role::MenuListOption, Role::Tab, Role::TreeItem];
    let window = draw_window(&tc, 1);
    let (model, update) = full(&window);
    let tree = Tree::new(update, true);
    let all = |_: &NodeRef| FilterResult::Include;
    let focus = tree.state().focus().map(|f| f.locate().0);
    let current = format!("{}/overview/tile/{}", window.id_string(), WorkspaceId::from_bytes([window.workspace; 16]));
    for (id, node, _) in dump(&tree) {
        if model.route(id, Action::Click).is_none() {
            continue;
        }
        assert!(node.supports_action(Action::Click), "{:?}", node.author_id());
        let n = tree.state().node_by_tree_local_id(id, TreeId::ROOT).unwrap();
        if focus == Some(n.locate().0) || node.author_id() == Some(current.as_str()) {
            assert!(n.is_invocable(&all), "{:?}, focused or current, can't be invoked", node.author_id());
        }
        let reachable = n.is_invocable(&all) || (n.is_selectable() && SELECTION_ITEM.contains(&n.role()));
        assert!(reachable, "{:?} as {:?} can't be reached", node.author_id(), n.role());
    }
}

// Every node has a name a screen reader can say: its own, or for a View
// its tab's. One the walk gives no text has its kind's. A Detached Card
// is left out: the walk gives it no text and it has no name yet.
#[hegel::test(test_cases = 50)]
fn every_node_has_a_name(tc: TestCase) {
    let window = draw_window(&tc, 1);
    let (_, update) = full(&window);
    let tree = Tree::new(update, true);
    for (id, node, _) in dump(&tree) {
        if node.author_id().is_some_and(|a| a.contains("/card/")) {
            continue;
        }
        let n = tree.state().node_by_tree_local_id(id, TreeId::ROOT).unwrap();
        let named = n.label().is_some_and(|l| !l.is_empty()) || n.labelled_by().next().is_some();
        assert!(named, "{:?} as {:?} has no name", node.author_id(), n.role());
    }
}

// Every node's bounds hold its children's, as the Placement Tree nests
// them: a panel holds the tab strip drawn above its body, and a workspace
// is where its panels are, not the whole window its box spans. Every node
// has an area, so a tool that goes by position (VoiceOver's cursor) has
// somewhere to go: a palette item has its list's.
#[hegel::test(test_cases = 50)]
fn every_node_holds_its_childrens_bounds(tc: TestCase) {
    let window = draw_window(&tc, 1);
    let (_, update) = full(&window);
    let tree = Tree::new(update, true);
    for (id, node, _) in dump(&tree) {
        let outer = node.bounds().unwrap_or_else(|| panic!("{:?} has no bounds", node.author_id()));
        assert!(outer.x1 > outer.x0 && outer.y1 > outer.y0, "{:?} {outer:?} has no area", node.author_id());
        let n = tree.state().node_by_tree_local_id(id, TreeId::ROOT).unwrap();
        for child in n.children() {
            let inner = child.data().bounds().unwrap();
            let holds = outer.x0 <= inner.x0 && outer.y0 <= inner.y0 && outer.x1 >= inner.x1 && outer.y1 >= inner.y1;
            assert!(holds, "{:?} {outer:?} doesn't hold {:?} {inner:?}", node.author_id(), child.data().author_id());
        }
    }
}

// A tool's hit test finds what is drawn there: a row at its centre, not
// the workspace drawn after the sidebar; a tab at its centre, not its panel.
#[test]
fn a_hit_test_finds_the_row_or_tab_under_it() {
    let window = example();
    let w = window.id_string();
    let ws = format!("workspace/{}", WorkspaceId::from_bytes([9; 16]));
    let (_, update) = full(&window);
    let tree = Tree::new(update, true);
    let all = |_: &NodeRef| FilterResult::Include;
    let rows = window.rows.iter().map(|r| format!("{w}/section/.section:workspaces/row/{}", r.key));
    let tabs = window.panels.iter().flat_map(|p| p.tabs.iter().map(|t| format!("{ws}/view/{}/tab", t.key)));
    let ids: Vec<String> = rows.chain(tabs).collect();
    assert!(ids.len() >= 4);
    for id in ids {
        let b = by_author(&tree, &id).data().bounds().unwrap();
        let centre = Point { x: (b.x0 + b.x1) / 2.0, y: (b.y0 + b.y1) / 2.0 };
        let hit = tree.state().root().node_at_point(centre, &all).and_then(|n| n.data().author_id().map(str::to_owned));
        assert_eq!(hit.as_deref(), Some(id.as_str()), "at {centre:?}");
    }
}

#[test]
fn a_visible_mark_takes_focus_and_loses_its_route_when_removed() {
    use crate::records::Text;
    let mut window = example();
    window.palette = None;
    let mut walk = Walk::of(&window);
    let row = walk.records.iter_mut().find(|r| r.kind == TILE).unwrap();
    row.kind = MARK;
    row.state |= FOCUSED;
    row.id.view.key = Text::borrow("4.9.0");
    let expected = format!("{}/overview/mark/4.9.0", window.id_string());
    let id = NodeId(node_id(expected.as_bytes()));
    let mut model = Model::new(&window.id_string());
    assert!(model.take(&walk.records));
    let tree = Tree::new(model.update(), true);
    let focus = tree.state().focus().unwrap();
    assert_eq!(focus.data().author_id(), Some(expected.as_str()));
    assert_eq!(focus.role(), Role::ListBoxOption);
    assert!(matches!(model.route(id, Action::Click),Some(Route::ActivateMark {mark}) if mark.key=="4.9.0"));
    walk.records.retain(|r| r.kind != MARK);
    assert!(model.take(&walk.records));
    assert_eq!(model.route(id, Action::Click), None);
}

#[test]
fn the_tool_strips_entries_are_a_named_list_that_takes_focus_and_clicks() {
    use crate::records::Text;
    let mut window = example();
    window.palette = None;
    let mut walk = Walk::of(&window);
    let keys = ["slot/t:shell", "document/p/strip/tasks"];
    for (entry, key) in walk.records.iter_mut().filter(|r| r.kind == TILE).zip(keys) {
        entry.kind = STRIP_ENTRY;
        entry.state = 0;
        entry.id.view.key = Text::borrow(key);
    }
    walk.records.iter_mut().rfind(|r| r.kind == STRIP_ENTRY).unwrap().state = FOCUSED;
    let mut model = Model::new(&window.id_string());
    assert!(model.take(&walk.records));
    let tree = Tree::new(model.update(), true);
    let list = by_author(&tree, &format!("{}/strip", window.id_string()));
    assert_eq!((list.role(), list.label().as_deref(), list.children().count()), (Role::ListBox, Some("Tool strip"), 2));
    let focus = tree.state().focus().unwrap();
    let expected = format!("{}/strip/{}", window.id_string(), keys[1]);
    assert_eq!((focus.role(), focus.data().author_id()), (Role::ListBoxOption, Some(expected.as_str())));
    let route = model.route(NodeId(node_id(expected.as_bytes())), Action::Click);
    assert!(matches!(route, Some(Route::ChooseStripEntry { entry }) if entry.key == keys[1]));
}

#[test]
fn a_views_button_is_named_takes_the_keyboards_focus_and_clicks() {
    use crate::records::Text;
    let mut window = example();
    window.palette = None;
    let mut walk = Walk::of(&window);
    let (at, view) = walk.records.iter().enumerate().find(|(_, r)| r.kind == VIEW).map(|(i, r)| (i, r.id)).unwrap();
    let mut id = view;
    id.row = Text::borrow("copy-message/2a");
    let (name, bounds) = (Text::borrow("Copy message"), &walk.records[at]);
    let button = Record {
        kind: BUTTON,
        id,
        name,
        parent: at,
        x0: bounds.x0,
        y0: bounds.y0,
        x1: bounds.x0 + 20.,
        y1: bounds.y0 + 20.,
        state: FOCUSED,
        props: std::ptr::null(),
    };
    walk.records.push(button);
    let mut model = Model::new(&window.id_string());
    assert!(model.take(&walk.records));
    let tree = Tree::new(model.update(), true);
    let focus = tree.state().focus().unwrap();
    let mut expected = String::new();
    unsafe { Parts::read(&view) }.unwrap().write_id(VIEW, &mut expected).unwrap();
    assert_eq!(focus.parent().unwrap().data().author_id(), Some(expected.as_str()));
    expected.push_str("/button/copy-message/2a");
    assert_eq!(
        (focus.role(), focus.label().as_deref(), focus.data().author_id()),
        (Role::Button, Some("Copy message"), Some(expected.as_str()))
    );
    let route = model.route(NodeId(node_id(expected.as_bytes())), Action::Click);
    assert!(matches!(route, Some(Route::PressButton { button }) if button.row == "copy-message/2a"));
}
