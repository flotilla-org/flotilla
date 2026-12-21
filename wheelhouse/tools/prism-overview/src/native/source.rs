//! Source-driven branch motion for the paired replay in overview-stack.md.
use super::LensState;
use prism_core::schedule::Schedule;
use std::{cell::RefCell, sync::Arc};
use wgpu::Texture;
use wheelhouse_core::overview::navigation::BranchMotion;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Move {
    target: u64,
    previous: u64,
    branch: u64,
}

struct Source {
    schedule: Schedule<2>,
    tick: Option<u32>,
    due: [bool; 2],
    pending: Option<Move>,
    active: Option<Move>,
    motion: BranchMotion,
    pressure: Option<Pressure>,
}

impl Source {
    fn new(rates: [u32; 2]) -> Self {
        Self {
            schedule: Schedule::new(rates),
            tick: None,
            due: [false; 2],
            pending: None,
            active: None,
            motion: BranchMotion::default(),
            pressure: None,
        }
    }

    fn advance(&mut self, tick: u32) {
        if self.tick == Some(tick) {
            return;
        }
        if self.tick.is_some_and(|old| old > tick) {
            self.pending = None;
            self.active = None;
            self.schedule.reset();
        }
        let elapsed = tick.saturating_sub(self.tick.unwrap_or(tick));
        if let Some(pressure) = &mut self.pressure {
            if (tick >= pressure.release || tick < pressure.start) && !pressure.held.is_empty() {
                eprintln!("Prism release tick={tick} leases={}", pressure.held.len());
                pressure.held.clear();
            }
        }
        self.tick = Some(tick);
        self.due = self.schedule.due(u64::from(tick) * 1_000_000 / 60, [true; 2]);
        // Both observers can issue the same command in one UI frame.
        // Apply it on the next tick, after all views of this one are finished.
        if let Some(command) = self.pending.take() {
            self.active = Some(command);
            self.motion = BranchMotion::default();
        }
        if self.active.is_some() {
            self.motion.advance(elapsed as f32 * (1000. * (1.0_f32 / 60.)));
        }
    }
    fn sample(&self, peer: bool, pose: &mut LensState) -> bool {
        let key = Move { target: pose.target, previous: pose.previous, branch: pose.branch };
        if self.active != Some(key) {
            return true;
        }
        pose.blend = self.motion.blend();
        !self.motion.moving() || self.due[usize::from(peer)]
    }
}

// The isolated replay runs one explicitly paired scene on the UI thread.
// The worker receives values only, never a pointer back into the clock.
thread_local! {
    static SOURCE: RefCell<Option<Source>> = const {RefCell::new(None)};
}
#[no_mangle]
pub extern "C" fn wh_prism_source_tick(frame: u32) {
    SOURCE.with_borrow_mut(|slot| {
        let source = slot.get_or_insert_with(|| {
            let rates = std::env::var("WH_PRISM_SOURCE").unwrap_or_default();
            let (first, second) = rates.split_once(':').unwrap_or(("60", &rates));
            let mut source = Source::new([first, second].map(|s| s.parse().ok().filter(|n| (1..=60).contains(n)).unwrap_or(60)));
            source.pressure = std::env::var("WH_PRISM_HOLD").ok().and_then(|s| {
                let (start, end) = s.split_once(':')?;
                Some(Pressure { start: start.parse().ok()?, release: end.parse().ok()?, held: Vec::with_capacity(6) })
            });
            source
        });
        source.advance(frame);
        if let Some(command) = source.active {
            if source.motion.moving() {
                eprintln!(
                    "Prism source tick={frame} branch={} blend={} peer_due={} first_due={}",
                    command.branch,
                    source.motion.blend(),
                    source.due[1],
                    source.due[0]
                );
            }
        }
    });
}
#[no_mangle]
pub extern "C" fn wh_prism_source_move(target: u64, previous: u64, branch: u64) {
    SOURCE.with_borrow_mut(|slot| {
        if let Some(source) = slot {
            source.pending = Some(Move { target, previous, branch });
        }
    });
}
pub(super) fn sample(peer: bool, pose: &mut LensState) -> bool {
    SOURCE.with_borrow(|s| s.as_ref().is_none_or(|source| source.sample(peer, pose)))
}

// Keep additional readers alive on exactly one replay observer. The
// allocator and its busy path remain the ones used by ordinary frames.
struct Pressure {
    start: u32,
    release: u32,
    held: Vec<Arc<Texture>>,
}
pub(super) fn hold(image: &Arc<Texture>) {
    SOURCE.with_borrow_mut(|slot| {
        if let Some(Source { tick: Some(tick), pressure: Some(p), .. }) = slot {
            if (p.start..p.release).contains(tick) && p.held.len() < 6 {
                p.held.push(image.clone());
                eprintln!("Prism hold tick={tick} leases={}", p.held.len());
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::tests::ALLOCS;

    #[test]
    fn an_unobserved_transition_advances_once_and_rewind_drops_it() {
        let mut source = Source::new([60, 15]);
        let command = Move { target: 3, previous: 4, branch: 5 };
        let mut a = LensState { target: 3, previous: 4, branch: 5, ..Default::default() };
        let mut b = a;
        source.advance(0);
        source.pending = Some(command);
        ALLOCS.set(0);
        let mut samples = 0;
        for tick in 1..=19 {
            source.advance(tick);
            if tick <= 10 {
                continue;
            }
            b.blend = 0.;
            let due = source.sample(true, &mut b);
            assert_eq!(due, tick % 4 == 0);
            source.advance(tick);
            a.blend = 1.;
            assert!(source.sample(false, &mut a));
            assert_eq!(a.blend, b.blend);
            assert!(a.blend > 0.5 && a.blend < 1.);
            samples += usize::from(due);
        }
        assert_eq!(samples, 2);
        source.advance(20);
        assert!(source.sample(true, &mut b));
        assert_eq!(b.blend, 1.);
        let busy = ALLOCS.get();
        source.advance(1);
        a.blend = 0.25;
        assert!(source.sample(false, &mut a));
        assert_eq!(a.blend, 0.25);
        ALLOCS.set(0);
        for _ in 0..1000 {
            source.advance(1);
            assert!(source.sample(true, &mut a));
        }
        assert_eq!((busy, ALLOCS.get()), (0, 0));
    }
    #[test]
    fn retargeting_and_missed_ticks_never_replay_stale_work() {
        let mut source = Source::new([60, 15]);
        let mut a = LensState { target: 7, previous: 1, branch: 2, ..Default::default() };
        source.advance(20);
        source.pending = Some(Move { target: 7, previous: 1, branch: 2 });
        source.advance(30);
        assert!(source.sample(false, &mut a));
        let old = a.blend;
        assert!(old > 0.5 && old < 0.6);
        source.pending = Some(Move { target: 7, previous: 2, branch: 1 });
        source.advance(31);
        assert!(source.sample(true, &mut a));
        assert_eq!(a.blend, old);
        a.previous = 2;
        a.branch = 1;
        assert!(!source.sample(true, &mut a));
        assert!(a.blend < 0.01);
        source.advance(9999);
        assert!(source.sample(true, &mut a));
        assert_eq!(a.blend, 1.);
    }
}
