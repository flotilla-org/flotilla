//! Wheelhouse's AccessKit shim (#948; docs/accessibility.md): each window's
//! Placement Tree records as its accessibility tree, and the actions
//! assistive tools ask for, routed by Automation ID on the UI thread. The C
//! boundary is include/accesskit.h.
mod platform;
mod records;
mod shim;
mod tree;

use std::ffi::c_void;
use std::slice::from_raw_parts;

use accesskit::Rect;
use records::{IdParts, Parts, Record, Text, View};
use shim::{Place, Shim, Wake};
use tree::Route;

pub struct WheelhouseAccessKit(Shim);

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
        Route::OpenWorkspace { tile } => (OPEN_WORKSPACE, id_parts(&tile), empty, Text::EMPTY),
    };
    RoutedAction { route: code, focus: u32::from(focus), node, panel, item }
}

#[no_mangle]
pub extern "C" fn wheelhouse_accesskit_new(wake: Option<Wake>) -> *mut WheelhouseAccessKit {
    Box::into_raw(Box::new(WheelhouseAccessKit(Shim::new(wake))))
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
    let (Some(ak), Some(spec)) = (ak.as_mut(), spec.as_ref()) else { return };
    // Every frame opens every window: one already open costs nothing.
    if ak.0.has(spec.key) {
        return;
    }
    let mut id = String::new();
    let window = Parts { id: spec.id, ..Parts::default() };
    if window.write_id(records::WINDOW, &mut id).is_ok() {
        ak.0.open(spec.key, &id, spec.handle);
    }
}

/// # Safety
/// A live handle, and `count` keys valid for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_accesskit_keep(ak: *mut WheelhouseAccessKit, keys: *const u64, count: usize) {
    let Some(ak) = ak.as_mut() else { return };
    ak.0.keep(if keys.is_null() || count == 0 { &[] } else { from_raw_parts(keys, count) });
}

/// # Safety
/// A live handle, or NULL.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_accesskit_active(ak: *const WheelhouseAccessKit) -> u32 {
    ak.as_ref().is_some_and(|ak| ak.0.active()).into()
}

/// # Safety
/// A live handle, or NULL.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_accesskit_pending(ak: *const WheelhouseAccessKit) -> u32 {
    ak.as_ref().is_some_and(|ak| ak.0.pending()).into()
}

/// # Safety
/// A live handle, and a place valid for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_accesskit_place(ak: *mut WheelhouseAccessKit, key: u64, place: *const WindowPlace) {
    let (Some(ak), Some(p)) = (ak.as_mut(), place.as_ref()) else { return };
    ak.0.place(key, Place { outer: rect(p.outer), inner: rect(p.inner), focused: p.focused != 0 });
}

/// # Safety
/// A live handle, and `count` records valid, with all they point at, for
/// the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_accesskit_update(ak: *mut WheelhouseAccessKit, key: u64, records: *const Record, count: usize) {
    let Some(ak) = ak.as_mut() else { return };
    let records = if records.is_null() || count == 0 { &[][..] } else { from_raw_parts(records, count) };
    ak.0.update(key, records);
}

/// Called with the window's model locked: it must not call back into this
/// crate for that window.
pub type RouteFn = unsafe extern "C" fn(*mut c_void, *const RoutedAction);

/// # Safety
/// A live handle; `route` takes each routed action, whose texts last only
/// its call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_accesskit_drain(ak: *mut WheelhouseAccessKit, route: Option<RouteFn>, context: *mut c_void) {
    let (Some(ak), Some(route)) = (ak.as_mut(), route) else { return };
    ak.0.drain(|r, focus| {
        let action = routed(r, focus);
        route(context, &action);
    });
}

#[cfg(test)]
mod fixture;
#[cfg(test)]
mod tests;
