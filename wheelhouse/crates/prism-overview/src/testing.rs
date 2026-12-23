//! Counts each thread's allocations, and stands in for a window.
use crate::host::{texture, Host};
use crate::layer::Layer;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::error::Error;
use std::fmt::Debug;
use std::mem::swap;
use std::sync::mpsc::sync_channel;
use std::time::Duration;
use wgpu::{Device, Queue, Texture, TextureView};

struct Counter;
thread_local! {pub(crate) static ALLOCS:Cell<usize>=const{Cell::new(0)};}
#[global_allocator]
static ALLOC: Counter = Counter;
unsafe impl GlobalAlloc for Counter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.with(|n| n.set(n.get() + 1));
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        System.dealloc(p, layout)
    }
}

/// Draws on wgpu's noop device, which runs no GPU work: the worker, the pool
/// and the leases behave as they do on a card, and the images stay empty.
pub(crate) struct Headless;

impl Headless {
    /// A window that can show nothing.
    pub(crate) const CLOSED: usize = usize::MAX;
}

impl Host for Headless {
    type Target = Texture;
    /// The address of the last image shown.
    type Window = usize;

    fn open(&mut self) -> Result<(Device, Queue), Box<dyn Error>> {
        Ok(Device::noop(&Default::default()))
    }

    fn target(&mut self, device: &Device, size: [u32; 2]) -> Result<Texture, Box<dyn Error>> {
        Ok(texture(device, size, self.format()))
    }

    fn view(&self, target: &Texture) -> TextureView {
        target.create_view(&Default::default())
    }

    fn show(target: &Texture, window: &mut usize) -> bool {
        if *window == Self::CLOSED {
            return false;
        }
        *window = std::ptr::from_ref(target).addr();
        true
    }
}

/// How long a test waits for a worker. A loaded machine can take many
/// seconds to compile the shaders, and only a failing test waits it out.
pub(crate) const PATIENCE: Duration = Duration::from_secs(60);

impl<H: Host> Layer<H> {
    /// Submit without collecting. The worker can answer within the call that
    /// submits, so a test that wants the reply later has to keep it back.
    pub(crate) fn without_replies<R>(&mut self, submit: impl FnOnce(&mut Self) -> R) -> R {
        let (_open, mut empty) = sync_channel(1);
        swap(&mut self.results, &mut empty);
        let result = submit(self);
        swap(&mut self.results, &mut empty);
        result
    }
}

/// A host the worker's tests run on.
pub(crate) trait TestHost: Host<Window: Copy + PartialEq + Debug> {
    fn host() -> Self;
    /// A window with nothing shown.
    fn window() -> Self::Window;
}

impl TestHost for Headless {
    fn host() -> Self {
        Self
    }
    fn window() -> usize {
        0
    }
}

#[cfg(target_os = "macos")]
impl TestHost for crate::metal::Metal {
    fn host() -> Self {
        Self
    }
    fn window() -> *const std::ffi::c_void {
        std::ptr::null()
    }
}

/// Run a test everywhere without a card, and on the platform's own host by hand.
macro_rules! on_each_host {
    ($test:ident) => {
        mod $test {
            #[test]
            fn headless() {
                super::$test::<crate::testing::Headless>()
            }

            #[cfg(target_os = "macos")]
            #[test]
            #[ignore = "needs a graphics card with Metal"]
            fn metal() {
                super::$test::<crate::metal::Metal>()
            }
        }
    };
}
pub(crate) use on_each_host;
