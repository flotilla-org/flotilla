//! Optional native sink. Queue backpressure must never stall the editor.
use super::{Mix, FPS, RATE, TICKS};
use crate::Instrument;
use sdl2::audio::{AudioQueue, AudioSpecDesired};

pub struct Output {
    queue: AudioQueue<f32>,
    mix: Mix,
    fraction: f64,
    scratch: Vec<[f32; 2]>,
    previous: [f32; 2],
    last_pending: usize,
    stalled: f32,
    dropped: bool,
    worker: Option<std::thread::JoinHandle<Vec<[f32; 2]>>>,
    tape: Vec<[f32; 2]>,
    playing: bool,
    times: Vec<u32>,
    blocks: usize,
    skips: usize,
    starts: usize,
}
impl Output {
    pub fn open(s: &Instrument) -> Result<Self, String> {
        let spec = AudioSpecDesired {
            freq: Some(RATE as i32),
            channels: Some(2),
            samples: Some(256),
        };
        let audio = sdl2::init()?.audio()?;
        let queue = audio.open_queue(None, &spec)?;
        eprintln!("Moth output via {}", audio.current_audio_driver());
        Ok(Self {
            queue,
            mix: Mix::new(s),
            fraction: 0.,
            scratch: Vec::with_capacity(RATE / 10),
            previous: [0.; 2],
            dropped: false,
            last_pending: 0,
            stalled: 0.,
            worker: Some(
                std::thread::Builder::new()
                    .name("moth-replay".into())
                    .spawn(super::tape)
                    .map_err(|e| e.to_string())?,
            ),
            tape: Vec::new(),
            playing: false,
            times: Vec::with_capacity(Instrument::REPLAY_TICKS),
            blocks: 0,
            skips: 0,
            starts: 0,
        })
    }
    // Only replay follows the device. Catch up every skipped simulation
    // tick on a slow draw, without synthesizing a second copy of the sound.
    pub fn replay_due(&mut self, done: usize) -> Result<usize, String> {
        if let Some(worker) = &self.worker {
            if !worker.is_finished() {
                return Ok(0);
            }
            self.tape = self
                .worker
                .take()
                .unwrap()
                .join()
                .map_err(|_| "replay synthesis failed")?;
        }
        if !self.playing {
            self.queue.pause();
            self.queue.clear();
            self.queue.queue_audio(self.tape.as_flattened())?;
            self.playing = true;
            self.queue.resume();
        }
        Ok(due(self.pending(), done))
    }
    pub fn is_replaying(&self) -> bool {
        self.playing
    }
    fn pending(&self) -> usize {
        self.queue.size() as usize / size_of::<[f32; 2]>()
    }
    pub fn stalled(&mut self, dt: f32) -> bool {
        let pending = self.pending();
        self.stalled = if pending != 0 && pending == self.last_pending {
            self.stalled + dt
        } else {
            0.
        };
        self.last_pending = pending;
        self.stalled > 0.5
    }
    pub fn drained(&self) -> bool {
        self.pending() == 0
    }
    pub fn reset(&mut self, s: &Instrument) {
        self.queue.pause();
        self.queue.clear();
        self.playing = false;
        self.mix = Mix::new(s);
        self.fraction = 0.;
        self.stalled = 0.;
        self.last_pending = 0;
        self.previous = [0.; 2];
        self.dropped = false;
    }
    pub fn step(&mut self, s: &Instrument, dt: f64) -> Result<(), String> {
        if self.playing {
            if !self.drained() {
                return Ok(());
            }
            self.reset(s);
        }
        self.fraction += dt.min(0.08) * RATE as f64;
        let len = self.fraction.floor() as usize;
        self.fraction -= len as f64;
        if len == 0 {
            return Ok(());
        }
        self.scratch.resize(len, [0.; 2]);
        self.blocks += 1;
        let start = std::time::Instant::now();
        self.mix.render(s, &mut self.scratch);
        if self.times.len() < Instrument::REPLAY_TICKS {
            self.times.push(start.elapsed().as_micros() as u32);
        }
        let pending = self.pending();
        if pending > RATE / 16 {
            self.skips += 1;
            self.dropped = true;
            return Ok(());
        }
        if pending == 0 {
            self.starts += 1;
            self.previous = [0.; 2];
            // Two device periods to tolerate ordinary window jitter.
            self.queue.queue_audio(&[0.; 1024])?;
        }
        if pending == 0 || self.dropped {
            for (i, frame) in self.scratch.iter_mut().take(48).enumerate() {
                for (x, prev) in frame.iter_mut().zip(self.previous) {
                    *x = prev + (*x - prev) * (i + 1) as f32 / 48.;
                }
            }
        }
        self.previous = self.scratch[len - 1];
        self.queue.queue_audio(self.scratch.as_flattened())?;
        self.dropped = false;
        if pending == 0 {
            self.queue.resume();
        }
        Ok(())
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        if self.times.len() == Instrument::REPLAY_TICKS {
            self.times.sort_unstable();
            eprintln!(
                "Moth audio blocks {} starts {} skips {}, first {} blocks mixer p50/p95 {}/{} us",
                self.blocks,
                self.starts,
                self.skips,
                self.times.len(),
                self.times[self.times.len() / 2],
                self.times[self.times.len() * 95 / 100]
            );
        }
    }
}

fn due(pending: usize, done: usize) -> usize {
    let block = RATE / FPS;
    let played = (TICKS * block).saturating_sub(pending);
    (1 + played / block).min(TICKS).saturating_sub(done)
}

#[test]
fn replay_follows_consumption_even_across_a_draw_stall() {
    let block = RATE / FPS;
    let total = TICKS * block;
    assert_eq!(super::tape().len(), total);
    assert_eq!(due(total, 0), 1);
    assert_eq!(due(total - block + 1, 1), 0);
    assert_eq!(due(total - 4 * block, 1), 4);
    assert_eq!(due(0, TICKS - 1), 1);
    assert_eq!(due(0, TICKS), 0);
}
