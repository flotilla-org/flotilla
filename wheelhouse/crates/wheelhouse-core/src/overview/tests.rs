use std::collections::{BTreeMap, BTreeSet};

use hegel::generators as gs;
use hegel::TestCase;

use super::*;
use crate::presentation::{Presented, UNPLACED_WORKSPACES_SECTION};
use crate::scaling_tests::{fleet, patch, text, Shape, CONFIG, PROVIDER};
use crate::scroller::{self, Extent, Range, Scroller};
use crate::sidebar::{Sidebar, Workspace};
use crate::{tab_workspace_id, EntityRef, MetadataTarget, PlacementKey, PlacementSegment, WorkspaceId};

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * (1.0 + a.abs().max(b.abs()))
}

fn same(a: Camera, b: Camera) -> bool {
    close(a.cx, b.cx) && close(a.cy, b.cy) && close(a.w, b.w)
}

fn draw_camera(tc: &TestCase) -> Camera {
    let coordinate = || tc.draw(gs::floats::<f64>().min_value(-1e4).max_value(1e4).allow_nan(false).allow_infinity(false));
    Camera {
        cx: coordinate(),
        cy: coordinate(),
        w: tc.draw(gs::floats::<f64>().min_value(0.05).max_value(2e3).allow_nan(false).allow_infinity(false)),
    }
}

fn draw_rho(tc: &TestCase) -> f64 {
    tc.draw(gs::floats::<f64>().min_value(0.5).max_value(2.6).allow_nan(false).allow_infinity(false))
}

// ---------- camera ----------

/// The path agrees with d3.interpolateZoom's formula, computed separately
/// (rho 1.4): a neighbour, a far pan, a zoom in place and a zoom with a pan.
#[test]
fn the_path_matches_the_papers_formula() {
    let cases = [
        ((0.0, 0.0, 1.6), (1.728, 0.0, 1.6), 1.317245289828144, [(0.351778026641, 0.0, 2.102335191037), (0.864, 0.0, 2.329750852259)]),
        (
            (0.0, 0.0, 1.6),
            (20.0, -3.0, 1.6),
            4.587748239075419,
            [(0.744748863238, -0.111712329486, 7.673937602898), (10.0, -1.5, 19.883752160998)],
        ),
        ((5.0, 5.0, 1.6), (5.0, 5.0, 9.0), 1.23372924863606, [(5.0, 5.0, 2.464056230593), (5.0, 5.0, 3.794733192202)]),
        (
            (0.0, 0.0, 9.0),
            (3.0, 4.0, 1.6),
            1.7978660855592852,
            [(1.61804735544, 2.15739647392, 7.90915616942), (2.547169811321, 3.396226415094, 5.168020623629)],
        ),
    ];
    for (from, to, length, at) in cases {
        let path = ZoomPath::new(Camera { cx: from.0, cy: from.1, w: from.2 }, Camera { cx: to.0, cy: to.1, w: to.2 }, 1.4);
        assert!(close(path.length, length), "{from:?} to {to:?}: length {} not {length}", path.length);
        for (t, (cx, cy, w)) in [0.25, 0.5].into_iter().zip(at) {
            let got = path.at(t);
            assert!(
                (got.cx - cx).abs() < 1e-9 && (got.cy - cy).abs() < 1e-9 && (got.w - w).abs() < 1e-9,
                "{from:?} to {to:?} at {t}: {got:?}"
            );
        }
    }
}

/// Every path starts and ends exactly at its cameras and stays finite, with
/// the camera's width rising to one peak, if any, and falling: it never dips
/// below the narrower end.
#[hegel::test(test_cases = 500)]
fn paths_end_where_they_should_and_pull_back_once(tc: TestCase) {
    let (from, to, rho) = (draw_camera(&tc), draw_camera(&tc), draw_rho(&tc));
    let path = ZoomPath::new(from, to, rho);
    assert_eq!(path.at(0.0), from);
    assert_eq!(path.at(1.0), to);
    let widths: Vec<f64> = (0..=64)
        .map(|i| path.at(i as f64 / 64.0))
        .map(|c| {
            assert!(c.cx.is_finite() && c.cy.is_finite() && c.w.is_finite() && c.w > 0.0, "{from:?} to {to:?}: {c:?}");
            c.w
        })
        .collect();
    let floor = from.w.min(to.w) * (1.0 - 1e-9);
    assert!(widths.iter().all(|&w| w >= floor), "{from:?} to {to:?} dips below its ends: {widths:?}");
    let peak = widths.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map(|(i, _)| i).unwrap();
    let tolerance = |a: f64| a * 1e-9;
    assert!(widths[..=peak].windows(2).all(|p| p[1] >= p[0] - tolerance(p[0])), "{from:?} to {to:?} isn't rising to its peak: {widths:?}");
    assert!(
        widths[peak..].windows(2).all(|p| p[1] <= p[0] + tolerance(p[0])),
        "{from:?} to {to:?} isn't falling after its peak: {widths:?}"
    );
}

/// Between two workspaces the same size, a farther one pulls the camera
/// back at least as far and takes at least as long.
#[hegel::test(test_cases = 300)]
fn farther_pans_pull_back_further(tc: TestCase) {
    let rho = draw_rho(&tc);
    let w = tc.draw(gs::floats::<f64>().min_value(0.1).max_value(10.0).allow_nan(false).allow_infinity(false));
    let distance = || tc.draw(gs::floats::<f64>().min_value(0.01).max_value(1e3).allow_nan(false).allow_infinity(false));
    let (near, far) = {
        let (a, b) = (distance(), distance());
        (a.min(b), a.max(b))
    };
    let from = Camera { cx: 0.0, cy: 0.0, w };
    let peak = |d: f64| {
        let path = ZoomPath::new(from, Camera { cx: d, cy: 0.0, w }, rho);
        (path.at(0.5).w, path.length)
    };
    let ((near_peak, near_length), (far_peak, far_length)) = (peak(near), peak(far));
    assert!(far_peak >= near_peak * (1.0 - 1e-9), "{far} pulls back to {far_peak}, {near} to {near_peak}");
    assert!(far_length >= near_length * (1.0 - 1e-9));
}

/// A flight lasts its length's time, kept between the shortest and longest;
/// one started mid-flight takes its share of that, never less than its
/// floor nor more than the full time. The same camera is no flight.
#[hegel::test(test_cases = 300)]
fn flights_are_timed_by_their_length(tc: TestCase) {
    let timing = FlightTiming::default();
    let (from, to) = (draw_camera(&tc), draw_camera(&tc));
    let interrupted = tc.draw(gs::booleans());
    match Flight::new(from, to, 0.0, &timing, interrupted) {
        None => assert!(ZoomPath::new(from, to, timing.rho).length < 1e-9),
        Some(flight) => {
            let full = (flight.path.length * timing.ms_per_unit).clamp(timing.min_ms, timing.max_ms);
            assert!(full >= timing.min_ms && full <= timing.max_ms);
            if interrupted {
                assert!(flight.duration_ms <= full);
                assert!(flight.duration_ms >= timing.interrupted_min_ms.min(full));
                assert!(flight.duration_ms <= (full * timing.interrupted_share).max(timing.interrupted_min_ms));
            } else {
                assert_eq!(flight.duration_ms, full);
            }
            assert!(same(flight.camera(0.0), from) && flight.camera(flight.duration_ms) == to);
        }
    }
    assert!(Flight::new(from, from, 0.0, &timing, interrupted).is_none());
}

/// However often the destination changes, and whenever, the camera never
/// jumps: each new flight starts where the camera was. Once the last one's
/// time is up it is at the last destination, and only a flight started
/// mid-flight is shortened.
#[hegel::test(test_cases = 300)]
fn the_camera_flies_from_where_it_is_and_nothing_queues(tc: TestCase) {
    let timing = FlightTiming::default();
    let mut rig = CameraRig::new(draw_camera(&tc));
    let mut now = 0.0;
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(12)) {
        now += tc.draw(gs::floats::<f64>().min_value(0.0).max_value(800.0).allow_nan(false).allow_infinity(false));
        let before = rig.camera(now);
        let was_flying = rig.flying(now);
        let to = draw_camera(&tc);
        rig.fly_to(to, now, &timing);
        // A move too small to see (a millionth of the view) may snap.
        let after = rig.camera(now);
        let unseen = |a: f64, b: f64| (a - b).abs() <= 1e-6 * before.w;
        assert!(
            unseen(after.cx, before.cx) && unseen(after.cy, before.cy) && unseen(after.w, before.w),
            "the camera jumped from {before:?} to {after:?}"
        );
        assert_eq!(rig.destination(), to);
        if let Some(full) = Flight::new(before, to, now, &timing, false) {
            let last = Flight::new(before, to, now, &timing, was_flying).unwrap();
            assert!(rig.flying(now) && rig.flying(now + last.duration_ms - 1e-6) && !rig.flying(now + last.duration_ms));
            if !was_flying {
                assert_eq!(last.duration_ms, full.duration_ms);
            }
        }
    }
    assert_eq!(rig.camera(now + FlightTiming::default().max_ms), rig.destination());
}

/// Timing that gives a flight no time, or a NaN of it, cuts instead of
/// flying, and timing whose shortest is past its longest doesn't panic.
#[test]
fn timing_without_time_cuts() {
    let (from, to) = (Camera { cx: 0.0, cy: 0.0, w: 1.6 }, Camera { cx: 20.0, cy: -3.0, w: 1.6 });
    let base = FlightTiming::default();
    for timing in [
        FlightTiming { min_ms: 0.0, max_ms: 0.0, ..base },
        FlightTiming { max_ms: -5.0, min_ms: -10.0, ..base },
        FlightTiming { ms_per_unit: f64::NAN, min_ms: f64::NAN, max_ms: f64::NAN, ..base },
    ] {
        assert_eq!(Flight::new(from, to, 0.0, &timing, false), None, "{timing:?}");
        let mut rig = CameraRig::new(from);
        rig.fly_to(to, 0.0, &timing);
        assert!(!rig.flying(0.0) && rig.camera(0.0) == to);
    }
    let inverted = FlightTiming { min_ms: 900.0, max_ms: 100.0, ..base };
    assert_eq!(Flight::new(from, to, 0.0, &inverted, false).unwrap().duration_ms, 100.0);
}

/// Between cameras with no finite path (one 0 wide or less, or not
/// finite), there is no flight: the camera cuts rather than going NaN.
#[test]
fn cameras_without_a_finite_path_cut() {
    let good = Camera { cx: 0.0, cy: 0.0, w: 1.6 };
    for bad in [
        Camera { w: 0.0, ..good },
        Camera { cx: 20.0, w: 0.0, ..good },
        Camera { cx: 20.0, w: -1.0, ..good },
        Camera { cx: f64::NAN, ..good },
        Camera { w: f64::INFINITY, ..good },
    ] {
        for (from, to) in [(good, bad), (bad, good)] {
            assert_eq!(Flight::new(from, to, 0.0, &FlightTiming::default(), false), None, "{from:?} to {to:?}");
        }
    }
}

/// Flights ease out: halfway through its time, a flight is seven eighths of
/// the way along its path.
#[test]
fn flights_ease_out() {
    let (from, to) = (Camera { cx: 0.0, cy: 0.0, w: 1.6 }, Camera { cx: 20.0, cy: -3.0, w: 1.6 });
    let flight = Flight::new(from, to, 100.0, &FlightTiming::default(), false).unwrap();
    assert_eq!(ease_out(0.5), 0.875);
    assert!(same(flight.camera(100.0 + flight.duration_ms / 2.0), flight.path.at(0.875)));
}

// ---------- logical layout ----------

fn entity(kind: &str, id: impl std::fmt::Display) -> EntityRef {
    EntityRef::new("p", kind, id.to_string())
}

fn segment(loop_name: &str, entity: EntityRef) -> PlacementSegment {
    PlacementSegment { loop_name: loop_name.to_owned(), entity }
}

/// An entry at the end of `segments`: each a node keyed by its subject,
/// named by the loop or rule placing it.
fn entry(section: &str, segments: Vec<PlacementSegment>, workspace: u64) -> OverviewEntry {
    OverviewEntry {
        section: section.to_owned(),
        unplaced: segments.len() == 1 && segments[0].loop_name == UNPLACED_WORKSPACES_SECTION,
        path: segments
            .iter()
            .map(|s| OverviewStep {
                key: PlacementKey::Subject(s.entity.clone()),
                entity: s.entity.clone(),
                label: format!("{} {}", s.entity.kind, s.entity.id),
            })
            .collect(),
        workspace_id: tab_workspace_id(workspace),
        presented: Presented { status: Some("running".into()), ..Presented::default() },
    }
}

/// A sidebar's worth of live workspaces: a tree of projects, convoys and
/// vessels, some of whose nodes are open, some projects under a local
/// section as local groups are; some open workspaces also listed flat in an
/// attention section; some nothing places.
fn draw_entries(tc: &TestCase) -> Vec<OverviewEntry> {
    let mut next = 0;
    let mut open = || {
        next += 1;
        next
    };
    let mut tree = vec![];
    for p in 0..tc.draw(gs::integers::<usize>().max_value(4)) {
        let section =
            tc.draw(gs::booleans()).then(|| segment("section", entity(LOCAL_SECTION_KIND, tc.draw(gs::integers::<usize>().max_value(1)))));
        let path = |rest: Vec<PlacementSegment>| section.iter().cloned().chain(rest).collect::<Vec<_>>();
        let project = segment("project", entity("project", p));
        if tc.draw(gs::booleans()) {
            tree.push(entry("tree", path(vec![project.clone()]), open()));
        }
        for c in 0..tc.draw(gs::integers::<usize>().max_value(4)) {
            let convoy = segment("convoy", entity("convoy", format!("{p}.{c}")));
            if tc.draw(gs::booleans()) {
                tree.push(entry("tree", path(vec![project.clone(), convoy.clone()]), open()));
            }
            for v in 0..tc.draw(gs::integers::<usize>().max_value(3)) {
                if tc.draw(gs::booleans()) {
                    let vessel = segment("vessel", entity("vessel", format!("{p}.{c}.{v}")));
                    tree.push(entry("tree", path(vec![project.clone(), convoy.clone(), vessel]), open()));
                }
            }
        }
    }
    let mut attention = vec![];
    for listed in &tree {
        if tc.draw(gs::booleans()) {
            let last = listed.path.last().unwrap();
            let mut flat = entry("attention", vec![segment("attention", last.entity.clone())], 0);
            flat.workspace_id = listed.workspace_id;
            attention.push(flat);
        }
    }
    let unplaced: Vec<_> = (0..tc.draw(gs::integers::<usize>().max_value(2)))
        .map(|_| {
            let id = open();
            entry(UNPLACED_WORKSPACES_SECTION, vec![segment(UNPLACED_WORKSPACES_SECTION, entity(".workspace", id))], id)
        })
        .collect();
    let mut all = if tc.draw(gs::booleans()) { [attention, tree].concat() } else { [tree, attention].concat() };
    all.extend(unplaced);
    all
}

/// How many local sections a path starts with.
fn sections(path: &[OverviewStep]) -> usize {
    path.iter().take_while(|s| s.entity.kind == LOCAL_SECTION_KIND).count()
}

fn shown(layout: &LogicalLayout) -> Vec<WorkspaceId> {
    layout.groups.iter().flat_map(|g| g.clusters.iter()).flat_map(|c| c.tiles.iter()).map(|t| t.workspace_id).collect()
}

