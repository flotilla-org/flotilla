//! Host names are durable binding targets. Handles address one local lifetime.
//! Resolve names on binding changes. Iterate values in presentation order.
use std::{
    collections::HashMap,
    num::NonZeroU64,
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InstanceId(NonZeroU64);

impl InstanceId {
    fn fresh() -> Self {
        // Shared across stores so a stale binding cannot address the first
        // entry of a newly constructed world. Never send this number on a wire.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let n = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("exhausted Prism instance identities");
        Self(NonZeroU64::new(n).unwrap())
    }
}

#[derive(Debug, PartialEq)]
pub struct Instances<T> {
    entries: Vec<(InstanceId, String, T)>,
    positions: HashMap<InstanceId, usize>,
}

impl<T> Default for Instances<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            positions: HashMap::new(),
        }
    }
}

impl<T> Instances<T> {
    pub fn mount(&mut self, name: &str, value: T) -> Result<InstanceId, &'static str> {
        if name.trim().is_empty() || self.resolve(name).is_some() {
            return Err("empty or duplicate Prism instance name");
        }
        let id = InstanceId::fresh();
        self.positions.insert(id, self.entries.len());
        self.entries.push((id, name.to_owned(), value));
        Ok(id)
    }

    pub fn resolve(&self, name: &str) -> Option<InstanceId> {
        self.entries.iter().find(|(_, n, _)| n == name).map(|e| e.0)
    }

    pub fn name(&self, id: InstanceId) -> Option<&str> {
        Some(&self.entries[*self.positions.get(&id)?].1)
    }

    pub fn get(&self, id: InstanceId) -> Option<&T> {
        Some(&self.entries[*self.positions.get(&id)?].2)
    }

    pub fn get_mut(&mut self, id: InstanceId) -> Option<&mut T> {
        Some(&mut self.entries[*self.positions.get(&id)?].2)
    }

    /// Replace in the same draw position and retire all old bindings.
    pub fn replace(&mut self, id: InstanceId, value: T) -> Option<InstanceId> {
        let pos = self.positions.remove(&id)?;
        let next = InstanceId::fresh();
        self.entries[pos].0 = next;
        self.entries[pos].2 = value;
        self.positions.insert(next, pos);
        Some(next)
    }

    pub fn remove(&mut self, id: InstanceId) -> Option<T> {
        let pos = self.positions.remove(&id)?;
        let (_, _, old) = self.entries.remove(pos);
        for i in pos..self.entries.len() {
            self.positions.insert(self.entries[i].0, i);
        }
        Some(old)
    }

    pub fn swap_order(&mut self, a: InstanceId, b: InstanceId) -> Option<()> {
        let i = *self.positions.get(&a)?;
        let j = *self.positions.get(&b)?;
        self.entries.swap(i, j);
        self.positions.insert(a, j);
        self.positions.insert(b, i);
        Some(())
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &T> {
        self.entries.iter().map(|entry| &entry.2)
    }

    /// Pair immutable values with lifetime IDs in the same order as the draw list.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = (InstanceId, &T)> {
        self.entries.iter().map(|(id, _, value)| (*id, value))
    }

    pub fn entries_mut(&mut self) -> impl ExactSizeIterator<Item = (InstanceId, &mut T)> {
        self.entries.iter_mut().map(|(id, _, value)| (*id, value))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    fn same_order<U>(&self, source: &Instances<U>) -> bool {
        self.entries
            .iter()
            .map(|e| e.0)
            .eq(source.entries.iter().map(|e| e.0))
    }

    /// Project once per source tick into a reusable presentation buffer.
    /// The host lends this buffer to all observers of that tick. Resolve
    /// picks against the displayed buffer, then check the ID on the source.
    pub fn project_from<U>(
        &mut self,
        source: &Instances<U>,
        mut sample: impl FnMut(InstanceId, &U) -> T,
    ) {
        if self.entries.len() != source.entries.len() {
            let entries = source
                .entries
                .iter()
                .map(|(id, name, src)| (*id, name.clone(), sample(*id, src)))
                .collect();
            *self = Self {
                entries,
                positions: source.positions.clone(),
            };
            return;
        }
        if !self.same_order(source) {
            for (dst, src) in self.entries.iter_mut().zip(&source.entries) {
                if dst.0 != src.0 {
                    dst.0 = src.0;
                    dst.1.clone_from(&src.1);
                }
            }
            self.positions.clone_from(&source.positions);
        }
        for (dst, (id, src)) in self.entries.iter_mut().zip(source.entries()) {
            dst.2 = sample(id, src);
        }
    }

    /// Freeze a presentation copy. Keep names, lookup table and values in
    /// place while membership and order are unchanged. Mutations to one
    /// frame cannot affect another frame or the authoritative store.
    pub fn snapshot_from(&mut self, source: &Self)
    where
        T: Clone,
    {
        if self.same_order(source) {
            for (dst, src) in self.entries.iter_mut().zip(&source.entries) {
                dst.2.clone_from(&src.2);
            }
        } else {
            self.entries.clone_from(&source.entries);
            self.positions.clone_from(&source.positions);
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.positions.clear();
    }
}

#[test]
fn local_lifetime_is_independent_of_name_and_order() {
    let mut a = Instances::default();
    let mut b = Instances::default();
    let one = a.mount("stage", 1).unwrap();
    let two = a.mount("desk", 2).unwrap();
    let other = b.mount("stage", 3).unwrap();
    assert!(a.mount("stage", 4).is_err());
    assert!(a.swap_order(one, other).is_none());
    assert!(a.get(other).is_none());
    assert!(b.remove(one).is_none());
    a.swap_order(one, two).unwrap();
    assert!(a.iter().copied().eq([2, 1]));
    let next = a.replace(two, 5).unwrap();
    assert!(a.get_mut(two).is_none());
    assert_eq!(a.resolve("desk"), Some(next));
    assert_eq!(a.remove(next), Some(5));
    assert_eq!(a.get(one), Some(&1));
    assert_eq!(a.name(one), Some("stage"));
    a.clear();
    assert_ne!(a.mount("stage", 1).unwrap(), one);
    assert!(a.get(one).is_none());
}

#[test]
fn projection_follows_order_and_lifetime_across_membership_changes() {
    let mut source = Instances::default();
    let a = source.mount("a", 1).unwrap();
    let b = source.mount("b", 2).unwrap();
    let mut out = Instances::default();
    let sample = |id, n: &i32| (id, *n);
    out.project_from(&source, sample);
    source.swap_order(a, b).unwrap();
    let next = source.replace(a, 3).unwrap();
    assert_eq!(out.resolve("a"), Some(a));
    out.project_from(&source, sample);
    assert!(out.get(a).is_none());
    assert_eq!(out.resolve("a"), Some(next));
    assert_eq!(out.name(b), Some("b"));
    assert!(out.iter().copied().eq([(b, 2), (next, 3)]));
    source.remove(b).unwrap();
    out.project_from(&source, sample);
    assert_eq!(out.get(next), Some(&(next, 3)));
    assert!(out.resolve("b").is_none());
}
