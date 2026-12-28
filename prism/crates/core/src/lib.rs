//! Host-independent primitives for sampled scenes.
pub mod camera;
pub mod detail;
pub mod instances;
pub mod mapping;
pub mod objects;
pub mod schedule;
pub mod signal;
pub mod spatial;

#[cfg(feature = "resident")]
pub mod resident;
