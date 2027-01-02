//! The Placement Tree's frame path (#564; docs/protocol/automation-endpoint.md).
//! The UI walks a window's annotated boxes only while a client wants the
//! tree, and gives them as records borrowing its frame arena.
//! [`Walks::push`] checks them and copies them into the frame's byte
//! buffer, the one copy kept past the call. At the frame's end
//! [`Frames::settle`] puts back the last still placement of a window whose
//! camera is in a flight, and compares the bytes with the last frame's.
//! Only when they, or the Semantic Tree, changed does [`Frames::decode`]
//! build nodes and their Automation IDs. Every buffer here is cleared and
//! refilled, so a frame with nothing new allocates nothing.
use std::slice::from_raw_parts;

use wheelhouse_core::{
    automation::{
        placement::{nest, strip_bounds, tab_id, tab_strip_id, Placed},
        Bounds, Kind, Node, PanelAddress, Point, State, ViewAddress, ViewOwner,
    },
    presentation::Role,
    EntityRef, WorkspaceId,
};

use crate::{
    text, PlacementNode, PlacementProps, Text, AUTOMATION_OWNER_WINDOW, AUTOMATION_OWNER_WORKSPACE, PLACEMENT_ACTIVE, PLACEMENT_FOCUSED,
    PLACEMENT_ROOT, PLACEMENT_SELECTED, PLACEMENT_SENSITIVE, PLACEMENT_VISIBLE,
};

pub const PLACEMENT_WINDOW: u32 = 1;
pub const PLACEMENT_WORKSPACE: u32 = 2;
pub const PLACEMENT_PANEL: u32 = 3;
pub const PLACEMENT_TAB_STRIP: u32 = 4;
pub const PLACEMENT_VIEW: u32 = 5;
pub const PLACEMENT_SECTION: u32 = 6;
pub const PLACEMENT_ROW: u32 = 7;
pub const PLACEMENT_CARD: u32 = 8;
pub const PLACEMENT_OVERLAY: u32 = 9;
pub const PLACEMENT_TILE: u32 = 10;
pub const PLACEMENT_TAB: u32 = 11;
pub const PLACEMENT_MARK: u32 = 12;
pub const PLACEMENT_STRIP_ENTRY: u32 = 13;
pub const PLACEMENT_BUTTON: u32 = 14;

const STATES: [(u32, State); 5] = [
    (PLACEMENT_VISIBLE, State::Visible),
    (PLACEMENT_ACTIVE, State::Active),
    (PLACEMENT_FOCUSED, State::Focused),
    (PLACEMENT_SELECTED, State::Selected),
    (PLACEMENT_SENSITIVE, State::Sensitive),
];

/// The node kind a `PLACEMENT_*` code names.
pub fn kind(code: u32) -> Option<Kind> {
    Some(match code {
        PLACEMENT_WINDOW => Kind::Window,
        PLACEMENT_WORKSPACE => Kind::Workspace,
        PLACEMENT_PANEL => Kind::Panel,
        PLACEMENT_TAB_STRIP => Kind::TabStrip,
        PLACEMENT_VIEW => Kind::View,
        PLACEMENT_SECTION => Kind::Section,
        PLACEMENT_ROW => Kind::Row,
        PLACEMENT_CARD => Kind::Card,
        PLACEMENT_OVERLAY => Kind::Overlay,
        PLACEMENT_TILE => Kind::Tile,
        PLACEMENT_TAB => Kind::Tab,
        PLACEMENT_MARK => Kind::OverviewMark,
        PLACEMENT_STRIP_ENTRY => Kind::StripEntry,
        PLACEMENT_BUTTON => Kind::Button,
        _ => return None,
    })
}

/// An Automation ID's parts, by the kind of node it names: a window's or
/// workspace's ID in `id`; a panel's owner in `owner` and `id`, and its key
/// (or, when that is empty, `number`); a View's owner, key and instance; a
/// section's region key in `key`, and a row's node key in `row`, beside
/// their window's ID; a card's or a tool strip entry's key, or an overlay's name, in `key`, beside its
/// window's ID; a tile's workspace in `other`; a tab's View as a View's; a
/// button's View as a View's, and its key in `row`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IdParts<'a> {
    pub owner: u32,
    pub id: [u8; 16],
    pub key: &'a str,
    pub previous: bool,
    pub number: u64,
    pub row: &'a str,
    pub other: [u8; 16],
}

