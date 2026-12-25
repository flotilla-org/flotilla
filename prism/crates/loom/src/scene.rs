//! The clock, the lens and the order of the layers.
use crate::{Air, Shutter, Works};
use glam::{vec3, Vec3};
use prism_world::{
    Camera, ClipRange, Composition, HdrOptics, HdrSettings, Layer, LightColors, Mesh, Renderer,
    RendererOptions, ShadowVolume, Sun, ViewRole,
};
use wgpu::*;

/// Length of the film.
pub const SECONDS: f32 = 29.;
/// Half the width of the cloth in centimetres.
pub const HALF: f32 = 80.;
/// Row of the picture being woven while the lens is in the shed.
const FIRST_PICK: f64 = 1010.;
/// Picks thrown by the time the loom stops, with the moth complete.
const PICKS: f64 = 440.;

// The loom runs at one pick in 16 seconds, winds up, and coasts to rest.
// At full speed a 60 fps frame spans a whole pick, so every frame averages
// the same motion and the machine becomes a steady blur.
const SLOW: f64 = 1. / 16.;
const FAST: f64 = 60.;
const WIND: f64 = 8.6;
const FULL: f64 = 16.6;
const COAST: f64 = 1.6;
const OPENING: f64 = 0.2875;

// The lens keeps pace with the shuttle, then brakes to rise between two
// raised ends at this X. Lifts are fixed for the pick, so the gap is known.
const PACE: f32 = 188. / 0.72 / 16.;
pub const GAP: f32 = 27.85;
const REST: f32 = 7.;

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// Fractional picks since the first, a function of film time alone.
fn picks(seconds: f32) -> f64 {
    let t = f64::from(seconds.max(0.));
    let k = (FAST / SLOW).ln() / (FULL - WIND);
    let wound = |t: f64| SLOW / k * ((k * (t - WIND)).exp() - 1.);
    let before = OPENING + SLOW * WIND + wound(FULL);
    let cruise = (PICKS - before) / FAST - COAST * 0.5;
    let brake = FULL + cruise;
    if t < WIND {
        OPENING + SLOW * t
    } else if t < FULL {
        OPENING + SLOW * WIND + wound(t)
    } else if t < brake {
        before + FAST * (t - FULL)
    } else if t < brake + COAST {
        let u = t - brake;
        before + FAST * (cruise + u - u * u / (2. * COAST))
    } else {
        PICKS
    }
}

/// Everything that moves, as the shaders read it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Moment {
    pub pick: f32,
    pub phase: f32,
    pub shed: f32,
    pub woven: f32,
    pub reed: f32,
    pub shuttle: f32,
    pub heading: f32,
    pub seconds: f32,
    /// Weight of single-thread shadows, close to the shed.
    pub fine: f32,
    /// Weight of shadows from solid parts and cloth, in wide shots.
    pub broad: f32,
    /// Dust per centimetre.
    pub haze: f32,
    pub reserved: f32,
}

impl Moment {
    pub fn at(seconds: f32) -> Self {
        let mut m = Self::thrown(picks(seconds));
        m.seconds = seconds;
        m.fine = 1. - smooth(9.6, 11., seconds);
        m.broad = smooth(11.2, 12.6, seconds);
        m.haze = 0.0052 - 0.0038 * smooth(9., 15., seconds);
        m
    }

    /// The shed opens, the shuttle crosses, and the reed beats the new weft
    /// into the cloth.
    fn thrown(picks: f64) -> Self {
        let whole = picks.floor();
        let phase = (picks - whole) as f32;
        let pick = (FIRST_PICK + whole) as f32;
        let heading = if whole % 2. == 0. { 1. } else { -1. };
        let beat = smooth(0.86, 0.94, phase) - smooth(0.94, 1., phase);
        let flight = ((phase - 0.12) / 0.72).clamp(0., 1.);
        Self {
            pick,
            phase,
            shed: smooth(0., 0.11, phase),
            woven: pick + smooth(0.89, 0.94, phase),
            reed: 13. + (0.35 - 13.) * beat,
            shuttle: heading * (-94. + 188. * flight),
            heading,
            ..bytemuck::Zeroable::zeroed()
        }
    }
}

