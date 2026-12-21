//! Independent presentation deadlines on one caller-supplied clock.

#[derive(Clone, Copy)]
struct Phase {
    start_us: u64,
    slot: u128,
}

pub struct Schedule<const N: usize> {
    hz: [u32; N],
    phase: [Option<Phase>; N],
    advance_us: [u32; N],
    last_us: Option<u64>,
}

impl<const N: usize> Schedule<N> {
    /// A zero rate disables the observer. Initial rates saturate at one frame per microsecond.
    pub fn new(hz: [u32; N]) -> Self {
        Self {
            hz: hz.map(|rate| rate.min(1_000_000)),
            phase: [None; N],
            advance_us: [0; N],
            last_us: None,
        }
    }

    /// Shift periodic deadlines earlier, modulo each period. The first
    /// observation still initializes all enabled outputs immediately.
    pub fn staggered(hz: [u32; N], advance_us: [u32; N]) -> Self {
        Self {
            advance_us,
            ..Self::new(hz)
        }
    }

    /// Start every visible observer afresh, e.g. on a seek to a new epoch.
    pub fn reset(&mut self) {
        self.phase.fill(None);
        self.last_us = None;
    }

    /// Invalid edits leave the running schedule untouched.
    pub fn rebind(&mut self, index: usize, hz: u32) -> bool {
        if index >= N || hz > 1_000_000 {
            return false;
        }
        if self.hz[index] != hz {
            self.hz[index] = hz;
            self.phase[index] = None;
        }
        true
    }

    /// Report at most one frame per observer. Missed slots expire.
    pub fn due(&mut self, now_us: u64, enabled: [bool; N]) -> [bool; N] {
        if self.last_us.is_some_and(|last| now_us < last) {
            self.reset();
        }
        self.last_us = Some(now_us);
        std::array::from_fn(|i| {
            let hz = self.hz[i];
            if !enabled[i] || hz == 0 {
                self.phase[i] = None;
                return false;
            }
            let rate = u128::from(hz);
            let advance = (u128::from(self.advance_us[i]) * rate) % 1_000_000;
            let Some(phase) = &mut self.phase[i] else {
                self.phase[i] = Some(Phase {
                    start_us: now_us,
                    slot: (advance + rate - 1) / 1_000_000,
                });
                return true;
            };
            // Invert floor(slot * 1_000_000 / hz) relative to the first
            // observation. Rounding individual periods would accumulate drift.
            let elapsed = u128::from(now_us - phase.start_us);
            let slot = ((elapsed + 1) * rate + advance - 1) / 1_000_000;
            let due = slot != phase.slot;
            phase.slot = slot;
            due
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_rates_share_one_clock_without_drift() {
        let mut schedule = Schedule::new([120, 60, 30, 15, 2]);
        for tick in 0..120 * 600 {
            let now = 37 + tick * 1_000_000 / 120;
            assert_eq!(
                schedule.due(now, [true; 5]),
                [1, 2, 4, 8, 60].map(|period| tick % period == 0)
            );
        }
    }

    #[test]
    fn a_late_observer_drops_missed_frames_and_seeks_reset_phase() {
        let mut schedule = Schedule::new([2]);
        for (now, due) in [
            (0, true),
            (40_100_000, true),
            (40_100_000, false),
            (40_100_001, false),
            (40_500_000, true),
            (10, true),
            (11, false),
        ] {
            assert_eq!(schedule.due(now, [true]), [due]);
        }
        schedule.reset();
        assert_eq!(schedule.due(11, [true]), [true]);
    }

    #[test]
    fn hiding_and_rebinding_leave_the_other_observer_on_time() {
        let mut s = Schedule::new([10, 0]);
        assert_eq!(s.due(0, [true, true]), [true, false]);
        assert!(s.rebind(1, 5));
        assert_eq!(s.due(20_000, [true, true]), [false, true]);
        assert_eq!(s.due(30_000, [true, false]), [false, false]);
        assert_eq!(s.due(50_000, [true, true]), [false, true]);
        assert!(!s.rebind(1, 1_000_001));
        assert!(!s.rebind(2, 10));
        assert!(s.rebind(1, 5));
        assert_eq!(s.due(100_000, [true, true]), [true, false]);
        assert_eq!(s.due(250_000, [true, true]), [true, true]);
    }
}

#[test]
fn stagger_preserves_rates_and_restarts_together() {
    let rates = [60, 30, 15, 2];
    for fps in [60, 100, 120] {
        let mut s = Schedule::staggered(rates, [0, 12000, 28000, 29000]);
        for epoch in [5, 0] {
            let mut totals = [0; 4];
            assert_eq!(s.due(epoch, [true; 4]), [true; 4]);
            for tick in 1..=fps * 10 {
                let due = s.due(epoch + tick * 1_000_000 / fps, [true; 4]);
                assert!(due.iter().filter(|&&v| v).count() <= if fps == 60 { 3 } else { 2 });
                for (n, on) in totals.iter_mut().zip(due) {
                    *n += u32::from(on);
                }
            }
            assert_eq!(totals, rates.map(|r| r * 10));
        }
    }
}
