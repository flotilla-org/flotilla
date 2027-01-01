//! What a host that builds Rust of its own does to load one module for
//! everything: links `cleat-view-wasm`, whose exports then come from here.
pub use cleat_view_wasm::{Glyphs, Terminal};
use wasm_bindgen::prelude::*;

/// The host's own code.
#[wasm_bindgen(js_name = hostName)]
pub fn host_name() -> String {
    "one module".to_owned()
}
