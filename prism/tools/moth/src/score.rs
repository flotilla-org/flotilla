//! The source owns clock continuity. A zero rate means no usable beat.
use crate::{
    flight::Flight,
    instrument::Instrument,
    render::{Stagecraft, View},
};
use glam::{vec3, Vec3};
use wgpu::{Device, Queue, TextureFormat, TextureView};

#[derive(Default, Clone, Copy, Debug)]
pub struct Music {
    /// Beats per second. The remaining fields are normalized accents.
    pub rate: f32,
    pub pulse: f32,
    pub phrase: f32,
    /// Approach/release of a proposed bass entry, not measured low-band power.
    pub entry: f32,
}

#[derive(Default)]
pub(crate) struct Response {
    speed: f32,
    accents: Vec3,
}
impl Response {
    // A nominal eight beats per change. Integrate speed rather than
    // assigning absolute scene time on every seek or grid correction.
    pub fn step(&mut self, dt: f32, m: Music) -> (f32, Vec3) {
        let active = (0.4..=5.).contains(&m.rate);
        let goal = if active { m.rate * 3. / 8. } else { 0.42 };
        let clean = |x: f32| {
            if active && x.is_finite() {
                x.clamp(0., 1.)
            } else {
                0.
            }
        };
        let pulse = clean(m.pulse);
        let phrase = clean(m.phrase);
        let entry = clean(m.entry);
        let target = vec3(
            (pulse * 0.76 + entry * 0.65).min(1.),
            phrase,
            (pulse + entry * 0.35).min(1.),
        );
        self.speed += (goal - self.speed) * (1. - (-dt * 4.).exp());
        self.accents = self.accents.lerp(target, 1. - (-dt * 22.).exp());
        (self.speed * dt, self.accents)
    }
}

