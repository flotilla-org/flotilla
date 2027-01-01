use glam::{vec3, Vec3};
use prism_world::{
    contact::{Finish, Footprint, Surface},
    Articulation, Mesh,
};
pub(super) fn footprint(part: super::Part, [x, top, z]: [f32; 3]) -> Footprint {
    let size = part.footprint_mm();
    Footprint::rect([x, z], size.map(|s| s * 0.5), top)
}

const fn paint(color: Vec3) -> Finish {
    Finish::Paint(color)
}

const BLACK: Finish = paint(vec3(0.004, 0.005, 0.008));
const RUBBER: Finish = paint(vec3(0.022, 0.028, 0.038));
const ALLOY: Finish = Finish::Alloy(vec3(0.34, 0.39, 0.44));
const INK: Finish = paint(vec3(0.55, 0.62, 0.69));
pub(super) const CYAN: Vec3 = vec3(0.016, 0.75, 0.96);
pub(super) const AMBER: Vec3 = vec3(1., 0.35, 0.036);

pub(super) struct Panel<'a> {
    pub(super) mesh: &'a mut Mesh,
    pub(super) center: Vec3,
    pub(super) scale: f32,
}

fn outline([x, z]: [f32; 2], [w, d]: [f32; 2], y: f32, cut: f32) -> [Vec3; 8] {
    let (l, r, f, b) = (x - w * 0.5, x + w * 0.5, z - d * 0.5, z + d * 0.5);
    [
        vec3(l, y, f + cut),
        vec3(l, y, b - cut),
        vec3(l + cut, y, b),
        vec3(r - cut, y, b),
        vec3(r, y, b - cut),
        vec3(r, y, f + cut),
        vec3(r - cut, y, f),
        vec3(l + cut, y, f),
    ]
}

