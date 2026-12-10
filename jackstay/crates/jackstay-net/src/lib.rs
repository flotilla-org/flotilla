//! Carries a Jackstay publication between hosts.
//!
//! The sending side is an ordinary Jackstay consumer that encodes what it
//! acquires; the receiving side is an ordinary producer that decodes and
//! republishes it. They talk over two byte streams, media and control, carried
//! by whatever the host forwarded. This crate knows nothing of who opened
//! those sockets.
//!
//! So far it holds the platform-neutral pieces moved from Porthole's
//! `jackstay-bridge`: the link framing in [`wire`], clock mapping in
//! [`clock`] and the input relay in [`input_relay`]. Codecs, the sender and
//! the receiver arrive in later steps of flotilla-org/jackstay#140.

pub mod clock;
/// The framing carries the arena's frame descriptor, and the arena is Unix-only.
#[cfg(unix)]
pub mod wire;

#[cfg(unix)]
pub mod input_relay;

/// Monotonic nanoseconds on this host, in the clock domain Jackstay's macOS
/// producers stamp (`mach_absolute_time`, which is also CoreMedia's host clock).
/// On other platforms a monotonic clock with an arbitrary epoch.
#[must_use]
pub fn host_now_ns() -> u64 {
    #[cfg(target_os = "macos")]
    {
        // CLOCK_UPTIME_RAW is mach_absolute_time in nanoseconds, the clock
        // CoreMedia's host clock and ScreenCaptureKit timestamps are on.
        // SAFETY: plain libc call with a valid out-pointer.
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &mut ts) };
        u64::try_from(ts.tv_sec)
            .unwrap_or(0)
            .saturating_mul(1_000_000_000)
            .saturating_add(u64::try_from(ts.tv_nsec).unwrap_or(0))
    }
    #[cfg(not(target_os = "macos"))]
    {
        use std::sync::OnceLock;
        static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
        let epoch = *EPOCH.get_or_init(std::time::Instant::now);
        u64::try_from(epoch.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }
}
