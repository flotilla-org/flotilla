//! *Fathom*: one unbroken descent from the evening sky to a coil of light.
//! The director turns seconds into camera, cast, lamps and exposure. Every
//! frame is a function of time, except the school, which steps at 60 Hz by default.
use crate::{
    body,
    living::{Medusa, Thread},
    ocean::{refracted, Dice, Lamp, LAMPS},
    shoal::{Mill, Threat, Threats, STEP},
    track::{level, Track},
    Living, Medium, Ocean, Optics, Shoal,
};
use glam::{Mat3, Vec2, Vec3};
use prism_world::{
    Camera, Composition, DepthPolicy, Layer, Material, Mesh, Renderer, RendererOptions,
    ShadowVolume, Sky, Sun, Vertex, ViewRole,
};
use std::{array, f32::consts::TAU};
use wgpu::*;

pub const SECONDS: f32 = 100.;
/// The mill settles before the lens can see it.
const PREROLL: f32 = 8.;
/// The school leaves the film here.
const DISPERSED: f32 = 43.;
const PLUNGE: f32 = 8.3;
const MILL: Mill = Mill {
    centre: Vec3::new(0., -9.5, 9.),
    half: Vec3::new(6.0, 5.2, 6.0),
    hollow: 2.0,
};
const COIL: Vec3 = Vec3::new(0., -140., 80.);
const COIL_RADIUS: f32 = 8.;
const PITCH: f32 = 1.32;

/// Seconds, eye, target, vertical field of view in degrees.
type Shot = (f32, [f32; 7]);
#[rustfmt::skip]
const SHOTS: &[Shot] = &[
    (0.0,   [-0.6, 0.30, -10.0,   0.6,  0.95, 10.0,  52.]),
    (3.6,   [-0.2, 0.020, -8.9,   0.4, -0.40, 10.0,  62.]),
    (7.6,   [ 0.1, 0.00, -7.7,    0.1, -1.60, 10.0,  64.]),
    (10.4,  [ 0.3, -1.7, -6.0,    0.0, -5.00,  8.0,  62.]),
    (14.0,  [ 2.0, -5.6, -4.0,    0.0, -9.00,  9.0,  60.]),
    (17.5,  [ 2.6, -8.6, 0.2,    -0.2, -9.30, 10.0,  62.]),
    (20.0,  [ 1.4, -9.9, 5.0,    -0.6, -8.60, 12.0,  68.]),
    (23.0,  [ 0.2, -11.0, 8.4,    0.6, -3.00, 12.0,  72.]),
    (26.0,  [-0.6, -14.0, 8.4,    0.3, -6.00, 12.0,  70.]),
    (29.0,  [-2.6, -19.5, 5.2,    0.0, -9.50, 10.0,  60.]),
    (33.0,  [-4.4, -23.0, 4.0,    0.2, -10.5, 10.5,  56.]),
    (36.5,  [-4.8, -26.0, 9.0,    2.0, -21.0, 24.0,  56.]),
    (40.0,  [-2.4, -28.5, 16.0,   3.5, -28.0, 32.0,  56.]),
    (44.5,  [ 2.2, -30.0, 23.4,   3.0, -30.5, 38.0,  58.]),
    (49.0,  [ 5.6, -33.5, 30.0,   0.0, -30.0, 40.0,  60.]),
    (53.0,  [ 6.2, -43.0, 36.0,   1.0, -48.0, 46.0,  60.]),
    (57.0,  [ 3.0, -73.0, 43.0,   0.0, -86.0, 53.0,  58.]),
    (60.5,  [ 0.4, -88.0, 47.0,   0.6, -92.5, 56.0,  56.]),
    (65.0,  [-0.4, -97.0, 51.0,   2.0, -100., 60.0,  54.]),
    (69.5,  [ 0.4, -105., 56.0,   4.0, -110., 65.0,  54.]),
    (73.5,  [ 5.2, -114.5, 64.6,  9.0, -119.0, 72.0, 58.]),
    (77.5,  [ 9.4, -126.5, 77.4,  11.6, -131.5, 87.0, 62.]),
    (81.5,  [ 8.8, -136.6, 85.0,  4.6, -139.6, 84.0, 64.]),
    (85.0,  [ 4.4, -137.6, 87.6,  -1.4, -140., 79.0, 64.]),
    (89.0,  [-4.0, -133.0, 86.0,  -0.4, -140., 79.0, 58.]),
    (94.0,  [-6.2, -126.0, 75.0,   0.0, -140., 80.0, 56.]),
    (100.0, [-3.2, -121.5, 73.0,   0.0, -140., 80.0, 50.]),
];

/// Depth keys for exposure. Eyes adapt on the way down.
const EXPOSURE: &[(f32, f32)] = &[
    (0., 0.60),
    (8.0, 0.62),
    (10., 0.95),
    (20., 0.86),
    (26., 0.74),
    (33., 0.95),
    (42., 2.0),
    (52., 3.2),
    (60., 1.9),
    (84., 1.9),
    (92., 2.7),
    (100., 2.7),
];

