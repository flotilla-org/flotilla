//! Device-free stereo mechanism. One observation per simulation update.
//! No movie frame numbers, audio input or external samples.
#[cfg(feature = "foley")]
pub mod output;
use crate::{
    instrument::Instrument,
    layout::Id,
    shape::{H, W},
};
use std::f32::consts::TAU;

pub const RATE: usize = 48_000;

// A damped mode of the housing, excited by short contact impulses.
struct Mode {
    a: f32,
    b: f32,
    gain: f32,
    x: f32,
    y: f32,
}
impl Mode {
    fn new(hz: f32, decay: f32, gain: f32) -> Self {
        let k = (-1. / (RATE as f32 * decay)).exp();
        let w = TAU * hz / RATE as f32;
        Self {
            a: 2. * k * w.cos(),
            b: k * k,
            gain: w.sin() * gain,
            x: 0.,
            y: 0.,
        }
    }
    fn step(&mut self, hit: f32) -> f32 {
        let next = self.a * self.x - self.b * self.y + hit * self.gain;
        self.y = self.x;
        self.x = next;
        next
    }
}
struct Track {
    modes: [Mode; 4],
    delay: Vec<f32>,
    cursor: usize,
}
impl Track {
    fn new(delay: usize) -> Self {
        Self {
            modes: [
                Mode::new(137., 0.016, 0.38),
                Mode::new(467., 0.004, 0.27),
                Mode::new(1363., 0.003, 0.18),
                Mode::new(4253., 0.002, 0.28),
            ],
            delay: vec![0.; delay],
            cursor: 0,
        }
    }
    fn step(&mut self, force: f32, grit: f32) -> f32 {
        let ring = self.modes.iter_mut().map(|m| m.step(force)).sum::<f32>();
        let dry = grit + ring;
        let bounce = self.delay[self.cursor];
        self.delay[self.cursor] = dry + 0.33 * bounce;
        self.cursor = (self.cursor + 1) % self.delay.len();
        (2.20 * dry + 0.34 * bounce).tanh() * 0.86
    }
}
pub struct Mix {
    channels: [Track; 2],
    seed: u32,
    phase: f32,
    slider: Option<(Id, f32)>,
    revision: u64,
    field: Vec<bool>,
    seated: Vec<Id>,
    rub: f32,
    blade: f32,
    wax: f32,
    pan: f32,
    low: f32,
    high: f32,
    grain: f32,
    wood: f32,
    fleck: f32,
    travel: f32,
    spacing: f32,
    crack: f32,
    spring: f32,
}
fn rail(s: &Instrument) -> Option<(Id, f32)> {
    let id = s.selected.filter(|id| s.layout.contains_key(id))?;
    Some((id, s.value(id)))
}
impl Mix {
    pub fn new(s: &Instrument) -> Self {
        let mut mix = Self {
            channels: [Track::new(613), Track::new(849)],
            seed: 733,
            phase: s.phase,
            slider: rail(s),
            revision: 0,
            field: vec![false; (W / 4) * (H / 4)],
            seated: s.layout.keys().copied().collect(),
            rub: 0.,
            blade: 0.,
            wax: 0.,
            pan: 0.,
            low: 0.,
            high: 0.,
            grain: 0.,
            wood: 0.,
            fleck: 0.,
            travel: 0.,
            spacing: 1.,
            crack: 0.,
            spring: 0.,
        };
        mix.contact(s);
        mix
    }
    fn noise(&mut self) -> f32 {
        self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.seed >> 8) as f32 / 8388608. - 1.
    }
    // Sample the zero crossing on a 16 samples/unit grid. An off-board
    // stroke and a refit without a change of silhouette are both silent.
    fn contact(&mut self, s: &Instrument) -> (f32, f32, f32) {
        if self.revision == s.revision {
            return (0., 0., 0.);
        }
        self.revision = s.revision;
        let mut xsum = 0;
        let mut removed = 0;
        let mut added = 0;
        for (y, row) in self.field.chunks_mut(W / 4).enumerate() {
            for (x, prev) in row.iter_mut().enumerate() {
                let inside = s.wax.0[(4 * y + 2) * W + 4 * x + 2] < 0.;
                if inside != *prev {
                    if inside {
                        added += 1;
                    } else {
                        removed += 1;
                    }
                    xsum += x;
                    *prev = inside;
                }
            }
        }
        let pan = xsum as f32 / ((removed + added).max(1) as f32 * (W / 8) as f32) - 1.;
        (removed as f32, added as f32, pan)
    }
    pub fn render(&mut self, s: &Instrument, out: &mut [[f32; 2]]) {
        if out.is_empty() {
            return;
        }
        let frames = out.len() as f32;
        let rate = RATE as f32 / frames;
        let (cut, grow, side) = self.contact(s);
        if cut + grow > 0. {
            self.pan = side;
        }
        let slider = rail(s);
        let mut drag = 0.;
        let mut tap = 0.;
        let mut location = 0.;
        if let Some((id, v)) = slider {
            location = s.layout[&id].centre.x / 8.;
            if let Some((k, old)) = self.slider.filter(|(k, _)| *k == id) {
                drag = ((old - v).abs() * rate).min(2.);
                if old != v && (v == 1. || v == 0.) {
                    tap = 0.35;
                }
                if s.layout[&k].kind == crate::layout::Kind::Switch && old != v {
                    drag = 0.;
                    tap = 0.43;
                }
            } else {
                tap = 0.18;
            }
        }
        self.slider = slider;
        let mut seat = [0.; 2];
        self.seated
            .retain(|k| s.layout.contains_key(k) && s.size(*k) >= 0.90);
        for (&id, p) in &s.layout {
            if s.size(id) >= 0.98 && !self.seated.contains(&id) {
                let weight = (p.half.x * p.half.y).sqrt() * 0.35;
                seat[0] += weight * (1. - p.centre.x / 8.);
                seat[1] += weight * (1. + p.centre.x / 8.);
                self.seated.push(id);
            }
        }
        // Twelve teeth per revolution of the hub. Interpolate the crossing
        // within the block so contact timing survives a change of frame rate.
        let teeth = 12. / TAU;
        let start = self.phase * teeth;
        let travel = (s.phase - self.phase) * teeth;
        self.phase = s.phase;
        let mut tooth = start.floor();
        // Calibrate full scrape at about 13 board units squared per second.
        let remove = (cut * rate / 3400.).min(1.).sqrt();
        let add = (grow * rate / 3400.).min(1.).sqrt();
        for (i, frame) in out.iter_mut().enumerate() {
            let now = (start + travel * ((i + 1) as f32 / frames)).floor();
            let strike = if now != tooth && travel > 0. {
                0.070 + 0.023 * self.noise()
            } else {
                0.
            };
            tooth = now;
            self.rub += 0.002 * (drag - self.rub);
            self.blade += 0.002 * (remove - self.blade);
            self.wax += 0.002 * (add - self.wax);
            let n = self.noise();
            // The fader runs over a lightly serrated rail. Brush fibres
            // stick and release independently on the cut and return.
            self.travel += self.rub * 48. / RATE as f32;
            let ridge = self.travel >= self.spacing;
            if ridge {
                self.travel -= self.spacing;
                self.spacing = 1. + 0.56 * self.noise();
            }
            let depth = self.blade + self.wax;
            let snag = self.noise() > 1. - (0.002 + 0.017 * depth);
            self.grain += 0.0017 * (n - self.grain);
            self.wood += 0.014 * (n - self.wood);
            self.low += 0.073 * (n - self.low);
            self.high += 0.42 * (n - self.high);
            self.fleck *= 0.985;
            if snag {
                self.fleck = n.abs();
            }
            let fibre = (self.high - self.low) * (0.17 + self.fleck);
            let rasp = (self.blade * (0.135 * fibre + 0.105 * self.low)
                + self.wax * (0.46 * self.wood + 0.033 * fibre))
                * (1. + 10. * self.grain);
            let contact = if snag {
                n * (self.blade * 0.056 + self.wax * 0.024)
            } else {
                0.
            };
            self.spring *= 0.981;
            if ridge {
                self.spring = 0.6 + n * 0.4;
            }
            self.crack *= 0.972;
            if i == 0 {
                self.crack += tap + (seat[0] + seat[1]).min(0.48);
            }
            self.crack += strike;
            let scrape =
                self.rub * (0.027 + 0.074 * self.spring) * (self.high - self.low + 1.5 * self.wood);
            for (c, channel) in self.channels.iter_mut().enumerate() {
                let sign = if c == 0 { -1. } else { 1. };
                let brush = 0.8 + sign * self.pan * 0.68;
                let hand = 0.8 + sign * location * 0.68;
                let stop = if i == 0 {
                    tap * hand + seat[c].min(0.30) * (1. - 0.42 * remove)
                } else {
                    0.
                };
                frame[c] = channel.step(
                    strike + stop + contact * brush + if ridge { hand * 0.017 } else { 0. },
                    rasp * brush + scrape * hand + n * self.crack * 0.16,
                );
            }
        }
    }
}

