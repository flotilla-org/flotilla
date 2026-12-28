//! Host texture submission, panel projection and picking. See docs/design/overview-rust.md.
#[cfg(feature = "prism")]
use super::*;

pub const WHEELHOUSE_MOTION_STATIC: u32 = 0;
pub const WHEELHOUSE_MOTION_CPU: u32 = 1;
pub const WHEELHOUSE_MOTION_RESIDENT: u32 = 2;

/// Create one window's renderer. The wake callback must stay valid until the
/// worker exits and may run off the UI thread. Release with wh_prism_free.
#[cfg(all(target_os = "macos", feature = "prism"))]
#[no_mangle]
pub extern "C" fn wheelhouse_spatial_open(pooled: u32, models: u32, motion: u32, wake: extern "C" fn()) -> *mut std::ffi::c_void {
    use prism_overview::metal::{Layer, Metal};
    use prism_overview::{LayerOptions, MotionProvider};
    let options = LayerOptions { pooled: pooled != 0, models: models != 0 };
    let layer = if std::env::var_os("WH_WORLD_SCENE").as_deref() == Some(std::ffi::OsStr::new("1")) {
        use prism_overview::ObserverGroup;
        use std::sync::{Arc, Mutex, Weak};
        // Only open windows own the cache. A new session starts empty.
        static OBSERVERS: Mutex<Weak<ObserverGroup>> = Mutex::new(Weak::new());
        let group = {
            let mut last = OBSERVERS.lock().unwrap_or_else(|poison| poison.into_inner());
            last.upgrade().unwrap_or_else(|| {
                let group = Arc::new(ObserverGroup::default());
                *last = Arc::downgrade(&group);
                group
            })
        };
        Layer::observe(Metal, options, Some(wake), group)
    } else {
        Layer::open(Metal, options, Some(wake))
    };
    let Some(mut layer) = layer else { return std::ptr::null_mut() };
    let motion = match motion {
        WHEELHOUSE_MOTION_CPU => MotionProvider::Cpu,
        WHEELHOUSE_MOTION_RESIDENT => MotionProvider::Resident,
        _ => MotionProvider::Static,
    };
    layer.replace_motion(layer.requested_motion().0, motion);
    Box::into_raw(Box::new(layer)).cast()
}

/// Revision and branch of the retained image, independent of presentation time.
#[repr(C)]
pub struct WheelhouseSpatialProgress {
    pub requested: u64,
    pub shown: u64,
    pub branch: u64,
}

/// Submit through the optional macOS Prism worker. The caller retains any
/// returned Metal texture before the next call. A null texture output stages
/// the desired view without submitting or collecting a worker image. Call
/// again with an output when admitted. Progress is optional and valid on
/// success. A negative result requests fallback.
#[cfg(all(target_os = "macos", feature = "prism"))]
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_render(
    h: *mut WheelhouseCore,
    layer: *mut std::ffi::c_void,
    width: u32,
    height: u32,
    texture: *mut *const std::ffi::c_void,
    progress: *mut WheelhouseSpatialProgress,
) -> i32 {
    use prism_overview::metal::Layer;
    run(h, std::ptr::null_mut(), |h| {
        let layer = layer.cast::<Layer>().as_mut().ok_or("null layer")?;
        let texture = texture.as_mut();
        let revision = h.overview.content_version();
        if !h.navigation.matches_revision(revision) || h.spatial_inputs.revision() != Some(revision) {
            return Ok(-1);
        }
        let result = layer.submit_to(&h.spatial_inputs, [width, height], texture, h.navigation.sample(), revision);
        if !progress.is_null() {
            let (requested, shown, branch) = layer.spatial_progress();
            progress.write(WheelhouseSpatialProgress { requested, shown, branch });
        }
        Ok(result as i32)
    })
    .unwrap_or(-1)
}

