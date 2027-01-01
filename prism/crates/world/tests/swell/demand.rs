use prism_core::schedule::Schedule;
use prism_world::{swell, Ground, Input, Mesh, World};

fn sample(tick: u64) -> Input<'static> {
    let t = tick as f32 / 60.;
    Input {
        ground: Ground::sea(&[0.; 256], &[[0.; 3]; 256]),
        state: [t, 0., 0., (4. * t).cos(), 0., 0., 15., 0.],
        fingers: [matches!(tick, 121 | 296).then_some([0., 1.]), None],
    }
}

fn snapshot(world: &mut World, tick: u64) -> [(glam::Vec3, glam::Mat3); 2] {
    let input = sample(tick);
    world.extract(&swell::COURSE, &input);
    swell::fleet(
        world.pool.as_ref().unwrap(),
        &mut world.output.mesh,
        input.state,
    )
    .map(|boat| (boat.cabin, boat.axes))
}

fn replay(mut observe: impl FnMut(u64, [bool; 2], &Mesh, &Mesh)) {
    let mut schedule = Schedule::new([60, 10]);
    let mut shared = World::default();
    let mut continuous = World::default();
    let mut next = 0;
    for (name, range, visible, expected) in [
        ("foreground", 0..60, [true, false], [60, 0, 60, 0]),
        ("paired", 60..120, [true, true], [60, 10, 60, 0]),
        ("thumbnail", 120..180, [false, true], [0, 10, 10, 45]),
        ("hidden", 180..300, [false, false], [0; 4]),
        ("restored", 300..360, [true, true], [60, 10, 60, 71]),
    ] {
        let mut views = [0; 2];
        let mut snapshots = 0;
        let mut contacts = 0;
        for tick in range {
            let reference = snapshot(&mut continuous, tick);
            let due = schedule.due(tick * 1_000_000 / 60, visible);
            assert_eq!(due, [visible[0], visible[1] && tick % 6 == 0]);
            if !due.contains(&true) {
                continue;
            }

            let oldest = (tick + 1).saturating_sub(swell::COURSE.horizon);
            for missed in next.max(oldest)..tick {
                shared.advance_hidden(&swell::COURSE, &sample(missed), &[], &[], false);
                contacts += 1;
            }
            next = tick + 1;
            let poses = snapshot(&mut shared, tick);
            snapshots += 1;
            assert_eq!(poses, reference, "boat poses at {tick}");
            assert!(shared.fluid == continuous.fluid, "wake at {tick}");
            let mesh = &shared.output.mesh;
            let baseline = &continuous.output.mesh;
            assert!(
                mesh.geometry.vertices == baseline.geometry.vertices
                    && mesh.geometry.indices == baseline.geometry.indices,
                "surface at {tick}"
            );
            for (count, draw) in views.iter_mut().zip(due) {
                *count += u32::from(draw);
            }
            observe(tick, due, mesh, baseline);
        }
        assert_eq!(
            [views[0], views[1], snapshots, contacts],
            expected,
            "{name}"
        );
        println!(
            "{name} foreground={} thumbnail={} snapshots={snapshots} contact_only={contacts}",
            views[0], views[1]
        );
    }
}

#[test]
fn demand_preserves_the_continuous_wake() {
    replay(|_, _, _, _| {});
}

#[path = "../../examples/visual/gpu.rs"]
mod gpu;

#[test]
#[ignore = "offscreen comparison requires a graphics adapter"]
fn demand_shares_preparation_and_matches_independent_draws() -> gpu::Check<()> {
    check_views(false)
}

#[test]
#[ignore = "offscreen comparison requires a graphics adapter"]
fn five_views_share_one_wake_in_both_orders() -> gpu::Check<()> {
    check_views(true)
}

