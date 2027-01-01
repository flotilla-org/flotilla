//! A vertical luminous panel seen only through stock water. Slide the same
//! geometry across the waterline without changing the lens or water mesh.
use super::*;

fn vertices(d: &Device) -> Buffer {
    d.create_buffer(&BufferDescriptor {
        label: Some("shared panel"),
        size: 4 * 12,
        usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn place(q: &Queue, vertices: &Buffer, centre: Vec3, half_width: f32, half_height: f32) {
    let corners = [(-1., -1.), (-1., 1.), (1., -1.), (1., 1.)]
        .map(|(x, y)| (centre + Vec3::new(x * half_width, y * half_height, 0.)).to_array());
    q.write_buffer(vertices, 0, bytemuck::cast_slice(&corners));
}

fn cast_water(
    pipeline: &RenderPipeline,
    vertices: &Buffer,
    lens: &Lens<'_>,
    capture: PlanarCapture,
    pass: &mut RenderPass<'_>,
) {
    let instance = u32::from(matches!(capture, PlanarCapture::Reflection { .. }));
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, lens.frame, &[]);
    pass.set_vertex_buffer(0, vertices.slice(..));
    pass.draw(0..4, instance..instance + 1);
}

struct Panel {
    pipeline: RenderPipeline,
    capture: Option<PlanarCapture>,
    vertices: Buffer,
}

impl Layer for Panel {
    fn planar(&self, lens: &Lens<'_>, capture: PlanarCapture, pass: &mut RenderPass<'_>) {
        if Some(capture) != self.capture {
            return;
        }
        cast_water(&self.pipeline, &self.vertices, lens, capture, pass);
    }
}

fn position_layout() -> VertexBufferLayout<'static> {
    VertexBufferLayout {
        array_stride: 12,
        step_mode: VertexStepMode::Vertex,
        attributes: &vertex_attr_array![0 => Float32x3],
    }
}

fn pipeline(d: &Device, reversed: bool) -> RenderPipeline {
    let layout = d.create_pipeline_layout(&PipelineLayoutDescriptor {
        bind_group_layouts: &[Some(&LayerLayouts::new(d).frame)],
        ..Default::default()
    });
    let source = r#"
        struct Frame { camera: mat4x4f, rest: array<vec4f, PADDING>, water: vec4f }
        @group(0) @binding(0) var<uniform> frame: Frame;
        struct Point { @builtin(position) clip: vec4f, @location(0) depth: f32,
            @location(1) @interpolate(flat) mirror: u32 }
        @vertex fn vs(@location(0) p: vec3f, @builtin(instance_index) mirror: u32) -> Point {
            let height = p.y - frame.water.x;
            let y = select(p.y,frame.water.x - height,mirror == 1u);
            return Point(frame.camera * vec4f(p.x,y,p.z,1), -height, mirror);
        }
        @fragment fn fs(p: Point) -> @location(0) vec4f {
            if p.mirror == 1u {
                if p.depth > 0 { discard; }
                return vec4f(8,0,0,1);
            }
            if p.depth < -frame.water.y { discard; }
            return vec4f(0,8,0,p.depth);
        }
    "#
    .replace(
        "PADDING",
        &(std::mem::offset_of!(Frame, water_plane) / 16 - 4).to_string(),
    );
    let module = d.create_shader_module(ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(source.into()),
    });
    d.create_render_pipeline(&RenderPipelineDescriptor {
        label: None,
        layout: Some(&layout),
        vertex: VertexState {
            module: &module,
            entry_point: None,
            buffers: &[Some(position_layout())],
            compilation_options: Default::default(),
        },
        fragment: Some(FragmentState {
            module: &module,
            entry_point: None,
            targets: &[Some(HDR.into())],
            compilation_options: Default::default(),
        }),
        depth_stencil: Some(DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(true),
            depth_compare: Some(if reversed {
                CompareFunction::GreaterEqual
            } else {
                CompareFunction::LessEqual
            }),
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
    })
}

#[test]
#[ignore = "requires Metal"]
fn custom_panel_in_stock_water() {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )
    .unwrap();
    let (d, q) = crate::block_on(adapter.request_device(&Default::default())).unwrap();
    let format = TextureFormat::Rgba8UnormSrgb;
    let target = target_view(&d, 256, 144, format, 1, TextureUsages::COPY_SRC);
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size: 256 * 144 * 4,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let level = 0.5;
    let crest = 0.125;
    let mut mesh = Mesh {
        environment: crate::Environment {
            shallow: Some(crate::ShallowWater { level, crest }),
            ..Default::default()
        },
        ..Default::default()
    };
    for (x, z) in [(-6., -4.), (-6., 6.), (6., 6.), (6., -4.)] {
        mesh.vertex(Vec3::new(x, level, z), Vec3::Y, Vec3::ZERO, 0., 0., 1.);
    }
    mesh.geometry.indices.extend([0, 1, 2, 2, 3, 0]);
    let sun = crate::Sun {
        direction: Vec3::new(-0.5, 0.8, 0.1).normalize(),
        time: 1.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let layout = Composition::Single {
        camera: Camera {
            eye: Vec3::new(0., 3., -5.),
            target: Vec3::ZERO,
            fov_y: 0.9,
        },
        original: false,
    };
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
            pipeline: pipeline(&d, depth == DepthPolicy::All),
            capture: None,
            vertices: vertices(&d),
        };
        let mut update = Some((&mesh, sun));
        let mut draw = |capture, height| {
            panel.capture = capture;
            place(
                &q,
                &panel.vertices,
                Vec3::Y * (level + height as f32 - 1.),
                1.,
                0.65,
            );
            let mut e = d.create_command_encoder(&Default::default());
            assert!(renderer.compose_layered(
                &d,
                &q,
                &mut e,
                &target,
                [256, 144],
                update.take(),
                layout,
                ViewRole::Primary,
                &mut [&mut panel]
            ));
            let tex = target.texture();
            e.copy_texture_to_buffer(
                tex.as_image_copy(),
                TexelCopyBufferInfo {
                    buffer: &read,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(1024),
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
        let base = draw(None, 1);
        for (capture, hidden, channel) in [
            (PlanarCapture::Reflection { level }, 0, 0),
            (
                PlanarCapture::Refraction {
                    level,
                    limit: level + crest,
                },
                2,
                1,
            ),
        ] {
            let side = Vec3::Y * (level + hidden as f32 - 1.);
            assert!(capture.clip_plane().dot(side.extend(1.)) < 0.);
            assert!(base == draw(Some(capture), hidden));
            let visible = draw(Some(capture), 1);
            let brighter = visible
                .as_chunks::<4>()
                .0
                .iter()
                .zip(base.as_chunks::<4>().0)
                .filter(|(a, b)| a[channel].saturating_sub(b[channel]) > 20)
                .count();
            eprintln!("{depth:?} {capture:?} {brighter} brighter pixels");
            assert!(brighter > 100);
        }
    }
}

mod moving;
mod sea;
