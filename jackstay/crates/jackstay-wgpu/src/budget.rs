//! Bounds a renderer's submissions in flight, on any backend.
use crate::Result;
use wgpu::*;

/// One per rendering device. Wait before touching the publication mutex.
/// Keep the oldest submission charged on timeout.
pub struct Budget {
    limit: std::num::NonZeroUsize,
    pending: std::collections::VecDeque<SubmissionIndex>,
}
impl Budget {
    pub fn new(limit: std::num::NonZeroUsize) -> Self {
        Self {
            limit,
            pending: Default::default(),
        }
    }
    pub fn admit(&mut self, device: &Device, timeout: std::time::Duration) -> Result<()> {
        if self.pending.len() >= self.limit.get() {
            device.poll(PollType::Wait {
                submission_index: self.pending.front().cloned(),
                timeout: Some(timeout),
            })?;
            self.pending.pop_front();
        }
        Ok(())
    }
    pub fn submitted(&mut self, index: SubmissionIndex) {
        self.pending.push_back(index)
    }
}
