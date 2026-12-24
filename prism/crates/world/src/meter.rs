//! GPU time from the first marked render pass to the last, including gaps
//! between submissions on the same queue. Poll once per frame before begin().
use std::{
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use wgpu::*;

pub fn features(available: Features) -> Features {
    available & Features::TIMESTAMP_QUERY
}

const QUERIES: u32 = 128;
// A quarter-second pause makes feedback from the old workload misleading.
const MAX_AGE: Duration = Duration::from_millis(250);
const PENDING: u8 = 0;
const READY: u8 = 1;
const FAILED: u8 = 2;

struct Slot {
    origin: u64,
    external: Duration,
    queries: QuerySet,
    resolve: Buffer,
    read: Buffer,
    status: Arc<AtomicU8>,
    sent: Option<Instant>,
}

pub struct GpuMeter {
    slots: [Slot; 4],
    active: Option<usize>,
    count: u32,
    period: f32,
    started: Instant,
    last: Option<Instant>,
    last_origin: u64,
    last_external: Duration,
}

impl GpuMeter {
    pub fn new(device: &Device, queue: &Queue) -> Option<Self> {
        let period = queue.get_timestamp_period();
        if !device.features().contains(Features::TIMESTAMP_QUERY)
            || !period.is_finite()
            || period <= 0.
        {
            return None;
        }
        let buffer = |usage, size| {
            device.create_buffer(&BufferDescriptor {
                label: Some("Prism frame duration"),
                usage,
                size,
                mapped_at_creation: false,
            })
        };
        Some(Self {
            slots: std::array::from_fn(|_| Slot {
                origin: 0,
                external: Duration::ZERO,
                queries: device.create_query_set(&QuerySetDescriptor {
                    label: Some("Prism frame duration"),
                    ty: QueryType::Timestamp,
                    count: QUERIES,
                }),
                resolve: buffer(
                    BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
                    u64::from(QUERIES) * 8,
                ),
                read: buffer(BufferUsages::MAP_READ | BufferUsages::COPY_DST, 16),
                status: Arc::default(),
                sent: None,
            }),
            active: None,
            count: 0,
            period,
            started: Instant::now(),
            last: None,
            last_origin: 0,
            last_external: Duration::ZERO,
        })
    }

    /// Resolve the preceding frame here. Metal may still report the old fragment
    /// timestamp if we resolve within the same submission as the measured passes.
    /// Always submit this encoder, even when no new passes will be measured.
    pub fn begin(&mut self, encoder: &mut CommandEncoder) {
        if let Some(i) = self.active.take().filter(|_| self.count > 0) {
            let s = &mut self.slots[i];
            let n = self.count;
            encoder.resolve_query_set(&s.queries, 0..n, &s.resolve, 0);
            encoder.copy_buffer_to_buffer(&s.resolve, 0, &s.read, 0, 8);
            encoder.copy_buffer_to_buffer(&s.resolve, u64::from(n - 1) * 8, &s.read, 8, 8);
            let status = s.status.clone();
            s.sent = Some(self.started);
            encoder.map_buffer_on_submit(&s.read, MapMode::Read, ..16, move |r| {
                status.store(if r.is_ok() { READY } else { FAILED }, Ordering::Release)
            });
        }
        self.started = Instant::now();
        self.count = 0;
        self.active = self.slots.iter().position(|s| s.sent.is_none());
        if let Some(i) = self.active {
            self.slots[i].origin = 0;
            self.slots[i].external = Duration::ZERO;
        }
    }

    pub(crate) fn set_external(&mut self, elapsed: Duration) {
        if let Some(i) = self.active {
            self.slots[i].external = elapsed;
        }
    }

    pub(crate) fn last_external(&self) -> Duration {
        self.last_external
    }

    pub(crate) fn tag(&mut self, origin: u64) {
        if let Some(i) = self.active {
            self.slots[i].origin = origin;
        }
    }

    pub(crate) fn last_origin(&self) -> u64 {
        self.last_origin
    }

    /// Attach to each render pass. Drop the whole frame on overflow.
    pub fn mark(&mut self) -> Option<RenderPassTimestampWrites<'_>> {
        let i = self.active?;
        let start = self.count;
        self.count += 2;
        if self.count > QUERIES {
            self.active = None;
            return None;
        }
        Some(RenderPassTimestampWrites {
            query_set: &self.slots[i].queries,
            beginning_of_pass_write_index: Some(start),
            end_of_pass_write_index: Some(start + 1),
        })
    }

    /// Return the newest fresh measurement in milliseconds, without waiting.
    pub fn poll(&mut self, device: &Device) -> Option<f32> {
        device.poll(PollType::Poll).ok()?;
        let mut result = None;
        for s in &mut self.slots {
            let Some(sent) = s.sent else { continue };
            let status = s.status.swap(PENDING, Ordering::Acquire);
            if status == PENDING {
                continue;
            }
            s.sent = None;
            if status == FAILED {
                continue;
            }
            let ms = s
                .read
                .slice(..16)
                .get_mapped_range()
                .ok()
                .and_then(|bytes| {
                    let start = u64::from_ne_bytes(bytes[..8].try_into().ok()?);
                    let end = u64::from_ne_bytes(bytes[8..].try_into().ok()?);

                    if start == 0 || end <= start || end == u64::MAX {
                        return None;
                    }
                    Some((end - start) as f32 * self.period / 1e6)
                });
            s.read.unmap();
            if sent.elapsed() <= MAX_AGE
                && Some(sent) > self.last
                && ms.is_some_and(|v| v > 0. && v <= MAX_AGE.as_millis() as f32)
            {
                result = ms;
                self.last = Some(sent);
                self.last_origin = s.origin;
                self.last_external = s.external;
            }
        }
        result
    }
}

