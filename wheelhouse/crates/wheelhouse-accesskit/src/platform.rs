//! The platform adapter a window gets (docs/accessibility.md, "Platforms").
use std::ffi::c_void;
use std::sync::Arc;

use accesskit::{Rect, TreeUpdate};

use crate::shim::{Queue, Shared};

/// What an adapter has to tell its tool after a change, raised once nothing
/// of the shim is borrowed: raising may pump messages, and on Windows a
/// pumped `WM_GETOBJECT` comes back into the shim.
#[cfg(target_os = "macos")]
pub use accesskit_macos::QueuedEvents as Events;
#[cfg(target_os = "windows")]
pub use accesskit_windows::QueuedEvents as Events;

/// AT-SPI raises its events on the adapter's own thread.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub enum Events {}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
impl Events {
    pub fn raise(self) {
        match self {}
    }
}

/// The window's native handle: its content view on macOS, its HWND on
/// Windows; unused on Linux, where the adapter speaks AT-SPI over D-Bus on a
/// thread of its own.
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

        pub fn update(&mut self, update: impl FnOnce() -> TreeUpdate) -> Option<Events> {
            self.0.update_if_active(update);
            None
        }

        /// Under Wayland the window's place on its screen isn't known: the
        /// host gives its size at the origin.
        pub fn set_bounds(&mut self, outer: Rect, inner: Rect) {
            self.0.set_root_window_bounds(outer, inner);
        }

        pub fn set_focused(&mut self, focused: bool) -> Option<Events> {
            self.0.update_window_focus_state(focused);
            None
        }
    }
}

#[cfg(target_os = "macos")]
pub use macos::Adapter;

/// AccessKit's subclassing adapter on the window's content view. Its
/// handlers run on the main thread, from the view's accessibility methods.
#[cfg(target_os = "macos")]
mod macos {
    use super::*;

    use crate::shim::{Actions, Activation};
    use accesskit_macos::SubclassingAdapter;

    pub struct Adapter(SubclassingAdapter);

    impl Adapter {
        /// `view` is the window's content view (`MAC_WM_ContentView`).
        pub fn new(view: Native, shared: &Arc<Shared>, queue: &Arc<Queue>, key: u64) -> Option<Adapter> {
            if view.is_null() {
                return None;
            }
            let activation = Activation { shared: Arc::clone(shared), queue: Arc::clone(queue), at_once: false };
            let actions = Actions { window: key, queue: Arc::clone(queue) };
            // SAFETY: a live NSView, from the UI (main) thread.
            Some(Adapter(unsafe { SubclassingAdapter::new(view, activation, actions) }))
        }

        pub fn update(&mut self, update: impl FnOnce() -> TreeUpdate) -> Option<Events> {
            self.0.update_if_active(update)
        }

        /// The view says where it is: AppKit maps a node's bounds itself.
        pub fn set_bounds(&mut self, _: Rect, _: Rect) {}

        pub fn set_focused(&mut self, focused: bool) -> Option<Events> {
            self.0.update_view_focus_state(focused)
        }
    }
}

#[cfg(target_os = "windows")]
pub use windows::Adapter;

/// AccessKit's adapter, answering the window procedure's `WM_GETOBJECT`.
/// UI Automation has no "tool left", so a window once asked stays active.
#[cfg(target_os = "windows")]
mod windows {
    use super::*;
    use crate::shim::{Actions, Activation};
    use accesskit_windows::{HWND, LPARAM, LRESULT, WPARAM};

    pub struct Adapter {
        adapter: accesskit_windows::Adapter,
        activation: Activation,
    }

    impl Adapter {
        pub fn new(hwnd: Native, shared: &Arc<Shared>, queue: &Arc<Queue>, key: u64) -> Option<Adapter> {
            if hwnd.is_null() {
                return None;
            }
            // Windows asks for a tree inside WM_GETOBJECT and won't wait for a
            // frame: it gets the window alone until one walks.
            let activation = Activation { shared: Arc::clone(shared), queue: Arc::clone(queue), at_once: true };
            let actions = Actions { window: key, queue: Arc::clone(queue) };
            let adapter = accesskit_windows::Adapter::new(HWND(hwnd), false, actions);
            Some(Adapter { adapter, activation })
        }

        pub fn update(&mut self, update: impl FnOnce() -> TreeUpdate) -> Option<Events> {
            self.adapter.update_if_active(update)
        }

        /// UI Automation maps a node's bounds from the window's client area.
        pub fn set_bounds(&mut self, _: Rect, _: Rect) {}

        pub fn set_focused(&mut self, focused: bool) -> Option<Events> {
            self.adapter.update_window_focus_state(focused)
        }

        /// The answer to `WM_GETOBJECT`, if AccessKit gives one. It must be
        /// turned into an `LRESULT` with nothing borrowed: UI Automation may
        /// send the window another `WM_GETOBJECT` while it does.
        pub fn get_object(&mut self, wparam: usize, lparam: isize) -> Option<impl Into<LRESULT> + use<>> {
            self.adapter.handle_wm_getobject(WPARAM(wparam), LPARAM(lparam), &mut self.activation)
        }
    }
}

/// No adapter on this platform: windows keep their trees, and no tool
/// reads them.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub enum Adapter {}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
impl Adapter {
    pub fn new(_: Native, _: &Arc<Shared>, _: &Arc<Queue>, _: u64) -> Option<Adapter> {
        None
    }

    pub fn update(&mut self, _: impl FnOnce() -> TreeUpdate) -> Option<Events> {
        match *self {}
    }

    pub fn set_bounds(&mut self, _: Rect, _: Rect) {
        match *self {}
    }

    pub fn set_focused(&mut self, _: bool) -> Option<Events> {
        match *self {}
    }
}
