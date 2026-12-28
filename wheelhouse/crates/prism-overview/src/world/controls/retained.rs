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
    // A late invalid range must fall back before even the first upload.
    let prior = renderer.dynamic_mesh_bytes();
    let count = renderer.prepare_count();
    let ranges = [0..4, 4..reference.vertices.len() + 1];
    draw(&mut renderer, &current, 0., Some((&reference, SceneUpdate::Fixed(&ranges))));
    assert_eq!(renderer.prepare_count(), count + 1);
    let fallback = renderer.dynamic_mesh_bytes() - prior;
    let prior = renderer.dynamic_mesh_bytes();
    draw(&mut renderer, &current, 0., Some((&reference, SceneUpdate::Rebuild)));
    assert_eq!(fallback, renderer.dynamic_mesh_bytes() - prior);

    // Submit a small layout, release its CPU state, then grow the same
    // renderer before polling or reading either output.
    let small = || {
        let layout = control_study::Prepared::parse(
            r#"{"format":"prism.panel/1","plate":"360x216",
            "controls":[{"id":"key-1","part":"key","x":0,"z":0,"tint":"cyan"}]}"#,
        )
        .unwrap();
        let mut m = Mesh::default();
        layout.sample([0.; 6], [1.; 15]).append(&mut m, Vec3::ZERO, 3.);
        m
    };
    draw(&mut renderer, &current, 0., Some((&small(), SceneUpdate::Rebuild)));
    let single = read(&current)?;
    assert_ne!(single, full);
    let mut growing = Renderer::new(d, FORMAT);
    draw(&mut growing, &held, 0., Some((&small(), SceneUpdate::Rebuild)));
    draw(&mut growing, &current, 0., Some((&reference, SceneUpdate::Rebuild)));
    drop(growing);
    assert!(read(&held)? == single);
    assert!(read(&current)? == full);
    // Publish two layouts in order. Both lenses borrow one extraction, while
    // the first pair of outputs remains displayed across the second upload.
    use prism_core::instances::Instances;
    use prism_panels::{study::Prepared, Frame};
    let key = |tint: &str| {
        let json = r#"{"format":"prism.panel/1","plate":"360x216",
            "controls":[{"id":"key-1","part":"key","x":0,"z":0,"tint":"cyan"}]}"#;
        Prepared::parse(&json.replace("cyan", tint)).unwrap()
    };
    let mut bindings = Instances::default();
    let first = bindings.mount("port", key("cyan")).unwrap();
    let second = bindings.mount("starboard", key("amber")).unwrap();
    let mut frames = Instances::<Frame>::default();
    let mut views = Renderer::new(d, FORMAT);
    let mut publish = |sources: &Instances<Prepared>| {
        frames.project_from(sources, |id, source| source.sample([0.; 6], [if id == second { 0.4 } else { 1. }; 15]));
        let mut pair = Mesh::default();
        for (frame, x) in frames.iter().zip([-1., 1.]) {
            frame.append(&mut pair, Vec3::X * x, 1.7);
        }
        let outputs = [target(), target()];
        draw(&mut views, &outputs[0], 0., Some((&pair, SceneUpdate::Rebuild)));
        let bytes = views.dynamic_mesh_bytes();
        let materials = views.contact_traffic().queued_bytes;
        draw(&mut views, &outputs[1], 0.6, None);
        assert_eq!(views.dynamic_mesh_bytes(), bytes);
        assert_eq!(views.contact_traffic().queued_bytes, materials);
        (outputs, pair)
    };
    let (old, old_mesh) = publish(&bindings);
    let replacement = bindings.replace(first, key("amber")).unwrap();
    let (new, new_mesh) = publish(&bindings);
    assert_eq!(views.prepare_count(), 2);
    assert_eq!(frames.resolve("port"), Some(replacement));
    assert_eq!(frames.resolve("starboard"), Some(second));
    eprintln!("two revisions, two lenses each, geometry {} material {}", views.dynamic_mesh_bytes(), views.contact_traffic().queued_bytes);
    for (i, x) in [0., 0.6].into_iter().enumerate() {
        let a = read(&old[i])?;
        let b = read(&new[i])?;
        assert!(a != b);
        for (mesh, pixels) in [(&old_mesh, a), (&new_mesh, b)] {
            draw(&mut renderer, &current, x, Some((mesh, SceneUpdate::Rebuild)));
            assert!(read(&current)? == pixels);
        }
    }
    // One input tick, three independent changes. Keep the old images alive
    // without waiting for the device between revisions.
    use crate::testing::ALLOCS;
    use prism_panels::Layout;
    let project = |json: &str| bright.projection(Layout::parse(json).unwrap().into()).unwrap();
    let compact = r#"{"format":"prism.panel/1","plate":"360x216","controls":[
        {"id":"strip-1","part":"strip","x":-60,"tint":"cyan"},
        {"id":"key-4","part":"key","x":60,"z":0,"tint":"cyan"}]}"#;
    let original = project(compact);
    let tint = project(&compact.replace("cyan", "amber"));
    let shifted = project(&compact.replace("cyan", "amber").replace("-60", "-95"));
    let source = original.apply(&bright).unwrap();
    let mut active = Mesh::default();
    let mut retained = source.clone().retain(&mut active, Vec3::ZERO, 3.);
    let snapshots: [_; 6] = std::array::from_fn(|_| target());
    draw(&mut views, &snapshots[0], 0., Some((&active, SceneUpdate::Rebuild)));
    let bytes = views.dynamic_mesh_bytes();
    let initial = views.contact_traffic().queued_bytes;
    ALLOCS.set(0);
    assert!(retained.refresh(&mut active, &source));
    assert_eq!(ALLOCS.get(), 0);
    ALLOCS.set(0);
    let warm = tint.apply(&bright).unwrap();
    assert!(retained.refresh(&mut active, &warm));
    assert_eq!(ALLOCS.get(), 0);
    draw(&mut views, &snapshots[1], 0., Some((&active, SceneUpdate::Fixed(&[]))));
    let tinted = views.contact_traffic().queued_bytes;
    assert_eq!(tinted - initial, 2 * delta);
    ALLOCS.set(0);
    let invert = |frame: &Frame| frame.map_lights(|id, _, light| if id == "key-4" { 1. - light } else { light });
    let feedback = invert(&bright);
    let inverted = tint.apply(&feedback).unwrap();
    assert!(retained.refresh(&mut active, &inverted));
    assert_eq!(ALLOCS.get(), 0);
    draw(&mut views, &snapshots[2], 0., Some((&active, SceneUpdate::Fixed(&[]))));
    assert_eq!(views.dynamic_mesh_bytes(), bytes);
    assert_eq!(views.contact_traffic().queued_bytes - tinted, delta);
    let moved = shifted.apply(&feedback).unwrap();
    assert!(!retained.refresh(&mut active, &moved));
    let mut replacement = Mesh::default();
    let mut next = moved.clone().retain(&mut replacement, Vec3::ZERO, 3.);
    draw(&mut views, &snapshots[3], 0., Some((&replacement, SceneUpdate::Rebuild)));
    let replaced = views.dynamic_mesh_bytes();
    assert!(replaced > bytes);
    draw(&mut views, &snapshots[4], 0.6, None);
    assert_eq!(views.dynamic_mesh_bytes(), replaced);
    // The producer advances while the first lens still displays the old tick.
    let later = shifted.apply(&invert(&sample(0.25))).unwrap();
    assert!(next.refresh(&mut replacement, &later));
    draw(&mut views, &snapshots[5], 0.6, Some((&replacement, SceneUpdate::Fixed(&[]))));
    assert_eq!(views.dynamic_mesh_bytes(), replaced);
    drop((active, retained, replacement, next, original, tint, shifted));
    let mut prior = None;
    let expected = [(&source, 0.), (&warm, 0.), (&inverted, 0.), (&moved, 0.), (&moved, 0.6), (&later, 0.6)];
    for (i, (frame, camera)) in expected.into_iter().enumerate() {
        let frozen = read(&snapshots[i])?;
        let mut fresh = Mesh::default();
        frame.append(&mut fresh, Vec3::ZERO, 3.);
        draw(&mut renderer, &current, camera, Some((&fresh, SceneUpdate::Rebuild)));
        assert!(read(&current)? == frozen, "retained view {i} differed from direct draw");
        assert!(prior.as_ref() != Some(&frozen));
        prior = Some(frozen);
    }
    eprintln!("tint bytes {}, feedback bytes {delta}, geometry 0", tinted - initial);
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

