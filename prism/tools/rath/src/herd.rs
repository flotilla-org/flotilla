//! The floor. Every pig is simulated on the CPU because the pigs decide who falls.
//! "Wherever they were being counted they would not stay there."
use glam::{vec2, Vec2};

pub const DT: f32 = 1. / 120.;
/// Radius of the shaft the herd is packed across, in metres.
pub const RIM: f32 = 9.;
pub const HERD: usize = 2400;
/// Pigs within this distance of a foot carry it.
pub const FOOT: f32 = 0.55;
const REACH: f32 = 0.52;
const CELL: f32 = REACH;
const SIDE: usize = 38;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pig {
    pub at: Vec2,
    pub run: Vec2,
    /// Height in the pile around a whistler.
    pub up: f32,
    /// Which duellist called it, and for how many more ticks it listens.
    pub called: Option<(usize, u16)>,
    /// Ticks until a pig that was cast at walks back in from the rim.
    pub gone: u16,
    /// Who it is staring at. The herd notices a count before the tally shows.
    pub stare: Option<usize>,
}

/// Ground the herd remembers being counted on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hollow {
    pub at: Vec2,
    pub radius: f32,
    pub left: u32,
}
impl Hollow {
    /// The herd forgets from the edge inwards.
    pub fn edge(&self) -> f32 {
        self.radius * (self.left as f32 / 100.).min(1.)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Herd {
    pub pigs: Vec<Pig>,
    pub hollows: Vec<Hollow>,
    starts: Vec<u32>,
    /// Positions in cell order, beside the pig each belongs to.
    order: Vec<(Vec2, u32)>,
    tick: u32,
}

pub fn hash(n: u32) -> u32 {
    let n = (n ^ 0x6d75_6363).wrapping_mul(0x21f0_aaad);
    let n = (n ^ (n >> 16)).wrapping_mul(0x735a_2d97);
    n ^ (n >> 15)
}
pub fn rand(n: u32) -> f32 {
    hash(n) as f32 / u32::MAX as f32
}
fn cell(p: Vec2) -> (usize, usize) {
    let f = |v: f32| ((v / CELL + SIDE as f32 / 2.) as usize).min(SIDE - 1);
    (f(p.x), f(p.y))
}

impl Herd {
    pub fn new(seed: u32) -> Self {
        let pigs = (0..HERD)
            .map(|i| {
                // A sunflower spiral is already evenly packed.
                let r = RIM * ((i as f32 + 0.5) / HERD as f32).sqrt();
                let a = i as f32 * 2.399_963 + rand(seed) * 6.;
                let n = seed.wrapping_add(i as u32 * 2);
                let jitter = vec2(rand(n), rand(n + 1)) - 0.5;
                Pig {
                    at: (Vec2::from_angle(a) * r + jitter * 0.12).clamp_length_max(RIM),
                    run: Vec2::ZERO,
                    up: 0.,
                    called: None,
                    gone: 0,
                    stare: None,
                }
            })
            .collect();
        let mut herd = Self {
            pigs,
            hollows: vec![],
            starts: vec![],
            order: vec![],
            tick: 0,
        };
        herd.sort();
        herd
    }

    fn sort(&mut self) {
        self.starts.clear();
        self.starts.resize(SIDE * SIDE + 1, 0);
        for p in self.pigs.iter().filter(|p| p.gone == 0) {
            let (x, y) = cell(p.at);
            self.starts[y * SIDE + x + 1] += 1;
        }
        for i in 0..SIDE * SIDE {
            self.starts[i + 1] += self.starts[i];
        }
        let mut next = self.starts.clone();
        self.order.resize(self.pigs.len(), (Vec2::ZERO, 0));
        for (i, p) in self.pigs.iter().enumerate().filter(|(_, p)| p.gone == 0) {
            let (x, y) = cell(p.at);
            let slot = &mut next[y * SIDE + x];
            self.order[*slot as usize] = (p.at, i as u32);
            *slot += 1;
        }
    }

    /// Visit pigs near a point. `r` may span several cells.
    fn near(&self, p: Vec2, r: f32, mut f: impl FnMut(usize, Vec2)) {
        let (x0, y0) = cell(p - r);
        let (x1, y1) = cell(p + r);
        for y in y0..=y1 {
            let row = y * SIDE;
            let span = self.starts[row + x0] as usize..self.starts[row + x1 + 1] as usize;
            for &(at, i) in &self.order[span] {
                let d = at - p;
                if d.length_squared() < r * r {
                    f(i as usize, d);
                }
            }
        }
    }

    pub fn support(&self, p: Vec2) -> usize {
        let mut n = 0;
        self.near(p, FOOT, |i, _| n += usize::from(self.pigs[i].gone == 0));
        n
    }

    /// How many called pigs are piled against a whistler.
    pub fn wall(&self, who: usize, p: Vec2) -> usize {
        let mut n = 0;
        self.near(p, 1., |i, _| {
            n += usize::from(self.pigs[i].called.is_some_and(|c| c.0 == who))
        });
        n
    }

    pub fn call(&mut self, who: usize, p: Vec2, radius: f32, ticks: u16) {
        for (i, q) in self.pigs.iter_mut().enumerate() {
            // Every other pig listens, so a whistle thins the ground it empties.
            if q.gone == 0 && i % 2 == 0 && q.at.distance(p) < radius {
                q.called = Some((who, ticks));
            }
        }
    }

    pub fn bolt(&mut self, at: Vec2, radius: f32, ticks: u32) {
        for q in &mut self.pigs {
            let d = q.at - at;
            if d.length() < radius {
                q.called = None;
                q.run = d.normalize_or(Vec2::X) * 6.;
            }
        }
        self.hollows.push(Hollow {
            at,
            radius,
            left: ticks,
        });
    }

    /// "When cast at they disappeared."
    pub fn vanish(&mut self, at: Vec2, radius: f32, limit: usize) {
        let mut left = limit;
        for q in &mut self.pigs {
            if left > 0 && q.gone == 0 && q.at.distance(at) < radius {
                q.gone = 720;
                q.called = None;
                left -= 1;
            }
        }
    }

    /// Pigs around a counted patch turn to look at whoever is counting.
    pub fn notice(&mut self, counts: [Option<(Vec2, f32)>; 2]) {
        for q in &mut self.pigs {
            q.stare =
                (0..2).find(|&i| counts[i].is_some_and(|(at, r)| q.at.distance(at) < r + 0.5));
        }
    }

    pub fn step(&mut self, feet: [Option<Vec2>; 2]) {
        self.tick += 1;
        for h in &mut self.hollows {
            h.left -= 1;
        }
        self.hollows.retain(|h| h.left > 0);
        // Cells were sorted at the end of the last step. Only `gone` can have changed.
        let mut next = self.pigs.clone();
        let mill = Vec2::from_angle(self.tick as f32 * DT * 0.6) * 0.10;
        for (i, q) in next.iter_mut().enumerate() {
            let p = self.pigs[i];
            if p.gone > 0 {
                q.gone -= 1;
                if q.gone == 0 {
                    let a = rand(self.tick.wrapping_mul(31).wrapping_add(i as u32))
                        * std::f32::consts::TAU;
                    q.at = Vec2::from_angle(a) * (RIM - 0.05);
                    q.run = Vec2::ZERO;
                }
                continue;
            }
            let target = p.called.and_then(|(who, _)| feet[who]);
            let mut push = Vec2::ZERO;
            self.near(p.at, REACH, |j, d| {
                if j != i {
                    let len = d.length();
                    let away = if len > 1e-4 {
                        -d / len
                    } else {
                        Vec2::from_angle(i as f32)
                    };
                    push += away * (1. - len / REACH);
                }
            });
            // Milling, so no pig is ever quite still.
            let own = match i % 4 {
                0 => mill,
                1 => mill.perp(),
                2 => -mill,
                _ => vec2(mill.y, mill.x),
            };
            let mut want = push * 2.6 + own;
            let mut lift = 0.;
            if let Some(to) = target {
                let d = to - p.at;
                let len = d.length();
                want = push * 0.75 + d / len.max(0.1) * 7. * (len / 0.5).min(1.);
                lift = (1. - len).clamp(0., 1.) * (0.35 + rand(i as u32 + 77));
            } else {
                for h in &self.hollows {
                    let d = p.at - h.at;
                    let len = d.length();
                    let edge = h.edge() + 0.12;
                    if len < edge {
                        want = d.normalize_or(Vec2::from_angle(i as f32)) * 6.5;
                    } else if len < edge + 0.25 {
                        let out = d / len;
                        want -= out * want.dot(out).min(0.);
                    }
                }
            }
            q.run += (want.clamp_length_max(7.5) - p.run) * 0.14;
            q.at = (p.at + q.run * DT).clamp_length_max(RIM);
            q.up += (lift - p.up) * 0.12;
            q.called = p.called.and_then(|(w, n)| (n > 1).then(|| (w, n - 1)));
        }
        self.pigs = next;
        self.sort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec2;

    fn settle(h: &mut Herd, ticks: u32) {
        for _ in 0..ticks {
            h.step([None; 2]);
        }
    }

    #[test]
    fn a_resting_herd_carries_a_foot_anywhere() {
        let mut h = Herd::new(4);
        settle(&mut h, 600);
        for i in 0..400 {
            let p = Vec2::from_angle(i as f32) * (8.4 * (i as f32 / 400.).sqrt());
            assert!(h.support(p) >= 4, "{p} {}", h.support(p));
        }
    }

    #[test]
    fn counted_ground_empties_then_heals() {
        let mut h = Herd::new(4);
        settle(&mut h, 120);
        h.bolt(vec2(2., 1.), 1.7, 300);
        settle(&mut h, 60);
        assert_eq!(h.support(vec2(2., 1.)), 0);
        settle(&mut h, 200);
        assert_eq!(h.support(vec2(2., 1.)), 0);
        settle(&mut h, 360);
        assert!(h.support(vec2(2., 1.)) >= 3);
    }

    #[test]
    fn a_whistle_fills_a_hollow() {
        let mut h = Herd::new(4);
        let p = vec2(-1., 2.);
        h.bolt(p, 1.3, 600);
        settle(&mut h, 60);
        assert_eq!(h.support(p), 0);
        h.call(0, p, 3.5, 90);
        for _ in 0..60 {
            h.step([Some(p), None]);
        }
        assert!(h.support(p) >= 6, "{}", h.support(p));
    }
}
