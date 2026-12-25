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

const SLOTS: usize = 6;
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
    deferred: Option<(u32, Instant)>,
}

/// Raw device timestamps from one accepted measurement. Only compare
/// intervals from the same queue. Ticks have no host clock epoch.
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuSpan {
    pub origin: u64,
    pub start: u64,
    pub end: u64,
    pub period_ns: f32,
}

#[derive(Default)]
struct Expired {
    samples: [(GpuSpan, Duration); SLOTS],
    len: usize,
}

impl Expired {
    fn divert(&mut self, span: GpuSpan, age: Duration) -> bool {
        if age <= MAX_AGE {
            return false;
        }
        self.samples[self.len] = (span, age);
        self.len += 1;
        true
    }
}

pub struct GpuMeter {
    slots: [Slot; SLOTS],
    completed: [GpuSpan; SLOTS],
    ready: usize,
    expired: Expired,
    defer: bool,
    active: Option<usize>,
    count: u32,
    period: f32,
    started: Instant,
    last: Option<Instant>,
    span: Option<GpuSpan>,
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
                deferred: None,
            }),
            completed: Default::default(),
            ready: 0,
            expired: Expired::default(),
            defer: false,
            active: None,
            count: 0,
            period,
            started: Instant::now(),
            last: None,
            span: None,
            last_external: Duration::ZERO,
        })
    }

    // On Metal an early resolve can return the previous fragment end.
    // Use completion of the intervening submission as a nonblocking fence.
    // Sparse compute-only callers keep the lower-latency path.
    pub(crate) fn for_render(device: &Device, queue: &Queue) -> Option<Self> {
        let mut meter = Self::new(device, queue)?;
        meter.defer = device.adapter_info().backend == Backend::Metal;
        Some(meter)
    }

    /// Resolve an earlier group and reserve a separate slot for the new one.
    /// Always submit this encoder, even when no new passes will be measured.
    pub fn begin(&mut self, encoder: &mut CommandEncoder) {
        let next = self
            .active
            .take()
            .filter(|_| self.count > 0)
            .map(|i| (i, self.count, self.started));
        if let Some((i, n, started)) = next {
            let slot = &mut self.slots[i];
            slot.deferred = Some((n, started));
            if self.defer {
                let status = slot.status.clone();
                encoder.on_submitted_work_done(move || status.store(READY, Ordering::Release));
            }
        }
        for s in &mut self.slots {
            let Some((n, started)) = s.deferred else {
                continue;
            };
            if self.defer && s.status.swap(PENDING, Ordering::Acquire) != READY {
                continue;
            }
            s.deferred = None;
            encoder.resolve_query_set(&s.queries, 0..n, &s.resolve, 0);
            encoder.copy_buffer_to_buffer(&s.resolve, 0, &s.read, 0, 8);
            encoder.copy_buffer_to_buffer(&s.resolve, u64::from(n - 1) * 8, &s.read, 8, 8);
            let status = s.status.clone();
            s.sent = Some(started);
            encoder.map_buffer_on_submit(&s.read, MapMode::Read, ..16, move |r| {
                status.store(if r.is_ok() { READY } else { FAILED }, Ordering::Release)
            });
        }
        self.started = Instant::now();
        self.count = 0;
        self.active = self
            .slots
            .iter()
            .position(|s| s.sent.is_none() && s.deferred.is_none());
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

    /// Identify the active interval after begin and before the next begin.
    pub fn tag(&mut self, origin: u64) {
        if let Some(i) = self.active {
            self.slots[i].origin = origin;
        }
    }

    pub(crate) fn last_origin(&self) -> u64 {
        self.span.map_or(0, |span| span.origin)
    }

    /// Most recent accepted interval. May be unchanged across polls.
    pub fn last_span(&self) -> Option<GpuSpan> {
        self.span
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

    /// Fresh intervals completed by the last poll in slot order, including
    /// those superseded for feedback. Copy them before polling again.
    pub fn completed(&self) -> &[GpuSpan] {
        &self.completed[..self.ready]
    }

    /// Valid intervals from the last poll that arrived too late for feedback.
    /// Age runs from group start to poll, independently of device timestamps.
    pub fn expired(&self) -> &[(GpuSpan, Duration)] {
        &self.expired.samples[..self.expired.len]
    }

    /// Return the newest fresh measurement in milliseconds, without waiting.
    pub fn poll(&mut self, device: &Device) -> Option<f32> {
        self.ready = 0;
        self.expired.len = 0;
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
            let ticks = s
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
                    Some((start, end))
                });
            s.read.unmap();
            let Some((start, end)) = ticks else { continue };
            let ms = (end - start) as f32 * self.period / 1e6;
            if ms > 0. && ms <= MAX_AGE.as_millis() as f32 {
                let interval = GpuSpan {
                    origin: s.origin,
                    start,
                    end,
                    period_ns: self.period,
                };
                if self.expired.divert(interval, sent.elapsed()) {
                    continue;
                }
                self.completed[self.ready] = interval;
                self.ready += 1;
                if Some(sent) > self.last {
                    result = Some(ms);
                    self.last = Some(sent);
                    self.span = Some(interval);
                    self.last_external = s.external;
                }
            }
        }
        result
    }
}

#[test]
fn only_expired_groups_leave_the_feedback_path() {
    let mut expired = Expired::default();
    let span = GpuSpan {
        origin: 7,
        ..Default::default()
    };
    assert!(!expired.divert(span, MAX_AGE));
    assert_eq!(expired.len, 0);
    let late = MAX_AGE + Duration::from_nanos(1);
    assert!(expired.divert(span, late));
    assert_eq!(expired.len, 1);
    assert_eq!(expired.samples[0].0.origin, 7);
    assert_eq!(expired.samples[0].1, late);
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
        let mut meter = GpuMeter::for_render(&device, &q).unwrap();
        let mut samples = vec![];
        let mut previous = 0;
        for draw in 1..=60 {
            if let Some(ms) = meter.poll(&device) {
                let origin = meter.last_origin();
                assert!(meter.completed().iter().any(|s| s.origin == origin));
                if meter.defer {
                    assert!(origin + 2 < draw);
                }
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

        // Advance the age of outstanding draws without a wall-clock sleep.
        let feedback = (meter.last_origin(), meter.last_external());
        meter.started -= MAX_AGE;
        for slot in &mut meter.slots {
            if let Some((_, started)) = &mut slot.deferred {
                *started -= MAX_AGE;
            }
        }
        let last = meter.active.unwrap();
        for step in 0..=usize::from(meter.defer) {
            let mut encoder = device.create_command_encoder(&Default::default());
            meter.begin(&mut encoder);
            if meter.defer && step == 0 {
                // Encoding a second lens before submitting the first must
                // neither resolve nor reuse the outstanding slot.
                let mut second = device.create_command_encoder(&Default::default());
                meter.begin(&mut second);
                assert_ne!(meter.active, Some(last));
                assert!(meter.slots[last].deferred.is_some());
                assert!(meter.slots[last].sent.is_none());
                q.submit([encoder.finish(), second.finish()]);
            } else {
                q.submit([encoder.finish()]);
            }
            device.poll(PollType::wait_indefinitely())?;
        }
        assert!(meter.poll(&device).is_none());
        assert!(meter.completed().is_empty());
        assert_eq!((meter.last_origin(), meter.last_external()), feedback);
        assert!(meter
            .expired()
            .iter()
            .any(|(span, age)| span.origin == 60 && *age > MAX_AGE));
        assert!(meter.poll(&device).is_none());
        assert!(meter.expired().is_empty());
    }
    Ok(())
}
