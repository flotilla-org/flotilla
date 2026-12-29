//! A session handle: an attachment and its default view, or a session that
//! this process runs.
use std::{any::Any, ffi::c_void, ptr, sync::Arc};

use cleat_protocol::{
    packet::{ChannelRole, Resize, DEFAULT_VIEW},
    protocol::{AttachmentIdentity, AttachmentKind, ChildExit},
    provider::{TerminalGeometry, TerminalResizeEvent, ViewportCommandOutcome},
};

use super::{
    hosted::HostedSession,
    provider::{CleatProvider, Wake},
    text::{copy_whole, read_optional_utf8, str_to_ffi},
    types::*,
    view::{channel_role, raw_bytes, view_size, AttachedView, InputSequence, Lent},
};
use crate::{
    client::{Client, Program},
    connection::Connection,
};

pub struct CleatSession {
    pub(super) backend: Backend,
    geometry: TerminalGeometry,
    inputs: InputSequence,
    pub(super) wake: Wake,
    lent: Lent,
    host: Option<Box<dyn Any>>,
}

pub(super) enum Backend {
    Attached(AttachedSession),
    Hosted(Box<dyn HostedSession>),
}

/// An attachment and its default view. Dropping it detaches.
pub struct AttachedSession {
    pub(super) view: AttachedView,
    id: String,
    /// The connection is this session's own, and ends with it.
    owns_connection: bool,
}

impl AttachedSession {
    /// `view` is the default view's size and role; without it the attachment
    /// has no views, and never falls back to one on a daemon that predates
    /// them.
    pub fn open(
        connection: Arc<Connection>,
        id: String,
        identity: AttachmentIdentity,
        view: Option<(TerminalResizeEvent, ChannelRole)>,
    ) -> Result<Self, String> {
        let channel = connection.update(|client| client.attach(id.clone(), identity, view))?;
        Ok(Self { view: AttachedView::new(connection, channel, DEFAULT_VIEW), id, owns_connection: false })
    }

    /// End the connection with the session.
    pub fn owning_connection(self) -> Self {
        let mut session = self;
        session.owns_connection = true;
        session
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn connection(&self) -> &Connection {
        &self.view.connection
    }

    pub fn identity(&self) -> AttachmentIdentity {
        self.view.read(|client, channel, _| client.attachment(channel).map(|attachment| attachment.identity().clone())).unwrap_or_default()
    }

    pub fn has_other_views(&self) -> bool {
        self.view.read(|client, channel, _| client.attachment(channel).is_some_and(|attachment| attachment.has_other_views()))
    }
}

impl Drop for AttachedSession {
    fn drop(&mut self) {
        self.view.update(|client, channel, _| client.detach(channel));
        if self.owns_connection {
            self.view.connection.shutdown();
        }
    }
}

impl CleatSession {
    fn new(backend: Backend, geometry: TerminalGeometry, wake: Wake) -> Self {
        Self { backend, geometry, inputs: InputSequence::new(), wake, lent: Lent::default(), host: None }
    }

    pub fn hosted(hosted: Box<dyn HostedSession>, geometry: TerminalGeometry, wake: Wake) -> Self {
        Self::new(Backend::Hosted(hosted), geometry, wake)
    }

    /// Attach to the session `desc` names.
    ///
    /// # Safety
    ///
    /// `desc`'s text must be readable for the lengths it gives.
    pub unsafe fn attach(provider: &CleatProvider, desc: &CleatAttachDesc) -> Result<Self, String> {
        let connection = provider.connection().ok_or("provider has no daemon connection")?;
        let id = unsafe { read_optional_utf8(desc.id, desc.id_len) }
            .map_err(|err| format!("id is not valid UTF-8: {err}"))?
            .ok_or("attach requires a session id")?;
        let identity = unsafe { attachment_identity(desc) }?;
        let (geometry, size) = view_size(desc.cols, desc.rows, desc.cell_width_px, desc.cell_height_px);
        let view = if desc.role == CLEAT_ROLE_NO_VIEW { None } else { Some((size, channel_role(desc.role)?)) };
        let attached = AttachedSession::open(Arc::clone(connection), id, identity, view)?;
        Ok(Self::new(Backend::Attached(attached), geometry, provider.wake().clone()))
    }

