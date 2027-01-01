//! Extract an immutable observation into the destination mesh.
use super::{parts, Control, Frame, Part, Tint, LIMIT};
use glam::{vec3, Vec3};
use prism_world::{
    contact::{Finish, Footprint, MaterialPrefix, MaterialTable, Palette, Surface},
    Articulation, JointPose, Mesh,
};
use std::sync::Arc;

// Sixteen meter segments, the strip label and the moving cap.
const SWATCHES: usize = 18;

impl Control {
    fn hue(&self) -> Vec3 {
        match self.tint {
            Tint::Cyan => parts::CYAN,
            Tint::Amber => parts::AMBER,
        }
    }

    fn colors<'a>(&self, level: f32, dst: &'a mut [[f32; 4]; SWATCHES]) -> &'a [[f32; 4]] {
        let led = |hue: Vec3, power: f32| (hue * 0.16).extend(11. * power).to_array();
        match self.part {
            Part::Strip => {
                for (k, c) in dst[..16].iter_mut().enumerate() {
                    let hue = if k >= 13 { parts::AMBER } else { parts::CYAN };
                    *c = led(hue, (level * 16. - k as f32).clamp(0., 1.));
                }
                dst[16] = led(self.hue(), 0.6);
                dst[17] = led(self.hue(), 1.5);
                dst
            }
            Part::Key => {
                let hue = self.hue();
                dst[0] = led(hue, 0.1 + level * 0.6);
                dst[1] = led(hue, 0.2 + level * 1.6);
                dst[2] = (vec3(0.026, 0.039, 0.056) + hue * (0.04 + 0.28 * level))
                    .extend(0.)
                    .to_array();
                dst[3] = led(hue, 0.3 + level * 2.);
                &dst[..4]
            }
        }
    }
}

/// Local to one mesh build. Discard before rewinding or replacing its geometry.
#[derive(Clone)]
pub struct Retained {
    prefix: MaterialPrefix,
    last: Frame,
    ranges: [Option<Palette>; LIMIT],
}

impl super::Document {
    fn same_geometry(&self, other: &Self) -> bool {
        self.divider == other.divider
            && self.controls.len() == other.controls.len()
            && self
                .controls
                .iter()
                .zip(&other.controls)
                .all(|(a, b)| a.id == b.id && a.part == b.part && a.x == b.x && a.z == b.z)
    }
}

impl Retained {
    /// Reject stale geometry before any material write. A new document may
    /// change tints while preserving all control addresses and footprints.
    pub fn refresh(&mut self, mesh: &mut Mesh, next: &Frame) -> bool {
        mesh.contains_material_prefix(&self.prefix)
            && self.update(next, false, |range, colors| {
                mesh.set_panel_palette(range, colors)
            })
    }

    fn update(
        &mut self,
        next: &Frame,
        moving: bool,
        mut write: impl FnMut(Palette, &[[f32; 4]]),
    ) -> bool {
        let old = &self.last.layout.0;
        let new = &next.layout.0;
        let same_layout = Arc::ptr_eq(&self.last.layout, &next.layout);
        if (!same_layout && !old.same_geometry(new))
            || !moving
                && self
                    .last
                    .readings()
                    .iter()
                    .zip(next.readings())
                    .any(|(a, b)| a.position != b.position)
        {
            return false;
        }
        for (i, (prev, current)) in self.last.readings().iter().zip(next.readings()).enumerate() {
            if prev.light != current.light || old.controls[i].tint != new.controls[i].tint {
                let mut tmp = [[0.; 4]; SWATCHES];
                let colors =
                    next.layout.0.controls[i].colors(current.light.unwrap_or_default(), &mut tmp);
                write(self.ranges[i].unwrap(), colors);
            }
        }
        if !same_layout {
            self.last.layout = Arc::clone(&next.layout);
        }
        self.last.values = next.values;
        true
    }
}

/// Geometry is immutable and may be shared by several occurrences.
/// Cloning this value forks feedback without copying vertex or index data.
#[derive(Clone)]
pub struct MountedPanel {
    source: Arc<Mesh>,
    materials: MaterialTable,
    retained: Retained,
    motion: Option<Motion>,
}

