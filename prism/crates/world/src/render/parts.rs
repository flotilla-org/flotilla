//! Rigid kits persist across frames and lenses. Translation-only placements
//! for the instrument share the same stream, including identity in slot 0.
use super::*;
use std::ops::Range;
use wgpu::util::DeviceExt;

pub(crate) type Pose = [f32; 13];
pub(super) const STRIDE: u64 = size_of::<Pose>() as u64;

pub(crate) fn translated(origin: [f32; 3]) -> Pose {
    let mut pose = [0.; 13];
    pose[..3].copy_from_slice(&origin);
    pose
}

// Course bending only changes XZ. Bound Y in kit space once so dry
// geometry can bypass the underwater draw before vertex processing.
struct KitBounds {
    centre: Vec3,
    extent: Vec3,
    radius: f32,
    follows_route: bool,
}
impl KitBounds {
    fn new(source: &Mesh) -> Option<Self> {
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = -lo;
        let mut radius: f32 = 0.;
        for vertex in &source.vertices {
            let [x, y, z, tag] = vertex.position;
            // The road has a special shoreline rule.
            if tag < 0. {
                return None;
            }
            // Loaded tyres only lift and expand axially (posePart).
            let flex = if tag == 22. {
                x.abs() * 2.5 * 0.014
            } else {
                0.
            };
            let p = Vec3::new(x, y, z);
            lo = lo.min(p - Vec3::X * flex);
            hi = hi.max(p + Vec3::X * flex);
            radius = radius.max(y.hypot(z));
        }
        Some(Self {
            centre: (lo + hi) * 0.5,
            extent: (hi - lo) * 0.5,
            radius,
            follows_route: source.vertices.iter().all(|v| v.position[3] < 9.5),
        })
    }
    fn placed(
        &self,
        pose: &Pose,
        bend: &crate::Bend,
        route: Option<&[[f32; 4]; 64]>,
    ) -> Option<Bounds> {
        let axes = glam::Mat3::from_cols_slice(&pose[4..]);
        let centre = axes * self.centre + Vec3::from_slice(pose);
        // posePart lifts the loaded tyre by at most 13 mm. Axial expansion
        // is already included in the local extent.
        let radius = axes.abs() * self.extent + Vec3::splat(0.016);
        let mut bounds = Bounds {
            lo: centre - radius,
            hi: centre + radius,
        };
        if pose[3] > 1. || bend.is_straight() {
            return Some(bounds);
        }
        let samples = route.filter(|_| self.follows_route)?;
        // place() interpolates adjacent route centres then adds a unit
        // lateral vector scaled by X. Enclose the whole swept interval.
        let start = (bounds.lo.z + 16.).floor().clamp(0., 63.) as usize;
        let end = (bounds.hi.z + 16.).ceil().clamp(0., 63.) as usize;
        // Tangents stay in the forward hemisphere. The angle of their
        // normalised blend stays between the two endpoint angles.
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = -lo;
        let mut forward = 1f32;
        for &[x, z, tx, tz] in &samples[start..=end] {
            let sample = Vec3::new(x, z, -tx);
            lo = lo.min(sample);
            hi = hi.max(sample);
            forward = forward.min(tz);
        }
        let span = |a: f32, b: f32| {
            let x = bounds.lo.x;
            let y = bounds.hi.x;
            let offset = glam::Vec4::new(a * x, a * y, b * x, b * y);
            (offset.min_element() - 0.001, offset.max_element() + 0.001)
        };
        let dx = span(forward, 1.);
        let dz = span(lo.z, hi.z);
        bounds.lo.x = lo.x + dx.0;
        bounds.hi.x = hi.x + dx.1;
        bounds.lo.z = lo.y + dz.0;
        bounds.hi.z = hi.y + dz.1;
        Some(bounds)
    }

    fn dry(&self, pose: &Pose) -> bool {
        let up = Vec3::new(pose[5], pose[8], pose[11]);
        let bottom = self.centre.dot(up) - self.extent.dot(up.abs());
        // The enclosing cylinder stays tight on spinning wheels.
        let axle =
            self.centre.x * up.x - self.extent.x * up.x.abs() - self.radius * up.y.hypot(up.z);
        pose[1] + bottom.max(axle) > 0.001
    }
}

struct Part {
    bounds: Option<KitBounds>,
    source: &'static Mesh,
    vertices: Buffer,
    indices: Buffer,
    instances: Range<u32>,
}
impl Part {
    fn upload(d: &Device, source: &'static Mesh) -> Self {
        let upload = |label, usage, contents| {
            d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                usage,
                contents,
            })
        };
        let indices = [&source.indices[..], &source.glazing[..]].concat();
        Self {
            bounds: KitBounds::new(source),
            source,
            vertices: upload(
                "Rigid vertices",
                BufferUsages::VERTEX,
                bytemuck::cast_slice(&source.vertices),
            ),
            indices: upload(
                "Rigid indices",
                BufferUsages::INDEX,
                bytemuck::cast_slice(&indices),
            ),
            instances: 0..0,
        }
    }
}

