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
