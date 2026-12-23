#![allow(dead_code)]
//! A clock the test advances. Workers sleep until it does, so a loaded machine changes how long a
//! test takes, never what its workers see.
use std::{
    collections::HashMap,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread::{self, ThreadId},
    time::{Duration, Instant},
};

use jackstay::input::Clock;

/// Only ends a test that hangs.
pub const HANG: Duration = Duration::from_secs(60);
/// The workers' own pace: each looks at its connection once a step.
const STEP: Duration = Duration::from_millis(5);

struct State {
    now: Instant,
    /// The sleeping workers, and when each is to wake.
    asleep: HashMap<ThreadId, Instant>,
    released: bool,
}

pub struct SteppedClock {
    workers: usize,
    state: Mutex<State>,
    changed: Condvar,
}

impl SteppedClock {
    /// For a test whose sessions run `workers` connection workers: one for each server and client.
    pub fn new(workers: usize) -> Arc<Self> {
        let state = State {
            now: Instant::now(),
            asleep: HashMap::new(),
            released: false,
        };
        Arc::new(Self {
            workers,
            state: Mutex::new(state),
            changed: Condvar::new(),
        })
    }

    /// Lets `duration` pass a step at a time, each once every worker has done all it does before it
    /// sleeps again.
    pub fn advance(&self, duration: Duration) {
        let end = self.settled().now + duration;
        loop {
            let mut state = self.settled();
            if state.now >= end {
                return;
            }
            state.now = end.min(state.now + STEP);
            self.changed.notify_all();
        }
    }

    /// Lets time pass until `found`.
    pub fn until<T>(&self, mut found: impl FnMut() -> Option<T>) -> T {
        for _ in 0..1000 {
            if let Some(found) = found() {
                return found;
            }
            self.advance(STEP);
        }
        panic!("not found in 5 s of the clock's time");
    }

    /// Stops time where it is and lets the workers run on, so they can be joined.
    pub fn release(&self) {
        self.state.lock().unwrap().released = true;
        self.changed.notify_all();
    }

    fn settled(&self) -> MutexGuard<'_, State> {
        let settled = |state: &State| state.asleep.len() == self.workers && state.asleep.values().all(|wake| *wake > state.now);
        let state = self.state.lock().unwrap();
        let (state, waited) = self.changed.wait_timeout_while(state, HANG, |state| !settled(state)).unwrap();
        assert!(
            !waited.timed_out(),
            "the workers never slept: {} of {}",
            state.asleep.len(),
            self.workers
        );
        state
    }
}

impl Clock for SteppedClock {
    fn now(&self) -> Instant {
        self.state.lock().unwrap().now
    }

    fn sleep(&self, duration: Duration) {
        let mut state = self.state.lock().unwrap();
        let wake = state.now + duration;
        state.asleep.insert(thread::current().id(), wake);
        self.changed.notify_all();
        let (mut state, waited) = self
            .changed
            .wait_timeout_while(state, HANG, |state| state.now < wake && !state.released)
            .unwrap();
        // A test that failed advances no more; its workers must still be joined.
        state.released |= waited.timed_out();
        state.asleep.remove(&thread::current().id());
        let released = state.released;
        drop(state);
        if released {
            thread::sleep(Duration::from_millis(1));
        }
    }
}
