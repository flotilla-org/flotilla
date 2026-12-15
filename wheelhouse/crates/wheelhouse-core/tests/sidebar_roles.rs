//! The core decides how each sidebar node is drawn: its role, depth and
//! indentation (docs/design/sidebar-rules.md, decision 9).
mod common;
use common::{entity, patch, refs, text, Feed};
use wheelhouse_core::presentation::{indent_half_steps, PlacementNode, Role};
use wheelhouse_core::sidebar::Action;
use wheelhouse_core::Sidebar;

// Projects hold convoys, convoys hold steps, and steps nest five deep (a
// loop can't rebind its own name, so each level is a kind of its own); a
// convoy's change requests and notes are inline.
fn config() -> String {
    let mut kdl = String::from(
        r#"version 1
region "tree" root-template="root" form="compact" placement="tree" default-host="sidebar" order=10
template "root" slot="compact" node-kind="entity" {
  field "label" source="literal" value="Projects"
}
placement "tree" {
  for "project" kind="project" { order "display.label"; apply-template "project"; }
}
template "project" {
  field "label" key="display.label"
  for "convoy" kind="convoy" { match "subject.parent" of="project"; apply-template "convoy"; }
}
template "convoy" {
  field "label" key="display.label"
  for "cr" kind="cr" layout="inline" { match "subject.parent" of="convoy"; apply-template "leaf"; }
  for "note" kind="note" layout="inline" { match "subject.parent" of="convoy"; apply-template "leaf"; }
  for "s2" kind="s2" { match "subject.parent" of="convoy"; apply-template "s2"; }
}
template "leaf" {
  field "label" key="display.label"
}
"#,
    );
    for depth in 2..7 {
        let next = depth + 1;
        kdl.push_str(&format!("template \"s{depth}\" {{\n  field \"label\" key=\"display.label\"\n"));
        if next < 7 {
            kdl.push_str(&format!(
                "  for \"s{next}\" kind=\"s{next}\" {{ match \"subject.parent\" of=\"s{depth}\"; apply-template \"s{next}\"; }}\n"
            ));
        }
        kdl.push_str("}\n");
    }
    kdl
}

fn child(parent: &PlacementNode, kind: &str) -> PlacementNode {
    parent
        .children
        .iter()
        .find(|node| node.entity.kind == kind)
        .unwrap_or_else(|| panic!("no {kind} under {:?}", parent.entity))
        .as_ref()
        .clone()
}

fn sidebar() -> Sidebar {
    let mut sidebar = Sidebar::new(&config()).unwrap();
    let mut facts = vec![
        patch(entity("project", "p"), &[("display.label", text("P"))]),
        patch(entity("convoy", "c"), &[("display.label", text("C")), ("subject.parent", refs(entity("project", "p")))]),
        patch(entity("cr", "r"), &[("display.label", text("R")), ("subject.parent", refs(entity("convoy", "c")))]),
        patch(entity("note", "n"), &[("display.label", text("N")), ("subject.parent", refs(entity("convoy", "c")))]),
    ];
    let mut parent = entity("convoy", "c");
    for depth in 2..7 {
        let step = entity(&format!("s{depth}"), "s");
        facts.push(patch(step.clone(), &[("display.label", text(&format!("S{depth}"))), ("subject.parent", refs(parent))]));
        parent = step;
    }
    sidebar.feed(100, facts);
    sidebar
}

#[test]
fn every_level_has_its_depth_and_deep_levels_compress() {
    let sidebar = sidebar();
    let snapshot = sidebar.snapshot();
    assert!(snapshot.surface.diagnostics.is_empty(), "{:?}", snapshot.surface.diagnostics);
    assert_eq!(snapshot.surface.sections[0].role, Role::Section);
    let project = snapshot.surface.sections[0].nodes[0].as_ref().clone();
    assert_eq!((project.role, project.depth, project.indent), (Role::Card, 0, 0));
    // A card's rows line up with its title: a convoy is a step in, drawn at none.
    let mut node = child(&project, "convoy");
    assert_eq!((node.role, node.depth, node.indent), (Role::Row, 1, 0));
    for depth in 2..7 {
        node = child(&node, &format!("s{depth}"));
        assert_eq!((node.role, node.depth, node.indent), (Role::Row, depth, indent_half_steps(depth - 1)), "{:?}", node.entity);
    }
    // No cap: past three steps each level is half a step further in. The
    // deepest is six steps in, five past its card's title: 3 whole + 2 half.
    assert_eq!(node.indent, indent_half_steps(5));
    assert_eq!(indent_half_steps(5), 2 * 3 + 2);
}

#[test]
fn inline_leaves_are_chips_in_a_card_or_as_subjects_or_while_collapsed() {
    let mut sidebar = sidebar();
    let snapshot = sidebar.snapshot();
    let convoy = child(&snapshot.surface.sections[0].nodes[0], "convoy");
    // A change request is a subject: a chip under an open row too.
    assert_eq!(child(&convoy, "cr").role, Role::Chip);
    // Anything else inline is a row of its own while its row is open...
    assert_eq!(child(&convoy, "note").role, Role::Row);
    sidebar.dispatch(Action::TogglePlacement { key: convoy.key.clone() }).unwrap();
    let collapsed = sidebar.snapshot();
    let convoy = child(&collapsed.surface.sections[0].nodes[0], "convoy");
    assert!(convoy.collapsed);
    // ...and a chip in it once it closes.
    assert_eq!(child(&convoy, "note").role, Role::Chip);
    // A node with children is never a chip.
    assert_eq!(child(&convoy, "s2").role, Role::Row);
    // It discloses its rows, collapsed or not (its caret stays); the
    // deepest step has none.
    assert!(convoy.discloses);
    assert!(!child(&child(&child(&child(&child(&convoy, "s2"), "s3"), "s4"), "s5"), "s6").discloses);
}

#[test]
fn a_collapse_streams_the_roles_it_changes() {
    use wheelhouse_core::stream::StreamView;
    let mut sidebar = sidebar();
    let subscription = sidebar.subscribe();
    let mut view = StreamView::default();
    view.apply(&sidebar.poll(subscription).unwrap().unwrap()).unwrap();
    let snapshot = sidebar.snapshot();
    let convoy = child(&snapshot.surface.sections[0].nodes[0], "convoy");
    sidebar.dispatch(Action::TogglePlacement { key: convoy.key.clone() }).unwrap();
    view.apply(&sidebar.poll(subscription).unwrap().unwrap()).unwrap();
    // The view the deltas built is the one a fresh subscriber would get.
    assert_eq!(view, StreamView::of(&sidebar.snapshot()));
    assert!(view.nodes.values().any(|node| node.entity.kind == "note" && node.role == Role::Chip));
}

// A role crosses the FFIs as its index (WHEELHOUSE_ROLE_*): every index
// reads back to the role that gives it, the first past them is no role, and
// each role's name is the one it serialises as.
#[test]
fn a_role_reads_back_from_its_index_and_names_itself_as_it_serialises() {
    let mut code = 0;
    while let Some(role) = Role::from_code(code) {
        assert_eq!(role.code(), code);
        assert_eq!(serde_json::to_value(role).unwrap(), role.name());
        code += 1;
    }
    assert_eq!(code, 6);
}
