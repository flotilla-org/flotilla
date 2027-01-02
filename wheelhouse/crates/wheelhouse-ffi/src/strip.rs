//! A workspace's tool strip (docs/core/sidebar-design/tool-strip.md): its
//! sections and entries as the core gives them, kept until something they
//! are read from changes.
use super::*;
use ::rich_text::Typed;
use conversation_events::{ChecklistStatus, TaskStatus};
use wheelhouse_core::tool_strip::{DocumentTally, Opens, Place, ShownView, Strip, StripEntry};

use crate::rich_text::WheelhouseRichText;

/// Choosing the entry does nothing; `why` says why.
pub const WHEELHOUSE_STRIP_OPENS_NOTHING: u32 = 0;
/// It shows the View of `slot`.
pub const WHEELHOUSE_STRIP_OPENS_SLOT: u32 = 1;
/// It opens the state document `document` of the agent in `slot`.
pub const WHEELHOUSE_STRIP_OPENS_DOCUMENT: u32 = 2;
/// It takes its entity's primary action.
pub const WHEELHOUSE_STRIP_OPENS_ENTITY: u32 = 3;
/// It shows the View of `slot` and has it go to its place `place`.
pub const WHEELHOUSE_STRIP_OPENS_PLACE: u32 = 4;

/// It waits on the person.
pub const WHEELHOUSE_STRIP_ATTENTION: u32 = 1;
/// There is nothing in it yet, or it isn't on screen.
pub const WHEELHOUSE_STRIP_WEAK: u32 = 2;
/// Its View has the focus, or it is the place showing.
pub const WHEELHOUSE_STRIP_FOCUSED: u32 = 4;
/// `count` is how many are left of what it counts.
pub const WHEELHOUSE_STRIP_HAS_COUNT: u32 = 8;
/// `entity` is what its card and menu are of.
pub const WHEELHOUSE_STRIP_HAS_ENTITY: u32 = 16;

/// A View in a tab of the workspace.
#[repr(C)]
pub struct WheelhouseStripView {
    pub slot: Text,
    pub kind: Text,
    /// Its tab's title.
    pub title: Text,
    /// Its tab is the selected one.
    pub showing: u32,
    pub focused: u32,
    /// The agent's thread it has read, whose state documents the strip
    /// counts; NULL for none.
    pub thread: *const WheelhouseRichText,
    /// The places it has, in order.
    pub places: *const WheelhouseStripPlace,
    pub place_count: usize,
}

/// Somewhere within a View that it can be asked to go to, such as a page.
#[repr(C)]
pub struct WheelhouseStripPlace {
    /// Which place it is, whatever it is called.
    pub key: Text,
    pub name: Text,
    /// A symbolic name or a glyph; empty for none.
    pub icon: Text,
    /// What the places from here are under; empty for the same as the last.
    pub heading: Text,
    /// It is the one the View is showing.
    pub current: u32,
}

#[repr(C)]
pub struct WheelhouseStripEntry {
    /// Which entry of its strip it is, whatever it says now.
    pub key: Text,
    pub name: Text,
    pub says: Text,
    pub why: Text,
    /// A symbolic name or a glyph; empty for the one plain mark.
    pub icon: Text,
    /// Its state in its provider's word, to color it by.
    pub status: Text,
    /// WHEELHOUSE_STRIP_ATTENTION and the others.
    pub flags: u32,
    pub count: u32,
    pub entity: EntityView,
    /// WHEELHOUSE_STRIP_OPENS_*.
    pub opens: u32,
    pub slot: Text,
    pub document: Text,
    pub place: Text,
}

#[repr(C)]
pub struct WheelhouseStripSection {
    /// Empty for one without.
    pub title: Text,
    pub entries: *const WheelhouseStripEntry,
    pub entry_count: usize,
}

#[repr(C)]
pub struct WheelhouseStrip {
    pub sections: *const WheelhouseStripSection,
    pub section_count: usize,
    /// Whether the workspace has layouts, which the foot of the strip names.
    pub has_layout: u32,
    pub layout_title: Text,
    pub layout_name: Text,
    /// How the layout was changed; empty when a reset would do nothing.
    pub layout_says: Text,
    /// Whether the workspace shows its strip.
    pub shown: u32,
    /// The slots whose Views' places are listed: while the strip is on
    /// screen, such a View needs no picker of its own.
    pub place_slots: *const Text,
    pub place_slot_count: usize,
}

