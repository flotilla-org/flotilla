//! The compiled facets are immutable. Each view retains its own displayed transform.
use super::{Mat3, Mesh, Mount, Port, Vec3, MM};
use serde::Deserialize;
use std::sync::Arc;

pub(super) const DRIVES: [&str; 4] = ["shape.lift", "shape.turn", "shape.tilt", "shape.glow"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Spec {
    anchor: String,
    toggle: String,
    lift_mm: [f32; 2],
    turn_deg: [f32; 2],
    tilt_deg: [f32; 2],
    points_mm: Vec<[f32; 3]>,
    materials: Vec<Material>,
    faces: Vec<[usize; 4]>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct Material {
    rgb: [f32; 3],
    roughness: f32,
    emission: f32,
}

struct Face {
    points: [Vec3; 3],
    normal: Vec3,
    material: Material,
}

struct Geometry {
    anchor: String,
    pad: usize,
    faces: Vec<Face>,
}

pub(super) struct Shape {
    geometry: Arc<Geometry>,
    lift: [f32; 2],
    turn: [f32; 2],
    tilt: [f32; 2],
}

impl Spec {
    pub(super) fn compile(self) -> Result<Shape, String> {
        let Some(Port::Pad(pad)) = Port::named(&self.toggle) else {
            return Err("toggle requires a panel key".into());
        };
        if !(1..=32).contains(&self.anchor.len())
            || !self
                .anchor
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            || Port::named(&self.anchor).is_some()
        {
            return Err("expected a distinct spatial anchor name".into());
        }
        if !(3..=48).contains(&self.points_mm.len())
            || !(1..=8).contains(&self.materials.len())
            || !(1..=26).contains(&self.faces.len())
        {
            return Err("expected 3..48 points, 1..8 materials and 1..26 triangles".into());
        }
        if !self.lift_mm.iter().all(|v| (0.0..=100.).contains(v))
            || !self
                .turn_deg
                .iter()
                .chain(&self.tilt_deg)
                .all(|v| v.abs() <= 360.)
            || !self
                .points_mm
                .iter()
                .all(|&p| Vec3::from(p).length() <= 80.)
        {
            return Err("spatial transform or radius out of range".into());
        }
        for m in &self.materials {
            if !m
                .rgb
                .iter()
                .chain([&m.roughness, &m.emission])
                .all(|v| (0.0..=1.).contains(v))
            {
                return Err("expected normalized material channels".into());
            }
        }
        let mut faces = Vec::with_capacity(self.faces.len());
        for [a, b, c, m] in self.faces {
            let point = |i: usize| {
                self.points_mm
                    .get(i)
                    .copied()
                    .map(Vec3::from)
                    .ok_or("unknown point")
            };
            let points = [point(a)?, point(b)?, point(c)?];
            let normal = (points[1] - points[0]).cross(points[2] - points[0]);
            if normal.length() < 0.01 {
                return Err("degenerate triangle".into());
            }
            let material = *self.materials.get(m).ok_or("unknown material")?;
            faces.push(Face {
                points,
                normal: normal.normalize(),
                material,
            });
        }
        Ok(Shape {
            geometry: Arc::new(Geometry {
                anchor: self.anchor,
                pad,
                faces,
            }),
            lift: self.lift_mm,
            turn: self.turn_deg.map(f32::to_radians),
            tilt: self.tilt_deg.map(f32::to_radians),
        })
    }
}

#[derive(Clone)]
pub(crate) struct SpatialPose {
    geometry: Arc<Geometry>,
    at: Vec3,
    axes: Mat3,
    glow: f32,
}

impl Shape {
    pub(super) fn pose(
        &self,
        mount: Mount,
        cap: [f32; 3],
        drives: [Option<f32>; 4],
    ) -> SpatialPose {
        let [lift, turn, tilt, glow] = drives.map(|d| d.unwrap_or(0.5).clamp(0., 1.));
        let map = |[lo, hi]: [f32; 2], v: f32| lo + (hi - lo) * v;
        SpatialPose {
            geometry: Arc::clone(&self.geometry),
            at: mount.point(cap) + mount.axes.y_axis * (map(self.lift, lift) * MM),
            axes: mount.axes
                * Mat3::from_rotation_y(map(self.turn, turn))
                * Mat3::from_rotation_x(map(self.tilt, tilt)),
            glow,
        }
    }
}

impl SpatialPose {
    pub(crate) fn anchor(&self) -> (&str, Vec3) {
        (&self.geometry.anchor, self.at)
    }

    pub(crate) fn pad(&self) -> usize {
        self.geometry.pad
    }

    fn world(&self, face: &Face) -> [Vec3; 3] {
        face.points.map(|p| self.at + self.axes * p * MM)
    }

    pub(crate) fn points(&self) -> impl Iterator<Item = Vec3> + '_ {
        self.geometry.faces.iter().flat_map(|face| self.world(face))
    }

    pub(super) fn append(&self, mesh: &mut Mesh) {
        for face in &self.geometry.faces {
            let [a, b, c] = self.world(face);
            let n = self.axes * face.normal;
            let m = face.material;
            for (normal, triangle) in [(n, [a, b, c]), (-n, [a, c, b])] {
                for p in triangle {
                    let index = mesh.vertex(
                        p,
                        normal,
                        m.rgb.into(),
                        m.roughness,
                        m.emission * self.glow,
                        0.,
                    );
                    mesh.geometry.indices.push(index);
                }
            }
        }
    }

    /// Nearest two-sided triangle. The host checks visibility against the displayed depth.
    pub(crate) fn pick(&self, eye: Vec3, ray: Vec3) -> Option<Vec3> {
        let dir = ray.try_normalize()?;
        let mut nearest = f32::INFINITY;
        for face in &self.geometry.faces {
            let [a, b, c] = self.world(face);
            let e = b - a;
            let f = c - a;
            let h = dir.cross(f);
            let det = e.dot(h);
            if det.abs() < 1e-12 {
                continue;
            }
            let s = eye - a;
            let u = s.dot(h) / det;
            let q = s.cross(e);
            let v = dir.dot(q) / det;
            let t = f.dot(q) / det;
            if u >= -1e-5 && v >= -1e-5 && u + v <= 1.00001 && t > 0. {
                nearest = nearest.min(t);
            }
        }
        nearest.is_finite().then(|| eye + dir * nearest)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Relationship, Sample};
    use super::*;
    use glam::vec3;

    const EMBER: &str = include_str!("../../recipes/independent/a.json");
    const TIDE: &str = include_str!("../../recipes/independent/b.json");
    const FLAT: Mount = Mount {
        at: Vec3::ZERO,
        axes: Mat3::IDENTITY,
    };
    const REST: Sample = Sample {
        faders: [0.5; 6],
        pads: [0.; 15],
    };

    fn render(route: &mut Relationship, input: Sample, mount: Mount) -> Mesh {
        let mut mesh = Mesh::default();
        route.append("orbiting", input, mount, &mut mesh);
        mesh
    }

    #[test]
    fn authored_geometry_moves_with_the_mount_and_responds_to_a_pad_and_strip() {
        let mount = Mount {
            at: vec3(1., 2., -3.),
            axes: Mat3::from_rotation_z(0.42),
        };
        for (text, name, height, rise) in [(EMBER, "ember", 48., 30.), (TIDE, "tide", 49., 31.)] {
            let mut route = Relationship::compile(text).unwrap();
            assert!(route.spatial("published", REST, mount).is_none());
            let pose = route.spatial("orbiting", REST, mount).unwrap();
            let (id, at) = pose.anchor();
            assert_eq!(id, name);
            assert!(at.distance(mount.point([-55., 11. + height, 0.])) < 1e-6);
            let original = render(&mut route, REST, mount);
            assert!(!original.geometry.indices.is_empty());
            assert!(
                std::mem::size_of_val(original.geometry.vertices.as_slice())
                    + std::mem::size_of_val(original.geometry.indices.as_slice())
                    <= 8192
            );
            assert!(original
                .geometry.vertices
                .iter()
                .all(|v| v.position[3] == 0.
                    && (Vec3::from_slice(&v.normal).length() - 1.).abs() < 1e-5));

            let mut changed = REST;
            assert_eq!(pose.pad(), 1);
            changed.pads[pose.pad()] = 1.;
            let raised = route.spatial("orbiting", changed, mount).unwrap();
            assert!(
                raised
                    .anchor()
                    .1
                    .distance(at + mount.axes.y_axis * rise * MM)
                    < 1e-6
            );
            let lit = render(&mut route, changed, mount);
            assert!(lit.geometry.vertices[0].color[3] > original.geometry.vertices[0].color[3]);

            changed.faders[1] = 1.;
            let turned = render(&mut route, changed, mount);
            assert_ne!(lit.geometry.vertices, turned.geometry.vertices);
            assert_eq!(
                route
                    .spatial("orbiting", changed, mount)
                    .unwrap()
                    .anchor()
                    .1,
                raised.anchor().1
            );
            assert_eq!(render(&mut route, REST, mount).geometry.vertices, original.geometry.vertices);
            assert_eq!(pose.anchor().1, at);
        }
    }

    #[test]
    fn inventory_describes_offered_inputs_and_rendered_geometry() {
        let inventory: serde_json::Value =
            serde_json::from_str(include_str!("../../recipes/independent/inventory.json")).unwrap();
        let frame = REST.playback();
        assert_eq!(
            inventory["sources_and_caps"],
            serde_json::json!(frame.layout().ids().collect::<Vec<_>>())
        );
        assert_eq!(inventory["spatial_destinations"], serde_json::json!(DRIVES));
        for (i, text) in [EMBER, TIDE].into_iter().enumerate() {
            let entry = &inventory["recipes"][i];
            let mut route = Relationship::compile(text).unwrap();
            let pose = route.spatial("orbiting", REST, FLAT).unwrap();
            assert_eq!(entry["anchor"], pose.anchor().0);
            assert_eq!(entry["toggle"], format!("key-{}", pose.pad() + 1));
            assert_eq!(entry["faces"], pose.points().count() / 3);
            let mesh = render(&mut route, REST, FLAT);
            assert_eq!(
                entry["geometry_bytes"],
                std::mem::size_of_val(mesh.geometry.vertices.as_slice())
                    + std::mem::size_of_val(mesh.geometry.indices.as_slice())
            );
            assert!(pose.points().all(|p| mesh
                .geometry.vertices
                .iter()
                .any(|v| p == Vec3::from_slice(&v.position))));
        }
    }

    #[test]
    fn pick_hits_the_nearest_star_face_and_misses_between_arms() {
        let mut route = Relationship::compile(TIDE).unwrap();
        let pose = route.spatial("orbiting", REST, FLAT).unwrap();
        let (_, at) = pose.anchor();
        let top = pose.pick(at + Vec3::Y, -Vec3::Y).unwrap();
        assert!(top.distance(at + Vec3::Y * 24. * MM) < 1e-6);
        assert!(pose.pick(at - Vec3::Y, Vec3::Y).is_some());
        assert!(pose.pick(at + Vec3::Y, Vec3::Y).is_none());
        assert!(pose.pick(at + Vec3::Y, Vec3::ZERO).is_none());
        for (z, hit) in [(-44., true), (44., false)] {
            assert_eq!(
                pose.pick(at + vec3(0., 1., z * MM), -Vec3::Y).is_some(),
                hit
            );
        }
    }

    #[test]
    fn reject_invalid_author_data_and_crossed_drive_vocabularies() {
        for (path, value) in [
            ("/anchor", serde_json::json!("strip-2")),
            ("/toggle", serde_json::json!("strip-1")),
            ("/faces/0/1", serde_json::json!(80)),
            ("/faces/0/1", serde_json::json!(0)),
            ("/faces/0/3", serde_json::json!(8)),
            ("/points_mm/0", serde_json::json!([60, 60, 0])),
            ("/materials/0/roughness", serde_json::json!(-1)),
            ("/lift_mm/1", serde_json::json!(101)),
            ("/turn_deg/0", serde_json::json!(361)),
            ("/faces", serde_json::json!(vec![[0, 2, 3, 0]; 27])),
        ] {
            let mut document: serde_json::Value = serde_json::from_str(EMBER).unwrap();
            *document["spatial"].pointer_mut(path).unwrap() = value;
            assert!(
                Relationship::compile(&document.to_string()).is_err(),
                "{path}"
            );
        }
        assert!(Relationship::compile(&EMBER.replace("shape.turn", "wing.turn")).is_err());
        assert!(Relationship::compile(
            &include_str!("../../recipes/a.json").replace("wing.turn", "shape.turn")
        )
        .is_err());
    }
}
