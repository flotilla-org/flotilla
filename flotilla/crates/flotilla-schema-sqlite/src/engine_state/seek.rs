//! Walking a persistent map or set without allocating.
//!
//! Its own range iterators keep the way down the tree in a heap vector. A lookup keeps nothing, and
//! compares the key it is given with the held keys on its way down: a [`Probe`] is a key that keeps
//! the least held key it was found to be before. A step of a walk is a lookup or two, each `O(log n)`.

use std::{cell::RefCell, cmp::Ordering, sync::Arc};

use equivalent::{Comparable, Equivalent};
use imbl::{shared_ptr::SharedPointerKind, GenericOrdMap, GenericOrdSet};

/// A key between the held keys `before` says it follows and the rest.
struct Probe<K, F> {
    before: F,
    /// The least key it was compared with that it does not follow.
    least: RefCell<Option<K>>,
}

impl<K: Clone, F: Fn(&K) -> bool> Equivalent<K> for Probe<K, F> {
    fn equivalent(&self, _: &K) -> bool {
        false
    }
}

impl<K: Clone, F: Fn(&K) -> bool> Comparable<K> for Probe<K, F> {
    fn compare(&self, key: &K) -> Ordering {
        if (self.before)(key) {
            return Ordering::Greater;
        }
        // The way down only narrows, so each key it is before is less than the last.
        *self.least.borrow_mut() = Some(key.clone());
        Ordering::Less
    }
}

/// A sorted collection a [`Probe`] can be looked up in.
pub(super) trait Sorted {
    type Key: Ord + Clone;
    type Held<'s>
    where
        Self: 's;
    fn look<Q: Comparable<Self::Key>>(&self, probe: &Q);
    fn held(&self, key: &Self::Key) -> Option<Self::Held<'_>>;
}

impl<A: Ord + Clone, P: SharedPointerKind> Sorted for GenericOrdSet<A, P> {
    type Key = A;
    type Held<'s>
        = &'s A
    where
        Self: 's;

    fn look<Q: Comparable<A>>(&self, probe: &Q) {
        let _ = self.contains(probe);
    }

    fn held(&self, key: &A) -> Option<&A> {
        self.get(key)
    }
}

impl<V: Clone, P: SharedPointerKind> Sorted for GenericOrdMap<Arc<str>, V, P> {
    type Key = Arc<str>;
    type Held<'s>
        = (&'s Arc<str>, &'s V)
    where
        Self: 's;

    fn look<Q: Comparable<Arc<str>>>(&self, probe: &Q) {
        let _ = self.contains_key(probe);
    }

    fn held(&self, key: &Arc<str>) -> Option<(&Arc<str>, &V)> {
        self.get_key_value(key)
    }
}

/// The first of `sorted` that `before` does not hold of; `before` holds of some first keys and of
/// none after them.
pub(super) fn first_from<S: Sorted>(sorted: &S, before: impl Fn(&S::Key) -> bool) -> Option<S::Held<'_>> {
    let mut least = least_from(sorted, before)?;
    loop {
        if let Some(held) = sorted.held(&least) {
            return Some(held);
        }
        // A removed key can still part two branches: what is held next comes after it.
        least = least_from(sorted, |key| *key <= least)?;
    }
}

fn least_from<S: Sorted>(sorted: &S, before: impl Fn(&S::Key) -> bool) -> Option<S::Key> {
    let probe = Probe { before, least: RefCell::new(None) };
    sorted.look(&probe);
    probe.least.into_inner()
}

/// A key between the held keys `within` holds of and the rest.
struct Reach<K, F> {
    within: F,
    /// The greatest key it was compared with that it follows.
    greatest: RefCell<Option<K>>,
}

impl<K: Clone, F: Fn(&K) -> bool> Equivalent<K> for Reach<K, F> {
    fn equivalent(&self, _: &K) -> bool {
        false
    }
}

impl<K: Clone, F: Fn(&K) -> bool> Comparable<K> for Reach<K, F> {
    fn compare(&self, key: &K) -> Ordering {
        if !(self.within)(key) {
            return Ordering::Less;
        }
        // The way down only narrows, so each key it follows is greater than the last.
        *self.greatest.borrow_mut() = Some(key.clone());
        Ordering::Greater
    }
}

/// The last of `sorted` that `within` holds of; `within` holds of some first keys and of none after
/// them.
pub(super) fn last_within<S: Sorted>(sorted: &S, within: impl Fn(&S::Key) -> bool) -> Option<S::Held<'_>> {
    let mut greatest = greatest_within(sorted, within)?;
    loop {
        if let Some(held) = sorted.held(&greatest) {
            return Some(held);
        }
        // A removed key can still part two branches: what is held before it is less.
        greatest = greatest_within(sorted, |key| *key < greatest)?;
    }
}

fn greatest_within<S: Sorted>(sorted: &S, within: impl Fn(&S::Key) -> bool) -> Option<S::Key> {
    let reach = Reach { within, greatest: RefCell::new(None) };
    sorted.look(&reach);
    reach.greatest.into_inner()
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, ops::Bound};

    use hegel::generators;
    use imbl::OrdSet;

    use super::{first_from, last_within};

    // Behaviour: stepping through a set by lookups finds what a plain sorted set holds next, up
    // and down, from every place, after any inserts and removals.
    #[hegel::test(test_cases = 60)]
    fn steps_find_what_is_held_next(tc: hegel::TestCase) {
        let count = tc.draw(generators::integers::<usize>().min_value(0).max_value(600));
        let span = tc.draw(generators::integers::<u32>().min_value(1).max_value(700));
        let mut mix = u64::from(tc.draw(generators::integers::<u32>()));
        let (mut held, mut model) = (OrdSet::new(), BTreeSet::new());
        for _ in 0..count {
            mix = mix.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let value = Box::new((mix >> 40) as u32 % span);
            if mix >> 33 & 3 == 0 {
                held.remove(&value);
                model.remove(&value);
            } else {
                held.insert(value.clone());
                model.insert(value);
            }
        }
        for from in 0..=span {
            let next = model.range((Bound::Included(Box::new(from)), Bound::Unbounded)).next();
            assert_eq!(first_from(&held, |value| **value < from), next, "from {from}");
            let last = model.range(..Box::new(from)).next_back();
            assert_eq!(last_within(&held, |value| **value < from), last, "before {from}");
        }
    }
}
