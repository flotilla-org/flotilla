//! Bounded per-worker render targets.
use std::sync::{Arc, Weak};

enum Slot<T> {
    Resident(Arc<T>),
    // Only outstanding readers retain an old extent. The slot stays
    // reserved until they finish, even when there is no next draw.
    Retiring(Weak<T>),
}

/// Only an exclusive slot can become a render attachment. Results, the
/// displayed frame and the host's GPU reads each carry their own lease.
pub(super) struct Targets<T, const N: usize> {
    #[cfg(test)]
    pub reused: bool,
    slots: [Option<([u32; 2], Slot<T>)>; N],
}

impl<T, const N: usize> Default for Targets<T, N> {
    fn default() -> Self {
        Self {
            #[cfg(test)]
            reused: false,
            slots: std::array::from_fn(|_| None),
        }
    }
}

impl<T, const N: usize> Targets<T, N> {
    #[cfg(test)]
    fn pixels(&self) -> u64 {
        self.slots
            .iter()
            .flatten()
            .filter(|(_, slot)| !matches!(slot, Slot::Retiring(image) if image.strong_count() == 0))
            .map(|([w, h], _)| u64::from(*w) * u64::from(*h))
            .sum()
    }

    #[cfg(any(all(feature = "world-pages", target_os = "macos"), test))]
    pub fn take(&mut self, size: [u32; 2], make: impl FnOnce() -> T) -> Option<Arc<T>> {
        self.acquire::<std::convert::Infallible>(size, || Ok(make())).unwrap()
    }

    pub fn acquire<E>(&mut self, size: [u32; 2], make: impl FnOnce() -> Result<T, E>) -> Result<Option<Arc<T>>, E> {
        let mut vacant = None;
        let mut reusable = None;
        for (index, slot) in self.slots.iter_mut().enumerate() {
            let Some((extent, previous)) = slot.take() else {
                vacant.get_or_insert(index);
                continue;
            };
            let mut image = match previous {
                Slot::Resident(image) => image,
                Slot::Retiring(weak) => match weak.upgrade() {
                    Some(image) => image,
                    None => {
                        vacant.get_or_insert(index);
                        continue;
                    }
                },
            };
            if extent != size {
                if Arc::get_mut(&mut image).is_some() {
                    vacant.get_or_insert(index);
                } else {
                    *slot = Some((extent, Slot::Retiring(Arc::downgrade(&image))));
                }
                continue;
            }
            // Returning to a still-leased extent makes it resident again.
            if Arc::get_mut(&mut image).is_some() {
                reusable.get_or_insert_with(|| image.clone());
            }
            *slot = Some((extent, Slot::Resident(image)));
        }
        if let Some(image) = reusable {
            #[cfg(test)]
            {
                self.reused = true;
            }
            return Ok(Some(image));
        }
        let Some(i) = vacant else { return Ok(None) };
        let image = Arc::new(make()?);
        self.slots[i] = Some((size, Slot::Resident(image.clone())));
        Ok(Some(image))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_read_retirement_is_observed_even_on_a_cache_hit() {
        let mut pool = Targets::<_, 3>::default();
        let first = pool.take([2048, 2048], || 1).unwrap();
        let held = pool.take([2048, 2048], || 2).unwrap();
        assert_eq!(pool.pixels(), 2 * 2048 * 2048);
        drop(first);
        let small = pool.take([128, 128], || 3).unwrap();
        assert_eq!(pool.pixels(), 2048 * 2048 + 128 * 128);
        assert_eq!(*held, 2);
        let observer = Arc::downgrade(&held);
        drop(held);
        assert!(observer.upgrade().is_none());
        assert_eq!(pool.pixels(), 128 * 128);
        drop(small);
        assert_eq!(*pool.take([128, 128], || panic!()).unwrap(), 3);
        assert_eq!(pool.pixels(), 128 * 128);
    }

    #[test]
    fn repeatedly_fill_all_six_slots_and_release_old_sizes_without_another_draw() {
        let mut pool = Targets::<_, 6>::default();
        for round in 0..64 {
            let extent = [512 + round, 256];
            let readers: Vec<_> = (0..6).map(|id| pool.take(extent, || id).unwrap()).collect();
            let next = [2048, 2048];
            assert!(pool.take(next, || panic!()).is_none());
            let completion = readers[2].clone();
            let old = Arc::downgrade(&completion);
            drop(readers);
            let displayed = pool.take(next, || 9).unwrap();
            assert_eq!(*completion, 2);
            assert_eq!(pool.pixels(), 2048 * 2048 + u64::from(extent[0]) * 256);
            drop(completion);
            assert!(old.upgrade().is_none());
            assert_eq!(pool.pixels(), 2048 * 2048);
            assert_eq!(*displayed, 9);
        }
    }

    #[test]
    fn a_target_the_host_cannot_make_takes_no_slot() {
        let mut pool = Targets::<u32, 1>::default();
        assert_eq!(pool.acquire([64, 48], || Err("no memory")), Err("no memory"));
        assert_eq!(*pool.take([64, 48], || 1).unwrap(), 1);
    }

    #[test]
    fn two_readers_resize_exhaustion_and_worker_replacement() {
        let mut pool = Targets::<_, 2>::default();
        let shown = pool.take([64, 48], || 1).unwrap();
        let other = shown.clone();
        let in_flight = pool.take([96, 48], || 2).unwrap();
        drop(shown);
        assert!(pool.take([64, 48], || panic!()).is_none());
        assert_eq!(*other, 1);
        drop(other);
        let resumed = pool.take([64, 48], || panic!()).unwrap();
        assert_eq!(*resumed, 1);
        drop(resumed);
        let bigger = pool.take([128, 96], || 3).unwrap();
        drop(pool);
        assert_eq!((*in_flight, *bigger), (2, 3));
    }
}