impl IdParts<'_> {
    fn owner(&self) -> Option<ViewOwner> {
        let id = WorkspaceId::from_bytes(self.id);
        match self.owner {
            AUTOMATION_OWNER_WORKSPACE => Some(ViewOwner::Workspace(id)),
            AUTOMATION_OWNER_WINDOW => Some(ViewOwner::Window(id)),
            _ => None,
        }
    }

    /// Whether the parts name a node of kind `code`, without naming it.
    pub fn names(&self, code: u32) -> bool {
        match code {
            PLACEMENT_WINDOW | PLACEMENT_WORKSPACE | PLACEMENT_TILE => true,
            PLACEMENT_PANEL | PLACEMENT_TAB_STRIP => self.owner().is_some(),
            PLACEMENT_VIEW | PLACEMENT_TAB => self.owner().is_some() && !self.key.is_empty(),
            PLACEMENT_BUTTON => self.owner().is_some() && !self.key.is_empty() && !self.row.is_empty(),
            PLACEMENT_ROW => !self.key.is_empty() && !self.row.is_empty(),
            PLACEMENT_SECTION | PLACEMENT_CARD | PLACEMENT_OVERLAY | PLACEMENT_MARK | PLACEMENT_STRIP_ENTRY => !self.key.is_empty(),
            _ => false,
        }
    }

    /// The Automation ID of the node of kind `code` the parts name.
    pub fn automation_id(&self, code: u32) -> Option<String> {
        if !self.names(code) {
            return None;
        }
        let id = WorkspaceId::from_bytes(self.id);
        let key = self.key;
        let panel = || {
            let key = if key.is_empty() { self.number.to_string() } else { key.to_owned() };
            PanelAddress { owner: self.owner().unwrap_or(ViewOwner::Window(id)), id: key }.automation_id()
        };
        Some(match code {
            PLACEMENT_WINDOW => ViewOwner::Window(id).automation_id(),
            PLACEMENT_WORKSPACE => ViewOwner::Workspace(id).automation_id(),
            PLACEMENT_PANEL => panel(),
            PLACEMENT_TAB_STRIP => tab_strip_id(&panel()),
            PLACEMENT_VIEW => ViewAddress { owner: self.owner()?, key: key.to_owned(), previous: self.previous }.automation_id(),
            PLACEMENT_TAB => tab_id(&ViewAddress { owner: self.owner()?, key: key.to_owned(), previous: self.previous }.automation_id()),
            PLACEMENT_BUTTON => {
                let view = ViewAddress { owner: self.owner()?, key: key.to_owned(), previous: self.previous };
                format!("{}/button/{}", view.automation_id(), self.row)
            }
            PLACEMENT_SECTION => format!("window/{id}/section/{key}"),
            PLACEMENT_ROW => format!("window/{id}/section/{key}/row/{}", self.row),
            PLACEMENT_CARD => format!("window/{id}/card/{key}"),
            PLACEMENT_OVERLAY => format!("window/{id}/overlay/{key}"),
            PLACEMENT_MARK => format!("window/{id}/overview/mark/{key}"),
            PLACEMENT_STRIP_ENTRY => format!("window/{id}/strip/{key}"),
            PLACEMENT_TILE => format!("window/{id}/overview/tile/{}", WorkspaceId::from_bytes(self.other)),
            _ => return None,
        })
    }
}

/// No role, in a record's bytes.
const NO_ROLE: u32 = u32::MAX;
/// A record dropped with all it holds, in [`Walks`]' `under`.
const GONE: u32 = u32::MAX - 1;

/// This frame's walks as bytes, one segment a window; kept across frames
/// and cleared.
#[derive(Default)]
pub struct Walks {
    bytes: Vec<u8>,
    /// By the walk's record: where its children go in the bytes, its own
    /// index there when kept, else its nearest kept ancestor's
    /// ([`u32::MAX`] for none), or [`GONE`].
    under: Vec<u32>,
}

