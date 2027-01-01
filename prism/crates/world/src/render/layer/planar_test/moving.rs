//! One actor, observed on a vehicle flank and in stock shallow water.
//! Both cameras sample the same pose before the next queue write.
use super::*;
use crate::FacingPair;

#[test]
#[ignore = "requires Metal"]
fn moving_custom_flank() {
    use wgpu::util::DeviceExt;

    struct Panel {
        device: Device,
        pipeline: RenderPipeline,
        water: RenderPipeline,
        vertices: Buffer,
        active: bool,
        omit: Option<PlanarCapture>,
    }
    impl Layer for Panel {
        fn casts_facing(&self) -> bool {
            self.active
        }

        fn planar(&self, lens: &Lens<'_>, capture: PlanarCapture, pass: &mut RenderPass<'_>) {
            if self.active && self.omit != Some(capture) {
                cast_water(&self.water, &self.vertices, lens, capture, pass);
            }
        }

        fn facing(&self, capture: FacingCapture, pass: &mut RenderPass<'_>) {
            if capture.pair != 0 || capture.lane != 1 {
                return;
            }
            let buffer = self.device.create_buffer_init(&util::BufferInitDescriptor {
                label: Some("flank projection"),
                contents: bytemuck::cast_slice(&capture.view_projection.to_cols_array()),
                usage: BufferUsages::VERTEX,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_vertex_buffer(0, self.vertices.slice(..));
            pass.set_vertex_buffer(1, buffer.slice(..));
            pass.draw(0..4, 0..1);
        }
    }

    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )
    .unwrap();
    let (d, q) = crate::block_on(adapter.request_device(&Default::default())).unwrap();
    let shader = d.create_shader_module(ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(
            r#"
            @vertex fn vs(@location(0) p: vec3f, @location(1) a: vec4f, @location(2) b: vec4f,
                          @location(3) c: vec4f, @location(4) d: vec4f) -> @builtin(position) vec4f {
                return mat4x4f(a,b,c,d) * vec4f(p,1);
            }
            @fragment fn fs(@builtin(position) p: vec4f) -> @location(0) vec4f {
                return vec4f(32, 0, 0, 4*(1-p.z));
            }
        "#
            .into(),
        ),
    });
    let flank_pipeline = d.create_render_pipeline(&RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: VertexState {
            module: &shader,
            entry_point: None,
            buffers: &[Some(position_layout()), Some(VertexBufferLayout {
                array_stride: 64,
                step_mode: VertexStepMode::Instance,
                attributes: &vertex_attr_array![1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4],
            })],
            compilation_options: Default::default(),
        },
        fragment: Some(FragmentState {
            module: &shader,
            entry_point: None,
            targets: &[Some(HDR.into())],
            compilation_options: Default::default(),
        }),
        depth_stencil: Some(DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    let level = -0.65;
    let crest = 0.125;
    let mut mesh = Mesh {
        environment: crate::Environment {
            shallow: Some(crate::ShallowWater { level, crest }),
            ..Default::default()
        },
        ..Default::default()
    };
    mesh.pairs.push(FacingPair {
        centers: [[0., 0., 0., 1.], [0., 0., 4., 1.]],
        lateral: [0., 0., 1., 1.],
        ..Default::default()
    });
    for (x, y) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
        mesh.vertex(
            glam::vec3(x, y, 0.),
            Vec3::Z,
            Vec3::splat(0.15),
            0.1,
            0.,
            21.,
        );
    }
    mesh.geometry.indices.extend([0, 1, 2, 0, 2, 3]);
    for (x, z) in [(-6., 0.), (-6., 8.), (6., 8.), (6., 0.)] {
        mesh.vertex(Vec3::new(x, level, z), Vec3::Y, Vec3::ZERO, 0., 0., 1.);
    }
    mesh.geometry.indices.extend([4, 5, 6, 6, 7, 4]);
    mesh.water_indices = 6..12;
    let sun = crate::Sun {
        direction: Vec3::new(-0.5, 0.8, 0.1).normalize(),
        time: 1.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let layout = Composition::Single {
        camera: Camera {
            eye: 2. * Vec3::Z,
            target: Vec3::ZERO,
            fov_y: 0.5,
        },
        original: false,
    };
    let water = Composition::Single {
        camera: Camera {
            eye: Vec3::new(0., 1.5, 0.2),
            target: Vec3::new(0., level, 3.5),
            fov_y: 0.9,
        },
        original: false,
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let target = target_view(&d, 128, 64, format, 1, TextureUsages::COPY_SRC);
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size: 128 * 64 * 4,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    for depth in [DepthPolicy::Forward, DepthPolicy::All] {
        let mut renderer = Renderer::with_options(
            &d,
            format,
            RendererOptions {
                depth,
                ..Default::default()
            },
        );
        let mut panel = Panel {
            device: d.clone(),
            pipeline: flank_pipeline.clone(),
            water: pipeline(&d, depth == DepthPolicy::All),
            vertices: vertices(&d),
            active: false,
            omit: None,
        };
        let mut update = Some((&mesh, sun));
        let mut draw = |layout, panel: &mut Panel| {
            let mut e = d.create_command_encoder(&Default::default());
            assert!(renderer.compose_layered(
                &d,
                &q,
                &mut e,
                &target,
                [128, 64],
                update.take(),
                layout,
                ViewRole::Primary,
                &mut [panel]
            ));
            let tex = target.texture();
            e.copy_texture_to_buffer(
                tex.as_image_copy(),
                TexelCopyBufferInfo {
                    buffer: &read,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(512),
                        rows_per_image: None,
                    },
                },
                tex.size(),
            );
            q.submit([e.finish()]);
            read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
            d.poll(PollType::wait_indefinitely()).unwrap();
            let pixels = read.slice(..).get_mapped_range().unwrap().to_vec();
            read.unmap();
            pixels
        };
        let base_flank = draw(layout, &mut panel);
        let base_water = draw(water, &mut panel);
        panel.active = true;
        for (x, y) in [(-0.9, 0.), (0.9, 0.), (0., level), (0., level - 0.7)] {
            place(&q, &panel.vertices, Vec3::new(x, y, 3.5), 0.3, 0.5);
            panel.omit = None;
            let flank = brighter(&draw(layout, &mut panel), &base_flank, 0);
            let both = draw(water, &mut panel);
            // Water shading mixes channels. Isolate each contribution by
            // dropping just that draw, leaving geometry and the lens held.
            panel.omit = Some(PlanarCapture::Reflection { level });
            let without_mirror = draw(water, &mut panel);
            panel.omit = Some(PlanarCapture::Refraction {
                level,
                limit: level + crest,
            });
            let without_transmission = draw(water, &mut panel);
            let reflected = brighter(&both, &without_mirror, 0);
            let refracted = brighter(&both, &without_transmission, 1);
            eprintln!("{depth:?} x={x} y={y}: flank {flank:?}, reflection {reflected:?}, refraction {refracted:?}");
            if y > level {
                // Opposite camera headings reverse screen-space motion.
                let side = usize::from(x > 0.);
                assert!(flank[1 - side] > 100 && reflected[side] > 50);
                assert_eq!([flank[side], reflected[1 - side]], [0, 0]);
                assert!(both == without_transmission);
            } else {
                assert!(flank.into_iter().all(|n| n > 100));
                assert!(refracted.into_iter().all(|n| n > 20));
                if y == level {
                    assert!(reflected.into_iter().all(|n| n > 50));
                } else {
                    assert!(both == without_mirror);
                }
            }
        }
        panel.active = false;
        panel.omit = None;
        assert!(base_flank == draw(layout, &mut panel));
        assert!(base_water == draw(water, &mut panel));
    }
}

fn brighter(image: &[u8], reference: &[u8], channel: usize) -> [usize; 2] {
    let mut halves = [0; 2];
    for (index, (a, b)) in image
        .as_chunks::<4>()
        .0
        .iter()
        .zip(reference.as_chunks::<4>().0)
        .enumerate()
    {
        if a[channel].saturating_sub(b[channel]) > 30 {
            halves[index % 128 / 64] += 1;
        }
    }
    halves
}
