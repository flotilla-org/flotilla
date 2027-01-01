//! One immutable upload per source, one writable palette per simultaneous pose.
use super::*;
use std::{
    collections::HashMap,
    mem::size_of_val,
    sync::{Arc, Mutex, Weak},
};

type Slot = Arc<Mutex<Weak<StaticGeometry>>>;

/// Shares immutable assembly geometry by Arc identity within one GPU device.
/// Each mounted instance owns its writable controls. The pool keeps no geometry alive.
#[derive(Clone)]
pub struct AssemblyPool {
    device: Device,
    slots: Arc<Mutex<HashMap<usize, Slot>>>,
}

impl AssemblyPool {
    pub fn new(device: &Device) -> Self {
        Self {
            device: device.clone(),
            slots: Default::default(),
        }
    }

    fn acquire(&self, source: &Arc<Mesh>) -> (Arc<StaticGeometry>, bool) {
        // Geometry holds the source alive, so its address cannot be recycled on a hit.
        // Only workers mounting the same source wait together during GPU allocation.
        let slot = {
            let mut slots = self.slots.lock().unwrap();
            if slots.len() == slots.capacity() {
                slots.retain(|_, s| {
                    Arc::strong_count(s) > 1 || s.lock().unwrap().strong_count() > 0
                });
            }
            slots
                .entry(Arc::as_ptr(source) as usize)
                .or_default()
                .clone()
        };
        let mut cached = slot.lock().unwrap();
        if let Some(g) = cached.upgrade() {
            return (g, true);
        }
        let g = Arc::new(StaticGeometry::upload(&self.device, source));
        *cached = Arc::downgrade(&g);
        (g, false)
    }
}

impl Resident {
    fn fork(&self, device: &Device) -> Self {
        Self {
            geometry: self.geometry.clone(),
            controls: self.controls.as_ref().map(|controls| controls.fork(device)),
        }
    }
}

pub(super) struct Mounted {
    #[cfg(feature = "opaque-terrain")]
    pub(super) terrain: bool,
    model: Resident,
    last_pose: Vec<crate::JointPose>,
    origin: Vec3,
    bounds: Bounds,
}

impl Mounted {
    pub(super) fn matches_source(&self, source: &Arc<Mesh>) -> bool {
        Arc::ptr_eq(&self.model.geometry.source, source)
    }

    pub(super) fn unchanged_placement(&self, assembly: &crate::Assembly) -> bool {
        self.origin == assembly.translation
            && self.matches_source(&assembly.source)
            && self.last_pose == assembly.palette
    }

    pub(super) fn uses_water(&self) -> bool {
        self.model.geometry.water
    }

    pub(super) fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        slot: u32,
        bend: crate::Bend,
        clip: Option<glam::Mat4>,
        water: WaterPass,
        resolved: bool,
    ) {
        let fixed =
            bend.is_straight() || (bend.route.is_some() && self.model.geometry.fixed_on_circuit);
        if !self
            .bounds
            .visible(self.origin, clip.filter(|_| fixed), water)
        {
            return;
        }
        let range = slot..slot + 1;
        // An articulated model may have no stationary triangles.
        if !self.model.geometry.source.geometry.indices.is_empty() {
            pass.set_vertex_buffer(0, self.model.geometry.vertices.slice(..));
            pass.set_index_buffer(self.model.geometry.indices.slice(..), IndexFormat::Uint32);
            let end = self.model.geometry.source.geometry.indices.len() as u32;
            if resolved {
                let proxy = &self.model.geometry.source.discs.proxy;
                pass.draw_indexed(0..proxy.start, 0, range.clone());
                pass.draw_indexed(proxy.end..end, 0, range.clone());
            } else {
                pass.draw_indexed(0..end, 0, range.clone());
            }
        }
        if let Some(controls) = &self.model.controls {
            controls.draw(pass, range);
        }
    }
}

impl Renderer {
    /// Applies to new mounts. A different device uses private buffers.
    pub fn set_assembly_pool(&mut self, pool: Option<AssemblyPool>) {
        self.assembly_pool = pool;
    }

    /// Cumulative mounts reusing geometry through the pool, excluding local reuse.
    pub fn assembly_pool_hits(&self) -> u64 {
        self.assembly_pool_hits
    }

    /// Cumulative static vertex and index bytes supplied to new assembly buffers.
    /// Excludes shared buffers, the primary resident, articulation and contacts.
    pub fn assembly_upload_bytes(&self) -> u64 {
        self.assembly_upload_bytes
    }

