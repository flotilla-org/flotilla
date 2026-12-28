# Standalone window surface

[WindowSurface](src/lib.rs) owns one winit window, its wgpu device, queue
and presentation surface. Use it when a tool creates its own window. Hosts
with an existing window, device or encoder can call World directly. Neither
World nor Core depends on this crate. The viewers supply the lockfiles.

* Create the window on the event thread. Pass it to `WindowSurface::open`
  with a closure selecting device limits and features from the adapter.
  Create pipelines with the returned format.
* Forward resize events in physical pixels. Zero-sized windows skip drawing.
* Call `present` with a closure that submits work to the provided queue.
  The return value counts submissions for presentation. An occluded window,
  timeout or skipped recovery does not count. A lost device still requires
  restarting the host. Surface recreation assumes the same format is usable.
* Keep navigation, time, render targets for capture and simulation policy
  outside this module. The [film viewer](../shot-viewer/src/window.rs)
  requests the default limits and supplies a draw callback.

Run [Small Hours](../small-hours/README.md) to exercise the window on
Metal. Linux builds enable Vulkan with X11 and Wayland.

### Optional display receipts on macOS

The display feature exposes the Metal layer and receipt handles used by
Helm. A standalone WindowSurface uses the instrumented layer only when
built with that feature and launched with PRISM_PRESENT_TRACE set. The
ordinary path still asks wgpu to create the window surface. This is an
opt-in probe that replaces the layer, so repeat important timings without
instrumentation too. The layer is attached on the AppKit event thread.
Only the receipt ledger survives outstanding callbacks. It owns neither a
window nor a drawable. The first 2047 acquired drawables can be queried.
Serial zero is reserved. No per-frame terminal output is required.
