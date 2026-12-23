//! Project a resolved Wheelhouse overview for native presentation.
#[cfg(target_os = "macos")]
use glam::Vec3;
#[cfg(target_os = "macos")]
use prism_world::Mesh;

#[cfg(all(test, target_os = "macos"))]
use wheelhouse_core::{
    overview::{OverviewEntry, OverviewStep},
    presentation::Presented,
    EntityRef, PlacementKey, WorkspaceId,
};

#[cfg(all(test, target_os = "macos"))]
fn step(kind: &str, id: &str) -> OverviewStep {
    let entity = EntityRef::new("cargo", kind, id.to_owned());
    OverviewStep { key: PlacementKey::Subject(entity.clone()), entity, label: id.to_owned() }
}

#[cfg(target_os = "macos")]
fn quad(m: &mut Mesh, p: [Vec3; 4], c: Vec3, e: f32) {
    let i = m.vertices.len() as u32;
    let n = (p[1] - p[0]).cross(p[3] - p[0]).normalize();
    for a in p {
        m.vertex(a, n, c, 0.73, e, 0.);
    }
    m.indices.extend([i, i + 1, i + 2, i, i + 2, i + 3]);
}
#[cfg(target_os = "macos")]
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

#[cfg(target_os = "macos")]
mod cast;
#[cfg(target_os = "macos")]
mod layer;
#[cfg(target_os = "macos")]
mod motion;
#[cfg(target_os = "macos")]
mod scene;
#[cfg(target_os = "macos")]
mod targets;
#[cfg(target_os = "macos")]
mod terrain;
#[cfg(all(test, target_os = "macos"))]
mod testing;
#[cfg(target_os = "macos")]
mod tiles;
#[cfg(target_os = "macos")]
mod view;
#[cfg(target_os = "macos")]
mod world;
#[cfg(target_os = "macos")]
pub use layer::{submit_flat, Layer, LayerOptions};
#[cfg(target_os = "macos")]
pub use scene::MotionProvider;
#[cfg(target_os = "macos")]
pub use tiles::{FlatTile, MAX};
#[cfg(target_os = "macos")]
pub use world::submit;
pub mod surface;
