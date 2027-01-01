use super::*;

/// A dark backdrop and an emissive triangle. No ocean, animation or scene uniforms.
#[test]
#[ignore = "requires Metal"]
fn dry_lens() {
    use crate::{block_on, Camera, Composition, Mesh, Renderer, RendererOptions, Sun, ViewRole};
    use glam::Vec3;
    let adapter = block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )
    .unwrap();
    let (d, q) = block_on(adapter.request_device(&Default::default())).unwrap();
    let format = TextureFormat::Rgba8UnormSrgb;
    let settings = HdrSettings::new(&d);
    let mut optics = HdrOptics::new(&d, &settings);
    let mut mesh = Mesh::default();
    for (x, y) in [(-0.2, -0.2), (0., 0.2), (0.2, -0.2)] {
        let i = mesh.vertex(Vec3::new(x, y, 2.), -Vec3::Z, Vec3::ONE, 0.4, 15., 0.);
        mesh.geometry.indices.push(i);
    }
    for (x, y) in [(-9., -9.), (0., 9.), (9., -9.)] {
        let i = mesh.vertex(
            Vec3::new(x, y, 3.),
            -Vec3::Z,
            Vec3::splat(0.02),
            0.8,
            0.,
            0.,
        );
        mesh.geometry.indices.push(i);
    }
    let sun = Sun {
        direction: Vec3::Y,
        time: 1.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let layout = Composition::Single {
        camera: Camera {
            eye: Vec3::ZERO,
            target: Vec3::Z,
            fov_y: 0.9,
        },
        original: false,
    };
    let pixels = capture(&d, &q, format);
    let renderer = |dither| {
        Renderer::with_options(
            &d,
            format,
            RendererOptions {
                host_halo: true,
                dither,
                ..Default::default()
            },
        )
    };
    let mut draw = |r: &mut Renderer| {
        pixels(&mut |e, target, size| {
            r.compose_layered(
                &d,
                &q,
                e,
                target,
                size,
                Some((&mesh, sun)),
                layout,
                ViewRole::Primary,
                &mut [&mut optics],
            );
        })
    };
    let mut r = renderer(false);
    let baseline = draw(&mut r);
    let sum = |p: &[u8]| p.iter().map(|&v| u64::from(v)).sum::<u64>();
    settings.update(&q, 0.25, 0., 0.);
    assert!(sum(&draw(&mut r)) < sum(&baseline));
    settings.update(&q, 1., 0., 1.);
    assert!(sum(&draw(&mut r)) < sum(&baseline));
    settings.update(&q, 0.04, 0., 0.);
    let sharp = draw(&mut r);
    settings.update(&q, 0.04, 0.5, 0.);
    let bloom = draw(&mut r);
    // Light spreads outwards, taking intensity from the point source.
    let center = (32 * 128 + 64) * 4;
    assert!(bloom[center] < sharp[center]);
    assert!(bloom[center + 12 * 4] > sharp[center + 12 * 4]);
    settings.update(&q, 1., 0., 0.);
    assert!(draw(&mut r) == baseline);
    let dithered = draw(&mut renderer(true));
    assert!(dithered != baseline);
    // Allow a second code step for the approximate inverse sRGB slope near black.
    assert!(dithered
        .iter()
        .zip(baseline)
        .all(|(a, b)| a.abs_diff(b) <= 2));
}

type Draw<'a> = dyn FnMut(&mut CommandEncoder, &TextureView, [u32; 2]) + 'a;

fn capture<'a>(
    d: &'a Device,
    q: &'a Queue,
    format: TextureFormat,
) -> impl Fn(&mut Draw<'_>) -> Vec<u8> + 'a {
    let size = Extent3d {
        width: 128,
        height: 65,
        depth_or_array_layers: 1,
    };
    let target = d.create_texture(&TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(size.width * size.height * 4),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    move |draw| {
        let mut e = d.create_command_encoder(&Default::default());
        draw(
            &mut e,
            &target.create_view(&Default::default()),
            [size.width, size.height],
        );
        e.copy_texture_to_buffer(
            target.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &read,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(size.width * 4),
                    ..Default::default()
                },
            },
            size,
        );
        q.submit([e.finish()]);
        read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        d.poll(PollType::wait_indefinitely()).unwrap();
        let pixels = read.slice(..).get_mapped_range().unwrap().to_vec();
        read.unmap();
        pixels
    }
}

