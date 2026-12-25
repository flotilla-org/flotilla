//! Metal render target for Jackstay. See the ambient transport study.
use super::*;
use crate::metal_target::output;
use jackstay::{
    model::PixelFormat,
    native::macos::{IoSurface, MacosCapturedFrame},
};
pub struct Finish(ComputePipeline);
impl Finish {
    pub fn new(device: &Device) -> Self {
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("Ambient scrim"),
            source: ShaderSource::Wgsl(
                r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var dst: texture_storage_2d<rgba8unorm,write>;
@compute @workgroup_size(8,8)
fn main(@builtin(global_invocation_id) id:vec3u) {
    if any(id.xy >= textureDimensions(dst)) { return; }
    let rgb=vec3u(round(textureLoad(src,id.xy,0).rgb*255.0));
    textureStore(dst,id.xy,vec4f(vec3f(vec3u(6,12,20)+rgb/3u)/255.0,1.0));
}"#
                .into(),
            ),
        });
        Self(device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &shader,
            entry_point: None,
            compilation_options: Default::default(),
            cache: None,
        }))
    }
    pub fn render(&self, shot: &mut Shot, index: u32) -> Result<MacosCapturedFrame> {
        // Jackstay stages asynchronously on another queue. Each handoff owns
        // fresh storage so the next render cannot overwrite an in-flight blit.
        let surface = IoSurface::allocate(WIDTH, HEIGHT, PixelFormat::Rgba8Unorm)?;
        let dst = output(&shot.device, &surface)?;
        self.submit(shot, index, &dst)?;
        shot.device.poll(PollType::wait_indefinitely())?;
        Ok(MacosCapturedFrame { surface })
    }
    pub fn submit(&self, shot: &mut Shot, index: u32, dst: &Texture) -> Result<SubmissionIndex> {
        let mut encoder = shot.encode(index)?;
        let view = shot.target.create_view(&TextureViewDescriptor {
            format: Some(TextureFormat::Rgba8Unorm),
            usage: Some(TextureUsages::TEXTURE_BINDING),
            ..Default::default()
        });
        let group = shot.device.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &self.0.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&dst.create_view(&Default::default())),
                },
            ],
        });
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.0);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(WIDTH.div_ceil(8), HEIGHT.div_ceil(8), 1);
        }
        shot.queue
            .submit([encoder.finish()])
            .ok_or_else(|| "missing output submission".into())
    }
}