/// Render the flat atlas from the original allocation returned by
/// wheelhouse_overview_frame. Do not pass a copy or a freed frame.
/// The caller owns the layer exclusively and retains any returned texture
/// before the next submission. -2 skips an unsupported frame without
/// disabling the worker. Counts are live, card and closed, in that order.
#[cfg(all(target_os = "macos", feature = "prism"))]
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_flat_render(
    h: *mut WheelhouseCore,
    layer: *mut std::ffi::c_void,
    frame: *const WheelhouseOverviewFrame,
    texture: *mut *const std::ffi::c_void,
    counts: *mut usize,
) -> i32 {
    use prism_overview::{metal::Layer, FlatTile as Tile, MAX};
    run(h, std::ptr::null_mut(), |h| {
        let layer = layer.cast::<Layer>().as_mut().ok_or("null layer")?;
        let texture = texture.as_mut().ok_or("null texture")?;
        let counts = counts.cast::<[usize; 3]>().as_mut().ok_or("null counters")?;
        // give() stores the immutable backing vectors after the public frame.
        let owned = frame.cast::<Owned<WheelhouseOverviewFrame, FrameKeep>>().as_ref().ok_or("null frame")?;
        let (tiles, groups, _, clusters) = &owned.keep;
        let bounds = owned.value.bounds;
        let (w, height) = (bounds.x1 - bounds.x0, bounds.y1 - bounds.y0);
        if owned.value.content_version != h.overview.content_version()
            || !(w > 0.0 && height > 0.0)
            || tiles.len() > MAX
            || groups.len() > MAX
            || clusters.len() > MAX
        {
            return Ok(-2);
        }
        let rect = |r: WheelhouseOverviewRect| {
            [
                ((r.x0 - bounds.x0) / w) as f32,
                ((r.y0 - bounds.y0) / height) as f32,
                ((r.x1 - bounds.x0) / w) as f32,
                ((r.y1 - bounds.y0) / height) as f32,
            ]
        };
        let mut first = [0; MAX];
        let mut parts = [Tile::default(); MAX];
        let mut n = tiles.len();
        for (i, c) in clusters.iter().enumerate() {
            let Some(group) = groups.get(c.group) else { return Ok(-2) };
            if c.cluster == 0 {
                first[c.group] = i;
            }
            if c.open == 0 {
                let Some(part) = parts.get_mut(n) else { return Ok(-2) };
                *part = Tile {
                    rect: rect(c.bounds),
                    group: group.group_id,
                    cluster: c.cluster_id,
                    current: c.current,
                    attention: u32::from(c.attention != 0),
                    summary_count: c.count.min(8) as u32,
                    ..Tile::default()
                };
                n += 1;
            }
        }
        if n == 0 {
            return Ok(-2);
        }
        *counts = [0, 0, n - tiles.len()];
        for (t, part) in tiles.iter().zip(&mut parts) {
            let Some(group) = groups.get(t.group) else { return Ok(-2) };
            let Some(owner) = clusters.get(first[t.group] + t.cluster) else { return Ok(-2) };
            if owner.group != t.group || owner.cluster != t.cluster {
                return Ok(-2);
            }
            counts[0] += usize::from(t.view == WHEELHOUSE_ITEM_VIEW_LIVE_PREVIEW);
            counts[1] += usize::from(t.view == WHEELHOUSE_ITEM_VIEW_CARD);
            *part = Tile {
                rect: rect(t.rect),
                group: group.group_id,
                cluster: owner.cluster_id,
                current: t.current,
                attention: t.attention,
                label_bottom: if owner.count > 1 { ((t.label.y1 - bounds.y0) / height) as f32 } else { 0.0 },
                ..Tile::default()
            };
        }
        let scale = 1536.0 / w.max(height);
        let step = layer.submit_flat(&parts[..n], (w * scale).max(32.0) as u32, (height * scale).max(32.0) as u32, texture);
        Ok(step as i32)
    })
    .unwrap_or(-1)
}

/// One rectangle in source coordinates and its transform for drawing and picking.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WheelhousePanel {
    pub bounds: [f32; 4],
    pub clip: [f32; 16],
    pub visible: u32,
}

#[repr(C)]
pub struct WheelhouseProjection {
    pub count: usize,
    pub first_cluster: usize,
    pub uses_clusters: u32,
    pub sphere: [f32; 16],
}

