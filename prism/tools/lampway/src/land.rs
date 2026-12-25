//! Hillside, road, masonry and planting, built once from the course.
use crate::course::{Course, Frame, Works, HALF, LEAD, SUN_YAW};
use glam::{vec2, vec3, Vec2, Vec3};
use prism_world::{picture::UvStream, Vertex};

/// Kinds of surface, in position.w. The shader has the same list.
pub mod kind {
    pub const ROAD: f32 = 0.;
    pub const EARTH: f32 = 1.;
    pub const STONE: f32 = 2.;
    pub const IRON: f32 = 3.;
    pub const WOOD: f32 = 4.;
    pub const CLOTH: f32 = 5.;
    pub const LEAF: f32 = 6.;
    /// Colour.w is the lamp's index.
    pub const GLASS: f32 = 7.;
    pub const SKIN: f32 = 8.;
    pub const WATER: f32 = 9.;
    pub const WINDOW: f32 = 10.;
    /// Colour carries the place in the picture, a shade, and which house.
    pub const FACADE: f32 = 12.;
    pub const BRASS: f32 = 11.;
    /// Linear stone colour and shade. The wall coordinates are separate.
    pub const MASONRY: f32 = 13.;
}

/// Height of a course and length of a stone in dressed masonry, in metres. The
/// shader has the same two numbers. Walls are built in whole courses.
const COURSE: f32 = 0.24;
const BRICK: f32 = 0.52;

/// Linear base colours for dressed stone.
mod rock {
    use glam::{vec3, Vec3};

    pub const GREY: Vec3 = vec3(0.30, 0.285, 0.26);
    pub const PALE: Vec3 = vec3(0.40, 0.375, 0.33);
    pub const SLATE: Vec3 = vec3(0.075, 0.07, 0.08);
}

/// Where the pattern of a dressed block starts, so that it runs on from one
/// block into the next.
struct Lay {
    /// Metres along the wall at both ends. `None` lets the pattern run round a
    /// free-standing block, in whole stones.
    along: Option<[f32; 2]>,
    /// Heights of the bottom and top on the wall's own scale.
    up: [f32; 2],
    /// The side that people see, 1 or -1 along the first axis.
    near: f32,
}

pub fn hash(mut x: u32) -> f32 {
    x = (x ^ (x >> 16)).wrapping_mul(0x7feb_352d);
    x = (x ^ (x >> 15)).wrapping_mul(0x846c_a68b);
    ((x ^ (x >> 16)) >> 8) as f32 / 16_777_216.
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

pub fn noise(p: Vec2) -> f32 {
    let i = p.floor();
    let f = p - i;
    let f = f * f * (Vec2::splat(3.) - 2. * f);
    let h = |x: f32, y: f32| {
        let (x, y) = ((i.x + x) as i32 as u32, (i.y + y) as i32 as u32);
        hash(x.wrapping_mul(0x9e37_79b9) ^ y.wrapping_mul(0x85eb_ca6b))
    };
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    mix(
        mix(h(0., 0.), h(1., 0.), f.x),
        mix(h(0., 1.), h(1., 1.), f.x),
        f.y,
    ) - 0.5
}

fn fbm(p: Vec2) -> f32 {
    noise(p) + 0.5 * noise(p * 2.03 + 7.1) + 0.25 * noise(p * 4.1 + 3.7) + 0.125 * noise(p * 8.3)
}

/// Triangles in the renderer's vertex format. normal.w is the slope of the
/// land's own horizon towards the sunset, so its shadow moves as the sun sets.
#[derive(Default, Clone)]
pub struct Shape {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

impl Shape {
    pub fn clear(&mut self) {
        self.vertices.clear();
        self.indices.clear();
    }

    pub fn vertex(&mut self, p: Vec3, kind: f32, n: Vec3, color: Vec3, extra: f32) -> u32 {
        self.vertices.push(Vertex {
            position: p.extend(kind).to_array(),
            normal: n.extend(-1.).to_array(),
            color: color.extend(extra).to_array(),
        });
        self.vertices.len() as u32 - 1
    }

    pub fn quad(&mut self, p: [Vec3; 4], kind: f32, color: Vec3, extra: f32) {
        let n = (p[1] - p[0]).cross(p[3] - p[0]).normalize_or(Vec3::Y);
        let i = p.map(|p| self.vertex(p, kind, n, color, extra));
        self.indices.extend([i[0], i[1], i[2], i[0], i[2], i[3]]);
    }

    /// A box from its centre and three half axes.
    pub fn block(&mut self, c: Vec3, [x, y, z]: [Vec3; 3], kind: f32, color: Vec3, extra: f32) {
        for (a, b, n) in [(y, z, x), (z, x, y), (x, y, z)] {
            self.quad(
                [c + n - a - b, c + n + a - b, c + n + a + b, c + n - a + b],
                kind,
                color,
                extra,
            );
            self.quad(
                [c - n - a - b, c - n - a + b, c - n + a + b, c - n + a - b],
                kind,
                color,
                extra,
            );
        }
    }
}

struct Walls<'a> {
    shape: &'a mut Shape,
    uv: UvStream,
    tint: Vec3,
}

impl Walls<'_> {
    /// A quad of dressed stone, with a place on the wall for each corner.
    fn dressed(&mut self, p: [Vec3; 4], at: [[f32; 2]; 4], shade: f32, rock: Vec3) {
        let n = (p[1] - p[0]).cross(p[3] - p[0]).normalize_or(Vec3::Y);
        let mut i = [0; 4];
        for k in 0..4 {
            i[k] = self
                .shape
                .vertex(p[k], kind::MASONRY, n, self.tint * rock, shade);
            self.uv.push(i[k], at[k]);
        }
        self.shape
            .indices
            .extend([i[0], i[1], i[2], i[0], i[2], i[3]]);
    }

    /// A box of dressed stone: across the wall, up it, and along it.
    fn masonry(&mut self, c: Vec3, half: [Vec3; 3], lay: &Lay, shade: f32, rock: Vec3) {
        let [wide, _, long] = half.map(|h| 2. * h.length());
        let [low, high] = lay.up;
        let courses = (wide / COURSE).round().max(1.) * COURSE;
        let place = |face: usize, sign: f32, corner: [f32; 3]| {
            let v = if corner[1] < 0. { low } else { high };
            // From 0 to 1 away from the side that is seen, and along the wall.
            let back = 0.5 - 0.5 * corner[0] * lay.near;
            let on = 0.5 + 0.5 * corner[2];
            // Tops and undersides carry on over the edge.
            let v = if face == 1 {
                v + sign * back * courses
            } else {
                v
            };
            let u = match lay.along {
                Some([a, b]) if face == 2 => (if sign > 0. { b } else { a }) + sign * back * wide,
                Some([a, b]) => a + (b - a) * on,
                None => {
                    let round = 2. * (wide + long);
                    let whole = (round / BRICK).round().max(1.) * BRICK / round;
                    whole
                        * match (face, sign > 0.) {
                            (2, true) => long + back * wide,
                            (2, false) => 2. * long + wide + (1. - back) * wide,
                            (0, _) if sign * lay.near < 0. => long + wide + (1. - on) * long,
                            _ => on * long,
                        }
                }
            };
            [u, v]
        };
        for face in 0..3 {
            let (a, b) = ((face + 1) % 3, (face + 2) % 3);
            for sign in [1.0f32, -1.] {
                let turn = if sign > 0. {
                    [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)]
                } else {
                    [(-1., -1.), (-1., 1.), (1., 1.), (1., -1.)]
                };
                let corners = turn.map(|(i, j)| {
                    let mut k = [0.0f32; 3];
                    (k[face], k[a], k[b]) = (sign, i, j);
                    k
                });
                self.dressed(
                    corners.map(|k| c + half[0] * k[0] + half[1] * k[1] + half[2] * k[2]),
                    corners.map(|k| place(face, sign, k)),
                    shade,
                    rock,
                );
            }
        }
    }
}