/// What a WheelhouseStrip points into, and what it was read from.
pub(crate) struct StripCache {
    value: WheelhouseStrip,
    workspace: WorkspaceId,
    stamp: u64,
    views: Vec<(ShownView, ThreadRead)>,
    _strip: Strip,
    _sections: Vec<WheelhouseStripSection>,
    _entries: Vec<Vec<WheelhouseStripEntry>>,
    _place_slots: Vec<Text>,
}

/// Which thread a View had read, and how far.
type ThreadRead = Option<(usize, u64)>;

unsafe fn thread_read(view: &WheelhouseStripView) -> ThreadRead {
    view.thread.as_ref().map(|thread| (view.thread as usize, thread.rich.conversation_documents_revision()))
}

impl StripCache {
    unsafe fn holds(&self, workspace: WorkspaceId, stamp: u64, views: &[WheelhouseStripView]) -> Result<bool, String> {
        if (self.workspace, self.stamp) != (workspace, stamp) || self.views.len() != views.len() {
            return Ok(false);
        }
        for ((kept, read), view) in self.views.iter().zip(views) {
            let same = (kept.slot.as_str(), kept.kind.as_str(), kept.title.as_str())
                == (view.slot.borrow()?, view.kind.borrow()?, view.title.borrow()?)
                && (kept.showing, kept.focused) == (view.showing != 0, view.focused != 0)
                && *read == thread_read(view)
                && same_places(&kept.places, slice(view.places, view.place_count)?)?;
            if !same {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

unsafe fn same_places(kept: &[Place], places: &[WheelhouseStripPlace]) -> Result<bool, String> {
    if kept.len() != places.len() {
        return Ok(false);
    }
    for (kept, place) in kept.iter().zip(places) {
        let same = (kept.key.as_str(), kept.name.as_str(), kept.icon.as_str(), kept.heading.as_str(), kept.current)
            == (place.key.borrow()?, place.name.borrow()?, place.icon.borrow()?, place.heading.borrow()?, place.current != 0);
        if !same {
            return Ok(false);
        }
    }
    Ok(true)
}

unsafe fn read_places(places: &[WheelhouseStripPlace]) -> Result<Vec<Place>, String> {
    (places.iter())
        .map(|place| {
            Ok(Place {
                key: place.key.read()?,
                name: place.name.read()?,
                icon: place.icon.read()?,
                heading: place.heading.read()?,
                current: place.current != 0,
            })
        })
        .collect()
}

fn tallies(thread: &WheelhouseRichText) -> Vec<DocumentTally> {
    let tally = |key: &str, done: usize, of: usize| DocumentTally { key: key.to_owned(), done: done as u32, of: of as u32 };
    (thread.rich.conversation_documents().into_iter())
        .filter_map(|document| match document.typed() {
            Typed::Checklist(items) => {
                let done = items.iter().filter(|item| item.status == ChecklistStatus::Completed).count();
                Some(tally(&document.key, done, items.len()))
            }
            Typed::Tasks(tasks) => {
                let over = |status| matches!(status, TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Cancelled);
                Some(tally(&document.key, tasks.iter().filter(|task| over(task.status)).count(), tasks.len()))
            }
            _ => None,
        })
        .collect()
}

fn entry_view(entry: &StripEntry) -> WheelhouseStripEntry {
    let optional = |value: &Option<String>| Text::borrowed(value.as_deref().unwrap_or(""));
    let (opens, slot, document, place) = match &entry.opens {
        Opens::Nothing => (WHEELHOUSE_STRIP_OPENS_NOTHING, "", "", ""),
        Opens::Slot(slot) => (WHEELHOUSE_STRIP_OPENS_SLOT, slot.as_str(), "", ""),
        Opens::Document { host, key } => (WHEELHOUSE_STRIP_OPENS_DOCUMENT, host.as_str(), key.as_str(), ""),
        Opens::Entity => (WHEELHOUSE_STRIP_OPENS_ENTITY, "", "", ""),
        Opens::Place { slot, key } => (WHEELHOUSE_STRIP_OPENS_PLACE, slot.as_str(), "", key.as_str()),
    };
    let flags = [
        (entry.attention, WHEELHOUSE_STRIP_ATTENTION),
        (entry.weak, WHEELHOUSE_STRIP_WEAK),
        (entry.focused, WHEELHOUSE_STRIP_FOCUSED),
        (entry.count.is_some(), WHEELHOUSE_STRIP_HAS_COUNT),
        (entry.entity.is_some(), WHEELHOUSE_STRIP_HAS_ENTITY),
    ];
    WheelhouseStripEntry {
        key: Text::borrowed(&entry.key),
        name: Text::borrowed(&entry.name),
        says: Text::borrowed(&entry.says),
        why: Text::borrowed(&entry.why),
        icon: optional(&entry.icon),
        status: optional(&entry.status),
        flags: flags.iter().filter(|(set, _)| *set).fold(0, |flags, (_, flag)| flags | flag),
        count: entry.count.unwrap_or(0),
        entity: entry.entity.as_ref().map_or_else(EntityView::empty, EntityView::of),
        opens,
        slot: Text::borrowed(slot),
        document: Text::borrowed(document),
        place: Text::borrowed(place),
    }
}

/// The tool strip of `workspace`, whose tabs hold `views`: borrowed from the
/// core until the next call of this, so copy what is kept longer. Read it
/// every frame; it allocates nothing while nothing it is read from changes.
/// Empty for a workspace not registered. NULL on error.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_strip_get(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    views: *const WheelhouseStripView,
    view_count: usize,
    error_out: *mut *mut c_char,
) -> *const WheelhouseStrip {
    run(h, error_out, |h| {
        let workspace = WorkspaceId::from(workspace);
        let views = slice(views, view_count)?;
        let stamp = h.sidebar.semantic_stamp();
        let held = match &h.strip {
            Some(cache) => cache.holds(workspace, stamp, views)?,
            None => false,
        };
        if !held {
            let mut kept = Vec::with_capacity(views.len());
            for view in views {
                let shown = ShownView {
                    slot: view.slot.read()?,
                    kind: view.kind.read()?,
                    title: view.title.read()?,
                    showing: view.showing != 0,
                    focused: view.focused != 0,
                    documents: view.thread.as_ref().map(tallies),
                    places: read_places(slice(view.places, view.place_count)?)?,
                };
                kept.push((shown, thread_read(view)));
            }
            let shown: Vec<ShownView> = kept.iter().map(|(view, _)| view.clone()).collect();
            let strip = h.sidebar.strip(workspace, &shown);
            let entries: Vec<Vec<WheelhouseStripEntry>> =
                strip.sections.iter().map(|section| section.entries.iter().map(entry_view).collect()).collect();
            let sections: Vec<WheelhouseStripSection> = (strip.sections.iter().zip(&entries))
                .map(|(section, entries)| WheelhouseStripSection {
                    title: Text::borrowed(&section.title),
                    entries: entries.as_ptr(),
                    entry_count: entries.len(),
                })
                .collect();
            let layout = |text: fn(&wheelhouse_core::tool_strip::StripLayout) -> &String| {
                Text::borrowed(strip.layout.as_ref().map_or("", |layout| text(layout)))
            };
            let place_slots: Vec<Text> = strip.place_slots.iter().map(|slot| Text::borrowed(slot)).collect();
            let value = WheelhouseStrip {
                sections: sections.as_ptr(),
                section_count: sections.len(),
                has_layout: strip.layout.is_some() as u32,
                layout_title: layout(|layout| &layout.title),
                layout_name: layout(|layout| &layout.name),
                layout_says: layout(|layout| &layout.says),
                shown: strip.shown as u32,
                place_slots: place_slots.as_ptr(),
                place_slot_count: place_slots.len(),
            };
            h.strip = Some(StripCache {
                value,
                workspace,
                stamp,
                views: kept,
                _strip: strip,
                _sections: sections,
                _entries: entries,
                _place_slots: place_slots,
            });
        }
        Ok(&h.strip.as_ref().expect("just built").value as *const WheelhouseStrip)
    })
    .unwrap_or(ptr::null())
}
