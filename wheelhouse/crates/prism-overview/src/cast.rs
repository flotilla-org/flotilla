//! Shared Scatter and terrain platforms. See SPATIAL-COMPOSITION.md.
use crate::{accent::Accent, motion::Motion, quad, slab, world::HitBox};
use glam::{vec3 as v, Quat, Vec3};
use prism_world::{Assemblies, Assembly, Mesh};
use std::fmt::Write;
use wheelhouse_core::overview::spatial::{Branch, Tile};

const HULL: Vec3 = v(0.034, 0.064, 0.114);
const SILVER: Vec3 = v(0.48, 0.63, 0.76);
const MINT: Vec3 = v(0.025, 1., 0.63);
const AMBER: Vec3 = v(1., 0.42, 0.018);

fn tint(id: u64) -> Vec3 {
    let palette = [v(0.04, 0.74, 1.), v(0.52, 0.25, 1.), v(0.12, 0.34, 1.), v(0.06, 0.89, 0.81), v(0.94, 0.19, 0.62)];
    palette[(id % palette.len() as u64) as usize]
}

// A clockwise footprint seen from below. Each successive shoulder can
// change slope and finish independently without seams at the chamfers.
fn shell(mesh: &mut Mesh, p: Vec3, w: f32, d: f32, cut: f32, bands: &[(f32, f32, Vec3, f32)]) {
    let (x, z) = (w * 0.5, d * 0.5);
    let a = x - cut;
    let b = z - cut;
    let ring = [v(-x, 0., -b), v(-x, 0., b), v(-a, 0., z), v(a, 0., z), v(x, 0., b), v(x, 0., -b), v(a, 0., -z), v(-a, 0., -z)];
    let mut lower = ring.map(|r| p + r);
    for &(height, scale, color, light) in bands {
        let upper = ring.map(|r| p + r * scale + Vec3::Y * height);
        for i in 0..8 {
            let j = (i + 1) % 8;
            quad(mesh, [lower[i], lower[j], upper[j], upper[i]], color, light);
        }
        lower = upper;
    }
    let &(_, _, color, light) = bands.last().unwrap();
    let base = mesh.geometry.vertices.len() as u32;
    for point in lower {
        mesh.vertex(point, Vec3::Y, color, 0.52, light, 0.);
    }
    for i in 1..7 {
        mesh.geometry.indices.extend([base, base + i, base + i + 1]);
    }
}

// In local space each slot carries a tangent frame. A child can use any
// arrangement regardless of how its parent was placed.
fn orient(mesh: &mut Mesh, start: usize, pivot: Vec3, rotation: Quat) {
    if rotation == Quat::IDENTITY {
        return;
    }
    for vertex in &mut mesh.geometry.vertices[start..] {
        let p = pivot + rotation * (Vec3::from_slice(&vertex.position) - pivot);
        let n = rotation * Vec3::from_slice(&vertex.normal);
        vertex.position[..3].copy_from_slice(&p.to_array());
        vertex.normal[..3].copy_from_slice(&n.to_array());
    }
}

fn dome(mesh: &mut Mesh, deck: Deck, radius: f32, hue: Vec3) {
    let start = mesh.geometry.vertices.len();
    let mut rings = [(0., 0., Vec3::ZERO, 0.); 8];
    for (i, ring) in rings.iter_mut().enumerate() {
        let (y, r) = ((i + 1) as f32 * 1.51 / 8.).sin_cos();
        *ring = (radius * y, r, HULL + hue * 0.19, 0.12);
    }
    shell(mesh, deck.top, 2. * radius, 2. * radius, 0.586 * radius, &rings);
    orient(mesh, start, deck.top, deck.rotation);
}