#[derive(Clone)]
struct Motion {
    scale: f32,
    surface: Surface,
    rest: Vec<Vec3>,
    poses: Vec<JointPose>,
}

impl MountedPanel {
    pub fn new(frame: Frame, center: Vec3, width: f32) -> Self {
        let mut geometry = Mesh::default();
        let retained = frame.retain(&mut geometry, center, width);
        let materials = geometry.material_table();
        Self {
            source: Arc::new(geometry),
            materials,
            retained,
            motion: None,
        }
    }

    /// Keep the plate and control bodies resident. Joint zero pins the
    /// lower edge of the pad skirts. The others follow document order.
    pub fn articulated(frame: Frame, center: Vec3, width: f32) -> Self {
        Self::build_articulated(frame, center, width, false)
    }

    /// As in articulated, but joint zero carries the entire housing so the
    /// receiver can pre-multiply every joint by a moving mount transform.
    /// A fixed installation can avoid posing the housing with articulated.
    pub fn mobile(frame: Frame, center: Vec3, width: f32) -> Self {
        Self::build_articulated(frame, center, width, true)
    }

    fn build_articulated(frame: Frame, center: Vec3, width: f32, mobile: bool) -> Self {
        let mut mesh = Mesh::default();
        let mut moving = Articulation {
            joint_count: 1,
            ..Default::default()
        };
        let mut ranges = [None; LIMIT];
        let surface = frame.extract(
            &mut mesh,
            center,
            width,
            Some(&mut ranges),
            Some(&mut moving),
        );
        if mobile {
            let base = moving.vertices.len() as u32;
            moving.vertices.append(&mut mesh.geometry.vertices);
            moving.joints.resize(moving.vertices.len(), 0);
            moving
                .indices
                .extend(mesh.geometry.indices.drain(..).map(|i| base + i));
        }
        let pose = JointPose {
            transform: glam::Mat4::IDENTITY.to_cols_array_2d(),
            lamp: -1.,
            pulse: 0.,
            scale: width / 360.,
            observed: -1.,
        };
        let motion = Motion {
            scale: width / 360.,
            surface,
            rest: frame
                .layout
                .0
                .controls
                .iter()
                .zip(frame.readings())
                .map(|(c, r)| Vec3::from(c.cap_mm(r.position.unwrap_or_default())))
                .collect(),
            poses: vec![pose; moving.joint_count],
        };
        mesh.articulation = Some(Arc::new(moving));
        let retained = Retained {
            prefix: mesh.retain_material_prefix(),
            last: frame,
            ranges,
        };
        let materials = mesh.material_table();
        Self {
            source: Arc::new(mesh),
            materials,
            retained,
            motion: Some(motion),
        }
    }

    pub fn poses(&self) -> &[JointPose] {
        self.motion
            .as_ref()
            .map_or(&[], |motion| motion.poses.as_slice())
    }

    pub fn source(&self) -> &Arc<Mesh> {
        &self.source
    }

    pub fn materials(&self) -> &MaterialTable {
        &self.materials
    }

    /// A layout change requires a rebuild. Only articulated panels accept pose changes.
    pub fn refresh(&mut self, next: &Frame) -> bool {
        if !self
            .retained
            .update(next, self.motion.is_some(), |range, colors| {
                self.materials.set_panel_palette(range, colors)
            })
        {
            return false;
        }
        if let Some(motion) = &mut self.motion {
            for (i, (control, reading)) in next
                .layout
                .0
                .controls
                .iter()
                .zip(next.readings())
                .enumerate()
            {
                let cap = control.cap_mm(reading.position.unwrap_or_default());
                let delta = (Vec3::from(cap) - motion.rest[i]) * motion.scale;
                let transform = glam::Mat4::from_translation(delta).to_cols_array_2d();
                if motion.poses[i + 1].transform != transform {
                    motion.poses[i + 1].transform = transform;
                    self.materials.set_footprint(
                        motion.surface,
                        i,
                        parts::footprint(control.part, cap),
                    );
                }
            }
        }
        true
    }
}

impl Frame {
    pub fn append(&self, mesh: &mut Mesh, center: Vec3, width: f32) {
        self.extract(mesh, center, width, None, None);
    }

