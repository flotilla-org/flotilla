use super::*;

#[test]
#[ignore = "requires Metal"]
fn stationary_observers_receive_surface_changes_without_mesh_uploads(
) -> Result<(), Box<dyn std::error::Error>> {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (device, queue) = crate::block_on(adapter.request_device(&Default::default()))?;
    let format = TextureFormat::Rgba8UnormSrgb;
    let texture = |width, height, usage| {
        device.create_texture(&TextureDescriptor {
            label: Some("display test"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    };
    let source = texture(
        1,
        1,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
    );
    let mut renderer =
        Renderer::with_display(&device, format, source.create_view(&Default::default()));
    renderer.warm_discs(&device);
    let mut mesh = Mesh::default();
    for [u, v] in [[0., 0.], [1., 0.], [1., 1.], [0., 1.]] {
        mesh.display_vertex(
            Vec3::new(4. * u - 2., 3. - 3. * v, 0.5 * u),
            -Vec3::Z,
            [u, v],
        );
    }
    mesh.geometry.indices.extend([0, 1, 2, 0, 2, 3]);
    let sun = crate::Sun {
        direction: Vec3::new(-0.5, 0.9, 0.35).normalize(),
        time: 0.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let mut e = device.create_command_encoder(&Default::default());
    renderer.prepare(&device, &queue, &mut e, &mesh, sun);
    queue.submit([e.finish()]);
    let bytes = renderer.dynamic_mesh_bytes();
    let targets = [64, 128].map(|w| {
        texture(
            w,
            64,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        )
    });
    let mut samples = vec![];
    for color in [
        Some([255, 0, 0, 255]),
        None,
        Some([0, 255, 0, 255]),
        None,
        Some([0, 0, 0, 255]),
        Some([0, 0, 255, 255]),
        None,
    ] {
        if let Some(rgb) = color {
            if rgb == [0, 0, 255, 255] {
                let replacement = texture(
                    3,
                    2,
                    TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                );
                queue.write_texture(
                    replacement.as_image_copy(),
                    &rgb.repeat(6),
                    TexelCopyBufferLayout {
                        bytes_per_row: Some(12),
                        ..Default::default()
                    },
                    replacement.size(),
                );
                renderer.replace_display(&device, replacement.create_view(&Default::default()));
            } else {
                queue.write_texture(
                    source.as_image_copy(),
                    &rgb,
                    Default::default(),
                    source.size(),
                );
                renderer.display_changed();
            }
        }
        let mut e = device.create_command_encoder(&Default::default());
        let read = buffer(&device, 512, BufferUsages::MAP_READ);
        for (i, target) in targets.iter().enumerate() {
            let camera = Camera {
                eye: Vec3::new(i as f32, 1.5, -4.),
                target: Vec3::new(0., 1.5, 0.),
                fov_y: 0.91,
            };
            assert!(renderer.compose_for(
                &device,
                &queue,
                &mut e,
                &target.create_view(&Default::default()),
                [target.width(), target.height()],
                None,
                Composition::Single {
                    camera,
                    original: false
                },
                if i == 0 {
                    ViewRole::Primary
                } else {
                    ViewRole::Observer
                }
            ));
            let mut pixel = target.as_image_copy();
            pixel.origin = Origin3d {
                x: target.width() / 2,
                y: 32,
                z: 0,
            };
            e.copy_texture_to_buffer(
                pixel,
                TexelCopyBufferInfo {
                    buffer: &read,
                    layout: TexelCopyBufferLayout {
                        offset: i as u64 * 256,
                        ..Default::default()
                    },
                },
                source.size(),
            );
        }
        queue.submit([e.finish()]);
        read.slice(..)
            .map_async(MapMode::Read, |result| result.unwrap());
        device.poll(PollType::wait_indefinitely())?;
        let data = read.slice(..).get_mapped_range()?;
        samples.push([0, 256].map(|i| [data[i], data[i + 1], data[i + 2]]));
    }
    assert_eq!(renderer.prepare_count(), 1);
    assert_eq!(renderer.dynamic_mesh_bytes(), bytes);
    assert_eq!(samples[0], samples[1]);
    assert_eq!(samples[2], samples[3]);
    for i in 0..2 {
        assert!(samples[0][i][0] > samples[0][i][1], "{samples:?}");
        assert!(samples[2][i][1] > samples[2][i][0], "{samples:?}");
        assert!(samples[4][i][1] < samples[2][i][1], "{samples:?}");
    }
    assert_eq!(samples[5], samples[6]);
    for pixel in samples[5] {
        assert!(pixel[2] > pixel[0] && pixel[2] > pixel[1], "{samples:?}");
    }
    assert_eq!(renderer.resolved_reuses(), 6);
    Ok(())
}