#[test]
#[ignore = "requires Metal"]
fn light_colors_on_held_surfaces() {
    use crate::{
        block_on, Camera, Composition, LightColors, Mesh, Renderer, RendererStartup, Sky, Sun,
        SurfaceRequirements,
    };
    use glam::Vec3;
    let adapter = block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )
    .unwrap();
    let (d, q) = block_on(adapter.request_device(&Default::default())).unwrap();
    let format = TextureFormat::Rgba8UnormSrgb;
    let pixels = capture(&d, &q, format);
    let mut startup = RendererStartup::default();
    startup.options.light_colors.direct = [0., 0., 1.];
    let mut r = startup.build_with_rigid_surface(&d, format);
    assert_eq!(r.light_colors.direct, [0., 0., 1.]);
    let mut mesh = Mesh::default();
    let center = Vec3::new(0., -7., 2.);
    // Reflect the rim toward the camera.
    let normal = (Vec3::new(1., 0.5, -0.2).normalize() - Vec3::Z).normalize();
    for (x, y) in [(-1., -0.8), (0., 0.8), (1., -0.8)] {
        let i = mesh.vertex(
            center + Vec3::new(x, y, 0.),
            normal,
            Vec3::splat(0.35),
            0.48,
            0.,
            0.,
        );
        mesh.geometry.indices.push(i);
    }
    let sun = Sun {
        direction: Vec3::new(0.1, 0.6, -0.8).normalize(),
        time: 1.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let layout = Composition::Single {
        camera: Camera {
            eye: center - 2. * Vec3::Z,
            target: center,
            fov_y: 0.9,
        },
        original: false,
    };
    let draw = |r: &mut Renderer| {
        pixels(&mut |e, target, size| {
            r.compose(&d, &q, e, target, size, None, layout);
        })
    };
    // Display negative inverse clip W with contouring disabled. Otherwise a
    // rigid shader returning zero alpha could match the developed image.
    struct Depth(RenderPipeline);
    impl Layer for Depth {
        fn resolver(&mut self) -> Option<&mut dyn Resolve> {
            Some(self)
        }
    }

    impl Resolve for Depth {
        fn resolve(
            &mut self,
            lens: &Lens<'_>,
            e: &mut LayerEncoder<'_>,
            source: &TextureView,
            target: &TextureView,
        ) {
            let group = lens.device.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &self.0.get_bind_group_layout(0),
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(source),
                }],
            });
            let mut pass = e.draw("Depth", target, Some(Color::BLACK));
            pass.set_pipeline(&self.0);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
    let module = d.create_shader_module(ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(
            r#"
        @group(0) @binding(0) var hdr: texture_2d<f32>;
        @vertex fn vs(@builtin(vertex_index) i:u32) -> @builtin(position) vec4f {
            return vec4f(array(vec2f(-1,-1), vec2f(-1,3), vec2f(3,-1))[i],0,1);
        }
        @fragment fn fs(@builtin(position) p:vec4f) -> @location(0) vec4f {
            let w = -textureLoad(hdr,vec2i(p.xy),0).a;
            return vec4f(vec3f(select(0.,1.,abs(w-0.5)<0.001)),1.);
        }
    "#
            .into(),
        ),
    });
    let mut depth = Depth(d.create_render_pipeline(&RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: VertexState {
            module: &module,
            entry_point: None,
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(FragmentState {
            module: &module,
            entry_point: None,
            targets: &[Some(LAYER_FORMATS.color.into())],
            compilation_options: Default::default(),
        }),
        depth_stencil: None,
        multisample: Default::default(),
        primitive: Default::default(),
        cache: None,
        multiview_mask: None,
    }));
    let mut dry = None;
    for sky in [Sky::Clear, Sky::Submerged] {
        mesh.environment.sky = sky;
        let mut e = d.create_command_encoder(&Default::default());
        r.prepare(&d, &q, &mut e, &mesh, sun);
        q.submit([e.finish()]);
        let mut full = None;
        for surface in [SurfaceRequirements::Full, SurfaceRequirements::Rigid] {
            assert_eq!(r.select_surface(surface), surface);
            r.light_colors = LightColors::default();
            let baseline = draw(&mut r);
            if let Some(reference) = &full {
                assert!(&baseline == reference);
            }
            let hits = r.resolved_reuses();
            assert!(draw(&mut r) == baseline);
            assert_eq!(r.resolved_reuses(), hits + 1);
            for i in 0..4 {
                let mut light = LightColors::default();
                *[
                    &mut light.direct,
                    &mut light.ground,
                    &mut light.sky,
                    &mut light.rim,
                ][i] = [0.; 3];
                r.light_colors = light;
                let hits = r.resolved_reuses();
                assert!(draw(&mut r) != baseline, "{sky:?} {surface:?} channel {i}");
                assert_eq!(r.resolved_reuses(), hits);
                r.light_colors = LightColors::default();
                assert!(draw(&mut r) == baseline);
            }
            let mask = pixels(&mut |e, target, size| {
                r.compose_layered(
                    &d,
                    &q,
                    e,
                    target,
                    size,
                    None,
                    layout,
                    crate::ViewRole::Primary,
                    &mut [&mut depth],
                );
            });
            assert_eq!(mask[(32 * 128 + 64) * 4] > 100, sky == Sky::Submerged);
            full = Some(baseline);
        }
        if sky == Sky::Clear {
            dry = full;
        } else {
            assert!(dry != full);
        }
    }
    assert_eq!(r.prepare_count(), 2);
}
