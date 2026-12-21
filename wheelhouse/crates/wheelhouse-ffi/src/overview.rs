//! A window's overview (docs/design/overview-scene.md): one scene that every
//! workspace the sidebar shows live sits in, and a camera on it that is the
//! window's workspace region. A workspace is open when the camera fits its
//! tile; opening the overview, picking a workspace and switching are camera
//! flights. The host feeds the overview its current workspace and region
//! shape each frame (wheelhouse_overview_update), passes on the user's
//! moves, and draws what wheelhouse_overview_frame gives through its camera.
//!
//! Scene units: a tile is as wide as the region's width over its height
//! times its height, so a camera that fits a tile shows its workspace whole.
//! In rows every tile is 1 high; in a grid the largest are. A point
//! (x, y) of the scene is at region.x0 + (x - view.x0) / (view.x1 - view.x0)
//! * region width across, and likewise down.
#[cfg(feature = "overview-fleet")]
pub(crate) mod fleet;
use super::*;
use binnacle_core::Key;
use binnacle_group::items::ItemSource;
use wheelhouse_core::overview::navigation::{SpatialPick, SpatialPose};
use wheelhouse_core::overview::spatial::child_layout;
use wheelhouse_core::overview::{entries, Camera, Facet, GridPacking, Grouping, ItemView, OverviewMode, SceneRect, Subject, ViewMode};
use wheelhouse_core::subject_source::subject_kind;

/// The overview's mode: the current workspace is open.
pub const WHEELHOUSE_OVERVIEW_WORKSPACE: u32 = 0;
/// The overview's mode: the camera shows the overview.
pub const WHEELHOUSE_OVERVIEW_OVERVIEW: u32 = 1;
/// The overview's mode: the camera fits one group (the frame's `group`).
pub const WHEELHOUSE_OVERVIEW_GROUP: u32 = 2;

/// A view mode: a sliding row per group.
pub const WHEELHOUSE_OVERVIEW_ROWS: u32 = 0;
/// A view mode: groups as blocks of a grid.
pub const WHEELHOUSE_OVERVIEW_GRID: u32 = 1;

/// An Item View: an icon and attention, at any size.
pub const WHEELHOUSE_ITEM_VIEW_CHIP: u32 = 0;
/// An Item View: a title, status and icon.
pub const WHEELHOUSE_ITEM_VIEW_CARD: u32 = 1;
/// An Item View: the item's live workspace, drawn small.
pub const WHEELHOUSE_ITEM_VIEW_LIVE_PREVIEW: u32 = 2;

/// A grid packing: one tile size everywhere, blocks on shelves.
pub const WHEELHOUSE_OVERVIEW_SHELVES: u32 = 0;
/// A grid packing: a treemap, a rectangle per group by its tile count.
pub const WHEELHOUSE_OVERVIEW_TREEMAP: u32 = 1;

/// A rectangle of the scene.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseOverviewRect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}
impl From<SceneRect> for WheelhouseOverviewRect {
    fn from(r: SceneRect) -> Self {
        Self { x0: r.x0, y0: r.y0, x1: r.x1, y1: r.y1 }
    }
}

/// An item of an open cluster, drawn as its Item View.
#[repr(C)]
pub struct WheelhouseOverviewTile {
    /// Stable while its subject is: activate it with
    /// wheelhouse_overview_activate.
    pub item_id: u64,
    /// WHEELHOUSE_ITEM_VIEW_*.
    pub view: u32,
    pub workspace_id: WorkspaceIdView,
    /// Indexes into the frame's groups, and the group's clusters.
    pub group: usize,
    pub cluster: usize,
    pub rect: WheelhouseOverviewRect,
    /// Where its title goes, under it.
    pub label: WheelhouseOverviewRect,
    pub title: Text,
    /// The kind of what it is the workspace of; empty for a plain one.
    pub kind: Text,
    /// What its sidebar row presents: status, attention and icon, as a
    /// stream node's are; absent ones are empty.
    pub status: Text,
    pub attention: u32,
    pub icon: Text,
    /// The window's current workspace.
    pub current: u32,
}

/// What a cluster (a convoy and its vessels, say) covers: one rectangle
/// in rows, one per cell in the grid.
#[repr(C)]
pub struct WheelhouseOverviewRegion {
    pub group: usize,
    pub cluster: usize,
    pub rect: WheelhouseOverviewRect,
}

/// A cluster: a closed one is drawn from these alone, over `bounds`, and
/// has no tiles; an open one's tiles are drawn in it.
#[repr(C)]
pub struct WheelhouseOverviewCluster {
    /// The item it groups by: stable while its subject is.
    pub cluster_id: u64,
    pub group: usize,
    pub cluster: usize,
    /// Its slots: every workspace's place, or one when collapsed.
    pub bounds: WheelhouseOverviewRect,
    pub label: Text,
    /// Its workspaces, and how many want attention.
    pub count: usize,
    pub attention: usize,
    pub open: u32,
    /// It holds the window's current workspace.
    pub current: u32,
}

#[repr(C)]
pub struct WheelhouseOverviewGroup {
    /// Its head's item id, or max_U64 for the workspaces nothing places.
    pub group_id: u64,
    pub heading: Text,
    /// Where the heading goes; clicking it fits the group.
    pub heading_rect: WheelhouseOverviewRect,
    pub bounds: WheelhouseOverviewRect,
    /// Rows: how far the row is slid (0 to slide_min, which is negative or
    /// 0 when the row fits).
    pub slide: f64,
    pub slide_min: f64,
    /// Its workspaces, and how many want attention.
    pub count: usize,
    pub attention: usize,
}

