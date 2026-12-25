//! Synthesize the film's soundtrack: `score OUT.wav`. No samples, only
//! oscillators, noise and one reverberator, cued to the director's times.
use prism_fathom::SECONDS;
use std::{error::Error, f32::consts::TAU, io::Write};

const RATE: f32 = 48_000.;

struct Dice(u32);
impl Dice {
    fn roll(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / 16_777_216.
    }
    fn noise(&mut self) -> f32 {
        self.roll() * 2. - 1.
    }
}

/// Dry and reverberant stereo buses.
struct Mix {
    dry: Vec<[f32; 2]>,
    wet: Vec<[f32; 2]>,
}

/// Line segments through (seconds, level).
fn envelope(keys: &[(f32, f32)], t: f32) -> f32 {
    let i = keys.partition_point(|k| k.0 <= t);
    if i == 0 || i == keys.len() {
        return keys[i.min(keys.len() - 1)].1;
    }
    let (a, b) = (keys[i - 1], keys[i]);
    a.1 + (b.1 - a.1) * (t - a.0) / (b.0 - a.0)
}

impl Mix {
    /// Add a sound of `length` seconds. `voice` maps local seconds to a level.
    fn add(
        &mut self,
        at: f32,
        length: f32,
        pan: f32,
        send: f32,
        mut voice: impl FnMut(f32) -> f32,
    ) {
        let gains = [(0.5 - 0.5 * pan).sqrt(), (0.5 + 0.5 * pan).sqrt()];
        let first = (at * RATE) as usize;
        for i in 0..(length * RATE) as usize {
            let Some(dry) = self.dry.get_mut(first + i) else {
                break;
            };
            let x = voice(i as f32 / RATE);
            for c in 0..2 {
                dry[c] += x * gains[c] * (1. - send);
                self.wet[first + i][c] += x * gains[c] * send;
            }
        }
    }

    /// Filtered noise. The cutoff in hertz and the level are envelopes.
    fn wash(&mut self, seed: u32, cutoff: &[(f32, f32)], level: &[(f32, f32)], send: f32) {
        let (from, to) = (level[0].0, level[level.len() - 1].0);
        for (side, pan) in [-0.8, 0.8].into_iter().enumerate() {
            let mut dice = Dice(seed + 77 * side as u32);
            let (mut a, mut b, mut slow) = (0., 0., 0.);
            self.add(from, to - from, pan, send, |s| {
                let t = from + s;
                let k = 1. - (-TAU * envelope(cutoff, t) / RATE).exp();
                a += k * (dice.noise() - a);
                b += k * (a - b);
                slow += 0.0008 * (b - slow);
                (b - slow) * envelope(level, t) / k.sqrt()
            });
        }
    }

    /// A slow choir of detuned partials.
    fn pad(&mut self, from: f32, to: f32, notes: &[f32], level: f32, bright: f32) {
        for (n, &hz) in notes.iter().enumerate() {
            for v in 0..3 {
                let detune = 1. + 0.0021 * (v as f32 - 1.);
                let pan = ((n * 3 + v) as f32 * 2.4).sin() * 0.7;
                let drift = 0.07 + 0.013 * (n + v) as f32;
                let length = to - from;
                self.add(from, length, pan, 0.55, |s| {
                    let shape = (s / 5.).min(1.) * ((length - s) / 6.).clamp(0., 1.);
                    let breathe = 0.7 + 0.3 * (TAU * drift * s + n as f32).sin();
                    let p = TAU * hz * detune * s;
                    let tone = p.sin()
                        + bright
                            * (0.5 * (2. * p).sin()
                                + 0.22 * (3. * p + 0.4).sin()
                                + 0.1 * (5. * p).sin());
                    level * shape * shape * breathe * tone / (1. + hz / 300.)
                });
            }
        }
    }

    fn bell(&mut self, at: f32, hz: f32, level: f32, pan: f32) {
        self.add(at, 5., pan, 0.7, |s| {
            let strike = (-s * 1.1).exp() * (1. - (-s * 180.).exp());
            let glass = (TAU * hz * 2.756 * s).sin() * (-s * 4.).exp() * 0.9;
            level * strike * (TAU * hz * s + glass).sin()
        });
    }

