//! A change of layout drawn as movement (docs/design/overview-scene.md,
//! "Animating a change of layout"): every tile is the same workspace before
//! and after, so it moves from its old place to its new one. What it carries
//! (its label, its cluster's shading) moves with it; a heading moves with
//! its group. A workspace that is new grows from the middle of its place;
//! one that has gone is simply gone.
use std::collections::BTreeMap;

use super::scene::{Scene, SceneCluster, SceneRect};

/// How long a change of layout takes to draw.
pub const MORPH_MS: f64 = 350.0;

/// The map taking rectangle `from` onto `to`, scaling each axis.
#[derive(Debug, Clone, Copy)]
struct Fit {
    from: SceneRect,
    to: SceneRect,
}

impl Fit {
    fn apply(&self, r: &SceneRect) -> SceneRect {
        let axis = |v: f64, f0: f64, f1: f64, t0: f64, t1: f64| if f1 > f0 { t0 + (v - f0) * (t1 - t0) / (f1 - f0) } else { t0 + (v - f0) };
        SceneRect {
            x0: axis(r.x0, self.from.x0, self.from.x1, self.to.x0, self.to.x1),
            y0: axis(r.y0, self.from.y0, self.from.y1, self.to.y0, self.to.y1),
            x1: axis(r.x1, self.from.x0, self.from.x1, self.to.x0, self.to.x1),
            y1: axis(r.y1, self.from.y0, self.from.y1, self.to.y0, self.to.y1),
        }
    }
}

fn lerp(a: &SceneRect, b: &SceneRect, t: f64) -> SceneRect {
    let mix = |a: f64, b: f64| a + (b - a) * t;
    SceneRect { x0: mix(a.x0, b.x0), y0: mix(a.y0, b.y0), x1: mix(a.x1, b.x1), y1: mix(a.y1, b.y1) }
}

/// The smallest rectangle holding all of `rects` (at least one).
fn hull(rects: impl Iterator<Item = SceneRect>) -> SceneRect {
    rects.reduce(|a, b| SceneRect { x0: a.x0.min(b.x0), y0: a.y0.min(b.y0), x1: a.x1.max(b.x1), y1: a.y1.max(b.y1) }).unwrap_or_default()
}