const POD_SPAN: std::ops::Range<f32> = 30. ..58.;

/// Where each whale sleeps: position, which way its back faces, scale.
const POD: [([f32; 3], f32, f32); 7] = [
    ([6.8, -31.0, 25.0], 2.6, 1.0),
    ([-3.4, -33.5, 30.0], 0.7, 1.04),
    ([1.6, -30.0, 39.0], 3.7, 0.95),
    ([11.8, -34.5, 34.5], 1.9, 1.0),
    ([-9.0, -30.5, 40.0], 5.2, 0.93),
    ([-1.2, -29.0, 33.4], 1.4, 0.42),
    ([6.0, -35.5, 48.0], 0.2, 1.02),
];

/// Seconds, then position. Each strike crosses the school at speed.
#[rustfmt::skip]
const STRIKES: [&[(f32, [f32; 3])]; 3] = [
    &[(26.0, [-20., -14., 22.]), (28.6, [-9., -12.5, 15.]), (30.2, [-0.5, -9.5, 9.]), (31.8, [8., -8.0, 4.]), (34.2, [13., -13., 12.]), (36.6, [5., -18., 19.]), (40., [-14., -22., 30.])],
    &[(27.0, [18., -20., 24.]), (30.0, [10., -15., 16.]), (31.9, [1., -9.0, 9.5]), (33.5, [-7.5, -6.5, 5.]), (36.0, [-12., -11., 13.]), (39.0, [-3., -20., 26.]), (42., [12., -26., 38.])],
    &[(28.0, [-6., -30., -8.]), (31.0, [-3., -19., 3.]), (33.0, [0.5, -10.5, 8.5]), (34.6, [3.5, -5.5, 13.]), (37.0, [9., -9., 21.]), (41., [22., -16., 32.])],
];

/// The tail wanders down, meets the coil at its rim and winds inwards.
fn siphonophore() -> Thread {
    let spacing = 0.12;
    let rim = COIL_RADIUS * TAU / PITCH;
    let edge = COIL + COIL_RADIUS * Vec3::new(rim.cos(), 0., rim.sin());
    let inward = Vec3::new(rim.sin(), 0., -rim.cos());
    let tail = Track::new(&[
        (0., [2.4, -103., 60.]),
        (1., [4.6, -108., 64.]),
        (2., [7.4, -114.5, 67.5]),
        (3., [9.4, -121., 75.]),
        (4., [12.0, -128., 83.]),
        (5., [12.4, -134.5, 91.]),
        (6., (edge - inward * 5.6 + Vec3::Y * 1.6).to_array()),
        (7., edge.to_array()),
        (
            8.,
            (edge + inward * 3.5 + Vec3::new(-1.0, 0., -0.2)).to_array(),
        ),
    ]);
    let mut points = vec![Vec3::from(tail.at(0.))];
    let walk = |p: Vec3, points: &mut Vec<Vec3>| {
        while let Some(&last) = points.last() {
            let step = p - last;
            if step.length() < spacing {
                break;
            }
            points.push(last + step.normalize() * spacing);
        }
    };
    for i in 1..=7000 {
        walk(tail.at(i as f32 * 0.001).into(), &mut points);
    }
    let coil = (points.len() - 1) as f32 * spacing;
    let inner = 0.55 * TAU / PITCH;
    for i in 0..=60_000 {
        let a = rim + (inner - rim) * i as f32 / 60_000.;
        let r = a * PITCH / TAU;
        // The coil sags a little towards its centre.
        let sag = -0.55 * (1. - r / COIL_RADIUS).powi(2)
            + 0.40 * (3. * a).sin() * (r / COIL_RADIUS) * (1. - r / COIL_RADIUS);
        walk(COIL + Vec3::new(r * a.cos(), sag, r * a.sin()), &mut points);
    }
    Thread {
        points,
        spacing,
        coil,
    }
}

fn medusae() -> Vec<Medusa> {
    let mut dice = Dice(41);
    let tints = [
        Vec3::new(0.10, 0.52, 1.0),
        Vec3::new(0.06, 0.85, 0.92),
        Vec3::new(0.46, 0.26, 1.0),
        Vec3::new(0.95, 0.24, 0.44),
        Vec3::new(0.14, 0.40, 1.0),
    ];
    // The first three meet the lens. The rest fill the dark behind them.
    let mut all = vec![
        ([2.9, -91.0, 53.6], 0.95, [0.25, 1., -0.2], 0),
        ([-2.6, -95.5, 55.0], 0.62, [-0.35, 1., 0.1], 3),
        ([3.4, -100.6, 57.4], 0.80, [0.1, 1., 0.35], 2),
        ([-3.4, -104.0, 61.5], 1.10, [-0.2, 1., 0.3], 1),
    ];
    for i in 0..14 {
        let u = i as f32 / 14.;
        let a = i as f32 * 2.4;
        let away = 4.5 + 7.5 * dice.roll();
        let at = [
            1.5 + away * a.cos(),
            -84. - 27. * u,
            55. + 10. * u + away * a.sin().abs(),
        ];
        all.push((
            at,
            0.28 + 0.55 * dice.roll(),
            [dice.roll() - 0.5, 1.3, dice.roll() - 0.5],
            i % 5,
        ));
    }
    all.into_iter()
        .map(|(at, radius, lean, tint)| Medusa {
            at: [at[0], at[1], at[2], radius],
            lean: Vec3::from(lean).normalize().extend(dice.roll()).to_array(),
            tint: tints[tint].extend(dice.roll()).to_array(),
        })
        .collect()
}

