//! *Fathom*, one continuous dive built from five [prism_world::Layer]s:
//!
//! 1. [Ocean]: a two-sided wave surface, the evening above it and the
//!    refracted light below it.
//! 2. [Shoal]: a GPU flock with culling and three levels of detail.
//! 3. [Medium]: sunlight shafts, lamps' airlight and extinction.
//! 4. [Living]: snow, bubbles, medusae and a siphonophore.
//! 5. [Optics]: exposure, bloom and vignette.
//!
//! Whales and sharks are stock Prism meshes. [Fathom] directs all of it.
pub mod body;
mod gpu;
pub mod living;
mod medium;
pub mod ocean;
mod ocean_grid;
mod optics;
pub mod scene;
pub mod shoal;
pub mod track;

pub use living::{Cast, Living};
pub use medium::{Medium, SampleLighting};
pub use ocean::{Ocean, Shared, Water};
pub use optics::Optics;
pub use scene::{Fathom, SECONDS};
pub use shoal::Shoal;

/// Device requests resolve at once on native wgpu.
pub fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}