    pub fn attached(&self) -> Option<&AttachedSession> {
        match &self.backend {
            Backend::Attached(attached) => Some(attached),
            Backend::Hosted(_) => None,
        }
    }

    /// The session this process runs, if it is a `T`.
    pub fn hosted_as<T: HostedSession>(&self) -> Option<&T> {
        match &self.backend {
            Backend::Attached(_) => None,
            Backend::Hosted(hosted) => (&**hosted as &dyn Any).downcast_ref(),
        }
    }

    /// Keep the handle and change what is behind it.
    pub fn move_to_daemon(&mut self, attached: AttachedSession) {
        self.backend = Backend::Attached(attached);
    }

    pub fn move_here(&mut self, hosted: Box<dyn HostedSession>) {
        self.backend = Backend::Hosted(hosted);
    }

    pub fn geometry(&self) -> TerminalGeometry {
        self.geometry
    }

    pub fn wake(&self) -> &Wake {
        &self.wake
    }

    pub fn has_lent_update(&self) -> bool {
        self.lent.has_update()
    }

    /// What whoever hosts sessions keeps with this one, if anything yet.
    pub fn host_ref<T: 'static>(&self) -> Option<&T> {
        self.host.as_ref()?.downcast_ref()
    }

    /// What whoever hosts sessions keeps with this one, made when first asked
    /// for.
    pub fn host<T: Default + 'static>(&mut self) -> &mut T {
        let host = self.host.get_or_insert_with(|| Box::<T>::default());
        host.downcast_mut().expect("one host keeps one type with a session")
    }
}

/// As whom to attach.
///
/// # Safety
///
/// `desc`'s text must be readable for the lengths it gives.
pub unsafe fn attachment_identity(desc: &CleatAttachDesc) -> Result<AttachmentIdentity, String> {
    let name = unsafe { read_optional_utf8(desc.attachment_name, desc.attachment_name_len) }
        .map_err(|err| format!("attachment name is not valid UTF-8: {err}"))?
        .unwrap_or_else(|| "provider".to_string());
    let kind = match desc.attachment_kind {
        CLEAT_ATTACHMENT_PRINCIPAL => AttachmentKind::Principal,
        CLEAT_ATTACHMENT_SUPERVISOR => AttachmentKind::Supervisor,
        CLEAT_ATTACHMENT_TOOL => AttachmentKind::Tool,
        other => return Err(format!("unsupported attachment kind tag {other}")),
    };
    Ok(AttachmentIdentity { kind, name })
}

/// Attach to a session by its id. If the daemon has no such session it reports
/// an error on the channel and the session surfaces `CLEAT_SESSION_CLOSED`.
///
/// # Safety
///
/// `provider` must be a valid provider pointer with a connection. `desc` must
/// point to a valid `CleatAttachDesc` with a non-empty id.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_attach(provider: *mut CleatProvider, desc: *const CleatAttachDesc) -> *mut CleatSession {
    let (Some(provider), Some(desc)) = (unsafe { provider.as_ref() }, unsafe { desc.as_ref() }) else {
        return ptr::null_mut();
    };
    unsafe { CleatSession::attach(provider, desc) }.map_or(ptr::null_mut(), |session| Box::into_raw(Box::new(session)))
}

/// Daemon session id (the identity used for attach-by-id and shown in the
/// directory). False for in-process and mock sessions, which have no daemon
/// identity.
///
/// # Safety
///
/// `session` must be a valid session pointer. `out` must point to writable
/// `CleatStr` storage. The returned pointer borrows from the session and stays
/// valid until the session is destroyed.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_id(session: *const CleatSession, out: *mut CleatStr) -> bool {
    let (Some(session), Some(out)) = (unsafe { session.as_ref() }, unsafe { out.as_mut() }) else {
        return false;
    };
    let Some(attached) = session.attached() else {
        return false;
    };
    *out = str_to_ffi(&attached.id);
    true
}

/// Granted attachment role (CLEAT_ROLE_*). In-process and mock sessions are
/// their own controllers. Daemon sessions report CLEAT_ROLE_UNKNOWN until the
/// daemon's grant arrives, then the granted role — which may change later
/// (another client can take control; the wake callback fires on the change).
///
/// # Safety
///
/// `session` must be a valid session pointer.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_role(session: *const CleatSession) -> u32 {
    unsafe { session.as_ref() }.map_or(CLEAT_ROLE_UNKNOWN, |session| match &session.backend {
        Backend::Hosted(_) => CLEAT_ROLE_CONTROLLER,
        Backend::Attached(attached) => attached.view.role(),
    })
}