#[test]
fn meter_requests_only_supported_timestamp_queries() {
    let other = Features::TEXTURE_COMPRESSION_BC;
    assert_eq!(features(other), Features::empty());
    assert_eq!(
        features(other | Features::TIMESTAMP_QUERY),
        Features::TIMESTAMP_QUERY
    );
}

#[test]
#[ignore = "requires Metal"]
fn gpu_meter() -> Result<(), Box<dyn std::error::Error>> {
    use crate::block_on;
    let adapter = block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let required_features = features(adapter.features());
    eprintln!("{:?} {:?}", adapter.get_info().name, required_features);
    let (device, q) = block_on(adapter.request_device(&DeviceDescriptor {
        required_features,
        ..Default::default()
    }))?;
    if required_features.is_empty() {
        assert!(GpuMeter::new(&device, &q).is_none());
        return Ok(());
    };
    let view = device
        .create_texture(&TextureDescriptor {
            label: None,
            size: Extent3d {
                width: 2048,
                height: 2048,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default());
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(
            "
@vertex fn vs(@builtin(vertex_index) i:u32)->@builtin(position) vec4f {
    return vec4f(vec2f(f32(i&1),f32(i>>1))*4.0-1.0,0,1);
}
@fragment fn fs(@builtin(position) p:vec4f)->@location(0) vec4f{return fract(p*0.001);}"
                .into(),
        ),
    });
    let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: VertexState {
            module: &shader,
            entry_point: None,
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(FragmentState {
            module: &shader,
            entry_point: None,
            compilation_options: Default::default(),
            targets: &[Some(TextureFormat::Rgba8Unorm.into())],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    for (submits, passes) in [(1, 1), (2, 5)] {
        let mut meter = GpuMeter::new(&device, &q).unwrap();
        let mut samples = vec![];
        let mut previous = 0;
        for draw in 1..=60 {
            if let Some(ms) = meter.poll(&device) {
                let origin = meter.last_origin();
                assert!(previous < origin && origin + 1 < draw);
                let expected = if origin.is_multiple_of(2) {
                    Duration::from_micros(origin)
                } else {
                    Duration::ZERO
                };
                assert_eq!(meter.last_external(), expected);
                previous = origin;
                samples.push(ms);
            }
            for part in 0..submits {
                let mut enc = device.create_command_encoder(&Default::default());
                if part == 0 {
                    meter.begin(&mut enc);
                    meter.tag(draw);
                    if draw.is_multiple_of(2) {
                        meter.set_external(Duration::from_micros(draw));
                    }
                }
                for _ in 0..passes {
                    let mut pass = enc.begin_render_pass(&RenderPassDescriptor {
                        timestamp_writes: meter.mark(),
                        color_attachments: &[Some(RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: Operations {
                                load: LoadOp::Clear(Color::RED),
                                store: StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    });
                    pass.set_pipeline(&pipeline);
                    pass.draw(0..3, 0..1);
                }
                q.submit([enc.finish()]);
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        device.poll(PollType::wait_indefinitely())?;
        samples.extend(meter.poll(&device));
        samples.sort_by(f32::total_cmp);
        let n = samples.len();
        assert!(n >= 30, "only {n} samples");
        eprintln!(
            "{submits} submissions × {passes} passes, {n} samples, p50 {:.3} ms p95 {:.3} ms",
            samples[n / 2],
            samples[n * 95 / 100]
        );
        assert!(meter.poll(&device).is_none());
    }
    Ok(())
}
