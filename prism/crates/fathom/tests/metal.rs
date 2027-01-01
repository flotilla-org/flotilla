//! buck2 run //prism:prism-fathom-test-metal -- --ignored --test-threads=1
use glam::Vec3;
use prism_fathom::{block_on, Fathom};
use prism_world::{Camera, Composition, Layer, Mesh, Renderer, Resolve, Sun, ViewRole};
use wgpu::*;

const SIZE: [u32; 2] = [256, 144];
const FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;

fn gpu() -> (Device, Queue) {
    gpu_with(Features::empty())
}

fn gpu_with(required_features: Features) -> (Device, Queue) {
    let adapter = block_on(Instance::default().request_adapter(&Default::default())).unwrap();
    block_on(adapter.request_device(&DeviceDescriptor {
        required_features,
        required_limits: Fathom::limits(),
        ..Default::default()
    }))
    .unwrap()
}

fn copy(
    d: &Device,
    q: &Queue,
    size: u64,
    encode: impl FnOnce(&mut CommandEncoder, &Buffer),
) -> Vec<u8> {
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut e = d.create_command_encoder(&Default::default());
    encode(&mut e, &read);
    q.submit([e.finish()]);
    read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    let bytes = read.slice(..).get_mapped_range().unwrap().to_vec();
    bytes
}

fn pixels(d: &Device, q: &Queue, draw: impl FnOnce(&mut CommandEncoder, &TextureView)) -> Vec<u8> {
    pixels_at(d, q, SIZE, draw)
}

fn pixels_at(
    d: &Device,
    q: &Queue,
    size: [u32; 2],
    draw: impl FnOnce(&mut CommandEncoder, &TextureView),
) -> Vec<u8> {
    assert_eq!(size[0] * 4 % COPY_BYTES_PER_ROW_ALIGNMENT, 0);
    let target = d.create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: FORMAT,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    copy(d, q, u64::from(size[0] * size[1] * 4), |e, read| {
        draw(e, &target.create_view(&Default::default()));
        let layout = TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size[0] * 4),
            rows_per_image: None,
        };
        e.copy_texture_to_buffer(
            target.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: read,
                layout,
            },
            target.size(),
        );
    })
}

fn school(d: &Device, q: &Queue, scene: &Fathom) -> Vec<f32> {
    let fish = scene.shoal.buffer();
    let bytes = copy(d, q, fish.size(), |e, read| {
        e.copy_buffer_to_buffer(fish, 0, read, 0, fish.size())
    });
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_ne_bytes(*b))
        .collect()
}

#[test]
#[ignore = "needs GPU timestamps"]
fn timed_steps_replay_the_same_school_at_both_rates() {
    use prism_fathom::scene::SchoolRate;
    use prism_world::meter::GpuMeter;

    let (d, q) = gpu_with(Features::TIMESTAMP_QUERY);
    let mut previous = None;
    for rate in [SchoolRate::Hz60, SchoolRate::Hz30] {
        let mut meter = GpuMeter::new(&d, &q).unwrap();
        let mut scene = Fathom::with_school(&d, &q, 4_000, rate);
        scene.advance(&d, &q, 21.);
        let reference = school(&d, &q, &scene);
        assert!(reference.iter().all(|f| f.is_finite()));
        if let Some(other) = previous {
            assert!(reference != other);
        }
        let mut readings = 0;
        for frame in 0..=60 {
            scene.advance_measured(&d, &q, 20. + frame as f32 / 60., Some(&mut meter));
            // Synchronize the test only. The viewer polls without waiting.
            d.poll(PollType::wait_indefinitely()).unwrap();
            if let Some(ms) = meter.poll(&d) {
                assert!(ms.is_finite() && ms > 0.);
                readings += 1;
            }
        }
        eprintln!("{rate:?}: {readings} fresh samples");
        assert!(
            readings > 0
                && readings
                    <= match rate {
                        SchoolRate::Hz60 => 60,
                        SchoolRate::Hz30 => 30,
                    }
        );
        assert!(reference == school(&d, &q, &scene));
        // A long rewind overflows the query group. The next small batch
        // must recover, and a held redraw must preserve the pending ID.
        let mut meter = GpuMeter::new(&d, &q).unwrap();
        assert!(scene.advance_traced(&d, &q, 20., &mut meter) > 64);
        meter.tag(1);
        let mut sampled = 0;
        for id in 2..=11 {
            let seconds = 20. + (id - 1) as f32 / 10.;
            let ticks = scene.advance_traced(&d, &q, seconds, &mut meter);
            assert!(ticks > 1);
            meter.tag(id);
            assert_eq!(scene.advance_traced(&d, &q, seconds, &mut meter), 0);
            d.poll(PollType::wait_indefinitely()).unwrap();
            if let Some(ms) = meter.poll(&d) {
                let span = meter.last_span().unwrap();
                assert_eq!(span.origin, id - 1);
                assert_ne!(span.origin, 1);
                assert_eq!(ms, (span.end - span.start) as f32 * span.period_ns / 1e6);
                sampled += 1;
            }
        }
        assert!(sampled > 0);
        assert!(reference == school(&d, &q, &scene));
        previous = Some(reference);
    }
}

#[test]
#[ignore = "needs a GPU"]
fn the_school_repeats_exactly_and_stays_together() {
    let (d, q) = gpu();
    let mut a = Fathom::new(&d, &q, 20_000);
    a.advance(&d, &q, 32.);
    let first = school(&d, &q, &a);
    // Rewinding restarts it, and many small steps equal one long one.
    for i in 0..=320 {
        a.advance(&d, &q, i as f32 * 0.1);
    }
    let second = school(&d, &q, &a);
    let same = first
        .iter()
        .zip(&second)
        .filter(|(a, b)| a.to_bits() == b.to_bits())
        .count();
    assert_eq!(same, first.len());
    let centre = Vec3::new(0., -9.5, 9.);
    let mut near = 0;
    for f in first.as_chunks::<8>().0 {
        let (p, v) = (Vec3::from_slice(f), Vec3::from_slice(&f[4..]));
        assert!(p.is_finite() && v.is_finite());
        assert!(p.y < 0. && p.distance(centre) < 30., "stray fish at {p}");
        assert!(v.length() < 7.1);
        near += u32::from(p.distance(centre) < 12.);
    }
    assert!(near > 18_000, "{near} of 20000 fish are still in the ball");
}

