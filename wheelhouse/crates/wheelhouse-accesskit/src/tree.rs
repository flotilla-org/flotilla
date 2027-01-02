//! One window's accessibility tree, kept from frame to frame so that only
//! what changed is sent (docs/accessibility.md).
use std::collections::HashMap;
use std::fmt::Write;
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::mem::{swap, take};
use std::slice::from_raw_parts;

use accesskit::{Action, Node, NodeId, Rect, Role, TreeId, TreeInfo, TreeUpdate};

use crate::names::{COMMANDS, COMMAND_PALETTE, EMPTY_PANEL, TABS, TOOL_STRIP, WORKSPACES};
use crate::records::{
    node_id, Fnv, Parts, Props, Record, ACTIVE, BUTTON, CARD, FOCUSED, MARK, OVERLAY, PANEL, ROOT, ROW, SECTION, SELECTED, STRIP_ENTRY,
    TAB, TAB_STRIP, TILE, VIEW, WINDOW, WORKSPACE,
};

/// The palette's list of items, and an item in it: nodes the walk has no
/// box for, made from the overlay's props.
pub const LIST: u32 = 100;
pub const ITEM: u32 = 101;

const NONE: u32 = u32::MAX;
const GONE: u32 = u32::MAX - 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Span(u32, u32);

impl Span {
    fn of<'a>(&self, text: &'a str) -> &'a str {
        &text[self.0 as usize..(self.0 + self.1) as usize]
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct StoredParts {
    owner: u32,
    id: [u8; 16],
    key: Span,
    previous: bool,
    number: u64,
    row: Span,
    other: [u8; 16],
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    node: u64,
    kind: u32,
    parent: u32,
    id: Span,
    name: Span,
    parts: StoredParts,
    item: Span,
    bounds: [f32; 4],
    state: u32,
    /// A row's level, 1 at its section's top; 0 for none.
    level: u32,
    expanded: Option<bool>,
    children: Span,
    /// A tab's View, or a View's tab.
    related: u64,
    hash: u64,
}

/// Node IDs are already hashes.
#[derive(Default)]
struct Identity(u64);

impl Hasher for Identity {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, _: &[u8]) {
        unreachable!("only u64 keys")
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = v;
    }
}

type ById = HashMap<u64, u32, BuildHasherDefault<Identity>>;

/// A window's tree as of one frame: every buffer is cleared and refilled,
/// never dropped.
#[derive(Default)]
struct Frame {
    entries: Vec<Entry>,
    text: String,
    kids: Vec<u32>,
    at: ById,
    focus: u64,
}

impl Frame {
    fn clear(&mut self) {
        self.entries.clear();
        self.text.clear();
        self.kids.clear();
        self.at.clear();
        self.focus = 0;
    }

    fn str(&self, span: Span) -> &str {
        span.of(&self.text)
    }

    fn push_text(&mut self, s: &str) -> Span {
        let start = self.text.len() as u32;
        self.text.push_str(s);
        Span(start, s.len() as u32)
    }

    fn copy(&mut self, span: Span) -> usize {
        let start = self.text.len();
        let range = span.0 as usize..(span.0 + span.1) as usize;
        debug_assert!(self.text.is_char_boundary(range.start) && self.text.is_char_boundary(range.end));
        // SAFETY: a span is whole UTF-8, so the text stays UTF-8.
        unsafe { self.text.as_mut_vec().extend_from_within(range) };
        start
    }

    fn parts(&self, p: &StoredParts) -> Parts<'_> {
        Parts {
            owner: p.owner,
            id: p.id,
            key: self.str(p.key),
            previous: p.previous,
            number: p.number,
            row: self.str(p.row),
            other: p.other,
        }
    }

    fn kids(&self, e: &Entry) -> &[u32] {
        &self.kids[e.children.0 as usize..(e.children.0 + e.children.1) as usize]
    }

    fn index(&self, node: u64) -> Option<usize> {
        self.at.get(&node).map(|&i| i as usize)
    }

    fn ancestor(&self, mut index: usize, kind: u32) -> Option<usize> {
        loop {
            let parent = self.entries[index].parent;
            if parent == NONE {
                return None;
            }
            index = parent as usize;
            if self.entries[index].kind == kind {
                return Some(index);
            }
        }
    }
}

