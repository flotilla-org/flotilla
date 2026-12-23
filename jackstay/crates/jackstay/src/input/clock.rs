use std::{
    thread,
    time::{Duration, Instant},
};

/// The time a session runs on: its idle expiry, its heartbeats and the pace of its connection
/// workers. Connection setup is not on it: its bounds are always real time.
pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
    /// Pauses the calling worker for `duration`, or less: a worker looks again at what it waits for.
    fn sleep(&self, duration: Duration);
}

/// Real time.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn sleep(&self, duration: Duration) {
        thread::sleep(duration);
    }
}
