//! The Placement Tree from a frontend's walk: every annotated box once,
//! under its nearest annotated ancestor; a workspace's leaf panels under the
//! splits its Semantic Tree has.
use hegel::generators as gs;
use hegel::TestCase;

use super::*;
use crate::automation::Split;

fn node(id: String, kind: Kind) -> Node {
    Node::new(id, kind)
}

fn bounded(id: &str, kind: Kind, x: i64, y: i64, width: i64, height: i64) -> Node {
    let mut node = node(id.to_owned(), kind);
    node.bounds = Some(Bounds { x, y, width, height });
    node.state.push(State::Visible);
    node
}

/// Every node, parents first, with its parent's ID.
fn edges(nodes: &[Node], parent: Option<&str>, out: &mut Vec<(String, Option<String>)>) {
    for node in nodes {
        out.push((node.id.clone(), parent.map(str::to_owned)));
        edges(&node.children, Some(&node.id), out);
    }
}

// Behaviour: nesting puts every node of the walk in the tree exactly once,
// under the node its parent index names, children in walk order. The walk
// is any forest given parents first: each parent drawn from the nodes
// before it, or none (several roots, deep chains and wide fans all drawn).
#[hegel::test(test_cases = 300)]
fn nesting_keeps_every_node_under_its_parent(tc: TestCase) {
    let count = tc.draw(gs::integers::<usize>().max_value(24));
    let parents: Vec<Option<usize>> = (0..count)
        .map(|index| match index > 0 && tc.draw(gs::integers::<u8>().max_value(4)) != 0 {
            true => Some(tc.draw(gs::integers::<usize>().max_value(index - 1))),
            false => None,
        })
        .collect();
    let placed = parents.iter().enumerate().map(|(i, &parent)| Placed { node: node(format!("n{i}"), Kind::Row), parent }).collect();
    let nested = nest(placed).expect("parents come first");
    let mut found = Vec::new();
    edges(&nested, None, &mut found);
    let mut expected: Vec<(String, Option<String>)> =
        parents.iter().enumerate().map(|(i, parent)| (format!("n{i}"), parent.map(|p| format!("n{p}")))).collect();
    // Preorder of the nested tree is the walk's order: the walk is preorder.
    found.sort();
    expected.sort();
    assert_eq!(found, expected);
    // Siblings keep the walk's order.
    let check = |nodes: &[Node]| {
        let indices: Vec<usize> = nodes.iter().map(|n| n.id[1..].parse().unwrap()).collect();
        assert!(indices.windows(2).all(|w| w[0] < w[1]));
    };
    check(&nested);
    for root in &nested {
        for n in root.preorder() {
            check(&n.children);
        }
    }
}

// Behaviour: a node drawn in pieces, each annotated with its ID, is one
// node: where its first piece was, bounded by every piece, holding what
// each piece holds. The walk is a root with several sections, each in up
// to three pieces at drawn bounds, every piece holding drawn rows, the
// pieces interleaved with each other's.
#[hegel::test(test_cases = 300)]
fn pieces_of_a_node_are_joined(tc: TestCase) {
    let sections = tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
    let mut placed = vec![Placed { node: node("w".into(), Kind::Window), parent: None }];
    let mut expected: Vec<(Bounds, Vec<String>)> = vec![(Bounds { x: i64::MAX, y: i64::MAX, width: 0, height: 0 }, Vec::new()); sections];
    let mut order = Vec::new();
    let pieces = tc.draw(gs::integers::<usize>().min_value(sections).max_value(sections * 3));
    for piece in 0..pieces {
        // Every section has a piece; the rest go to any of them.
        let section = if piece < sections { piece } else { tc.draw(gs::integers::<usize>().max_value(sections - 1)) };
        let (x, y) =
            (tc.draw(gs::integers::<i64>().min_value(-500).max_value(500)), tc.draw(gs::integers::<i64>().min_value(-500).max_value(500)));
        let (width, height) =
            (tc.draw(gs::integers::<i64>().min_value(0).max_value(200)), tc.draw(gs::integers::<i64>().min_value(0).max_value(200)));
        let index = placed.len();
        placed.push(Placed { node: bounded(&format!("s{section}"), Kind::Section, x, y, width, height), parent: Some(0) });
        let mut b = Bounds { x, y, width, height };
        let (old, rows) = &mut expected[section];
        if old.x != i64::MAX {
            b = old.union(b);
        }
        *old = b;
        for row in 0..tc.draw(gs::integers::<usize>().max_value(2)) {
            let id = format!("s{section}/r{piece}.{row}");
            rows.push(id.clone());
            placed.push(Placed { node: node(id, Kind::Row), parent: Some(index) });
        }
        if !order.contains(&section) {
            order.push(section);
        }
    }
    let [window] = &nest(placed).expect("parents come first")[..] else { panic!("one root") };
    let found: Vec<(String, Bounds, Vec<String>)> =
        window.children.iter().map(|s| (s.id.clone(), s.bounds.unwrap(), s.children.iter().map(|r| r.id.clone()).collect())).collect();
    let wanted: Vec<(String, Bounds, Vec<String>)> =
        order.iter().map(|&s| (format!("s{s}"), expected[s].0, expected[s].1.clone())).collect();
    assert_eq!(found, wanted);
}

