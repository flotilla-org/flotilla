//! Views that follow another View's selection
//! (docs/core/sidebar-design/following-panels.md).
use super::*;
use wheelhouse_core::following::{FollowState, Selection, Showing};
use wheelhouse_core::view_kinds::view_kind as view_kind_named;

/// What a View has selected.
#[repr(C)]
pub struct SelectionView {
    /// The item's own address: a draft typed for it is kept by this.
    pub item: Text,
    pub title: Text,
    /// What the item is about, the best to show first: a follower shows the
    /// first that opens.
    pub about: *const EntityView,
    pub about_count: usize,
    /// The item itself, as Markdown, shown when nothing it is about opens.
    pub text: Text,
}

/// The followed View has nothing selected.
pub const WHEELHOUSE_FOLLOW_NOTHING: u32 = 0;
pub const WHEELHOUSE_FOLLOW_SHOWING: u32 = 1;
/// The followed slot is gone: its follower keeps the item it showed, if any.
pub const WHEELHOUSE_FOLLOW_CLOSED: u32 = 2;

/// What a following slot shows. Its text is the core's, valid until the next
/// call that changes the sidebar.
#[repr(C)]
pub struct FollowedView {
    /// WHEELHOUSE_FOLLOW_*.
    pub state: u32,
    /// The followed slot's key.
    pub of: Text,
    /// Empty when nothing is shown, as is title.
    pub item: Text,
    pub title: Text,
    /// What is shown of what the item is about; without it, the item's own
    /// text shows.
    pub has_opens: u32,
    pub opens: EntityView,
}

/// Both the followed View and its follower fit.
pub const WHEELHOUSE_SHOWING_BOTH: u32 = 0;
pub const WHEELHOUSE_SHOWING_FOLLOWED: u32 = 1;
pub const WHEELHOUSE_SHOWING_FOLLOWER: u32 = 2;

/// Add the user's own slot showing what slot `of` has selected
/// (WHEELHOUSE_SLOT_SELECTION), keyed as wheelhouse_slot_add_host_document's
/// is; the key goes to key_out. view_kind is the kind of of's View, refused
/// where that sets nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_slot_add_following(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    of: Text,
    view_kind: Text,
    at_least: u64,
    key_out: *mut Bytes,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let key = h.sidebar.add_following_slot(workspace.into(), of.borrow()?, view_kind.borrow()?, at_least)?;
        write_bytes(key_out, key.into_bytes())
    })
    .is_some() as u32
}

/// Whether Views of a kind set anything another can follow.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_view_kind_sets(view_kind: Text) -> u32 {
    view_kind.borrow().ok().and_then(view_kind_named).is_some_and(|kind| !kind.sets.is_empty()) as u32
}

/// Report what a person chose in slot `of`'s View (NULL: nothing) as its
/// `output`, once each time that changes. A View that closes reports nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_select(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    of: Text,
    output: Text,
    selection: *const SelectionView,
    error_out: *mut *mut c_char,
) -> u32 {
    run(h, error_out, |h| {
        let (workspace, of, output) = (workspace.into(), of.borrow()?, output.borrow()?);
        let Some(selection) = selection.as_ref() else {
            h.sidebar.select(workspace, of, output, None);
            return Ok(());
        };
        let about = slice(selection.about, selection.about_count)?.iter().map(|entity| entity.read()).collect::<Result<Vec<_>, _>>()?;
        let selection =
            Selection { item: selection.item.borrow()?, title: selection.title.borrow()?, about: &about, text: selection.text.borrow()? };
        h.sidebar.select(workspace, of, output, Some(&selection));
        Ok(())
    })
    .is_some() as u32
}

/// Whether slot `of`'s View has reported its `output`: a View that outlives
/// the core it told reports to the next. Allocates nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_selection_known(h: *mut WheelhouseCore, workspace: WorkspaceIdView, of: Text, output: Text) -> u32 {
    run(h, ptr::null_mut(), |h| Ok(h.sidebar.has_selection(workspace.into(), of.borrow()?, output.borrow()?))).unwrap_or(false) as u32
}

