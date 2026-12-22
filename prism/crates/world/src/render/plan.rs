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

// Solver output has an explicit span. External hosts can also supply raw
// vertices, including material codes offset by 32 on a sampled route.
pub(super) fn water_vertex(v: &Vertex) -> bool {
    let tag = v.position[3];
    (tag - 1.).abs() < 0.5 || (tag - 33.).abs() < 0.5
}

pub(super) fn uses_water(mesh: &Mesh) -> bool {
    mesh.lake.is_some()
        || !mesh.water_indices.is_empty()
        || mesh
            .vertices
            .iter()
            .chain(mesh.articulation.iter().flat_map(|a| &a.vertices))
            .any(water_vertex)
}

impl Renderer {
    pub(super) fn needs_water(&self, mesh: &Mesh) -> bool {
        uses_water(mesh)
            || (mesh.resident.is_some() && self.resident.as_ref().is_some_and(|r| r.water))
            || self.assemblies.iter().any(|a| a.uses_water())
    }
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
    let adapter = block_on(Instance::default().request_adapter(&Default::default()))?;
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
        mesh.vertices.push(Vertex {
            position: [x, 0., z, 0.],
            normal: [0., 1., 0., 0.5],
            color: [1., 1., 1., 0.],
        });
    }
    mesh.indices.extend([0, 1, 2]);
    let sun = Sun {
        bend: Default::default(),
        direction: Vec3::Y,
        shaft: [0.; 4],
        time: 0.,
        speed: 0.,
    };
    for (i, wet) in [false, true, false, true].into_iter().enumerate() {
        let mut e = d.create_command_encoder(&Default::default());
        mesh.vertices
            .iter_mut()
            .for_each(|v| v.position[3] = wet as u8 as f32);
        if i == 1 {
            assert!(renderer.refresh_vertices(&q, 0, &mesh.vertices));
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
