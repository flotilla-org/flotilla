//! External Wake observer. Rebuild from prism/crates/world with Slang 2026.24:
//! "$SLANGC" tests/rail/observer.slang -target wgsl -entry observe -line-directive-mode none -o tests/rail/observer.wgsl
//! perl -0777 -pi -e 's/\n+\z/\n/' tests/rail/observer.wgsl
use glam::{vec3, Mat4};
use prism_world::{
    Aperture, Camera, Composition, Course, Layer, LayerEncoder, LayerLayouts, Lens, Matter, Mesh,
    Renderer, ShellAnchor, Sun, ViewRole, TILE_BYTES,
};
use wgpu::{BufferUsages as U, *};
#[path = "../src/support.rs"]
mod support;

const BYTES: u64 = 304;

struct Observer {
    pipeline: ComputePipeline,
    record: BindGroup,
}

impl Observer {
    fn observe(&self, mut pass: ComputePass<'_>, frame: &BindGroup) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, frame, &[]);
        pass.set_bind_group(1, &self.record, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
}

impl Layer for Observer {
    fn compute(&mut self, lens: &Lens<'_>, encoder: &mut LayerEncoder<'_>) {
        self.observe(encoder.compute("Wake observer"), lens.frame);
    }
}

#[test]
#[ignore = "requires Metal"]
fn compact_lens_follows_gpu_rail_aim() -> Result<(), Box<dyn std::error::Error>> {
    let adapter = support::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (d, q) = support::block_on(adapter.request_device(&Default::default()))?;
    let frame = LayerLayouts::new(&d).frame;
    let storage = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: None,
        entries: &[BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(BYTES),
            },
            count: None,
        }],
    });
    let layout = d.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&frame), Some(&storage)],
        immediate_size: 0,
    });
    let module = d.create_shader_module(include_wgsl!("rail/observer.wgsl"));
    let pipeline = d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: Some(&layout),
        module: &module,
        entry_point: Some("observe"),
        compilation_options: Default::default(),
        cache: None,
    });
    let buffer = |usage| {
        d.create_buffer(&BufferDescriptor {
            label: None,
            size: BYTES,
            usage,
            mapped_at_creation: false,
        })
    };
    let group = |layout: &BindGroupLayout, b: &Buffer| {
        d.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: b.as_entire_binding(),
            }],
        })
    };
    let output = buffer(U::STORAGE | U::COPY_SRC | U::COPY_DST);
    let read = buffer(U::COPY_DST | U::MAP_READ);
    let mut observer = Observer {
        pipeline,
        record: group(&storage, &output),
    };
    let collect = |mut e: CommandEncoder| -> Result<[f32; 76], Box<dyn std::error::Error>> {
        e.copy_buffer_to_buffer(&output, 0, &read, 0, BYTES);
        q.submit([e.finish()]);
        read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        d.poll(PollType::wait_indefinitely())?;
        let data = bytemuck::pod_read_unaligned(&read.slice(..).get_mapped_range()?);
        read.unmap();
        Ok(data)
    };

    // A physical allocation ending at motion.w. Any shader requiring the
    // scene tail will fail validation even if it never reads those fields.
    let compact = buffer(U::UNIFORM | U::COPY_DST);
    let compact_group = group(&frame, &compact);
    let standalone = |observer: &Observer, data: &[f32; 76]| {
        q.write_buffer(&compact, 0, bytemuck::cast_slice(data));
        let mut e = d.create_command_encoder(&Default::default());
        e.clear_buffer(&output, 0, None);
        observer.observe(e.begin_compute_pass(&Default::default()), &compact_group);
        collect(e)
    };
    let sentinel = std::array::from_fn(|i| i as f32 + 0.25);
    assert_eq!(standalone(&observer, &sentinel)?, sentinel);

    let format = TextureFormat::Rgba8Unorm;
    let mut renderer = Renderer::new(&d, format);
    let texture = d.create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width: 128,
            height: 64,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let pixels = d.create_buffer(&BufferDescriptor {
        label: None,
        size: 128 * 64 * 4,
        usage: U::COPY_DST | U::MAP_READ,
        mapped_at_creation: false,
    });
    let target = texture.create_view(&Default::default());
    let camera = Camera {
        eye: vec3(-2., 2., -3.),
        target: vec3(-3., 1., 5.),
        fov_y: 0.57,
    };
    let sun = Sun {
        bend: Default::default(),
        shaft: [0.; 4],
        direction: vec3(1., 2., 3.).normalize(),
        time: 4.001,
        speed: 22.,
    };
    let matter = Matter {
        bins: vec![144; TILE_BYTES].into(),
        start: 0.,
        controls: [8., 0., 0.36, 0.35, 0.],
    };
    let mut e = d.create_command_encoder(&Default::default());
    assert!(renderer.matter(
        &d,
        &q,
        &mut e,
        Course::Wake,
        3.75,
        [Some((&matter, sun.time, 0.67)), None]
    ));
    renderer.prepare(&d, &q, &mut e, &Mesh::default(), sun);
    q.submit([e.finish()]);

    // Hold the same scene and CPU camera. Only the incoming lens is drawn.
    let capture = |renderer: &mut Renderer,
                   observer: &mut Observer,
                   rails: &mut prism_world::RailLayer,
                   weight: f32| {
        let mut e = d.create_command_encoder(&Default::default());
        e.clear_buffer(&output, 0, None);
        let reveal = Composition::Reveal {
            cameras: [camera; 2],
            incoming: 1.,
            shape: Aperture::Iris,
            anchor: Some(ShellAnchor {
                z: 5.32,
                row: 36,
                weight,
            }),
        };
        assert!(renderer.compose_layered(
            &d,
            &q,
            &mut e,
            &target,
            [128, 64],
            None,
            reveal,
            ViewRole::Primary,
            &mut [observer, rails]
        ));
        e.copy_texture_to_buffer(
            texture.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &pixels,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(512),
                    ..Default::default()
                },
            },
            texture.size(),
        );
        let record = collect(e)?;
        pixels.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        d.poll(PollType::wait_indefinitely())?;
        let image = pixels.slice(..).get_mapped_range()?.to_vec();
        pixels.unmap();
        Ok::<_, Box<dyn std::error::Error>>((record, image))
    };
    let mut rails = prism_world::RailLayer::default();
    let mut stock = |w| capture(&mut renderer, &mut observer, &mut rails, w);
    let (base, straight) = stock(0.)?;
    let (half, mid) = stock(0.5)?;
    let (aimed, final_image) = stock(1.)?;
    assert_eq!(stock(0.)?.0, base);
    assert!(straight != final_image);
    // Move the geometry to a host layer *after* the observer. Both the
    // compute observer and the final image must see the corrected lens.
    let mut e = d.create_command_encoder(&Default::default());
    assert!(!renderer.matter(&d, &q, &mut e, Course::Wake, 3.75, [None, None]));
    assert!(rails.update(
        &d,
        &q,
        &mut e,
        Course::Wake,
        3.75,
        [Some((&matter, sun.time, 0.67)), None]
    ));
    renderer.prepare(&d, &q, &mut e, &Mesh::default(), sun);
    q.submit([e.finish()]);
    for (w, expected, image) in [
        (0., base, &straight),
        (0.5, half, &mid),
        (1., aimed, &final_image),
    ] {
        let (record, pixels) = capture(&mut renderer, &mut observer, &mut rails, w)?;
        assert_eq!(record, expected);
        assert!(pixels == *image, "rail image changed at weight {w}");
    }
    // Split the mirrored pair. Only the right bank now reaches the water.
    let mut e = d.create_command_encoder(&Default::default());
    assert!(rails.update(
        &d,
        &q,
        &mut e,
        Course::Wake,
        3.75,
        [
            Some((&matter, sun.time, 0.67)),
            Some((&matter, sun.time, 1.3))
        ]
    ));
    let ranges = |submerged| {
        let mut draws = Vec::new();
        rails.instances(submerged, &mut |_, _, range| draws.push(range));
        draws
    };
    assert_eq!(ranges(false), [0..1, 1..2]);
    assert_eq!(ranges(true).as_slice(), std::slice::from_ref(&(1..2)));
    renderer.prepare(&d, &q, &mut e, &Mesh::default(), sun);
    q.submit([e.finish()]);
    let (left, _) = capture(&mut renderer, &mut observer, &mut rails, 1.)?;
    assert_eq!(left, aimed);

    let mut e = d.create_command_encoder(&Default::default());
    assert!(!rails.update(&d, &q, &mut e, Course::Wake, 3.75, [None, None]));
    renderer.prepare(&d, &q, &mut e, &Mesh::default(), sun);
    q.submit([e.finish()]);
    let (empty, clear) = capture(&mut renderer, &mut observer, &mut rails, 1.)?;
    assert_eq!(empty, base);
    assert!(straight != clear, "no visible rail contribution");
    assert_eq!(&base[48..52], &camera.eye.extend(0.).to_array());
    assert_eq!(&base[56..60], &[sun.time, sun.speed, 1. / 128., 1. / 64.]);
    let c = renderer.light_colors;
    let colors = [c.direct, c.ground, c.sky, c.rim].map(|[r, g, b]| [r, g, b, 0.]);
    assert_eq!(&base[60..], colors.as_flattened());
    let view = |record: &[f32; 76]| Mat4::from_cols_slice(&record[..16]);
    assert!(view(&base).abs_diff_eq(camera.matrix(2.), 1e-5));
    assert!(!view(&base).abs_diff_eq(view(&aimed), 0.01));
    assert!(view(&half).abs_diff_eq((view(&base) + view(&aimed)) * 0.5, 1e-5));
    for record in [&base, &half, &aimed] {
        assert_eq!(&record[32..], &base[32..]);
        let inverse = Mat4::from_cols_slice(&record[16..32]);
        assert!((view(record) * inverse).abs_diff_eq(Mat4::IDENTITY, 0.0002));
        assert_eq!(standalone(&observer, record)?, *record);
    }
    Ok(())
}
