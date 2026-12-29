//! One stereo block per rules tick. The window and the tape exporter use
//! this same mixer. No device, sample assets or wall clock in this module.
#[cfg(feature = "live")]
pub mod output;
mod voice;

use crate::{
    duel::{Act, Cue, Duel, Phase, Verdict, HZ, LEDGE, PATCH, TALLY},
    herd::{hash, rand},
    scene::{camera, View},
    tape::Tape,
};
use glam::{vec3, Vec3};
use std::io::{self, BufWriter, Write};
use voice::{Hum, Sound::*, Voice};

pub const RATE: u32 = 48_000;
pub const SAMPLES: usize = (RATE / HZ * 2) as usize;

pub struct Mix {
    voices: Vec<Voice>,
    echo: [Vec<f32>; 2],
    cursor: usize,
    /// A whistle would work now, and a press was just turned down.
    inside: [bool; 2],
    refused: [bool; 2],
    stride: [f32; 2],
    hum: [Hum; 2],
}
impl Mix {
    pub fn new() -> Self {
        Self {
            voices: Vec::with_capacity(32),
            // Unequal paths across the shaft, about 17 and 24 metres.
            echo: [vec![0.; 2399], vec![0.; 3343]],
            cursor: 0,
            inside: [false; 2],
            refused: [false; 2],
            stride: [0.; 2],
            hum: Default::default(),
        }
    }

