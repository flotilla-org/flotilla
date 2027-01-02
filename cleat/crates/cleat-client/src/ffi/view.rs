//! Views: several places showing one attachment. A `cleat_session` is the
//! attachment and keeps its default view; each `cleat_view` is another view
//! with its own role, size, history position and render updates. Live views
//! share the attachment's one render stream.
use std::{
    collections::HashMap,
    ffi::c_void,
    ptr, slice,
    sync::{Arc, Mutex, PoisonError},
};

use cleat_protocol::{
    image_delivery::Image,
    limit::Rights,
    packet::{ChannelRole, SizeVote, DEFAULT_VIEW},
    provider::{
        DirtyState, TerminalGeometry, TerminalImageResource, TerminalInputEvent, TerminalRenderUpdate, TerminalResizeEvent,
        TerminalViewLink, ViewportCommand, ViewportCommandOutcome,
    },
};

use super::{
    input::input_event,
    provider::Wake,
    session::CleatSession,
    text::{copy_whole, str_to_ffi},
    types::*,
};
#[cfg(feature = "local-images")]
use crate::image_shm::create_shm;
use crate::{
    client::{Client, Stream},
    connection::Connection,
};

#[cfg(not(feature = "local-images"))]
fn create_shm(_: &[u8]) -> Result<Vec<u8>, String> {
    Err("unsupported image backing: this build has no shared memory".into())
}

/// Where an attachment is: its channel on a connection. The session's handle
/// and its views share one, so they move together when the session does.
pub(super) struct Place(Mutex<(Arc<Connection>, u32)>);

impl Place {
    pub(super) fn new(connection: Arc<Connection>, channel: u32) -> Arc<Self> {
        Arc::new(Self(Mutex::new((connection, channel))))
    }

    pub(super) fn get(&self) -> (Arc<Connection>, u32) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Take the attachment, with its views, to `connection`.
    pub(super) fn carry_to(&self, connection: Arc<Connection>) {
        let (left, channel) = self.get();
        let Some(attachment) = left.update(|client| client.release(channel)) else { return };
        let channel = connection.update(|client| client.carry(attachment));
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = (connection, channel);
    }
}

/// One view of an attachment and the images of the frame it last presented.
pub(super) struct AttachedView {
    pub(super) place: Arc<Place>,
    pub(super) view: u32,
    images: Vec<Image>,
    image_resources: Vec<TerminalImageResource>,
    links: Vec<TerminalViewLink>,
}

impl AttachedView {
    pub(super) fn new(place: Arc<Place>, view: u32) -> Self {
        Self { place, view, images: Vec::new(), image_resources: Vec::new(), links: Vec::new() }
    }

    /// Look at the client, which `read` is given with this channel and view.
    pub(super) fn read<R>(&self, read: impl FnOnce(&Client, u32, u32) -> R) -> R {
        let (connection, channel) = self.place.get();
        connection.read(|client| read(client, channel, self.view))
    }

    pub(super) fn update<R>(&self, update: impl FnOnce(&mut Client, u32, u32) -> R) -> R {
        let (connection, channel) = self.place.get();
        connection.update(|client| update(client, channel, self.view))
    }

    pub(super) fn act<R>(&self, act: impl FnOnce(&mut Client, u32, u32) -> Result<R, String>) -> Result<R, String> {
        let (connection, channel) = self.place.get();
        connection.act(|client| act(client, channel, self.view))
    }

    pub(super) fn role(&self) -> u32 {
        match self.read(Client::role) {
            Some(ChannelRole::Controller) => CLEAT_ROLE_CONTROLLER,
            Some(ChannelRole::Watcher) => CLEAT_ROLE_WATCHER,
            None => CLEAT_ROLE_UNKNOWN,
        }
    }

    pub(super) fn set_role(&self, role: u32, take: bool) -> bool {
        let Some(rights) = Some(role).filter(|role| *role != CLEAT_ROLE_UNKNOWN).and_then(|role| rights(role).ok()) else {
            return false;
        };
        self.act(|client, channel, view| client.request_rights(channel, view, rights, take)).is_ok()
    }

    pub(super) fn size_vote(&self) -> u32 {
        self.read(|client, channel, view| match client.role_state(channel, view).map(|state| state.size_vote) {
            _ if client.role(channel, view) != Some(ChannelRole::Controller) => CLEAT_SIZE_VOTE_NONE,
            Some(SizeVote::Counted) => CLEAT_SIZE_VOTE_COUNTED,
            Some(SizeVote::Lapsed) => CLEAT_SIZE_VOTE_LAPSED,
            Some(SizeVote::None) | None => CLEAT_SIZE_VOTE_NONE,
        })
    }

