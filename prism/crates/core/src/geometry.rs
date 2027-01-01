//! CPU triangle storage and the stock Prism vertex format.
//! World consumes these same allocations via `Mesh::from`.
//!
//! ```
//! use prism_core::geometry::{Geometry, Material, Vertex};
//!
//! let mut triangle = Geometry::default();
//! for position in [[0., 0., 0.], [0., 0., 1.], [1., 0., 0.]] {
//!     let index = triangle.push_vertex(Vertex::world(
//!         position.into(), [0., 1., 0.].into(), [1., 0.2, 0.].into(),
//!         0.5, 0., Material::Opaque,
//!     ));
//!     triangle.indices.push(index);
//! }
//! assert_eq!(triangle.indices, [0, 1, 2]);
//! ```
pub use crate::material::{Material, WORLD_OFFSET};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub position: [f32; 4], // xyz, material (0 opaque, 1 water, 2 droplet)
    pub normal: [f32; 4],   // xyz, roughness (water aeration, rigid lighting codes ≤ -128)
    pub color: [f32; 4],    // linear rgb, emissive multiplier
}

/// Owned triangle streams. Geometry writers need no scene, camera or GPU state.
#[derive(Default, Debug, PartialEq)]
pub struct Geometry {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// Convex tinted shells, sharing vertex storage with the opaque body.
    pub glazing: Vec<u32>,
}

impl Geometry {
    pub fn clear(&mut self) {
        self.vertices.clear();
        self.indices.clear();
        self.glazing.clear();
    }

    pub fn push_vertex(&mut self, vertex: Vertex) -> u32 {
        let index = self.vertices.len() as u32;
        self.vertices.push(vertex);
        index
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    #[test]
    fn cpu_geometry_uses_shared_index_space_and_keeps_storage() {
        assert_eq!(std::mem::size_of::<Vertex>(), 48);
        let mut mesh = Geometry::default();
        for p in [Vec3::ZERO, Vec3::Z, Vec3::X] {
            let i = mesh.push_vertex(Vertex::world(
                p,
                Vec3::Y,
                Vec3::ONE,
                0.5,
                0.,
                Material::Opaque,
            ));
            mesh.indices.push(i);
        }
        mesh.glazing.extend([2, 1, 0]);
        assert_eq!(mesh.indices, [0, 1, 2]);
        assert_eq!(
            mesh.vertices[mesh.glazing[0] as usize].position,
            [1., 0., 0., 32.]
        );
        let address = mesh.vertices.as_ptr();
        mesh.clear();
        assert_eq!(mesh, Geometry::default());
        assert_eq!(mesh.vertices.as_ptr(), address);
    }
}