/// `r` scaled by `t` about its middle: how something new grows in.
fn grown(r: &SceneRect, t: f64) -> SceneRect {
    let (cx, cy) = ((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0);
    SceneRect { x0: cx + (r.x0 - cx) * t, y0: cy + (r.y0 - cy) * t, x1: cx + (r.x1 - cx) * t, y1: cy + (r.y1 - cy) * t }
}

/// The scene `t` of the way (0 to 1, already eased) from `from` to `to`: `to`
/// with every tile, label, region, heading and group moved part way from
/// where it was in `from`. Everything else is `to`'s.
pub fn morph(from: &Scene, to: &Scene, t: f64) -> Scene {
    let t = t.clamp(0.0, 1.0);
    let mut out = to.clone();
    // One workspace can appear in several branches. Anchor an occurrence
    // by its full path, then by proximity when a new profile regroups it.
    fn paths(scene: &Scene) -> BTreeMap<(usize, usize), (Option<&super::logical::GroupKey>, &crate::PlacementKey)> {
        scene.clusters.iter().map(|c| ((c.group, c.cluster), (scene.groups.get(c.group).map(|g| &g.key), &c.key))).collect()
    }
    let old_paths = paths(from);
    let new_paths = paths(to);
    let mut before = BTreeMap::new();
    for tile in &from.tiles {
        before.entry(tile.workspace_id).or_insert_with(Vec::new).push(tile);
    }
    // Each tile's map from where it goes to where it is drawn, by group and
    // cluster, in order.
    let mut fits: BTreeMap<(usize, usize), Vec<Fit>> = BTreeMap::new();
    for tile in &mut out.tiles {
        let drawn = match before.get(&tile.workspace_id) {
            Some(candidates) => {
                let target = new_paths.get(&(tile.group, tile.cluster));
                let distance = |r: SceneRect| {
                    let dx = r.x0 + r.x1 - tile.rect.x0 - tile.rect.x1;
                    let dy = r.y0 + r.y1 - tile.rect.y0 - tile.rect.y1;
                    dx * dx + dy * dy
                };
                let was = candidates
                    .iter()
                    .min_by(|a, b| {
                        let matches =
                            |prior: &super::scene::SceneTile| target.is_some() && old_paths.get(&(prior.group, prior.cluster)) == target;
                        matches(b).cmp(&matches(a)).then_with(|| distance(a.rect).total_cmp(&distance(b.rect)))
                    })
                    .unwrap();
                lerp(&was.rect, &tile.rect, t)
            }
            None => grown(&tile.rect, t),
        };
        let fit = Fit { from: tile.rect, to: drawn };
        tile.label = fit.apply(&tile.label);
        tile.rect = drawn;
        fits.entry((tile.group, tile.cluster)).or_default().push(fit);
    }
    // A cluster's cells move with its tiles; one with none (closed) moves
    // from its cells' old place, found by its group's and its own key.
    let key = |scene: &Scene, c: &SceneCluster| (scene.groups.get(c.group).map(|g| g.key.clone()), c.key.clone());
    let cells_before: BTreeMap<_, Vec<SceneRect>> = from.clusters.iter().map(|c| (key(from, c), c.cells.clone())).collect();
    for ci in 0..out.clusters.len() {
        let id = key(&out, &out.clusters[ci]);
        let cluster = &mut out.clusters[ci];
        let moved: Vec<Fit> = match (fits.get(&(cluster.group, cluster.cluster)), cells_before.get(&id)) {
            (Some(tiles), _) if tiles.len() == cluster.cells.len() => tiles.clone(),
            (_, Some(was)) if was.len() == cluster.cells.len() => {
                was.iter().zip(&cluster.cells).map(|(was, cell)| Fit { from: *cell, to: lerp(was, cell, t) }).collect()
            }
            (_, Some(was)) => {
                let whole = Fit {
                    from: hull(cluster.cells.iter().copied()),
                    to: lerp(&hull(was.iter().copied()), &hull(cluster.cells.iter().copied()), t),
                };
                cluster.cells.iter().map(|cell| Fit { from: *cell, to: whole.apply(cell) }).collect()
            }
            (_, None) => cluster.cells.iter().map(|cell| Fit { from: *cell, to: grown(cell, t) }).collect(),
        };
        for (cell, fit) in cluster.cells.iter_mut().zip(&moved) {
            *cell = fit.to;
        }
        fits.entry((cluster.group, cluster.cluster)).or_insert(moved);
    }
    for (gi, group) in out.groups.iter_mut().enumerate() {
        let drawn = match from.groups.iter().find(|g| g.key == group.key) {
            Some(was) => lerp(&was.bounds, &group.bounds, t),
            None => grown(&group.bounds, t),
        };
        let fit = Fit { from: group.bounds, to: drawn };
        group.heading = fit.apply(&group.heading);
        group.bounds = drawn;
        // A grid's cluster has a region per tile, which moves with its tile;
        // rows' has one for all its tiles, which moves with all of them.
        for (ci, regions) in group.regions.iter_mut().enumerate() {
            let Some(tiles) = fits.get(&(gi, ci)) else { continue };
            let whole = Fit { from: hull(tiles.iter().map(|f| f.from)), to: hull(tiles.iter().map(|f| f.to)) };
            let per_tile = regions.len() == tiles.len();
            for (k, region) in regions.iter_mut().enumerate() {
                *region = if per_tile { tiles[k].apply(region) } else { whole.apply(region) };
            }
        }
    }
    out.bounds = lerp(&from.bounds, &to.bounds, t);
    out
}
