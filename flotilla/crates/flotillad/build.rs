// The same build id as `flotilla`, which hands `resource validate` to it.
#[path = "../build_identity.rs"]
mod identity;

fn main() {
    identity::main();
}