/// What a Focus or Click on a node does, by its Automation ID's parts: the
/// endpoint's intent or command it goes to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Route<'a> {
    /// select-tab: the tab's View in its panel.
    SelectTab {
        view: Parts<'a>,
        panel: Parts<'a>,
    },
    FocusPanel {
        panel: Parts<'a>,
    },
    /// activate-placement: the row, as a click on it.
    ActivateRow {
        row: Parts<'a>,
    },
    /// The overlay's item, by its key, as the palette runs it.
    RunItem {
        overlay: Parts<'a>,
        item: &'a str,
    },
    ActivateMark {
        mark: Parts<'a>,
    },
    ChooseStripEntry {
        entry: Parts<'a>,
    },
    /// The View's button, by its key, as a click on it.
    PressButton {
        button: Parts<'a>,
    },
    /// The tile's workspace, shown in its window.
    OpenWorkspace {
        tile: Parts<'a>,
    },
}

/// A window's tree across frames: the last frame's and the one building.
#[derive(Default)]
pub struct Model {
    last: Frame,
    next: Frame,
    /// By record: where its children go, or [`GONE`].
    under: Vec<u32>,
    cursor: Vec<u32>,
    /// The entries of `last` the next update sends.
    changed: Vec<u32>,
    /// The next update sends the whole tree, with its info.
    full: bool,
    root: u64,
}

impl Model {
    pub fn new(window: &str) -> Model {
        Model { root: node_id(window.as_bytes()), full: true, ..Model::default() }
    }

    pub fn is_empty(&self) -> bool {
        self.last.entries.is_empty()
    }

