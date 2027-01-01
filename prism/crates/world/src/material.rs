//! Stock vertex tags. Run compile.sh after edits to update Slang and WGSL.
#[cfg(test)]
use crate::{Material, Vec3};
use crate::{Mesh, Sky, Vertex};

pub(crate) use prism_core::geometry::WORLD_OFFSET;

// These tags require the dedicated panel and display payloads.
#[cfg(feature = "equipment")]
pub(crate) const PANEL: f32 = 10.;
#[cfg(feature = "equipment")]
pub(crate) const PLATE: f32 = 15.;
#[cfg(feature = "surface-map")]
pub(crate) const DISPLAY: f32 = 30.;

impl Mesh {
    /// An empty scene with all other settings at their defaults.
    pub fn with_sky(sky: Sky) -> Self {
        Self {
            environment: crate::Environment {
                sky,
                ..Default::default()
            },
            ..Self::default()
        }
    }

    /// Append a vertex and return its index for use in triangles.
    pub fn push_vertex(&mut self, vertex: Vertex) -> u32 {
        self.geometry.push_vertex(vertex)
    }
}

#[test]
fn local_and_world_vertices_match_the_shader_abi() {
    let mut mesh = Mesh::with_sky(Sky::Submerged);
    assert_eq!(mesh.environment.sky, Sky::Submerged);
    let p = Vec3::new(0.1, -42., -0.);
    let c = Vec3::new(0.01, 0.04, 0.15);
    for (material, local, world) in [
        (Material::Opaque, 0., 32.),
        (Material::Water, 1., 33.),
        (Material::Droplet, 2., 34.),
        (Material::Metal, 3., 35.),
        (Material::Trackside, 5., 37.),
        (Material::Foam, 6., 38.),
        (Material::Ribbed, 7., 39.),
        (Material::FibreBase, 8., 40.),
        (Material::Strand, 9., 41.),
        (Material::Enamel, 20., 52.),
        (Material::Window, 21., 53.),
        (Material::WheelHousing, 23., 55.),
        (Material::Soil, 24., 56.),
        (Material::Rock, 25., 57.),
        (Material::SoftDiffuse, 26., 58.),
        (Material::Polished, 27., 59.),
        (Material::Foliage, 28., 60.),
    ] {
        for (vertex, tag) in [
            (Vertex::local(p, Vec3::Y, c, 0.3, 2., material), local),
            (Vertex::world(p, Vec3::Y, c, 0.3, 2., material), world),
        ] {
            let pigment = if material == Material::Enamel {
                Vec3::new(p.x + 0.79 * p.y, p.z - 0.41 * p.y, 0x260a03 as f32)
            } else {
                c
            };
            let raw = mesh.vertex(p, Vec3::Y, pigment, 0.3, 2., tag);
            let typed = mesh.push_vertex(vertex);
            assert_eq!(typed, raw + 1);
            assert_eq!(
                bytemuck::bytes_of(&mesh.geometry.vertices[raw as usize]),
                bytemuck::bytes_of(&mesh.geometry.vertices[typed as usize])
            );
        }
    }
}