    fn hear(&mut self, d: &Duel, view: View) {
        let cam = camera(d, view);
        let front = (cam.target - cam.eye).normalize();
        let right = Vec3::Y.cross(front).normalize_or_zero();
        let near = cam.eye.distance(cam.target);
        let mut seed = hash(d.tick ^ d.seed.rotate_left(8));
        let place = |pos: Vec3, volume: f32| {
            let distance = pos.distance(cam.eye);
            let pan = ((pos - cam.eye).dot(right) / (distance * 0.65).max(1.)).clamp(-0.88, 0.88);
            let gain = volume * (near / distance.max(1.)).clamp(0.52, 1.1);
            [1. - pan, 1. + pan].map(|g| gain * (g * 0.5).sqrt())
        };
        for (hum, who) in self.hum.iter_mut().zip(&d.who) {
            hum.want = [0.; 2];
            if let Act::Count { t, .. } = who.act {
                hum.load = (t as f32 / TALLY[4].1 as f32).min(1.);
                hum.want = place(who.pos(), 0.18 + 0.25 * hum.load);
            }
        }
        let mut play = |sound, pos: Vec3, volume: f32, speed: f32| {
            let stereo = place(pos, volume);
            seed = hash(seed);
            if self.voices.len() == 32 {
                self.voices.remove(0);
            }
            self.voices.push(Voice::new(
                sound,
                stereo,
                speed * (0.97 + 0.06 * rand(seed)),
                seed,
            ));
        };
        // Individual snouts and hooves in the herd, clustered faster and
        // higher around pigs that are still running from a blast.
        if d.tick.is_multiple_of(5) {
            let pick = hash(d.tick.wrapping_add(d.seed));
            let pig = &d.herd.pigs[pick as usize % d.herd.pigs.len()];
            if pig.gone == 0 {
                let at = vec3(pig.at.x, pig.up, pig.at.y);
                let pace = (pig.run.length() / 5.).min(1.);
                let chance = rand(pick);
                if chance < 0.057 {
                    play(Grunt, at, 0.25, 0.8 + 0.57 * rand(pick ^ 73));
                } else if chance < 0.34 + 0.6 * pace {
                    play(Trot, at, 0.045 + 0.1 * pace, 0.86 + 0.6 * rand(pick ^ 37));
                }
            }
        }
        if let Some((winner, age)) = crate::body::stamp(d) {
            let at = d.who[winner].pos();
            if age == 0 {
                play(Stamp, at, 0.85, 1.);
                play(Trot, at, 0.33, 0.58);
            } else if age < HZ && age % 6 == 0 {
                let r = 16. * age as f32 / HZ as f32;
                let angle = rand(d.tick) * std::f32::consts::TAU;
                let point = at + vec3(angle.sin(), 0., angle.cos()) * r;
                if point.length() < crate::herd::RIM {
                    play(Trot, point, 0.19, 1.1 - r * 0.025);
                }
            }
        }
        if matches!(d.phase, Phase::Fight(0)) {
            play(Strike, cam.target, 0.39, 0.83);
        }
        for (i, who) in d.who.iter().enumerate() {
            let at = who.pos();
            // One bright click always means whistle now: level with the ledge,
            // or under a shot that can still be turned.
            let ledge = who.breath() && (who.y - LEDGE).abs() <= who.catch();
            let turn = who.grounded()
                && d.shots
                    .iter()
                    .any(|s| s.owner != i && s.ripe() && s.to.distance(who.at) < PATCH + 0.3);
            if (ledge || turn) && !self.inside[i] {
                play(Tally, at, 0.4, 2.48);
            }
            self.inside[i] = ledge || turn;
            let refused = who.refused();
            if refused && !self.refused[i] {
                play(Trot, at, 0.3, 0.55);
            }
            self.refused[i] = refused;
            match who.act {
                Act::Free => {
                    self.stride[i] += who.run.length() / HZ as f32;
                    if self.stride[i] > 0.94 {
                        self.stride[i] -= 0.94;
                        play(Trot, at, 0.14, 0.72 + 0.12 * i as f32);
                    }
                }
                Act::Dodge { t: 0, .. } => play(Rush, at, 0.27, 1.5),
                Act::Fall { t, .. } if t % 15 == 9 => {
                    play(Rush, at, 0.07 + (-who.y * 0.009).clamp(0., 0.12), 0.66);
                }
                _ => self.stride[i] = 0.,
            }
        }

        for s in &d.shots {
            // The rush of it coming, for the last part of the way.
            if s.all - s.t == 34 {
                let size = s.stage as f32 / 4.;
                play(Rush, s.pos(), 0.4 + 0.3 * size, 1.05 - 0.2 * size);
            }
        }

        let mut holes = d.herd.hollows.iter().rev();
        // Simultaneous bolts append holes in cue order.
        for &cue in d.cues.iter().rev() {
            let pos = |i: usize| d.who[i].pos();
            let pitch = |i| if i == 0 { 1. } else { 0.78 };
            match cue {
                Cue::Tally(i, n) => play(Tally, pos(i), 0.34, pitch(i) * (0.77 + n as f32 * 0.066)),
                Cue::Whistle(i) => play(Whistle, pos(i), 0.39, pitch(i)),
                Cue::Loose(i, n) => {
                    let size = n as f32 / 13.;
                    play(Rush, pos(i), 0.45 + 0.25 * size, 1.5 - 0.6 * size);
                    play(Burst, pos(i), 0.16 + 0.24 * size, 2.3 - 0.8 * size);
                }
                Cue::Spoil(i, _) => {
                    // Batted back. There is no hole yet.
                    play(Strike, pos(1 - i), 0.85, 1.65);
                    play(Rescue, pos(1 - i), 0.62, 1.5);
                }
                Cue::Bolt(i, n) => {
                    let at = holes.next().map_or(pos(i), |h| vec3(h.at.x, 0., h.at.y));
                    let size = n as f32 / 13.;
                    play(Burst, at, 0.47 + 0.33 * size, 1.42 - 0.59 * size);
                    play(Squeal, at + right, 0.55, 1.15);
                    play(Grunt, at - right, 0.55, 1.34);
                }
                Cue::Cast(i) => {
                    play(Trot, pos(i), 0.35, 1.96);
                    play(Rush, pos(i), 0.6, 1.17);
                }
                Cue::Block(i) => {
                    play(Strike, pos(i), 0.58, 1.23);
                    play(Squeal, pos(i), 0.6, 0.9);
                }
                Cue::Fall(i) => play(Rush, pos(i), 0.5, 0.65),
                Cue::Caught(i) => {
                    play(Rescue, pos(i), 0.53, 1.);
                    play(Grunt, pos(i), 0.39, 1.56);
                }
                Cue::Missed(i) => play(Miss, pos(i), 0.5, 0.91),
                Cue::Round(loser) => {
                    let at = loser.map_or(cam.target, pos);
                    if matches!(
                        d.phase,
                        Phase::Point {
                            why: Verdict::Struck(_),
                            ..
                        } | Phase::Over {
                            why: Verdict::Struck(_),
                            ..
                        }
                    ) {
                        play(Strike, at, 0.64, 0.69);
                    }
                    let finale = matches!(d.phase, Phase::Over { .. });
                    play(Stone, cam.target, 0.63, if finale { 0.69 } else { 1. });
                }
            }
        }
    }

