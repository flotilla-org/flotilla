//! Contours in board units. Producers can either paint a field or submit
//! closed paths (including holes) in the same coordinate system.
mod shape;
use glam::{vec2, Vec2};
pub use shape::*;
use std::f32::consts::TAU;

#[derive(Clone, Copy, Debug)]
pub enum Symbol {
    Bloom(usize, f32),
    Heart,
    Star(usize),
    Bolt,
    Moon,
    Infinity,
}
pub const LIBRARY: [Symbol; 6] = [
    Symbol::Bloom(6, 0.59),
    Symbol::Heart,
    Symbol::Star(5),
    Symbol::Infinity,
    Symbol::Bolt,
    Symbol::Moon,
];
impl Symbol {
    pub fn name(self) -> &'static str {
        match self {
            Self::Bloom(..) => "Bloom",
            Self::Heart => "Heart",
            Self::Star(_) => "Star",
            Self::Bolt => "Bolt",
            Self::Moon => "Moon",
            Self::Infinity => "Infinity",
        }
    }
    pub fn draw(self) -> Wax {
        match self {
            Self::Bloom(n, t) => bloom(n, t),
            Self::Heart => valentine(),
            Self::Star(n) => kite(n),
            Self::Bolt => contours(&[&[
                vec2(-1., 5.),
                vec2(3.9, 5.),
                vec2(0.7, 1.),
                vec2(4., 1.),
                vec2(-2.7, -5.1),
                vec2(-0.9, -0.8),
                vec2(-4., -0.8),
            ]]),
            Self::Moon => {
                let mut w = Wax::blank();
                w.dab(Vec2::ZERO, Vec2::ZERO, 4.8, false);
                let p = vec2(2.5, 1.6);
                w.dab(p, p, 3.66, true);
                w
            }
            Self::Infinity => {
                let mut w = Wax::blank();
                let mut prev = Vec2::ZERO;
                for i in 1..=96 {
                    let a = TAU * i as f32 / 96.;
                    let p = vec2(5.45 * a.sin(), 2.24 * (2. * a).sin());
                    w.dab(prev, p, 1.15, false);
                    prev = p;
                }
                w
            }
        }
    }
}

// Even-odd scan conversion. The distance pass below gives the binary mask a bevel.
pub fn contours(paths: &[&[Vec2]]) -> Wax {
    let mut w = Wax::blank();
    let mut hits = vec![];
    for j in 0..H {
        let y = j as f32 / SCALE - HALF.y;
        hits.clear();
        for path in paths {
            for (&a, &b) in path.iter().zip(path.iter().cycle().skip(1)) {
                if (a.y > y) != (b.y > y) {
                    let x = a.x + (b.x - a.x) * (y - a.y) / (b.y - a.y);
                    hits.push((((x + HALF.x) * SCALE).ceil() as usize).min(W));
                }
            }
        }
        hits.sort_unstable();
        for &[lo, hi] in hits.as_chunks::<2>().0 {
            w.0[j * W + lo..j * W + hi].fill(-1.);
        }
    }
    distances(w)
}

