//! Morph in board coordinates, then move the entire instrument through world space.
use crate::{
    instrument::Instrument,
    layout::{atlas, clearance, Fill, Layout},
    shape::*,
};
use glam::{vec2, Vec2, Vec3};
use std::f32::consts::TAU;

#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub offset: Vec2,
    pub axis: Vec2,
    pub tint: Vec3,
    pub extent: f32,
    pub zoom: f32,
}
impl Default for Pose {
    fn default() -> Self {
        Self {
            offset: Vec2::ZERO,
            axis: Vec2::X,
            tint: Vec3::ZERO,
            extent: 1.,
            zoom: 1.,
        }
    }
}
impl Pose {
    pub fn local(&self, p: Vec2) -> Vec2 {
        let q = p - self.offset;
        vec2(q.dot(self.axis), self.axis.perp_dot(q)) / self.axis.length_squared()
    }
    pub fn scale(&self) -> f32 {
        self.axis.length()
    }
}

pub use prism_outlines::Transition;
pub const RESPONSE: Vec3 = Vec3::new(0.42, 0.56, 0.8);
const SIZES: [f32; 4] = [1., 1.86, 0.59, 1.68];
pub struct Flight {
    home: Wax,
    original: Layout,
    seats: [Layout; 4],
    pub transition: Option<Transition>,
    pub fill: Option<Fill>,
    pub symbols: [Symbol; 3],
    morph: Morph,
    fields: [Wax; 4],
}
impl Flight {
    pub fn new(s: &Instrument, seed: u32) -> Self {
        let symbols = if seed.is_multiple_of(2) {
            [
                Symbol::Bloom(6 + (seed % 4) as usize, 0.59),
                Symbol::Heart,
                Symbol::Star(5 + (seed % 3) as usize),
            ]
        } else {
            [Symbol::Infinity, Symbol::Bolt, Symbol::Moon]
        };
        let [b, c, d] = symbols.map(Symbol::draw);
        // Outside the brush band we need the full distance to the next silhouette.
        // Keep *all* measured samples, including those used for the home layout.
        let mut home_field = distances(s.wax.clone());
        for (v, &original) in home_field.0.iter_mut().zip(&s.wax.0) {
            if original < 1. {
                *v = original;
            }
        }
        let fields = [home_field, distances(b), c, distances(d)];
        let targets = [(&fields[1], SIZES[1]), (&fields[3], SIZES[3])];
        Self {
            home: s.wax.clone(),
            original: s.layout.clone(),
            seats: [
                None,
                Some(Fill::Mixed),
                Some(Fill::Mosaic),
                Some(Fill::Reeds),
            ]
            .map(|style| atlas(&s.layout, style, &targets)),
            fields,
            symbols,
            morph: Morph::default(),
            transition: None,
            fill: None,
        }
    }
    pub fn sample(&self, s: &mut Instrument, seconds: f32, bands: Vec3) -> Pose {
        let beat = seconds.rem_euclid(12.) / 3.;
        let n = (beat as usize).min(3);
        let transition = self.transition.unwrap_or(match n {
            1 => Transition::Sweep,
            2 => Transition::Ripple,
            _ => Transition::Blend,
        });
        let seats = &self.seats[match self.fill {
            None => 0,
            Some(Fill::Mixed) => 1,
            Some(Fill::Mosaic) => 2,
            Some(Fill::Reeds) => 3,
        }];
        let u = ((beat.fract() - 0.23) / 0.67).clamp(0., 1.);
        let blend = u * u * (3. - 2. * u);
        let next = (n + 1) % 4;
        self.morph.sample(
            &mut s.wax,
            &self.fields[n],
            &self.fields[next],
            transition,
            blend,
        );
        // Pull back before expansion. Follow contraction in closer after the
        // outer seats have had time to melt away.
        let smooth = |x: f32| {
            let x = x.clamp(0., 1.);
            x * x * (3. - 2. * x)
        };
        let phase = beat.fract();

        let from = SIZES[n];
        let to = SIZES[next];
        let expanding = to > from;
        let growth = smooth((phase - if expanding { 0.31 } else { 0.13 }) / 0.58);
        let extent = from + (to - from) * growth;
        // Let bass expose another sliver of mechanism on the two large forms.

        // Dilation is monotonic even in the notches of a curled petal.
        // Scaling radially here could evict a seat on a rising bass transient.
        let swell = 0.19 * bands.x * smooth((extent - 1.) / 0.6) / extent;
        if swell > 0. {
            for d in &mut s.wax.0 {
                *d -= swell;
            }
        }
        let zooms = [
            0.90,
            if matches!(self.symbols[0], Symbol::Infinity) {
                1.89
            } else {
                1.76
            },
            0.63,
            1.56,
        ];
        let camera = smooth((phase - if expanding { 0.04 } else { 0.35 }) / 0.57);
        let zoom = zooms[n] + (zooms[next] - zooms[n]) * camera;
        s.layout.clear();
        s.growth.clear();
        for (&id, &part) in seats {
            let distance = clearance(&s.wax, extent, id);
            let life = if self.original.contains_key(&id) {
                smooth((distance + 0.18) / 0.32)
            } else {
                smooth((distance - 0.14) / 0.32)
            };
            if life > 0.025 {
                s.layout.insert(id, part);
                s.growth.insert(id, life);
            }
        }

        s.revision += 1;
        s.bands = bands * RESPONSE;
        let t = beat * TAU / 4.;
        let turn = TAU * (n as f32 + blend) * 0.5 + 0.22 * (2. * t).sin() + 0.13 * bands.y;
        let size = 0.93 + 0.06 * bands.x;
        let colours = [
            Vec3::new(0.004, 0.085, 0.108),
            Vec3::new(0.025, 0.065, 0.28),
            Vec3::new(0.36, 0.009, 0.044),
            Vec3::new(0.105, 0.024, 0.23),
        ];
        Pose {
            extent,
            zoom,
            offset: vec2(2.1 * t.sin(), 0.34 * (2. * t).sin()),
            axis: Vec2::from_angle(turn) * size * (1. - 0.12 * turn.sin().abs()),
            tint: colours[n].lerp(colours[next], blend),
        }
    }
    pub fn restore(self, s: &mut Instrument) {
        s.wax = self.home;
        s.growth.clear();
        s.layout = self.original;
        s.revision += 1;
        s.bands = Vec3::ZERO;
        s.selected = s.selected.filter(|k| s.layout.contains_key(k));
    }
}
