use super::{
    Attach, AttachError, Publication, Route, Session, State, Taken,
    session::{reconnects_for_control, wait_ready_for_test},
};
use crate::ffi::{FT_PIXEL_FORMAT_BGRA8_UNORM, FT_PIXEL_FORMAT_RGBA8_UNORM, FT_STATUS_CLOSED, FT_STATUS_OK, FT_STATUS_TIMEOUT};
use crate::local::Stream;

fn cpu(taken: Taken) -> Option<super::CpuFrame> {
    match taken {
        Taken::Cpu(frame) => Some(frame),
        _ => None,
    }
}

// The worker/viewer mailbox seam, without a producer.
#[test]
fn the_mailbox_keeps_format_and_stride_moves_ownership_and_filters_by_version() {
    let session = Session::detached();
    let mut padded = [1, 2, 3, 255, 0, 0, 0, 0, 4, 5, 6, 255, 0, 0, 0, 0];
    assert!(session.post_pixels(1, 2, &padded, 8, FT_PIXEL_FORMAT_BGRA8_UNORM, 123, 7));
    let mut state = State::default();
    let first = cpu(session.snapshot(&mut state, true, 0)).expect("first frame");
    assert_eq!(first.pixel_format, FT_PIXEL_FORMAT_BGRA8_UNORM);
    assert_eq!((first.timestamp_ns, first.cursor), (123, 7));
    assert_eq!((first.width, first.height, first.version), (1, 2, 1));
    assert_eq!(first.pixels.as_slice(), &[1, 2, 3, 255, 4, 5, 6, 255]);
    assert!(!state.frame_pending);
    assert!(
        cpu(session.snapshot(&mut state, true, 0)).is_none(),
        "the same image cannot be taken twice"
    );
    padded[0] = 9;
    assert!(session.post_pixels(1, 2, &padded, 8, FT_PIXEL_FORMAT_RGBA8_UNORM, 456, 8));
    assert!(
        cpu(session.snapshot(&mut state, true, 2)).is_none(),
        "filtering leaves the pending image owned"
    );
    assert!(state.frame_pending);
    let second = cpu(session.snapshot(&mut state, true, 1)).expect("second frame");
    assert_eq!((second.version, second.pixel_format), (2, FT_PIXEL_FORMAT_RGBA8_UNORM));
    assert_eq!((first.pixels.as_slice()[0], second.pixels.as_slice()[0]), (1, 9));
    assert_eq!((second.timestamp_ns, second.cursor), (456, 8));
    assert!(state.stopped, "a detached session has no workers to wait for");
}

#[test]
fn the_mailbox_refuses_images_that_do_not_fit() {
    let session = Session::detached();
    let row = [0_u8; 8];
    assert!(
        !session.post_pixels(2, 2, &row, 8, FT_PIXEL_FORMAT_RGBA8_UNORM, 0, 0),
        "short buffer"
    );
    assert!(
        !session.post_pixels(2, 1, &row, 4, FT_PIXEL_FORMAT_RGBA8_UNORM, 0, 0),
        "stride below a row"
    );
    assert!(!session.post_pixels(2, 1, &row, 8, 99, 0, 0), "unknown format");
    assert!(
        !session.post_pixels(0, 1, &row, 8, FT_PIXEL_FORMAT_RGBA8_UNORM, 0, 0),
        "empty image"
    );
    let mut state = State::default();
    assert!(matches!(session.snapshot(&mut state, true, 0), Taken::None));
    assert_eq!(state.frame_version, 0);
}

// A completed copy, a stalled copy that is skipped, and cancellation.
#[test]
fn readiness_waits_distinguish_ready_timeout_and_cancellation() {
    let mut value = || 7;
    assert_eq!(wait_ready_for_test(&mut value, 7, false), FT_STATUS_OK);
    assert_eq!(wait_ready_for_test(&mut value, 8, false), FT_STATUS_TIMEOUT);
    assert_eq!(wait_ready_for_test(&mut value, 8, true), FT_STATUS_CLOSED);
}

#[test]
fn navigation_needs_an_advertised_verb_and_a_bounded_url() {
    let session = Session::detached();
    assert!(!session.navigate(5, Some("https://example.test/")), "no affordances yet");
    session.report_affordances(1 << 4, "https://example.test/current");
    assert!(!session.navigate(1, None), "back is not advertised");
    assert!(!session.navigate(5, Some("")));
    assert!(!session.navigate(5, None));
    assert!(!session.navigate(99, None));
    assert!(!session.navigate(5, Some(&"a".repeat(70_000))));
    assert!(session.navigate(5, Some("https://example.test/next")));
    let mut url = String::new();
    assert_eq!(session.pending_navigation(&mut url), 5);
    assert_eq!(url, "https://example.test/next");
}

struct NoAttach;

impl Attach for NoAttach {
    fn open(&mut self, _: &mut Stream) -> Result<Publication, AttachError> {
        unreachable!("never connected")
    }
}

// Asking for control while connected reconnects only where the media link
// offers input; elsewhere it would just drop a live stream.
#[test]
fn only_a_handshake_link_reconnects_for_control() {
    let link = |handshake| Route::Link {
        publication: Publication::Cpu,
        handshake,
    };
    assert!(reconnects_for_control(&link(true)));
    assert!(!reconnects_for_control(&link(false)));
    assert!(!reconnects_for_control(&Route::Attach(Box::new(NoAttach))));
    assert!(!reconnects_for_control(&Route::Service));
}
