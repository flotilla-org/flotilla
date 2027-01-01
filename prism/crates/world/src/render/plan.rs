//! Plan work from a prepared scene and a view, independent of Orbit patches.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Shadow,
    Facing,
    Reflection,
    Refraction,
    World,
    Develop,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Needs {
    pub water: bool,
    pub facing: bool,
    pub shadow: bool,
}

impl Needs {
    pub fn steps(self, reuse: bool) -> impl Iterator<Item = Step> {
        use Step::*;
        [
            (self.shadow && !reuse).then_some(Shadow),
            (self.facing && !reuse).then_some(Facing),
            (self.water && !reuse).then_some(Reflection),
            (self.water && !reuse).then_some(Refraction),
            (!reuse).then_some(World),
            Some(Develop),
        ]
        .into_iter()
        .flatten()
    }
}

/// Bound the ordinary indexed surface once, in the same space as the lens.
/// A changed pose or geometry outside this stream needs its own proof.
pub(super) fn water_bounds(mesh: &Mesh, bend: crate::Bend) -> Option<Bounds> {
    if !bend.is_straight()
        || mesh.environment.lake.is_some()
        || mesh.study.is_some()
        || !mesh.batch.placements.is_empty()
        || !mesh.assemblies.is_empty()
        || !mesh.rigid.is_empty()
        || !mesh.trackside.is_empty()
        || mesh.articulation.is_some()
    {
        return None;
    }
    let mut bounds = Bounds {
        lo: Vec3::splat(f32::INFINITY),
        hi: Vec3::splat(f32::NEG_INFINITY),
    };
    for face in mesh.geometry.indices.as_chunks::<3>().0 {
        let mut min = f32::INFINITY;
        let mut max = f32::NEG_INFINITY;
        for &i in face {
            let mut tag = mesh.geometry.vertices.get(i as usize)?.position[3];
            if !tag.is_finite() {
                return None;
            }
            if tag >= crate::material::WORLD_OFFSET {
                tag -= crate::material::WORLD_OFFSET;
            }
            min = min.min(tag);
            max = max.max(tag);
        }
        // Material tags interpolate. A triangle can shade as water even
        // when neither endpoint does. Include the whole triangle.
        if min <= 1.5 && max >= 0.5 {
            for &i in face {
                let p = Vec3::from_slice(&mesh.geometry.vertices[i as usize].position);
                if !p.is_finite() {
                    return None;
                }
                bounds.lo = bounds.lo.min(p);
                bounds.hi = bounds.hi.max(p);
            }
        }
    }
    bounds.lo.is_finite().then_some(bounds)
}

#[test]
fn water_culling_is_specific_to_each_lens_and_keeps_grazing_edges() {
    let mut mesh = Mesh::default();
    for [x, y, tag] in [[2., 0., 33.], [3., 0., 33.], [3., 1., 33.]] {
        mesh.geometry.vertices.push(Vertex {
            position: [x, y, 0.5, tag],
            normal: [0.; 4],
            color: [0.; 4],
        });
    }
    mesh.geometry.indices.extend([0, 1, 2]);
    let bounds = water_bounds(&mesh, crate::Bend::default()).unwrap();
    let visible = |x| {
        let view = glam::Mat4::from_translation(Vec3::X * x);
        bounds.visible(Vec3::ZERO, Some(view), WaterPass::Direct)
    };
    assert!(!visible(0.));
    assert!(visible(-1.));
    assert!(visible(-2.));
    assert!(water_bounds(&mesh, crate::Bend::at(0.)).is_none());
    mesh.geometry.vertices[0].position[0] = f32::NAN;
    assert!(water_bounds(&mesh, crate::Bend::default()).is_none());
}

// Solver output has an explicit span. External hosts can also supply raw
// vertices, including material codes offset by 32 on a sampled route.
pub(super) fn water_vertex(v: &Vertex) -> bool {
    let tag = v.position[3];
    (tag - 1.).abs() < 0.5 || (tag - 33.).abs() < 0.5
}

pub(super) fn uses_water(mesh: &Mesh) -> bool {
    mesh.environment.lake.is_some()
        || !mesh.water_indices.is_empty()
        || mesh
            .geometry
            .vertices
            .iter()
            .chain(mesh.articulation.iter().flat_map(|a| &a.vertices))
            .any(water_vertex)
}

// A resident upload can outlive its last placement. Only its active instances
// can sample water. Mounted assemblies have their own placement and lifetime.
fn frame_uses_water(
    mesh: &Mesh,
    resident_water: bool,
    mut assemblies: impl Iterator<Item = bool>,
) -> bool {
    (resident_water && mesh.batch.source.is_some() && !mesh.batch.placements.is_empty())
        || uses_water(mesh)
        || assemblies.any(|wet| wet)
}