/// Cubic Hermite through uneven keys with finite-difference tangents.
fn track<const N: usize>(keys: &[(f32, [f32; N])], t: f32) -> [f32; N] {
    let last = keys.len() - 1;
    let i = keys[1..last].iter().take_while(|(at, _)| *at <= t).count();
    let slope = |j: usize, n: usize| {
        if j == 0 || j == last {
            return 0.; // enter and leave at rest
        }
        let rise = |a: usize, b: usize| (keys[b].1[n] - keys[a].1[n]) / (keys[b].0 - keys[a].0);
        let (before, after) = (rise(j - 1, j), rise(j, j + 1));
        // Harmonic mean, so a held value never overshoots.
        if before * after <= 0. {
            0.
        } else {
            2. * before * after / (before + after)
        }
    };
    let span = keys[i + 1].0 - keys[i].0;
    let u = ((t - keys[i].0) / span).clamp(0., 1.);
    let (u2, u3) = (u * u, u * u * u);
    std::array::from_fn(|n| {
        keys[i].1[n] * (2. * u3 - 3. * u2 + 1.)
            + keys[i + 1].1[n] * (3. * u2 - 2. * u3)
            + span * (slope(i, n) * (u3 - 2. * u2 + u) + slope(i + 1, n) * (u3 - u2))
    })
}

/// The lens: eye, yaw from +X towards +Z, pitch, in centimetres and degrees.
pub fn lens(seconds: f32) -> Camera {
    let t = seconds.clamp(0., SECONDS);
    // Braking to rest covers half the distance the same time would at pace.
    let start = Moment::thrown(OPENING).shuttle - 17.;
    let brake = 2. * (GAP - start) / PACE - REST;
    let u = ((t - brake) / (REST - brake)).clamp(0., 1.);
    let along =
        start + PACE * (t.min(brake) + (REST - brake) * (u - u * u * u + 0.5 * u * u * u * u));
    let [side, y, z] = track(
        &[
            (6.6, [0., 0.7, 7.9]),
            (7.8, [0., 3.0, 7.5]),
            (9.0, [0., 11.5, 4.6]),
            (12., [-7., 24., -14.]),
            (16., [-21., 62., -50.]),
            (21., [-27., 100., -77.]),
            (26., [-GAP, 106., -79.]),
        ],
        t,
    );
    let [yaw, pitch, wide] = track(
        &[
            (6.6, [1.2, -7.7, 56.]),
            (9.0, [6., -20., 58.]),
            (12., [52., -36., 60.]),
            (16., [84., -52., 58.]),
            (21., [90., -70., 56.]),
            (26., [90., -73.5, 55.]),
        ],
        t,
    );
    // A hand-held drift that settles as the lens leaves the shed.
    let sway = vec3(0., 0.10 * (t * 0.9).sin(), 0.16 * (t * 0.6).cos()) * (1. - smooth(6., 9., t));
    let (yaw, pitch) = (yaw.to_radians(), pitch.to_radians());
    let ahead = vec3(
        yaw.cos() * pitch.cos(),
        pitch.sin(),
        yaw.sin() * pitch.cos(),
    );
    let eye = vec3(along + side, y, z) + sway;
    Camera {
        eye,
        target: eye + ahead * 24. - sway * 0.6,
        fov_y: wide.to_radians(),
    }
}

pub struct Loom {
    pub moment: Moment,
    pub camera: Camera,
    pub sun: Sun,
    works: Works,
    air: Air,
    shutter: Shutter,
    optics: HdrOptics,
    settings: HdrSettings,
    mesh: Mesh,
}

/// Device, queue and renderer for one output.
pub struct Desk<'a> {
    pub renderer: &'a mut Renderer,
    pub device: &'a Device,
    pub queue: &'a Queue,
    pub target: &'a TextureView,
    pub size: [u32; 2],
}

