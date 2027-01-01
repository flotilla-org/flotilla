//! The refs given out: which node of which surface each names, and what it was when last read.
//! Each surface has a table and a bound of its own. Refs are numbered across all of them, so one
//! given for a window never names anything in another.
use std::collections::HashMap;

use porthole_core::{SurfaceId, element::ElementRef};
use xa11y_core::{Element, NodeIdentity};

struct Held {
    element: Element,
    node: NodeIdentity,
    used: u64,
}

/// One surface's refs. A node keeps its ref for as long as the table holds it, whatever reads it
/// again.
struct Table {
    window: Element,
    held: HashMap<ElementRef, Held>,
    by_node: HashMap<NodeIdentity, ElementRef>,
}

pub(crate) struct Refs {
    /// The most one surface holds.
    capacity: usize,
    last: u64,
    clock: u64,
    tables: HashMap<SurfaceId, Table>,
}

pub(crate) enum Lookup {
    Held(Box<Element>),
    /// Given out once, and dropped since for room.
    Evicted,
    Unknown,
}

impl Refs {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            last: 0,
            clock: 0,
            tables: HashMap::new(),
        }
    }

    pub(crate) fn knows(&self, surface: &SurfaceId) -> bool {
        self.tables.contains_key(surface)
    }

    pub(crate) fn windows(&self) -> Vec<(SurfaceId, Element)> {
        self.tables
            .iter()
            .map(|(surface, table)| (surface.clone(), table.window.clone()))
            .collect()
    }

    pub(crate) fn open(&mut self, surface: &SurfaceId, window: Element) {
        self.tables.entry(surface.clone()).or_insert_with(|| Table {
            window,
            held: HashMap::new(),
            by_node: HashMap::new(),
        });
    }

    pub(crate) fn close(&mut self, surface: &SurfaceId) {
        self.tables.remove(surface);
    }

    /// The refs of `found`'s nodes, each element kept as the latest reading of its node. One whose
    /// node can't be identified has none. The refs longest unused go once all are in, so a read
    /// evicts its own only when it is over the capacity by itself.
    pub(crate) fn give(&mut self, surface: &SurfaceId, found: impl IntoIterator<Item = Element>) -> Vec<xa11y_core::Result<ElementRef>> {
        let Some(table) = self.tables.get_mut(surface) else {
            return Vec::new();
        };
        let mut given = Vec::new();
        for element in found {
            self.clock += 1;
            let used = self.clock;
            given.push(element.identity().map(|node| {
                let reference = *table.by_node.entry(node.clone()).or_insert_with(|| {
                    self.last += 1;
                    ElementRef(self.last)
                });
                table.held.insert(reference, Held { element, node, used });
                reference
            }));
        }
        table.trim(self.capacity);
        given
    }

    pub(crate) fn find(&mut self, surface: &SurfaceId, reference: ElementRef) -> Lookup {
        self.clock += 1;
        if let Some(held) = self.tables.get_mut(surface).and_then(|table| table.held.get_mut(&reference)) {
            held.used = self.clock;
            return Lookup::Held(Box::new(held.element.clone()));
        }
        let anothers = self.tables.values().any(|table| table.held.contains_key(&reference));
        if !anothers && (1..=self.last).contains(&reference.0) {
            Lookup::Evicted
        } else {
            Lookup::Unknown
        }
    }
}

impl Table {
    fn trim(&mut self, capacity: usize) {
        let excess = self.held.len().saturating_sub(capacity);
        if excess == 0 {
            return;
        }
        let mut oldest: Vec<_> = self.held.iter().map(|(&reference, held)| (held.used, reference)).collect();
        oldest.sort_unstable();
        for (_, reference) in oldest.into_iter().take(excess) {
            if let Some(held) = self.held.remove(&reference) {
                self.by_node.remove(&held.node);
            }
        }
    }
}