/// Mirrors medusaCentre in living.slang.
fn medusa_centre(m: &Medusa, seconds: f32) -> Vec3 {
    let t = seconds * (0.33 + 0.12 * m.tint[3]) + m.lean[3];
    let ease = ((t.fract() - 0.05) / 0.65).clamp(0., 1.);
    let bob = (t.floor() + ease * ease * (3. - 2. * ease) - 8.) * 0.34 * m.at[3];
    Vec3::from_slice(&m.at) + Vec3::from_slice(&m.lean) * bob
}

struct Strike {
    path: Track<3>,
    span: [f32; 2],
}

impl Strike {
    fn at(&self, t: f32) -> Vec3 {
        self.path.at(t).into()
    }

    fn velocity(&self, t: f32) -> Vec3 {
        (self.at(t + 0.02) - self.at(t - 0.02)) / 0.04
    }
}

fn projected_detail(span: f32, limit: std::num::NonZeroU32) -> usize {
    // Spread eight equal morph increments over +/-20% of the selected span.
    let fraction = ((span / limit.get() as f32 - 0.8) / 0.4).clamp(0., 1.);
    (fraction * body::FINE as f32).round() as usize
}

#[test]
fn a_small_zoom_across_the_threshold_holds_the_same_shape() {
    let at = |pixels| projected_detail(pixels, std::num::NonZeroU32::new(720).unwrap());
    assert_eq!(at(719.), at(721.));
    assert_eq!(at(720.), body::FINE / 2);
    assert_eq!(at(576.), 0);
    assert_eq!(at(864.), body::FINE);
    for i in 576..864 {
        assert!((at(i as f32)..=at(i as f32) + 1).contains(&at(i as f32 + 1.)));
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub enum SchoolRate {
    #[default]
    Hz60,
    Hz30,
}

impl std::str::FromStr for SchoolRate {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "60" => Ok(Self::Hz60),
            "30" => Ok(Self::Hz30),
            _ => Err("school must be 30 or 60 Hz"),
        }
    }
}

pub struct Fathom {
    pub mesh: Mesh,
    pub sun: Sun,
    pub camera: Camera,
    pub ocean: Ocean,
    pub shoal: Shoal,
    pub medium: Medium,
    /// Optional projected length in output pixels at the midpoint of the body morph.
    /// None keeps the original director's horizontal distance rule.
    pub whale_pixels: Option<std::num::NonZeroU32>,
    pub living: Living,
    pub optics: Optics,
    shots: Track<7>,
    strikes: Vec<Strike>,
    shark: Mesh,
    whales: body::WhaleBodies,
    medusae: Vec<Medusa>,
    thread: Thread,
    lamps: Vec<Lamp>,
    diver_eye: Vec3,
    ticks: u32,
    school_interval: f32,
    detail: [usize; POD.len()],
}

impl Fathom {
    /// Renderer policy the scene was graded for.
    pub fn options() -> RendererOptions {
        RendererOptions {
            dither: true,
            host_halo: true,
            ..Default::default()
        }
    }

    /// Five storage buffers per stage, well inside the WebGPU defaults.
    pub fn limits() -> Limits {
        Limits::default()
    }

    pub fn new(d: &Device, q: &Queue, fish: u32) -> Self {
        Self::with_school(d, q, fish, SchoolRate::Hz60)
    }

    /// Choose at construction so a seek always replays the same integration.
    pub fn with_school(d: &Device, q: &Queue, fish: u32, rate: SchoolRate) -> Self {
        Self::with_school_depth(d, q, fish, rate, DepthPolicy::Forward)
    }

