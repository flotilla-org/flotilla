//! Exercise the public host pipeline helper with real fragments on both sides
//! of the opaque plane. Sun compares forward even when the lens is reversed.
use super::*;
use crate::gpu::{self, Raster, Stage};

#[test]
#[ignore = "requires GPU"]
fn authored_depth_follows_the_lens_except_for_sun() {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )
    .unwrap();
    let (d, q) = crate::block_on(adapter.request_device(&Default::default())).unwrap();
    let shader = gpu::module(
        &d,
        "Depth witness",
        r#"
        @vertex fn face(@builtin(vertex_index) i:u32, @builtin(instance_index) j:u32) -> @builtin(position) vec4f {
            let p = array(vec2f(-1,-1),vec2f(-1,3),vec2f(3,-1));
            return vec4f(p[i],array(0.5,0.25,0.75)[j],1.);
        }
        @fragment fn paint(@builtin(position) p:vec4f) -> @location(0) vec4f {
            if p.z < 0.5 { return vec4f(1,0,0,1); }
            if p.z > 0.5 { return vec4f(0,0,1,1); }
            return vec4f(0,1,0,1);
        }
    "#,
    );
    for reversed in [false, true] {
        for stage in [Stage::World, Stage::Glaze, Stage::Sun(Default::default())] {
            let sun = matches!(stage, Stage::Sun(_));
            let reverse = reversed && !sun;
            let samples = if sun { 1 } else { AA };
            let make = |stage| {
                gpu::draw_with_lens_depth(
                    &d,
                    &shader,
                    "face",
                    Some("paint"),
                    stage,
                    None,
                    &[],
                    Raster::default(),
                    reversed,
                )
            };
            let opaque = make(if sun { stage } else { Stage::World });
            let layer = make(stage);
            let target = target_view(&d, 1, 1, HDR, 1, TextureUsages::COPY_SRC);
            let ms =
                (samples > 1).then(|| target_view(&d, 1, 1, HDR, samples, TextureUsages::empty()));
            let depth = target_view(&d, 1, 1, DEPTH, samples, TextureUsages::empty());
            let mut e = d.create_command_encoder(&Default::default());
            {
                let mut pass = e.begin_render_pass(&RenderPassDescriptor {
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: ms.as_ref().unwrap_or(&target),
                        depth_slice: None,
                        resolve_target: ms.as_ref().map(|_| &target),
                        ops: Operations {
                            load: LoadOp::Clear(Color::BLACK),
                            store: StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                        view: &depth,
                        depth_ops: Some(Operations {
                            load: LoadOp::Clear(if reverse { 0. } else { 1. }),
                            store: StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                pass.set_pipeline(&opaque);
                pass.draw(0..3, 0..1);
                pass.set_pipeline(&layer);
                pass.draw(0..3, 1..2);
                pass.draw(0..3, 2..3);
            }
            let buf = gpu::buffer(&d, "Witness pixel", 8, BufferUsages::MAP_READ);
            e.copy_texture_to_buffer(
                target.texture().as_image_copy(),
                TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: Default::default(),
                },
                Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
            q.submit([e.finish()]);
            buf.slice(..).map_async(MapMode::Read, |r| r.unwrap());
            d.poll(PollType::wait_indefinitely()).unwrap();
            let pixel = buf.slice(..).get_mapped_range().unwrap();
            let expected: [u16; 4] = if reverse {
                [0, 0, 0x3c00, 0x3c00]
            } else {
                [0x3c00, 0, 0, 0x3c00]
            };
            assert_eq!(
                &*pixel,
                bytemuck::bytes_of(&expected),
                "{stage:?} reversed={reversed}"
            );
        }
    }
}

#[test]
#[ignore = "requires GPU"]
fn cutout_sun_discards_only_the_hole() {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )
    .unwrap();
    let (d, q) = crate::block_on(adapter.request_device(&Default::default())).unwrap();
    let shader = gpu::module(
        &d,
        "Leaf witness",
        r#"
        @vertex fn face(@builtin(vertex_index) i:u32)->@builtin(position) vec4f {
            return vec4f(array(vec2f(-1,-1),vec2f(-1,3),vec2f(3,-1))[i],0.25,1.);
        }
        @fragment fn mask(@builtin(position) p:vec4f) {
            if p.x < 1. { discard; }
        }
    "#,
    );
    let pipeline = gpu::sun_cutout(&d, &shader, "face", "mask", None, &[], Default::default());
    let depth = target_view(&d, 2, 1, DEPTH, 1, TextureUsages::COPY_SRC);
    let mut e = d.create_command_encoder(&Default::default());
    {
        let mut pass = e.begin_render_pass(&RenderPassDescriptor {
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(1.),
                    store: StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.draw(0..3, 0..1);
    }
    let buf = gpu::buffer(&d, "Leaf depth", 8, BufferUsages::MAP_READ);
    let mut from = depth.texture().as_image_copy();
    from.aspect = TextureAspect::DepthOnly;
    e.copy_texture_to_buffer(
        from,
        TexelCopyBufferInfo {
            buffer: &buf,
            layout: Default::default(),
        },
        depth.texture().size(),
    );
    q.submit([e.finish()]);
    buf.slice(..).map_async(MapMode::Read, |r| r.unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    let result = buf.slice(..).get_mapped_range().unwrap();
    assert_eq!(&*result, bytemuck::bytes_of(&[1f32, 0.25]));
}