// Behaviour: a walk whose parent doesn't come before its child (itself, or
// later) isn't a tree, and is refused.
#[hegel::test]
fn nesting_refuses_a_parent_after_its_child(tc: TestCase) {
    let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(8));
    let bad = tc.draw(gs::integers::<usize>().max_value(count - 1));
    let parent = tc.draw(gs::integers::<usize>().min_value(bad).max_value(count + 2));
    let placed = (0..count)
        .map(|i| Placed { node: node(format!("n{i}"), Kind::Row), parent: (i == bad).then_some(parent).or((i > 0).then_some(0)) })
        .collect();
    assert_eq!(nest(placed), Err(Malformed));
}

/// A semantic panel tree, drawn: splits up to three deep, with leaves.
fn draw_semantic(tc: &TestCase, next: &mut u32, depth: u32, leaves: &mut Vec<String>) -> Node {
    *next += 1;
    let mut panel = node(format!("workspace/w/panel/{next}"), Kind::Panel);
    if depth > 0 && tc.draw(gs::booleans()) {
        let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
        panel.props.split = Some(if tc.draw(gs::booleans()) { Split::Row } else { Split::Column });
        panel.props.weights = vec![1.0; count];
        panel.children = (0..count).map(|_| draw_semantic(tc, next, depth - 1, leaves)).collect();
    } else {
        leaves.push(panel.id.clone());
        panel.children.push(node(format!("{}/view", panel.id), Kind::View));
    }
    panel
}

// Behaviour: nesting a workspace's panels keeps every placed panel exactly
// once, under the splits that hold it in the Semantic Tree; a split is
// there only when it holds a placed panel, carries the split's layout, and
// is bounded by exactly what it holds. Some leaves are drawn as placed (a
// collapsed panel isn't), in shuffled order, beside a node that isn't a
// panel.
#[hegel::test(test_cases = 300)]
fn panels_nest_under_their_splits(tc: TestCase) {
    let (mut next, mut leaves) = (0, Vec::new());
    let mut semantic = node("workspace/w".into(), Kind::Workspace);
    semantic.children.push(draw_semantic(&tc, &mut next, 3, &mut leaves));
    let mut placed_ids: Vec<String> = leaves.iter().filter(|_| tc.draw(gs::booleans())).cloned().collect();
    for i in (1..placed_ids.len()).rev() {
        placed_ids.swap(i, tc.draw(gs::integers::<usize>().max_value(i)));
    }
    let mut workspace = node("workspace/w".into(), Kind::Workspace);
    workspace.children.push(node("window/x/card/c".into(), Kind::Card));
    for (i, id) in placed_ids.iter().enumerate() {
        let i = i as i64;
        workspace.children.push(bounded(id, Kind::Panel, 10 * i, 5 * i, 7, 3 + i));
    }
    nest_panels(&mut workspace, &semantic);

    let mut found: Vec<String> = workspace.preorder().iter().filter(|n| leaves.contains(&n.id)).map(|n| n.id.clone()).collect();
    found.sort();
    placed_ids.sort();
    assert_eq!(found, placed_ids);
    assert_eq!(workspace.preorder().iter().filter(|n| n.kind == Kind::Card).count(), 1);
    for n in workspace.preorder() {
        if n.kind != Kind::Panel || leaves.contains(&n.id) {
            continue;
        }
        let source = semantic.preorder().into_iter().find(|s| s.id == n.id).expect("a split the Semantic Tree has");
        assert_eq!((n.props.split, &n.props.weights), (source.props.split, &source.props.weights));
        assert!(!n.children.is_empty());
        let held = n.children.iter().filter_map(|c| c.bounds).reduce(Bounds::union);
        assert_eq!(n.bounds, held);
        for child in &n.children {
            assert!(source.children.iter().any(|s| s.id == child.id), "a split holds its own children");
        }
    }
}

// Behaviour: a panel's tab strip goes under its panel, and the panel's
// bounds take it in; a strip whose panel isn't placed stays where it was.
#[test]
fn a_tab_strip_goes_under_its_panel() {
    let mut semantic = node("workspace/w".into(), Kind::Workspace);
    semantic.children.push(node("workspace/w/panel/1".into(), Kind::Panel));
    let mut workspace = node("workspace/w".into(), Kind::Workspace);
    workspace.children.push(bounded("workspace/w/panel/1", Kind::Panel, 0, 30, 100, 70));
    workspace.children.push(bounded(&tab_strip_id("workspace/w/panel/1"), Kind::TabStrip, 0, 0, 100, 30));
    workspace.children.push(bounded(&tab_strip_id("workspace/w/panel/9"), Kind::TabStrip, 0, 0, 10, 10));
    nest_panels(&mut workspace, &semantic);
    let panel = &workspace.children[0];
    assert_eq!(panel.bounds, Some(Bounds { x: 0, y: 0, width: 100, height: 100 }));
    assert_eq!(panel.children[0].id, "workspace/w/panel/1/tabs");
    assert_eq!(workspace.children[1].id, "workspace/w/panel/9/tabs");
}

// Behaviour: bounds are whole logical pixels, each edge rounded, so a
// rectangle's far edge doesn't drift with its near one's rounding.
#[hegel::test]
fn bounds_round_each_edge(tc: TestCase) {
    let edge = || tc.draw(gs::floats::<f32>().min_value(-2000.0).max_value(2000.0));
    let (x0, y0) = (edge(), edge());
    let (x1, y1) = (
        x0 + tc.draw(gs::floats::<f32>().min_value(0.0).max_value(500.0)),
        y0 + tc.draw(gs::floats::<f32>().min_value(0.0).max_value(500.0)),
    );
    let b = Bounds::from_edges(x0, y0, x1, y1);
    assert_eq!((b.x, b.y), (x0.round() as i64, y0.round() as i64));
    assert_eq!((b.x + b.width, b.y + b.height), (x1.round() as i64, y1.round() as i64));
}