    pub(super) fn drives(&self) -> bool {
        self.read(Client::drives)
    }

    pub(super) fn exclusive(&self) -> bool {
        self.read(Client::is_exclusive)
    }

    pub(super) fn limited(&self) -> bool {
        self.read(|client, channel, view| client.role_state(channel, view).is_some_and(|state| state.limited))
    }

    pub(super) fn connection_state(&self) -> u32 {
        match self.read(Client::stream) {
            Stream::Connecting => CLEAT_SESSION_CONNECTING,
            Stream::Streaming => CLEAT_SESSION_STREAMING,
            Stream::Disconnected => CLEAT_SESSION_DISCONNECTED,
            Stream::Closed => CLEAT_SESSION_CLOSED,
        }
    }

    pub(super) fn resize(&self, cols: u16, rows: u16) -> bool {
        self.update(|client, channel, view| client.resize(channel, view, cols.max(1), rows.max(1)))
    }

    pub(super) fn set_cell_size(&self, geometry: TerminalGeometry) -> bool {
        let (width, height) = geometry_cell_size_to_backend(geometry);
        self.update(|client, channel, view| client.set_cell_size(channel, view, width as f32, height as f32))
    }

    pub(super) fn input(&self, event: TerminalInputEvent) -> bool {
        self.act(|client, channel, view| client.input(channel, view, event)).is_ok()
    }

    pub(super) fn dirty(&self) -> DirtyState {
        self.read(Client::dirty)
    }

    /// The next frame for this view, or a clean update repeating the last one.
    pub(super) fn render_update(&mut self) -> Option<TerminalRenderUpdate> {
        let (frame, unchanged) = self.update(|client, channel, view| {
            let frame = client.take_frame(channel, view);
            let unchanged = if frame.is_none() { client.unchanged_frame(channel, view) } else { None };
            (frame, unchanged)
        });
        let Some(frame) = frame else { return unchanged };
        self.images = frame.images;
        self.image_resources = frame.update.image_resources.clone();
        self.links = frame.links;
        Some(frame.update)
    }

    /// The true outcome shows in the next frame, so a command that was sent
    /// is taken to have moved the view.
    pub(super) fn scroll(&self, command: ViewportCommand) -> ViewportCommandOutcome {
        match self.act(|client, channel, view| client.scroll(channel, view, command)) {
            Ok(()) => ViewportCommandOutcome::Moved,
            Err(_) => ViewportCommandOutcome::NoOp,
        }
    }

    pub(super) fn state_json(&self) -> Option<Vec<u8>> {
        self.read(|client, channel, view| {
            let state = client.view_state(channel, view)?;
            serde_json::to_vec(&serde_json::json!({ "role": client.role_state(channel, view), "view": state, "links": self.links })).ok()
        })
    }

    fn image(&self, image_id: u32, generation: u64) -> Option<&Image> {
        self.images.iter().find(|image| image.image_id == image_id && image.generation == generation)
    }

    pub(super) fn with_image_data(&self, image_id: u32, generation: u64, read: impl FnOnce(&[u8]) -> bool) -> bool {
        self.image(image_id, generation).is_some_and(|image| read(image.bytes()))
    }

    fn image_backing(&self, image_id: u32, generation: u64, kind: u32) -> Result<(CleatImageBacking, OwnedImageBacking), String> {
        let image = self
            .images
            .iter()
            .find(|image| image.image_id == image_id && image.generation == generation)
            .ok_or("image generation unavailable")?
            .clone();
        let resource = self
            .image_resources
            .iter()
            .find(|resource| resource.image_id == image_id && resource.generation == generation)
            .ok_or("image descriptor unavailable")?;
        let owned = match kind {
            CLEAT_IMAGE_BACKING_FILE => {
                let path = image.backing.path().ok_or("image generation has byte backing")?;
                OwnedImageBacking { name: path.as_os_str().as_encoded_bytes().to_vec(), _image: Some(image.clone()) }
            }
            CLEAT_IMAGE_BACKING_SHM => OwnedImageBacking { name: create_shm(image.bytes())?, _image: None },
            _ => return Err("unsupported image backing kind".into()),
        };
        let value = CleatImageBacking {
            size: std::mem::size_of::<CleatImageBacking>(),
            kind,
            name: owned.name.as_ptr(),
            name_len: owned.name.len(),
            width_px: resource.width_px,
            height_px: resource.height_px,
            format: resource.format,
            compression: resource.compression,
            data_len: resource.data_len,
        };
        Ok((value, owned))
    }
}

