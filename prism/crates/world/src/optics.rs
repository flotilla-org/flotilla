//! Run `buck2 run -c flotilla.release=true //prism:prism-world-unittest -- metal_studies --ignored --nocapture`
//! on macOS. Set PRISM_OPTICS_DIR to save 576×1024 RGBA comparisons.
use super::block_on;
use crate::{Camera, LightColors, Mesh, Renderer, Sun};
use wgpu::*;
#[cfg(feature = "performance")]
fn reference(name: &str) -> std::io::Result<Vec<u8>> {
    let dir = std::env::var_os("PRISM_REFERENCE_DIR").ok_or_else(|| {
        std::io::Error::other(
            "set PRISM_REFERENCE_DIR to the directory containing clay.rgba and lattice.rgba",
        )
    })?;
    let data = std::fs::read(std::path::PathBuf::from(dir).join(format!("{name}.rgba")))?;
    assert_eq!(data.len(), 9 * 576 * 1024 * 4);
    Ok(data)
}

type Check<T> = Result<T, Box<dyn std::error::Error>>;
type CaptureResult = Check<Vec<u8>>;
#[cfg(feature = "performance")]
fn capture(
    width: u32,
    height: u32,
    coverage: bool,
) -> Check<impl FnMut(&Mesh, crate::Camera, Sun, bool) -> Check<Vec<u8>>> {
    let mut render = capture_lit(width, height, coverage)?;
    Ok(move |mesh: &Mesh, camera, sun, original| {
        render(mesh, camera, sun, original, Default::default())
    })
}

fn capture_lit(
    width: u32,
    height: u32,
    coverage: bool,
) -> Check<impl FnMut(&Mesh, Camera, Sun, bool, LightColors) -> CaptureResult> {
    capture_shadow(width, height, coverage, Default::default())
}

