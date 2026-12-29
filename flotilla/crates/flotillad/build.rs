// The same build id as `flotilla`, which hands `resource validate` to it.
#[path = "../build_identity.rs"]
mod identity;

fn main() {
    identity::main();
    // The tree commit a builder names (Buck, a fleet candidate), for the stdlib layers that fetch the
    // tree's source. Here, not in `flotilla-resources`: only this program is rebuilt for a new commit.
    println!("cargo::rerun-if-env-changed=FLOTILLA_TREE_COMMIT");
    if let Some(commit) = std::env::var("FLOTILLA_TREE_COMMIT").ok().filter(|commit| !commit.is_empty()) {
        println!("cargo::rustc-env=FLOTILLA_TREE_COMMIT={commit}");
    }
}