// Two chamfer sweeps propagate the nearest edge into both interior and exterior.
pub fn distances(mut w: Wax) -> Wax {
    let d = &mut w.0;
    let sign: Vec<_> = d.iter().map(|x| x.is_sign_negative()).collect();
    for i in 0..d.len() {
        let boundary = (i > 0 && sign[i] != sign[i - 1])
            || (i + 1 < d.len() && sign[i] != sign[i + 1])
            || (i >= W && sign[i] != sign[i - W])
            || (i + W < d.len() && sign[i] != sign[i + W]);
        d[i] = if boundary { 0.5 / SCALE } else { 20. };
    }
    let step = 1. / SCALE;
    for _ in 0..2 {
        for i in W + 1..d.len() - 1 {
            if i % W == 0 || i % W == W - 1 {
                continue;
            }
            d[i] = d[i]
                .min(d[i - 1].min(d[i - W]) + step)
                .min(d[i - W - 1].min(d[i - W + 1]) + step * std::f32::consts::SQRT_2);
        }
        d.reverse();
    }
    for (v, inside) in d.iter_mut().zip(sign) {
        if inside {
            *v = -*v;
        }
    }
    w
}
fn bloom(petals: usize, twist: f32) -> Wax {
    let mut wax = Wax::blank();
    for i in 0..petals {
        let a = TAU * i as f32 / petals as f32;
        let mut last = Vec2::ZERO;
        for j in 1..=9 {
            let t = j as f32 / 9.;
            let p = Vec2::from_angle(a + twist * t * t) * t * 4.05;
            wax.dab(last, p, 1.45 - 0.58 * t * t, false);
            last = p;
        }
    }
    wax
}
fn valentine() -> Wax {
    let mut path = vec![];
    for i in 0..96 {
        let t = TAU * i as f32 / 96.;
        let p = vec2(
            4.6 * t.sin().powi(3),
            0.55 + 0.278
                * (13. * t.cos() - 5. * (2. * t).cos() - 2. * (3. * t).cos() - (4. * t).cos()),
        );
        path.push(p);
    }
    contours(&[&path])
}
fn kite(points: usize) -> Wax {
    let mut wax = Wax::blank();
    for i in 0..points {
        let a = TAU * i as f32 / points as f32 + TAU / 4.;
        for j in 0..18 {
            let u = j as f32 / 18.;
            let p = Vec2::from_angle(a) * 4.92;
            wax.dab(
                p * u,
                p * (u + 1. / 18.),
                0.23 + 1.98 * (1. - u).powi(2),
                false,
            );
        }
    }
    wax
}

#[derive(Clone, Copy, Debug, Default)]
pub enum Transition {
    #[default]
    Blend,
    Sweep,
    Ripple,
}

/// Allocate the radial phase table once per scene.
pub struct Morph {
    ripple: Vec<f32>,
}
impl Default for Morph {
    fn default() -> Self {
        let ripple = (0..W * H)
            .map(|i| {
                let p = vec2((i % W) as f32, (i / W) as f32) / SCALE - HALF;
                (p.length() * 1.75).sin()
            })
            .collect();

        Self { ripple }
    }
}
impl Morph {
    /// Interpolate two signed fields into a reusable brush surface.
    pub fn sample(
        &self,
        target: &mut Wax,
        from: &Wax,
        to: &Wax,
        transition: Transition,
        amount: f32,
    ) {
        let blend = amount.clamp(0., 1.);
        let (a, b) = (&from.0, &to.0);
        for (i, ((out, x), y)) in target.0.iter_mut().zip(a).zip(b).enumerate() {
            let delay = match transition {
                Transition::Blend => 0.,
                Transition::Sweep => ((i % W) as f32 / W as f32 - 0.5) * 1.6,
                Transition::Ripple => self.ripple[i] * 0.68,
            };
            let t = blend + delay * blend * (1. - blend);
            *out = (x + (y - x) * t).min(1.);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_paths_cut_holes() {
        let square = |r: f32| [vec2(-r, -r), vec2(r, -r), vec2(r, r), vec2(-r, r)];
        let field = contours(&[&square(4.), &square(1.)]);
        assert!(field.at(Vec2::ZERO) > 0.);
        assert!(field.at(vec2(2., 0.)) < 0.);
        assert!(field.at(vec2(5., 0.)) > 0.);
    }
    #[test]
    fn transitions_share_endpoints_but_take_different_paths() {
        let a = Symbol::Heart.draw();
        let b = Symbol::Bolt.draw();
        let morph = Morph::default();
        let mut result = Wax::blank();
        let mut samples = vec![];
        for mode in [Transition::Blend, Transition::Sweep, Transition::Ripple] {
            for (t, expected) in [(0., &a), (1., &b)] {
                morph.sample(&mut result, &a, &b, mode, t);
                assert!(result
                    .0
                    .iter()
                    .zip(&expected.0)
                    .all(|(x, y)| (*x - y.min(1.)).abs() < 0.00001));
            }
            morph.sample(&mut result, &a, &b, mode, 0.5);
            samples.push(result.0.iter().filter(|x| **x < 0.).count());
        }
        samples.sort();
        samples.dedup();
        assert_eq!(samples.len(), 3);
    }
}
