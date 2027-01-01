//! Synthetic grouped source. Only regrouping reads the hierarchy. Traffic
//! updates prebound vertex ranges, including a second instance of the selection.
use glam::{vec3 as v, Vec3};
use prism_world::{Assembly, Mesh};
use std::{collections::BTreeMap, ops::Range};

pub type Id = u32;
pub const W: usize = 72;
pub const H: usize = 30;
pub type Raster = [u8; W * H];
const INK: Vec3 = v(0.009, 0.016, 0.032);
const FRAME: Vec3 = v(0.07, 0.09, 0.14);
const PALETTE: [Vec3; 3] = [
    v(0.018, 0.74, 0.95),
    v(1., 0.39, 0.042),
    v(0.37, 0.96, 0.42),
];

fn rect(m: &mut Mesh, center: Vec3, x: Vec3, y: Vec3, color: Vec3, e: f32) {
    let x = x * 0.5;
    let y = y * 0.5;
    let n = x.cross(y).normalize();
    let i = m.geometry.vertices.len() as u32;
    for p in [-x - y, x - y, x + y, -x + y] {
        m.vertex(center + p, n, color, 0.42, e, 0.);
    }
    m.geometry
        .indices
        .extend_from_slice(&[i, i + 1, i + 2, i, i + 2, i + 3]);
}

fn block(m: &mut Mesh, c: Vec3, size: Vec3, color: Vec3) {
    let x = Vec3::X * size.x;
    let y = Vec3::Y * size.y;
    let z = Vec3::Z * size.z;
    for (a, b, d) in [(x, y, z), (y, z, x), (z, x, y)] {
        rect(m, c + d * 0.5, a, b, color, 0.);
        rect(m, c - d * 0.5, -a, b, color, 0.);
    }
}

struct Screen {
    origin: Vec3,
    body: Range<usize>,
    activity: Range<usize>,
    dots: Range<usize>,
}
impl Screen {
    fn build(m: &mut Mesh, origin: Vec3, accent: Vec3, detail: bool) -> Self {
        let start = m.geometry.vertices.len();
        block(m, origin, v(2.64, 1.46, 0.16), FRAME);
        block(m, origin - v(0., 0., 0.055), v(2.55, 1.37, 0.1), INK);
        let front = origin - v(0., 0., 0.11);
        for i in 0..3 {
            rect(
                m,
                front + v(-1.15 + i as f32 * 0.09, 0.59, 0.),
                -Vec3::X * 0.052,
                Vec3::Y * 0.052,
                accent,
                0.8,
            );
        }
        let led = m.geometry.vertices.len();
        rect(
            m,
            front + v(0.43, 0.59, 0.),
            -Vec3::X * 1.46,
            Vec3::Y * 0.046,
            accent,
            0.1,
        );
        let dots = m.geometry.vertices.len();
        let (w, h) = if detail { (W, H) } else { (W / 3, H / 3) };
        for y in 0..h {
            for x in 0..w {
                let dx = 2.4 / w as f32;
                let dy = 1.1 / h as f32;
                rect(
                    m,
                    front
                        + v(
                            (x as f32 + 0.5) * dx - 1.2,
                            0.47 - (y as f32 + 0.5) * dy,
                            0.,
                        ),
                    -Vec3::X * dx * 0.84,
                    Vec3::Y * dy * 0.79,
                    INK,
                    0.,
                );
            }
        }
        let end = m.geometry.vertices.len();
        Self {
            origin,
            body: start..end,
            activity: led..dots,
            dots: dots..end,
        }
    }
    fn place(&mut self, m: &mut Mesh, to: Vec3) {
        if self.origin == to {
            return;
        }
        for vertex in &mut m.geometry.vertices[self.body.clone()] {
            for (axis, shift) in vertex
                .position
                .iter_mut()
                .zip((to - self.origin).to_array())
            {
                *axis += shift;
            }
        }
        self.origin = to;
    }
    fn paint(&self, m: &mut Mesh, live: &Raster, activity: u8) {
        let gain = activity as f32 / 255.;
        for v in &mut m.geometry.vertices[self.activity.clone()] {
            v.color[3] = gain * 2.5;
        }
        let scale = if self.dots.len() == W * H * 4 { 1 } else { 3 };
        for (i, quad) in m.geometry.vertices[self.dots.clone()]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            let x = (i % (W / scale)) * scale;
            let y = (i / (W / scale)) * scale;
            let mut value = 0;
            for row in y..y + scale {
                for col in x..x + scale {
                    value = value.max(live[row * W + col]);
                }
            }
            let color = if value == 0 {
                INK.extend(0.)
            } else {
                PALETTE[value as usize % 3].extend(0.3 + gain)
            };
            for v in quad {
                v.color = color.to_array();
            }
        }
    }
}

pub struct Gallery {
    pub mesh: Mesh,
    selected: Id,
    screens: BTreeMap<Id, Screen>,
    pinned: Screen,
    pub queries: usize,
}
impl Gallery {
    pub fn new(groups: &[Vec<Id>], selected: Id, independent: bool) -> Self {
        let mut mesh = Mesh::default();
        block(&mut mesh, v(0., 0.1, 2.), v(16., 0.2, 12.), FRAME);
        let mut backdrop = Mesh::default();
        let mut screens = BTreeMap::new();
        for (g, ids) in groups.iter().enumerate() {
            let x = (g as f32 - 1.) * 3.;
            let wall = if independent {
                &mut backdrop
            } else {
                &mut mesh
            };
            block(wall, v(x, 2.95, 2.3), v(2.91, 5.4, 0.3), INK);
            rect(
                wall,
                v(x, 5.55, 2.1),
                -Vec3::X * 2.66,
                Vec3::Y * 0.05,
                PALETTE[g],
                1.,
            );
            for &id in ids {
                let screen = Screen::build(&mut mesh, Vec3::ZERO, PALETTE[id as usize % 3], false);
                assert!(screens.insert(id, screen).is_none());
            }
        }
        let pinned = Screen::build(
            &mut mesh,
            v(0., 1.2, -1.),
            PALETTE[selected as usize % 3],
            true,
        );
        block(&mut mesh, v(0., 0.35, -1.), v(2., 0.3, 0.96), FRAME);
        if independent {
            mesh.assemblies
                .mount(
                    "backdrop",
                    Assembly {
                        source: backdrop.into(),
                        translation: Vec3::ZERO,
                        palette: vec![],
                        contacts: Default::default(),
                    },
                )
                .unwrap();
        }
        let mut this = Self {
            mesh,
            screens,
            pinned,
            selected,
            queries: 0,
        };
        this.regroup(groups);
        this
    }
    pub fn regroup(&mut self, groups: &[Vec<Id>]) {
        self.queries += 1;
        for (g, ids) in groups.iter().enumerate() {
            for (i, id) in ids.iter().enumerate() {
                self.screens.get_mut(id).unwrap().place(
                    &mut self.mesh,
                    v((g as f32 - 1.) * 3., 4.63 - i as f32 * 1.58, 1.96),
                );
            }
        }
    }
    pub fn position(&self, id: Id) -> Vec3 {
        self.screens[&id].origin
    }
    /// The selected terminal is painted twice, in its group and on the desk.
    pub fn selected_ranges(&self) -> [Range<usize>; 2] {
        [&self.screens[&self.selected], &self.pinned].map(|s| s.activity.start..s.dots.end)
    }
    pub fn publish(&mut self, id: Id, live: &Raster, activity: u8) {
        self.screens[&id].paint(&mut self.mesh, live, activity);
        if self.selected == id {
            self.pinned.paint(&mut self.mesh, live, activity);
        }
    }
}