/// Every open workspace is in the layout once, shown or hidden, at its
/// deepest place in the sidebar: its group is the top of that path below
/// any local sections, headed by that node's label, and its cluster the
/// path's first two steps below them. Workspaces nothing places are grouped
/// together under one heading.
#[hegel::test(test_cases = 300)]
fn each_workspace_is_placed_once_by_its_hierarchy(tc: TestCase) {
    let entries = draw_entries(&tc);
    let layout = logical_layout(&entries, &[], None, &BTreeSet::new());
    let mut seen = BTreeMap::new();
    for group in &layout.groups {
        for cluster in &group.clusters {
            assert!(!cluster.collapsed && cluster.tiles.len() == cluster.count, "nothing is collapsed, and all is open");
            for tile in &cluster.tiles {
                assert!(
                    seen.insert(tile.workspace_id, (group.key.clone(), cluster.key.clone())).is_none(),
                    "{:?} twice",
                    tile.workspace_id
                );
            }
        }
    }
    let open: BTreeSet<_> = entries.iter().map(|e| e.workspace_id).collect();
    assert_eq!(seen.keys().copied().collect::<BTreeSet<_>>(), open);
    for (workspace, (group, cluster)) in seen {
        // The first of its deepest places.
        let places = || entries.iter().filter(|e| e.workspace_id == workspace);
        let depth = places().map(|e| e.path.len()).max().unwrap();
        let deepest = places().find(|e| e.path.len() == depth).unwrap();
        if deepest.section == UNPLACED_WORKSPACES_SECTION {
            assert_eq!(group.head, None);
            let heading = &layout.groups.iter().find(|g| g.key == group).unwrap().heading;
            assert_eq!(heading, OTHER_WORKSPACES);
        } else {
            let start = sections(&deepest.path);
            assert_eq!(group.head.as_ref(), deepest.path.get(start).map(|s| &s.entity));
            assert_eq!(cluster, deepest.path[deepest.path.len().min(start + 2) - 1].key);
            let heading = &layout.groups.iter().find(|g| g.key == group).unwrap().heading;
            assert_eq!(heading, &deepest.path[start].label);
        }
    }
    // A group head's own workspace is its own cluster; no two clusters share a key.
    for group in &layout.groups {
        let keys: BTreeSet<_> = group.clusters.iter().map(|c| &c.key).collect();
        assert_eq!(keys.len(), group.clusters.len());
        for cluster in &group.clusters {
            let head = group.key.head.clone().map(PlacementKey::Subject);
            assert_eq!(cluster.is_group_head, head.as_ref() == Some(&cluster.key));
        }
    }
}

/// Tiles keep sidebar order: the order of each workspace's deepest place.
#[hegel::test(test_cases = 200)]
fn tiles_keep_sidebar_order_within_their_cluster(tc: TestCase) {
    let entries = draw_entries(&tc);
    let layout = logical_layout(&entries, &[], None, &BTreeSet::new());
    let place = |id: WorkspaceId| {
        let deepest = entries.iter().filter(|e| e.workspace_id == id).map(|e| e.path.len()).max().unwrap();
        entries.iter().position(|e| e.workspace_id == id && e.path.len() == deepest).unwrap()
    };
    for cluster in layout.groups.iter().flat_map(|g| g.clusters.iter()) {
        let order: Vec<_> = cluster.tiles.iter().map(|t| place(t.workspace_id)).collect();
        assert!(order.windows(2).all(|p| p[0] < p[1]), "{order:?}");
    }
}

/// A collapsed cluster takes one slot and shows none of its workspaces,
/// unless it holds the current one; the current workspace is always shown,
/// and collapsing moves nothing between clusters.
#[hegel::test(test_cases = 300)]
fn collapsing_hides_all_but_never_the_current(tc: TestCase) {
    let entries = draw_entries(&tc);
    let open = logical_layout(&entries, &[], None, &BTreeSet::new());
    let keys: Vec<PlacementKey> = open.groups.iter().flat_map(|g| g.clusters.iter()).map(|c| c.key.clone()).collect();
    let collapsed: BTreeSet<PlacementKey> = keys.iter().filter(|_| tc.draw(gs::booleans())).cloned().collect();
    let all = shown(&open);
    let current = (!all.is_empty() && tc.draw(gs::booleans())).then(|| all[tc.draw(gs::integers::<usize>().max_value(all.len() - 1))]);
    let layout = logical_layout(&entries, &[], current, &collapsed);
    if let Some(current) = current {
        assert!(shown(&layout).contains(&current));
        let tiles: Vec<_> = layout.groups.iter().flat_map(|g| g.clusters.iter()).flat_map(|c| c.tiles.iter()).collect();
        assert_eq!(tiles.iter().filter(|t| t.current).count(), 1);
        assert!(tiles.iter().any(|t| t.current && t.workspace_id == current));
    }
    for (before, after) in open.groups.iter().flat_map(|g| g.clusters.iter()).zip(layout.groups.iter().flat_map(|g| g.clusters.iter())) {
        assert_eq!((&before.key, before.count), (&after.key, after.count));
        let ids = |tiles: &[Tile]| tiles.iter().map(|t| t.workspace_id).collect::<Vec<_>>();
        let holds_current = before.tiles.iter().any(|t| Some(t.workspace_id) == current);
        assert_eq!(after.current, holds_current);
        let collapses = collapsed.contains(&after.key) && !holds_current;
        assert_eq!(after.collapsed, collapses);
        if collapses {
            assert!(after.tiles.is_empty());
            assert_eq!(after.slots(), 1);
        } else {
            assert_eq!(ids(&after.tiles), ids(&before.tiles));
            assert_eq!(after.slots(), before.count);
        }
    }
}

/// Subjects open in no workspace add no tiles and move none: the default
/// Structure shows the open items, and the sidebar places what it shows.
#[hegel::test(test_cases = 200)]
fn subjects_with_no_workspace_change_nothing(tc: TestCase) {
    let entries = draw_entries(&tc);
    let mut pool: Vec<EntityRef> = entries.iter().flat_map(|e| e.path.iter().map(|s| s.entity.clone())).collect();
    pool.extend((0..4).map(|i| entity("vessel", format!("loose {i}"))));
    let pick = |tc: &TestCase| pool[tc.draw(gs::integers::<usize>().max_value(pool.len() - 1))].clone();
    let subjects: Vec<Subject> = (0..tc.draw(gs::integers::<usize>().max_value(8)))
        .map(|i| Subject { entity: pick(&tc), parent: tc.draw(gs::booleans()).then(|| pick(&tc)), label: format!("subject {i}") })
        .collect();
    let none = BTreeSet::new();
    assert_eq!(logical_layout(&entries, &subjects, None, &none), logical_layout(&entries, &[], None, &none));
}

/// From a real sidebar, where a convoy of one vessel shows as its vessel: a
/// workspace bound to a vessel is grouped under its project, in its own
/// cluster, titled by its label; one nothing binds is under the other
/// workspaces.
#[test]
fn a_sidebars_workspaces_group_by_project() {
    let shape = Shape { projects: 2, convoys_per_project: 2, change_request_every: 0, role_every: 0, active_every: 1, attention_every: 0 };
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    sidebar.apply(0, PROVIDER, fleet(shape, 4)).unwrap();
    let workspaces = (0..3)
        .map(|position| Workspace {
            id: tab_workspace_id(position + 1),
            position: position as usize,
            name: format!("w{position}"),
            selected: position == 0,
        })
        .collect();
    sidebar.observe(workspaces, vec![]);
    for (tab, vessel) in [(1, 0), (2, 3)] {
        let id = format!("fleet/convoy-{vessel:08x}");
        let mut bind = patch("vessel", &id, vec![(".host.kind".into(), text("vessel")), (".host.id".into(), text(id.clone()))]);
        bind.target = MetadataTarget::Tab(tab_workspace_id(tab));
        bind.source_id = "host".into();
        sidebar.apply(0, PROVIDER, [bind]).unwrap();
    }
    let entries = entries(&sidebar.snapshot_shared().surface);
    let layout = logical_layout(&entries, &[], Some(tab_workspace_id(1)), &BTreeSet::new());
    let find = |id: u64| {
        layout
            .groups
            .iter()
            .find_map(|g| {
                g.clusters.iter().find_map(|c| c.tiles.iter().find(|t| t.workspace_id == tab_workspace_id(id)).map(|t| (g, c, t)))
            })
            .unwrap_or_else(|| panic!("workspace {id} isn't in {layout:#?}"))
    };
    let (group, cluster, tile) = find(1);
    assert_eq!(group.heading, "project 0");
    assert_eq!(cluster.key.subject().unwrap().id, "fleet/convoy-00000000");
    assert_eq!((tile.title.as_str(), tile.kind.as_str(), tile.current), ("work", "vessel", true));
    assert_eq!(find(2).0.heading, "project 1");
    assert_eq!(find(3).0.heading, OTHER_WORKSPACES);
}

// ---------- scene ----------

fn draw_options(tc: &TestCase) -> SceneOptions {
    SceneOptions {
        mode: if tc.draw(gs::booleans()) { ViewMode::Rows } else { ViewMode::Grid },
        aspect: tc.draw(gs::floats::<f64>().min_value(0.5).max_value(3.5).allow_nan(false).allow_infinity(false)),
        packing: if tc.draw(gs::booleans()) { GridPacking::Shelves } else { GridPacking::Treemap },
        keep_clusters_whole: tc.draw(gs::booleans()),
        size_limit: tc.draw(gs::floats::<f64>().min_value(1.0).max_value(3.0).allow_nan(false).allow_infinity(false)),
        readable_share: tc.draw(gs::sampled_from(vec![0.0, 0.05, 0.12, 0.3, 1.0])),
        ..SceneOptions::default()
    }
}

fn draw_slides(tc: &TestCase, layout: &LogicalLayout) -> BTreeMap<GroupKey, f64> {
    layout
        .groups
        .iter()
        .filter(|_| tc.draw(gs::booleans()))
        .map(|g| (g.key.clone(), tc.draw(gs::floats::<f64>().min_value(-200.0).max_value(50.0).allow_nan(false).allow_infinity(false))))
        .collect()
}

/// Every shown workspace has one tile, the viewport's shape, with its label
/// under it: 1 high in rows; in a grid, the same size within a group, the
/// largest 1 high, and one size everywhere on shelves. Tiles, labels and
/// headings never overlap one another; each cluster's region covers its
/// tiles; everything is inside the scene's bounds and its group's.
#[hegel::test(test_cases = 300)]
fn scenes_place_every_shown_workspace_once_without_overlaps(tc: TestCase) {
    let entries = draw_entries(&tc);
    let layout = logical_layout(&entries, &[], None, &BTreeSet::new());
    let options = draw_options(&tc);
    let scene = scene(&layout, &options, &draw_slides(&tc, &layout));
    let ids: Vec<_> = scene.tiles.iter().map(|t| t.workspace_id).collect();
    assert_eq!(ids, shown(&layout));
    let mut boxes = vec![];
    let grid = options.mode == ViewMode::Grid;
    let tallest = scene.tiles.iter().map(|t| t.rect.height()).fold(0.0, f64::max);
    if !scene.tiles.is_empty() {
        assert!(close(tallest, 1.0), "the largest tiles are {tallest} high");
    }
    for tile in &scene.tiles {
        assert!(close(tile.rect.width(), options.aspect * tile.rect.height()), "{tile:?} isn't the viewport's shape");
        assert!(if grid { tile.rect.height() <= 1.0 + 1e-9 } else { close(tile.rect.height(), 1.0) });
        let first = scene.tiles.iter().find(|t| t.group == tile.group).unwrap();
        let shelves = options.packing == GridPacking::Shelves;
        assert!(close(tile.rect.height(), if grid && !shelves { first.rect.height() } else { tallest }));
        assert!(tile.label.y0 >= tile.rect.y1 && close(tile.label.x0, tile.rect.x0));
        let group = &scene.groups[tile.group];
        assert!(group.bounds.contains(&tile.rect) && group.bounds.contains(&tile.label) && scene.bounds.contains(&group.bounds));
        let region = &group.regions[tile.cluster];
        let is_head = layout.groups[tile.group].clusters[tile.cluster].is_group_head;
        assert_eq!(region.is_empty(), is_head);
        assert!(is_head || region.iter().any(|r| r.contains(&tile.rect)), "{tile:?} outside its region {region:?}");
        boxes.push(tile.rect);
        boxes.push(tile.label);
    }
    for group in &scene.groups {
        // A grid's heading runs across its block, a row's across the row.
        boxes.push(SceneRect { y1: group.heading.y1 - 1e-6, ..group.heading });
    }
    for (i, a) in boxes.iter().enumerate() {
        for b in &boxes[i + 1..] {
            assert!(!a.overlaps(b), "{a:?} overlaps {b:?}");
        }
    }
}

/// Sizes that can't make a scene (a zero, negative or NaN aspect) take
/// their defaults and no columns is one, so every tile and camera stays
/// finite.
#[hegel::test(test_cases = 100)]
fn unusable_sizes_take_their_defaults(tc: TestCase) {
    let entries = draw_entries(&tc);
    let layout = logical_layout(&entries, &[], None, &BTreeSet::new());
    let bad = || tc.draw(gs::sampled_from(vec![0.0, -1.0, f64::NAN, f64::INFINITY]));
    let options = SceneOptions { aspect: bad(), row_window_tiles: bad(), size_limit: bad(), readable_share: bad(), ..draw_options(&tc) };
    let scene = scene(&layout, &options, &BTreeMap::new());
    let defaults = SceneOptions::default();
    let chosen =
        SceneOptions { mode: options.mode, packing: options.packing, keep_clusters_whole: options.keep_clusters_whole, ..defaults };
    assert_eq!(scene.options, chosen);
    let finite = |c: Camera| c.cx.is_finite() && c.cy.is_finite() && c.w.is_finite() && c.w > 0.0;
    assert!(finite(scene.overview_camera(None, None, None)));
    for tile in &scene.tiles {
        assert!(close(tile.rect.width(), defaults.aspect * tile.rect.height()) && tile.rect.height() > 0.0);
        assert!(finite(scene.rest_camera(tile.workspace_id).unwrap()));
        assert!(finite(scene.overview_camera(Some(tile.workspace_id), None, None)));
    }
}

/// Rows: a row's slide stays within its range, which lets its last tile
/// reach the overview's window and no further; a row that fits doesn't
/// slide. A cluster's tiles sit side by side, in order.
#[hegel::test(test_cases = 300)]
fn rows_slide_within_their_range(tc: TestCase) {
    let entries = draw_entries(&tc);
    let layout = logical_layout(&entries, &[], None, &BTreeSet::new());
    let options = SceneOptions { mode: ViewMode::Rows, ..draw_options(&tc) };
    let scene = scene(&layout, &options, &draw_slides(&tc, &layout));
    for (gi, group) in scene.groups.iter().enumerate() {
        assert!(group.slide <= 0.0 && group.slide >= group.slide_min);
        let tiles: Vec<_> = scene.tiles.iter().filter(|t| t.group == gi).collect();
        let window = scene.row_window(gi).unwrap();
        if let Some(last) = tiles.last() {
            let unslid = last.rect.x1 - group.slide;
            assert!(close(group.slide_min, (window.x1 - unslid).min(0.0)));
        }
        assert!(tiles.windows(2).all(|p| p[0].rect.x1 < p[1].rect.x0 && close(p[0].rect.y0, p[1].rect.y0)));
    }
}

