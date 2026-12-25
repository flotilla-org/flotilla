#![cfg(target_os = "macos")]

mod metal_target;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use jackstay::{
    acquisition::arena::{AcquireOutcome, ArenaConfig},
    model::{ColorSpace, PixelFormat},
    native::{
        NativeStreamParams,
        arena::NativeArenaProducer,
        macos::{ConsumerFence, IoSurface, MacosFrameBackend, MetalContext, RenderPipeline, SharedEventHandle},
    },
};
use wgpu::{Color, Instance, LoadOp, Operations, RenderPassColorAttachment, RenderPassDescriptor, StoreOp};

#[test]
fn two_ordered_metal_writes() -> Result<(), Box<dyn std::error::Error>> {
    check_pair(false, Mode::Pipeline)
}

#[test]
fn two_ordered_compute_writes() -> Result<(), Box<dyn std::error::Error>> {
    check_pair(true, Mode::Pipeline)
}

#[test]
fn completed_before_publication() -> Result<(), Box<dyn std::error::Error>> {
    check_pair(false, Mode::Completed)
}

#[test]
fn budgeted_early_publication_with_consumer_fence() -> Result<(), Box<dyn std::error::Error>> {
    check_pair(true, Mode::Early)
}

enum Mode {
    Pipeline,
    Completed,
    Early,
}

fn check_pair(compute: bool, mode: Mode) -> Result<(), Box<dyn std::error::Error>> {
    let adapter = pollster::block_on(Instance::default().request_adapter(&Default::default()))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let mut targets = if compute {
        metal_target::Targets::new(&device, &queue)
    } else {
        metal_target::Targets::render_attachments(&device, &queue)
    };
    let mut writer = NativeArenaProducer::new(
        MacosFrameBackend::new()?,
        NativeStreamParams {
            width: 16,
            height: 16,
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
            max_incarnations: 1,
            drain_timeout: Duration::from_secs(2),
        },
    )?;
    let reader = writer.attach(1)?.into_consumer()?;
    let metal = MetalContext::new()?;
    let writer = Arc::new(Mutex::new(writer));
    let mut pipeline = matches!(mode, Mode::Pipeline)
        .then(|| RenderPipeline::new(writer.clone()))
        .transpose()?;
    let mut budget = matches!(mode, Mode::Early).then(|| metal_target::Budget::new(std::num::NonZeroUsize::MIN));
    for (stamp, color) in [(101, Color::GREEN), (102, Color::WHITE)] {
        let kernel = compute.then(|| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(
                    format!(
                        r#"
                    @group(0) @binding(0) var output: texture_storage_2d<rgba8unorm, write>;
                    @compute @workgroup_size(8, 8)
                    fn main(@builtin(global_invocation_id) p: vec3u) {{
                        textureStore(output, p.xy, vec4f(f32(p.x)/15., f32(p.y)/15., {}., 1.));
                    }}"#,
                        stamp - 101
                    )
                    .into(),
                ),
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        if let Some(limit) = &mut budget {
            limit.admit(&device, Duration::from_secs(5))?;
        }
        let encode = |target: &wgpu::Texture| -> Result<(), Box<dyn std::error::Error>> {
            let view = target.create_view(&Default::default());
            let mut encoder = device.create_command_encoder(&Default::default());
            if let Some(kernel) = &kernel {
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &kernel.get_bind_group_layout(0),
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    }],
                });
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(kernel);
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups(2, 2, 1);
            } else {
                drop(encoder.begin_render_pass(&RenderPassDescriptor {
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(color),
                            store: StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                }));
            }
            let index = queue.submit([encoder.finish()]).ok_or("no submission")?;
            if let Some(limit) = &mut budget {
                limit.submitted(index);
            }
            Ok(())
        };
        // SAFETY: each path submits every pixel on the sole queue and drops the view.
        unsafe {
            match mode {
                Mode::Pipeline => assert!(targets.enqueue(pipeline.as_mut().unwrap(), stamp, encode)?),
                Mode::Completed => {
                    targets.publish_completed(&writer, stamp, encode)?;
                }
                Mode::Early => {
                    targets.publish(&mut writer.lock().unwrap(), stamp, encode)?;
                }
            }
        }
    }
    if let Some(pipeline) = &mut pipeline {
        pipeline.drain()?;
    }
    for (cursor, pixel) in [(1, [0, 255, 0, 255]), (2, [255; 4])] {
        let AcquireOutcome::Frame(frame) = reader.acquire_exact(cursor)? else {
            panic!("missing frame {cursor}")
        };
        let native = frame.native_resources::<IoSurface, SharedEventHandle>()?;
        let fence = ConsumerFence::from_handle(&metal, native.sync_handle)?;
        let d = frame.descriptor();
        assert_eq!(d.timestamp_ns, 100 + cursor);
        if matches!(mode, Mode::Early) {
            assert!(fence.wait(d.fence_value, 5000));
        }
        assert!(fence.signaled_value() >= d.fence_value);
        let actual = fence.sample_offscreen(&metal, native.surface, d.fence_value, 16, 16)?;
        if compute {
            assert_eq!(actual.len(), 16 * 16 * 4);
            for (i, &rgba) in actual.as_chunks::<4>().0.iter().enumerate() {
                let expected = [
                    (i % 16 * 17) as u8,
                    (i / 16 * 17) as u8,
                    if cursor == 1 { 0 } else { 255 },
                    255,
                ];
                assert_eq!(rgba, expected, "cursor {cursor} at pixel {i}");
            }
        } else {
            assert_eq!(actual, pixel.repeat(16 * 16));
        }
    }
    drop(reader);
    drop(pipeline);
    let mut writer = writer.lock().unwrap();
    writer.stop();
    assert!(writer.poll_shutdown_ready()?);
    Ok(())
}
