//! A producer describes continuity. Only the renderer knows which uploads are safe.
use super::*;
use std::ops::Range;

#[derive(Clone, Copy)]
pub enum SceneUpdate<'a> {
    Rebuild,
    /// Same scene, topology, bounds, poses, lights and pass inputs as the
    /// preceding submission. Only these vertices and surface materials can
    /// differ. An empty slice permits a material-only change.
    Fixed(&'a [Range<usize>]),
}

impl Renderer {
    /// Submit the previous frame before updating. Validate the whole edit
    /// before queueing any partial writes. Rebuild on incompatible residency.
    pub fn update(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        mesh: &Mesh,
        sun: crate::Sun,
        change: SceneUpdate<'_>,
    ) {
        if let SceneUpdate::Fixed(ranges) = change {
            if self.accepts_update(mesh, sun, ranges) {
                self.select_surface(SurfaceRequirements::Full);
                for range in ranges {
                    self.write_vertices(q, range.start, &mesh.geometry.vertices[range.clone()]);
                }
                #[cfg(feature = "equipment")]
                self.refresh_materials(d, q, mesh);
                return;
            }
        }
        self.prepare(d, q, e, mesh, sun);
    }

    fn accepts_update(&self, mesh: &Mesh, sun: crate::Sun, ranges: &[Range<usize>]) -> bool {
        let Some(frame) = self.prepared else {
            return false;
        };
        #[cfg(feature = "equipment")]
        if self.surface_start != mesh.assemblies.len() + 1
            || self.contacts.len() != receivers::row_count(mesh)
        {
            return false;
        }
        // Even equal-sized replacements may move material addresses.
        frame.sun == sun
            && self.assemblies.len() == mesh.assemblies.len()
            && self
                .assemblies
                .iter()
                .zip(mesh.assemblies.iter())
                .all(|(old, new)| old.unchanged_placement(new))
            && frame.end as usize == mesh.geometry.indices.len()
            && self.vertex_count == mesh.geometry.vertices.len()
            && (ranges.is_empty() || self.accepts_vertices())
            && ranges
                .iter()
                .all(|r| r.start <= r.end && r.end <= self.vertex_count)
    }
}
