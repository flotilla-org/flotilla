//! Isolate light transfer from the low sun and reflective road in a host scene.
use glam::{vec3, Quat, Vec3};
use prism_capture::{Capture, FORMAT};
use prism_world::{Camera, Composition, Mesh, Renderer, Sun, Vertex, ViewRole};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::env::args().nth(1).ok_or("expected output directory")?;
    std::fs::create_dir_all(&out)?;
    let a = pollster::block_on(wgpu::Instance::default().request_adapter(&Default::default()))?;
    let (d, q) = pollster::block_on(a.request_device(&Default::default()))?;
    let size = [800, 450];
    let capture = Capture::new(&d, size[0], size[1]);
    let view = capture.view();
    let mut renderer = Renderer::new(&d, FORMAT);
    let mut mesh = Mesh::default();
    for (x, z) in [(-12., -6.), (-12., 26.), (12., 26.), (12., -6.)] {
        mesh.geometry.vertices.push(Vertex {
            position: [x, 0., z, 0.],
            normal: [0., 1., 0., 0.9],
            color: [0.6, 0.6, 0.6, 0.],
        });
    }
    mesh.geometry.indices.extend([0, 1, 2, 0, 2, 3]);
    let at = vec3(0., 2., 13.);
    let camera = Camera {
        eye: at + vec3(0., 7., -9.),
        target: at - Vec3::Y,
        fov_y: 0.79,
    };
    let sun = Sun {
        direction: vec3(-0.9, 0.8, 0.45).normalize(),
        time: 0.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let mut baseline = vec![];
    for cast in [false, true] {
        let mut guest = moth::Mounted::with_shadows(&d, cast);
        assert!(guest.update(&q, 0., Default::default(), at, Quat::IDENTITY, 0.4));
        let mut encoder = d.create_command_encoder(&Default::default());
        assert!(renderer.compose_layered(
            &d,
            &q,
            &mut encoder,
            &view,
            size,
            Some((&mesh, sun)),
            Composition::Single {
                camera,
                original: false
            },
            ViewRole::Primary,
            &mut [guest.layer()]
        ));
        let mut pixels = vec![];
        capture.write(&d, &q, encoder, &mut pixels)?;
        capture.still(&format!("{out}/receiver-{cast}.png"), &pixels)?;
        if cast {
            let changed = pixels
                .as_chunks::<4>()
                .0
                .iter()
                .zip(baseline.as_chunks::<4>().0.iter())
                .filter(|(a, b)| a != b)
                .count();
            println!("changed {changed}");
            assert!(changed > 100);
        } else {
            baseline = pixels;
        }
    }
    // A host can develop the resolved linear scene itself. Compare a cold
    // mount with both first adoption and reentry after losing the signal.
    let blit = wgpu::util::TextureBlitter::new(&d, FORMAT);
    let matter = prism_world::Matter {
        bins: vec![128; prism_world::TILE_BYTES].into(),
        start: 0.,
        controls: [0., 0., 1., 0., 0.],
    };
    let mut guest = moth::Mounted::new(&d);
    assert!(guest.update(&q, 0., Default::default(), at, Quat::IDENTITY, 0.4));
    let mut reference = vec![];
    for warm in [false, true] {
        let mut host = Renderer::new(&d, FORMAT);
        let course = prism_world::Course::Wake;
        if warm {
            host.warm_rails(&d, course);
        }
        for mounted in [true, false, true] {
            let mut encoder = d.create_command_encoder(&Default::default());
            let banks = [mounted.then_some((&matter, 1., 0.8)); 2];
            assert_eq!(
                host.matter(&d, &q, &mut encoder, course, 3., banks),
                mounted
            );
            host.defer_develop(&d);
            assert!(host.compose_layered(
                &d,
                &q,
                &mut encoder,
                &view,
                size,
                Some((&mesh, sun)),
                Composition::Single {
                    camera,
                    original: false
                },
                ViewRole::Primary,
                &mut [guest.layer()],
            ));
            let hdr = host.take_deferred_hdr().expect("resolved primary");
            assert!(host.take_develop().is_none());
            blit.copy(&d, &mut encoder, &hdr, &view);
            let mut pixels = vec![];
            capture.write(&d, &q, encoder, &mut pixels)?;
            if reference.is_empty() {
                capture.still(&format!("{out}/linear.png"), &pixels)?;
                reference = pixels;
            } else {
                assert!(
                    (reference == pixels) == mounted,
                    "warm={warm} mounted={mounted}"
                );
            }
        }
    }
    let camera = Camera {
        eye: vec3(0., 2.8, 1.),
        target: vec3(0., 0.5, 13.),
        fov_y: 0.69,
    };
    mesh.environment.shallow = Some(prism_world::ShallowWater {
        level: 0.5,
        crest: 0.125,
    });
    for v in &mut mesh.geometry.vertices {
        v.position[1] = 0.5;
        v.position[3] = 1.;
        v.normal[3] = 0.;
        v.color = [0.; 4];
    }
    for (label, depth) in [
        ("forward", prism_world::DepthPolicy::Forward),
        ("reverse", prism_world::DepthPolicy::All),
    ] {
        let mut scene = Renderer::with_options(
            &d,
            FORMAT,
            prism_world::RendererOptions {
                depth,
                ..Default::default()
            },
        );
        for (name, height) in [("mirror", 2.), ("below", -1.)] {
            let mut guest = moth::Mounted::new(&d);
            assert!(guest.update(
                &q,
                0.,
                Default::default(),
                vec3(0., height, 13.),
                Quat::from_rotation_x(-1.25),
                0.4
            ));
            let mut layer = Water {
                source: guest.layer(),
                enable: false,
            };
            let mut draw =
                |camera: Camera, enable: bool| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
                    layer.enable = enable;
                    let mut e = d.create_command_encoder(&Default::default());
                    assert!(scene.compose_layered(
                        &d,
                        &q,
                        &mut e,
                        &view,
                        size,
                        Some((&mesh, sun)),
                        Composition::Single {
                            camera,
                            original: false
                        },
                        ViewRole::Primary,
                        &mut [&mut layer]
                    ));
                    let mut pixels = vec![];
                    capture.write(&d, &q, e, &mut pixels)?;
                    Ok(pixels)
                };
            let mut held = vec![];
            for enable in [false, true] {
                let pixels = draw(camera, enable)?;
                capture.still(&format!("{out}/{label}-{name}-{enable}.png"), &pixels)?;
                // Move the camera and target together by one projected pixel
                // at the pivot. Keep the mechanism and illumination fixed.
                if enable
                    && label == "forward"
                    && name == "mirror"
                    && std::env::args().nth(2).as_deref() == Some("--sweep")
                {
                    let depth = (at - camera.eye).dot((camera.target - camera.eye).normalize());
                    let pitch = 2. * depth * (camera.fov_y * 0.5).tan() / size[1] as f32;
                    for i in 0..=16 {
                        let shift = Vec3::X * (pitch * i as f32 / 16.);
                        let lens = Camera {
                            eye: camera.eye + shift,
                            target: camera.target + shift,
                            ..camera
                        };
                        let sample = draw(lens, true)?;
                        if i == 0 {
                            assert!(pixels == sample, "sweep must start on the receiver frame");
                        }
                        capture.still(&format!("{out}/sweep-{i:02}.png"), &sample)?;
                    }
                }
                if enable {
                    let changes = pixels
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(held.as_chunks::<4>().0.iter())
                        .filter(|(a, b)| a != b)
                        .count();
                    println!("{label} {name} changed {changes}");
                    assert!(changes > 100);
                } else {
                    held = pixels;
                }
            }
        }
    }
    Ok(())
}

struct Water<'a> {
    source: &'a mut dyn prism_world::Layer,
    enable: bool,
}
impl prism_world::Layer for Water<'_> {
    fn planar(
        &self,
        l: &prism_world::Lens<'_>,
        c: prism_world::PlanarCapture,
        p: &mut wgpu::RenderPass<'_>,
    ) {
        if self.enable {
            self.source.planar(l, c, p)
        }
    }
    fn world(&self, l: &prism_world::Lens<'_>, p: &mut wgpu::RenderPass<'_>) {
        self.source.world(l, p)
    }
}