#[derive(Default)]
pub(super) struct Parts {
    cache: Vec<Part>,
    poses: Vec<Pose>,
    bounds: Vec<Option<Bounds>>,
    active: usize,
    flank_batches: usize,
    owners: Vec<Option<usize>>,
}
impl Parts {
    pub(super) fn empty(&self) -> bool {
        self.active == 0
    }

    pub(super) fn prepare(
        &mut self,
        d: &Device,
        q: &Queue,
        mesh: &Mesh,
        buffer: &mut Buffer,
        bend: crate::Bend,
    ) {
        self.active = 0;
        self.flank_batches = 0;
        if mesh.placements.is_empty()
            && mesh.assemblies.is_empty()
            && mesh.rigid.is_empty()
            && mesh.trackside.is_empty()
        {
            return;
        }
        self.poses.clear();
        self.poses.push([0.; 13]);
        for translation in &mesh.placements {
            self.poses.push(translated(*translation));
        }
        for (index, assembly) in mesh.assemblies.iter().enumerate() {
            let mut pose = translated(assembly.translation.to_array());
            // The identity placement and legacy station group share slot zero.
            pose[4] = (index + 1) as f32;
            self.poses.push(pose);
        }
        self.owners.clear();
        self.owners.resize(
            self.poses.len() + mesh.rigid.len() + mesh.trackside.len(),
            None,
        );
        let base = self.poses.len();
        for (i, pair) in mesh.pairs.iter().enumerate() {
            self.owners[base + pair.rigid[0]..base + pair.rigid[1]].fill(Some(i));
        }
        self.bounds.clear();
        self.bounds.resize(self.poses.len(), None);
        let route = bend.route.map(|r| r.samples());
        for batches in [&mesh.rigid, &mesh.trackside] {
            self.flank_batches = self.active;
            for group in batches.chunk_by(|a, b| std::ptr::eq(a.source, b.source)) {
                let source = group[0].source;
                let start = self.poses.len() as u32;
                for part in group {
                    let mut pose = [0.; 13];
                    pose[..3].copy_from_slice(&part.origin.to_array());
                    pose[3] = if part.world_space { 2. } else { 1. };
                    pose[4..].copy_from_slice(&part.axes.to_cols_array());
                    self.poses.push(pose);
                }
                if self.cache.len() == self.active {
                    self.cache.push(Part::upload(d, source));
                } else if !std::ptr::eq(self.cache[self.active].source, source) {
                    self.cache[self.active] = Part::upload(d, source);
                }
                let kit = self.cache[self.active].bounds.as_ref();
                self.bounds.extend(
                    self.poses[start as usize..]
                        .iter()
                        .map(|p| kit.and_then(|b| b.placed(p, &bend, route.as_ref()))),
                );
                self.cache[self.active].instances = start..self.poses.len() as u32;
                self.active += 1;
            }
        }
        let data = bytemuck::cast_slice(&self.poses);
        if data.len() as u64 > buffer.size() {
            *buffer = super::buffer(
                d,
                data.len().next_power_of_two() as u64,
                BufferUsages::VERTEX,
            );
        }
        q.write_buffer(buffer, 0, data);
    }

    pub(super) fn draw_flanks(&self, r: &mut RenderPass<'_>, glass: bool, pair: usize) {
        self.draw_batches(
            r,
            glass,
            false,
            self.flank_batches,
            None,
            false,
            Some(pair),
            None,
        );
    }

    pub(super) fn draw_pass(
        &self,
        r: &mut RenderPass<'_>,
        glass: bool,
        bed: bool,
        view: Option<glam::Mat4>,
        mirror: bool,
        faces: &facing::Bindings<'_>,
        pass: &Pass,
    ) {
        self.draw_batches(
            r,
            glass,
            bed,
            self.active,
            view,
            mirror,
            None,
            Some((faces, pass)),
        );
    }

