//! binnacle-group: the grouping layer, a sans-IO Table Source for grouped
//! axes over a narrower aggregate query interface, and the In-Memory Table
//! Source under it.
//!
//! It also holds, in [`items`], the shared Presentation model's data side
//! (the [`items::ItemSource`]: a described set of items with Relations, a
//! snapshot followed by deltas, and grouped queries over a
//! [`items::Structure`]) and the in-memory engine that answers those
//! queries ([`items::answer`]), for [`items::ItemStore`], for a grouped
//! table ([`GroupedMemory::query`]) and for a host's own store.
//!
//! The backend always does the arithmetic: the layer owns the structure
//! (groups into items, Keys from paths, outlines, Positions) and asks only
//! for what the items shown need, a batch per frame. Memory grows with the
//! groups open, never with the rows.

mod bucket;
mod engine;
pub mod items;
mod layer;
mod memory;
mod query;
mod store;

pub use bucket::{Zones, buckets_by};
pub use layer::{CACHE, GroupingLayer, SUMMARY_KEY_BIT, Summary, SummaryId, settle};
pub use memory::{Figure, GroupedMemory, Item, MemoryAggregates, Reading, Window};
pub use query::{
    AggregateBackend, Answer, Batch, Body, GroupRow, Path, PathKey, Request, RequestId, Scope,
    Stamp, Want, having,
};