const TICKS: usize = Instrument::REPLAY_TICKS;
const FPS: usize = Instrument::REPLAY_FPS;
pub struct Scratch(pub std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

// The built-in gesture sequence is fixed. Both sinks can prepare all of it
// before playback, independently of drawing speed.
fn tape() -> Vec<[f32; 2]> {
    let mut s = Instrument::new(1);
    let mut mix = Mix::new(&s);
    let mut pcm = vec![[0.; 2]; TICKS * (RATE / FPS)];
    for (tick, block) in pcm.chunks_exact_mut(RATE / FPS).enumerate() {
        s.demo(tick);
        mix.render(&s, block);
    }
    for (i, frame) in pcm.iter_mut().rev().take(960).enumerate() {
        for x in frame {
            *x *= (i + 1) as f32 / 960.;
        }
    }
    pcm
}

pub fn performance() -> std::io::Result<Scratch> {
    use std::{
        fs::File,
        io::{BufWriter, Write},
    };
    let path = std::env::temp_dir().join(format!(
        "moth-{}-{}.wav",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let file = File::create_new(&path)?;
    let scratch = Scratch(path);
    let mut file = BufWriter::new(file);
    let bytes = (TICKS * (RATE / FPS) * 4) as u32;
    file.write_all(b"RIFF")?;
    file.write_all(&(36 + bytes).to_le_bytes())?;
    file.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x02\0")?;
    file.write_all(&(RATE as u32).to_le_bytes())?;
    file.write_all(&((RATE * 4) as u32).to_le_bytes())?;
    file.write_all(b"\x04\0\x10\0data")?;
    file.write_all(&bytes.to_le_bytes())?;
    for x in tape().as_flattened() {
        file.write_all(&((x * i16::MAX as f32) as i16).to_le_bytes())?;
    }
    file.flush()?;
    Ok(scratch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::vec2;
    #[test]
    fn an_idle_field_or_a_missed_stroke_is_silent() {
        let mut s = Instrument::new(0);
        let mut mix = Mix::new(&s);
        let mut out = [[1.; 2]; 512];
        s.begin(vec2(10., 4.), 0.1, false);
        mix.render(&s, &mut out);
        assert_eq!(out, [[0.; 2]; 512]);
        s.undo();
        mix.render(&s, &mut out);
        assert_eq!(out, [[0.; 2]; 512]);
    }
    #[test]
    fn surface_contact_tracks_the_side_of_the_edit() {
        for sign in [-1., 1.] {
            let mut s = Instrument::new(0);
            let mut mix = Mix::new(&s);
            let mut out = [[0.; 2]; RATE / FPS];
            s.begin(vec2(5. * sign, 0.), 0.9, false);
            mix.render(&s, &mut out);
            let power = |i: usize| out.iter().map(|f| f[i] * f[i]).sum::<f32>();
            assert!(power(0) + power(1) > 0.1);
            assert!((power(1) - power(0)) * sign > 0.);
        }
    }
    #[test]
    fn replay_is_repeatable_and_bounded() {
        let mut s = Instrument::new(1);
        let mut a = Mix::new(&s);
        let mut b = Mix::new(&s);
        let mut x = [[0.; 2]; RATE / FPS];
        let mut y = x;
        for tick in 0..TICKS {
            s.demo(tick);
            a.render(&s, &mut x);
            b.render(&s, &mut y);
            assert!(x == y);
            assert!(x.as_flattened().iter().all(|v| v.abs() < 0.87));
        }
    }
    #[test]
    fn hub_tooth_strike_has_sample_timing() {
        let mut s = Instrument::new(1);
        s.phase = 0.;
        let mut a = Mix::new(&s);
        let mut b = Mix::new(&s);
        let mut block = [[0.; 2]; 2000];
        let mut split = block;
        s.phase = 0.4;
        b.render(&s, &mut split[..1000]);
        s.phase = 0.8;
        b.render(&s, &mut split[1000..]);
        a.render(&s, &mut block);
        assert!(block == split);
        assert!(block[..1308].iter().all(|f| f == &[0., 0.]));
        assert!(block[1310..].iter().any(|f| f[0].abs() > 0.01));
    }
}