/// What the region shows at one moment.
#[repr(C)]
pub struct WheelhouseOverviewFrame {
    /// Changes when what is drawn does (items, their text and views, the
    /// layout), not when only the camera moves or a change of layout
    /// animates.
    pub content_version: u64,
    /// WHEELHOUSE_OVERVIEW_WORKSPACE, _OVERVIEW or _GROUP.
    pub mode: u32,
    /// The fitted group's index, for WHEELHOUSE_OVERVIEW_GROUP; else
    /// WHEELHOUSE_NONE.
    pub group: usize,
    /// WHEELHOUSE_OVERVIEW_ROWS or _GRID.
    pub view_mode: u32,
    /// The camera is moving, the layout changing, or something gliding or
    /// springing back: draw again next frame.
    pub flying: u32,
    /// The current workspace is open and still: draw it as itself, not
    /// through the scene.
    pub settled: u32,
    /// Whether there is a camera yet (there is none until there is a current
    /// workspace or something to show); without one, draw the workspace as
    /// itself.
    pub has_view: u32,
    /// The part of the scene the region shows, with any stretch of the
    /// whole overview past its end.
    pub view: WheelhouseOverviewRect,
    pub bounds: WheelhouseOverviewRect,
    pub tiles: *const WheelhouseOverviewTile,
    pub tile_count: usize,
    pub groups: *const WheelhouseOverviewGroup,
    pub group_count: usize,
    pub regions: *const WheelhouseOverviewRegion,
    pub region_count: usize,
    pub clusters: *const WheelhouseOverviewCluster,
    pub cluster_count: usize,
    /// A drag or glide past an end, already drawn into `view` (the whole
    /// overview) or into one row's tiles, labels, regions and bounds
    /// (`stretch_group`; WHEELHOUSE_NONE for the whole overview). In scene
    /// units, as the row's slide or the camera's centre moves; 0 when
    /// nothing is stretched.
    pub stretch_group: usize,
    pub stretch_x: f64,
    pub stretch_y: f64,
    /// A grid is open in the overview, so it zooms by hand
    /// (wheelhouse_overview_zoom, _fit_all), and whether all of it is in
    /// view (the Fit all toggle is on).
    pub zoomable: u32,
    pub fits_all: u32,
}
type FrameKeep = (Vec<WheelhouseOverviewTile>, Vec<WheelhouseOverviewGroup>, Vec<WheelhouseOverviewRegion>, Vec<WheelhouseOverviewCluster>);

fn item_view(view: ItemView) -> u32 {
    match view {
        ItemView::Chip => WHEELHOUSE_ITEM_VIEW_CHIP,
        ItemView::Card => WHEELHOUSE_ITEM_VIEW_CARD,
        ItemView::LivePreview => WHEELHOUSE_ITEM_VIEW_LIVE_PREVIEW,
    }
}

fn current(id: WorkspaceIdView) -> Option<WorkspaceId> {
    (id.bytes != [0; 16]).then(|| id.into())
}

/// Each frame, before reading it: the window's current workspace (zeroes for
/// none), its workspace region's width over height, the time, and whether
/// the camera moves (0 for a setting or the system's reduce motion: every
/// move is then a cut). A new current workspace opens with a flight from
/// wherever the camera is. It reads the sidebar's live workspaces when they
/// change.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_update(
    h: *mut WheelhouseCore,
    current_workspace: WorkspaceIdView,
    aspect: f64,
    now_ms: f64,
    motion: u32,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.overview.set_motion(motion != 0);
        let pose = h.navigation.pose();
        h.overview.set_detail_target((pose.branch != 0).then_some((pose.target, pose.branch)));
        let subjects = h.sidebar.subjects();
        if h.overview_subjects != Some(subjects.version()) {
            h.overview_subjects = Some(subjects.version());
            let read = subjects.reads();
            let subjects = read.iter().map(|read| Subject {
                entity: read.entity().clone(),
                parent: read.parent().cloned(),
                label: read.label().to_owned(),
            });
            h.overview.set_subjects(subjects.collect());
            h.overview_revision = None;
        }
        let snapshot = h.sidebar.snapshot_shared();
        #[cfg(feature = "overview-fleet")]
        if h.activity.advance(now_ms) {
            h.overview_revision = None;
        }
        if h.overview_revision == Some(snapshot.revision) {
            h.overview.update_unchanged(current(current_workspace), aspect, now_ms);
        } else {
            let input = entries(&snapshot.surface);
            #[cfg(feature = "overview-fleet")]
            let (input, closed) = {
                let mut input = input;
                let closed = fleet::apply(&mut h.overview, &mut input, &mut h.activity, now_ms)?;
                (input, closed)
            };
            h.overview_revision = Some(snapshot.revision);
            h.overview.update(input, current(current_workspace), aspect, now_ms);
            #[cfg(feature = "overview-fleet")]
            fleet::collapse(&mut h.overview, &closed, now_ms);
        }
        Ok(())
    })
    .is_some() as u32
}

/// Show the overview, with the current workspace's row slid into view.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_open(h: *mut WheelhouseCore, now_ms: f64, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| {
        h.overview.open(now_ms);
        Ok(())
    })
    .is_some() as u32
}

/// Open the current workspace from wherever the camera is.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_close(h: *mut WheelhouseCore, now_ms: f64, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| {
        h.overview.close(now_ms);
        Ok(())
    })
    .is_some() as u32
}

/// Go back one level (Escape): from a group to the overview, from the
/// overview to the current workspace. 0 when the workspace was already open,
/// and on an error.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_back(h: *mut WheelhouseCore, now_ms: f64, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| Ok(h.overview.back(now_ms))).unwrap_or(false) as u32
}

/// Fit group `group` (an index into the frame's groups).
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_zoom_group(
    h: *mut WheelhouseCore,
    group: usize,
    now_ms: f64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.overview.zoom_group(group, now_ms);
        Ok(())
    })
    .is_some() as u32
}

