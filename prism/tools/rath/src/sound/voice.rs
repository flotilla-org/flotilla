//! One-shot instruments. Time is local to the event, including a small
//! variation in playback rate. No render-frame clock or shared random state.
use super::RATE;
use std::f32::consts::{PI, TAU};

#[derive(Clone, Copy)]
pub(super) enum Sound {
    Grunt,
    Squeal,
    Trot,
    Tally,
    Whistle,
    Burst,
    Rush,
    Strike,
    Stamp,
    Rescue,
    Miss,
    Stone,
}

// State variable filter. The band output gives a noise burst a throat, a
// wooden cavity or an edge without dragging the whole spectrum with it.
#[derive(Default)]
struct Filter {
    low: f32,
    band: f32,
}
impl Filter {
    fn band(&mut self, x: f32, hz: f32, damping: f32) -> f32 {
        let f = TAU * hz / RATE as f32;
        self.low += f * self.band;
        self.band += f * (x - self.low - damping * self.band);
        self.band
    }
}

/// Fire held at a spear. It sounds for as long as the charge does, so unlike a
/// `Voice` it has no end, only a level to glide to.
#[derive(Default)]
pub(super) struct Hum {
    /// Level per side, and how full the charge is. Set once a tick.
    pub want: [f32; 2],
    pub load: f32,
    level: [f32; 2],
    full: f32,
    phase: f32,
    beat: f32,
    seed: u32,
    crackle: Filter,
}
impl Hum {
    pub fn sample(&mut self) -> [f32; 2] {
        // About six milliseconds, quick enough for a tap and free of clicks.
        for (l, w) in self.level.iter_mut().zip(self.want) {
            *l += (w - *l) * 0.0035;
        }
        self.full += (self.load - self.full) * 0.002;
        if self.level[0] + self.level[1] < 1e-4 {
            return [0.; 2];
        }
        self.seed = self
            .seed
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        let noise = self.seed as i32 as f32 / i32::MAX as f32;
        self.phase = (self.phase + (82. + 190. * self.full) / RATE as f32).fract();
        self.beat = (self.beat + (7. + 19. * self.full) / RATE as f32).fract();
        let turn = self.phase * TAU;
        let tone = turn.sin() + 0.45 * (2. * turn).sin() + 0.3 * self.full * (3. * turn).sin();
        let flutter = 0.72 + 0.28 * (self.beat * TAU).sin();
        let fire = self.crackle.band(noise, 500. + 1500. * self.full, 0.7);
        let x = (tone * 0.5 * flutter + fire * (0.35 + 0.4 * self.full)).tanh();
        self.level.map(|l| l * x)
    }
}

pub(super) struct Voice {
    sound: Sound,
    pub gains: [f32; 2],
    t: f32,
    rate: f32,
    end: f32,
    seed: u32,
    phase: f32,
    a: Filter,
    b: Filter,
}

impl Voice {
    pub fn new(sound: Sound, gains: [f32; 2], speed: f32, seed: u32) -> Self {
        use Sound::*;
        let end = match sound {
            Grunt => 0.36,
            Squeal => 0.47,
            Trot => 0.1,
            Tally => 0.29,
            Whistle => 0.43,
            Burst => 1.1,
            Rush => 0.32,
            Strike => 0.5,
            Stamp => 0.38,
            Rescue => 0.68,
            Miss => 0.38,
            Stone => 1.15,
        };
        Self {
            sound,
            gains,
            t: 0.,
            rate: speed / RATE as f32,
            end,
            seed: seed | 1,
            phase: 0.,
            a: Filter::default(),
            b: Filter::default(),
        }
    }
    pub fn done(&self) -> bool {
        self.t >= self.end
    }
    pub fn sample(&mut self) -> f32 {
        use Sound::*;
        let t = self.t;
        self.t += self.rate;
        let u = t / self.end;
        let decay = |k: f32| (-k * t).exp();
        let wave = |hz: f32| (TAU * hz * t).sin();
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        let noise = self.seed as i32 as f32 / i32::MAX as f32;
        let body = match self.sound {
            Stamp => {
                // Compression of the herd, then the stone shaft answering.
                self.phase = (self.phase + self.rate * (58. + 90. * decay(44.))).fract();
                let hit = (TAU * self.phase).sin() + 0.34 * (2. * TAU * self.phase).sin();
                let foot = self.a.band(noise, 385., 0.64) * decay(55.);
                1.45 * hit * decay(12.) + 0.55 * foot
            }
            Grunt | Squeal => {
                // Irregular glottal pulses through two nasal resonances.
                let high = matches!(self.sound, Squeal);
                let mouth = (PI * u).sin();
                let hz = if high {
                    340. + 335. * mouth + 41. * wave(17.)
                } else {
                    88. + 54. * mouth - 28. * u + 7. * wave(22.)
                };
                self.phase = (self.phase + self.rate * hz * (1. + noise * 0.16)).fract();
                let pulse = (1. - self.phase * 4.).max(0.) + noise * 0.18;
                let snout = self.a.band(pulse, 430. + 292. * mouth, 0.34);
                let throat = self.b.band(pulse, 1290. + 540. * mouth, 0.22);
                let breath = if high {
                    mouth * (1. - u)
                } else {
                    mouth * (0.64 + 0.36 * wave(5.4))
                };
                (snout + throat * 0.48).tanh() * breath
            }
            Trot | Tally | Stone | Strike => {
                // An inharmonic pair of modes over the initial clack.
                let (hz, ratio, k) = match self.sound {
                    Trot => (173., 3.3, 61.),
                    Tally => (366., 2.68, 15.),
                    Strike => (232., 5.18, 10.),
                    _ => (97., 2.41, 4.),
                };
                let wood = self.a.band(noise, hz * 4., 0.48) * decay(91.);
                let ring = wave(hz)
                    + 0.56 * wave(hz * ratio) * decay(k)
                    + 0.24 * wave(hz * 7.17) * decay(k * 3.);
                0.65 * ring * decay(k) + wood + noise * 0.31 * decay(280.)
            }
            Whistle | Rescue | Miss => {
                let hz = match self.sound {
                    Whistle => 1250. + 430. * (1. - decay(32.)) - 290. * u * u + 26. * wave(12.),
                    Rescue => 259. + 680. * u * u,
                    _ => 700. - 530. * u,
                };
                self.phase = (self.phase + self.rate * hz).fract();
                let air = self.a.band(noise, hz * 1.6, 0.35);
                let call = (TAU * self.phase).sin() + 0.13 * (2. * TAU * self.phase).sin();
                let breath = (t * 58.).min(1.) * (1. - u) * (0.9 + 0.1 * wave(16.));
                (call * 0.53 + air * 0.44) * breath
            }
            Burst => {
                self.phase += self.rate * (44. + 146. * decay(35.));
                let boom = (self.phase * TAU).sin() * decay(6.);
                let rubble = self.a.band(noise, 93. + 210. * decay(8.), 0.56);
                let fire = self.b.band(noise, 680. + 2500. * decay(7.), 0.8);
                boom * 0.75
                    + rubble * 3.2 * decay(3.9)
                    + fire * 0.95 * decay(7.)
                    + noise * 0.57 * decay(40.)
            }
            Rush => {
                let wind = self.a.band(noise, 240. + 1520. * decay(7.), 0.28);
                let gust = self.b.band(noise, 180. + 480. * decay(9.), 0.7);
                (wind + gust) * (t * 33.).min(1.) * (1. - u)
            }
        };
        body * (t * 1300.).min(1.) * ((self.end - t) * 90.).clamp(0., 1.)
    }
}
