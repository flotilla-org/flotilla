//! Compare retained lighting with the full panel authoring path on Metal.
use super::*;
use prism_world::{Renderer, SceneUpdate, Sun};
use wgpu::*;

#[test]
#[ignore = "requires Metal"]
fn panel_lamp_upload() -> Result<(), Box<dyn std::error::Error>> {
    let device = device()?;
    let (target, read, draw) = fixture(&device);
    let d = &device.0;
    let mut renderer = Renderer::new(d, FORMAT);
    let sample = |power| {
        use prism_panels::{study::Port, Reading};
        control_study::instrument().observe(|p| match p {
            Port::Pad(3) => Reading { position: None, light: Some(power) },
            _ => Reading::linked(Some(0.3)),
        })
    };
    let mut mesh = Mesh::default();
    let mut panel = sample(0.).retain(&mut mesh, Vec3::ZERO, 3.);
    let held = target();
    let current = target();
    draw(&mut renderer, &held, 0., Some((&mesh, SceneUpdate::Rebuild)));
    let before = read(&held)?;
    let bytes = renderer.dynamic_mesh_bytes();
    let contacts = renderer.contact_traffic();
    draw(&mut renderer, &current, 0.4, None);
    assert_eq!(renderer.contact_traffic().queued_bytes, contacts.queued_bytes);
    let bright = sample(1.);
    assert!(panel.refresh(&mut mesh, &bright));
    draw(&mut renderer, &current, 0., Some((&mesh, SceneUpdate::Fixed(&[]))));
    let lit = read(&current)?;
    assert_eq!(before, read(&held)?);
    assert!(lit != before);
    assert_eq!(renderer.prepare_count(), 1);
    assert_eq!(renderer.dynamic_mesh_bytes(), bytes);
    let delta = renderer.contact_traffic().queued_bytes - contacts.queued_bytes;
    assert_eq!(delta, size_of::<prism_world::PanelContacts>() as u64);
    draw(&mut renderer, &current, 0., Some((&mesh, SceneUpdate::Fixed(&[]))));
    assert_eq!(renderer.contact_traffic().queued_bytes, contacts.queued_bytes + delta);
    let mut reference = Mesh::default();
    bright.append(&mut reference, Vec3::ZERO, 3.);
    draw(&mut renderer, &current, 0., Some((&reference, SceneUpdate::Rebuild)));
    let full = read(&current)?;
    let max = full.iter().zip(&lit).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
    eprintln!("lamp table bytes {delta}, geometry 0, initial geometry {bytes}, full vs retained max {max}");
    assert!(max <= 1);
    Ok(())
}

fn device() -> Result<(Device, Queue), Box<dyn std::error::Error>> {
    let adapter = pollster::block_on(Instance::default().request_adapter(&Default::default()))?;
    let (d, q) = pollster::block_on(adapter.request_device(&Default::default()))?;
    Ok((d, q))
}

const FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;
type ResultBytes = Result<Vec<u8>, Box<dyn std::error::Error>>;
#[expect(clippy::type_complexity, reason = "three closures borrow the same temporary Metal test device")]
fn fixture(
    (d, q): &(Device, Queue),
) -> (
    impl Fn() -> Texture + '_,
    impl Fn(&Texture) -> ResultBytes + '_,
    impl Fn(&mut Renderer, &Texture, f32, Option<(&Mesh, SceneUpdate)>) + '_,
) {
    let format = FORMAT;

    let sun = Sun { direction: Vec3::new(-0.5, 0.9, 0.35).normalize(), time: 0., speed: 0., shaft: [0.; 4], bend: Default::default() };
    let shot = |x| Camera { eye: Vec3::new(x, 3., -2.), target: Vec3::ZERO, fov_y: 0.92 };
    let target = move || {
        d.create_texture(&TextureDescriptor {
            label: None,
            size: Extent3d { width: 512, height: 256, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    };
    let read = |tex: &Texture| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let buf = d.create_buffer(&BufferDescriptor {
            label: None,
            size: 512 * 256 * 4,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut e = d.create_command_encoder(&Default::default());
        e.copy_texture_to_buffer(
            tex.as_image_copy(),
            TexelCopyBufferInfo { buffer: &buf, layout: TexelCopyBufferLayout { bytes_per_row: Some(2048), ..Default::default() } },
            tex.size(),
        );
        q.submit([e.finish()]);
        buf.slice(..).map_async(MapMode::Read, |result| result.unwrap());
        d.poll(PollType::wait_indefinitely())?;
        let bytes = buf.slice(..).get_mapped_range()?.to_vec();
        Ok(bytes)
    };
    let draw = move |r: &mut Renderer, t: &Texture, x: f32, update: Option<(&Mesh, SceneUpdate)>| {
        let mut e = d.create_command_encoder(&Default::default());
        if let Some((mesh, change)) = update {
            r.update(d, q, &mut e, mesh, sun, change);
        }
        assert!(r.redraw(d, q, &mut e, &t.create_view(&Default::default()), [512, 256], shot(x), false));
        q.submit([e.finish()]);
    };
    (target, read, draw)
}
