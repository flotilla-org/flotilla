//! Bounded resident tile construction. No CPU readback or per-lens dispatch.
use super::*;
const MAX: usize = 6101;
const VERT: u64 = 20 * 48;
pub struct GravelLayer {
    passes: [(ComputePipeline, BindGroup); 3],
    input: Buffer,
    requests: Buffer,
    vertices: Buffer,
    indices: Buffer,
    pub(super) count: u32,
    last: Option<[f32; 2]>,
    #[cfg(test)]
    jobs: Buffer,
}
impl GravelLayer {
    pub fn new(d: &Device, q: &Queue) -> Self {
        let module = d.create_shader_module(include_wgsl!("grit.wgsl"));
        let storage = BufferUsages::STORAGE;
        let requests = buffer(d, 5 * 32, storage);
        let resident = buffer(d, 5 * 64 * 16, storage);
        let copy = if cfg!(test) {
            BufferUsages::COPY_SRC
        } else {
            BufferUsages::empty()
        };
        let jobs = buffer(d, 30 * 16, storage | copy);
        let shapes = buffer(d, 5 * 64 * 64 * VERT, storage);
        let input = buffer(d, MAX as u64 * 32, storage);
        let vertices = buffer(d, MAX as u64 * VERT, storage | BufferUsages::VERTEX | copy);
        let mut pattern = Vec::new();
        for i in 0u32..6 {
            let j = (i + 1) % 6;
            pattern.extend([18, i, j, 19, 12 + j, 12 + i]);
            for k in [0, 6] {
                pattern.extend([k + i, k + 6 + i, k + j, k + j, k + 6 + i, k + 6 + j]);
            }
        }
        let all: Vec<u32> = (0..MAX as u32)
            .flat_map(|n| pattern.iter().map(move |&i| n * 20 + i))
            .collect();
        let indices = buffer(d, all.len() as u64 * 4, BufferUsages::INDEX | storage);
        q.write_buffer(&indices, 0, bytemuck::cast_slice(&all));
        let buffers = [
            &requests, &resident, &jobs, &shapes, &input, &vertices, &indices,
        ];
        let pass = |entry: &str, slots: &[usize]| {
            let pipeline = d.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            });
            let entries: Vec<_> = slots
                .iter()
                .map(|&i| BindGroupEntry {
                    binding: i as u32,
                    resource: buffers[i].as_entire_binding(),
                })
                .collect();
            let group = d.create_bind_group(&BindGroupDescriptor {
                label: Some(entry),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries,
            });
            (pipeline, group)
        };
        Self {
            passes: [
                pass("schedule", &[0, 1, 2]),
                pass("construct", &[2, 3, 6]),
                pass("place", &[0, 1, 3, 4, 5, 6]),
            ],
            requests,
            input,
            vertices,
            indices,
            #[cfg(test)]
            jobs,
            count: 0,
            last: None,
        }
    }

    pub fn prepare(&mut self, q: &Queue, patch: &crate::GravelPatch) {
        let count = patch.anchors.len();
        assert!(count <= MAX);
        self.count = count as u32 * 108;
        if count == 0 {
            self.last = None;
            return;
        }
        let eye = glam::Vec2::from(patch.eye);
        let step = eye - glam::Vec2::from(self.last.replace(patch.eye).unwrap_or(patch.eye));
        let ahead = if step.length_squared() < 1. {
            eye + step
        } else {
            eye
        };
        let requests = crate::GRAVEL_LAYERS.map(|(spacing, r)| {
            let p = (eye * (64. / spacing)).round().as_ivec2();
            let next = (ahead * (64. / spacing)).round().as_ivec2();
            [p.x, p.y, next.x, next.y, r * 64 + 1, 6, count as i32, 0]
        });
        q.write_buffer(&self.requests, 0, bytemuck::cast_slice(&requests));
        q.write_buffer(&self.input, 0, bytemuck::cast_slice(&patch.anchors));
    }
}