impl Walks {
    pub fn clear(&mut self) {
        self.bytes.clear();
        self.under.clear();
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Appends one window's walk, `records` parents first; `settled` when
    /// its camera is still. One bad record doesn't cost the rest: a record
    /// whose kind isn't one, whose parts name nothing or whose text isn't
    /// UTF-8 is left out, its children going to its nearest kept ancestor;
    /// one whose parent isn't before it is left out with all it holds; a
    /// role this Core doesn't have is left off its node. A window too big
    /// for its length is left out.
    ///
    /// # Safety
    /// The records' texts, props and items valid for their lengths.
    pub unsafe fn push(&mut self, records: &[PlacementNode], settled: bool) {
        let Walks { bytes, under } = self;
        let start = bytes.len();
        let window = records.first().filter(|r| r.kind == PLACEMENT_WINDOW).map_or([0; 16], |r| r.id.view.id);
        bytes.extend_from_slice(&window);
        bytes.push(u8::from(settled));
        let length = bytes.len();
        put_u32(bytes, 0);
        let body = bytes.len();
        put_u32(bytes, 0);
        under.clear();
        let mut count = 0_u32;
        for (index, r) in records.iter().enumerate() {
            let parent = match r.parent {
                PLACEMENT_ROOT => u32::MAX,
                parent if parent < index => under[parent],
                _ => GONE,
            };
            if parent == GONE {
                under.push(GONE);
                continue;
            }
            let mark = bytes.len();
            if put_record(r, parent, bytes).is_some() {
                under.push(count);
                count += 1;
            } else {
                bytes.truncate(mark);
                under.push(parent);
            }
        }
        bytes[body..body + 4].copy_from_slice(&count.to_ne_bytes());
        let Ok(size) = u32::try_from(bytes.len() - body) else {
            bytes.truncate(start);
            return;
        };
        bytes[length..length + 4].copy_from_slice(&size.to_ne_bytes());
    }
}

/// One record's bytes, under the kept record at `parent`; `None`, part
/// written, for one that can't be read.
unsafe fn put_record(r: &PlacementNode, parent: u32, out: &mut Vec<u8>) -> Option<()> {
    kind(r.kind)?;
    let parts = IdParts {
        owner: r.id.view.owner,
        id: r.id.view.id,
        key: str_of(&r.id.view.key)?,
        previous: r.id.view.previous != 0,
        number: r.id.number,
        row: str_of(&r.id.row)?,
        other: r.id.other,
    };
    if !parts.names(r.kind) {
        return None;
    }
    put_u32(out, r.kind);
    put_u32(out, parent);
    let b = Bounds::from_edges(r.x0, r.y0, r.x1, r.y1);
    for v in [b.x, b.y, b.width, b.height] {
        out.extend_from_slice(&v.to_ne_bytes());
    }
    put_u32(out, r.state);
    put_u32(out, parts.owner);
    out.extend_from_slice(&parts.id);
    put_str(out, parts.key)?;
    out.push(u8::from(parts.previous));
    out.extend_from_slice(&parts.number.to_ne_bytes());
    put_str(out, parts.row)?;
    out.extend_from_slice(&parts.other);
    put_str(out, str_of(&r.name)?)?;
    match r.props.as_ref() {
        None => out.push(0),
        Some(p) => {
            out.push(1);
            put_props(p, out)?;
        }
    }
    Some(())
}

unsafe fn put_props(p: &PlacementProps, out: &mut Vec<u8>) -> Option<()> {
    out.push(u8::from(p.durable != 0));
    let role = if p.has_role != 0 { Role::from_code(p.role) } else { None };
    put_u32(out, role.map_or(NO_ROLE, Role::code));
    out.push(u8::from(p.has_depth != 0));
    put_u32(out, p.depth);
    for t in [&p.entity_provider, &p.entity_kind, &p.entity_id] {
        put_str(out, str_of(t)?)?;
    }
    out.push(u8::from(p.has_workspace != 0));
    out.extend_from_slice(&p.workspace);
    out.push(u8::from(p.has_query != 0));
    put_str(out, str_of(&p.query)?)?;
    let items = if p.item_count == 0 || p.items.is_null() { &[][..] } else { from_raw_parts(p.items, p.item_count) };
    // Clients go by an item's position, so one that isn't text (a file's
    // path needn't be UTF-8) keeps its place, with U+FFFD for what isn't.
    put_u32(out, u32::try_from(items.len()).ok()?);
    for item in items {
        put_lossy(out, bytes_of(item))?;
    }
    out.push(u8::from(p.has_screen != 0));
    for v in [p.screen_x, p.screen_y, p.scale] {
        out.extend_from_slice(&v.to_ne_bytes());
    }
    Some(())
}

unsafe fn bytes_of(t: &Text) -> &[u8] {
    if t.len == 0 || t.data.is_null() {
        &[]
    } else {
        from_raw_parts(t.data, t.len)
    }
}

unsafe fn str_of(t: &Text) -> Option<&str> {
    text(t).ok().map(Option::unwrap_or_default)
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_ne_bytes());
}