// Centre an incomplete last row, keeping the same spacing as full rows.
fn cells(n: usize, layout: u32, w: f32, d: f32) -> impl Iterator<Item = (Vec3, f32, f32, Quat)> {
    let cols = match layout {
        1 => n,
        2 => 1,
        _ => ((n as f32 * w / d).sqrt().round() as usize).clamp(1, n),
    };
    let rows = n.div_ceil(cols);
    // Repeated subdivisions can fall below world-space float precision.
    // Retain finite faces even when adjacent picks become subpixel.
    let (dx, dz) = ((w / cols as f32).max(0.001), (d / rows as f32).max(0.001));
    (0..n).map(move |i| {
        let row = i / cols;
        let across = cols.min(n - row * cols);
        let x = (i % cols) as f32 - (across - 1) as f32 * 0.5;
        let z = row as f32 - (rows - 1) as f32 * 0.5;
        match layout {
            3 => {
                // Equal area on a spherical cap. Keep the underside clear
                // for the supporting deck and its ancestors.
                let r = w.min(d) * 0.47;
                let up = 1. - 0.77 * i as f32 / n as f32;
                let (s, c) = (i as f32 * std::f32::consts::PI * (3. - 5_f32.sqrt())).sin_cos();
                let normal = v(s, 0., c) * (1. - up * up).sqrt() + Vec3::Y * up;
                let side = (r * 1.45 / (n as f32).sqrt()).max(0.001);
                (normal * r, side, side, Quat::from_rotation_arc(Vec3::Y, normal))
            }
            4 => {
                // A concave bank, with the back tiers above the front.
                let theta = x * 1.8 / cols as f32;
                let r = w / 1.8;
                let rise = (rows - 1 - row) as f32 * dz * 0.65;
                let p = v(r * theta.sin(), rise, z * dz + (1. - theta.cos()) * r);
                (p, dx * 0.87, dz * 0.84, Quat::from_rotation_y(-theta) * Quat::from_rotation_x(0.48))
            }
            _ => (v(x * dx, 0., z * dz), dx, dz, Quat::IDENTITY),
        }
    })
}

fn bounds(p: Vec3, w: f32, d: f32, h: f32, group: u64, cluster: u64, item: u64) -> HitBox {
    let half = v(w, 0., d) * 0.5;
    HitBox { cap_radius: 0., rotation: Quat::IDENTITY, min: p - half, max: p + half + Vec3::Y * h, group, cluster, item }
}

fn beacon(mesh: &mut Mesh, p: Vec3, size: f32, tile: &Tile, hue: Vec3, accent: &mut Option<Accent>) -> f32 {
    let (signal, height, tip) = match tile.status {
        1 => (MINT, 1.48, 0.27),
        2 => (v(1., 0.037, 0.075), 1.21, 0.9),
        3 => (AMBER, 0.94, 0.68),
        _ => (hue.lerp(SILVER, 0.44), 0.68, 0.46),
    };
    // The status cap, attention rim and pick bounds stay authoritative.
    let body = accent.as_mut().map_or(signal, |mapping| mapping.tint(tile, signal));
    let rim = if tile.current != 0 {
        Vec3::ONE
    } else if tile.attention != 0 {
        AMBER
    } else {
        signal
    };
    let h = size * height;
    shell(
        mesh,
        p,
        size,
        size,
        size * 0.29,
        &[
            (h * 0.16, 0.95, HULL, 0.),
            (h * 0.26, 0.84, rim, 1.2),
            (h * 0.74, 0.73, body * 0.27 + HULL, 0.06),
            (h, tip, signal, if tile.status == 0 { 0.3 } else { 1.35 }),
        ],
    );
    h
}

#[derive(Clone, Copy)]
struct Deck {
    rotation: Quat,
    branch: usize,
    hit: usize,
    top: Vec3,
    width: f32,
    depth: f32,
}

#[derive(Default)]
pub(super) struct Scratch {
    pub accent: Option<Accent>,
    pub models: Option<Models>,
    pub motion: Option<Motion>,
    decks: Vec<Deck>,
    pub(super) beacons: Vec<Beacon>,
    pub(super) platform: Option<Platform>,
}