/// A workspace at rest fills the camera exactly. Rows: sliding a tile into
/// view puts it inside its row's window, and does nothing when it is
/// already there. The overview's camera shows the current workspace's tile
/// once its row has slid to it, and a group's camera shows the whole group.
/// Grid: the overview fits the whole scene unless the current tile would
/// be narrower than the readable share of it; then the tile is exactly that
/// share, and the camera stays within the scene.
#[hegel::test(test_cases = 300)]
fn cameras_show_what_they_are_for(tc: TestCase) {
    let entries = draw_entries(&tc);
    let layout = logical_layout(&entries, &[], None, &BTreeSet::new());
    let options = draw_options(&tc);
    let mut slides = draw_slides(&tc, &layout);
    let first = scene(&layout, &options, &slides);
    if first.tiles.is_empty() {
        return;
    }
    let pick = first.tiles[tc.draw(gs::integers::<usize>().max_value(first.tiles.len() - 1))].workspace_id;
    let rest = first.rest_camera(pick).unwrap();
    assert!(close(rest.view(options.aspect).width(), first.tile(pick).unwrap().rect.width()));
    assert!(same(Camera::fit(&first.tile(pick).unwrap().rect, options.aspect, 1.0), rest));
    if let Some((key, slide)) = first.slide_into(pick) {
        slides.insert(key, slide);
    }
    let scene = scene(&layout, &options, &slides);
    assert_eq!(scene.slide_into(pick), None);
    let tile = scene.tile(pick).unwrap();
    if options.mode == ViewMode::Rows {
        assert!(scene.row_window(tile.group).unwrap().contains(&SceneRect { y0: tile.rect.y0, y1: tile.rect.y1, ..tile.rect }));
    }
    let overview = scene.overview_camera(Some(pick), None, None).view(options.aspect);
    assert!(overview.contains(&tile.rect), "the overview {overview:?} doesn't show {tile:?}");
    if options.mode == ViewMode::Grid {
        let fit = Camera::fit(&scene.bounds, options.aspect, 1.0);
        if tile.rect.width() < options.readable_share * fit.w {
            assert!(close(tile.rect.width() / overview.width(), options.readable_share));
            let inside = |lo: f64, hi: f64, v0: f64, v1: f64| v0 >= lo - 1e-9 && v1 <= hi + 1e-9 || close((lo + hi) / 2.0, (v0 + v1) / 2.0);
            let b = scene.bounds;
            assert!(
                inside(b.x0, b.x1, overview.x0, overview.x1) && inside(b.y0, b.y1, overview.y0, overview.y1),
                "{overview:?} leaves {b:?}"
            );
        } else {
            assert!(same(scene.overview_camera(Some(pick), None, None), fit));
        }
    }
    let group = tc.draw(gs::integers::<usize>().max_value(scene.groups.len() - 1));
    assert!(scene.group_camera(group).unwrap().view(options.aspect).contains(&scene.groups[group].bounds));
}

// ---------- grid packings ----------

fn tile_count(group: &Group) -> usize {
    group.clusters.iter().map(|c| c.tiles.len()).sum()
}

fn block_rect(block: &grid::Block, aspect: f64) -> SceneRect {
    let size = grid::Geometry { aspect };
    SceneRect {
        x0: block.x,
        y0: block.y,
        x1: block.x + size.width(block.columns) * block.t,
        y1: block.y + size.height(block.rows) * block.t,
    }
}

/// Both packings put every group's block inside the region (the viewport's
/// shape, 1 high), in sidebar order, reading across then down, without
/// overlapping; shelves give every tile one size. Each tile has its own
/// cell, in order across its block's rows. Kept whole, a cluster no wider
/// than a row is on one row.
#[hegel::test(test_cases = 300)]
fn grid_packings_fit_the_region_in_order(tc: TestCase) {
    let groups = logical_layout(&draw_entries(&tc), &[], None, &BTreeSet::new()).groups;
    let aspect = tc.draw(gs::floats::<f64>().min_value(0.5).max_value(3.5).allow_nan(false).allow_infinity(false));
    let keep_whole = tc.draw(gs::booleans());
    let shelves = tc.draw(gs::booleans());
    let limit = tc.draw(gs::floats::<f64>().min_value(1.0).max_value(3.0).allow_nan(false).allow_infinity(false));
    let blocks = if shelves { grid::shelves(&groups, aspect, keep_whole) } else { grid::treemap(&groups, aspect, keep_whole, limit) };
    assert_eq!(blocks.len(), groups.len());
    let region = SceneRect { x0: 0.0, y0: 0.0, x1: aspect, y1: 1.0 };
    let rects: Vec<_> = blocks.iter().map(|b| block_rect(b, aspect)).collect();
    for ((block, group), rect) in blocks.iter().zip(&groups).zip(&rects) {
        assert!(block.t > 0.0 && block.t.is_finite(), "{block:?}");
        assert!(region.contains(rect), "{rect:?} is outside {region:?}");
        if shelves {
            assert!(close(block.t, blocks[0].t));
        }
        assert_eq!(block.cells.len(), tile_count(group));
        assert!(block.cells.iter().all(|&(c, r)| c < block.columns && r < block.rows));
        assert!(block.cells.windows(2).all(|p| (p[0].1, p[0].0) < (p[1].1, p[1].0)), "cells out of order: {:?}", block.cells);
        let mut cells = block.cells.iter();
        for cluster in &group.clusters {
            let rows: BTreeSet<usize> = cluster.tiles.iter().map(|_| cells.next().unwrap().1).collect();
            if keep_whole && cluster.tiles.len() <= block.columns {
                assert_eq!(rows.len(), 1, "a cluster of {} split in {} columns", cluster.tiles.len(), block.columns);
            }
        }
    }
    for (i, a) in rects.iter().enumerate() {
        for b in &rects[i + 1..] {
            assert!(!a.overlaps(b), "{a:?} overlaps {b:?}");
        }
    }
    for pair in rects.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        assert!(b.x0 >= a.x1 - 1e-9 || b.y0 >= a.y1 - 1e-9, "{b:?} comes before {a:?}");
    }
}

/// The treemap's breaks give the most tile area of any breaks whose tile
/// sizes keep within the limit, or of any breaks at all when none do.
#[hegel::test(test_cases = 200)]
fn the_treemap_picks_the_best_breaks(tc: TestCase) {
    let groups = logical_layout(&draw_entries(&tc), &[], None, &BTreeSet::new()).groups;
    let g = groups.len();
    if g == 0 {
        return;
    }
    let aspect = tc.draw(gs::floats::<f64>().min_value(0.5).max_value(3.5).allow_nan(false).allow_infinity(false));
    let keep_whole = tc.draw(gs::booleans());
    let limit = tc.draw(gs::floats::<f64>().min_value(1.0).max_value(3.0).allow_nan(false).allow_infinity(false));
    let area = |blocks: &[grid::Block]| blocks.iter().zip(&groups).map(|(b, g)| tile_count(g) as f64 * aspect * b.t * b.t).sum::<f64>();
    let within = |blocks: &[grid::Block]| {
        let ts = blocks.iter().map(|b| b.t);
        ts.clone().fold(0.0, f64::max) <= ts.fold(f64::INFINITY, f64::min) * limit * (1.0 + 1e-9)
    };
    let chosen = grid::treemap(&groups, aspect, keep_whole, limit);
    let others: Vec<_> = (0..1usize << (g - 1))
        .map(|mask| {
            let starts: Vec<usize> = std::iter::once(0).chain((1..g).filter(|k| mask & (1 << (k - 1)) != 0)).collect();
            grid::treemap_with_breaks(&groups, aspect, keep_whole, &starts)
        })
        .collect();
    let any_within = others.iter().any(|o| within(o));
    assert_eq!(within(&chosen), any_within);
    for other in others.iter().filter(|o| !any_within || within(o)) {
        assert!(area(&chosen) >= area(other) * (1.0 - 1e-9), "{} beats the chosen {}", area(other), area(&chosen));
    }
}

/// A one-tile group beside a hundred-tile one still gets tiles inside its
/// rectangle: the margin never leaves it no room.
#[test]
fn a_tiny_group_beside_a_huge_one_fits() {
    let mut entries = vec![entry("tree", vec![segment("project", entity("project", 0))], 1)];
    for v in 0..100 {
        entries.push(entry("tree", vec![segment("project", entity("project", 1)), segment("vessel", entity("vessel", v))], v + 2));
    }
    let groups = logical_layout(&entries, &[], None, &BTreeSet::new()).groups;
    assert_eq!(groups.iter().map(tile_count).collect::<Vec<_>>(), [1, 100]);
    for aspect in [0.5, 1.6, 3.5] {
        let region = SceneRect { x0: 0.0, y0: 0.0, x1: aspect, y1: 1.0 };
        let blocks = grid::treemap(&groups, aspect, true, 2.0);
        assert_eq!(blocks.len(), 2);
        for block in &blocks {
            assert!(block.t > 0.0 && block.t.is_finite(), "{block:?}");
            assert!(region.contains(&block_rect(block, aspect)), "{block:?} is outside {region:?}");
        }
    }
}

/// A grid zoomed in on a tile too narrow to read pans both ways, as far as
/// the scene goes; rows only pan down.
#[test]
fn a_zoomed_grid_pans_both_ways() {
    let project = || segment("project", entity("project", 0));
    let entries: Vec<_> = (1..=30).map(|i| entry("tree", vec![project(), segment("convoy", entity("convoy", i))], i)).collect();
    let mut window = OverviewWindow::default();
    window.set_view_mode(ViewMode::Grid, 0.0);
    window.set_grid(GridPacking::Shelves, 0.4, 1.0, 0.0);
    window.update(entries, Some(tab_workspace_id(1)), 1.6, 0.0);
    window.open(0.0);
    let bounds = window.scene().bounds;
    let start = window.target().unwrap();
    assert!(start.w < bounds.width(), "the overview zooms in on the current tile");
    window.pan(0.5, 0.5);
    let moved = window.target().unwrap();
    assert!(moved.cx > start.cx && moved.cy > start.cy, "{start:?} to {moved:?}");
    window.pan(1e6, 1e6);
    let far = window.target().unwrap().view(1.6);
    assert!(close(far.x1, bounds.x1) && close(far.y1, bounds.y1), "{far:?} isn't at the end of {bounds:?}");
    window.set_view_mode(ViewMode::Rows, 0.0);
    let rows = window.target().unwrap();
    window.pan(5.0, 0.0);
    assert_eq!(window.target().unwrap().cx, rows.cx);
}

/// A pan while the whole grid fits moves nothing, so when the grid later
/// zooms in it does so on the current tile, not where that pan pointed.
#[test]
fn a_pan_while_the_grid_fits_is_forgotten() {
    let project = || segment("project", entity("project", 0));
    let entries: Vec<_> = (1..=30).map(|i| entry("tree", vec![project(), segment("convoy", entity("convoy", i))], i)).collect();
    let window = |pan: bool| {
        let mut window = OverviewWindow::default();
        window.set_view_mode(ViewMode::Grid, 0.0);
        window.set_grid(GridPacking::Shelves, 0.0, 1.0, 0.0);
        window.update(entries.clone(), Some(tab_workspace_id(1)), 1.6, 0.0);
        window.open(0.0);
        if pan {
            let fit = window.target().unwrap();
            window.pan(0.5, 0.5);
            assert_eq!(window.target().unwrap(), fit, "the whole grid fits");
        }
        window.set_grid(GridPacking::Shelves, 0.4, 1.0, 0.0);
        window.target().unwrap()
    };
    assert_eq!(window(true), window(false));
}

// ---------- a window's overview ----------

fn near(a: Camera, b: Camera) -> bool {
    let tolerance = 1e-6 * a.w.max(b.w);
    (a.cx - b.cx).abs() <= tolerance && (a.cy - b.cy).abs() <= tolerance && (a.w - b.w).abs() <= tolerance
}

/// Switching workspaces flies the camera from the old workspace's tile to
/// the new one's, and without motion it cuts.
#[test]
fn switching_flies_between_tiles_unless_motion_is_off() {
    let entries = vec![
        entry("tree", vec![segment("project", entity("project", 0))], 1),
        entry("tree", vec![segment("project", entity("project", 0)), segment("convoy", entity("convoy", 0))], 2),
    ];
    for motion in [true, false] {
        let mut window = OverviewWindow::default();
        window.set_motion(motion);
        window.update(entries.clone(), Some(tab_workspace_id(1)), 1.6, 0.0);
        let first = window.scene().rest_camera(tab_workspace_id(1)).unwrap();
        assert_eq!(window.camera(0.0), Some(first));
        assert!(window.settled(0.0));
        window.update(entries.clone(), Some(tab_workspace_id(2)), 1.6, 1000.0);
        let second = window.scene().rest_camera(tab_workspace_id(2)).unwrap();
        assert_eq!(window.flying(1000.0), motion);
        assert_eq!(window.camera(1000.0), Some(if motion { first } else { second }));
        assert_eq!(window.settled(1000.0), !motion);
        assert_eq!(window.camera(2000.0), Some(second));
        assert!(window.settled(2000.0));
    }
}

