//! The notices (docs/design/notices.md): what Wheelhouse has to tell the
//! person, behind the sidebar footer's count, its list, the pop-up and the
//! failure said above the footer. One store serves every window. A frame that
//! says what it said before allocates nothing.
use wheelhouse_core::notices::{Notices, Post, Time};

use crate::{slice, Text};

pub struct WheelhouseNotices {
    notices: Notices,
    /// What the last wheelhouse_notices_get wrote `when` in.
    when: String,
}

/// One moment on two clocks.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseNoticeTime {
    /// A monotonic clock's, in microseconds: `due_us` is on it.
    pub us: u64,
    /// The person's: seconds since 1970, as their clock shows it.
    pub local_s: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseNoticePost {
    pub text: Text,
    /// What it is from, as the list names it.
    pub from: Text,
    /// The window it is about, or 0.
    pub window: u64,
    /// Where going there goes: the host's own bytes, given back as they are.
    pub place: *const u8,
    pub place_len: usize,
    /// It answers what the person just did, so it pops up.
    pub just_done: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseNotice {
    pub id: u64,
    pub text: Text,
    pub from: Text,
    /// When it last happened, in words. Borrowed until the next get.
    pub when: Text,
    pub place: *const u8,
    pub place_len: usize,
}

/// What the windows show now.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WheelhouseNoticesShown {
    pub count: usize,
    /// A failure takes over (wheelhouse_notices_failure).
    pub failing: u32,
    /// The notice that pops up, or 0, and the window it is about.
    pub popup: u64,
    pub popup_window: u64,
    /// How far it has gone into the count, 0 to 1.
    pub shrunk: f32,
    /// When to build a frame next, or 0.
    pub due_us: u64,
}

impl WheelhouseNoticeTime {
    fn get(self) -> Time {
        Time { us: self.us, local_s: self.local_s }
    }
}

impl WheelhouseNoticePost {
    unsafe fn get<'a>(&self) -> Result<Post<'a>, String> {
        let Self { text, from, window, place, place_len, just_done } = *self;
        Ok(Post { text: text.borrow()?, from: from.borrow()?, window, place: slice(place, place_len)?, just_done: just_done != 0 })
    }
}

#[no_mangle]
pub extern "C" fn wheelhouse_notices_create() -> *mut WheelhouseNotices {
    Box::into_raw(Box::new(WheelhouseNotices { notices: Notices::default(), when: String::new() }))
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_notices_free(n: *mut WheelhouseNotices) {
    if !n.is_null() {
        drop(Box::from_raw(n));
    }
}

/// Adds a notice, or says again one that reads the same. Returns its ID, or 0
/// for text that isn't UTF-8.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_notices_post(
    n: *mut WheelhouseNotices,
    post: *const WheelhouseNoticePost,
    now: WheelhouseNoticeTime,
) -> u64 {
    match (n.as_mut(), post.as_ref().map(|post| post.get())) {
        (Some(n), Some(Ok(post))) => n.notices.post(post, now.get()),
        _ => 0,
    }
}

/// Everything `source` has to say for now, each notice until it is no longer
/// given. One dismissed meanwhile stays away until it goes and comes back.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_notices_hold(
    n: *mut WheelhouseNotices,
    source: Text,
    posts: *const WheelhouseNoticePost,
    count: usize,
    now: WheelhouseNoticeTime,
) {
    let (Some(n), Ok(source), Ok(posts)) = (n.as_mut(), source.borrow(), slice(posts, count)) else { return };
    // Few enough for the stack nearly always.
    let mut few = [Post::default(); 8];
    let read = |to: &mut [Post]| to.iter_mut().zip(posts).try_for_each(|(to, post)| post.get().map(|post| *to = post));
    if count <= few.len() {
        if read(&mut few).is_err() {
            return;
        }
        n.notices.hold(source, &few[..count], now.get());
    } else {
        let mut many = vec![Post::default(); count];
        if read(&mut many).is_err() {
            return;
        }
        n.notices.hold(source, &many, now.get());
    }
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_notices_dismiss(n: *mut WheelhouseNotices, id: u64) {
    if let Some(n) = n.as_mut() {
        n.notices.dismiss(id);
    }
}

/// How the fleet `key` stands. Once it has been gone for a few seconds, that
/// takes over until it is back. `why` is what its connection says meanwhile.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_notices_fleet(
    n: *mut WheelhouseNotices,
    key: Text,
    name: Text,
    why: Text,
    connected: u32,
    now: WheelhouseNoticeTime,
) {
    let (Some(n), Ok(key), Ok(name), Ok(why)) = (n.as_mut(), key.borrow(), name.borrow(), why.borrow()) else { return };
    n.notices.fleet(key, name, why, connected != 0, now.get());
}