impl Renderer {
    pub(super) fn needs_water(&self, mesh: &Mesh) -> bool {
        frame_uses_water(
            mesh,
            self.resident.as_ref().is_some_and(|r| r.geometry.water),
            self.assemblies.iter().map(|a| a.uses_water()),
        )
    }
}

#[test]
fn wet_resident_requests_water_only_while_placed() {
    use Step::*;
    let mut mesh = Mesh {
        batch: crate::PlacedGeometry {
            source: Some(Default::default()),
            ..Default::default()
        },
        ..Default::default()
    };
    let steps = |mesh: &Mesh| {
        Needs {
            water: frame_uses_water(mesh, true, std::iter::empty()),
            ..Default::default()
        }
        .steps(false)
    };
    assert!(steps(&mesh).eq([World, Develop]));
    mesh.batch.placements.push([0.; 3]);
    assert!(steps(&mesh).eq([Reflection, Refraction, World, Develop]));
    mesh.batch.placements.clear();
    assert!(steps(&mesh).eq([World, Develop]));

    assert!(frame_uses_water(&mesh, true, [false, true].into_iter()));
    mesh.geometry.vertices.push(Vertex {
        position: [0., 0., 0., 33.],
        normal: [0.; 4],
        color: [0.; 4],
    });
    assert!(steps(&mesh).eq([Reflection, Refraction, World, Develop]));
}

pub(super) struct WaterTargets {
    pub mirror: TextureView,
    pub bed: TextureView,
    pub depth: TextureView,
    pub inputs: BindGroup,
    #[cfg(feature = "lakeside-shaders")]
    pub lake_inputs: BindGroup,
}

impl WaterTargets {
    pub fn new(
        d: &Device,
        w: u32,
        h: u32,
        surface: &Pass,
        #[cfg(feature = "lakeside-shaders")] lake: &Pass,
    ) -> Self {
        let mirror = texture(d, w, h, HDR);
        let bed = texture(d, w, h, HDR);
        let inputs = Self::bind(d, surface, &mirror, &bed);
        Self {
            #[cfg(feature = "lakeside-shaders")]
            lake_inputs: Self::bind(d, lake, &mirror, &bed),
            mirror,
            bed,
            depth: attachment(d, w, h, DEPTH, 1),
            inputs,
        }
    }

    // Both scene types use the same shader. The dry branch never samples
    // these slots but WebGPU requires complete bindings at draw time.
    pub fn dry(d: &Device, surface: &Pass) -> BindGroup {
        let empty = texture(d, 1, 1, HDR);
        Self::bind(d, surface, &empty, &empty)
    }

    fn bind(d: &Device, surface: &Pass, mirror: &TextureView, bed: &TextureView) -> BindGroup {
        let filter = linear_filter(d);
        inputs(d, surface, &filter, &[mirror, bed])
    }
}

#[test]
fn camera_reuse_and_facing_are_independent_of_water() {
    use Step::*;
    let mut needs = Needs {
        shadow: true,
        facing: true,
        water: false,
    };
    assert!(needs.steps(false).eq([Shadow, Facing, World, Develop]));
    needs.water = true;
    assert!(needs
        .steps(false)
        .eq([Shadow, Facing, Reflection, Refraction, World, Develop]));
    needs.facing = false;
    needs.shadow = false;
    assert!(needs
        .steps(false)
        .eq([Reflection, Refraction, World, Develop]));
    assert!(needs.steps(true).eq([Develop]));
}

