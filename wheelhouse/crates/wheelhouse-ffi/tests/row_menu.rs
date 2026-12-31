//! A row's menu through the C ABI (AGENTS.md, "Allocation"): an open menu's
//! idle frame allocates nothing, a window with none asks nothing, and what it
//! runs comes back once, to the window that asked. Counted by this test
//! binary's global allocator, on the measuring thread.
//! wheelhouse-tables' `row_menu` test has what a menu holds.
use std::ffi::CStr;
use std::mem::MaybeUninit;
use std::ptr;

use rigging_alloc::allocations;
use wheelhouse_ffi::row_menu::*;
use wheelhouse_ffi::tables_provider::*;
use wheelhouse_ffi::*;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

const CONFIG: &str = include_str!("../../../data/sidebar/daily-driver.kdl");
const FACTS: &str = include_str!("../../../data/sidebar/fixture.jsonl");

fn text(s: &str) -> Text {
    Text { data: s.as_ptr(), len: s.len() }
}

fn read(text: &Text) -> String {
    unsafe { String::from_utf8(std::slice::from_raw_parts(text.data, text.len).to_vec()).unwrap() }
}

unsafe fn sidebar() -> *mut WheelhouseCore {
    let mut error = ptr::null_mut();
    let h = wheelhouse_create(CONFIG.as_ptr(), CONFIG.len(), &mut error);
    assert!(error.is_null() && !h.is_null());
    for line in FACTS.lines().filter(|line| !line.trim().is_empty()) {
        assert_eq!(wheelhouse_apply_patch_json(h, 100, text("fixture"), text(line), &mut error), 1);
    }
    h
}

unsafe fn frame(menu: *mut WheelhouseRowMenu, h: *mut WheelhouseCore, provider: *const WheelhouseTablesProvider) -> WheelhouseRowMenuView {
    let mut view = MaybeUninit::uninit();
    assert_eq!(wheelhouse_row_menu_read(menu, h, provider, 0, ptr::null_mut(), view.as_mut_ptr()), 1);
    view.assume_init()
}

#[test]
fn an_open_menu_allocates_only_when_something_changed() {
    // No Tender listens here, so nothing the provider sends is answered.
    std::env::set_var("TENDER_ROOT", std::env::temp_dir().join(format!("wh-menu-{}", std::process::id())));
    unsafe {
        let mut error = ptr::null_mut();
        let provider = wheelhouse_tables_provider_start(text(""), text("tender/ab12:flotilla/http"), None, &mut error);
        assert!(!provider.is_null(), "{:?}", (!error.is_null()).then(|| CStr::from_ptr(error)));
        let h = sidebar();
        let convoy = || EntityView { provider: text("fixture"), kind: text("convoy"), id: text("project:p/convoy:multi") };
        let menu = wheelhouse_row_menu_open(h, provider, convoy(), &mut error);
        assert!(error.is_null() && !menu.is_null());
        let view = frame(menu, h, provider);
        let items = std::slice::from_raw_parts(view.items, view.items_len);
        assert_eq!(items.iter().map(|item| read(&item.label)).collect::<Vec<_>>(), ["Open", "Open in split"]);
        assert_eq!((items[1].group, items[1].is_act, items[1].intent), (WHEELHOUSE_ROW_MENU_OPENINGS, 0, WHEELHOUSE_INTENT_OPEN_IN_SPLIT));
        assert!(read(&view.wait).starts_with("the fleet can't be reached (waiting: "), "{}", read(&view.wait));

        let idle = allocations(|| {
            for _ in 0..1000 {
                std::hint::black_box(frame(menu, h, provider));
            }
        });
        assert_eq!(idle, 0, "an open menu's idle frame allocated");

        // With facts coming in for other rows it is read again, at
        // the cost of working out where its own row opens, however many come.
        let other = FACTS.lines().find(|line| line.contains("flotilla-org/wheelhouse#137")).unwrap();
        let mut busy = Vec::new();
        for now in 0..100 {
            let renamed = other.replace("flotilla-org/wheelhouse#137", &format!("Fix {now}"));
            assert_eq!(wheelhouse_apply_patch_json(h, 200 + now, text("fixture"), text(&renamed), &mut error), 1);
            wheelhouse_snapshot_release(wheelhouse_snapshot_acquire(h, &mut error));
            busy.push(allocations(|| {
                std::hint::black_box(frame(menu, h, provider));
            }));
        }
        println!("row menu: {idle} allocations a thousand idle frames, {} a busy one", busy[0]);
        assert!(busy[0] <= 200, "a busy frame made {} allocations", busy[0]);
        assert!(busy.iter().all(|frame| *frame <= busy[0]), "it grew: {busy:?}");

        let mut out = VerbAnswerView { window: 0, request: 0, done: 0, why: text("") };
        assert_eq!(
            wheelhouse_row_menu_run(menu, h, provider, 0, ptr::null_mut(), 0, ptr::null(), 0, ptr::null(), 0, 7, &mut error),
            0,
            "it offers no act"
        );
        assert!(!error.is_null());
        wheelhouse_string_free(error);
        let none = allocations(|| (0..100).for_each(|_| assert_eq!(wheelhouse_tables_provider_answer(provider, 0, &mut out), 0)));
        assert_eq!(none, 0, "a frame no verb was answered in allocated");
        wheelhouse_row_menu_close(menu);
        wheelhouse_destroy(h);
        wheelhouse_tables_provider_stop(provider);
    }
}