/// Project the original live overview frame into caller-owned frame storage.
/// Provide capacity for max(group_count, cluster_count) panels. Only the
/// returned count is initialized. The projection owns no references.
#[cfg(feature = "prism")]
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_project_panels(
    frame: *const WheelhouseOverviewFrame,
    nested: u32,
    mode: u32,
    aspect: f32,
    yaw: f32,
    pitch: f32,
    zoom: f32,
    panels: *mut WheelhousePanel,
    capacity: usize,
    projection: *mut WheelhouseProjection,
) -> u32 {
    use prism_overview::surface::{Lens, Surface};
    pure(ptr::null_mut(), || {
        let Some(owned) = frame.cast::<Owned<WheelhouseOverviewFrame, FrameKeep>>().as_ref() else { return Ok(0) };
        let (_, groups, _, clusters) = &owned.keep;
        let surface = match mode {
            1 => Surface::Wall,
            2 => Surface::Globe,
            _ => return Ok(0),
        };
        if panels.is_null()
            || projection.is_null()
            || ![aspect, yaw, pitch, zoom].iter().all(|v| v.is_finite())
            || aspect <= 0.0
            || zoom <= 0.0
        {
            return Ok(0);
        }
        let lens = Lens { surface, aspect, yaw, pitch, zoom };
        let group = owned.value.group;
        let nested = nested != 0 && owned.value.mode == WHEELHOUSE_OVERVIEW_GROUP;
        let single = nested || (groups.len() == 1 && clusters.len() > 1);
        let (start, count) = if nested {
            let Some(start) = clusters.iter().position(|c| c.group == group) else { return Ok(0) };
            (start, clusters[start..].iter().take_while(|c| c.group == group).count())
        } else {
            (0, if single { clusters.len() } else { groups.len() })
        };
        if count == 0 || count > capacity {
            return Ok(0);
        }
        for i in 0..count {
            let r = if single { clusters[start + i].bounds } else { groups[i].bounds };
            let bounds = [r.x0 as f32, r.y0 as f32, r.x1 as f32, r.y1 as f32];
            let [x0, y0, x1, y1] = bounds;
            let mut panel = WheelhousePanel { bounds, ..Default::default() };
            if x1 > x0 && y1 > y0 {
                if let Some(m) = lens.patch(i, count, (x1 - x0) / (y1 - y0)) {
                    panel.clip = m.to_cols_array();
                    panel.visible = 1;
                }
            }
            panels.add(i).write(panel);
        }
        projection.write(WheelhouseProjection {
            count,
            first_cluster: start,
            uses_clusters: u32::from(single),
            sphere: if mode == 2 { lens.globe_transform().to_cols_array() } else { [0.; 16] },
        });
        Ok(1)
    })
    .unwrap_or(0)
}

/// Pick the nearest visible panel from the exact matrices used for drawing.
/// On success write the source-space point and return the panel index.
#[cfg(feature = "prism")]
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_pick_panel(panels: *const WheelhousePanel, count: usize, x: f32, y: f32, point: *mut f32) -> usize {
    if panels.is_null() || point.is_null() || !x.is_finite() || !y.is_finite() {
        return NONE;
    }
    let panels = std::slice::from_raw_parts(panels, count);
    let visible = panels.iter().enumerate().filter(|(_, p)| p.visible != 0).map(|(i, p)| (i, &p.clip));
    let Some((index, [u, v])) = prism_overview::surface::nearest(visible, [x, y]) else { return NONE };
    let [x0, y0, x1, y1] = panels[index].bounds;
    point.cast::<[f32; 2]>().write([x0 + (x1 - x0) * u, y0 + (y1 - y0) * v]);
    index
}

#[cfg(feature = "prism")]
pub(super) fn panel_index(
    projection: &WheelhouseProjection,
    clusters: &[WheelhouseOverviewCluster],
    tile: &WheelhouseOverviewTile,
) -> usize {
    if projection.uses_clusters == 0 {
        return tile.group;
    }
    // Cluster numbers restart in each group. An off-branch tile
    // can fit entirely inside the projected sibling's bounds.
    let owner = projection.first_cluster.checked_add(tile.cluster).and_then(|i| clusters.get(i));
    if owner.is_some_and(|c| c.group == tile.group && c.cluster == tile.cluster) {
        tile.cluster
    } else {
        NONE
    }
}

#[cfg(feature = "prism")]
pub const WHEELHOUSE_PANEL_ATLAS_EDGE: u32 = 2048;

