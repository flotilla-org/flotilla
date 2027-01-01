use super::*;

#[derive(Default)]
struct Tint {
    token: LayerGeneration,
    dynamic: bool,
    disabled: bool,
    green: bool,
    ink: bool,
    axial: bool,
    sky: bool,
    samples: SampleInputs,
    computes: usize,
    resolves: usize,
    reversed: bool,
    extent: [u32; 2],
}

impl Layer for Tint {
    fn generation(&self) -> Option<&LayerGeneration> {
        (!self.dynamic).then_some(&self.token)
    }

    fn compute(&mut self, _: &Lens<'_>, _: &mut LayerEncoder<'_>) {
        self.computes += 1;
    }

    fn fills_sky(&self) -> bool {
        self.sky
    }

    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        (!self.disabled).then_some(self)
    }
}

impl Resolve for Tint {
    fn display_linear_output(&self) -> bool {
        self.ink
    }

    fn sample_inputs(&self) -> SampleInputs {
        self.samples
    }

    fn axial_depth(&self) -> bool {
        self.axial
    }
    fn resolve(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        _: &TextureView,
        target: &TextureView,
    ) {
        self.resolves += 1;
        self.reversed = lens.reversed;
        self.extent = lens.size;
        assert_eq!(lens.samples.axial.is_some(), self.axial);
        assert_eq!(lens.samples.color.is_some(), self.samples.color && AA > 1);
        assert_eq!(lens.samples.depth.is_some(), self.samples.depth && AA > 1);
        let color = if lens.camera.eye.x > 0. {
            Color::BLUE
        } else if self.ink {
            Color {
                r: 0.18,
                g: 0.5,
                b: 0.0,
                a: 0.0,
            }
        } else if self.green {
            Color::GREEN
        } else {
            Color::RED
        };
        drop(e.draw("layer tint", target, Some(color)));
    }
}

#[test]
fn only_active_passes_plan_attachments_in_stack_order() {
    struct Geometry;
    impl Layer for Geometry {}
    let mut cache = Cache::default();
    let mut a = Tint {
        axial: true,
        ..Tint::default()
    };
    let mut b = Tint {
        dynamic: true,
        ink: true,
        ..Tint::default()
    };
    b.samples.depth = true;
    cache.update(&mut [&mut a, &mut Geometry, &mut b]);
    assert!(!cache.cacheable());
    {
        let mut passes = cache.resolves();
        let (index, first) = passes.next().unwrap();
        assert_eq!(index, 0);
        assert!(first.axial && !first.display_linear);
        let (index, last) = passes.next().unwrap();
        assert_eq!(index, 2);
        assert!(last.display_linear && last.samples.depth);
        assert!(passes.next().is_none());
    }

    a.disabled = true;
    assert!(cache.update(&mut [&mut a, &mut Geometry, &mut b]));
    assert_eq!(cache.resolves().next().unwrap().0, 2);
    assert_eq!(cache.resolves().count(), 1);
    b.disabled = true;
    assert!(cache.update(&mut [&mut a, &mut Geometry, &mut b]));
    assert_eq!(cache.resolves().count(), 0);
}

#[test]
fn generation_tracks_identity_order_and_replacement() {
    let mut cache = Cache::default();
    let mut a = Tint::default();
    let mut b = Tint::default();
    assert!(cache.update(&mut [&mut a, &mut b]));
    assert!(cache.cacheable());
    assert!(!cache.update(&mut [&mut a, &mut b]));
    assert!(cache.update(&mut [&mut b, &mut a]));
    a = Tint::default();
    assert!(cache.update(&mut [&mut b, &mut a]));
    a.axial = true;
    assert!(cache.update(&mut [&mut b, &mut a]));
    a.sky = true;
    assert!(cache.update(&mut [&mut b, &mut a]));
    a.token.advance();
    assert!(cache.update(&mut [&mut b, &mut a]));
    b.dynamic = true;
    assert!(cache.update(&mut [&mut b, &mut a]));
    assert!(!cache.cacheable());
    assert!(cache.update(&mut []));
    assert!(cache.cacheable());
}

#[test]
#[ignore = "requires Metal"]
fn layer_cache_follows_the_resolved_image() {
    for format in [TextureFormat::Rgba8UnormSrgb, TextureFormat::Rgba8Unorm] {
        check_resolved_image(format);
    }
}

