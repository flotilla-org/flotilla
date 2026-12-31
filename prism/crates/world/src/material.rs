//! Stock vertex tags. Run compile.sh after edits to update Slang and WGSL.
use crate::{Mesh, Sky, Vertex};
use glam::Vec3;

pub(crate) const WORLD_OFFSET: f32 = 32.;

// These tags require the dedicated panel and display payloads.
#[cfg(feature = "equipment")]
pub(crate) const PANEL: f32 = 10.;
#[cfg(feature = "equipment")]
pub(crate) const PLATE: f32 = 15.;
#[cfg(feature = "surface-map")]
pub(crate) const DISPLAY: f32 = 30.;

/// Common stock surfaces. Use the same material and coordinate space at
/// every corner of a triangle. Specialized pipelines can use [Mesh::vertex].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Material {
    Opaque = 0,
    Water = 1,
    Droplet = 2,
    Metal = 3,
    /// Moving scenery affected by the course shutter.
    Trackside = 5,
    /// Course-aligned surfaces. The emission argument controls polish.
    Foam = 6,
    Ribbed = 7,
    FibreBase = 8,
    Strand = 9,
    /// Clear coat with panel coordinates and linear colour quantized to RGB8.
    Enamel = 20,
    Window = 21,
    /// Flocked lining. The emission argument supplies skylight visibility.
    WheelHousing = 23,
    Soil = 24,
    Rock = 25,
    /// Diffusing dielectrics such as wax or soft vinyl.
    SoftDiffuse = 26,
    /// Glossy dielectric with a reflected studio strip.
    Polished = 27,
    /// Rough, transmitting leaf clusters. The emission argument instead
    /// gives tip deflection in world units. Zero keeps a vertex attached.
    Foliage = 28,
}

impl Material {
    /// Unplaced vertex tag for raw geometry and custom passes.
    pub const fn tag(self) -> f32 {
        self as u8 as f32
    }
}

impl Vertex {
    /// Model-local for a rigid placement, or course coordinates for a direct
    /// mesh. Supply linear RGB and an emissive multiplier. Water uses the
    /// roughness channel for aeration. Foam through Strand use emission for
    /// polish and align with course Z. Enamel packs linear RGB in [0, 1]
    /// with panel coordinates derived from the supplied position.
    pub fn local(
        position: Vec3,
        normal: Vec3,
        color: Vec3,
        roughness: f32,
        emission: f32,
        material: Material,
    ) -> Self {
        // projectWorld unpacks the pigment before interpolation. Match the
        // panel projection used by the procedural vehicle mesh.
        let color = if material == Material::Enamel {
            let rgb = (color.clamp(Vec3::ZERO, Vec3::ONE) * 255.)
                .round()
                .as_uvec3();
            let packed = rgb.x | (rgb.y << 8) | (rgb.z << 16);
            Vec3::new(
                position.x + 0.79 * position.y,
                position.z - 0.41 * position.y,
                packed as f32,
            )
        } else {
            color
        };
        Self {
            position: position.extend(material.tag()).to_array(),
            normal: normal.extend(roughness).to_array(),
            color: color.extend(emission).to_array(),
        }
    }

    /// Direct mesh geometry in metres, independent of the course. For a
    /// rigid source use [Vertex::local] since placement already sets space.
    pub fn world(
        position: Vec3,
        normal: Vec3,
        color: Vec3,
        roughness: f32,
        emission: f32,
        material: Material,
    ) -> Self {
        let mut vertex = Self::local(position, normal, color, roughness, emission, material);
        vertex.position[3] += WORLD_OFFSET;
        vertex
    }
}

impl Mesh {
    /// An empty scene with all other settings at their defaults.
    pub fn with_sky(sky: Sky) -> Self {
        Self {
            sky,
            ..Self::default()
        }
    }

    /// Append a vertex and return its index for use in triangles.
    pub fn push_vertex(&mut self, vertex: Vertex) -> u32 {
        let index = self.vertices.len() as u32;
        self.vertices.push(vertex);
        index
    }
}

#[test]
fn local_and_world_vertices_match_the_shader_abi() {
    let mut mesh = Mesh::with_sky(Sky::Submerged);
    assert_eq!(mesh.sky, Sky::Submerged);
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
                bytemuck::bytes_of(&mesh.vertices[raw as usize]),
                bytemuck::bytes_of(&mesh.vertices[typed as usize])
            );
        }
    }
}
