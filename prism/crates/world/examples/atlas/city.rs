use glam::{vec3 as v, Vec3};
use prism_world::{Camera, Mesh};
use std::{f32::consts::TAU, io::Write, ops::Range};
pub const SCALE: f32 = 0.28;
const Y: Vec3 = Vec3::Y;
const INK: Vec3 = v(0.005, 0.009, 0.022);
pub const PROJECTS: [(Vec3, Vec3); 5] = [
    (v(0., 0., 0.), v(0.01, 0.79, 1.)),
    (v(-6.15, 0., 3.35), v(0.50, 0.19, 1.)),
    (v(6.15, 0., 3.35), v(1., 0.29, 0.035)),
    (v(-6.15, 0., -3.35), v(0.01, 1., 0.49)),
    (v(6.15, 0., -3.35), v(1., 0.075, 0.33)),
];
fn radial(t: f32) -> Vec3 {
    let (x, z) = (TAU * t).sin_cos();
    v(x, 0., z)
}
fn quad(m: &mut Mesh, p: [Vec3; 4], c: Vec3, e: f32) {
    let i = m.geometry.vertices.len() as u32;
    let n = (p[1] - p[0]).cross(p[3] - p[0]).normalize_or_zero();
    for a in p {
        m.vertex(a * SCALE, n, c, 0.73, e, 0.);
    }
    m.geometry
        .indices
        .extend([i, i + 1, i + 2, i, i + 2, i + 3]);
}
fn ring(m: &mut Mesh, p: Vec3, r: f32, w: f32, c: Vec3, e: f32, count: usize) {
    for j in 0..count {
        let a = radial(j as f32 / count as f32);
        let b = radial((j + 1) as f32 / count as f32);
        quad(
            m,
            [p + a * r, p + b * r, p + b * (r - w), p + a * (r - w)],
            c,
            e,
        );
    }
}
fn wall(m: &mut Mesh, p: Vec3, r: f32, h: f32, c: Vec3, e: f32, count: usize) {
    for j in 0..count {
        let a = p + radial(j as f32 / count as f32) * r;
        let b = p + radial((j + 1) as f32 / count as f32) * r;
        quad(m, [a, b, b + Y * h, a + Y * h], c, e);
    }
}
fn plinth(m: &mut Mesh, p: Vec3, r: f32, h: f32, c: Vec3) {
    wall(m, p, r, h, INK, 0., 72);
    wall(m, p + Y * h * 0.24, r + 0.005, h * 0.16, c, 0.35, 72);
    let q = p + Y * h;
    ring(m, q, r, r, INK + c * 0.024, 0., 72);
    ring(m, q + Y * 0.003, r, 0.03, c * 0.63, 0.4, 72);
    ring(m, q + Y * 0.003, r - 0.08, 0.012, c * 0.25, 0., 72);
}
pub struct Node {
    pub id: usize,
    pub tip: Vec3,
    lights: Range<usize>,
    accent: Vec3,
}
struct Route {
    a: Vec3,
    b: Vec3,
    dot: Range<usize>,
    offsets: Vec<Vec3>,
}
fn point(a: Vec3, b: Vec3, t: f32) -> Vec3 {
    a.lerp(b, t) + Y * (0.29 + 4. * t * (1. - t) * 1.30)
}
pub fn activity(id: usize, time: f32, floor: usize) -> f32 {
    let f = (time * (1.2 + (id % 5) as f32 * 0.4) + id as f32 * 1.75 - floor as f32 * 0.47).sin();
    0.03 + 3.8 * f.max(0.).powi(3)
}