impl Panel<'_> {
    fn point(&mut self, p: Vec3, n: Vec3, finish: Finish) -> u32 {
        self.mesh
            .panel_vertex(self.center + p * self.scale, n, p, finish)
    }

    fn face(&mut self, points: &[Vec3], n: Vec3, finish: Finish) {
        let start = self.mesh.geometry.vertices.len() as u32;
        for &p in points {
            self.point(p, n, finish);
        }
        for i in 2..points.len() as u32 {
            self.mesh
                .geometry
                .indices
                .extend([start, start + i - 1, start + i]);
        }
    }

    fn mark(&mut self, x: f32, z: f32, y: f32, w: f32, d: f32, finish: Finish) {
        let [a, b, _, _, c, e, _, _] = outline([x, z], [w, d], y, 0.);
        self.face(&[a, b, c, e], Vec3::Y, finish);
    }

    fn band(&mut self, lo: [Vec3; 8], hi: [Vec3; 8], finish: Finish) {
        for i in 0..8 {
            let j = (i + 1) % 8;
            let n = (lo[j] - lo[i]).cross(hi[i] - lo[i]).normalize();
            self.face(&[lo[i], lo[j], hi[j], hi[i]], n, finish);
        }
    }

    fn key(
        &mut self,
        at: [f32; 2],
        size: [f32; 2],
        bottom: f32,
        top: f32,
        side: Finish,
        crown: Finish,
    ) {
        let base = outline(at, size, bottom, 3.);
        let shoulder = outline(at, size, top - 1.4, 3.);
        let lip = outline(at, size.map(|s| s - 3.), top, 2.);
        self.band(base, shoulder, side);
        self.band(shoulder, lip, crown);
        self.face(&lip, Vec3::Y, crown);
    }

    // Only the cap moves. Keep key skirts attached to their fixed lower edge.
    fn split_cap(&mut self, start: (usize, usize), parts: &mut Articulation, key: bool) {
        let joint = parts.joint_count as u32;
        parts.joint_count += 1;
        let base = parts.vertices.len() as u32;
        let floor = self.center.y + 0.3 * self.scale;
        for v in self.mesh.geometry.vertices.drain(start.0..) {
            parts.joints.push(if key && v.position[1] == floor {
                0
            } else {
                joint
            });
            parts.vertices.push(v);
        }
        parts.indices.extend(
            self.mesh
                .geometry
                .indices
                .drain(start.1..)
                .map(|i| base + (i - start.0 as u32)),
        );
    }

    pub(super) fn fader(
        &mut self,
        [x, top, z]: [f32; 3],
        colors: &[Finish],
        moving: Option<&mut Articulation>,
    ) -> Footprint {
        self.mark(x, 0., 0.15, 6., 158., RUBBER);
        self.mark(x, 0., 0.3, 4., 156., BLACK);
        self.mark(x + 14., 0., 0.15, 5., 149., BLACK);
        for k in 0..=20 {
            let length = if k % 5 == 0 { 8. } else { 4. };
            self.mark(
                x - 5. - length * 0.5,
                k as f32 * 7.2 - 72.,
                0.2,
                length,
                1.,
                INK,
            );
        }
        for (k, &color) in colors[..16].iter().enumerate() {
            self.mark(x + 14., k as f32 * 9. - 67.5, 0.3, 3.4, 6.8, color);
        }
        self.mark(x, 91., 0.2, 20., 2., colors[16]);
        self.mark(x, -91., 0.2, 11., 1.5, INK);
        let start = (
            self.mesh.geometry.vertices.len(),
            self.mesh.geometry.indices.len(),
        );
        let at = [x, z];
        let size = super::Part::Strip.footprint_mm();
        self.band(
            outline(at, [3.5, 12.], 0.3, 0.6),
            outline(at, [3.5, 12.], 1., 0.6),
            BLACK,
        );
        self.key(at, size, 1., top, RUBBER, paint(vec3(0.095, 0.11, 0.14)));
        for offset in [-7., -4., 4., 7.] {
            let rail = outline([x, z + offset], [17., 1.8], top, 0.5);
            let ridge = outline(
                [x, z + offset],
                [16., 1.],
                top + super::Part::Strip.relief_mm(),
                0.3,
            );
            self.band(rail, ridge, RUBBER);
            self.face(&ridge, Vec3::Y, RUBBER);
        }
        self.mark(x, z, top + 0.15, 19., 2.4, colors[17]);
        if let Some(parts) = moving {
            self.split_cap(start, parts, false);
        }
        Footprint::rect(at, size.map(|s| s * 0.5), top)
    }

    pub(super) fn pad(
        &mut self,
        [x, top, z]: [f32; 3],
        colors: &[Finish],
        moving: Option<&mut Articulation>,
    ) -> Footprint {
        let at = [x, z];
        let size = super::Part::Key.footprint_mm();
        self.face(&outline(at, [37., 33.], 0.25, 4.), Vec3::Y, BLACK);
        let start = (
            self.mesh.geometry.vertices.len(),
            self.mesh.geometry.indices.len(),
        );
        self.key(at, size, 0.3, top, colors[0], colors[1]);
        let glass = colors[2];
        self.face(&outline(at, [27., 23.], top + 0.1, 1.6), Vec3::Y, glass);
        self.mark(
            x,
            z - 7.,
            top + super::Part::Key.relief_mm(),
            10.,
            1.8,
            colors[3],
        );
        if let Some(parts) = moving {
            self.split_cap(start, parts, true);
        }
        Footprint::rect(at, size.map(|s| s * 0.5), top)
    }
}

pub(super) fn plate(panel: &mut Panel, contacts: &[Footprint], divider: Option<f32>) -> Surface {
    let surface = panel.mesh.contact_surface(contacts);
    let plate = Finish::Plate(surface);
    let bottom = outline([0.; 2], [356., 212.], -17., 6.);
    let skirt = outline([0.; 2], [360., 216.], -13., 7.);
    let rim = outline([0.; 2], [360., 216.], -2., 7.);
    let deck = outline([0.; 2], [356., 212.], 0., 6.);
    panel.band(bottom, skirt, BLACK);
    let mut underside = bottom;
    underside.reverse();
    panel.face(&underside, Vec3::NEG_Y, BLACK);
    panel.band(skirt, rim, RUBBER);
    panel.band(rim, deck, ALLOY);
    panel.face(&deck, Vec3::Y, plate);
    if let Some(x) = divider {
        panel.mark(x, 0., 0.16, 1.2, 188., ALLOY);
    }
    for x in [-170., 170.] {
        for z in [-98., 98.] {
            let head = outline([x, z], [6., 6.], 0.5, 1.75);
            panel.face(&head, Vec3::Y, ALLOY);
            panel.mark(x, z, 0.65, 4., 1., BLACK);
            panel.mark(x, z, 0.65, 1., 4., BLACK);
        }
    }
    surface
}
