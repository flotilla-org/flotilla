//! Trial only. Resolve timestamps after all draws finish. Resolving in the
//! same submission can return incomplete samples on Metal.
use super::*;

const ROW: u64 = 5 * 8;
const LIMIT: u64 = QUERY_SET_MAX_QUERIES as u64 / 5;

struct Gpu {
    stamps: QuerySet,
    encoder: bool,
    marker: ComputePipeline,
    resolve: Buffer,
    read: Buffer,
}

pub struct Profile {
    gpu: Option<Gpu>,
    rows: Vec<[f32; 7]>,
    pub observer: Option<(View, TextureView)>,
}

impl Profile {
    pub fn new(
        device: &Device,
        config: &SurfaceConfiguration,
        observer: Option<View>,
        size: Option<[u32; 2]>,
        timed: bool,
    ) -> Self {
        let gpu = (timed && device.features().contains(Features::TIMESTAMP_QUERY)).then(|| Gpu {
            marker: device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("Trial marker"),
                layout: None,
                module: &device.create_shader_module(ShaderModuleDescriptor {
                    label: Some("Trial marker"),
                    source: ShaderSource::Wgsl("@compute @workgroup_size(1) fn marker() {}".into()),
                }),
                entry_point: Some("marker"),
                compilation_options: Default::default(),
                cache: None,
            }),
            encoder: device
                .features()
                .contains(Features::TIMESTAMP_QUERY_INSIDE_ENCODERS),
            stamps: device.create_query_set(&QuerySetDescriptor {
                label: Some("Ride trial"),
                ty: QueryType::Timestamp,
                count: (LIMIT * 5) as u32,
            }),
            resolve: device.create_buffer(&BufferDescriptor {
                label: Some("Ride resolve"),
                size: ROW * LIMIT,
                usage: BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            read: device.create_buffer(&BufferDescriptor {
                label: Some("Ride results"),
                size: ROW * LIMIT,
                usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
        });
        if timed && gpu.is_none() {
            eprintln!("trial GPU timestamps unsupported");
        }
        let observer = observer.map(|v| {
            let [width, height] = size.unwrap_or([config.width, config.height]);
            let target = device.create_texture(&TextureDescriptor {
                label: Some("Second lens"),
                size: Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                format: config.format,
                dimension: TextureDimension::D2,
                mip_level_count: 1,
                sample_count: 1,
                view_formats: &[],
                texture_binding_view_dimension: None,
                usage: TextureUsages::RENDER_ATTACHMENT,
            });
            (v, target.create_view(&Default::default()))
        });
        Self {
            gpu,
            rows: Vec::new(),
            observer,
        }
    }

    pub fn mark(&self, e: &mut CommandEncoder, index: u32) {
        if let Some(g) = &self.gpu {
            if self.rows.len() < LIMIT as usize {
                // Metal stage counters yielded zero for empty compute passes.
                // Issue one thread per boundary and compare with CPU-only trials.
                let index = index + self.rows.len() as u32 * 5;
                if g.encoder {
                    e.write_timestamp(&g.stamps, index);
                } else {
                    let mut pass = e.begin_compute_pass(&ComputePassDescriptor {
                        label: Some("Trial boundary"),
                        timestamp_writes: Some(ComputePassTimestampWrites {
                            query_set: &g.stamps,
                            beginning_of_pass_write_index: Some(index),
                            end_of_pass_write_index: None,
                        }),
                    });
                    pass.set_pipeline(&g.marker);
                    pass.dispatch_workgroups(1, 1, 1);
                }
            }
        }
    }
    pub fn push(&mut self, row: [f32; 7]) {
        self.rows.push(row);
    }

    pub fn report(&self, d: &Device, q: &Queue) {
        let n = self.rows.len().min(LIMIT as usize);
        if n == 0 {
            return;
        }
        println!(
            "profile samples {n}/{} observer {:?}",
            self.rows.len(),
            self.observer.as_ref().map(|(v, t)| (
                v.name(),
                t.texture().width(),
                t.texture().height()
            ))
        );
        let mut cols: [Vec<f64>; 10] = Default::default();
        let mut elapsed = 0.;
        let data = self.gpu.as_ref().map(|g| {
            d.poll(PollType::wait_indefinitely()).unwrap();
            let mut e = d.create_command_encoder(&Default::default());
            e.resolve_query_set(&g.stamps, 0..n as u32 * 5, &g.resolve, 0);
            e.copy_buffer_to_buffer(&g.resolve, 0, &g.read, 0, n as u64 * ROW);
            q.submit([e.finish()]);
            let slice = g.read.slice(..n as u64 * ROW);
            slice.map_async(MapMode::Read, |r| r.unwrap());
            d.poll(PollType::wait_indefinitely()).unwrap();
            let bytes = slice.get_mapped_range().unwrap();
            let rows = bytemuck::cast_slice::<u8, [u64; 5]>(&bytes).to_vec();
            drop(bytes);
            g.read.unmap();
            rows
        });
        for (i, row) in self.rows.iter().take(n).enumerate() {
            elapsed += row[0];
            if elapsed <= 1. {
                continue;
            }
            for (col, &t) in cols.iter_mut().zip(row) {
                col.push(f64::from(t) * 1000.);
            }
            if let Some(stamps) = &data {
                let v = stamps[i];
                for (col, (a, b)) in cols[7..].iter_mut().zip([(0, 1), (1, 2), (3, 4)]) {
                    if v[b] > v[a] && v[a] > 0 && v[b] != u64::MAX {
                        col.push((v[b] - v[a]) as f64 * f64::from(q.get_timestamp_period()) / 1e6);
                    }
                }
            }
        }
        for (name, mut v) in [
            "callback",
            "step",
            "acquire",
            "prepare",
            "primary",
            "observer",
            "present_call",
            "gpu_prepare",
            "gpu_primary",
            "gpu_observer",
        ]
        .into_iter()
        .zip(cols)
        {
            if (self.gpu.is_none() && name.starts_with("gpu_"))
                || self.observer.is_none() && name.ends_with("observer")
            {
                continue;
            }
            if v.is_empty() {
                println!("{name} unavailable");
                continue;
            }
            v.sort_by(f64::total_cmp);
            let at = |p: usize| v[(v.len() - 1) * p / 100];
            println!(
                "{name} n={} median={:.4} p95={:.4} p99={:.4} ms",
                v.len(),
                at(50),
                at(95),
                at(99)
            );
        }
    }
}