/// Whatever the host and the user do, in any order and at any time:
/// - the camera is always somewhere finite once there is anything to show;
/// - flying moves (a switch, opening, going back, a group, a pick) and
///   changes of layout (workspaces coming and going, a collapse, a view
///   mode, a packing) never jump it, while motion is on;
/// - at rest, once the layout has settled, it is where the mode says, and
///   the host draws the workspace as itself exactly when it is open and
///   still;
/// - every flight ends within the longest flight's time, and every change
///   of layout within its own;
/// - panning the overview cuts, even mid-flight; changing the view mode or
///   the grid's packing flies, and cuts without motion or while the window
///   rests on its workspace;
/// - going back from the overview opens the current workspace, and back
///   from an open workspace does nothing;
/// - a drag stretches only one way, past one end, and never in an open
///   workspace; let go, it comes to rest;
/// - zooming a grid by hand cuts, and Fit all flies.
#[hegel::test(test_cases = 300)]
fn a_windows_camera_follows_its_mode(tc: TestCase) {
    let mut entries = draw_entries(&tc);
    let mut window = OverviewWindow::default();
    let mut now = 0.0;
    let mut aspect = 1.6;
    let mut motion = true;
    let pick = |tc: &TestCase, window: &OverviewWindow| {
        let tiles = &window.scene().tiles;
        (!tiles.is_empty()).then(|| tiles[tc.draw(gs::integers::<usize>().max_value(tiles.len() - 1))].workspace_id)
    };
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(25)) {
        now += tc.draw(gs::sampled_from(&[0.0, 16.0, 100.0, 300.0, 1000.0][..]));
        let before = window.camera(now);
        let flies = match tc.draw(gs::integers::<u8>().max_value(17)) {
            0 => {
                let current = pick(&tc, &window).or_else(|| entries.first().map(|e| e.workspace_id));
                let switched = current != window.current();
                window.update(entries.clone(), current, aspect, now);
                switched
            }
            1 => {
                entries = draw_entries(&tc);
                let current = window.current().filter(|c| entries.iter().any(|e| e.workspace_id == *c));
                window.update(entries.clone(), current, aspect, now);
                true
            }
            2 => {
                window.open(now);
                true
            }
            3 => {
                let mode = window.mode().clone();
                let handled = window.back(now);
                assert_eq!(handled, mode != OverviewMode::Workspace);
                if mode == OverviewMode::Overview {
                    assert_eq!(window.mode(), &OverviewMode::Workspace);
                }
                true
            }
            4 if !window.scene().groups.is_empty() => {
                window.zoom_group(tc.draw(gs::integers::<usize>().max_value(window.scene().groups.len() - 1)), now);
                true
            }
            5 => {
                if let Some(id) = pick(&tc, &window) {
                    window.pick(id, now);
                    assert_eq!(window.current(), Some(id));
                }
                true
            }
            6 if !window.scene().groups.is_empty() => {
                let group = tc.draw(gs::integers::<usize>().max_value(window.scene().groups.len() - 1));
                window.slide(
                    group,
                    tc.draw(gs::floats::<f64>().min_value(-20.0).max_value(20.0).allow_nan(false).allow_infinity(false)),
                    now,
                );
                false
            }
            7 => {
                // An overview with nothing to show has nowhere to pan to.
                let overview = *window.mode() == OverviewMode::Overview && window.target().is_some();
                let by = || tc.draw(gs::floats::<f64>().min_value(-10.0).max_value(10.0).allow_nan(false).allow_infinity(false));
                window.pan(by(), by());
                // Panning the overview is a cut, even mid-flight.
                assert!(!overview || !window.flying(now));
                false
            }
            11 => {
                let packing = if tc.draw(gs::booleans()) { GridPacking::Shelves } else { GridPacking::Treemap };
                let at_rest = window.settled(now);
                let changes = window.scene().options.packing != packing && window.target().is_some();
                window.set_grid(
                    packing,
                    tc.draw(gs::sampled_from(vec![0.0, 0.1, 0.3, f64::NAN])),
                    tc.draw(gs::sampled_from(vec![1.0, 0.5, 0.0, f64::NAN])),
                    now,
                );
                assert_eq!(window.scene().options.packing, packing);
                // Without motion a new packing is a cut, even mid-flight, and
                // at rest on the workspace, which shows none of the scene.
                assert!((motion && !at_rest) || !changes || !window.flying(now));
                changes && !at_rest
            }
            10 => {
                let mode = if tc.draw(gs::booleans()) { ViewMode::Rows } else { ViewMode::Grid };
                let at_rest = window.settled(now);
                let changes = window.scene().options.mode != mode && window.target().is_some();
                window.set_view_mode(mode, now);
                assert_eq!(window.scene().options.mode, mode);
                // Without motion a new view mode is a cut, even mid-flight, and
                // at rest on the workspace, which shows none of the scene.
                assert!((motion && !at_rest) || !changes || !window.flying(now));
                changes && !at_rest
            }
            8 if !window.layout().groups.is_empty() => {
                let group = tc.draw(gs::integers::<usize>().max_value(window.layout().groups.len() - 1));
                let clusters = window.layout().groups[group].clusters.len();
                window.toggle_cluster(group, tc.draw(gs::integers::<usize>().max_value(clusters - 1)), now);
                true
            }
            9 if tc.draw(gs::booleans()) => {
                window.close(now);
                assert_eq!(window.mode(), &OverviewMode::Workspace);
                true
            }
            9 => {
                aspect = tc.draw(gs::floats::<f64>().min_value(0.5).max_value(3.5).allow_nan(false).allow_infinity(false));
                window.update(entries.clone(), window.current(), aspect, now);
                false
            }
            12 => {
                let groups = window.scene().groups.len();
                let group = tc.draw(gs::booleans()).then(|| tc.draw(gs::integers::<usize>().max_value(groups)));
                window.grab(group, now);
                false
            }
            13 => {
                let by = || tc.draw(gs::floats::<f64>().min_value(-2.0).max_value(2.0).allow_nan(false).allow_infinity(false));
                window.drag(by(), by(), now);
                false
            }
            14 => {
                window.release(now);
                false
            }
            15 => {
                let at = || tc.draw(gs::floats::<f64>().min_value(0.0).max_value(1.0).allow_nan(false).allow_infinity(false));
                let factor = tc.draw(gs::floats::<f64>().min_value(0.1).max_value(10.0).allow_nan(false).allow_infinity(false));
                window.zoom_by(factor, at(), at());
                false
            }
            16 => {
                window.fit_all(now);
                true
            }
            _ => {
                motion = !motion;
                window.set_motion(motion);
                false
            }
        };
        let camera = window.camera(now);
        if let Some(camera) = camera {
            assert!(camera.cx.is_finite() && camera.cy.is_finite() && camera.w.is_finite() && camera.w > 0.0, "{camera:?}");
        }
        if let (true, true, Some(before), Some(after)) = (flies, motion, before, camera) {
            assert!(near(before, after), "a flying move jumped the camera from {before:?} to {after:?}");
        }
        if !window.flying(now) && !window.morphing(now) {
            if let (Some(camera), Some(target)) = (camera, window.target()) {
                assert!(near(camera, target), "at rest at {camera:?}, not {target:?}");
            }
        }
        let open = *window.mode() == OverviewMode::Workspace && window.current().is_some_and(|id| window.scene().tile(id).is_some());
        assert_eq!(window.settled(now), open && !window.flying(now));
        assert!(!window.flying(now + FlightTiming::default().max_ms));
        assert!(!window.morphing(now + MORPH_MS));
        if let Some(stretch) = window.stretch() {
            assert!(stretch.x.is_finite() && stretch.y.is_finite() && (stretch.x != 0.0) != (stretch.y != 0.0), "{stretch:?}");
            assert!(stretch.group.is_none_or(|g| g < window.scene().groups.len()));
            assert_ne!(window.mode(), &OverviewMode::Workspace);
        }
    }
    // Whatever was dragged, let go of it comes to rest.
    window.release(now);
    window.update_unchanged(window.current(), aspect, now + 1e5);
    assert!(!window.moving() && window.stretch().is_none());
}

/// The scene moving under the camera: a workspace arriving mid-flight moves
/// the destination tile, and the flight lands where it went; sliding the
/// open workspace's row keeps the camera on it.
#[test]
fn the_camera_keeps_up_with_a_moving_scene() {
    let project = || segment("project", entity("project", 0));
    let one = entry("tree", vec![project()], 1);
    let two = entry("tree", vec![project(), segment("convoy", entity("convoy", 1))], 2);
    let three = entry("tree", vec![project(), segment("convoy", entity("convoy", 0))], 3);
    // Enough more to overflow the row, after the destination.
    let more: Vec<_> = (4..12).map(|i| entry("tree", vec![project(), segment("convoy", entity("convoy", i))], i)).collect();
    let mut window = OverviewWindow::default();
    let before_three = [vec![one.clone(), two.clone()], more.clone()].concat();
    window.update(before_three.clone(), Some(tab_workspace_id(1)), 1.6, 0.0);
    window.update(before_three, Some(tab_workspace_id(2)), 1.6, 1000.0);
    let before = window.scene().rest_camera(tab_workspace_id(2)).unwrap();
    assert!(window.flying(1100.0));
    window.update([vec![one, three, two], more].concat(), Some(tab_workspace_id(2)), 1.6, 1100.0);
    let after = window.scene().rest_camera(tab_workspace_id(2)).unwrap();
    assert_ne!(before, after, "the new workspace comes before the destination");
    assert!(window.flying(1100.0));
    assert!(near(window.camera(5000.0).unwrap(), after));
    assert!(window.settled(5000.0));

    window.slide(0, -10.0, 5000.0);
    let slid = window.scene().rest_camera(tab_workspace_id(2)).unwrap();
    assert_ne!(slid, after, "the row slid");
    assert!(near(window.camera(5000.0).unwrap(), slid));
}

// ---------- a change of layout ----------

fn near_rect(a: &SceneRect, b: &SceneRect) -> bool {
    let tolerance = 1e-9 * (1.0 + a.x0.abs().max(a.x1.abs()).max(a.y0.abs()).max(a.y1.abs()));
    (a.x0 - b.x0).abs() <= tolerance
        && (a.y0 - b.y0).abs() <= tolerance
        && (a.x1 - b.x1).abs() <= tolerance
        && (a.y1 - b.y1).abs() <= tolerance
}

/// Where `r` sits against `within`, as shares of its size.
fn relative(r: &SceneRect, within: &SceneRect) -> [f64; 4] {
    let (w, h) = (within.width(), within.height());
    [(r.x0 - within.x0) / w, (r.y0 - within.y0) / h, (r.x1 - within.x0) / w, (r.y1 - within.y0) / h]
}

/// A change of layout drawn part way, between any two scenes of the same
/// shape (other workspaces, view modes, packings): it starts with each tile
/// where it was and each new one a point in the middle of its place, and
/// ends as the new scene. In between every tile keeps the viewport's shape,
/// its label keeps its place under it, its cluster's region still holds it,
/// each heading keeps its place in its group, and the scene's order is the
/// new one's.
#[hegel::test(test_cases = 300)]
fn a_change_of_layout_moves_each_tile_from_where_it_was(tc: TestCase) {
    let from_options = draw_options(&tc);
    let to_options = SceneOptions { aspect: from_options.aspect, ..draw_options(&tc) };
    let from = scene(&logical_layout(&draw_entries(&tc), &[], None, &BTreeSet::new()), &from_options, &BTreeMap::new());
    let to = scene(&logical_layout(&draw_entries(&tc), &[], None, &BTreeSet::new()), &to_options, &BTreeMap::new());

    let start = morph(&from, &to, 0.0);
    for tile in &start.tiles {
        let goes = to.tile(tile.workspace_id).unwrap();
        match from.tile(tile.workspace_id) {
            Some(was) => assert!(near_rect(&tile.rect, &was.rect), "{tile:?} didn't start where it was, {was:?}"),
            None => {
                let middle = |r: &SceneRect| ((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0);
                assert!(tile.rect.width() == 0.0 && tile.rect.height() == 0.0);
                assert!(close(middle(&tile.rect).0, middle(&goes.rect).0) && close(middle(&tile.rect).1, middle(&goes.rect).1));
            }
        }
    }
    assert!(near_rect(&start.bounds, &from.bounds));

    let end = morph(&from, &to, 1.0);
    assert_eq!(end.tiles.len(), to.tiles.len());
    for (drawn, goes) in end.tiles.iter().zip(&to.tiles) {
        assert!(near_rect(&drawn.rect, &goes.rect) && near_rect(&drawn.label, &goes.label));
    }
    for (drawn, goes) in end.groups.iter().zip(&to.groups) {
        assert!(near_rect(&drawn.bounds, &goes.bounds) && near_rect(&drawn.heading, &goes.heading));
        for (a, b) in drawn.regions.iter().flatten().zip(goes.regions.iter().flatten()) {
            assert!(near_rect(a, b));
        }
    }
    assert!(near_rect(&end.bounds, &to.bounds));

    let t = tc.draw(gs::floats::<f64>().min_value(0.01).max_value(0.99).allow_nan(false).allow_infinity(false));
    let mid = morph(&from, &to, t);
    let ids = |s: &Scene| s.tiles.iter().map(|t| (t.workspace_id, t.group, t.cluster)).collect::<Vec<_>>();
    assert_eq!(ids(&mid), ids(&to));
    assert_eq!(mid.groups.iter().map(|g| &g.key).collect::<Vec<_>>(), to.groups.iter().map(|g| &g.key).collect::<Vec<_>>());
    for (drawn, goes) in mid.groups.iter().zip(&to.groups) {
        let (a, b) = (relative(&drawn.heading, &drawn.bounds), relative(&goes.heading, &goes.bounds));
        assert!(a.iter().zip(&b).all(|(a, b)| close(*a, *b)), "{:?}'s heading moved against it", drawn.key);
    }
    for (drawn, goes) in mid.tiles.iter().zip(&to.tiles) {
        let (w, h) = (drawn.rect.width(), drawn.rect.height());
        assert!(w > 0.0 && (w - from_options.aspect * h).abs() <= 1e-9 * (1.0 + w), "{drawn:?} isn't the viewport's shape");
        let (a, b) = (relative(&drawn.label, &drawn.rect), relative(&goes.label, &goes.rect));
        assert!(a.iter().zip(&b).all(|(a, b)| close(*a, *b)), "{drawn:?}'s label moved against it");
        let region = &mid.groups[drawn.group].regions[drawn.cluster];
        let widened = |r: &SceneRect| SceneRect { x0: r.x0 - 1e-9, y0: r.y0 - 1e-9, x1: r.x1 + 1e-9, y1: r.y1 + 1e-9 };
        assert!(region.is_empty() || region.iter().any(|r| widened(r).contains(&drawn.rect)), "{drawn:?} outside its region {region:?}");
    }
}

/// An open workspace stays open while workspaces come and go: the camera
/// stays on its tile as it moves, starting where it was, and the host keeps
/// drawing it as itself. A flight taking it elsewhere leaves from where it
/// is. Without motion the layout changes at once.
#[test]
fn an_open_workspace_stays_open_while_the_layout_moves() {
    let project = || segment("project", entity("project", 0));
    let two = entry("tree", vec![project(), segment("convoy", entity("convoy", 2))], 2);
    let three = entry("tree", vec![project(), segment("convoy", entity("convoy", 3))], 3);
    let one = entry("tree", vec![project(), segment("convoy", entity("convoy", 1))], 1);
    for motion in [true, false] {
        let mut window = OverviewWindow::default();
        window.set_motion(motion);
        window.update(vec![two.clone(), three.clone()], Some(tab_workspace_id(3)), 1.6, 0.0);
        let was = window.camera(0.0).unwrap();
        assert!(window.settled(0.0));
        window.update(vec![one.clone(), two.clone(), three.clone()], Some(tab_workspace_id(3)), 1.6, 1000.0);
        let goes = window.scene().rest_camera(tab_workspace_id(3)).unwrap();
        assert!(!near(was, goes), "the new workspace comes before the open one");
        assert_eq!(window.morphing(1000.0), motion);
        assert!(window.settled(1000.0) && window.settled(1100.0));
        assert!(near(window.camera(1000.0).unwrap(), if motion { was } else { goes }));
        let drawn = window.scene_at(1100.0).rest_camera(tab_workspace_id(3)).unwrap();
        assert!(near(window.camera(1100.0).unwrap(), drawn));
        assert_eq!(near(drawn, goes), !motion);
        assert!(!window.morphing(1000.0 + MORPH_MS));
        assert!(near(window.camera(1000.0 + MORPH_MS).unwrap(), goes));

        // Mid-change, opening the overview flies from where the camera is.
        window.update(vec![one.clone(), three.clone()], Some(tab_workspace_id(3)), 1.6, 2000.0);
        let shown = window.camera(2100.0).unwrap();
        window.open(2100.0);
        assert_eq!(window.flying(2100.0), motion);
        assert_eq!(near(window.camera(2100.0).unwrap(), shown), motion);
    }
}

/// Changing the view mode moves each tile to its new place while the
/// camera flies to the overview of the new layout; without motion both cut.
#[test]
fn a_new_view_mode_moves_the_tiles_and_flies() {
    let project = |p: u64| segment("project", entity("project", p));
    let entries: Vec<_> = (1..8u64).map(|i| entry("tree", vec![project(i % 3), segment("convoy", entity("convoy", i))], i)).collect();
    for motion in [true, false] {
        let mut window = OverviewWindow::default();
        window.set_motion(motion);
        window.update(entries.clone(), Some(tab_workspace_id(1)), 1.6, 0.0);
        window.open(0.0);
        let rows = window.camera(5000.0).unwrap();
        let before = window.scene().clone();
        window.set_view_mode(ViewMode::Grid, 5000.0);
        assert_eq!(window.morphing(5000.0), motion);
        assert_eq!(window.flying(5000.0), motion);
        assert!(near(window.camera(5000.0).unwrap(), if motion { rows } else { window.target().unwrap() }));
        let tile = |s: &Scene| s.tile(tab_workspace_id(4)).unwrap().rect;
        let drawn = tile(&window.scene_at(5100.0));
        if motion {
            assert!(!near_rect(&drawn, &tile(&before)) && !near_rect(&drawn, &tile(window.scene())), "{drawn:?} isn't on its way");
        } else {
            assert!(near_rect(&drawn, &tile(window.scene())));
        }
        assert!(near(window.camera(20000.0).unwrap(), window.target().unwrap()));
    }
}

/// A window at rest on its workspace, the overview closed, takes a new view
/// mode or packing without moving: it shows none of the scene, and flying
/// would draw the workspace through it.
#[test]
fn a_new_layout_while_on_the_workspace_cuts() {
    let project = |p: u64| segment("project", entity("project", p));
    let entries: Vec<_> = (1..8u64).map(|i| entry("tree", vec![project(i % 3), segment("convoy", entity("convoy", i))], i)).collect();
    let mut window = OverviewWindow::default();
    window.update(entries, Some(tab_workspace_id(1)), 1.6, 0.0);
    assert!(window.settled(5000.0));
    window.set_view_mode(ViewMode::Grid, 5000.0);
    assert!(!window.flying(5000.0) && !window.morphing(5000.0));
    assert!(window.settled(5000.0));
    assert!(near(window.camera(5000.0).unwrap(), window.target().unwrap()));
    window.set_grid(GridPacking::Treemap, 0.0, 1.0, 6000.0);
    assert!(!window.flying(6000.0) && !window.morphing(6000.0));
    assert!(window.settled(6000.0));
    // Opened afterwards, the overview flies from the workspace as usual.
    window.open(7000.0);
    assert!(window.flying(7000.0));
}

/// A scrolled grid stays scrolled when the region changes width, within the
/// scene, and goes back to the current tile when the readable width changes.
#[test]
fn a_new_readable_width_forgets_the_scrolling_and_a_resize_keeps_it() {
    let project = || segment("project", entity("project", 0));
    let entries: Vec<_> = (1..=30).map(|i| entry("tree", vec![project(), segment("convoy", entity("convoy", i))], i)).collect();
    let mut window = OverviewWindow::default();
    window.set_view_mode(ViewMode::Grid, 0.0);
    window.set_grid(GridPacking::Shelves, 400.0, 1000.0, 0.0);
    window.update(entries, Some(tab_workspace_id(1)), 1.6, 0.0);
    window.open(0.0);
    let home = window.target().unwrap();
    window.pan(1.0, 1.0);
    let scrolled = window.target().unwrap();
    assert!(scrolled.cx > home.cx && scrolled.cy > home.cy, "{home:?} to {scrolled:?}");
    // Wider by a fifth: the share shrinks, and the scrolling stays.
    window.set_grid(GridPacking::Shelves, 400.0, 1200.0, 0.0);
    let resized = window.target().unwrap();
    let rest = window.scene().overview_camera(window.current(), None, None);
    assert!(!near(resized, rest), "a resize went back to the current tile");
    // A new readable width goes back to the current tile.
    window.set_grid(GridPacking::Shelves, 300.0, 1200.0, 0.0);
    assert!(near(window.target().unwrap(), window.scene().overview_camera(window.current(), None, None)));
}

// ---------- grabbing, dragging and gliding ----------

fn float(tc: &TestCase, lo: f64, hi: f64) -> f64 {
    tc.draw(gs::floats::<f64>().min_value(lo).max_value(hi).allow_nan(false).allow_infinity(false))
}

fn draw_axis(tc: &TestCase) -> (Range, Extent) {
    let range = Range::new(float(tc, -1e3, 1e3), float(tc, -1e3, 1e3));
    let length = float(tc, 1.0, 1e3);
    (range, Extent { length, point: length / float(tc, 100.0, 4000.0) })
}

/// A stretch draws less than was dragged past the end, never the region's
/// whole length, the same way; unstretching it gives back the drag.
#[hegel::test(test_cases = 2000)]
fn a_stretch_draws_less_than_the_drag_and_unstretches_back(tc: TestCase) {
    let (past, length) = (float(&tc, -1e5, 1e5), float(&tc, 0.01, 1e4));
    let drawn = scroller::stretch(past, length);
    assert!(drawn.abs() <= past.abs() && drawn.abs() < length, "{past} past a {length} region draws {drawn}");
    assert!(drawn == 0.0 || drawn.signum() == past.signum());
    let back = scroller::unstretch(drawn, length);
    assert!((back - past).abs() <= 1e-6 * (length + past.abs()), "{drawn} unstretches to {back}, not {past}");
}

/// However it is grabbed, dragged, let go of and drawn, an axis keeps its
/// place within its range and stretches only past the end it is at, less
/// than the region's length. A grab holds it where it is drawn. Let go, it
/// comes to rest at an end or within its range.
#[hegel::test(test_cases = 2000)]
fn an_axis_keeps_to_its_range_and_comes_to_rest(tc: TestCase) {
    let (range, extent) = draw_axis(&tc);
    let mut axis = Scroller::at(range.clamp(float(&tc, -1e3, 1e3)));
    let mut now = 0.0;
    let mut by = 0.0;
    let tolerance = 1e-6 * (1.0 + range.lo.abs().max(range.hi.abs()) + extent.length);
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(30)) {
        now += tc.draw(gs::sampled_from(&[0.0, 1.0, 8.0, 16.0, 33.0, 100.0, 500.0][..]));
        match tc.draw(gs::integers::<u8>().max_value(4)) {
            0 => {
                let (drawn, moving) = (axis.drawn(), axis.moving());
                assert_eq!(axis.grab(extent, now), moving);
                by = 0.0;
                axis.drag(0.0, range, extent, now);
                assert!((axis.drawn() - drawn).abs() <= tolerance, "grabbed at {drawn}, held at {}", axis.drawn());
            }
            1 => {
                by += float(&tc, -2.0 * extent.length, 2.0 * extent.length);
                axis.drag(by, range, extent, now);
            }
            2 => axis.release(tc.draw(gs::booleans()), now),
            3 => axis.advance(range, extent, now),
            _ => axis.stop_glide(),
        }
        let (place, over) = (axis.place(), axis.over());
        assert!(place.is_finite() && over.is_finite());
        assert!(range.lo <= place && place <= range.hi, "{place} outside {range:?}");
        assert!(over.abs() < extent.length, "{over} stretches a {} region", extent.length);
        assert!(over <= 0.0 || place == range.hi, "stretched {over} past {place}, not the end");
        assert!(over >= 0.0 || place == range.lo, "stretched {over} past {place}, not the end");
    }
    axis.release(true, now);
    axis.advance(range, extent, now + 1e5);
    assert!(!axis.moving() && !axis.held() && axis.over() == 0.0, "{axis:?} hasn't come to rest");
}