/// `s` after its length; `None`, writing nothing, for one too long for it.
fn put_str(out: &mut Vec<u8>, s: &str) -> Option<()> {
    put_u32(out, u32::try_from(s.len()).ok()?);
    out.extend_from_slice(s.as_bytes());
    Some(())
}

/// `bytes` as text after its length, each run that isn't UTF-8 written as
/// U+FFFD, in place, as `String::from_utf8_lossy` would but without its copy.
fn put_lossy(out: &mut Vec<u8>, bytes: &[u8]) -> Option<()> {
    let at = out.len();
    put_u32(out, 0);
    for chunk in bytes.utf8_chunks() {
        out.extend_from_slice(chunk.valid().as_bytes());
        if !chunk.invalid().is_empty() {
            out.extend_from_slice(char::REPLACEMENT_CHARACTER.encode_utf8(&mut [0; 4]).as_bytes());
        }
    }
    let len = u32::try_from(out.len() - at - 4).ok()?;
    out[at..at + 4].copy_from_slice(&len.to_ne_bytes());
    Some(())
}

/// A window's segment. `body` was read back by its u32 length, so it fits one.
fn put_segment(out: &mut Vec<u8>, window: &[u8; 16], bounded: bool, body: &[u8]) {
    out.extend_from_slice(window);
    out.push(u8::from(bounded));
    put_u32(out, body.len() as u32);
    out.extend_from_slice(body);
}

/// The bytes of [`Walks::push`], read back.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = (self.0.get(..n)?, self.0.get(n..)?);
        self.0 = rest;
        Some(head)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn flag(&mut self) -> Option<bool> {
        Some(self.u8()? != 0)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_ne_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_ne_bytes(self.take(8)?.try_into().ok()?))
    }
    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_ne_bytes(self.take(8)?.try_into().ok()?))
    }
    fn f32(&mut self) -> Option<f32> {
        Some(f32::from_ne_bytes(self.take(4)?.try_into().ok()?))
    }
    fn id(&mut self) -> Option<[u8; 16]> {
        self.take(16)?.try_into().ok()
    }
    fn str(&mut self) -> Option<&'a str> {
        let n = self.u32()? as usize;
        std::str::from_utf8(self.take(n)?).ok()
    }
    /// A window's segment: its ID, its flag and its records' bytes.
    fn segment(&mut self) -> Option<([u8; 16], bool, &'a [u8])> {
        let window = self.id()?;
        let flag = self.flag()?;
        let n = self.u32()? as usize;
        Some((window, flag, self.take(n)?))
    }
}

/// The Automation ID of the item `key` of the overlay `overlay`.
fn item_id(overlay: &str, key: &str) -> String {
    format!("{overlay}/item/{key}")
}

fn some(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_owned())
}

/// A window's records as nodes, parents first.
fn records(bytes: &[u8]) -> Option<Vec<Placed>> {
    let mut r = Reader(bytes);
    let count = r.u32()? as usize;
    let mut placed = Vec::with_capacity(count);
    for _ in 0..count {
        let code = r.u32()?;
        let parent = r.u32()?;
        let bounds = Bounds { x: r.i64()?, y: r.i64()?, width: r.i64()?, height: r.i64()? };
        let state = r.u32()?;
        let parts =
            IdParts { owner: r.u32()?, id: r.id()?, key: r.str()?, previous: r.flag()?, number: r.u64()?, row: r.str()?, other: r.id()? };
        let mut node = Node::new(parts.automation_id(code)?, kind(code)?);
        node.name = some(r.str()?);
        node.bounds = Some(bounds);
        node.state = STATES.iter().filter(|(flag, _)| state & flag != 0).map(|&(_, s)| s).collect();
        node.state.sort();
        if r.flag()? {
            node.durable = r.flag()?;
            node.props.role = Role::from_code(r.u32()?).map(|role| role.name().to_owned());
            let (has_depth, depth) = (r.flag()?, r.u32()?);
            node.props.depth = has_depth.then_some(depth);
            let (provider, kind, id) = (r.str()?, r.str()?, r.str()?);
            if !(provider.is_empty() && kind.is_empty() && id.is_empty()) {
                node.props.entity = Some(EntityRef::new(provider, kind, id));
            }
            let (has_workspace, workspace) = (r.flag()?, r.id()?);
            node.props.workspace = has_workspace.then(|| ViewOwner::Workspace(WorkspaceId::from_bytes(workspace)).automation_id());
            let (has_query, query) = (r.flag()?, r.str()?);
            node.props.query = has_query.then(|| query.to_owned());
            let items = r.u32()?;
            node.props.items = (0..items).map(|_| r.str().map(|key| item_id(&node.id, key))).collect::<Option<_>>()?;
            let (has_screen, x, y, scale) = (r.flag()?, r.f32()?, r.f32()?, r.f32()?);
            if has_screen {
                node.props.screen_origin = Some(Point { x: f64::from(x), y: f64::from(y) });
                node.props.scale = Some(f64::from(scale));
            }
        }
        placed.push(Placed { node, parent: (parent != u32::MAX).then_some(parent as usize) });
    }
    r.0.is_empty().then_some(placed)
}

