//! The platform adapter a window gets (docs/accessibility.md, "Platforms").
use std::ffi::c_void;
use std::sync::Arc;

use accesskit::{Rect, TreeUpdate};

use crate::shim::{Queue, Shared};

/// The window's native handle: unused on Linux, where the adapter speaks
/// AT-SPI over D-Bus on a thread of its own.
pub type Native = *mut c_void;

#[cfg(target_os = "linux")]
pub use unix::Adapter;

#[cfg(target_os = "linux")]
mod unix {
    use super::*;
    use crate::shim::{Actions, Activation, Deactivation};

    pub struct Adapter(accesskit_unix::Adapter);

    impl Adapter {
        pub fn new(_: Native, shared: &Arc<Shared>, queue: &Arc<Queue>, key: u64) -> Option<Adapter> {
            let activation = Activation { shared: Arc::clone(shared), queue: Arc::clone(queue), at_once: false };
            let actions = Actions { window: key, queue: Arc::clone(queue) };
            Some(Adapter(accesskit_unix::Adapter::new(activation, actions, Deactivation(Arc::clone(shared)))))
        }

        pub fn update(&mut self, update: impl FnOnce() -> TreeUpdate) {
            self.0.update_if_active(update);
        }

        /// Under Wayland the window's place on its screen isn't known: the
        /// host gives its size at the origin.
        pub fn set_bounds(&mut self, outer: Rect, inner: Rect) {
            self.0.set_root_window_bounds(outer, inner);
        }

        pub fn set_focused(&mut self, focused: bool) {
            self.0.update_window_focus_state(focused);
        }
    }
}

/// No adapter here yet: windows keep their trees, and no tool reads them.
#[cfg(not(target_os = "linux"))]
pub enum Adapter {}

#[cfg(not(target_os = "linux"))]
impl Adapter {
    pub fn new(_: Native, _: &Arc<Shared>, _: &Arc<Queue>, _: u64) -> Option<Adapter> {
        None
    }

    pub fn update(&mut self, _: impl FnOnce() -> TreeUpdate) {
        match *self {}
    }

    pub fn set_bounds(&mut self, _: Rect, _: Rect) {
        match *self {}
    }

    pub fn set_focused(&mut self, _: bool) {
        match *self {}
    }
}
