//! A flock of leaping particles visible only in the open-sea mirror.
use super::*;

const PARTICLES: u32 = 16;
const VERTICES: u32 = PARTICLES * 6;

struct Flock {
    pipeline: RenderPipeline,
    vertices: Buffer,
}

impl Flock {
    fn advance(&self, q: &Queue, t: f32) {
        // Ballistic arcs starting at staggered times. Join successive
        // diamonds with degenerate strip triangles.
        let mut strip = Vec::new();
        for i in 0..PARTICLES {
            let age = t + (i % 4) as f32 * 0.04;
            let p = Vec3::new(
                -2.5 + 5. * age,
                age * (5. - 4.9 * age),
                (i / 4) as f32 * 0.55,
            );
            let left = p - Vec3::X * 0.09;
            let right = p + Vec3::X * 0.09;
            let dy = Vec3::Y * 0.14;
            strip.extend([left, left, p + dy, p - dy, right, right].map(|v| v.to_array()));
        }
        q.write_buffer(&self.vertices, 0, bytemuck::cast_slice(&strip));
    }
}

impl Layer for Flock {
    fn planar(&self, lens: &Lens<'_>, capture: PlanarCapture, pass: &mut RenderPass<'_>) {
        if let PlanarCapture::Reflection { level } = capture {
            assert_eq!(level, 0.);
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, lens.frame, &[]);
            pass.set_vertex_buffer(0, self.vertices.slice(..));
            pass.draw(0..VERTICES, 1..2);
        }
    }
}

#[test]
#[ignore = "requires GPU"]
fn moving_flock_in_open_sea() {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )
    .unwrap();
    #[cfg(target_vendor = "apple")]
    assert_eq!(adapter.get_info().backend, Backend::Metal);
    #[cfg(target_os = "linux")]
    assert_eq!(adapter.get_info().backend, Backend::Vulkan);
    let (d, q) = crate::block_on(adapter.request_device(&Default::default())).unwrap();
    let mut mesh = Mesh {
        environment: crate::Environment {
            sky: crate::Sky::Sea,
            ..Default::default()
        },
        ..Default::default()
    };
    // Fleet with flank blending disabled, so only the wave atlas is populated.
    mesh.pairs.push(crate::FacingPair {
        lateral: [1., 0., 0., -1.],
        ..Default::default()
    });
    for (x, z) in [(-8., -6.), (-8., 8.), (8., 8.), (8., -6.)] {
        // Match wet::OPEN_WATER, distinct from a pool (1.0).
        mesh.vertex(Vec3::new(x, 0., z), Vec3::Y, Vec3::ZERO, 0., 0., 0.875);
    }
    mesh.geometry.indices.extend([0, 1, 2, 2, 3, 0]);
    mesh.water_indices = 0..6;
    let sun = crate::Sun {
        direction: Vec3::new(-0.5, 0.8, 0.1).normalize(),
        time: 1.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let layout = Composition::Single {
        camera: Camera {
            eye: Vec3::new(0., 1.5, -5.),
            target: -Vec3::Y,
            fov_y: 0.8,
        },
        original: false,
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let target = target_view(&d, 256, 144, format, 1, TextureUsages::COPY_SRC);
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size: 256 * 144 * 4,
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
        let mut flock = Flock {
            pipeline: pipeline(&d, depth == DepthPolicy::All),
            vertices: d.create_buffer(&BufferDescriptor {
                label: None,
                size: u64::from(VERTICES) * 12,
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
        };
        let mut update = Some((&mesh, sun));
        let mut draw = |layers: &mut [&mut dyn Layer]| {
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
                layers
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
        let base = draw(&mut []);
        for (t, side) in [(0.15, 0), (0.68, 1)] {
            flock.advance(&q, t);
            let mut brighter = [0; 2];
            for (i, (a, b)) in draw(&mut [&mut flock])
                .as_chunks::<4>()
                .0
                .iter()
                .zip(base.as_chunks::<4>().0)
                .enumerate()
            {
                if a[0].saturating_sub(b[0]) > 30 {
                    brighter[i % 256 / 128] += 1;
                }
            }
            eprintln!("{depth:?} t={t} reflected pixels {brighter:?}");
            assert!(brighter[side] > 100);
            assert_eq!(brighter[1 - side], 0);
        }
        assert!(base == draw(&mut []));
        // After re-entry all particles must be clipped from the mirror.
        flock.advance(&q, 1.2);
        assert!(base == draw(&mut [&mut flock]));
    }
}