impl Layer for GravelLayer {
    fn solid(&self) -> Option<Solid<'_>> {
        (self.count > 0).then_some(Solid {
            vertices: &self.vertices,
            indices: &self.indices,
            count: self.count,
        })
    }

    fn snapshot(&mut self, _queue: &Queue, e: &mut LayerEncoder<'_>) {
        let count = self.count / 108;
        if count == 0 {
            return;
        }
        let mut pass = e.compute("Prism gravel");
        for ((pipeline, group), groups) in self.passes.iter().zip([5, 30, count.div_ceil(64)]) {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(groups, 1, 1);
        }
    }
}

#[test]
#[ignore = "requires a compute adapter"]
fn tile_residency_survives_cuts() -> Result<(), Box<dyn std::error::Error>> {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (d, q) = crate::block_on(adapter.request_device(&Default::default()))?;
    let mut grit = GravelLayer::new(&d, &q);
    let bytes = 5 * VERT;
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size: bytes + 480,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut original = Vec::new();
    let up = Vec3::new(-0.5, 0.6, 0.7).normalize();
    let rotation = glam::Quat::from_rotation_arc(Vec3::Y, up);
    assert_eq!(crate::GrainAnchor::orientation(Vec3::Y), 0);
    // A cold frame outruns the admission limit. After six stationary frames
    // all tiles should hit. A jump forces replacement of the same ring slots.
    for (frame, x) in [0., 0., 0., 0., 0., 0., 0., 0., -128., 0.]
        .into_iter()
        .enumerate()
    {
        // Tip the same tiles on both a cold miss and a cache hit, then
        // return upright to prove that placement never mutated a shape.
        let tilt = if frame == 1 || frame == 7 {
            crate::GrainAnchor::orientation(up)
        } else {
            0
        };
        let anchors = crate::GRAVEL_LAYERS
            .iter()
            .enumerate()
            .map(|(level, (pitch, _))| crate::GrainAnchor {
                centre: [x, 0.5, 0., 0.2],
                cell: [(x / pitch).floor() as i32, -1, level as i32, tilt],
            })
            .collect();
        let patch = crate::GravelPatch {
            eye: [x, 0.],
            anchors,
        };
        let mut e = d.create_command_encoder(&Default::default());
        grit.prepare(&q, &patch);
        grit.snapshot(
            &q,
            &mut LayerEncoder {
                encoder: &mut e,
                opening: None,
                #[cfg(feature = "pass-timing")]
                secondary: false,
                #[cfg(feature = "pass-timing")]
                timing: None,
            },
        );
        e.copy_buffer_to_buffer(&grit.vertices, 0, &read, 0, bytes);
        e.copy_buffer_to_buffer(&grit.jobs, 0, &read, bytes, 480);
        q.submit([e.finish()]);
        read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        d.poll(PollType::wait_indefinitely())?;
        {
            let memory = read.slice(..).get_mapped_range()?;
            let (output, jobs) = memory.split_at(bytes as usize);
            let jobs: &[[i32; 4]] = bytemuck::cast_slice(jobs);
            let admitted = jobs.iter().filter(|j| j[2] == 1).count();
            if frame == 0 || frame == 8 {
                assert_eq!(admitted, 30);
            }
            if frame == 7 {
                assert_eq!(admitted, 0);
            }
            if frame == 0 {
                original = output.to_vec();
            }
            if tilt != 0 {
                let centre = Vec3::new(0., 0.5, 0.);
                let before: &[Vertex] = bytemuck::cast_slice(&original);
                let after: &[Vertex] = bytemuck::cast_slice(output);
                for (a, b) in before.iter().zip(after) {
                    let p = rotation * (Vec3::from_slice(&a.position) - centre) + centre;
                    let n = rotation * Vec3::from_slice(&a.normal);
                    assert!(p.distance(Vec3::from_slice(&b.position)) < 2e-5);
                    assert!(n.distance(Vec3::from_slice(&b.normal)) < 6e-5);
                    assert_eq!(a.color, b.color);
                }
            } else if x == 0. {
                assert!(
                    output == original,
                    "cache changed geometry on frame {frame}"
                );
            }
            let verts: &[Vertex] = bytemuck::cast_slice(output);
            for v in verts {
                assert_eq!(v.position[3], 25.);
                assert!((v.position[0] - x).abs() < 0.3);
                assert!((Vec3::from_slice(&v.normal).length() - 1.).abs() < 1e-4);
            }
        }
        read.unmap();
    }
    Ok(())
}
