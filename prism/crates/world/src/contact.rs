//! Arbitrary horizontal contact patches. All lengths are in the panel's local millimetres.
use crate::material::{PANEL, PLATE};
use crate::{Mesh, PanelContacts};
use glam::Vec3;
use prism_core::instances::InstanceId;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

// Lifetime metadata is deliberately absent from mesh content equality.
#[derive(Default, Debug)]
pub(super) struct MaterialGeneration(u64);

impl PartialEq for MaterialGeneration {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// A retained prefix survives appends and moves of the mesh. Any rewind,
/// clear or replacement of its material storage invalidates the entire build.
#[derive(Clone)]
pub struct MaterialPrefix {
    generation: u64,
    end: GeometryMark,
}

impl Mesh {
    pub fn retain_material_prefix(&mut self) -> MaterialPrefix {
        if self.material_generation.0 == 0 {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            self.material_generation.0 = NEXT
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
                .expect("material generation exhausted");
        }
        MaterialPrefix {
            generation: self.material_generation.0,
            end: self.geometry_mark(),
        }
    }

    /// Direct in-place edits to public vertex/index data remain caller-owned.
    pub fn contains_material_prefix(&self, prefix: &MaterialPrefix) -> bool {
        self.material_generation.0 == prefix.generation
            && self.geometry.vertices.len() >= prefix.end.vertices
            && self.geometry.indices.len() >= prefix.end.indices
            && self.surface_contacts.len() >= prefix.end.contacts
    }
}

/// Copy-on-write material rows for one occurrence of immutable geometry.
/// The table can outlive the mount. An independently built mesh with the
/// same number of rows is not a compatible source.
#[derive(Clone, Debug, PartialEq)]
pub struct MaterialTable {
    generation: u64,
    rows: Arc<[PanelContacts]>,
}

impl MaterialTable {
    /// Move a caster in a fixed-size local contact table. The plate address
    /// stays in its original vertices, including in snapshots held elsewhere.
    pub fn set_footprint(&mut self, surface: Surface, index: usize, caster: Footprint) {
        assert_eq!(self.generation, surface.generation, "foreign surface");
        assert!(index < surface.count);
        let rows = Arc::make_mut(&mut self.rows);
        let words: &mut [[f32; 4]] = bytemuck::cast_slice_mut(&mut rows[surface.start..]);
        words[1 + index * 2] = caster.bounds;
        words[2 + index * 2][0] = caster.height;
    }

    pub fn set_panel_palette(&mut self, range: Palette, colors: &[[f32; 4]]) {
        assert_eq!(self.generation, range.generation, "foreign palette");
        range.write(Arc::make_mut(&mut self.rows), colors);
    }

    fn matches(&self, source: &Mesh) -> bool {
        self.generation == source.material_generation.0
            && self.rows.len() == source.surface_contacts.len()
    }
}

impl Mesh {
    /// Freeze the current material addressing after the last geometry append.
    pub fn material_table(&mut self) -> MaterialTable {
        MaterialTable {
            generation: self.retain_material_prefix().generation,
            rows: Arc::from(self.surface_contacts.as_slice()),
        }
    }

    /// Attach to one live occurrence. Unrelated instances of the same mesh
    /// keep their own tables. None restores the source's authored colours.
    pub fn set_mounted_materials(&mut self, id: InstanceId, table: Option<&MaterialTable>) -> bool {
        let Some(mount) = self.assemblies.get(id) else {
            return false;
        };
        if let Some(table) = table {
            if !table.matches(&mount.source) {
                return false;
            }
            if self.mounted_materials.len() >= self.assemblies.len() {
                self.mounted_materials
                    .retain(|key, _| self.assemblies.get(*key).is_some());
            }
            self.mounted_materials.insert(id, table.clone());
        } else {
            self.mounted_materials.remove(&id);
        }
        true
    }

    pub(crate) fn mounted_rows<'a>(
        &'a self,
        id: InstanceId,
        source: &'a Mesh,
    ) -> &'a [PanelContacts] {
        match self.mounted_materials.get(&id) {
            Some(table) if table.matches(source) => &table.rows,
            _ => &source.surface_contacts,
        }
    }
}

/// Only valid in the mesh and generation which allocated it.
#[derive(Clone, Copy)]
pub struct Surface {
    generation: u64,
    start: usize,
    count: usize,
}

/// The renderer owns the shader encoding. Authors specify optical intent.
#[derive(Clone, Copy)]
pub enum Finish {
    Paint(Vec3),
    Alloy(Vec3),
    Lamp { color: Vec3, power: f32 },
    Plate(Surface),
    Indexed(Swatch),
}

