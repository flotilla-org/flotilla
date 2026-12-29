//! Clipboard writes that a session's program made.
use std::{ffi::c_void, ptr};

use super::session::{Backend, CleatSession};

/// One owned live event. Text is UTF-8 and borrowed from this acquisition until
/// release. It remains valid after session destruction or hosting changes.
#[repr(C)]
pub struct CleatClipboardEvent {
    pub session_epoch: [u8; 16],
    pub connection_epoch: u64,
    pub sequence: u64,
    pub destination: u32,
    /// 1 = text write, 2 = explicit clear.
    pub kind: u32,
    pub text: *const u8,
    pub text_len: usize,
    owner: *mut c_void,
}

struct OwnedClipboardEvent {
    public: CleatClipboardEvent,
    _text: Option<String>,
}

/// Whether this session's actual VT supports live writes. Reads are never enabled.
/// # Safety
/// `session` must be null or a live session handle.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_clipboard_supported(session: *const CleatSession) -> bool {
    unsafe { session.as_ref() }.is_some_and(|session| match &session.backend {
        Backend::Hosted(hosted) => hosted.clipboard_supported(),
        Backend::Attached(attached) => attached.view.read(|client, channel, _| client.clipboard_supported(channel)),
    })
}

/// Acquire and remove one event; null means no pending event. Does not consume
/// render updates or credit. Each non-null acquisition must be released once.
/// # Safety
/// `session` must be null or a live session handle, accessed on its owner thread.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_acquire_clipboard_event(session: *mut CleatSession) -> *const CleatClipboardEvent {
    let Some(session) = (unsafe { session.as_mut() }) else {
        return ptr::null();
    };
    let event = match &mut session.backend {
        Backend::Hosted(hosted) => hosted.take_clipboard(),
        Backend::Attached(attached) => attached.view.update(|client, channel, _| client.take_clipboard(channel)),
    };
    let Some(event) = event else {
        return ptr::null();
    };
    let owned = Box::new(OwnedClipboardEvent {
        public: CleatClipboardEvent {
            session_epoch: event.session_epoch,
            connection_epoch: event.connection_epoch,
            sequence: event.sequence,
            destination: event.destination,
            kind: if event.text.is_some() { 1 } else { 2 },
            text: event.text.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
            text_len: event.text.as_ref().map_or(0, String::len),
            owner: ptr::null_mut(),
        },
        _text: event.text,
    });
    let owned = Box::into_raw(owned);
    unsafe {
        (*owned).public.owner = owned.cast();
        ptr::addr_of!((*owned).public)
    }
}

/// # Safety
/// `event` must be null or an unreleased pointer returned by acquisition.
#[no_mangle]
pub unsafe extern "C" fn cleat_clipboard_event_release(event: *const CleatClipboardEvent) {
    if let Some(event) = unsafe { event.as_ref() } {
        unsafe { drop(Box::from_raw(event.owner.cast::<OwnedClipboardEvent>())) };
    }
}

/// Cumulative locally observed drops (invalid/overflow/no controller/epoch reset).
/// Transport disconnect may also lose already attempted writes without an ack.
/// # Safety
/// `session` must be null or a live session handle.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_clipboard_dropped(session: *const CleatSession) -> u64 {
    unsafe { session.as_ref() }.map_or(0, |session| match &session.backend {
        Backend::Hosted(hosted) => hosted.clipboard_dropped(),
        Backend::Attached(attached) => attached.view.read(|client, channel, _| client.clipboard_dropped(channel)),
    })
}
