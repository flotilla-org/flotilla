//! One block per simulation tick. Identical score and foley for SDL and film.
use crate::game::{Cue, Game, Input, HZ};
use std::{f32::consts::TAU, io::Write};

pub const RATE: u32 = 48000;
const BLOCK: usize = (RATE / HZ) as usize;
struct Voice {
    phase: f32,
    pitch: f32,
    energy: f32,
    decay: f32,
    pan: f32,
    wait: usize,
    attack: f32,
}
#[derive(Default)]
pub struct Music {
    playing: Vec<Voice>,
    seed: u32,
    low: f32,
    water: f32,
}
impl Music {
    fn chime(&mut self, key: f32, vol: f32, seconds: f32, pan: f32, delay: f32) {
        self.playing.push(Voice {
            phase: 0.,
            pitch: TAU * 440. * 2f32.powf((key - 69.) / 12.) / RATE as f32,
            energy: vol,
            decay: (-4. / (RATE as f32 * seconds)).exp(),
            pan,
            wait: (delay * RATE as f32) as usize,
            attack: 0.,
        });
    }
    fn chord(&mut self, keys: &[i32], strength: f32, delay: f32) {
        for (i, k) in keys.iter().enumerate() {
            let pan = if i % 2 == 0 { 0.7 } else { 0.3 };
            self.chime(*k as f32, strength, 2.5, pan, delay + 0.137 * i as f32);
        }
    }
    pub fn play(&mut self, g: &Game) -> [f32; BLOCK * 2] {
        // Lilt in six. Three repeating parts join the original marimba.
        let beat = (g.tick - 1) / 30;
        if (g.tick - 1).is_multiple_of(30) {
            let k = (beat % 24) as usize;
            let bass = [50, 47, 43, 45][k / 6];
            if k.is_multiple_of(6) {
                self.chord(&[bass, bass + 7, bass + 14], 0.066, 0.);
            }
            if k % 6 == 4 {
                self.chime((bass + 19) as f32, 0.056, 1.8, 0.65, 0.);
            }
            for &i in &g.invited {
                let part = match i {
                    0 => [78, 0, 81, 0, 0, 76, 74, 0, 0, 73, 71, 0],
                    1 => [0, 74, 0, 69, 0, 0, 0, 71, 0, 69, 0, 66],
                    _ => [38, 0, 0, 45, 0, 0, 35, 0, 0, 42, 0, 0],
                };
                let note = part[k % 12];
                if note > 0 {
                    let offset = if k >= 12 { 5 } else { 0 };
                    self.chime(
                        (note + offset) as f32,
                        if i == 2 { 0.095 } else { 0.052 },
                        1.68,
                        0.23 + i as f32 * 0.27,
                        0.,
                    );
                }
            }
            if g.song.is_some() && k.is_multiple_of(3) {
                self.chime(
                    [86., 81., 83., 78., 79., 78., 74., 76.][k / 3],
                    0.057,
                    3.2,
                    0.61,
                    0.,
                );
            }
        }
        for cue in &g.cues {
            match cue {
                Cue::Bell => self.chord(&[81, 93], 0.153, 0.),
                Cue::Hello(i) => self.chord(
                    &[[76, 78, 81, 85], [86, 83, 81, 78], [50, 57, 62, 66]][*i],
                    0.148,
                    0.33,
                ),
                Cue::Note(n) => self.chord(
                    &[[74, 76, 78, 81, 83, 86][(*n - 1) as usize % 6]],
                    0.154,
                    0.,
                ),
                Cue::Leap => self.chord(&[62, 69, 78], 0.065, 0.),
                Cue::Dawn => self.chord(
                    &[38, 50, 57, 62, 66, 69, 74, 78, 81, 86, 90, 93],
                    0.131,
                    0.16,
                ),
                Cue::Answer => {
                    for (idx, &friend) in g.invited.iter().enumerate() {
                        let voice = [62, 69, 54][friend];
                        self.chord(&[voice, voice + 7, voice + 12], 0.155, idx as f32 * 0.34);
                    }
                }
                Cue::All => self.chord(&[90, 86, 85, 81, 76, 74, 81, 86], 0.12, 0.),
                Cue::Splash => self.chime(49., 0.11, 0.38, 0.51, 0.),
            }
        }
        let mut pcm = [0.; BLOCK * 2];
        let speed = g.velocity.length() / 23.;
        let hiss = 0.025 + speed * 0.065 + 0.21 * (-6.4 * g.landed).exp();
        for pair in pcm.as_chunks_mut::<2>().0 {
            self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = (self.seed as i32) as f32 / i32::MAX as f32;
            self.low += 0.078 * (noise - self.low);
            self.water += 0.018 * (self.low - self.water);
            let air = (self.low - self.water) * hiss;
            pair[0] = air;
            pair[1] = air;
        }
        for v in &mut self.playing {
            for pair in pcm.as_chunks_mut::<2>().0 {
                if v.wait > 0 {
                    v.wait -= 1;
                    continue;
                }
                let tone =
                    v.phase.sin() + 0.26 * (2.003 * v.phase).sin() + 0.13 * (3.013 * v.phase).sin();
                let y = tone * v.energy * v.attack;
                v.phase += v.pitch;
                v.energy *= v.decay;
                v.attack = (v.attack + 0.004).min(1.);
                pair[0] += y * (1. - v.pan);
                pair[1] += y * v.pan;
            }
        }
        self.playing.retain(|v| v.energy > 0.0005);
        pcm
    }
}

pub fn wav(mut file: impl Write, tape: &[Input]) -> std::io::Result<()> {
    let data = (tape.len() * BLOCK * 4) as u32;
    file.write_all(b"RIFF")?;
    file.write_all(&(36 + data).to_le_bytes())?;
    file.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x02\0")?;
    file.write_all(&RATE.to_le_bytes())?;
    file.write_all(&(RATE * 4).to_le_bytes())?;
    file.write_all(b"\x04\0\x10\0data")?;
    file.write_all(&data.to_le_bytes())?;
    let mut music = Music::default();
    let mut g = Game::default();
    for &input in tape {
        g.step(input);
        for v in music.play(&g) {
            file.write_all(&((v * 32767.) as i16).to_le_bytes())?;
        }
    }
    file.flush()
}
