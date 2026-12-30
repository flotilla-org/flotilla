use std::collections::{BTreeMap, BTreeSet};

use crate::{ChangeId, Signed};

/// The most changes a new one names as those it follows. Three such lists fit in one payload.
pub(crate) const MOST_HEADS: usize = 256;

/// A set of changes in one record, by their places in its graph.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Places(Vec<u64>);

impl Places {
    pub fn insert(&mut self, place: usize) -> bool {
        if self.0.len() <= place / 64 {
            self.0.resize(place / 64 + 1, 0);
        }
        let had = self.contains(place);
        self.0[place / 64] |= 1 << (place % 64);
        !had
    }

    pub fn remove(&mut self, place: usize) {
        if let Some(word) = self.0.get_mut(place / 64) {
            *word &= !(1 << (place % 64));
        }
    }

    pub fn contains(&self, place: usize) -> bool {
        self.0.get(place / 64).is_some_and(|word| word >> (place % 64) & 1 == 1)
    }

    pub fn add_all(&mut self, other: &Self) {
        self.0.resize(self.0.len().max(other.0.len()), 0);
        for (word, more) in self.0.iter_mut().zip(&other.0) {
            *word |= more;
        }
    }

    pub fn and(&self, other: &Self) -> Self {
        Self(self.0.iter().zip(&other.0).map(|(word, other)| word & other).collect())
    }

    pub fn without(&self, other: &Self) -> Self {
        Self(self.0.iter().enumerate().map(|(at, word)| word & !other.0.get(at).copied().unwrap_or(0)).collect())
    }

    pub fn meets(&self, other: &Self) -> bool {
        self.0.iter().zip(&other.0).any(|(word, other)| word & other != 0)
    }

    pub fn includes(&self, other: &Self) -> bool {
        other.0.iter().enumerate().all(|(at, word)| word & !self.0.get(at).copied().unwrap_or(0) == 0)
    }

    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.0
            .iter()
            .enumerate()
            .filter(|(_, word)| **word != 0)
            .flat_map(|(at, word)| (0..64).filter(move |bit| word >> bit & 1 == 1).map(move |bit| at * 64 + bit))
    }
}

impl FromIterator<usize> for Places {
    fn from_iter<I: IntoIterator<Item = usize>>(places: I) -> Self {
        let mut all = Self::default();
        places.into_iter().for_each(|place| _ = all.insert(place));
        all
    }
}

/// The changes of one device list or roster. Each is added after all it follows, so a change's
/// place is always higher than those of the changes before it.
#[derive(Clone, Debug)]
pub(crate) struct Graph<T> {
    places: BTreeMap<ChangeId, usize>,
    pub nodes: Vec<Node<T>>,
}

#[derive(Clone, Debug)]
pub(crate) struct Node<T> {
    pub id: ChangeId,
    pub arrival: u64,
    pub signed: Signed,
    /// Every change this one follows, directly or not.
    pub past: Places,
    pub what: T,
}

impl<T> Graph<T> {
    pub fn new() -> Self {
        Self { places: BTreeMap::new(), nodes: Vec::new() }
    }

    pub fn place(&self, id: &ChangeId) -> Option<usize> {
        self.places.get(id).copied()
    }

    /// `after` and everything before it, or none if some of it isn't here.
    pub fn up_to<'a>(&self, after: impl IntoIterator<Item = &'a ChangeId>) -> Option<Places> {
        let mut past = Places::default();
        for id in after {
            let place = self.place(id)?;
            past.add_all(&self.nodes[place].past);
            past.insert(place);
        }
        Some(past)
    }

    pub fn add(&mut self, node: Node<T>) {
        self.places.insert(node.id.clone(), self.nodes.len());
        self.nodes.push(node);
    }

    /// Whether the change at `later` follows the one at `earlier`.
    pub fn follows(&self, later: usize, earlier: usize) -> bool {
        self.nodes[later].past.contains(earlier)
    }

    /// The newest of `needed` and `places` together. If they are too many for one change, as when a
    /// device has flooded the record, `needed` goes first and then whatever came earliest: a
    /// removal of whoever did it must always fit. None if even `needed` doesn't.
    pub fn heads(&self, needed: impl IntoIterator<Item = usize>, places: impl IntoIterator<Item = usize>) -> Option<BTreeSet<ChangeId>> {
        let needed: BTreeSet<_> = needed.into_iter().collect();
        let place = |id: &ChangeId| self.place(id).expect("a change in the graph");
        let all = self.newest(needed.iter().copied().chain(places).collect::<BTreeSet<_>>());
        if all.len() <= MOST_HEADS {
            return Some(all);
        }
        let first: BTreeSet<_> = self.newest(needed).iter().map(place).collect();
        let rest: BTreeSet<_> = all.iter().map(place).filter(|place| !first.contains(place)).collect();
        (first.len() <= MOST_HEADS).then(|| self.newest(first.into_iter().chain(rest).take(MOST_HEADS)))
    }

    /// The newest of `places`: those no other of them follows.
    pub fn newest(&self, places: impl IntoIterator<Item = usize>) -> BTreeSet<ChangeId> {
        let places: Vec<_> = places.into_iter().collect();
        let mut followed = Places::default();
        for place in &places {
            followed.add_all(&self.nodes[*place].past);
        }
        places.into_iter().filter(|place| !followed.contains(*place)).map(|place| self.nodes[place].id.clone()).collect()
    }
}