    fn bubble(&mut self, at: f32, hz: f32, level: f32, pan: f32) {
        let length = 0.05 + 9. / hz;
        let mut phase = 0.;
        self.add(at, length, pan, 0.35, |s| {
            let u = s / length;
            phase += TAU * hz * (1. + 0.35 * u) / RATE;
            level * (u * std::f32::consts::PI).sin() * (-u * 3.).exp() * phase.sin()
        });
    }

    fn reverb(&mut self) {
        let mut tails = Vec::new();
        for side in 0..2 {
            // Parallel damped combs, then two allpasses.
            let mut combs: Vec<_> = [2473, 2767, 3217, 3557, 4133, 4799]
                .iter()
                .map(|n| (vec![0f32; n + side * 53], 0usize, 0f32))
                .collect();
            let mut all: Vec<_> = [557, 1201]
                .iter()
                .map(|n| (vec![0f32; n + side * 23], 0usize))
                .collect();
            tails.push(
                self.wet
                    .iter()
                    .map(|x| {
                        let mut sum = 0.;
                        for (line, i, low) in &mut combs {
                            let out = line[*i];
                            *low += 0.35 * (out - *low);
                            line[*i] = x[side] * 0.3 + *low * 0.90;
                            *i = (*i + 1) % line.len();
                            sum += out;
                        }
                        for (line, i) in &mut all {
                            let old = line[*i];
                            let new = sum + 0.6 * old;
                            line[*i] = new;
                            sum = old - 0.6 * new;
                            *i = (*i + 1) % line.len();
                        }
                        sum
                    })
                    .collect::<Vec<_>>(),
            );
        }
        for (i, dry) in self.dry.iter_mut().enumerate() {
            for c in 0..2 {
                dry[c] += self.wet[i][c] * 0.35 + tails[c][i];
            }
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let out = std::env::args().nth(1).ok_or("score OUT.wav")?;
    let n = (SECONDS * RATE) as usize;
    let mut m = Mix {
        dry: vec![[0.; 2]; n],
        wet: vec![[0.; 2]; n],
    };
    let mut dice = Dice(90125);

    // Open air, then the lens goes under and the highs vanish.
    m.wash(
        5,
        &[
            (0., 900.),
            (3., 1600.),
            (7.8, 1300.),
            (8.3, 5000.),
            (9.2, 260.),
            (12., 180.),
        ],
        &[
            (0., 0.),
            (1.5, 0.045),
            (3.4, 0.022),
            (5.2, 0.05),
            (7.2, 0.03),
            (8.2, 0.05),
            (8.45, 0.30),
            (9.4, 0.09),
            (13., 0.03),
            (30., 0.02),
            (52., 0.012),
            (60., 0.),
        ],
        0.15,
    );
    m.wash(
        11,
        &[(0., 3500.), (8., 4200.)],
        &[
            (0., 0.),
            (1., 0.006),
            (2.6, 0.012),
            (4.4, 0.005),
            (6.3, 0.012),
            (8., 0.008),
            (8.4, 0.),
        ],
        0.1,
    );
    for _ in 0..340 {
        let at = 8.35 + 5.5 * dice.roll().powi(2);
        m.bubble(
            at,
            260. * 9f32.powf(dice.roll()),
            0.05 * dice.roll() * (-(at - 8.35) * 0.35).exp(),
            dice.noise(),
        );
    }
    // The school: thousands of small wakes, and three charges through it.
    m.wash(
        23,
        &[(13., 700.), (21., 2600.), (27., 1500.), (36., 500.)],
        &[
            (13., 0.),
            (20.5, 0.030),
            (24., 0.020),
            (30., 0.014),
            (37., 0.),
        ],
        0.3,
    );
    for at in [30.2, 31.9, 33.0] {
        m.wash(
            31 + at as u32,
            &[(at - 0.7, 120.), (at, 900.), (at + 1.4, 100.)],
            &[(at - 0.7, 0.), (at, 0.16), (at + 0.3, 0.09), (at + 1.6, 0.)],
            0.4,
        );
        m.add(at - 0.1, 1.8, 0., 0.3, |s| {
            0.20 * (-s * 2.6).exp() * (1. - (-s * 60.).exp()) * (TAU * (46. * s - 5. * s * s)).sin()
        });
    }
    // The pod breathes. One coda of five clicks, answered further off.
    for (at, far) in [(41.5, 0.), (44.2, 0.6), (48.4, 0.3)] {
        for k in [0., 0.22, 0.44, 0.88, 1.1] {
            m.add(at + k, 0.03, 0.5 * far - 0.2, 0.75, |s| {
                0.30 * (1. - far) * (-s * 420.).exp() * (TAU * 2300. * s).sin()
            });
        }
    }
    for _ in 0..150 {
        let at = 40. + 13. * dice.roll();
        m.bubble(
            at,
            130. * 5f32.powf(dice.roll()),
            0.018 * dice.roll(),
            0.3 + 0.4 * dice.noise(),
        );
    }

    // Harmony sinks by thirds and opens out over the coil.
    let hz = |semitones: f32| 73.42 * 2f32.powf(semitones / 12.);
    let chord = |notes: &[f32]| notes.iter().map(|&s| hz(s)).collect::<Vec<_>>();
    m.pad(0., 13., &chord(&[0., 7., 14., 16., 21.]), 0.030, 0.25);
    m.pad(9., 25., &chord(&[-5., 2., 7., 14., 17.]), 0.034, 0.35);
    m.pad(21., 39., &chord(&[-9., 3., 10., 15., 19.]), 0.036, 0.45);
    m.pad(34., 57., &chord(&[-12., 0., 7., 10., 15.]), 0.044, 0.22);
    m.pad(52., 72., &chord(&[-17., -5., 2., 9.]), 0.034, 0.10);
    m.pad(
        66.,
        86.,
        &chord(&[-14., -2., 5., 10., 14., 17.]),
        0.032,
        0.25,
    );
    m.pad(
        80.,
        100.,
        &chord(&[-12., 0., 7., 14., 16., 21., 26.]),
        0.040,
        0.35,
    );
    // A floor under the dark.
    m.add(50., 34., 0., 0.1, |s| {
        0.075
            * (s / 7.).min(1.)
            * ((34. - s) / 9.).min(1.)
            * (TAU * 36.7 * s).sin()
            * (0.8 + 0.2 * (TAU * 0.11 * s).sin())
    });

    // Medusae ring at random. The colony rings when a signal passes.
    let scale = [0., 2., 7., 9., 14., 16., 21.];
    let mut at = 57.;
    while at < 70. {
        let note = scale[(dice.roll() * 7.) as usize % 7];
        m.bell(
            at,
            hz(note + 36.),
            0.05 + 0.03 * dice.roll(),
            0.8 * dice.noise(),
        );
        at += 0.35 + 1.1 * dice.roll();
    }
    // Mirrors the 46 m spacing and 8.5 m/s of signal() in living.slang.
    for k in 0..6 {
        let at = 66.6 + k as f32 * 46. / 8.5;
        for i in 0..14 {
            let up = i as f32;
            let note = scale[i % 7] + 12. * (i / 7) as f32 + 24.;
            m.bell(
                at + 0.16 * up + 0.006 * up * up,
                hz(note),
                0.036 * (1. - 0.045 * up),
                0.8 * (up * 0.9 + k as f32).sin(),
            );
        }
    }

    m.reverb();
    let end = [(0., 0.), (0.8, 1.), (95.5, 1.), (99.8, 0.)];
    let peak = m.dry.iter().flatten().fold(0f32, |a, x| a.max(x.abs()));
    let gain = 0.9 / (1.6 * peak).tanh();
    let mut bytes = Vec::with_capacity(44 + n * 4);
    let size = (n * 4) as u32;
    bytes.write_all(b"RIFF")?;
    bytes.write_all(&(36 + size).to_le_bytes())?;
    bytes.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x02\0")?;
    bytes.write_all(&(RATE as u32).to_le_bytes())?;
    bytes.write_all(&(RATE as u32 * 4).to_le_bytes())?;
    bytes.write_all(b"\x04\0\x10\0data")?;
    bytes.write_all(&size.to_le_bytes())?;
    for (i, frame) in m.dry.iter().enumerate() {
        for x in frame {
            let y = (1.6 * x).tanh() * gain * envelope(&end, i as f32 / RATE);
            bytes.write_all(&((y * 32_767.) as i16).to_le_bytes())?;
        }
    }
    std::fs::write(out, bytes)?;
    eprintln!("peak before limiting {peak:.2}");
    Ok(())
}