fn check_resolved_image(format: TextureFormat) {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )
    .unwrap();
    let (d, q) = crate::block_on(adapter.request_device(&DeviceDescriptor {
        required_features: crate::meter::features(adapter.features()),
        ..Default::default()
    }))
    .unwrap();
    let target = target_view(&d, 64, 32, format, 1, TextureUsages::COPY_SRC);
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size: 64 * 32 * 4,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mesh = Mesh::default();
    let sun = crate::Sun {
        direction: Vec3::new(-0.5, 0.8, 0.1).normalize(),
        time: 1.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let mut renderer = Renderer::with_options(
        &d,
        format,
        crate::RendererOptions {
            depth: DepthPolicy::Observers,
            ..Default::default()
        },
    );
    let camera = |x| Camera {
        eye: Vec3::new(x, 3., -5.),
        target: Vec3::ZERO,
        fov_y: 0.9,
    };
    let readback = |mut e: CommandEncoder| {
        let tex = target.texture();
        e.copy_texture_to_buffer(
            tex.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &read,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            tex.size(),
        );
        q.submit([e.finish()]);
        read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        d.poll(PollType::wait_indefinitely()).unwrap();
        let pixels = read.slice(..).get_mapped_range().unwrap().to_vec();
        read.unmap();
        pixels
    };
    let mut footprints = Vec::new();
    let mut render = |layers: &mut [&mut dyn Layer], layout, prepare: bool, hit: bool| {
        let before = renderer.resolved_reuses();
        let mut e = d.create_command_encoder(&Default::default());
        assert!(renderer.compose_layered(
            &d,
            &q,
            &mut e,
            &target,
            [64, 32],
            prepare.then_some((&mesh, sun)),
            layout,
            ViewRole::Primary,
            layers
        ));
        assert_eq!(renderer.resolved_reuses() - before, u64::from(hit));
        footprints.push(renderer.observer_targets());
        readback(e)
    };
    let mut draw = |layers: &mut [&mut dyn Layer], x, prepare, hit| {
        render(
            layers,
            Composition::Single {
                camera: camera(x),
                original: false,
            },
            prepare,
            hit,
        )
    };
    let mut a = Tint::default();
    let mut b = Tint {
        green: true,
        ..Default::default()
    };
    let red = draw(&mut [&mut a], 0., true, false);
    assert!(red == draw(&mut [&mut a], 0., false, true));
    assert_eq!((a.computes, a.resolves), (1, 1));
    // A,B,A creates a spare image. B and A must now hit independently.
    let blue = draw(&mut [&mut a], 1., false, false);
    assert!(red != blue);
    assert!(red == draw(&mut [&mut a], 0., false, false));
    assert!(blue == draw(&mut [&mut a], 1., false, true));
    assert!(red == draw(&mut [&mut a], 0., false, true));
    let green = draw(&mut [&mut b], 0., false, false);
    assert!(green != red);
    assert!(green == draw(&mut [&mut a, &mut b], 0., false, false));
    assert!(green == draw(&mut [&mut a, &mut b], 0., false, true));
    assert!(red == draw(&mut [&mut b, &mut a], 0., false, false));
    a.green = true;
    a.token.advance();
    assert!(green == draw(&mut [&mut b, &mut a], 0., false, false));
    assert!(green == draw(&mut [&mut b, &mut a], 0., true, false));
    // Changing ownership must invalidate even if aggregate storage is unchanged.
    a.samples.color = true;
    b.samples.depth = true;
    assert!(green == draw(&mut [&mut b, &mut a], 0., false, false));
    assert!(green == draw(&mut [&mut b, &mut a], 0., false, true));
    std::mem::swap(&mut a.samples, &mut b.samples);
    assert!(green == draw(&mut [&mut b, &mut a], 0., false, false));
    a.samples.color = true;
    b.samples = SampleInputs::default();
    assert!(green == draw(&mut [&mut b, &mut a], 0., false, false));
    assert!(green == draw(&mut [&mut b, &mut a], 0., false, true));
    a.axial = true;
    assert!(green == draw(&mut [&mut b, &mut a], 0., false, false));
    assert!(green == draw(&mut [&mut b, &mut a], 0., false, true));
    a.axial = false;
    assert!(green == draw(&mut [&mut b, &mut a], 0., false, false));
    // Only the final resolve owns the output transfer. Toggle it without
    // touching geometry or the layer generation to exercise the cache key.
    b.ink = true;
    assert!(green == draw(&mut [&mut b, &mut a], 0., false, false));
    a.ink = true;
    let ink = draw(&mut [&mut b, &mut a], 0., false, false);
    let (pixels, tail) = ink.as_chunks::<4>();
    assert!(tail.is_empty() && !pixels.is_empty());
    assert!(
        pixels.iter().all(|c| c[0].abs_diff(118) <= 1
            && c[1].abs_diff(188) <= 1
            && c[2] == 0
            && c[3] == 255),
        "{format:?} {:?}",
        &ink[..4]
    );
    assert!(ink == draw(&mut [&mut b, &mut a], 0., false, true));
    a.ink = false;
    b.ink = false;
    assert!(green == draw(&mut [&mut b, &mut a], 0., false, false));
    b.dynamic = true;
    for _ in 0..2 {
        assert!(green == draw(&mut [&mut b, &mut a], 0., false, false));
    }
    let stock = draw(&mut [], 0., false, false);
    assert!(stock != green);
    assert!(stock == draw(&mut [], 0., false, true));

    // Follow a dynamic layer through the final viewport and reveal masks.
    a.green = false;
    a.dynamic = true;
    let cameras = [camera(-1.), camera(1.)];
    for (layout, left, right) in [
        (Composition::Split(cameras), 8, 56),
        (
            Composition::Handoff {
                cameras,
                incoming: 0.25,
            },
            40,
            56,
        ),
        (
            Composition::Reveal {
                cameras,
                incoming: 0.4,
                shape: Aperture::Iris,
                anchor: None,
            },
            4,
            32,
        ),
    ] {
        let pixels = render(&mut [&mut a], layout, true, false);
        let contrast = |x: usize| {
            let i = (16 * 64 + x) * 4;
            i32::from(pixels[i]) - i32::from(pixels[i + 2])
        };
        assert!(
            contrast(left) > 40 && contrast(right) < -40,
            "x={left}, {right}: {}, {}",
            contrast(left),
            contrast(right)
        );
    }

    // Same-size A,A,B,A learns one extra HDR image on the return to A.
    // The initial layered resolve already needs a second HDR image.
    assert!(footprints.iter().all(|f| f.second.is_none()));
    assert_eq!(footprints[0].first.stored_bytes, 64 * 32 * 16);
    assert_eq!(footprints[0], footprints[2]);
    let mut learned = footprints[0];
    learned.first.stored_bytes += 64 * 32 * 8;
    assert_eq!(footprints[3], learned);
    assert_eq!(footprints[4], learned);

    // The observer uses reverse depth and the last layer owns display transfer.
    // Force a resolve so a cached result cannot conceal a missing host pass.
    let layout = Composition::Single {
        camera: camera(0.),
        original: false,
    };
    a.ink = true;
    b.green = true;
    let mut e = d.create_command_encoder(&Default::default());
    renderer.prepare(&d, &q, &mut e, &mesh, sun);
    assert!(!renderer.redraw_native_layered(
        &d,
        &q,
        &mut e,
        &target,
        [64, 32],
        layout,
        ViewRole::Observer,
        &mut [&mut b, &mut a],
    ));
    assert!(renderer.compose_layered(
        &d,
        &q,
        &mut e,
        &target,
        [64, 32],
        None,
        layout,
        ViewRole::Observer,
        &mut [&mut b, &mut a],
    ));
    assert!(readback(e) == ink);
    // Exercise a real scaled observation on each side of the full-size redraw.
    let scaled = renderer.set_budget(&d, &q, Some(60));
    if scaled {
        renderer.adaptive.as_mut().unwrap().simulate_overload();
        a.dynamic = true;
        let mut e = d.create_command_encoder(&Default::default());
        assert!(renderer.compose_layered(
            &d,
            &q,
            &mut e,
            &target,
            [64, 32],
            None,
            layout,
            ViewRole::Observer,
            &mut [&mut b, &mut a]
        ));
        readback(e);
        assert_eq!(a.extent, [32, 16]);
    }
    let prepared = renderer.prepare_count();
    let before = (a.resolves, b.resolves);
    let mut e = d.create_command_encoder(&Default::default());
    assert!(renderer.redraw_native_layered(
        &d,
        &q,
        &mut e,
        &target,
        [64, 32],
        layout,
        ViewRole::Observer,
        &mut [&mut b, &mut a],
    ));
    assert!(readback(e) == ink);
    assert_eq!(a.extent, [64, 32]);
    assert!(a.reversed && b.reversed);
    assert_eq!((a.resolves, b.resolves), (before.0 + 1, before.1 + 1));
    assert_eq!(renderer.prepare_count(), prepared);
    let mut e = d.create_command_encoder(&Default::default());
    assert!(renderer.redraw_native(&d, &q, &mut e, &target, [64, 32], camera(0.), false));
    assert!(readback(e) == stock);
    if scaled {
        let mut e = d.create_command_encoder(&Default::default());
        assert!(renderer.compose_layered(
            &d,
            &q,
            &mut e,
            &target,
            [64, 32],
            None,
            layout,
            ViewRole::Observer,
            &mut [&mut b, &mut a]
        ));
        readback(e);
        assert_eq!(a.extent, [32, 16]);
        assert_eq!(renderer.prepare_count(), prepared);
        eprintln!("observer budget restored after native redraw ({format:?})");
    }
}

