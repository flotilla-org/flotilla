//! Lens-local depth. Never change the light map, facing atlas or study cameras.
use super::*;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Policy {
    #[default]
    Forward,
    Primary,
    Observers,
    All,
}

impl Policy {
    pub fn reversed(self, role: ViewRole) -> bool {
        matches!(
            (self, role),
            (Self::All, _)
                | (Self::Primary, ViewRole::Primary)
                | (Self::Observers, ViewRole::Observer)
        )
    }
}

pub(super) fn projection(camera: Camera, aspect: f32) -> glam::Mat4 {
    let p = lh::proj::directx::perspective_infinite_reverse(
        camera.fov_y,
        aspect,
        crate::ClipRange::default().near,
    );
    p * Space::Left.view(camera.eye, camera.target)
}

// Explicit layout for paired and deferred pipelines. Auto layouts are pipeline-exclusive.
// Both variants then consume the same lighting, facing and water bind groups.
pub(super) fn pipelines(
    d: &Device,
    desc: &RenderPipelineDescriptor<'_>,
    lights: &[BindGroupEntry<'_>],
    enabled: bool,
    // Precompiled screenFar, when the vertex module is precompiled too.
    far: Option<&ShaderModule>,
) -> (RenderPipeline, Option<RenderPipeline>) {
    if !enabled {
        return (d.create_render_pipeline(desc), None);
    }
    let fs = desc.fragment.as_ref().and_then(|f| f.entry_point);
    let (_, shared) = shared_layout(d, desc.label, lights, fs);
    let mut paired = RenderPipelineDescriptor {
        layout: Some(&shared),
        ..desc.clone()
    };
    let forward = d.create_render_pipeline(&paired);
    paired.depth_stencil.as_mut().unwrap().depth_compare = Some(CompareFunction::GreaterEqual);
    if fs == Some("sky") {
        paired.vertex.entry_point = Some("screenFar");
        if let Some(far) = far {
            paired.vertex.module = far;
        }
    }
    (forward, Some(d.create_render_pipeline(&paired)))
}

pub(super) fn shared_layout(
    d: &Device,
    label: Option<&str>,
    lights: &[BindGroupEntry],
    fs: Option<&str>,
) -> (BindGroupLayout, PipelineLayout) {
    let buffer = |ty| BindingType::Buffer {
        ty,
        has_dynamic_offset: false,
        min_binding_size: None,
    };
    let texture = |sample_type| BindingType::Texture {
        sample_type,
        view_dimension: TextureViewDimension::D2,
        multisampled: false,
    };
    let image = texture(TextureSampleType::Float { filterable: true });
    let filter = BindingType::Sampler(SamplerBindingType::Filtering);
    let storage = buffer(BufferBindingType::Storage { read_only: true });
    let entry = |binding, ty| BindGroupLayoutEntry {
        binding,
        ty,
        visibility: ShaderStages::VERTEX_FRAGMENT,
        count: None,
    };
    let layout = |entries: &[BindGroupLayoutEntry]| {
        d.create_bind_group_layout(&BindGroupLayoutDescriptor { label, entries })
    };
    let lighting = layout(
        &lights
            .iter()
            .map(|e| {
                entry(
                    e.binding,
                    match e.binding {
                        0 => buffer(BufferBindingType::Uniform),
                        1 => texture(TextureSampleType::Depth),
                        2 => BindingType::Sampler(SamplerBindingType::Comparison),
                        3 | 8 => image,
                        4 => filter,
                        5..=7 => storage,
                        _ => unreachable!(),
                    },
                )
            })
            .collect::<Vec<_>>(),
    );
    let inputs = match fs {
        Some("shade" | "shadeLake") => Some(layout(&[
            entry(0, filter),
            entry(1, image),
            entry(2, image),
        ])),
        Some("developDisc") => Some(layout(&[entry(3, storage), entry(4, storage)])),
        // Only precompiled DX12 shaders give these an explicit layout.
        Some("finish" | "reveal" | "finishCel" | "revealCel") => {
            Some(layout(&[entry(0, filter), entry(1, image)]))
        }
        _ => None,
    };
    let groups = [Some(&lighting), inputs.as_ref()];
    let shared = d.create_pipeline_layout(&PipelineLayoutDescriptor {
        label,
        bind_group_layouts: &groups[..1 + usize::from(inputs.is_some())],
        immediate_size: 0,
    });
    (lighting, shared)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finite_planes_bound_both_depth_conventions() {
        use crate::ClipRange;
        for (near, far) in [
            (0., 1.),
            (-1., 1.),
            (1., 1.),
            (2., 1.),
            (f32::NAN, 2.),
            (1., f32::INFINITY),
            (1., f32::MAX),
        ] {
            assert!(ClipRange::new(near, far).is_none());
        }
        let camera = Camera {
            eye: Vec3::ZERO,
            target: Vec3::Z,
            fov_y: 1.,
        };
        let range = ClipRange::new(2., 4096.).unwrap();
        for reversed in [false, true] {
            let matrix = range.matrix(camera, 1.6, 0.3, reversed);
            let z = |d| matrix.project_point3(Vec3::Z * d).z;
            let near = u8::from(reversed) as f32;
            assert!((z(2.) - near).abs() < 1e-6);
            assert!((z(4096.) - (1. - near)).abs() < 1e-6);
            assert!((0.0..=1.).contains(&z(300.)));
            for distance in [1., 8192.] {
                assert!(!(0.0..=1.).contains(&z(distance)));
            }
        }
    }

    #[test]
    fn distant_camera_can_pick_beyond_the_default_far_plane() {
        let camera = Camera {
            eye: Vec3::new(0., 300., -400.),
            target: Vec3::ZERO,
            fov_y: 1.,
        };
        let point = Vec3::new(-3., 0., 5.);
        let range = crate::ClipRange::new(0.5, 2000.).unwrap();
        assert!(camera.matrix(1.6).project_point3(point).z > 1.);
        for reversed in [false, true] {
            let ndc = range
                .matrix(camera, 1.6, -0.5, reversed)
                .project_point3(point);
            assert!((0.0..1.).contains(&ndc.z));
            let uv = [0.5 + ndc.x * 0.5, 0.5 - ndc.y * 0.5];
            let pick =
                |r: crate::ClipRange| r.course_hit(camera, 1.6, uv, Default::default(), -0.5);
            assert!(pick(Default::default()).is_none());
            let [x, z] = pick(range).unwrap();
            assert!(point.distance(Vec3::new(x, 0., z)) < 1e-4);
        }
    }

    #[test]
    fn rolled_pick_checks_axial_depth_before_course_coordinates() {
        use crate::ClipRange;
        let camera = Camera {
            eye: Vec3::Y * 10.,
            target: Vec3::ZERO,
            fov_y: 1.2,
        };
        let point = Vec3::new(4., 0., 3.);
        let range = ClipRange::new(9., 10.5).unwrap();
        for reversed in [false, true] {
            let screen = range
                .matrix(camera, 1.3, 0.7, reversed)
                .project_point3(point);
            let uv = [0.5 + screen.x * 0.5, 0.5 - screen.y * 0.5];
            let pick = |r: ClipRange| r.course_hit(camera, 1.3, uv, Default::default(), 0.7);
            let [x, z] = pick(range).unwrap();
            assert!((x - 4.).abs() < 1e-5 && (z - 3.).abs() < 1e-5);
            assert!(pick(ClipRange::new(1., 9.).unwrap()).is_none());
            assert!(pick(ClipRange::new(11., 20.).unwrap()).is_none());
        }
    }

    #[test]
    fn polar_camera_matches_forward_framing_with_reversed_depth() {
        for eye in [Vec3::Y, -Vec3::Y] {
            let camera = Camera {
                eye,
                target: Vec3::ZERO,
                fov_y: 1.,
            };
            let reversed = projection(camera, 1.6);
            assert!(reversed.inverse().is_finite());
            let point = Vec3::new(0.2, 0., 0.3);
            let screen = reversed.project_point3(point);
            assert_eq!(
                screen.truncate(),
                camera.matrix(1.6).project_point3(point).truncate()
            );
            assert_eq!(screen.z, 0.04);
        }
    }

    #[test]
    fn roll_preserves_depth_pixel_scale_and_picking() {
        let camera = Camera {
            eye: Vec3::new(0., 3., -4.),
            target: Vec3::ZERO,
            fov_y: 1.,
        };
        let point = Vec3::X;
        for aspect in [1.8, 0.6] {
            let angle = std::f32::consts::FRAC_PI_2;
            let forward = camera.matrix_with_roll(aspect, angle);
            let projected = forward.project_point3(point);
            for view in [camera.matrix(aspect), projection(camera, aspect)] {
                for roll in [0., -0., f32::NAN] {
                    let zero = crate::roll_projection(view, aspect, roll);
                    assert_eq!(
                        view.to_cols_array().map(f32::to_bits),
                        zero.to_cols_array().map(f32::to_bits)
                    );
                }
                let old = view.project_point3(point);
                let new = crate::roll_projection(view, aspect, angle).project_point3(point);
                assert_eq!(old.z, new.z);
                assert!(new.x.abs() < 1e-6);
                assert!((new.y + old.x * aspect).abs() < 1e-6);
                assert!(new.truncate().distance(projected.truncate()) < 1e-6);
            }
            let uv = [0.5 + projected.x * 0.5, 0.5 - projected.y * 0.5];
            let [x, z] = camera
                .course_hit_with_roll(aspect, uv, Default::default(), angle)
                .unwrap();
            assert!((x - 1.).abs() < 1e-4 && z.abs() < 1e-4);
        }
    }

    #[test]
    fn reciprocal_depth_and_unprojection() {
        for lens in 0..5 {
            let camera = crate::camera(lens);
            let forward = camera.matrix(1.8);
            let reverse = projection(camera, 1.8);
            let d = (camera.target - camera.eye).normalize();
            for z in [0.05, 1., 80., 179., 10000.] {
                let p = camera.eye + d * z + Vec3::X * (z * 0.1);
                let clip = reverse.project_point3(p);
                assert!((clip.truncate() - forward.project_point3(p).truncate()).length() < 1e-5);
                assert!((clip.z * (forward * p.extend(1.)).w - 0.04).abs() < 1e-5);
                assert!(reverse.project_point3(p + d * 0.01).z < clip.z);
                assert!(reverse.inverse().project_point3(clip).distance(p) < 0.00001 * z.max(1.));
            }
        }
    }

    #[test]
    #[ignore = "requires Metal"]
    fn millimetre_overlap() -> Result<(), Box<dyn std::error::Error>> {
        use crate::block_on;
        let adapter = block_on(
            Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
                .request_adapter(&Default::default()),
        )?;
        let (d, q) = block_on(adapter.request_device(&Default::default()))?;
        let format = TextureFormat::Rgba8UnormSrgb;
        for cel in [false, true] {
            let serial = overlap_frames(&d, &q, format, cel, false)?;
            let parallel = overlap_frames(&d, &q, format, cel, true)?;
            assert!(
                serial == parallel,
                "parallel construction changed pixels (cel={cel})"
            );
        }
        Ok(())
    }

    fn overlap_frames(
        d: &Device,
        q: &Queue,
        format: TextureFormat,
        cel: bool,
        parallel_startup: bool,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        use crate::Sun;
        let mut frames = Vec::new();
        let mut renderer = RendererStartup {
            parallel: parallel_startup,
            trace: false,
            options: RendererOptions {
                depth: Policy::Primary,
                partial_indices: true,
                cel,
                ..Default::default()
            },
        }
        .build(d, format);
        let other = Renderer::new(d, format);
        assert!(renderer.partial_indices && !other.partial_indices);
        assert_eq!(other.depth, Policy::Forward);
        assert_eq!(renderer.depth, Policy::Primary);
        drop(other);
        let size = Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: 1,
        };
        let target = d.create_texture(&TextureDescriptor {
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
        let view = target.create_view(&Default::default());
        let mut mesh = Mesh::default();
        for (z, color) in [(80., [1., 0., 0., 2.]), (80.001, [0., 1., 0., 2.])] {
            for [x, y] in [[-30., -30.], [30., -30.], [0., 30.]] {
                mesh.vertices.push(Vertex {
                    position: [x, y, z, 0.],
                    normal: [0., 0., -1., 0.5],
                    color,
                });
            }
        }
        let camera = Camera {
            eye: Vec3::ZERO,
            target: Vec3::Z,
            fov_y: 1.,
        };
        let mut samples = Vec::new();
        for indices in [
            vec![0, 1, 2],
            vec![3, 4, 5],
            vec![0, 1, 2, 3, 4, 5],
            vec![3, 4, 5, 0, 1, 2],
        ] {
            mesh.indices = indices;
            let mut e = d.create_command_encoder(&Default::default());
            // Revisit primary without a prepare. Its upload is secondary,
            // but the depth convention must still be primary.
            const BYTES: usize = 64 * 256;
            let read = buffer(d, 3 * BYTES as u64, BufferUsages::MAP_READ);
            for i in 0..3 {
                assert!(renderer.compose_for(
                    d,
                    q,
                    &mut e,
                    &view,
                    [64, 64],
                    (i == 0).then_some((
                        &mesh,
                        Sun {
                            direction: Vec3::Y,
                            time: 0.,
                            speed: 0.,
                            shaft: [0.; 4],
                            bend: Default::default(),
                        }
                    )),
                    Composition::Single {
                        camera,
                        original: false,
                    },
                    if i == 1 {
                        ViewRole::Observer
                    } else {
                        ViewRole::Primary
                    },
                ));
                e.copy_texture_to_buffer(
                    target.as_image_copy(),
                    TexelCopyBufferInfo {
                        buffer: &read,
                        layout: TexelCopyBufferLayout {
                            offset: i * BYTES as u64,
                            bytes_per_row: Some(256),
                            rows_per_image: None,
                        },
                    },
                    size,
                );
            }
            q.submit([e.finish()]);
            read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
            d.poll(PollType::wait_indefinitely())?;
            let pixels = read.slice(..).get_mapped_range()?;
            assert!(
                pixels[..BYTES] == pixels[2 * BYTES..],
                "held primary changed"
            );
            frames.extend_from_slice(&pixels);
            let p = 32 * 256 + 32 * 4;
            samples.push([
                pixels[p..p + 3].to_vec(),
                pixels[p + BYTES..p + BYTES + 3].to_vec(),
            ]);
        }
        eprintln!("near, far, both submission orders [reverse, forward]: {samples:?}");
        assert_ne!(samples[0][0], samples[1][0]);
        for i in [2, 3] {
            assert_eq!(samples[i][0], samples[0][0]);
        }
        Ok(frames)
    }
}
