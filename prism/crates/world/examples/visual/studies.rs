//! The clay and lattice material studies at three beats, in their portrait gate.
use crate::gpu::{Check, Save};
use prism_world::{clay, Mesh, Renderer, Sun};
use wgpu::*;

pub fn capture(device: &Device, queue: &Queue, save: Save<'_>) -> Check<()> {
    let format = TextureFormat::Rgba8UnormSrgb;
    let mut renderer = Renderer::new(device, format);
    let size = Extent3d {
        width: 576,
        height: 1024,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("Study capture"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    let read = device.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(size.width * size.height * 4),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    for (name, lattice) in [("clay", false), ("lattice", true)] {
        for beat in [7.5, 8.5, 9.5] {
            let state = [beat * 60. / 142., 0., 0., 0.33, 0.65, 0.24, 0., 0.];
            let mut mesh = Mesh::default();
            clay::study(&mut mesh, state, lattice);
            let mut encoder = device.create_command_encoder(&Default::default());
            renderer.draw_with_lens(
                device,
                queue,
                &mut encoder,
                &view,
                size.width,
                size.height,
                &mesh,
                clay::camera(state, lattice),
                Sun::performance(state),
                true,
            );
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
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
            queue.submit([encoder.finish()]);
            read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
            device.poll(PollType::wait_indefinitely())?;
            save(
                &format!("{name}-{beat}"),
                [size.width, size.height],
                &read.slice(..).get_mapped_range()?,
            )?;
            read.unmap();
        }
    }
    Ok(())
}
