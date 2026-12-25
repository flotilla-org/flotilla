//! Optional per-window Metal probe. Serial zero is never an image.
use super::*;
use std::ffi::c_void;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

unsafe extern "C" {
    fn helm_acquisition(layer: *mut c_void, n: u64, out: *mut u64);
    fn helm_completed(layer: *mut c_void) -> u64;
    fn helm_now() -> u64;
    fn helm_layer(view: *mut c_void) -> *mut c_void;
    fn helm_drop(layer: *mut c_void);
    fn helm_serial(layer: *mut c_void) -> u64;
    fn helm_latest(layer: *mut c_void) -> u64;
    fn helm_stamp(layer: *mut c_void, n: u64) -> u64;
}

pub(super) fn now_ns() -> u64 {
    unsafe { helm_now() }
}

pub(super) struct Display(*mut c_void);

impl Display {
    pub(super) fn open(instance: &Instance, window: &Window) -> (Self, Surface<'static>) {
        let RawWindowHandle::AppKit(view) = window.window_handle().unwrap().as_raw() else {
            unreachable!()
        };
        // The NSView belongs to the live winit window on its main thread.
        // The bridge returns a +1 CAMetalLayer. wgpu Metal retains its own reference.
        let layer = Self(unsafe { helm_layer(view.ns_view.as_ptr()) });
        let surface = unsafe {
            instance.create_surface_unsafe(SurfaceTargetUnsafe::CoreAnimationLayer(layer.0))
        }
        .unwrap();
        (layer, surface)
    }
    pub(super) fn trace(&self, index: usize, view: usize, n: u64) {
        let mut trace = [0_u64; 5];
        unsafe {
            helm_acquisition(self.0, n, trace.as_mut_ptr());
        }
        let [requested, acquired, callback, width, height] = trace;
        if requested > 0 {
            println!(
                "acquire,{index},{view},{n},{requested},{acquired},{callback},{width},{height}"
            );
        }
    }
    pub(super) fn issued(&self) -> u64 {
        unsafe { helm_serial(self.0) }
    }
    fn outstanding(&self) -> u64 {
        self.issued()
            .saturating_sub(unsafe { helm_completed(self.0) })
    }
    pub(super) fn latest(&self) -> u64 {
        unsafe { helm_latest(self.0) }
    }
    pub(super) fn stamp(&self, n: u64) -> u64 {
        unsafe { helm_stamp(self.0, n) }
    }
}
impl Drop for Display {
    fn drop(&mut self) {
        unsafe { helm_drop(self.0) }
    }
}

#[derive(Default)]
pub(super) struct InputTrial {
    grip: Option<(Vec2, f32)>,
    events: Vec<(usize, usize, u64, f32)>,
}

impl InputTrial {
    pub(super) fn inject(&mut self, stage: &mut Stage, views: &[View], frame: usize) {
        // First camera on the ungraded panel, second with optics.
        let phase = frame / 120;
        let step = frame % 120;
        if phase >= 2 || !(8..=100).contains(&step) {
            return;
        }
        let view = &views[phase];
        if self.grip.is_none() {
            let serial = view.display.latest();
            let (_, pose) = view.poses[serial as usize % view.poses.len()]
                .as_ref()
                .filter(|(n, _)| *n == serial)
                .expect("missing displayed pose");
            let start = pose.project("strip-2");
            stage.pointer(view, true, start);
            if stage.panel.grip.is_none() {
                assert!(step < 24, "rail still blocks the fader at frame {frame}");
                return;
            }
            self.grip = Some((start, pose.sample.faders[1]));
        }
        if step < 24 || !step.is_multiple_of(4) {
            return;
        }
        let (start, value) = self.grip.unwrap();
        let target = if step.is_multiple_of(8) { 0.25 } else { 0.75 };
        let point = start + Vec2::Y * ((value - target) / 3.);
        let when = now_ns();
        stage.pointer(view, false, point);
        let actual = stage.panel.observe(stage.tick).faders[1];
        assert!((actual - target).abs() < 0.00001, "frame {frame} target {target} actual {actual} value {value} receipt {} issued {} grip {}",view.display.latest(),view.serial,stage.panel.grip.is_some());
        self.events.push((frame, phase, when, actual));
        if step == 100 {
            stage.panel.release(view.window.id());
            self.grip = None;
        }
    }

    pub(super) fn report(&self) {
        for (frame, owner, when, actual) in &self.events {
            println!("drag,{frame},{owner},{when},{actual}");
        }
    }
}

/// Isolated same-screen trial. Count all receipts, including unstamped
/// drawables. Change issue order only after a persistent imbalance.
#[derive(Default)]
pub(super) struct Balance {
    trailing: u8,
}
impl Balance {
    pub(super) fn update(&mut self, views: &[View], observer_first: &mut bool) {
        let first = usize::from(*observer_first);
        let a = views[first].display.outstanding();
        let b = views[1 - first].display.outstanding();
        if b > a {
            self.trailing += 1;
            // Require a full triple-buffer queue's worth of observations.
            if self.trailing == 3 {
                *observer_first = !*observer_first;
                self.trailing = 0;
            }
        } else {
            self.trailing = 0;
        }
    }
}
