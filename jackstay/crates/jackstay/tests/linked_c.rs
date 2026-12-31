//! A linked source in C, `src/native/c_linked_source.c`, built with each
//! platform's header smoke and shown through the consumer session.
#![cfg(any(
    all(target_os = "linux", feature = "backend-linux"),
    all(target_os = "macos", feature = "backend-macos")
))]

use std::sync::{Arc, atomic::Ordering};

use jackstay_frame::linked::{LinkedSource, abi::JsLinkedSource};

#[path = "support/linked.rs"]
mod support;

use support::{Memory, Reads, Viewer};

unsafe extern "C" {
    fn jackstay_c_linked_source() -> *const JsLinkedSource;
    fn jackstay_c_linked_source_broken() -> i32;
}

#[test]
fn compiled_c_is_a_linked_source() {
    // SAFETY: a static table that follows jackstay_linked.h.
    let source = unsafe { LinkedSource::from_table(jackstay_c_linked_source()) }.unwrap();
    let (images, reads) = (Memory::default(), Arc::new(Reads::default()));
    let viewer = Viewer::linked(source, images.clone(), reads, 3);
    let shows = |time: u64| {
        viewer.session.request_frame(time, 0);
        loop {
            let shown = viewer.next();
            // The size alone asked for a frame of its own moment.
            let done = shown.info().source_time_ns == time;
            assert_eq!(shown.pixels(), [shown.info().source_time_ns as u8; 40]);
            viewer.release(shown, 0);
            if done {
                break;
            }
        }
    };
    viewer.session.present(5, 2, 1.0, true, true);
    for time in [3, 4, 5] {
        shows(time);
    }
    viewer.session.request_frame(13, 0);
    viewer.until("failure", |state| {
        !state.connected && state.path_status.as_str().contains("an unlucky moment")
    });
    // Asked again, it is asked for what the viewer wants now.
    viewer.session.request_frame(6, 0);
    viewer.session.connect(false);
    shows(7);
    drop(viewer);
    assert_eq!(images.0.load(Ordering::SeqCst), 0);
    // SAFETY: the source has stopped.
    assert_eq!(
        unsafe { jackstay_c_linked_source_broken() },
        0,
        "the check at that line of c_linked_source.c failed"
    );
}