    pub fn retain(self, mesh: &mut Mesh, center: Vec3, width: f32) -> Retained {
        let mut ranges = [None; LIMIT];
        self.extract(mesh, center, width, Some(&mut ranges), None);
        Retained {
            prefix: mesh.retain_material_prefix(),
            last: self,
            ranges,
        }
    }

    fn extract(
        &self,
        mesh: &mut Mesh,
        center: Vec3,
        width: f32,
        mut ranges: Option<&mut [Option<Palette>; LIMIT]>,
        mut moving: Option<&mut Articulation>,
    ) -> Surface {
        assert!(center.is_finite() && width.is_finite() && width > 0.);
        let mut panel = parts::Panel {
            mesh,
            center,
            scale: width / 360.,
        };
        let mut contacts = [Footprint::rect([0.; 2], [1.; 2], 1.); LIMIT];
        for (i, (c, reading)) in self
            .layout
            .0
            .controls
            .iter()
            .zip(self.readings())
            .enumerate()
        {
            let cap = c.cap_mm(reading.position.unwrap_or_default());
            let mut tmp = [[0.; 4]; SWATCHES];
            let colors = c.colors(reading.light.unwrap_or_default(), &mut tmp);
            let mut finishes = [Finish::Paint(Vec3::ZERO); SWATCHES];
            if let Some(ranges) = ranges.as_mut() {
                let palette = panel.mesh.panel_palette(colors);
                ranges[i] = Some(palette);
                for (slot, f) in finishes[..colors.len()].iter_mut().enumerate() {
                    *f = palette.finish(slot);
                }
            } else {
                for (f, &[r, g, b, power]) in finishes.iter_mut().zip(colors) {
                    *f = Finish::Lamp {
                        color: vec3(r, g, b),
                        power,
                    };
                }
            }
            contacts[i] = match c.part {
                Part::Strip => panel.fader(cap, &finishes, moving.as_deref_mut()),
                Part::Key => panel.pad(cap, &finishes, moving.as_deref_mut()),
            };
        }
        parts::plate(
            &mut panel,
            &contacts[..self.layout.0.controls.len()],
            self.layout.0.divider,
        )
    }
}

#[cfg(all(test, feature = "study"))]
mod tests {
    use super::*;
    use crate::{study, Reading};

    fn frame(light: f32) -> Frame {
        study::instrument().observe(|_| Reading {
            position: Some(0.),
            light: Some(light),
        })
    }

    #[test]
    fn mobile_housing_keeps_every_triangle_and_moves_with_joint_zero() {
        let fixed = MountedPanel::articulated(frame(0.5), Vec3::ZERO, 1.);
        let moving = MountedPanel::mobile(frame(0.5), Vec3::ZERO, 1.);
        assert_eq!(fixed.poses(), moving.poses());
        let base = fixed.source();
        let caps = base.articulation.as_ref().unwrap();
        let all = moving.source().articulation.as_ref().unwrap();
        assert!(
            moving.source().geometry.vertices.is_empty()
                && moving.source().geometry.indices.is_empty()
        );
        assert!(!base.geometry.indices.is_empty());
        assert_eq!(
            all.indices.len(),
            caps.indices.len() + base.geometry.indices.len()
        );
        assert_eq!(&all.indices[..caps.indices.len()], caps.indices.as_slice());
        assert_eq!(
            &all.vertices[..caps.vertices.len()],
            caps.vertices.as_slice()
        );
        assert_eq!(&all.joints[..caps.joints.len()], caps.joints.as_slice());
        for (&new, &old) in all.indices[caps.indices.len()..]
            .iter()
            .zip(&base.geometry.indices)
        {
            assert_eq!(
                all.vertices[new as usize],
                base.geometry.vertices[old as usize]
            );
            assert_eq!(all.joints[new as usize], 0);
        }
    }