impl Shape {
    /// A round tube through points, closed at both ends.
    pub fn tube(&mut self, line: &[(Vec3, f32)], sides: u32, kind: f32, color: Vec3, extra: f32) {
        let base = self.vertices.len() as u32;
        let mut across = Vec3::ZERO;
        for (i, &(p, r)) in line.iter().enumerate() {
            let a = line[i.saturating_sub(1)].0;
            let b = line[(i + 1).min(line.len() - 1)].0;
            let along = (b - a).normalize_or(Vec3::Y);
            if i == 0 {
                across = along.any_orthonormal_vector();
            }
            across =
                (across - along * across.dot(along)).normalize_or(along.any_orthonormal_vector());
            let other = along.cross(across);
            for j in 0..sides {
                let (s, c) = (j as f32 / sides as f32 * std::f32::consts::TAU).sin_cos();
                let n = across * c + other * s;
                self.vertex(p + n * r, kind, n, color, extra);
            }
        }
        for i in 0..line.len() as u32 - 1 {
            for j in 0..sides {
                let k = (j + 1) % sides;
                let [a, b, c, d] = [
                    i * sides + j,
                    i * sides + k,
                    (i + 1) * sides + k,
                    (i + 1) * sides + j,
                ];
                self.indices.extend([a, b, c, a, c, d].map(|n| base + n));
            }
        }
        for (ring, tip) in [
            (0, line[0].0),
            (line.len() as u32 - 1, line[line.len() - 1].0),
        ] {
            let n = if ring == 0 {
                line[0].0 - line[1].0
            } else {
                tip - line[line.len() - 2].0
            };
            let m = self.vertex(tip, kind, n.normalize_or(Vec3::Y), color, extra);
            for j in 0..sides {
                self.indices.extend([
                    m,
                    base + ring * sides + j,
                    base + ring * sides + (j + 1) % sides,
                ]);
            }
        }
    }

