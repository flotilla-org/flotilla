//! Host-independent primitives for sampled scenes.
pub mod signal;
pub mod spatial;
pub mod objects;
pub mod instances;
pub mod camera;
pub mod detail;
pub mod schedule;

#[cfg(feature = "resident")]
pub mod resident;
