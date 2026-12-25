//! *Lampway*. The last lamplighter of a mountain pass rides a wheeled sled
//! down to the lake while the sun sets. Passing close to a lamp lights it.
//!
//! [ride::Ride] is the whole simulation and knows nothing of drawing.
//! [scene::Scene] draws one from any lens. The window, the films and the
//! tests all use both.
mod blur;
pub mod course;
pub mod land;
pub mod ride;
pub mod rider;
pub mod scene;
pub mod surface;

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