#[test]
#[ignore = "needs a GPU"]
fn a_frame_depends_only_on_its_time() {
    let (d, q) = gpu();
    let mut frames = Vec::new();
    for path in [&[46.][..], &[3., 20., 62., 95., 46.]] {
        let mut renderer = Renderer::with_options(&d, FORMAT, Fathom::options());
        let mut scene = Fathom::new(&d, &q, 4_000);
        let mut last = Vec::new();
        for &t in path {
            scene.advance(&d, &q, t);
            last = pixels(&d, &q, |e, view| {
                scene.compose(&mut renderer, &d, &q, e, view, SIZE);
            });
        }
        frames.push(last);
    }
    let off = |n: u8| {
        frames[0]
            .iter()
            .zip(&frames[1])
            .filter(|(a, b)| a.abs_diff(**b) > n)
            .count()
    };
    // Rasterised accumulation may round differently. Anything more is state.
    assert_eq!(off(1), 0);
    assert!(
        off(0) < frames[0].len() / 1000,
        "{} channels differ",
        off(0)
    );
}

struct Idle;
impl Layer for Idle {}

#[test]
#[ignore = "needs a GPU"]
fn an_idle_layer_leaves_stock_pixels_alone() {
    let (d, q) = gpu();
    let mut mesh = Mesh::default();
    for p in [
        Vec3::new(-2., 0.5, 2.),
        Vec3::new(0., 3.5, 2.),
        Vec3::new(2., 0.5, 2.),
    ] {
        let i = mesh.vertex(p, -Vec3::Z, Vec3::new(0.7, 0.3, 0.1), 0.4, 0., 0.);
        mesh.geometry.indices.push(i);
    }
    let sun = Sun {
        bend: Default::default(),
        shaft: [0.; 4],
        direction: Vec3::new(-0.3, 0.8, -0.5).normalize(),
        time: 1.,
        speed: 0.,
    };
    let layout = Composition::Single {
        camera: Camera {
            eye: Vec3::new(0., 2., -6.),
            target: Vec3::new(0., 1.5, 0.),
            fov_y: 0.9,
        },
        original: false,
    };
    let mut images = Vec::new();
    for layered in [false, true] {
        let mut renderer = Renderer::new(&d, FORMAT);
        images.push(pixels(&d, &q, |e, view| {
            let mut idle = Idle;
            let layers: &mut [&mut dyn Layer] = if layered { &mut [&mut idle] } else { &mut [] };
            renderer.compose_layered(
                &d,
                &q,
                e,
                view,
                SIZE,
                Some((&mesh, sun)),
                layout,
                ViewRole::Primary,
                layers,
            );
        }));
    }
    assert!(images[0]
        .as_chunks::<4>()
        .0
        .iter()
        .any(|p| p[..] != images[0][..4]));
    assert!(images[0] == images[1]);
}

#[test]
#[ignore = "needs a GPU"]
fn gravel_views() {
    let (d, q) = gpu();
    let mut renderer = Renderer::new(&d, FORMAT);
    let mut mesh = Mesh::default();
    let sun = Sun {
        bend: Default::default(),
        shaft: [0.; 4],
        direction: Vec3::new(-0.3, 0.8, -0.5).normalize(),
        time: 1.,
        speed: 0.,
    };
    let mut baseline = Vec::new();
    for external in [false, true] {
        let mut gravel = prism_world::GravelLayer::new(&d, &q);
        let mut captures = Vec::new();
        for full in [false, true, true, false, true] {
            mesh.environment.gravel.anchors.clear();
            if full {
                for i in -6..7 {
                    for j in -3..4 {
                        mesh.environment
                            .gravel
                            .anchors
                            .push(prism_world::GrainAnchor {
                                centre: [i as f32 * 0.45, 0.5, j as f32 * 0.45, 0.2],
                                cell: [i, j, 1, 0],
                            });
                    }
                }
            }
            if external {
                gravel.prepare(&q, &mesh.environment.gravel);
                mesh.environment.gravel.anchors.clear();
            }
            for (i, x) in [0., 3.].into_iter().enumerate() {
                let camera = Camera {
                    eye: Vec3::new(x, 2., -5.),
                    target: Vec3::new(0., 0.5, 0.),
                    fov_y: 0.9,
                };
                captures.push(pixels(&d, &q, |e, view| {
                    let mut host: [&mut dyn Layer; 1] = [&mut gravel];
                    assert!(renderer.compose_layered(
                        &d,
                        &q,
                        e,
                        view,
                        SIZE,
                        (i == 0).then_some((&mesh, sun)),
                        Composition::Single {
                            camera,
                            original: false
                        },
                        ViewRole::Primary,
                        if external { &mut host } else { &mut [] }
                    ));
                }));
            }
        }
        if external {
            assert!(
                captures == baseline,
                "external geometry diverged from stock"
            );
        } else {
            baseline = captures;
        }
    }
    let captures = baseline;
    if let Some(out) = std::env::var_os("PRISM_GRAVEL_OUT") {
        std::fs::write(out, captures.concat()).unwrap();
    }
    for i in 0..2 {
        assert!(captures[i] != captures[i + 2], "gravel must be visible");
        assert!(captures[i] == captures[i + 6]);
        assert!(captures[i + 2] == captures[i + 8]);
    }
}

