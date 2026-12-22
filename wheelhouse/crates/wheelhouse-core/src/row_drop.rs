//! Where a dropped row lands in its sibling run, as the insertion line
//! showed it (drag-model.md, drop table: "a row over its sibling run:
//! reorder"; "a ghost or workspace over a group: move there").

use serde::{Deserialize, Serialize};

use crate::EntityRef;

/// Where in its run a row was dropped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "place", rename_all = "kebab-case")]
pub enum RowPlace {
    /// Next to a sibling: before it, or after it.
    Beside { anchor: EntityRef, after: bool },
    /// At an index among the run, counting the row itself where it is, as
    /// the insertion line does; past the end is last.
    At { index: usize },
}

/// The run's new order with `row` placed: every other sibling keeps its
/// order. A row beside an anchor that isn't in the run goes last.
pub fn place(run: &[EntityRef], row: &EntityRef, place: &RowPlace) -> Vec<EntityRef> {
    let mut order: Vec<EntityRef> = Vec::with_capacity(run.len() + 1);
    let mut index = match place {
        RowPlace::At { index } => *index,
        RowPlace::Beside { .. } => usize::MAX,
    };
    for (k, sibling) in run.iter().enumerate() {
        if sibling == row {
            if k < index {
                index -= 1;
            }
            continue;
        }
        if let RowPlace::Beside { anchor, after } = place {
            if sibling == anchor {
                index = order.len() + usize::from(*after);
            }
        }
        order.push(sibling.clone());
    }
    order.insert(index.min(order.len()), row.clone());
    order
}

#[cfg(test)]
mod tests;