struct OwnedImageBacking {
    name: Vec<u8>,
    _image: Option<Image>,
}

/// What a handle has lent its caller: a render update, and image backings.
#[derive(Default)]
pub(super) struct Lent {
    update: Option<Box<OwnedRenderUpdate>>,
    backing_error: String,
    backings: HashMap<usize, OwnedImageBacking>,
}

impl Lent {
    pub(super) fn has_update(&self) -> bool {
        self.update.is_some()
    }

    pub(super) fn lend_update(&mut self, update: TerminalRenderUpdate, out: &mut CleatRenderUpdate) {
        let owned = OwnedRenderUpdate::from_update(update);
        *out = owned.update;
        self.update = Some(owned);
    }

    pub(super) fn release_update(&mut self) {
        self.update = None;
    }

    pub(super) fn virtual_placements(&self, count: &mut usize) -> *const CleatVirtualPlacement {
        let placements = self.update.as_ref().map_or(&[][..], |owned| &owned.virtual_placements);
        *count = placements.len();
        if placements.is_empty() {
            ptr::null()
        } else {
            placements.as_ptr()
        }
    }

    /// Lend an image of `view`'s frame.
    pub(super) fn lend_backing(
        &mut self,
        view: &AttachedView,
        (image_id, generation, kind): (u32, u64, u32),
        out: &mut CleatImageBacking,
    ) -> bool {
        self.backing_error.clear();
        match view.image_backing(image_id, generation, kind) {
            Ok((value, owned)) => {
                self.backings.insert(value.name as usize, owned);
                *out = value;
                true
            }
            Err(error) => {
                self.backing_error = error;
                false
            }
        }
    }

    pub(super) fn release_backing(&mut self, backing: &mut CleatImageBacking) {
        if !backing.name.is_null() {
            let removed = self.backings.remove(&(backing.name as usize));
            debug_assert!(removed.is_some(), "backing must be released once, on the handle that lent it");
        }
        *backing = CleatImageBacking::default();
    }

    pub(super) fn backing_error(&self) -> CleatStr {
        str_to_ffi(&self.backing_error)
    }
}

/// Counts the inputs a handle accepted.
pub(super) struct InputSequence(u64);

impl InputSequence {
    pub(super) fn new() -> Self {
        Self(1)
    }

    /// Send each event with `send`, and number those accepted. False when one
    /// was refused.
    ///
    /// # Safety
    /// As `cleat_session_send_input_batch`.
    pub(super) unsafe fn send(
        &mut self,
        events: *const CleatInputEvent,
        event_count: usize,
        out: *mut CleatInputResult,
        mut send: impl FnMut(TerminalInputEvent) -> bool,
    ) -> bool {
        if event_count > 0 && events.is_null() {
            return false;
        }
        let events = if event_count > 0 { unsafe { slice::from_raw_parts(events, event_count) } } else { &[] };
        let mut count = 0usize;
        for event in events {
            match unsafe { input_event(event) } {
                Ok(Some(event)) => {
                    if !send(event) {
                        return false;
                    }
                    count += 1;
                }
                Ok(None) => {}
                Err(_) => return false,
            }
        }
        let first_sequence = self.0;
        self.0 = first_sequence.saturating_add(u64::try_from(count).unwrap_or(u64::MAX));
        if let Some(out) = unsafe { out.as_mut() } {
            *out = CleatInputResult { first_sequence, count };
        }
        true
    }
}

/// The bytes at `bytes`, or `None` for a null pointer to some.
///
/// # Safety
/// `bytes` must be null or point to `size` readable bytes.
pub(super) unsafe fn raw_bytes(bytes: *const u8, size: usize) -> Option<TerminalInputEvent> {
    if size > 0 && bytes.is_null() {
        return None;
    }
    let bytes = if size > 0 { unsafe { slice::from_raw_parts(bytes, size) } } else { &[] };
    Some(TerminalInputEvent::RawBytes(bytes.to_vec()))
}