/// In-process host facade. The caller owns its clock, device, queue and target.
/// A frame submits to the supplied queue. No window or journal is required.
pub struct PlayerView {
    studio: Stagecraft,
    view: View,
    board: Instrument,
    trip: Flight,
    response: Response,
    travel: f32,
}
impl PlayerView {
    pub fn new(d: &Device, format: TextureFormat) -> Self {
        let board = Instrument::new(1);
        Self {
            studio: Stagecraft::new(d, format),
            view: View {
                pulse: true,
                ..View::default()
            },
            trip: Flight::new(&board, 0),
            board,
            response: Response::default(),
            travel: 0.,
        }
    }
    pub fn advance(&mut self, dt: std::time::Duration, observation: Music) {
        let dt = dt.as_secs_f32().min(0.08);
        let (delta, accents) = self.response.step(dt, observation);
        self.travel += delta;
        self.view.pose = self.trip.sample(&mut self.board, self.travel, accents);
        self.board.tick(dt);
    }
    pub fn draw(&mut self, d: &Device, q: &Queue, target: &TextureView, size: [u32; 2]) {
        self.studio
            .draw(d, q, target, size, &self.board, &self.view);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tempo_and_accent_loss_are_independent_of_an_animation_seek() {
        let mut response = Response::default();
        let active = Music {
            rate: 2.,
            pulse: 1.,
            phrase: 0.4,
            entry: 0.5,
        };
        for _ in 0..180 {
            response.step(1. / 60., active);
        }
        let (dt, bands) = response.step(1. / 60., active);
        assert!((dt * 60. - 0.75).abs() < 0.001);
        assert!(bands.x > 0.99 && bands.y > 0.39 && bands.z > 0.99);
        let stale = Music { rate: 0., ..active };
        for _ in 0..60 {
            response.step(1. / 60., stale);
        }
        let (dt, bands) = response.step(1. / 60., stale);
        assert!(dt > 0. && dt * 60. < 0.43);
        assert!(bands.length() < 1e-6);
    }

    #[test]
    fn no_transport_never_invents_a_pulse() {
        let mut response = Response::default();
        for _ in 0..120 {
            let (dt, bands) = response.step(1. / 60., Music::default());
            assert_eq!(bands, Vec3::ZERO);
            assert!(dt > 0.);
        }
    }

    #[test]
    fn dial_and_moving_bead_match_across_placements() {
        use crate::{render::clip, rotor::rotor};
        use glam::Mat3;
        use prism_world::Camera;

        let mut a = Author::default();
        let mut b = Author::default();
        let mut mesh = vec![];
        let mut previous = None;
        for pulse in [0., 1., 0.5, 0.1] {
            let music = Music {
                rate: 2.,
                pulse,
                phrase: 0.6,
                entry: 0.,
            };
            let motion = a.advance(0.06, music);
            assert!(b.restore(motion));
            let mut source = None;
            for (board, centre, axes, scale) in [
                (
                    &a.board,
                    vec3(1., 2., 8.),
                    Mat3::from_rotation_x(-1.25),
                    0.35,
                ),
                (&b.board, Vec3::ZERO, Mat3::IDENTITY, 1.),
            ] {
                let local = rotor(&mut mesh, board);
                let pose = Landmarks::placed(centre, axes, scale, motion, local);
                let mut bead_vertices = 0;
                for &[p, _, colour] in &mesh {
                    if colour == [1., 0.12, 0.025] {
                        let point = centre + scale * (axes * Vec3::from_array(p));
                        assert!((point.distance(pose.mark) - 0.10 * scale).abs() < 2e-6);
                        bead_vertices += 1;
                    }
                }
                assert!(bead_vertices > 0);
                let camera = Camera {
                    eye: pose.rotor + pose.normal * scale * 3.2,
                    target: pose.rotor,
                    fov_y: 0.85,
                };
                let lens = clip().matrix(camera, 2., 0., false);
                let frame = [pose.housing, pose.right, pose.top, pose.rotor, pose.mark]
                    .map(|p| lens.project_point3(p).truncate());
                assert!(frame[1].x > 0. && frame[2].y > 0.);
                if let Some(other) = source {
                    for (p, q) in frame.into_iter().zip(other) {
                        assert!(p.distance(q) < 1e-5);
                    }
                } else {
                    assert_ne!(previous, Some(frame[4]));
                    previous = Some(frame[4]);
                    source = Some(frame);
                }
            }
            assert_eq!(b.advance(0.02, music), a.advance(0.02, music));
        }
    }
}

/// CPU-only animation. Keep one author per occurrence and clock epoch.
pub struct Author {
    board: Instrument,
    response: Response,
}

impl Default for Author {
    fn default() -> Self {
        Self {
            board: Instrument::new(1),
            response: Response::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    pub speed: f32,
    pub time: f32,
    pub phase: f32,
    pub bands: Vec3,
}

impl Motion {
    pub fn valid(self) -> bool {
        self.time.is_finite()
            && (0.0..=2.0).contains(&self.speed)
            && self.time >= 0.
            && self.phase.is_finite()
            && self.bands.is_finite()
            && self.bands.min_element() >= 0.
            && self.bands.max_element() <= 1.
    }
}

impl Author {
    pub fn reset(&mut self) {
        self.response = Response::default();
        self.board.time = 0.;
        self.board.phase = 0.;
        self.board.bands = Vec3::ZERO;
    }

    pub fn restore(&mut self, pose: Motion) -> bool {
        if !pose.valid() {
            return false;
        }
        self.response = Response {
            speed: pose.speed,
            accents: pose.bands,
        };
        self.board.time = pose.time;
        self.board.phase = pose.phase;
        self.board.bands = pose.bands;
        true
    }

    pub fn advance(&mut self, seconds: f32, music: Music) -> Motion {
        let seconds = seconds.max(0.);
        let (elapsed, bands) = self.response.step(seconds.min(0.08), music);
        self.board.bands = bands;
        self.board.tick(elapsed);
        Motion {
            speed: self.response.speed,
            time: self.board.time,
            phase: self.board.phase,
            bands: self.board.bands,
        }
    }
}

/// World-space references for one accepted placement. In Prism's
/// left-handed camera, viewing the dial from +Y puts +X right and +Z up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Landmarks {
    /// Centre of the fixed enamel dial, beneath the moving mechanism.
    pub housing: Vec3,
    /// Brass graduation on the +X radius.
    pub right: Vec3,
    /// Brass graduation on the +Z radius.
    pub top: Vec3,
    /// Centre of the rotating assembly.
    pub rotor: Vec3,
    /// Centre of the red bead on the inner ring. It can be occluded.
    pub mark: Vec3,
    /// Unit vector pointing out of the dial.
    pub normal: Vec3,
    /// World units per local unit.
    pub scale: f32,
    /// Local animation used to draw this placement.
    pub motion: Motion,
}

impl Landmarks {
    fn placed(
        centre: Vec3,
        axes: glam::Mat3,
        scale: f32,
        motion: Motion,
        mesh: crate::rotor::Rotor,
    ) -> Self {
        // Mounted always has an identity board pose. Match toWorld() in
        // moth.slang, including the dial's flat top (.17 + .05) and the
        // graduations between radius 1 and the start of the bevel at 1.119.
        let point = |p: Vec3| centre + scale * (axes * p);
        Self {
            housing: point(vec3(0., 0.22, 0.)),
            right: point(vec3(1.05, 0.22, 0.)),
            top: point(vec3(0., 0.22, 1.05)),
            rotor: point(mesh.hub),
            mark: point(mesh.red_bead),
            normal: axes.y_axis.normalize(),
            scale,
            motion,
        }
    }
}

/// A movable instrument. Its caller supplies a pose and owns the render pass,
/// background, projection and submission. No second renderer or surface.
pub struct Mounted {
    landmarks: Option<Landmarks>,
    layer: crate::render::Bench,
    author: Author,
    view: View,
}

impl Mounted {
    pub fn new(device: &Device) -> Self {
        Self::with_shadows(device, true)
    }

