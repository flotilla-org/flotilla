//! Compact, fixed-boundary solver for a basin's vertical strikes. One
//! pressure observation feeds CPU queries, the draw and remote observers.
use super::{BasinSurface, Pool, Recipe, World};
use std::sync::Arc;
const WIDTH: usize = BasinSurface::WIDTH;
const H: f32 = 12. / (WIDTH - 1) as f32;
const HZ: f32 = 60.;
const LIMIT: usize = 96;
const OFFSET: usize = 60 * WIDTH;
const N: usize = WIDTH * WIDTH;

/// Fixed wet cells sampled on the central 12 m square. A closed face
/// reflects the incident wave by imposing zero normal surface slope.
/// Static obstacles have no input clock and can be shared across worlds.
pub struct BasinWalls {
    wet: Box<[bool]>,
    spans: Vec<(usize, usize)>,
    edges: Vec<[usize; 5]>,
}
impl World {
    /// Associate a boundary with one basin recipe. Replacing the layout
    /// replays retained strikes against the new boundary at next extraction.
    pub fn set_basin_walls(
        &mut self,
        recipe: &'static Recipe,
        walls: Option<Arc<BasinWalls>>,
    ) -> Result<(), &'static str> {
        if !recipe.basin {
            return Err("walls require a basin recipe");
        }
        self.boundaries
            .retain(|(owner, _)| !std::ptr::eq(*owner, recipe));
        if let Some(walls) = walls {
            self.boundaries.push((recipe, walls));
        }
        Ok(())
    }
}
impl BasinWalls {
    pub fn new(is_water: impl Fn(f32, f32) -> bool) -> Self {
        let mut wet = vec![false; N].into_boxed_slice();
        for (k, cell) in wet.iter_mut().enumerate() {
            *cell = is_water((k % WIDTH) as f32 * H - 6., (k / WIDTH) as f32 * H - 6.);
        }
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut edges = Vec::new();
        for k in 0..N {
            if !wet[k] {
                continue;
            }
            let x = k % WIDTH;
            let left = if x > 0 { k - 1 } else { k };
            let right = if x + 1 < WIDTH { k + 1 } else { k };
            let row = [left, right, k.checked_sub(WIDTH).unwrap_or(k), k + WIDTH].map(|q| {
                if wet.get(q) == Some(&true) {
                    q
                } else {
                    k
                }
            });
            if row.contains(&k) {
                edges.push([k, row[0], row[1], row[2], row[3]]);
            } else if let Some((_, end)) = spans.last_mut().filter(|(_, end)| *end == k) {
                *end += 1;
            } else {
                spans.push((k, k + 1));
            }
        }
        Self { wet, spans, edges }
    }

    fn step(&self, prev: &mut [f32], now: &[f32]) {
        // At 4 m/s, 60 Hz and 0.1 m spacing the Courant number is 2/3,
        // below the 2D five-point stability limit of 1/sqrt(2).
        const C: f32 = Pool::FRONT_SPEED / (HZ * H);
        let next = |old: f32, center: f32, sum: f32| {
            center + 0.987 * (center - old) + C * C * (sum - 4. * center)
        };
        for &[k, l, r, u, d] in &self.edges {
            prev[k] = next(prev[k], now[k], now[l] + now[r] + now[u] + now[d]);
        }
        for &(start, end) in &self.spans {
            let row = &now[start - WIDTH..end + WIDTH];
            for (i, p) in prev[start..end].iter_mut().enumerate() {
                *p = next(
                    *p,
                    row[i + WIDTH],
                    row[i + WIDTH - 1] + row[i + WIDTH + 1] + row[i] + row[i + 2 * WIDTH],
                );
            }
        }
    }

    pub(super) fn contains(&self, x: f32, z: f32) -> bool {
        x.abs() <= 6.
            && z.abs() <= 6.
            && self.wet[((z + 6.) / H).round() as usize * WIDTH + ((x + 6.) / H).round() as usize]
    }

    fn excite(&self, now: &mut [f32], x: f32, z: f32, power: f32) {
        if !self.contains(x, z) {
            return;
        }
        let x = (x + 6.) / H;
        let z = (z + 6.) / H;
        let i = x.round() as usize;
        let j = z.round() as usize;
        // Distribute over a finite contact patch without injecting through
        // the far side of a thin divider.

        for r in j.saturating_sub(3)..=(j + 3).min(WIDTH - 1) {
            for c in i.saturating_sub(3)..=(i + 3).min(WIDTH - 1) {
                let k = r * WIDTH + c;
                if !(j.min(r)..=j.max(r)).all(|row| {
                    self.wet[row * WIDTH + i.min(c)..=row * WIDTH + i.max(c)]
                        .iter()
                        .all(|&v| v)
                }) {
                    continue;
                }
                let q = ((r as f32 - z).powi(2) + (c as f32 - x).powi(2)) / 12.25;
                now[k] += power * (1. - q).max(0.).powi(3);
            }
        }
    }
    // A returning drop displaces a little water from the impact cell to
    // adjacent wet cells. Closed faces transfer nothing, even in a corner.
    fn reentry(&self, now: &mut [f32], [x, z, age, momentum]: [f32; 4]) {
        if !self.contains(x, z) {
            return;
        }
        let i = ((x + 6.) / H).round() as usize;
        let j = ((z + 6.) / H).round() as usize;
        let k = j * WIDTH + i;
        let fade = ((0.4 - age) / 0.12).clamp(0., 1.);
        let share = 0.003 * (momentum / (1. + momentum)) * fade * fade * (3. - 2. * fade);
        for q in [
            (i > 0).then(|| k - 1),
            (i + 1 < WIDTH).then_some(k + 1),
            (j > 0).then(|| k - WIDTH),
            (j + 1 < WIDTH).then_some(k + WIDTH),
        ]
        .into_iter()
        .flatten()
        {
            if self.wet[q] {
                now[k] -= share;
                now[q] += share;
            }
        }
    }