    #[test]
    fn moving_geometry_matches_rebuilt_caps_and_preserves_held_feedback() {
        let at = vec3(-6.36, 1.05, 0.2);
        let sample = |x| study::instrument().observe(|_| Reading::linked(x));
        let mut panel = MountedPanel::articulated(sample(Some(0.25)), at, 3.);
        let held = panel.clone();
        for value in [Some(0.9), Some(1.), None, Some(0.25)] {
            assert!(panel.refresh(&sample(value)));
            let reference = MountedPanel::articulated(sample(value), at, 3.);
            assert!(Arc::ptr_eq(held.source(), panel.source()));
            let motion = panel.source().articulation.as_ref().unwrap();
            let rebuilt = reference.source().articulation.as_ref().unwrap();
            assert_eq!(motion.indices, rebuilt.indices);
            assert_eq!(motion.joints, rebuilt.joints);
            for ((v, &owner), want) in motion
                .vertices
                .iter()
                .zip(&motion.joints)
                .zip(&rebuilt.vertices)
            {
                let t = glam::Mat4::from_cols_array_2d(&panel.poses()[owner as usize].transform);
                let actual = t.transform_point3(Vec3::from_slice(&v.position));
                assert!(actual.abs_diff_eq(Vec3::from_slice(&want.position), 0.000001));
                assert_eq!(v.color, want.color);
                assert!(Vec3::from_slice(&v.normal)
                    .abs_diff_eq(Vec3::from_slice(&want.normal), 0.00001));
            }
            if value == Some(0.25) {
                assert_eq!(held.materials(), panel.materials());
                assert_eq!(held.poses(), panel.poses());
            } else {
                assert_ne!(held.materials(), panel.materials());
                assert_ne!(held.poses(), panel.poses());
            }
        }
    }

    #[test]
    fn held_panels_keep_their_lamps_and_share_geometry() {
        let mut panel = MountedPanel::new(frame(0.), Vec3::ZERO, 1.);
        let held = panel.clone();
        assert!(panel.refresh(&frame(1.)));
        assert!(Arc::ptr_eq(held.source(), panel.source()));
        assert_ne!(held.materials(), panel.materials());
        let changed = panel.clone();
        assert!(!panel.refresh(&study::instrument().observe(|_| Reading::linked(Some(0.4)))));
        assert_eq!(changed.materials(), panel.materials());
        assert!(panel.refresh(&frame(0.)));
        assert_eq!(held.materials(), panel.materials());
    }

    #[test]
    fn equal_meshes_have_independent_material_lifetimes() {
        let mut a = Mesh::default();
        let mut b = Mesh::default();
        let mut retained = frame(0.).retain(&mut a, Vec3::ZERO, 1.);
        frame(0.).retain(&mut b, Vec3::ZERO, 1.);
        assert_eq!(a, b);
        assert!(!retained.refresh(&mut b, &frame(0.)));
        assert!(!retained.refresh(&mut b, &frame(1.)));
        assert_eq!(a, b);
        let mut moved = a;
        frame(0.).retain(&mut moved, Vec3::X, 1.);
        assert!(retained.refresh(&mut moved, &frame(1.)));
        frame(0.).retain(&mut b, Vec3::X, 1.);
        assert_ne!(moved, b);
        assert!(retained.refresh(&mut moved, &frame(0.)));
        assert_eq!(moved, b);
    }

    #[test]
    fn same_size_rebuild_and_table_replacement_reject_stale_refresh() {
        let mut mesh = Mesh::default();
        let mut reference = Mesh::default();
        frame(0.).retain(&mut reference, Vec3::ZERO, 1.);
        let mark = mesh.geometry_mark();
        let mut old = frame(0.).retain(&mut mesh, Vec3::ZERO, 1.);
        mesh.rewind_geometry(mark);
        assert!(!old.refresh(&mut mesh, &frame(1.)));
        let mut current = frame(0.).retain(&mut mesh, Vec3::ZERO, 1.);
        assert!(!old.refresh(&mut mesh, &frame(1.)));
        assert_eq!(mesh, reference);
        assert!(current.refresh(&mut mesh, &frame(1.)));
        mesh.copy_contact_surfaces_from(&reference);
        assert!(!current.refresh(&mut mesh, &frame(0.5)));
        assert_eq!(mesh, reference);
        let mut appended = frame(0.).retain(&mut mesh, Vec3::X, 1.);
        mesh.clear_contact_surfaces();
        assert!(!appended.refresh(&mut mesh, &frame(1.)));
    }
}
