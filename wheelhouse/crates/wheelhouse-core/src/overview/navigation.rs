//! Per-window spatial camera and gesture ownership. See docs/design/overview-rust.md.
use super::spatial::{Destination, SpatialInputs};

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct SpatialPose {
    pub mode: u32,
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    pub focus: f32,
    pub target: u64,
    pub branch: u64,
    pub previous: u64,
    pub blend: f32,
}

/// Branch motion is independent of the camera and can be sampled by several views.
#[derive(Default, Clone, Copy)]
pub struct BranchMotion(f32);

impl BranchMotion {
    const SETTLED: Self = Self(1.);
    pub fn advance(&mut self, dt_ms: f32) {
        self.0 = (self.0 + dt_ms.max(0.) / 320.).min(1.);
    }
    pub fn moving(self) -> bool {
        self.0 < 1.
    }
    pub fn blend(self) -> f32 {
        let t = self.0;
        t * t * (3. - 2. * t)
    }
}

/// A partially visited branch can still contribute to the camera and lift
/// after another gesture. Occurrences belong to their original parent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Contribution {
    pub branch: u64,
    parent: u64,
    pub weight: f32,
}

/// Empty for an ordinary flight. Shared by all readers until the next move.
pub type Departure = Option<std::sync::Arc<[Contribution]>>;

#[derive(Default)]
pub struct Navigation {
    pose: SpatialPose,
    path: Vec<u64>,
    last_ms: f64,
    transition: BranchMotion,
    departure: Departure,
    previous_parent: u64,
    fitted: bool,
    revision: u64,
    press: Option<Press>,
}

/// Occurrence seen at a pointer edge. A replacement worker can reuse all three IDs.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpatialPick {
    pub generation: u64,
    pub group: u64,
    pub cluster: u64,
    pub item: u64,
}

struct Press {
    yaw: f32,
    pitch: f32,
    dragged: bool,
    target: Option<SpatialPick>,
}

impl Navigation {
    pub fn reset(&mut self) {
        self.path.clear();
        self.departure = None;
        self.pose.branch = 0;
        self.pose.previous = 0;
        self.transition = BranchMotion::SETTLED;
        self.press = None;
    }

    pub fn pose(&self) -> SpatialPose {
        SpatialPose { blend: self.transition.blend(), ..self.pose }
    }

    pub fn sample(&self) -> (SpatialPose, Departure) {
        (self.pose(), self.departure.clone())
    }

    pub fn matches_revision(&self, revision: u64) -> bool {
        self.pose.mode != 0 && self.revision == revision
    }

    pub fn moving(&self) -> bool {
        self.transition.moving() || (self.pose.focus != 0. && self.pose.focus != 1.)
    }

    pub fn advance(&mut self, scene: &SpatialInputs, revision: u64, mode: u32, group: Option<u64>, now_ms: f64, motion: bool) {
        if self.pose.zoom == 0. {
            self.transition = BranchMotion::SETTLED;
            self.pose.zoom = 1.;
            self.pose.yaw = 0.18;
            self.pose.pitch = 0.61;
        }
        if self.fitted != group.is_some() || group.is_some_and(|g| g != self.pose.target) {
            self.reset();
        } else if revision != self.revision || self.pose.mode != mode {
            self.press = None;
            // Preserve the longest connected prefix. A matching id beneath a
            // different parent is a different occurrence.
            let mut parent = self.pose.target;
            let mut valid = 0;
            for &id in &self.path {
                if !scene.branches().iter().any(|b| b.group == self.pose.target && b.id == id && b.parent == parent) {
                    break;
                }
                parent = id;
                valid += 1;
            }
            // On Up, the departure branch has already been popped. Its original
            // parent must still be the destination for the blend to be valid.
            let previous = self.pose.previous;
            let lost_departure = previous != 0
                && !self.path.contains(&previous)
                && !scene.branches().iter().any(|b| b.group == self.pose.target && b.id == previous && b.parent == parent);
            let lost_origin = self.departure.iter().flat_map(|d| d.iter()).any(|c| {
                c.branch != 0 && !scene.branches().iter().any(|b| b.group == self.pose.target && b.id == c.branch && b.parent == c.parent)
            });
            if valid != self.path.len() || lost_departure || lost_origin {
                self.path.truncate(valid);
                self.pose.branch = self.path.last().copied().unwrap_or(0);
                self.pose.previous = 0;
                self.transition = BranchMotion::SETTLED;
            }
        }
        self.pose.mode = mode;
        self.revision = revision;
        self.fitted = group.is_some();
        // Keep the last root during the outward camera move.
        if let Some(id) = group {
            self.pose.target = id;
        }
        let dt = (now_ms - self.last_ms).clamp(0., 50.) as f32;
        self.last_ms = now_ms;
        let target = if self.fitted { 1. } else { 0. };
        if motion {
            self.pose.focus += (target - self.pose.focus) * (1. - (-dt * 0.011).exp());
            self.transition.advance(dt);
        } else {
            self.pose.focus = target;
            self.transition = BranchMotion::SETTLED;
        }
        if !self.transition.moving() {
            self.departure = None;
        }
        if (target - self.pose.focus).abs() < 0.002 {
            self.pose.focus = target;
        }
    }