    /// Forgets the tree: an assistive tool that left takes nothing with
    /// it, and the next to come is sent the whole tree.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn clear(&mut self) {
        self.last.clear();
        self.changed.clear();
        self.full = true;
    }

    /// Takes a frame's walk of the window. Whether anything an update would
    /// send changed; walks that don't start at the window change nothing.
    pub fn take(&mut self, records: &[Record]) -> bool {
        if !self.build(records) {
            return false;
        }
        let (last, next) = (&self.last, &self.next);
        self.changed.clear();
        for (i, e) in next.entries.iter().enumerate() {
            let same = last.index(e.node).is_some_and(|j| last.entries[j].hash == e.hash);
            if !same {
                self.changed.push(i as u32);
            }
        }
        let moved = !self.changed.is_empty() || last.focus != next.focus || self.full;
        swap(&mut self.last, &mut self.next);
        moved
    }

    /// What changed since the last update, or the whole tree when the
    /// adapter needs it; a window alone while there is no tree yet.
    pub fn update(&mut self) -> TreeUpdate {
        let full = take(&mut self.full);
        let frame = &self.last;
        if frame.entries.is_empty() {
            let mut window = Node::new(Role::Window);
            window.set_author_id("");
            return TreeUpdate {
                nodes: vec![(NodeId(self.root), window)],
                tree: Some(tree_info(NodeId(self.root))),
                tree_id: TreeId::ROOT,
                focus: NodeId(self.root),
            };
        }
        let nodes = if full {
            (0..frame.entries.len()).map(|i| (NodeId(frame.entries[i].node), node(frame, i))).collect()
        } else {
            self.changed.iter().map(|&i| (NodeId(frame.entries[i as usize].node), node(frame, i as usize))).collect()
        };
        self.changed.clear();
        TreeUpdate {
            nodes,
            tree: full.then(|| tree_info(NodeId(frame.entries[0].node))),
            tree_id: TreeId::ROOT,
            focus: NodeId(frame.focus),
        }
    }

    /// The whole tree as it was last taken, for an adapter that asks for it
    /// when it activates; `None` before the first.
    pub fn initial(&mut self) -> Option<TreeUpdate> {
        self.full = true;
        if self.is_empty() {
            return None;
        }
        Some(self.update())
    }

    /// Where `action` on `node` goes; `None` for a node that's gone or an
    /// action it doesn't take.
    pub fn route(&self, node: NodeId, action: Action) -> Option<Route<'_>> {
        let frame = &self.last;
        let index = frame.index(node.0)?;
        let e = &frame.entries[index];
        let parts = |i: usize| frame.parts(&frame.entries[i].parts);
        let click = action == Action::Click;
        if !click && action != Action::Focus {
            return None;
        }
        Some(match e.kind {
            TAB => Route::SelectTab { view: parts(index), panel: parts(frame.ancestor(index, PANEL)?) },
            PANEL => Route::FocusPanel { panel: parts(index) },
            VIEW if !click => Route::FocusPanel { panel: parts(frame.ancestor(index, PANEL)?) },
            ROW if click => Route::ActivateRow { row: parts(index) },
            ITEM if click => Route::RunItem { overlay: parts(frame.ancestor(index, OVERLAY)?), item: frame.str(e.item) },
            MARK if click => Route::ActivateMark { mark: parts(index) },
            STRIP_ENTRY if click => Route::ChooseStripEntry { entry: parts(index) },
            BUTTON if click => Route::PressButton { button: parts(index) },
            TILE if click => Route::OpenWorkspace { tile: parts(index) },
            _ => return None,
        })
    }

    fn build(&mut self, records: &[Record]) -> bool {
        let Model { next: frame, under, cursor, .. } = self;
        frame.clear();
        under.clear();
        let Some(window) = records.first().filter(|r| r.kind == WINDOW && r.parent == ROOT) else {
            return false;
        };
        // SAFETY (here and below): C gives the records and what they point
        // at for the call.
        let props = unsafe { window.props.as_ref() };
        let scale = props.filter(|p| p.has_screen != 0 && p.scale > 0.0).map_or(1.0, |p| p.scale);
        for (index, r) in records.iter().enumerate() {
            let parent = match r.parent {
                ROOT if index == 0 => NONE,
                ROOT => 0,
                p if p < index => under[p],
                _ => GONE,
            };
            if parent == GONE || (index > 0 && parent == NONE) {
                under.push(GONE);
                continue;
            }
            let kept = unsafe { add(frame, r, parent, scale) };
            under.push(kept.unwrap_or(parent));
        }
        let Frame { entries, kids, .. } = frame;
        // Children in walk order, but a panel's tab strip first, as it is
        // read before its View.
        cursor.clear();
        cursor.resize(entries.len(), 0);
        for i in 1..entries.len() {
            let parent = entries[i].parent as usize;
            entries[parent].children.1 += 1;
        }
        let mut at = 0;
        for (i, e) in entries.iter_mut().enumerate() {
            e.children.0 = at;
            cursor[i] = at;
            at += e.children.1;
        }
        kids.clear();
        kids.resize(at as usize, 0);
        for strips in [true, false] {
            for (i, e) in entries.iter().enumerate().skip(1) {
                if (e.kind == TAB_STRIP) == strips {
                    let slot = &mut cursor[e.parent as usize];
                    kids[*slot as usize] = i as u32;
                    *slot += 1;
                }
            }
        }
        contain(&mut frame.entries, cursor);
        relate(frame);
        frame.focus = focus(frame);
        for i in 0..frame.entries.len() {
            frame.entries[i].hash = content_hash(frame, i);
        }
        true
    }
}

fn tree_info(root: NodeId) -> TreeInfo {
    let mut info = TreeInfo::new(root);
    info.toolkit_name = Some("Wheelhouse".into());
    info.toolkit_version = Some(env!("CARGO_PKG_VERSION").into());
    info
}

