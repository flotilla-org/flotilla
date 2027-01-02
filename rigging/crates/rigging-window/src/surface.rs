use std::sync::Arc;

use raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle, WindowHandle};

/// What a renderer draws to: a native view, kept alive. It may go to another
/// thread, but a renderer that adds its own layer to the view must be made on
/// the main one.
#[derive(Clone)]
pub struct Surface {
    view: Arc<dyn View>,
}

/// # Safety
/// The handle must stay valid for as long as the value lives.
pub(crate) unsafe trait View: Send + Sync {
    fn handle(&self) -> RawWindowHandle;
}

impl Surface {
    #[cfg_attr(not(any(target_os = "macos", target_os = "ios")), allow(dead_code))]
    pub(crate) fn new(view: impl View + 'static) -> Self {
        Self { view: Arc::new(view) }
    }
}

impl HasWindowHandle for Surface {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: `View` promises it for as long as it lives, which is as long
        // as the borrow of `self` at least.
        Ok(unsafe { WindowHandle::borrow_raw(self.view.handle()) })
    }
}

impl HasDisplayHandle for Surface {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        #[cfg(target_os = "macos")]
        return Ok(DisplayHandle::appkit());
        #[cfg(target_os = "ios")]
        return Ok(DisplayHandle::uikit());
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        Err(HandleError::NotSupported)
    }
}

impl std::fmt::Debug for Surface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Surface({:?})", self.view.handle())
    }
}
