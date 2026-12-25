//! A Window as a frontend with retained elements draws it (a browser's page,
//! a phone's views): nested, and saying which elements it already has.
use std::collections::HashMap;

use super::tree::{Key, Kind, NodeId, Part, Tree};
use super::view::{View, Window};

/// An element to have on screen. They come in pre-order, `depth` deep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub key: Key,
    pub id: NodeId,
    pub depth: u32,
    /// A Container whose header row the Window holds, and its footer: one it
    /// only passes through has neither.
    pub head: bool,
    pub foot: bool,
    /// A Block outside the Window that an end of the selection is in, or a
    /// Container of one: a browser drops a selection whose ends go. It takes
    /// no room.
    pub held: bool,
    pub collapsed: bool,
    /// The frontend hasn't drawn it, or not as it is now.
    pub fresh: bool,
}

/// What a frontend has drawn: the version and collapsed state of each
/// element.
#[derive(Debug, Default)]
pub struct Drawing {
    drawn: HashMap<Key, (u64, bool)>,
    next: HashMap<Key, (u64, bool)>,
    rows: Vec<(usize, bool)>,
    open: Vec<(NodeId, usize)>,
}

impl Drawing {
    /// The elements for `window`, into `out`; the frontend drops every other
    /// it has.
    pub fn place(&mut self, doc: &Tree, view: &View, window: &Window, out: &mut Vec<Placed>) {
        self.rows.clear();
        self.rows.extend(window.entries.iter().map(|e| (e.entry, false)));
        let ends = view.selection().map(|s| [s.anchor.key, s.focus.key]);
        for key in ends.into_iter().flatten() {
            let Some(entry) = doc.entry_of(key, Part::Block).filter(|&entry| !view.heights().get(entry).hidden()) else { continue };
            if let Err(at) = self.rows.binary_search_by_key(&entry, |r| r.0) {
                self.rows.insert(at, (entry, true));
            }
        }
        out.clear();
        self.open.clear();
        self.next.clear();
        for &(entry, held) in &self.rows {
            let row = doc.entries()[entry];
            let node = row.node;
            if row.part == Part::Footer && self.open.last().is_some_and(|o| o.0 == node) {
                let at = self.open.pop().expect("the footer's Container is open").1;
                out[at].foot = true;
                continue;
            }
            // From the outermost Container down to the row's own node.
            let mut path = vec![node];
            while let Some(parent) = doc.parent(path[path.len() - 1]).filter(|&p| doc.kind(p) != Kind::Root) {
                path.push(parent);
            }
            path.reverse();
            let shared = path.iter().zip(&self.open).take_while(|(id, open)| **id == open.0).count();
            self.open.truncate(shared);
            for (depth, &id) in path.iter().enumerate().skip(shared) {
                let key = doc.key(id);
                let state = (doc.version(id), view.is_collapsed(key));
                self.open.push((id, out.len()));
                self.next.insert(key, state);
                out.push(Placed {
                    key,
                    id,
                    depth: depth as u32,
                    head: false,
                    foot: false,
                    held: true,
                    collapsed: state.1,
                    fresh: self.drawn.get(&key) != Some(&state),
                });
            }
            let at = self.open.last().expect("the row's node is open").1;
            out[at].head |= row.part == Part::Header;
            out[at].foot |= row.part == Part::Footer;
            if !held {
                self.open.iter().for_each(|o| out[o.1].held = false);
            }
            if row.part != Part::Header {
                self.open.pop();
            }
        }
        std::mem::swap(&mut self.drawn, &mut self.next);
    }
}
