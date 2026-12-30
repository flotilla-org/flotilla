//! Causal time-optimal longitudinal lead, independent of draw cadence.
//! Normalized units. Each vehicle travels +/- 2 metres per unit of lead.
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Lead {
    time: Option<f32>,
    target: f64,
    x: f64,
    v: f64,
    a: f64,
}

impl Lead {
    // Leave 0.01 m/s² for rounding normalized positions to f32 at 120 Hz.
    const LIMIT: f64 = 6.99 / 2.;

    /// [lead, lead/s, lead/s²]. Multiply all three by +2 for B, -2 for A.
    /// Rewind starts a new timeline. The world clears module memory on a seek beyond the history window.
    /// A duplicate can revise the next target but cannot move the vehicles.
    pub fn sample(&mut self, seconds: f32, target: f32) -> [f32; 3] {
        if seconds.is_finite() && target.is_finite() {
            let next = target.clamp(-1., 1.) as f64;
            match self.time {
                Some(t) if seconds > t => self.advance(seconds as f64 - t as f64),
                Some(t) if seconds == t => {}
                _ => {
                    self.x = next;
                    self.v = 0.;
                    self.a = 0.;
                }
            }
            self.target = next;
            self.time = Some(seconds);
        }
        [self.x as f32, self.v as f32, self.a as f32]
    }

    fn advance(&mut self, dt: f64) {
        // Apply the previously observed command over the elapsed interval.
        // Accelerate toward the target relative to the *stopping point*.
        // If a new command arrives inside braking distance, maximum braking
        // is immediate, but the unavoidable excursion is physically retained.
        let a = Self::LIMIT;
        let dx = self.target - self.x;
        let dir = (dx - self.v * self.v.abs() / (2. * a)).signum();
        let peak = (a * dx * dir + self.v * self.v * 0.5).max(0.).sqrt();
        let switch = ((peak - dir * self.v) / a).max(0.);
        let remaining = switch + peak / a - dt;
        let prior = self.v;
        if remaining <= 0. {
            self.x = self.target;
            self.v = 0.;
        } else if dt < switch {
            self.x += (prior + dir * a * dt * 0.5) * dt;
            self.v += dir * a * dt;
        } else {
            // Exact solution backwards from rest. No discretization overshoot.
            self.v = dir * a * remaining;
            self.x = self.target - self.v * remaining * 0.5;
        }
        // Load transfer averages the forces over this source interval.
        self.a = ((self.v - prior) / dt).clamp(-a, a);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn step_no_overshoot_even_at_non_divisor_rates() {
        for hz in [24, 25, 30, 50, 59, 60, 90, 100, 120] {
            let mut lead = Lead::default();
            lead.sample(0., -1.);
            lead.sample(0., 1.);
            let mut prev = -1.;
            let mut last = -1.;
            let mut max_a = 0_f32;
            let mut settle = None;
            for i in 1..=2 * hz {
                let t = i as f32 / hz as f32;
                let [x, v, a] = lead.sample(t, 1.);
                assert!(x >= last && x <= 1. && v >= 0. && a.abs() <= 3.5);
                if x == 1. && v == 0. {
                    settle.get_or_insert(t);
                }
                max_a = max_a.max(2. * ((x - last) - (last - prev)).abs() * (hz * hz) as f32);
                prev = last;
                last = x;
            }
            println!(
                "{hz} Hz, settled {:.5}s, per-car peak {:.5} m/s²",
                settle.unwrap(),
                max_a
            );
            assert!(max_a <= 7. && settle.unwrap() < 1.514 + 1. / hz as f32);
        }
    }

    #[test]
    fn adversarial_input() {
        let mut seed = 1u32;
        let mut t = 0_f32;
        let mut lead = Lead::default();
        let mut last = lead.sample(t, 0.);
        let mut speed = 0_f64;
        let mut last_dt = 0_f64;
        let mut max_a = 0_f64;
        for i in 0..50000 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let time = t + 1. / (24 + seed % 97) as f32;
            let dt = time as f64 - t as f64;
            let target = match i % 4 {
                0 => 1.,
                1 => -1.,
                2 => last[0],
                _ => seed as f32 / (u32::MAX as f32) * 4. - 2.,
            };
            let p = lead.sample(time, target);
            assert_eq!(p, lead.sample(time, target));
            assert!(p[0].abs() <= 1. && p[2].abs() <= 3.5);
            assert!((p[1] as f64 - last[1] as f64).abs() * 2. / dt <= 7.);
            let current = 2. * (p[0] as f64 - last[0] as f64) / dt;
            max_a = max_a.max((current - speed).abs() * 2. / (last_dt + dt));
            assert!(max_a <= 7., "{max_a}");
            last_dt = dt;
            speed = current;
            last = p;
            t = time;
        }
        println!("irregular position-derived peak {max_a:.6}");
        assert_eq!(lead.sample(1., 0.2), [0.2, 0., 0.]);
        lead = Lead::default();
        assert_eq!(lead.sample(500., -1.), [-1., 0., 0.]);
    }
}
