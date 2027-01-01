//! Lofted animals as ordinary Prism meshes. A body is a table of sections
//! from nose to tail, joined by superellipses, with fins as thin plates.
use glam::{Vec2, Vec3, Vec4};
use prism_world::{Material, Mesh, Vertex};
use std::f32::consts::{PI, TAU};

/// One section: fraction from the nose, half width, top, bottom, squareness
/// and how much narrower the lower half is.
type Section = [f32; 6];

fn along(table: &[Section], s: f32) -> Section {
    let i = table
        .partition_point(|r| r[0] <= s)
        .clamp(1, table.len() - 1);
    // Catmull-Rom through the table, with clamped ends.
    let at = |j: isize| table[(i as isize + j).clamp(0, table.len() as isize - 1) as usize];
    let [p0, p1, p2, p3] = [at(-2), at(-1), at(0), at(1)];
    let t = ((s - p1[0]) / (p2[0] - p1[0]).max(1e-5)).clamp(0., 1.);
    std::array::from_fn(|k| {
        let slope = |a: Section, b: Section, x: Section, y: Section| {
            let _ = (x, y);
            (b[k] - a[k]) / (b[0] - a[0]).max(1e-5)
        };
        let h = p2[0] - p1[0];
        let m1 = slope(p0, p2, p1, p1) * h;
        let m2 = slope(p1, p3, p2, p2) * h;
        let (t2, t3) = (t * t, t * t * t);
        (2. * t3 - 3. * t2 + 1.) * p1[k]
            + (t3 - 2. * t2 + t) * m1
            + (3. * t2 - 2. * t3) * p2[k]
            + (t3 - t2) * m2
    })
}

fn ring(r: Section, a: f32) -> Vec2 {
    let (s, c) = a.sin_cos();
    let e = 2. / r[4].max(1.);
    let p = Vec2::new(c.abs().powf(e) * c.signum(), s.abs().powf(e) * s.signum());
    let low = (-p.y).max(0.);
    Vec2::new(
        p.x * r[1] * (1. - r[5] * low),
        if p.y > 0. { p.y * r[2] } else { -p.y * r[3] },
    )
}

/// Paint, roughness and outward displacement at (fraction, angle, point).
pub struct Skin {
    pub paint: Vec3,
    pub rough: f32,
    pub lift: f32,
}

fn normals(mesh: &mut Mesh, first: usize, start: usize, seam: Option<(usize, usize)>) {
    let mut sum = vec![Vec3::ZERO; mesh.geometry.vertices.len() - first];
    for tri in mesh.geometry.indices[start..].as_chunks::<3>().0 {
        let [a, b, c] = [tri[0], tri[1], tri[2]]
            .map(|i| Vec3::from_slice(&mesh.geometry.vertices[i as usize].position));
        let n = (b - a).cross(c - a);
        for &i in tri {
            sum[i as usize - first] += n;
        }
    }
    if let Some((rows, columns)) = seam {
        for row in 0..rows {
            let (a, b) = (row * (columns + 1), row * (columns + 1) + columns);
            let n = sum[a] + sum[b];
            (sum[a], sum[b]) = (n, n);
        }
    }
    for (v, n) in mesh.geometry.vertices[first..].iter_mut().zip(sum) {
        let n = n.normalize_or(Vec3::Y);
        v.normal[..3].copy_from_slice(&n.to_array());
    }
}

