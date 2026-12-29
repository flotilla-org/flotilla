//! SDL consumes queued blocks on its own audio thread. Never wait for the
//! device in a simulation tick, including when a slow frame owes many ticks.
use super::{Duel, Mix, View, RATE, SAMPLES};
use sdl2::audio::{AudioQueue, AudioSpecDesired};

pub struct Output {
    queue: AudioQueue<f32>,
    mix: Mix,
    last: [f32; 2],
    skipped: bool,
}
impl Output {
    pub fn open() -> Option<Self> {
        if std::env::var_os("MISCOUNT_SILENT").is_some() {
            return None;
        }
        let spec = AudioSpecDesired {
            freq: Some(RATE as i32),
            channels: Some(2),
            samples: Some(256),
        };
        let opened = sdl2::init()
            .and_then(|s| s.audio())
            .and_then(|a| a.open_queue::<f32, _>(None, &spec));
        match opened {
            Ok(queue) => {
                eprintln!("Sound · {} Hz stereo", queue.spec().freq);
                Some(Self {
                    queue,
                    mix: Mix::new(),
                    last: [0.; 2],
                    skipped: false,
                })
            }
            Err(e) => {
                eprintln!("Sound unavailable · {e}");
                None
            }
        }
    }
    pub fn reset(&mut self) {
        self.queue.pause();
        self.queue.clear();
        self.mix = Mix::new();
    }
    pub fn step(&mut self, d: &Duel, view: View, catching_up: bool) -> Result<(), String> {
        let mut block = self.mix.tick(d, view);
        let bytes = self.queue.size() as usize;
        if catching_up || bytes > 5 * SAMPLES * size_of::<f32>() {
            self.skipped = true;
            return Ok(());
        }
        if bytes == 0 {
            // Two ticks of headroom absorb the gaps between redraws.
            self.queue.queue_audio(&[0.; 2 * SAMPLES])?;
            self.last = [0.; 2];
        }
        // Bridge a gap with a one-millisecond ramp to avoid a click.
        let frames = block.as_chunks_mut::<2>().0;
        if self.skipped || bytes == 0 {
            for (i, frame) in frames.iter_mut().take(48).enumerate() {
                for (x, previous) in frame.iter_mut().zip(self.last) {
                    *x = previous + (*x - previous) * (i as f32 / 48.);
                }
            }
            self.skipped = false;
        }
        self.last = frames[frames.len() - 1];
        self.queue.queue_audio(&block)?;
        if bytes == 0 {
            self.queue.resume();
        }
        Ok(())
    }
}