#[cfg(all(test, feature = "pass-timing"))]
#[test]
#[ignore = "requires Metal timestamps"]
fn dry_wet_dry_on_one_renderer() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{block_on, camera, timing::Timing, Sun};
    let adapter = block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (d, q) = block_on(adapter.request_device(&DeviceDescriptor {
        required_features: Features::TIMESTAMP_QUERY,
        ..Default::default()
    }))?;
    let format = TextureFormat::Rgba8UnormSrgb;
    let mut renderer = Renderer::new(&d, format);
    renderer.timing = Some(Timing::new(&d));
    let target = texture(&d, 128, 80, format);
    let mut mesh = Mesh::default();
    for [x, z] in [[-1., -1.], [0., 1.], [1., -1.]] {
        mesh.geometry.vertices.push(Vertex {
            position: [x, 0., z, 0.],
            normal: [0., 1., 0., 0.5],
            color: [1., 1., 1., 0.],
        });
    }
    mesh.geometry.indices.extend([0, 1, 2]);
    let sun = Sun {
        bend: Default::default(),
        direction: Vec3::Y,
        shaft: [0.; 4],
        time: 0.,
        speed: 0.,
    };
    // Keep the same wet asset resident through the final three frames.
    // Placement alone should determine whether its water passes run.
    for (i, wet) in [false, true, false, true, false, true, false]
        .into_iter()
        .enumerate()
    {
        let mut e = d.create_command_encoder(&Default::default());
        if i == 4 {
            mesh = Mesh {
                batch: crate::PlacedGeometry {
                    source: Some(std::sync::Arc::new(mesh)),
                    ..Default::default()
                },
                ..Default::default()
            };
        }
        if i >= 4 {
            mesh.batch.placements.clear();
            if wet {
                mesh.batch.placements.push([0.; 3]);
            }
        } else {
            mesh.geometry
                .vertices
                .iter_mut()
                .for_each(|v| v.position[3] = wet as u8 as f32);
        }
        if i == 1 {
            assert!(renderer.refresh_vertices(&q, 0, &mesh.geometry.vertices));
            assert!(renderer.redraw(&d, &q, &mut e, &target, [128, 80], camera(0), false));
        } else {
            renderer.draw(&d, &q, &mut e, &target, 128, 80, &mesh, camera(0), sun);
        }
        q.submit([e.finish()]);
        let timing = renderer.timing.as_mut().unwrap();
        assert_eq!(renderer.views.water.is_some(), i > 0);
        let mut expected = vec!["Prism shadow"];
        if wet {
            expected.extend(["Prism reflection", "Prism refraction"]);
        }
        expected.extend(["Prism world", "Prism develop"]);
        assert!(timing.labels().eq(expected));
        timing.report(&d, &q, i)?;
    }
    Ok(())
}

#[cfg(all(test, feature = "pass-timing"))]
#[test]
#[ignore = "requires GPU timestamp queries"]
fn visible_water_matches_full_captures() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{block_on, camera, timing::Timing, Sun};
    let adapter = block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (d, q) = block_on(adapter.request_device(&DeviceDescriptor {
        required_features: Features::TIMESTAMP_QUERY,
        ..Default::default()
    }))?;
    let format = TextureFormat::Rgba8UnormSrgb;
    let mut renderer = Renderer::new(&d, format);
    renderer.timing = Some(Timing::new(&d));
    let size = Extent3d {
        width: 128,
        height: 80,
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
    let target = texture.create_view(&Default::default());
    let bytes = u64::from(size.width * size.height * 4);
    let read = buffer(&d, 6 * bytes, BufferUsages::MAP_READ);
    let mut mesh = Mesh::default();
    for [x, z] in [[-3., -2.], [-3., 2.], [3., 2.], [3., -2.]] {
        mesh.geometry.vertices.push(Vertex {
            position: [x, 0., z, 1.],
            normal: [0., 1., 0., 0.5],
            color: [0., 0.5, 1., 0.],
        });
    }
    mesh.geometry.indices.extend([0, 1, 2, 2, 3, 0]);
    let sun = Sun {
        bend: Default::default(),
        direction: Vec3::Y,
        shaft: [0.; 4],
        time: 0.,
        speed: 0.,
    };
    for i in 0..6 {
        let mut e = d.create_command_encoder(&Default::default());
        renderer.set_water_visibility(i >= 3);
        let mut lens = camera(0);
        if i % 3 == 1 {
            lens.eye.x += 100.;
            lens.target.x += 100.;
        }
        renderer.draw(&d, &q, &mut e, &target, 128, 80, &mesh, lens, sun);
        e.copy_texture_to_buffer(
            texture.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &read,
                layout: TexelCopyBufferLayout {
                    offset: i as u64 * bytes,
                    bytes_per_row: Some(4 * size.width),
                    rows_per_image: None,
                },
            },
            size,
        );
        q.submit([e.finish()]);
        let timing = renderer.timing.as_mut().unwrap();
        for name in ["Prism reflection", "Prism refraction"] {
            assert_eq!(timing.labels().any(|p| p == name), i != 4);
        }
        timing.report(&d, &q, i)?;
    }
    read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
    d.poll(PollType::wait_indefinitely())?;
    let pixels = read.slice(..).get_mapped_range()?;
    let (full, culled) = pixels.split_at(3 * bytes as usize);
    assert!(full == culled, "culling changed the output");
    assert!(full[..bytes as usize] != full[bytes as usize..2 * bytes as usize]);
    Ok(())
}