fn loft(
    mesh: &mut Mesh,
    table: &[Section],
    length: f32,
    rows: usize,
    columns: usize,
    skin: impl Fn(f32, f32, Vec3) -> Skin,
) {
    let (first, start) = (mesh.geometry.vertices.len(), mesh.geometry.indices.len());
    let place = |s: f32, a: f32| {
        let q = ring(along(table, s), a);
        Vec3::new(q.x, q.y, length * (0.5 - s))
    };
    for i in 0..=rows {
        // Crowd rows where the nose turns.
        let u = i as f32 / rows as f32;
        let s = u * u * (0.45 * (1. - u)) + u * (1. - 0.45 * u * (1. - u));
        for j in 0..=columns {
            let a = TAU * (j % columns) as f32 / columns as f32 - PI / 2.;
            let p = place(s, a);
            let out = (place(s, a + 0.02) - place(s, a - 0.02))
                .cross(Vec3::Z)
                .normalize_or(Vec3::ZERO);
            let skin = skin(s, a, p);
            mesh.push_vertex(Vertex::local(
                p + out * skin.lift,
                Vec3::Y,
                skin.paint,
                skin.rough,
                0.,
                Material::Opaque,
            ));
        }
    }
    let w = columns as u32 + 1;
    for i in 0..rows as u32 {
        for j in 0..columns as u32 {
            let a = first as u32 + i * w + j;
            mesh.geometry
                .indices
                .extend([a, a + w, a + 1, a + 1, a + w, a + w + 1]);
        }
    }
    // Close both ends.
    for (row, flip) in [(0, false), (rows as u32, true)] {
        let base = first as u32 + row * w;
        let c = (0..columns as u32)
            .map(|j| Vec3::from_slice(&mesh.geometry.vertices[(base + j) as usize].position))
            .sum::<Vec3>()
            / columns as f32;
        let sample = mesh.geometry.vertices[base as usize];
        let hub = mesh.push_vertex(Vertex::local(
            c,
            Vec3::Y,
            Vec3::from_slice(&sample.color),
            sample.normal[3],
            0.,
            Material::Opaque,
        ));
        for j in 0..columns as u32 {
            let (a, b) = (base + j, base + j + 1);
            mesh.geometry
                .indices
                .extend(if flip { [hub, b, a] } else { [hub, a, b] });
        }
    }
    normals(mesh, first, start, Some((rows + 1, columns)));
}

/// A thin plate. The outline runs from root to tip along `reach` with its
/// leading and trailing edges measured along `chord`.
struct Fin {
    root: Vec3,
    reach: Vec3,
    chord: Vec3,
    /// Tip fraction, leading edge, trailing edge, half thickness.
    outline: &'static [[f32; 4]],
    paint: Vec3,
    rough: f32,
}

/// Detail 0 is one flat sheet, for lenses that light both faces alike.
fn fin(mesh: &mut Mesh, f: &Fin, detail: usize) {
    let normal = f.reach.cross(f.chord).normalize();
    let across = if detail == 0 { 1 } else { detail.max(2) };
    let rows = (f.outline.len() - 1) * detail.max(1);
    for side in if detail == 0 { &[1f32][..] } else { &[1., -1.] } {
        let (first, start) = (mesh.geometry.vertices.len(), mesh.geometry.indices.len());
        for i in 0..=rows {
            let x = i as f32 / rows as f32 * (f.outline.len() - 1) as f32;
            let k = (x as usize).min(f.outline.len() - 2);
            let t = x - k as f32;
            let r: [f32; 4] = std::array::from_fn(|n| {
                f.outline[k][n] + (f.outline[k + 1][n] - f.outline[k][n]) * t
            });
            for j in 0..=across {
                let c = j as f32 / across as f32;
                // A foil section, zero at both edges.
                let thick = r[3] * (c * (1. - c)).sqrt() * 2. * (1.25 - 0.5 * c);
                let p = f.root
                    + f.reach * r[0]
                    + f.chord * (r[1] + (r[2] - r[1]) * c)
                    + normal * thick * *side;
                mesh.push_vertex(Vertex::local(
                    p,
                    Vec3::Y,
                    f.paint,
                    f.rough,
                    0.,
                    Material::Opaque,
                ));
            }
        }
        let w = across as u32 + 1;
        for i in 0..rows as u32 {
            for j in 0..across as u32 {
                let a = first as u32 + i * w + j;
                let quad = if *side > 0. {
                    [a, a + w, a + 1, a + 1, a + w, a + w + 1]
                } else {
                    [a, a + 1, a + w, a + 1, a + w + 1, a + w]
                };
                mesh.geometry.indices.extend(quad);
            }
        }
        normals(mesh, first, start, None);
        // Orient towards the declared side whatever the outline's handedness.
        let mean: Vec3 = mesh.geometry.vertices[first..]
            .iter()
            .map(|v| Vec3::from_slice(&v.normal))
            .sum();
        if mean.dot(normal * *side) < 0. {
            for v in &mut mesh.geometry.vertices[first..] {
                for n in &mut v.normal[..3] {
                    *n = -*n;
                }
            }
        }
    }
}

