// Keep a completed CPU image independent of the device that produced it.
use super::{Result, Shot};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) struct SceneDevice {
    shot: Shot,
    lost: Arc<AtomicBool>,
    retried: bool,
}

impl SceneDevice {
    pub(super) fn new() -> Result<Self> {
        let shot = Shot::new()?;
        let lost = Arc::new(AtomicBool::new(false));
        let notice = lost.clone();
        shot.device.set_device_lost_callback(move |_, _| {
            notice.store(true, Ordering::Release);
        });
        Ok(Self {
            shot,
            lost,
            retried: false,
        })
    }

    pub(super) fn capture(&mut self, index: u32) -> Result<Vec<u8>> {
        loop {
            let result = if self.lost.load(Ordering::Acquire) {
                Err("scene device unavailable".into())
            } else {
                self.shot.frame(index)
            };
            if !self.lost.load(Ordering::Acquire) {
                return result;
            }
            // Only one fresh device per visible lease. Never skip a sample
            // or keep starting new devices against a failing adapter.
            if self.retried {
                return Err("scene device lost again".into());
            }
            *self = Self::new()?;
            self.retried = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::PollType;

    #[test]
    #[ignore = "destroys two real offscreen devices"]
    fn device_loss_holds_the_sample_and_bounds_retries() {
        let mut scene = SceneDevice::new().unwrap();
        let expected = scene.capture(17).unwrap();
        scene.shot.device.destroy();
        let _ = scene.shot.device.poll(PollType::wait_indefinitely());
        assert!(scene.lost.load(Ordering::Acquire));
        assert!(scene.capture(17).unwrap() == expected);
        assert!(scene.capture(18).unwrap() != expected);
        scene.shot.device.destroy();
        let _ = scene.shot.device.poll(PollType::wait_indefinitely());
        assert!(scene.capture(19).is_err());
    }
}
