//! A linear value scale with round ticks: steps of 1, 2 or 5 times a power
//! of ten, as many as fit.

/// A value domain and its ticks, lowest first.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Scale {
    pub lo: f64,
    pub hi: f64,
    pub step: f64,
    pub ticks: Vec<f64>,
}

/// The largest magnitude a scale reaches. A value beyond it is drawn at the
/// scale's edge: past it, the domain's width and its rounded ends overflow.
const LIMIT: f64 = 1e300;

/// The round step at least `raw`.
fn nice(raw: f64) -> f64 {
    let magnitude = 10f64.powf(raw.log10().floor());
    let n = raw / magnitude;
    let m = if n <= 1.0 {
        1.0
    } else if n <= 2.0 {
        2.0
    } else if n <= 5.0 {
        5.0
    } else {
        10.0
    };
    m * magnitude
}

impl Scale {
    /// A scale over `values` and zero, in at most `intervals` steps, whole
    /// steps if every value is whole.
    pub fn new(values: impl Iterator<Item = f64>, intervals: usize) -> Scale {
        let (mut lo, mut hi, mut whole) = (0.0f64, 0.0f64, true);
        for v in (values.filter(|v| v.is_finite())).map(|v| v.clamp(-LIMIT, LIMIT)) {
            lo = lo.min(v);
            hi = hi.max(v);
            whole &= v.fract() == 0.0;
        }
        if hi == lo {
            hi = lo + 1.0;
        }
        let mut step = nice((hi - lo) / intervals.max(1) as f64);
        if whole {
            step = step.max(1.0);
        }
        let lo = (lo / step).floor() * step;
        let hi = (hi / step).ceil() * step;
        let n = ((hi - lo) / step).round() as usize;
        let ticks = (0..=n).map(|i| lo + i as f64 * step).collect();
        Scale {
            lo,
            hi,
            step,
            ticks,
        }
    }

    /// The decimals a tick label needs to show the step.
    pub fn decimals(&self) -> u8 {
        if self.step >= 1.0 {
            0
        } else {
            (-self.step.log10().floor()).clamp(0.0, 12.0) as u8
        }
    }

    /// Where `v` falls between `start` (for `hi`) and `end` (for `lo`); a
    /// value outside the scale falls at its edge.
    pub fn at(&self, v: f64, start: f32, end: f32) -> f32 {
        let share = (self.hi - v.clamp(self.lo, self.hi)) / (self.hi - self.lo);
        start + ((f64::from(end) - f64::from(start)) * share) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::Scale;

    #[test]
    fn extreme_values_give_a_few_finite_ticks() {
        for values in [
            vec![f64::MAX],
            vec![-f64::MAX],
            vec![-f64::MAX, f64::MAX],
            vec![1.7e308, -3.0],
            vec![f64::MIN_POSITIVE],
            vec![1e-300, 2e-300],
        ] {
            for intervals in [1, 4, 10] {
                let s = Scale::new(values.iter().copied(), intervals);
                assert!(
                    s.lo.is_finite() && s.hi.is_finite() && s.hi > s.lo,
                    "{values:?} {s:?}"
                );
                let end = s.at(values[0], 0.0, 10.0);
                assert!((0.0..=10.0).contains(&end), "{values:?} at {end}");
                assert!(s.step.is_finite() && s.step > 0.0, "{values:?} {s:?}");
                assert!(
                    s.ticks.len() <= intervals + 3,
                    "{values:?} {}",
                    s.ticks.len()
                );
                assert!(s.ticks.iter().all(|t| t.is_finite()), "{values:?} {s:?}");
            }
        }
    }
}
