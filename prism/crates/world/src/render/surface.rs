//! Surface selection changes only the world pass, never geometry or shadow ownership.
use super::*;

/// A guarantee covering all geometry in a submission, including retained children.
/// Unknown producers require the full shader.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SurfaceRequirements {
    #[default]
    Full,
    /// Translation only, ordinary dielectric or metal (tags 0 and 3),
    /// unpacked normals, no secondary materials, animation or special passes.
    Rigid,
}

impl SurfaceRequirements {
    pub fn including(self, child: Self) -> Self {
        match (self, child) {
            (Self::Rigid, Self::Rigid) => Self::Rigid,
            _ => Self::Full,
        }
    }
}

impl Renderer {
    /// Declare requirements after submitting geometry and before drawing lenses.
    /// Each new submission defaults to full. No vertex scan or upload on a switch.
    pub fn select_surface(&mut self, required: SurfaceRequirements) -> SurfaceRequirements {
        use SurfaceRequirements::*;
        let active = required == Rigid
            && self.rigid.is_some()
            && self.prepared.is_some_and(|f| {
                !f.needs_water
                    && !f.plane.shallow
                    && f.study.is_none()
                    && f.posed[0] == f.posed[1]
                    && f.guide_indices == 0
                    && f.sun.bend == crate::Bend::default()
                    && f.sun.speed == 0.
                    && f.sun.shaft == [0.; 4]
                    && (f.scene_lighting.sky == crate::Sky::Clear as u32
                        || f.scene_lighting.sky == crate::Sky::Submerged as u32)
                    && f.scene_lighting.strips == 0
                    && f.scene_lighting.vehicles == 0
            });
        if active != self.rigid_active {
            self.rigid_active = active;
            self.invalidate_resolves();
        }
        if active {
            Rigid
        } else {
            Full
        }
    }
}

#[test]
#[ignore = "requires a GPU"]
fn fixed_edit_keeps_geometry_and_invalidates_rigid_selection(
) -> Result<(), Box<dyn std::error::Error>> {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (device, queue) = crate::block_on(adapter.request_device(&Default::default()))?;
    let mut renderer =
        RendererStartup::default().build_with_rigid_surface(&device, TextureFormat::Rgba8UnormSrgb);
    let mut mesh = Mesh::default();
    for position in [[0., 0., 0., 0.], [1., 0., 0., 0.], [0., 0., 1., 0.]] {
        mesh.geometry.vertices.push(Vertex {
            position,
            normal: [0., 1., 0., 0.5],
            color: [1., 1., 1., 0.],
        });
    }
    mesh.geometry.indices.extend([0, 2, 1]);
    let sun = crate::Sun {
        direction: Vec3::Y,
        time: 0.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let submit = |renderer: &mut Renderer, mesh: &Mesh, change| {
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.update(&device, &queue, &mut encoder, mesh, sun, change);
        queue.submit([encoder.finish()]);
    };
    submit(&mut renderer, &mesh, SceneUpdate::Rebuild);
    assert_eq!(
        renderer.select_surface(SurfaceRequirements::Rigid),
        SurfaceRequirements::Rigid
    );
    let bytes = renderer.dynamic_mesh_bytes();
    mesh.geometry.vertices[1].color[0] = 0.25;
    submit(
        &mut renderer,
        &mesh,
        SceneUpdate::Fixed(std::slice::from_ref(&(1..2))),
    );
    assert!(!renderer.rigid_active);
    assert_eq!(renderer.prepare_count(), 1);
    assert_eq!(
        renderer.dynamic_mesh_bytes() - bytes,
        size_of::<Vertex>() as u64
    );
    // A malformed second range must fall back before writing even the first.
    let before = renderer.dynamic_mesh_bytes();
    submit(&mut renderer, &mesh, SceneUpdate::Fixed(&[0..1, 2..4]));
    assert_eq!(renderer.prepare_count(), 2);
    // Unchanged indices stay resident on the fallback.
    assert_eq!(
        renderer.dynamic_mesh_bytes() - before,
        (3 * size_of::<Vertex>()) as u64
    );
    Ok(())
}
