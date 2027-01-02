//! Wheelhouse's AccessKit shim (docs/accessibility.md); its C boundary is
//! include/accesskit.h.
mod names;
mod platform;
mod records;
mod shim;
mod tree;

use std::cell::{Cell, UnsafeCell};
use std::ffi::c_void;
use std::slice::from_raw_parts;

use accesskit::Rect;
#[cfg(target_os = "windows")]
use accesskit_windows::LRESULT;
use records::{IdParts, Parts, Record, Text, View};
use shim::{Place, Shim, Wake};
use tree::Route;

pub struct WheelhouseAccessKit {
    shim: UnsafeCell<Shim>,
    /// A call is in the shim. A platform may call back in while it is, as
    /// Windows does with `WM_GETOBJECT` from a message pumped mid-update;
    /// that call is refused, as a second `&mut Shim` would alias the first.
    busy: Cell<bool>,
}

impl WheelhouseAccessKit {
    fn new(shim: Shim) -> WheelhouseAccessKit {
        WheelhouseAccessKit { shim: UnsafeCell::new(shim), busy: Cell::new(false) }
    }

    fn enter<R>(&self, f: impl FnOnce(&mut Shim) -> R) -> Option<R> {
        if self.busy.replace(true) {
            return None;
        }
        // Cleared even if `f` unwinds, should a caller ever catch it.
        struct Leave<'a>(&'a Cell<bool>);
        impl Drop for Leave<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let _leave = Leave(&self.busy);
        // SAFETY: `busy` was clear, so no other reference to the shim lives.
        Some(f(unsafe { &mut *self.shim.get() }))
    }

    #[cfg(test)]
    fn shim(&mut self) -> &mut Shim {
        self.shim.get_mut()
    }
}

#[repr(C)]
pub struct WindowSpec {
    pub key: u64,
    pub id: [u8; 16],
    pub handle: *mut c_void,
}

#[repr(C)]
pub struct WindowPlace {
    pub outer: [f32; 4],
    pub inner: [f32; 4],
    pub focused: u32,
}

pub const SELECT_TAB: u32 = 1;
pub const FOCUS_PANEL: u32 = 2;
pub const ACTIVATE_ROW: u32 = 3;
pub const RUN_ITEM: u32 = 4;
pub const OPEN_WORKSPACE: u32 = 5;
pub const ACTIVATE_MARK: u32 = 6;
pub const CHOOSE_STRIP_ENTRY: u32 = 7;
pub const PRESS_BUTTON: u32 = 8;

#[repr(C)]
pub struct RoutedAction {
    pub route: u32,
    pub focus: u32,
    pub node: IdParts,
    pub panel: IdParts,
    pub item: Text,
}

fn rect([x0, y0, x1, y1]: [f32; 4]) -> Rect {
    Rect { x0: f64::from(x0), y0: f64::from(y0), x1: f64::from(x1), y1: f64::from(y1) }
}

fn id_parts(p: &Parts<'_>) -> IdParts {
    IdParts {
        view: View { owner: p.owner, id: p.id, key: Text::borrow(p.key), previous: u32::from(p.previous) },
        number: p.number,
        row: Text::borrow(p.row),
        other: p.other,
    }
}

/// A route as C takes it: its texts borrow the model for the callback.
fn routed(route: Route<'_>, focus: bool) -> RoutedAction {
    let empty = id_parts(&Parts::default());
    let (code, node, panel, item) = match route {
        Route::SelectTab { view, panel } => (SELECT_TAB, id_parts(&view), id_parts(&panel), Text::EMPTY),
        Route::FocusPanel { panel } => (FOCUS_PANEL, id_parts(&panel), empty, Text::EMPTY),
        Route::ActivateRow { row } => (ACTIVATE_ROW, id_parts(&row), empty, Text::EMPTY),
        Route::RunItem { overlay, item } => (RUN_ITEM, id_parts(&overlay), empty, Text::borrow(item)),
        Route::ActivateMark { mark } => (ACTIVATE_MARK, id_parts(&mark), empty, Text::EMPTY),
        Route::ChooseStripEntry { entry } => (CHOOSE_STRIP_ENTRY, id_parts(&entry), empty, Text::EMPTY),
        Route::PressButton { button } => (PRESS_BUTTON, id_parts(&button), empty, Text::EMPTY),
        Route::OpenWorkspace { tile } => (OPEN_WORKSPACE, id_parts(&tile), empty, Text::EMPTY),
    };
    RoutedAction { route: code, focus: u32::from(focus), node, panel, item }
}