/// Request exclusive control, demoting other driving attachments to watchers. The
/// grant lands asynchronously: poll `cleat_session_role` after the wake
/// callback fires. Returns false if the request could not be sent.
///
/// # Safety
///
/// `session` must be a valid session pointer.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_take_control(session: *mut CleatSession) -> bool {
    unsafe { cleat_session_set_role(session, CLEAT_ROLE_CONTROLLER, true) }
}

/// Request shared driving, watching, or exclusive control (`take=true`).
/// The grant is asynchronous. Releasing exclusivity uses Controller/false.
/// # Safety
/// `session` must be a valid session pointer.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_set_role(session: *mut CleatSession, role: u32, take: bool) -> bool {
    unsafe { session.as_ref() }.is_some_and(|session| match &session.backend {
        Backend::Hosted(_) => role == CLEAT_ROLE_CONTROLLER,
        Backend::Attached(attached) => attached.view.set_role(role, take),
    })
}

/// Set a shared fixed grid, or restore controller sizing with zero/zero.
/// Requires a driving daemon attachment; the resulting resize is asynchronous.
/// # Safety
/// `session` must be a valid session pointer.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_set_fixed_size(session: *mut CleatSession, cols: u16, rows: u16) -> bool {
    let Some(attached) = (unsafe { session.as_ref() }).and_then(CleatSession::attached) else {
        return false;
    };
    let fixed = match (cols, rows) {
        (0, 0) => None,
        (0, _) | (_, 0) => return false,
        (cols, rows) => Some(Resize { cols, rows }),
    };
    attached.view.connection.act(|client| client.set_fixed_size(attached.view.channel, fixed)).is_ok()
}

/// Copy attachment presence, view status and current frame's links as UTF-8 JSON.
/// A null buffer queries the required byte count (no trailing NUL).
/// # Safety
/// `session` and `out_len` must be valid; a non-null buffer must hold `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_attachment_state_json(
    session: *const CleatSession,
    buffer: *mut u8,
    capacity: usize,
    out_len: *mut usize,
) -> bool {
    let (Some(session), Some(out_len)) = (unsafe { session.as_ref() }, unsafe { out_len.as_mut() }) else {
        return false;
    };
    let state = session.attached().and_then(|attached| attached.view.state_json());
    state.is_some_and(|bytes| unsafe { copy_whole(&bytes, buffer, capacity, out_len) })
}

/// Connection state of the session's transport. In-process and mock sessions
/// are always `CLEAT_SESSION_STREAMING`. Daemon sessions report
/// `CLEAT_SESSION_CONNECTING` until the first render packet arrives,
/// `CLEAT_SESSION_DISCONNECTED` while the daemon connection is down (it
/// reconnects with backoff and recovers the stream), and
/// `CLEAT_SESSION_CLOSED` once the daemon reported the session gone.
/// Whether the program still runs is `cleat_session_program_state`.
///
/// # Safety
///
/// `session` must be a valid session pointer.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_connection_state(session: *const CleatSession) -> u32 {
    unsafe { session.as_ref() }.map_or(CLEAT_SESSION_CLOSED, |session| match &session.backend {
        Backend::Hosted(_) => CLEAT_SESSION_STREAMING,
        Backend::Attached(attached) => attached.view.connection_state(),
    })
}

