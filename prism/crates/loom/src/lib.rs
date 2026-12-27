//! *Loom*, one shot from inside the shed of a jacquard loom. The lens follows
//! the shuttle between two sheets of silk while the sun comes through the
//! upper one, rises between two threads, and sees what they were weaving. The woven picture decides which ends are lifted, so it also
//! decides where light enters.
//!
//! [Works] draws threads, wires, wood and cloth. [Air] adds sunlit dust.
//! [Shutter] averages moments for motion blur. Prism supplies the lens, sun map, HDR target and optics. Every position
//! is a function of time alone, so a seek needs no replay.
mod air;
pub mod ambient;
pub mod scene;
mod shutter;
mod timber;
mod works;

pub use air::Air;
pub use scene::{lens, Desk, Loom, Moment, SECONDS};
pub use shutter::Shutter;
pub use works::Works;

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
