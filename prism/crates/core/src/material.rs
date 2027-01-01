//! Stock vertex tags. Regenerate the World shader constants after edits.
use crate::geometry::Vertex;
use glam::Vec3;

pub const WORLD_OFFSET: f32 = 32.;

/// Common stock surfaces. Use the same material and coordinate space at
/// every corner of a triangle. Specialized pipelines can use raw vertex tags.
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
