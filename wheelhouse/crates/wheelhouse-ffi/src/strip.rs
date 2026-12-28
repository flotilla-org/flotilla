//! A subject's tool strip (docs/core/sidebar-design/tool-strip.md): the related
//! workspaces and linked items its kind's `strip` lists. Each entry is an
//! entity, with what a chip of it presents; its label, hover card and
//! actions are its detail (wheelhouse_card_acquire).
use super::*;
use wheelhouse_core::tool_strip::{self, StripEntry, StripSection};

/// The workspaces next to the subject's: ancestors, then children.
pub const WHEELHOUSE_STRIP_RELATED: u32 = 0;
/// Items the subject links to, such as its change requests and issues.
pub const WHEELHOUSE_STRIP_LINKED: u32 = 1;

#[repr(C)]
pub struct WheelhouseStripEntry {
    /// WHEELHOUSE_STRIP_*.
    pub section: u32,
    pub entity: EntityView,
    /// What a chip of the entity presents, whether or not the sidebar shows
    /// one: its status, attention and icon (a symbolic name or a glyph), as
    /// a stream node's are; absent ones are empty.
    pub status: Text,
    pub attention: u32,
    pub icon: Text,
}

/// A subject's strip, in section order, then in the order its loops list
/// them.
#[repr(C)]
pub struct WheelhouseStrip {
    pub entries: *const WheelhouseStripEntry,
    pub count: usize,
}
type StripKeep = (Vec<StripEntry>, Vec<WheelhouseStripEntry>);

/// The strip of subject's workspace, as the sidebar's current facts give it:
/// empty for a subject not in the catalog or a kind without a strip. It
/// follows the catalog: read it again when the snapshot's revision moves.
/// Free it with wheelhouse_strip_free.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_strip_get(
    h: *mut WheelhouseCore,
    subject: EntityView,
    error_out: *mut *mut c_char,
) -> *mut WheelhouseStrip {
    run(h, error_out, |h| {
        let subject = subject.read()?;
        let listed = h.sidebar.strip(&subject);
        let text = |value: &Option<String>| Text::borrowed(value.as_deref().unwrap_or(""));
        let entries: Vec<WheelhouseStripEntry> = listed
            .iter()
            .map(|entry| WheelhouseStripEntry {
                section: match entry.section {
                    StripSection::Related => WHEELHOUSE_STRIP_RELATED,
                    StripSection::Linked => WHEELHOUSE_STRIP_LINKED,
                },
                entity: EntityView::of(&entry.entity),
                status: text(&entry.presented.status),
                attention: entry.presented.attention as u32,
                icon: text(&entry.presented.icon),
            })
            .collect();
        let value = WheelhouseStrip { entries: entries.as_ptr(), count: entries.len() };
        Ok(give(value, (listed, entries)))
    })
    .unwrap_or(ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_strip_free(strip: *mut WheelhouseStrip) {
    take::<_, StripKeep>(strip)
}

/// Whether the workspace of `subject` (NULL: a workspace with none) shows
/// its tool strip, with `views_not_showing` of its Views not on screen and
/// `layouts` Workspace Layouts, the current one rearranged if `adjusted`.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_strip_shown(
    h: *mut WheelhouseCore,
    subject: *const EntityView,
    views_not_showing: usize,
    layouts: usize,
    adjusted: u32,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let declared = match subject.as_ref() {
            Some(subject) => h.sidebar.strip_declared(&subject.read()?),
            None => false,
        };
        Ok(tool_strip::shown(declared, views_not_showing, layouts, adjusted != 0) as u32)
    })
    .unwrap_or(0)
}