// One authored platform for each finish and rail state. Different placements
// keep their own identity even when Prism reuses the same GPU buffers.
#[derive(Default)]
pub(super) struct Models {
    next: usize,
    name: String,
    variants: Vec<(Vec3, bool, std::sync::Arc<Mesh>)>,
}
impl Models {
    pub fn source(&mut self, group: u64, current: bool) -> std::sync::Arc<Mesh> {
        let hue = tint(group);
        if let Some((_, _, model)) = self.variants.iter().find(|(color, active, _)| *color == hue && *active == current) {
            return model.clone();
        }
        let mut model = Mesh::default();
        platform(&mut model, Vec3::ZERO, group, current);
        let model = std::sync::Arc::new(model);
        self.variants.push((hue, current, model.clone()));
        model
    }
    // Match by occurrence name, never by colour, mesh pointer or draw index.
    // Earlier positions are final. Displaced entries remain candidates until
    // all groups have been visited, including inserts before an existing root.
    fn place(&mut self, placements: &mut Assemblies, group: u64, current: bool, origin: Vec3) {
        let source = self.source(group, current);
        self.name.clear();
        write!(self.name, "platform/{group}").unwrap();
        self.put(placements, source, origin);
    }

    pub fn backdrop(&mut self, placements: &mut Assemblies, source: std::sync::Arc<Mesh>) {
        self.name.clear();
        self.name.push_str("background");
        self.put(placements, source, Vec3::ZERO);
    }

    fn put(&mut self, placements: &mut Assemblies, source: std::sync::Arc<Mesh>, origin: Vec3) {
        let here = placements.entries().nth(self.next).map(|(id, _)| id);
        let id = match here.filter(|&id| placements.name(id) == Some(self.name.as_str())).or_else(|| placements.resolve(&self.name)) {
            Some(id) => {
                let entry = placements.get_mut(id).unwrap();
                entry.source = source;
                entry.translation = origin;
                id
            }
            None => placements
                .mount(&self.name, Assembly { source, translation: origin, palette: Vec::new(), contacts: Default::default() })
                .unwrap(),
        };
        if let Some(other) = here.filter(|&old| old != id) {
            placements.swap_order(id, other).unwrap();
        }
        self.next += 1;
    }

    pub fn finish(&mut self, placements: &mut Assemblies) {
        while placements.len() > self.next {
            let (last, _) = placements.entries().nth(placements.len() - 1).unwrap();
            placements.remove(last).unwrap();
        }
        self.next = 0;
    }
}

pub(super) struct Platform {
    pub tiles: std::ops::Range<usize>,
    pub vertices: std::ops::Range<usize>,
    origin: Vec3,
    current: bool,
}

impl Platform {
    pub fn refresh(
        &mut self,
        sorted: &[Tile],
        vertices: &mut [prism_world::Vertex],
        patch: &mut Mesh,
        model: Option<(&mut Models, &mut prism_world::Assembly)>,
    ) -> bool {
        let tiles = &sorted[self.tiles.clone()];
        let current = tiles.iter().any(|t| t.current != 0);
        if self.current == current {
            return false;
        }
        self.current = current;
        if let Some((models, placement)) = model {
            placement.source = models.source(tiles[0].group, current);
            return true;
        }
        patch.geometry.vertices.clear();
        patch.geometry.indices.clear();
        platform(patch, self.origin, tiles[0].group, current);
        vertices[self.vertices.clone()].copy_from_slice(&patch.geometry.vertices);
        true
    }
}

fn platform(mesh: &mut Mesh, origin: Vec3, group: u64, current: bool) {
    let hue = tint(group);
    let rail = if current { MINT } else { hue };
    shell(
        mesh,
        origin,
        1.64,
        1.19,
        0.14,
        &[(0.064, 1.08, HULL, 0.), (0.091, 1.08, rail, 1.2), (0.155, 1.09, HULL + 0.06 * hue, 0.), (0.19, 1.04, HULL + 0.13 * hue, 0.)],
    );
    for side in [-1., 1.] {
        for i in 0..3 {
            let p = origin + v(side * (0.46 + i as f32 * 0.082), 0.19, 0.56);
            slab(mesh, p, 0.052, 0.045, 0.014, rail, 1.3);
        }
    }
}

