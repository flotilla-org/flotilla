// The pushed vessel CLI (`flotilla-vessel`) hands `flotilla table` and `flotilla mcp` to the
// siblings beside it, which check it is their build (#5116): it carries the same build id as
// `flotilla` and its siblings.
#[path = "../build_identity.rs"]
mod identity;

fn main() {
    identity::main();
}