#[test]
#[ignore = "requires Metal"]
fn independent_panel_replacement() -> Result<(), Box<dyn std::error::Error>> {
    use prism_panels::{study::Prepared, Frame};
    use prism_world::Assembly;
    let device = device()?;
    let (target, read, draw) = fixture(&device);
    let mut retained = Renderer::new(&device.0, FORMAT);
    let mut direct = Renderer::new(&device.0, FORMAT);
    let single = |color: &str| {
        let json = r#"{"format":"prism.panel/1","plate":"360x216",
            "controls":[{"id":"key-1","part":"key","x":0,"z":0,"tint":"cyan"}]}"#;
        Prepared::parse(&json.replace("cyan", color)).unwrap().sample([0.; 6], [1.; 15])
    };
    let cyan = single("cyan");
    let amber = single("amber");
    let wide = control_study::instrument().sample([0.35; 6], [0.5; 15]);
    let make = |frame: &Frame, x: f32| {
        let mut local = Mesh::default();
        frame.clone().retain(&mut local, Vec3::ZERO, 1.6);
        Assembly { source: local.into(), translation: Vec3::X * x, palette: vec![], contacts: Default::default() }
    };
    let bytes = |m: &Assembly| (size_of_val(m.source.vertices.as_slice()) + size_of_val(m.source.indices.as_slice())) as u64;
    let mut scene = Mesh::default();
    // A world-local table precedes both assembly tables.
    let _base = amber.clone().retain(&mut scene, Vec3::Z * 0.85, 0.55);
    let left = make(&cyan, -1.);
    let right = make(&amber, 1.);
    let initial = bytes(&left) + bytes(&right);
    let a = scene.assemblies.mount("left", left).unwrap();
    let b = scene.assemblies.mount("right", right).unwrap();
    let mut outputs = Vec::new();
    let mut publish = |mesh: &Mesh, expected: u64, change: SceneUpdate| {
        let before = retained.assembly_upload_bytes();
        let pair = [target(), target()];
        draw(&mut retained, &pair[0], 0., Some((mesh, change)));
        draw(&mut retained, &pair[1], 0.6, None);
        assert_eq!(retained.assembly_upload_bytes() - before, expected);
        outputs.push(pair);
    };
    publish(&scene, initial, SceneUpdate::Rebuild);
    let larger = make(&wide, -1.);
    let changed = bytes(&larger);
    let next = scene.assemblies.replace(a, larger).unwrap();
    assert!(scene.assemblies.get(a).is_none());
    publish(&scene, changed, SceneUpdate::Rebuild);
    scene.assemblies.swap_order(next, b).unwrap();
    // A stale producer reports fixed topology. Same count, different bases.
    publish(&scene, 0, SceneUpdate::Fixed(&[]));
    scene.assemblies.remove(next).unwrap();
    publish(&scene, 0, SceneUpdate::Rebuild);
    drop(scene);
    drop(retained);
    let reference = target();
    let mut prior = None;
    for (i, left) in [Some(&cyan), Some(&wide), Some(&wide), None].into_iter().enumerate() {
        let mut full = Mesh::default();
        amber.append(&mut full, Vec3::Z * 0.85, 0.55);
        if let Some(frame) = left {
            frame.append(&mut full, -Vec3::X, 1.6);
        }
        amber.append(&mut full, Vec3::X, 1.6);
        for (j, x) in [0., 0.6].into_iter().enumerate() {
            draw(&mut direct, &reference, x, Some((&full, SceneUpdate::Rebuild)));
            let actual = read(&outputs[i][j])?;
            let expected = read(&reference)?;
            let differences = actual.iter().zip(&expected).filter(|(a, b)| a != b).count();
            assert_eq!(differences, 0, "revision {i}, camera {j}");
            if j == 0 {
                assert_eq!(prior.as_ref() == Some(&actual), i == 2);
                prior = Some(actual);
            }
        }
    }
    eprintln!("independent panel geometry uploads {initial}, {changed}, 0, 0");
    Ok(())
}