/// Adds `r` under the entry `parent` and returns its own; `None` for one
/// without an Automation ID. One whose ID is already there is a piece of
/// that node (a section's header and body): it is joined to it.
unsafe fn add(frame: &mut Frame, r: &Record, parent: u32, scale: f32) -> Option<u32> {
    let parts = Parts::read(&r.id).filter(|p| p.names(r.kind))?;
    let start = frame.text.len();
    parts.write_id(r.kind, &mut frame.text).ok()?;
    let id = Span(start as u32, (frame.text.len() - start) as u32);
    let node = node_id(frame.str(id).as_bytes());
    let bounds = [r.x0 * scale, r.y0 * scale, r.x1 * scale, r.y1 * scale];
    if let Some(at) = frame.index(node) {
        let same = frame.str(frame.entries[at].id) == frame.str(id);
        debug_assert!(same, "two Automation IDs hash alike: {} and {}", frame.str(frame.entries[at].id), frame.str(id));
        frame.text.truncate(start);
        if !same {
            return None;
        }
        let e = &mut frame.entries[at];
        e.bounds = [e.bounds[0].min(bounds[0]), e.bounds[1].min(bounds[1]), e.bounds[2].max(bounds[2]), e.bounds[3].max(bounds[3])];
        e.state |= r.state;
        return Some(at as u32);
    }
    let mut parent = parent;
    if r.kind == TAB_STRIP {
        // The strip is drawn beside its panel's body, not in it.
        let panel = frame.str(id).strip_suffix("/tabs").map(|p| node_id(p.as_bytes()));
        if let Some(p) = panel.and_then(|p| frame.index(p)) {
            parent = p as u32;
        }
    }
    let name = frame.push_text(r.name.str().unwrap_or_default());
    let key = frame.push_text(parts.key);
    let row = frame.push_text(parts.row);
    let props = r.props.as_ref();
    let level = match props {
        Some(p) if r.kind == ROW && p.has_depth != 0 => p.depth.saturating_add(1),
        _ => 0,
    };
    let expanded = props.filter(|p| r.kind == ROW && p.has_expanded != 0).map(|p| p.expanded != 0);
    let stored =
        StoredParts { owner: parts.owner, id: parts.id, key, previous: parts.previous, number: parts.number, row, other: parts.other };
    if matches!(r.kind, TILE | MARK | STRIP_ENTRY) {
        let list = if r.kind == STRIP_ENTRY { "/strip" } else { "/overview" };
        parent = list_of(frame, id, list, parent, bounds, stored);
    }
    let index = frame.entries.len() as u32;
    frame.entries.push(Entry {
        node,
        kind: r.kind,
        parent,
        id,
        name,
        parts: stored,
        item: Span::default(),
        bounds,
        state: r.state,
        level,
        expanded,
        children: Span::default(),
        related: 0,
        hash: 0,
    });
    frame.at.insert(node, index);
    if let Some(p) = props.filter(|p| r.kind == OVERLAY && p.item_count > 0 && !p.items.is_null()) {
        add_items(frame, index, p, stored);
    }
    Some(index)
}

/// The list of its window that `option` is one of: `<window>/overview` or
/// `<window>/strip`.
fn list_of(frame: &mut Frame, option: Span, list: &str, parent: u32, bounds: [f32; 4], parts: StoredParts) -> u32 {
    let at = frame.str(option).find(list).map(|at| at + list.len()).unwrap_or(0) as u32;
    let prefix = Span(option.0, at);
    if let Some(list) = frame.index(node_id(frame.str(prefix).as_bytes())) {
        let e = &mut frame.entries[list];
        e.bounds = [e.bounds[0].min(bounds[0]), e.bounds[1].min(bounds[1]), e.bounds[2].max(bounds[2]), e.bounds[3].max(bounds[3])];
        return list as u32;
    }
    let id = Span(frame.copy(prefix) as u32, at);
    let node = node_id(frame.str(id).as_bytes());
    let list = frame.entries.len() as u32;
    frame.entries.push(Entry {
        node,
        kind: LIST,
        parent,
        id,
        name: Span::default(),
        parts,
        item: Span::default(),
        bounds,
        state: 0,
        level: 0,
        expanded: None,
        children: Span::default(),
        related: 0,
        hash: 0,
    });
    frame.at.insert(node, list);
    list
}