/// Open item `item_id` (a tile's) as its sidebar row does: its node's
/// workspace when it has one, else its subject's primary Item Action,
/// which may find or make one (wheelhouse#974). A tile with a workspace
/// flies the camera into it. The effects are queued for
/// wheelhouse_effects_take, as a dispatch's are. 0 when no drawn item has
/// that id, and on an error.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_activate(
    h: *mut WheelhouseCore,
    item_id: u64,
    now_ms: f64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let Some(tile) = h.overview.item(Key(item_id)) else { return Ok(false) };
        let intent = Sidebar::placement_intent(&tile.key, &primary_action(subject_kind(&tile.entity)), &tile.entity);
        let workspace = tile.workspace_id;
        // The benchmark substitutes presentation paths. Dispatch the real sidebar placement.
        #[cfg(feature = "overview-fleet")]
        let intent = if tile.entity.provider == "fleet" && std::env::var_os("WH_PROTOTYPE_FLEET").is_some() {
            let mut source = entries(&h.sidebar.snapshot_shared().surface);
            let Some(leaf) = source.iter_mut().find(|row| row.workspace_id == workspace).and_then(|row| row.path.pop()) else {
                return Ok(false);
            };
            Sidebar::placement_intent(&leaf.key, &primary_action(subject_kind(&leaf.entity)), &leaf.entity)
        } else {
            intent
        };
        h.effects.extend(h.sidebar.dispatch(intent)?);
        h.overview.pick(workspace, now_ms);
        Ok(true)
    })
    .unwrap_or(false) as u32
}

/// Rows: slide group `group`'s row by `by` scene units (negative shows what
/// is further right), within its range.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_slide(
    h: *mut WheelhouseCore,
    group: usize,
    by: f64,
    now_ms: f64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.overview.slide(group, if by.is_finite() { by } else { 0.0 }, now_ms);
        Ok(())
    })
    .is_some() as u32
}

/// Scroll the overview right and down (or left and up) by `dx` and `dy`
/// scene units, as far as it goes: rows only scroll down, and a grid only
/// when it is zoomed in on a tile too narrow to read whole.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_pan(h: *mut WheelhouseCore, dx: f64, dy: f64, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| {
        let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
        h.overview.pan(finite(dx), finite(dy));
        Ok(())
    })
    .is_some() as u32
}

/// Zoom a grid in by `factor` (below 1 zooms out) about the point at `at_x`,
/// `at_y`, shares of the region's width and height: a pinch or a Cmd+scroll
/// at the pointer. From the whole grid in view to its narrowest tile
/// filling the region. A cut, like a pan; nothing outside a grid.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_zoom(
    h: *mut WheelhouseCore,
    factor: f64,
    at_x: f64,
    at_y: f64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.overview.zoom_by(factor, at_x, at_y);
        Ok(())
    })
    .is_some() as u32
}

/// The Fit all toggle: fly out to the whole grid, or, when it is all in
/// view, back to where the grid starts.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_fit_all(h: *mut WheelhouseCore, now_ms: f64, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| {
        h.overview.fit_all(now_ms);
        Ok(())
    })
    .is_some() as u32
}

/// Collapse or expand a cluster (indexes into the frame's groups and the
/// group's clusters).
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_toggle_cluster(
    h: *mut WheelhouseCore,
    group: usize,
    cluster: usize,
    now_ms: f64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.overview.toggle_cluster(group, cluster, now_ms);
        Ok(())
    })
    .is_some() as u32
}

/// WHEELHOUSE_OVERVIEW_ROWS or _GRID: each tile moves to its new place and
/// the camera flies to the same place in the new scene (a cut without
/// motion).
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_set_view_mode(
    h: *mut WheelhouseCore,
    view_mode: u32,
    now_ms: f64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let mode = match view_mode {
            WHEELHOUSE_OVERVIEW_ROWS => ViewMode::Rows,
            WHEELHOUSE_OVERVIEW_GRID => ViewMode::Grid,
            other => return Err(format!("unknown overview view mode {other}")),
        };
        h.overview.set_view_mode(mode, now_ms);
        Ok(())
    })
    .is_some() as u32
}

/// The grid's packing (WHEELHOUSE_OVERVIEW_SHELVES or _TREEMAP), the
/// smallest width a tile is readable at (0 always fits the whole grid) and
/// the region's width, in the same units. With the whole grid in view, a
/// current tile narrower than that zooms the overview in on it. Each frame,
/// before reading it. A new packing moves to the new layout as a new view
/// mode does; a new readable width goes back to the current tile from
/// wherever the overview was scrolled, and a resize keeps the scrolling.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_set_grid(
    h: *mut WheelhouseCore,
    packing: u32,
    readable_width: f64,
    region_width: f64,
    now_ms: f64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let packing = match packing {
            WHEELHOUSE_OVERVIEW_SHELVES => GridPacking::Shelves,
            WHEELHOUSE_OVERVIEW_TREEMAP => GridPacking::Treemap,
            other => return Err(format!("unknown overview grid packing {other}")),
        };
        h.overview.set_grid(packing, readable_width, region_width, now_ms);
        Ok(())
    })
    .is_some() as u32
}

/// A press on the overview: on row `group` (an index into the frame's
/// groups), or WHEELHOUSE_NONE between rows. It catches whatever is gliding
/// or springing back where it is drawn; `caught_out` (if not null) says
/// whether it did, so the press shouldn't also count as a click. A press
/// that moves is a drag (wheelhouse_overview_drag); every press ends with
/// wheelhouse_overview_release.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_grab(
    h: *mut WheelhouseCore,
    group: usize,
    now_ms: f64,
    caught_out: *mut u32,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let caught = h.overview.grab((group != NONE).then_some(group), now_ms);
        if !caught_out.is_null() {
            *caught_out = caught as u32;
        }
        Ok(())
    })
    .is_some() as u32
}