pub struct City {
    pub mesh: Mesh,
    pub nodes: Vec<Node>,
    pub first_dynamic: usize,
    routes: Vec<Route>,
    pub pods: Vec<Vec3>,
}
// Retain the original triangle stream and pack changing ranges together. The
// renderer can then update all active bands and packets in one queue write.
fn pack(mesh: &mut Mesh, nodes: &mut [Node], routes: &mut [Route]) -> usize {
    let mut moving = Vec::new();
    let mut remap = vec![None; mesh.geometry.vertices.len()];
    let mut ranges: Vec<_> = nodes
        .iter_mut()
        .map(|n| &mut n.lights)
        .chain(routes.iter_mut().map(|r| &mut r.dot))
        .collect();
    for r in &mut ranges {
        let first = moving.len();
        for index in (**r).clone() {
            remap[index] = Some(moving.len());
            moving.push(mesh.geometry.vertices[index]);
        }
        **r = first..moving.len();
    }
    let base = mesh.geometry.vertices.len() - moving.len();
    for r in ranges {
        r.start += base;
        r.end += base;
    }
    let mut fixed = 0;
    for (i, slot) in remap.iter_mut().enumerate() {
        *slot = Some(if let Some(offset) = *slot {
            base + offset
        } else {
            mesh.geometry.vertices[fixed] = mesh.geometry.vertices[i];
            fixed += 1;
            fixed - 1
        });
    }
    mesh.geometry.vertices[base..].copy_from_slice(&moving);
    for index in &mut mesh.geometry.indices {
        *index = remap[*index as usize].unwrap() as u32;
    }
    base
}
impl City {
    pub fn new() -> Self {
        Self::grouped(std::array::from_fn(|i| i), 0)
    }
    pub fn grouped(order: [usize; 105], selected: usize) -> Self {
        let mut mesh = Mesh::default();
        let m = &mut mesh;
        let mut nodes = vec![];
        let mut routes = vec![];
        let mut pods = vec![];
        ring(m, Vec3::ZERO, 60., 60., INK * 0.2, 0., 64);
        for i in -24..=24 {
            for j in -20..=20 {
                let p = v(i as f32 * 0.5, 0.01, j as f32 * 0.5);
                ring(m, p, 0.016, 0.016, v(0.09, 0.18, 0.26), 0., 4);
            }
        }
        for (k, (p, c)) in PROJECTS.into_iter().enumerate() {
            let r = if k == 0 { 2.59 } else { 2.43 };
            plinth(m, p, r, 0.29, c);
            for n in 0..96 {
                let d = radial(n as f32 / 96.);
                let w = d.cross(Y) * 0.012;
                let a = p + d * (r + 0.09) + Y * 0.016;
                let b = a + d * if n % 8 == 0 { 0.15 } else { 0.06 };
                quad(m, [a - w, b - w, b + w, a + w], c * 0.55, 0.15);
            }
            for t in 0..3 {
                let q = p + radial(t as f32 / 3.) * 1.235 + Y * 0.29;
                pods.push(q);
                plinth(m, q, 1., 0.20, c);
                for s in 0..7 {
                    let id = order[nodes.len()];
                    let a = q
                        + Y * 0.2
                        + if s == 0 {
                            Vec3::ZERO
                        } else {
                            radial(s as f32 / 6.) * 0.575
                        };
                    let floors = if id == 6 {
                        9
                    } else if id.is_multiple_of(7) {
                        10
                    } else {
                        2 + (id * 37 + id / 9) % 6
                    };
                    let tip = a + Y * (floors as f32 * 0.105);
                    let col = if id == selected { v(1., 0.75, 0.23) } else { c };
                    wall(m, a, 0.239, tip.y - a.y, INK + c * 0.055, 0., 6);
                    let start = m.geometry.vertices.len();
                    ring(m, tip, 0.239, 0.239, col * 0.12, 0., 6);
                    ring(m, tip + Y * 0.004, 0.225, 0.028, col, 0.4, 6);
                    for floor in 0..floors {
                        wall(
                            m,
                            a + Y * (0.042 + floor as f32 * 0.105),
                            0.241,
                            0.043,
                            col * 0.36,
                            0.,
                            6,
                        );
                    }
                    ring(m, tip + Y * 0.006, 0.12, 0.12, col, 1., 6);
                    nodes.push(Node {
                        id,
                        accent: c,
                        tip,
                        lights: start..m.geometry.vertices.len(),
                    });
                }
            }
        }
        for (i, j) in [(1, 0), (2, 0), (0, 3), (0, 4), (1, 3), (4, 2)] {
            let (p, c) = PROJECTS[i];
            let (q, _) = PROJECTS[j];
            let d = (q - p).normalize();
            let w = d.cross(Y);
            for lane in -1..=1 {
                let a = p + d * 2.35 + w * 0.16 * lane as f32;
                let b = q - d * 2.35 + w * 0.16 * lane as f32;
                for n in 0..48 {
                    let x = point(a, b, n as f32 / 48.);
                    let y = point(a, b, (n + 1) as f32 / 48.);
                    quad(
                        m,
                        [x - w * 0.014, y - w * 0.014, y + w * 0.014, x + w * 0.014],
                        c * 0.55,
                        0.65,
                    );
                }
                let start = m.geometry.vertices.len();
                ring(m, a, 0.065, 0.065, c + Vec3::splat(0.35), 4., 8);
                routes.push(Route {
                    a,
                    b,
                    dot: start..m.geometry.vertices.len(),
                    offsets: m.geometry.vertices[start..]
                        .iter()
                        .map(|v| Vec3::from_slice(&v.position) - a * SCALE)
                        .collect(),
                });
            }
        }
        let first_dynamic = pack(m, &mut nodes, &mut routes);
        Self {
            first_dynamic,
            mesh,
            nodes,
            routes,
            pods,
        }
    }
    pub fn select(&mut self, selected: usize) {
        for n in &self.nodes {
            let c = if n.id == selected {
                v(1., 0.75, 0.23)
            } else {
                n.accent
            };
            let mut bands = self.mesh.geometry.vertices[n.lights.clone()]
                .chunks_mut(24)
                .peekable();
            for i in 0..n.lights.len() / 24 {
                let band = bands.next().unwrap();
                let scale = if i == 0 {
                    0.12
                } else if i == 1 || bands.peek().is_none() {
                    1.
                } else {
                    0.36
                };
                for vertex in band {
                    vertex.color[..3].copy_from_slice(&(c * scale).to_array());
                }
            }
        }
    }
    pub fn tick(&mut self, time: f32) {
        for node in &self.nodes {
            let id = node.id;
            for (floor, band) in self.mesh.geometry.vertices
                [node.lights.start + 48..node.lights.end]
                .chunks_mut(24)
                .enumerate()
            {
                let value = activity(id, time, floor);
                for vertex in band {
                    vertex.color[3] = value;
                }
            }
        }
        for (i, r) in self.routes.iter_mut().enumerate() {
            let next = point(r.a, r.b, (time * 0.52 + i as f32 * 0.373).fract());
            for (vertex, offset) in self.mesh.geometry.vertices[r.dot.clone()]
                .iter_mut()
                .zip(&r.offsets)
            {
                vertex.position[..3].copy_from_slice(&(next * SCALE + offset).to_array());
            }
        }
    }
    pub fn update(&mut self, frame: usize, output: &mut impl Write) -> std::io::Result<Camera> {
        let time = frame as f32 / 24.;
        self.tick(time);
        let ease = |t: f32| {
            let x = t.clamp(0., 1.);
            x * x * (3. - 2. * x)
        };
        let zoom = ease((time - 1.3) / 3.) - ease((time - 8.2) / 3.);
        let pin = ease((time - 5.) / 2.) - ease((time - 8.2) / 1.7);
        let aim = (Y * 0.45).lerp(self.nodes[0].tip - Y * 0.44, pin);
        let offset = v(0., 17., -16.)
            .lerp(v(2., 7.4, -8.), zoom)
            .lerp(v(-1.35, 4.85, -2.9), pin);
        let camera = Camera {
            eye: (aim + offset) * SCALE,
            target: aim * SCALE,
            fov_y: 0.54,
        };
        write!(output, "{frame} {zoom} {pin}")?;
        for p in PROJECTS
            .map(|(p, _)| p)
            .into_iter()
            .chain(self.pods.iter().copied())
            .chain(self.nodes.iter().take(7).map(|n| n.tip))
        {
            let q = camera.matrix(16. / 9.).project_point3(p * SCALE);
            write!(output, " {} {}", 800. * (1. + q.x), 450. * (1. - q.y))?;
        }
        writeln!(output)?;
        Ok(camera)
    }
}

