//! Slipstream and Swell meshes at repeatable inspection angles. Outputs RGBA8.
use glam::Vec3;
use prism_world::{Camera, Mesh, Renderer, Sun};
use std::{fs, path::Path};
use wgpu::*;
#[path = "../src/support.rs"]
mod support;
use support::block_on;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let output = std::env::args_os().nth(1).expect("output directory");
    let out = Path::new(&output);
    fs::create_dir_all(out)?;
    let adapter = block_on(Instance::default().request_adapter(&Default::default()))?;
    let (device, queue) = block_on(adapter.request_device(&Default::default()))?;
    let format = TextureFormat::Rgba8UnormSrgb;

    let mut renderer = Renderer::new(&device, format);
    let size = Extent3d {
        width: 1600,
        height: 1000,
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
    });
    let view = tex.create_view(&Default::default());
    let buffer = device.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(size.width * size.height * 4),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let light = std::cell::Cell::new(Sun::performance([0.; 8]));
    let mut render = |mesh: &Mesh, camera: Camera| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.draw(
            &device,
            &queue,
            &mut encoder,
            &view,
            size.width,
            size.height,
            mesh,
            camera,
            light.get(),
        );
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
        let pixels = buffer.slice(..).get_mapped_range()?.to_vec();
        buffer.unmap();
        Ok(pixels)
    };
    use prism_world::{Ground, Input, World, RACE};
    let mode = std::env::args().nth(2);
    let bake = mode.as_deref() == Some("--bake");
    let mut world = World::default();
    // Exercise the same named producer and camera publications as Orbit.
    world.select(&RACE, &[&prism_world::TOUCH])?;
    let subject = world.mount_behaviour(&RACE, "pursuit", &prism_world::COUPES)?;
    world.mount_behaviour(&RACE, "road", &prism_world::TRACKSIDE)?;
    if matches!(mode.as_deref(), Some("--launch" | "--launch-bake")) {
        use prism_world::swell;
        let mut drive = prism_world::BoatDrive {
            seconds: 0.,
            lead: 0.2,
        };
        let mut state = [0., 0., 0., drive.lead, 0., 0., 15., 0.];
        for tick in 0..=108 {
            drive.seconds = tick as f32 / 60.;
            state[0] = drive.seconds;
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
        let poses = drive.fleet(world.pool.as_ref().unwrap(), mesh);
        if mode.as_deref() == Some("--launch-bake") {
            mesh.bake_rigid();
        }
        eprintln!(
            "streamed {} vertices, {} triangles",
            mesh.vertices.len(),
            mesh.triangle_count()
        );
        light.set(Sun {
            speed: swell::SPEED,
            direction: Vec3::new(-0.64, 0.54, 0.8).normalize(),
            ..Sun::performance(state)
        });
        for (side, pose) in poses.iter().enumerate() {
            for (name, eye, target) in [
                (
                    "stern",
                    Vec3::new(0.82, 0.51, -2.56),
                    Vec3::new(0., -0.18, -0.77),
                ),
                (
                    "helm",
                    Vec3::new(1.83, 0.85, 0.79),
                    Vec3::new(0., -0.08, 0.09),
                ),
                (
                    "bow",
                    Vec3::new(-1.61, 0.78, 2.93),
                    Vec3::new(0., -0.23, 0.39),
                ),
            ] {
                let camera = Camera {
                    eye: pose.cabin + pose.axes * eye,
                    target: pose.cabin + pose.axes * target,
                    fov_y: 0.59,
                };
                // Same eye, narrow field around the trailing boat in the
                // curved pane. Keep the six existing comparisons intact.
                if name == "bow" && side == 0 {
                    let target = camera
                        .matrix(1.6)
                        .inverse()
                        .project_point3(Vec3::new(0.32, 0.14, 0.5));
                    let pane = Camera {
                        target,
                        fov_y: 0.128,
                        ..camera
                    };
                    fs::write(out.join("pane.rgba"), render(mesh, pane)?)?;
                }
                fs::write(
                    out.join(format!("{name}-{side}.rgba")),
                    render(mesh, camera)?,
                )?;
            }
        }
        return Ok(());
    }
    if matches!(mode.as_deref(), Some("--spray" | "--spray-film")) {
        use std::io::Write;
        let film = mode.as_deref() == Some("--spray-film");
        let mut output = std::io::stdout().lock();
        for tick in 0..300 {
            let time = tick as f32 / 60.;
            let drive = prism_world::RaceDrive {
                seconds: time,
                lead: 0.28 * (time * 2.).cos(),
            };
            let state = [drive.seconds, 0., 0., drive.lead, 0., 0., 6., 0.];
            let wave = std::array::from_fn(|i| {
                let z = i as f32 * 0.2 - 12.;
                let distance = time * RACE.speed + z;
                0.24 + 0.76 * ((distance - 35.).min(67. - distance) / 5.).clamp(0., 1.)
            });
            world.extract(
                &RACE,
                &Input {
                    ground: Ground::road(&wave),
                    state,
                    fingers: [None; 2],
                },
            );
            if !film && ![60, 117, 150, 245].contains(&tick) {
                continue;
            }
            if !film {
                eprintln!(
                    "tick {tick} streamed vertices {} triangles {}",
                    world.output.mesh.vertices.len(),
                    world.output.mesh.triangle_count(),
                );
            }
            light.set(Sun::performance(state));
            let chase = prism_world::low_chase(
                [size.width, size.height],
                Default::default(),
                world.observations(subject).unwrap().cars(),
            );
            if film {
                output.write_all(&render(&world.output.mesh, chase)?)?;
            } else {
                let sole = world.output.contacts[0].sole.with_y(0.);
                let tyre = Camera {
                    eye: sole + Vec3::new(-1.47, 0.37, -1.57),
                    target: sole + Vec3::new(-0.09, 0.22, -0.43),
                    fov_y: 0.63,
                };
                for (label, camera) in [
                    ("chase", chase),
                    ("side", prism_world::Shot::Race(drive).camera(1)),
                    ("tyre", tyre),
                ] {
                    fs::write(
                        out.join(format!("{label}-{tick}.rgba")),
                        render(&world.output.mesh, camera)?,
                    )?;
                }
            }
        }
        return Ok(());
    }
    if mode.as_deref() == Some("--trackside") {
        for (name, time) in [("straight", 0.), ("bend", 0.57)] {
            let state = [time, 0., 0., 0., 0., 0., 6., 0.];
            let bend = if time == 0. {
                Default::default()
            } else {
                prism_world::Bend::circuit(time, 1.)
            };
            world.extract(
                &RACE,
                &Input {
                    ground: Ground::road(&[0.4; 256]).with_course(bend),
                    state,
                    fingers: [None; 2],
                },
            );
            let mesh = &mut world.output.mesh;
            if std::env::args().any(|s| s == "--bake") {
                mesh.bake_rigid();
            }
            light.set(Sun {
                bend,
                speed: if time == 0. { 0. } else { RACE.speed },
                ..Sun::performance(state)
            });
            let rail = 6. - time * RACE.speed;
            let gate = 10. - time * RACE.speed;
            for (label, eye, target, fov_y) in [
                ("rail", [2.87, 0.68, rail - 1.64], [4.42, 0.37, rail], 0.68),
                ("lamp", [-0.35, 3.43, gate - 2.28], [-1.9, 4.92, gate], 0.75),
                ("portal", [0., 1.2, gate - 9.], [0., 2.62, gate], 0.86),
            ] {
                let camera = bend.camera(Camera {
                    eye: eye.into(),
                    target: target.into(),
                    fov_y,
                });
                fs::write(
                    out.join(format!("{name}-{label}.rgba")),
                    render(mesh, camera)?,
                )?;
            }
        }
        return Ok(());
    }
    if mode.as_deref() == Some("--wing") {
        let lane = (&[0.4; 256], &[[0.15; 3]; 256]);
        let mut twin = prism_world::TwinRoad::new([lane, lane]);
        for step in 0..=8 {
            let level = step as f32 / 8.;
            twin.faders = Some([level, 1. - level]);
            world.extract(
                &RACE,
                &Input {
                    ground: Ground::road(lane.0).with_twin(Some(&twin)),
                    state: [0., 0., 0., 0., 0., 0., 6., 0.],
                    fingers: [None; 2],
                },
            );
            for (side, car) in world
                .observations(subject)
                .unwrap()
                .cars()
                .iter()
                .enumerate()
            {
                let car = car.as_ref().unwrap();
                let target = car.cabin + car.axes * Vec3::new(0., 0.33, -1.86);
                let camera = Camera {
                    eye: target + car.axes * Vec3::new(0.41, -0.17, -2.18),
                    target,
                    fov_y: 0.62,
                };
                fs::write(
                    out.join(format!("wing-{side}-{step}.rgba")),
                    render(&world.output.mesh, camera)?,
                )?;
            }
        }
        return Ok(());
    }
    if mode.as_deref() == Some("--arches") {
        for tick in [0, 90, 510] {
            let time = tick as f32 / 60.;
            let bend = prism_world::Bend::circuit(time, 1.);
            let state = [time, 0., 0., 0., 0., 0., 6., 0.];
            world.extract(
                &RACE,
                &Input {
                    ground: Ground::road(&[1.; 256]).with_course(bend),
                    state,
                    fingers: [None; 2],
                },
            );
            light.set(Sun {
                bend,
                ..Sun::performance(state)
            });
            for (label, wheel, sign) in [("left", 4, -1.), ("right", 5, 1.)] {
                let target = world.output.contacts[wheel].sole + Vec3::Y * 0.45;
                let camera = bend.camera(Camera {
                    eye: target + Vec3::new(sign * 1.49, -0.05, -0.56),
                    target,
                    fov_y: 0.68,
                });
                fs::write(
                    out.join(format!("{label}-{tick}.rgba")),
                    render(&world.output.mesh, camera)?,
                )?;
            }
        }
        return Ok(());
    }
    if mode.as_deref() == Some("--shore") {
        // The lane crests straddle the water plane. Millimetre steps expose
        // discontinuities when a submerged crest breaks the surface.
        for (name, lift) in [("low", -0.001), ("level", 0.), ("high", 0.001)] {
            let bands = std::array::from_fn(|i| {
                let h = 0.19 + lift + 0.09 * ((i as f32 - 60.) * 0.17).sin();
                [(h / 0.4).powi(2) / 3_f32.sqrt(); 3]
            });
            let lane = (&[0.4; 256], &bands);
            let twin = prism_world::TwinRoad::new([lane, lane]);
            let drive = prism_world::RaceDrive {
                seconds: 0.,
                lead: 0.2,
            };
            let state = [drive.seconds, 0., 0., drive.lead, 0., 0., 6., 0.];
            world.extract(
                &RACE,
                &Input {
                    ground: Ground::road(&[0.4; 256]).with_twin(Some(&twin)),
                    state,
                    fingers: [None; 2],
                },
            );
            let camera = prism_world::Shot::Race(drive).camera(1);
            fs::write(
                out.join(format!("{name}.rgba")),
                render(&world.output.mesh, camera)?,
            )?;
        }
        return Ok(());
    }
    if mode.as_deref() == Some("--pass") {
        use std::io::Write;
        let mut output = std::io::stdout().lock();
        // 8 s at 60 Hz. Approach B, hold the door in frame while A
        // passes, then leave through the space between the lanes.
        for tick in 0..480 {
            let seconds = tick as f32 / 60.;
            let lead = 0.34 * ((seconds - 4.) * 0.85).sin();
            world.extract(
                &RACE,
                &Input {
                    ground: Ground::road(&[0.4; 256]),
                    state: [seconds, 0., 0., lead, 0., 0., 6., 0.],
                    fingers: [None; 2],
                },
            );
            let pose = world.observations(subject).unwrap().cars()[1].unwrap();
            let h = ((seconds - 4.) / 4.).powi(5);
            let target = pose.cabin - Vec3::Y * 0.16;
            let eye = target + pose.axes * Vec3::new(-1.95, 0.02 + 0.6 * h.abs(), -0.11 + 4.9 * h);
            output.write_all(&render(
                &world.output.mesh,
                Camera {
                    eye,
                    target,
                    fov_y: 0.70,
                },
            )?)?;
        }
        return Ok(());
    }
    world.extract(
        &RACE,
        &Input {
            ground: Ground::road(&[0.4; 256]),
            state: [0., 0., 0., 0., 0., 0., 6., 0.],
            fingers: [None; 2],
        },
    );
    if bake {
        world.output.mesh.bake_rigid();
    }
    let mesh = &world.output.mesh;
    println!(
        "Scene {} streamed vertices, {} triangles",
        mesh.vertices.len(),
        mesh.triangle_count()
    );
    for (name, i, offset) in [
        ("flank", 1, [-1.95, 0.02, -0.11]),
        ("flank-a", 0, [1.95, 0.02, 0.11]),
        ("waterline", 1, [-2.54, 0.21, 0.19]),
        ("tail", 0, [2.6, 0.7, -4.6]),
        ("nose", 0, [2.9, 0.6, 4.8]),
        ("side", 1, [-3.05, 0.27, -0.45]),
        ("rear", 1, [-1.7, 0.28, -4.85]),
        ("valance", 1, [-0.61, 0.12, -1.43]),
        ("valance-a", 0, [0.61, 0.12, -1.43]),
    ] {
        let pose = world.observations(subject).unwrap().cars()[i].unwrap();
        let target = if name.starts_with("valance") {
            pose.cabin + pose.axes * Vec3::new(0., -0.31, -1.96)
        } else if name == "waterline" {
            pose.cabin.with_y(0.)
        } else {
            pose.cabin - Vec3::Y * 0.16
        };
        let camera = Camera {
            eye: target + pose.axes * Vec3::from_array(offset),
            target,
            fov_y: match name {
                "waterline" => 1.28,
                "side" => 1.08,
                _ => 0.70,
            },
        };
        fs::write(out.join(format!("{name}.rgba")), render(mesh, camera)?)?;
    }
    // Expose the front shoulder at road level on a dry, flat crest.
    for (name, time) in [("tyre", 0.), ("tyre-roll", 0.013)] {
        let mut dry = World::default();
        dry.extract(
            &RACE,
            &Input {
                ground: Ground::road(&[1.; 256]),
                state: [time, 0., 0., 0., 0., 0., 6., 0.],
                fingers: [None; 2],
            },
        );
        let target = dry.output.contacts[7].sole + Vec3::Y * 0.29;
        if bake {
            dry.output.mesh.bake_rigid();
        }
        let camera = Camera {
            eye: target + Vec3::new(0.95, -0.10, 0.94),
            target,
            fov_y: 0.67,
        };
        fs::write(
            out.join(format!("{name}.rgba")),
            render(&dry.output.mesh, camera)?,
        )?;
    }
    // Co-moving lens. Shift only the separation at the same course time.
    for (name, lead) in [("ahead", 0.20), ("behind", -0.20)] {
        let mut moving = World::default();
        moving.extract(
            &RACE,
            &Input {
                ground: Ground::road(&[0.4; 256]),
                state: [0., 0., 0., lead, 0., 0., 6., 0.],
                fingers: [None; 2],
            },
        );
        if bake {
            moving.output.mesh.bake_rigid();
        }
        let pose = moving.output.cars()[1].unwrap();
        let target = pose.cabin - Vec3::Y * 0.16;
        fs::write(
            out.join(format!("{name}.rgba")),
            render(
                &moving.output.mesh,
                Camera {
                    eye: target + pose.axes * Vec3::new(-1.95, 0.02, -0.11),
                    target,
                    fov_y: 0.70,
                },
            )?,
        )?;
    }
    Ok(())
}
