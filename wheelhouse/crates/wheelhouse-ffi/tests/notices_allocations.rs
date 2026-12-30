//! The notices' part of a frame (AGENTS.md, "Allocation"): settling what shows
//! and reading the list allocate nothing while nothing new is said. Counted by
//! this test binary's global allocator, on the measuring thread.

use rigging_alloc::allocations;
use wheelhouse_ffi::*;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

fn text(s: &str) -> Text {
    Text { data: s.as_ptr(), len: s.len() }
}

fn read(t: Text) -> String {
    unsafe { String::from_utf8(std::slice::from_raw_parts(t.data, t.len).to_vec()).unwrap() }
}

fn at(us: u64) -> WheelhouseNoticeTime {
    WheelhouseNoticeTime { us, local_s: 1_798_639_320 + (us / 1_000_000) as i64 }
}

fn post(words: &'static str, place: &[u8]) -> WheelhouseNoticePost {
    let (place, place_len) = (place.as_ptr(), place.len());
    WheelhouseNoticePost { text: text(words), from: text("Settings"), window: 7, place, place_len, just_done: 0 }
}

fn empty() -> WheelhouseNotice {
    let place = std::ptr::null();
    WheelhouseNotice { id: 0, text: text(""), from: text(""), when: text(""), window: 0, place, place_len: 0 }
}

unsafe fn idle(n: *mut WheelhouseNotices, held: &[WheelhouseNoticePost], connected: u32) -> u64 {
    let frame = |i: u64| {
        let now = at(20_000_000 + i);
        assert_eq!(wheelhouse_notices_hold(n, text("sidebar"), held.as_ptr(), held.len(), now), 1);
        assert_eq!(wheelhouse_notices_fleet(n, text("s"), text("kiwi"), text("no route"), connected, now), 1);
        let shown = wheelhouse_notices_frame(n, now, 1, 0);
        let mut notice = empty();
        for index in 0..shown.count {
            assert_eq!(wheelhouse_notices_get(n, index, now, &mut notice), 1);
        }
        assert_eq!(wheelhouse_notices_failure(n).len == 0, shown.failing == 0);
    };
    frame(0);
    allocations(|| (1..1000).for_each(frame))
}

#[test]
fn an_idle_frame_allocates_nothing() {
    unsafe {
        let n = wheelhouse_notices_create();
        let held = [post("A table was refused.", &[]), post("A section has no fields.", &[])];
        let quiet = idle(n, &[], 1);
        wheelhouse_notices_post(n, &post("Couldn't save your settings.", &[1, 2, 3]), at(0));
        let listing = idle(n, &held, 1);
        wheelhouse_notices_fleet(n, text("s"), text("kiwi"), text("no route"), 0, at(0));
        let failing = idle(n, &held, 0);
        assert_eq!(wheelhouse_notices_frame(n, at(21_000_000), 1, 0).failing, 1);
        eprintln!("999 idle frames: {quiet} with no notices, {listing} listing 3, {failing} with the fleet gone too");
        assert_eq!((quiet, listing, failing), (0, 0, 0));
        wheelhouse_notices_free(n);
    }
}

#[test]
fn a_notice_reads_back_as_it_was_posted() {
    unsafe {
        let n = wheelhouse_notices_create();
        let id = wheelhouse_notices_post(n, &post("Couldn't save your settings.", &[1, 2, 3]), at(0));
        let mut notice = empty();
        assert_eq!(wheelhouse_notices_get(n, 0, at(120_000_000), &mut notice), 1);
        assert_eq!((notice.id, notice.window, read(notice.when)), (id, 7, "2 min ago".into()));
        assert_eq!((read(notice.text), read(notice.from)), ("Couldn't save your settings.".into(), "Settings".into()));
        assert_eq!(std::slice::from_raw_parts(notice.place, notice.place_len), [1, 2, 3]);
        let bad = WheelhouseNoticePost { text: Text { data: [0xffu8].as_ptr(), len: 1 }, ..post("", &[]) };
        assert_eq!(wheelhouse_notices_post(n, &bad, at(0)), 0);
        wheelhouse_notices_dismiss(n, id);
        assert_eq!(wheelhouse_notices_get(n, 0, at(0), &mut notice), 0);
        wheelhouse_notices_free(n);
    }
}