    /// Use the same depth policy as the renderer for all lenses in a snapshot.
    pub fn with_school_depth(
        d: &Device,
        q: &Queue,
        fish: u32,
        rate: SchoolRate,
        depth: DepthPolicy,
    ) -> Self {
        let air = Vec3::new(0.26, 0.36, 1.).normalize();
        let ocean = Ocean::with_depth(d, air, depth);
        let shared = ocean.shared().clone();
        let bodies = [0, 1, 2].map(body::sardine);
        let (medusae, thread) = (medusae(), siphonophore());
        Self {
            mesh: Mesh::with_sky(Sky::Submerged),
            sun: Sun {
                bend: Default::default(),
                shaft: [0.; 4],
                direction: refracted(air),
                time: 0.,
                speed: 0.,
            },
            camera: Camera {
                eye: Vec3::ZERO,
                target: Vec3::Z,
                fov_y: 1.,
            },
            shoal: Shoal::new(
                d,
                q,
                &shared,
                fish,
                MILL,
                [&bodies[0], &bodies[1], &bodies[2]],
            ),
            whale_pixels: None,
            medium: Medium::new(d, &shared),
            living: Living::new(d, &shared, &medusae, &thread),
            optics: Optics::new(d, &shared),
            ocean,
            shots: Track::new(SHOTS),
            strikes: STRIKES
                .iter()
                .map(|keys| Strike {
                    path: Track::new(keys),
                    span: [keys[0].0, keys[keys.len() - 1].0],
                })
                .collect(),
            shark: body::shark(),
            whales: body::WhaleBodies::default(),
            medusae,
            thread,
            lamps: Vec::new(),
            diver_eye: Vec3::ZERO,
            ticks: 0,
            school_interval: match rate {
                SchoolRate::Hz60 => STEP,
                SchoolRate::Hz30 => 2. * STEP,
            },
            detail: [0; POD.len()],
        }
    }

    /// The scripted lens. A free camera can replace [Self::camera] instead.
    pub fn lens_at(&self, seconds: f32) -> Camera {
        let s = self.shots.at(seconds);
        let mut eye = Vec3::new(s[0], s[1], s[2]);
        let mut target = Vec3::new(s[3], s[4], s[5]);
        // Hold the waterline mid-frame to a centimetre. The spline would ring.
        let float = level(&[(0., 0.26), (3.4, 0.016), (7.4, 0.)], seconds);
        eye.y = float + (eye.y - float) * level(&[(7.4, 0.), (9.6, 1.)], seconds);
        // The housing floats until it is pushed under.
        let afloat = level(&[(0., 0.6), (3.2, 1.), (7.6, 1.), (10., 0.)], seconds);
        let lift = afloat
            * self
                .ocean
                .height(Vec2::new(eye.x, eye.z + 0.11), f64::from(seconds));
        // A hand on the rig, slower and wider in the deep.
        let t = seconds;
        let hand = level(
            &[
                (0., 0.006),
                (8., 0.008),
                (12., 0.035),
                (60., 0.05),
                (100., 0.03),
            ],
            t,
        );
        let sway = Vec3::new(
            (t * 0.83).sin() + 0.5 * (t * 1.7 + 1.).sin(),
            (t * 0.67 + 2.).sin() + 0.4 * (t * 1.9).sin(),
            (t * 0.5 + 4.).sin(),
        );
        eye += sway * hand + Vec3::Y * lift;
        target += Vec3::new(sway.y, sway.z, sway.x) * hand * 1.7 + Vec3::Y * lift * 0.4;
        Camera {
            eye,
            target,
            fov_y: s[6].to_radians(),
        }
    }

    /// Pose everything for one moment. Cheap to call in any order. Only the
    /// school has memory, and it restarts when time runs backwards.
    pub fn advance(&mut self, d: &Device, q: &Queue, seconds: f32) {
        self.advance_measured(d, q, seconds, None)
    }

    /// Mark only the last simulation step due this redraw, including after
    /// a seek. Poll the dedicated meter once per redraw for delayed samples.
    pub fn advance_measured(
        &mut self,
        d: &Device,
        q: &Queue,
        seconds: f32,
        meter: Option<&mut prism_world::meter::GpuMeter>,
    ) {
        self.advance_inner(d, q, seconds, meter, false, &mut |_, _| {});
    }

    /// Time from the first due school pass through the last, including
    /// submission gaps. Returns the number of ticks dispatched. Zero leaves
    /// the meter untouched. A seek can exceed the meter's query capacity.
    pub fn advance_traced(
        &mut self,
        d: &Device,
        q: &Queue,
        seconds: f32,
        meter: &mut prism_world::meter::GpuMeter,
    ) -> u32 {
        self.advance_inner(d, q, seconds, Some(meter), true, &mut |_, _| {})
    }

    /// Sample external encounters at each due simulation step, before any view.
    /// The source receives film seconds, including negative preroll and repeated
    /// times on rewind. Supply reproducible history for deterministic seeking.
    /// Authored strikes are admitted first. Calling again at the same time
    /// neither samples inputs nor advances the school.
    pub fn advance_with_threats(
        &mut self,
        d: &Device,
        q: &Queue,
        seconds: f32,
        mut sample: impl FnMut(f32, &mut Threats),
    ) -> u32 {
        self.advance_inner(d, q, seconds, None, false, &mut sample)
    }