    /// Opt out of casting for hosts with no useful receiver. The guest still
    /// samples the surrounding world's sunlight in either case.
    pub fn with_shadows(device: &Device, cast: bool) -> Self {
        Self {
            landmarks: None,
            layer: crate::render::Bench::mounted(device, cast),
            author: Author::default(),
            view: View {
                pulse: true,
                ..View::default()
            },
        }
    }

    /// No simulation step or GPU readback. Empty before the first accepted
    /// placement, after reset or after rejecting an invalid placement.
    pub fn landmarks(&self) -> Option<Landmarks> {
        self.landmarks
    }

    pub fn reset(&mut self) {
        self.landmarks = None;
        self.author.reset();
    }

    /// The pose is rigid, with a positive uniform world scale. Call once per
    /// observation. Reuse the layer for every lens before the next update.
    pub fn update(
        &mut self,
        queue: &Queue,
        seconds: f32,
        music: Music,
        centre: Vec3,
        orientation: glam::Quat,
        scale: f32,
    ) -> bool {
        if !orientation.is_normalized()
            || !centre.is_finite()
            || !scale.is_finite()
            || scale <= 0.
            || !seconds.is_finite()
            || seconds < 0.
        {
            self.landmarks = None;
            return false;
        }
        let pose = self.author.advance(seconds, music);
        self.upload(queue, centre, orientation, scale, pose)
    }

    /// Restore one accepted motion including response filters, then place it.
    /// Another placement can use the same motion without advancing the author.
    pub fn upload(
        &mut self,
        queue: &Queue,
        centre: Vec3,
        orientation: glam::Quat,
        scale: f32,
        pose: Motion,
    ) -> bool {
        if !orientation.is_normalized()
            || !centre.is_finite()
            || !scale.is_finite()
            || scale <= 0.
            || !self.author.restore(pose)
        {
            self.landmarks = None;
            return false;
        }
        let axes = glam::Mat3::from_quat(orientation);
        let [x, y, z] = axes.to_cols_array_2d().map(|v| [v[0], v[1], v[2], 0.]);
        let mesh = self.layer.upload(
            queue,
            &self.author.board,
            &self.view,
            [x, y, z, centre.extend(scale).to_array()],
        );
        self.landmarks = Some(Landmarks::placed(centre, axes, scale, pose, mesh));
        true
    }
    pub fn layer(&mut self) -> &mut dyn prism_world::Layer {
        &mut self.layer
    }
}
