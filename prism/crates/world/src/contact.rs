//! Arbitrary horizontal contact patches. All lengths are in the panel's local millimetres.
use crate::material::{PANEL, PLATE};
use crate::{Mesh, PanelContacts};
use glam::Vec3;
use std::sync::atomic::{AtomicU64, Ordering};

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
            && self.vertices.len() >= prefix.end.vertices
            && self.indices.len() >= prefix.end.indices
            && self.surface_contacts.len() >= prefix.end.contacts
    }
}

/// Only valid in the mesh and generation which allocated it.
#[derive(Clone, Copy)]
pub struct Surface(f32);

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
        Surface(-((start * WORDS + 1) as f32))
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
            Finish::Plate(surface) => (local_mm, surface.0, PLATE),
        };
        self.vertex(position, normal, color, 0.55, power, tag)
    }

    pub fn geometry_mark(&self) -> GeometryMark {
        GeometryMark {
            vertices: self.vertices.len(),
            indices: self.indices.len(),
            contacts: self.surface_contacts.len(),
        }
    }
    pub fn rewind_geometry(&mut self, mark: GeometryMark) {
        self.material_generation = MaterialGeneration::default();
        self.vertices.truncate(mark.vertices);
        self.indices.truncate(mark.indices);
        self.surface_contacts.truncate(mark.contacts);
    }

    pub fn clear_contact_surfaces(&mut self) {
        self.material_generation = MaterialGeneration::default();
        self.surface_contacts.clear()
    }

    pub fn copy_contact_surfaces_from(&mut self, source: &Self) {
        self.material_generation = MaterialGeneration::default();
        self.surface_contacts.clone_from(&source.surface_contacts);
    }
}

/// A local range in this mesh's material storage. Rebuild on topology change.
#[derive(Clone, Copy)]
pub struct Palette {
    start: usize,
    count: usize,
}

impl Palette {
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
        let range = Palette { start, count };
        self.set_panel_palette(range, colors);
        range
    }

    pub fn set_panel_palette(&mut self, range: Palette, colors: &[[f32; 4]]) {
        assert_eq!(range.count, colors.len());
        let words: &mut [[f32; 4]] =
            bytemuck::cast_slice_mut(&mut self.surface_contacts[range.start..]);
        words[..range.count].copy_from_slice(colors);
    }
}