pub(super) fn rights(role: u32) -> Result<Rights, String> {
    match role {
        CLEAT_ROLE_UNKNOWN | CLEAT_ROLE_CONTROLLER => Ok(Rights::TypeAndSize),
        CLEAT_ROLE_TYPIST => Ok(Rights::Type),
        CLEAT_ROLE_WATCHER => Ok(Rights::Watch),
        other => Err(format!("unsupported role tag {other}")),
    }
}

/// A view's size as the daemon is told it.
pub(super) fn view_size(cols: u16, rows: u16, cell_width_px: f32, cell_height_px: f32) -> (TerminalGeometry, TerminalResizeEvent) {
    let (cols, rows) = (cols.max(1), rows.max(1));
    let geometry = TerminalGeometry::from_cell_size(cols, rows, cell_width_px, cell_height_px);
    let (width, height) = geometry_cell_size_to_backend(geometry);
    (geometry, TerminalResizeEvent { cols, rows, cell_width_px: width as f32, cell_height_px: height as f32 })
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatViewDesc {
    pub cols: u16,
    pub rows: u16,
    pub cell_width_px: f32,
    pub cell_height_px: f32,
    /// CLEAT_ROLE_UNKNOWN / CLEAT_ROLE_CONTROLLER request shared driving (the
    /// daemon may grant watcher while another view holds exclusive control);
    /// CLEAT_ROLE_WATCHER watches without voting on the grid size.
    pub role: u32,
}

pub struct CleatView {
    view: AttachedView,
    geometry: TerminalGeometry,
    inputs: InputSequence,
    wake: Wake,
    lent: Lent,
    close_reason: String,
}

impl Drop for CleatView {
    fn drop(&mut self) {
        self.view.update(|client, channel, view| drop(client.close_view(channel, view)));
    }
}

/// Open another view on a session's attachment. Null for an invalid desc, and
/// once the attachment is closed. It moves with the session.
/// On a daemon that predates views the view reports CLEAT_SESSION_CLOSED;
/// `cleat_view_close_reason` says why.
/// # Safety
/// `session` must be a live session handle; `desc` must be null or valid.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_open_view(session: *mut CleatSession, desc: *const CleatViewDesc) -> *mut CleatView {
    let Some(session) = (unsafe { session.as_ref() }) else {
        return ptr::null_mut();
    };
    let attached = session.attached();
    let desc = unsafe { desc.as_ref() }.copied().unwrap_or(CleatViewDesc { cols: 80, rows: 24, ..Default::default() });
    let Ok(rights) = rights(desc.role) else {
        return ptr::null_mut();
    };
    let (geometry, size) = view_size(desc.cols, desc.rows, desc.cell_width_px, desc.cell_height_px);
    let Some(view) = attached.view.update(|client, channel, _| client.open_view_with(channel, size, rights)) else {
        return ptr::null_mut();
    };
    Box::into_raw(Box::new(CleatView {
        view: AttachedView::new(Arc::clone(&attached.view.place), view),
        geometry,
        inputs: InputSequence::new(),
        wake: session.wake.clone(),
        lent: Lent::default(),
        close_reason: String::new(),
    }))
}

/// Close the session handle's own (default) view, leaving the attachment to
/// the views opened with `cleat_session_open_view`. Afterwards the session's
/// per-view calls (role, size, input, scrolling, render updates) fail and its
/// connection state reports CLEAT_SESSION_CLOSED; attachment calls (end, fixed
/// size, clipboard, transfer) keep working. A daemon that predates views
/// cannot close it and returns false.
/// # Safety
/// `session` must be a live session handle.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_close_default_view(session: *mut CleatSession) -> bool {
    let Some(session) = (unsafe { session.as_ref() }) else {
        return false;
    };
    session.attached().view.act(|client, channel, _| client.close_view(channel, DEFAULT_VIEW)).is_ok()
}

/// Close the view. Its attachment, other views and session handle stay open.
/// # Safety
/// `view` must be null or a view handle that has not been destroyed.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_destroy(view: *mut CleatView) {
    if !view.is_null() {
        drop(unsafe { Box::from_raw(view) });
    }
}

/// Like `cleat_session_connection_state`, for this view. CLEAT_SESSION_CLOSED
/// once the attachment closed or the view cannot be served.
/// # Safety
/// `view` must be null or a live view handle.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_connection_state(view: *const CleatView) -> u32 {
    unsafe { view.as_ref() }.map_or(CLEAT_SESSION_CLOSED, |view| view.view.connection_state())
}

