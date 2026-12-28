//! Three envelopes at 60 Hz. The host can also supply these directly.
use crate::Result;
use glam::{vec3, Vec3};
use std::{
    fs::File,
    io::{BufReader, ErrorKind, Read},
    process::{Command, Stdio},
};

pub struct Track(Vec<Vec3>);

impl Track {
    // Only the named file enters the decoder. Keep samples out of the renderer.
    pub fn decode(path: &str) -> Result<Self> {
        let mut child = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                "pipe",
                "-i",
                "pipe:0",
                "-vn",
                "-ac",
                "1",
                "-ar",
                "24000",
                "-f",
                "f32le",
                "pipe:1",
            ])
            .stdin(File::open(path)?)
            .stdout(Stdio::piped())
            .spawn()?;
        let result = Self::analyse(BufReader::new(child.stdout.take().unwrap()));
        let status = child.wait()?;
        if !status.success() {
            return Err("could not decode audio".into());
        }
        result
    }
    fn analyse(mut input: impl Read) -> Result<Self> {
        let mut frames = vec![];
        let mut block = [0u8; 400 * 4];
        let (mut low, mut body) = (0., 0.);
        let mut peak = Vec3::splat(0.005);
        loop {
            match input.read_exact(&mut block) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(e.into()),
            }
            let mut energy = Vec3::ZERO;
            for bytes in block.as_chunks::<4>().0 {
                let x = f32::from_le_bytes(*bytes).clamp(-1., 1.);
                if !x.is_finite() {
                    continue;
                }
                // One-pole crossovers around 160 Hz and 3 kHz at 24 kHz.
                low += 0.041 * (x - low);
                body += 0.544 * (x - body);
                let bands = vec3(low, body - low, x - body);
                energy += bands * bands;
            }
            let rms = (energy / 400.).map(f32::sqrt);
            peak = peak.max(rms);
            frames.push(rms);
        }
        if frames.is_empty() {
            return Err("need at least 1/60 second of audio".into());
        }
        let mut envelope = Vec3::ZERO;
        for frame in &mut frames {
            let target = (*frame / peak).powf(1.5);
            envelope = target.max(envelope * vec3(0.93, 0.96, 0.85));
            *frame = envelope;
        }
        Ok(Self(frames))
    }
    pub fn sample(&self, seconds: f32) -> Vec3 {
        let x = seconds * 60.;
        let n = self.0.len();
        let i = x as usize % n;
        self.0[i].lerp(self.0[(i + 1) % n], x.fract())
    }
    pub fn duration(&self) -> f32 {
        self.0.len() as f32 / 60.
    }
}

// A silent envelope fixture. Vary the strength and leave gaps to show recovery.
pub fn fixture(seconds: f32) -> Vec3 {
    let beat = seconds * 2.;
    let step = beat as usize % 8;
    let rise = |x: f32| (x * 7.).min(1.) * (-2.8 * (x - 0.14).max(0.)).exp();
    vec3(
        rise(beat.fract()) * [1., 0.42, 0.81, 0., 1., 0.58, 0.94, 0.][step],
        rise((beat * 0.5).fract()) * [0.65, 1., 0.36, 0.9][step / 2],
        rise((beat * 2.).fract()) * [0.8, 0.42, 1., 0.2][step % 4],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn silence_burst_release_and_loop() {
        let mut data = vec![0u8; 1600 * 60];
        for chunk in data[1600..3200].as_chunks_mut::<4>().0 {
            chunk.copy_from_slice(&0.5f32.to_le_bytes());
        }
        let track = Track::analyse(&data[..]).unwrap();
        assert_eq!(track.sample(0.), Vec3::ZERO);
        assert!(track.sample(1. / 60.).x > 0.95);
        assert!(track.sample(0.9).x < 0.1);
        assert_eq!(track.sample(1.), Vec3::ZERO);
        assert!(Track::analyse(&[][..]).is_err());
    }
}
