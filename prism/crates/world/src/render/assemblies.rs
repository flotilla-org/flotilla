//! One immutable upload per source, one writable palette per simultaneous pose.
use super::*;
use std::sync::Arc;

impl Resident {
    fn fork(&self, device: &Device) -> Self {
        Self {
            fixed_on_circuit: self.fixed_on_circuit,
            water: self.water,
            controls: self.controls.as_ref().map(|controls| controls.fork(device)),
            bounds: self.bounds,
            source: self.source.clone(),
            vertices: self.vertices.clone(),
            indices: self.indices.clone(),
        }
    }
}

pub(super) struct Mounted {
    #[cfg(feature = "opaque-terrain")]
    pub(super) terrain: bool,
    model: Resident,
    origin: Vec3,
    bounds: Bounds,
}

impl Mounted {
    pub(super) fn uses_water(&self) -> bool {
        self.model.water
    }

    pub(super) fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        slot: u32,
        bend: crate::Bend,
        clip: Option<glam::Mat4>,
        water: WaterPass,
        resolved: bool,
    ) {
        let fixed = bend.is_straight() || (bend.route.is_some() && self.model.fixed_on_circuit);
        if !self
            .bounds
            .visible(self.origin, clip.filter(|_| fixed), water)
        {
            return;
        }
        let range = slot..slot + 1;
        // An articulated model may have no stationary triangles.
        if !self.model.source.indices.is_empty() {
            pass.set_vertex_buffer(0, self.model.vertices.slice(..));
            pass.set_index_buffer(self.model.indices.slice(..), IndexFormat::Uint32);
            let end = self.model.source.indices.len() as u32;
            if resolved {
                let proxy = &self.model.source.discs.proxy;
                pass.draw_indexed(0..proxy.start, 0, range.clone());
                pass.draw_indexed(proxy.end..end, 0, range.clone());
            } else {
                pass.draw_indexed(0..end, 0, range.clone());
            }
        }
        if let Some(controls) = &self.model.controls {
            controls.draw(pass, range);
        }
    }
}

impl Renderer {
    pub(super) fn prepare_assemblies(
        &mut self,
        d: &Device,
        q: &Queue,
        e: &mut CommandEncoder,
        mesh: &Mesh,
    ) {
        for (i, pose) in mesh.assemblies.iter().enumerate() {
            // Common case is already ordered. Reuse an unused slot after a
            // reorder, including for repeated instances of the same source.
            let matches = |m: &Mounted| Arc::ptr_eq(&m.model.source, &pose.source);
            if let Some(next) = self.assemblies[i..].iter().position(matches) {
                if next != 0 {
                    self.assemblies.swap(i, i + next);
                }
            } else {
                let model = self.assemblies[..i]
                    .iter()
                    .find(|m| matches(m))
                    .map(|m| &m.model)
                    .or_else(|| {
                        self.resident
                            .as_ref()
                            .filter(|r| Arc::ptr_eq(&r.source, &pose.source))
                    })
                    .map_or_else(
                        || {
                            Resident::upload(
                                d,
                                &pose.source,
                                self.trace_geometry,
                                self.single_device_models,
                            )
                        },
                        |r| r.fork(d),
                    );
                self.assemblies.insert(
                    i,
                    Mounted {
                        #[cfg(feature = "opaque-terrain")]
                        terrain: model.controls.is_none() && pose.source.opaque_terrain(),
                        bounds: model.bounds,
                        model,
                        origin: pose.translation,
                    },
                );
            }
            let mounted = &mut self.assemblies[i];
            mounted.origin = pose.translation;
            mounted.bounds = mounted.model.bounds;
            if let Some(controls) = &mounted.model.controls {
                mounted.bounds = controls.prepare(q, e, &pose.palette, mounted.bounds);
            }
        }
        self.assemblies.truncate(mesh.assemblies.len());
    }
}
