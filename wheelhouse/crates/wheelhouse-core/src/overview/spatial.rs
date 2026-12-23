//! Retained spatial inputs shared by the native overview and Prism. See docs/design/overview-acceptance.md.
use super::{document::Arrangement, OverviewWindow};

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Tile {
    pub group: u64,
    pub current: u32,
    pub attention: u32,
    pub summary_count: u32,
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
    pub fn revision(&self) -> Option<u64> {
        self.source.map(|(revision, _)| revision)
    }
    pub fn tiles(&self) -> &[Tile] {
        &self.tiles
    }
    pub fn branches(&self) -> &[Branch] {
        &self.branches
    }
    pub fn refresh(&mut self, window: &OverviewWindow) -> bool {
        self.refresh_with_depth(window, false)
    }

    pub fn refresh_with_depth(&mut self, window: &OverviewWindow, use_depth: bool) -> bool {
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
        for (_, group, id, _) in window.plain_branches() {
            self.branches.push(Branch { id, parent: group, group, layout: 0 });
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

#[cfg(test)]
mod navigation_tests {
    use super::*;
    use crate::overview::navigation::{Navigation, SpatialPick};

    const PICK: SpatialPick = SpatialPick { generation: 9, group: 1, cluster: 3, item: 42 };

    #[test]
    fn a_moving_camera_can_keep_a_press_but_cannot_transfer_it() {
        let mut nav = Navigation::default();
        let mut scene = tree();
        scene.tiles.push(Tile { group: 1, cluster: 4, item: 42, ..Default::default() });
        nav.advance(&scene, 7, 1, Some(1), 1., true);
        for (i, target) in [Some(PICK), Some(SpatialPick { cluster: 4, ..PICK }), Some(SpatialPick { generation: 10, ..PICK }), None]
            .into_iter()
            .enumerate()
        {
            nav.press(Some(PICK));
            nav.advance(&scene, 7, 1, Some(1), 20. * (i + 1) as f64, true);
            assert_eq!(nav.release(target), target == Some(PICK));
            assert!(!nav.release(Some(PICK)));
        }
        nav.press(None);
        assert!(!nav.release(Some(PICK)));
    }

    fn tree() -> SpatialInputs {
        let mut inputs = SpatialInputs { source: Some((7, true)), ..Default::default() };
        for (id, parent) in [(1, 0), (2, 1), (3, 2), (4, 2)] {
            inputs.branches.push(Branch { id, parent, group: 1, layout: 0 });
        }
        inputs.tiles.push(Tile { group: 1, cluster: 3, item: 42, ..Default::default() });
        inputs
    }

    #[test]
    fn interrupted_return_retains_the_sample_and_rejects_a_moved_departure() {
        let mut scene = tree();
        let mut nav = Navigation::default();
        nav.advance(&scene, 7, 1, Some(1), 0., false);
        for id in [2, 3] {
            assert_eq!(nav.activate(&scene, 1, 3, 42, false), Some(Destination::Branch(id)));
            nav.advance(&scene, 7, 1, Some(1), 0., false);
        }
        assert!(nav.up());
        nav.advance(&scene, 7, 1, Some(1), 50., true);
        let t = nav.pose().blend;
        assert!(nav.up());
        let (pose, origin) = nav.sample();
        assert_eq!((pose.branch, pose.blend), (0, 0.));
        let weights = origin.unwrap();
        assert_eq!(weights.iter().map(|c| (c.branch, c.weight)).collect::<Vec<_>>(), [(3, 1. - t), (2, t)]);
        scene.branches.iter_mut().find(|b| b.id == 3).unwrap().parent = 4;
        nav.advance(&scene, 8, 1, Some(1), 100., true);
        assert!(nav.sample().1.is_none());
        assert!(!nav.moving());
    }

    #[test]
    fn leaving_a_branch_that_disappears_or_moves_during_the_return_flight() {
        for replacement_parent in [None, Some(4), Some(2)] {
            let mut scene = tree();
            let mut nav = Navigation::default();
            nav.advance(&scene, 7, 1, Some(1), 50., false);
            for id in [2, 3] {
                assert_eq!(nav.activate(&scene, 1, 3, 42, false), Some(Destination::Branch(id)));
                nav.advance(&scene, 7, 1, Some(1), 100., false);
            }
            assert!(nav.up());
            nav.advance(&scene, 7, 1, Some(1), 135., true);
            nav.press(Some(PICK));
            assert!(nav.moving());
            if let Some(parent) = replacement_parent {
                scene.branches.iter_mut().find(|b| b.id == 3).unwrap().parent = parent;
            } else {
                scene.branches.retain(|b| b.id != 3);
            }
            scene.source = Some((8, true));
            nav.advance(&scene, 8, 1, Some(1), 170., true);
            assert!(!nav.release(Some(PICK)));
            assert_eq!(nav.pose().branch, 2);
            let survives = replacement_parent == Some(2);
            assert_eq!(nav.moving(), survives);
            assert_eq!(nav.pose().previous, if survives { 3 } else { 0 });
            assert!(nav.up());
            assert!(!nav.up());
        }
    }

    #[test]
    fn two_windows_move_inspect_and_recover_independently() {
        let mut scene = tree();
        let mut a = Navigation::default();
        let mut b = Navigation::default();
        a.advance(&scene, 7, 1, Some(1), 50., true);
        b.advance(&scene, 7, 2, None, 50., false);
        assert_eq!(a.activate(&scene, 1, 3, 42, true), Some(Destination::Branch(2)));
        assert!(!a.up());
        assert_eq!(a.activate(&scene, 1, 3, 42, false), Some(Destination::Branch(2)));
        a.advance(&scene, 7, 1, Some(1), 100., true);
        assert_eq!(a.activate(&scene, 1, 3, 42, false), Some(Destination::Branch(3)));
        a.press(Some(PICK));
        a.advance(&scene, 7, 2, Some(1), 150., true);
        assert!(!a.release(Some(PICK)));
        assert!(a.moving());
        assert_eq!((a.pose().previous, a.pose().branch), (2, 3));
        assert!(a.pose().blend > 0. && a.pose().blend < 1.);
        a.press(Some(PICK));
        a.advance(&scene, 7, 2, Some(1), 200., true);
        assert!(a.release(Some(PICK)));
        assert_eq!(a.activate(&scene, 1, 3, 42, false), Some(Destination::Item(42)));
        assert_eq!(b.activate(&scene, 1, 3, 42, false), Some(Destination::Group(1)));
        a.press(Some(PICK));
        scene.branches.retain(|b| b.id != 3);
        scene.source = Some((8, true));
        a.advance(&scene, 8, 2, Some(1), 250., false);
        assert!(!a.release(Some(PICK)));
        assert_eq!(a.pose().branch, 2);
        assert!(!a.moving());
        assert_eq!(a.activate(&scene, 1, 3, 42, false), None);
        assert!(a.up());
        assert_eq!((a.pose().previous, a.pose().branch), (2, 0));
        assert!(!a.up());
        assert!(!b.up());
        assert_eq!((b.pose().focus, b.pose().branch), (0., 0));
    }

    #[test]
    fn dragged_or_stale_input_never_becomes_a_click() {
        let scene = tree();
        let mut nav = Navigation::default();
        nav.advance(&scene, 7, 1, None, 0., true);
        nav.press(Some(PICK));
        assert!(!nav.drag([4., 0.], [100., 100.]));
        assert!(nav.drag([10., 100.], [100., 100.]));
        assert_eq!(nav.pose().pitch, 1.45);
        assert!(nav.drag([0., 0.], [100., 100.]));
        assert!(!nav.release(Some(PICK)));
        nav.press(None);
        assert!(!nav.release(Some(PICK)));
        nav.press(Some(PICK));
        nav.advance(&scene, 7, 1, Some(1), 50., true);
        assert!(!nav.release(Some(PICK)));
        nav.zoom(100.);
        assert_eq!(nav.pose().zoom, 4.);
        nav.zoom(0.01);
        assert_eq!(nav.pose().zoom, 0.45);
        nav.press(Some(PICK));
        nav.reset();
        assert!(!nav.release(Some(PICK)));
    }
}
