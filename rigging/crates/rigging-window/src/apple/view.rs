use std::ptr::NonNull;

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::NSObject;
use raw_window_handle::RawWindowHandle;

use crate::surface;

/// A view that any thread may hold. Only its address is used off the main
/// thread, and it is let go on the main one.
struct Kept(Option<Retained<NSObject>>);

// SAFETY: see `Kept`.
unsafe impl Send for Kept {}
// SAFETY: see `Kept`.
unsafe impl Sync for Kept {}

impl Drop for Kept {
    fn drop(&mut self) {
        if MainThreadMarker::new().is_none() {
            let view = Kept(self.0.take());
            DispatchQueue::main().exec_async(move || drop(view));
        }
    }
}

struct View {
    view: Kept,
    handle: fn(NonNull<NSObject>) -> RawWindowHandle,
}

// SAFETY: the handle is of the view, which is kept.
unsafe impl surface::View for View {
    fn handle(&self) -> RawWindowHandle {
        let view = self.view.0.as_ref().expect("taken only when dropped");
        (self.handle)(NonNull::from(&**view))
    }
}

pub(crate) fn surface(view: Retained<NSObject>, handle: fn(NonNull<NSObject>) -> RawWindowHandle) -> crate::Surface {
    crate::Surface::new(View { view: Kept(Some(view)), handle })
}
