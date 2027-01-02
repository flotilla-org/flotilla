//! The order a revision's documents are applied in.

use std::collections::BTreeSet;

/// A document's place in the order.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Placed {
    pub document: usize,
    /// The others that require it and that it requires, itself or through more documents: none of
    /// them can come first.
    pub circle: Vec<usize>,
}

/// Orders documents `0..requires.len()` so that each follows those `requires` lists for it, and
/// otherwise by number. One that requires only itself is in no circle.
pub(crate) fn apply_order(requires: Vec<BTreeSet<usize>>) -> Vec<Placed> {
    let mut required_by = vec![Vec::new(); requires.len()];
    let mut waits = requires;
    for (document, waits) in waits.iter_mut().enumerate() {
        waits.remove(&document);
        for required in waits.iter() {
            required_by[*required].push(document);
        }
    }
    let mut ready: BTreeSet<_> = (0..waits.len()).filter(|document| waits[*document].is_empty()).collect();
    let mut circles = vec![Vec::new(); waits.len()];
    let mut order = Vec::with_capacity(waits.len());
    loop {
        while let Some(document) = ready.pop_first() {
            order.push(Placed { document, circle: std::mem::take(&mut circles[document]) });
            for next in &required_by[document] {
                if waits[*next].remove(&document) && waits[*next].is_empty() {
                    ready.insert(*next);
                }
            }
        }
        // What still waits is in a circle or waits for one.
        let reached: Vec<_> = (0..waits.len()).map(|document| reached(&waits, document)).collect();
        for document in (0..waits.len()).filter(|document| reached[*document].contains(document)) {
            circles[document] =
                reached[document].iter().copied().filter(|other| *other != document && reached[*other].contains(&document)).collect();
            ready.insert(document);
        }
        if ready.is_empty() {
            return order;
        }
        for document in &ready {
            waits[*document].clear();
        }
    }
}

/// Every document `from` waits for, directly or through others.
fn reached(waits: &[BTreeSet<usize>], from: usize) -> BTreeSet<usize> {
    let mut reached = BTreeSet::new();
    let mut pending = vec![from];
    while let Some(document) = pending.pop() {
        pending.extend(waits[document].iter().copied().filter(|next| reached.insert(*next)));
    }
    reached
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(requires: &[&[usize]]) -> Vec<(usize, Vec<usize>)> {
        let placed = apply_order(requires.iter().map(|required| required.iter().copied().collect()).collect());
        placed.into_iter().map(|placed| (placed.document, placed.circle)).collect()
    }

    // A status shows that each of a circle is refused; only the order shows what a circle leaves
    // alone: one that waits for two circles, or for itself, is in neither.
    #[test]
    fn only_the_documents_of_a_circle_are_in_it() {
        assert_eq!(order(&[&[2], &[], &[1]]), [(1, vec![]), (2, vec![]), (0, vec![])]);
        let circles = order(&[&[1, 3], &[2], &[1], &[4], &[5], &[3], &[6]]);
        let expected = [(6, vec![]), (1, vec![2]), (2, vec![1]), (3, vec![4, 5]), (0, vec![]), (4, vec![3, 5]), (5, vec![3, 4])];
        assert_eq!(circles, expected);
    }
}
