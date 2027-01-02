//! A part (`rigging-part`) as a WebAssembly component, run by wasmtime.
//!
//! The program and the part each generate their half of the calls from one WIT file, with
//! wasmtime's and wit-bindgen's own macros. What a WIT file must have for this crate: a stream is
//! a [`Body`], each exported call takes a number, and an exported `cancel` takes that number.
//! wasmtime cannot cancel one call of a component, so the part does it ([`guest::cancel`]).
#[cfg(not(target_family = "wasm"))]
mod copy;
#[cfg(not(target_family = "wasm"))]
mod engine;
#[cfg(target_family = "wasm")]
pub mod guest;
#[cfg(not(target_family = "wasm"))]
mod stream;
#[cfg(not(target_family = "wasm"))]
pub use {
    copy::{Copy, Exports, Fate, Open, Part, State},
    engine::Engine,
    stream::{Body, lift, lower},
};
/// The most bytes that cross at once.
const CHUNK: usize = 64 << 10;
