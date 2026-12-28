//! Scene inputs shared by the film exporter and the optional interactive viewer.
use prism_world::Renderer;
use wgpu::{Device, Queue, TextureView};

#[cfg(feature = "window")]
mod window;
#[cfg(feature = "window")]
pub use window::Film;
#[cfg(feature = "offline")]
mod offline;
#[cfg(feature = "offline")]
pub use offline::export;

use prism_world::Camera;

/// The scene owns rendering and returns the current camera for manual takeover.
pub type Draw = Box<dyn FnMut(&mut Desk<'_>, f32, Option<Camera>) -> Camera>;

/// One borrowed render target. The scene owns encoding and submission.
pub struct Desk<'a> {
    pub renderer: &'a mut Renderer,
    pub device: &'a Device,
    pub queue: &'a Queue,
    pub target: &'a TextureView,
    pub size: [u32; 2],
}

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
