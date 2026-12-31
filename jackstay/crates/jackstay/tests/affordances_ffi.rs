use jackstay::{ffi::*, ffi_affordances::*};
// ABI layout is a contract: compare sizes, alignments and every field offset
// against the independently compiled C translation unit on native-feature CI.
#[cfg(any(
    all(target_os = "linux", feature = "backend-linux"),
    all(target_os = "macos", feature = "backend-macos"),
    windows
))]
#[test]
fn c_and_rust_affordances_layouts_agree() {
    unsafe extern "C" {
        fn jackstay_c_affordances_layout(index: u32) -> usize;
    }
    let expected = [
        std::mem::size_of::<JsAffString>(),
        std::mem::align_of::<JsAffString>(),
        std::mem::offset_of!(JsAffString, data),
        std::mem::offset_of!(JsAffString, len),
        std::mem::size_of::<JsAffOptionalString>(),
        std::mem::align_of::<JsAffOptionalString>(),
        std::mem::offset_of!(JsAffOptionalString, present),
        std::mem::offset_of!(JsAffOptionalString, value),
        std::mem::size_of::<JsAffOptionalNumber>(),
        std::mem::align_of::<JsAffOptionalNumber>(),
        std::mem::offset_of!(JsAffOptionalNumber, present),
        std::mem::offset_of!(JsAffOptionalNumber, value),
        std::mem::size_of::<JsAffSize>(),
        std::mem::align_of::<JsAffSize>(),
        std::mem::offset_of!(JsAffSize, present),
        std::mem::offset_of!(JsAffSize, width),
        std::mem::offset_of!(JsAffSize, height),
        std::mem::size_of::<JsAffArtwork>(),
        std::mem::align_of::<JsAffArtwork>(),
        std::mem::offset_of!(JsAffArtwork, kind),
        std::mem::offset_of!(JsAffArtwork, value),
        std::mem::size_of::<JsAffMedia>(),
        std::mem::align_of::<JsAffMedia>(),
        std::mem::offset_of!(JsAffMedia, status),
        std::mem::offset_of!(JsAffMedia, position),
        std::mem::offset_of!(JsAffMedia, rate),
        std::mem::offset_of!(JsAffMedia, duration),
        std::mem::offset_of!(JsAffMedia, title),
        std::mem::offset_of!(JsAffMedia, artwork),
        std::mem::offset_of!(JsAffMedia, capabilities),
        std::mem::size_of::<JsAffNavigation>(),
        std::mem::align_of::<JsAffNavigation>(),
        std::mem::offset_of!(JsAffNavigation, url),
        std::mem::offset_of!(JsAffNavigation, title),
        std::mem::offset_of!(JsAffNavigation, can_go_back),
        std::mem::offset_of!(JsAffNavigation, can_go_forward),
        std::mem::offset_of!(JsAffNavigation, loading),
        std::mem::offset_of!(JsAffNavigation, capabilities),
        std::mem::size_of::<JsAffAxis>(),
        std::mem::align_of::<JsAffAxis>(),
        std::mem::offset_of!(JsAffAxis, scrollable),
        std::mem::offset_of!(JsAffAxis, content_length),
        std::mem::offset_of!(JsAffAxis, viewport_length),
        std::mem::offset_of!(JsAffAxis, position),
        std::mem::size_of::<JsAffScroll>(),
        std::mem::align_of::<JsAffScroll>(),
        std::mem::offset_of!(JsAffScroll, x),
        std::mem::offset_of!(JsAffScroll, y),
        std::mem::offset_of!(JsAffScroll, capabilities),
        std::mem::size_of::<JsAffWindow>(),
        std::mem::align_of::<JsAffWindow>(),
        std::mem::offset_of!(JsAffWindow, title),
        std::mem::offset_of!(JsAffWindow, requested_size),
        std::mem::offset_of!(JsAffWindow, ready),
        std::mem::size_of::<JsAffPresentation>(),
        std::mem::align_of::<JsAffPresentation>(),
        std::mem::offset_of!(JsAffPresentation, visible),
        std::mem::offset_of!(JsAffPresentation, preferred_size),
        std::mem::offset_of!(JsAffPresentation, scale),
        std::mem::offset_of!(JsAffPresentation, focused),
        std::mem::size_of::<JsAffSnapshot>(),
        std::mem::align_of::<JsAffSnapshot>(),
        std::mem::offset_of!(JsAffSnapshot, domain),
        std::mem::offset_of!(JsAffSnapshot, withdrawn),
        std::mem::offset_of!(JsAffSnapshot, media),
        std::mem::offset_of!(JsAffSnapshot, navigation),
        std::mem::offset_of!(JsAffSnapshot, cursor),
        std::mem::offset_of!(JsAffSnapshot, scroll),
        std::mem::offset_of!(JsAffSnapshot, window),
        std::mem::offset_of!(JsAffSnapshot, presentation),
        std::mem::size_of::<JsAffVerb>(),
        std::mem::align_of::<JsAffVerb>(),
        std::mem::offset_of!(JsAffVerb, domain),
        std::mem::offset_of!(JsAffVerb, verb),
        std::mem::offset_of!(JsAffVerb, number),
        std::mem::offset_of!(JsAffVerb, url),
        std::mem::offset_of!(JsAffVerb, axis),
        std::mem::offset_of!(JsAffVerb, step),
        std::mem::offset_of!(JsAffVerb, direction),
        std::mem::size_of::<JsAffEventView>(),
        std::mem::align_of::<JsAffEventView>(),
        std::mem::offset_of!(JsAffEventView, kind),
        std::mem::offset_of!(JsAffEventView, snapshot),
        std::mem::offset_of!(JsAffEventView, verb),
    ];
    for (i, value) in expected.iter().enumerate() {
        assert_eq!(unsafe { jackstay_c_affordances_layout(i as u32) }, *value, "layout index {i}");
    }
}
#[path = "support/local.rs"]
mod local;
use std::{
    ptr, thread,
    time::{Duration, Instant},
};

