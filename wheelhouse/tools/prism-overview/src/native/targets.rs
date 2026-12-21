//! Bounded per-worker render targets. See wheelhouse/docs/design/prism-engine.md, P5.
use std::sync::Arc;

/// Only an exclusive slot can become a render attachment. Results, the
/// displayed frame and the host's Metal reads each carry their own lease.
pub(super) struct Targets<T, const N: usize> {
    slots: [Option<([u32; 2], Arc<T>)>; N],
    pub created: u64,
    pub reused: u64,
    pub busy: u64,
}

impl<T, const N: usize> Default for Targets<T, N> {
    fn default() -> Self {
        Self { slots: std::array::from_fn(|_| None), created: 0, reused: 0, busy: 0 }
    }
}

impl<T, const N: usize> Targets<T, N> {
    pub fn acquire(&mut self, size: [u32; 2], make: impl FnOnce() -> T) -> Option<Arc<T>> {
        let mut vacant = None;
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if let Some((extent, image)) = slot {
                if Arc::get_mut(image).is_none() {
                    continue;
                }
                if *extent == size {
                    self.reused += 1;
                    return Some(image.clone());
                }
            }
            vacant.get_or_insert(index);
        }
        let Some(i) = vacant else {
            self.busy += 1;
            return None;
        };
        // Release the old allocation before making its replacement.
        self.slots[i] = None;
        let image = Arc::new(make());
        self.slots[i] = Some((size, image.clone()));
        self.created += 1;
        Some(image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_readers_resize_exhaustion_and_worker_replacement() {
        let mut pool = Targets::<_, 2>::default();
        let shown = pool.acquire([64, 48], || 1).unwrap();
        let other = shown.clone();
        let in_flight = pool.acquire([96, 48], || 2).unwrap();
        drop(shown);
        assert!(pool.acquire([64, 48], || panic!()).is_none());
        assert_eq!(*other, 1);
        drop(other);
        let resumed = pool.acquire([64, 48], || panic!()).unwrap();
        assert_eq!(*resumed, 1);
        drop(resumed);
        let bigger = pool.acquire([128, 96], || 3).unwrap();
        assert_eq!((pool.created, pool.reused, pool.busy), (3, 1, 1));
        drop(pool);
        assert_eq!((*in_flight, *bigger), (2, 3));
    }
}