    fn transition(&mut self, next: u64) {
        let parent = self.path.iter().rev().nth(1).copied().unwrap_or(self.pose.target);
        // Sample at the input edge, independent of worker cadence. Coalesce
        // revisits so repeated reversals cannot grow an event history.
        if self.transition.moving() {
            let t = self.transition.blend();
            let mut start = match self.departure.take() {
                Some(origin) => origin.to_vec(),
                None => vec![Contribution { branch: self.pose.previous, parent: self.previous_parent, weight: 1. }],
            };
            for c in &mut start {
                c.weight *= 1. - t;
            }
            if let Some(c) = start.iter_mut().find(|c| c.branch == self.pose.branch) {
                c.weight += t;
            } else {
                start.push(Contribution { branch: self.pose.branch, parent, weight: t });
            }
            self.departure = Some(start.into());
        }
        self.previous_parent = parent;
        self.pose.previous = self.pose.branch;
        self.pose.branch = next;
        self.press = None;
        self.transition = BranchMotion::default();
    }

    pub fn up(&mut self) -> bool {
        if self.path.is_empty() {
            return false;
        }
        self.transition(self.path.iter().rev().nth(1).copied().unwrap_or(0));
        self.path.pop();
        true
    }

    pub fn activate(&mut self, scene: &SpatialInputs, group: u64, cluster: u64, item: u64, inspect: bool) -> Option<Destination> {
        let parent = if self.fitted {
            if self.pose.target != group {
                return None;
            }
            self.path.last().copied().unwrap_or(group)
        } else {
            0
        };
        let dest = scene.destination(self.revision, parent, group, cluster, item)?;
        if let Destination::Branch(id) = dest {
            if !inspect {
                self.transition(id);
                self.path.push(id);
            }
        }
        Some(dest)
    }

    pub fn zoom(&mut self, factor: f32) {
        if factor.is_finite() && factor > 0. {
            self.pose.zoom = (self.pose.zoom * factor).clamp(0.45, 4.);
        }
    }

    pub fn press(&mut self, target: Option<SpatialPick>) {
        self.press = Some(Press { yaw: self.pose.yaw, pitch: self.pose.pitch, dragged: false, target });
    }

    pub fn drag(&mut self, delta: [f32; 2], size: [f32; 2]) -> bool {
        let Some(p) = self.press.as_mut() else { return false };
        if !size.iter().all(|d| d.is_finite() && *d > 0.) || !delta.iter().all(|d| d.is_finite()) {
            self.press = None;
            return false;
        }
        p.dragged |= delta[0].abs().max(delta[1].abs()) > 4.;
        if p.dragged {
            self.pose.yaw = p.yaw - delta[0] * 4. / size[0];
            self.pose.pitch = (p.pitch + delta[1] * 3. / size[1]).clamp(0.12, 1.45);
        }
        p.dragged
    }

    // A camera step can move a different occurrence under a stationary pointer.
    pub fn release(&mut self, target: Option<SpatialPick>) -> bool {
        self.press.take().is_some_and(|p| !p.dragged && p.target.is_some() && p.target == target)
    }
}

/// Move through projected centres with both axes in the same units.
/// The caller retains the occurrence, never a slot.
pub fn directional_focus(origin: [f64; 2], direction: [i32; 2], candidates: impl Iterator<Item = (usize, [f64; 2])>) -> Option<usize> {
    let [dx, dy] = direction.map(f64::from);
    candidates
        .filter_map(|(i, [x, y])| {
            let (x, y) = (x - origin[0], y - origin[1]);
            let forward = x * dx + y * dy;
            let across = (y * dx - x * dy).abs();
            // Within 45 degrees use the closest centre. Beyond that cone
            // prefer a better aligned neighbour to a nearly sideways jump.
            (forward > 0. && across.is_finite()).then(|| {
                let distance = x * x + y * y;
                let penalty = if across <= forward { 1. } else { across / forward };
                (i, distance * penalty)
            })
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}
