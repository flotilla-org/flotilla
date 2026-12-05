//! Typed views over the engine's records, the read ports controllers and projections take, and the
//! query, index and watch machinery they share.
// async_trait's generated future annotation is redundant on Rust 1.99.
#![allow(clippy::double_must_use)]

use flotilla_resources::*;
use flotilla_resources::{error, host, resource};

mod convoy;
pub mod load_metrics;
pub mod occupancy;
pub use convoy::*;
mod typed;
pub use typed::*;
mod definition;
pub use definition::*;
pub use kind_ports::ServesKinds;
mod convoy_views;
mod held_listing;
pub mod kind_ports;
pub use held_listing::ViewIndex;
mod lifecycle_views;
mod listed;
pub use listed::Listed;
mod terminal_views;
mod vessel_views;
pub use convoy_views::ConvoyViews;
pub use lifecycle_views::LifecycleViews;
pub use terminal_views::{EngineVesselSeats, TerminalViews};
pub use vessel_views::VesselViews;
pub mod message_query;
pub use message_query::*;
mod off_frame;
pub use off_frame::off_frame;
mod placement_image;
pub use placement_image::*;
mod prepared_snapshot;
pub use prepared_snapshot::*;
mod project;
pub use project::*;
mod registry;
pub use registry::*;
pub mod replica;
mod repository;
pub use repository::*;
mod forges;
pub use forges::*;
mod role_cascade;
pub use role_cascade::*;
mod status_patch;
pub use status_patch::*;
mod view;
pub use view::*;
mod view_snapshot;
pub use view_snapshot::*;

pub mod query;
pub use query::*;
mod object_index;
pub use object_index::object_index_keys;
mod store;
pub use store::*;

mod projection_helpers;

pub use projection_helpers::{read_definition_catalog, RequestSnapshot};