/// Why the view is closed; empty while it is open. Borrowed until the next
/// call or the view's destruction.
/// # Safety
/// `view` and `out` must be valid.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_close_reason(view: *mut CleatView, out: *mut CleatStr) -> bool {
    let (Some(view), Some(out)) = (unsafe { view.as_mut() }, unsafe { out.as_mut() }) else {
        return false;
    };
    view.close_reason = view.view.read(|client, channel, view| client.closed_reason(channel, view).unwrap_or_default().to_string());
    *out = str_to_ffi(&view.close_reason);
    true
}

/// Granted role of this view (CLEAT_ROLE_*), UNKNOWN until the grant arrives.
/// # Safety
/// `view` must be null or a live view handle.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_role(view: *const CleatView) -> u32 {
    unsafe { view.as_ref() }.map_or(CLEAT_ROLE_UNKNOWN, |view| view.view.role())
}

/// Whether the view drives, or has asked to and has not been refused: its
/// input is sent.
/// # Safety
/// `view` must be null or a live view handle.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_drives(view: *const CleatView) -> bool {
    unsafe { view.as_ref() }.is_some_and(|view| view.view.drives())
}

/// Request shared driving, watching, or exclusive control (`take=true`) for
/// this view. Taking control demotes every other driving view, including the
/// other views of this attachment. The grant is asynchronous.
/// # Safety
/// `view` must be null or a live view handle.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_set_role(view: *mut CleatView, role: u32, take: bool) -> bool {
    unsafe { view.as_ref() }.is_some_and(|view| view.view.set_role(role, take))
}

/// Whether the view has a say in the terminal's size (`CLEAT_SIZE_VOTE_*`).
/// # Safety
/// `view` must be null or a live view handle.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_size_vote(view: *const CleatView) -> u32 {
    unsafe { view.as_ref() }.map_or(CLEAT_SIZE_VOTE_NONE, |view| view.view.size_vote())
}

/// Whether the connection's limit is why the view may do no more.
/// # Safety
/// `view` must be null or a live view handle.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_limited(view: *const CleatView) -> bool {
    unsafe { view.as_ref() }.is_some_and(|view| view.view.limited())
}

/// Whether the view has exclusive control, which a request without `take`
/// gives up.
/// # Safety
/// `view` must be null or a live view handle.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_exclusive(view: *const CleatView) -> bool {
    unsafe { view.as_ref() }.is_some_and(|view| view.view.exclusive())
}

/// `cleat_view_set_role(view, CLEAT_ROLE_CONTROLLER, true)`.
/// # Safety
/// `view` must be null or a live view handle.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_take_control(view: *mut CleatView) -> bool {
    unsafe { cleat_view_set_role(view, CLEAT_ROLE_CONTROLLER, true) }
}

/// The view's window in cells. A controller view votes with it on the shared
/// grid size; every view reconciles its window with the grid.
/// # Safety
/// `view` must be null or a live view handle.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_resize(view: *mut CleatView, cols: u16, rows: u16) -> bool {
    unsafe { view.as_ref() }.is_some_and(|view| view.view.resize(cols, rows))
}

/// # Safety
/// `view` must be null or a live view handle; `geometry` must be null or valid.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_update_geometry(view: *mut CleatView, geometry: *const CleatTerminalGeometry) -> bool {
    let (Some(view), Some(geometry)) = (unsafe { view.as_mut() }, unsafe { geometry.as_ref() }) else {
        return false;
    };
    let geometry = TerminalGeometry::from(*geometry);
    if view.geometry == geometry {
        return true;
    }
    if !view.view.set_cell_size(geometry) {
        return false;
    }
    view.geometry = geometry;
    view.wake.notify();
    true
}

/// # Safety
/// `view` must be null or a live view handle; `event` must be null or valid.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_send_input(view: *mut CleatView, event: *const CleatInputEvent) -> bool {
    unsafe { cleat_view_send_input_ex(view, event, ptr::null_mut()) }
}

/// Text, key presses, pastes and raw bytes from a controller view return that
/// view, and only that view, to live.
/// # Safety
/// `view` must be null or a live view handle; `event` must be null or valid;
/// `out` must be null or writable.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_send_input_ex(view: *mut CleatView, event: *const CleatInputEvent, out: *mut CleatInputResult) -> bool {
    !event.is_null() && unsafe { cleat_view_send_input_batch(view, event, 1, out) }
}