    pub(super) fn solve(&self, strikes: &[[f32; 4]], landings: &[[f32; 4]], water: &mut Vec<f32>) {
        if strikes.is_empty() && landings.is_empty() {
            return;
        }
        let mut first = [usize::MAX; LIMIT];
        let mut drops = [usize::MAX; 25]; // 0.4 seconds including the rounded endpoint
        let mut links = vec![usize::MAX; strikes.len() + landings.len()];
        let (next, next_drop) = links.split_at_mut(strikes.len());
        let mut oldest = 0;
        for (i, &[_, _, age, _]) in strikes.iter().enumerate() {
            let k = (age * HZ).round() as usize;
            if k >= LIMIT {
                continue;
            }
            oldest = oldest.max(k);
            next[i] = first[k];
            first[k] = i;
        }
        for (i, &[_, _, age, _]) in landings.iter().enumerate() {
            let k = (age * HZ).round() as usize;
            if k < drops.len() {
                oldest = oldest.max(k);
                next_drop[i] = drops[k];
                drops[k] = i;
            }
        }
        let mut now = vec![0.; N];
        let mut prev = vec![0.; N];
        for k in (0..=oldest).rev() {
            // The striker rings at 5 Hz. Alternate the drive every half
            // period, returning the net vertical impulse to zero.
            for (half, gain) in [1., -1.8, 1.4, -1., 0.6, -0.2].into_iter().enumerate() {
                let age_tick = k + half * 6;
                if age_tick > oldest {
                    break;
                }
                let mut i = first[age_tick];
                while i != usize::MAX {
                    let [x, z, age, power] = strikes[i];
                    // Linearity lets each strike fade before history eviction.
                    let fade = ((1.6 - age) / 0.5).clamp(0., 1.);
                    self.excite(
                        &mut now,
                        x,
                        z,
                        0.035 * gain * power * fade * fade * (3. - 2. * fade),
                    );
                    i = next[i];
                }
            }
            // Share the primary wave replay, without retriggering its ring.
            if let Some(&head) = drops.get(k) {
                let mut i = head;
                while i != usize::MAX {
                    self.reentry(&mut now, landings[i]);
                    i = next_drop[i];
                }
            }
            if k != 0 {
                self.step(&mut prev, &now);
                std::mem::swap(&mut now, &mut prev);
            }
        }
        if water.len() < OFFSET + N + WIDTH {
            water.resize(OFFSET + N + WIDTH, 0.)
        }
        for (h, value) in water[OFFSET..].iter_mut().zip(now) {
            *h += value;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(walls: &BasinWalls, x: f32, age: u32) -> Vec<f32> {
        let mut water = vec![];
        walls.solve(&[[x, 0., age as f32 / HZ, 1.]], &[], &mut water);
        water[OFFSET..OFFSET + N].to_vec()
    }
    #[test]
    fn no_contact_or_crossing_at_a_single_cell_wall() {
        let split = BasinWalls::new(|x, _| x.abs() > 0.05);
        assert!(field(&split, 0., 10).iter().all(|v| *v == 0.));
        for age in [0, 1, 30, 95] {
            let h = field(&split, -0.1, age);
            assert!(h
                .chunks_exact(WIDTH)
                .all(|row| row[60..].iter().all(|v| *v == 0.)));
            assert!(h.iter().any(|v| *v != 0.));
        }
    }

    #[test]
    fn reflected_wave_matches_a_mirrored_impulse_on_an_open_plane() {
        let split = BasinWalls::new(|x, _| x < -0.05);
        let open = BasinWalls::new(|_, _| true);
        // The face is halfway between adjacent lattice samples.
        let h = field(&split, -1., 33);
        let direct = field(&open, -1., 33);
        let image = field(&open, 0.9, 33);
        let mut echo = 0f32;
        for i in (0..N).filter(|i| i % WIDTH < 60) {
            echo = echo.max((h[i] - direct[i]).abs());
            assert!((h[i] - direct[i] - image[i]).abs() < 0.00001);
        }
        assert!(echo > 0.001);
    }

    #[test]
    fn propagation_around_the_tip_takes_time_and_fades_before_expiry() {
        let wall = BasinWalls::new(|x, z| x.abs() > 0.05 || z > 1.);
        let receiver = 60 * WIDTH + 70;
        assert!(field(&wall, -1., 30)[receiver].abs() < 0.000001);
        let late = field(&wall, -1., 48);
        assert!(late[receiver].abs() > 0.00001);
        assert!(field(&wall, -1., 95).iter().all(|v| v.abs() < 0.0001));
        assert_eq!(late, field(&wall, -1., 48));
    }
}
