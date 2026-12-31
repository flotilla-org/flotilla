use crate::shape::Wax;
use glam::{vec2, Vec2};
use std::collections::BTreeMap;

pub const STEP: f32 = 0.625;
pub const WIDTH: i32 = 48;
pub const HEIGHT: i32 = 40;
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Id(pub i32, pub i32, pub i32, pub i32);
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u32)]
pub enum Kind {
    Vertical = 1,
    Horizontal = 2,
    Dial = 3,
    Switch = 4,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part {
    pub centre: Vec2,
    pub half: Vec2,
    pub kind: Kind,
    pub seed: u32,
}
pub type Layout = BTreeMap<Id, Part>;
fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb352d);
    x ^= x >> 15;
    x.wrapping_mul(0x846ca68b)
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Fill {
    #[default]
    Mixed,
    Mosaic,
    Reeds,
}
pub fn fit(wax: &Wax) -> Layout {
    populate(wax, Fill::Mixed)
}
pub fn populate(wax: &Wax, fill: Fill) -> Layout {
    let mut out = Layout::new();
    for i in -3..3 {
        for j in -2..2 {
            split(wax, &mut out, fill, Id(i * 4, j * 4, 4, 4));
        }
    }
    out
}
pub fn refit(out: &mut Layout, wax: &Wax, a: Vec2, b: Vec2, r: f32) {
    // A distance change can alter a fit only within the clearance of the stroke.
    let lo = a.min(b) - r - 0.17;
    let hi = a.max(b) + r + 0.17;
    for i in -3..3 {
        for j in -2..2 {
            let min = vec2(i as f32, j as f32) * 4. * STEP;
            if (min - hi).max_element() > 0. || (lo - min - 4. * STEP).max_element() > 0. {
                continue;
            }
            out.retain(|id, _| id.0.div_euclid(4) != i || id.1.div_euclid(4) != j);
            split(wax, out, Fill::Mixed, Id(i * 4, j * 4, 4, 4));
        }
    }
}
fn split(wax: &Wax, out: &mut Layout, fill: Fill, id: Id) {
    partition(&Surface::Drawing(wax), out, fill, id)
}

// Start from the authored seats. Subdivide only vacant space, once per
// flight. The board can grow through this pattern in either direction.
enum Surface<'a> {
    Drawing(&'a Wax),
    Flight {
        reserved: Option<&'a Layout>,
        targets: &'a [(&'a Wax, f32)],
    },
}
pub fn atlas(home: &Layout, fill: Option<Fill>, targets: &[(&Wax, f32)]) -> Layout {
    let surface = Surface::Flight {
        reserved: fill.is_none().then_some(home),
        targets,
    };
    let mut out = if fill.is_none() {
        home.clone()
    } else {
        Layout::new()
    };
    for i in -WIDTH / 8..WIDTH / 8 {
        for j in -HEIGHT / 8..HEIGHT / 8 {
            let style = fill.unwrap_or_else(|| match hash((i.abs() * 31 + j + 10) as u32) % 6 {
                0 => Fill::Mosaic,
                1 => Fill::Reeds,
                _ => Fill::Mixed,
            });
            partition(&surface, &mut out, style, Id(i * 4, j * 4, 4, 4));
        }
    }
    out
}
fn vacant(layout: &Layout, Id(x, y, w, h): Id) -> bool {
    !layout
        .keys()
        .any(|&Id(a, b, c, d)| x < a + c && a < x + w && y < b + d && b < y + h)
}

// Returning controls have priority once supported. Keep other occupied
// seats until they collide or lose support, avoiding transient replacements.
pub fn restoring(wax: &Wax, current: &Layout, home: &Layout) -> Layout {
    let mut ready = Layout::new();
    for (&id, &part) in home.iter().chain(current) {
        if vacant(&ready, id) && clearance(wax, 1., id) > 0.14 {
            ready.insert(id, part);
        }
    }
    ready
}
fn partition(wax: &Surface, out: &mut Layout, fill: Fill, id: Id) {
    let Id(x, y, w, h) = id;
    let half = vec2(w as f32, h as f32) * STEP * 0.5;
    let centre = vec2(x as f32, y as f32) * STEP + half;
    let seed = hash((x.max(-x - w) + 32 * (y + 8) + 512 * w + 4096 * h) as u32);
    let room = (centre.abs() - half).max(Vec2::ZERO).length() > 1.23;
    // The distance at a sample must cover the half-diagonal to the next sample.
    let fits = room
        && match wax {
            Surface::Drawing(field) => (0..=w * 4).all(|i| {
                (0..=h * 4)
                    .all(|j| field.at(centre - half + vec2(i as f32, j as f32) * STEP / 4.) < -0.14)
            }),
            Surface::Flight { reserved, targets } => {
                // Large seats need room on at least one destination. Split
                // contour crossings into smaller keys before the journey.
                reserved.is_none_or(|layout| vacant(layout, id))
                    && (w * h == 1
                        || targets
                            .iter()
                            .any(|&(field, scale)| clearance(field, scale, id) > 0.31))
            }
        };
    let accept = match fill {
        Fill::Mixed => (w * h <= 8 && !seed.is_multiple_of(5)) || seed.is_multiple_of(7),
        Fill::Mosaic => false,
        Fill::Reeds => w == 1,
    };
    if fits && (w * h == 1 || accept) {
        let kind = if h > w {
            Kind::Vertical
        } else if w > h {
            Kind::Horizontal
        } else if w > 1 || seed.is_multiple_of(3) {
            Kind::Dial
        } else {
            Kind::Switch
        };
        out.insert(
            id,
            Part {
                centre,
                half,
                kind,
                seed,
            },
        );
    } else if w + h > 2 {
        let horiz = if fill == Fill::Reeds {
            w > 1
        } else {
            w > h || (w == h && seed & 1 == 0)
        };
        let (a, b) = if horiz { (w / 2, h) } else { (w, h / 2) };
        partition(wax, out, fill, Id(x, y, a, b));
        partition(wax, out, fill, Id(x + w - a, y + h - b, a, b));
    }
}

// Signed clearance of the whole seat. Stop early far outside the silhouette.
pub fn clearance(wax: &Wax, extent: f32, id: Id) -> f32 {
    let Id(x, y, w, h) = id;
    let mut margin = f32::INFINITY;
    for i in 0..=w * 4 {
        for j in 0..=h * 4 {
            let q = vec2((4 * x + i) as f32, (4 * y + j) as f32) * (STEP * 0.25 / extent);
            margin = margin.min(-wax.at(q) * extent);
            if margin < -0.22 {
                return margin;
            }
        }
    }
    margin
}
