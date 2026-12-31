//! What a Mac, an iPad and an iPhone share.
pub(crate) mod run_loop;
pub(crate) mod view;

use std::ops::Range;
use std::time::{Duration, Instant};

use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSNotFound, NSRange, NSString};
use objc2_quartz_core::{CACurrentMediaTime, CADisplayLink};

use crate::{Point, Rect, Size};

pub(crate) fn cg_rect(rect: Rect) -> CGRect {
    CGRect::new(CGPoint::new(rect.x.into(), rect.y.into()), CGSize::new(rect.width.into(), rect.height.into()))
}

pub(crate) fn point(point: CGPoint) -> Point {
    Point::new(point.x as f32, point.y as f32)
}

pub(crate) fn size(size: CGSize) -> Size {
    Size::new(size.width as f32, size.height as f32)
}

#[cfg(target_os = "macos")]
pub(crate) fn ns_range(range: Option<Range<u32>>) -> NSRange {
    match range {
        Some(range) => NSRange::new(range.start as usize, range.end.saturating_sub(range.start) as usize),
        None => NSRange::new(NSNotFound as usize, 0),
    }
}

pub(crate) fn text_range(range: NSRange) -> Option<Range<u32>> {
    (range.location != NSNotFound as usize).then(|| range.location as u32..(range.location + range.length) as u32)
}

/// `NSString` as Rust text. Half of a surrogate pair, which has none, is a
/// replacement character.
pub(crate) fn text(string: &NSString) -> String {
    string.to_string()
}

/// An event's time, which counts seconds since the Mac or device started. One
/// that makes no sense, as a made-up event's may not, is now.
pub(crate) fn instant(uptime: f64) -> Instant {
    let now = Instant::now();
    let ago = CACurrentMediaTime() - uptime;
    if !(0.0..=1.0).contains(&ago) {
        return now;
    }
    now.checked_sub(Duration::from_secs_f64(ago)).unwrap_or(now)
}

/// When what is drawn now will show.
pub(crate) fn show_at(link: &CADisplayLink) -> Instant {
    let ahead = link.targetTimestamp() - CACurrentMediaTime();
    Instant::now() + Duration::from_secs_f64(ahead.clamp(0.0, 1.0))
}