/// Whether the session's program is still running. `CLEAT_PROGRAM_EXITED`
/// writes the exit status to `exit_code` (when non-null);
/// `CLEAT_PROGRAM_EXITED_STATUS_UNKNOWN` means the host saw the exit but not
/// its status. Mock sessions simulate a live program and always report
/// `CLEAT_PROGRAM_RUNNING`. In-process sessions report their own child. Daemon sessions
/// report the daemon's exit notice, which precedes `CLEAT_SESSION_CLOSED`;
/// they are `CLEAT_PROGRAM_UNKNOWN` while disconnected and when closed for
/// another reason (or by a daemon that predates the notice). Once exited, a
/// session's screen keeps its last frame: resizes no longer change it.
///
/// # Safety
///
/// `session` must be a valid session pointer; `exit_code` must be null or
/// writable.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_program_state(session: *const CleatSession, exit_code: *mut i32) -> u32 {
    let Some(session) = (unsafe { session.as_ref() }) else {
        return CLEAT_PROGRAM_UNKNOWN;
    };
    let program = match &session.backend {
        Backend::Hosted(hosted) => hosted.exit().map_or(Program::Running, Program::Exited),
        Backend::Attached(attached) => attached.view.read(|client, channel, _| client.program(channel)),
    };
    match program {
        Program::Unknown => CLEAT_PROGRAM_UNKNOWN,
        Program::Running => CLEAT_PROGRAM_RUNNING,
        Program::Exited(ChildExit::Unknown) => CLEAT_PROGRAM_EXITED_STATUS_UNKNOWN,
        Program::Exited(ChildExit::Code(code)) => {
            if let Some(out) = unsafe { exit_code.as_mut() } {
                *out = code;
            }
            CLEAT_PROGRAM_EXITED
        }
    }
}

/// # Safety
///
/// `session` must be null or a session handle that has not
/// already been destroyed.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_destroy(session: *mut CleatSession) {
    if !session.is_null() {
        drop(unsafe { Box::from_raw(session) });
    }
}

/// # Safety
///
/// `session` must be a valid session pointer.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_resize(session: *mut CleatSession, cols: u16, rows: u16) -> bool {
    unsafe { session.as_mut() }.is_some_and(|session| match &mut session.backend {
        Backend::Hosted(hosted) => hosted.resize(cols.max(1), rows.max(1)),
        Backend::Attached(attached) => attached.view.resize(cols, rows),
    })
}

/// # Safety
///
/// `session` must be a valid session pointer. `geometry`, when non-null, must
/// point to a valid `CleatTerminalGeometry` for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_update_geometry(session: *mut CleatSession, geometry: *const CleatTerminalGeometry) -> bool {
    let (Some(session), Some(geometry)) = (unsafe { session.as_mut() }, unsafe { geometry.as_ref() }) else {
        return false;
    };
    let geometry = TerminalGeometry::from(*geometry);
    if session.geometry == geometry {
        return true;
    }
    let accepted = match &mut session.backend {
        Backend::Hosted(hosted) => {
            let (width, height) = geometry_cell_size_to_backend(geometry);
            hosted.set_cell_size(width, height)
        }
        Backend::Attached(attached) => {
            let accepted = attached.view.set_cell_size(geometry);
            if accepted {
                session.wake.notify();
            }
            accepted
        }
    };
    if accepted {
        session.geometry = geometry;
    }
    accepted
}

/// # Safety
///
/// `session` must be a valid session pointer. `event`, when non-null, must
/// point to a valid `CleatInputEvent` for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_send_input(session: *mut CleatSession, event: *const CleatInputEvent) -> bool {
    unsafe { cleat_session_send_input_ex(session, event, ptr::null_mut()) }
}

/// # Safety
///
/// `session` must be a valid session pointer. `event`, when non-null, must
/// point to a valid `CleatInputEvent` for the duration of the call. `out`, when
/// non-null, must point to writable `CleatInputResult` storage.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_send_input_ex(
    session: *mut CleatSession,
    event: *const CleatInputEvent,
    out: *mut CleatInputResult,
) -> bool {
    !event.is_null() && unsafe { cleat_session_send_input_batch(session, event, 1, out) }
}

/// # Safety
///
/// `session` must be a valid session pointer. `events` must either be null with
/// `event_count == 0` or point to `event_count` readable `CleatInputEvent`
/// values. `out`, when non-null, must point to writable `CleatInputResult`
/// storage.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_send_input_batch(
    session: *mut CleatSession,
    events: *const CleatInputEvent,
    event_count: usize,
    out: *mut CleatInputResult,
) -> bool {
    let Some(CleatSession { backend, inputs, .. }) = (unsafe { session.as_mut() }) else {
        return false;
    };
    unsafe {
        inputs.send(events, event_count, out, |event| match backend {
            Backend::Hosted(hosted) => hosted.input(event),
            Backend::Attached(attached) => attached.view.input(event),
        })
    }
}