/// The press has moved `dx` across and `dy` down since it began, as shares
/// of the region's width and height. Its first call picks what it drags:
/// mostly sideways over a row too long for the region slides the row, else
/// pans a grid wider than the region; mostly up or down pans an overview
/// taller than it. The host decides when a press has moved far enough to
/// be a drag.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_drag(
    h: *mut WheelhouseCore,
    dx: f64,
    dy: f64,
    now_ms: f64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        h.overview.drag(dx, dy, now_ms);
        Ok(())
    })
    .is_some() as u32
}

/// The press ends: what was dragged glides on, slowing, or springs back
/// from past its end; the frame is `flying` until it stops.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_release(h: *mut WheelhouseCore, now_ms: f64, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| {
        h.overview.release(now_ms);
        Ok(())
    })
    .is_some() as u32
}

/// The region at `now_ms`. Its text is borrowed from the overview: free
/// it with wheelhouse_overview_frame_free before the next call that changes
/// the overview.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_frame(
    h: *mut WheelhouseCore,
    now_ms: f64,
    error_out: *mut *mut c_char,
) -> *mut WheelhouseOverviewFrame {
    run(h, error_out, |h| {
        let window = &h.overview;
        // Drawn part way through a change of layout; the same tiles and
        // groups, in the same order, as the scene the layout placed.
        let drawn = window.drawn_scene(now_ms);
        let scene = drawn.as_ref();
        let layout = window.layout();
        let text = |value: &Option<String>| Text::borrowed(value.as_deref().unwrap_or(""));
        let tiles: Vec<WheelhouseOverviewTile> = scene
            .tiles
            .iter()
            .filter_map(|t| {
                let tile = layout
                    .groups
                    .get(t.group)
                    .and_then(|g| g.clusters.get(t.cluster))
                    .and_then(|c| c.tiles.iter().find(|x| x.workspace_id == t.workspace_id));
                // The scene is placed from this layout, so every tile is in
                // it; a release build drops a tile rather than crash if not.
                debug_assert!(tile.is_some(), "scene tile {t:?} isn't in the layout it was placed from");
                let tile = tile?;
                Some(WheelhouseOverviewTile {
                    item_id: tile.item.0,
                    view: item_view(tile.view),
                    workspace_id: t.workspace_id.into(),
                    group: t.group,
                    cluster: t.cluster,
                    rect: t.rect.into(),
                    label: if tile.show_label { t.label } else { SceneRect::default() }.into(),
                    title: Text::borrowed(&tile.title),
                    kind: Text::borrowed(&tile.kind),
                    status: text(&tile.presented.status),
                    attention: tile.presented.attention as u32,
                    icon: text(&tile.presented.icon),
                    current: tile.current as u32,
                })
            })
            .collect();
        let groups: Vec<WheelhouseOverviewGroup> = scene
            .groups
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let logical = layout.groups.get(i);
                let clusters = logical.map_or(&[][..], |l| &l.clusters[..]);
                WheelhouseOverviewGroup {
                    group_id: logical.map_or(u64::MAX, |l| l.id),
                    heading: Text::borrowed(logical.map_or("", |l| l.heading.as_str())),
                    heading_rect: g.heading.into(),
                    bounds: g.bounds.into(),
                    slide: g.slide,
                    slide_min: g.slide_min,
                    count: clusters.iter().map(|c| c.count).sum(),
                    attention: clusters.iter().map(|c| c.attention).sum(),
                }
            })
            .collect();
        let clusters: Vec<WheelhouseOverviewCluster> = scene
            .clusters
            .iter()
            .filter_map(|c| {
                let cluster = layout.groups.get(c.group)?.clusters.get(c.cluster)?;
                let bounds = c.cells.iter().copied().reduce(|a, b| SceneRect {
                    x0: a.x0.min(b.x0),
                    y0: a.y0.min(b.y0),
                    x1: a.x1.max(b.x1),
                    y1: a.y1.max(b.y1),
                })?;
                Some(WheelhouseOverviewCluster {
                    cluster_id: cluster.id.0,
                    group: c.group,
                    cluster: c.cluster,
                    bounds: bounds.into(),
                    label: Text::borrowed(&cluster.label),
                    count: cluster.count,
                    attention: cluster.attention,
                    open: cluster.is_open() as u32,
                    current: cluster.current as u32,
                })
            })
            .collect();
        let regions: Vec<WheelhouseOverviewRegion> = scene
            .groups
            .iter()
            .enumerate()
            .flat_map(|(group, g)| {
                g.regions.iter().enumerate().flat_map(move |(cluster, rects)| {
                    rects.iter().map(move |r| WheelhouseOverviewRegion { group, cluster, rect: (*r).into() })
                })
            })
            .collect();
        let (mode, group) = match window.mode() {
            OverviewMode::Workspace => (WHEELHOUSE_OVERVIEW_WORKSPACE, NONE),
            OverviewMode::Overview => (WHEELHOUSE_OVERVIEW_OVERVIEW, NONE),
            OverviewMode::Group(key) => (WHEELHOUSE_OVERVIEW_GROUP, scene.groups.iter().position(|g| &g.key == key).unwrap_or(NONE)),
        };
        let camera = window.drawn_camera(now_ms);
        let stretch = window.stretch();
        let view = camera.unwrap_or(Camera { cx: 0.0, cy: 0.0, w: 1.0 }).view(scene.options.aspect);
        let value = WheelhouseOverviewFrame {
            content_version: window.content_version(),
            mode,
            group,
            view_mode: match scene.options.mode {
                ViewMode::Rows => WHEELHOUSE_OVERVIEW_ROWS,
                ViewMode::Grid => WHEELHOUSE_OVERVIEW_GRID,
            },
            flying: (window.flying(now_ms) || window.morphing(now_ms) || window.moving()) as u32,
            settled: window.settled(now_ms) as u32,
            has_view: camera.is_some() as u32,
            view: view.into(),
            bounds: scene.bounds.into(),
            tiles: tiles.as_ptr(),
            tile_count: tiles.len(),
            groups: groups.as_ptr(),
            group_count: groups.len(),
            regions: regions.as_ptr(),
            region_count: regions.len(),
            clusters: clusters.as_ptr(),
            cluster_count: clusters.len(),
            stretch_group: stretch.and_then(|s| s.group).unwrap_or(NONE),
            stretch_x: stretch.map_or(0.0, |s| s.x),
            stretch_y: stretch.map_or(0.0, |s| s.y),
            zoomable: window.zoomable() as u32,
            fits_all: window.fits_all() as u32,
        };
        Ok(give(value, (tiles, groups, regions, clusters)))
    })
    .unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_frame_free(frame: *mut WheelhouseOverviewFrame) {
    take::<_, FrameKeep>(frame)
}

