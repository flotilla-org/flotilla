use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// The one thing any thread may use.
#[derive(Clone)]
pub struct Waker(Arc<Wakes>);

struct Wakes {
    /// The bits, and `ANY`, so that a wake with none still counts.
    pending: AtomicU64,
    rouse: Box<dyn Fn() + Send + Sync>,
}

const ANY: u64 = 1 << 32;

impl Waker {
    pub(crate) fn new(rouse: Box<dyn Fn() + Send + Sync>) -> Self {
        Self(Arc::new(Wakes { pending: AtomicU64::new(0), rouse }))
    }

    /// Brings a turn with `What::Woken`. Wakes before that turn arrive as one,
    /// with all their bits.
    pub fn wake(&self, bits: u32) {
        if self.0.pending.fetch_or(ANY | u64::from(bits), Ordering::AcqRel) == 0 {
            (self.0.rouse)();
        }
    }

    pub(crate) fn pending(&self) -> bool {
        self.0.pending.load(Ordering::Acquire) != 0
    }

    pub(crate) fn take(&self) -> Option<u32> {
        let taken = self.0.pending.swap(0, Ordering::AcqRel);
        (taken != 0).then_some(taken as u32)
    }
}

impl std::fmt::Debug for Waker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Waker")
    }
}
