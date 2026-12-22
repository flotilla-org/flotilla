use super::*;
use std::time::Instant;

/// A spare, unindexed water vertex asks for both water passes without
/// changing a single visible triangle. Compare the same moving cameras.
#[test]
#[ignore = "requires Metal, run with an idle GPU"]
fn dry_view_cost() -> Result<(), Box<dyn std::error::Error>> {
    let adapter = block_on(Instance::default().request_adapter(&Default::default()))?;
    let (device, queue) = block_on(adapter.request_device(&Default::default()))?;
    let format = TextureFormat::Rgba8UnormSrgb;
    let mut renderers = [false, true].map(|_| Renderer::new(&device, format));
    let size = Extent3d {
        width: 1600,
        height: 900,
        depth_or_array_layers: 1,
    };
    let tex = device.create_texture(&TextureDescriptor {
        label: Some("Atlas pass comparison"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = tex.create_view(&Default::default());
    let read = device.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(size.width * size.height * 4),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let sun = Sun {
        direction: Vec3::new(-0.64, 0.84, -0.5).normalize(),
        time: 0.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let mut city = City::new();
    city.select(0);
    city.mesh.vertices.push(city.mesh.vertices[0]);
    let mut samples = [vec![], vec![]];
    let mut reference = vec![];
    for n in 0..156 {
        let frame = n * 11 % 288;
        let camera = city.update(frame, &mut std::io::sink())?;
        for i in [n % 2, 1 - n % 2] {
            city.mesh.vertices.last_mut().unwrap().position[3] = i as f32;
            let renderer = &mut renderers[i];
            let start = Instant::now();
            let mut e = device.create_command_encoder(&Default::default());
            if n == 0 {
                renderer.prepare(&device, &queue, &mut e, &city.mesh, sun);
            } else {
                assert!(renderer.refresh_vertices(
                    &queue,
                    city.first_dynamic,
                    &city.mesh.vertices[city.first_dynamic..]
                ));
            }
            assert!(renderer.redraw(
                &device,
                &queue,
                &mut e,
                &view,
                [size.width, size.height],
                camera,
                false
            ));
            queue.submit([e.finish()]);
            device.poll(PollType::wait_indefinitely())?;
            if n >= 36 {
                samples[i].push(start.elapsed().as_micros());
            }
            if n % 13 == 0 {
                let mut e = device.create_command_encoder(&Default::default());
                e.copy_texture_to_buffer(
                    tex.as_image_copy(),
                    TexelCopyBufferInfo {
                        buffer: &read,
                        layout: TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(size.width * 4),
                            rows_per_image: None,
                        },
                    },
                    size,
                );
                queue.submit([e.finish()]);
                read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
                device.poll(PollType::wait_indefinitely())?;
                let pixels = read.slice(..).get_mapped_range()?;
                if i == n % 2 {
                    reference.clear();
                    reference.extend_from_slice(&pixels);
                } else {
                    assert!(
                        reference.as_slice() == &*pixels,
                        "image changed at frame {frame}"
                    );
                }
                drop(pixels);
                read.unmap();
            }
        }
    }
    for (label, mut times) in ["dry", "forced water passes"].into_iter().zip(samples) {
        times.sort_unstable();
        println!(
            "{label}: {} frames, p50 {} us, p95 {} us",
            times.len(),
            times[60],
            times[114]
        );
    }
    Ok(())
}