pub const WHEELHOUSE_FACET_TREE: u32 = 0;
pub const WHEELHOUSE_FACET_KIND: u32 = 1;
pub const WHEELHOUSE_FACET_STATUS: u32 = 2;
pub const WHEELHOUSE_FACET_ATTENTION: u32 = 3;
pub const WHEELHOUSE_DETAIL_INHERIT: u32 = 3;

fn overview_facet(code: u32) -> Result<Facet, String> {
    match code {
        WHEELHOUSE_FACET_TREE => Ok(Facet::Hierarchy),
        WHEELHOUSE_FACET_KIND => Ok(Facet::Kind),
        WHEELHOUSE_FACET_STATUS => Ok(Facet::Status),
        WHEELHOUSE_FACET_ATTENTION => Ok(Facet::Attention),
        _ => Err(format!("unknown overview facet {code}")),
    }
}

fn overview_detail(code: u32) -> Result<ItemView, String> {
    match code {
        WHEELHOUSE_ITEM_VIEW_CHIP => Ok(ItemView::Chip),
        WHEELHOUSE_ITEM_VIEW_CARD => Ok(ItemView::Card),
        WHEELHOUSE_ITEM_VIEW_LIVE_PREVIEW => Ok(ItemView::LivePreview),
        _ => Err(format!("unknown item detail {code}")),
    }
}

/// Select two WHEELHOUSE_FACET_* levels and a WHEELHOUSE_ITEM_VIEW_* ceiling.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_present(
    h: *mut WheelhouseCore,
    outer: u32,
    inner: u32,
    detail: u32,
    now_ms: f64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let grouping = Grouping { outer: overview_facet(outer)?, inner: overview_facet(inner)? };
        h.overview.present(grouping, overview_detail(detail)?, now_ms);
        Ok(())
    })
    .is_some() as u32
}

/// A group's WHEELHOUSE_ITEM_VIEW_* ceiling or WHEELHOUSE_DETAIL_INHERIT.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_detail(h: *mut WheelhouseCore, group_id: u64) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        Ok(match h.overview.detail_override(group_id) {
            None => WHEELHOUSE_DETAIL_INHERIT,
            Some(ItemView::Chip) => WHEELHOUSE_ITEM_VIEW_CHIP,
            Some(ItemView::Card) => WHEELHOUSE_ITEM_VIEW_CARD,
            Some(ItemView::LivePreview) => WHEELHOUSE_ITEM_VIEW_LIVE_PREVIEW,
        })
    })
    .unwrap_or(WHEELHOUSE_DETAIL_INHERIT)
}

/// Set a group ceiling or remove it with WHEELHOUSE_DETAIL_INHERIT.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_overview_set_detail(
    h: *mut WheelhouseCore,
    group_id: u64,
    detail: u32,
    now_ms: f64,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let cap = if detail == WHEELHOUSE_DETAIL_INHERIT { None } else { Some(overview_detail(detail)?) };
        h.overview.override_detail(group_id, cap, now_ms);
        Ok(())
    })
    .is_some() as u32
}

use wheelhouse_core::overview::document::{Book, Caption, Field};

#[repr(C)]
pub struct WheelhousePresentationRow {
    pub title: Text,
    pub profile: Text,
    pub count: usize,
    pub edited: u32,
}
#[repr(C)]
pub struct WheelhouseCaption {
    pub parent: u64,
    pub children_layout: u32,
    pub id: u64,
    pub depth: usize,
    pub path: Text,
    pub text: Text,
    pub rect: WheelhouseOverviewRect,
    pub group: usize,
}

pub const WHEELHOUSE_PRESENTATION_WORKSPACES: u32 = 15;
pub const WHEELHOUSE_PRESENTATION_RESUME: u32 = 16;
pub const WHEELHOUSE_PRESENTATION_CHOOSE_LOCAL: u32 = 18;
pub const WHEELHOUSE_PRESENTATION_CHOOSE_PROFILE: u32 = 17;
pub const WHEELHOUSE_PRESENTATION_SELECT: u32 = 14;
pub const WHEELHOUSE_PRESENTATION_LOAD: u32 = 1;
pub const WHEELHOUSE_PRESENTATION_NEXT: u32 = 2;
pub const WHEELHOUSE_PRESENTATION_PREV: u32 = 3;
pub const WHEELHOUSE_PRESENTATION_REVERT: u32 = 4;
pub const WHEELHOUSE_PRESENTATION_UPDATE: u32 = 5;
pub const WHEELHOUSE_PRESENTATION_COPY: u32 = 6;
pub const WHEELHOUSE_PRESENTATION_ADD: u32 = 7;
pub const WHEELHOUSE_PRESENTATION_REMOVE: u32 = 8;
pub const WHEELHOUSE_PRESENTATION_EARLIER: u32 = 9;
pub const WHEELHOUSE_PRESENTATION_FIELD: u32 = 10;
pub const WHEELHOUSE_PRESENTATION_PROFILE: u32 = 11;
pub const WHEELHOUSE_PRESENTATION_LOCAL: u32 = 12;
pub const WHEELHOUSE_PRESENTATION_INHERIT: u32 = 13;

