//! A Swell launch with an optional local interactive panel.
mod dawn;
mod depth;
#[cfg(feature = "window")]
mod live;
mod publication;
#[cfg(feature = "window")]
mod stack;
#[cfg(feature = "suspension")]
mod suspension;
mod take;

use glam::{vec3, Mat3, Vec3};
use pollster::block_on;
use prism_panels::{
    study::{self, Port},
    CapHit, Frame, Reading,
};
use prism_world::{
    swell, Camera, Composition, Ground, Input, Layer, Mesh, Renderer, Sun, ViewRole, World,
};
use std::{fs, path::PathBuf};
use wgpu::*;

const SIZE: [u32; 2] = [1280, 720];
const MM: f32 = 0.0016;

// Protective rail across the aft edge. These same local bounds participate in picking.
const LO: Vec3 = Vec3::new(-165., 0., -108.);
const HI: Vec3 = Vec3::new(165., 25., -102.);

fn block(mesh: &mut Mesh, center: Vec3, half: Vec3, scale: f32, color: Vec3, emission: f32) {
    for (n, u) in [(Vec3::X, Vec3::Y), (Vec3::Y, Vec3::Z), (Vec3::Z, Vec3::X)] {
        for normal in [n, -n] {
            let v = normal.cross(u);
            let start = mesh.vertices.len() as u32;
            for delta in [-u - v, u - v, u + v, -u + v] {
                let pos = center + half * (normal + delta);
                mesh.vertex(pos * scale, normal, color, 0.24, emission, 0.);
            }
            mesh.indices.extend([0, 1, 2, 0, 2, 3].map(|i| start + i));
        }
    }
}

fn rail(mesh: &mut Mesh, lit: f32) {
    block(
        mesh,
        (LO + HI) * 0.5,
        (HI - LO) * 0.5,
        MM,
        vec3(0.009, 0.015, 0.019),
        0.,
    );
    for i in 0..32 {
        let x = (i as f32 - 15.5) * 10.;
        let color = if i < 24 {
            vec3(0.016, 0.75, 0.96)
        } else {
            vec3(1., 0.35, 0.036)
        };
        let value = (lit * 32. - i as f32).clamp(0., 1.);
        let start = mesh.vertices.len() as u32;
        for (dx, y) in [(-4., 5.), (-4., 20.), (4., 20.), (4., 5.)] {
            mesh.vertex(
                vec3(x + dx, y, LO.z - 0.25) * MM,
                Vec3::NEG_Z,
                color * (0.025 + value),
                0.28,
                value * 6.,
                0.,
            );
        }
        mesh.indices.extend([0, 1, 2, 0, 2, 3].map(|i| start + i));
    }
}

#[derive(Clone, Copy)]
struct Mount {
    at: Vec3,
    axes: Mat3,
}

