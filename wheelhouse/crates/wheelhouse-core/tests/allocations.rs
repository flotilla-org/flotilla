//! What a host's frame costs in allocations (#676): a counting global
//! allocator, per thread, around the calls native makes each frame. An idle
//! frame allocates nothing; a frame that renames a workspace allocates the
//! same however many frames came before it.
mod common;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;

use binnacle_group::items::ItemSource;
use common::{entity, patch, text, worker, Feed, CONFIG};
use wheelhouse_core::following::Selection;
use wheelhouse_core::sidebar::{Action, HostEffect, Workspace};
use wheelhouse_core::subject_source::{Narrowed, Polled};
use wheelhouse_core::suggested_layout::{Content, LocalRecipe, RebindPolicy, ViewSpec};
use wheelhouse_core::{Sidebar, WorkspaceId};

struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|n| n.set(n.get() + 1));
        }
        System.alloc(layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|n| n.set(n.get() + 1));
        }
        System.realloc(ptr, layout, size)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The allocations `f` makes on this thread.
fn allocations(f: impl FnOnce()) -> u64 {
    ALLOCATIONS.with(|n| n.set(0));
    COUNTING.with(|c| c.set(true));
    f();
    COUNTING.with(|c| c.set(false));
    ALLOCATIONS.with(Cell::get)
}

fn local() -> WorkspaceId {
    "01920a6b-7c3d-7e4f-8a1b-2c3d4e5f6a7d".parse().unwrap()
}

/// A subject workspace and a local one, open.
fn session() -> Sidebar {
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    let subject = entity("vessel", "v");
    sidebar.feed(100, [patch(subject.clone(), &[("action.primary.recipe", text("true")), ("display.label", text("Vee"))])]);
    let effects = sidebar.dispatch(Action::Activate { entity: subject }).unwrap();
    let [HostEffect::Materialize { request_id, .. }] = effects[..] else {
        panic!("expected materialize: {effects:?}");
    };
    sidebar.complete(request_id, Ok(Some(worker())));
    sidebar.dispatch(Action::NewWorkspace { workspace: local(), name: Some("Local".into()), home: Default::default() }).unwrap();
    sidebar.observe(
        vec![
            Workspace { id: worker(), position: 0, name: "Vee".into(), selected: true },
            Workspace { id: local(), position: 1, name: "Local".into(), selected: false },
        ],
        vec![],
    );
    sidebar
}

/// What native's frame asks the core whatever happened (the workspace
/// store's gate, and the Automation Endpoint's stamp), and when the name
/// generation moved, the overlays it copies labels and themes from. Returns
/// the generation it saw.
fn frame(sidebar: &Sidebar, copied: u64) -> u64 {
    let gate =
        [sidebar.revision(), sidebar.content_revision(), sidebar.overlay_revision(), sidebar.life_generation(), sidebar.semantic_stamp()];
    black_box(gate);
    let names = sidebar.name_generation();
    if names != copied {
        for id in [worker(), local()] {
            black_box(sidebar.overlay(id).unwrap());
        }
    }
    names
}

#[test]
fn an_idle_frame_allocates_nothing() {
    let sidebar = session();
    let copied = frame(&sidebar, 0);
    let idle = allocations(|| {
        for _ in 0..1000 {
            assert_eq!(frame(&sidebar, copied), copied);
        }
    });
    eprintln!("1000 idle frames: {idle} allocations");
    assert_eq!(idle, 0);
}

#[test]
fn a_renaming_frame_allocates_the_same_however_many_came_before() {
    let mut sidebar = session();
    let mut copied = frame(&sidebar, 0);
    let mut per_frame = vec![];
    for n in 0..300u32 {
        let name = if n % 2 == 0 { "Build" } else { "Notes" };
        let mood = if n % 3 == 0 { None } else { Some("grove".to_owned()) };
        per_frame.push(allocations(|| {
            sidebar.dispatch(Action::RenameWorkspace { workspace: local(), name: Some(name.into()) }).unwrap();
            sidebar.dispatch(Action::SetWorkspaceMood { workspace: worker(), mood }).unwrap();
            copied = frame(&sidebar, copied);
        }));
    }
    let (min, max) = (per_frame.iter().min().unwrap(), per_frame.iter().max().unwrap());
    eprintln!("a renaming frame: {min} to {max} allocations over {} frames", per_frame.len());
    // The first frames may grow buffers once; after that, no growth.
    let settled = &per_frame[10..];
    assert_eq!(settled[..settled.len() / 2].iter().max(), settled[settled.len() / 2..].iter().max(), "{per_frame:?}");
}