    pub fn append(&mut self, other: &Shape) {
        let base = self.vertices.len() as u32;
        self.vertices.extend(&other.vertices);
        self.indices.extend(other.indices.iter().map(|i| i + base));
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Plant {
    /// Base and scale.
    pub at: [f32; 4],
    /// Yaw, horizon, tint, station.
    pub look: [f32; 4],
}

/// Square pieces of hillside that can be left out when unseen.
pub struct Tile {
    pub centre: Vec3,
    pub radius: f32,
    pub range: std::ops::Range<u32>,
}

pub struct Land {
    pub earth: Shape,
    pub tiles: Vec<Tile>,
    pub road: Shape,
    pub built: Shape,
    /// Metres along and up the masonry at the front of the built vertex buffer.
    pub wall_uv: Box<[[f32; 2]]>,
    pub trees: Vec<Plant>,
    pub grass: Vec<Plant>,
    /// Bracken and tall grass, by the third number in `look`.
    pub ferns: Vec<Plant>,
    pub fog_top: f32,
    pub lake: f32,
    grid: Grid,
}

struct Grid {
    origin: Vec2,
    size: [usize; 2],
    heights: Vec<f32>,
}

const CELL: f32 = 2.5;

impl Grid {
    fn height(&self, p: Vec2) -> f32 {
        let q = ((p - self.origin) / CELL).clamp(
            Vec2::ZERO,
            vec2(self.size[0] as f32 - 1.01, self.size[1] as f32 - 1.01),
        );
        let i = q.floor();
        let f = q - i;
        let at =
            |x: usize, y: usize| self.heights[(i.y as usize + y) * self.size[0] + i.x as usize + x];
        (at(0, 0) * (1. - f.x) + at(1, 0) * f.x) * (1. - f.y)
            + (at(0, 1) * (1. - f.x) + at(1, 1) * f.x) * f.y
    }

    /// Steepest rise of the land towards the sunset, as a slope.
    fn horizon(&self, p: Vec3) -> f32 {
        let to = vec2(SUN_YAW.sin(), SUN_YAW.cos());
        let mut best = -0.2f32;
        let mut t = 5.;
        while t < 420. {
            let h = self.height(vec2(p.x, p.z) + to * t);
            best = best.max((h - p.y - 0.4) / t);
            t *= 1.09;
        }
        best
    }
}

/// Height of the ground beside the road, relative to its edge.
fn beside(f: &Frame, d: f32, works: Works) -> f32 {
    let x = d.abs() - (HALF + 1.15);
    if x <= 0. {
        return -0.02 * (d.abs() - HALF).max(0.);
    }
    let up = 0.5 + 0.5 * f.hill * d.signum();
    let rise = 2.5 * smooth(0., 2.4, x) + 0.60 * x.min(40.) + 0.30 * (x - 40.).max(0.);
    let steep = if works == Works::Viaduct { 2.2 } else { 1. };
    let fall = -(1.1 * smooth(0., 1.6, x) + steep * (0.72 * x.min(34.) + 0.28 * (x - 34.).max(0.)));
    // Both sides open: the gorge under the viaduct, or the shore.
    let open = 1. - f.hill.abs();
    let level = if works == Works::Quay {
        -0.05 * x
    } else {
        fall
    };
    let sided = fall + (rise - fall) * smooth(0.15, 0.85, up);
    sided + (level - sided) * open * open
}

impl Land {
    pub fn new(c: &Course) -> Self {
        Self::with_tint(c, Vec3::ONE)
    }

    pub(crate) fn with_tint(c: &Course, tint: Vec3) -> Self {
        // Below the whole road, including the run-out past the finish.
        let end = c
            .stations()
            .iter()
            .map(|s| s.position.y)
            .fold(f32::MAX, f32::min);
        let lake = end - 1.1;
        let grid = Self::heights(c, lake);
        let mut land = Self {
            earth: Shape::default(),
            tiles: Vec::new(),
            road: Shape::default(),
            built: Shape::default(),
            wall_uv: Box::default(),
            trees: Vec::new(),
            grass: Vec::new(),
            ferns: Vec::new(),
            // The road enters the fog among the terraces.
            fog_top: c.at(c.first(Works::Terrace) + 170.).position.y,
            lake,
            grid,
        };
        land.hillside();
        land.pave(c);
        land.build(c, tint);
        land.plant(c);
        for v in land
            .built
            .vertices
            .iter_mut()
            .chain(&mut land.road.vertices)
        {
            v.normal[3] = land.grid.horizon(Vec3::from_slice(&v.position));
        }
        land
    }

    pub fn height(&self, p: Vec3) -> f32 {
        self.grid.height(vec2(p.x, p.z))
    }

    pub fn horizon(&self, p: Vec3) -> f32 {
        self.grid.horizon(p)
    }

    fn heights(c: &Course, lake: f32) -> Grid {
        let (mut lo, mut hi) = (Vec2::MAX, Vec2::MIN);
        for s in c.stations() {
            let p = vec2(s.position.x, s.position.z);
            (lo, hi) = (lo.min(p), hi.max(p));
        }
        let origin = lo - 130.;
        let span = (hi + 130. - origin) / CELL;
        let size = [span.x as usize + 1, span.y as usize + 1];
        // Every second metre, with its frame.
        let line: Vec<_> = (0..c.stations().len() / 2)
            .map(|i| {
                let s = i as f32 * 2. - LEAD;
                (c.at(s), c.works(s))
            })
            .collect();
        let mut heights = vec![0.; size[0] * size[1]];
        let rows = size[1].div_ceil(8);
        std::thread::scope(|scope| {
            for (n, part) in heights.chunks_mut(rows * size[0]).enumerate() {
                let line = &line;
                scope.spawn(move || {
                    for (i, h) in part.iter_mut().enumerate() {
                        let (x, y) = (i % size[0], i / size[0] + n * rows);
                        let p = origin + vec2(x as f32, y as f32) * CELL;
                        let (mut sum, mut sum_y, mut total, mut near) = (0., 0., 0., f32::MAX);
                        for (f, works) in line {
                            let to = p - vec2(f.position.x, f.position.z);
                            let r2 = to.length_squared();
                            let w = 1. / ((r2 + 3.) * (r2 + 3.) * (r2 + 3.));
                            let d = to.dot(vec2(f.right.x, f.right.z));
                            // Off the end of a chord the offset shrinks, so
                            // use the distance with the side's sign.
                            let d = r2.sqrt() * d.signum();
                            sum += w * (f.position.y + beside(f, d, *works));
                            sum_y += w * f.position.y;
                            total += w;
                            near = near.min(r2);
                        }
                        let near = near.sqrt();
                        let wild = smooth(7., 42., near);
                        let rough =
                            fbm(p / 52.) * 26. * wild + fbm(p / 13.) * 4.2 * smooth(5., 18., near);
                        // Out of the way under the road's own strip.
                        let sunk = -1.5 * smooth(9.4, 6.6, near);
                        // The low side sinks into the fog before the grid ends.
                        let h0 = sum / total + rough + sunk;
                        let low = smooth(72., 124., near) * smooth(4., -14., h0 - sum_y / total);
                        *h = (h0 + (lake - 4. - h0) * low).max(lake - 4.);
                    }
                });
            }
        });
        Grid {
            origin,
            size,
            heights,
        }
    }

    fn hillside(&mut self) {
        let g = &self.grid;
        let [w, h] = g.size;
        for y in 0..h {
            for x in 0..w {
                let at = |x: usize, y: usize| g.heights[y.min(h - 1) * w + x.min(w - 1)];
                let p = g.origin + vec2(x as f32, y as f32) * CELL;
                let n = vec3(
                    at(x.saturating_sub(1), y) - at(x + 1, y),
                    2. * CELL,
                    at(x, y.saturating_sub(1)) - at(x, y + 1),
                )
                .normalize();
                let p = vec3(p.x, at(x, y), p.y);
                self.earth.vertices.push(Vertex {
                    position: p.extend(kind::EARTH).to_array(),
                    normal: n.extend(g.horizon(p)).to_array(),
                    color: [0.; 4],
                });
            }
        }
        const TILE: usize = 24;
        for ty in (0..h - 1).step_by(TILE) {
            for tx in (0..w - 1).step_by(TILE) {
                let start = self.earth.indices.len() as u32;
                let (mut lo, mut hi) = (Vec3::MAX, Vec3::MIN);
                for y in ty..(ty + TILE).min(h - 1) {
                    for x in tx..(tx + TILE).min(w - 1) {
                        let i = (y * w + x) as u32;
                        let w = w as u32;
                        let corners = [i, i + w, i + w + 1, i + 1];
                        for n in corners {
                            let p = Vec3::from_slice(&self.earth.vertices[n as usize].position);
                            (lo, hi) = (lo.min(p), hi.max(p));
                        }
                        self.earth
                            .indices
                            .extend([i, i + w, i + 1, i + 1, i + w, i + w + 1]);
                    }
                }
                self.tiles.push(Tile {
                    centre: (lo + hi) * 0.5,
                    radius: (hi - lo).length() * 0.5,
                    range: start..self.earth.indices.len() as u32,
                });
            }
        }
    }

    /// The road and both verges, one row a metre. Colour carries distance,
    /// offset, and whether this is a bridge or roofed.
    fn pave(&mut self, c: &Course) {
        const ACROSS: [f32; 21] = [
            -9.6, -8., -6.8, -5.8, -5., -4.5, -4.15, -3.55, -3., -1.8, 0., 1.8, 3., 3.55, 4.15,
            4.5, 5., 5.8, 6.8, 8., 9.6,
        ];
        let rows = c.stations().len() - 1;
        let columns = ACROSS.len();
        for i in 0..rows {
            let s = i as f32 - LEAD;
            let f = c.at(s);
            let works = c.works(s);
            let deck = works == Works::Viaduct;
            for d in ACROSS {
                let mut across = d;
                let mut h = beside(&f, d, works);
                if d.abs() > 4.2 {
                    if deck {
                        across = 4.25 * d.signum();
                        h = -1.5;
                    } else {
                        let p = f.position + f.right * d;
                        h += noise(vec2(p.x, p.z) * 0.55) * 0.5 * smooth(4.2, 6., d.abs());
                        if d.abs() > 9. {
                            h -= 0.8;
                        }
                    }
                }
                let crown = 0.05 * (1. - (d / HALF).powi(2)).max(-0.4);
                let p = f.position + f.right * across + Vec3::Y * (h + crown);
                let kind = if d.abs() < 3.6 || deck {
                    kind::ROAD
                } else {
                    kind::EARTH
                };
                let roof = f32::from(u8::from(works == Works::Gallery));
                self.road.vertex(
                    p,
                    kind,
                    Vec3::Y,
                    vec3(s, across, f32::from(u8::from(deck))),
                    roof,
                );
            }
        }
        for i in 0..rows - 1 {
            for j in 0..columns - 1 {
                let a = (i * columns + j) as u32;
                let b = a + columns as u32;
                self.road.indices.extend([a, b, a + 1, a + 1, b, b + 1]);
            }
        }
        let mut normals = vec![Vec3::ZERO; self.road.vertices.len()];
        for t in self.road.indices.chunks(3) {
            let p =
                [0, 1, 2].map(|k| Vec3::from_slice(&self.road.vertices[t[k] as usize].position));
            let n = (p[1] - p[0]).cross(p[2] - p[0]);
            for &i in t {
                normals[i as usize] += n;
            }
        }
        for (v, n) in self.road.vertices.iter_mut().zip(normals) {
            let n = n.normalize_or(Vec3::Y);
            v.normal = n.extend(0.).to_array();
        }
    }

    fn build(&mut self, c: &Course, tint: Vec3) {
        let iron = vec3(0.028, 0.032, 0.036);
        let mut walls = Walls {
            shape: &mut self.built,
            tint,
            uv: UvStream::default(),
        };
        let b = &mut walls;
        // A piece of wall that follows the road, and its courses with it. The
        // two sides of the road are different stretches of the same pattern.
        let wall = |b: &mut Walls,
                    s: f32,
                    long: f32,
                    d: f32,
                    half: f32,
                    up: [f32; 2],
                    shade: f32,
                    rock: Vec3| {
            let f = c.at(s);
            let g = c.at(s + long);
            let along = ((g.position + g.right * d) - (f.position + f.right * d)) * 0.5;
            let mid = f.position + f.right * d + along + Vec3::Y * (up[0] + up[1]) * 0.5;
            let from = s + if d > 0. { 1000. * BRICK } else { 0. };
            let lay = Lay {
                along: Some([from, from + long]),
                up,
                near: -d.signum(),
            };
            let axes = [f.right * half, Vec3::Y * (up[1] - up[0]) * 0.5, along];
            b.masonry(mid, axes, &lay, shade, rock);
        };
        for i in 0..((c.length + LEAD) / 3.) as usize {
            let s = i as f32 * 3. - 20.;
            let f = c.at(s);
            let works = c.works(s);
            let shade = 0.82 + 0.4 * hash(i as u32 + 9);
            for side in [-1.0f32, 1.] {
                let open = f.hill * side < 0.25;
                let d = side * (HALF + 0.86);
                match works {
                    Works::Viaduct => {
                        // One shade throughout: the pieces read as one wall.
                        wall(b, s, 3., d, 0.17, [-COURSE, 2. * COURSE], 1., rock::GREY);
                        let shade = 0.9 + 0.2 * hash(i as u32);
                        let up = [2. * COURSE, 3. * COURSE];
                        wall(b, s, 1.9, d, 0.21, up, shade, rock::PALE);
                    }
                    Works::Cliff | Works::Terrace if open => {
                        // Merlons. The gaps flicker past and let light through.
                        let up = [-2. * COURSE, 3. * COURSE];
                        wall(b, s, 2.15, d, 0.19, up, shade, rock::GREY);
                    }
                    Works::Quay => {
                        if i % 2 == 0 && side > 0. {
                            let p = f.position + f.right * (HALF + 1.);
                            b.shape.tube(
                                &[
                                    (p, 0.15),
                                    (p + Vec3::Y * 0.42, 0.12),
                                    (p + Vec3::Y * 0.5, 0.19),
                                    (p + Vec3::Y * 0.6, 0.17),
                                ],
                                8,
                                kind::IRON,
                                iron,
                                0.,
                            );
                        }
                    }
                    Works::Forest if i % 2 == 0 && open => {
                        let p = f.position + f.right * (HALF + 0.8) * side;
                        let up =
                            (Vec3::Y + f.right * side * 0.1 * (hash(i as u32) - 0.3)).normalize();
                        b.shape.tube(
                            &[(p - up * 0.3, 0.085), (p + up * 0.86, 0.075)],
                            6,
                            kind::WOOD,
                            vec3(0.30, 0.20, 0.13),
                            0.,
                        );
                        b.shape.tube(
                            &[(p + up * 0.62, 0.085), (p + up * 0.76, 0.085)],
                            6,
                            kind::STONE,
                            vec3(0.62, 0.10, 0.05),
                            2.,
                        );
                    }
                    _ => {}
                }
            }
        }
        // Gallery: columns on the open side, a wall against the hill, a roof.
        let from = c.first(Works::Gallery) + 6.;
        let to = c.first(Works::Viaduct) - 8.;
        let mut s = from;
        while s < to {
            let f = c.at(s);
            let d = -(HALF + 1.05);
            let foot = f.position + f.right * d;
            let x = f.right * 0.34;
            let z = f.forward.with_y(0.).normalize() * 0.36;
            for (scale, up, shade) in [
                ([1., 1.], [-1., 17.], 1.),
                ([1.35, 1.5], [16.5, 18.], 1.08),
                ([1.3, 1.4], [-1., 2.], 1.),
            ] {
                let up = up.map(|v: f32| v * COURSE);
                let lay = Lay {
                    along: None,
                    up,
                    near: 1.,
                };
                b.masonry(
                    foot + Vec3::Y * (up[0] + up[1]) * 0.5,
                    [x * scale[0], Vec3::Y * (up[1] - up[0]) * 0.5, z * scale[1]],
                    &lay,
                    shade,
                    rock::PALE,
                );
            }
            s += 5.;
        }
        let mut s = from - 1.5;
        while s < to + 1. {
            let up = |a: f32, b: f32| [a * COURSE, b * COURSE];
            wall(b, s, 2.5, 0.4, 5.3, up(18., 21.), 0.9, rock::GREY);
            wall(
                b,
                s,
                2.5,
                HALF + 1.55,
                0.35,
                up(-2., 18.5),
                0.92,
                rock::GREY,
            );
            if (s / 2.5) as i32 % 2 == 0 {
                wall(b, s, 0.42, 0.2, 4.4, up(16., 18.5), 0.8, rock::GREY);
            }
            s += 2.5;
        }
        // Viaduct piers and arches.
        let from = c.first(Works::Viaduct) + 6.;
        let to = c.first(Works::Terrace) - 6.;
        const SPAN: f32 = 17.;
        let mut s = from;
        while s < to {
            let f = c.at(s);
            let foot = self.grid.height(vec2(f.position.x, f.position.z)) - 4.;
            let half = (f.position.y - 1.4 - foot) * 0.5;
            let mid = f.position.with_y(foot + half);
            let z = f.forward.with_y(0.).normalize();
            // Courses count down from the road.
            let lay = |low: f32, high: f32| Lay {
                along: None,
                up: [low, high],
                near: 1.,
            };
            b.masonry(
                mid,
                [f.right * 3.5, Vec3::Y * half, z * 1.5],
                &lay(-1.4 - 2. * half, -1.4),
                1.,
                rock::GREY,
            );
            b.masonry(
                f.position - Vec3::Y * 7.6,
                [f.right * 3.8, Vec3::Y * 0.25, z * 1.8],
                &lay(-32. * COURSE, -30. * COURSE),
                1.,
                rock::PALE,
            );
            const N: usize = 14;
            let edge = |i: usize, d: f32| {
                let u = i as f32 / N as f32;
                let x = 1.5 + (SPAN - 3.) * u;
                let f = c.at(s + x);
                let arch = (1. - (2. * u - 1.).powi(2)).max(0.).sqrt();
                let top = f.position + f.right * d - Vec3::Y * 1.45;
                let rise = -7.4 + 5.2 * arch;
                let u = s + x + if d > 0. { 1000. * BRICK } else { 0. };
                (
                    (top, [u, f.right.y * d - 1.45]),
                    (top.with_y(f.position.y + rise), [u, rise]),
                )
            };
            // Metres along the curve, for the courses of the vault.
            let mut curve = 0.;
            for i in 0..N {
                for d in [-3.9f32, 3.9] {
                    let ((a, b0), (e, g)) = (edge(i, d), edge(i + 1, d));
                    let q = if d < 0. { [b0, a, e, g] } else { [b0, g, e, a] };
                    b.dressed(q.map(|c| c.0), q.map(|c| c.1), 1.05, rock::GREY);
                }
                let (l0, l1) = (edge(i, -3.9).1 .0, edge(i + 1, -3.9).1 .0);
                let (r0, r1) = (edge(i, 3.9).1 .0, edge(i + 1, 3.9).1 .0);
                let next = curve + l0.distance(l1);
                let at = [[-3.9, curve], [-3.9, next], [3.9, next], [3.9, curve]];
                b.dressed([l0, l1, r1, r0], at, 0.8, rock::GREY);
                curve = next;
            }
            s += SPAN;
        }
        // Lamps.
        for (i, lamp) in c.lamps.iter().enumerate() {
            let f = c.at(lamp.s);
            let inward = -f.right.with_y(0.).normalize() * lamp.d.signum();
            let top = lamp.foot + Vec3::Y * 3.35;
            b.shape.tube(
                &[
                    (lamp.foot - Vec3::Y * 0.4, 0.12),
                    (lamp.foot + Vec3::Y * 0.5, 0.11),
                    (lamp.foot + Vec3::Y * 0.6, 0.055),
                    (top, 0.036),
                ],
                7,
                kind::IRON,
                iron,
                0.,
            );
            let h = lamp.head;
            b.shape.tube(
                &[
                    (top - Vec3::Y * 0.4, 0.024),
                    (top + inward * 0.25 + Vec3::Y * 0.12, 0.022),
                    (h + Vec3::Y * 0.36, 0.02),
                    (h + Vec3::Y * 0.2, 0.02),
                ],
                5,
                kind::IRON,
                iron,
                0.,
            );
            lantern(b.shape, h, inward, 1., i as f32);
        }
        // The village on the quay.
        let from = c.first(Works::Quay);
        for i in 0..11 {
            let n = i as u32 * 7 + 300;
            let s = from + 14. + i as f32 * 17.;
            let f = c.at(s);
            let deep = 4. + 1.2 * hash(n);
            let wide = 4.4 + 2.2 * hash(n + 1);
            let high = 2.6 + 1.5 * hash(n + 2);
            let x = f.right.with_y(0.).normalize();
            let z = f.forward.with_y(0.).normalize();
            let foot = f.position - x * (HALF + 2.4 + deep + 1.6 * hash(n + 3));
            let lime = vec3(0.42, 0.38, 0.33) * (0.75 + 0.5 * hash(n + 4));
            b.shape.block(
                foot + Vec3::Y * high,
                [x * deep, Vec3::Y * high, z * wide],
                kind::STONE,
                lime,
                2.,
            );
            let ridge = foot + Vec3::Y * (2. * high + 2.6);
            let eave = foot + Vec3::Y * (2. * high - 0.15);
            let slope = eave.distance(ridge + x * (deep + 0.5));
            for side in [-1.0f32, 1.] {
                let e = eave + x * side * (deep + 0.5);
                let (a, bb) = (z * (wide + 0.4), -z * (wide + 0.4));
                let q = if side > 0. {
                    [e + a, e + bb, ridge + bb, ridge + a]
                } else {
                    [e + bb, e + a, ridge + a, ridge + bb]
                };
                let at = q.map(|p| {
                    let down = (p - ridge).dot(x * side) / (deep + 0.5);
                    [(p - ridge).dot(z) + s, -down * slope]
                });
                b.dressed(q, at, 1., rock::SLATE);
            }
            // The front, and the end that a rider sees first.
            let shade = 0.8 + 0.35 * hash(n + 4);
            for (out, right, half, seed) in [(x * deep, z, wide, 0), (-z * wide, x, deep, 5)] {
                let normal = out.normalize();
                let middle = foot + out + normal * 0.03;
                let q = [(-1.0f32, 0.0f32), (-1., 1.), (1., 1.), (1., 0.)].map(|(u, v)| {
                    let p = middle + right * u * half + Vec3::Y * v * 2. * high;
                    b.shape.vertex(
                        p,
                        kind::FACADE,
                        normal,
                        vec3(u * 0.5 + 0.5, 1. - v, shade),
                        (n % 97 + seed) as f32,
                    )
                });
                b.shape.indices.extend([q[0], q[1], q[2], q[0], q[2], q[3]]);
            }
        }
        let b = walls.shape;
        self.wall_uv = walls.uv.pack(&mut b.vertices, &mut b.indices);
        // The lake.
        let mid = c.at(c.length - 60.).position.with_y(self.lake);
        b.quad(
            [
                vec3(-900., 0., -330.),
                vec3(-900., 0., 2600.),
                vec3(900., 0., 2600.),
                vec3(900., 0., -330.),
            ]
            .map(|p| mid + p),
            kind::WATER,
            Vec3::ZERO,
            0.,
        );
        // Boulders on the banks.
        for i in 0..420u32 {
            let s = hash(i * 5 + 1) * (c.length - 200.);
            if c.works(s) == Works::Viaduct || c.works(s) == Works::Gallery {
                continue;
            }
            let side = if hash(i * 5 + 2) < 0.5 { -1. } else { 1. };
            let d = side * (4.9 + 8. * hash(i * 5 + 3).powi(2));
            let f = c.at(s);
            let r = 0.16 + 0.75 * hash(i * 5 + 4).powi(3);
            let p = f.position + f.right * d + Vec3::Y * (beside(&f, d, c.works(s)) + r * 0.1);
            boulder(b, p, vec3(1.25, 0.8, 1.) * r, i);
        }
        // Crags where the road was cut into the hill, and what fell off them.
        for i in 0..2600u32 {
            let s = hash(i * 5 + 40_001) * (c.length - 230.);
            let works = c.works(s);
            if !matches!(works, Works::Forest | Works::Cliff | Works::Terrace) {
                continue;
            }
            let f = c.at(s);
            // Sound rock comes in runs.
            if f.hill.abs() < 0.3 || noise(vec2(s * 0.045, 3.)) < 0.02 {
                continue;
            }
            let side = f.hill.signum();
            let u = hash(i * 5 + 40_002);
            let d = 5.3 + 3.6 * u;
            let r = 0.32 + 0.85 * hash(i * 5 + 40_003).powi(2);
            let tall = 0.8 + 1.1 * hash(i * 5 + 40_004) * (1. - 0.4 * u);
            let p = f.position
                + f.right * side * (d + r * 0.6)
                + Vec3::Y * (beside(&f, side * d, works) + r * 0.15);
            boulder(b, p, vec3(0.95, tall, 1.15) * r, i + 7000);
        }
    }

    fn plant(&mut self, c: &Course) {
        let line: Vec<_> = c
            .stations()
            .iter()
            .step_by(3)
            .map(|s| vec2(s.position.x, s.position.z))
            .collect();
        for i in 0..7600u32 {
            let s = -50. + hash(i * 7 + 1) * (c.length + 60.);
            let works = c.works(s);
            let share = match works {
                Works::Forest => 1.,
                Works::Cliff => 0.42,
                Works::Gallery | Works::Viaduct => 0.5,
                Works::Terrace => 0.5,
                Works::Quay => 0.12,
            };
            if hash(i * 7 + 2) > share {
                continue;
            }
            let side = if hash(i * 7 + 3) < 0.5 { -1. } else { 1. };
            let far = hash(i * 7 + 4);
            let d = side * (7.4 + 78. * far * far.sqrt());
            let f = c.at(s);
            let p = f.position + f.right * d;
            let flat = vec2(p.x, p.z);
            if line.iter().any(|q| (*q - flat).length_squared() < 47.) {
                continue;
            }
            let y = self.grid.height(flat);
            if y < self.lake + 0.4 {
                continue;
            }
            let scale = 0.62 + 0.75 * hash(i * 7 + 5);
            let p = vec3(p.x, y - 0.25, p.z);
            self.trees.push(Plant {
                at: p.extend(scale).to_array(),
                look: [
                    hash(i * 7 + 6) * std::f32::consts::TAU,
                    self.grid.horizon(p + Vec3::Y * 4. * scale),
                    hash(i * 11 + 9),
                    s,
                ],
            });
        }
        self.trees.sort_by(|a, b| a.look[3].total_cmp(&b.look[3]));
        // Bracken and grass on both verges.
        for i in 0..100_000u32 {
            let s = -50. + (i as f32 + hash(i * 3)) / 100_000. * (c.length + 80.);
            let works = c.works(s);
            if works == Works::Viaduct || works == Works::Gallery {
                continue;
            }
            let side = if hash(i * 3 + 1) < 0.5 { -1.0f32 } else { 1. };
            let near = hash(i * 3 + 2);
            let d = side * (HALF + 0.62 + 4.6 * near * near);
            let f = c.at(s);
            if (d.abs() - HALF - 0.86).abs() < 0.24 && f.hill * side < 0.25 {
                continue;
            }
            let p = f.position + f.right * d;
            // Clumps, so bare earth shows between.
            let clump = noise(vec2(p.x, p.z) * 0.42) + 0.5 * noise(vec2(p.x, p.z) * 1.3);
            if clump < -0.30 {
                continue;
            }
            let p = p + Vec3::Y * (beside(&f, d, works) - 0.03);
            self.grass.push(Plant {
                at: p
                    .extend(0.75 + 0.8 * hash(i * 3 + 5) + clump.max(0.) * 0.7)
                    .to_array(),
                look: [
                    hash(i * 3 + 6) * std::f32::consts::TAU,
                    0.,
                    hash(i * 3 + 7),
                    s,
                ],
            });
        }
        let coarse: Vec<f32> = (0..c.stations().len())
            .map(|i| self.grid.horizon(c.stations()[i].position + Vec3::Y))
            .collect();
        for i in 0..15_000u32 {
            let s = -50. + (i as f32 + hash(i * 3 + 900_001)) / 15_000. * (c.length + 80.);
            let works = c.works(s);
            if matches!(works, Works::Viaduct | Works::Gallery) {
                continue;
            }
            let side = if hash(i * 3 + 900_002) < 0.5 {
                -1.0f32
            } else {
                1.
            };
            let near = hash(i * 3 + 900_003);
            let f = c.at(s);
            // Behind the parapet on the open side, right up to the kerb on the other.
            let from = if f.hill * side < 0.25 && works != Works::Quay {
                1.5
            } else {
                0.95
            };
            let d = side * (HALF + from + 10. * near * near);
            let p = f.position + f.right * d;
            let flat = vec2(p.x, p.z);
            if noise(flat * 0.33) + 0.4 * noise(flat * 1.1) < 0.02 {
                continue;
            }
            // Beyond the strip beside the road the hillside itself is the ground.
            let low = f.position.y + beside(&f, d, works);
            let y = if d.abs() > 7. {
                self.grid.height(flat).min(low + 0.5)
            } else {
                low
            };
            let kind = 0.5 + 0.9 * noise(flat * 0.12 + 50.) + 0.25 * (hash(i * 3 + 900_004) - 0.5);
            self.ferns.push(Plant {
                at: vec3(p.x, y - 0.05, p.z)
                    .extend(0.65 + 0.75 * hash(i * 3 + 900_005))
                    .to_array(),
                look: [
                    hash(i * 3 + 900_006) * std::f32::consts::TAU,
                    0.,
                    kind.clamp(0., 1.),
                    s,
                ],
            });
        }
        for g in self.grass.iter_mut().chain(&mut self.ferns) {
            g.look[1] = coarse[((g.look[3] + LEAD) as usize).min(coarse.len() - 1)];
        }
    }
}

/// Four panes between iron, under a cap.
pub fn lantern(b: &mut Shape, h: Vec3, inward: Vec3, size: f32, index: f32) {
    let iron = vec3(0.03, 0.032, 0.036);
    let x = inward * 0.105 * size;
    let z = inward.cross(Vec3::Y).normalize() * 0.105 * size;
    let y = Vec3::Y * 0.16 * size;
    b.block(h, [x, y, z], kind::GLASS, vec3(1., 0.55, 0.2), index);
    for (i, j) in [(-1., -1.), (-1., 1.), (1., -1.), (1., 1.)] {
        b.block(
            h + x * i + z * j,
            [x * 0.13, y * 1.05, z * 0.13],
            kind::IRON,
            iron,
            0.,
        );
    }
    b.block(
        h - y * 1.1,
        [x * 1.2, y * 0.1, z * 1.2],
        kind::IRON,
        iron,
        0.,
    );
    b.tube(
        &[
            (h + y, 0.19 * size),
            (h + y * 1.55, 0.09 * size),
            (h + y * 1.9, 0.03 * size),
        ],
        6,
        kind::IRON,
        iron,
        0.,
    );
}

/// Broken stone: a lumpy ball with flat faces.
fn boulder(b: &mut Shape, p: Vec3, r: Vec3, seed: u32) {
    const RINGS: u32 = 4;
    const SIDES: u32 = 6;
    let mut ball = Vec::new();
    let turn = hash(seed * 17 + 3) * 6.3;
    let tint = vec3(0.23, 0.22, 0.205) * (0.7 + 0.6 * hash(seed));
    for i in 0..=RINGS {
        for j in 0..SIDES {
            let (a, h) = (
                turn + j as f32 / SIDES as f32 * std::f32::consts::TAU,
                i as f32 / RINGS as f32 * std::f32::consts::PI,
            );
            let n = vec3(h.sin() * a.cos(), h.cos(), h.sin() * a.sin());
            let bump = 0.72
                + 0.55
                    * hash(
                        seed * 131
                            + if i % RINGS == 0 {
                                i * 1000
                            } else {
                                i * SIDES + j
                            },
                    );
            // Squared off, so it splits into faces and ledges.
            let n = n / n.abs().max_element().powf(0.55);
            ball.push(p + n * r * bump);
        }
    }
    for i in 0..RINGS {
        for j in 0..SIDES {
            let k = (j + 1) % SIDES;
            let q = [
                i * SIDES + j,
                i * SIDES + k,
                (i + 1) * SIDES + k,
                (i + 1) * SIDES + j,
            ]
            .map(|n| ball[n as usize]);
            for t in [[q[0], q[1], q[2]], [q[0], q[2], q[3]]] {
                let n = (t[1] - t[0]).cross(t[2] - t[0]);
                if n.length_squared() < 1e-9 {
                    continue;
                }
                let n = n.normalize();
                let n = if n.dot(t[0] - p) < 0. { -n } else { n };
                let [a, e, f] = t.map(|v| b.vertex(v, kind::STONE, n, tint, 1.));
                b.indices.extend([a, e, f]);
            }
        }
    }
}

/// A larch in autumn: a trunk and boughs with hanging twigs, each a picture
/// on a card. `boughs` sets the detail. The sun map has no cut-outs, so a
/// casting tree has slimmer cards.
pub fn larch(boughs: u32, casts: bool) -> Shape {
    let mut b = Shape::default();
    let bark = vec3(0.085, 0.055, 0.042);
    b.tube(
        &[
            (Vec3::ZERO, 0.21),
            (Vec3::Y * 3., 0.15),
            (Vec3::Y * 9.2, 0.02),
        ],
        6,
        kind::WOOD,
        bark,
        0.,
    );
    let grow = (46. / boughs as f32).powf(0.4);
    for i in 0..boughs {
        let u = (i as f32 + 0.5) / boughs as f32;
        let h = 1.4 + 7.7 * u;
        let a = i as f32 * 2.399_963 + hash(i) * 0.7;
        let reach =
            (3.1 * (1. - u).powf(0.75) + 0.42) * (0.75 + 0.45 * hash(i + 40)) * grow.min(1.35);
        let out = vec3(a.cos(), 0., a.sin());
        let side = vec3(-a.sin(), 0., a.cos());
        // Most hang, some lie flatter, so the tree is full from any side.
        let tilt = (hash(i + 71) - 0.5) * 2.3;
        let down = -Vec3::Y * tilt.cos() + side * tilt.sin();
        let deep = reach * 0.5 * grow * if casts { 0.45 } else { 1. };
        let n = (Vec3::Y * 0.8 + out * 0.6 + side * tilt.signum() * 0.35).normalize();
        let base = b.vertices.len() as u32;
        const N: u32 = 3;
        for k in 0..=N {
            let x = k as f32 / N as f32;
            let p = Vec3::Y * (h + 0.34 * x * reach * (0.45 - x)) + out * reach * x;
            for y in [0.0f32, 1.] {
                b.vertex(
                    p + down * deep * (y - 0.28),
                    kind::LEAF,
                    n,
                    vec3(x, y, hash(i + 90)),
                    u,
                );
            }
        }
        for k in 0..N {
            let a = base + k * 2;
            b.indices.extend([a, a + 1, a + 3, a, a + 3, a + 2]);
        }
    }
    b
}

#[test]
fn the_road_lies_above_the_hillside_and_nothing_stands_on_it() {
    let c = Course::new();
    let land = Land::new(&c);
    for i in 0..(c.length as usize) {
        for d in [-3., 0., 3.] {
            let p = c.point(i as f32, d, 0.);
            assert!(
                land.height(p) < p.y + 0.05,
                "hill breaks through at {i} {d}: {} over {}",
                land.height(p),
                p.y
            );
        }
    }
    for t in &land.trees {
        let (_, near) = c.nearest(Vec3::from_slice(&t.at));
        assert!(near > 6., "a tree {near} m from the road");
    }
    eprintln!("{} ferns", land.ferns.len());
    eprintln!(
        "{} earth vertices, {} trees, {} tufts, {} built vertices, fog {} lake {}",
        land.earth.vertices.len(),
        land.trees.len(),
        land.grass.len(),
        land.built.vertices.len(),
        land.fog_top,
        land.lake
    );
}

#[test]
fn the_road_stays_out_of_the_lake() {
    let course = Course::new();
    let land = Land::new(&course);
    for v in &land.road.vertices {
        // Vertices of the paving carry their distance across it.
        if v.position[3] == kind::ROAD && v.color[1].abs() < 3.2 {
            let clear = v.position[1] - land.lake;
            assert!(clear > 0.5, "{clear} at {}", v.color[0]);
        }
    }
}

#[cfg(test)]
mod walls {
    use super::*;

    /// Corner of a triangle, and where it is on its wall.
    fn triangles(land: &Land) -> Vec<[(Vec3, Vec2); 3]> {
        let b = &land.built;
        b.indices
            .chunks(3)
            .filter(|t| b.vertices[t[0] as usize].position[3] == kind::MASONRY)
            .map(|t| {
                [0, 1, 2].map(|k| {
                    let v = &b.vertices[t[k] as usize];
                    (
                        Vec3::from_slice(&v.position),
                        Vec2::from_array(land.wall_uv[t[k] as usize]),
                    )
                })
            })
            .collect()
    }

    #[test]
    fn stones_keep_their_size_and_lie_square() {
        let land = Land::new(&Course::new());
        for (i, v) in land.built.vertices.iter().enumerate() {
            assert_eq!(i < land.wall_uv.len(), v.position[3] == kind::MASONRY);
        }
        eprintln!("{} built vertices, {} dressed, {} UV bytes, {} bytes per vertex, {} bytes per plant instance",
            land.built.vertices.len(), land.wall_uv.len(), std::mem::size_of_val(&*land.wall_uv), size_of::<Vertex>(), size_of::<Plant>());
        let all = triangles(&land);
        assert!(all.len() > 5000);
        for [(p, a), (q, b), (r, c)] in all {
            // Metres of wall for a metre of pattern, along it and up it.
            let (e, f, g, h) = (q - p, r - p, b - a, c - a);
            let det = g.x * h.y - g.y * h.x;
            if e.cross(f).length() < 0.02 {
                continue;
            }
            let along = (e * h.y - f * g.y) / det;
            let up = (f * g.x - e * h.x) / det;
            let skew = along.normalize().dot(up.normalize());
            assert!((0.8..1.25).contains(&along.length()), "{along} at {p}");
            assert!((0.65..1.5).contains(&up.length()), "{up} at {p}");
            assert!(skew.abs() < 0.3, "{skew} at {p}");
        }
    }

    #[test]
    fn courses_turn_the_corners_of_a_block() {
        for along in [None, Some([7., 9.])] {
            let mut shape = Shape::default();
            let mut b = Walls {
                shape: &mut shape,
                tint: vec3(1.55, 0.58, 0.32),
                uv: UvStream::default(),
            };
            let lay = Lay {
                along,
                up: [0., 3. * COURSE],
                near: 1.,
            };
            let half = [
                Vec3::X * 0.3,
                Vec3::Y * 1.5 * COURSE,
                Vec3::Z - Vec3::Y * 0.12,
            ];
            b.masonry(Vec3::ZERO, half, &lay, 1., rock::GREY);
            let expected = (b.tint * rock::GREY).extend(1.).to_array();
            let uv = b.uv.pack(&mut shape.vertices, &mut shape.indices);
            assert!(shape.vertices.iter().all(|v| v.color == expected));
            let v: Vec<_> = shape
                .vertices
                .iter()
                .zip(uv.iter())
                .map(|(v, &uv)| (v.position, v.normal, uv))
                .collect();
            for (p, n, at) in &v {
                for (q, m, to) in &v {
                    // Every face meets the front with the pattern unbroken,
                    // save the last corner of a stone that is all one loop.
                    let last = along.is_none() && m[2] < 0.;
                    if p == q && n[0] > 0.5 && !last {
                        assert!((at[0] - to[0]).abs() < 1e-4, "{p:?} {at:?} {to:?}");
                        assert!((at[1] - to[1]).abs() < 1e-4, "{p:?} {at:?} {to:?}");
                    }
                }
            }
            if along.is_none() {
                let most = v.iter().map(|v| v.2[0]).fold(0., f32::max) / BRICK;
                assert!((most - most.round()).abs() < 1e-3, "whole stones: {most}");
            }
        }
    }
}
