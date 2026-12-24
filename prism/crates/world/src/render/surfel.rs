//! Resolve one set of world-space curved discs for each camera. Visibility
//! scratch is reused in encoder order. No GPU work on held, cached lenses.
use super::*;
use std::ops::Range;

pub(super) struct Resolver {
    kernels: [ComputePipeline; 3],
    shade: RenderPipeline,
    reverse: Option<RenderPipeline>,
    lighting: BindGroup,
    scratch: Option<Scratch>,
    count: u32,
    source: Buffer,
    pub proxy: Range<u32>,
    resident: Option<(std::sync::Arc<Mesh>, Bounds)>,
    pub assembly: Option<usize>,
}
struct Scratch {
    visibility: [Buffer; 2],
    kernels: [BindGroup; 3],
    image: BindGroup,
    occupied: Buffer,
    tiles: u32,
}

impl Resolver {
    pub(super) fn refresh_lighting(&mut self, device: &Device, lights: &[BindGroupEntry]) {
        self.lighting = device.create_bind_group(&BindGroupDescriptor {
            label: Some("Surfel lighting"),
            layout: &self.shade.get_bind_group_layout(0),
            entries: lights,
        });
    }

    pub fn new(device: &Device, lights: &[BindGroupEntry], paired: bool, raw: bool) -> Self {
        let code = device.create_shader_module(include_wgsl!("surfel.wgsl"));

        let flags = [("raw", if raw { 1. } else { 0. })];
        let kernels = ["depth", "owner", "reconstruct"].map(|entry| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &code,
                entry_point: Some(entry),
                compilation_options: PipelineCompilationOptions {
                    constants: &flags,
                    ..Default::default()
                },
                cache: None,
            })
        });
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("Prism reconstructed surface"),
            source: ShaderSource::Wgsl(world_shader!("../surfel-").into()),
        });
        let (shade, reverse) = depth::pipelines(
            device,
            &RenderPipelineDescriptor {
                label: Some("Prism reconstructed surface"),
                layout: None,
                vertex: VertexState {
                    module: &shader,
                    entry_point: Some("discTile"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &shader,
                    entry_point: Some("developDisc"),
                    targets: &[Some(HDR.into())],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState {
                    topology: PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState {
                    count: AA,
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            },
            lights,
            paired,
            None,
        );
        let lighting = device.create_bind_group(&BindGroupDescriptor {
            label: Some("Surfel lighting"),
            layout: &shade.get_bind_group_layout(0),
            entries: lights,
        });
        Self {
            kernels,
            shade,
            reverse,
            lighting,
            scratch: None,
            count: 0,
            source: buffer(device, 48, BufferUsages::STORAGE),
            proxy: 0..0,
            resident: None,
            assembly: None,
        }
    }

    pub fn prepare(
        &mut self,
        d: &Device,
        q: &Queue,
        mesh: &Mesh,
        bank: Option<(usize, &crate::Assembly)>,
    ) {
        self.assembly = bank.map(|(index, _)| index);
        let set = if let Some((_, assembly)) = bank {
            self.proxy = 0..0;
            if self
                .resident
                .as_ref()
                .is_some_and(|(m, _)| std::sync::Arc::ptr_eq(m, &assembly.source))
            {
                return;
            }
            let mut bounds = Bounds {
                lo: Vec3::splat(f32::INFINITY),
                hi: Vec3::splat(f32::NEG_INFINITY),
            };
            for disc in &assembly.source.discs.samples {
                let centre = Vec3::from_slice(&disc.centre);
                let extent = Vec3::splat(disc.centre[3] * std::f32::consts::SQRT_2);
                bounds.lo = bounds.lo.min(centre - extent);
                bounds.hi = bounds.hi.max(centre + extent);
            }
            self.resident = Some((assembly.source.clone(), bounds));
            &assembly.source.discs
        } else {
            self.resident = None;
            self.proxy = mesh.discs.proxy.clone();
            &mesh.discs
        };
        self.count = set.samples.len() as u32;

        if self.count == 0 || self.count > d.limits().max_compute_workgroups_per_dimension {
            self.count = 0;
            return;
        }
        let data = bytemuck::cast_slice(&set.samples);
        if data.len() as u64 > self.source.size() {
            self.source = buffer(
                d,
                data.len().next_power_of_two() as u64,
                BufferUsages::STORAGE,
            );
            self.scratch = None;
        }
        q.write_buffer(&self.source, 0, data);
    }

    pub fn resolve(
        &mut self,
        d: &Device,
        e: &mut CommandEncoder,
        frame: &Buffer,
        [w, h]: [u32; 2],
        view: Option<glam::Mat4>,
    ) -> bool {
        if self
            .resident
            .as_ref()
            .is_some_and(|(_, bounds)| !bounds.visible(Vec3::ZERO, view, WaterPass::Direct))
        {
            return false;
        }
        let size = w as u64 * h as u64;
        let limit = d.limits().max_storage_buffer_binding_size / 32;
        if self.count == 0 || size > limit {
            return false;
        }
        // Match reconstruct workgroups and discTile instances, including partial edges.
        let tiles = w.div_ceil(8) * h.div_ceil(8);
        let mask_bytes = u64::from(tiles) * 4;
        if self
            .scratch
            .as_ref()
            .is_none_or(|s| s.visibility[0].size() < size * 4 || s.occupied.size() < mask_bytes)
        {
            let n = size.next_power_of_two().min(limit);
            let visibility = [0, 1].map(|_| buffer(d, n * 4, BufferUsages::STORAGE));
            let hits = buffer(d, n * 32, BufferUsages::STORAGE);
            let occupied = buffer(d, mask_bytes.next_power_of_two(), BufferUsages::STORAGE);
            let resources = [
                frame,
                &self.source,
                &visibility[0],
                &visibility[1],
                &occupied,
                &hits,
            ];
            let entries: Vec<_> = resources
                .iter()
                .enumerate()
                .map(|(i, b)| BindGroupEntry {
                    binding: i as u32,
                    resource: b.as_entire_binding(),
                })
                .collect();
            let kernels = std::array::from_fn(|i| {
                d.create_bind_group(&BindGroupDescriptor {
                    label: Some("Surfel visibility"),
                    layout: &self.kernels[i].get_bind_group_layout(0),
                    entries: &entries[..if i == 2 { 6 } else { 5 }],
                })
            });
            let image = d.create_bind_group(&BindGroupDescriptor {
                label: Some("Disc hits"),
                layout: &self.shade.get_bind_group_layout(1),
                entries: &[
                    BindGroupEntry {
                        binding: 3,
                        resource: hits.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: occupied.as_entire_binding(),
                    },
                ],
            });
            self.scratch = Some(Scratch {
                visibility,
                kernels,
                image,
                occupied,
                tiles,
            });
        }
        let scratch = self.scratch.as_mut().unwrap();
        scratch.tiles = tiles;
        e.clear_buffer(&scratch.occupied, 0, Some(mask_bytes));
        for b in &scratch.visibility {
            e.clear_buffer(b, 0, Some(size * 4));
        }
        let mut p = e.begin_compute_pass(&ComputePassDescriptor {
            label: Some("Prism curved disc reconstruction"),
            timestamp_writes: None,
        });
        for i in 0..3 {
            p.set_pipeline(&self.kernels[i]);
            p.set_bind_group(0, &scratch.kernels[i], &[]);
            if i == 2 {
                p.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
            } else {
                p.dispatch_workgroups(self.count, 1, 1);
            }
        }
        true
    }
    pub fn draw(&self, r: &mut RenderPass<'_>, reverse: bool) {
        r.set_pipeline(if reverse {
            self.reverse.as_ref().unwrap()
        } else {
            &self.shade
        });
        r.set_bind_group(0, &self.lighting, &[]);
        let scratch = self.scratch.as_ref().unwrap();
        r.set_bind_group(1, &scratch.image, &[]);
        r.draw(0..4, 0..scratch.tiles);
    }
}