    /// Cumulative joint palette bytes written for mounted occurrences.
    /// Excludes geometry and initial articulation buffers.
    pub fn assembly_pose_bytes(&self) -> u64 {
        self.assembly_pose_bytes
    }

    pub(super) fn prepare_assemblies(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        mesh: &Mesh,
    ) {
        for (i, pose) in mesh.assemblies.iter().enumerate() {
            // Common case is already ordered. Reuse an unused slot after a
            // reorder, including for repeated instances of the same source.
            let matches = |m: &Mounted| m.matches_source(&pose.source);
            if let Some(next) = self.assemblies[i..].iter().position(matches) {
                if next != 0 {
                    self.assemblies.swap(i, i + next);
                }
            } else {
                let model = self.assemblies[..i]
                    .iter()
                    .find(|m| matches(m))
                    .map(|m| &m.model)
                    .or_else(|| {
                        self.resident
                            .as_ref()
                            .filter(|r| Arc::ptr_eq(&r.geometry.source, &pose.source))
                    })
                    .map_or_else(
                        || {
                            let (geometry, reused) = match &self.assembly_pool {
                                Some(pool) if &pool.device == d => pool.acquire(&pose.source),
                                _ => (Arc::new(StaticGeometry::upload(d, &pose.source)), false),
                            };
                            if reused {
                                self.assembly_pool_hits += 1;
                            } else {
                                self.assembly_upload_bytes +=
                                    (size_of_val(pose.source.geometry.vertices.as_slice())
                                        + size_of_val(pose.source.geometry.indices.as_slice()))
                                        as u64;
                            }
                            Resident::new(
                                d,
                                geometry,
                                self.trace_geometry,
                                self.single_device_models,
                            )
                        },
                        |r| r.fork(d),
                    );
                self.assemblies.insert(
                    i,
                    Mounted {
                        #[cfg(feature = "opaque-terrain")]
                        terrain: model.controls.is_none() && pose.source.opaque_terrain(),
                        bounds: model.geometry.bounds,
                        last_pose: Vec::new(),
                        model,
                        origin: pose.translation,
                    },
                );
            }
            let mounted = &mut self.assemblies[i];
            mounted.origin = pose.translation;
            if let Some(controls) = &mounted.model.controls {
                // Each occurrence owns its output buffer. A matching palette
                // retains both the previous deformation and its local bounds.
                if mounted.last_pose != pose.palette || mounted.last_pose.is_empty() {
                    mounted.bounds =
                        controls.prepare(q, e, &pose.palette, mounted.model.geometry.bounds);
                    self.assembly_pose_bytes += size_of_val(pose.palette.as_slice()) as u64;
                    mounted.last_pose.clone_from(&pose.palette);
                }
            }
        }
        self.assemblies.truncate(mesh.assemblies.len());
    }
}

#[test]
#[ignore = "requires Metal"]
fn replacing_either_neighbour_retains_large_buffers() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{Assembly, Vertex};
    use bytemuck::Zeroable;
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (device, queue) = crate::block_on(adapter.request_device(&Default::default()))?;
    let mut renderer = Renderer::new(&device, TextureFormat::Rgba8UnormSrgb);
    let prepare = |renderer: &mut Renderer, scene: &Mesh| {
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.prepare_assemblies(&device, &queue, &mut encoder, scene);
        queue.submit([encoder.finish()]);
    };
    let model = |count| {
        let mesh = Mesh::from(crate::Geometry {
            vertices: vec![Vertex::zeroed(); count],
            indices: (0..count as u32).collect(),
            ..Default::default()
        });
        Assembly {
            source: Arc::new(mesh),
            translation: Vec3::ZERO,
            palette: vec![],
            contacts: Default::default(),
        }
    };
    let mut scene = Mesh::default();
    let mut small = scene.assemblies.mount("small", model(3)).unwrap();
    let large = scene.assemblies.mount("large", model(196_608)).unwrap();
    let stride = (size_of::<Vertex>() + size_of::<u32>()) as u64;
    prepare(&mut renderer, &scene);
    assert_eq!(renderer.assembly_upload_bytes(), (196_608 + 3) * stride);
    let vertices = renderer.assemblies[1].model.geometry.vertices.clone();
    let indices = renderer.assemblies[1].model.geometry.indices.clone();
    for (large_slot, count) in [(1, 6), (0, 9)] {
        let retired = Arc::downgrade(&scene.assemblies.get(small).unwrap().source);
        small = scene.assemblies.replace(small, model(count)).unwrap();
        let before = renderer.assembly_upload_bytes();
        prepare(&mut renderer, &scene);
        assert!(retired.upgrade().is_none());
        assert_eq!(
            renderer.assembly_upload_bytes() - before,
            count as u64 * stride
        );
        let retained = &renderer.assemblies[large_slot].model;
        assert_eq!(retained.geometry.vertices, vertices);
        assert_eq!(retained.geometry.indices, indices);
        scene.assemblies.swap_order(small, large).unwrap();
        let before = renderer.assembly_upload_bytes();
        prepare(&mut renderer, &scene);
        assert_eq!(renderer.assembly_upload_bytes(), before);
    }
    Ok(())
}

