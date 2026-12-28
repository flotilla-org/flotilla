//! A reusable surface owned by one native window. Buffers are borrowed until
//! the next preparation. The host uploads them before queuing the draw.
use super::*;
use prism_overview::surface::chart::RetainedChart;
use std::ffi::c_void;

type Chart = RetainedChart<[f32; 16]>;

#[repr(C)]
pub struct WheelhouseChartMesh {
    pub revision: u64,
    pub vertices: *const f32,
    pub vertex_count: usize,
    pub indices: *const u32,
    pub index_count: usize,
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_chart_free(chart: *mut c_void) {
    if !chart.is_null() {
        drop(Box::from_raw(chart.cast::<Chart>()));
    }
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_chart_prepare(
    slot: *mut *mut c_void,
    frame: *const WheelhouseOverviewFrame,
    projection: *const WheelhouseProjection,
    panels: *mut WheelhousePanel,
    mesh: *mut WheelhouseChartMesh,
) -> u32 {
    pure(ptr::null_mut(), || {
        let (Some(slot), Some(frame), Some(proj), Some(mesh)) = (slot.as_mut(), frame.as_ref(), projection.as_ref(), mesh.as_mut()) else {
            return Ok(0);
        };
        if panels.is_null() || proj.count > frame.group_count.max(frame.cluster_count) {
            return Ok(0);
        }
        if slot.is_null() {
            *slot = Box::into_raw(Box::<Chart>::default()).cast();
        }
        let chart = &mut *slot.cast::<Chart>();
        let b = frame.bounds;
        let atlas = [b.x0 as f32, b.y0 as f32, b.x1 as f32, b.y1 as f32];
        let panels = std::slice::from_raw_parts_mut(panels, proj.count);
        let revision = chart.prepare(proj.sphere, atlas, panels.iter().map(|p| p.bounds), |surface, pose, count, page, atlas| {
            surface.globe(*pose, count, page, atlas);
        });
        for (p, visible) in panels.iter_mut().zip(chart.visibility()) {
            p.visible = visible as u32;
        }
        let chart = chart.chart();
        *mesh = WheelhouseChartMesh {
            revision,
            vertices: chart.vertices.as_ptr().cast(),
            vertex_count: chart.vertices.len(),
            indices: chart.indices.as_ptr(),
            index_count: chart.indices.len(),
        };
        Ok(1)
    })
    .unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_chart_pick(chart: *const c_void, x: f32, y: f32, out: *mut f32) -> usize {
    if out.is_null() {
        return NONE;
    }
    let Some((i, at)) = chart.cast::<Chart>().as_ref().and_then(|c| c.chart().pick([x, y])) else { return NONE };
    out.cast::<[f32; 2]>().write(at);
    i
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_chart_project(chart: *const c_void, index: usize, x: f32, y: f32, out: *mut f32) -> u32 {
    if out.is_null() {
        return 0;
    }
    let Some(at) = chart.cast::<Chart>().as_ref().and_then(|c| c.chart().project(index, [x, y])) else { return 0 };
    out.cast::<[f32; 2]>().write(at);
    1
}

/// Writes a column-major local-to-clip transform to sixteen floats on success.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_chart_mount(chart: *const c_void, index: usize, x: f32, y: f32, out: *mut f32) -> u32 {
    if out.is_null() {
        return 0;
    }
    let Some(transform) = chart.cast::<Chart>().as_ref().and_then(|c| c.chart().mount(index, [x, y])) else { return 0 };
    out.cast::<[f32; 16]>().write(transform);
    1
}

/// Project an atlas region into normalized window content coordinates.
/// Returns zero if no point in the region could be picked on this page.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_chart_target(
    chart: *const c_void,
    index: usize,
    rect: WheelhouseOverviewRect,
    target: *mut WheelhouseOverviewRect,
) -> u32 {
    let (Some(chart), Some(target)) = (chart.cast::<Chart>().as_ref(), target.as_mut()) else { return 0 };
    let area = [rect.x0 as f32, rect.y0 as f32, rect.x1 as f32, rect.y1 as f32];
    let Some([x0, y0, x1, y1]) = chart.chart().region(index, area, true) else { return 0 };
    *target = WheelhouseOverviewRect { x0: x0.into(), y0: y0.into(), x1: x1.into(), y1: y1.into() };
    1
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_chart_regions(
    chart: *const c_void,
    frame: *const WheelhouseOverviewFrame,
    projection: *const WheelhouseProjection,
    flags: *mut u8,
    targets: *mut WheelhouseOverviewRect,
    capacity: usize,
) -> u32 {
    pure(ptr::null_mut(), || {
        let (Some(chart), Some(owned), Some(proj)) =
            (chart.cast::<Chart>().as_ref(), frame.cast::<Owned<WheelhouseOverviewFrame, FrameKeep>>().as_ref(), projection.as_ref())
        else {
            return Ok(0);
        };
        let chart = chart.chart();
        let (tiles, _, _, clusters) = &owned.keep;
        if capacity < tiles.len() {
            return Ok(0);
        }
        let b = owned.value.bounds;
        let pad = (b.x1 - b.x0).max(b.y1 - b.y0) / f64::from(WHEELHOUSE_PANEL_ATLAS_EDGE);
        for (i, t) in tiles.iter().enumerate() {
            let index = projection::panel_index(proj, clusters, t);
            let r = t.rect;
            if !flags.is_null() {
                let area = [(r.x0 - pad) as f32, (r.y0 - pad) as f32, (r.x1 + pad) as f32, (r.y1 + pad) as f32];
                flags.add(i).write((t.view == WHEELHOUSE_ITEM_VIEW_LIVE_PREVIEW && chart.region(index, area, false).is_some()) as u8);
            }
            if !targets.is_null() {
                let area = [r.x0 as f32, r.y0 as f32, r.x1 as f32, r.y1 as f32];
                let [x0, y0, x1, y1] = chart.region(index, area, true).unwrap_or_default();
                targets.add(i).write(WheelhouseOverviewRect { x0: x0.into(), y0: y0.into(), x1: x1.into(), y1: y1.into() });
            }
        }
        Ok(1)
    })
    .unwrap_or(0)
}