impl Loom {
    pub fn options() -> RendererOptions {
        RendererOptions {
            dither: true,
            host_halo: true,
            defer_effects: true,
            shadow_size: Some(4096),
            light_colors: LightColors {
                direct: [8.6, 5.5, 2.75],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    pub fn new(d: &Device) -> Self {
        let settings = HdrSettings::new(d);
        let works = Works::new(d);
        Self {
            air: Air::new(d, &works),
            shutter: Shutter::new(d),
            optics: HdrOptics::new(d, &settings),
            works,
            settings,
            mesh: Mesh::default(),
            moment: Moment::at(0.),
            camera: lens(0.),
            sun: Sun {
                bend: Default::default(),
                shaft: [0.; 4],
                direction: vec3(0.6, 0.75, -0.38).normalize(),
                time: 0.,
                speed: 0.,
            },
        }
    }

    /// Seek. The result depends on `seconds` alone.
    pub fn seek(&mut self, seconds: f32) {
        self.moment = Moment::at(seconds);
        self.sun.time = seconds;
        self.camera = lens(seconds);
    }

    /// Fraction of the frame interval the shutter stays open. Half in the
    /// shed. All of it at speed, so no part of a pick goes unseen. While the
    /// loom winds up a beat can fall inside one frame and flash, so exposures
    /// overlap there.
    pub fn shutter(seconds: f32) -> f32 {
        let overlap = smooth(12.6, 14., seconds) * (1. - smooth(16., 17.2, seconds))
            + smooth(21.6, 22.4, seconds) * (1. - smooth(23., 23.6, seconds));
        0.5 + 0.5 * smooth(8.6, 12., seconds) + 1.5 * overlap
    }

    /// Prepare the held moment. Any number of lenses can follow with [Self::draw].
    pub fn prepare(&mut self, desk: &mut Desk<'_>, e: &mut CommandEncoder) {
        let t = self.moment.seconds;
        self.works.update(desk.queue, &self.moment);
        self.settings
            .update(desk.queue, 0.37 + 0.05 * smooth(10., 18., t), 0.12, 0.65);
        desk.renderer.clip[0] = ClipRange::new(0.06, 700.);
        // Follow the lens in the shed, then widen to the whole loom.
        let far = smooth(9.5, 15., t);
        let near = vec3(lens(t).eye.x + 23., -1., 8.);
        let side = 27. * (125.0f32 / 27.).powf(far);
        desk.renderer.prepare_with_shadow(
            desk.device,
            desk.queue,
            e,
            &self.mesh,
            self.sun,
            Some(ShadowVolume {
                center: near.lerp(Vec3::new(0., -20., -35.), far),
                half: vec3(side, side, 60. + 100. * far),
            }),
        );
    }

    /// One lens on the prepared moment, without motion blur.
    pub fn draw(&mut self, desk: &mut Desk<'_>, e: &mut CommandEncoder, camera: Camera) -> bool {
        self.shutter.expose(0, 1);
        self.layered(desk, e, camera)
    }

    fn layered(&mut self, desk: &mut Desk<'_>, e: &mut CommandEncoder, camera: Camera) -> bool {
        let layout = Composition::Single {
            camera,
            original: false,
        };
        let (single, closing) = (self.shutter.single(), self.shutter.closing());
        let mut layers: Vec<&mut dyn Layer> = vec![&mut self.works, &mut self.air];
        if !single {
            layers.push(&mut self.shutter);
        }
        // Only the finished exposure passes through the optics.
        if closing {
            layers.push(&mut self.optics);
        }
        desk.renderer.compose_layered(
            desk.device,
            desk.queue,
            e,
            desk.target,
            desk.size,
            None,
            layout,
            ViewRole::Primary,
            &mut layers,
        )
    }

    /// One film frame: the mean of `samples` moments while the shutter is
    /// open, taken in linear light before bloom and exposure. Every moment
    /// has its own geometry and sun map. Submits its own work.
    pub fn film(&mut self, desk: &mut Desk<'_>, seconds: f32, fps: f32, samples: u32) {
        self.expose(desk, seconds, fps, samples, None);
    }

    /// Hold a supplied camera throughout the exposure, or follow the
    /// scripted camera at each sample. Restore the scripted midpoint on exit.
    pub fn expose(
        &mut self,
        desk: &mut Desk<'_>,
        seconds: f32,
        fps: f32,
        samples: u32,
        fixed: Option<Camera>,
    ) {
        let samples = samples.max(1);
        let open = Self::shutter(seconds) / fps;
        for i in 0..samples {
            let u = (i as f32 + 0.5) / samples as f32 - 0.5;
            self.seek((seconds + open * u).clamp(0., SECONDS));
            let mut camera = fixed.unwrap_or(self.camera);
            if samples > 1 {
                // Spread the moments over the pixel too. The plastic number
                // fills a square evenly for any count.
                let j = i as f32 + 0.5;
                let [a, b] = [0.754_877_7, 0.569_840_3].map(|g: f32| (j * g).fract() - 0.5);
                let ahead = camera.target - camera.eye;
                // At a vertical pole, target jitter would spin the view.
                let right = Vec3::Y.cross(ahead).normalize_or_zero();
                let up = ahead.cross(right).normalize_or_zero();
                let pixel = 2. * ahead.length() * (camera.fov_y * 0.5).tan() / desk.size[1] as f32;
                camera.target += (right * a + up * b) * pixel;
            }
            let mut e = desk.device.create_command_encoder(&Default::default());
            self.prepare(desk, &mut e);
            self.shutter.expose(i, samples);
            assert!(self.layered(desk, &mut e, camera));
            desk.queue.submit([e.finish()]);
        }
        self.seek(seconds);
    }
}

#[test]
fn a_throw_opens_crosses_and_beats_in_order() {
    // The reed must not swing while the shuttle is still over the cloth.
    for i in 0..1000 {
        let m = Moment::thrown(f64::from(i) / 1000.);
        let clear = m.shuttle.abs() > HALF + 8.;
        assert!(clear || (m.reed - 13.).abs() < 1e-4);
        assert!(clear || m.shed == 1.);
    }
    let (end, next) = (Moment::thrown(0.9999), Moment::thrown(1.0001));
    assert!((end.shuttle - next.shuttle).abs() < 0.1);
    assert!((end.woven - next.woven).abs() < 0.01);
    assert_eq!(next.heading, -1.);
}

#[test]
fn the_loom_winds_up_smoothly_and_stops_on_a_whole_pick() {
    let mut last = [picks(0.), picks(0.01)];
    for i in 2..3000 {
        let now = picks(i as f32 * 0.01);
        assert!(now >= last[1]);
        // The hardest acceleration is 52 picks per second squared. A jump in
        // speed of a third of a pick per second would exceed this.
        assert!((now - 2. * last[1] + last[0]).abs() < 0.0085);
        last = [last[1], now];
    }
    assert_eq!(picks(SECONDS), PICKS);
    let end = Moment::at(SECONDS);
    assert_eq!((end.phase, end.reed, end.shuttle.abs()), (0., 13., 94.));
}

#[test]
fn the_lens_rises_between_two_ends_and_misses_the_reed() {
    let mut last = lens(0.);
    for i in 1..=2900 {
        let t = i as f32 * 0.01;
        let (now, m) = (lens(t), Moment::at(t));
        assert!((now.eye - last.eye).length() < 0.35, "eye jumps at {t}");
        let turn = (now.target - now.eye)
            .normalize()
            .angle_between((last.target - last.eye).normalize());
        assert!(turn < 0.008, "lens snaps at {t}");
        let height = now.eye.y - 0.45 * now.eye.z;
        if (0. ..20.).contains(&now.eye.z) && height.abs() < 2. {
            assert!((now.eye.x - GAP).abs() < 0.02, "off the gap at {t}");
            assert_eq!((m.pick, m.shed), (FIRST_PICK as f32, 1.));
        }
        // The rail over the reed reaches y = 9.4 and 0.8 either side.
        if now.eye.y < 10. && now.eye.z > -1.5 {
            assert!(m.reed > now.eye.z + 1.5, "reed strikes the lens at {t}");
        }
        last = now;
    }
}