use jackstay::{ffi_handshake::*, ffi_local::js_local_connection_destroy};
fn poll(mut f: impl FnMut(*mut *mut JsAffordancesEvent) -> JsStatus) -> *mut JsAffordancesEvent {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut event = ptr::null_mut();
    while f(&mut event) == JS_STATUS_EMPTY {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
    assert!(!event.is_null());
    event
}
// The public C API negotiates independently owned channels, copies borrowed
// snapshot/string input, exposes typed event views, and nulls destroyed owners.
#[test]
fn c_handshake_snapshot_verb_and_destroy() {
    unsafe {
        let (a, mut b) = local::c_pair();
        let a = a as usize;
        let worker = thread::spawn(move || {
            let mut a = a as *mut jackstay::ffi_local::JsLocalConnection;
            let track = JsTrackOffer {
                id: 3,
                kind: c"affordances".as_ptr(),
                label: c"default".as_ptr(),
                descriptor: ptr::null(),
                descriptor_len: 0,
                direction: JS_TRACK_BOTH,
                ..Default::default()
            };
            let mut admission = JsTrackAdmission::default();
            let (mut count, mut input, mut aff) = (0, ptr::null_mut(), ptr::null_mut());
            assert_eq!(
                js_handshake_accept_local(
                    &mut a,
                    c"source".as_ptr(),
                    JS_CLOCK_DOMAIN_HOST_TIME,
                    &track,
                    1,
                    ptr::null(),
                    0,
                    ptr::null_mut(),
                    &mut admission,
                    &mut count,
                    &mut input,
                    &mut aff,
                    ptr::null_mut(),
                ),
                JS_STATUS_OK
            );
            assert!(input.is_null());
            (a as usize, aff as usize)
        });
        let mut offer = ptr::null_mut();
        assert_eq!(js_handshake_connect_local(&mut b, &mut offer), JS_STATUS_OK);
        let selection = JsTrackSelection {
            id: 3,
            required: 1,
            write: 0,
            ..Default::default()
        };
        let mut admission = JsTrackAdmission::default();
        let mut input = ptr::null_mut();
        let mut input_status = 0;
        let mut host = ptr::null_mut();
        assert_eq!(
            js_handshake_select(
                &mut offer,
                &selection,
                1,
                0,
                &mut admission,
                &mut b,
                &mut input,
                &mut input_status,
                &mut host,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            ),
            JS_STATUS_OK
        );
        assert_eq!(admission.result, JS_TRACK_ADMITTED);
        let (a, p) = worker.join().unwrap();
        let mut a = a as *mut jackstay::ffi_local::JsLocalConnection;
        let mut producer = p as *mut JsAffordancesProducer;
        let mut snapshot: JsAffSnapshot = std::mem::zeroed();
        snapshot.domain = 1;
        snapshot.media.status = 2;
        snapshot.media.capabilities = 1;
        let mut title = String::from("copied title");
        snapshot.media.title = JsAffOptionalString {
            present: 1,
            value: JsAffString {
                data: title.as_ptr(),
                len: title.len(),
            },
        };
        assert_eq!(js_affordances_producer_publish(producer, &snapshot), JS_STATUS_OK);
        title.clear();
        let mut event = poll(|out| js_affordances_host_poll(host, out));
        let mut view: JsAffEventView = std::mem::zeroed();
        assert_eq!(js_affordances_event_view(event, &mut view), JS_STATUS_OK);
        assert_eq!(view.snapshot.domain, 1);
        assert_eq!(
            std::slice::from_raw_parts(view.snapshot.media.title.value.data, view.snapshot.media.title.value.len),
            b"copied title"
        );
        js_affordances_event_destroy(&mut event);
        assert!(event.is_null());
        let mut verb: JsAffVerb = std::mem::zeroed();
        verb.domain = 1;
        verb.verb = 1;
        assert_eq!(js_affordances_host_send(host, &verb), JS_STATUS_OK);
        let mut event = poll(|out| js_affordances_producer_poll(producer, out));
        assert_eq!(js_affordances_event_view(event, &mut view), JS_STATUS_OK);
        assert_eq!((view.kind, view.verb.domain, view.verb.verb), (2, 1, 1));
        js_affordances_event_destroy(&mut event);
        js_local_connection_destroy(&mut a);
        js_local_connection_destroy(&mut b);
        js_affordances_host_destroy(&mut host);
        assert!(host.is_null());
        let mut event = poll(|out| js_affordances_producer_poll(producer, out));
        assert_eq!(js_affordances_event_view(event, &mut view), JS_STATUS_OK);
        assert_eq!(view.kind, 3);
        js_affordances_event_destroy(&mut event);
        js_affordances_producer_destroy(&mut producer);
        assert!(producer.is_null());
    }
}
// ADR-0005: a compiled C caller publishes typed state consumed by the same Rust
// implementation, so C parity is exercised beyond declaration and layout checks.
#[cfg(any(
    all(target_os = "linux", feature = "backend-linux"),
    all(target_os = "macos", feature = "backend-macos"),
    windows
))]
#[test]
fn compiled_c_publishes_to_rust_host() {
    unsafe extern "C" {
        fn jackstay_c_affordances_publish(producer: *mut std::ffi::c_void) -> JsStatus;
    }
    #[cfg(unix)]
    let (a, b) = jackstay::local::Stream::pair().unwrap();
    #[cfg(windows)]
    let (a, b) = jackstay::local::pipe_pair().unwrap();
    let mut producer = JsAffordancesProducer(jackstay::affordances::Producer::start(a).unwrap());
    let host = jackstay::affordances::Host::start(b).unwrap();
    assert_eq!(
        unsafe { jackstay_c_affordances_publish((&mut producer as *mut JsAffordancesProducer).cast()) },
        JS_STATUS_OK
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(event) = host.poll() {
            assert_eq!(
                event,
                jackstay::affordances::Event::Snapshot(jackstay::affordances::Snapshot::Window(jackstay::affordances::Window {
                    title: Some("C producer".into()),
                    requested_size: None,
                    ready: true
                }))
            );
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    }
}