pub fn compare() -> Result<()> {
    use jackstay::{
        acquisition::arena::{AcquireOutcome, ArenaConfig, PublishOutcome},
        model::ColorSpace,
        native::{
            NativeStreamParams,
            arena::NativeArenaProducer,
            macos::{ConsumerFence, MacosFrameBackend, MetalContext, SharedEventHandle},
        },
    };
    let mut writer = NativeArenaProducer::new(
        MacosFrameBackend::new()?,
        NativeStreamParams {
            width: WIDTH,
            height: HEIGHT,
            pixel_format: PixelFormat::Rgba8Unorm,
            color_space: ColorSpace::Srgb,
            modifier: 0,
        },
        ArenaConfig {
            resource_capacity: 6,
            retained_history: 2,
            producer_reserve: 2,
            payload_capacity: 0,
            memory_budget: 64 << 20,
            max_incarnations: 4,
            drain_timeout: std::time::Duration::from_secs(2),
        },
    )?;
    let reader = writer.attach(2)?.into_consumer()?;
    let metal = MetalContext::new()?;
    let mut c = Shot::new()?;
    let direct = Finish::new(&c.device);
    let mut targets = metal_target::Targets::new(&c.device, &c.queue);
    let mut held = None;
    let mut cursor = 0;
    let mut a = Shot::new()?;
    let mut b = Shot::new()?;
    let finish = Finish::new(&b.device);
    let sample = |frame: &jackstay::acquisition::arena::FrameLease| -> Result<Vec<u8>> {
        let native = frame.native_resources::<IoSurface, SharedEventHandle>()?;
        let fence = ConsumerFence::from_handle(&metal, native.sync_handle)?;
        Ok(fence.sample_offscreen(
            &metal,
            native.surface,
            frame.descriptor().fence_value,
            WIDTH,
            HEIGHT,
        )?)
    };
    let writer = std::sync::Arc::new(std::sync::Mutex::new(writer));
    for index in [
        0,
        1,
        36,
        72,
        108,
        143,
        FRAMES / 4,
        FRAMES / 2,
        3 * FRAMES / 4,
        FRAMES - 1,
    ] {
        let cpu = a.frame(index)?;
        let out = finish.render(&mut b, index)?;
        let mut gpu = vec![0; BYTES];
        out.surface.read_pixels(&mut gpu)?;
        let max = cpu
            .iter()
            .zip(&gpu)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        // SAFETY: full-frame RGBA8 writes submitted to the same device queue.
        let result = unsafe {
            targets.publish(
                &mut writer.lock().unwrap(),
                jackstay::model::host_time_ns(),
                |dst| direct.submit(&mut c, index, dst).map(|_| ()),
            )?
        };
        let AcquireOutcome::Frame(frame) = reader.acquire_latest(cursor)? else {
            return Err("missing direct frame".into());
        };
        let PublishOutcome::Published { cursor: next } = result else {
            return Err("unexpected drop".into());
        };
        cursor = next;
        let sent = sample(&frame)?;
        let delta = cpu
            .iter()
            .zip(&sent)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        if held.is_none() {
            held = Some((frame, sent));
        } else {
            drop(frame);
        }
        // SAFETY: same renderer, but publication waits outside the mutex.
        unsafe {
            targets.publish_completed(&writer, jackstay::model::host_time_ns(), |dst| {
                direct.submit(&mut c, index, dst).map(|_| ())
            })?;
        }
        let AcquireOutcome::Frame(completed) = reader.acquire_latest(cursor)? else {
            return Err("missing completed frame".into());
        };
        cursor = completed.descriptor().cursor;
        let resources = completed.native_resources::<IoSurface, SharedEventHandle>()?;
        if ConsumerFence::from_handle(&metal, resources.sync_handle)?.signaled_value()
            < completed.descriptor().fence_value
        {
            return Err("announced an unsignaled frame".into());
        }
        let ready = sample(&completed)?;
        let diff = cpu
            .iter()
            .zip(&ready)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        println!("frame {index} staged {max} direct {delta} signaled {diff}");
        if max > 1 || delta > 1 || diff > 1 {
            return Err("pixel mismatch".into());
        }
    }
    // The first lease is still live. Both new frames must survive, with their
    // own pixels and timestamps, even when the reader waits for the pair.
    let mut pipeline = jackstay::native::macos::RenderPipeline::new(writer.clone())?;
    for pair in [[0, 36], [143, FRAMES - 1], [600, 300]] {
        for index in pair {
            // SAFETY: same device and queue through drain, full-frame writes.
            if !unsafe {
                targets.enqueue(&mut pipeline, index as u64 + 1, |dst| {
                    direct.submit(&mut c, index, dst).map(|_| ())
                })?
            } {
                return Err("pair submission dropped".into());
            }
        }
        pipeline.drain()?;
        for index in pair {
            cursor += 1;
            let AcquireOutcome::Frame(frame) = reader.acquire_exact(cursor)? else {
                return Err("lost paired frame".into());
            };
            let native = frame.native_resources::<IoSurface, SharedEventHandle>()?;
            if ConsumerFence::from_handle(&metal, native.sync_handle)?.signaled_value()
                < frame.descriptor().fence_value
                || frame.descriptor().timestamp_ns != index as u64 + 1
                || sample(&frame)? != a.frame(index)?
            {
                return Err("pair readiness, order or pixels changed".into());
            }
        }
        println!("queued pair {pair:?} exact");
    }
    drop(pipeline);
    let mut writer = std::sync::Arc::into_inner(writer)
        .unwrap()
        .into_inner()
        .unwrap();
    // A different device and queue, no Loom pipeline or compute finish.
    // Exercise the ordinary render-pass contract in the same active pool.
    let mut paint = metal_target::Targets::render_attachments(&a.device, &a.queue);
    let clear = |dst: &Texture| -> Result<()> {
        let view = dst.create_view(&Default::default());
        let mut encoder = a.device.create_command_encoder(&Default::default());
        drop(encoder.begin_render_pass(&RenderPassDescriptor {
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::GREEN),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
        a.queue
            .submit([encoder.finish()])
            .ok_or("missing clear submission")?;
        Ok(())
    };
    // SAFETY: the pass clears the entire RGBA8 attachment and retains no view.
    unsafe {
        paint.publish(&mut writer, jackstay::model::host_time_ns(), clear)?;
    }
    let AcquireOutcome::Frame(green) = reader.acquire_latest(cursor)? else {
        return Err("missing render-pass frame".into());
    };
    if !sample(&green)?
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| *p == [0, 255, 0, 255])
    {
        return Err("attachment mismatch".into());
    }
    let cursor = green.descriptor().cursor;
    drop(green);
    // Switch back to Jackstay's own copy queue while the first frame remains leased.
    let expected = a.frame(0)?;
    writer.publish(&finish.render(&mut b, 0)?, jackstay::model::host_time_ns())?;
    let AcquireOutcome::Frame(staged) = reader.acquire_latest(cursor)? else {
        return Err("missing copy after direct".into());
    };
    if sample(&staged)? != expected {
        return Err("copy after direct mismatch".into());
    }
    let (first, pixels) = held.unwrap();
    if pixels != sample(&first)? {
        return Err("writer overwrote a held frame".into());
    }
    Ok(())
}