#[test]
#[ignore = "requires Metal"]
fn two_renderers_share_static_geometry_only() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{Articulation, Assembly, JointPose};
    let instance = Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = crate::block_on(instance.request_adapter(&Default::default()))?;
    let (device, queue) = crate::block_on(adapter.request_device(&Default::default()))?;
    let pool = AssemblyPool::new(&device);
    let view = || {
        let mut renderer = Renderer::new(&device, TextureFormat::Rgba8UnormSrgb);
        renderer.set_assembly_pool(Some(pool.clone()));
        renderer
    };
    let mut a = view();
    let mut b = view();
    let vertex = Vertex {
        position: [1., 2., 3., 11.],
        normal: [1., 0., 0., 0.4],
        color: [1., 0., 0., 0.],
    };
    let mut source = Mesh::default();
    source.geometry.vertices = vec![vertex; 3];
    source.geometry.indices = vec![0, 1, 2];
    source.articulation = Some(Arc::new(Articulation {
        vertices: source.geometry.vertices.clone(),
        indices: source.geometry.indices.clone(),
        joints: vec![0; 3],
        joint_count: 1,
        ..Default::default()
    }));
    let source = Arc::new(source);
    let prepare = |r: &mut Renderer, x| {
        let mut mesh = Mesh::default();
        mesh.assemblies
            .mount(
                "part",
                Assembly {
                    source: source.clone(),
                    translation: Vec3::ZERO,
                    palette: vec![JointPose {
                        transform: glam::Mat4::from_translation(Vec3::X * x).to_cols_array_2d(),
                        lamp: -1.,
                        pulse: 0.,
                        scale: 0.012,
                        observed: -1.,
                    }],
                    contacts: Default::default(),
                },
            )
            .unwrap();
        let mut e = device.create_command_encoder(&Default::default());
        r.prepare_assemblies(&device, &queue, &mut e, &mesh);
        queue.submit([e.finish()]);
    };
    prepare(&mut a, 2.);
    prepare(&mut b, 5.);
    assert_eq!(b.assembly_pool_hits(), 1);
    assert_eq!(b.assembly_upload_bytes(), 0);
    let pose_size = size_of::<JointPose>() as u64;
    assert_eq!(a.assembly_pose_bytes(), pose_size);
    prepare(&mut a, 2.);
    assert_eq!(a.assembly_pose_bytes(), pose_size);
    prepare(&mut a, 3.);
    assert_eq!(a.assembly_pose_bytes(), 2 * pose_size);
    prepare(&mut a, 2.);
    let first = &a.assemblies[0];
    let second = &b.assemblies[0];
    assert!(Arc::ptr_eq(&first.model.geometry, &second.model.geometry));
    assert!(!first
        .model
        .controls
        .as_ref()
        .unwrap()
        .shares_writable_buffers(second.model.controls.as_ref().unwrap()));
    assert_eq!(first.bounds.hi.x, 3.);
    assert_eq!(second.bounds.hi.x, 6.);
    let retired = Arc::downgrade(&first.model.geometry);
    a.assemblies.clear();
    prepare(&mut b, 7.);
    assert_eq!(b.assembly_pool_hits(), 1);
    assert_eq!(b.assemblies[0].bounds.hi.x, 8.);
    b.assemblies.clear();
    assert!(retired.upgrade().is_none());
    prepare(&mut b, 2.);
    assert_eq!(a.assembly_upload_bytes(), b.assembly_upload_bytes());
    assert_ne!(a.assembly_upload_bytes(), 0);
    Ok(())
}
