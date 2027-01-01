//! Project a resolved Wheelhouse overview for native presentation.
use glam::Vec3;
use prism_world::Mesh;

#[cfg(test)]
use wheelhouse_core::{
    overview::{OverviewEntry, OverviewStep},
    presentation::Presented,
    EntityRef, PlacementKey, WorkspaceId,
};

#[cfg(test)]
fn step(kind: &str, id: &str) -> OverviewStep {
    let entity = EntityRef::new("cargo", kind, id.to_owned());
    OverviewStep { key: PlacementKey::Subject(entity.clone()), entity, label: id.to_owned() }
}

fn quad(m: &mut Mesh, p: [Vec3; 4], c: Vec3, e: f32) {
    let i = m.geometry.vertices.len() as u32;
    let n = (p[1] - p[0]).cross(p[3] - p[0]).normalize();
    for a in p {
        m.vertex(a, n, c, 0.73, e, 0.);
    }
    m.geometry.indices.extend([i, i + 1, i + 2, i, i + 2, i + 3]);
}
fn slab(m: &mut Mesh, p: Vec3, w: f32, d: f32, h: f32, c: Vec3, e: f32) {
    let x = Vec3::X * w * 0.5;
    let z = Vec3::Z * d * 0.5;
    let y = Vec3::Y * h;
    let corners = [p - x - z, p - x + z, p + x + z, p + x - z];
    quad(m, corners.map(|a| a + y), c, e);
    for i in 0..4 {
        let a = corners[i];
        let b = corners[(i + 1) % 4];
        quad(m, [a, b, b + y, a + y], c * 0.5, e * 0.4);
    }
}

mod accent;
mod cast;
pub mod host;
mod layer;
#[cfg(target_os = "macos")]
pub mod metal;
mod motion;
mod picks;
mod scene;
pub mod surface;
mod targets;
mod terrain;
#[cfg(test)]
mod testing;
mod tiles;
mod view;
mod world;
#[cfg(all(feature = "world-pages", any(target_os = "macos", test)))]
pub mod world_pages;
pub use host::Host;
pub use layer::{Layer, LayerOptions, Lease, ObserverGroup, Step, Wake};
pub use picks::Mark;
pub use scene::MotionProvider;
pub use tiles::{FlatTile, MAX};
