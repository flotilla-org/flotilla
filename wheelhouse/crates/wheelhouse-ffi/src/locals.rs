//! Local sections, groups and pins (wheelhouse-core's locals.rs): read as
//! one borrowed view, kept until they change, and edited by one intent a
//! gesture.
use super::*;
use wheelhouse_core::locals::{Edit, GroupsTo, Locals, NewGroup, PinFacts};
use wheelhouse_core::sidebar::Intent;

/// A local edit's kind; WheelhouseLocalIntent says which fields each reads.
pub const WHEELHOUSE_LOCAL_ADD_SECTION: u32 = 0;
pub const WHEELHOUSE_LOCAL_RENAME_SECTION: u32 = 1;
pub const WHEELHOUSE_LOCAL_DELETE_SECTION: u32 = 2;
pub const WHEELHOUSE_LOCAL_ADD_GROUP: u32 = 3;
pub const WHEELHOUSE_LOCAL_RENAME_GROUP: u32 = 4;
pub const WHEELHOUSE_LOCAL_DELETE_GROUP: u32 = 5;
pub const WHEELHOUSE_LOCAL_MOVE_GROUPS: u32 = 6;
pub const WHEELHOUSE_LOCAL_ADD_PIN: u32 = 7;
pub const WHEELHOUSE_LOCAL_MOVE_PIN: u32 = 8;
pub const WHEELHOUSE_LOCAL_REMOVE_PIN: u32 = 9;
pub const WHEELHOUSE_LOCAL_UPDATE_PIN: u32 = 10;

/// A pin (a `.ref`, a ghost), known by its ghost id. `target` is empty when
/// it names none; a pin whose target is gone shows by its `label`.
#[repr(C)]
pub struct LocalPinView {
    pub ghost: Text,
    pub target: EntityView,
    pub label: Text,
    pub source: Text,
    pub compact: u32,
}

#[repr(C)]
pub struct LocalGroupView {
    pub id: Text,
    pub label: Text,
    /// The default group: workspaces with no other home live in it, and it
    /// can't be deleted.
    pub is_default: u32,
    pub pins: *const LocalPinView,
    pub pin_count: usize,
}

#[repr(C)]
pub struct LocalSectionView {
    pub id: Text,
    /// Its title: a name of its own (`named`), else its groups' names.
    pub label: Text,
    pub named: u32,
    pub groups: *const LocalGroupView,
    pub group_count: usize,
}

/// The local sections in order, each with its groups in order, each with
/// its pins in order.
#[repr(C)]
pub struct LocalsView {
    /// Changes whenever any of it does.
    pub generation: u64,
    pub sections: *const LocalSectionView,
    pub section_count: usize,
}

/// What a LocalsView points into, built again only when the locals change.
pub(crate) struct LocalsCache {
    value: LocalsView,
    _locals: Locals,
    _sections: Vec<LocalSectionView>,
    _groups: Vec<Vec<LocalGroupView>>,
    _pins: Vec<Vec<LocalPinView>>,
}

impl LocalsCache {
    fn of(locals: &Locals, generation: u64) -> Self {
        // The views borrow this copy's strings, whose heap buffers don't
        // move with it.
        let locals = locals.clone();
        let pins: Vec<Vec<LocalPinView>> = locals
            .groups()
            .map(|group| {
                group
                    .pins
                    .iter()
                    .map(|pin| LocalPinView {
                        ghost: Text::borrowed(&pin.ghost),
                        target: pin.facts.target.as_ref().map_or_else(EntityView::empty, EntityView::of),
                        label: Text::borrowed(&pin.facts.label),
                        source: Text::borrowed(&pin.facts.source),
                        compact: pin.facts.compact as u32,
                    })
                    .collect()
            })
            .collect();
        let mut group_pins = pins.iter();
        let groups: Vec<Vec<LocalGroupView>> = locals
            .sections
            .iter()
            .map(|section| {
                section
                    .groups
                    .iter()
                    .map(|group| {
                        let pins = group_pins.next().expect("a pin list per group");
                        LocalGroupView {
                            id: Text::borrowed(&group.id),
                            label: Text::borrowed(&group.label),
                            is_default: group.default as u32,
                            pins: pins.as_ptr(),
                            pin_count: pins.len(),
                        }
                    })
                    .collect()
            })
            .collect();
        let sections: Vec<LocalSectionView> = locals
            .sections
            .iter()
            .zip(&groups)
            .map(|(section, groups)| LocalSectionView {
                id: Text::borrowed(&section.id),
                label: Text::borrowed(&section.label),
                named: section.named as u32,
                groups: groups.as_ptr(),
                group_count: groups.len(),
            })
            .collect();
        let value = LocalsView { generation, sections: sections.as_ptr(), section_count: sections.len() };
        Self { value, _locals: locals, _sections: sections, _groups: groups, _pins: pins }
    }
}

/// The local sections, groups and pins, borrowed from the core until the
/// next call that changes it: read it once a frame, and copy what is kept
/// longer. Allocates nothing while they haven't changed. NULL on error.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_locals_get(h: *mut WheelhouseCore, error_out: *mut *mut c_char) -> *const LocalsView {
    run(h, error_out, |h| {
        let generation = h.sidebar.locals_generation();
        if h.locals.as_ref().is_none_or(|cache| cache.value.generation != generation) {
            h.locals = Some(LocalsCache::of(h.sidebar.locals(), generation));
        }
        Ok(&h.locals.as_ref().expect("just built").value as *const LocalsView)
    })
    .unwrap_or(ptr::null())
}