/// The Placement Tree across frames: this frame's bytes and the last's,
/// and each window's as of when its camera was last still.
#[derive(Default)]
pub struct Frames {
    now: Vec<u8>,
    last: Vec<u8>,
    kept: Vec<([u8; 16], Vec<u8>)>,
    seen: Vec<[u8; 16]>,
    stale: bool,
    /// Cleared since the last frame, so this one's tree is no change.
    resumed: bool,
}

impl Frames {
    /// Takes this frame's windows, `raw` as [`Walks`] holds them; a
    /// window whose camera is in a flight keeps what it had when the camera
    /// was last still, and one never seen still has no bounds. Whether the
    /// tree differs from the last frame's.
    pub fn settle(&mut self, raw: &[u8]) -> bool {
        let Frames { now, last, kept, seen, stale, resumed } = self;
        now.clear();
        seen.clear();
        let mut r = Reader(raw);
        while let Some((window, still, body)) = r.segment() {
            seen.push(window);
            let held = kept.iter().position(|(id, _)| *id == window);
            match (still, held) {
                (true, Some(i)) => {
                    kept[i].1.clear();
                    kept[i].1.extend_from_slice(body);
                    put_segment(now, &window, true, body);
                }
                (true, None) => {
                    kept.push((window, body.to_vec()));
                    put_segment(now, &window, true, body);
                }
                (false, Some(i)) => put_segment(now, &window, true, &kept[i].1),
                (false, None) => put_segment(now, &window, false, body),
            }
        }
        kept.retain(|(id, _)| seen.contains(id));
        let differs = *stale || now != last;
        if differs {
            std::mem::swap(now, last);
            *stale = false;
        }
        let resumed = std::mem::take(resumed);
        differs && !resumed
    }

    /// No tree, while no client wants it. Its going, and its coming back
    /// when one does, change nothing the clients still here are shown.
    pub fn clear(&mut self) {
        self.last.clear();
        self.kept.clear();
        self.resumed = true;
    }

    /// The next frame's tree counts as changed.
    pub fn forget(&mut self) {
        self.stale = true;
    }

    /// The last frame's tree, each window a root; `None` for bytes that
    /// don't read back, which [`Walks`] never holds.
    pub fn decode(&self) -> Option<Vec<Node>> {
        decode(&self.last)
    }
}

/// [`Walks`]' bytes as nodes, each walk's roots in turn.
fn decode(bytes: &[u8]) -> Option<Vec<Node>> {
    let mut r = Reader(bytes);
    let mut roots = Vec::new();
    while !r.0.is_empty() {
        let (_, bounded, body) = r.segment()?;
        let mut nested = nest(records(body)?).ok()?;
        if !bounded {
            nested.iter_mut().for_each(strip_bounds);
        }
        roots.extend(nested);
    }
    Some(roots)
}

/// One walk's records as nodes, read as [`Walks::push`] reads them: for a
/// walk wanted now, not kept across frames.
///
/// # Safety
/// As [`Walks::push`].
pub unsafe fn nodes(records: &[PlacementNode]) -> Vec<Node> {
    let mut walk = Walks::default();
    walk.push(records, true);
    decode(walk.bytes()).unwrap_or_default()
}