#[test]
fn traffic_keeps_bindings_and_the_return_camera() {
    let mut city = City::new();
    assert_eq!(
        (city.nodes.len(), city.pods.len(), city.routes.len()),
        (105, 15, 18)
    );
    let mut sink = std::io::sink();
    let first = city.update(0, &mut sink).unwrap();
    let lights = city.nodes[0].lights.clone();
    let brightness = city.mesh.geometry.vertices[lights.start + 48].color[3];
    let packet = city.mesh.geometry.vertices[city.routes[0].dot.start].position;
    let layout = city.mesh.geometry.indices.clone();
    let storage = city.mesh.geometry.vertices.as_ptr();
    let tip = city.nodes[0].tip;
    let close = city.update(180, &mut sink).unwrap();
    assert_ne!(
        brightness,
        city.mesh.geometry.vertices[lights.start + 48].color[3]
    );
    assert_ne!(
        packet,
        city.mesh.geometry.vertices[city.routes[0].dot.start].position
    );
    assert!(close.matrix(16. / 9.).project_point3(tip * SCALE).x.abs() < 0.01);
    assert_eq!(first, city.update(287, &mut sink).unwrap());
    assert_eq!(tip, city.nodes[0].tip);
    assert_eq!(storage, city.mesh.geometry.vertices.as_ptr());
    assert_eq!(layout, city.mesh.geometry.indices);
    city.tick(0.);
    assert_eq!(
        packet,
        city.mesh.geometry.vertices[city.routes[0].dot.start].position
    );
}