impl Mount {
    fn point(&self, mm: [f32; 3]) -> Vec3 {
        self.at + self.axes * Vec3::from(mm) * MM
    }
    fn attach(&self, mesh: &mut Mesh, frame: &Frame) {
        let start = mesh.vertices.len();
        frame.append(mesh, Vec3::ZERO, 360. * MM);
        self.transform(mesh, start);
        self.guard(mesh, frame);
    }
    fn guard(&self, mesh: &mut Mesh, frame: &Frame) {
        let start = mesh.vertices.len();
        rail(
            mesh,
            frame
                .layout()
                .ids()
                .zip(frame.readings())
                .find(|(id, _)| *id == "strip-2")
                .and_then(|(_, v)| v.light)
                .unwrap_or_default(),
        );
        self.transform(mesh, start);
    }
    fn transform(&self, mesh: &mut Mesh, start: usize) {
        for v in &mut mesh.vertices[start..] {
            let p = self.at + self.axes * Vec3::from_slice(&v.position);
            let n = self.axes * Vec3::from_slice(&v.normal);
            v.position[..3].copy_from_slice(&p.to_array());
            v.normal[..3].copy_from_slice(&n.to_array());
        }
    }
    fn pick<K: Eq>(&self, frame: &Frame, key: K, eye: Vec3, ray: Vec3) -> Option<CapHit<K>> {
        let inverse = self.axes.transpose() / MM;
        let origin = inverse * (eye - self.at);
        let direction = inverse * ray;
        let hit = frame.pick_cap_mm(key, origin.to_array(), direction.to_array())?;
        let a = (LO - origin) / direction;
        let b = (HI - origin) / direction;
        let near = a.min(b).max_element().max(0.);
        let far = a.max(b).min_element().min(hit.t());
        (near > far).then_some(hit)
    }
    fn cameras(&self) -> [Camera; 2] {
        [
            Camera {
                eye: self.at + vec3(1.25, 0.96, -3.78),
                target: self.at + vec3(0.48, 0.07, 0.38),
                fov_y: 0.77,
            },
            Camera {
                eye: self.at + self.axes * vec3(-0.2, 0.52, -0.5),
                target: self.at,
                fov_y: 0.68,
            },
        ]
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Sample {
    faders: [f32; 6],
    pads: [f32; 15],
}

impl Sample {
    fn playback(&self) -> Frame {
        study::instrument().observe(|port| {
            Reading::linked(Some(match *port {
                Port::Fader(i) => self.faders[i],
                Port::Pad(i) => self.pads[i],
            }))
        })
    }
}
fn signal(tick: u64) -> Sample {
    let t = tick as f32 / 60.;
    Sample {
        faders: std::array::from_fn(|i| 0.5 + 0.43 * (t * 3. + i as f32 * 1.22).sin()),
        pads: std::array::from_fn(|i| {
            if (i + tick as usize / 8).is_multiple_of(4) {
                1.
            } else {
                0.04
            }
        }),
    }
}

#[derive(Default)]
struct Sea {
    world: World,
    last: Option<u64>,
}

impl Sea {
    fn at(&mut self, tick: u64) -> Mount {
        let first = self
            .last
            .filter(|&n| n < tick && tick - n < swell::COURSE.horizon)
            .map_or_else(
                || {
                    self.world = World::default();
                    tick.saturating_sub(swell::COURSE.horizon - 1)
                },
                |n| n + 1,
            );
        self.last = Some(tick);
        self.world.output.mesh.clear_contact_surfaces();
        for n in first..=tick {
            let t = n as f32 / 60.;
            let bands =
                std::array::from_fn(|i| [(i as f32 * 0.24 + t * 4.).sin().max(0.) * 0.62, 0., 0.]);
            let state = [t, 0., 0., (4. * t).cos(), 0., 0., 15., 0.];
            let input = Input {
                state,
                ground: Ground::sea(&[0.; 256], &bands),
                fingers: [None; 2],
            };
            if n != tick {
                self.world
                    .advance_hidden(&swell::COURSE, &input, &[], &[], false);
                continue;
            }
            self.world.extract(&swell::COURSE, &input);
            let mesh = &mut self.world.output.mesh;
            let boat = swell::fleet(self.world.pool.as_ref().unwrap(), mesh, state)[1];
            let base = Mount {
                at: boat.cabin + boat.axes * vec3(0., 0.19, 0.06),
                axes: boat.axes,
            };
            #[cfg(feature = "suspension")]
            let base = suspension::sample(mesh, base, tick);
            return base;
        }
        unreachable!()
    }
}

fn lighting(sea: &Sea) -> Sun {
    Sun {
        direction: vec3(-0.65, 0.5, 0.32).normalize(),
        time: sea.last.unwrap() as f32 / 60.,
        speed: swell::SPEED,
        shaft: [0.; 4],
        bend: Default::default(),
    }
}

type Scene<'a> = (&'a Mesh, Sun);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(feature = "window")]
    match std::env::args().nth(1).as_deref() {
        Some("--live" | "--cadence") => return live::run(None),
        Some("--rehearse") => {
            return live::run(Some(
                std::env::args_os()
                    .nth(2)
                    .expect("capture directory")
                    .into(),
            ))
        }
        _ => {}
    }
    let out = PathBuf::from(std::env::args_os().nth(1).expect("output directory"));
    fs::create_dir_all(&out)?;
    let adapter = block_on(Instance::default().request_adapter(&Default::default()))?;
    let (device, queue) = block_on(adapter.request_device(&Default::default()))?;
    let format = TextureFormat::Rgba8UnormSrgb;
    let depth = match std::env::var("HELM_DEPTH").as_deref() {
        Ok("observers") => prism_world::DepthPolicy::Observers,
        Ok("primary") => prism_world::DepthPolicy::Primary,
        Ok("reverse") => prism_world::DepthPolicy::All,
        _ => prism_world::DepthPolicy::Forward,
    };
    let mut renderer = Renderer::with_options(
        &device,
        format,
        prism_world::RendererOptions {
            depth,
            ..Default::default()
        },
    );
    let (mut sky, mut film) = dawn::layers_for_depth(&device, depth);
    let [width, height] = SIZE;
    let size = Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let tex = device.create_texture(&TextureDescriptor {
        label: Some("helm"),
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
        size: u64::from(width * height * 4),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut render = |name: &str, scene: Scene, eyes: &[Camera], layers: &mut [&mut dyn Layer]| {
        let mut results = vec![];
        let before = renderer.prepare_count();
        for (i, camera) in eyes.iter().copied().enumerate() {
            let mut e = device.create_command_encoder(&Default::default());
            let update = (i == 0).then_some(scene);
            let role = if i == 0 {
                ViewRole::Primary
            } else {
                ViewRole::Observer
            };
            assert!(renderer.compose_layered(
                &device,
                &queue,
                &mut e,
                &view,
                SIZE,
                update,
                Composition::Single {
                    camera,
                    original: false
                },
                role,
                layers
            ));
            e.copy_texture_to_buffer(
                tex.as_image_copy(),
                TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width * 4),
                        rows_per_image: None,
                    },
                },
                size,
            );
            queue.submit([e.finish()]);
            buffer.slice(..).map_async(MapMode::Read, |r| r.unwrap());
            device.poll(PollType::wait_indefinitely()).unwrap();
            let bytes = buffer.slice(..).get_mapped_range().unwrap().to_vec();
            buffer.unmap();
            fs::write(out.join(format!("{name}-{i}.rgba")), &bytes).unwrap();
            results.push(bytes);
        }
        assert_eq!(renderer.prepare_count(), before + 1);
        results
    };

    if std::env::var_os("HELM_POOL").is_some() {
        let path = std::env::var_os("HELM_TAKE").ok_or("HELM_POOL needs HELM_TAKE")?;
        let take = take::Recording::parse(&fs::read_to_string(path)?)?;
        publication::pool::verify(&take, &device, &mut sky, film, &mut render);
        return Ok(());
    }
    let mut capture = |name: &str, sea: &Sea, cameras: &[Camera], layers: &mut [&mut dyn Layer]| {
        render(
            name,
            (&sea.world.output.mesh, lighting(sea)),
            cameras,
            layers,
        )
    };
    if std::env::var_os("HELM_DEPTH").is_some() {
        depth::verify(depth, &device, &mut sky, film, &mut capture);
        return Ok(());
    }
    let mut shoot = |name: &str, sea: &Sea, cameras: &[Camera]| {
        capture(name, sea, cameras, &mut [&mut sky, &mut film])
    };
    if let Some(path) = std::env::var_os("HELM_TAKE") {
        let take = take::Recording::parse(&fs::read_to_string(path)?)?;
        if std::env::var_os("HELM_PUBLISH").is_some() {
            publication::verify(&take, &mut shoot);
        } else {
            take::verify(&take, &mut shoot);
        }
        return Ok(());
    }

    let mut worker = publication::Snapshot::startup().map(|job| job.join().unwrap());
    let mut sea = Sea::default();
    let mut control = Sea::default();
    let start = 114;
    let reference = control.at(start);
    let baseline = shoot("stock", &control, &reference.cameras());
    let mount = sea.at(start);
    // Record the input values, never the derived poses or prepared geometry.
    let mut tape = vec![signal(start)];
    let sample = &tape[0];
    let live = study::sample(sample.faders, sample.pads);
    let cap = live.anchor("strip-2").unwrap();
    let p = mount.point(cap.cap_mm(&live).unwrap());
    let eye = mount.cameras()[1].eye;
    let selection = mount.pick(&live, 1, eye, p - eye).unwrap();
    assert_eq!(selection.resolve(&1, &live).unwrap().0, "strip-2");
    let local = [-121., 22., -145.];
    let blocked = mount.point(local);
    let target = Vec3::from(cap.cap_mm(&live).unwrap());
    assert!(live
        .pick_cap_mm(1, local, (target - Vec3::from(local)).to_array())
        .is_some());
    assert!(mount.pick(&live, 1, blocked, p - blocked).is_none());
    publication::attach(&mut worker, mount, &mut sea.world.output.mesh, &live);
    let original = shoot("live", &sea, &mount.cameras());
    for i in 0..2 {
        assert!(baseline[i] != original[i]);
    }

    let later = sea.at(start + 24);
    tape.extend((start + 1..=start + 24).map(signal));
    let sample = &tape[24];
    let next = study::sample(sample.faders, sample.pads);
    let next_mm = selection.resolve(&1, &next).unwrap().1;
    assert_ne!(next_mm, cap.cap_mm(&live).unwrap());
    let moved = later.point(next_mm);
    assert!(p.distance(moved) > 0.1);
    publication::attach(&mut worker, later, &mut sea.world.output.mesh, &next);
    let alone = shoot("solo", &sea, &later.cameras()[..1]);
    let other = control.at(start + 24);
    publication::attach(&mut worker, other, &mut control.world.output.mesh, &next);
    let pair = shoot("pair", &control, &other.cameras());
    assert!(alone[0] == pair[0]);
    assert!(control.world.fluid == sea.world.fluid);

    let replay = sea.at(start);
    let take = tape[0].playback();
    assert!(selection.resolve(&2, &take).is_none());
    publication::attach(&mut worker, replay, &mut sea.world.output.mesh, &take);
    assert!(shoot("seek", &sea, &replay.cameras()) == original);
    let swap = sea.at(start);
    let mark = sea.world.output.mesh.geometry_mark();
    publication::attach(
        &mut worker,
        swap,
        &mut sea.world.output.mesh,
        &tape[24].playback(),
    );
    let different = shoot("substitute", &sea, &swap.cameras());
    for i in 0..2 {
        assert!(different[i] != original[i]);
    }
    publication::detach(&worker, &mut sea.world.output.mesh);
    sea.world.output.mesh.rewind_geometry(mark);
    assert!(shoot("removed", &sea, &swap.cameras()) == baseline);
    let low = [Camera {
        eye: swap.at + vec3(0., -0.1, -4.),
        target: swap.at - Vec3::Y * 0.6,
        fov_y: 0.75,
    }];
    let [dark, bright] = [("dark", 0.), ("bright", 1.)].map(|(name, value)| {
        let mesh = &mut sea.world.output.mesh;
        let mark = mesh.geometry_mark();
        publication::attach(
            &mut worker,
            swap,
            mesh,
            &live.map_lights(|id, _, light| if id == "strip-2" { value } else { light }),
        );
        let pixels = shoot(name, &sea, &low).pop().unwrap();
        publication::detach(&worker, &mut sea.world.output.mesh);
        sea.world.output.mesh.rewind_geometry(mark);
        pixels
    });
    // The rail projects above row 240. Only water occupies the bottom quarter.
    let water = (width * height * 3) as usize;
    let changes = dark[water..]
        .as_chunks::<4>()
        .0
        .iter()
        .zip(bright[water..].as_chunks::<4>().0.iter())
        .filter(|(a, b)| a != b)
        .count();
    println!("{changes} water pixels changed under light-only substitution");
    assert!(changes > 0);
    assert!(sky.reflections.get() > 0);
    println!("Two views share one preparation. Solo, replay and removal match exactly.");
    Ok(())
}
