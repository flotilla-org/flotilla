use super::*;

/// An opaque, two-sided triangle list in current world coordinates. Use the
/// same Vertex and u32 index slices that generated the visible geometry.
/// Submit only bodies whose transforms are known at both shutter endpoints.
pub struct RigidSubject<'a> {
    pub vertices: BufferSlice<'a>,
    pub indices: BufferSlice<'a>,
    pub current_to_previous: Mat4,
    pub isolation: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Body {
    clip: [[f32; 4]; 4],
    motion: Reproject,
}

/// Optional centre-sample velocity writer. Resolves moving bodies against
/// one another here. MotionField checks the result against visible depth.
/// Does not reproduce cut-outs, vertex skinning or partial MSAA coverage.
pub struct SubjectPass {
    pipelines: [RenderPipeline; 2],
    layout: BindGroupLayout,
    images: gpu::LensScratch<(TextureView, TextureView)>,
    bodies: Vec<Body>,
}

impl SubjectPass {
    /// Retain scratch only for this internal lens size. Returns the number
    /// of discarded extent slots, regardless of textures per slot.
    pub fn retain_extent(&mut self, size: [u32; 2]) -> usize {
        self.images.retain_extent(size)
    }

    pub fn new(d: &Device) -> Self {
        let layout = gpu::layout(
            d,
            "Moving bodies",
            ShaderStages::VERTEX_FRAGMENT,
            &[(0, Slot::Read)],
        );
        let module = gpu::module(d, "Moving bodies", include_str!("../subjects.wgsl"));
        let bindings = d.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("Moving bodies"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipelines =
            [CompareFunction::LessEqual, CompareFunction::GreaterEqual].map(|compare| {
                d.create_render_pipeline(&RenderPipelineDescriptor {
                    label: Some("Moving bodies"),
                    layout: Some(&bindings),
                    vertex: VertexState {
                        module: &module,
                        entry_point: Some("project"),
                        buffers: &[Some(gpu::VERTICES)],
                        compilation_options: Default::default(),
                    },
                    primitive: Default::default(),
                    depth_stencil: Some(DepthStencilState {
                        format: TextureFormat::Depth32Float,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(compare),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: Default::default(),
                    fragment: Some(FragmentState {
                        module: &module,
                        entry_point: Some("subject"),
                        targets: &[Some(TextureFormat::Rgba16Float.into())],
                        compilation_options: Default::default(),
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            });
        Self {
            pipelines,
            layout,
            images: Default::default(),
            bodies: Vec::new(),
        }
    }

    /// Feed directly to MotionField::encode on this lens with the same
    /// previous camera. Empty sets and cuts bypass the pass entirely.
    pub fn encode(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        previous: Option<Mat4>,
        subjects: &[RigidSubject<'_>],
    ) -> Option<&TextureView> {
        let previous = previous?;
        if subjects.is_empty() {
            return None;
        }
        let size = lens.size;
        let d = lens.device;
        let (color, depth) = self.images.get(lens.first, size, || {
            let color = gpu::image(
                d,
                "Subject motion",
                size,
                1,
                1,
                TextureUsages::RENDER_ATTACHMENT,
            )
            .view;
            let depth = d
                .create_texture(&TextureDescriptor {
                    label: Some("Subject visibility"),
                    size: color.texture().size(),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: TextureFormat::Depth32Float,
                    usage: TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                })
                .create_view(&Default::default());
            (color, depth)
        });
        self.bodies.clear();
        self.bodies.extend(subjects.iter().map(|s| {
            Body {
                clip: lens.view_projection.to_cols_array_2d(),
                motion: Reproject {
                    previous: reprojection(lens.view_projection, previous * s.current_to_previous)
                        .to_cols_array_2d(),
                    options: [size[0] as f32, size[1] as f32, s.isolation, 0.],
                },
            }
        }));
        let data = gpu::filled(
            d,
            "Shutter poses",
            BufferUsages::STORAGE,
            bytemuck::cast_slice(&self.bodies),
        );
        let group = gpu::group(d, &self.layout, &[(0, data.as_entire_binding())]);
        let mut pass = e.encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("Subject motion"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: color,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(if lens.reversed { 0. } else { 1. }),
                    store: StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&self.pipelines[lens.reversed as usize]);
        pass.set_bind_group(0, &group, &[]);
        for (i, s) in subjects.iter().enumerate() {
            let id = i as u32;
            pass.set_vertex_buffer(0, s.vertices);
            pass.set_index_buffer(s.indices, IndexFormat::Uint32);
            pass.draw_indexed(0..(s.indices.size() / 4) as u32, 0, id..id + 1);
        }
        Some(color)
    }
}