fn check_views(five: bool) -> gpu::Check<()> {
    use prism_world::{Composition, Renderer, Sun, ViewRole};
    use wgpu::*;
    let (d, q) = gpu::open()?;
    let format = TextureFormat::Rgba8UnormSrgb;
    let mut shared = Renderer::new(&d, format);
    let mut separate = Renderer::new(&d, format);
    let targets = [
        (512, 288, 0, ViewRole::Primary),
        (128, 72, 2, ViewRole::Observer),
        (512, 288, 1, ViewRole::Observer),
        (128, 72, 3, ViewRole::Observer),
        (512, 288, 2, ViewRole::Observer),
    ]
    .into_iter()
    .take(if five { 5 } else { 2 })
    .map(|(width, height, camera, role)| {
        let size = Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = d.create_texture(&TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let buffer = d.create_buffer(&BufferDescriptor {
            label: None,
            size: u64::from(width * height * 4),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let view = texture.create_view(&Default::default());
        (texture, view, buffer, swell::camera(camera), role)
    })
    .collect::<Vec<_>>();
    // Swell keeps three HDR images per size (lit, reflection, refraction).
    // Native MSAA colour/depth and single-sample water depth are transient.
    let wet = |w, h| prism_world::LensTargets {
        extent: [w, h],
        stored_bytes: u64::from(w * h) * 24,
        transient_bytes: u64::from(w * h) * (4 * (8 + 4) + 4),
    };
    let full = wet(512, 288);
    let small = wet(128, 72);
    let mut views = [0; 5];

    replay(|tick, due, mesh, baseline| {
        let sun = Sun {
            direction: glam::vec3(-0.4, 0.2, 1.).normalize(),
            time: tick as f32 / 60.,
            speed: 0.,
            shaft: [0.; 4],
            bend: Default::default(),
        };
        let draw = |renderer: &mut Renderer, i: usize, update: Option<&Mesh>| {
            let (texture, view, buffer, camera, role) = &targets[i];
            let size = texture.size();
            let mut encoder = d.create_command_encoder(&Default::default());
            assert!(renderer.compose_for(
                &d,
                &q,
                &mut encoder,
                view,
                [size.width, size.height],
                update.map(|m| (m, sun)),
                Composition::Single {
                    camera: *camera,
                    original: false
                },
                *role,
            ));
            encoder.copy_texture_to_buffer(
                texture.as_image_copy(),
                TexelCopyBufferInfo {
                    buffer,
                    layout: TexelCopyBufferLayout {
                        bytes_per_row: Some(size.width * 4),
                        ..Default::default()
                    },
                },
                size,
            );
            q.submit([encoder.finish()]);
            buffer.slice(..).map_async(MapMode::Read, |r| r.unwrap());
            d.poll(PollType::wait_indefinitely()).unwrap();
            let pixels = buffer.slice(..).get_mapped_range().unwrap().to_vec();
            buffer.unmap();
            pixels
        };
        let mut update = Some(mesh);
        let group = five && due == [true, true];
        // Alternate the first extent as well as the camera. A shared facing
        // capture must not inherit the first window's pixel footprint.
        let order = if group {
            match (tick / 6) % 4 {
                0 => [3, 4, 2, 1, 0],
                1 => [4, 3, 2, 1, 0],
                2 => [1, 0, 2, 3, 4],
                _ => [0, 1, 2, 3, 4],
            }
        } else {
            [0, 1, 2, 3, 4]
        };
        for i in order {
            if !due.get(i).copied().unwrap_or(group) {
                continue;
            }
            let actual = draw(&mut shared, i, update.take());
            let expected = draw(&mut separate, i, Some(baseline));
            assert!(
                actual == expected,
                "view {i} at tick {tick}, order {order:?}"
            );
            let (pixels, _) = actual.as_chunks::<4>();
            assert!(pixels.iter().any(|pixel| pixel != &pixels[0]));
            views[i] += 1;
            separate.finish_observers();
        }
        shared.finish_observers();
        let targets = shared.observer_targets();
        let expected = match tick {
            0..60 => (full, None),
            120..180 => (small, Some(full)),
            _ if group && matches!(order[0], 1 | 3) => (small, Some(full)),
            _ => (full, Some(small)),
        };
        assert_eq!((targets.first, targets.second), expected, "tick {tick}");
        assert_eq!(targets.shadow_bytes, 2048 * 2048 * 4);
        assert_eq!(separate.observer_targets().second, None);
        if matches!(tick, 0 | 60 | 120 | 300) {
            println!("tick={tick} {targets:?}");
        }
        if tick == 174 {
            // The thumbnail was first on the last visible tick. Release
            // discards the larger slot and restoration must recreate it.
            shared.release_audience();
            let hidden = shared.observer_targets();
            assert_eq!(hidden.first, small);
            assert_eq!(hidden.second, None);
            assert_eq!(hidden.shadow_bytes, targets.shadow_bytes);
            println!("hidden {hidden:?}");
        }
    });

    let extra = if five { 20 } else { 0 };
    assert_eq!(views, [180, 30, extra, extra, extra]);
    assert_eq!(shared.prepare_count(), 190);
    assert_eq!(separate.prepare_count(), if five { 270 } else { 210 });
    assert_eq!(shared.shadow_passes(), 190);
    for (name, renderer) in [("shared", shared), ("separate", separate)] {
        println!(
            "{name} prepares={} shadows={} dynamic_bytes={}",
            renderer.prepare_count(),
            renderer.shadow_passes(),
            renderer.dynamic_mesh_bytes()
        );
    }
    Ok(())
}