/// # Safety
/// `view` must be null or a live view handle. `events` must be null with
/// `event_count == 0` or point to `event_count` readable events; `out` must be
/// null or writable.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_send_input_batch(
    view: *mut CleatView,
    events: *const CleatInputEvent,
    event_count: usize,
    out: *mut CleatInputResult,
) -> bool {
    let Some(CleatView { view, inputs, .. }) = (unsafe { view.as_mut() }) else {
        return false;
    };
    unsafe { inputs.send(events, event_count, out, |event| view.input(event)) }
}

/// # Safety
/// `view` must be null or a live view handle; `bytes` must be null with
/// `size == 0` or point to `size` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_write_bytes(view: *mut CleatView, bytes: *const u8, size: usize) -> bool {
    let (Some(view), Some(bytes)) = (unsafe { view.as_ref() }, unsafe { raw_bytes(bytes, size) }) else {
        return false;
    };
    view.view.input(bytes)
}

/// Known dirty state of this view.
/// # Safety
/// `view` must be null or a live view handle.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_poll(view: *mut CleatView) -> CleatDirtyState {
    unsafe { cleat_view_dirty(view) }
}

/// # Safety
/// `view` must be null or a live view handle.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_dirty(view: *const CleatView) -> CleatDirtyState {
    unsafe { view.as_ref() }.map_or(CleatDirtyState::Full, |view| view.view.dirty().into())
}

/// # Safety
/// `view` must be null or a live view handle; `out` must be writable.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_scrollback_extent(view: *mut CleatView, out: *mut CleatScrollbackExtent) -> bool {
    let (Some(view), Some(out)) = (unsafe { view.as_ref() }, unsafe { out.as_mut() }) else {
        return false;
    };
    *out = scrollback_extent_to_ffi(view.view.read(Client::scrollback_extent));
    true
}

/// # Safety
/// `view` must be null or a live view handle; `out` must be writable.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_scrollbar_state(view: *mut CleatView, out: *mut CleatTerminalScrollbarState) -> bool {
    let (Some(view), Some(out)) = (unsafe { view.as_ref() }, unsafe { out.as_mut() }) else {
        return false;
    };
    *out = scrollbar_to_ffi(view.view.read(Client::scrollbar));
    true
}

/// Move this view's history position. A view in history gets its own render
/// updates; the attachment's other views stay live.
/// # Safety
/// `view` must be null or a live view handle; `command` must be valid; `out`
/// must be null or writable.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_scroll_viewport(
    view: *mut CleatView,
    command: *const CleatViewportCommand,
    out: *mut CleatViewportCommandResult,
) -> bool {
    let (Some(view), Some(command)) = (unsafe { view.as_ref() }, unsafe { command.as_ref() }.copied()) else {
        return false;
    };
    let outcome = match viewport_command_from_ffi(command) {
        Some(command) => view.view.scroll(command),
        None => ViewportCommandOutcome::Unsupported,
    };
    if let Some(out) = unsafe { out.as_mut() } {
        out.outcome = viewport_command_outcome_to_ffi(outcome);
    }
    true
}

/// The view's next render update, like `cleat_session_render_update`. A new
/// or returning live view first receives the whole grid. Only one update may
/// be live per view.
/// # Safety
/// `view` must be null or a live view handle; `out` must be writable.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_render_update(view: *mut CleatView, out: *mut CleatRenderUpdate) -> bool {
    let (Some(view), Some(out)) = (unsafe { view.as_mut() }, unsafe { out.as_mut() }) else {
        return false;
    };
    if view.lent.has_update() {
        return false;
    }
    let Some(mut update) = view.view.render_update() else {
        return false;
    };
    update.geometry = view.geometry;
    update.scrollbar = view.view.read(Client::scrollbar);
    view.lent.lend_update(update, out);
    true
}

/// # Safety
/// `view` must be null or a live view handle; `update` must be null or the
/// update `cleat_view_render_update` filled for this view.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_release_render_update(view: *mut CleatView, update: *mut CleatRenderUpdate) {
    if let Some(view) = unsafe { view.as_mut() } {
        view.lent.release_update();
    }
    if let Some(update) = unsafe { update.as_mut() } {
        *update = CleatRenderUpdate::default();
    }
}

