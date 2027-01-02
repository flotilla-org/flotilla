//! The hub as a Cloudflare Worker: a Durable Object for each fleet's place,
//! around `tender_hub`'s rules. It is built for wasm32 alone.
//!
//! A WebSocket to `/<place>` is a caller of that fleet, and `/address/<fingerprint>`
//! says where the place of the fleet with that first home is.
//!
//! Its settings are the secret `HUB_SECRET`, 64 hex digits that every fleet's
//! address is made from, and the variable `FIRST_HOMES`, the Tender fingerprint of
//! each fleet's first home, with spaces between. `wrangler.toml` beside this is an
//! example of the rest.

#[cfg(target_arch = "wasm32")]
mod place;