    pub fn tick(&mut self, d: &Duel, view: View) -> [f32; SAMPLES] {
        self.voices.retain(|v| !v.done());
        self.hear(d, view);
        let mut out = [0.; SAMPLES];
        for frame in out.as_chunks_mut::<2>().0 {
            for v in &mut self.voices {
                let x = v.sample();
                frame[0] += x * v.gains[0];
                frame[1] += x * v.gains[1];
            }
            for hum in &mut self.hum {
                let [l, r] = hum.sample();
                frame[0] += l;
                frame[1] += r;
            }
            let [l, r] = self.echo.each_ref().map(|e| e[self.cursor % e.len()]);
            for (c, delay) in self.echo.iter_mut().enumerate() {
                let slot = self.cursor % delay.len();
                let wet = [r, l][c];
                delay[slot] = frame[c] + 0.52 * wet;
                frame[c] = 0.78 * (frame[c] + 0.24 * wet).tanh();
            }
            self.cursor += 1;
        }
        out
    }
}

/// Tape length is limited to one hour, safely inside RIFF's 32-bit limit.
pub fn export(tape: Tape, path: &str, view: View) -> io::Result<()> {
    let mut file = BufWriter::new(std::fs::File::create(path)?);
    let bytes = (tape.keys.len() * SAMPLES * 2) as u32;
    file.write_all(b"RIFF")?;
    file.write_all(&(36 + bytes).to_le_bytes())?;
    file.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x02\0")?;
    file.write_all(&RATE.to_le_bytes())?;
    file.write_all(&(RATE * 4).to_le_bytes())?;
    file.write_all(b"\x04\0\x10\0data")?;
    file.write_all(&bytes.to_le_bytes())?;
    let mut mix = Mix::new();
    let mut duel = Duel::new(tape.seed);
    for keys in tape.keys {
        duel.step(keys);
        for x in mix.tick(&duel, view) {
            file.write_all(&((x * i16::MAX as f32) as i16).to_le_bytes())?;
        }
    }
    file.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_cues_are_audible_in_their_first_block() {
        let mut d = Duel::new(27);
        d.tick = 1;
        let mut heard = vec![];
        for cue in [
            Cue::Tally(0, 3),
            Cue::Tally(0, 13),
            Cue::Loose(0, 3),
            Cue::Loose(0, 13),
            Cue::Whistle(0),
            Cue::Whistle(1),
            Cue::Cast(0),
            Cue::Block(0),
            Cue::Bolt(0, 7),
            Cue::Bolt(0, 13),
            Cue::Spoil(0, 7),
            Cue::Fall(0),
            Cue::Caught(0),
            Cue::Missed(0),
            Cue::Round(Some(1)),
        ] {
            d.cues = vec![cue];
            let block = Mix::new().tick(&d, View::Near(0));
            assert!(block.iter().any(|x| x.abs() > 0.01), "{cue:?}");
            assert!(!heard.contains(&block), "{cue:?}");
            heard.push(block);
        }
    }

    /// Holding a charge is heard throughout, gets louder, and stops with it.
    #[test]
    fn a_held_charge_swells_and_stops() {
        let mut d = Duel::new(2);
        let mut mix = Mix::new();
        let at = d.who[1].at;
        let mut loud = |act| {
            d.who[0].act = act;
            (0..12)
                .map(|_| {
                    mix.tick(&d, View::Near(0))
                        .iter()
                        .map(|x| x * x)
                        .sum::<f32>()
                })
                .sum::<f32>()
        };
        let small = loud(Act::Count { t: 5, at });
        let big = loud(Act::Count { t: 140, at });
        loud(Act::Down);
        let after = loud(Act::Down);
        assert!(small > 0.05 && big > small * 2., "{small} {big}");
        assert!(after < small * 0.2, "{after}");
    }

    #[test]
    fn camera_controls_stereo_balance() {
        let mut d = Duel::new(2);
        d.tick = 1;
        d.cues.push(Cue::Bolt(0, 9));
        let cam = camera(&d, View::Wide);
        let right = Vec3::Y.cross(cam.target - cam.eye).normalize();
        for side in [-1., 1.] {
            let p = cam.target + 6. * side * right;
            d.who[0].at = glam::vec2(p.x, p.z);
            let samples = Mix::new().tick(&d, View::Wide);
            let balance = samples
                .as_chunks::<2>()
                .0
                .iter()
                .map(|s| s[1].abs() - s[0].abs())
                .sum::<f32>();
            assert!(balance * side > 1.);
        }
    }

    #[test]
    fn a_restarted_tape_repeats_every_sample() {
        let tape = Tape::parse(include_str!("../takes/close.txt")).unwrap();
        let mut d = Duel::new(tape.seed);
        let mut a = Mix::new();
        let mut b = Mix::new();
        for keys in tape.keys.into_iter().take(960) {
            d.step(keys);
            let x = a.tick(&d, View::Near(0));
            assert_eq!(x, b.tick(&d, View::Near(0)));
            assert!(x.iter().all(|s| s.abs() <= 0.78));
        }
    }
}
