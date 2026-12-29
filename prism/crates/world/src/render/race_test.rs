//! Same-tick camera sharing on the live race pipeline. No app or asset loader.
use crate::block_on as wait;
use crate::{
    Aperture, Composition, Grade, Ground, Input, Livery, Renderer, RendererOptions, Sun, World,
    COUPES, RACE, TRACKSIDE,
};
use std::time::Instant;
use wgpu::*;
#[test]
#[ignore = "requires Metal"]
fn same_tick_race() -> Result<(), Box<dyn std::error::Error>> {
    compare(false)
}

#[test]
#[ignore = "requires Metal"]
fn interleaved_race() -> Result<(), Box<dyn std::error::Error>> {
    compare(true)
}

fn compare(two_cameras: bool) -> Result<(), Box<dyn std::error::Error>> {
    let adapter = wait(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (d, q) = wait(adapter.request_device(&Default::default()))?;
    let format = TextureFormat::Rgba8UnormSrgb;
    let mut renderer = Renderer::new(&d, format);
    let mut reference = Vec::new();
    for fresh in [true, false, false, true] {
        renderer.release_audience();
        assert!(renderer.views.spare.is_none());
        renderer.force_fresh = fresh;
        renderer.finishes = Default::default();
        let frames = run(&mut renderer, &d, &q, format, two_cameras)?;
        if reference.is_empty() {
            reference = frames;
        } else {
            for (index, (actual, expected)) in frames.iter().zip(&reference).enumerate() {
                assert!(actual == expected, "race image {index} changed");
            }
            assert_eq!(frames.len(), reference.len());
        }
    }
    // Learn demand on a first visit, then prepare only those effects for
    // an identical visit with a new renderer. No hardcoded race pass list.
    use crate::{Effect, PipelineWarmup};
    let effects = [
        Effect::Facing,
        Effect::Glass,
        Effect::Water,
        Effect::ReflectedGlass,
        Effect::Guide,
        Effect::Study,
    ];
    let mut observed = Vec::new();
    for prepare in [false, true] {
        let mut deferred = Renderer::with_options(
            &d,
            format,
            RendererOptions {
                defer_effects: true,
                ..Default::default()
            },
        );
        let pending = |r: &Renderer| effects.map(|effect| r.pending_pipelines(effect).count());
        let initial = pending(&deferred);
        if prepare {
            let jobs: Vec<_> = observed
                .iter()
                .flat_map(|&effect| deferred.pending_pipelines(effect))
                .collect();
            assert!(!jobs.is_empty());
            let start = Instant::now();
            let worker = std::thread::spawn(move || jobs.into_iter().all(PipelineWarmup::prepare));
            assert!(worker.join().unwrap());
            eprintln!(
                "prepared {observed:?} in {} us",
                start.elapsed().as_micros()
            );
        }
        let before = pending(&deferred);
        let frames = run(&mut deferred, &d, &q, format, two_cameras)?;
        let after = pending(&deferred);
        if prepare {
            assert_eq!(before, after, "draw needed an unprepared pass");
        } else {
            for (i, effect) in effects.into_iter().enumerate() {
                if after[i] < initial[i] {
                    observed.push(effect);
                }
            }
        }
        assert_eq!(frames.len(), reference.len());
        for (index, (actual, expected)) in frames.iter().zip(&reference).enumerate() {
            assert!(actual == expected, "deferred race image {index} changed");
        }
    }
    Ok(())
}

fn run(
    renderer: &mut Renderer,
    d: &Device,
    q: &Queue,
    format: TextureFormat,
    two_cameras: bool,
) -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
    let initial_prepares = renderer.prepare_count();
    let initial_hits = renderer.resolved_reuses();
    let mut captured = Vec::new();
    let mut world = World::default();
    world.select(&RACE, &[&crate::TOUCH])?;
    let subject = world.mount_behaviour(&RACE, "cars", &COUPES)?;
    world.mount_behaviour(&RACE, "road", &TRACKSIDE)?;
    let dims = [1280, 720];
    let size = Extent3d {
        width: dims[0],
        height: dims[1],
        depth_or_array_layers: 1,
    };
    let texture = |name| {
        d.create_texture(&TextureDescriptor {
            label: Some(name),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    };
    let master = texture("operator");
    let monitor = two_cameras.then(|| texture("second operator").create_view(&Default::default()));
    let program = texture("audience");
    let view = master.create_view(&Default::default());
    let audience = program.create_view(&Default::default());
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(size.width * size.height * 4),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut costs = vec![];
    let mut shots = vec![];
    let export = std::env::var_os("PRISM_TRANSITION_CAPTURE").map(std::path::PathBuf::from);
    for tick in 0..72 {
        let time = tick as f32 / 60.;
        let state = [time, 0., 0., 0.28 * (time * 2.).cos(), 0., 0., 6., 0.];
        let wave = std::array::from_fn(|i| 0.35 + 0.25 * (i as f32 * 0.13 - time).sin());
        world.extract(
            &RACE,
            &Input {
                ground: Ground::road(&wave),
                state,
                fingers: [None; 2],
            },
        );
        let cam = crate::low_chase(
            dims,
            Default::default(),
            world.observations(subject).unwrap().cars(),
        );
        let incoming = (tick % 24) as f32 / 24.;
        let before = renderer.resolved_reuses();
        let start = Instant::now();
        let mut e = d.create_command_encoder(&Default::default());
        renderer.prepare(d, q, &mut e, &world.output.mesh, Sun::performance(state));
        assert!(renderer.compose(
            d,
            q,
            &mut e,
            &view,
            dims,
            None,
            Composition::Single {
                camera: cam,
                original: false
            }
        ));
        // Two independent operator views, then a program cut between them.
        let mut second = cam;
        if let Some(monitor) = &monitor {
            second.eye += glam::vec3(2.0, 1.5, 0.0);
            assert!(renderer.compose(
                d,
                q,
                &mut e,
                monitor,
                dims,
                None,
                Composition::Single {
                    camera: second,
                    original: false
                }
            ));
            if tick == 0 {
                assert!(
                    renderer.views.spare.is_none(),
                    "A,B alone retained extra pixels"
                );
            }
        }
        renderer.finishes[1].grading = Some(Grade::Silver.uniform());
        // The last eight frames deliberately change a physical material.
        if tick >= 64 {
            renderer.finishes[1].panels = "f29313/alloy,05fbff/gloss".parse::<Livery>()?.panels();
        }
        let shape = if tick < 24 {
            Aperture::Iris
        } else {
            Aperture::Star
        };
        assert!(renderer.compose(
            d,
            q,
            &mut e,
            &audience,
            dims,
            None,
            Composition::Reveal {
                cameras: [cam, second],
                shape,
                incoming,
                anchor: None
            }
        ));
        q.submit([e.finish()]);
        d.poll(PollType::wait_indefinitely())?;
        let micros = start.elapsed().as_micros();
        if tick == 0 {
            eprintln!("first encode+submit+wait {micros} us");
        }
        if (8..64).contains(&tick) {
            costs.push(micros);
        }
        assert_eq!(renderer.prepare_count() - initial_prepares, tick + 1);
        let expected = if renderer.force_fresh || (two_cameras && tick == 0) {
            0
        } else if tick % 24 == 0 || tick >= 64 {
            1
        } else {
            2
        };
        assert_eq!(renderer.resolved_reuses() - before, expected, "tick {tick}");
        if [0, 12, 41, 69].contains(&tick) {
            for (name, tex) in [("program", &program), ("master", &master)] {
                let mut e = d.create_command_encoder(&Default::default());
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
                q.submit([e.finish()]);
                read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
                d.poll(PollType::wait_indefinitely())?;
                let pixels = read.slice(..).get_mapped_range()?.to_vec();
                read.unmap();
                if let Some(dir) = export.as_ref().filter(|_| !renderer.force_fresh) {
                    std::fs::write(dir.join(format!("{name}-{tick}.rgba")), &pixels)?;
                }
                shots.push(pixels);
            }
            let [program, master] = shots.as_slice() else {
                unreachable!()
            };
            if tick == 0 {
                // No reveal interior on the very first frame.
                captured.append(&mut shots);
                continue;
            }
            // Compare away from the derivative feather on the reveal boundary.
            let (mut inside, mut outside) = (0, 0);
            for y in (0..720).step_by(7) {
                for x in (0..1280).step_by(7) {
                    let i = (y * 1280 + x) * 4;
                    let uv = [(x as f32 + 0.5) / 1280., (y as f32 + 0.5) / 720.];
                    let aspect = 1280. / 720.;
                    if shape.contains(uv, aspect, incoming - 0.025) {
                        assert_eq!(program[i], program[i + 1], "grade at {x},{y} tick {tick}");
                        assert_eq!(program[i], program[i + 2]);
                        inside += 1;
                    } else if !shape.contains(uv, aspect, incoming + 0.025) {
                        assert_eq!(
                            &program[i..i + 4],
                            &master[i..i + 4],
                            "outside at {x},{y} tick {tick}"
                        );
                        outside += 1;
                    }
                }
            }
            assert!(inside > 0 && outside > 0);
            captured.append(&mut shots);
        }
    }
    assert_eq!(
        renderer.views.spare.is_some(),
        !renderer.force_fresh && two_cameras
    );
    costs.sort_unstable();
    eprintln!(
        "1280x720 prepares={} saved={} encode+submit+wait us median={} p95={}",
        renderer.prepare_count() - initial_prepares,
        renderer.resolved_reuses() - initial_hits,
        costs[28],
        costs[53]
    );
    Ok(captured)
}

#[test]
#[ignore = "requires a graphics adapter"]
fn cropped_hdr_cannot_replace_the_full_observer_view() -> Result<(), Box<dyn std::error::Error>> {
    let adapter = wait(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (d, q) = wait(adapter.request_device(&Default::default()))?;
    let format = TextureFormat::Rgba8UnormSrgb;
    let mut renderer = Renderer::new(&d, format);
    let mut world = World::default();
    world.select(&RACE, &[&crate::TOUCH])?;
    let subject = world.mount_behaviour(&RACE, "cars", &COUPES)?;
    world.mount_behaviour(&RACE, "road", &TRACKSIDE)?;
    let state = [0., 0., 0., 0.2, 0., 0., 6., 0.];
    world.extract(
        &RACE,
        &Input {
            ground: Ground::road(&[0.5; 256]),
            state,
            fingers: [None; 2],
        },
    );
    let dims = [320, 192];
    let full = [0, 0, dims[0], dims[1]];
    let layout = Composition::Single {
        camera: crate::low_chase(
            dims,
            Default::default(),
            world.observations(subject).unwrap().cars(),
        ),
        original: false,
    };
    let target = d
        .create_texture(&TextureDescriptor {
            label: Some("observer"),
            size: Extent3d {
                width: dims[0],
                height: dims[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default());
    let mut e = d.create_command_encoder(&Default::default());
    renderer.prepare(&d, &q, &mut e, &world.output.mesh, Sun::performance(state));
    let crop = [76, 52, 83, 42];
    for (request, expected, reuse) in [
        (Some(crop), crop, false),
        (Some(crop), crop, true),
        (None, full, false),
        (Some([u32::MAX, 0, 2, 1]), full, true),
        (Some([20, 15, 0, 1]), full, true),
    ] {
        if let Some(rect) = request {
            renderer.defer_hdr_region(&d, rect);
        }
        let before = renderer.resolved_reuses();
        let role = if request.is_some() {
            crate::ViewRole::Primary
        } else {
            crate::ViewRole::Observer
        };
        assert!(renderer.compose_for(&d, &q, &mut e, &target, dims, None, layout, role));
        assert_eq!(renderer.take_deferred_hdr().is_some(), request.is_some());
        assert_eq!(
            renderer.views.image.resolved.as_ref().unwrap().coverage,
            expected
        );
        assert_eq!(renderer.resolved_reuses() > before, reuse);
    }
    q.submit([e.finish()]);
    d.poll(PollType::wait_indefinitely())?;
    Ok(())
}