/// # Safety
///
/// `session` must be a valid session pointer. `bytes` must either be null with
/// `size == 0` or point to `size` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_write_bytes(session: *mut CleatSession, bytes: *const u8, size: usize) -> bool {
    let (Some(session), Some(bytes)) = (unsafe { session.as_mut() }, unsafe { raw_bytes(bytes, size) }) else {
        return false;
    };
    match &mut session.backend {
        Backend::Hosted(hosted) => hosted.input(bytes).is_some(),
        Backend::Attached(attached) => attached.view.input(bytes).is_some(),
    }
}

/// # Safety
///
/// `session` must be a valid session pointer.
///
/// Returns known dirty state. In-process sessions are progressed by their
/// provider-owned actor; this no longer pumps PTY output on the caller thread.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_poll(session: *mut CleatSession) -> CleatDirtyState {
    unsafe { cleat_session_dirty(session) }
}

/// # Safety
///
/// `session` must be a valid session pointer.
///
/// Returns already-known dirty state without pumping provider IO.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_dirty(session: *const CleatSession) -> CleatDirtyState {
    unsafe { session.as_ref() }.map_or(CleatDirtyState::Full, |session| {
        match &session.backend {
            Backend::Hosted(hosted) => hosted.dirty(),
            Backend::Attached(attached) => attached.view.dirty(),
        }
        .into()
    })
}

/// # Safety
///
/// `session` must be a valid session pointer. `generation` should be a render
/// generation returned by `cleat_session_snapshot`.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_mark_observed(session: *mut CleatSession, generation: u64) -> bool {
    unsafe { session.as_mut() }.is_some_and(|session| match &mut session.backend {
        Backend::Hosted(hosted) => hosted.mark_observed(generation),
        // Taking a frame is what observes it, and tells the daemon so.
        Backend::Attached(_) => true,
    })
}

/// # Safety
///
/// `session` must be a valid session pointer. `out` must point to writable
/// `CleatScrollbackExtent` storage.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_scrollback_extent(session: *mut CleatSession, out: *mut CleatScrollbackExtent) -> bool {
    let (Some(session), Some(out)) = (unsafe { session.as_ref() }, unsafe { out.as_mut() }) else {
        return false;
    };
    *out = scrollback_extent_to_ffi(match &session.backend {
        Backend::Hosted(hosted) => hosted.scrollback_extent(),
        Backend::Attached(attached) => attached.view.read(Client::scrollback_extent),
    });
    true
}

/// # Safety
///
/// `session` must be a valid session pointer. `out` must point to writable
/// `CleatTerminalScrollbarState` storage.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_scrollbar_state(session: *mut CleatSession, out: *mut CleatTerminalScrollbarState) -> bool {
    let (Some(session), Some(out)) = (unsafe { session.as_ref() }, unsafe { out.as_mut() }) else {
        return false;
    };
    *out = scrollbar_to_ffi(match &session.backend {
        Backend::Hosted(hosted) => hosted.scrollbar(),
        Backend::Attached(attached) => attached.view.read(Client::scrollbar),
    });
    true
}

/// # Safety
///
/// `session` must be a valid session pointer. `command` must point to a valid
/// `CleatViewportCommand`. `out`, when non-null, must point to writable
/// `CleatViewportCommandResult` storage.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_scroll_viewport(
    session: *mut CleatSession,
    command: *const CleatViewportCommand,
    out: *mut CleatViewportCommandResult,
) -> bool {
    let (Some(session), Some(command)) = (unsafe { session.as_mut() }, unsafe { command.as_ref() }.copied()) else {
        return false;
    };
    let outcome = match (viewport_command_from_ffi(command), &mut session.backend) {
        (None, _) => ViewportCommandOutcome::Unsupported,
        (Some(command), Backend::Hosted(hosted)) => hosted.scroll(command),
        (Some(command), Backend::Attached(attached)) => attached.view.scroll(command),
    };
    if let Some(out) = unsafe { out.as_mut() } {
        out.outcome = viewport_command_outcome_to_ffi(outcome);
    }
    true
}

