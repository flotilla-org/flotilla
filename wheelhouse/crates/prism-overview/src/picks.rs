//! What a window can point at: the marks of the image it shows.
use crate::{host::Host, layer::Layer, scene::Scene, view, world::Snapshot};
use glam::{Quat, Vec2, Vec3};

/// An occurrence and where it is in the viewport, from the top left in 0 to 1.
/// The C client reads it as WH_WorldTarget.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Mark {
    pub group: u64,
    pub cluster: u64,
    pub item: u64,
    pub x: f32,
    pub y: f32,
}

impl<H: Host> Layer<H> {
    // Labels can arrive during pipeline compilation. Ray picks and provider
    // commits require an actual leased image and only consult displayed.
    fn labels(&self) -> Option<&Snapshot> {
        self.displayed.as_ref().or(self.startup_labels.as_ref())
    }

    /// Resize can also change the layout revision. Retain only an exact
    /// occurrence while waiting for the new projection. No hit rights transfer.
    pub fn pending_focus(&self, group: u64, cluster: u64, item: u64) -> bool {
        let scene = &self.scene;
        self.labels().is_some_and(|s| s.same_view(scene) && !s.compatible(scene)) && scene.contains_mark(group, cluster, item)
    }

    /// The generation a pick on this view belongs to, or 0 while no view matches.
    pub fn pick_generation(&self, revision: u64, mode: u32) -> u64 {
        if self.labels().is_some_and(|s| s.mode == mode && s.source_revision == revision && s.compatible(&self.scene)) {
            self.scene.generation
        } else {
            0
        }
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Mark> {
        let f = self.displayed.as_ref()?;
        let b = &f.boxes[view::pick(&f.camera, f.aspect, Vec2::new(x, y), &f.boxes)?];
        Some(Mark { group: b.group, cluster: b.cluster, item: b.item, x, y })
    }

    /// Label `i`, and whether it is on screen. A clipped one keeps its identity
    /// so the host can filter inactive branches before requesting a more
    /// expensive anchor.
    pub fn label(&self, i: usize) -> Option<(Mark, bool)> {
        let f = self.labels()?;
        let b = f.boxes.get(i)?;
        let mark = Mark { group: b.group, cluster: b.cluster, item: b.item, ..Default::default() };
        let p = b.pivot() + b.rotation * Vec3::Y * (b.max.y - b.min.y + 0.05);
        let Some(q) = view::project(&f.camera, f.aspect, p) else { return Some((mark, false)) };
        Some((Mark { x: q.x, y: q.y, ..mark }, true))
    }

    /// Called only after the shell resolves the inspected branch. Do not
    /// trace a ray per hidden label, or rebuild geometry on camera movement.
    pub fn item_anchor(&self, i: usize, top: f32, bottom: f32) -> Option<Mark> {
        let f = self.labels()?;
        let p = view::item_anchor(&f.camera, f.aspect, &f.boxes, i, top..=bottom)?;
        let b = &f.boxes[i];
        Some(Mark { group: b.group, cluster: b.cluster, item: b.item, x: p.x, y: p.y })
    }

    pub fn visible(&self, i: usize) -> bool {
        let Some(f) = self.labels() else { return false };
        let Some(b) = f.boxes.get(i) else { return false };
        if b.rotation == Quat::IDENTITY && b.cap_radius == 0. {
            return true;
        }
        let tip = b.pivot() + b.rotation * Vec3::Y * (b.max.y - b.min.y + b.cap_radius);
        !f.boxes.iter().enumerate().any(|(j, other)| {
            j != i && (b.item != 0 || other.group != b.group) && view::entry(f.camera.eye, tip - f.camera.eye, other).is_some()
        })
    }
}

impl Scene {
    pub(crate) fn contains_mark(&self, group: u64, cluster: u64, item: u64) -> bool {
        if self.pose.mode == 0 {
            return false;
        }
        let parent = if self.pose.branch != 0 { self.pose.branch } else { self.pose.target };
        if item != 0 {
            return group == self.pose.target
                && cluster == parent
                && self.spatial().iter().any(|t| (t.group, t.cluster, t.item) == (group, cluster, item));
        }
        let id = if cluster == 0 { group } else { cluster };
        self.branches.iter().any(|b| (b.group, b.id, b.parent) == (group, id, parent))
    }
}