#[no_mangle]
pub extern "C" fn wheelhouse_accesskit_new(wake: Option<Wake>) -> *mut WheelhouseAccessKit {
    Box::into_raw(Box::new(WheelhouseAccessKit::new(Shim::new(wake))))
}

/// # Safety
/// A handle from `wheelhouse_accesskit_new`, or NULL.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_accesskit_free(ak: *mut WheelhouseAccessKit) {
    if !ak.is_null() {
        drop(Box::from_raw(ak));
    }
}

/// # Safety
/// A live handle, and a spec valid for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_accesskit_open(ak: *mut WheelhouseAccessKit, spec: *const WindowSpec) {
    let (Some(ak), Some(spec)) = (ak.as_ref(), spec.as_ref()) else { return };
    ak.enter(|shim| {
        // Every frame opens every window: one already open costs nothing.
        if shim.has(spec.key) {
            return;
        }
        let mut id = String::new();
        let window = Parts { id: spec.id, ..Parts::default() };
        if window.write_id(records::WINDOW, &mut id).is_ok() {
            shim.open(spec.key, &id, spec.handle);
        }
    });
}

/// # Safety
/// A live handle, and `count` keys valid for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_accesskit_keep(ak: *mut WheelhouseAccessKit, keys: *const u64, count: usize) {
    let Some(ak) = ak.as_ref() else { return };
    let keys = if keys.is_null() || count == 0 { &[][..] } else { from_raw_parts(keys, count) };
    ak.enter(|shim| shim.keep(keys));
}

/// # Safety
/// A live handle, or NULL.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_accesskit_active(ak: *const WheelhouseAccessKit) -> u32 {
    ak.as_ref().and_then(|ak| ak.enter(|shim| shim.active())).unwrap_or(false).into()
}

/// # Safety
/// A live handle, or NULL.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_accesskit_pending(ak: *const WheelhouseAccessKit) -> u32 {
    ak.as_ref().and_then(|ak| ak.enter(|shim| shim.pending())).unwrap_or(false).into()
}

/// # Safety
/// A live handle, and a place valid for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_accesskit_place(ak: *mut WheelhouseAccessKit, key: u64, place: *const WindowPlace) {
    let (Some(ak), Some(p)) = (ak.as_ref(), place.as_ref()) else { return };
    let place = Place { outer: rect(p.outer), inner: rect(p.inner), focused: p.focused != 0 };
    if let Some(events) = ak.enter(|shim| shim.place(key, place)).flatten() {
        events.raise();
    }
}

/// # Safety
/// A live handle, and `count` records valid, with all they point at, for
/// the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_accesskit_update(ak: *mut WheelhouseAccessKit, key: u64, records: *const Record, count: usize) {
    let Some(ak) = ak.as_ref() else { return };
    let records = if records.is_null() || count == 0 { &[][..] } else { from_raw_parts(records, count) };
    if let Some(events) = ak.enter(|shim| shim.update(key, records)).flatten() {
        events.raise();
    }
}

/// Answers `WM_GETOBJECT` for the window `key`, from its window procedure:
/// whether it did, and if so its result in `out`. When it didn't, or the
/// message came while another call was in the shim, it goes to
/// `DefWindowProc`.
///
/// # Safety
/// A live handle, or NULL, and `out` writable.
#[cfg(target_os = "windows")]
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_accesskit_get_object(
    ak: *mut WheelhouseAccessKit,
    key: u64,
    wparam: usize,
    lparam: isize,
    out: *mut isize,
) -> u32 {
    let Some(ak) = ak.as_ref() else { return 0 };
    // The shim's borrow ends here: making the result may re-enter.
    let Some(answer) = ak.enter(|shim| shim.get_object(key, wparam, lparam)).flatten() else { return 0 };
    let result: LRESULT = answer.into();
    if let Some(out) = out.as_mut() {
        *out = result.0;
    }
    1
}

/// Called inside the shim: a call it makes back into this crate is refused.
pub type RouteFn = unsafe extern "C" fn(*mut c_void, *const RoutedAction);

/// # Safety
/// A live handle; `route` takes each routed action, whose texts last only
/// its call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_accesskit_drain(ak: *mut WheelhouseAccessKit, route: Option<RouteFn>, context: *mut c_void) {
    let (Some(ak), Some(route)) = (ak.as_ref(), route) else { return };
    ak.enter(|shim| {
        shim.drain(|r, focus| {
            let action = routed(r, focus);
            route(context, &action);
        })
    });
}

#[cfg(test)]
mod fixture;
#[cfg(test)]
mod tests;