    fn advance_inner(
        &mut self,
        d: &Device,
        q: &Queue,
        seconds: f32,
        meter: Option<&mut prism_world::meter::GpuMeter>,
        whole: bool,
        sample: &mut dyn FnMut(f32, &mut Threats),
    ) -> u32 {
        self.camera = self.lens_at(seconds);
        self.diver_eye = self.camera.eye;
        let steps = self.school(d, q, seconds, meter, whole, sample);
        self.pose(seconds);
        self.lighting_at(seconds);
        self.light(self.diver_eye, &[]);
        self.sun.time = seconds;
        self.living.cast = crate::Cast {
            snow: seconds > PLUNGE - 0.5,
            bubbles: (seconds > PLUNGE && seconds < PLUNGE + 10.) || self.ocean.water.vent[3] > 0.,
            medusae: (55. ..85.).contains(&seconds),
            colony: seconds > 62.,
        };
        steps
    }

    fn school(
        &mut self,
        d: &Device,
        q: &Queue,
        seconds: f32,
        mut meter: Option<&mut prism_world::meter::GpuMeter>,
        whole: bool,
        sample: &mut dyn FnMut(f32, &mut Threats),
    ) -> u32 {
        let interval = self.school_interval;
        self.shoal.visible = seconds > 2. && seconds < DISPERSED;
        let clock = seconds.min(DISPERSED) + PREROLL;
        let due = (clock / interval + 0.01) as u32;
        if due < self.ticks {
            self.shoal.reset(d, q, MILL);
            self.ticks = 0;
        }
        let first = self.ticks;
        while self.ticks < due {
            let t = self.ticks as f32 * interval - PREROLL;
            let mut threats = Threats::default();
            for strike in &self.strikes {
                if t > strike.span[0] && t < strike.span[1] {
                    threats.push(Threat {
                        at: strike.at(t),
                        velocity: strike.velocity(t),
                        reach: 2.7,
                    });
                }
            }
            sample(t, &mut threats);
            let diver = (t > PLUNGE).then(|| Threat {
                at: self.lens_at(t).eye,
                velocity: Vec3::ZERO,
                reach: 1.5,
            });
            // Late in the film the survivors sink away and close ranks.
            let gone = level(&[(34., 0.), (DISPERSED, 1.)], t);
            let mill = Mill {
                centre: MILL.centre + gone * Vec3::new(-6., 3., -9.),
                ..MILL
            };
            let tick = crate::shoal::Tick {
                seconds: self.ticks as f32 * interval,
                interval,
                mill,
                threats: threats.active(),
                diver,
            };
            self.shoal.tick(
                d,
                q,
                tick,
                if whole {
                    meter.as_deref_mut().map(|m| (m, self.ticks == first))
                } else if self.ticks + 1 == due {
                    meter.take().map(|m| (m, true))
                } else {
                    None
                },
            );
            self.ticks += 1;
        }
        self.ocean.water.shoal[3] = (clock - self.ticks as f32 * interval).clamp(0., interval);
        due - first
    }

    // Preserve the film's horizontal range rule for these upright bodies.
    fn detail_at(eye: Vec3) -> [usize; POD.len()] {
        POD.map(|(at, _, _)| {
            if Vec2::new(at[0] - eye.x, at[2] - eye.z).length() < 13. {
                body::FINE
            } else {
                0
            }
        })
    }

    fn whales(&mut self, t: f32, detail: [usize; POD.len()]) {
        self.detail = detail;
        self.mesh.clear_rigid();
        if POD_SPAN.contains(&t) {
            for (i, (at, facing, scale)) in POD.into_iter().enumerate() {
                let body = self.whales.get(detail[i]);
                let i = i as f32;
                // Asleep: a slow drift, a slower turn, never quite upright.
                let turn = facing + 0.10 * (t * 0.09 + i * 2.1).sin();
                let tilt = Vec2::new((t * 0.13 + i).sin(), (t * 0.11 + i * 1.7).cos()) * 0.045
                    + Vec2::from_angle(i * 2.4) * 0.06;
                let nose = Vec3::new(tilt.x, 1., tilt.y).normalize();
                let back = Vec3::new(turn.sin(), 0., turn.cos())
                    .reject_from(nose)
                    .normalize();
                let axes = Mat3::from_cols(back.cross(nose), back, nose) * scale;
                let bob = Vec3::new(0., 0.22 * (t * 0.21 + i * 1.3).sin(), 0.);
                self.mesh
                    .place_shared_rigid(body, Vec3::from(at) + bob, axes);
            }
        }
    }

