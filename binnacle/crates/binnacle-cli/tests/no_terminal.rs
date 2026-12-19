//! `binnacle-cli` exists so a CLI host needs no terminal library: neither
//! ratatui nor crossterm may be anywhere in its dependency tree.

use std::collections::BTreeSet;
use std::path::PathBuf;

/// The packages (`name version`) `package` reaches through normal
/// dependencies, on every target and with every feature, so a
/// target-specific or optional dependency counts. They come from the tree's
/// dependency graph, which buck2/regenerate.sh writes from `cargo metadata`
/// and checks is current: Buck names it in FLOTILLA_WORKSPACE_GRAPH, and
/// under Cargo it sits at the tree's root, in buck2/.
fn reached(package: &str) -> BTreeSet<String> {
    let path = std::env::var_os("FLOTILLA_WORKSPACE_GRAPH")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../buck2/workspace-graph.json")
        });
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let graph: serde_json::Value = serde_json::from_str(&text).unwrap();
    let graph = graph.as_object().unwrap();
    let start = graph
        .keys()
        .find(|key| key.split(' ').next() == Some(package))
        .unwrap_or_else(|| panic!("{package} is not in the graph"));
    let mut reached = BTreeSet::new();
    let mut pending = vec![start.clone()];
    while let Some(key) = pending.pop() {
        if reached.insert(key.clone()) {
            pending.extend(
                graph[&key]["dependencies"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|dependency| dependency.as_str().unwrap().to_owned()),
            );
        }
    }
    reached
}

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