#[test]
#[ignore = "requires GPU"]
fn axial_depth_tracks_the_lens_and_ignores_colour() {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )
    .unwrap();
    let (d, q) = crate::block_on(adapter.request_device(&Default::default())).unwrap();
    let format = TextureFormat::Rgba8UnormSrgb;
    let target = target_view(&d, 64, 32, format, 1, TextureUsages::COPY_SRC);
    let mut mesh = Mesh::default();
    for (x, y) in [(-1., -0.8), (0., 0.9), (1., -0.8)] {
        mesh.vertex(Vec3::new(x, y, 0.), -Vec3::Z, Vec3::ONE, 0.5, 0., 0.);
    }
    mesh.geometry.indices.extend([0, 1, 2]);
    let sun = crate::Sun {
        direction: Vec3::Y,
        time: 0.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size: 256 * 32,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    for depth in [DepthPolicy::Forward, DepthPolicy::All] {
        let mut renderer = Renderer::with_options(
            &d,
            format,
            crate::RendererOptions {
                depth,
                ..Default::default()
            },
        );
        renderer.clip[0] = crate::ClipRange::new(0.04, 100.);
        let mut a = Tint {
            axial: true,
            ..Default::default()
        };
        let mut b = Tint {
            axial: true,
            green: true,
            ..Default::default()
        };
        for (distance, bits) in [(2., 0x3800u16), (4., 0x3400u16)] {
            let mut e = d.create_command_encoder(&Default::default());
            let camera = Camera {
                eye: -Vec3::Z * distance,
                target: Vec3::ZERO,
                fov_y: 0.9,
            };
            assert!(renderer.compose_layered(
                &d,
                &q,
                &mut e,
                &target,
                [64, 32],
                (distance == 2.).then_some((&mesh, sun)),
                Composition::Single {
                    camera,
                    original: false
                },
                ViewRole::Primary,
                &mut [&mut a, &mut b]
            ));
            // The axial field needs sampled depth, shared by both effects.
            // Colour remains transient. The two HDR images alternate.
            let targets = renderer.observer_targets().first;
            assert_eq!(targets.stored_bytes, 64 * 32 * (16 + 4 * u64::from(AA) + 4));
            assert_eq!(targets.transient_bytes, 64 * 32 * 8 * u64::from(AA));
            // Both post effects have replaced every colour channel, including alpha.
            let field = renderer.views.axial.as_ref().unwrap().image.texture();
            e.copy_texture_to_buffer(
                field.as_image_copy(),
                TexelCopyBufferInfo {
                    buffer: &read,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(256),
                        rows_per_image: None,
                    },
                },
                field.size(),
            );
            q.submit([e.finish()]);
            read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
            d.poll(PollType::wait_indefinitely()).unwrap();
            let bytes = read.slice(..).get_mapped_range().unwrap();
            let rg = |x: usize, y: usize| {
                let i = (y * 64 + x) * 4;
                (
                    u16::from_le_bytes([bytes[i], bytes[i + 1]]),
                    u16::from_le_bytes([bytes[i + 2], bytes[i + 3]]),
                )
            };
            assert_eq!(rg(0, 0), (0, 0));
            let (near, mean) = rg(32, 16);
            assert!(
                near.abs_diff(bits) <= 1 && mean == near,
                "{depth:?} {distance} {near:x} {mean:x}"
            );
            assert!((0..32).any(|y| (0..64).any(|x| {
                let (near, mean) = rg(x, y);
                near.abs_diff(bits) <= 1 && mean > 0 && mean < near
            })));
            drop(bytes);
            read.unmap();
        }
        assert_eq!((a.resolves, b.resolves), (2, 2));
    }
}
