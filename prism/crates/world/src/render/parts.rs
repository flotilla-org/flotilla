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
    fn new(source: &crate::Geometry) -> Option<Self> {
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = -lo;
        let mut radius: f32 = 0.;
        for vertex in &source.vertices {
            let [x, y, z, tag] = vertex.position;
            // The road has a special shoreline rule.
            if tag < 0. {
                return None;
            }
            let flex = crate::deformation::Deformation::decode(tag)
                .0
                .axial_margin(x);
            let p = Vec3::new(x, y, z);
            lo = lo.min(p - Vec3::X * flex);
            hi = hi.max(p + Vec3::X * flex);
            radius = radius.max(y.hypot(z));
        }
        Some(Self {
            centre: (lo + hi) * 0.5,
            extent: (hi - lo) * 0.5,
            radius,
            follows_route: source
                .vertices
                .iter()
                .all(|v| crate::deformation::Deformation::decode(v.position[3]).1 < 9.5),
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

    fn dry(&self, pose: &Pose, limit: f32) -> bool {
        let up = Vec3::new(pose[5], pose[8], pose[11]);
        let bottom = self.centre.dot(up) - self.extent.dot(up.abs());
        // The enclosing cylinder stays tight on spinning wheels.
        let axle =
            self.centre.x * up.x - self.extent.x * up.x.abs() - self.radius * up.y.hypot(up.z);
        pose[1] + bottom.max(axle) > limit + 0.001
    }
}

// A weak handle prevents address reuse while an upload is cached, without
// keeping the CPU mesh alive. Static addresses are permanent.
enum Identity {
    Static(&'static Mesh),
    Shared(std::sync::Weak<Mesh>),
}

impl Identity {
    fn matches(&self, mesh: &Mesh) -> bool {
        match self {
            Self::Static(m) => std::ptr::eq(*m, mesh),
            Self::Shared(m) => std::ptr::eq(m.as_ptr(), mesh),
        }
    }

    fn live(&self) -> bool {
        match self {
            Self::Static(_) => true,
            Self::Shared(m) => m.strong_count() != 0,
        }
    }
}

struct Batch {
    part: usize,
    instances: Range<u32>,
}

struct Part {
    bounds: Option<KitBounds>,
    source: Identity,
    vertices: Buffer,
    indices: Buffer,
    opaque: u32,
    total: u32,
}
impl Part {
    fn upload(d: &Device, source: &crate::RigidSource) -> Self {
        let upload = |label, usage, contents| {
            d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                usage,
                contents,
            })
        };
        let indices = [&source.geometry.indices[..], &source.geometry.glazing[..]].concat();
        Self {
            bounds: KitBounds::new(&source.geometry),
            source: match source {
                crate::RigidSource::Static(m) => Identity::Static(m),
                crate::RigidSource::Shared(m) => Identity::Shared(std::sync::Arc::downgrade(m)),
            },
            vertices: upload(
                "Rigid vertices",
                BufferUsages::VERTEX,
                bytemuck::cast_slice(&source.geometry.vertices),
            ),
            indices: upload(
                "Rigid indices",
                BufferUsages::INDEX,
                bytemuck::cast_slice(&indices),
            ),
            opaque: source.geometry.indices.len() as u32,
            total: indices.len() as u32,
        }
    }
}

pub(super) enum SurfacePass {
    Shadow,
    Opaque,
    Glass,
}

fn rigid_pose(part: &crate::Rigid) -> Pose {
    let mut pose = [0.; 13];
    pose[..3].copy_from_slice(&part.origin.to_array());
    pose[3] = if part.world_space { 2. } else { 1. };
    pose[4..].copy_from_slice(&part.axes.to_cols_array());
    pose
}

#[derive(Default)]
pub(super) struct Parts {
    cache: Vec<Part>,
    poses: Vec<Pose>,
    bounds: Vec<Option<Bounds>>,
    batches: Vec<Batch>,
    detail: Vec<Batch>,
    flank_batches: usize,
    has_glass: bool,
    owners: Vec<Option<usize>>,
}
impl Renderer {
    /// Vertex and index buffer lengths retained by the rigid kit cache.
    /// Includes expired sources until the next preparation. Excludes driver
    /// padding and buffers retained only by in-flight draws.
    pub fn rigid_geometry_bytes(&self) -> u64 {
        self.parts
            .cache
            .iter()
            .map(|part| part.vertices.size() + part.indices.size())
            .sum()
    }
}

impl Parts {
    pub(super) fn empty(&self) -> bool {
        self.batches.is_empty()
    }

    // Glass draws use the current lens detail, not the retained shadow casters.
    pub(super) fn has_glass(&self) -> bool {
        self.has_glass
    }

    pub(super) fn prepare(
        &mut self,
        d: &Device,
        q: &Queue,
        mesh: &Mesh,
        buffer: &mut Buffer,
        bend: crate::Bend,
    ) {
        self.detail.clear();
        self.has_glass = false;
        self.batches.clear();
        self.cache.retain(|kit| kit.source.live());
        self.flank_batches = 0;
        self.poses.clear();
        if mesh.batch.placements.is_empty()
            && mesh.assemblies.is_empty()
            && mesh.rigid.is_empty()
            && mesh.trackside.is_empty()
        {
            return;
        }
        self.poses.push([0.; 13]);
        for translation in &mesh.batch.placements {
            self.poses.push(translated(*translation));
        }
        #[cfg(feature = "equipment")]
        let mut surface_row = mesh.surface_contacts.len();
        for (index, assembly) in mesh.assemblies.iter().enumerate() {
            let mut pose = translated(assembly.translation.to_array());
            // The identity placement and legacy station group share slot zero.
            pose[4] = (index + 1) as f32;
            #[cfg(feature = "equipment")]
            if !assembly.source.surface_contacts.is_empty() {
                pose[5] = (surface_row * crate::contact::WORDS) as f32;
                surface_row += assembly.source.surface_contacts.len();
            }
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
            self.flank_batches = self.batches.len();
            for group in batches.chunk_by(|a, b| std::ptr::eq(&*a.source, &*b.source)) {
                let source = &group[0].source;
                let start = self.poses.len() as u32;
                self.poses.extend(group.iter().map(rigid_pose));
                let part = self.upload(d, source);
                self.has_glass |= self.cache[part].total > self.cache[part].opaque;
                let kit = self.cache[part].bounds.as_ref();
                self.bounds.extend(
                    self.poses[start as usize..]
                        .iter()
                        .map(|p| kit.and_then(|b| b.placed(p, &bend, route.as_ref()))),
                );
                self.batches.push(Batch {
                    part,
                    instances: start..self.poses.len() as u32,
                });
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

    fn upload(&mut self, d: &Device, source: &crate::RigidSource) -> usize {
        self.cache
            .iter()
            .position(|kit| kit.source.matches(source))
            .unwrap_or_else(|| {
                self.cache.push(Part::upload(d, source));
                self.cache.len() - 1
            })
    }

    // The prepared batches retain the casters, bounds and poses. A lens
    // may regroup contiguous instances but must never change their slots.
    pub(super) fn select_detail(&mut self, d: &Device, mesh: &Mesh) {
        let base = 1 + mesh.batch.placements.len() + mesh.assemblies.len();
        let models = mesh.rigid.iter().chain(&mesh.trackside);
        if self.batches.is_empty() && mesh.rigid.is_empty() && mesh.trackside.is_empty() {
            return;
        }
        assert!(
            self.poses
                .get(base..)
                .is_some_and(|slots| slots.iter().copied().eq(models.map(rigid_pose))),
            "changed rigid poses require a new preparation"
        );
        self.detail.clear();
        self.has_glass = false;
        let mut start = base as u32;
        for parts in [&mesh.rigid, &mesh.trackside] {
            for group in parts.chunk_by(|a, b| std::ptr::eq(&*a.source, &*b.source)) {
                let part = self.upload(d, &group[0].source);
                self.has_glass |= self.cache[part].total > self.cache[part].opaque;
                let end = start + group.len() as u32;
                self.detail.push(Batch {
                    part,
                    instances: start..end,
                });
                start = end;
            }
        }
    }

    pub(super) fn draw_flanks(&self, r: &mut RenderPass<'_>, glass: bool, pair: usize) {
        self.draw_batches(
            r,
            if glass {
                SurfacePass::Glass
            } else {
                SurfacePass::Opaque
            },
            None,
            WaterPass::Direct,
            Some(pair),
            None,
        );
    }

    pub(super) fn draw_pass(
        &self,
        r: &mut RenderPass<'_>,
        surface: SurfacePass,
        view: Option<glam::Mat4>,
        water: WaterPass,
        faces: &facing::Bindings<'_>,
        pass: &Pass,
    ) {
        self.draw_batches(r, surface, view, water, None, Some((faces, pass)));
    }

    fn draw_batches(
        &self,
        r: &mut RenderPass<'_>,
        surface: SurfacePass,
        view: Option<glam::Mat4>,
        water: WaterPass,
        capture: Option<usize>,
        bindings: Option<(&facing::Bindings<'_>, &Pass)>,
    ) {
        let batches = if capture.is_some() {
            &self.batches[..self.flank_batches]
        } else if self.detail.is_empty() || matches!(surface, SurfacePass::Shadow) {
            &self.batches
        } else {
            &self.detail
        };
        let glass = matches!(surface, SurfacePass::Glass);
        let mut selected = 0;
        for batch in batches {
            let part = &self.cache[batch.part];
            let mid = part.opaque;
            let indices = if glass { mid..part.total } else { 0..mid };
            if indices.is_empty() {
                continue;
            }
            let visible = |i: u32| {
                let index = i as usize;
                if let WaterPass::Refraction(limit) = water {
                    if part
                        .bounds
                        .as_ref()
                        .is_some_and(|b| b.dry(&self.poses[index], limit))
                    {
                        return false;
                    }
                }
                self.bounds[index].is_none_or(|b| b.visible(Vec3::ZERO, view, water))
            };
            let mut bound = false;
            let mut run = batch.instances.start;
            for i in batch.instances.clone() {
                let owner = self.owners[i as usize];
                let skip = capture.is_some_and(|pair| owner != Some(pair)) || !visible(i);
                // Most parts can be dry in a refraction pass. Avoid encoding
                // buffer state until this pass actually needs an instance.
                if !bound && !skip {
                    r.set_vertex_buffer(0, part.vertices.slice(..));
                    r.set_index_buffer(part.indices.slice(..), IndexFormat::Uint32);
                    bound = true;
                }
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
            if run < batch.instances.end {
                r.draw_indexed(indices, 0, run..batch.instances.end);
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
        let first = mesh.geometry.vertices.len();
        let groups: Vec<_> = mesh
            .rigid
            .iter()
            .map(|part| {
                let mut pose = translated(part.origin.to_array());
                pose[4..].copy_from_slice(&part.axes.to_cols_array());
                (
                    KitBounds::new(&part.source.geometry).unwrap(),
                    pose,
                    part.source.geometry.vertices.len(),
                )
            })
            .collect();
        assert_eq!(groups.len(), 10);
        mesh.bake_rigid();
        let mut baked = &mesh.geometry.vertices[first..];
        for (bounds, mut pose, count) in groups {
            let bottom = baked[..count]
                .iter()
                .map(|v| v.position[1])
                .fold(f32::INFINITY, f32::min);
            baked = &baked[count..];
            pose[1] -= bottom;
            assert!(!bounds.dry(&pose, 0.), "lost a waterline contact at {tick}");
            pose[1] += 0.10;
            assert!(
                bounds.dry(&pose, 0.),
                "failed to skip a dry assembly at {tick}"
            );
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
            let b = KitBounds::new(&kit.source.geometry)
                .unwrap()
                .placed(&pose, &bend, Some(&samples))
                .unwrap();
            for v in &kit.source.geometry.vertices {
                let p = kit.axes * Vec3::from_slice(&v.position) + kit.origin;
                let (center, right) = bend.station(p.z);
                let q = center + right * p.x + Vec3::Y * p.y;
                assert!(b.lo.cmple(q).all() && b.hi.cmpge(q).all());
            }
            total += kit.source.geometry.indices.len();
            for (i, culled) in removed.iter_mut().enumerate() {
                let lens = bend
                    .camera(crate::viewpoint(i as u8, state))
                    .matrix(16. / 9.);
                if !b.visible(Vec3::ZERO, Some(lens), WaterPass::Direct) {
                    *culled += kit.source.geometry.indices.len();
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

#[cfg(test)]
mod runtime {
    use super::*;
    use glam::Mat3;
    use std::sync::{Arc, LazyLock};

    fn triangle() -> Mesh {
        let mut m = Mesh::default();
        m.geometry
            .vertices
            .extend([Vec3::ZERO, Vec3::X, Vec3::Y].map(|point| crate::Vertex {
                position: point.extend(0.).to_array(),
                normal: [0., 0., 1., 0.],
                color: [1.; 4],
            }));
        m.geometry.indices.extend([0, 1, 2]);
        m.geometry.glazing.extend([2, 1, 0]);
        m
    }

    static KIT: LazyLock<Mesh> = LazyLock::new(triangle);

    #[test]
    fn baking_runtime_placements_releases_the_source() {
        let source = Arc::new(triangle());
        let weak = Arc::downgrade(&source);
        let mut stock = Mesh::default();
        let mut owned = Mesh::default();
        for origin in [Vec3::X, Vec3::Y] {
            stock.place_rigid(&KIT, origin, Mat3::IDENTITY);
            owned.place_shared_rigid(source.clone(), origin, Mat3::IDENTITY);
        }
        drop(source);
        assert_eq!(owned.triangle_count(), 4);
        assert_eq!(weak.strong_count(), 2);
        owned.bake_rigid();
        stock.bake_rigid();
        assert_eq!(owned, stock);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    #[ignore = "requires Metal"]
    fn glazing_tracks_selected_detail_and_empty_frames() {
        let adapter = crate::block_on(
            Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
                .request_adapter(&Default::default()),
        )
        .unwrap();
        let (d, q) = crate::block_on(adapter.request_device(&Default::default())).unwrap();
        let mut offsets = super::super::buffer(&d, STRIDE, BufferUsages::VERTEX);
        let mut parts = Parts::default();
        let mut solid = triangle();
        solid.geometry.glazing.clear();
        let mut opaque = Mesh::default();
        opaque.place_shared_rigid(Arc::new(solid), Vec3::X, Mat3::IDENTITY);
        let mut glazed = Mesh::default();
        glazed.place_rigid(&KIT, Vec3::X, Mat3::IDENTITY);
        parts.prepare(&d, &q, &opaque, &mut offsets, Default::default());
        assert!(!parts.empty() && !parts.has_glass());
        parts.select_detail(&d, &glazed);
        assert!(parts.has_glass());
        parts.select_detail(&d, &opaque);
        assert!(!parts.has_glass());
        parts.prepare(&d, &q, &glazed, &mut offsets, Default::default());
        assert!(parts.has_glass());
        parts.prepare(&d, &q, &Mesh::default(), &mut offsets, Default::default());
        assert!(!parts.has_glass());
    }

    #[test]
    #[ignore = "requires Metal"]
    fn uploads_follow_allocation_across_reordered_and_skipped_batches() {
        let adapter = crate::block_on(
            Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
                .request_adapter(&Default::default()),
        )
        .unwrap();
        let (d, q) = crate::block_on(adapter.request_device(&Default::default())).unwrap();
        let mut offsets = super::super::buffer(&d, STRIDE, BufferUsages::VERTEX);
        let mut parts = Parts::default();
        let mut mesh = Mesh::default();
        let a = Arc::new(triangle());
        let b = Arc::new(triangle());
        let weak = Arc::downgrade(&a);
        for source in [&a, &a, &b, &a] {
            mesh.place_shared_rigid(source.clone(), Vec3::ZERO, Mat3::IDENTITY);
        }
        mesh.place_rigid(&KIT, Vec3::X, Mat3::IDENTITY);
        parts.prepare(&d, &q, &mesh, &mut offsets, Default::default());
        assert_eq!(parts.cache.len(), 3);
        assert_eq!(parts.batches.len(), 4);
        assert_eq!(parts.batches[0].instances, 1..3);
        assert_eq!(parts.batches[0].part, parts.batches[2].part);
        let a_buffer = parts.cache[0].vertices.clone();
        let b_buffer = parts.cache[1].vertices.clone();
        mesh.clear_rigid();
        parts.prepare(&d, &q, &mesh, &mut offsets, Default::default());
        assert!(parts.empty());
        mesh.place_shared_rigid(b.clone(), Vec3::X, Mat3::IDENTITY);
        mesh.place_shared_rigid(a.clone(), Vec3::Y, Mat3::IDENTITY);
        parts.prepare(&d, &q, &mesh, &mut offsets, Default::default());
        assert_eq!(parts.cache[parts.batches[0].part].vertices, b_buffer);
        assert_eq!(parts.cache[parts.batches[1].part].vertices, a_buffer);
        mesh.clear_rigid();
        drop(a);
        assert!(weak.upgrade().is_none());
        mesh.place_shared_rigid(Arc::new(triangle()), Vec3::X, Mat3::IDENTITY);
        parts.prepare(&d, &q, &mesh, &mut offsets, Default::default());
        assert!(parts.cache.iter().all(|part| part.vertices != a_buffer));
    }
}