fn capture_shadow(
    width: u32,
    height: u32,
    coverage: bool,
    options: crate::RendererOptions,
) -> Check<impl FnMut(&Mesh, Camera, Sun, bool, LightColors) -> CaptureResult> {
    let adapter = block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (device, queue) = block_on(adapter.request_device(&Default::default()))?;
    let format = TextureFormat::Rgba8UnormSrgb;

    let mut renderer = Renderer::with_options(&device, format, options);
    renderer.check_facing_targets(0);
    renderer.study_coverage_alpha = coverage;
    let size = Extent3d {
        width,
        height,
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
    Ok(move |mesh: &Mesh, camera, sun, original, colors| {
        renderer.light_colors = colors;
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.draw_with_lens(
            &device,
            &queue,
            &mut encoder,
            &view,
            size.width,
            size.height,
            mesh,
            camera,
            sun,
            original,
        );
        renderer.check_facing_targets(mesh.pairs.len());
        encoder.copy_texture_to_buffer(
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

        queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(MapMode::Read, |r| r.expect("readback failed"));
        device.poll(PollType::wait_indefinitely())?;
        let bytes = buffer.slice(..).get_mapped_range()?.to_vec();
        buffer.unmap();
        Ok(bytes)
    })
}
#[cfg(feature = "performance")]
#[test]
#[ignore = "requires Metal and external RGBA references"]
fn metal_studies() -> Result<(), Box<dyn std::error::Error>> {
    let mut render = capture(576, 1024, true)?;
    let dir = std::env::var_os("PRISM_OPTICS_DIR").map(std::path::PathBuf::from);
    for name in ["clay", "lattice"] {
        let original = reference(name)?;
        let lattice = name == "lattice";
        for i in 0..13 {
            let mut state = [0.; 8];
            state[0] = (7.5 + (if i < 9 { i } else { 3 }) as f32 * 0.25) * 60. / 142.;
            state[3] = 0.33;
            state[4] = 0.65;
            state[5] = 0.24;
            let mut mesh = Mesh::default();
            crate::clay::study(&mut mesh, state, lattice);
            let mut camera = crate::clay::camera(state, lattice);
            // Two extra pairs at beat 8.25 with a green plane crossing the middle.
            if i >= 9 {
                if i >= 11 {
                    camera.eye.z *= -1.;
                }
                if i == 10 || i == 12 {
                    let start = mesh.geometry.vertices.len() as u32;
                    for [x, y] in [[-1.2, -0.2], [1.2, -0.2], [1.2, 0.2], [-1.2, 0.2]] {
                        mesh.vertex(
                            glam::vec3(x, 1.65 + y, -0.16),
                            glam::Vec3::Z,
                            glam::Vec3::Y,
                            0.7,
                            2.,
                            0.,
                        );
                    }
                    mesh.geometry
                        .indices
                        .extend([0, 1, 2, 0, 2, 3].map(|j| j + start));
                }
            }
            let bytes = render(&mesh, camera, Sun::performance(state), i < 9)?;
            if let Some(dir) = &dir {
                std::fs::write(dir.join(format!("{name}-{i}.rgba")), &bytes)?;
            }
            if i < 9 {
                let mut errors = [0u64; 2];
                let start = i * bytes.len();
                for (j, (a, b)) in bytes.iter().zip(&original[start..]).enumerate() {
                    errors[usize::from(j % 4 == 3)] += u64::from(a.abs_diff(*b));
                }
                let pixels = (bytes.len() / 4) as f64;
                let rgb = errors[0] as f64 / (pixels * 3.);
                let matte = errors[1] as f64 / pixels;
                println!("{name} {i} RGB {rgb:.4} coverage {matte:.4}");
                assert!(rgb < 2. && matte < 1.);
            } else if i == 10 || i == 12 {
                // Both ends remain visible but some central samples must
                // occlude the plane, even from the opposite side.
                let row = &bytes[(512 * 576 * 4)..(513 * 576 * 4)];
                let green = |p: &[u8]| p[1] > 210 && p[0] < 100 && p[2] < 110;
                assert!(green(&row[60 * 4..]) && green(&row[516 * 4..]));
                assert!(
                    row[170 * 4..406 * 4]
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .filter(|p| !green(*p))
                        .count()
                        > 10
                );
            }
        }
    }
    Ok(())
}

// Hold the cars, water and camera still and sweep only the light field.
// The fixture housings stay in the same place in this diagnostic.
#[cfg(feature = "performance")]
#[test]
#[ignore = "requires Metal"]
fn strip_sweep() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{Camera, Ground, Input, World, RACE};
    use glam::Vec3;
    let dir = std::env::var_os("PRISM_OPTICS_DIR").map(std::path::PathBuf::from);
    let ground = Ground::road(&[0.4; 256]);
    let mut world = World::default();
    let state = [0., 0., 0., 0., 0., 0., 6., 0.];
    world.extract(
        &RACE,
        &Input {
            ground: Ground::road(&[0.4; 256]),
            state,
            fingers: [None; 2],
        },
    );
    let target = world.output.cars()[0].unwrap().cabin;
    let camera = Camera {
        eye: target + Vec3::new(2.9, 1.8, -4.7),
        target,
        fov_y: 0.52,
    };
    let mesh = &mut world.output.mesh;
    let mut capture = capture(960, 540, false)?;
    let mut render = |mesh: &Mesh| capture(mesh, camera, Sun::performance(state), false);
    mesh.lights = Default::default();
    let dark = render(mesh)?;
    let mut energy = vec![];
    for z in [-7., -4., -2., 0., 2., 4., 7.] {
        let mut rig = Mesh::default();
        crate::geometry::course(&mut rig, &ground, (10. - z) / RACE.speed);
        mesh.lights = rig.lights;
        let image = render(mesh)?;
        let change: u64 = dark
            .iter()
            .zip(&image)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        println!("lamp z={z} total byte change {change}");
        energy.push(change);
        if let Some(dir) = &dir {
            std::fs::write(dir.join(format!("strip-{z}.rgba")), image)?;
        }
    }
    assert!(energy[3] > energy[0] && energy[3] > energy[6]);
    mesh.lights = Default::default();
    assert!(render(mesh)? == dark);
    Ok(())
}

#[cfg(feature = "performance")]
#[test]
#[ignore = "requires a Metal device"]
fn offscreen_foam_lights_a_downward_facing_panel() -> Check<()> {
    use glam::{vec3, Vec3};
    let mut render = capture(256, 256, false)?;
    let mut mesh = Mesh::default();
    // The plate fills the lens. A ray through its centre reflects straight
    // down into the water, which is completely outside the camera frustum.
    let n = vec3(0., -1., 1.).normalize();
    for (x, y) in [(-1., -0.6), (1., -0.6), (1., 0.6), (-1., 0.6)] {
        mesh.vertex(vec3(x, 1. + y, y), n, Vec3::splat(0.38), 0.16, 0., 3.);
    }
    for (x, z) in [(-3., -2.), (-3., 2.), (3., 2.), (3., -2.)] {
        mesh.vertex(vec3(x, 0., z), Vec3::Y, Vec3::ONE, 0., 0., 0.9);
    }
    mesh.geometry
        .indices
        .extend([0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7]);
    mesh.water_indices = 6..12;
    let camera = crate::Camera {
        eye: vec3(0., 1., 3.),
        target: Vec3::Y,
        fov_y: 0.26,
    };
    for enabled in [true, false, true] {
        mesh.pairs.clear();
        if enabled {
            let mut pair = crate::FacingPair::default();
            pair.lateral[3] = -1.;
            mesh.pairs.push(pair);
        }
        let mut red = |foam| -> Check<u8> {
            for v in &mut mesh.geometry.vertices[4..] {
                v.color[3] = foam;
            }
            let pixels = render(&mesh, camera, Sun::performance([0.; 8]), false)?;
            Ok(pixels[(128 * 256 + 128) * 4])
        };
        let clear = red(0.)?;
        let white = red(1.)?;
        if enabled {
            assert!(white > clear.saturating_add(24), "{clear} -> {white}");
        } else {
            assert_eq!(clear, white);
        }
    }
    Ok(())
}

#[cfg(feature = "performance")]
#[test]
#[ignore = "requires a Metal device"]
fn an_offscreen_launch_changes_the_pane_until_a_crest_intervenes() -> Check<()> {
    use crate::{swell, Camera, Ground, Input, World};
    use glam::Vec3;
    let mut world = World::default();
    let mut state = [0., 0., 0., 0.2, 0., 0., 15., 0.];
    for tick in 0..=108 {
        state[0] = tick as f32 / 60.;
        world.extract(
            &swell::COURSE,
            &Input {
                ground: Ground::sea(&[0.; 256], &[[0.; 3]; 256]),
                state,
                fingers: [None; 2],
            },
        );
    }
    let mesh = &mut world.output.mesh;
    let [a, b] = swell::fleet(world.pool.as_ref().unwrap(), mesh, state);
    let bow = Camera {
        eye: a.cabin + a.axes * Vec3::new(-1.61, 0.78, 2.93),
        target: a.cabin + a.axes * Vec3::new(0., -0.23, 0.39),
        fov_y: 0.59,
    };
    let camera = Camera {
        target: bow
            .matrix(1.6)
            .inverse()
            .project_point3(Vec3::new(0.32, 0.14, 0.5)),
        fov_y: 0.128,
        ..bow
    };
    let sun = Sun {
        speed: swell::SPEED,
        direction: Vec3::new(-0.64, 0.54, 0.8).normalize(),
        ..Sun::performance(state)
    };
    let mut render = capture(640, 400, false)?;
    let trailing = mesh.geometry.vertices.len() + mesh.rigid[0].source.geometry.vertices.len();
    mesh.bake_rigid();
    let view = camera.matrix(1.6);
    assert!(mesh.geometry.vertices[trailing..].iter().all(|vertex| {
        let p = view.project_point3(Vec3::from_slice(&vertex.position));
        p.x.abs() > 1. || p.y.abs() > 1.
    }));
    for blocked in [false, true] {
        if blocked {
            let mid = (a.cabin.z + b.cabin.z) / 2.;
            for i in &mesh.geometry.indices
                [mesh.water_indices.start as usize..mesh.water_indices.end as usize]
            {
                let p = &mut mesh.geometry.vertices[*i as usize].position;
                if (p[2] - mid).abs() < 0.95 {
                    p[1] = 1.4;
                }
            }
        }
        let mut frame = |packed: u32| -> Check<Vec<u8>> {
            for vertex in &mut mesh.geometry.vertices[trailing..] {
                if vertex.position[3] == 20. {
                    vertex.color[2] = packed as f32;
                }
            }
            render(mesh, camera, sun, false)
        };
        let red = frame(0x0000ff)?;
        let green = frame(0x00ff00)?;
        let pixels = red
            .as_chunks::<4>()
            .0
            .iter()
            .zip(green.as_chunks::<4>().0.iter())
            .filter(|(r, g)| r[0] > g[0].saturating_add(8) && g[1] > r[1].saturating_add(8))
            .count();
        eprintln!("intervening crest {blocked}, {pixels} colour-responsive pixels");
        if blocked {
            assert_eq!(pixels, 0);
        } else {
            assert!(pixels > 100);
        }
    }
    Ok(())
}

#[cfg(feature = "performance")]
#[test]
#[ignore = "requires Metal"]
fn named_strip_lights_survive_growth_reorder_and_removal() -> Check<()> {
    use crate::{Camera, Ground, Input, StripLight, World, RACE};
    use glam::{vec3, Vec3};
    let mut world = World::default();
    let state = [0., 0., 0., 0., 0., 0., 6., 0.];
    let input = Input {
        ground: Ground::road(&[0.4; 256]),
        state,
        fingers: [None; 2],
    };
    world.extract(&RACE, &input);
    let target = world.output.cars()[0].unwrap().cabin;
    let camera = Camera {
        eye: target + vec3(2.9, 1.8, -4.7),
        target,
        fov_y: 0.52,
    };
    let mut capture = capture(512, 320, false)?;
    let mut draw = |w: &mut World| {
        capture(
            w.extract(&RACE, &input),
            camera,
            Sun::performance(state),
            false,
        )
    };
    let original = draw(&mut world)?;
    let mut ids = vec![];
    for i in 0..21 {
        let light = StripLight::new(
            target + vec3((i as f32 - 10.) * 0.15, 2., 0.),
            0.1 * i as f32,
            [1.5, 0.12],
            vec3(1.2, 0.4, 0.1),
        )?;
        ids.push(world.emitters.mount(&format!("softbox.{i}"), light)?);
    }
    let bright = draw(&mut world)?;
    assert_eq!(world.output.mesh.lights().len(), 27);
    let changed = original
        .as_chunks::<4>()
        .0
        .iter()
        .zip(bright.as_chunks::<4>().0.iter())
        .filter(|(a, b)| a != b)
        .count();
    assert!(changed > 500);
    // Expose a light beyond the previous six-slot and initial buffer sizes.
    for &id in &ids[..20] {
        *world.emitters.get_mut(id).unwrap() = StripLight::new(Vec3::Y, 0., [1., 1.], Vec3::ZERO)?;
    }
    let last = draw(&mut world)?;
    assert_ne!(last, original);
    world.emitters.swap_order(ids[0], ids[20]).unwrap();
    assert_eq!(last, draw(&mut world)?);
    for &id in &ids[..20] {
        world.emitters.remove(id).unwrap();
    }
    assert_eq!(last, draw(&mut world)?);
    world.emitters.remove(ids[20]).unwrap();
    assert_eq!(original, draw(&mut world)?);
    eprintln!(
        "{changed} pixels changed with 21 additional panels. Exact 6 → 27 → 7 → 6 restoration."
    );
    Ok(())
}

#[cfg(feature = "performance")]
#[test]
#[ignore = "requires Metal"]
fn independent_car_materials_match_local_placement() -> Check<()> {
    use crate::geometry::coupe::Space;
    use crate::{Camera, Coupe, CoupePose};
    use glam::vec3;
    let mut capture = capture(512, 320, false)?;
    let pose = CoupePose::level(vec3(0., 0., 0.), 0.25, 0.4);
    let camera = Camera {
        eye: vec3(3., 2.4, -5.),
        target: vec3(0., 0.7, 0.),
        fov_y: 0.72,
    };
    let sun = Sun::performance([0.; 8]);
    for bake in [false, true] {
        let mut render = |space| {
            let mut mesh = Mesh::default();
            Coupe::Cyan.append_in(&mut mesh, &pose, Some(0.5), space);
            if bake {
                mesh.bake_rigid();
            }
            capture(&mesh, camera, sun, false)
        };
        let local = render(Space::Course)?;
        let fixed = render(Space::World)?;
        let changed = local
            .as_chunks::<4>()
            .0
            .iter()
            .zip(fixed.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        eprintln!("baked={bake} changed={changed}");
        assert_eq!(changed, 0);
    }
    Ok(())
}

#[cfg(feature = "performance")]
#[test]
#[ignore = "requires Metal"]
fn independent_facing_cameras_follow_their_own_geometry() -> Check<()> {
    use crate::{Camera, Coupe, CoupePose};
    use glam::vec3;
    let mut capture = capture(1024, 512, false)?;
    let camera = Camera {
        eye: vec3(0., 2.5, -9.),
        target: vec3(0., 0.55, 0.),
        fov_y: 0.83,
    };
    let sun = Sun::performance([0.; 8]);
    for bake in [false, true] {
        let mut mesh = Mesh::default();
        for x in [-3.6, 3.6] {
            let poses = [-1.4, 1.4].map(|dx| CoupePose::level(vec3(x + dx, 0., 0.), 0., 0.));
            Coupe::place_pair(&mut mesh, &poses, Some([0.2, 0.7]));
        }
        if bake {
            mesh.bake_rigid();
        }
        let original = capture(&mesh, camera, sun, false)?;
        for slot in [1, 0] {
            // Keep the camera, shadow map, axles and visible geometry fixed.
            // Move just the atlas above its subjects.
            let saved = mesh.pairs[slot];
            for center in &mut mesh.pairs[slot].centers {
                center[1] += 10.;
            }
            let changed = capture(&mesh, camera, sun, false)?;
            let mut counts = [0; 2];
            for (i, (a, b)) in original
                .as_chunks::<4>()
                .0
                .iter()
                .zip(changed.as_chunks::<4>().0.iter())
                .enumerate()
            {
                if a != b {
                    counts[(i % 1024) / 512] += 1;
                }
            }
            eprintln!("baked={bake} pair={slot} changed pixels={counts:?}");
            assert!(counts[slot] > 10);
            assert_eq!(counts[1 - slot], 0);
            mesh.pairs[slot] = saved;
        }
        mesh.pairs.swap(0, 1);
        assert_eq!(original, capture(&mesh, camera, sun, false)?);
        let removed = mesh.pairs.pop().unwrap();
        let _ = capture(&mesh, camera, sun, false)?;
        mesh.pairs.push(removed);
        assert_eq!(original, capture(&mesh, camera, sun, false)?);
    }
    Ok(())
}

#[cfg(feature = "performance")]
#[test]
#[ignore = "requires Metal"]
fn sky_ground_and_mist_are_independent_of_facing_cameras() -> Check<()> {
    use crate::{Camera, Coupe, CoupePose, Sky, Spray};
    use glam::{vec3, Vec3};
    let mut render = capture(640, 384, false)?;
    let camera = Camera {
        eye: vec3(0., 3., -8.),
        target: vec3(0., 0.65, 0.),
        fov_y: 0.92,
    };
    let sun = Sun::performance([0., 0., 0., 0., 0., 0., 6., 0.]);
    let mut mesh = Mesh::default();
    for (x, z) in [(-5., -4.), (-5., 4.), (5., 4.), (5., -4.)] {
        mesh.vertex(vec3(x, 0., z), Vec3::Y, Vec3::splat(0.4), 0.45, 0., -4.);
    }
    mesh.geometry.indices.extend([0, 1, 2, 0, 2, 3]);
    let mut cars = Mesh::default();
    for x in [-3., -1., 1., 3.] {
        Coupe::Rose.place(&mut cars, &CoupePose::level(vec3(x, 0., 0.), 0., 0.), None);
    }
    assert!(cars.pairs.is_empty());
    let count = |a: &[u8], b: &[u8]| {
        a.as_chunks::<4>()
            .0
            .iter()
            .zip(b.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a != b)
            .count()
    };
    for mist in [false, true] {
        if mist {
            mesh.geometry.indices.clear();
            // Only airborne droplets remain. All are behind the last car.
            for i in 0..8 {
                mesh.spray.push(Spray {
                    center_radius: [2.44, 0.68, -2.25 - i as f32 * 0.1, 0.14],
                    velocity_density: [0., 0., 0., 1.],
                });
            }
        }
        mesh.road_vehicles.clone_from(&cars.road_vehicles);
        let all = render(&mesh, camera, sun, false)?;
        let last = mesh.road_vehicles.pop().unwrap();
        let less = render(&mesh, camera, sun, false)?;
        eprintln!(
            "fourth vehicle, mist={mist}, changed={}",
            count(&all, &less)
        );
        assert!(count(&all, &less) > 100);
        mesh.road_vehicles.push(last);
        assert_eq!(all, render(&mesh, camera, sun, false)?);
    }
    let mut skies: Vec<Vec<u8>> = vec![];
    for sky in [Sky::Sea, Sky::Clear, Sky::Canyon] {
        mesh.environment.sky = sky;
        let image = render(&mesh, camera, sun, false)?;
        for previous in &skies {
            assert!(count(previous, &image) > 1000);
        }
        skies.push(image);
    }
    Ok(())
}

#[cfg(feature = "performance")]
#[test]
#[ignore = "requires Metal"]
fn loaded_finish_matches_baked_contact_on_metal() -> Check<()> {
    use crate::{tyre, Camera, Coupe, CoupePose};
    use glam::{vec3, Mat3, Vec3};
    use std::sync::LazyLock;
    // Isolate a production wheel. Give its tread the same metal finish with
    // and without deformation, so a dropped load flag can't pass unnoticed.
    static WHEELS: LazyLock<[Mesh; 2]> = LazyLock::new(|| {
        let mut car = Mesh::default();
        Coupe::Cyan.append_in(
            &mut car,
            &CoupePose::level(Vec3::ZERO, 0., 0.),
            None,
            crate::geometry::coupe::Space::World,
        );
        let wheel = car
            .rigid
            .iter()
            .map(|part| &part.source)
            .find(|m| {
                m.geometry
                    .vertices
                    .iter()
                    .any(|v| v.position[3] == tyre::RUBBER)
            })
            .unwrap();
        [false, true].map(|load| {
            let mut m = Mesh::default();
            m.geometry.indices.clone_from(&wheel.geometry.indices);
            m.geometry.vertices.clone_from(&wheel.geometry.vertices);
            for v in &mut m.geometry.vertices {
                if v.position[3] == tyre::RUBBER {
                    v.position[3] = if load {
                        crate::deformation::Deformation::LoadedTyre.encode(3.)
                    } else {
                        3.
                    };
                    v.color = [0.85, 0.32, 0.08, 0.1];
                }
            }
            m
        })
    });
    let mut capture = capture(512, 320, false)?;
    let camera = Camera {
        eye: vec3(0.52, -0.42, -0.78),
        target: vec3(0., -0.29, 0.),
        fov_y: 0.36,
    };
    let mut render = |load: bool, bake: bool| {
        let mut mesh = Mesh::default();
        mesh.place_rigid(&WHEELS[load as usize], Vec3::ZERO, Mat3::IDENTITY);
        if bake {
            mesh.bake_rigid();
        }
        capture(&mesh, camera, Sun::performance([0.; 8]), false)
    };
    let rigid = render(false, false)?;
    let live = render(true, false)?;
    let baked = render(true, true)?;
    let changed = |reference: &[u8]| {
        live.as_chunks::<4>()
            .0
            .iter()
            .zip(reference.as_chunks::<4>().0)
            .filter(|(a, b)| a != b)
            .count()
    };
    let signal = changed(&rigid);
    let error = changed(&baked);
    eprintln!("loaded vs rigid {signal} pixels, loaded vs CPU {error} pixels");
    assert!(signal > 1000);
    assert!(error * 100 < signal);
    Ok(())
}

#[test]
#[ignore = "requires a GPU"]
fn point_strip_and_sun_share_stock_surface() -> Check<()> {
    use crate::{Camera, LightColors, LocalLight, Material, Vertex};
    use glam::{vec3, Vec3};
    let mut mesh = Mesh::default();
    for (x, y) in [(-2., -1.), (2., -1.), (2., 1.), (-2., 1.)] {
        mesh.push_vertex(Vertex::world(
            vec3(x, y, 0.),
            Vec3::Z,
            Vec3::splat(0.18),
            0.45,
            0.,
            Material::Opaque,
        ));
    }
    mesh.geometry.indices.extend([0, 1, 2, 0, 2, 3]);
    let camera = Camera {
        eye: Vec3::Z * 3.,
        target: Vec3::ZERO,
        fov_y: 0.72,
    };
    let sun = Sun {
        direction: vec3(0., 1., 1.).normalize(),
        time: 0.,
        speed: 0.,
        bend: Default::default(),
        shaft: [0.; 4],
    };
    let strip = LocalLight::new(vec3(0., 1.2, 1.), 0., [3., 0.6], vec3(0., 0., 4.))?;
    let point = |x| LocalLight::point(vec3(x, -0.6, 0.7), 0.12, vec3(1.8, 0., 0.));
    let mut render = capture_lit(512, 256, false)?;
    let mut draw = |direct: bool, lights: &[LocalLight]| {
        mesh.set_lights(lights);
        let colors = LightColors {
            direct: if direct { [0., 1., 0.] } else { [0.; 3] },
            ..Default::default()
        };
        render(&mesh, camera, sun, false, colors)
    };
    let baseline = draw(true, &[strip])?;
    // Looking down -Z with the stock left-handed lens puts +X on the left.
    let left = draw(true, &[strip, point(1.)?])?;
    let right = draw(true, &[strip, point(-1.)?])?;
    let no_sun = draw(false, &[strip, point(1.)?])?;
    let no_strip = draw(true, &[point(1.)?])?;
    assert_eq!(baseline, draw(true, &[strip])?);
    assert_eq!(baseline, draw(true, &[strip, point(18.)?])?);
    if let Some(dir) = std::env::var_os("PRISM_OPTICS_DIR").map(std::path::PathBuf::from) {
        for (name, frame) in [
            ("off", &baseline),
            ("left", &left),
            ("right", &right),
            ("no-sun", &no_sun),
            ("no-strip", &no_strip),
        ] {
            std::fs::write(dir.join(format!("point-{name}.rgba")), frame)?;
        }
    }
    // Same pixels must respond to all three sources. The point lies below
    // most of the surface, where a downward strip would contribute nothing.
    let mut common = 0;
    let mut moved = [0; 2];
    for i in 0..512 * 256 {
        let p = i * 4;
        if left[p] > baseline[p].saturating_add(2)
            && left[p + 1] > no_sun[p + 1].saturating_add(2)
            && left[p + 2] > no_strip[p + 2].saturating_add(2)
        {
            common += 1;
        }
        let side = usize::from(i % 512 >= 256);
        if [left[p], right[p]][side] > [right[p], left[p]][side].saturating_add(8) {
            moved[side] += 1;
        }
    }
    eprintln!("{common} pixels received all three sources, {moved:?} followed the lamp");
    assert!(common > 1000 && moved.iter().all(|&n| n > 1000));
    Ok(())
}

#[test]
#[ignore = "requires a GPU"]
fn receiver_plane_rejects_self_shadow_and_keeps_a_cast_shadow() -> Check<()> {
    use crate::{Material, Vertex};
    use glam::{vec3, Vec3};
    let camera = Camera {
        eye: Vec3::Z * 3.,
        target: Vec3::ZERO,
        fov_y: 0.72,
    };
    let sun = Sun {
        direction: vec3(0.37, 1., 0.44).normalize(),
        time: 0.,
        speed: 0.,
        bend: Default::default(),
        shaft: [0.; 4],
    };
    let mut mesh = Mesh::default();
    let panel = |mesh: &mut Mesh, p: Vec3, r: f32| {
        let first = mesh.geometry.vertices.len() as u32;
        for (x, y) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
            mesh.push_vertex(Vertex::world(
                p + vec3(x, y, 0.) * r,
                Vec3::Z,
                Vec3::splat(0.48),
                0.82,
                0.,
                Material::Opaque,
            ));
        }
        mesh.geometry
            .indices
            .extend([0, 1, 2, 0, 2, 3].map(|i| i + first));
    };
    panel(&mut mesh, Vec3::ZERO, 2.5);
    // At 2048 the ordinary wall is already smooth for many angles.
    // A coarser map makes the change across one filter footprint measurable.
    let renderer = |receiver_plane_shadows| {
        capture_shadow(
            512,
            256,
            false,
            crate::RendererOptions {
                shadow_size: Some(1024),
                receiver_plane_shadows,
                ..Default::default()
            },
        )
    };
    let mut stock = renderer(false)?;
    let mut adjusted = renderer(true)?;
    let colors = LightColors {
        direct: [3.; 3],
        ground: [0.; 3],
        sky: [0.; 3],
        rim: [0.; 3],
    };
    // A grazing light should leave a uniform matte wall. Measure the
    // second difference along the steep axis away from silhouette edges.
    let variation = |v: &[u8]| -> i64 {
        (32..224)
            .flat_map(|y| (96..416).map(move |x| (y * 512 + x) * 4))
            .map(|i| (v[i - 2048] as i64 - 2 * v[i] as i64 + v[i + 2048] as i64).abs())
            .sum()
    };
    let mut total = [0; 2];
    for angle in [0.14, 0.18, 0.24, 0.3, 0.37, 0.44, 0.58, 0.85] {
        let sun = Sun {
            direction: vec3(angle, 1., angle).normalize(),
            ..sun
        };
        let a = stock(&mesh, camera, sun, true, colors)?;
        let b = adjusted(&mesh, camera, sun, true, colors)?;
        assert!(variation(&b) <= variation(&a));
        total[0] += variation(&a);
        total[1] += variation(&b);
        eprintln!(
            "wall at {angle} variation {} -> {}",
            variation(&a),
            variation(&b)
        );
    }
    // A thin backlit sheet has no direct diffuse light here. Ambient
    // illumination still depends on visibility from the sun.
    let back = Sun {
        direction: vec3(0.3, 1., -0.3).normalize(),
        ..sun
    };
    let ambient = LightColors {
        ground: [0.45; 3],
        sky: [0.45; 3],
        ..colors
    };
    let before = stock(&mesh, camera, back, true, ambient)?;
    let after = adjusted(&mesh, camera, back, true, ambient)?;
    eprintln!(
        "backlit variation {} -> {}",
        variation(&before),
        variation(&after)
    );
    assert!(variation(&after) * 2 < variation(&before));
    let b = adjusted(&mesh, camera, sun, true, colors)?;
    // The blocker sits above the centre of the image. Its projected
    // shadow crosses the centre, clear of the blocker's own silhouette.
    panel(&mut mesh, sun.direction * 0.54, 0.14);
    let c = adjusted(&mesh, camera, sun, true, colors)?;
    let i = 4 * (128 * 512 + 256);
    eprintln!("wall centre {} -> {}", b[i], c[i]);
    assert!(total[1] * 2 < total[0]);
    assert!(c[i].saturating_add(30) < b[i]);
    Ok(())
}