/// Write one demand flag per tile into caller storage. Pass the frame
/// and panels used to draw the atlas. Uncertain visibility stays live.
#[cfg(feature = "prism")]
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_panel_previews(
    frame: *const WheelhouseOverviewFrame,
    projection: *const WheelhouseProjection,
    panels: *const WheelhousePanel,
    output: *mut u8,
    capacity: usize,
) -> u32 {
    use prism_overview::surface::preview_visible;
    pure(ptr::null_mut(), || {
        let Some(owned) = frame.cast::<Owned<WheelhouseOverviewFrame, FrameKeep>>().as_ref() else { return Ok(0) };
        let Some(projection) = projection.as_ref() else { return Ok(0) };
        let (tiles, groups, _, clusters) = &owned.keep;
        if panels.is_null() || output.is_null() || projection.count > groups.len().max(clusters.len()) || capacity < tiles.len() {
            return Ok(0);
        }
        let panels = std::slice::from_raw_parts(panels, projection.count);
        let bounds = owned.value.bounds;
        // Keep the per-frame pass linear in tiles plus panels. If there
        // are more blockers, viewport clipping still applies to every tile.
        let mut blockers = [None; 32];
        for (slot, p) in blockers.iter_mut().zip(panels.iter().filter(|p| p.visible != 0)) {
            *slot = Some(&p.clip);
        }
        // A texel of filter support on the long axis of the native atlas.
        let pad = (bounds.x1 - bounds.x0).max(bounds.y1 - bounds.y0) / f64::from(WHEELHOUSE_PANEL_ATLAS_EDGE);
        for (i, t) in tiles.iter().enumerate() {
            let index = panel_index(projection, clusters, t);
            let live = t.view == WHEELHOUSE_ITEM_VIEW_LIVE_PREVIEW
                && panels.get(index).is_some_and(|p| {
                    if p.visible == 0 {
                        return false;
                    }
                    let r = t.rect;
                    let area = [(r.x0 - pad) as f32, (r.y0 - pad) as f32, (r.x1 + pad) as f32, (r.y1 + pad) as f32];
                    let others = blockers.iter().map_while(|slot| *slot).filter(|other| !ptr::eq(*other, &p.clip));
                    preview_visible(&p.clip, p.bounds, area, others)
                });
            output.add(i).write(u8::from(live));
        }
        Ok(1)
    })
    .unwrap_or(0)
}

/// Derive placement annotations in one pass from the displayed panels.
/// Supply the original frame and its projection. Write one viewport rect
/// per tile, empty for a hidden occurrence. No pointers survive this call.
#[cfg(feature = "prism")]
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_panel_targets(
    frame: *const WheelhouseOverviewFrame,
    projection: *const WheelhouseProjection,
    panels: *const WheelhousePanel,
    output: *mut WheelhouseOverviewRect,
    capacity: usize,
) -> u32 {
    use prism_overview::surface::{nearest, target};
    pure(ptr::null_mut(), || {
        let Some(owned) = frame.cast::<Owned<WheelhouseOverviewFrame, FrameKeep>>().as_ref() else { return Ok(0) };
        let Some(projection) = projection.as_ref() else { return Ok(0) };
        let (tiles, groups, _, clusters) = &owned.keep;
        if panels.is_null() || output.is_null() || projection.count > groups.len().max(clusters.len()) || capacity < tiles.len() {
            return Ok(0);
        }
        let panels = std::slice::from_raw_parts(panels, projection.count);
        for (i, tile) in tiles.iter().enumerate() {
            let index = panel_index(projection, clusters, tile);
            let result = panels.get(index).filter(|p| p.visible != 0).and_then(|p| {
                let rect = tile.rect;
                target(&p.clip, p.bounds, [rect.x0 as f32, rect.y0 as f32, rect.x1 as f32, rect.y1 as f32], |at| {
                    let visible = panels.iter().enumerate().filter(|(_, p)| p.visible != 0).map(|(i, p)| (i, &p.clip));
                    nearest(visible, at).is_some_and(|(j, _)| j == index)
                })
            });
            let [x0, y0, x1, y1] = result.unwrap_or_default();
            output.add(i).write(WheelhouseOverviewRect { x0: x0.into(), y0: y0.into(), x1: x1.into(), y1: y1.into() });
        }
        Ok(1)
    })
    .unwrap_or(0)
}
