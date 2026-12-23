//! Slot zero belongs to the world. Other slots follow the current draw order.
//! Cache the last bytes enqueued on this renderer, independently of cameras.
use super::{buffer, Mesh};
use crate::PanelContacts;
use wgpu::{Buffer, Device, Queue};

const STRIDE: usize = size_of::<PanelContacts>();

// Local addresses start at zero in each mesh. Pack the root first, then
// each mounted source in placement order. Parts carries the corresponding
// offsets so a reorder never invalidates resident vertex buffers.
pub(super) fn row_count(mesh: &Mesh) -> usize {
    let local = mesh.surface_contacts.len()
        + mesh
            .assemblies
            .iter()
            .map(|m| m.source.surface_contacts.len())
            .sum::<usize>();
    assert!(local * crate::contact::WORDS < 1 << 24);
    1 + mesh.assemblies.len() + local
}

pub(super) fn refresh(cache: &mut Vec<PanelContacts>, mesh: &Mesh) -> std::ops::Range<usize> {
    let len = row_count(mesh);
    let mut first = len;
    let mut end = 0;
    cache.truncate(len);
    let rows = std::iter::once(&mesh.panel_contacts)
        .chain(mesh.assemblies.iter().map(|m| &m.contacts))
        .chain(&mesh.surface_contacts)
        .chain(
            mesh.assemblies
                .entries()
                .flat_map(|(id, m)| mesh.mounted_rows(id, &m.source)),
        );
    for (index, row) in rows.enumerate() {
        if let Some(old) = cache.get_mut(index) {
            if bytemuck::bytes_of(old) == bytemuck::bytes_of(row) {
                continue;
            }
            *old = *row;
        } else {
            cache.push(*row);
        }
        first = first.min(index);
        end = index + 1;
    }
    // One contiguous write even for scattered changes. A removed suffix
    // becomes unreachable and must be uploaded again on regrowth.
    first.min(end)..end
}

/// Return whether bindings changed and how many bytes were queued.
pub(super) fn update(
    d: &Device,
    q: &Queue,
    dst: &mut Buffer,
    cache: &mut Vec<PanelContacts>,
    mesh: &Mesh,
) -> (bool, usize) {
    let mut span = refresh(cache, mesh);
    let size = cache.len() * STRIDE;
    let grow = size as u64 > dst.size();
    if grow {
        *dst = buffer(d, size.next_power_of_two() as u64, dst.usage());
        span = 0..cache.len();
    }
    let offset = span.start * STRIDE;
    let bytes = bytemuck::cast_slice(&cache[span]);
    if !bytes.is_empty() {
        q.write_buffer(dst, offset as u64, bytes);
    }
    (grow, bytes.len())
}