/// Apply before borrowing the overview frame. Failed loads leave the previous book intact.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_edit(
    h: *mut WheelhouseCore,
    op: u32,
    row: usize,
    group: u64,
    json: Text,
    now: f64,
    error: *mut *mut c_char,
) -> u32 {
    run(h, error, |h| {
        if op == WHEELHOUSE_PRESENTATION_LOAD {
            h.presentation_book = Some(Book::read(json.borrow()?)?);
        }
        let b = h.presentation_book.as_mut().ok_or("No presentation")?;
        match op {
            WHEELHOUSE_PRESENTATION_LOAD | WHEELHOUSE_PRESENTATION_RESUME => {}
            WHEELHOUSE_PRESENTATION_WORKSPACES => {
                h.overview.set_document(None, now);
                return Ok(1);
            }
            WHEELHOUSE_PRESENTATION_CHOOSE_LOCAL => {
                if !h.overview.layout().groups.iter().any(|g| g.id == group) && !h.overview.captions().iter().any(|c| c.id == group) {
                    return Err("Group no longer visible".into());
                }
                let name = h.resolved_presentation.inner.get(row).ok_or("Unknown member profile")?;
                b.choose_local(group, name)?;
            }
            WHEELHOUSE_PRESENTATION_CHOOSE_PROFILE => {
                let name = h.resolved_presentation.choices(row).get(group as usize).ok_or("Unknown profile")?;
                b.choose_profile(row, name)?;
            }
            WHEELHOUSE_PRESENTATION_SELECT => b.jump(row),
            WHEELHOUSE_PRESENTATION_NEXT => b.select(true),
            WHEELHOUSE_PRESENTATION_PREV => b.select(false),
            WHEELHOUSE_PRESENTATION_REVERT => b.revert(),
            WHEELHOUSE_PRESENTATION_UPDATE | WHEELHOUSE_PRESENTATION_COPY => {
                b.save_against(op == WHEELHOUSE_PRESENTATION_COPY, json.borrow()?)?;
            }
            WHEELHOUSE_PRESENTATION_ADD => b.add(),
            WHEELHOUSE_PRESENTATION_REMOVE => b.remove(row),
            WHEELHOUSE_PRESENTATION_EARLIER => b.earlier(row),
            WHEELHOUSE_PRESENTATION_FIELD => b.field(row),
            WHEELHOUSE_PRESENTATION_PROFILE => b.profile(row, None),
            WHEELHOUSE_PRESENTATION_LOCAL => b.profile(row, Some(group)),
            WHEELHOUSE_PRESENTATION_INHERIT => b.inherit(group),
            _ => return Err("Unknown presentation edit".into()),
        }
        // A layout edit can change all positions without changing the inspected placement.
        let focus = match (op, h.overview.mode()) {
            (
                WHEELHOUSE_PRESENTATION_CHOOSE_PROFILE | WHEELHOUSE_PRESENTATION_CHOOSE_LOCAL | WHEELHOUSE_PRESENTATION_INHERIT,
                OverviewMode::Group(key),
            ) => Some(key.clone()),
            _ => None,
        };
        h.resolved_presentation = ResolvedPresentation::new(b);
        h.overview.set_document(Some(b.draft().clone()), now);
        if let Some(key) = focus {
            if let Some(index) = h.overview.layout().groups.iter().position(|g| g.key == key) {
                h.overview.zoom_group(index, now);
            }
        }
        Ok(1)
    })
    .unwrap_or(0)
}

/// Borrowed until the next edit. SIZE_MAX reads the presentation, level count reads members.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_row(
    h: *mut WheelhouseCore,
    row: usize,
    group: u64,
    out: *mut WheelhousePresentationRow,
) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        let Some(b) = h.presentation_book.as_ref() else { return Ok(0) };
        let d = b.draft();
        let (title, profile) = if row == usize::MAX {
            (d.name.as_str(), d.instances.get(&group).map(String::as_str).unwrap_or(""))
        } else if let Some(l) = d.levels.get(row) {
            (
                match l.by {
                    Field::Project => "Project",
                    Field::Convoy => "Convoy",
                    Field::Status => "Status",
                    Field::Kind => "Kind",
                    Field::Attention => "Attention",
                    Field::Host => "Host",
                    Field::Spend => "Spend",
                },
                l.profile.as_str(),
            )
        } else {
            ("Items", d.members.as_str())
        };
        *out.as_mut().ok_or("null row")? = WheelhousePresentationRow {
            title: Text::borrowed(title),
            profile: Text::borrowed(profile),
            count: d.levels.len(),
            edited: b.changed() as u32,
        };
        Ok(1)
    })
    .unwrap_or(0)
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_json(h: *mut WheelhouseCore) -> Text {
    run(h, std::ptr::null_mut(), |h| Ok(Text::borrowed(h.presentation_book.as_ref().map(Book::encoded).unwrap_or(""))))
        .unwrap_or(Text::borrowed(""))
}
fn caption_view(c: &Caption) -> WheelhouseCaption {
    WheelhouseCaption {
        parent: c.parent,
        children_layout: child_layout(c.children_layout),
        id: c.id,
        depth: c.depth,
        path: Text::borrowed(&c.path),
        text: Text::borrowed(&c.text),
        rect: c.rect.into(),
        group: c.group,
    }
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_find_caption(h: *mut WheelhouseCore, id: u64, out: *mut WheelhouseCaption) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        let caption = if let Some(c) = h.overview.captions().iter().find(|c| c.id == id) {
            caption_view(c)
        } else if let Some((group, parent, _, label)) = h.overview.plain_branches().find(|&(_, _, child, _)| child == id) {
            WheelhouseCaption {
                group,
                parent,
                id,
                depth: 1,
                children_layout: 0,
                text: Text::borrowed(label),
                path: Text::borrowed(""),
                rect: SceneRect::default().into(),
            }
        } else {
            return Ok(0);
        };
        *out.as_mut().ok_or("null caption")? = caption;
        Ok(1)
    })
    .unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_caption(h: *mut WheelhouseCore, i: usize, out: *mut WheelhouseCaption) -> usize {
    run(h, std::ptr::null_mut(), |h| {
        let labels = h.overview.captions();
        if let (Some(c), Some(out)) = (labels.get(i), out.as_mut()) {
            *out = caption_view(c);
        }
        Ok(labels.len())
    })
    .unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_name(h: *mut WheelhouseCore, index: usize, selected: *mut u32) -> Text {
    run(h, std::ptr::null_mut(), |h| {
        let Some(b) = h.presentation_book.as_ref() else { return Ok(Text::borrowed("")) };
        if let Some(s) = selected.as_mut() {
            *s = (b.index() == index) as u32;
        }
        Ok(Text::borrowed(b.names().nth(index).unwrap_or("")))
    })
    .unwrap_or(Text::borrowed(""))
}

#[derive(Default)]
pub(super) struct ResolvedPresentation {
    top: String,
    inside: String,
    overrides: std::collections::BTreeMap<u64, String>,
    axis_x: String,
    axis_y: String,
    axis_z: String,
    description: String,
    outer: Vec<String>,
    inner: Vec<String>,
}
/// Borrowed until the next presentation edit. Empty past the last choice.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_choice(h: *mut WheelhouseCore, level: usize, index: usize) -> Text {
    run(h, std::ptr::null_mut(), |h| {
        let names = h.resolved_presentation.choices(level);
        Ok(Text::borrowed(names.get(index).map_or("", String::as_str)))
    })
    .unwrap_or(Text::borrowed(""))
}