/// A flick drawn every frame or once at the end gets to the same place: a
/// glide, its stop, meeting an end and springing back are solved exactly,
/// to within the quarter point a spring stops at.
#[hegel::test(test_cases = 2000)]
fn how_often_a_glide_is_drawn_changes_nothing(tc: TestCase) {
    let (range, extent) = draw_axis(&tc);
    let mut axis = Scroller::at(range.clamp(float(&tc, -1e3, 1e3)));
    axis.grab(extent, 0.0);
    let (first, second) = (float(&tc, -extent.length, extent.length), float(&tc, -extent.length, extent.length));
    axis.drag(first, range, extent, 16.0);
    axis.drag(first + second, range, extent, 32.0);
    let released = 32.0 + float(&tc, 0.0, 50.0);
    axis.release(true, released);
    let end = released + float(&tc, 0.0, 3000.0);
    let mut once = axis;
    once.advance(range, extent, end);
    let mut framed = axis;
    let mut t = released;
    while t < end {
        t = (t + float(&tc, 1.0, 50.0)).min(end);
        framed.advance(range, extent, t);
    }
    let tolerance = 1e-6 * (1.0 + range.lo.abs().max(range.hi.abs()) + extent.length);
    assert!((once.place() - framed.place()).abs() <= tolerance, "{once:?} drawn once, {framed:?} every frame");
    assert!((once.over() - framed.over()).abs() <= 0.5 * extent.point + tolerance, "{once:?} drawn once, {framed:?} every frame");
}

/// A long row in an open overview, its flight over, in a region 1000
/// points wide.
fn long_row() -> OverviewWindow {
    let project = || segment("project", entity("project", 0));
    let entries: Vec<_> = (1..=12).map(|i| entry("tree", vec![project(), segment("convoy", entity("convoy", i))], i)).collect();
    let mut window = OverviewWindow::default();
    window.set_grid(GridPacking::Shelves, 0.0, 1000.0, 0.0);
    window.update(entries, Some(tab_workspace_id(1)), 1.6, 0.0);
    window.open(0.0);
    window.update_unchanged(window.current(), 1.6, 5000.0);
    assert!(window.scene().groups[0].slide_min < -window.target().unwrap().w, "the row is too long for the region");
    assert_eq!(window.scene().groups[0].slide, 0.0);
    window
}

fn view_width(window: &OverviewWindow) -> f64 {
    window.target().unwrap().view(1.6).width()
}

/// Dragging a long row slides it with the hand, as shares of the region;
/// let go while moving, it glides on and stops; held still first, it stays.
#[test]
fn a_dragged_row_follows_the_hand_and_glides_on() {
    let mut window = long_row();
    let width = view_width(&window);
    assert!(!window.grab(Some(0), 5000.0), "nothing to catch");
    window.drag(-0.1, 0.0, 5016.0);
    assert!(close(window.scene().groups[0].slide, -0.1 * width));
    window.drag(-0.2, 0.02, 5032.0);
    assert!(close(window.scene().groups[0].slide, -0.2 * width));
    window.release(5040.0);
    assert!(window.moving());
    window.update_unchanged(window.current(), 1.6, 5100.0);
    let gliding = window.scene().groups[0].slide;
    assert!(gliding < -0.2 * width && window.moving());
    window.update_unchanged(window.current(), 1.6, 8000.0);
    assert!(window.scene().groups[0].slide < gliding && !window.moving());

    let held = window.scene().groups[0].slide;
    window.grab(Some(0), 9000.0);
    window.drag(0.1, 0.0, 9016.0);
    window.drag(0.1, 0.0, 9200.0);
    window.release(9200.0);
    assert!(!window.moving());
    assert!(close(window.scene().groups[0].slide, held + 0.1 * width));
}

/// Dragged past its end a row stretches, less than the hand moved, and the
/// scene is drawn so; let go, it springs back. A press while it springs
/// back holds it where it is drawn.
#[test]
fn a_row_dragged_past_its_end_stretches_and_springs_back() {
    let mut window = long_row();
    let width = view_width(&window);
    window.grab(Some(0), 5000.0);
    window.drag(0.5, 0.0, 5016.0);
    assert_eq!(window.scene().groups[0].slide, 0.0);
    let stretch = window.stretch().unwrap();
    assert_eq!((stretch.group, stretch.y), (Some(0), 0.0));
    assert!(stretch.x > 0.0 && stretch.x < 0.5 * width, "{stretch:?}");
    let drawn = window.drawn_scene(5016.0);
    for (tile, plain) in drawn.tiles.iter().zip(&window.scene().tiles) {
        assert!(close(tile.rect.x0, plain.rect.x0 + stretch.x) && close(tile.label.x1, plain.label.x1 + stretch.x));
    }
    assert!(close(drawn.groups[0].bounds.x0, window.scene().groups[0].bounds.x0 + stretch.x));
    assert_eq!(window.drawn_camera(5016.0), window.camera(5016.0));

    window.release(5016.0);
    assert!(window.moving());
    window.update_unchanged(window.current(), 1.6, 5050.0);
    let springing = window.stretch().unwrap().x;
    assert!(springing > 0.0 && springing < stretch.x);
    assert!(window.grab(Some(0), 5050.0), "a press catches the spring");
    window.drag(0.0, 0.0, 5066.0);
    assert!((window.stretch().unwrap().x - springing).abs() < 1e-9 * width, "caught where it was drawn");
    window.release(5066.0);
    window.update_unchanged(window.current(), 1.6, 7000.0);
    assert!(window.stretch().is_none() && !window.moving());
    assert_eq!(window.scene().groups[0].slide, 0.0);

    // Flicked into its end, a row's speed carries it past, and it springs
    // back.
    window.grab(Some(0), 8000.0);
    window.drag(-0.05, 0.0, 8016.0);
    window.release(8200.0);
    window.grab(Some(0), 9000.0);
    window.drag(0.04, 0.0, 9016.0);
    window.release(9016.0);
    let carried = (1..30)
        .map(|i| {
            window.update_unchanged(window.current(), 1.6, 9016.0 + 16.0 * i as f64);
            window.stretch().map_or(0.0, |s| s.x)
        })
        .fold(0.0, f64::max);
    assert!(carried > 0.0, "a glide into the end carries past it");
    window.update_unchanged(window.current(), 1.6, 12000.0);
    assert!(window.stretch().is_none() && !window.moving());
    assert_eq!(window.scene().groups[0].slide, 0.0);
}

/// A press on a gliding row catches it where it is; let go without a drag,
/// it stays there.
#[test]
fn a_press_catches_a_glide() {
    let mut window = long_row();
    window.grab(Some(0), 5000.0);
    window.drag(-0.1, 0.0, 5016.0);
    window.drag(-0.2, 0.0, 5032.0);
    window.release(5032.0);
    window.update_unchanged(window.current(), 1.6, 5100.0);
    let caught = window.scene().groups[0].slide;
    assert!(window.grab(Some(0), 5100.0));
    window.update_unchanged(window.current(), 1.6, 5500.0);
    assert_eq!(window.scene().groups[0].slide, caught);
    window.release(5500.0);
    assert!(!window.moving());
    window.update_unchanged(window.current(), 1.6, 9000.0);
    assert_eq!(window.scene().groups[0].slide, caught);
}

/// Up or down, over a row or between them, a drag pans an overview taller
/// than the region, the content following the hand, and a grid wider than
/// it across. A drag the overview has no room for does nothing.
#[test]
fn a_drag_pans_an_overview_larger_than_the_region() {
    let entries: Vec<_> = (1..=12).map(|i| entry("tree", vec![segment("project", entity("project", i))], i)).collect();
    let mut window = OverviewWindow::default();
    window.set_grid(GridPacking::Shelves, 0.0, 1000.0, 0.0);
    window.update(entries.clone(), Some(tab_workspace_id(1)), 3.0, 0.0);
    window.open(0.0);
    window.update_unchanged(window.current(), 3.0, 5000.0);
    let before = window.target().unwrap();
    assert!(window.scene().bounds.height() > before.view(3.0).height(), "the overview is taller than the region");
    window.grab(None, 5000.0);
    window.drag(0.0, -0.2, 5016.0);
    let moved = window.target().unwrap();
    assert!(moved.cy > before.cy && close(moved.cx, before.cx), "{before:?} to {moved:?}");
    // Up past the top: the whole overview stretches, drawn into the camera.
    window.drag(0.0, 5.0, 5032.0);
    let stretch = window.stretch().unwrap();
    assert!(stretch.group.is_none() && stretch.x == 0.0 && stretch.y < 0.0, "{stretch:?}");
    assert!(close(window.drawn_camera(5032.0).unwrap().cy, window.camera(5032.0).unwrap().cy + stretch.y));
    window.release(5032.0);
    window.update_unchanged(window.current(), 3.0, 8000.0);
    assert!(window.stretch().is_none());
    // Sideways, rows don't pan, and a short row doesn't slide.
    let rest = window.target().unwrap();
    window.grab(Some(0), 9000.0);
    window.drag(0.3, 0.0, 9016.0);
    window.release(9016.0);
    assert_eq!(window.target().unwrap(), rest);
    assert!(window.stretch().is_none() && !window.moving());
    // Which way a drag goes is judged as drawn: a share of the width is
    // three times the same share of the height here, so this is sideways.
    window.grab(Some(0), 9100.0);
    window.drag(0.1, -0.2, 9116.0);
    window.release(9116.0);
    assert_eq!(window.target().unwrap(), rest);

    // A grid zoomed in pans across.
    window.set_view_mode(ViewMode::Grid, 10000.0);
    window.set_grid(GridPacking::Shelves, 400.0, 1000.0, 10000.0);
    window.update_unchanged(window.current(), 1.6, 20000.0);
    let grid = window.target().unwrap();
    window.grab(Some(0), 20000.0);
    window.drag(-0.2, 0.0, 20016.0);
    assert!(window.target().unwrap().cx > grid.cx);
}

