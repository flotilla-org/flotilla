//! The order a revision's documents are applied in.

use std::collections::BTreeSet;

/// Orders documents `0..requires.len()` so that each follows those `requires` lists for it, and
/// otherwise by number. Those that no order satisfies come last, by number.
pub(crate) fn apply_order(requires: Vec<BTreeSet<usize>>) -> Vec<usize> {
    let mut required_by = vec![Vec::new(); requires.len()];
    for (document, requires) in requires.iter().enumerate() {
        for required in requires {
            required_by[*required].push(document);
        }
    }
    let mut waits = requires;
    let mut ready: BTreeSet<_> = (0..waits.len()).filter(|document| waits[*document].is_empty()).collect();
    let mut order = Vec::with_capacity(waits.len());
    while let Some(document) = ready.pop_first() {
        order.push(document);
        for next in &required_by[document] {
            waits[*next].remove(&document);
            if waits[*next].is_empty() {
                ready.insert(*next);
            }
        }
    }
    order.extend((0..waits.len()).filter(|document| !waits[*document].is_empty()));
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_follow_those_they_require_and_otherwise_keep_their_order() {
        let order = |requires: &[&[usize]]| apply_order(requires.iter().map(|required| required.iter().copied().collect()).collect());
        assert_eq!(order(&[&[2], &[], &[1], &[]]), [1, 2, 0, 3]);
        // 1 and 2 require each other, 0 requires one of them and 3 itself.
        assert_eq!(order(&[&[1], &[2], &[1], &[3], &[]]), [4, 0, 1, 2, 3]);
    }
}