/// # Safety
///
/// `session` must be a valid session pointer. `out` must point to writable
/// storage for a `CleatRenderUpdate`. Only one render update may be live per
/// session; callers must release the previous update before requesting another.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_render_update(session: *mut CleatSession, out: *mut CleatRenderUpdate) -> bool {
    let (Some(session), Some(out)) = (unsafe { session.as_mut() }, unsafe { out.as_mut() }) else {
        return false;
    };
    if session.lent.has_update() {
        return false;
    }
    let update = match &mut session.backend {
        Backend::Hosted(hosted) => hosted.render_update(),
        Backend::Attached(attached) => attached.view.render_update(),
    };
    let Some(mut update) = update else {
        return false;
    };
    update.geometry = session.geometry;
    session.lent.lend_update(update, out);
    true
}

/// Borrow the declarations belonging to the outstanding render_update.
/// # Safety
/// `session` must be a valid session pointer; `count` must be writable.
/// The result is valid until that render_update is released or the session destroyed.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_render_update_virtual_placements(
    session: *mut CleatSession,
    count: *mut usize,
) -> *const CleatVirtualPlacement {
    let Some(count) = (unsafe { count.as_mut() }) else {
        return ptr::null();
    };
    *count = 0;
    unsafe { session.as_ref() }.map_or(ptr::null(), |session| session.lent.virtual_placements(count))
}

/// # Safety
///
/// `session` must be a valid session pointer. `update` may be null; when
/// non-null, it must point to a `CleatRenderUpdate` previously filled by
/// `cleat_session_render_update` for this session.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_release_render_update(session: *mut CleatSession, update: *mut CleatRenderUpdate) {
    if let Some(session) = unsafe { session.as_mut() } {
        session.lent.release_update();
    }
    if let Some(update) = unsafe { update.as_mut() } {
        *update = CleatRenderUpdate::default();
    }
}

/// # Safety
///
/// `session` must be a valid session pointer. `callback`, when non-null, is
/// called synchronously with bytes borrowed from the terminal backend. The data
/// pointer is only valid for the duration of the callback. The callback must not
/// call back into this session.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_with_image_resource_data(
    session: *mut CleatSession,
    image_id: u32,
    generation: u64,
    callback: CleatImageResourceDataFn,
    user_data: *mut c_void,
) -> bool {
    let (Some(session), Some(callback)) = (unsafe { session.as_ref() }, callback) else {
        return false;
    };
    match &session.backend {
        Backend::Hosted(hosted) => {
            let user_data = user_data as usize;
            let read = move |bytes: &[u8]| unsafe { callback(user_data as *mut c_void, bytes.as_ptr(), bytes.len()) };
            hosted.with_image_data(image_id, generation, Box::new(read))
        }
        Backend::Attached(attached) => {
            attached.view.with_image_data(image_id, generation, |bytes| unsafe { callback(user_data, bytes.as_ptr(), bytes.len()) })
        }
    }
}

/// Acquire a client-chosen backing for a generation in the committed daemon view.
/// # Safety
/// `session` must be valid and `out` writable. Release each successful result
/// once on this session; its name is borrowed until release/session destruction.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_image_resource_backing(
    session: *mut CleatSession,
    image_id: u32,
    generation: u64,
    kind: u32,
    out: *mut CleatImageBacking,
) -> bool {
    let (Some(session), Some(out)) = (unsafe { session.as_mut() }, unsafe { out.as_mut() }) else {
        return false;
    };
    let view = match &session.backend {
        Backend::Attached(attached) => Some(&attached.view),
        Backend::Hosted(_) => None,
    };
    session.lent.lend_backing(view, (image_id, generation, kind), out)
}

/// # Safety
/// `session` must be valid; `backing` must be a successful, unreleased result
/// from this session (or a cleared result). SHM ownership stays with the caller.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_release_image_resource_backing(session: *mut CleatSession, backing: *mut CleatImageBacking) {
    if let (Some(session), Some(backing)) = (unsafe { session.as_mut() }, unsafe { backing.as_mut() }) {
        session.lent.release_backing(backing);
    }
}

/// # Safety
/// `session` must be valid and `out` writable. The error is borrowed until the
/// next backing request or session destruction.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_image_resource_backing_error(session: *const CleatSession, out: *mut CleatStr) -> bool {
    let (Some(session), Some(out)) = (unsafe { session.as_ref() }, unsafe { out.as_mut() }) else {
        return false;
    };
    *out = session.lent.backing_error();
    true
}