/// The overlay's list and its items: `<overlay>/items`, then
/// `<overlay>/item/<key>` each, a repeat (two rows standing for one thing)
/// with `#2`, `#3`... after it.
unsafe fn add_items(frame: &mut Frame, overlay: u32, p: &Props, parts: StoredParts) {
    let o = frame.entries[overlay as usize];
    let start = frame.copy(o.id);
    frame.text.push_str("/items");
    let id = Span(start as u32, (frame.text.len() - start) as u32);
    let list = frame.entries.len() as u32;
    let node = node_id(frame.str(id).as_bytes());
    frame.entries.push(Entry {
        node,
        kind: LIST,
        parent: overlay,
        id,
        name: Span::default(),
        parts,
        item: Span::default(),
        bounds: o.bounds,
        state: o.state & !SELECTED,
        level: 0,
        expanded: None,
        children: Span::default(),
        related: 0,
        hash: 0,
    });
    frame.at.insert(node, list);
    let items = from_raw_parts(p.items, p.item_count);
    let names = if p.item_names.is_null() { &[][..] } else { from_raw_parts(p.item_names, p.item_count) };
    for (i, item) in items.iter().enumerate() {
        let Some(key) = item.str() else { continue };
        let start = frame.copy(o.id);
        frame.text.push_str("/item/");
        frame.text.push_str(key);
        let bare = frame.text.len();
        let mut repeat = 1;
        let node = loop {
            let node = node_id(&frame.text.as_bytes()[start..]);
            if frame.index(node).is_none() {
                break node;
            }
            repeat += 1;
            frame.text.truncate(bare);
            let _ = write!(frame.text, "#{repeat}");
        };
        let id = Span(start as u32, (frame.text.len() - start) as u32);
        let item_key = Span((bare - key.len()) as u32, key.len() as u32);
        let name = frame.push_text(names.get(i).and_then(|n| n.str()).unwrap_or(key));
        let index = frame.entries.len() as u32;
        frame.entries.push(Entry {
            node,
            kind: ITEM,
            parent: list,
            id,
            name,
            parts,
            item: item_key,
            // The walk has no box for an item, and its row's isn't laid out
            // when it's recorded: the list's, so a tool has a place to go.
            bounds: o.bounds,
            state: if p.item_highlighted == i + 1 { SELECTED } else { 0 },
            level: 0,
            expanded: None,
            children: Span::default(),
            related: 0,
            hash: 0,
        });
        frame.at.insert(node, index);
    }
}

/// Each node's bounds hold its children's, as the Placement Tree nests them
/// (a panel holds its tab strip). A workspace's are its children's alone:
/// its box spans the window, which would hide the sidebar from a hit test.
/// A node's descendants come after it, so each is whole before its parent
/// takes it in.
fn contain(entries: &mut [Entry], taken: &mut Vec<u32>) {
    taken.clear();
    taken.resize(entries.len(), 0);
    for i in (1..entries.len()).rev() {
        let child = entries[i];
        let p = child.parent as usize;
        let parent = &mut entries[p];
        let b = child.bounds;
        parent.bounds = if parent.kind == WORKSPACE && taken[p] == 0 {
            b
        } else {
            let a = parent.bounds;
            [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
        };
        taken[p] = 1;
    }
}

/// A tab controls its View, and a View is labelled by its tab, when both
/// are placed. A panel the walk gives no name is named by its selected tab,
/// else by its first section (a sidebar panel's).
fn relate(frame: &mut Frame) {
    for i in 0..frame.entries.len() {
        let e = frame.entries[i];
        let related = match e.kind {
            TAB => frame.str(e.id).strip_suffix("/tab").map(|view| node_id(view.as_bytes())),
            VIEW => {
                // FNV-1a goes byte by byte, so the tab's `<view>/tab` hash
                // carries on from the View's, with no ID text written.
                let mut h = Fnv(node_id(frame.str(e.id).as_bytes()));
                h.write(b"/tab");
                Some(h.finish())
            }
            _ => None,
        };
        frame.entries[i].related = related.filter(|r| frame.index(*r).is_some()).unwrap_or(0);
        if e.kind == TAB && e.state & SELECTED != 0 {
            if let Some(panel) = frame.ancestor(i, PANEL).filter(|&p| frame.entries[p].name.1 == 0) {
                frame.entries[panel].name = e.name;
            }
        }
    }
    for i in 0..frame.entries.len() {
        let e = frame.entries[i];
        if e.kind == SECTION {
            if let Some(panel) = frame.ancestor(i, PANEL).filter(|&p| frame.entries[p].name.1 == 0) {
                frame.entries[panel].name = e.name;
            }
        }
    }
}

/// Keyboard focus as the Placement Tree has it: the palette's highlighted
/// item while it is open, else the palette; the tool strip's entry or the
/// View's button with the keyboard; the keyboard tile before the current workspace
/// while the overview is open; the focused View, else the active panel;
/// else the window. The highlight and the current tile are focus, not
/// `selected`: UI Automation neither invokes a selected node nor selects
/// it again, so a tool couldn't run either.
fn focus(frame: &Frame) -> u64 {
    let focused = |i: u32| frame.entries[i as usize].state & FOCUSED != 0;
    let rank = |e: &Entry| match e.kind {
        // An item's parent is its list, the list's its overlay.
        ITEM if e.state & SELECTED != 0 && focused(frame.entries[e.parent as usize].parent) => 6,
        OVERLAY if e.state & FOCUSED != 0 => 5,
        MARK | TILE | STRIP_ENTRY | BUTTON if e.state & FOCUSED != 0 => 4,
        TILE if e.state & SELECTED != 0 => 3,
        VIEW if e.state & FOCUSED != 0 => 2,
        PANEL if e.state & ACTIVE != 0 => 1,
        _ => 0,
    };
    let mut best = (0, frame.entries[0].node);
    for e in &frame.entries {
        let r = rank(e);
        if r > best.0 {
            best = (r, e.node);
        }
    }
    best.1
}

/// Everything about entry `i` its AccessKit node says.
fn content_hash(frame: &Frame, i: usize) -> u64 {
    let e = &frame.entries[i];
    let mut h = Fnv::default();
    e.kind.hash(&mut h);
    frame.str(e.name).hash(&mut h);
    for v in e.bounds {
        v.to_bits().hash(&mut h);
    }
    // Focus and activity are sent as the update's focus, not on nodes.
    (shows_selected(e.kind) && e.state & SELECTED != 0).hash(&mut h);
    e.level.hash(&mut h);
    e.expanded.hash(&mut h);
    e.related.hash(&mut h);
    for &k in frame.kids(e) {
        frame.entries[k as usize].node.hash(&mut h);
    }
    h.finish()
}

/// Re-selecting the shown tab or the selected row rightly does nothing.
fn shows_selected(kind: u32) -> bool {
    matches!(kind, TAB | ROW)
}

/// The name of a node the walk gives no text.
fn fallback_name(frame: &Frame, e: &Entry) -> &'static str {
    match e.kind {
        PANEL => EMPTY_PANEL,
        OVERLAY => COMMAND_PALETTE,
        TAB_STRIP => TABS,
        LIST if frame.entries[e.parent as usize].kind == OVERLAY => COMMANDS,
        LIST if frame.str(e.id).ends_with("/strip") => TOOL_STRIP,
        LIST => WORKSPACES,
        _ => "",
    }
}