/// Without motion nothing glides or springs back: let go, it stops, and a
/// stretch goes at once. Rows never pan across. Closing the overview stops
/// a glide, and with it closed a press does nothing.
#[test]
fn without_motion_or_an_overview_nothing_glides() {
    let mut window = long_row();
    window.set_motion(false);
    window.grab(Some(0), 5000.0);
    window.drag(-0.1, 0.0, 5016.0);
    window.drag(-0.2, 0.0, 5032.0);
    window.release(5032.0);
    assert!(!window.moving());
    window.grab(Some(0), 6000.0);
    window.drag(1.0, 0.0, 6016.0);
    assert!(window.stretch().is_some(), "a drag still stretches");
    window.release(6016.0);
    assert!(window.stretch().is_none() && !window.moving());
    // Between rows, sideways: rows don't pan across, however long.
    let rest = window.target().unwrap();
    window.grab(None, 6500.0);
    window.drag(-0.3, 0.0, 6516.0);
    assert!(window.stretch().is_none());
    window.release(6516.0);
    assert_eq!(window.target().unwrap(), rest);

    // Closing the overview stops a glide where it is, and a spring.
    window.set_motion(true);
    window.grab(Some(0), 6600.0);
    window.drag(-0.1, 0.0, 6616.0);
    window.release(6616.0);
    assert!(window.moving());
    window.close(6650.0);
    window.update_unchanged(window.current(), 1.6, 6650.0);
    let slide = window.scene().groups[0].slide;
    window.update_unchanged(window.current(), 1.6, 7000.0);
    assert_eq!(window.scene().groups[0].slide, slide);
    assert!(!window.moving());
    window.open(7000.0);
    window.grab(Some(0), 7000.0);
    window.drag(5.0, 0.0, 7016.0);
    window.release(7016.0);
    assert!(window.moving());
    window.close(7016.0);
    window.update_unchanged(window.current(), 1.6, 7032.0);
    assert!(!window.moving() && window.stretch().is_none());

    let slide = window.scene().groups[0].slide;
    assert!(!window.grab(Some(0), 8000.0));
    window.drag(-0.3, 0.0, 8016.0);
    window.release(8016.0);
    assert_eq!(window.scene().groups[0].slide, slide);
    assert!(window.stretch().is_none() && !window.moving());
}

// ---------- zooming by hand ----------

/// A grid of `count` workspaces in one project, open in the overview, its
/// flight over, with a readable width out of a region 1000 wide.
fn grid(count: u64, readable: f64) -> OverviewWindow {
    let project = || segment("project", entity("project", 0));
    let entries: Vec<_> = (1..=count).map(|i| entry("tree", vec![project(), segment("convoy", entity("convoy", i))], i)).collect();
    let mut window = OverviewWindow::default();
    window.set_view_mode(ViewMode::Grid, 0.0);
    window.set_grid(GridPacking::Shelves, readable, 1000.0, 0.0);
    window.update(entries, Some(tab_workspace_id(1)), 1.6, 0.0);
    window.open(0.0);
    window.update_unchanged(window.current(), 1.6, 5000.0);
    window
}

/// Zoomed by any factor about any point, a grid's camera stays between its
/// narrowest tile filling the region and the whole grid, within the scene;
/// what was under the pointer stays there unless an edge of the scene
/// stops it. Zooming all the way out fits the whole grid.
#[hegel::test(test_cases = 300)]
fn zooming_a_grid_keeps_what_is_under_the_pointer(tc: TestCase) {
    let mut window = grid(tc.draw(gs::integers::<u64>().min_value(1).max_value(40)), tc.draw(gs::sampled_from(vec![0.0, 200.0, 400.0])));
    window.set_motion(false);
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(6)) {
        let from = window.target().unwrap();
        let (factor, at_x, at_y) = (float(&tc, 0.1, 10.0), float(&tc, 0.0, 1.0), float(&tc, 0.0, 1.0));
        window.zoom_by(factor, at_x, at_y);
        let to = window.target().unwrap();
        let (closest, fit) = window.scene().zoom_range();
        assert!(to.w >= closest * (1.0 - 1e-9) && to.w <= fit * (1.0 + 1e-9), "{to:?} outside {closest}..{fit}");
        assert!(near(window.camera(0.0).unwrap(), to), "zooming is a cut");
        let (a, b) = (from.view(1.6), to.view(1.6));
        let bounds = window.scene().bounds;
        let tolerance = 1e-9 * (1.0 + fit);
        let axes = [
            (a.x0 + at_x * a.width(), b.x0 + at_x * b.width(), b.x0, b.x1, bounds.x0..bounds.x1),
            (a.y0 + at_y * a.height(), b.y0 + at_y * b.height(), b.y0, b.y1, bounds.y0..bounds.y1),
        ];
        for (was, is, lo, hi, span) in axes {
            let at_edge =
                (lo - span.start).abs() <= tolerance || (hi - span.end).abs() <= tolerance || hi - lo >= span.end - span.start - tolerance;
            assert!((was - is).abs() <= tolerance * 1e3 || at_edge, "the point under the pointer moved from {was} to {is}");
        }
        assert_eq!(window.fits_all(), to.w >= fit * (1.0 - 1e-9));
    }
    window.zoom_by(1e-9, 0.5, 0.5);
    assert!(window.fits_all());
}

/// The Fit all toggle flies out to the whole grid and back to where the
/// grid starts; zoom and pan go back there when the overview reopens, the
/// view mode changes or the readable width changes, and stay through a
/// resize. Rows don't zoom.
#[test]
fn fit_all_and_what_forgets_a_zoom() {
    let mut window = grid(30, 400.0);
    let start = window.target().unwrap();
    assert!(window.zoomable() && !window.fits_all(), "the grid starts zoomed in on the current tile");
    window.fit_all(5000.0);
    assert!(window.flying(5000.0) && window.fits_all());
    assert!(near(window.camera(20000.0).unwrap(), window.target().unwrap()));
    window.fit_all(20000.0);
    assert!(!window.fits_all() && near(window.target().unwrap(), start));

    // Zoomed in by hand and scrolled: kept through a resize.
    window.zoom_by(2.0, 0.5, 0.5);
    let zoomed = window.target().unwrap();
    assert!(close(zoomed.w, start.w / 2.0));
    window.pan(0.5, 0.0);
    window.set_grid(GridPacking::Shelves, 400.0, 1200.0, 20000.0);
    assert!(close(window.target().unwrap().w, zoomed.w), "a resize keeps the zoom");
    // A new readable width forgets it.
    window.set_grid(GridPacking::Shelves, 300.0, 1200.0, 20000.0);
    let rest = window.scene().overview_camera(window.current(), None, None);
    assert!(near(window.target().unwrap(), rest));
    // So does reopening, and a new view mode.
    window.zoom_by(0.5, 0.5, 0.5);
    window.close(20000.0);
    window.open(20000.0);
    assert!(near(window.target().unwrap(), rest));
    window.zoom_by(0.5, 0.5, 0.5);
    window.set_view_mode(ViewMode::Rows, 20000.0);
    assert!(!window.zoomable());
    let rows = window.target().unwrap();
    window.zoom_by(3.0, 0.5, 0.5);
    window.fit_all(20000.0);
    assert_eq!(window.target().unwrap(), rows, "rows don't zoom");
    window.set_view_mode(ViewMode::Grid, 20000.0);
    assert!(near(window.target().unwrap(), rest));
}

/// Zoomed all the way in on a treemap's smallest tile, it stays within the
/// scene as workspaces come and go: when every tile grows, no closer than
/// the narrowest filling the region.
#[test]
fn a_zoom_stays_within_the_scene_as_it_changes() {
    let uneven: Vec<_> =
        (1..=13u64).map(|i| entry("tree", vec![segment("project", entity("project", if i <= 12 { 0 } else { 1 }))], i)).collect();
    let mut window = OverviewWindow::default();
    window.set_view_mode(ViewMode::Grid, 0.0);
    window.set_grid(GridPacking::Treemap, 0.0, 1000.0, 0.0);
    window.update(uneven, Some(tab_workspace_id(13)), 1.6, 0.0);
    window.open(0.0);
    window.zoom_by(1e9, 0.5, 0.5);
    let closest = window.scene().zoom_range().0;
    assert!(close(window.target().unwrap().w, closest) && closest < 1.6 - 1e-6, "the treemap's tiles differ");
    let even: Vec<_> = (13..=14u64).map(|i| entry("tree", vec![segment("project", entity("project", 1))], i)).collect();
    window.update(even, window.current(), 1.6, 1000.0);
    let (closest, fit) = window.scene().zoom_range();
    let w = window.target().unwrap().w;
    assert!(closest > window.scene().tiles.iter().map(|t| t.rect.width()).fold(0.0, f64::max) - 1e-9);
    assert!(w >= closest * (1.0 - 1e-9) && w <= fit * (1.0 + 1e-9), "{w} outside {closest}..{fit}");
}

/// A node the sidebar places under two parents doesn't carry a workspace
/// to the other's group: each workspace is grouped by its own path.
#[test]
fn a_node_under_two_parents_groups_each_workspace_by_its_own_path() {
    let (p, c, q, x) = (entity("project", "p"), entity("convoy", "c"), entity("project", "q"), entity("convoy", "x"));
    let entries = vec![
        entry("tree", vec![segment("project", p.clone()), segment("convoy", c.clone()), segment("vessel", entity("vessel", 1))], 1),
        entry(
            "tree",
            vec![
                segment("project", q.clone()),
                segment("convoy", x.clone()),
                segment("ref", c.clone()),
                segment("vessel", entity("vessel", 2)),
            ],
            2,
        ),
    ];
    let layout = logical_layout(&entries, &[], None, &BTreeSet::new());
    let placed = |workspace: u64| {
        layout.groups.iter().find_map(|g| {
            g.clusters
                .iter()
                .find(|cl| cl.tiles.iter().any(|t| t.workspace_id == tab_workspace_id(workspace)))
                .map(|cl| (g.key.head.clone(), cl.key.clone()))
        })
    };
    assert_eq!(placed(1), Some((Some(p), PlacementKey::Subject(c))));
    assert_eq!(placed(2), Some((Some(q), PlacementKey::Subject(x))));
}

// ---------- opening clusters ----------

/// A cluster takes its slots whether it is open or not: the scene of a
/// layout with nothing opened places every cell, heading and group where
/// the opened one does, with no tiles, and an opened cluster's tiles sit in
/// its cells in order.
#[hegel::test(test_cases = 200)]
fn opening_a_cluster_moves_nothing(tc: TestCase) {
    let entries = draw_entries(&tc);
    let options = draw_options(&tc);
    let items = OverviewItems::from_entries(&entries, &[]);
    let closed = closed_layout(&items, None, &BTreeSet::new());
    let open = logical_layout(&entries, &[], None, &BTreeSet::new());
    assert!(closed.clusters().all(|(_, _, c)| !c.is_open()));
    assert!(open.clusters().all(|(_, _, c)| c.is_open()));
    let closed = scene(&closed, &options, &BTreeMap::new());
    let open = scene(&open, &options, &BTreeMap::new());
    assert!(closed.tiles.is_empty(), "a closed cluster carries only its aggregates");
    let cells = |s: &Scene| s.clusters.iter().map(|c| (c.group, c.cluster, c.cells.clone())).collect::<Vec<_>>();
    assert_eq!(cells(&closed), cells(&open));
    assert_eq!(closed.groups, open.groups);
    for s in [&closed, &open] {
        for (i, tile) in s.tiles.iter().enumerate() {
            let cluster = s.clusters.iter().find(|c| c.group == tile.group && c.cluster == tile.cluster).unwrap();
            let slot = s.tiles[..i].iter().filter(|t| t.group == tile.group && t.cluster == tile.cluster).count();
            assert_eq!(cluster.cells[slot], tile.rect);
        }
    }
}

fn opened(window: &OverviewWindow) -> Vec<usize> {
    window.layout().clusters().enumerate().filter(|(_, (_, _, c))| c.is_open()).map(|(i, _)| i).collect()
}

/// Within its budget, a window opens the clusters in sidebar order when
/// they are the same size, the current workspace's always among them.
#[test]
fn a_window_opens_no_more_than_its_budget() {
    let mut window = long_row();
    assert_eq!(opened(&window).len(), 12, "the default budget opens every one");
    window.set_budget(Budget { clusters: 4, ..Budget::default() });
    assert_eq!(opened(&window), vec![0, 1, 2, 3]);
    window.set_budget(Budget { items: 2, ..Budget::default() });
    assert_eq!(opened(&window), vec![0, 1]);
    window.set_budget(Budget { clusters: 0, items: 0, width: 0.0 });
    assert_eq!(opened(&window), vec![0], "the current workspace's cluster opens whatever the budget");
}

/// A cluster opens once its tiles would draw at the budget's width, and
/// closes only below three quarters of it: one at the edge doesn't flicker.
#[test]
fn a_cluster_opens_when_big_enough_and_closes_a_little_smaller() {
    let mut window = long_row();
    let share = window.scene().clusters[1].cells[0].width() / window.target().unwrap().w;
    let width = 100.0;
    window.set_budget(Budget { width, ..Budget::default() });
    let at = |window: &mut OverviewWindow, size: f64| {
        window.set_grid(GridPacking::Shelves, 0.0, width * size / share, 6000.0);
        window.update_unchanged(window.current(), 1.6, 6000.0);
        opened(window)
    };
    let all: Vec<usize> = (0..12).collect();
    assert_eq!(at(&mut window, 1.01), all);
    assert_eq!(at(&mut window, 0.8), all, "kept open above three quarters");
    assert_eq!(at(&mut window, 0.7), vec![0], "closed below, but for the current one");
    assert_eq!(at(&mut window, 0.9), vec![0], "not opened again until readable");
    assert_eq!(at(&mut window, 1.01), all);
}

// ---------- item views ----------

/// The view an item draws as is the richest whose smallest size it
/// reaches. One it already
/// draws as, or a plainer one, is kept down to three quarters of that size,
/// so a shrinking item steps down one view at a time; and a bigger item
/// never draws a plainer view.
#[hegel::test(test_cases = 300)]
fn an_item_draws_the_richest_view_that_fits(tc: TestCase) {
    let width = tc.draw(gs::floats::<f64>().min_value(0.0).max_value(400.0));
    let height = tc.draw(gs::floats::<f64>().min_value(0.0).max_value(250.0));
    let was = tc.draw(gs::sampled_from(vec![None, Some(ItemView::Chip), Some(ItemView::Card), Some(ItemView::LivePreview)]));
    let view = ItemView::fitting(width, height, was);
    let fits = |v: ItemView, keep: f64| width >= v.min().0 * keep && height >= v.min().1 * keep;
    let keep = |v: ItemView| if was.is_some_and(|was| was >= v) { 0.75 } else { 1.0 };
    assert!(fits(view, keep(view)), "{view:?} at {width}×{height}");
    for richer in ItemView::ALL.into_iter().filter(|v| *v > view) {
        assert!(!fits(richer, keep(richer)), "{richer:?} fits {width}×{height} but {view:?} was drawn");
    }
    let bigger = ItemView::fitting(width * 1.5, height * 1.5, None);
    assert!(bigger >= ItemView::fitting(width, height, None));
}

/// The overview chooses each drawn item's view for the camera it rests at:
/// a region too narrow for live previews draws cards, but for the current
/// workspace, which the camera flies out of; and the views change the
/// content version where moving the camera doesn't.
#[test]
fn views_follow_the_resting_size_and_count_as_content() {
    let mut window = long_row();
    let views = |w: &OverviewWindow| w.layout().clusters().flat_map(|(_, _, c)| c.tiles.iter().map(|t| t.view)).collect::<BTreeSet<_>>();
    assert_eq!(views(&window), BTreeSet::from([ItemView::LivePreview]), "1000 points across fits previews");
    let version = window.content_version();
    window.slide(0, -1.0, 6000.0);
    window.update_unchanged(window.current(), 1.6, 6000.0);
    assert_eq!(window.content_version(), version, "a slide moves, it changes nothing drawn");
    // About 75 points a tile: a card, not a preview.
    window.set_grid(GridPacking::Shelves, 0.0, 420.0, 7000.0);
    window.update_unchanged(window.current(), 1.6, 7000.0);
    assert!(window.content_version() > version);
    let current = window.current();
    let drawn: Vec<(bool, ItemView)> =
        window.layout().clusters().flat_map(|(_, _, c)| c.tiles.iter().map(|t| (Some(t.workspace_id) == current, t.view))).collect();
    assert!(drawn.iter().all(|&(current, view)| view == if current { ItemView::LivePreview } else { ItemView::Card }), "{drawn:?}");
}

