use super::*;
pub(super) use prism_native_surface::receipts::{now_ns, Display, Receipts};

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
        self.drag(stage, &views[phase], frame, phase, step);
    }

    pub(super) fn take(&mut self, stage: &mut Stage, view: &View, frame: usize) {
        let step = match frame {
            8..=100 => frame,
            116..=148 => frame - 108,
            254..=274 => frame - 246,
            101 | 149 | 275 => {
                stage.panel.release(view.window.id());
                stage.panel.overrides[1] = None;
                self.grip = None;
                return;
            }
            _ => return,
        };
        self.drag(stage, view, frame, 0, step);
    }

    fn drag(&mut self, stage: &mut Stage, view: &View, frame: usize, phase: usize, step: usize) {
        if self.grip.is_none() {
            let serial = view.display.latest();
            let Some((_, pose)) = view.poses[serial as usize % view.poses.len()]
                .as_ref()
                .filter(|(n, _)| *n == serial)
            else {
                assert!(
                    step < 24,
                    "no current display receipt before drag at frame {frame}"
                );
                return;
            };
            let start = pose.project("strip-2");
            stage.pointer(view, true, start);
            if stage.panel.grip.is_none() {
                assert!(step < 24, "rail still blocks the fader at frame {frame}");
                return;
            }
            self.grip = Some((start, stage.panel.overrides[1].unwrap()));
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
pub(super) fn trace(display: &Display, index: usize, view: usize, n: u64) {
    let [requested, acquired, callback, width, height] = display.acquisition(n);
    if requested > 0 {
        println!("acquire,{index},{view},{n},{requested},{acquired},{callback},{width},{height}");
    }
}