/// A sardine of unit length. Level 0 is for the lens, 2 for the crowd.
pub fn sardine(level: usize) -> Mesh {
    const BODY: &[Section] = &[
        [0.0, 0.004, 0.006, -0.010, 2., 0.],
        [0.04, 0.020, 0.030, -0.034, 2., 0.1],
        [0.12, 0.036, 0.058, -0.066, 2.1, 0.2],
        [0.26, 0.046, 0.080, -0.090, 2.1, 0.3],
        [0.42, 0.046, 0.084, -0.096, 2.1, 0.35],
        [0.60, 0.034, 0.064, -0.070, 2., 0.3],
        [0.76, 0.018, 0.036, -0.038, 2., 0.2],
        [0.88, 0.009, 0.020, -0.020, 2., 0.],
        [0.92, 0.006, 0.018, -0.018, 2., 0.],
    ];
    let mut m = Mesh::default();
    let (rows, columns) = [(26, 16), (9, 7), (4, 3)][level];
    let plain = |_, _, _| Skin {
        paint: Vec3::ONE,
        rough: 0.3,
        lift: 0.,
    };
    loft(&mut m, BODY, 1., rows, columns, plain);
    let plate = |root, reach, chord, outline| Fin {
        root,
        reach,
        chord,
        outline,
        paint: Vec3::ONE,
        rough: 0.4,
    };
    let back = -Vec3::Z;
    for up in [1., -1.] {
        let lobe = plate(
            Vec3::new(0., 0., -0.40),
            Vec3::new(0., up * 0.105, -0.01),
            back,
            &[
                [0.0, -0.02, 0.03, 0.004],
                [0.55, 0.035, 0.065, 0.003],
                [1., 0.095, 0.10, 0.001],
            ],
        );
        fin(&mut m, &lobe, [3, 1, 0][level]);
    }
    if level < 2 {
        let dorsal = plate(
            Vec3::new(0., 0.078, 0.06),
            Vec3::Y * 0.055,
            back,
            &[[0., 0., 0.12, 0.003], [1., 0.055, 0.085, 0.001]],
        );
        fin(&mut m, &dorsal, 2);
        let anal = plate(
            Vec3::new(0., -0.050, -0.16),
            -Vec3::Y * 0.028,
            back,
            &[[0., 0., 0.10, 0.003], [1., 0.03, 0.09, 0.001]],
        );
        fin(&mut m, &anal, 1);
        for x in [1., -1.] {
            let pectoral = plate(
                Vec3::new(x * 0.034, -0.052, 0.20),
                Vec3::new(x * 0.045, -0.035, -0.03),
                back,
                &[[0., 0., 0.035, 0.003], [1., 0.03, 0.06, 0.001]],
            );
            fin(&mut m, &pectoral, 1);
        }
    }
    m
}

fn hash(x: i32, y: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9e3779b9) ^ (y as u32).wrapping_mul(0x85ebca6b);
    h = (h ^ (h >> 16)).wrapping_mul(0x7feb352d);
    h = (h ^ (h >> 15)).wrapping_mul(0x846ca68b);
    ((h ^ (h >> 16)) >> 8) as f32 / 16777216.
}

/// Value noise that wraps in y after `wrap` cells.
fn noise(p: Vec2, wrap: i32) -> f32 {
    let i = p.floor();
    let f = p - i;
    let u = f * f * (3. - 2. * f);
    let h = |dx: i32, dy: i32| hash(i.x as i32 + dx, (i.y as i32 + dy).rem_euclid(wrap));
    let lo = h(0, 0) + (h(1, 0) - h(0, 0)) * u.x;
    let hi = h(0, 1) + (h(1, 1) - h(0, 1)) * u.x;
    lo + (hi - lo) * u.y
}