/// Declarations of the outstanding render update, as for sessions.
/// # Safety
/// `view` must be null or a live view handle; `count` must be writable.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_render_update_virtual_placements(
    view: *mut CleatView,
    count: *mut usize,
) -> *const CleatVirtualPlacement {
    let Some(count) = (unsafe { count.as_mut() }) else {
        return ptr::null();
    };
    *count = 0;
    unsafe { view.as_ref() }.map_or(ptr::null(), |view| view.lent.virtual_placements(count))
}

/// Borrow the bytes of an image in the view's current frame.
/// # Safety
/// As `cleat_session_with_image_resource_data`, for a live view handle.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_with_image_resource_data(
    view: *mut CleatView,
    image_id: u32,
    generation: u64,
    callback: CleatImageResourceDataFn,
    user_data: *mut c_void,
) -> bool {
    let (Some(view), Some(callback)) = (unsafe { view.as_ref() }, callback) else {
        return false;
    };
    view.view.with_image_data(image_id, generation, |bytes| unsafe { callback(user_data, bytes.as_ptr(), bytes.len()) })
}

/// As `cleat_session_image_resource_backing`, for the view's current frame.
/// # Safety
/// `view` must be a live view handle and `out` writable. Release each success
/// once on this view.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_image_resource_backing(
    view: *mut CleatView,
    image_id: u32,
    generation: u64,
    kind: u32,
    out: *mut CleatImageBacking,
) -> bool {
    let (Some(view), Some(out)) = (unsafe { view.as_mut() }, unsafe { out.as_mut() }) else {
        return false;
    };
    view.lent.lend_backing(&view.view, (image_id, generation, kind), out)
}

/// # Safety
/// `view` must be a live view handle; `backing` must be an unreleased result
/// from this view (or a cleared result).
#[no_mangle]
pub unsafe extern "C" fn cleat_view_release_image_resource_backing(view: *mut CleatView, backing: *mut CleatImageBacking) {
    if let (Some(view), Some(backing)) = (unsafe { view.as_mut() }, unsafe { backing.as_mut() }) {
        view.lent.release_backing(backing);
    }
}

/// # Safety
/// `view` and `out` must be valid. Borrowed until the next backing request or
/// the view's destruction.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_image_resource_backing_error(view: *const CleatView, out: *mut CleatStr) -> bool {
    let (Some(view), Some(out)) = (unsafe { view.as_ref() }, unsafe { out.as_mut() }) else {
        return false;
    };
    *out = view.lent.backing_error();
    true
}

/// The view's role state, view status and current frame's links as UTF-8
/// JSON, like `cleat_session_attachment_state_json`.
/// # Safety
/// `view` and `out_len` must be valid; a non-null buffer must hold `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn cleat_view_state_json(view: *const CleatView, buffer: *mut u8, capacity: usize, out_len: *mut usize) -> bool {
    let (Some(view), Some(out_len)) = (unsafe { view.as_ref() }, unsafe { out_len.as_mut() }) else {
        return false;
    };
    view.view.state_json().is_some_and(|bytes| unsafe { copy_whole(&bytes, buffer, capacity, out_len) })
}

#[cfg(test)]
mod tests {
    use cleat_protocol::provider::TerminalVirtualPlacement;

    use super::*;

    // Virtual declarations share the update's borrow: they last until the
    // matching release.
    #[test]
    fn virtual_placements_last_as_long_as_the_lent_update() {
        let declarations = vec![TerminalVirtualPlacement {
            handle: 11,
            creation_order: 19,
            image_id: 7,
            generation: 23,
            placement_id: 0,
            placement_id_explicit: false,
            columns: 4,
            rows: 2,
            z: -5,
            source_x: 1,
            source_y: 2,
            source_width: 3,
            source_height: 4,
            x_offset_px: 5,
            y_offset_px: 6,
        }];
        let mut lent = Lent::default();
        let mut count = usize::MAX;
        assert!(lent.virtual_placements(&mut count).is_null());
        assert_eq!(count, 0);
        let update = TerminalRenderUpdate { virtual_placements: declarations.clone(), ..Default::default() };
        lent.lend_update(update, &mut CleatRenderUpdate::default());
        let borrowed = lent.virtual_placements(&mut count);
        assert_eq!(count, 1);
        assert_eq!(unsafe { *borrowed }, virtual_placement_to_ffi(&declarations[0]));
        assert_eq!(borrowed, lent.virtual_placements(&mut count));
        lent.release_update();
        assert!(lent.virtual_placements(&mut count).is_null());
        assert_eq!(count, 0);
    }
}
