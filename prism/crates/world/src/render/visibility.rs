//! Optional indices for a resident model. Reuse the original vertex buffers
//! so both passes see the same pose, material and lighting updates.
use super::{detail, selection::Selection, Mesh, Vertex};
use wgpu::{util::DeviceExt, Buffer, BufferUsages, Device};

#[derive(Default)]
pub(super) struct Visibility {
    pub shell: Option<Buffer>,
    pub controls: Option<Buffer>,
    pub selection: Option<Selection>,
}

impl Visibility {
    pub fn upload(device: &Device, mesh: &Mesh) -> Self {
        let mode = std::env::var("ORBIT_PRISM_GEOMETRY").unwrap_or_default();
        let mut result = Self::default();
        let parts = mesh.articulation.as_deref();
        if mode == "shared" {
            result.selection = parts.map(Selection::new).map(Selection::shared);
        } else if matches!(
            mode.as_str(),
            "adaptive" | "coalesced" | "both" | "exact-both"
        ) {
            result.selection = parts.map(Selection::new);
            if mode == "coalesced" {
                result.selection = result.selection.map(Selection::coalesce);
            }
        }
        let limit = match mode.as_str() {
            "exact" | "exact-both" => 0.,
            "reflection" | "both" => 0.001,
            _ => return result,
        };
        let compact = |vertices: &[Vertex], indices: &[u32], joints: Option<&[u32]>| {
            let reduced = detail::reduce_with_limit(vertices, indices, joints, limit);
            if reduced.len() >= indices.len() || reduced.is_empty() {
                return None;
            }
            Some(
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("Reflection triangles"),
                    usage: BufferUsages::INDEX,
                    contents: bytemuck::cast_slice(&reduced),
                }),
            )
        };
        result.shell = compact(&mesh.vertices, &mesh.indices, None);
        if let Some(a) = parts {
            result.controls = compact(&a.vertices, &a.indices, Some(&a.joints));
        }
        result
    }
}