impl ResolvedPresentation {
    fn choices(&self, level: usize) -> &[String] {
        if level == 0 {
            &self.outer
        } else {
            &self.inner
        }
    }

    fn new(book: &Book) -> Self {
        let doc = book.draft();
        let groups = doc.resolution(0, None);
        let members = doc.resolution(1, None);
        let label = |s: &str| groups.text(s).unwrap_or("").to_string();
        Self {
            outer: doc.catalog.as_ref().map(|c| c.layout_names("groups")).unwrap_or_default(),
            inner: doc.catalog.as_ref().map(|c| c.layout_names("members")).unwrap_or_default(),
            top: groups.text("projection").unwrap_or_else(|| groups.text("layout").unwrap_or("")).into(),
            overrides: doc
                .instances
                .keys()
                .filter_map(|&id| {
                    let local = doc.resolution(1, Some(id));
                    Some((id, local.text("layout")?.to_owned()))
                })
                .collect(),
            inside: members.text("layout").unwrap_or("").into(),
            axis_x: label("bindings.x"),
            axis_y: label("bindings.y"),
            axis_z: label("bindings.z"),
            description: groups.from.get("layout").cloned().unwrap_or_default(),
        }
    }
}
#[repr(C)]
pub struct WheelhousePresentationStyle {
    pub top: Text,
    pub inside: Text,
    pub axis_x: Text,
    pub axis_y: Text,
    pub axis_z: Text,
    pub description: Text,
    pub selected: usize,
    pub count: usize,
}
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_style(h: *mut WheelhouseCore, out: *mut WheelhousePresentationStyle) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        let Some(book) = h.presentation_book.as_ref() else { return Ok(0) };
        let r = &h.resolved_presentation;
        if r.top.is_empty() {
            return Ok(0);
        }
        let inside = match h.overview.mode() {
            OverviewMode::Group(key) if !r.overrides.is_empty() => {
                h.overview.layout().groups.iter().find(|g| &g.key == key).and_then(|g| r.overrides.get(&g.id)).unwrap_or(&r.inside)
            }
            _ => &r.inside,
        };
        *out.as_mut().ok_or("null style")? = WheelhousePresentationStyle {
            top: Text::borrowed(&r.top),
            inside: Text::borrowed(inside),
            axis_x: Text::borrowed(&r.axis_x),
            axis_y: Text::borrowed(&r.axis_y),
            axis_z: Text::borrowed(&r.axis_z),
            description: Text::borrowed(&r.description),
            selected: book.index(),
            count: book.len(),
        };
        Ok(1)
    })
    .unwrap_or(0)
}
#[repr(C)]
pub struct WheelhousePlotPoint {
    pub children_layout: u32,
    pub z: f64,
    pub x: f64,
    pub y: f64,
    pub size: f64,
    pub spend: f64,
    pub prs: f64,
    pub revenue: f64,
}
impl From<&wheelhouse_core::overview::document::Metrics> for WheelhousePlotPoint {
    fn from(m: &wheelhouse_core::overview::document::Metrics) -> Self {
        WheelhousePlotPoint {
            children_layout: child_layout(m.children_layout),
            z: m.z.unwrap_or(f64::NAN),
            x: m.x.unwrap_or(f64::NAN),
            y: m.y.unwrap_or(f64::NAN),
            size: m.size,
            spend: m.spend.unwrap_or(f64::NAN),
            prs: m.prs.unwrap_or(f64::NAN),
            revenue: m.revenue.unwrap_or(f64::NAN),
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_point(h: *mut WheelhouseCore, i: usize, out: *mut WheelhousePlotPoint) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        let Some(m) = h.overview.metrics().get(i) else { return Ok(0) };
        *out.as_mut().ok_or("null point")? = m.into();
        Ok(1)
    })
    .unwrap_or(0)
}

/// Index rows use y and extent for top and height. Discs use centre and diameter.
#[repr(C)]
pub struct WheelhouseSummaryMark {
    pub point: WheelhousePlotPoint,
    pub x: f32,
    pub y: f32,
    pub extent: f32,
}