    fn pose(&mut self, t: f32) {
        // Retire sources between poses. A lens change must leave the other
        // observers' shapes alive until the whole snapshot has been drawn.
        if !POD_SPAN.contains(&t) || self.whale_pixels.is_none() {
            self.whales.end_morph();
        }
        self.whales(t, Self::detail_at(self.camera.eye));
        let m = &mut self.mesh;
        m.geometry.vertices.clear();
        m.geometry.indices.clear();
        for (i, s) in self.strikes.iter().enumerate() {
            if t < s.span[0] || t > s.span[1] {
                continue;
            }
            // Ribs follow the path the nose has already swum.
            let first = m.geometry.vertices.len() as u32;
            let speed = s.velocity(t).length().clamp(1.5, 12.);
            let rib = |z: f32| {
                let at = t + z / speed;
                let ahead = s.velocity(at).normalize_or(Vec3::Z);
                let turn = (s.velocity(at + 0.1) - s.velocity(at - 0.1)) * 5.;
                let up = (Vec3::Y * 9. + turn)
                    .reject_from(ahead)
                    .normalize_or(Vec3::Y);
                let side = up.cross(ahead);
                let slack = ((1.1 - z) / body::SHARK).clamp(0., 1.);
                let beat = (t * (4. + speed * 1.1) + z * 2.6 + i as f32 * 2.).sin();
                (
                    s.at(at) + side * (0.24 * slack * slack * beat),
                    side,
                    up,
                    ahead,
                )
            };
            const RIBS: usize = 40;
            let half = 0.62 * body::SHARK;
            let ribs: [_; RIBS + 1] =
                array::from_fn(|k| rib(half * (2. * k as f32 / RIBS as f32 - 1.)));
            let forward: [_; RIBS] =
                array::from_fn(|k| (ribs[k + 1].0 - ribs[k].0).normalize_or(ribs[k].3));
            for v in &self.shark.geometry.vertices {
                let (p, n) = (Vec3::from_slice(&v.position), Vec3::from_slice(&v.normal));
                let x = ((p.z / half + 1.) * 0.5 * RIBS as f32).clamp(0., RIBS as f32 - 0.001);
                let (a, b, f) = (ribs[x as usize], ribs[x as usize + 1], x.fract());
                let [o, side, up] = [a.0.lerp(b.0, f), a.1.lerp(b.1, f), a.2.lerp(b.2, f)];
                let ahead = forward[x as usize];
                m.push_vertex(Vertex::world(
                    o + side * p.x + up * p.y,
                    (side * n.x + up * n.y + ahead * n.z).normalize(),
                    Vec3::from_slice(&v.color),
                    v.normal[3],
                    v.color[3],
                    Material::Opaque,
                ));
            }
            m.geometry
                .indices
                .extend(self.shark.geometry.indices.iter().map(|k| k + first));
        }
    }

    fn shadow(t: f32) -> ShadowVolume {
        let pod = level(&[(33., 0.), (39., 1.)], t);
        ShadowVolume {
            center: MILL.centre.lerp(Vec3::new(2., -31., 34.), pod),
            half: Vec3::new(13., 13., 40.).lerp(Vec3::new(22., 22., 45.), pod),
        }
    }

    fn lighting_at(&mut self, t: f32) {
        let w = &mut self.ocean.water;
        let fade = level(&[(0., 0.), (1.2, 1.), (96.8, 1.), (SECONDS - 0.4, 0.)], t);
        w.clock = [t, STEP, level(EXPOSURE, t) * fade, 0.];
        w.air[3] = 1.;
        w.burst = [
            self.shots.at(PLUNGE + 0.7)[0],
            -0.3,
            self.shots.at(PLUNGE + 0.7)[2] + 0.75,
            PLUNGE + 0.25,
        ];
        // The first whale breathes out as the lens passes.
        let (nose, facing, _) = POD[0];
        w.vent = [
            nose[0] + 0.5 * facing.sin(),
            nose[1] + 0.47 * body::WHALE,
            nose[2] + 0.5 * facing.cos(),
            level(&[(38., 0.), (40., 1.), (56., 1.), (57., 0.)], t),
        ];
        let glow = level(&[(62., 0.), (68., 1.)], t);
        w.spiral = COIL.extend(glow).to_array();
        w.deep = [
            0.,
            level(&[(8., 0.25), (30., 0.55), (56., 1.)], t),
            1. - level(&[(78., 0.), (84., 1.)], t),
            t - 66.,
        ];

        let lamps = &mut self.lamps;
        lamps.clear();
        let lit = level(&[(55.5, 0.), (58.5, 1.)], t);
        if t > 55.5 && t < 84. {
            lamps.extend(self.medusae.iter().map(|m| {
                let tint = Vec3::from_slice(&m.tint) * (0.55 * m.at[3] * w.deep[2] * lit);
                Lamp {
                    at: medusa_centre(m, t).extend(0.7 * m.at[3]).to_array(),
                    glow: tint.extend(0.).to_array(),
                }
            }));
        }
        if t > 62. {
            let n = 20;
            let length = self.thread.length();
            for i in 0..n {
                let s = (i as f32 + 0.5) / n as f32 * length;
                // Mirrors signal in living.slang.
                let d = ((w.deep[3] * 8.5 - s) / 46.).rem_euclid(1.) * 46.;
                // A front the size of the lamp spacing, or lamps would snap on.
                let rise = (d / 7.).min(1.);
                let pulse = 0.5
                    + 2.2
                        * rise
                        * rise
                        * (3. - 2. * rise)
                        * (-d * 0.14).exp()
                        * (1. - (d / 46.).powi(4));
                lamps.push(Lamp {
                    at: self.thread.at(s).extend(1.5).to_array(),
                    glow: (Vec3::new(0.09, 0.42, 0.85).lerp(
                        Vec3::new(0.9, 0.36, 0.42),
                        ((s - self.thread.coil) / (length - self.thread.coil)).clamp(0., 1.),
                    ) * (0.75 * glow * pulse))
                        .extend(0.)
                        .to_array(),
                });
            }
        }
        let focus = level(
            &[
                (0., 6.),
                (12., 8.),
                (20., 3.5),
                (26., 5.),
                (32., 11.),
                (44., 7.),
                (58., 8.),
                (62., 5.),
                (75., 6.),
                (82., 3.5),
                (88., 9.),
                (94., 18.),
            ],
            t,
        );
        w.focus = [
            focus,
            0.012,
            lamps.len().min(LAMPS) as f32,
            level(&[(0., 0.10), (55., 0.13), (62., 0.20)], t),
        ];
    }

