//! Overview host input and focus. See docs/design/overview-rust.md.
use super::*;
use std::sync::OnceLock;
use wheelhouse_core::overview::{
    navigation::{directional_focus, SpatialPick, SpatialPose},
    spatial::Destination,
};

/// Native label budget and identity. Scene records remain in Rust.
#[repr(C)]
pub struct WheelhouseSpatialInputs {
    pub tile_count: usize,
    pub branch_count: usize,
    pub revision: u64,
}

/// Prepare the portable navigation view with a flat Z axis.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_navigation_prepare(h: *mut WheelhouseCore, out: *mut WheelhouseSpatialInputs) -> u32 {
    wheelhouse_spatial_prepare(h, 0, out)
}

/// Refresh the per-window scene after overview update. Enable depth for a bound Z axis.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_prepare(h: *mut WheelhouseCore, depth: u32, out: *mut WheelhouseSpatialInputs) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        let out = out.as_mut().ok_or("null spatial inputs")?;
        let inputs = &mut h.spatial_inputs;
        inputs.refresh_with_depth(&h.overview, depth != 0);
        *out = WheelhouseSpatialInputs {
            tile_count: inputs.tiles().len(),
            branch_count: inputs.branches().len(),
            revision: h.overview.content_version(),
        };
        Ok(1)
    })
    .unwrap_or(0)
}

/// A resolved spatial click. At most one of branch and item is set.
/// Both zero means enter the top-level group.
#[repr(C)]
#[derive(Default)]
pub struct WheelhouseDestination {
    pub branch: u64,
    pub item: u64,
}

/// Resolve the displayed occurrence at the prepared revision. Inspect leaves the path unchanged.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_activate(
    h: *mut WheelhouseCore,
    revision: u64,
    inspect: u32,
    group: u64,
    cluster: u64,
    item: u64,
    out: *mut WheelhouseDestination,
) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        if revision != h.overview.content_version() || !h.navigation.matches_revision(revision) {
            return Ok(0);
        }
        let out = out.as_mut().ok_or("null destination")?;
        let Some(destination) = h.navigation.activate(&h.spatial_inputs, group, cluster, item, inspect != 0) else {
            return Ok(0);
        };
        *out = match destination {
            Destination::Group(_) => WheelhouseDestination::default(),
            Destination::Branch(branch) => WheelhouseDestination { branch, item: 0 },
            Destination::Item(item) => WheelhouseDestination { branch: 0, item },
        };
        Ok(1)
    })
    .unwrap_or(0)
}

/// Advance after refreshing this window's spatial inputs. Returns 2 while animating.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_camera(
    h: *mut WheelhouseCore,
    mode: u32,
    group: u64,
    now_ms: f64,
    motion: u32,
    out: *mut SpatialPose,
) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        let out = out.as_mut().ok_or("null pose")?;
        if !now_ms.is_finite() || mode == 0 || h.spatial_inputs.revision() != Some(h.overview.content_version()) {
            return Ok(0);
        }
        h.navigation.advance(&h.spatial_inputs, h.overview.content_version(), mode, (group != 0).then_some(group), now_ms, motion != 0);
        *out = h.navigation.pose();
        Ok(1 + u32::from(h.navigation.moving()))
    })
    .unwrap_or(0)
}

/// Return the new pose after moving up one branch. Zero means already at the root.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_up(h: *mut WheelhouseCore, out: *mut SpatialPose) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        let out = out.as_mut().ok_or("null pose")?;
        if !h.navigation.up() {
            return Ok(0);
        }
        *out = h.navigation.pose();
        Ok(1)
    })
    .unwrap_or(0)
}

/// Cancel a gesture and clear the path when leaving the view.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_reset(h: *mut WheelhouseCore) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        h.navigation.reset();
        Ok(1)
    })
    .unwrap_or(0)
}

/// Multiply the lens zoom by a positive finite factor.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_zoom(h: *mut WheelhouseCore, factor: f32) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        h.navigation.zoom(factor);
        Ok(1)
    })
    .unwrap_or(0)
}

fn trace_pick(edge: &str, pick: SpatialPick) {
    static TRACE: OnceLock<bool> = OnceLock::new();
    if *TRACE.get_or_init(|| std::env::var_os("WHEELHOUSE_PRISM_TRACE").is_some()) {
        eprintln!("Spatial {edge} generation={} group={} cluster={} item={}", pick.generation, pick.group, pick.cluster, pick.item);
    }
}

/// Begin a gesture on the displayed occurrence. A zero generation starts an empty drag.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_begin_pick(h: *mut WheelhouseCore, pick: SpatialPick) -> u32 {
    trace_pick("press", pick);
    run(h, std::ptr::null_mut(), |h| {
        h.navigation.press((pick.generation != 0).then_some(pick));
        Ok(1)
    })
    .unwrap_or(0)
}

