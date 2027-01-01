//! Host-independent primitives for sampled scenes.
pub mod camera;
pub mod detail;
pub mod geometry;
pub mod instances;
pub mod mapping;
mod material;
pub mod objects;
pub mod schedule;
pub mod signal;
pub mod spatial;

#[cfg(feature = "resident")]
pub mod resident;
