use glam::{vec2, Vec2};

pub const W: usize = 1024;
pub const H: usize = 768;
pub const SCALE: f32 = 64.;
pub const HALF: Vec2 = vec2(8., 6.);
pub type Stroke = (Vec<Vec2>, f32, bool);

#[derive(Clone)]
pub struct Wax(pub Vec<f32>);
impl Wax {
    pub fn blank() -> Self {
        Self(vec![1.; W * H])
    }
    pub fn at(&self, p: Vec2) -> f32 {
        let i = ((p + HALF) * SCALE).round().as_usizevec2();
        if i.x >= W || i.y >= H {
            1.
        } else {
            self.0[i.y * W + i.x]
        }
    }
    // Truncate away from the rim. Each gesture touches only a narrow strip.
    pub fn dab(&mut self, a: Vec2, b: Vec2, r: f32, cut: bool) {
        let (lo, hi) = dab_bounds(a, b, r);
        let v = b - a;
        let inv = v.length_squared().max(1e-8).recip();
        for j in lo.y..hi.y {
            for i in lo.x..hi.x {
                let p = vec2(i as f32, j as f32) / SCALE - HALF;
                let q = p - a;
                let d = (q - v * (q.dot(v) * inv).clamp(0., 1.)).length() - r;
                let x = &mut self.0[j * W + i];
                *x = if cut {
                    x.max(-d)
                } else {
                    x.min(d.max((p.abs() - HALF + 0.35).max_element()))
                };
            }
        }
    }
    pub fn apply(&mut self, (path, r, cut): &Stroke) {
        let Some(&first) = path.first() else {
            return;
        };
        let mut last = first;
        for &p in path {
            self.dab(last, p, *r, *cut);
            last = p;
        }
    }
}

// Replay can retract overlapping cuts and additions. Record only the
// rectangle a dab can change, then restore in reverse order.
fn dab_bounds(a: Vec2, b: Vec2, r: f32) -> (glam::USizeVec2, glam::USizeVec2) {
    let lo = ((a.min(b) + HALF - r - 1.) * SCALE).as_usizevec2();
    let hi = ((a.max(b) + HALF + r + 1.) * SCALE).as_usizevec2();

    let limit = glam::USizeVec2::new(W, H);
    (lo.min(limit), hi.min(limit))
}

pub struct Patch {
    start: glam::USizeVec2,
    width: usize,
    values: Vec<f32>,
}
impl Wax {
    /// Capture a bounded group of overlapping dabs before painting it.
    pub fn snapshot(&self, a: Vec2, b: Vec2, r: f32) -> Patch {
        let (lo, hi) = dab_bounds(a, b, r);
        let width = hi.x.saturating_sub(lo.x);
        let mut values = Vec::with_capacity(width * hi.y.saturating_sub(lo.y));
        for y in lo.y..hi.y {
            let i = y * W + lo.x;
            values.extend_from_slice(&self.0[i..i + width]);
        }
        Patch {
            start: lo,
            width,
            values,
        }
    }
}
impl Patch {
    pub fn restore(self, wax: &mut Wax) {
        for (offset, row) in self.values.chunks(self.width.max(1)).enumerate() {
            let i = (self.start.y + offset) * W + self.start.x;
            wax.0[i..i + self.width].copy_from_slice(row);
        }
    }
}
