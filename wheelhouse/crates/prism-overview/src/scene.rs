//! One window's submitted projection and the flat atlas geometry.
use crate::{
    slab,
    tiles::{empty_tiles, Batch, FlatTile, Input, Tiles},
    world::LensState,
};
use glam::{vec3 as v, Vec3};
use prism_world::{Camera, Mesh};
use std::sync::Arc;
use wheelhouse_core::overview::{
    navigation::Departure,
    spatial::{Branch, Tile},
};

/// Two ways to pose the same hierarchy. The request belongs to one view.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MotionProvider {
    Static,
    Cpu,
    Resident,
}

pub(crate) fn next_generation() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone)]
pub(crate) struct Scene {
    pub(crate) generation: u64,
    pub(crate) provider: MotionProvider,
    pub(crate) tiles: Tiles,
    pub(crate) branches: Arc<[Branch]>,
    pub(crate) len: usize,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rev: u64,
    pub(crate) source_revision: u64,
    pub(crate) pose: LensState,
    pub(crate) departure: Departure,
}
impl Scene {
    pub(crate) fn new() -> Self {
        Self {
            branches: Arc::default(),
            generation: next_generation(),
            provider: MotionProvider::Static,
            tiles: empty_tiles(),
            len: 0,
            width: 0,
            height: 0,
            rev: 0,
            source_revision: 0,
            pose: LensState::default(),
            departure: None,
        }
    }
    pub(crate) fn spatial(&self) -> &[Tile] {
        let Batch::Spatial(tiles) = self.tiles.view(self.len) else { unreachable!() };
        tiles
    }
    pub(crate) fn flat(&self) -> &[FlatTile] {
        let Batch::Flat(tiles) = self.tiles.view(self.len) else { unreachable!() };
        tiles
    }
    #[cfg(test)]
    pub(crate) fn spatial_mut(&mut self) -> &mut [Tile] {
        let Batch::Spatial(tiles) = Arc::make_mut(&mut self.tiles) else { unreachable!() };
        &mut tiles[..self.len]
    }
    #[cfg(test)]
    pub(crate) fn update(&mut self, tiles: &[Tile], width: u32, height: u32, spare: &mut [Tiles]) {
        self.publish(Batch::Spatial(tiles), width, height, spare)
    }
    pub(crate) fn publish(&mut self, tiles: Input<'_>, width: u32, height: u32, spare: &mut [Tiles]) {
        let content = self.tiles.view(self.len) != tiles;
        if content {
            if Arc::get_mut(&mut self.tiles).is_none() {
                // One queued, one rendering, and briefly a newer frame being
                // coalesced by the worker. Snapshots never retain the input.
                if let Some(slot) = spare.iter_mut().find(|slot| Arc::strong_count(slot) == 1) {
                    std::mem::swap(&mut self.tiles, slot);
                }
            }
            Arc::make_mut(&mut self.tiles).write(tiles);
            self.len = tiles.len();
        }
        if content || self.width != width || self.height != height {
            self.width = width;
            self.height = height;
            self.rev += 1;
        }
    }
}

pub(crate) fn flat(mesh: &mut Mesh, s: &Scene) -> Camera {
    let aspect = s.width as f32 / s.height as f32;
    let h = 9. / aspect.max(1.);
    let w = h * aspect;
    mesh.assemblies.clear();
    mesh.geometry.vertices.clear();
    mesh.geometry.indices.clear();
    slab(mesh, v(0., -0.16, 0.), w * 1.3, h * 1.3, 0.1, v(0.008, 0.016, 0.032), 0.);
    for t in s.flat() {
        let [x, y, r, b] = t.rect;
        let p = v(((x + r) * 0.5 - 0.5) * w, 0., (0.5 - (y + b) * 0.5) * h);
        let size = [(r - x) * w, (b - y) * h];
        // Tint the actual label cell, so split rows never span unrelated tiles.
        let hue = (t.cluster % 360) as f32 * std::f32::consts::TAU / 360.;
        let colour = v(hue.cos(), (hue - 2.094).cos(), (hue + 2.094).cos()) * 0.5 + Vec3::splat(0.5);
        if t.label_bottom > b {
            let depth = (t.label_bottom - b) * h;
            slab(
                mesh,
                p - Vec3::Y * 0.052 - Vec3::Z * ((size[1] + depth) * 0.5),
                size[0] * 1.035,
                depth,
                0.01,
                colour * 0.055 + Vec3::splat(0.009),
                0.,
            );
        }
        let accent = if t.attention != 0 {
            v(1., 0.27, 0.03)
        } else if t.current != 0 {
            v(0.03, 0.9, 0.68)
        } else if t.label_bottom > b || t.summary_count > 1 {
            colour * 0.48
        } else {
            [v(0.08, 0.28, 0.6), v(0.32, 0.16, 0.55), v(0.02, 0.32, 0.43)][(t.group % 3) as usize]
        };
        // A closed cluster has no child tiles. Expose a bounded stack
        // at its lower edge, leaving exact counts to the native label.
        for k in (1..t.summary_count.min(8)).rev() {
            let z = k as f32 / 8.;
            slab(
                mesh,
                p - Vec3::Y * (0.08 + z * 0.04) - Vec3::Z * (size[1] * (0.5 + z * 0.08)),
                size[0] * (1. - z * 0.14),
                size[1] * 0.035,
                0.01,
                accent * (1. - z * 0.65),
                0.08,
            );
        }
        let active = t.current != 0 || t.attention != 0;
        let edge = size[1] * if active { 0.048 } else { 0.016 };
        slab(
            mesh,
            p - Vec3::Y * 0.06,
            size[0] + edge * 2.,
            size[1] + edge * 2.,
            0.06,
            if active { accent } else { accent * 0.28 },
            if active { 0.55 } else { 0.01 },
        );
        // Native chips and summaries can be translucent. Keep the
        // selection colour on the rim even when no preview covers it.
        slab(mesh, p + Vec3::Y * 0.001, size[0], size[1], 0.004, v(0.019, 0.024, 0.033) + accent * 0.028, 0.);
    }
    let fov_y = 0.45f32;
    Camera { eye: v(0., h / (2. * (fov_y * 0.5).tan()), -0.0001), target: Vec3::ZERO, fov_y }
}
