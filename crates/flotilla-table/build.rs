// The same build id as `flotilla` beside it, which `FLOTILLA_PARENT_BUILD` is checked against.
#[path = "../build_identity.rs"]
mod identity;

fn main() {
    identity::main();
    flotilla_presentation_bake::bake();
}
