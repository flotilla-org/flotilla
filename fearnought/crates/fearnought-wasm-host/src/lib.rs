//! What a host that builds Rust of its own does to load one module for
//! everything: links `fearnought-wasm`, whose exports then come from here.
pub use fearnought_wasm::Conversation;
use wasm_bindgen::prelude::*;

/// The host's own code.
#[wasm_bindgen(js_name = hostName)]
pub fn host_name() -> String {
    "one module".to_owned()
}