/// Fill one mark per displayed group, in frame order, and two axis maxima.
/// Refuse stale frames and mismatched storage without writing any output.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_presentation_summary(
    h: *mut WheelhouseCore,
    revision: u64,
    width: f32,
    height: f32,
    marks: *mut WheelhouseSummaryMark,
    count: usize,
    maximum: *mut f64,
) -> u32 {
    use wheelhouse_core::overview::summary::{Layout, Mark, Summary};
    run(h, ptr::null_mut(), |h| {
        let metrics = h.overview.metrics();
        if h.overview.content_version() != revision
            || metrics.len() != count
            || marks.is_null()
            || maximum.is_null()
            || !width.is_finite()
            || !height.is_finite()
            || width <= 0.
            || height <= 0.
        {
            return Ok(0);
        }
        let mode = match h.resolved_presentation.top.as_str() {
            "table" => Summary::Index,
            "scatter" => Summary::Scatter,
            "bubbles" => Summary::Bubbles,
            _ => return Ok(0),
        };
        let layout = Layout::new(metrics);
        maximum.cast::<[f64; 2]>().write(layout.maximum);
        for (i, (entry, mark)) in metrics.iter().zip(layout.marks(mode, [width, height])).enumerate() {
            let (x, y, extent) = match mark {
                Mark::Row { top, height } => (0., top, height),
                Mark::Disc { x, y, diameter } => (x, y, diameter),
            };
            marks.add(i).write(WheelhouseSummaryMark { point: entry.into(), x, y, extent });
        }
        Ok(1)
    })
    .unwrap_or(0)
}

/// Native label budget and identity. Scene records remain in Rust.
#[repr(C)]
pub struct WheelhouseSpatialInputs {
    pub tile_count: usize,
    pub branch_count: usize,
    pub revision: u64,
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_inputs(h: *mut WheelhouseCore, out: *mut WheelhouseSpatialInputs) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        let inputs = &mut h.spatial_inputs;
        inputs.refresh(&h.overview, !h.resolved_presentation.axis_z.is_empty());
        *out.as_mut().ok_or("null spatial inputs")? = WheelhouseSpatialInputs {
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
    use wheelhouse_core::overview::spatial::Destination;
    run(h, std::ptr::null_mut(), |h| {
        if revision != h.overview.content_version() {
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

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_reset(h: *mut WheelhouseCore) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        h.navigation.reset();
        Ok(1)
    })
    .unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_zoom(h: *mut WheelhouseCore, factor: f32) -> u32 {
    run(h, std::ptr::null_mut(), |h| {
        h.navigation.zoom(factor);
        Ok(1)
    })
    .unwrap_or(0)
}

fn trace_pick(edge: &str, pick: SpatialPick) {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *TRACE.get_or_init(|| std::env::var_os("WHEELHOUSE_PRISM_TRACE").is_some()) {
        eprintln!("Spatial {edge} generation={} group={} cluster={} item={}", pick.generation, pick.group, pick.cluster, pick.item);
    }
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_begin_pick(h: *mut WheelhouseCore, pick: SpatialPick) -> u32 {
    trace_pick("press", pick);
    run(h, std::ptr::null_mut(), |h| {
        h.navigation.press((pick.generation != 0).then_some(pick));
        Ok(1)
    })
    .unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_drag(h: *mut WheelhouseCore, x: f32, y: f32, width: f32, height: f32) -> u32 {
    run(h, std::ptr::null_mut(), |h| Ok(u32::from(h.navigation.drag([x, y], [width, height])))).unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_finish_pick(h: *mut WheelhouseCore, pick: SpatialPick) -> u32 {
    trace_pick("release", pick);
    run(h, std::ptr::null_mut(), |h| Ok(u32::from(h.navigation.release((pick.generation != 0).then_some(pick))))).unwrap_or(0)
}

/// Submit through the optional macOS Prism worker. The caller retains any
/// returned Metal texture before the next call. A negative result requests fallback.
#[cfg(all(target_os = "macos", feature = "prism"))]
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_spatial_render(
    h: *mut WheelhouseCore,
    layer: *mut std::ffi::c_void,
    width: u32,
    height: u32,
    texture: *mut *const std::ffi::c_void,
) -> i32 {
    use prism_overview::{submit, Layer};
    run(h, std::ptr::null_mut(), |h| {
        let layer = layer.cast::<Layer>().as_mut().ok_or("null layer")?;
        let texture = texture.as_mut().ok_or("null texture")?;
        let revision = h.overview.content_version();
        if !h.navigation.matches_revision(revision) || h.spatial_inputs.revision() != Some(revision) {
            return Ok(-1);
        }
        Ok(submit(layer, &h.spatial_inputs, width, height, texture, h.navigation.pose(), revision))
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
    use prism_overview::{submit_flat, Layer, MAX};
    use wheelhouse_core::overview::spatial::Tile;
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
        Ok(submit_flat(layer, &parts[..n], (w * scale).max(32.0) as u32, (height * scale).max(32.0) as u32, texture))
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
#[cfg(all(target_os = "macos", feature = "prism"))]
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
#[cfg(all(target_os = "macos", feature = "prism"))]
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

#[cfg(all(target_os = "macos", feature = "prism"))]
fn panel_index(projection: &WheelhouseProjection, clusters: &[WheelhouseOverviewCluster], tile: &WheelhouseOverviewTile) -> usize {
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

#[cfg(all(target_os = "macos", feature = "prism"))]
pub const WHEELHOUSE_PANEL_ATLAS_EDGE: u32 = 2048;

/// Write one demand flag per tile into caller storage. Pass the frame
/// and panels used to draw the atlas. Uncertain visibility stays live.
#[cfg(all(target_os = "macos", feature = "prism"))]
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
#[cfg(all(target_os = "macos", feature = "prism"))]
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
    use wheelhouse_core::overview::navigation::directional_focus;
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
