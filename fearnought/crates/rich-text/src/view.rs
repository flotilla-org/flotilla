//! A subscriber's View state (#541). Heights are `f32` in the frontend's
//! units, distances `f64`.
use std::collections::{HashMap, HashSet};

use super::conversation::run_key;
use super::find::Find;
use super::heights::{Entry as Row, HeightIndex};
use super::select::Selection;
use super::tree::{Detail, Entry, EntryEdit, Key, Kind, NodeId, Part, SectionKind, ToolStatus, Tree};

/// For estimates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub width: f32,
    pub line_height: f32,
    /// About how many characters fit on a line at that width.
    pub chars_per_line: f32,
}

impl Default for Metrics {
    fn default() -> Self {
        Metrics { width: 0.0, line_height: 1.0, chars_per_line: 80.0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Position {
    /// `byte` is where the anchored line starts.
    Text { byte: u32, line_offset: f32 },
    /// Of an Embed's height, or a Container row's.
    Fraction(f32),
}

/// The scroll position is worked out from it, so heights changing above it
/// never move what is shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    pub key: Key,
    pub part: Part,
    pub position: Position,
    /// How far below the viewport's top the anchor point sits.
    pub viewport_offset: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowEntry {
    pub entry: usize,
    pub key: Key,
    pub part: Part,
    pub top: f64,
    pub height: f32,
    pub measured: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub top: f64,
    pub viewport: f64,
    pub total: f64,
    pub at_end: bool,
    /// Items after the last one there was when follow-tail broke: the
    /// "↓ N new" count, 0 while following.
    pub new: u32,
    pub entries: Vec<WindowEntry>,
}

/// Fractions of the document's height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thumb {
    pub start: f64,
    pub size: f64,
    pub estimated: f64,
}

/// On each side, as a share of the viewport.
pub const OVERSCAN: f64 = 0.5;

/// How many times [`View::place`] measures the Window before it stops:
/// each pass's heights can bring other entries into it.
const PLACE_PASSES: usize = 8;

/// A measured height within this of the one held is the same.
const SAME_HEIGHT: f32 = 0.25;

/// A line of a Block as the frontend laid it out: the byte it starts at,
/// and its top from the Block's top.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub start: u32,
    pub top: f32,
}

/// What [`View::place`] asks the frontend, which lays the Blocks out.
pub trait Measure {
    /// The heights of `window`'s entries at the current width, in order,
    /// into `heights`, which comes as long as the entries; a non-finite one
    /// (an entry the frontend can't lay out) leaves its entry as it is.
    fn heights(&mut self, view: &View, window: &Window, heights: &mut [f32]);
    /// The Block's lines in order, and a stamp that changes whenever the
    /// Block is laid out anew; `None` while it has none.
    fn lines(&mut self, key: Key) -> Option<(u64, &[Line])>;
}

/// The last line in `lines` starting at or before `byte`, or the first.
fn line_for_byte(lines: &[Line], byte: u32) -> Line {
    lines.iter().rev().find(|l| l.start <= byte).copied().unwrap_or(lines[0])
}

/// The last line in `lines` whose top is at or above `depth`, or the first.
fn line_at_depth(lines: &[Line], depth: f32) -> Line {
    lines.iter().rev().find(|l| l.top <= depth).copied().unwrap_or(lines[0])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Was {
    pub key: Key,
    pub part: Part,
    pub version: u64,
}

pub(crate) fn was(doc: &Tree) -> Vec<Was> {
    doc.entries().iter().map(|e| Was { key: doc.key(e.node), part: e.part, version: doc.version(e.node) }).collect()
}

pub(crate) struct AnchorWas {
    hash: u64,
    entry: usize,
}

#[derive(Debug)]
pub struct View {
    pub(crate) heights: HeightIndex,
    metrics: Metrics,
    /// Width tags by width's bits; tag 0 is "never measured".
    tags: HashMap<u32, u16>,
    tag: u16,
    viewport: f64,
    anchor: Option<Anchor>,
    /// The anchored line's top within its entry, as last known.
    line_top: f32,
    at_end: bool,
    /// The last item when follow-tail broke (or the View opened); None if
    /// there was none, so every item is new.
    seen: Option<(Key, Part)>,
    collapsed: HashSet<Key>,
    /// Containers fold as they come ([`View::fold_as_they_come`]).
    folding: bool,
    /// Those folded so, and those opened for an answer: each only once, so a
    /// later toggle holds.
    folded: HashSet<Key>,
    asked: HashSet<Key>,
    pub(crate) selection: Option<Selection>,
    pub(crate) find: Option<Find>,
    /// The anchor's key and byte as the last [`View::place`] left it, and
    /// the stamp of its Block's layout then: a new stamp for the same
    /// anchor is the Block laid out anew.
    held: Option<(Key, u32)>,
    held_stamp: u64,
    /// [`View::place`]'s heights, kept for the buffer.
    measured: Vec<f32>,
}

pub(crate) fn estimate(doc: &Tree, entry: Entry, metrics: &Metrics) -> f32 {
    let line = metrics.line_height;
    // A conversation's items have about a line of space above them, half that
    // between two of one speaker's, as a call's header row mostly is. Other
    // Containers' headers and all footers are mostly nothing.
    match (entry.part, doc.kind(entry.node)) {
        (Part::Header, Kind::Section | Kind::ToolRun) => return 1.5 * line,
        (Part::Header, Kind::Turn) => return line,
        (Part::Header | Part::Footer, _) => return 0.0,
        (Part::Block, _) => {}
    }
    match doc.kind(entry.node) {
        Kind::Rule => line,
        Kind::Embed => match doc.detail(entry.node) {
            Detail::Embed { table: Some(table), .. } => table.rows.len() as f32 * line,
            Detail::Embed { surface: Some(items), .. } => items.len() as f32 * line,
            _ => 4.0 * line,
        },
        _ => {
            let per_line = metrics.chars_per_line.max(1.0);
            let lines: f32 = doc.text(entry.node).split('\n').map(|l| (l.len() as f32 / per_line).ceil().max(1.0)).sum();
            lines * line
        }
    }
}

/// What "N new" counts: a Turn, a Section, or anything else at the top
/// level but a Tool Run, whose calls count instead.
fn is_item(doc: &Tree, entry: Entry) -> bool {
    let kind = doc.kind(entry.node);
    let top = doc.parent(entry.node) == doc.root();
    match entry.part {
        Part::Header => matches!(kind, Kind::Turn | Kind::Section) || (top && kind != Kind::ToolRun),
        Part::Block => top,
        Part::Footer => false,
    }
}

fn last_item(doc: &Tree) -> Option<(Key, Part)> {
    doc.entries().iter().rev().find(|&&e| is_item(doc, e)).map(|e| (doc.key(e.node), e.part))
}

impl View {
    pub(crate) fn new(doc: &Tree) -> View {
        let mut view = View {
            heights: HeightIndex::default(),
            metrics: Metrics::default(),
            tags: HashMap::new(),
            tag: 0,
            viewport: 0.0,
            anchor: None,
            line_top: 0.0,
            at_end: false,
            seen: last_item(doc),
            collapsed: HashSet::new(),
            folding: false,
            folded: HashSet::new(),
            asked: HashSet::new(),
            selection: None,
            find: None,
            held: None,
            held_stamp: 0,
            measured: Vec::new(),
        };
        let rows: Vec<Row> = doc.entries().iter().map(|&e| Row::estimated(estimate(doc, e, &view.metrics), 0)).collect();
        view.heights.insert(0, &rows);
        view
    }

    pub fn metrics(&self) -> Metrics {
        self.metrics
    }

    pub fn viewport(&self) -> f64 {
        self.viewport
    }

    pub fn at_end(&self) -> bool {
        self.at_end
    }

    pub fn anchor(&self) -> Option<Anchor> {
        self.anchor
    }

    pub fn heights(&self) -> &HeightIndex {
        &self.heights
    }

    pub fn is_collapsed(&self, key: Key) -> bool {
        self.collapsed.contains(&key)
    }

    fn tag_for(&mut self, width: f32) -> u16 {
        if let Some(&tag) = self.tags.get(&width.to_bits()) {
            return tag;
        }
        if self.tags.len() == usize::from(u16::MAX) {
            // The tags will be reused, so no row may keep one.
            self.tags.clear();
            self.heights.update_all(|_, row| Row::estimated(row.height, 0).with_hidden(row.hidden()));
        }
        let tag = self.tags.len() as u16 + 1;
        self.tags.insert(width.to_bits(), tag);
        tag
    }

    /// A collapsed Container keeps its header row.
    fn hidden(&self, doc: &Tree, entry: Entry) -> bool {
        if self.collapsed.is_empty() {
            return false;
        }
        if entry.part == Part::Footer && self.collapsed.contains(&doc.key(entry.node)) {
            return true;
        }
        let mut at = doc.parent(entry.node);
        while let Some(id) = at {
            if self.collapsed.contains(&doc.key(id)) {
                return true;
            }
            at = doc.parent(id);
        }
        false
    }

    fn row(&self, doc: &Tree, entry: Entry) -> Row {
        Row::estimated(estimate(doc, entry, &self.metrics), 0).with_hidden(self.hidden(doc, entry))
    }

    /// Entries before and after the changed run keep their heights (a
    /// changed Block's becomes an estimate), and the run is replaced.
    pub(crate) fn sync(&mut self, doc: &Tree, before: &[Was], anchor: Option<AnchorWas>) {
        self.collapsed.retain(|&key| doc.get(key).is_some_and(|id| !doc.kind(id).is_block()));
        let after = doc.entries();
        let same = |w: &Was, e: &Entry| w.key == doc.key(e.node) && w.part == e.part;
        let mut prefix = 0;
        while prefix < before.len() && prefix < after.len() && same(&before[prefix], &after[prefix]) {
            prefix += 1;
        }
        let mut suffix = 0;
        while suffix < before.len() - prefix
            && suffix < after.len() - prefix
            && same(&before[before.len() - 1 - suffix], &after[after.len() - 1 - suffix])
        {
            suffix += 1;
        }
        let kept = (0..prefix).map(|i| (i, i)).chain((0..suffix).map(|i| (before.len() - 1 - i, after.len() - 1 - i)));
        for (old, new) in kept {
            if before[old].version != doc.version(after[new].node) {
                let row = self.heights.get(old);
                self.heights.set(old, row.stale());
            }
        }
        self.heights.remove(prefix..before.len() - suffix);
        let rows: Vec<Row> = after[prefix..after.len() - suffix].iter().map(|&e| self.row(doc, e)).collect();
        self.heights.insert(prefix, &rows);
        debug_assert_eq!(self.heights.len(), after.len());
        self.restore_anchor(doc, anchor);
        if let Some(selection) = &mut self.selection {
            selection.clamp(doc, before);
        }
        if let Some(find) = &mut self.find {
            find.restart();
        }
    }

    /// One splice's entries, as it left the tree.
    pub(crate) fn apply_edit(&mut self, doc: &Tree, edit: &EntryEdit) {
        let opened = if self.folding {
            let new = edit.at..edit.at + edit.inserted;
            self.fold(doc, new.chain(edit.stale.iter().copied()).map(|i| doc.entries()[i]).filter(|e| e.part == Part::Header))
        } else {
            vec![]
        };
        self.heights.remove(edit.at..edit.at + edit.removed);
        let rows: Vec<Row> = doc.entries()[edit.at..edit.at + edit.inserted].iter().map(|&e| self.row(doc, e)).collect();
        self.heights.insert(edit.at, &rows);
        for &i in &edit.stale {
            let row = self.heights.get(i);
            self.heights.set(i, row.stale());
        }
        debug_assert_eq!(self.heights.len(), doc.entries().len());
        opened.into_iter().for_each(|id| self.rehide(doc, id));
        if let Some(find) = &mut self.find {
            find.edited(doc, edit);
        }
        if let Some(selection) = &mut self.selection {
            if !selection.clamp(doc, &edit.was) {
                self.selection = None;
            }
        }
    }

    /// After a batch of a conversation's edits. Its items' keys come from
    /// their ids, so an anchor whose key is still there stays on it, even if
    /// its content changed and another item now looks as it did.
    pub(crate) fn settle(&mut self, doc: &Tree, anchor: Option<AnchorWas>) {
        self.collapsed.retain(|&key| doc.get(key).is_some_and(|id| !doc.kind(id).is_block()));
        if !self.anchor.is_some_and(|a| doc.entry_of(a.key, a.part).is_some()) {
            self.restore_anchor(doc, anchor);
        }
    }

    /// Where the anchor was, for after the edit. An anchor the end held
    /// back, so it shows elsewhere than it says, first moves to where it
    /// shows: growth keeps what is shown, not what the anchor said.
    pub(crate) fn before_edit(&mut self, doc: &Tree) -> Option<AnchorWas> {
        if let Some(wanted) = self.anchor_top(doc) {
            let shown = wanted.clamp(0.0, self.max_top());
            if let Some(anchor) = &mut self.anchor {
                anchor.viewport_offset += wanted - shown;
            }
        }
        let anchor = self.anchor?;
        let id = doc.get(anchor.key)?;
        Some(AnchorWas { hash: doc.node(id).hash, entry: doc.entry_of(anchor.key, anchor.part)? })
    }

    /// Keys are parent plus ordinal, so an edit above the anchor can give its
    /// key to another Block: find the anchored Block by its content hash,
    /// the nearest one if several Blocks are the same.
    fn restore_anchor(&mut self, doc: &Tree, was: Option<AnchorWas>) {
        let (Some(anchor), Some(was)) = (self.anchor.as_mut(), was) else { return };
        if doc.get(anchor.key).is_some_and(|id| doc.node(id).hash == was.hash) {
            return;
        }
        let entries = doc.entries();
        let matches = |i: usize| entries[i].part == anchor.part && doc.node(entries[i].node).hash == was.hash;
        let found = (0..entries.len().max(was.entry + 1))
            .flat_map(|d| [was.entry.checked_sub(d), Some(was.entry + d)])
            .flatten()
            .find(|&i| i < entries.len() && matches(i));
        match found {
            Some(i) => anchor.key = doc.key(entries[i].node),
            None if entries.is_empty() => self.anchor = None,
            None => {
                let i = was.entry.min(entries.len() - 1);
                anchor.key = doc.key(entries[i].node);
                anchor.part = entries[i].part;
                if let Position::Text { byte, .. } = &mut anchor.position {
                    *byte = (*byte).min(doc.text(entries[i].node).len() as u32);
                }
            }
        }
    }

    fn unfollow(&mut self, doc: &Tree) {
        if self.at_end {
            self.at_end = false;
            self.seen = last_item(doc);
        }
    }

    /// Only the entries after the last one seen are scanned, so the cost is
    /// what grew.
    fn new_items(&self, doc: &Tree) -> u32 {
        if self.at_end {
            return 0;
        }
        let after = match self.seen {
            None => 0,
            Some((key, part)) => match doc.entry_of(key, part) {
                Some(i) => i + 1,
                None => return 0,
            },
        };
        doc.entries()[after..].iter().filter(|&&e| is_item(doc, e)).count() as u32
    }

    fn max_top(&self) -> f64 {
        (self.heights.total() - self.viewport).max(0.0)
    }

    fn anchor_depth(&self, entry: usize, anchor: &Anchor) -> f64 {
        let size = self.heights.get(entry).size();
        let depth = match anchor.position {
            Position::Text { line_offset, .. } => f64::from(self.line_top) + f64::from(line_offset),
            Position::Fraction(f) => f64::from(f) * size,
        };
        depth.clamp(0.0, size)
    }

    /// Where the anchor puts the viewport's top, before clamping; None while
    /// following or with no anchor.
    fn anchor_top(&self, doc: &Tree) -> Option<f64> {
        if self.at_end {
            return None;
        }
        let anchor = self.anchor.as_ref()?;
        let entry = doc.entry_of(anchor.key, anchor.part)?;
        Some(self.heights.offset_of(entry) + self.anchor_depth(entry, anchor) - anchor.viewport_offset)
    }

    pub fn top(&self, doc: &Tree) -> f64 {
        if self.at_end {
            return self.max_top();
        }
        self.anchor_top(doc).map_or(0.0, |top| top.clamp(0.0, self.max_top()))
    }

    fn anchor_at(&mut self, doc: &Tree, top: f64) {
        let Some((entry, depth)) = self.heights.entry_at(top).or_else(|| self.last_visible()) else {
            self.anchor = None;
            return;
        };
        let e = doc.entries()[entry];
        let size = self.heights.get(entry).size();
        let text_block = e.part == Part::Block && doc.kind(e.node) != Kind::Embed;
        let position = if text_block {
            let text = doc.text(e.node);
            let mut byte = if size > 0.0 { ((depth / size) * text.len() as f64) as usize } else { 0 }.min(text.len());
            while !text.is_char_boundary(byte) {
                byte -= 1;
            }
            self.line_top = depth as f32;
            Position::Text { byte: byte as u32, line_offset: 0.0 }
        } else {
            Position::Fraction(if size > 0.0 { (depth / size) as f32 } else { 0.0 })
        };
        self.anchor = Some(Anchor { key: doc.key(e.node), part: e.part, position, viewport_offset: 0.0 });
    }

    fn last_visible(&self) -> Option<(usize, f64)> {
        let total = self.heights.total();
        if total <= 0.0 {
            return None;
        }
        self.heights.entry_at(total - f64::EPSILON * total.max(1.0)).map(|(i, _)| (i, f64::from(self.heights.get(i).height)))
    }

    pub fn set_viewport(&mut self, height: f64) {
        self.viewport = height.max(0.0);
    }

    /// Scrolling up breaks follow-tail, and reaching the bottom re-arms it.
    /// A scroll up that can't move, with everything in view, keeps following.
    pub fn scroll_by(&mut self, doc: &Tree, delta: f64) {
        let top = self.top(doc);
        let next = (top + delta).clamp(0.0, self.max_top());
        if delta < 0.0 && next < top {
            self.unfollow(doc);
        }
        self.anchor_at(doc, next);
        if delta > 0.0 && self.max_top() - next <= f64::from(self.metrics.line_height) / 2.0 {
            self.at_end = true;
        }
    }

    /// Breaks follow-tail.
    pub fn scroll_to(&mut self, doc: &Tree, anchor: Anchor) -> Result<(), String> {
        let entry = doc.entry_of(anchor.key, anchor.part).ok_or("no such entry")?;
        self.unfollow(doc);
        self.anchor = Some(anchor);
        if let Position::Text { byte, .. } = anchor.position {
            let e = doc.entries()[entry];
            let len = doc.text(e.node).len().max(1) as f32;
            self.line_top = (byte as f32 / len).min(1.0) * self.heights.get(entry).height;
        }
        Ok(())
    }

    pub fn scroll_to_end(&mut self) {
        self.at_end = true;
    }

    /// The frontend found where the viewport's top falls in the anchor's
    /// Block: in the line starting at `byte`, whose top is `line_top` into
    /// the Block. Nothing moves.
    pub fn set_anchor_text(&mut self, byte: u32, line_top: f32) {
        let Some(anchor) = &mut self.anchor else { return };
        let Position::Text { byte: b, line_offset } = &mut anchor.position else { return };
        let depth = self.line_top + *line_offset;
        *b = byte;
        *line_offset = depth - line_top;
        self.line_top = line_top;
    }

    /// The anchor's Block was laid out again, and its anchored line's top
    /// is now `line_top` into it: keep that line where it was.
    pub fn relayout_anchor(&mut self, line_top: f32) {
        self.line_top = line_top;
    }

    /// On a width change every measured height becomes an estimate, scaled
    /// by the width ratio; its width tag says which width it was measured at.
    pub fn set_metrics(&mut self, doc: &Tree, metrics: Metrics) {
        let old = self.metrics;
        self.metrics = metrics;
        self.tag = self.tag_for(metrics.width);
        let scale = if old.width > 0.0 && metrics.width > 0.0 { old.width / metrics.width } else { 1.0 };
        let (entries, tag) = (doc.entries(), self.tag);
        self.heights.update_all(|i, row| {
            let next = if row.width == 0 {
                Row::estimated(estimate(doc, entries[i], &metrics), 0)
            } else if old.width != metrics.width {
                let mut scaled = row.stale();
                scaled.height *= scale;
                if scaled.width == tag {
                    // Back at the width it was measured at.
                    scaled = Row::measured(scaled.height, scaled.width);
                }
                scaled
            } else {
                row
            };
            next.with_hidden(row.hidden())
        });
        if old.width != metrics.width {
            self.line_top *= scale;
        }
    }

    /// A height measured at another width than the current one is kept as a
    /// scaled estimate.
    pub fn set_height(&mut self, doc: &Tree, key: Key, part: Part, height: f32, width: f32) -> Result<(), String> {
        let entry = doc.entry_of(key, part).ok_or("no such entry")?;
        let tag = self.tag_for(width);
        let old = self.heights.get(entry);
        let row = if width == self.metrics.width {
            Row::measured(height, tag)
        } else {
            let scale = if self.metrics.width > 0.0 { width / self.metrics.width } else { 1.0 };
            Row::estimated(height * scale, tag)
        };
        if self.anchor.is_some_and(|a| a.key == key && a.part == part) && old.height > 0.0 {
            // Until the frontend says where the anchored line went.
            self.line_top *= row.height / old.height;
        }
        self.heights.set(entry, row.with_hidden(old.hidden()));
        Ok(())
    }

    /// A collapsed Container's rows after its header count as zero.
    /// Expanding one in view turns follow-tail off and anchors on it.
    pub fn set_collapsed(&mut self, doc: &Tree, key: Key, collapsed: bool) -> Result<(), String> {
        let id = doc.get(key).ok_or("no such node")?;
        if doc.kind(id).is_block() || doc.parent(id).is_none() {
            return Err("only a Container below the root collapses".into());
        }
        let changed = if collapsed { self.collapsed.insert(key) } else { self.collapsed.remove(&key) };
        if !changed {
            return Ok(());
        }
        let header = doc.entry_of(key, Part::Header).ok_or("no such entry")?;
        let top = self.top(doc);
        let at = self.heights.offset_of(header);
        let in_view = at >= top && at < top + self.viewport;
        self.rehide(doc, id);
        if !collapsed && in_view {
            self.unfollow(doc);
            let anchor = Anchor { key, part: Part::Header, position: Position::Fraction(0.0), viewport_offset: at - top };
            self.anchor = Some(anchor);
        }
        Ok(())
    }

    /// Tool calls, Tool Runs, reasoning, subagents, notices and commands come
    /// collapsed from now on, those here included. One waiting on an answer
    /// opens, with what holds it, since the choices are inside it. An older
    /// call read before a run gives it a new key: it stays as it was, but
    /// opens if a call in it waits.
    pub fn fold_as_they_come(&mut self, doc: &Tree) {
        self.folding = true;
        self.fold(doc, doc.entries().iter().copied().filter(|e| e.part == Part::Header));
        for (i, &entry) in doc.entries().iter().enumerate() {
            let hidden = self.hidden(doc, entry);
            self.heights.set(i, self.heights.get(i).with_hidden(hidden));
        }
    }

    /// Returns the Containers it opened that may have rows to show again.
    fn fold(&mut self, doc: &Tree, headers: impl Iterator<Item = Entry>) -> Vec<NodeId> {
        let mut opened = vec![];
        let mut waiting = vec![];
        let mut new = HashSet::new();
        for Entry { node, .. } in headers {
            let (folds, waits) = match doc.detail(node) {
                Detail::ToolRun(_) => (true, false),
                Detail::Section { section, status, .. } => (*section != SectionKind::Message, *status == ToolStatus::Waiting),
                _ => continue,
            };
            let key = doc.key(node);
            if folds && self.folded.insert(key) {
                new.insert(key);
                if !self.ran_open(doc, node) {
                    self.collapsed.insert(key);
                }
            }
            if waits {
                waiting.push((node, self.asked.insert(key)));
            }
        }
        for (node, asks) in waiting {
            let mut at = Some(node);
            while let Some(id) = at {
                let key = doc.key(id);
                if (asks || (id != node && new.contains(&key))) && self.collapsed.remove(&key) {
                    opened.push(id);
                }
                at = doc.parent(id);
            }
        }
        opened
    }

    /// Whether the new Tool Run `node` was open under the key an earlier
    /// first call gave it.
    fn ran_open(&mut self, doc: &Tree, node: NodeId) -> bool {
        if !matches!(doc.detail(node), Detail::ToolRun(_)) {
            return false;
        }
        let was = doc.children(node).skip(1).map(|call| run_key(doc.key(call))).find(|run| self.folded.remove(run));
        was.is_some_and(|run| !self.collapsed.remove(&run))
    }

    fn rehide(&mut self, doc: &Tree, id: NodeId) {
        let (first, end) = doc.entry_range(id);
        for i in first..end {
            let e = doc.entries()[i];
            let row = self.heights.get(i);
            let hidden = self.hidden(doc, e);
            if row.hidden() != hidden {
                self.heights.set(i, row.with_hidden(hidden));
            }
        }
    }

    pub(crate) fn expand_around(&mut self, doc: &Tree, key: Key) {
        let Some(mut id) = doc.get(key) else { return };
        let mut outermost = None;
        while let Some(parent) = doc.parent(id) {
            if self.collapsed.remove(&doc.key(parent)) {
                outermost = Some(parent);
            }
            id = parent;
        }
        if let Some(outer) = outermost {
            self.rehide(doc, outer);
        }
    }

    /// Expand what hides it, and anchor it a third of the way down the
    /// viewport. Breaks follow-tail.
    pub fn reveal(&mut self, doc: &Tree, key: Key, byte: u32) -> Result<(), String> {
        let id = doc.get(key).ok_or("no such node")?;
        self.expand_around(doc, key);
        let part = if doc.kind(id).is_block() { Part::Block } else { Part::Header };
        let position = if part == Part::Block && doc.kind(id) != Kind::Embed {
            Position::Text { byte: byte.min(doc.text(id).len() as u32), line_offset: 0.0 }
        } else {
            Position::Fraction(0.0)
        };
        self.scroll_to(doc, Anchor { key, part, position, viewport_offset: self.viewport / 3.0 })
    }

    pub fn window(&self, doc: &Tree) -> Window {
        let mut window = Window { top: 0.0, viewport: 0.0, total: 0.0, at_end: false, new: 0, entries: vec![] };
        self.window_into(doc, &mut window);
        window
    }

    /// [`View::window`] into `out`, reusing its entries.
    pub fn window_into(&self, doc: &Tree, out: &mut Window) {
        let top = self.top(doc);
        let total = self.heights.total();
        let overscan = self.viewport * OVERSCAN;
        let start = (top - overscan).max(0.0);
        let end = top + self.viewport + overscan;
        out.entries.clear();
        if let Some((mut first, _)) = self.heights.entry_at(start) {
            let mut at = self.heights.offset_of(first);
            // The rows just above it that are guessed at nothing: only a row
            // a Window holds is ever measured, and these may have a height.
            while first > 0 && {
                let above = self.heights.get(first - 1);
                !above.hidden() && !above.is_measured() && above.size() == 0.0
            } {
                first -= 1;
            }
            for i in first..self.heights.len() {
                if at >= end {
                    break;
                }
                let row = self.heights.get(i);
                if !row.hidden() {
                    let e = doc.entries()[i];
                    out.entries.push(WindowEntry {
                        entry: i,
                        key: doc.key(e.node),
                        part: e.part,
                        top: at,
                        height: row.height,
                        measured: row.is_measured(),
                    });
                }
                at += row.size();
            }
        }
        out.top = top;
        out.viewport = self.viewport;
        out.total = total;
        out.at_end = self.at_end;
        out.new = self.new_items(doc);
    }

    /// Places the Window into `out` for a frontend `width` wide: measures
    /// what it holds through `measure` until the heights agree with the
    /// layouts (at most 8 times), then keeps the Scroll
    /// Anchor on its line. `out` is the Window as of the last pass's start.
    pub fn place(&mut self, doc: &Tree, width: f32, measure: &mut dyn Measure, out: &mut Window) -> Result<(), String> {
        let mut heights = std::mem::take(&mut self.measured);
        for _ in 0..PLACE_PASSES {
            self.window_into(doc, out);
            heights.clear();
            heights.resize(out.entries.len(), f32::INFINITY);
            measure.heights(self, out, &mut heights);
            let mut changed = false;
            for (e, &height) in out.entries.iter().zip(&heights) {
                if !height.is_finite() {
                    continue;
                }
                if !e.measured || (height - e.height).abs() > SAME_HEIGHT {
                    self.set_height(doc, e.key, e.part, height, width)?;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        self.measured = heights;
        self.hold_anchor(out, measure);
        Ok(())
    }

    /// The anchor holds its line: after its Block is laid out anew, the
    /// line its byte starts stays where it was; otherwise the View learns
    /// which line the viewport's top falls in.
    fn hold_anchor(&mut self, window: &Window, measure: &mut dyn Measure) {
        if let Some(Anchor { key, position: Position::Text { byte, line_offset }, viewport_offset, .. }) = self.anchor {
            let entry = window.entries.iter().find(|e| e.key == key && e.part == Part::Block);
            if let Some((entry, (stamp, lines))) = entry.and_then(|e| Some((e, measure.lines(key)?))) {
                if !lines.is_empty() {
                    if self.held == Some((key, byte)) && self.held_stamp != stamp {
                        self.relayout_anchor(line_for_byte(lines, byte).top);
                    } else {
                        let depth = (window.top + viewport_offset - entry.top) as f32;
                        let line = line_at_depth(lines, depth);
                        if line.start != byte || ((depth - line_offset) - line.top).abs() > SAME_HEIGHT {
                            self.set_anchor_text(line.start, line.top);
                        }
                    }
                    self.held_stamp = stamp;
                }
            }
        }
        self.held = self.anchor.map(|a| match a.position {
            Position::Text { byte, .. } => (a.key, byte),
            Position::Fraction(_) => (a.key, 0),
        });
    }

    /// `unloaded` items not in `doc` yet come before it, as many again as
    /// its own top-level items' height on average: a watched thread's
    /// scrollbar is right before its history loads (#541).
    pub fn thumb(&self, doc: &Tree, unloaded: u64) -> Thumb {
        let loaded = self.heights.total();
        let items = doc.root().map_or(0, |root| doc.children(root).count()).max(1);
        let above = unloaded as f64 * loaded / items as f64;
        let total = loaded + above;
        let estimated = if total > 0.0 { (self.heights.estimated_total() + above) / total } else { 0.0 };
        if total <= self.viewport || total <= 0.0 {
            return Thumb { start: 0.0, size: 1.0, estimated };
        }
        Thumb { start: (above + self.top(doc)) / total, size: self.viewport / total, estimated }
    }

    /// Whether the View reads within a viewport of `doc`'s start: time to
    /// ask for what comes before it.
    pub fn near_start(&self, doc: &Tree) -> bool {
        self.top(doc) < self.viewport
    }
}