fn cluster_fleet(clusters: u64, members: u64) -> OverviewWindow {
    let entries = (0..clusters * members)
        .map(|i| {
            entry(
                "tree",
                vec![
                    segment("project", entity("project", 0)),
                    segment("convoy", entity("convoy", i / members)),
                    segment("vessel", entity("vessel", i)),
                ],
                i + 1,
            )
        })
        .collect();
    let mut window = OverviewWindow::default();
    window.update(entries, Some(tab_workspace_id(1)), 1.6, 0.0);
    window
}

#[test]
fn summaries_account_for_workspaces_beyond_the_default_budget() {
    for (clusters, members) in [(65, 2), (2, 121)] {
        let window = cluster_fleet(clusters, members);
        let closed: usize = window.layout().clusters().filter(|(_, _, c)| !c.is_open()).map(|(_, _, c)| c.count).sum();
        assert_eq!(closed, members as usize);
        assert_eq!(window.scene().clusters.len(), clusters as usize);
        assert_eq!(window.scene().tiles.len() + closed, (clusters * members) as usize);
    }
}
#[hegel::test(test_cases = 60)]
fn regrouping_preserves_the_workspace_and_focus(tc: TestCase) {
    let mut entries = draw_entries(&tc);
    for (i, row) in entries.iter_mut().enumerate() {
        row.presented.status = [None, Some("0"), Some("done"), Some("No status")][i % 4].map(String::from);
        row.presented.attention = i % 3 == 0;
    }
    let items = OverviewItems::from_entries(&entries, &[]);
    let expected: BTreeSet<_> = entries.iter().map(|e| e.workspace_id).collect();
    let current = entries.first().map(|e| e.workspace_id);
    use super::document::{Book, Field, Tree};
    let book = Book::builtin().unwrap();
    let mut doc = book.draft().clone();
    for outer in [Field::Project, Field::Kind, Field::Status, Field::Attention] {
        for inner in [Field::Convoy, Field::Kind, Field::Status, Field::Attention] {
            doc.levels[0].by = outer;
            doc.levels[1].by = inner;
            let mut layout = Tree::resolve(&doc, &items).layout(&items, current, &BTreeSet::new());
            for g in 0..layout.groups.len() {
                for c in 0..layout.groups[g].clusters.len() {
                    layout.open(&items, g, c, current);
                }
            }
            let actual = shown(&layout);
            assert_eq!(actual.len(), expected.len(), "{outer:?} {inner:?}");
            assert_eq!(actual.into_iter().collect::<BTreeSet<_>>(), expected);
            let mut groups = BTreeSet::new();
            for g in &layout.groups {
                assert!(groups.insert(g.id));
                for c in &g.clusters {
                    assert_eq!(c.current, c.tiles.iter().any(|t| Some(t.workspace_id) == current));
                }
            }
        }
    }
}

#[hegel::test(test_cases = 45)]
fn documents_preserve_placements_through_nested_layouts(tc: TestCase) {
    use super::document::{Book, Tree};
    let entries = draw_entries(&tc);
    let current = entries.first().map(|e| e.workspace_id);
    let items = OverviewItems::from_entries(&entries, &[]);
    let expected: BTreeSet<_> = entries.iter().map(|e| e.workspace_id).collect();
    let mut b = Book::read(include_str!("../../examples/fourth.json")).unwrap();
    for i in 0..7 {
        let mut tree = Tree::resolve(b.draft(), &items);
        let mut layout = tree.layout(&items, current, &BTreeSet::new());
        for g in 0..layout.groups.len() {
            for c in 0..layout.groups[g].clusters.len() {
                layout.open(&items, g, c, current);
            }
        }
        let mut captions = vec![];
        let scene = tree.place(&layout, SceneOptions::default(), &mut captions);
        assert_eq!(scene.tiles.len(), expected.len());
        assert_eq!(scene.tiles.iter().map(|t| t.workspace_id).collect::<BTreeSet<_>>(), expected);
        for (j, t) in scene.tiles.iter().enumerate() {
            assert!(scene.groups[t.group].bounds.contains(&t.rect));
            assert!(!scene.tiles[..j].iter().any(|p| p.rect.overlaps(&t.rect)));
            assert_eq!(
                layout.groups[t.group].clusters[t.cluster].current,
                layout.groups[t.group].clusters[t.cluster].tiles.iter().any(|x| Some(x.workspace_id) == current)
            );
        }
        // Reuse after an open, a new selection, collapse and resize must
        // produce the same projection as starting from this document.
        let next = entries.last().map(|e| e.workspace_id);
        let collapsed = layout.clusters().map(|(_, _, c)| c.key.clone()).collect();
        let mut fresh = Tree::resolve(b.draft(), &items);
        let project = |t: &mut Tree| {
            let layout = t.layout(&items, next, &collapsed);
            assert!(layout.clusters().all(|(_, _, c)| !c.is_open() && c.collapsed != c.current));
            let options = SceneOptions { aspect: 0.65, ..Default::default() };
            let scene = t.place(&layout, options, &mut vec![]);
            (layout, scene)
        };
        assert_eq!(project(&mut tree), project(&mut fresh));
        // Only membership is reusable. A changed selection must also
        // reset the old view and label choices, even for repeated items.
        for tile in layout.groups.iter_mut().flat_map(|g| &mut g.clusters).flat_map(|c| &mut c.tiles) {
            tile.show_label = false;
            tile.view = ItemView::LivePreview;
        }
        let mut reused = tree.layout(&items, next, &BTreeSet::new());
        let mut queried = fresh.layout(&items, next, &BTreeSet::new());
        for (g, c, _) in layout.clusters() {
            reused.open_from(&items, g, c, next, Some(&layout));
            queried.open(&items, g, c, next);
        }
        assert_eq!(reused, queried);
        b.add();
        b.profile(i, None);
    }
    b.save(true);
    assert_eq!(Book::read(b.encoded()).unwrap().draft(), b.draft());
}

#[test]
fn fourth_pass_placements() {
    use super::document::{Book, Tree};
    let js: serde_json::Value = serde_json::from_str(include_str!("fourth-reference.json")).unwrap();
    let mut book = Book::read(include_str!("../../examples/fourth.json")).unwrap();
    let facts: Vec<Facts> = serde_json::from_value(js["facts"].clone()).unwrap();
    let entries: Vec<_> = facts
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let mut e = entry("fleet", vec![segment("subjects", entity(&f.kind, &f.id))], i as u64 + 1);
            e.presented.status = Some(f.status.clone());
            e
        })
        .collect();
    let mut items = OverviewItems::from_entries(&entries, &[]);
    items.enrich(&facts.into_iter().map(|f| (f.id.clone(), f)).collect());
    for (i, reference) in js["references"].as_array().unwrap().iter().enumerate() {
        book.jump(i);
        let mut tree = Tree::resolve(book.draft(), &items);
        let mut layout = tree.layout(&items, None, &BTreeSet::new());
        let expected = &js["expected"][i];
        for (level, target) in ["groups", "members"].iter().enumerate() {
            assert_eq!(serde_json::to_value(book.draft().resolution(level, None).values).unwrap(), expected[*target]);
        }
        for (g, metric) in tree.metrics.iter().enumerate() {
            let agg = &expected["metrics"][g];
            assert_eq!(metric.spend, agg["sum(spend)"].as_f64());
            assert_eq!(metric.revenue, agg["revenue"].as_f64());
            assert_eq!(metric.prs, agg["sum(prs)"].as_f64());
        }
        for g in 0..layout.groups.len() {
            for c in 0..layout.groups[g].clusters.len() {
                layout.open(&items, g, c, None);
            }
        }
        let scene = tree.place(&layout, SceneOptions::default(), &mut vec![]);
        let mid = morph(&scene, &scene, 0.5);
        for (a, b) in scene.tiles.iter().zip(&mid.tiles) {
            assert_eq!(a.rect, b.rect, "{} {:?}", book.draft().name, a.workspace_id);
        }
        let actual: Vec<_> = layout
            .groups
            .iter()
            .map(|g| (&g.heading, g.clusters.iter().map(|c| c.tiles.iter().map(|t| &t.entity.id).collect::<Vec<_>>()).collect::<Vec<_>>()))
            .collect();
        let expected: Vec<_> = reference
            .as_array()
            .unwrap()
            .iter()
            .map(|g| (&g[0], g[1].as_array().unwrap().iter().map(|c| &c[1]).collect::<Vec<_>>()))
            .collect();
        eprintln!("{} groups {}, placements {}", book.draft().name, actual.len(), shown(&layout).len());
        assert_eq!(serde_json::to_value(actual).unwrap(), serde_json::to_value(expected).unwrap());
    }

    // A local choice follows the picked path and affects its children only.
    book.jump(0);
    book.add();
    let mut tree = Tree::resolve(book.draft(), &items);
    let layout = tree.layout(&items, None, &BTreeSet::new());
    let mut captions = vec![];
    tree.place(&layout, SceneOptions::default(), &mut captions);
    let picked = captions.iter().find(|c| c.depth == 2).unwrap();
    let other = captions.iter().find(|c| c.depth == 2 && c.id != picked.id).unwrap();
    assert!(picked.path.contains(" › "));
    assert_eq!(picked.parent, layout.groups[picked.group].id);
    assert!(captions.iter().any(|c| c.depth == 3 && c.parent == picked.id && c.path.starts_with(&picked.path)));
    let default = book.draft().arrangement(2, None);
    book.choose_local(picked.id, "Grid").unwrap();
    assert_ne!(book.draft().arrangement(2, Some(picked.id)), default);
    assert_eq!(book.draft().arrangement(2, Some(other.id)), default);
    let mut tree = Tree::resolve(book.draft(), &items);
    let layout = tree.layout(&items, None, &BTreeSet::new());
    let mut moved = vec![];
    tree.place(&layout, SceneOptions::default(), &mut moved);
    assert!(moved.iter().any(|c| c.id == picked.id && c.path == picked.path));
    assert_eq!(moved.iter().find(|c| c.id == picked.id).unwrap().children_layout, book.draft().arrangement(2, Some(picked.id)));
    assert_eq!(moved.iter().find(|c| c.id == other.id).unwrap().children_layout, default);
    book.inherit(picked.id);
    assert_eq!(book.draft().arrangement(2, Some(picked.id)), default);

    book.jump(4);
    let saved = book.draft().clone();
    assert!(book.choose_profile(0, "Strip").is_err());
    assert!(book.choose_profile(usize::MAX, "Grid").is_err());
    assert_eq!(book.draft(), &saved);
    book.choose_profile(0, "Globe").unwrap();
    assert_eq!(book.draft().resolution(0, None).text("layout"), Some("globe"));
    assert_eq!(book.draft().levels[1], saved.levels[1]);
    book.revert();
    assert_eq!(book.draft(), &saved);
    book.choose_profile(0, "Wall").unwrap();
    book.save(true);
    let loaded = Book::read(book.encoded()).unwrap();
    assert_eq!(loaded.draft().resolution(0, None).text("layout"), Some("wall"));
    book.jump(4);
    assert_eq!(book.draft(), &saved);

    use crate::profiles::Setting;
    let cat = &book.draft().catalog;
    let area = Setting { profile: Some("Detailed".into()), ..Default::default() };
    let local = Setting { profile: Some("Compact".into()), edits: BTreeMap::from([("labels".into(), true.into())]) };
    let item = cat.resolve("item", "agent", &area, &local);
    assert_eq!(serde_json::to_value(item.values).unwrap(), js["inherited"]);
    assert_eq!(item.from["labels"], "instance edit");
    assert!(item.from["preview"].starts_with("area"));
}

#[test]
fn shared_book_resolves_sidebar_routes_and_refreshes_independent_facts() {
    use super::document::Book;
    let mut book = Book::read(include_str!("../../examples/fourth.json")).unwrap();
    let entries = [("alpha", "one"), ("beta", "two")]
        .into_iter()
        .enumerate()
        .map(|(i, (project, convoy))| {
            entry(
                "fleet",
                vec![
                    segment("projects", entity("project", project)),
                    segment("convoys", entity("convoy", convoy)),
                    segment("agents", entity("agent", "same")),
                ],
                i as u64 + 1,
            )
        })
        .collect();
    let mut win = OverviewWindow::default();
    win.set_motion(false);
    win.set_view_mode(ViewMode::Grid, 0.);
    win.set_document(Some(book.draft().clone()), 0.);
    win.update(entries, None, 1.6, 1.);
    let headings = |win: &OverviewWindow| win.layout().groups.iter().map(|g| g.heading.clone()).collect::<Vec<_>>();
    assert_eq!(headings(&win), ["alpha", "beta"]);
    let ids = win.layout().groups.iter().map(|g| g.id).collect::<Vec<_>>();
    assert_ne!(ids[0], ids[1]);
    book.choose_local(ids[0], "Grid").unwrap();
    book.save(false);
    let restored = Book::read(book.encoded()).unwrap();
    assert_eq!(restored.draft(), book.draft());
    book.jump(2);
    win.set_document(Some(book.draft().clone()), 2.);
    assert_eq!(headings(&win), ["N/A"]);
    win.set_facts(vec![Facts {
        id: "same".into(),
        title: "Same".into(),
        kind: "agent".into(),
        status: "working".into(),
        project: None,
        convoy: None,
        hosts: vec!["feta".into(), "local".into()],
        spend: 0,
        prs: 0,
        revenue: None,
    }]);
    win.update_unchanged(None, 1.6, 3.);
    assert_eq!(headings(&win), ["local", "feta"]);
    win.set_facts(Vec::new());
    win.update_unchanged(None, 1.6, 4.);
    assert_eq!(headings(&win), ["N/A"]);
    win.set_document(Some(restored.draft().clone()), 5.);
    assert_eq!(headings(&win), ["alpha", "beta"]);
    assert_eq!(win.layout().groups[0].id, ids[0]);
}

fn workspace_on_two_hosts() -> (OverviewWindow, Facts) {
    use super::document::Book;
    let mut window = OverviewWindow::default();
    let mut book = Book::read(include_str!("../../examples/fourth.json")).unwrap();
    book.jump(2);
    window.set_motion(false);
    window.set_view_mode(ViewMode::Grid, 0.);
    window.set_document(Some(book.draft().clone()), 0.);
    let entries = vec![entry("source", vec![segment("agents", entity("agent", "task"))], 1)];
    let facts = Facts {
        id: "task".into(),
        title: "One task".into(),
        kind: "agent".into(),
        status: "working".into(),
        project: None,
        convoy: Some("first".into()),
        hosts: vec!["feta".into(), "local".into()],
        spend: 20,
        prs: 2,
        revenue: None,
    };
    window.set_facts(vec![facts.clone()]);
    window.update(entries, None, 1.6, 1.);
    (window, facts)
}

