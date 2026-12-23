use super::{buffer, Bounds};
use crate::{Articulation, JointPose};
use glam::{Mat4, Vec3};
use wgpu::{util::DeviceExt, *};

pub(super) struct Controls {
    pipeline: ComputePipeline,
    rest: Buffer,
    raw: Buffer,
    transforms: Buffer,
    group: BindGroup,
    palette: Buffer,
    vertices: Buffer,
    indices: Buffer,
    count: u32,
    bounds: Vec<Bounds>,
}

impl Controls {
    #[cfg(test)]
    pub(super) fn shares_writable_buffers(&self, other: &Self) -> bool {
        self.palette == other.palette || self.vertices == other.vertices
    }

    pub(super) fn upload(
        d: &Device,
        mesh: &Articulation,
        trace: bool,
        single_device_models: bool,
    ) -> Self {
        let init = |label, usage, contents: &[u8]| {
            d.create_buffer_init(&util::BufferInitDescriptor {
                label: Some(label),
                usage,
                contents,
            })
        };
        // Keep material and owner metadata indexed. Both shading passes fetch
        // the same immutable local coordinates, including per-part normals.
        let source = mesh
            .source
            .as_ref()
            .filter(|s| s.geometry.len() as u64 * 48 <= d.limits().max_storage_buffer_binding_size);
        let (raw, bind, scale, origin) = if let Some(s) = source {
            assert_eq!(mesh.source_vertices.len(), mesh.vertices.len());
            (
                if single_device_models {
                    s.geometry.buffer_traced(d, trace)
                } else {
                    s.geometry.upload_traced(d, trace)
                },
                s.bind.as_slice(),
                s.scale,
                s.origin,
            )
        } else {
            // Already instanced geometry (e.g. the second deck), or a device
            // whose storage limit is smaller than the full booth stream.
            let bytes: Vec<_> = mesh
                .vertices
                .iter()
                .map(|v| prism_core::resident::Vertex {
                    pos: v.position[..3].try_into().unwrap(),
                    normal: v.normal[..3].try_into().unwrap(),
                    base: v.color,
                    id: 0,
                    print: 0,
                })
                .collect();
            (
                init(
                    "Instanced parts",
                    BufferUsages::STORAGE,
                    bytemuck::cast_slice(&bytes),
                ),
                std::slice::from_ref(&Mat4::IDENTITY),
                Vec3::ONE,
                Vec3::ZERO,
            )
        };
        let mut matrices = vec![Mat4::from_cols(
            scale.extend(0.),
            origin.extend(0.),
            glam::Vec4::ZERO,
            glam::Vec4::ZERO,
        )];
        matrices.extend_from_slice(bind);
        let transforms = init(
            "Part rest transforms",
            BufferUsages::STORAGE,
            bytemuck::cast_slice(&matrices),
        );
        let attributes: Vec<[u32; 8]> = mesh
            .vertices
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let index = if source.is_some() {
                    mesh.source_vertices[i]
                } else {
                    i as u32
                };
                let [r, g, b, a] = v.color.map(f32::to_bits);
                [
                    index,
                    mesh.joints[i],
                    v.position[3].to_bits(),
                    v.normal[3].to_bits(),
                    r,
                    g,
                    b,
                    a,
                ]
            })
            .collect();
        let rest = init(
            "Control attributes",
            BufferUsages::STORAGE,
            bytemuck::cast_slice(&attributes),
        );
        let indices = init(
            "Control triangles",
            BufferUsages::INDEX,
            bytemuck::cast_slice(&mesh.indices),
        );
        let label = Some("Prism equipment poses");
        let shader = d.create_shader_module(ShaderModuleDescriptor {
            label,
            source: ShaderSource::Wgsl(include_str!("pose.wgsl").into()),
        });
        let pipeline = d.create_compute_pipeline(&ComputePipelineDescriptor {
            label,
            layout: None,
            module: &shader,
            entry_point: Some("articulate"),
            compilation_options: Default::default(),
            cache: None,
        });
        assert_eq!(mesh.vertices.len(), mesh.joints.len());
        let mut bounds = vec![
            Bounds {
                lo: Vec3::splat(f32::INFINITY),
                hi: Vec3::splat(f32::NEG_INFINITY)
            };
            mesh.joint_count
        ];
        for (&i, v) in mesh.joints.iter().zip(&mesh.vertices) {
            let b = &mut bounds[i as usize];
            let p = Vec3::from_slice(&v.position);
            b.lo = b.lo.min(p);
            b.hi = b.hi.max(p);
        }
        Self::instance(
            d,
            pipeline,
            rest,
            raw,
            transforms,
            indices,
            mesh.vertices.len() as u32,
            bounds,
        )
    }

    /// Immutable attributes, indices and pipeline handles can be shared on
    /// this device. A simultaneous pose needs its own palette and output.
    pub(super) fn fork(&self, d: &Device) -> Self {
        Self::instance(
            d,
            self.pipeline.clone(),
            self.rest.clone(),
            self.raw.clone(),
            self.transforms.clone(),
            self.indices.clone(),
            self.count,
            self.bounds.clone(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn instance(
        d: &Device,
        pipeline: ComputePipeline,
        rest: Buffer,
        raw: Buffer,
        transforms: Buffer,
        indices: Buffer,
        count: u32,
        bounds: Vec<Bounds>,
    ) -> Self {
        let palette = buffer(
            d,
            (bounds.len() * size_of::<JointPose>()) as u64,
            BufferUsages::STORAGE,
        );
        let usage = BufferUsages::VERTEX | BufferUsages::STORAGE;
        #[cfg(test)]
        let usage = usage | BufferUsages::COPY_SRC;
        let vertices = buffer(
            d,
            (count as usize * size_of::<crate::Vertex>()) as u64,
            usage,
        );
        let group = d.create_bind_group(&BindGroupDescriptor {
            label: Some("Prism pose instance"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[&rest, &raw, &palette, &vertices, &transforms]
                .into_iter()
                .enumerate()
                .map(|(i, b)| BindGroupEntry {
                    binding: i as u32,
                    resource: b.as_entire_binding(),
                })
                .collect::<Vec<_>>(),
        });
        Self {
            pipeline,
            rest,
            raw,
            transforms,
            group,
            palette,
            vertices,
            indices,
            count,
            bounds,
        }
    }

    pub(super) fn prepare(
        &self,
        q: &Queue,
        e: &mut CommandEncoder,
        poses: &[JointPose],
        bounds: Bounds,
    ) -> Bounds {
        self.prepare_selection(q, e, poses, bounds, None)
    }

    pub(super) fn prepare_selection(
        &self,
        q: &Queue,
        e: &mut CommandEncoder,
        poses: &[JointPose],
        mut bounds: Bounds,
        selection: Option<&mut super::selection::Selection>,
    ) -> Bounds {
        assert_eq!(self.bounds.len(), poses.len());
        q.write_buffer(&self.palette, 0, bytemuck::cast_slice(poses));
        let mut pass = e.begin_compute_pass(&ComputePassDescriptor::default());
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.dispatch_workgroups(self.count.div_ceil(128), 1, 1);
        // Shared selection already enclosed both possible vertex sources.
        if let Some(b) = selection.and_then(|s| s.prepare(poses)) {
            bounds.lo = bounds.lo.min(b.lo);
            bounds.hi = bounds.hi.max(b.hi);
            return bounds;
        }
        // Bound the transformed boxes for camera and water culling without readback.
        for (b, pose) in self.bounds.iter().zip(poses) {
            if !b.lo.is_finite() {
                continue;
            }
            let t = Mat4::from_cols_array_2d(&pose.transform);
            let center = t.transform_point3((b.lo + b.hi) * 0.5);
            let radius = t.abs().transform_vector3((b.hi - b.lo) * 0.5);
            bounds.lo = bounds.lo.min(center - radius);
            bounds.hi = bounds.hi.max(center + radius);
        }
        bounds
    }

    pub(super) fn bind(&self, r: &mut RenderPass<'_>, indices: Option<&Buffer>) {
        r.set_vertex_buffer(0, self.vertices.slice(..));
        r.set_index_buffer(
            indices.unwrap_or(&self.indices).slice(..),
            IndexFormat::Uint32,
        );
    }

    pub(super) fn draw(&self, r: &mut RenderPass<'_>, range: std::ops::Range<u32>) -> u32 {
        self.bind(r, None);
        let count = (self.indices.size() / 4) as u32;
        r.draw_indexed(0..count, 0, range);
        count
    }
}

#[test]
#[ignore = "requires Metal"]
fn controls_follow_palette_without_accumulating_motion() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{block_on, Vertex};
    let adapter = block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (device, q) = block_on(adapter.request_device(&Default::default()))?;
    let mesh = Articulation {
        vertices: [11.25, 12., 14., 13., 10.]
            .map(|kind| Vertex {
                position: [1., 2., 3., kind],
                normal: [1., 0., 0., 0.4],
                color: [1., 0., 0., 0.],
            })
            .to_vec(),
        indices: vec![0, 1, 2, 2, 3, 4],
        joints: vec![0, 1, 1, 1, 1],
        joint_count: 2,
        ..Default::default()
    };
    let controls = Controls::upload(&device, &mesh, false, false);
    let read = buffer(&device, controls.vertices.size(), BufferUsages::MAP_READ);
    let rest = JointPose {
        transform: Mat4::IDENTITY.to_cols_array_2d(),
        lamp: -1.,
        pulse: 0.,
        scale: 0.012,
        observed: -1.,
    };
    for angle in [0., -1.175, 0.] {
        let t = Mat4::from_translation(Vec3::Z * angle) * Mat4::from_rotation_y(angle);
        let poses = [
            JointPose {
                transform: t.to_cols_array_2d(),
                ..rest
            },
            JointPose { lamp: 0.5, ..rest },
        ];
        let mut e = device.create_command_encoder(&Default::default());
        let b = controls.prepare(
            &q,
            &mut e,
            &poses,
            Bounds {
                lo: Vec3::ZERO,
                hi: Vec3::ZERO,
            },
        );
        e.copy_buffer_to_buffer(&controls.vertices, 0, &read, 0, read.size());
        q.submit([e.finish()]);
        read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        device.poll(PollType::wait_indefinitely())?;
        {
            let bytes = read.slice(..).get_mapped_range()?;
            let v: &[Vertex] = bytemuck::cast_slice(&bytes);
            let p = Vec3::new(1., 2., 3.);
            let moved = t.transform_point3(p);
            assert!(moved.distance(Vec3::from_slice(&v[0].position)) < 1e-6);
            assert!(
                t.transform_vector3(Vec3::X)
                    .distance(Vec3::from_slice(&v[0].normal))
                    < 1e-6
            );
            assert!(
                (Vec3::X + (moved - p) / rest.scale).distance(Vec3::from_slice(&v[0].color)) < 1e-4
            );
            assert!(
                moved.cmpge(b.lo - Vec3::splat(1e-6)).all()
                    && moved.cmple(b.hi + Vec3::splat(1e-6)).all()
            );
            assert_eq!(v[1].color[3], 0.5);
            assert_eq!(v[2].color[3], 0.5);
            assert_eq!(v[3].color[3], 0.05);
            assert_eq!(v[4].color, [0.63, 0., 0., 2.5]);
        }
        read.unmap();
    }
    Ok(())
}

#[test]
#[ignore = "requires Metal"]
fn independent_renderer_can_use_a_model_already_resident_elsewhere(
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::{block_on, PartSource, RendererOptions, Vertex};
    use bytemuck::Zeroable;
    let make_device = || -> Result<_, Box<dyn std::error::Error>> {
        let adapter = block_on(
            Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
                .request_adapter(&Default::default()),
        )?;
        Ok(block_on(adapter.request_device(&Default::default()))?)
    };
    let (a, _qa) = make_device()?;
    let (b, _qb) = make_device()?;
    let mut geometry = prism_core::resident::Geometry::default();
    geometry.resize(3, prism_core::resident::Vertex::zeroed());
    let shared = geometry.buffer(&a);
    let mesh = Articulation {
        source: Some(PartSource {
            geometry,
            bind: vec![Mat4::IDENTITY],
            scale: Vec3::ONE,
            origin: Vec3::ZERO,
        }),
        source_vertices: vec![0, 1, 2],
        vertices: vec![Vertex::zeroed(); 3],
        indices: vec![0, 1, 2],
        joints: vec![0; 3],
        joint_count: 1,
    };
    let local = |device: &Device| {
        Controls::upload(
            device,
            &mesh,
            false,
            RendererOptions::default().single_device_models,
        )
    };
    // Compare handles only within one device. The default must bypass
    // the shared cache even when the cached handle would be valid.
    let own = local(&a);
    assert_ne!(own.raw, shared);
    // Creating a bind group on the second device also validates ownership.
    let _other = local(&b);
    let same = Controls::upload(&a, &mesh, false, true);
    assert_eq!(same.raw, shared);
    Ok(())
}