/// Whether the fleet `key`, told of already, took this machine out: then that
/// is said of it while it is gone, and not that it isn't followed.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_notices_taken_out(n: *mut WheelhouseNotices, key: Text, out: u32) {
    if let (Some(n), Ok(key)) = (n.as_mut(), key.borrow()) {
        n.notices.taken_out(key, out != 0);
    }
}

/// The Dashboard no longer reads the fleet `key`.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_notices_forget_fleet(n: *mut WheelhouseNotices, key: Text) {
    if let (Some(n), Ok(key)) = (n.as_mut(), key.borrow()) {
        n.notices.forget_fleet(key);
    }
}

/// The list shows, so what pops up goes.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_notices_listed(n: *mut WheelhouseNotices) {
    if let Some(n) = n.as_mut() {
        n.notices.listed();
    }
}

/// Settles what a frame about to be built shows. `listing`: a list shows,
/// with how long ago each was. `pointed`: the pointer is on the pop-up, which
/// stays meanwhile.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_notices_frame(
    n: *mut WheelhouseNotices,
    now: WheelhouseNoticeTime,
    listing: u32,
    pointed: u32,
) -> WheelhouseNoticesShown {
    let Some(n) = n.as_mut() else { return WheelhouseNoticesShown::default() };
    let shown = n.notices.frame(now.get(), listing != 0, pointed != 0);
    WheelhouseNoticesShown {
        count: shown.count,
        failing: shown.failing as u32,
        popup: shown.popup,
        popup_window: shown.popup_window,
        shrunk: shown.shrunk,
        due_us: shown.due_us,
    }
}

/// The `index`th notice, newest first. Borrowed until the store changes.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_notices_get(
    n: *mut WheelhouseNotices,
    index: usize,
    now: WheelhouseNoticeTime,
    out: *mut WheelhouseNotice,
) -> u32 {
    let (Some(n), Some(out)) = (n.as_mut(), out.as_mut()) else { return 0 };
    let Some(notice) = n.notices.get(index) else { return 0 };
    notice.when(now.get(), &mut n.when);
    *out = WheelhouseNotice {
        id: notice.id,
        text: Text::borrowed(&notice.text),
        from: Text::borrowed(&notice.from),
        when: Text::borrowed(&n.when),
        place: notice.place.as_ptr(),
        place_len: notice.place.len(),
    };
    1
}

/// What takes over, in words, as of the last frame; empty when nothing does.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_notices_failure(n: *const WheelhouseNotices) -> Text {
    Text::borrowed(n.as_ref().map_or("", |n| n.notices.failure()))
}

/// The `index`th fleet the failure is about: its name, and why.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_notices_lost(
    n: *const WheelhouseNotices,
    index: usize,
    now: WheelhouseNoticeTime,
    name: *mut Text,
    why: *mut Text,
) -> u32 {
    let Some(fleet) = n.as_ref().and_then(|n| n.notices.lost(index, now.get())) else { return 0 };
    if let Some(name) = name.as_mut() {
        *name = Text::borrowed(&fleet.name);
    }
    if let Some(why) = why.as_mut() {
        *why = Text::borrowed(&fleet.why);
    }
    1
}