/// The first slot of a workspace whose View sets a variable: where what it
/// shows is chosen. The key goes to key_out; 0, writing nothing, without one.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_choosing_slot(h: *mut WheelhouseCore, workspace: WorkspaceIdView, key_out: *mut Bytes) -> u32 {
    let key = run(h, ptr::null_mut(), |h| Ok(h.sidebar.choosing_slot(workspace.into()))).flatten();
    key.is_some_and(|key| write_bytes(key_out, key.into_bytes()).is_ok()) as u32
}

/// What slot `key` shows of the selection it follows: 0, writing nothing,
/// for a slot that follows none. Cheap enough to read every frame.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_followed(h: *mut WheelhouseCore, workspace: WorkspaceIdView, key: Text, out: *mut FollowedView) -> u32 {
    let view = run(h, ptr::null_mut(), |h| {
        let workspace = workspace.into();
        let key = key.borrow()?;
        let Some((state, of, selected)) = h.sidebar.followed(workspace, key) else {
            return Ok(None);
        };
        let opens = h.sidebar.followed_opens(workspace, key);
        Ok(Some(FollowedView {
            state: match state {
                FollowState::Nothing => WHEELHOUSE_FOLLOW_NOTHING,
                FollowState::Showing => WHEELHOUSE_FOLLOW_SHOWING,
                FollowState::Closed => WHEELHOUSE_FOLLOW_CLOSED,
            },
            of: Text::borrowed(of),
            item: Text::borrowed(selected.map_or("", |selected| &selected.item)),
            title: Text::borrowed(selected.map_or("", |selected| &selected.title)),
            has_opens: opens.is_some() as u32,
            opens: opens.map_or_else(EntityView::empty, EntityView::of),
        }))
    });
    match view.flatten() {
        Some(view) if !out.is_null() => {
            out.write(view);
            1
        }
        _ => 0,
    }
}

/// What is typed for `item` and not sent, borrowed until the next call that
/// changes the core.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_draft(h: *mut WheelhouseCore, item: Text) -> Text {
    run(h, ptr::null_mut(), |h| Ok(Text::borrowed(h.sidebar.draft(item.borrow()?)))).unwrap_or(Text::borrowed(""))
}

/// Keep `text` as what is typed for `item`; empty drops it.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_draft_set(h: *mut WheelhouseCore, item: Text, text: Text, error_out: *mut *mut c_char) -> u32 {
    run(h, error_out, |h| {
        h.sidebar.set_draft(item.borrow()?, text.borrow()?);
        Ok(())
    })
    .is_some() as u32
}

/// Say whether slot `of`'s follower has something of its own to show with
/// nothing selected in `of`, so that it can be entered then too. Returns whether
/// it changed; the same again allocates nothing.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_selection_stands(h: *mut WheelhouseCore, workspace: WorkspaceIdView, of: Text, stands: u32) -> u32 {
    run(h, ptr::null_mut(), |h| Ok(h.sidebar.stand_selection(workspace.into(), of.borrow()?, stands != 0))).unwrap_or(false) as u32
}

/// Bring slot `of`'s follower in front (`entered`), or `of` itself again,
/// where only one of them fits. Returns whether it changed.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_selection_enter(h: *mut WheelhouseCore, workspace: WorkspaceIdView, of: Text, entered: u32) -> u32 {
    run(h, ptr::null_mut(), |h| Ok(h.sidebar.enter_selection(workspace.into(), of.borrow()?, entered != 0))).unwrap_or(false) as u32
}

/// WHEELHOUSE_SHOWING_*: which of slot `of` and its follower show in `room`,
/// when side by side they need `least`.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_following_shows(
    h: *mut WheelhouseCore,
    workspace: WorkspaceIdView,
    of: Text,
    room: f32,
    least: f32,
) -> u32 {
    let shows = run(h, ptr::null_mut(), |h| Ok(h.sidebar.following_shows(workspace.into(), of.borrow()?, room, least)));
    match shows {
        Some(Showing::Followed) => WHEELHOUSE_SHOWING_FOLLOWED,
        Some(Showing::Follower) => WHEELHOUSE_SHOWING_FOLLOWER,
        _ => WHEELHOUSE_SHOWING_BOTH,
    }
}
