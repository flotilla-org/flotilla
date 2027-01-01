mod city;
use city::*;
use glam::Vec3;
use prism_world::{Renderer, Sun};
use std::{fs, path::Path};
use wgpu::*;
#[path = "../visual/gpu.rs"]
mod gpu;
use gpu::{Check, Save};

fn main() -> Check<()> {
    let output = std::env::args_os().nth(1).expect("output directory");
    let out = Path::new(&output);
    fs::create_dir_all(out)?;
    let (device, queue) = gpu::open()?;
    let quick = std::env::args().nth(2).is_some();
    let mut labels = std::io::BufWriter::new(fs::File::create(out.join("anchors"))?);
    capture(
        &device,
        &queue,
        quick,
        &mut labels,
        &mut gpu::raw(out.into()),
    )
}

/// Draw the city's flight, or four frames of it when `quick`.
pub fn capture(
    device: &Device,
    queue: &Queue,
    quick: bool,
    labels: &mut impl std::io::Write,
    save: Save<'_>,
) -> Check<()> {
    let format = TextureFormat::Rgba8UnormSrgb;

    let mut renderer = Renderer::new(device, format);
    let size = Extent3d {
        width: 1600,
        height: 900,
        depth_or_array_layers: 1,
    };
    let tex = device.create_texture(&TextureDescriptor {
        label: Some("Replay capture"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = tex.create_view(&Default::default());
    let buffer = device.create_buffer(&BufferDescriptor {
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
    let full = std::env::var_os("ATLAS_FULL_UPLOADS").is_some();
    let mut frames = 0;
    let topology = city.mesh.geometry.vertices.as_ptr();
    for frame in 0..288 {
        if quick && ![0, 120, 180, 260].contains(&frame) {
            continue;
        }
        let camera = city.update(frame, labels)?;
        assert_eq!(city.mesh.geometry.vertices.as_ptr(), topology);
        let mut e = device.create_command_encoder(&Default::default());
        if frames == 0 || full {
            renderer.prepare(device, queue, &mut e, &city.mesh, sun);
        } else {
            assert!(renderer.refresh_vertices(
                queue,
                city.first_dynamic,
                &city.mesh.geometry.vertices[city.first_dynamic..]
            ));
        }
        frames += 1;
        assert!(renderer.redraw(
            device,
            queue,
            &mut e,
            &view,
            [size.width, size.height],
            camera,
            false
        ));
        e.copy_texture_to_buffer(
            tex.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.width * 4),
                    rows_per_image: None,
                },
            },
            size,
        );
        queue.submit([e.finish()]);
        buffer.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        device.poll(PollType::wait_indefinitely())?;
        save(
            &frame.to_string(),
            [size.width, size.height],
            &buffer.slice(..).get_mapped_range()?,
        )?;
        buffer.unmap();
    }
    println!(
        "{} renders, 1 hierarchy, {} vertices, {} prepares, {} bytes",
        frames,
        city.mesh.geometry.vertices.len(),
        renderer.prepare_count(),
        renderer.dynamic_mesh_bytes()
    );
    Ok(())
}

#[cfg(test)]
mod passes;
