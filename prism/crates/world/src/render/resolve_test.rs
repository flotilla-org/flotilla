use super::*;
use crate::{block_on, Grade, Livery, Sun};
use glam::vec3;

#[test]
#[ignore = "requires Metal"]
fn transition_pixels() -> Result<(), Box<dyn std::error::Error>> {
    compare_transitions(false, depth::Policy::Forward)?;
    Ok(())
}

#[test]
#[ignore = "requires Metal"]
fn tiled_disc_transitions() -> Result<(), Box<dyn std::error::Error>> {
    let plain = compare_transitions(false, depth::Policy::Forward)?;
    let tiled = compare_transitions(true, depth::Policy::Forward)?;
    for (a, b) in plain.iter().zip(tiled) {
        assert!(a != &b, "disc missing from single view");
    }
    Ok(())
}

#[test]
#[ignore = "requires Metal"]
fn reverse_depth_transition_pixels() -> Result<(), Box<dyn std::error::Error>> {
    compare_transitions(false, depth::Policy::All)?;
    Ok(())
}

fn compare_transitions(
    discs: bool,
    depth: depth::Policy,
) -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
    let adapter = block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (d, q) = block_on(adapter.request_device(&Default::default()))?;
    let format = TextureFormat::Rgba8UnormSrgb;
    let mut renderer = Renderer::with_options(
        &d,
        format,
        RendererOptions {
            depth,
            ..Default::default()
        },
    );
    let mut mesh = Mesh::default();
    for (x, z) in [(-2., -2.), (-2., 2.), (2., 2.), (2., -2.)] {
        mesh.vertex(
            vec3(x, 0., z),
            Vec3::Y,
            vec3(x, z, 0xfac204u32 as f32),
            0.35,
            0.,
            20.,
        );
    }
    mesh.geometry.indices.extend([0, 1, 2, 2, 3, 0]);
    if discs {
        // Partial tiles and changing split widths exercise reuse of lens scratch.
        mesh.discs.samples.push(crate::Disc {
            centre: [0., 0.2, 0., 1.2],
            facing: [0., 1., 0., 0.],
            tint: [0.2, 0.6, 0.2, 24.],
        });
    }
    let sun = Sun {
        direction: vec3(-0.5, 0.8, 0.1).normalize(),
        time: 1.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let cam = Camera {
        eye: vec3(0., 3., -2.),
        target: Vec3::ZERO,
        fov_y: 0.9,
    };
    let single = Composition::Single {
        camera: cam,
        original: false,
    };
    let reveal = |shape, incoming| Composition::Reveal {
        cameras: [cam; 2],
        shape,
        incoming,
        anchor: None,
    };
    let wipe = |incoming| Composition::Handoff {
        cameras: [cam; 2],
        incoming,
    };
    let paint = "ef1827/gloss,stock".parse::<Livery>()?.panels();
    let mut singles = Vec::new();
    for [w, h] in [[321u32, 191], [191, 321]] {
        let size = Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        };
        let tex = d.create_texture(&TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::COPY_SRC | TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let target = tex.create_view(&Default::default());
        let stride = (w * 4).next_multiple_of(256);
        let read = d.create_buffer(&BufferDescriptor {
            label: None,
            size: (stride * h) as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut baseline: Vec<Vec<u8>> = vec![];
        for fresh in [true, false] {
            renderer.force_fresh = fresh;
            renderer.finishes = Default::default();
            let mut e = d.create_command_encoder(&Default::default());
            renderer.prepare(&d, &q, &mut e, &mesh, sun);
            q.submit([e.finish()]);
            for (i, layout) in [
                single,
                single,
                reveal(Aperture::Iris, 0.33),
                reveal(Aperture::Star, 0.6),
                wipe(0.32),
                wipe(0.8),
                single,
                single,
                single,
                wipe(0.28),
                single,
                Composition::Split([cam; 2]),
                single,
                single,
                single,
                single,
                wipe(0.5),
                wipe(0.5),
                single,
                single,
                single,
                single,
            ]
            .into_iter()
            .enumerate()
            {
                let before = renderer.resolved_reuses();
                match i {
                    1 => renderer.finishes[0].grading = Some(Grade::Silver.uniform()),
                    7 => renderer.finishes[0].panels = paint,
                    9 => renderer.finishes = Default::default(),
                    13 => renderer.roll = [0.36, 0.],
                    15 => renderer.roll = [0.; 2],
                    17 => renderer.roll = [0., -0.36],
                    18 => renderer.roll = [0.; 2],
                    19 => renderer.clip[0] = crate::ClipRange::new(0.1, 1.),
                    20 => renderer.clip[0] = crate::ClipRange::new(8., 200.),
                    21 => renderer.clip[0] = None,
                    _ => {}
                }
                let mut e = d.create_command_encoder(&Default::default());
                assert!(renderer.compose(&d, &q, &mut e, &target, [w, h], None, layout));
                e.copy_texture_to_buffer(
                    tex.as_image_copy(),
                    TexelCopyBufferInfo {
                        buffer: &read,
                        layout: TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(stride),
                            rows_per_image: None,
                        },
                    },
                    size,
                );
                q.submit([e.finish()]);
                read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
                d.poll(PollType::wait_indefinitely())?;
                let pixels = read.slice(..).get_mapped_range()?.to_vec();
                read.unmap();
                if fresh {
                    if matches!(i, 1 | 2 | 3 | 7 | 13 | 17) {
                        assert!(pixels != baseline[i - 1], "invisible change at {i}");
                    }
                    if i == 17 {
                        // Only the incoming lens rolls. The outgoing half of
                        // the wipe must still match, including odd dimensions.
                        let rows = if w > h { h } else { h / 2 };
                        let bytes = if w > h { w / 2 } else { w } * 4;
                        for y in 0..rows {
                            let span = (y * stride) as usize..(y * stride + bytes) as usize;
                            assert!(pixels[span.clone()] == baseline[16][span]);
                        }
                    }
                    if matches!(i, 19 | 20) {
                        assert!(pixels != baseline[0], "plane did not clip mesh at {i}");
                    }
                    if matches!(i, 15 | 18 | 21) {
                        assert!(pixels == baseline[0], "camera did not reset at {i}");
                    }
                    baseline.push(pixels);
                } else {
                    let hits = renderer.resolved_reuses() - before;
                    eprintln!("{w} frame {i} reuses {hits}");
                    assert!(pixels == baseline[i], "pixel mismatch {w} frame {i}");
                    match i {
                        0 | 7 | 10 | 13 => assert_eq!(hits, 0),
                        1 | 6 | 8 | 14 => assert_eq!(hits, 1),
                        2..=5 => assert_eq!(hits, 2),
                        _ => {}
                    }
                }
            }
        }
        singles.push(baseline.swap_remove(0));
    }
    Ok(singles)
}