/// A prefix of the plain indexed geometry and its local contact storage.
/// Rewind only in the same build, before appending other contributors.
#[derive(Clone, Copy, Default)]
pub struct GeometryMark {
    vertices: usize,
    indices: usize,
    contacts: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Footprint {
    bounds: [f32; 4],
    height: f32,
}

impl Footprint {
    pub fn rect([x, z]: [f32; 2], [w, d]: [f32; 2], height: f32) -> Self {
        assert!(
            x.is_finite()
                && z.is_finite()
                && [w, d, height].iter().all(|v| v.is_finite() && *v > 0.)
        );
        Self {
            bounds: [x, z, w, d],
            height,
        }
    }
}

// One contiguous tail after the legacy table on binding 5. The header and
// pairs of vectors are addressed relative to the tail, independent of draw order.
pub(crate) const WORDS: usize = size_of::<PanelContacts>() / size_of::<[f32; 4]>();
const _: () = assert!(WORDS == 12);

impl Mesh {
    /// Return the material parameter for the receiving face of this mesh.
    pub fn contact_surface(&mut self, controls: &[Footprint]) -> Surface {
        let start = self.surface_contacts.len();
        let len = (1 + 2 * controls.len()).div_ceil(WORDS);
        assert!((start + len) * WORDS < 1 << 24);
        self.surface_contacts
            .resize(start + len, PanelContacts::default());
        let words: &mut [[f32; 4]] = bytemuck::cast_slice_mut(&mut self.surface_contacts[start..]);
        words[0][0] = controls.len() as f32;
        for (pair, control) in words[1..].as_chunks_mut::<2>().0.iter_mut().zip(controls) {
            pair[0] = control.bounds;
            pair[1][0] = control.height;
        }
        Surface {
            generation: self.retain_material_prefix().generation,
            start,
            count: controls.len(),
        }
    }

    pub fn panel_vertex(
        &mut self,
        position: Vec3,
        normal: Vec3,
        local_mm: Vec3,
        finish: Finish,
    ) -> u32 {
        let (color, power, tag) = match finish {
            Finish::Paint(rgb) => (rgb, 0., PANEL),
            Finish::Alloy(rgb) => (rgb, 0., PANEL + 0.8),
            Finish::Lamp { color, power } => (color, power, PANEL),
            Finish::Indexed(Swatch(index)) => (Vec3::splat(-1.), index as f32, PANEL),
            Finish::Plate(surface) => (local_mm, -((surface.start * WORDS + 1) as f32), PLATE),
        };
        self.vertex(position, normal, color, 0.55, power, tag)
    }

    pub fn geometry_mark(&self) -> GeometryMark {
        GeometryMark {
            vertices: self.geometry.vertices.len(),
            indices: self.geometry.indices.len(),
            contacts: self.surface_contacts.len(),
        }
    }
    pub fn rewind_geometry(&mut self, mark: GeometryMark) {
        self.material_generation = MaterialGeneration::default();
        self.geometry.vertices.truncate(mark.vertices);
        self.geometry.indices.truncate(mark.indices);
        self.surface_contacts.truncate(mark.contacts);
    }

    pub fn clear_contact_surfaces(&mut self) {
        self.material_generation = MaterialGeneration::default();
        self.mounted_materials.clear();
        self.surface_contacts.clear()
    }

    pub fn copy_contact_surfaces_from(&mut self, source: &Self) {
        self.material_generation = MaterialGeneration::default();
        self.mounted_materials.clone_from(&source.mounted_materials);
        self.surface_contacts.clone_from(&source.surface_contacts);
    }
}

/// A local range in this mesh's material storage. Rebuild on topology change.
#[derive(Clone, Copy)]
pub struct Palette {
    generation: u64,
    start: usize,
    count: usize,
}

impl Palette {
    fn write(self, rows: &mut [PanelContacts], colors: &[[f32; 4]]) {
        assert_eq!(self.count, colors.len());
        let words: &mut [[f32; 4]] = bytemuck::cast_slice_mut(&mut rows[self.start..]);
        words[..self.count].copy_from_slice(colors);
    }

    pub fn finish(self, index: usize) -> Finish {
        assert!(index < self.count);
        Finish::Indexed(Swatch(self.start * WORDS + index))
    }
}

#[derive(Clone, Copy)]
pub struct Swatch(usize);

impl Mesh {
    /// Keep a plate's independently editable colours contiguous. One linear RGB
    /// and emissive gain per entry. Row alignment isolates contact writes.
    pub fn panel_palette(&mut self, colors: &[[f32; 4]]) -> Palette {
        let start = self.surface_contacts.len();
        let count = colors.len();
        let end = start + count.div_ceil(WORDS);
        assert!(end * WORDS < 1 << 24);
        self.surface_contacts.resize(end, PanelContacts::default());
        let range = Palette {
            generation: self.retain_material_prefix().generation,
            start,
            count,
        };
        self.set_panel_palette(range, colors);
        range
    }

    pub fn set_panel_palette(&mut self, range: Palette, colors: &[[f32; 4]]) {
        assert_eq!(
            self.material_generation.0, range.generation,
            "foreign palette"
        );
        range.write(&mut self.surface_contacts, colors);
    }
}