fn ease(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

pub const WHALE: f32 = 13.;

/// A sperm whale, nose at +Z, 13 m long. Folds are real displacement, so
/// they catch the sun map's light like any other Prism surface.
pub fn whale(rows: usize, columns: usize) -> Mesh {
    const BODY: &[Section] = &[
        [0.0, 0.42, 0.62, -0.34, 2.6, 0.2],
        [0.006, 0.70, 0.98, -0.62, 2.8, 0.25],
        [0.02, 0.88, 1.20, -0.80, 3.0, 0.32],
        [0.06, 1.00, 1.33, -0.92, 3.1, 0.42],
        [0.14, 1.09, 1.38, -1.00, 3.0, 0.46],
        [0.24, 1.14, 1.35, -1.10, 2.8, 0.40],
        [0.30, 1.16, 1.31, -1.26, 2.5, 0.26],
        [0.40, 1.28, 1.40, -1.46, 2.3, 0.14],
        [0.50, 1.22, 1.38, -1.40, 2.2, 0.1],
        [0.60, 1.02, 1.24, -1.18, 2.1, 0.08],
        [0.70, 0.74, 1.00, -0.90, 2.1, 0.05],
        [0.80, 0.47, 0.72, -0.62, 2., 0.],
        [0.90, 0.25, 0.42, -0.38, 2., 0.],
        [0.96, 0.15, 0.24, -0.22, 2., 0.],
        [1.0, 0.06, 0.09, -0.09, 2., 0.],
    ];
    const JAW: &[Section] = &[
        [0.0, 0.05, 0.05, -0.05, 2., 0.],
        [0.05, 0.13, 0.10, -0.11, 2., 0.],
        [0.4, 0.17, 0.14, -0.15, 2., 0.],
        [0.8, 0.27, 0.20, -0.22, 2., 0.],
        [1.0, 0.36, 0.22, -0.20, 2., 0.],
    ];
    let skin = |s: f32, a: f32, p: Vec3| {
        let turn = (a + PI / 2.) / TAU;
        let q = |along: f32, around: i32, seed: f32| {
            noise(Vec2::new(p.z * along + seed, turn * around as f32), around)
        };
        // Longitudinal folds behind the head, broken by slower noise.
        let warp = q(0.8, 14, 40.) * 1.4;
        let fold = |around: i32, stretch: f32, seed: f32| {
            let n = noise(
                Vec2::new(p.z * stretch + seed, turn * around as f32 + warp * 1.6),
                around,
            );
            1. - (2. * n - 1.).abs()
        };
        let body = ease(0.27, 0.40, s) * (1. - ease(0.86, 0.97, s));
        let folds = (fold(52, 1.1, 5.).powi(2) * 0.6 + fold(97, 2.3, 9.).powi(2) * 0.4)
            * (0.55 + 0.9 * q(0.5, 9, 71.));
        let head = 1. - ease(0.24, 0.32, s);
        let mut lift = -0.075 * folds * body - 0.010 * fold(40, 5., 3.).powi(3) * head;
        // A rounded shoulder falls away into a tapering ridge. Keep the
        // knuckles broad enough to survive the coarse 65 mm ring spacing.
        let top = ease(0.90, 0.995, (a - PI / 2.).cos());
        if top > 0. && s > 0.48 {
            let shoulder = if s < 0.662 { 0.048 } else { 0.025 };
            let mut ridge = 0.31 * (-((s - 0.662) / shoulder).powi(2)).exp();
            for (at, height, width) in [
                (0.707, 0.126, 0.015),
                (0.746, 0.106, 0.014),
                (0.781, 0.086, 0.012),
                (0.812, 0.068, 0.011),
                (0.840, 0.048, 0.010),
                (0.865, 0.030, 0.009),
            ] {
                ridge += height * (-((s - at) / width).powi(2)).exp();
            }
            lift += top * ridge;
        }
        // Closed lid and recessed mouth corner, mirrored on both cheeks.
        let socket = Vec2::new(p.z - WHALE * (0.5 - 0.262), p.y + 0.62);
        let lid = (socket / Vec2::new(0.125, 0.052)).length_squared();
        let eye = (-lid).exp();
        lift += 0.043 * (-socket.length_squared() / 0.022).exp() - 0.063 * eye;
        let gape = (p.y + 0.80 + 0.25 * (s - 0.1)) / 0.043;
        let mouth = (-gape.powi(2)).exp() * ease(0.03, 0.05, s) * (1. - ease(0.20, 0.244, s));
        lift -= 0.047 * mouth;
        let mottle = q(1.7, 26, 1.) * 0.5 + q(5.1, 61, 2.) * 0.5;
        let mut paint =
            Vec3::new(0.32, 0.315, 0.325) * (0.62 + 0.55 * mottle + 0.35 * q(13., 170, 8.));
        // Squid scars rake the head; old skin peels in pale patches.
        let mut scar: f32 = 0.;
        for i in 0..44 {
            let h = |n| hash(i, n);
            let (z, y) = (6.4 - 3.9 * h(1), -0.8 + 2. * h(2));
            let dir = Vec2::from_angle(0.5 + 2.2 * (h(3) - 0.5));
            let r = Vec2::new(p.z - z, p.y - y);
            let (u, v) = (
                r.dot(dir),
                r.perp_dot(dir) + 0.14 * r.dot(dir).powi(2) * (h(4) - 0.5),
            );
            if (h(5) < 0.5) == (p.x > 0.) {
                scar = scar.max(
                    (-(v / 0.012).powi(2)).exp()
                        * (1. - ease(0.15, 0.25 + 0.6 * h(6), u.abs()))
                        * (0.35 + 0.65 * h(7)),
                );
            }
        }
        paint += Vec3::new(0.50, 0.49, 0.48) * scar * head;
        let peel = ease(0.64, 0.74, q(0.9, 17, 12.) * 0.6 + q(3.3, 40, 14.) * 0.4);
        paint = paint.lerp(Vec3::new(0.40, 0.39, 0.38), 0.55 * peel);
        // Pale lip and irregular throat blaze stay below the mouth.
        let lips = ease(-0.62, -0.95, p.y)
            * (1. - ease(0.18, 0.24, s))
            * ease(0.35, 0.6, q(2.2, 30, 33.) + 0.25);
        paint = paint.lerp(Vec3::new(0.52, 0.50, 0.47), 0.75 * lips);
        let throat = ease(-0.76, -1.12, p.y)
            * (1. - ease(0.24, 0.44, s))
            * ease(0.71, 0.30, p.x.abs() + 0.18 * (mottle - 0.5));
        paint = paint.lerp(Vec3::new(0.59, 0.56, 0.52), throat * 0.82);
        paint *= (1. - 0.55 * folds * body) * (1. - 0.74 * eye) * (1. - 0.58 * mouth);
        Skin {
            paint,
            rough: 0.36 + 0.25 * mottle,
            lift,
        }
    };
    let mut m = Mesh::default();
    loft(&mut m, BODY, WHALE, rows, columns, skin);
    let first = m.geometry.vertices.len();
    let start = m.geometry.indices.len();
    loft(&mut m, JAW, 2.9, 30, 16, |s, _, p| Skin {
        paint: Vec3::splat(0.21).lerp(
            Vec3::new(0.64, 0.60, 0.55),
            ease(0.04, -0.06, p.y) * (1. - ease(0.55, 1., s)),
        ),
        rough: 0.55,
        lift: 0.,
    });
    // Seat the lower jaw in the throat along its entire length. A straight
    // cantilever left daylight beneath the blunt end of the head.
    for v in &mut m.geometry.vertices[first..] {
        v.position[2] += 4.35;
        let s = 0.5 - v.position[2] / WHALE;
        v.position[1] += along(BODY, s)[3] - 0.018 + 0.13 * ease(0.18, 0.275, s);
    }
    normals(&mut m, first, start, Some((31, 16)));
    let dark = Vec3::new(0.25, 0.247, 0.255);
    let back = -Vec3::Z;
    for x in [1f32, -1.] {
        let flipper = Fin {
            root: Vec3::new(x * 1.02, -0.72, 2.05),
            reach: Vec3::new(x * 0.62, -0.62, -0.95),
            chord: back,
            outline: &[
                [-0.2, -0.38, 0.30, 0.13],
                [0.3, -0.40, 0.36, 0.10],
                [0.75, -0.30, 0.30, 0.06],
                [0.95, -0.12, 0.18, 0.03],
                [1., 0.02, 0.06, 0.005],
            ],
            paint: dark,
            rough: 0.55,
        };
        fin(&mut m, &flipper, 7);
        let fluke = Fin {
            // The stock blends into a broad foil. The trailing edge
            // sweeps forward to a deep median notch behind the stock.
            root: Vec3::new(0., 0., -5.75),
            reach: Vec3::new(x * 2.05, 0., -0.06),
            chord: back,
            outline: &[
                [0., -0.44, 0.78, 0.17],
                [0.12, -0.36, 1.16, 0.14],
                [0.32, -0.16, 1.20, 0.115],
                [0.58, 0.16, 1.15, 0.085],
                [0.82, 0.60, 1.14, 0.046],
                [0.96, 0.98, 1.19, 0.018],
                [1., 1.21, 1.22, 0.003],
            ],
            paint: dark,
            rough: 0.55,
        };
        let first = m.geometry.vertices.len();
        fin(&mut m, &fluke, 7);
        // Relax the tips and twist the outer foil. Transform the normals
        // with the inverse transpose of this shear on both sides.
        for v in &mut m.geometry.vertices[first..] {
            let u = v.position[0] / fluke.reach.x;
            let bend = -0.22 + 0.17 * (v.position[2] + 6.5);
            v.position[1] += u * u * bend;
            let n = Vec3::from_slice(&v.normal);
            let slope = Vec3::new(2. * u * bend / fluke.reach.x, 0., 0.17 * u * u);
            v.normal[..3].copy_from_slice(&(n - n.y * slope).normalize().to_array());
        }
    }
    m
}

// The film uses only the two endpoints. Free lenses can share the
// intermediate bodies without storing per-camera history.
pub(crate) const FINE: usize = 8;
const FAR_GRID: (usize, usize) = (200, 96);
const NEAR_GRID: (usize, usize) = (460, 220);

#[derive(Default)]
pub(crate) struct WhaleBodies([Option<std::sync::Arc<Mesh>>; FINE + 1]);

impl WhaleBodies {
    pub fn end_morph(&mut self) {
        self.0[1..FINE].fill(None);
    }

    pub fn get(&mut self, level: usize) -> std::sync::Arc<Mesh> {
        if let Some(body) = &self.0[level] {
            return body.clone();
        }
        let mesh = match level {
            0 => whale(FAR_GRID.0, FAR_GRID.1),
            FINE => whale(NEAR_GRID.0, NEAR_GRID.1),
            _ => {
                let coarse = self.get(0);
                let fine = self.get(FINE);
                morph(&coarse, &fine, level as f32 / FINE as f32)
            }
        };
        self.0[level].insert(std::sync::Arc::new(mesh)).clone()
    }
}

// Collapse each fine ring and meridian to its nearest coarse counterpart.
// Each index advances by zero or one, so after removing degenerate faces
// the same diagonals, caps and winding survive as in the original loft.
fn coarse_index(index: usize) -> usize {
    let (rows, cols) = NEAR_GRID;
    let (r, c) = FAR_GRID;
    let end = (rows + 1) * (cols + 1);
    if index >= end {
        // Two cap centres followed by identical jaw, fins and flukes.
        return (r + 1) * (c + 1) + (index - end);
    }
    let row = index / (cols + 1);
    let col = index % (cols + 1);
    ((row * r + rows / 2) / rows) * (c + 1) + (col * c + cols / 2) / cols
}

fn morph(coarse: &Mesh, fine: &Mesh, t: f32) -> Mesh {
    let mut mesh = Mesh::default();
    mesh.geometry.indices.clone_from(&fine.geometry.indices);
    mesh.geometry.vertices.clone_from(&fine.geometry.vertices);
    let loft = (NEAR_GRID.0 + 1) * (NEAR_GRID.1 + 1) + 2;
    let blend = |a: [f32; 4], b: [f32; 4]| Vec4::from(a).lerp(Vec4::from(b), t).to_array();
    for (i, v) in mesh.geometry.vertices[..loft].iter_mut().enumerate() {
        let from = coarse.geometry.vertices[coarse_index(i)];
        v.position = blend(from.position, v.position);
        v.color = blend(from.color, v.color);
        v.normal = blend(from.normal, v.normal);
        let n = Vec3::from_slice(&v.normal).normalize_or(Vec3::from_slice(&from.normal));
        v.normal[..3].copy_from_slice(&n.to_array());
    }
    mesh
}

#[test]
fn collapsing_the_fine_whale_recovers_the_coarse_triangles() {
    let mut bodies = WhaleBodies::default();
    let far = bodies.get(0);
    let near = bodies.get(FINE);
    let collapsed: Vec<_> = near
        .geometry
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .filter_map(|tri| {
            let [a, b, c] = tri.map(|i| coarse_index(i as usize) as u32);
            (a != b && a != c && b != c).then_some([a, b, c])
        })
        .flatten()
        .collect();
    assert!(collapsed == far.geometry.indices);
    let mut previous = far
        .geometry
        .vertices
        .iter()
        .map(|v| Vec3::from_slice(&v.position))
        .collect::<Vec<_>>();
    let mut largest_step = 0f32;
    let mut jump = 0f32;
    for level in 1..=FINE {
        let body = bodies.get(level);
        assert!(std::sync::Arc::ptr_eq(&body, &bodies.get(level)));
        let mut next = Vec::new();
        for (i, v) in body.geometry.vertices.iter().enumerate() {
            let p = Vec3::from_slice(&v.position);
            assert!(p.is_finite() && Vec3::from_slice(&v.normal).is_normalized());
            let old = coarse_index(i);
            largest_step = largest_step.max(p.distance(previous[if level == 1 { old } else { i }]));
            jump = jump.max(p.distance(Vec3::from_slice(&far.geometry.vertices[old].position)));
            next.push(p);
        }
        previous = next;
    }
    assert!((largest_step * FINE as f32 - jump).abs() < 1e-5);
}

pub const SHARK: f32 = 2.7;

/// A bronze whaler in its rest pose, nose at +Z.
pub fn shark() -> Mesh {
    const BODY: &[Section] = &[
        [0.0, 0.015, 0.012, -0.016, 2., 0.],
        [0.03, 0.085, 0.05, -0.055, 2.1, 0.1],
        [0.08, 0.15, 0.10, -0.10, 2.1, 0.1],
        [0.18, 0.205, 0.175, -0.17, 2.1, 0.1],
        [0.32, 0.225, 0.235, -0.215, 2.1, 0.1],
        [0.45, 0.20, 0.215, -0.195, 2., 0.1],
        [0.60, 0.135, 0.145, -0.135, 2., 0.],
        [0.74, 0.07, 0.08, -0.075, 2., 0.],
        [0.84, 0.042, 0.048, -0.045, 2., 0.],
        [0.90, 0.025, 0.038, -0.032, 2., 0.],
    ];
    let bronze = Vec3::new(0.20, 0.185, 0.165);
    let mut m = Mesh::default();
    loft(&mut m, BODY, SHARK, 60, 30, |s, _, p| {
        let side = ease(-0.075, 0.015, p.y + 0.02 * (s * 60.).sin() * 0.4);
        let gill = (0..5)
            .map(|i| (-((s - 0.205 - 0.013 * i as f32 - 0.05 * p.y) / 0.0022).powi(2)).exp())
            .fold(0., f32::max)
            * ease(0.05, 0.02, p.y.abs())
            * ease(0.12, 0.16, p.x.abs());
        let eye = Vec2::new(p.z - SHARK * (0.5 - 0.075), p.y - 0.018).length();
        Skin {
            paint: Vec3::new(0.62, 0.62, 0.60).lerp(bronze, side)
                * (1. - 0.8 * gill)
                * (0.02 + 0.98 * ease(0.013, 0.020, eye)),
            rough: 0.42,
            lift: -0.006 * gill,
        }
    });
    let back = -Vec3::Z;
    let mut plate = |root, reach, outline| {
        fin(
            &mut m,
            &Fin {
                root,
                reach,
                chord: back,
                outline,
                paint: bronze * 0.85,
                rough: 0.45,
            },
            5,
        )
    };
    plate(
        Vec3::new(0., 0.19, 0.33),
        Vec3::new(0., 0.33, -0.06),
        &[
            [-0.1, -0.02, 0.34, 0.020],
            [0.4, 0.13, 0.33, 0.014],
            [0.8, 0.27, 0.36, 0.008],
            [1., 0.37, 0.41, 0.002],
        ],
    );
    plate(
        Vec3::new(0., 0.055, -0.62),
        Vec3::new(0., 0.075, -0.02),
        &[[-0.1, 0., 0.13, 0.008], [1., 0.10, 0.16, 0.002]],
    );
    plate(
        Vec3::new(0., 0., -1.00),
        Vec3::new(0., 0.56, -0.42),
        &[
            [-0.05, -0.05, 0.19, 0.022],
            [0.35, -0.02, 0.15, 0.014],
            [0.8, 0.02, 0.12, 0.007],
            [1., 0.08, 0.11, 0.002],
        ],
    );
    plate(
        Vec3::new(0., 0., -1.03),
        Vec3::new(0., -0.27, -0.10),
        &[
            [-0.05, -0.04, 0.16, 0.018],
            [0.6, 0.05, 0.13, 0.008],
            [1., 0.12, 0.15, 0.002],
        ],
    );
    for x in [1f32, -1.] {
        plate(
            Vec3::new(x * 0.17, -0.10, 0.60),
            Vec3::new(x * 0.52, -0.17, -0.20),
            &[
                [-0.1, -0.02, 0.25, 0.022],
                [0.4, 0.05, 0.22, 0.014],
                [0.85, 0.17, 0.25, 0.007],
                [1., 0.25, 0.28, 0.002],
            ],
        );
        plate(
            Vec3::new(x * 0.07, -0.12, -0.33),
            Vec3::new(x * 0.10, -0.06, -0.06),
            &[[-0.1, 0., 0.13, 0.008], [1., 0.07, 0.13, 0.002]],
        );
    }
    m
}

#[test]
fn bodies_are_closed_finite_and_face_outwards() {
    for (mesh, length) in [
        (sardine(0), 1.),
        (sardine(1), 1.),
        (sardine(2), 1.),
        (whale(460, 220), WHALE),
        (whale(200, 96), WHALE),
        (shark(), SHARK),
    ] {
        assert!(mesh
            .geometry
            .indices
            .iter()
            .all(|&i| (i as usize) < mesh.geometry.vertices.len()));
        let mut z = [f32::INFINITY, f32::NEG_INFINITY];
        let mut outward = 0.;
        for v in &mesh.geometry.vertices {
            let (p, n) = (Vec3::from_slice(&v.position), Vec3::from_slice(&v.normal));
            assert!(p.is_finite() && (n.length() - 1.).abs() < 1e-3);
            z = [z[0].min(p.z), z[1].max(p.z)];
            outward += n.dot(Vec3::new(p.x, p.y, 0.)).signum();
        }
        assert!((z[1] - z[0]) > 0.85 * length && (z[1] - z[0]) < 1.15 * length);
        assert!(
            outward > 0.5 * mesh.geometry.vertices.len() as f32,
            "{outward} of {}",
            mesh.geometry.vertices.len()
        );
    }
}

#[cfg(test)]
impl WhaleBodies {
    // Logical bytes of the source, excluding allocator overhead. The renderer
    // uploads the used slices once each per distinct rigid source.
    pub(crate) fn storage(&self) -> (usize, usize, usize) {
        let mut capacity = 0;
        let mut used = 0;
        let mut count = 0;
        for mesh in self.0.iter().flatten() {
            count += 1;
            capacity += mesh.geometry.vertices.capacity() * size_of::<Vertex>()
                + mesh.geometry.indices.capacity() * size_of::<u32>();
            used += size_of_val(mesh.geometry.vertices.as_slice())
                + size_of_val(mesh.geometry.indices.as_slice());
        }
        (count, capacity, used)
    }
}
