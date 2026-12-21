//! Retained spatial inputs shared by the native overview and Prism. See docs/design/overview-acceptance.md.
use super::{document::Arrangement, OverviewWindow};

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Tile {
    pub rect: [f32; 4],
    pub group: u64,
    pub current: u32,
    pub attention: u32,
    pub summary_count: u32,
    pub label_bottom: f32,
    pub cluster: u64,
    pub item: u64,
    pub status: u32,
    pub axes: [f32; 3],
}
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Branch {
    pub id: u64,
    pub parent: u64,
    pub group: u64,
    pub layout: u32,
}
pub fn child_layout(profile: Option<Arrangement>) -> u32 {
    match profile {
        Some(Arrangement::Strip) => 1,
        Some(Arrangement::Globe) => 3,
        Some(Arrangement::Wall) => 4,
        Some(Arrangement::Rows | Arrangement::Table) => 2,
        _ => 0,
    }
}

/// One per overview window. All slices stay valid until the next refresh.
/// Native UI labels and camera motion are deliberately outside this data.
#[derive(Default)]
pub struct SpatialInputs {
    source: Option<(u64, bool)>,
    tiles: Vec<Tile>,
    branches: Vec<Branch>,
}

impl SpatialInputs {
    pub fn tiles(&self) -> &[Tile] {
        &self.tiles
    }
    pub fn branches(&self) -> &[Branch] {
        &self.branches
    }
    pub fn refresh(&mut self, window: &OverviewWindow, use_depth: bool) -> bool {
        let key = Some((window.content_version(), use_depth));
        if self.source == key {
            return false;
        }
        self.tiles.clear();
        self.branches.clear();
        let layout = window.layout();
        let metrics = window.metrics();
        let axes = |index: usize| {
            let Some(m) = metrics.get(index) else {
                return [0.; 3];
            };
            let value = |v: Option<f64>| v.filter(|v| v.is_finite()).unwrap_or(-1.) as f32;
            [value(m.x), value(m.y), if use_depth { value(m.z) } else { 0. }]
        };
        for (index, g) in layout.groups.iter().enumerate() {
            let layout = child_layout(metrics.get(index).and_then(|m| m.children_layout));
            self.branches.push(Branch { id: g.id, parent: 0, group: g.id, layout });
        }
        for cap in window.captions() {
            self.branches.push(Branch {
                id: cap.id,
                parent: cap.parent,
                group: layout.groups[cap.group].id,
                layout: child_layout(cap.children_layout),
            });
        }
        // Preserve the reference's summary-first order and each cluster occurrence.
        for (index, _, c) in layout.clusters().filter(|(_, _, c)| !c.is_open()) {
            self.tiles.push(Tile {
                group: layout.groups[index].id,
                cluster: c.id.0,
                summary_count: c.count as u32,
                attention: c.attention as u32,
                current: c.current as u32,
                axes: axes(index),
                ..Default::default()
            });
        }
        for (index, _, c) in layout.clusters() {
            for tile in &c.tiles {
                let status = match tile.presented.status.as_deref() {
                    Some("working") => 1,
                    Some("failed") => 2,
                    Some("waiting") => 3,
                    _ => 0,
                };
                self.tiles.push(Tile {
                    group: layout.groups[index].id,
                    cluster: c.id.0,
                    item: tile.item.0,
                    status,
                    attention: tile.presented.attention as u32,
                    current: tile.current as u32,
                    axes: axes(index),
                    ..Default::default()
                });
            }
        }
        self.source = key;
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    Group(u64),
    Branch(u64),
    Item(u64),
}

impl SpatialInputs {
    /// Descend one edge even when a ray intersects a deep leaf. Item ids
    /// identify actions, while the containing branch identifies the copy.
    pub fn destination(&self, revision: u64, parent: u64, group: u64, cluster: u64, item: u64) -> Option<Destination> {
        if self.source?.0 != revision {
            return None;
        }
        let branch = |id| self.branches.iter().find(|b| b.id == id && b.group == group);
        let root = branch(group)?;
        if root.parent != 0 {
            return None;
        }
        if item != 0 && !self.tiles.iter().any(|t| t.group == group && t.cluster == cluster && t.item == item) {
            return None;
        }
        let mut cursor = if cluster == 0 { group } else { cluster };
        if branch(parent).is_none() {
            branch(cursor)?;
            return Some(Destination::Group(group));
        }
        for _ in 0..self.branches.len() {
            if cursor == parent {
                return (item != 0).then_some(Destination::Item(item));
            }
            let owner = branch(cursor)?.parent;
            if owner == parent {
                return Some(Destination::Branch(cursor));
            }
            if owner == 0 {
                break;
            }
            cursor = owner;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Destination::{Branch as Enter, Group, Item};

    #[test]
    fn follow_occurrences_and_refuse_stale_or_unrelated_hits() {
        let mut inputs = SpatialInputs { source: Some((7, true)), ..Default::default() };
        for (id, parent) in [(1, 0), (2, 1), (3, 1), (4, 2), (5, 3)] {
            inputs.branches.push(Branch { id, parent, group: 1, layout: 0 });
        }
        for cluster in [4, 5] {
            inputs.tiles.push(Tile { group: 1, cluster, item: 42, ..Default::default() });
        }
        assert_eq!(inputs.destination(7, 0, 1, 4, 42), Some(Group(1)));
        assert_eq!(inputs.destination(7, 1, 1, 4, 42), Some(Enter(2)));
        assert_eq!(inputs.destination(7, 1, 1, 5, 42), Some(Enter(3)));
        assert_eq!(inputs.destination(7, 2, 1, 4, 42), Some(Enter(4)));
        assert_eq!(inputs.destination(7, 4, 1, 4, 42), Some(Item(42)));
        assert_eq!(inputs.destination(7, 4, 1, 5, 42), None);
        assert_eq!(inputs.destination(7, 4, 1, 4, 43), None);
        assert_eq!(inputs.destination(6, 4, 1, 4, 42), None);
    }
}