fn stack(mesh: &mut Mesh, center: Vec3, size: f32, tile: &Tile, color: Vec3) -> f32 {
    let levels = tile.summary_count.min(8);
    let signal = if tile.attention != 0 {
        AMBER
    } else if tile.current != 0 {
        MINT
    } else {
        color
    };
    for k in 0..levels {
        let bottom = center + Vec3::Y * (k as f32 * size * 0.13);
        let s = size * (1. - 0.043 * k as f32);
        shell(mesh, bottom, s, s, s * 0.2, &[(size * 0.045, 1., signal, 1.), (size * 0.13, 0.92, HULL + signal * 0.35, 0.)]);
    }
    levels as f32 * size * 0.13
}

pub(super) struct Beacon {
    pub tile: usize,
    hit: Option<usize>,
    rotation: Quat,
    center: Vec3,
    pub vertices: std::ops::Range<usize>,
    size: f32,
}

impl Beacon {
    // Beacon topology is fixed. Keep the exact authored origin (recovering
    // it from min/max loses precision for small nested placements).
    pub fn refresh(&self, tile: &Tile, mesh: &mut Mesh, patch: &mut Mesh, accent: &mut Option<Accent>) -> Option<(usize, f32)> {
        patch.geometry.vertices.clear();
        patch.geometry.indices.clear();
        let color = tint(tile.cluster);
        let h = if self.hit.is_some() {
            beacon(patch, self.center, self.size, tile, color, accent)
        } else {
            stack(patch, self.center, self.size, tile, color)
        };
        orient(patch, 0, self.center, self.rotation);
        mesh.geometry.vertices[self.vertices.clone()].copy_from_slice(&patch.geometry.vertices);
        self.hit.map(|i| (i, self.center.y + h))
    }
}