#[test]
fn spatial_inputs_account_for_closed_members_and_keep_repeated_occurrences_distinct() {
    use super::spatial::{Destination, SpatialInputs};
    let mut projection = SpatialInputs::default();
    let fleet = cluster_fleet(65, 2);
    assert!(projection.refresh(&fleet));
    let summary = projection.tiles()[0];
    assert_eq!(summary.item, 0);
    assert_eq!(projection.tiles().len(), 129);
    assert_eq!(projection.tiles().iter().map(|t| t.summary_count.max(1)).sum::<u32>(), 130);
    assert_eq!(projection.tiles().iter().filter(|t| t.summary_count > 0).count(), 1);
    assert!(projection.tiles()[1..].iter().all(|t| t.item != 0));
    assert_eq!(
        projection.destination(fleet.content_version(), summary.group, summary.group, summary.cluster, 0),
        Some(Destination::Branch(summary.cluster))
    );
    assert_eq!(projection.destination(fleet.content_version(), summary.cluster, summary.group, summary.cluster, 1), None);
    assert!(!projection.refresh(&fleet));

    let (mut window, mut facts) = workspace_on_two_hosts();
    let mut projection = SpatialInputs::default();
    let before = window.content_version();
    assert!(projection.refresh_with_depth(&window, true));
    let [left, right] = projection.tiles() else { panic!("expected both copies") };
    let (left, right) = (*left, *right);
    assert_eq!(left.item, right.item);
    assert_ne!(left.group, right.group);
    assert_ne!(left.cluster, right.cluster);
    assert_eq!(projection.destination(before, left.group, left.group, left.cluster, left.item), Some(Destination::Branch(left.cluster)));
    assert_eq!(projection.destination(before, left.group, left.group, right.cluster, right.item), None);
    facts.hosts.retain(|h| h == "feta");
    window.set_facts(vec![facts]);
    window.update_unchanged(None, 1.6, 2.);
    assert!(projection.refresh_with_depth(&window, true));
    assert_eq!(projection.tiles(), &[right]);
    assert_eq!(projection.destination(before, right.group, right.group, right.cluster, right.item), None);
    assert_eq!(
        projection.destination(window.content_version(), right.cluster, right.group, right.cluster, right.item),
        Some(Destination::Item(right.item))
    );
}

#[test]
fn concurrent_edits_preserve_other_documents_and_conflicting_drafts() {
    use super::document::Book;
    let original = Book::read(include_str!("../../examples/fourth.json")).unwrap();
    let mut first = original.clone();
    let mut second = original.clone();
    first.add();
    first.save(false);
    second.jump(1);
    second.add();
    second.save_against(false, first.encoded()).unwrap();
    let mut merged = Book::read(second.encoded()).unwrap();
    assert_eq!(merged.draft(), second.draft());
    merged.jump(0);
    assert_eq!(merged.draft(), first.draft());

    let mut stale = original.clone();
    stale.save_against(false, second.encoded()).unwrap();
    assert_eq!(stale.draft(), first.draft());
    assert_eq!(stale.len(), original.len());

    let mut conflicting = original.clone();
    conflicting.add();
    conflicting.add();
    let local = conflicting.draft().clone();
    assert!(conflicting.save_against(false, "invalid").is_err());
    assert_eq!(conflicting.draft(), &local);
    assert_eq!(conflicting.encoded(), original.encoded());
    conflicting.save_against(false, stale.encoded()).unwrap();
    assert_eq!(conflicting.index(), original.len());
    assert_eq!(conflicting.draft().levels, local.levels);
    conflicting.jump(0);
    assert_eq!(conflicting.draft(), first.draft());
    conflicting.jump(1);
    assert_eq!(conflicting.draft(), second.draft());
    first.save_against(true, conflicting.encoded()).unwrap();
    assert_eq!(first.len(), original.len() + 2);
}

#[test]
fn a_second_lens_keeps_its_cluster_readable_within_the_same_budget() {
    let mut window = long_row();
    let group = &window.layout().groups[0];
    let target = (group.id, group.clusters[9].id.0);
    window.set_budget(Budget { clusters: 2, items: 2, width: 100.0 });
    window.set_detail_target(Some(target));
    window.update_unchanged(window.current(), 1.6, 6000.0);
    assert_eq!(opened(&window), [0, 9]);
    window.set_grid(GridPacking::Shelves, 0.0, 50.0, 6010.0);
    window.update_unchanged(window.current(), 1.6, 6010.0);
    assert_eq!(opened(&window), [0, 9]);
    window.set_budget(Budget { clusters: 2, items: 1, width: 100.0 });
    assert_eq!(opened(&window), [0]);
    window.set_budget(Budget { clusters: 2, items: 2, width: 100.0 });
    window.set_detail_target(None);
    window.update_unchanged(window.current(), 1.6, 6020.0);
    assert_eq!(opened(&window), [0]);
}

#[test]
fn unavailable_layouts_cannot_poison_a_saved_book() {
    use super::document::Book;
    use serde_json::{json, Value};

    let mut fixture: Value = serde_json::from_str(include_str!("../../examples/fourth.json")).unwrap();
    for target in ["groups", "members"] {
        let table = &mut fixture["catalog"]["defs"][target];
        table["shared"]["Future"] = json!({"layout":"grid"});
        table["user"]["Future"] = json!({"layout":"future-layout"});
        table["user"]["Fallback"] = json!({"layout":"grid"});
    }
    let mut book = Book::read(&fixture.to_string()).unwrap();
    let original = book.draft().clone();
    assert!(book.choose_profile(0, "Future").is_err());
    assert!(book.choose_profile(1, "Future").is_err());
    assert!(book.choose_local(42, "Future").is_err());
    assert_eq!(book.draft(), &original);
    for level in [0, 1] {
        for _ in 0..24 {
            book.profile(level, None);
            book.save(false);
            assert_eq!(Book::read(book.encoded()).unwrap().draft(), book.draft());
        }
    }
    book.choose_profile(0, "Fallback").unwrap();
    book.choose_local(42, "Fallback").unwrap();
    book.save(true);
    let restored = Book::read(book.encoded()).unwrap();
    assert_eq!(restored.draft(), book.draft());
    assert_eq!(restored.draft().catalog.defs["groups"]["user"]["Future"]["layout"], "future-layout");
}

#[test]
fn tile_profiles_follow_the_arrangement_of_the_containing_leaf() {
    use super::document::Book;
    let mut fixture: serde_json::Value = serde_json::from_str(include_str!("../../examples/fourth.json")).unwrap();
    // Make the item profile observable at any zoom.
    for table in fixture["catalog"]["defs"]["item"].as_object_mut().unwrap().values_mut() {
        table["user"]["Detailed"] = serde_json::json!({"labels":false});
    }
    let mut book = Book::read(&fixture.to_string()).unwrap();
    let mut win = OverviewWindow::default();
    win.set_motion(false);
    win.set_view_mode(ViewMode::Grid, 0.);
    win.set_document(Some(book.draft().clone()), 0.);
    win.update(
        ["one", "two"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| {
                entry(
                    "fleet",
                    vec![
                        segment("projects", entity("project", "shared")),
                        segment("convoys", entity("convoy", name)),
                        segment("agents", entity("agent", name)),
                    ],
                    i as u64 + 1,
                )
            })
            .collect(),
        None,
        1.6,
        1.,
    );
    let parent = win.layout().groups[0].id;
    let leaf = win.layout().groups[0].clusters[0].id.0;
    let labels = |w: &OverviewWindow| w.layout().groups[0].clusters.iter().map(|c| c.tiles[0].show_label).collect::<Vec<_>>();
    assert_eq!(labels(&win), [true, true]);
    book.choose_local(parent, "Review").unwrap();
    win.set_document(Some(book.draft().clone()), 2.);
    assert_eq!(labels(&win), [true, true]);
    book.choose_local(leaf, "Review").unwrap();
    win.set_document(Some(book.draft().clone()), 3.);
    assert_eq!(labels(&win), [false, true]);
    book.inherit(leaf);
    book.inherit(parent);
    book.choose_profile(2, "Review").unwrap();
    win.set_document(Some(book.draft().clone()), 4.);
    assert_eq!(labels(&win), [false, false]);
    book.revert();
    win.set_document(Some(book.draft().clone()), 5.);
    assert_eq!(labels(&win), [true, true]);
}

#[test]
fn bundled_member_detail_applies_only_to_the_selected_occurrence() {
    let mut book = document::Book::builtin().unwrap();
    let mut window = long_row();
    window.set_motion(false);
    window.set_view_mode(ViewMode::Grid, 5100.);
    window.set_document(Some(book.draft().clone()), 5200.);
    let members = |w: &OverviewWindow| {
        w.layout().clusters().flat_map(|(_, _, c)| c.tiles.iter().filter(|t| !t.current).map(move |t| (c.id.0, t.view))).collect::<Vec<_>>()
    };
    let original = members(&window);
    let selected = original.iter().find(|(_, v)| *v > ItemView::Chip).unwrap().0;
    assert!(original.iter().any(|(id, v)| *id != selected && *v > ItemView::Chip));
    book.choose_local(selected, "Chips").unwrap();
    window.set_document(Some(book.draft().clone()), 5300.);
    let mut expected = original.clone();
    for (id, view) in &mut expected {
        if *id == selected {
            *view = ItemView::Chip;
        }
    }
    assert_eq!(members(&window), expected);
    book.inherit(selected);
    window.set_document(Some(book.draft().clone()), 5400.);
    assert_eq!(members(&window), original);
}

#[test]
fn a_workspaces_round_trip_restores_the_profile_and_its_detail() {
    use super::document::Book;
    let mut book = Book::builtin().unwrap();
    let mut window = long_row();
    window.set_motion(false);
    window.set_view_mode(ViewMode::Grid, 5100.);
    let views = |w: &OverviewWindow| {
        w.layout().clusters().flat_map(|(_, _, c)| c.tiles.iter().filter(|t| !t.current).map(|t| t.view)).collect::<Vec<_>>()
    };
    window.set_document(Some(book.draft().clone()), 5200.);
    assert!(views(&window).iter().any(|v| *v > ItemView::Chip));
    book.choose_profile(book.draft().levels.len(), "Chips").unwrap();
    window.set_document(Some(book.draft().clone()), 5300.);
    let compact = views(&window);
    assert!(!compact.is_empty() && compact.iter().all(|v| *v == ItemView::Chip));
    window.set_document(None, 5400.);
    assert!(views(&window).iter().any(|v| *v > ItemView::Chip));
    window.set_document(Some(book.draft().clone()), 5500.);
    assert_eq!(views(&window), compact);
}

fn caption_fleet(n: u64) -> OverviewWindow {
    let mut window = cluster_fleet(n, 1);
    let book = document::Book::read(include_str!("../../examples/fourth.json")).unwrap();
    window.set_view_mode(ViewMode::Grid, 2.);
    window.set_document(Some(book.draft().clone()), 3.);
    assert_eq!(window.captions().len(), n as usize);
    window
}

#[test]
fn caption_lookup_follows_the_current_layout_in_paint_order() {
    for size in [64, 65, 2048] {
        let mut window = caption_fleet(size);
        let order: Vec<_> = window.captions().iter().map(|c| c.id).collect();
        for c in window.captions().iter().rev() {
            assert!(std::ptr::eq(window.caption(c.id).unwrap(), c));
        }
        assert!(window.caption(0).is_none());
        assert!(window.caption(u64::MAX).is_none());
        assert!(window.captions().iter().map(|c| c.id).eq(order.iter().copied()));
        window.set_document(None, 4.);
        assert!(order.iter().all(|&id| window.caption(id).is_none()));
        let book = document::Book::read(include_str!("../../examples/fourth.json")).unwrap();
        window.set_document(Some(book.draft().clone()), 5.);
        assert!(order.iter().all(|&id| window.caption(id).is_some()));
    }
}

#[test]
fn focus_finds_every_closed_copy_and_preserves_each_collapse_choice() {
    let (mut window, mut facts) = workspace_on_two_hosts();
    let here = Some(tab_workspace_id(1));
    let check = |w: &OverviewWindow, copies: usize, focused: bool| {
        let layout = w.layout();
        assert_eq!(layout.clusters().count(), copies);
        for (_, _, c) in layout.clusters() {
            assert_eq!(c.current, focused);
            assert_eq!(c.collapsed, !focused);
            assert_eq!(c.is_open(), focused);
            assert_eq!(c.tiles.len(), usize::from(focused));
            if focused {
                assert_eq!(Some(c.tiles[0].workspace_id), here);
            }
        }
    };
    window.toggle_cluster(0, 0, 2.);
    window.toggle_cluster(1, 0, 3.);
    check(&window, 2, false);
    window.update_unchanged(here, 1.6, 4.);
    check(&window, 2, true);
    facts.hosts.remove(0);
    window.set_facts(vec![facts.clone()]);
    window.update_unchanged(here, 1.6, 5.);
    check(&window, 1, true);
    facts.hosts.push("feta".into());
    window.set_facts(vec![facts]);
    window.update_unchanged(here, 1.6, 6.);
    check(&window, 2, true);
    window.update_unchanged(None, 1.6, 7.);
    check(&window, 2, false);
}

#[test]
fn spatial_projection_tracks_profile_axes_and_depth_independently_of_membership() {
    use super::{document::Book, spatial::SpatialInputs};
    let mut file: serde_json::Value = serde_json::from_str(include_str!("../../examples/fourth.json")).unwrap();
    file["catalog"]["defs"]["groups"]["shared"]["Cost vs revenue"]["bindings.z"] = "sum(prs)".into();
    let mut book = Book::read(&file.to_string()).unwrap();
    book.jump(3);
    let mut window = OverviewWindow::default();
    window.set_motion(false);
    window.set_view_mode(ViewMode::Grid, 0.);
    window.set_document(Some(book.draft().clone()), 0.);
    window.set_facts(vec![Facts {
        title: "Task".into(),
        id: "task".into(),
        kind: "agent".into(),
        status: "working".into(),
        project: Some("demo".into()),
        convoy: None,
        hosts: vec![],
        spend: 20,
        prs: 2,
        revenue: Some(35),
    }]);
    window.update(vec![entry("source", vec![segment("agents", entity("agent", "task"))], 1)], None, 1.6, 1.);
    let mut projection = SpatialInputs::default();
    assert!(projection.refresh(&window));
    let flat = projection.tiles()[0];
    assert_eq!(flat.axes, [20., 35., 0.]);
    assert!(projection.refresh_with_depth(&window, true));
    assert_eq!(projection.tiles()[0], super::spatial::Tile { axes: [20., 35., 2.], ..flat });
    assert!(!projection.refresh_with_depth(&window, true));
    assert!(projection.refresh(&window));
    assert_eq!(projection.tiles()[0], flat);
}

#[test]
fn switching_from_overview_publishes_only_destination_detail() {
    let mut window = long_row();
    window.set_budget(Budget { width: 750., ..Budget::default() });
    assert_eq!(opened(&window), [0]);
    let version = window.content_version();
    let from = window.camera(6000.);
    let destination = Some(tab_workspace_id(12));
    window.update_unchanged(destination, 1.6, 6000.);
    assert_eq!(window.camera(6000.), from);
    assert_eq!(opened(&window).len(), 12);
    assert_eq!(window.content_version(), version + 1);
    window.update_unchanged(destination, 1.6, 11000.);
    assert_eq!(window.camera(11000.), window.target());
    assert_eq!(window.content_version(), version + 1);
}

#[test]
fn projected_pages_keep_detail_candidates_within_the_membership_budget() {
    use super::document::Book;
    let mut book = Book::read(include_str!("../../examples/fourth.json")).unwrap();
    book.choose_profile(2, "Review").unwrap();
    let mut w = cluster_fleet(8, 2);
    w.set_motion(false);
    w.set_view_mode(ViewMode::Grid, 0.);
    w.set_budget(Budget { clusters: 3, items: 6, width: 1000. });
    w.set_grid(GridPacking::Shelves, 0., 300., 1.);
    w.open(2.);
    for (i, (profile, expected)) in [("Grid", 1), ("Globe", 3), ("Wall", 3), ("Grid", 1)].into_iter().enumerate() {
        book.choose_profile(0, profile).unwrap();
        w.set_document(Some(book.draft().clone()), 3. + i as f64);
        assert_eq!(opened(&w).len(), expected, "{profile}");
    }
}
