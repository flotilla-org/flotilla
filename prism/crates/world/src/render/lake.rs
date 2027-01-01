use super::*;
use wgpu::util::DeviceExt;

pub(super) struct Lake {
    pub source: &'static Mesh,
    #[cfg(feature = "lakeside-shaders")]
    pub uniform_lake: bool,
    pipeline: ComputePipeline,
    group: BindGroup,
    wake: Buffer,
    vertices: Buffer,
    indices: Buffer,
}

impl Lake {
    pub fn new(d: &Device, source: &'static Mesh) -> Self {
        let vertices = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Lake grid"),
            contents: bytemuck::cast_slice(&source.geometry.vertices),
            usage: BufferUsages::VERTEX | BufferUsages::STORAGE,
        });
        let indices = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Lake topology"),
            contents: bytemuck::cast_slice(&source.geometry.indices),
            usage: BufferUsages::INDEX,
        });
        let wake = buffer(d, 16, BufferUsages::UNIFORM);
        let pipeline = d.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("Lake wake"),
            layout: None,
            module: &d.create_shader_module(include_wgsl!("lake.wgsl")),
            entry_point: Some("animate"),
            compilation_options: Default::default(),
            cache: None,
        });
        let group = d.create_bind_group(&BindGroupDescriptor {
            label: Some("Lake wake"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: wake.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: vertices.as_entire_binding(),
                },
            ],
        });
        Self {
            #[cfg(feature = "lakeside-shaders")]
            uniform_lake: source
                .geometry
                .vertices
                .iter()
                .all(|v| v.position[3] == 1.4),
            source,
            pipeline,
            group,
            wake,
            vertices,
            indices,
        }
    }

    pub fn prepare(&self, q: &Queue, e: &mut CommandEncoder, state: &crate::LakeWake, level: f32) {
        q.write_buffer(
            &self.wake,
            0,
            bytemuck::cast_slice(&[state.seconds, state.boat, state.strength, level]),
        );
        let mut pass = e.begin_compute_pass(&ComputePassDescriptor {
            label: Some("Lake wake"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.dispatch_workgroups(
            (self.source.geometry.vertices.len() as u32).div_ceil(128),
            1,
            1,
        );
    }

    pub fn draw(&self, pass: &mut RenderPass<'_>) {
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_index_buffer(self.indices.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(0..self.source.geometry.indices.len() as u32, 0, 0..1);
    }
}