#[test]
#[ignore = "requires Metal"]
fn full_school_repeated_views() {
    let (d, q) = gpu();
    let mut renderer = Renderer::with_options(&d, FORMAT, Fathom::options());
    let mut scene = Fathom::new(&d, &q, 120_000);
    let mut prior: Option<(Vec<f32>, Vec<u8>)> = None;
    for (step, t) in [5., 21., 21., 0., 21.].into_iter().enumerate() {
        scene.advance(&d, &q, t);
        if t != 21. {
            continue;
        }
        let states = school(&d, &q, &scene);
        let image = pixels(&d, &q, |e, view| {
            assert!(scene.compose(&mut renderer, &d, &q, e, view, SIZE));
        });
        if let Some((ref old, ref old_im)) = prior {
            assert!(states == *old, "simulation moved on hold or replay");
            // Allow sparse raster and accumulation noise. The atomic append
            // path varied by thousands of channels even with a frozen pose.
            let leg = if step == 2 { "hold" } else { "seek" };
            let mut difference = 0;
            let mut changed = 0;
            let mut peak = 0;
            for (a, b) in image.iter().zip(old_im) {
                let delta = a.abs_diff(*b);
                difference += usize::from(delta);
                changed += usize::from(delta != 0);
                peak = peak.max(delta);
            }
            let limit = image.len() / 1000;
            println!(
                "{leg} visibility error {difference}/{limit}, {changed} channels, peak {peak}"
            );
            assert!(difference < limit, "{leg} visibility error {difference}");
        }
        prior = Some((states, image));
    }
    // An empty indirect draw is also perfectly repeatable.
    scene.shoal.visible = false;
    let empty = pixels(&d, &q, |e, view| {
        assert!(scene.compose(&mut renderer, &d, &q, e, view, SIZE));
    });
    let visible = prior.unwrap().1;
    let changed = visible
        .iter()
        .zip(empty)
        .filter(|(a, b)| a.abs_diff(*b) > 2)
        .count();
    assert!(
        changed > 1000,
        "only {changed} channels differ without the shoal"
    );
}

#[test]
#[ignore = "requires Metal"]
fn five_lenses_share_one_dive_snapshot() {
    let (d, q) = gpu();
    let mut scene = Fathom::new(&d, &q, 120_000);
    let mut renderer = Renderer::with_options(&d, FORMAT, Fathom::options());
    scene.advance(&d, &q, 21.);
    let fish = school(&d, &q, &scene);
    let primary = pixels(&d, &q, |e, view| {
        assert!(scene.compose(&mut renderer, &d, &q, e, view, SIZE));
    });
    let mut reference = vec![primary];
    for index in [1, 2, 3, 4, 4, 3, 2, 1, 0] {
        let mut camera = scene.camera;
        camera.eye += [Vec3::ZERO, Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y][index];
        let image = pixels(&d, &q, |e, view| {
            assert!(renderer.compose_layered(
                &d,
                &q,
                e,
                view,
                SIZE,
                None,
                Composition::Single {
                    camera,
                    original: false
                },
                ViewRole::Observer,
                &mut [
                    &mut scene.ocean,
                    &mut scene.shoal,
                    &mut scene.medium,
                    &mut scene.living,
                    &mut scene.optics
                ]
            ));
        });
        if let Some(prior) = reference.get(index) {
            let diff: usize = image
                .iter()
                .zip(prior)
                .map(|(a, b)| usize::from(a.abs_diff(*b)))
                .sum();
            assert!(diff < image.len() / 1000, "lens {index} changed by {diff}");
        } else {
            assert!(reference.iter().all(|i| i != &image));
            reference.push(image);
        }
    }
    assert_eq!(renderer.prepare_count(), 1);
    assert!(fish == school(&d, &q, &scene));
}

#[test]
#[ignore = "requires Metal"]
fn late_observers_share_the_dive_across_depths() {
    let (d, q) = gpu();
    let mut scene = Fathom::new(&d, &q, 4096);
    let mut renderer = Renderer::with_options(&d, FORMAT, Fathom::options());
    let above = Camera {
        eye: Vec3::new(0., 0.8, -8.),
        target: Vec3::new(0., -1., 10.),
        fov_y: 1.,
    };
    let below = Camera {
        eye: Vec3::new(0., -1.8, -8.),
        ..above
    };
    let pod = scene.lens_at(46.);
    let deep = scene.lens_at(69.);
    let coil = scene.lens_at(82.);
    for seconds in [21., 46., 69.] {
        scene.advance(&d, &q, seconds);
        let fish = school(&d, &q, &scene);
        let director = scene.camera;
        let cameras = [deep, above, below, pod, coil, director];
        let water = scene.ocean.water;
        let triangles = scene.mesh.triangle_count();
        let count = renderer.prepare_count();
        let mut reference = Vec::new();
        {
            let mut views = scene.views(&mut renderer, &d, &q);
            // Skip a surface consumer and let the dark lens arrive first.
            // On the second snapshot old waves already exist on the GPU.
            for i in [0, 1, 2, 3, 4, 5, 4, 3, 2, 1, 0] {
                let image = pixels(&d, &q, |e, view| {
                    if i == 0 {
                        assert!(!views.draw(e, view, [0, 0], above, ViewRole::Observer));
                    }
                    assert!(views.draw(
                        e,
                        view,
                        SIZE,
                        cameras[i],
                        if i == 5 {
                            ViewRole::Primary
                        } else {
                            ViewRole::Observer
                        }
                    ));
                });
                let w = views.water();
                if i == 0 {
                    assert_eq!(w.clock[3], 0.);
                }
                if i == 1 {
                    assert_eq!(w.clock[3], 1.);
                }
                if seconds == 46. && i == 0 {
                    assert!(views.triangle_count() < triangles);
                }
                if seconds == 46. && i == 3 {
                    assert_eq!(views.triangle_count(), triangles);
                }
                if seconds == 69. && i == 4 {
                    assert_ne!(w.lamps[0].at, water.lamps[0].at);
                }
                if i == reference.len() {
                    reference.push(image);
                } else {
                    check_view(seconds, i, &reference[i], &image);
                }
            }
        }
        assert_eq!(renderer.prepare_count(), count + 1);
        assert_eq!(scene.camera, director);
        assert_eq!(scene.mesh.triangle_count(), triangles);
        assert_eq!(
            bytemuck::bytes_of(&scene.ocean.water),
            bytemuck::bytes_of(&water)
        );
        assert_ne!(reference[1], reference[2]);
        // Independently prepared draws must agree even after a deep-first
        // traversal. This also checks light and shadow cache invalidation.
        for (i, camera) in cameras.into_iter().enumerate().rev() {
            scene.camera = camera;
            let solo = pixels(&d, &q, |e, view| {
                assert!(scene.compose(&mut renderer, &d, &q, e, view, SIZE));
            });
            check_view(seconds, i, &reference[i], &solo);
        }
        assert!(fish == school(&d, &q, &scene));
    }
}

