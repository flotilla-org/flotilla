//! The Placement Tree's records as C hands them over (`ingress.h`), read
//! in place; docs/accessibility.md says what AccessKit makes of them.
//! Copied from wheelhouse-ingress, not depended on: as a cdylib this crate
//! would re-export the ingress's `#[no_mangle]` symbols next to its own.
use std::fmt::{self, Write};
use std::hash::Hasher;
use std::ptr::null;
use std::slice::from_raw_parts;
use std::str::from_utf8;

use wheelhouse_core::WorkspaceId;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Text {
    pub data: *const u8,
    pub len: usize,
}

impl Text {
    pub const EMPTY: Text = Text { data: null(), len: 0 };

    /// # Safety
    /// `data` valid for `len` bytes, for `'a`.
    pub unsafe fn bytes<'a>(&self) -> &'a [u8] {
        if self.len == 0 || self.data.is_null() {
            &[]
        } else {
            from_raw_parts(self.data, self.len)
        }
    }

    /// # Safety
    /// As [`Text::bytes`].
    pub unsafe fn str<'a>(&self) -> Option<&'a str> {
        from_utf8(self.bytes()).ok()
    }

    pub fn borrow(s: &str) -> Text {
        Text { data: s.as_ptr(), len: s.len() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct View {
    pub owner: u32,
    pub id: [u8; 16],
    pub key: Text,
    pub previous: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IdParts {
    pub view: View,
    pub number: u64,
    pub row: Text,
    pub other: [u8; 16],
}

#[repr(C)]
pub struct Props {
    pub durable: u32,
    pub has_role: u32,
    pub role: u32,
    pub has_depth: u32,
    pub depth: u32,
    pub entity_provider: Text,
    pub entity_kind: Text,
    pub entity_id: Text,
    pub has_workspace: u32,
    pub workspace: [u8; 16],
    pub has_query: u32,
    pub query: Text,
    pub items: *const Text,
    pub item_count: usize,
    pub has_screen: u32,
    pub screen_x: f32,
    pub screen_y: f32,
    pub scale: f32,
    pub placeholder: Text,
    pub placeholder_color: u32,
    pub has_expanded: u32,
    pub expanded: u32,
    pub item_names: *const Text,
    pub item_highlighted: usize,
}

#[repr(C)]
pub struct Record {
    pub kind: u32,
    pub id: IdParts,
    pub name: Text,
    pub parent: usize,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub state: u32,
    pub props: *const Props,
}

pub const ROOT: usize = usize::MAX;

pub const OWNER_WORKSPACE: u32 = 1;
pub const OWNER_WINDOW: u32 = 2;

pub const WINDOW: u32 = 1;
pub const WORKSPACE: u32 = 2;
pub const PANEL: u32 = 3;
pub const TAB_STRIP: u32 = 4;
pub const VIEW: u32 = 5;
pub const SECTION: u32 = 6;
pub const ROW: u32 = 7;
pub const CARD: u32 = 8;
pub const OVERLAY: u32 = 9;
pub const TILE: u32 = 10;
pub const TAB: u32 = 11;
pub const MARK: u32 = 12;
pub const STRIP_ENTRY: u32 = 13;
pub const BUTTON: u32 = 14;

pub const ACTIVE: u32 = 2;
pub const FOCUSED: u32 = 4;
pub const SELECTED: u32 = 8;

/// An Automation ID's parts, read: `None` when its text isn't UTF-8.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Parts<'a> {
    pub owner: u32,
    pub id: [u8; 16],
    pub key: &'a str,
    pub previous: bool,
    pub number: u64,
    pub row: &'a str,
    pub other: [u8; 16],
}

impl<'a> Parts<'a> {
    /// # Safety
    /// The parts' texts valid for `'a`.
    pub unsafe fn read(p: &IdParts) -> Option<Parts<'a>> {
        Some(Parts {
            owner: p.view.owner,
            id: p.view.id,
            key: p.view.key.str()?,
            previous: p.view.previous != 0,
            number: p.number,
            row: p.row.str()?,
            other: p.other,
        })
    }

    fn owned(&self) -> bool {
        matches!(self.owner, OWNER_WORKSPACE | OWNER_WINDOW)
    }

    /// Whether they name a node of kind `kind`, as the ingress's
    /// `IdParts::names` has it.
    pub fn names(&self, kind: u32) -> bool {
        match kind {
            WINDOW | WORKSPACE | TILE => true,
            PANEL | TAB_STRIP => self.owned(),
            VIEW | TAB => self.owned() && !self.key.is_empty(),
            BUTTON => self.owned() && !self.key.is_empty() && !self.row.is_empty(),
            ROW => !self.key.is_empty() && !self.row.is_empty(),
            SECTION | CARD | OVERLAY | MARK | STRIP_ENTRY => !self.key.is_empty(),
            _ => false,
        }
    }

    /// The Automation ID of the node of kind `kind` they name, written
    /// without allocating: the ingress's `IdParts::automation_id`, which a
    /// test holds this to.
    pub fn write_id(&self, kind: u32, out: &mut impl Write) -> fmt::Result {
        let id = WorkspaceId::from_bytes(self.id);
        let owner = if self.owner == OWNER_WORKSPACE { "workspace" } else { "window" };
        let panel = |out: &mut dyn Write| {
            write!(out, "{owner}/{id}/panel/")?;
            if self.key.is_empty() {
                write!(out, "{}", self.number)
            } else {
                out.write_str(self.key)
            }
        };
        let view = |out: &mut dyn Write| write!(out, "{owner}/{id}/view/{}{}", self.key, if self.previous { "@previous" } else { "" });
        match kind {
            WINDOW => write!(out, "window/{id}"),
            WORKSPACE => write!(out, "workspace/{id}"),
            PANEL => panel(out),
            TAB_STRIP => {
                panel(out)?;
                out.write_str("/tabs")
            }
            VIEW => view(out),
            TAB => {
                view(out)?;
                out.write_str("/tab")
            }
            BUTTON => {
                view(out)?;
                write!(out, "/button/{}", self.row)
            }
            SECTION => write!(out, "window/{id}/section/{}", self.key),
            ROW => write!(out, "window/{id}/section/{}/row/{}", self.key, self.row),
            CARD => write!(out, "window/{id}/card/{}", self.key),
            OVERLAY => write!(out, "window/{id}/overlay/{}", self.key),
            MARK => write!(out, "window/{id}/overview/mark/{}", self.key),
            STRIP_ENTRY => write!(out, "window/{id}/strip/{}", self.key),
            TILE => write!(out, "window/{id}/overview/tile/{}", WorkspaceId::from_bytes(self.other)),
            _ => Err(fmt::Error),
        }
    }
}

/// FNV-1a over `bytes`: a node's ID from its Automation ID, the same in
/// every run, which a `HashMap`'s seeded hash isn't.
pub fn node_id(bytes: &[u8]) -> u64 {
    let mut h = Fnv::default();
    h.write(bytes);
    h.finish()
}

/// FNV-1a, for the hash each node's content is compared by.
#[derive(Clone, Copy)]
pub struct Fnv(pub u64);

impl Default for Fnv {
    fn default() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
}

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }
}