pub(super) fn build(mesh: &mut Mesh, origin: Vec3, tiles: &[Tile], boxes: &mut Vec<HitBox>, branches: &[Branch], scratch: &mut Scratch) {
    scratch.beacons.clear();
    scratch.platform = None;
    let Some(first) = tiles.first() else { return };
    let group = first.group;
    let Some(root) = branches.iter().position(|b| b.group == group && b.id == group && b.parent == 0) else { return };
    let start = mesh.geometry.vertices.len();
    let current = tiles.iter().any(|t| t.current != 0);
    if let Some(models) = &mut scratch.models {
        models.place(&mut mesh.assemblies, group, current, origin);
    } else {
        platform(mesh, origin, group, current);
    }
    if let Some(m) = &mut scratch.motion {
        m.attach(boxes.len(), None, mesh, start);
    }
    scratch.platform = Some(Platform { origin, current, vertices: start..mesh.geometry.vertices.len(), tiles: 0..tiles.len() });
    boxes.push(bounds(origin, 1.79, 1.3, 0.204, group, 0, 0));

    let decks = &mut scratch.decks;
    decks.clear();
    decks.push(Deck {
        rotation: Quat::IDENTITY,
        branch: root,
        hit: boxes.len() - 1,
        top: origin + Vec3::Y * 0.19,
        width: 1.57,
        depth: 1.03,
    });
    let mut cursor = 0;
    while cursor < decks.len() {
        let deck = decks[cursor];
        cursor += 1;
        let branch = &branches[deck.branch];
        // Only walk forward in Binnacle order. A repeated subject in another
        // group cannot borrow this placement's children.
        let children = branches.iter().enumerate().skip(deck.branch + 1).filter(|(_, b)| b.group == group && b.parent == branch.id);
        let start = tiles.partition_point(|t| t.cluster < branch.id);
        let members = tiles[start..].iter().take_while(|t| t.cluster == branch.id);
        let child_count = children.clone().count();
        let count = child_count + members.clone().count();
        if count == 0 {
            continue;
        }
        let (width, depth) = if child_count == 0 { (deck.width * 0.85, deck.depth * 0.82) } else { (deck.width, deck.depth) };
        if branch.layout == 3 {
            boxes[deck.hit].cap_radius = width.min(depth) * 0.47;
            let before = mesh.geometry.vertices.len();
            dome(mesh, deck, boxes[deck.hit].cap_radius, tint(branch.id));
            if let Some(m) = &mut scratch.motion {
                m.attach(deck.hit, None, mesh, before);
            }
        }
        let mut slots = cells(count, branch.layout, width, depth)
            .map(|(offset, w, d, q)| (deck.top + deck.rotation * offset, w, d, (deck.rotation * q).normalize()));
        for ((index, child), (p, w, d, rotation)) in children.zip(&mut slots) {
            let color = tint(child.id);
            let before = mesh.geometry.vertices.len();
            // A chain of single-child decks gains height without continually
            // reducing the usable area of its last tier.
            let (w, d) = if count == 1 && deck.branch != root { (w, d) } else { (w * 0.94, d * 0.91) };
            let h = 0.11f32.min(w.min(d) * 0.36);
            shell(mesh, p, w, d, w.min(d) * 0.12, &[(h * 0.7, 1., color, 0.61), (h, 0.94, HULL + 0.23 * color, 0.)]);
            orient(mesh, before, p, rotation);
            if let Some(m) = &mut scratch.motion {
                m.attach(boxes.len(), Some(deck.hit), mesh, before);
            }
            decks.push(Deck { rotation, branch: index, hit: boxes.len(), top: p + rotation * Vec3::Y * h, width: w, depth: d });
            boxes.push(HitBox { rotation, ..bounds(p, w, d, h, group, child.id, 0) });
        }
        let color = tint(branch.id);
        let parent = deck.hit;
        for (i, (tile, (center, width, depth, rotation))) in members.zip(slots).enumerate() {
            let before = mesh.geometry.vertices.len();
            let size = width.min(depth).min(0.67) * 0.79;
            let hit = if tile.summary_count != 0 {
                // Keep closed stacks pickable as a single cluster.
                boxes[parent].max.y = center.y + stack(mesh, center, size, tile, color);
                None
            } else {
                let height = beacon(mesh, center, size, tile, color, &mut scratch.accent);
                boxes.push(HitBox { rotation, ..bounds(center, size, size, height, group, branch.id, tile.item) });
                Some(boxes.len() - 1)
            };
            scratch.beacons.push(Beacon { tile: start + i, hit, center, rotation, vertices: before..mesh.geometry.vertices.len(), size });
            orient(mesh, before, center, rotation);
            if let Some(m) = &mut scratch.motion {
                m.attach(hit.unwrap_or(parent), Some(parent), mesh, before);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigging_alloc::allocations;

    fn branch(group: u64, id: u64, parent: u64, layout: u32) -> Branch {
        Branch { group, id, parent, layout }
    }

    #[test]
    fn single_level_has_no_extra_cluster() {
        let mut mesh = Mesh::default();
        let mut boxes = Vec::new();
        let tiles = [Tile { group: 42, cluster: 42, item: 16, ..Tile::default() }];
        build(&mut mesh, Vec3::ZERO, &tiles, &mut boxes, &[branch(42, 42, 0, 0)], &mut Scratch::default());
        assert_eq!(boxes.len(), 2);
        assert_eq!((boxes[0].cluster, boxes[0].item), (0, 0));
        assert_eq!((boxes[1].cluster, boxes[1].item), (42, 16));
    }

    #[test]
    fn independent_layouts_across_four_levels() {
        let mut mesh = Mesh::default();
        let mut boxes = Vec::new();
        let mut scratch = Scratch::default();
        let branches =
            [branch(9, 9, 0, 0), branch(9, 2, 9, 0), branch(9, 3, 2, 1), branch(9, 4, 3, 1), branch(9, 5, 3, 2), branch(8, 6, 3, 1)];
        let tiles: [Tile; 5] =
            std::array::from_fn(|i| Tile { group: 9, cluster: [3, 4, 4, 5, 5][i], item: i as u64 + 1, ..Default::default() });
        build(&mut mesh, Vec3::ZERO, &tiles, &mut boxes, &branches, &mut scratch);
        assert_eq!(boxes.len(), 10);
        let find = |cluster, item| boxes.iter().find(|b| b.cluster == cluster && b.item == item).unwrap();
        for (parent, child) in [(0, 2), (2, 3), (3, 4), (3, 5)] {
            assert!(find(child, 0).min.y >= find(parent, 0).max.y - 0.015);
        }
        assert!(find(4, 0).max.x < find(5, 0).min.x);
        assert!(find(5, 0).max.x < find(3, 1).min.x);
        assert!(find(4, 2).max.x < find(4, 3).min.x);
        assert!(find(5, 4).max.z < find(5, 5).min.z);
    }

    #[test]
    fn warmed_geometry_reuses_buffers() {
        let mut mesh = Mesh::default();
        let mut boxes = Vec::new();
        let mut scratch = Scratch::default();
        let branches: [Branch; 9] = std::array::from_fn(|i| branch(1, i as u64 + 1, u64::from(i != 0), 0));
        let mut tiles = [Tile::default(); 64];
        for (i, tile) in tiles.iter_mut().enumerate() {
            tile.group = 1;
            tile.cluster = 2 + i as u64 / 8;
            tile.item = 1 + i as u64;
        }
        build(&mut mesh, Vec3::ZERO, &tiles, &mut boxes, &branches, &mut scratch);
        for changed in [false, true] {
            let allocated = allocations(|| {
                for i in 0..64 {
                    mesh.geometry.vertices.clear();
                    mesh.geometry.indices.clear();
                    boxes.clear();
                    if changed {
                        tiles[i].status = (i % 3 + 1) as u32;
                    }
                    build(&mut mesh, Vec3::ZERO, &tiles, &mut boxes, &branches, &mut scratch);
                }
            });
            assert_eq!(allocated, 0);
        }
    }

    #[test]
    fn nested_picks_and_closed_stack() {
        let mut mesh = Mesh::default();
        let mut boxes = Vec::new();
        let p = v(-3., 2., 4.);
        let a = Tile { group: 9, cluster: 6, item: 12, status: 1, ..Tile::default() };
        let b = Tile { item: 19, status: 2, ..a };
        let c = Tile { cluster: 7, item: 0, summary_count: 8, ..a };
        build(&mut mesh, p, &[a, b, c], &mut boxes, &[branch(9, 9, 0, 0), branch(9, 6, 9, 0), branch(9, 7, 9, 0)], &mut Scratch::default());
        assert_eq!(boxes.len(), 5);
        for (hit, (cluster, item)) in boxes.iter().zip([(0, 0), (6, 0), (7, 0), (6, 12), (6, 19)]) {
            assert_eq!((hit.group, hit.cluster, hit.item), (9, cluster, item));
            assert!(hit.min.cmplt(hit.max).all());
        }
        assert!(boxes[3].max.x < boxes[4].min.x || boxes[3].max.z < boxes[4].min.z);
        for vertex in &mesh.geometry.vertices {
            let q = Vec3::from_slice(&vertex.position);
            let local = q - p;
            assert!(local.abs().cmple(v(0.9, 1.1, 0.675)).all() && local.y >= 0.);
            assert!(Vec3::from_slice(&vertex.normal).is_normalized());
            let eps = Vec3::splat(0.00001);
            assert!(boxes.iter().any(|hit| q.cmpge(hit.min - eps).all() && q.cmple(hit.max + eps).all()));
        }
    }
}
