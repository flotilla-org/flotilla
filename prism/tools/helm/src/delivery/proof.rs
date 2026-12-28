//! Opt-in synchronous evidence. Never combine with cadence measurements.
use super::*;

pub(super) struct Proof {
    dir: PathBuf,
    last: Option<(Option<observation::Stamp>, u64)>,
    capture: prism_capture::Capture,
    blit: util::TextureBlitter,
}

impl Proof {
    pub fn open(d: &Device, feed: &Feed) -> Option<Self> {
        if !matches!(feed, Feed::Live { .. }) {
            return None;
        }
        let dir = PathBuf::from(std::env::var_os("HELM_PROOF")?);
        std::fs::create_dir(&dir).unwrap();
        Some(Self {
            dir,
            last: None,
            capture: prism_capture::Capture::new(d, SIZE[0], SIZE[1]),
            blit: util::TextureBlitter::new(d, prism_capture::FORMAT),
        })
    }

    pub fn record(
        &mut self,
        device: &Device,
        queue: &Queue,
        image: &Texture,
        reading: feed::Reading,
    ) {
        let key = (reading.stamp, reading.frame / 60);
        if self.last == Some(key) {
            return;
        }
        self.last = Some(key);
        let mut encoder = device.create_command_encoder(&Default::default());
        self.blit.copy(
            device,
            &mut encoder,
            &image.create_view(&Default::default()),
            &self.capture.view(),
        );
        queue.submit([encoder.finish()]);
        let mut pixels = Vec::new();
        self.capture.collect(device, queue, &mut pixels).unwrap();
        let file = self.dir.join(format!("{}.png", reading.frame));
        self.capture.still(file.to_str().unwrap(), &pixels).unwrap();
        eprintln!(
            "sample {}",
            serde_json::json!({"frame": reading.frame, "seconds":reading.seconds, "stamp": reading.stamp, "input":reading.sample})
        );
    }
}
