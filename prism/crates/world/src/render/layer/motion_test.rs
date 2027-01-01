//! One shared motion pass, two host-owned histories. Read the same scanline
//! immediately after each resolve so a later lens can reuse the field.
use super::*;
use crate::motion::{MotionBlur, MotionField, RigidSubject, SubjectPass};
use glam::Mat4;

struct Actor {
    vertices: Buffer,
    indices: Buffer,
    transform: Mat4,
    isolation: f32,
}

struct Probe {
    actors: Vec<Actor>,
    writer: SubjectPass,
    field: MotionField,
    blur: MotionBlur,
    previous: Option<glam::Mat4>,
    subjects: Option<TextureView>,
    read: Buffer,
    reversed: bool,
}

impl Layer for Probe {
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        Some(self)
    }
}

impl Resolve for Probe {
    fn axial_depth(&self) -> bool {
        true
    }

    fn resolve(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        target: &TextureView,
    ) {
        assert_eq!(lens.reversed, self.reversed);
        let bodies: Vec<_> = self
            .actors
            .iter()
            .map(|a| RigidSubject {
                vertices: a.vertices.slice(..),
                indices: a.indices.slice(..),
                current_to_previous: a.transform,
                isolation: a.isolation,
            })
            .collect();
        let image = self.writer.encode(lens, e, self.previous, &bodies);
        let field = self
            .field
            .encode(lens, e, self.previous, image.or(self.subjects.as_ref()));
        assert_eq!(field.texture().format(), TextureFormat::Rgba16Float);
        let mut row = field.texture().as_image_copy();
        row.origin.y = 16;
        e.encoder.copy_texture_to_buffer(
            row,
            TexelCopyBufferInfo {
                buffer: &self.read,
                layout: Default::default(),
            },
            Extent3d {
                width: 64,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        self.blur.apply(lens, e, source, field, target);
    }
}

// Fixture values are zero or exactly representable normal half floats.
fn half(x: f32) -> u16 {
    if x == 0. {
        return 0;
    }
    let bits = x.to_bits();
    ((bits >> 16) as u16 & 0x8000) | ((((bits & 0x7fff_ffff) >> 13) - (112 << 10)) as u16)
}

#[test]
#[ignore = "requires GPU"]
fn motion_respects_visibility_and_independent_lens_cuts() {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )
    .unwrap();
    let (d, q) = crate::block_on(adapter.request_device(&Default::default())).unwrap();
    let format = TextureFormat::Rgba8UnormSrgb;
    let target = target_view(&d, 64, 32, format, 1, TextureUsages::empty());
    let mut renderer = Renderer::with_options(
        &d,
        format,
        RendererOptions {
            depth: DepthPolicy::Observers,
            ..Default::default()
        },
    );
    let mut mesh = Mesh::default();
    // A foreground post at two metres occludes the middle of a four-metre wall.
    for (z, w) in [(2., 0.875), (4., 10.)] {
        let [a, b, c, d] = [(-w, -6.), (-w, 6.), (w, 6.), (w, -6.)]
            .map(|(x, y)| mesh.vertex(Vec3::new(x, y, z), -Vec3::Z, Vec3::ONE, 0.5, 0., 0.));
        mesh.geometry.indices.extend([a, b, c, c, d, a]);
    }
    let sun = crate::Sun {
        direction: Vec3::Y,
        time: 0.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let subjects = target_view(
        &d,
        64,
        32,
        HDR,
        1,
        TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
    );
    let mut pixels = vec![[0u16; 4]; 64 * 32];
    for (x, sample) in [
        (12, [3., -2., 0.25, 0.5]),
        (20, [-4., 1., 0.25, 0.75]),
        (32, [7., 7., 0.25, 1.]), // hidden by post
        (44, [0., 0., 0.25, 1.]), // pinned to screen
        (52, [7., 7., 0., 1.]),   // absent
    ] {
        pixels[64 * 16 + x] = sample.map(half);
    }
    // Exercise the half-float boundary for both roles even if both
    // lens projections happen to reconstruct the wall depth exactly.
    pixels[64 * 16 + 16] = pixels[64 * 16 + 12];
    pixels[64 * 16 + 16][2] -= 1;
    pixels[64 * 16 + 48] = pixels[64 * 16 + 12];
    pixels[64 * 16 + 48][2] -= 3;
    q.write_texture(
        subjects.texture().as_image_copy(),
        bytemuck::cast_slice(&pixels),
        TexelCopyBufferLayout {
            bytes_per_row: Some(512),
            ..Default::default()
        },
        subjects.texture().size(),
    );
    let mut probe = Probe {
        actors: vec![],
        writer: SubjectPass::new(&d),
        field: MotionField::new(&d),
        blur: MotionBlur::new(&d),
        previous: None,
        subjects: None,
        read: buffer(&d, 512, BufferUsages::MAP_READ),
        reversed: false,
    };
    let camera = |eye| Camera {
        eye,
        target: eye + Vec3::Z,
        fov_y: std::f32::consts::FRAC_PI_2,
    };
    let clip = crate::ClipRange::default();
    renderer.clip[0] = Some(clip);
    let mut update = Some((&mesh, sun));
    let mut draw = |role, eye, previous, overrides: bool| {
        let mut e = d.create_command_encoder(&Default::default());
        probe.reversed = matches!(role, ViewRole::Observer);
        probe.previous = previous;
        probe.subjects = overrides.then(|| subjects.clone());
        assert!(renderer.compose_layered(
            &d,
            &q,
            &mut e,
            &target,
            [64, 32],
            update.take(),
            Composition::Single {
                camera: camera(eye),
                original: false
            },
            role,
            &mut [&mut probe]
        ));
        q.submit([e.finish()]);
        probe
            .read
            .slice(..)
            .map_async(MapMode::Read, |r| r.unwrap());
        d.poll(PollType::wait_indefinitely()).unwrap();
        let row =
            bytemuck::cast_slice::<u8, [u16; 4]>(&probe.read.slice(..).get_mapped_range().unwrap())
                .to_vec();
        probe.read.unmap();
        row
    };
    let a = ViewRole::Primary;
    let b = ViewRole::Observer;
    let origin = camera(Vec3::ZERO);
    let pa = Some(clip.matrix(origin, 2., 0., false));
    let observer = camera(Vec3::new(0.25, -0.5, 0.));
    let pb = Some(clip.matrix(observer, 2., 0., true));
    let ea = Vec3::new(0.25, 0.5, 0.);
    let eb = Vec3::new(-0.25, -0.75, 0.);
    let first = draw(a, ea, pa, true);
    let second = draw(b, eb, pb, true);
    assert_eq!(first, draw(a, ea, pa, true));
    let cut = draw(a, Vec3::ZERO, None, true);
    assert_eq!(second, draw(b, eb, pb, true));
    let camera_only = draw(a, ea, pa, false);

    // 90 degree vertical FOV and 32 rows give a 16 px focal length.
    // Translation therefore moves the post twice as far as the wall.
    for (row, dx, dy) in [(&first, -1., 2.), (&second, 2., -1.)] {
        for x in [12, 16, 20, 44] {
            let mut expected = pixels[64 * 16 + x];
            expected[2] = row[52][2]; // retain actual visible depth
            assert_eq!(row[x], expected, "x={x}");
        }
        for (x, expected) in [
            (32, [2. * dx, 2. * dy, 0.5]),
            (48, [dx, dy, 0.25]),
            (52, [dx, dy, 0.25]),
        ] {
            assert_eq!(row[x][3], 0);
            for (value, want) in row[x].iter().zip(expected.map(half)) {
                assert!(value.abs_diff(want) <= 2, "x={x}, {value:x} vs {want:x}");
            }
        }
    }
    for x in [12, 44] {
        assert_eq!(camera_only[x][3], 0);
        assert!(camera_only[x]
            .iter()
            .zip(first[52])
            .all(|(v, w)| v.abs_diff(w) <= 2));
    }
    for p in cut {
        assert_eq!([p[0], p[1], p[3]], [0; 3]);
        assert!(p[2] > 0);
    }
}

#[test]
#[ignore = "requires GPU"]
fn independent_meshes_cross_behind_a_post() {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )
    .unwrap();
    let (d, q) = crate::block_on(adapter.request_device(&Default::default())).unwrap();
    let format = TextureFormat::Rgba8UnormSrgb;
    let target = target_view(&d, 64, 32, format, 1, TextureUsages::COPY_SRC);
    let mut renderer = Renderer::with_options(
        &d,
        format,
        RendererOptions {
            depth: DepthPolicy::Observers,
            ..Default::default()
        },
    );
    let clip = crate::ClipRange::default();
    renderer.clip[0] = Some(clip);
    let sun = crate::Sun {
        direction: Vec3::Y,
        time: 0.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let mut probe = Probe {
        field: MotionField::new(&d),
        blur: MotionBlur::new(&d),
        previous: None,
        subjects: None,
        actors: vec![],
        writer: SubjectPass::new(&d),
        read: buffer(&d, 512, BufferUsages::MAP_READ),
        reversed: false,
    };
    let camera = |eye| Camera {
        eye,
        target: eye + Vec3::Z,
        fov_y: std::f32::consts::FRAC_PI_2,
    };
    let rgb = buffer(&d, 256, BufferUsages::MAP_READ);
    let mut draw = |observer: bool, cut: bool, swap: bool, near: bool, step: f32| {
        let mut mesh = Mesh::default();
        if !observer {
            probe.actors.clear();
            // The same world vertices and indices feed colour and shutter passes.
            let mut quad = |z: f32, x: f32, w: f32, color: Vec3, dx: f32, isolation: f32| {
                let base = mesh.geometry.vertices.len() as u32;
                let ids = [(-w, -6.), (-w, 6.), (w, 6.), (w, -6.)].map(|(u, y)| {
                    mesh.vertex(Vec3::new(u - x, y, z), -Vec3::Z, color, 0.5, 0., 0.)
                });
                let [a, b, c, f] = ids;
                let indices = [a, b, c, c, f, a];
                mesh.geometry.indices.extend(indices);
                if isolation > 0. {
                    probe.actors.push(Actor {
                        vertices: crate::gpu::filled(
                            &d,
                            "actor",
                            BufferUsages::VERTEX,
                            bytemuck::cast_slice(&mesh.geometry.vertices[base as usize..]),
                        ),
                        indices: crate::gpu::filled(
                            &d,
                            "actor",
                            BufferUsages::INDEX,
                            bytemuck::cast_slice(&indices.map(|i| i - base)),
                        ),
                        transform: Mat4::from_translation(Vec3::X * dx),
                        isolation,
                    });
                }
            };
            quad(2., 0., 0.25, Vec3::ONE, 0., 0.);
            if near {
                quad(4., 2. + step, 3., Vec3::X, 1., 0.5);
            }
            quad(8., -3. - 2. * step, 8., Vec3::Y, -2., 1.);
        }
        if swap {
            probe.actors.reverse();
        }
        probe.reversed = observer;
        probe.previous = (!cut).then(|| {
            clip.matrix(
                camera(if observer { Vec3::X } else { Vec3::ZERO }),
                2.,
                0.,
                observer,
            )
        });
        let mut e = d.create_command_encoder(&Default::default());
        assert!(renderer.compose_layered(
            &d,
            &q,
            &mut e,
            &target,
            [64, 32],
            (!observer).then_some((&mesh, sun)),
            Composition::Single {
                camera: camera(Vec3::ZERO),
                original: false
            },
            if observer {
                ViewRole::Observer
            } else {
                ViewRole::Primary
            },
            &mut [&mut probe]
        ));
        let mut from = target.texture().as_image_copy();
        from.origin.y = 16;
        e.copy_texture_to_buffer(
            from,
            TexelCopyBufferInfo {
                buffer: &rgb,
                layout: Default::default(),
            },
            Extent3d {
                width: 64,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        q.submit([e.finish()]);
        if swap {
            probe.actors.reverse();
        }
        let read = |b: &Buffer| {
            b.slice(..).map_async(MapMode::Read, |r| r.unwrap());
            d.poll(PollType::wait_indefinitely()).unwrap();
            let bytes = b.slice(..).get_mapped_range().unwrap().to_vec();
            b.unmap();
            bytes
        };
        (
            bytemuck::cast_slice::<u8, [u16; 4]>(&read(&probe.read)).to_vec(),
            read(&rgb),
        )
    };
    // Start on opposite sides, advance four pixels each per step.
    let before = draw(false, false, false, true, -3.);
    let first = draw(false, false, false, true, 0.);
    let observer = draw(true, false, true, true, 0.);
    assert_eq!(first, draw(false, false, true, true, 0.));
    let cut = draw(false, true, false, true, 0.);
    assert_ne!(first.1, cut.1);
    assert!(cut.0.iter().all(|v| v[0] == 0 && v[3] == 0));
    assert_eq!(observer, draw(true, false, false, true, 0.));
    let moved = draw(false, false, false, true, 1.);
    let removed = draw(false, false, false, false, 1.);
    let check = |p: [u16; 4], dx: f32, isolation: f32| {
        assert!(
            (p[0].abs_diff(half(dx)) <= 2 || (dx == 0. && p[0] == 0x8000))
                && p[1] & 0x7fff == 0
                && p[3] == half(isolation),
            "{p:x?} vs {dx} {isolation}"
        );
    };
    check(before.0[20], 4., 1.);
    check(before.0[44], -4., 0.5);
    check(first.0[28], -4., 0.5);
    check(first.0[32], 0., 0.);
    check(first.0[44], 4., 1.);
    check(observer.0[28], 0., 0.5);
    check(observer.0[44], 6., 1.);
    check(moved.0[34], 4., 1.);
    check(removed.0[20], 0., 0.);
    check(removed.0[28], 4., 1.);
}