    fn draw_batches(
        &self,
        r: &mut RenderPass<'_>,
        glass: bool,
        bed: bool,
        count: usize,
        view: Option<glam::Mat4>,
        mirror: bool,
        capture: Option<usize>,
        bindings: Option<(&facing::Bindings<'_>, &Pass)>,
    ) {
        let mut selected = 0;
        for part in &self.cache[..count] {
            let mid = part.source.indices.len() as u32;
            let indices = if glass {
                mid..mid + part.source.glazing.len() as u32
            } else {
                0..mid
            };
            if indices.is_empty() {
                continue;
            }
            r.set_vertex_buffer(0, part.vertices.slice(..));
            r.set_index_buffer(part.indices.slice(..), IndexFormat::Uint32);
            let visible = |i: u32| {
                let index = i as usize;
                if bed
                    && part
                        .bounds
                        .as_ref()
                        .is_some_and(|b| b.dry(&self.poses[index]))
                {
                    return false;
                }
                self.bounds[index].is_none_or(|b| b.visible(Vec3::ZERO, view, mirror, bed))
            };
            let mut run = part.instances.start;
            for i in part.instances.clone() {
                let owner = self.owners[i as usize];
                let skip = capture.is_some_and(|pair| owner != Some(pair)) || !visible(i);
                let next = owner.unwrap_or(0);
                if skip || (bindings.is_some() && selected != next) {
                    if run < i {
                        r.draw_indexed(indices.clone(), 0, run..i);
                    }
                    run = i + u32::from(skip);
                    if !skip {
                        if let Some((faces, pass)) = bindings {
                            faces.bind(r, pass, next);
                            selected = next;
                        }
                    }
                }
            }
            if run < part.instances.end {
                r.draw_indexed(indices, 0, run..part.instances.end);
            }
        }
        if selected != 0 {
            if let Some((faces, pass)) = bindings {
                faces.bind(r, pass, 0);
            }
        }
    }
}

#[cfg(feature = "performance")]
#[test]
fn refraction_bounds_contain_loaded_wheels_and_shells() {
    use crate::{Ground, Input, World, RACE};
    let mut world = World::default();
    for tick in 0..8 {
        world.extract(
            &RACE,
            &Input {
                ground: Ground::road(&[0.4; 256]),
                state: [tick as f32 * 0.019, 0., 0., 0., 0., 0., 6., 0.],
                fingers: [None; 2],
            },
        );
        let mesh = &mut world.output.mesh;
        let first = mesh.vertices.len();
        let groups: Vec<_> = mesh
            .rigid
            .iter()
            .map(|part| {
                let mut pose = translated(part.origin.to_array());
                pose[4..].copy_from_slice(&part.axes.to_cols_array());
                (
                    KitBounds::new(part.source).unwrap(),
                    pose,
                    part.source.vertices.len(),
                )
            })
            .collect();
        assert_eq!(groups.len(), 10);
        mesh.bake_rigid();
        let mut baked = &mesh.vertices[first..];
        for (bounds, mut pose, count) in groups {
            let bottom = baked[..count]
                .iter()
                .map(|v| v.position[1])
                .fold(f32::INFINITY, f32::min);
            baked = &baked[count..];
            pose[1] -= bottom;
            assert!(!bounds.dry(&pose), "lost a waterline contact at {tick}");
            pose[1] += 0.10;
            assert!(bounds.dry(&pose), "failed to skip a dry assembly at {tick}");
        }
    }
}

#[cfg(feature = "performance")]
#[test]
fn circuit_boxes_contain_the_curved_trackside_and_skip_offscreen_kits() {
    use crate::{Bend, Ground, Input, World, RACE};
    let mut world = World::default();
    let mut removed = [0usize; 2];
    let mut total = 0;
    for t in [0., 0.57, 2.318, 2.319, 4.2] {
        let bend = Bend::circuit(t, 1.);
        let samples = bend.route.unwrap().samples();
        let state = [t, 0., 0., 0., 0., 0., 6., 0.];
        world.extract(
            &RACE,
            &Input {
                ground: Ground::road(&[0.4; 256]),
                state,
                fingers: [None; 2],
            },
        );
        for kit in &world.output.mesh.trackside {
            let mut pose = translated(kit.origin.to_array());
            pose[3] = 1.;
            pose[4..].copy_from_slice(&kit.axes.to_cols_array());
            let b = KitBounds::new(kit.source)
                .unwrap()
                .placed(&pose, &bend, Some(&samples))
                .unwrap();
            for v in &kit.source.vertices {
                let p = kit.axes * Vec3::from_slice(&v.position) + kit.origin;
                let (center, right) = bend.station(p.z);
                let q = center + right * p.x + Vec3::Y * p.y;
                assert!(b.lo.cmple(q).all() && b.hi.cmpge(q).all());
            }
            total += kit.source.indices.len();
            for (i, culled) in removed.iter_mut().enumerate() {
                let lens = bend
                    .camera(crate::viewpoint(i as u8, state))
                    .matrix(16. / 9.);
                if !b.visible(Vec3::ZERO, Some(lens), false, false) {
                    *culled += kit.source.indices.len();
                }
            }
        }
    }
    assert!(
        removed.iter().all(|&n| n > 0 && n < total),
        "{removed:?} vs {total}"
    );
    eprintln!("removed {removed:?} vs {total}");
}