/// Keep a default group: whenever none is the default (on a fresh core,
/// after restoring records, after an edit), the core makes the default
/// section and group, "workspaces", named Workspaces.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_set_keeps_default_group(h: *mut WheelhouseCore, keep: u32, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| {
        h.sidebar.set_keeps_default_group(keep != 0);
        Ok(())
    })
    .is_some() as u32
}

/// Publish each open local workspace as `provider`'s `.workspace` entity
/// (its ID the Workspace ID), placed by its one home and ordered by its tab,
/// and name it on its tab (.host.kind/.host.id); the core republishes as
/// the tabs, the Lives and the local groups change, and retracts what
/// closes. `provider` is not "local". Calling again with the same provider
/// changes nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_publish_local_workspaces(h: *mut WheelhouseCore, provider: Text, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| h.sidebar.publish_local_workspaces(&provider.read()?)).is_some() as u32
}

/// An edit of the local sections, groups and pins (WHEELHOUSE_LOCAL_*). The
/// host makes new IDs. Each kind reads some fields:
/// ADD_SECTION `section`, and `group` and `label` for a group in it (empty
/// `group`: none); RENAME_SECTION `section` and `label` (empty: its groups'
/// names); DELETE_SECTION `section`; ADD_GROUP `section`, `group`, `label`;
/// RENAME_GROUP `group`, `label`; DELETE_GROUP `group`; MOVE_GROUPS the
/// `groups` array, and `section` with `after` (empty: before its first
/// group), or with `new_section` a new section of that ID at the end;
/// ADD_PIN `group`, `index` when `has_index` (else last), `ghost` and the
/// pin's facts (`target`, empty for none; `pin_label`, `source`,
/// `compact`); MOVE_PIN `ghost`, `group`, `index` when `has_index`;
/// REMOVE_PIN `ghost`; UPDATE_PIN `ghost` and the pin's facts.
#[repr(C)]
pub struct LocalIntentView {
    pub kind: u32,
    pub section: Text,
    pub group: Text,
    pub label: Text,
    pub after: Text,
    pub new_section: u32,
    pub groups: *const Text,
    pub group_count: usize,
    pub ghost: Text,
    pub has_index: u32,
    pub index: usize,
    pub target: EntityView,
    pub pin_label: Text,
    pub source: Text,
    pub compact: u32,
}

impl LocalIntentView {
    unsafe fn pin(&self) -> Result<PinFacts, String> {
        let target = match self.target.kind.read()?.is_empty() {
            true => None,
            false => Some(self.target.read()?),
        };
        Ok(PinFacts { target, label: self.pin_label.read()?, source: self.source.read()?, compact: self.compact != 0 })
    }

    fn index(&self) -> Option<usize> {
        (self.has_index != 0).then_some(self.index)
    }

    unsafe fn read(&self) -> Result<Edit, String> {
        let nonempty = |text: String| Some(text).filter(|text| !text.is_empty());
        Ok(match self.kind {
            WHEELHOUSE_LOCAL_ADD_SECTION => Edit::AddSection {
                section: self.section.read()?,
                group: nonempty(self.group.read()?).map(|id| Ok::<_, String>(NewGroup { id, label: self.label.read()? })).transpose()?,
            },
            WHEELHOUSE_LOCAL_RENAME_SECTION => Edit::RenameSection { section: self.section.read()?, label: self.label.read()? },
            WHEELHOUSE_LOCAL_DELETE_SECTION => Edit::DeleteSection { section: self.section.read()? },
            WHEELHOUSE_LOCAL_ADD_GROUP => {
                Edit::AddGroup { section: self.section.read()?, group: self.group.read()?, label: self.label.read()? }
            }
            WHEELHOUSE_LOCAL_RENAME_GROUP => Edit::RenameGroup { group: self.group.read()?, label: self.label.read()? },
            WHEELHOUSE_LOCAL_DELETE_GROUP => Edit::DeleteGroup { group: self.group.read()? },
            WHEELHOUSE_LOCAL_MOVE_GROUPS => Edit::MoveGroups {
                groups: slice(self.groups, self.group_count)?.iter().map(|group| group.read()).collect::<Result<_, _>>()?,
                to: match self.new_section {
                    0 => GroupsTo::Section { section: self.section.read()?, after: nonempty(self.after.read()?) },
                    _ => GroupsTo::NewSection { section: self.section.read()? },
                },
            },
            WHEELHOUSE_LOCAL_ADD_PIN => {
                Edit::AddPin { group: self.group.read()?, index: self.index(), ghost: self.ghost.read()?, pin: self.pin()? }
            }
            WHEELHOUSE_LOCAL_MOVE_PIN => Edit::MovePin { ghost: self.ghost.read()?, group: self.group.read()?, index: self.index() },
            WHEELHOUSE_LOCAL_REMOVE_PIN => Edit::RemovePin { ghost: self.ghost.read()? },
            WHEELHOUSE_LOCAL_UPDATE_PIN => Edit::UpdatePin { ghost: self.ghost.read()?, pin: self.pin()? },
            other => return Err(format!("unknown local edit kind {other}")),
        })
    }
}

/// Apply a local edit as one intent: WHEELHOUSE_INTENT_ACCEPTED, _REFUSED
/// (the reason in `error_out`; nothing changed) or _INVALID. The core
/// renumbers, retitles and keeps the default group in the same change.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_apply_local_intent(
    h: *mut WheelhouseCore,
    intent: *const LocalIntentView,
    request_out: *mut u64,
    error_out: *mut *mut c_char,
) -> u32 {
    let result = run(h, error_out, |h| {
        let edit = intent.as_ref().ok_or("null intent")?.read()?;
        Ok(stream::apply(h, Intent::EditLocals(edit), request_out))
    });
    stream::receipt(result, error_out)
}