    fn light(&mut self, eye: Vec3, extra: &[Lamp]) {
        let day = level(&[(-88., 0.), (-54., 1.)], eye.y);
        let deep = level(&[(-90., 1.), (-45., 0.)], eye.y);
        let w = &mut self.ocean.water;
        w.clock[3] = day;
        w.deep[0] = deep * 1.4;
        w.sunlight = [2.9 * day, 2.35 * day, 1.75 * day, 0.80];
        let shallow = level(&[(-14., 1.), (-3., 1.7)], eye.y);
        w.ambient = [
            0.42 * shallow,
            0.44 * shallow,
            0.54 * shallow,
            level(&[(0., 0.25), (12., 0.45), (60., 0.6)], w.clock[0]),
        ];
        // Sort a copy so equidistant lamps always start in script order.
        let mut lamps = self.lamps.clone();
        lamps.extend_from_slice(extra);
        w.focus[2] = lamps.len().min(LAMPS) as f32;
        let reach = |l: &Lamp| Vec3::from_slice(&l.at).distance(eye);
        lamps.sort_by(|a, b| reach(a).total_cmp(&reach(b)));
        // The last ones kept fade with the distance of the first one dropped.
        let limit = lamps.get(LAMPS).map_or(f32::INFINITY, reach);
        lamps.truncate(LAMPS);
        for l in &mut lamps {
            let k = if limit.is_finite() {
                ((limit - reach(l)) / (0.25 * limit)).clamp(0., 1.)
            } else {
                1.
            };
            l.glow = l.glow.map(|x| x * k);
        }
        w.lamps = [Lamp::default(); LAMPS];
        w.lamps[..lamps.len()].copy_from_slice(&lamps);
    }

    /// Hold this instant for any number of observers, in any order. The
    /// scripted diver remains the school's only human threat.
    pub fn views<'a>(
        &'a mut self,
        renderer: &'a mut Renderer,
        d: &'a Device,
        q: &'a Queue,
    ) -> Views<'a> {
        Views {
            water: self.ocean.water,
            detail: self.detail,
            scene: self,
            renderer,
            d,
            q,
            first: true,
            guest: None,
            lights: Vec::new(),
        }
    }

    /// Include an independently prepared layer in all lenses of this snapshot.
    /// The renderer samples it once and shares depth
    /// and lighting. Fathom still supplies the sky, medium and final optics.
    /// The caller owns the layer's animation clock and temporal resets.
    pub fn views_with_layer<'a>(
        &'a mut self,
        renderer: &'a mut Renderer,
        d: &'a Device,
        q: &'a Queue,
        layer: &'a mut dyn Layer,
    ) -> Views<'a> {
        let mut views = self.views(renderer, d, q);
        views.guest = Some(layer);
        views
    }

    /// Encode the lens at [Self::camera] into `target`.
    pub fn compose(
        &mut self,
        renderer: &mut Renderer,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        target: &TextureView,
        size: [u32; 2],
    ) -> bool {
        let camera = self.camera;
        self.views(renderer, d, q)
            .draw(e, target, size, camera, ViewRole::Primary)
    }
}

/// A serial set of lenses over a single simulation snapshot.
pub struct Views<'a> {
    guest: Option<&'a mut dyn Layer>,
    lights: Vec<Lamp>,
    scene: &'a mut Fathom,
    renderer: &'a mut Renderer,
    d: &'a Device,
    q: &'a Queue,
    first: bool,
    water: crate::Water,
    detail: [usize; POD.len()],
}

impl Drop for Views<'_> {
    fn drop(&mut self) {
        self.scene.ocean.water = self.water;
        if self.scene.detail != self.detail {
            self.scene.whales(self.scene.sun.time, self.detail);
        }
    }
}

