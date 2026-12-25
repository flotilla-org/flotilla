//! Keyframes on a natural cubic. Position, velocity and acceleration are
//! continuous, so an unbroken shot has no visible joints.
pub struct Track<const N: usize> {
    times: Vec<f32>,
    values: Vec<[f32; N]>,
    bends: Vec<[f32; N]>,
}

impl<const N: usize> Track<N> {
    pub fn new(keys: &[(f32, [f32; N])]) -> Self {
        assert!(keys.len() >= 2 && keys.windows(2).all(|w| w[0].0 < w[1].0));
        let times: Vec<f32> = keys.iter().map(|k| k.0).collect();
        let values: Vec<[f32; N]> = keys.iter().map(|k| k.1).collect();
        let n = keys.len();
        let mut bends = vec![[0.; N]; n];
        // Thomas algorithm for the second derivatives, one column at a time.
        for c in 0..N {
            let (mut upper, mut right) = (vec![0f32; n], vec![0f32; n]);
            for i in 1..n - 1 {
                let (a, b) = (times[i] - times[i - 1], times[i + 1] - times[i]);
                let slope =
                    (values[i + 1][c] - values[i][c]) / b - (values[i][c] - values[i - 1][c]) / a;
                let pivot = 2. * (a + b) - a * upper[i - 1];
                upper[i] = b / pivot;
                right[i] = (6. * slope - a * right[i - 1]) / pivot;
            }
            for i in (1..n - 1).rev() {
                bends[i][c] = right[i] - upper[i] * bends[i + 1][c];
            }
        }
        Self {
            times,
            values,
            bends,
        }
    }

    pub fn at(&self, t: f32) -> [f32; N] {
        let last = self.times.len() - 1;
        let t = t.clamp(self.times[0], self.times[last]);
        let i = self.times.partition_point(|&k| k <= t).clamp(1, last) - 1;
        let h = self.times[i + 1] - self.times[i];
        let (a, b) = ((self.times[i + 1] - t) / h, (t - self.times[i]) / h);
        std::array::from_fn(|c| {
            a * self.values[i][c]
                + b * self.values[i + 1][c]
                + ((a * a * a - a) * self.bends[i][c] + (b * b * b - b) * self.bends[i + 1][c])
                    * h
                    * h
                    / 6.
        })
    }
}

/// Eased steps between keys, for levels that must not overshoot.
pub fn level(keys: &[(f32, f32)], t: f32) -> f32 {
    let i = keys.partition_point(|k| k.0 <= t);
    if i == 0 {
        return keys[0].1;
    }
    if i == keys.len() {
        return keys[i - 1].1;
    }
    let (a, b) = (keys[i - 1], keys[i]);
    let x = (t - a.0) / (b.0 - a.0);
    a.1 + (b.1 - a.1) * x * x * (3. - 2. * x)
}

#[test]
fn tracks_hit_every_key_without_a_jump_in_acceleration() {
    let keys = [
        (0., [0., 3.]),
        (1., [2., 1.]),
        (4., [-1., 5.]),
        (5.5, [0., 0.]),
    ];
    let track = Track::new(&keys);
    for (t, v) in keys {
        assert!(track.at(t).iter().zip(v).all(|(a, b)| (a - b).abs() < 1e-5));
    }
    let bend =
        |t: f32| (track.at(t + 0.02)[0] - 2. * track.at(t)[0] + track.at(t - 0.02)[0]) / 0.0004;
    for t in [1., 4.] {
        assert!((bend(t - 0.03) - bend(t + 0.03)).abs() < 0.6);
    }
}
