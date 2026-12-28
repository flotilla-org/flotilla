//! A capture follows an occurrence on its moving mount until invalidated.
use super::*;

pub(super) struct Grip {
    owner: WindowId,
    hit: CapHit<u64>,
    start: f32,
    value: f32,
}

pub(super) struct Panel {
    pub(super) key: u64,
    pub(super) mounted: bool,
    pub(super) grip: Option<Grip>,
    pub(super) overrides: [Option<f32>; 6],
    pub(super) pads: [Option<f32>; 15],
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            key: 1,
            mounted: true,
            grip: None,
            overrides: [None; 6],
            pads: [None; 15],
        }
    }
}

impl Panel {
    pub(super) fn observe(&self, tick: u64) -> Sample {
        self.with_input(signal(tick))
    }

    pub(super) fn with_input(&self, mut s: Sample) -> Sample {
        for (v, value) in s.faders.iter_mut().zip(self.overrides) {
            *v = value.unwrap_or(*v);
        }
        for (v, value) in s.pads.iter_mut().zip(self.pads) {
            *v = value.unwrap_or(*v);
        }
        s
    }

    pub(super) fn invalidate(&mut self) {
        self.key += 1;
        self.grip = None;
    }

    pub(super) fn release(&mut self, owner: WindowId) {
        if self.grip.as_ref().is_some_and(|g| g.owner == owner) {
            self.grip = None;
        }
    }
    pub(super) fn press(&mut self, owner: WindowId, pose: &Pose, point: Vec2) {
        self.grip = None;
        if !self.mounted || self.key != pose.key {
            return;
        }
        let p =
            pose.matrix()
                .inverse()
                .project_point3(vec3(2. * point.x - 1., 1. - 2. * point.y, 0.5));
        let eye = pose.camera.eye;
        let frame = pose.sample.playback();
        let ray = p - eye;
        let cap = pose.mount.pick(&frame, self.key, eye, ray);
        if let Some(shape) = &pose.spatial {
            if let Some(q) = shape.pick(eye, ray) {
                if cap
                    .as_ref()
                    .is_none_or(|c| q.distance_squared(eye) < (ray * c.t()).length_squared())
                {
                    if pose
                        .depth
                        .as_ref()
                        .is_some_and(|d| d.visible(point, pose, q))
                    {
                        let i = shape.pad();
                        self.pads[i] = Some(if pose.observed_pads[i] > 0.5 { 0. } else { 1. });
                    }
                    return;
                }
            }
        }
        let Some(hit) = cap else {
            return;
        };
        if let Some(depth) = &pose.depth {
            if !depth.exposed(point, pose, p - eye, &hit) {
                return;
            }
        }
        let (id, _) = hit.resolve(&self.key, &frame).unwrap();
        match Port::named(id).unwrap() {
            Port::Fader(i) => {
                self.overrides[i] = Some(pose.sample.faders[i]);
                self.grip = Some(Grip {
                    owner,
                    hit,
                    start: point.y,
                    value: pose.sample.faders[i],
                })
            }
            Port::Pad(i) => self.pads[i] = Some(if pose.sample.pads[i] > 0.5 { 0. } else { 1. }),
        }
    }

    pub(super) fn drag(&mut self, owner: WindowId, pose: &Pose, point: Vec2) {
        let Some(g) = &self.grip else { return };
        if g.owner != owner || self.key != pose.key {
            return;
        }
        if let Some((id, _)) = g.hit.resolve(&self.key, &pose.sample.playback()) {
            if let Some(Port::Fader(i)) = Port::named(id) {
                self.overrides[i] = Some((g.value + (g.start - point.y) * 3.).clamp(0., 1.));
            }
        }
    }
}

pub(super) struct Pose {
    pub(super) mount: Mount,
    pub(super) key: u64,
    pub(super) camera: Camera,
    pub(super) size: [u32; 2],
    pub(super) sample: Sample,
    pub(super) spatial: Option<relationship::SpatialPose>,
    pub(super) observed_pads: [f32; 15],
    pub(super) depth: Option<depth_map::Image>,
}
impl Pose {
    fn matrix(&self) -> glam::Mat4 {
        self.camera
            .matrix(self.size[0] as f32 / self.size[1] as f32)
    }
    pub(super) fn anchor(&self) -> Option<(&str, Vec2)> {
        let (name, p) = self.spatial.as_ref()?.anchor();
        let q = self.matrix().project_point3(p);
        Some((name, Vec2::new(q.x + 1., 1. - q.y) * 0.5))
    }
    pub(super) fn project(&self, id: &str) -> Vec2 {
        let f = self.sample.playback();
        let p = self.mount.point(f.anchor(id).unwrap().cap_mm(&f).unwrap());
        let q = self.matrix().project_point3(p);
        Vec2::new(q.x + 1., 1. - q.y) * 0.5
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pitching_boat_occludes_only_the_low_lens() {
        let mut sea = Sea::default();
        for tick in [114, 122] {
            let mount = sea.at(tick);
            for (index, camera) in mount.cameras().into_iter().enumerate() {
                let mut sample = signal(tick);
                sample.faders[1] = 0.75;
                let pose = Pose {
                    mount,
                    camera,
                    sample,
                    key: 1,
                    size: SIZE,
                    depth: None,
                    spatial: None,
                    observed_pads: sample.pads,
                };
                let xy = pose.project("strip-2");
                // The cap itself intersects the ray in both lenses.
                let f = sample.playback();
                let cap = mount.point(f.anchor("strip-2").unwrap().cap_mm(&f).unwrap());
                let inv = mount.axes.transpose() / MM;
                let origin = inv * (camera.eye - mount.at);
                let direction = inv * (cap - camera.eye);
                assert!(f
                    .pick_cap_mm(1, origin.to_array(), direction.to_array())
                    .is_some());
                let mut panel = Panel::default();
                panel.press(WindowId::dummy(), &pose, xy);
                assert_eq!(
                    panel.grip.is_some(),
                    !(tick == 122 && index == 0),
                    "tick {tick} lens {index} eye {:?} at {xy:?}",
                    camera.eye
                );
            }
        }
    }
}