fn check_view(t: f32, i: usize, reference: &[u8], image: &[u8]) {
    let diff: usize = image
        .iter()
        .zip(reference)
        .map(|(a, b)| usize::from(a.abs_diff(*b)))
        .sum();
    assert!(
        diff < image.len() / 1000,
        "at {t}s observer {i} changed by {diff}"
    );
}

/// A depth switch between lenses keeps one school and one set of shadows.
#[test]
#[ignore = "requires GPU readback"]
fn dive_switches_lens_depth_without_replaying_the_school() {
    use prism_fathom::SampleLighting::*;
    use prism_world::DepthPolicy;
    let (d, q) = gpu();
    let mut options = Fathom::options();
    assert_eq!(options.depth, DepthPolicy::Forward);
    options.depth = DepthPolicy::Observers;
    options.trace_depth = true;
    let mut scene = Fathom::with_school_depth(&d, &q, 120_000, Default::default(), options.depth);
    let mut renderer = Renderer::with_options(&d, FORMAT, options);
    let size = [640, 360];
    for t in [5., 21., 46., 95.] {
        scene.advance(&d, &q, t);
        let before = school(&d, &q, &scene);
        let camera = scene.camera;
        for mode in [Neighbours, HardwareDepth, InverseW] {
            scene.medium.set_sample_lighting(&d, mode);
            let draws = renderer.prepare_count();
            let shadows = renderer.shadow_passes();
            let mut views = scene.views(&mut renderer, &d, &q);
            let mut draw = |role| {
                pixels_at(&d, &q, size, |e, view| {
                    assert!(views.draw(e, view, size, camera, role));
                })
            };
            let a = draw(ViewRole::Primary);
            let b = draw(ViewRole::Observer);
            let again = draw(ViewRole::Primary);
            drop(views);
            assert_eq!(renderer.prepare_count(), draws + 1);
            assert_eq!(renderer.shadow_passes(), shadows + 1);
            let delta = |img: &[u8]| {
                a.iter()
                    .zip(img)
                    .map(|(x, y)| x.abs_diff(*y))
                    .fold((0_usize, 0_u8), |(sum, peak), d| {
                        (sum + usize::from(d), peak.max(d))
                    })
            };
            let (total, peak) = delta(&b);
            let (restored, _) = delta(&again);
            eprintln!("{t}s {mode:?} delta={total} peak={peak} restored={restored}");
            // Allow subpixel silhouettes to move, but catch lost geometry or a foreground sky.
            assert!(a.as_chunks::<4>().0.iter().any(|pixel| pixel != &a[..4]));
            assert!(total < (size[0] * size[1]) as usize * 3);
            assert!(restored < a.len() / 1000);
        }
        assert!(before == school(&d, &q, &scene));
    }
}

/// Count actual world samples before their resolve. The same triangle should
/// cover the same subpixels regardless of the lens depth convention.
#[test]
#[ignore = "needs a GPU"]
fn mixed_depth_samples() {
    use prism_world::{DepthPolicy, LayerEncoder, Lens, RendererOptions};
    struct Census {
        pipeline: ComputePipeline,
        bins: Buffer,
    }
    impl Layer for Census {
        fn resolver(&mut self) -> Option<&mut dyn Resolve> {
            Some(self)
        }
    }

    impl Resolve for Census {
        fn sample_inputs(&self) -> prism_world::SampleInputs {
            prism_world::SampleInputs {
                color: false,
                depth: true,
            }
        }
        fn resolve(
            &mut self,
            lens: &Lens<'_>,
            e: &mut LayerEncoder<'_>,
            _: &TextureView,
            target: &TextureView,
        ) {
            assert!(lens.samples.color.is_none());
            let depth = lens.samples.depth.unwrap();
            let group = lens.device.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(depth),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: self.bins.as_entire_binding(),
                    },
                ],
            });
            let mut pass = e.compute("sample census");
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(SIZE[0] / 8, SIZE[1] / 8, 1);
            drop(pass);
            drop(e.draw("blank", target, Some(Color::BLACK)));
        }
    }
    let (d, q) = gpu();
    let mut mesh = Mesh::default();
    for (x, y) in [(-2., 0.5), (0., 3.5), (2., 0.5)] {
        let i = mesh.vertex(Vec3::new(x, y, 2.), -Vec3::Z, Vec3::ONE, 0.4, 0., 0.);
        mesh.geometry.indices.push(i);
    }
    let sun = Sun {
        bend: Default::default(),
        shaft: [0.; 4],
        direction: Vec3::new(-0.3, 0.8, -0.5).normalize(),
        time: 1.,
        speed: 0.,
    };
    let layout = Composition::Single {
        camera: Camera {
            eye: Vec3::new(0., 2., -6.),
            target: Vec3::new(0., 1.5, 0.),
            fov_y: 0.9,
        },
        original: false,
    };
    let mut histograms = Vec::new();
    for depth in [DepthPolicy::Forward, DepthPolicy::All] {
        let mut renderer = Renderer::with_options(
            &d,
            FORMAT,
            RendererOptions {
                depth,
                ..Default::default()
            },
        );
        let shader = r#"
            @group(0) @binding(0) var z: texture_depth_multisampled_2d;
            @group(0) @binding(1) var<storage,read_write> counts: array<atomic<u32>,5>;
            @compute @workgroup_size(8,8) fn run(@builtin(global_invocation_id) id: vec3u) {
                var n = 0u;
                for(var i=0;i<4;i++) {
                    if (textureLoad(z, vec2i(id.xy),i) != CLEAR) {n++;}
                }
                atomicAdd(&counts[n],1u);
            }
        "#
        .replace(
            "CLEAR",
            if depth == DepthPolicy::All {
                "0."
            } else {
                "1."
            },
        );
        let module = d.create_shader_module(ShaderModuleDescriptor {
            label: None,
            source: ShaderSource::Wgsl(shader.into()),
        });
        let mut census = Census {
            pipeline: d.create_compute_pipeline(&ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &module,
                entry_point: None,
                compilation_options: Default::default(),
                cache: None,
            }),
            bins: d.create_buffer(&BufferDescriptor {
                label: None,
                size: 20,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
        };
        pixels(&d, &q, |e, v| {
            assert!(renderer.compose_layered(
                &d,
                &q,
                e,
                v,
                SIZE,
                Some((&mesh, sun)),
                layout,
                ViewRole::Primary,
                &mut [&mut census]
            ));
        });
        let bytes = copy(&d, &q, 20, |e, dest| {
            e.copy_buffer_to_buffer(&census.bins, 0, dest, 0, 20)
        });
        let counts: Vec<u32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .collect();
        eprintln!("{depth:?}: {counts:?}");
        assert_eq!(counts.iter().sum::<u32>(), SIZE[0] * SIZE[1]);
        assert!(counts.iter().all(|n| *n > 0));
        histograms.push(counts);
    }
    assert_eq!(histograms[0], histograms[1]);
}

