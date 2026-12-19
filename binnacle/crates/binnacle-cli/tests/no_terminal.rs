//! `binnacle-cli` exists so a CLI host needs no terminal library: neither
//! ratatui nor crossterm may be anywhere in its dependency tree.

#[path = "support/workspace_graph.rs"]
mod workspace_graph;

use workspace_graph::reached;

#[test]
fn the_tree_holds_no_terminal_library() {
    let reached = reached("binnacle-cli");
    let names: Vec<&str> = reached
        .iter()
        .filter_map(|key| key.split(' ').next())
        .collect();
    // The check can see the tree: it has the flags' own dependencies.
    assert!(names.contains(&"binnacle-layout"), "{names:?}");
    for banned in ["ratatui", "crossterm", "termion", "termwiz"] {
        let found: Vec<&&str> = names.iter().filter(|n| n.starts_with(banned)).collect();
        assert!(
            found.is_empty(),
            "{found:?} is in the tree, a {banned} crate:\n{names:?}"
        );
    }
}