impl Views<'_> {
    /// Add a point emitter before the first lens. Its position and softening
    /// radius are in metres. Linear RGB joins the same per-eye selection
    /// and extinction as the director's cast. Contributions expire on drop.
    /// Returns false for invalid input, a full guest budget or a frozen shot.
    pub fn add_light(&mut self, position: Vec3, radius: f32, rgb: Vec3) -> bool {
        if !self.first
            || self.lights.len() >= LAMPS
            || !position.is_finite()
            || !radius.is_finite()
            || radius <= 0.
            || !rgb.is_finite()
            || rgb.min_element() < 0.
            || rgb.max_element() == 0.
        {
            return false;
        }
        self.lights.push(Lamp {
            at: position.extend(radius).to_array(),
            glow: rgb.extend(0.).to_array(),
        });
        true
    }

    /// Lighting selected for the last successful draw.
    pub fn water(&self) -> &crate::Water {
        &self.scene.ocean.water
    }

    /// Stock scene triangles including the selected whale bodies.
    pub fn triangle_count(&self) -> usize {
        self.scene.mesh.triangle_count()
    }

    /// Submit the encoder before drawing the next lens. A zero-sized
    /// destination skips its turn without consuming the first preparation.
    pub fn draw(
        &mut self,
        e: &mut CommandEncoder,
        target: &TextureView,
        size: [u32; 2],
        camera: Camera,
        role: ViewRole,
    ) -> bool {
        if size.contains(&0) {
            return false;
        }
        let prepare = std::mem::take(&mut self.first);
        let scene = &mut *self.scene;
        let t = scene.sun.time;
        if self.lights.is_empty() && camera.eye == scene.diver_eye {
            scene.ocean.water = self.water;
        } else {
            scene.light(camera.eye, &self.lights);
        }
        // Prepare with the director's cast before the first observer
        // selects a visible mesh, even when that observer is off script.
        if prepare {
            self.renderer.prepare_with_shadow(
                self.d,
                self.q,
                e,
                &scene.mesh,
                scene.sun,
                Some(Fathom::shadow(t)),
            );
        }
        if POD_SPAN.contains(&t) {
            let detail = match scene.whale_pixels {
                None => Fathom::detail_at(camera.eye),
                Some(limit) => POD.map(|(at, _, scale)| {
                    projected_detail(
                        camera.projected_span(Vec3::from(at), body::WHALE * scale, size[1]),
                        limit,
                    )
                }),
            };
            if detail != scene.detail {
                scene.whales(t, detail);
                self.renderer.select_rigid_detail(self.d, &scene.mesh);
            }
        }
        let mut compose = |layers: &mut [&mut dyn Layer]| {
            self.renderer.compose_layered(
                self.d,
                self.q,
                e,
                target,
                size,
                None,
                Composition::Single {
                    camera,
                    original: false,
                },
                role,
                layers,
            )
        };
        let [ocean, school, medium, living, optics]: [&mut dyn Layer; 5] = [
            &mut scene.ocean,
            &mut scene.shoal,
            &mut scene.medium,
            &mut scene.living,
            &mut scene.optics,
        ];
        match self.guest.as_deref_mut() {
            Some(guest) => compose(&mut [ocean, school, guest, medium, living, optics]),
            None => compose(&mut [ocean, school, medium, living, optics]),
        }
    }
}

#[test]
fn the_thread_is_even_and_ends_inside_the_coil() {
    let thread = siphonophore();
    for w in thread.points.windows(2) {
        assert!((w[0].distance(w[1]) - thread.spacing).abs() < 1e-3);
    }
    for (i, w) in thread.points.windows(3).enumerate() {
        let straight = (w[1] - w[0]).dot(w[2] - w[1]) / thread.spacing.powi(2);
        assert!(
            straight > 0.8,
            "kink at {} m of {}, coil {}: {straight}",
            i as f32 * thread.spacing,
            thread.length(),
            thread.coil
        );
    }
    assert!(thread.length() > 150. && thread.length() < 260.);
    assert!((thread.at(thread.coil) - COIL).length() < COIL_RADIUS + 0.3);
    assert!(thread.points.last().unwrap().distance(COIL) < 1.6);
}

#[test]
fn the_lens_clears_every_whale() {
    let shots = Track::new(SHOTS);
    for i in 0..2500 {
        let s = shots.at(33. + i as f32 * 0.01);
        for (at, _, scale) in POD {
            let d = Vec2::new(s[0] - at[0], s[2] - at[2]).length();
            let within = (s[1] - at[1]).abs() < 0.6 * body::WHALE * scale;
            assert!(
                !within || d > 2.6 * scale,
                "{} s: {d} m",
                33. + i as f32 * 0.01
            );
        }
    }
}

#[test]
fn the_lens_follows_the_thread_closely() {
    let (thread, shots) = (siphonophore(), Track::new(SHOTS));
    for i in 0..=8 {
        let t = 71. + i as f32;
        let s = shots.at(t);
        let near = thread
            .points
            .iter()
            .map(|p| p.distance(Vec3::new(s[0], s[1], s[2])))
            .fold(f32::INFINITY, f32::min);
        assert!((0.7..5.5).contains(&near), "{t} s: {near} m");
    }
}

#[cfg(test)]
mod pod_test;