fn role(kind: u32) -> Role {
    match kind {
        WINDOW => Role::Window,
        WORKSPACE | CARD => Role::Group,
        // Pane is AXUnknown on macOS; Group reads as a group everywhere.
        PANEL => Role::Group,
        TAB_STRIP => Role::TabList,
        TAB => Role::Tab,
        VIEW => Role::TabPanel,
        SECTION => Role::Tree,
        ROW => Role::TreeItem,
        OVERLAY => Role::Dialog,
        LIST => Role::ListBox,
        ITEM => Role::ListBoxOption,
        MARK | TILE | STRIP_ENTRY => Role::ListBoxOption,
        BUTTON => Role::Button,
        _ => Role::GenericContainer,
    }
}

fn node(frame: &Frame, i: usize) -> Node {
    let e = &frame.entries[i];
    let mut node = Node::new(role(e.kind));
    let name = match frame.str(e.name) {
        "" => fallback_name(frame, e),
        name => name,
    };
    if !name.is_empty() {
        node.set_label(name);
    }
    node.set_author_id(frame.str(e.id));
    let [x0, y0, x1, y1] = e.bounds.map(f64::from);
    node.set_bounds(Rect { x0, y0, x1, y1 });
    let kids = frame.kids(e);
    if !kids.is_empty() {
        node.set_children(kids.iter().map(|&k| NodeId(frame.entries[k as usize].node)).collect::<Vec<_>>());
    }
    let selected = e.state & SELECTED != 0;
    match e.kind {
        TAB => {
            node.set_selected(selected);
            if e.related != 0 {
                node.push_controlled(NodeId(e.related));
            }
            node.add_action(Action::Click);
            node.add_action(Action::Focus);
        }
        VIEW => {
            if e.related != 0 {
                node.push_labelled_by(NodeId(e.related));
            }
            node.add_action(Action::Focus);
        }
        PANEL => {
            node.add_action(Action::Focus);
            node.add_action(Action::Click);
        }
        ROW => {
            node.set_selected(selected);
            if e.level > 0 {
                node.set_level(e.level as usize);
            }
            if let Some(expanded) = e.expanded {
                node.set_expanded(expanded);
            }
            node.add_action(Action::Click);
        }
        ITEM | MARK | TILE | STRIP_ENTRY | BUTTON => node.add_action(Action::Click),
        _ => {}
    }
    node
}

#[cfg(test)]
#[path = "tree_tests.rs"]
mod tests;