/// Drag by a cumulative displacement in viewport units. A drag cancels click activation.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_drag(h: *mut WheelhouseCore, x: f32, y: f32, width: f32, height: f32) -> u32 {
    run(h, std::ptr::null_mut(), |h| Ok(u32::from(h.navigation.drag([x, y], [width, height])))).unwrap_or(0)
}

/// Return one for a click on the original occurrence in the same producer generation.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_finish_pick(h: *mut WheelhouseCore, pick: SpatialPick) -> u32 {
    trace_pick("release", pick);
    run(h, std::ptr::null_mut(), |h| Ok(u32::from(h.navigation.release((pick.generation != 0).then_some(pick))))).unwrap_or(0)
}

/// A window's keyboard focus. Indexes are only valid for a single draw.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct WheelhouseOverviewCursor {
    pub group: u64,
    pub cluster: u64,
    pub item: u64,
    pub active: u32,
}

/// Resolve or step a cursor using clipped tile rectangles in viewport units.
/// A zero direction only reconciles the previous occurrence. Missing targets
/// clear focus, so Return cannot activate the replacement at an old index.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_focus(
    frame: *const WheelhouseOverviewFrame,
    targets: *const WheelhouseOverviewRect,
    count: usize,
    cursor: *mut WheelhouseOverviewCursor,
    aspect: f64,
    dx: i32,
    dy: i32,
) -> usize {
    let Some(owned) = frame.cast::<Owned<WheelhouseOverviewFrame, FrameKeep>>().as_ref() else { return NONE };
    let Some(cursor) = cursor.as_mut() else { return NONE };
    let (tiles, groups, _, clusters) = &owned.keep;
    if count != tiles.len() || targets.is_null() {
        *cursor = Default::default();
        return NONE;
    }
    let key = |i: usize| {
        let t = &tiles[i];
        let group = groups.get(t.group).map_or(u64::MAX, |g| g.group_id);
        let cluster = clusters
            .get(clusters.partition_point(|c| c.group < t.group).saturating_add(t.cluster))
            .filter(|c| c.group == t.group && c.cluster == t.cluster)
            .map_or(u64::MAX, |c| c.cluster_id);
        WheelhouseOverviewCursor { group, cluster, item: t.item_id, active: 1 }
    };
    let bounds = std::slice::from_raw_parts(targets, count);
    resolve_focus(bounds, cursor, aspect, [dx, dy], key, |i| tiles[i].current != 0)
}

/// Navigate displayed labels or group marks. Both borrowed arrays hold
/// count entries in the same order. No entry is implicitly selected.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_mark_focus(
    keys: *const WheelhouseOverviewCursor,
    targets: *const WheelhouseOverviewRect,
    count: usize,
    cursor: *mut WheelhouseOverviewCursor,
    aspect: f64,
    dx: i32,
    dy: i32,
) -> usize {
    let Some(cursor) = cursor.as_mut() else { return NONE };
    if keys.is_null() || targets.is_null() || count == 0 {
        *cursor = Default::default();
        return NONE;
    }
    let keys = std::slice::from_raw_parts(keys, count);
    let bounds = std::slice::from_raw_parts(targets, count);
    resolve_focus(bounds, cursor, aspect, [dx, dy], |i| WheelhouseOverviewCursor { active: 1, ..keys[i] }, |_| false)
}

fn resolve_focus(
    bounds: &[WheelhouseOverviewRect],
    cursor: &mut WheelhouseOverviewCursor,
    aspect: f64,
    [dx, dy]: [i32; 2],
    key: impl Fn(usize) -> WheelhouseOverviewCursor,
    is_current: impl Fn(usize) -> bool,
) -> usize {
    if !aspect.is_finite() || aspect <= 0. || dx.unsigned_abs().saturating_add(dy.unsigned_abs()) > 1 {
        *cursor = Default::default();
        return NONE;
    }
    let visible = bounds.iter().enumerate().filter_map(|(i, r)| {
        (r.x0 >= 0. && r.y0 >= 0. && r.x1 <= 1. && r.y1 <= 1. && r.x1 > r.x0 && r.y1 > r.y0)
            .then_some((i, [(r.x0 + r.x1) * aspect * 0.5, (r.y0 + r.y1) * 0.5]))
    });
    let previous = visible.clone().find(|(i, _)| cursor.active != 0 && key(*i) == *cursor);
    let result = if dx == 0 && dy == 0 {
        previous.map(|(i, _)| i)
    } else {
        let current = previous.or_else(|| visible.clone().find(|(i, _)| is_current(*i)));
        if let Some((i, p)) = current {
            directional_focus(p, [dx, dy], visible).or(Some(i))
        } else {
            let distance = |[x, y]: [f64; 2]| (x - aspect * 0.5).powi(2) + (y - 0.5).powi(2);
            visible.min_by(|a, b| distance(a.1).total_cmp(&distance(b.1))).map(|(i, _)| i)
        }
    };
    *cursor = result.map(key).unwrap_or_default();
    result.unwrap_or(NONE)
}