#[test]
#[ignore = "needs a GPU"]
fn the_same_dive_survives_medium_and_coverage_changes() {
    use prism_world::MediumProfile;
    let (d, q) = gpu();
    let mut scene = Fathom::new(&d, &q, 12_000);
    scene.advance(&d, &q, 21.);
    let mut options = Fathom::options();
    options.shadow_size = Some(512);
    let mut renderer = Renderer::with_options(&d, FORMAT, options);
    let initial = school(&d, &q, &scene);
    let clear = MediumProfile::default();
    let murky = MediumProfile::new(
        0.,
        [0.36, 0.13, 0.08],
        [0.43, 0.21, 0.16],
        [0.02, 0.03, 0.035],
    )
    .unwrap();
    let mut capture = |profile, samples| {
        renderer.set_medium(profile);
        scene.medium.set_sample_lighting(&d, samples);
        pixels(&d, &q, |e, target| {
            assert!(scene.compose(&mut renderer, &d, &q, e, target, SIZE));
        })
    };
    use prism_fathom::SampleLighting::*;
    // On Metal the first captures after building these pipelines can differ
    // by up to 17 levels, then settle within 400 ms. Wait that out before the
    // medium first changes, so a change that fails to undo still shows.
    for _ in 0..8 {
        for mode in [Neighbours, HardwareDepth, InverseW] {
            capture(clear, mode);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let a = capture(clear, Neighbours);
    let b = capture(clear, HardwareDepth);
    let c = capture(murky, HardwareDepth);
    let d1 = capture(clear, HardwareDepth);
    let alpha = capture(clear, InverseW);
    let a1 = capture(clear, Neighbours);
    let difference = |l: &[u8], r: &[u8]| {
        l.iter()
            .zip(r)
            .map(|(&x, &y)| x.abs_diff(y) as usize)
            .sum::<usize>()
    };
    assert!(difference(&a, &alpha) > 1000);
    assert!(difference(&a, &b) > 1000);
    assert!(difference(&b, &c) > 10000);
    assert!(difference(&a, &a1) < 150);
    assert!(difference(&b, &d1) < 150);
    assert!(initial == school(&d, &q, &scene));
}

#[test]
#[ignore = "needs a GPU"]
fn lens_zoom_changes_detail_without_advancing_the_pod() {
    let (d, q) = gpu();
    let mut scene = Fathom::new(&d, &q, 4096);
    scene.whale_pixels = std::num::NonZeroU32::new(180);
    scene.advance(&d, &q, 46.);
    let camera = scene.camera;
    let mut renderer = Renderer::with_options(&d, FORMAT, Fathom::options());
    let mut views = scene.views(&mut renderer, &d, &q);
    let mut draw = |fov_y| {
        let image = pixels(&d, &q, |e, view| {
            assert!(views.draw(e, view, SIZE, Camera { fov_y, ..camera }, ViewRole::Primary));
        });
        (views.triangle_count(), image)
    };
    let wide = draw(1.5);
    let close = draw(0.35);
    let back = draw(1.5);
    eprintln!("wide {}, close {}, back {}", wide.0, close.0, back.0);
    assert!(close.0 > wide.0);
    assert!(wide == back);
    drop(views);
    assert_eq!(renderer.prepare_count(), 1);
    assert_eq!(renderer.shadow_passes(), 1);
    // A close observer arriving first must see the same caster as a late one.
    let first = pixels(&d, &q, |e, view| {
        assert!(scene.views(&mut renderer, &d, &q).draw(
            e,
            view,
            SIZE,
            Camera {
                fov_y: 0.35,
                ..camera
            },
            ViewRole::Primary
        ));
    });
    check_view(46., 0, &close.1, &first);
    assert!(close.1.iter().zip(first).all(|(a, b)| a.abs_diff(b) <= 1));
    assert_eq!(renderer.shadow_passes(), 2);
}

#[test]
#[ignore = "needs a GPU"]
fn submerged_crest_does_not_leak_warm_sky() {
    for depth in [
        prism_world::DepthPolicy::Forward,
        prism_world::DepthPolicy::All,
    ] {
        check_crest(depth);
    }
}

fn check_crest(depth: prism_world::DepthPolicy) {
    use prism_fathom::SampleLighting::*;
    let (d, q) = gpu();
    let mut options = Fathom::options();
    options.depth = depth;
    let mut scene = Fathom::with_school_depth(&d, &q, 120_000, Default::default(), depth);
    let mut renderer = Renderer::with_options(&d, FORMAT, options);
    let size = [1920, 1080];
    scene.advance(&d, &q, 5.);
    for mode in [Neighbours, HardwareDepth, InverseW] {
        scene.medium.set_sample_lighting(&d, mode);
        let frame = pixels_at(&d, &q, size, |e, target| {
            assert!(scene.compose(&mut renderer, &d, &q, e, target, size));
        });
        // The blue crest separates dark water from a brighter blue band.
        // Sky leaks are local red spikes, even where luminance is monotone.
        let warm = |x: usize, y: usize| {
            let i = 4 * (y * 1920 + x);
            i32::from(frame[i]) - i32::from(frame[i + 2])
        };
        assert!(warm(1800, 560) < -30);
        assert!(warm(1800, 520) > warm(1800, 560) + 10);
        let mut peak = 0;
        for x in 1623..1907 {
            for y in 516..567 {
                peak = peak.max(warm(x, y) - warm(x, y - 3).max(warm(x, y + 3)));
            }
        }
        assert!(peak <= 10, "{depth:?} {mode:?} warm contrast {peak}");
    }
}

#[test]
#[ignore = "needs a GPU"]
fn whale_morph_limits_the_visible_step_at_a_fixed_pose() {
    let (d, q) = gpu();
    let mut scene = Fathom::new(&d, &q, 4096);
    scene.advance(&d, &q, 46.);
    let camera = Camera {
        eye: Vec3::new(6.8, -31., 15.),
        target: Vec3::new(6.8, -31., 25.),
        fov_y: 1.3,
    };
    let span = camera.projected_span(camera.target, 13., SIZE[1]);
    let mut renderer = Renderer::with_options(&d, FORMAT, Fathom::options());
    // Vary the limit, not the camera, to isolate the mesh from camera motion.
    let mut draw = |level: usize| {
        let limit = (span / (0.8 + level as f32 * 0.05)).round() as u32;
        scene.whale_pixels = std::num::NonZeroU32::new(limit);
        pixels(&d, &q, |e, view| {
            assert!(scene.views(&mut renderer, &d, &q).draw(
                e,
                view,
                SIZE,
                camera,
                ViewRole::Primary
            ));
        })
    };
    let images: Vec<_> = (0..=8).map(&mut draw).collect();
    let change = |a: &[u8], b: &[u8]| {
        a.iter()
            .zip(b)
            .map(|(x, y)| x.abs_diff(*y) as usize)
            .sum::<usize>()
    };
    let jump = change(&images[0], &images[8]);
    let steps: Vec<_> = images.windows(2).map(|w| change(&w[0], &w[1])).collect();
    eprintln!("whole jump {jump}, increments {steps:?}");
    assert!(jump > 0 && steps.iter().all(|&step| step > 0 && step < jump / 2));
    check_view(46., 0, &images[4], &draw(4));
}

#[path = "metal/strike.rs"]
mod strike;

// The ocean has its own passes. Neither it nor the opaque whale kits
// should pull stock water or glazing pipelines into a deferred draw.
#[test]
#[ignore = "requires a GPU"]
fn opaque_pod_does_not_compile_glass() {
    use prism_world::Effect::*;
    let (d, q) = gpu();
    let mut scene = Fathom::new(&d, &q, 120_000);
    let mut options = Fathom::options();
    options.defer_effects = true;
    let mut renderer = Renderer::with_options(&d, FORMAT, options);
    let effects = [Water, Glass, ReflectedGlass, Facing, Guide, Study];
    let slots = |r: &Renderer| effects.map(|fx| r.pending_pipelines(fx).count());
    let pending = slots(&renderer);
    assert_eq!(pending, [2, 2, 2, 1, 1, 1]);
    for t in [5., 21., 30., 46., 58., 95., 46.] {
        scene.advance(&d, &q, t);
        let frame = pixels(&d, &q, |e, target| {
            assert!(scene.compose(&mut renderer, &d, &q, e, target, SIZE));
        });
        let (pixels, tail) = frame.as_chunks::<4>();
        assert!(tail.is_empty());
        assert!(pixels.iter().any(|pixel| pixel != &pixels[0]));
        assert_eq!(slots(&renderer), pending, "unexpected first use at {t}s");
    }
}
#[cfg(feature = "school-audit")]
#[test]
#[ignore = "requires GPU readback"]
fn frozen_school_views() {
    let (d, q) = gpu();
    let mut scene = Fathom::new(&d, &q, 120_000);
    scene.advance(&d, &q, 5.);
    scene.advance(&d, &q, 21.);
    let before = school(&d, &q, &scene);
    let mut reference = None;
    let mut worst = 0;
    let mut changed = [0; 2];
    // Alternate which layer sees the first draw of each fresh renderer.
    for i in 0..12 {
        let mut renderer = Renderer::with_options(&d, FORMAT, Fathom::options());
        let mut control = None;
        for visible in [i % 2 == 0, i % 2 != 0] {
            scene.shoal.visible = visible;
            let mut previous = None;
            for frame in 0..5 {
                let image = pixels(&d, &q, |e, v| {
                    assert!(scene.compose(&mut renderer, &d, &q, e, v, SIZE))
                });
                if visible {
                    let (commands, indices) = scene.shoal.audit_buffers();
                    let bytes = copy(&d, &q, commands.size() + indices.size(), |e, read| {
                        e.copy_buffer_to_buffer(commands, 0, read, 0, commands.size());
                        e.copy_buffer_to_buffer(indices, 0, read, commands.size(), indices.size());
                    });
                    // Same camera and allocation throughout. Even inactive tails
                    // of the selection buffers should remain unchanged.
                    let (draws, selection) = bytes.split_at(commands.size() as usize);
                    let base = reference.get_or_insert_with(|| bytes.clone());
                    let (old_draws, old_selection) = base.split_at(commands.size() as usize);
                    assert!(draws == old_draws, "indirect commands changed");
                    assert!(selection == old_selection, "selection workspace changed");
                }
                if let Some(old) = previous {
                    let error = image_error(&image, old);
                    if error != 0 {
                        changed[usize::from(visible)] += 1;
                        println!("renderer {i} frame {frame} visible {visible} error {error}");
                    }
                    worst = worst.max(error);
                }
                previous = Some(image);
            }
            assert!(before == school(&d, &q, &scene));
            let last = previous.unwrap();
            if let Some(other) = control {
                assert!(last != other, "visibility toggle had no effect");
            }
            control = Some(last);
        }
    }
    println!("changed pairs out of 48 each, hidden/visible {changed:?}, worst {worst}");
    assert!(worst < (SIZE[0] * SIZE[1] * 4 / 1000) as usize);
}

#[cfg(feature = "school-audit")]
/// Run alone in a fresh process to exclude prior fish and particle draws.
#[test]
#[ignore = "requires GPU readback"]
fn frozen_water_views() {
    let (d, q) = gpu();
    let mut scene = Fathom::new(&d, &q, 120_000);
    scene.advance(&d, &q, 5.);
    scene.advance(&d, &q, 21.);
    scene.shoal.visible = false;
    scene.living.cast.snow = false;
    let mut changed = 0;
    let mut worst = 0;
    for i in 0..24 {
        let mut renderer = Renderer::with_options(&d, FORMAT, Fathom::options());
        let mut previous = None;
        for frame in 0..5 {
            let image = pixels(&d, &q, |e, v| {
                assert!(scene.compose(&mut renderer, &d, &q, e, v, SIZE))
            });
            if let Some(old) = previous {
                let error = image_error(&image, old);
                if error != 0 {
                    changed += 1;
                    println!("renderer {i} frame {frame} error {error}");
                }
                worst = worst.max(error);
            }
            previous = Some(image);
        }
    }
    println!("changed {changed}/96, worst {worst}");
    assert!(worst < (SIZE[0] * SIZE[1] * 4 / 1000) as usize);
}

#[cfg(feature = "school-audit")]
fn image_error(image: &[u8], old: Vec<u8>) -> usize {
    assert_eq!(image.len(), old.len());
    image
        .iter()
        .zip(old)
        .map(|(a, b)| usize::from(a.abs_diff(b)))
        .sum()
}

/// Fish positions in the visible pass include a fractional prediction between
/// school ticks. Applying it to the input positions instead must yield the
/// same image, including caster positions and geometry chosen for this lens.
#[test]
#[ignore = "GPU comparison at the school crossing"]
fn visible_school_pose() {
    use prism_fathom::scene::SchoolRate;
    let (d, q) = gpu();
    let mut renderer = Renderer::with_options(&d, FORMAT, Fathom::options());
    let size = [1280, 720];
    for rate in [SchoolRate::Hz60, SchoolRate::Hz30] {
        let mut scene = Fathom::with_school(&d, &q, 120_000, rate);
        for instant in [7079, 7248, 7531, 7923] {
            let t = instant as f32 / 240.;
            scene.advance(&d, &q, t);
            let fish = school(&d, &q, &scene);
            let lead = scene.ocean.water.shoal[3];
            assert_eq!(lead == 0., instant == 7248);
            // Match the fused vertex prediction. Rounding the product separately
            // can move tiny triangles across a pixel or a shadow sample.
            let mut displayed = fish.clone();
            for row in displayed.as_chunks_mut::<8>().0 {
                for axis in 0..3 {
                    row[axis] = row[4 + axis].mul_add(lead, row[axis]);
                }
            }
            let cameras = [
                scene.camera,
                Camera {
                    eye: Vec3::new(-6., -8., -3.),
                    target: Vec3::new(0., -9.5, 9.),
                    fov_y: 1.,
                },
            ];
            for (i, camera) in cameras.into_iter().enumerate() {
                scene.camera = camera;
                let mut draw = |scene: &mut Fathom| {
                    pixels_at(&d, &q, size, |e, target| {
                        assert!(scene.compose(&mut renderer, &d, &q, e, target, size));
                    })
                };
                let actual = draw(&mut scene);
                q.write_buffer(scene.shoal.buffer(), 0, bytemuck::cast_slice(&displayed));
                scene.ocean.water.shoal[3] = 0.;
                let reference = draw(&mut scene);
                q.write_buffer(scene.shoal.buffer(), 0, bytemuck::cast_slice(&fish));
                scene.ocean.water.shoal[3] = lead;
                check_view(t, i, &reference, &actual);
            }
            assert!(fish == school(&d, &q, &scene));
        }
    }
}

#[test]
#[ignore = "requires Metal"]
fn guest_samples_once_across_lenses_and_detaches_between_snapshots() {
    #[derive(Default)]
    struct Probe(u32);
    impl Layer for Probe {
        fn snapshot(&mut self, _: &Queue, _: &mut prism_world::LayerEncoder<'_>) {
            self.0 += 1;
        }
    }
    let (d, q) = gpu();
    let mut scene = Fathom::new(&d, &q, 4096);
    let mut renderer = Renderer::with_options(&d, FORMAT, Fathom::options());
    let mut probe = Probe::default();
    scene.advance(&d, &q, 21.);
    let cameras = [scene.camera, scene.lens_at(69.)];
    let mut reference = Vec::new();
    for (i, active) in [false, true, false, true].into_iter().enumerate() {
        let mut views = if active {
            scene.views_with_layer(&mut renderer, &d, &q, &mut probe)
        } else {
            scene.views(&mut renderer, &d, &q)
        };
        for (index, camera) in cameras.into_iter().enumerate() {
            let image = pixels(&d, &q, |e, view| {
                assert!(!views.draw(e, view, [0, 0], camera, ViewRole::Observer));
                assert!(views.draw(e, view, SIZE, camera, ViewRole::Observer));
            });
            if i == 0 {
                reference.push(image);
            } else {
                check_view(21., index, &reference[index], &image);
            }
        }
        drop(views);
        assert_eq!(probe.0, i.div_ceil(2) as u32);
    }
}

#[test]
#[ignore = "requires Metal"]
fn contributed_lamps_freeze_with_the_first_lens_and_expire_with_the_views() {
    let (d, q) = gpu();
    let mut scene = Fathom::new(&d, &q, 4096);
    let mut renderer = Renderer::with_options(&d, FORMAT, Fathom::options());
    scene.advance(&d, &q, 21.);
    let water = scene.ocean.water;
    let director = scene.camera;
    let side = Camera {
        eye: director.eye + Vec3::X,
        ..director
    };
    let point = director.eye + (director.target - director.eye).normalize() * 3.;
    let mut images = Vec::new();
    for on in [false, true, false] {
        let mut views = scene.views(&mut renderer, &d, &q);
        if on {
            assert!(!views.add_light(point, 0., Vec3::ONE));
            assert!(!views.add_light(point, 1., Vec3::NAN));
            assert!(!views.add_light(point, 1., -Vec3::X));
            assert!(views.add_light(point, 0.5, Vec3::ONE));
        }
        for (role, camera) in [(ViewRole::Observer, side), (ViewRole::Primary, director)] {
            images.push(pixels(&d, &q, |e, view| {
                assert!(views.draw(e, view, SIZE, camera, role));
            }));
            assert!(!views.add_light(point, 1., Vec3::ONE));
            assert_eq!(views.water().focus[2], if on { 1. } else { 0. });
        }
    }
    for lens in 0..2 {
        assert_ne!(images[lens], images[2 + lens]);
        check_view(21., lens, &images[lens], &images[4 + lens]);
    }
    assert_eq!(
        bytemuck::bytes_of(&scene.ocean.water),
        bytemuck::bytes_of(&water)
    );
}

/// A filter change may alter shadow rounding. It must leave the same
/// simulation resident and allow returning to the original picture.
#[test]
#[ignore = "requires GPU readback"]
fn paired_shafts_restore_without_advancing() {
    use prism_world::DepthPolicy;
    let (d, q) = gpu();
    for depth in [DepthPolicy::Forward, DepthPolicy::All] {
        let mut options = Fathom::options();
        options.depth = depth;
        let mut scene = Fathom::with_school_depth(&d, &q, 4096, Default::default(), depth);
        let mut renderer = Renderer::with_options(&d, FORMAT, options);
        let size = [640, 360];
        for t in [5., 21., 21.25, 46., 95.] {
            scene.advance(&d, &q, t);
            let before = school(&d, &q, &scene);
            let camera = scene.camera;
            let mut draw = |paired| {
                scene.medium.set_paired_shadows(&d, paired);
                let mut views = scene.views(&mut renderer, &d, &q);
                pixels_at(&d, &q, size, |e, view| {
                    assert!(views.draw(e, view, size, camera, ViewRole::Primary));
                })
            };
            let a = draw(false);
            let b = draw(true);
            let restored = draw(false);
            assert!(before == school(&d, &q, &scene));
            check_view(t, 0, &a, &restored);
            let delta: usize = a
                .iter()
                .zip(&b)
                .map(|(x, y)| usize::from(x.abs_diff(*y)))
                .sum();
            eprintln!("{depth:?} {t} paired absolute sum={delta}");
            // Same broad silhouette guard as the mixed-depth check. Visual
            // acceptance still uses matched native captures and motion.
            assert!(delta < (size[0] * size[1]) as usize * 3);
        }
    }
}

#[test]
#[ignore = "needs a GPU"]
fn school_replays_external_encounters_at_both_rates() {
    use prism_fathom::{
        scene::SchoolRate,
        shoal::{Threat, Threats},
    };
    let (d, q) = gpu();
    for rate in [SchoolRate::Hz60, SchoolRate::Hz30] {
        let mut scene = Fathom::with_school(&d, &q, 1024, rate);
        let end = 30.;
        scene.advance(&d, &q, end);
        let baseline = school(&d, &q, &scene);
        let mut peak_slots = 0;
        let mut changed = vec![];
        for uneven in [false, true] {
            scene.advance(&d, &q, 26.);
            let mut supply = |t: f32, contacts: &mut Threats| {
                assert!(!contacts.push(Threat {
                    reach: f32::NAN,
                    ..Default::default()
                }));
                let contact = Threat {
                    at: Vec3::new(3., -9.5, 9. + (t - 28.)),
                    velocity: Vec3::Z,
                    reach: 3.,
                };
                let mut admitted = 0;
                while contacts.push(contact) {
                    admitted += 1;
                    assert!(admitted <= 4);
                }
                peak_slots = peak_slots.max(admitted);
                // All three authored strikes are active at 29 seconds.
                if t > 29. {
                    assert_eq!(admitted, 1);
                }
            };
            if uneven {
                for t in [26.2, 27.125, 29.35] {
                    scene.advance_with_threats(&d, &q, t, &mut supply);
                }
            }
            scene.advance_with_threats(&d, &q, end, &mut supply);
            assert_eq!(scene.advance_with_threats(&d, &q, end, |_, _| panic!()), 0);
            let observed = school(&d, &q, &scene);
            assert!(observed.iter().all(|v| v.is_finite()));
            assert!(observed != baseline);
            if uneven {
                assert!(observed == changed);
            } else {
                changed = observed;
            }
        }
        assert_eq!(peak_slots, 4);
        scene.advance(&d, &q, 26.);
        scene.advance(&d, &q, end);
        assert!(school(&d, &q, &scene) == baseline);
    }
}