/// The subjects source's delta path, as a debug table or a narrowed source
/// takes it each frame (wheelhouse#975): idle, nothing; busy (one subject's
/// label changed), the changed item read out and nothing that grows with
/// the frames before.
#[test]
fn the_subjects_delta_path_allocates_nothing_when_idle() {
    let mut sidebar = session();
    for n in 0..50 {
        let convoy = entity("convoy", &format!("project:p/convoy:c{n}"));
        sidebar.feed(100, [patch(convoy, &[("display.label", text("C"))])]);
    }
    let mut deltas = Vec::with_capacity(16);
    let (mut narrowed_deltas, mut snapshot) = (Vec::with_capacity(16), Vec::new());
    let mut since = sidebar.subjects().version();
    let mut convoys = Narrowed::kind("convoy");
    assert_eq!(convoys.poll(sidebar.subjects(), &mut narrowed_deltas, &mut snapshot), Polled::Snapshot);
    let idle = allocations(|| {
        for _ in 0..1000 {
            since = sidebar.subjects().deltas(since, &mut deltas).unwrap();
            assert!(deltas.is_empty());
            assert_eq!(convoys.poll(sidebar.subjects(), &mut narrowed_deltas, &mut snapshot), Polled::Deltas);
            assert!(narrowed_deltas.is_empty());
        }
    });
    eprintln!("subjects: 1000 idle frames: {idle} allocations");
    assert_eq!(idle, 0);
    let mut per_frame = vec![];
    for n in 0..200u32 {
        let label = if n % 2 == 0 { "Build" } else { "Notes" };
        sidebar.feed(100, [patch(entity("convoy", "project:p/convoy:c7"), &[("display.label", text(label))])]);
        per_frame.push(allocations(|| {
            since = sidebar.subjects().deltas(since, &mut deltas).unwrap();
            assert_eq!(deltas.len(), 1);
            assert_eq!(convoys.poll(sidebar.subjects(), &mut narrowed_deltas, &mut snapshot), Polled::Deltas);
            assert_eq!(narrowed_deltas.len(), 1);
        }));
    }
    let (min, max) = (per_frame.iter().min().unwrap(), per_frame.iter().max().unwrap());
    eprintln!("subjects: a busy frame (one label changed): {min} to {max} allocations over {} frames", per_frame.len());
    assert_eq!(min, max, "{per_frame:?}");
}

#[test]
fn opening_a_profile_pays_once_for_the_document_and_reuses_the_scene() {
    use wheelhouse_core::overview::{document::Book, entries, OverviewWindow, ViewMode};

    let sidebar = session();
    let current = Some(local());
    let rows = entries(&sidebar.snapshot_shared().surface);
    let mut window = OverviewWindow::default();
    window.set_motion(false);
    window.set_view_mode(ViewMode::Grid, 0.);
    window.update(rows, current, 1.6, 1.);
    let busy = allocations(|| {
        let book = Book::read(include_str!("../examples/fourth.json")).unwrap();
        window.set_document(Some(book.draft().clone()), 2.);
        window.open(3.);
    });
    window.update_unchanged(current, 1.6, 4.);
    assert!(!window.metrics().is_empty());
    let version = window.content_version();
    let idle = allocations(|| {
        for tick in 5..1005 {
            window.update_unchanged(current, 1.6, f64::from(tick));
            black_box((window.metrics(), window.captions(), window.scene_at(f64::from(tick))));
        }
    });
    eprintln!("profile load and open {busy}, 1000 idle scene reads {idle}");
    assert_eq!(version, window.content_version());
    assert_eq!(idle, 0);
}

#[test]
fn rotating_a_cached_overview_reuses_the_spatial_inputs() {
    use wheelhouse_core::overview::{entries, navigation::Navigation, spatial::SpatialInputs, OverviewWindow};

    let sidebar = session();
    let mut window = OverviewWindow::default();
    window.update(entries(&sidebar.snapshot_shared().surface), Some(local()), 1.6, 1.);
    let mut scene = SpatialInputs::default();
    let mut nav = Navigation::default();
    let revision = window.content_version();
    let busy = allocations(|| assert!(scene.refresh(&window)));
    assert!(!scene.tiles().is_empty());
    nav.advance(&scene, revision, 1, None, 1., true);
    let start = nav.pose().yaw;
    nav.press(None);
    let rotating = allocations(|| {
        for tick in 1..=1000 {
            assert!(!scene.refresh(&window));
            nav.advance(&scene, revision, 1, None, f64::from(tick * 10), true);
            nav.drag([tick as f32, 0.], [1440., 900.]);
            black_box((nav.pose(), scene.tiles(), scene.branches()));
        }
    });
    assert_ne!(start, nav.pose().yaw);
    eprintln!("first spatial refresh {busy}, 1000 rotating frames {rotating}");
    assert_eq!(rotating, 0);
}

// A View that follows a selection costs an idle frame nothing: what it
// follows, its item's draft and which of the two shows are read by borrow,
// and a selection reported again unchanged is only compared.
#[test]
fn an_idle_frame_of_a_following_view_allocates_nothing() {
    let mut sidebar = session();
    let desk = local();
    let list = ViewSpec { content: Content::Local(LocalRecipe::File { path: "/list".into() }), presentation: None, role: None };
    sidebar.set_slot(desk, "u:0", list, RebindPolicy::Replace).unwrap();
    let panel = sidebar.add_selection_slot(desk, "u:0", 0).unwrap();
    let about = [entity("vessel", "gone"), entity("vessel", "v")];
    let items: Vec<String> = (0..100).map(|n| format!("project:p/item:{n:03}")).collect();
    let selection = |item| Selection { item, title: "Which file?", about: &about, text: "Which file is it in?" };
    sidebar.select(desk, "u:0", Some(&selection(&items[0])));
    sidebar.set_draft(&items[0], "the first");
    sidebar.stand_selection(desk, "u:0", true);
    let idle = allocations(|| {
        for _ in 0..1000 {
            assert!(!sidebar.select(desk, "u:0", Some(&selection(&items[0]))));
            let (_, of, selected) = sidebar.followed(desk, &panel).unwrap();
            black_box((sidebar.draft(&selected.unwrap().item), sidebar.selection_opens(desk, of)));
            black_box(sidebar.following_shows(desk, of, 900.0, 700.0));
            sidebar.stand_selection(desk, "u:0", true);
            black_box(sidebar.content_revision());
        }
    });
    // Its text is copied into what the last selection used.
    let busy = allocations(|| {
        for item in &items[1..] {
            assert!(sidebar.select(desk, "u:0", Some(&selection(item))));
        }
    });
    eprintln!("1000 idle frames: {idle} allocations; 99 changed selections: {busy}");
    assert_eq!(idle, 0);
    // The entities it is about are cloned, two strings each.
    assert!(busy <= 99 * 2 * 3, "{busy}");
}
