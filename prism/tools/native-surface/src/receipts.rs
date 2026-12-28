//! Optional per-window Metal probe. Serial zero is never an image.
use std::ffi::c_void;
use wgpu::{Instance, Surface, SurfaceTargetUnsafe};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

unsafe extern "C" {
    fn prism_probe_window_trace(receipts: *mut c_void, out: *mut u64);
    fn prism_probe_acquisition(layer: *mut c_void, n: u64, out: *mut u64);
    fn prism_probe_completed(layer: *mut c_void) -> u64;
    fn prism_probe_now() -> u64;
    fn prism_probe_layer(view: *mut c_void, trace: bool, immediate_close: bool) -> *mut c_void;
    fn prism_probe_drop(layer: *mut c_void);
    fn prism_probe_serial(layer: *mut c_void) -> u64;
    fn prism_probe_latest(layer: *mut c_void) -> u64;
    fn prism_probe_residency(layer: *mut c_void, out: *mut u64);
    fn prism_probe_receipts(layer: *mut c_void) -> *mut c_void;
    fn prism_probe_retired_stamp(log: *mut c_void, n: u64) -> u64;
    fn prism_probe_stamp(layer: *mut c_void, n: u64) -> u64;
}

pub fn now_ns() -> u64 {
    unsafe { prism_probe_now() }
}

pub struct Display(*mut c_void);

pub struct Receipts(*mut c_void);
impl Receipts {
    pub fn window_trace(&self) -> [u64; 2] {
        let mut out = [0; 2];
        unsafe { prism_probe_window_trace(self.0, out.as_mut_ptr()) };
        out
    }
    pub fn stamp(&self, n: u64) -> u64 {
        unsafe { prism_probe_retired_stamp(self.0, n) }
    }
}
impl Drop for Receipts {
    fn drop(&mut self) {
        unsafe {
            prism_probe_drop(self.0);
        }
    }
}
impl Display {
    pub fn receipts(&self) -> Receipts {
        Receipts(unsafe { prism_probe_receipts(self.0) })
    }
    pub fn open(
        instance: &Instance,
        window: &Window,
        trace: bool,
        immediate_close: bool,
    ) -> (Self, Surface<'static>) {
        let RawWindowHandle::AppKit(view) = window.window_handle().unwrap().as_raw() else {
            unreachable!()
        };
        // The NSView belongs to the live winit window on its main thread.
        // The bridge returns a +1 CAMetalLayer. wgpu Metal retains its own reference.
        let layer =
            Self(unsafe { prism_probe_layer(view.ns_view.as_ptr(), trace, immediate_close) });
        let surface = layer.surface(instance);
        (layer, surface)
    }
    pub(crate) fn surface(&self, instance: &Instance) -> Surface<'static> {
        // SAFETY: the bridge owns a retained CAMetalLayer throughout creation.
        unsafe { instance.create_surface_unsafe(SurfaceTargetUnsafe::CoreAnimationLayer(self.0)) }
            .unwrap()
    }
    /// Request, acquisition and callback times in ns, then drawable width and height.
    pub fn acquisition(&self, n: u64) -> [u64; 5] {
        let mut trace = [0_u64; 5];
        unsafe {
            prism_probe_acquisition(self.0, n, trace.as_mut_ptr());
        }
        trace
    }
    pub fn residency(&self) -> [u64; 2] {
        let mut out = [0; 2];
        unsafe {
            prism_probe_residency(self.0, out.as_mut_ptr());
        }
        out
    }
    pub fn issued(&self) -> u64 {
        unsafe { prism_probe_serial(self.0) }
    }
    pub fn outstanding(&self) -> u64 {
        self.issued()
            .saturating_sub(unsafe { prism_probe_completed(self.0) })
    }
    pub fn latest(&self) -> u64 {
        unsafe { prism_probe_latest(self.0) }
    }
    pub fn stamp(&self, n: u64) -> u64 {
        unsafe { prism_probe_stamp(self.0, n) }
    }
}
impl Drop for Display {
    fn drop(&mut self) {
        unsafe { prism_probe_drop(self.0) }
    }
}
