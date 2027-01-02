//! The hub as a Cloudflare Worker: a Durable Object for each place, around
//! `tender_hub`'s rules. It is built for wasm32 alone.
//!
//! A connection to `/<place>/<ticket>` is joined to the next with the same path.
//! Nobody proves a key yet, so this is for tests alone.

#[cfg(target_arch = "wasm32")]
mod place;
