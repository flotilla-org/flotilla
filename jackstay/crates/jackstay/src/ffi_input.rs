//! Public C ownership layer over the shared input implementation.
use std::{ffi::c_char, ptr, slice, str, time::Duration};

use crate::{
    ffi::*,
    ffi_local::{JsLocalConnection, take_connection},
    input::{
        transport::{Client, ConnectError, Server},
        *,
    },
};
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct JsInputGeometry {
    pub revision: u64,
    pub width: f64,
    pub height: f64,
}
impl From<Geometry> for JsInputGeometry {
    fn from(g: Geometry) -> Self {
        Self {
            revision: g.revision,
            width: g.width,
            height: g.height,
        }
    }
}
impl From<JsInputGeometry> for Geometry {
    fn from(g: JsInputGeometry) -> Self {
        Self {
            revision: g.revision,
            width: g.width,
            height: g.height,
        }
    }
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct JsInputConfig {
    pub modes: u32,
    pub capabilities: u32,
    pub max_events: u32,
    pub max_bytes: u32,
    pub max_text_bytes: u32,
    pub idle_timeout_ms: u32,
    pub independent_contributions: u32,
    pub interaction_cancel: u32,
    pub geometry: JsInputGeometry,
}
impl From<Config> for JsInputConfig {
    fn from(c: Config) -> Self {
        Self {
            modes: c.modes,
            capabilities: c.capabilities,
            max_events: c.max_events as u32,
            max_bytes: c.max_bytes as u32,
            max_text_bytes: c.max_text_bytes as u32,
            idle_timeout_ms: c.idle_timeout.as_millis() as u32,
            independent_contributions: u32::from(c.independent_contributions),
            interaction_cancel: u32::from(c.interaction_cancel),
            geometry: c.geometry.into(),
        }
    }
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct JsInputEvent {
    pub kind: u32,
    pub action: u32,
    pub key_kind: u32,
    pub modifiers: u32,
    pub press: u64,
    pub geometry_revision: u64,
    pub button: u32,
    pub scroll_unit: u32,
    pub x: f64,
    pub y: f64,
    pub pointer_x: f64,
    pub pointer_y: f64,
    pub key: [c_char; 64],
    pub text: *const u8,
    pub text_len: usize,
    pub scroll_phase: u32,
    pub scroll_momentum_phase: u32,
    pub scroll_inverted_from_device: u32,
}
impl Default for JsInputEvent {
    fn default() -> Self {
        Self {
            kind: 0,
            action: 0,
            key_kind: 0,
            modifiers: 0,
            press: 0,
            geometry_revision: 0,
            button: 0,
            scroll_unit: 0,
            x: 0.,
            y: 0.,
            pointer_x: 0.,
            pointer_y: 0.,
            key: [0; 64],
            text: ptr::null(),
            text_len: 0,
            scroll_phase: 0,
            scroll_momentum_phase: 0,
            scroll_inverted_from_device: 0,
        }
    }
}
#[repr(C)]
#[derive(Default)]
pub struct JsInputOperation {
    pub controller: u64,
    pub epoch: u64,
    pub sequence: u64,
    pub scope: u32,
    pub reason: u32,
    pub mode: u32,
    pub reserved: u32,
    pub event: JsInputEvent,
}
#[repr(C)]
#[derive(Default)]
pub struct JsInputStatus {
    pub kind: u32,
    pub result: i32,
    pub sequence: u64,
    pub epoch: u64,
    pub reason: u32,
    pub clean: u32,
    pub geometry: JsInputGeometry,
}
pub struct JsInputTarget(pub(crate) Target);
pub struct JsInputServer {
    pub(crate) _server: Server,
}
pub struct JsInputClient(pub(crate) Client);
/// A superseded-motion count in `JsInputStatus::sequence`, matching the C header.
pub const JS_INPUT_COALESCED: u32 = 5;
pub struct JsInputWork {
    target: Target,
    work: Work,
}
pub(crate) fn status(e: Error) -> JsStatus {
    match e {
        Error::Invalid => JS_STATUS_INVALID_ARGUMENT,
        Error::Unsupported => JS_STATUS_UNSUPPORTED,
        Error::Busy => JS_STATUS_DRAINING,
        Error::Closed => JS_STATUS_CLOSED,
        Error::Stale => JS_STATUS_STALE,
        Error::Overflow => JS_STATUS_CAPACITY,
        Error::CleanupFailed => JS_STATUS_RECOVERY_REQUIRED,
    }
}
fn result(r: Result<(), Error>) -> JsStatus {
    r.map_or_else(status, |_| JS_STATUS_OK)
}
pub(crate) fn mode(v: u32) -> Option<Mode> {
    match v {
        1 => Some(Mode::Physical),
        2 => Some(Mode::SourceText),
        4 => Some(Mode::Cooperative),
        _ => None,
    }
}
fn reason(r: Reason) -> u32 {
    match r {
        Reason::Focus => 1,
        Reason::Geometry => 2,
        Reason::Disconnect => 3,
        Reason::Expired => 4,
        Reason::Overflow => 5,
        Reason::Execution => 6,
    }
}
fn outcome(v: u32) -> Option<Outcome> {
    match v {
        0 => Some(Outcome::Executed),
        1 => Some(Outcome::Rejected),
        2 => Some(Outcome::Unsupported),
        3 => Some(Outcome::Partial),
        4 => Some(Outcome::Uncertain),
        _ => None,
    }
}
fn outcome_code(o: Outcome) -> i32 {
    match o {
        Outcome::Executed => 0,
        Outcome::Rejected => 1,
        Outcome::Unsupported => 2,
        Outcome::Partial => 3,
        Outcome::Uncertain => 4,
    }
}
fn action(v: u32) -> Result<Action, Error> {
    match v {
        1 => Ok(Action::Down),
        2 => Ok(Action::Up),
        3 => Ok(Action::Repeat),
        _ => Err(Error::Invalid),
    }
}
fn action_code(a: Action) -> u32 {
    match a {
        Action::Down => 1,
        Action::Up => 2,
        Action::Repeat => 3,
    }
}
pub(crate) unsafe fn event(e: &JsInputEvent) -> Result<Event, Error> {
    if e.kind != 5 && (e.scroll_phase != 0 || e.scroll_momentum_phase != 0 || e.scroll_inverted_from_device != 0) {
        return Err(Error::Invalid);
    }
    let p = Position {
        revision: e.geometry_revision,
        x: e.x,
        y: e.y,
    };
    Ok(match e.kind {
        1 => {
            let n = e.key.iter().position(|&b| b == 0).ok_or(Error::Invalid)?;
            let bytes: Vec<u8> = e.key[..n].iter().map(|&b| b as u8).collect();
            let name = str::from_utf8(&bytes).map_err(|_| Error::Invalid)?.to_owned();
            let key = match e.key_kind {
                1 => Key::Physical(name),
                2 => Key::Logical(name),
                _ => return Err(Error::Invalid),
            };
            Event::Key {
                press: e.press,
                action: action(e.action)?,
                key,
                modifiers: e.modifiers,
            }
        }
        2 => {
            if e.text.is_null() || e.text_len == 0 || e.text_len > 16384 {
                return Err(Error::Invalid);
            }
            // SAFETY: C caller supplies a readable text_len-byte buffer.
            let text = str::from_utf8(unsafe { slice::from_raw_parts(e.text, e.text_len) })
                .map_err(|_| Error::Invalid)?
                .to_owned();
            Event::Text(text)
        }
        3 => Event::Motion(p),
        4 => Event::Button {
            button: e.button,
            action: action(e.action)?,
            position: p,
        },
        5 => Event::Scroll {
            phase: match e.scroll_phase {
                0 => None,
                1 => Some(ScrollPhase::None),
                2 => Some(ScrollPhase::MayBegin),
                3 => Some(ScrollPhase::Began),
                4 => Some(ScrollPhase::Stationary),
                5 => Some(ScrollPhase::Changed),
                6 => Some(ScrollPhase::Ended),
                7 => Some(ScrollPhase::Cancelled),
                _ => return Err(Error::Invalid),
            },
            momentum_phase: match e.scroll_momentum_phase {
                0 => None,
                1 => Some(MomentumPhase::None),
                2 => Some(MomentumPhase::Began),
                3 => Some(MomentumPhase::Changed),
                4 => Some(MomentumPhase::Ended),
                _ => return Err(Error::Invalid),
            },
            inverted_from_device: match e.scroll_inverted_from_device {
                0 => None,
                1 => Some(false),
                2 => Some(true),
                _ => return Err(Error::Invalid),
            },
            x: e.x,
            y: e.y,
            unit: match e.scroll_unit {
                1 => ScrollUnit::Pixel,
                2 => ScrollUnit::Line,
                3 => ScrollUnit::Page,
                _ => return Err(Error::Invalid),
            },
            position: Position {
                revision: e.geometry_revision,
                x: e.pointer_x,
                y: e.pointer_y,
            },
        },
        _ => return Err(Error::Invalid),
    })
}
fn describe(e: &Event) -> JsInputEvent {
    let mut out = JsInputEvent::default();
    let position = match e {
        Event::Key {
            press,
            action,
            key,
            modifiers,
        } => {
            out.kind = 1;
            out.press = *press;
            out.action = action_code(*action);
            out.modifiers = *modifiers;
            let name = match key {
                Key::Physical(n) => {
                    out.key_kind = 1;
                    n
                }
                Key::Logical(n) => {
                    out.key_kind = 2;
                    n
                }
            };
            for (dst, src) in out.key.iter_mut().zip(name.bytes()) {
                *dst = src as c_char;
            }
            None
        }
        Event::Text(t) => {
            out.kind = 2;
            out.text = t.as_ptr();
            out.text_len = t.len();
            None
        }
        Event::Motion(p) => {
            out.kind = 3;
            Some(p)
        }
        Event::Button { button, action, position } => {
            out.kind = 4;
            out.button = *button;
            out.action = action_code(*action);
            Some(position)
        }
        Event::Scroll {
            x,
            y,
            unit,
            position,
            phase,
            momentum_phase,
            inverted_from_device,
        } => {
            out.scroll_phase = phase.map_or(0, |p| match p {
                ScrollPhase::None => 1,
                ScrollPhase::MayBegin => 2,
                ScrollPhase::Began => 3,
                ScrollPhase::Stationary => 4,
                ScrollPhase::Changed => 5,
                ScrollPhase::Ended => 6,
                ScrollPhase::Cancelled => 7,
            });
            out.scroll_momentum_phase = momentum_phase.map_or(0, |p| match p {
                MomentumPhase::None => 1,
                MomentumPhase::Began => 2,
                MomentumPhase::Changed => 3,
                MomentumPhase::Ended => 4,
            });
            out.scroll_inverted_from_device = inverted_from_device.map_or(0, |v| if v { 2 } else { 1 });
            out.kind = 5;
            out.x = *x;
            out.y = *y;
            out.scroll_unit = match unit {
                ScrollUnit::Pixel => 1,
                ScrollUnit::Line => 2,
                ScrollUnit::Page => 3,
            };
            out.geometry_revision = position.revision;
            out.pointer_x = position.x;
            out.pointer_y = position.y;
            None
        }
    };
    if let Some(p) = position {
        out.geometry_revision = p.revision;
        out.x = p.x;
        out.y = p.y;
    }
    out
}
/// # Safety
/// `out` is null or writable, correctly aligned storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_config_default(out: *mut JsInputConfig) {
    if let Some(out) = unsafe { out.as_mut() } {
        *out = Config::default().into();
    }
}
/// # Safety
/// Config is readable; out is writable and null. Arguments are disjoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_target_create(config: *const JsInputConfig, out: *mut *mut JsInputTarget) -> JsStatus {
    let (Some(c), Some(out)) = (unsafe { config.as_ref() }, unsafe { out.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if !out.is_null() || c.independent_contributions > 1 || c.interaction_cancel > 1 {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    let c = Config {
        modes: c.modes,
        capabilities: c.capabilities,
        max_events: c.max_events as usize,
        max_bytes: c.max_bytes as usize,
        max_text_bytes: c.max_text_bytes as usize,
        idle_timeout: Duration::from_millis(c.idle_timeout_ms.into()),
        geometry: c.geometry.into(),
        independent_contributions: c.independent_contributions != 0,
        interaction_cancel: c.interaction_cancel != 0,
    };
    match Target::new(c) {
        Ok(t) => {
            *out = Box::into_raw(Box::new(JsInputTarget(t)));
            JS_STATUS_OK
        }
        Err(e) => status(e),
    }
}
/// # Safety
/// Target is live; fd owns a connected Unix stream. Out is writable and null.
/// After basic checks, fd is consumed on every outcome. Arguments are disjoint.
#[cfg(unix)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_target_serve(target: *mut JsInputTarget, fd: *mut i32, out: *mut *mut JsInputServer) -> JsStatus {
    let (Some(t), Some(fd), Some(out)) = (unsafe { target.as_ref() }, unsafe { fd.as_mut() }, unsafe { out.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if *fd < 0 || !out.is_null() {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    let Ok(stream) = (unsafe { crate::ffi_acquisition::setup_server::take_stream(fd) }) else {
        return JS_STATUS_ERROR;
    };
    match Server::start(t.0.clone(), stream) {
        Ok(s) => {
            *out = Box::into_raw(Box::new(JsInputServer { _server: s }));
            JS_STATUS_OK
        }
        Err(_) => JS_STATUS_ERROR,
    }
}
/// Serve input on a Local Endpoint connection the host accepted and authorized.
/// # Safety
/// Target is live; connection points to a live, exclusively owned connection
/// handle; out is writable and null. After basic checks the connection is
/// consumed and nulled on every outcome. Arguments are disjoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_target_serve_local(
    target: *mut JsInputTarget,
    connection: *mut *mut JsLocalConnection,
    out: *mut *mut JsInputServer,
) -> JsStatus {
    let (Some(t), Some(out)) = (unsafe { target.as_ref() }, unsafe { out.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if !out.is_null() {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    let Some(connection) = (unsafe { take_connection(connection) }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    match Server::start(t.0.clone(), connection.stream) {
        Ok(s) => {
            *out = Box::into_raw(Box::new(JsInputServer { _server: s }));
            JS_STATUS_OK
        }
        Err(_) => JS_STATUS_ERROR,
    }
}
/// # Safety
/// Target is live, out writable and null. Host continues pumping during cleanup.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_target_next(target: *mut JsInputTarget, out: *mut *mut JsInputWork) -> JsStatus {
    let (Some(t), Some(out)) = (unsafe { target.as_ref() }, unsafe { out.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if !out.is_null() {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    match t.0.next() {
        Some(work) => {
            *out = Box::into_raw(Box::new(JsInputWork { target: t.0.clone(), work }));
            JS_STATUS_OK
        }
        None => JS_STATUS_EMPTY,
    }
}
/// # Safety
/// Work is live; out writable and disjoint. Returned text borrows work.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_work_describe(work: *const JsInputWork, out: *mut JsInputOperation) -> JsStatus {
    let (Some(w), Some(out)) = (unsafe { work.as_ref() }, unsafe { out.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    *out = JsInputOperation {
        mode: w.work.mode.bit(),
        controller: w.work.controller,
        epoch: w.work.epoch,
        sequence: w.work.sequence,
        ..Default::default()
    };
    match &w.work.operation {
        Operation::Event(e) => out.event = describe(e),
        Operation::Cleanup { scope, reason: r } => {
            out.event.kind = 6;
            out.scope = match scope {
                Scope::All => 1,
                Scope::Pointer => 2,
            };
            out.reason = reason(*r);
        }
    }
    JS_STATUS_OK
}
/// # Safety
/// Work points to a live, exclusively owned handle. Valid outcome consumes it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_work_complete(work: *mut *mut JsInputWork, value: u32) -> JsStatus {
    let (Some(slot), Some(outcome)) = (unsafe { work.as_mut() }, outcome(value)) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if slot.is_null() {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    // SAFETY: caller transfers this unique allocation; null the owning slot.
    let w = unsafe { Box::from_raw(std::mem::replace(slot, ptr::null_mut())) };
    result(w.target.complete(w.work.id, outcome))
}
/// # Safety
/// Target is live and geometry readable; destruction cannot race this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_target_geometry(target: *mut JsInputTarget, g: *const JsInputGeometry) -> JsStatus {
    let (Some(t), Some(g)) = (unsafe { target.as_ref() }, unsafe { g.as_ref() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    result(t.0.set_geometry((*g).into()))
}
/// # Safety
/// Target is live; host has independently resolved failed executor cleanup.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_target_resolve(target: *mut JsInputTarget) -> JsStatus {
    let Some(t) = (unsafe { target.as_ref() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    result(t.0.resolve_failed_cleanup())
}
/// # Safety
/// Target slot is writable and owns its handle; no concurrent calls on destruction.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_target_destroy(target: *mut *mut JsInputTarget) -> JsStatus {
    let Some(slot) = (unsafe { target.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    let Some(t) = (unsafe { slot.as_ref() }) else { return JS_STATUS_OK };
    if t.0.failed() {
        return JS_STATUS_RECOVERY_REQUIRED;
    }
    if !t.0.idle() {
        return JS_STATUS_DRAINING;
    }
    // SAFETY: idle target, sole C owner; workers retain independent Rust references.
    drop(unsafe { Box::from_raw(std::mem::replace(slot, ptr::null_mut())) });
    JS_STATUS_OK
}
/// # Safety
/// Slot is writable and exclusively owns a server handle, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_server_destroy(server: *mut *mut JsInputServer) {
    if let Some(slot) = unsafe { server.as_mut() }
        && !slot.is_null()
    {
        drop(unsafe { Box::from_raw(std::mem::replace(slot, ptr::null_mut())) });
    }
}
/// # Safety
/// Fd exclusively owns a connected Unix stream; out writable and null. Consumes
/// fd after basic checks on every outcome. Blocks for bounded admission.
#[cfg(unix)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_client_connect(fd: *mut i32, value: u32, out: *mut *mut JsInputClient) -> JsStatus {
    let (Some(fd), Some(mode), Some(out)) = (unsafe { fd.as_mut() }, mode(value), unsafe { out.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if *fd < 0 || !out.is_null() {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    let Ok(stream) = (unsafe { crate::ffi_acquisition::setup_server::take_stream(fd) }) else {
        return JS_STATUS_ERROR;
    };
    connect_client(stream, mode, out)
}
fn connect_client(stream: crate::local::Stream, mode: Mode, out: &mut *mut JsInputClient) -> JsStatus {
    match Client::connect(stream, mode) {
        Ok(c) => {
            *out = Box::into_raw(Box::new(JsInputClient(c)));
            JS_STATUS_OK
        }
        Err(ConnectError::Admission(e)) => status(e),
        Err(_) => JS_STATUS_ERROR,
    }
}
/// Request input control on a verified Local Endpoint connection.
/// # Safety
/// Connection points to a live, exclusively owned connection handle; out is
/// writable and null. After basic checks the connection is consumed and nulled
/// on every outcome. Blocks for bounded admission.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_client_connect_local(
    connection: *mut *mut JsLocalConnection,
    value: u32,
    out: *mut *mut JsInputClient,
) -> JsStatus {
    let (Some(mode), Some(out)) = (mode(value), unsafe { out.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if !out.is_null() {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    let Some(connection) = (unsafe { take_connection(connection) }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    connect_client(connection.stream, mode, out)
}
/// # Safety
/// Client is live; all output pointers are writable and disjoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_client_describe(
    client: *const JsInputClient,
    out: *mut JsInputConfig,
    controller: *mut u64,
    epoch: *mut u64,
) -> JsStatus {
    let (Some(c), Some(out), Some(id), Some(epoch)) = (
        unsafe { client.as_ref() },
        unsafe { out.as_mut() },
        unsafe { controller.as_mut() },
        unsafe { epoch.as_mut() },
    ) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    let w = c.0.welcome();
    *out = w.config.into();
    *id = w.controller;
    *epoch = w.epoch;
    JS_STATUS_OK
}
/// # Safety
/// Client/event are live; text buffer readable for text_len; sequence writable and
/// disjoint. Event and text are copied before returning.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_client_send(client: *mut JsInputClient, e: *const JsInputEvent, sequence: *mut u64) -> JsStatus {
    let (Some(c), Some(e), Some(sequence)) = (unsafe { client.as_ref() }, unsafe { e.as_ref() }, unsafe { sequence.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    let e = match unsafe { event(e) } {
        Ok(e) => e,
        Err(e) => return status(e),
    };
    match c.0.send(e) {
        Ok(s) => {
            *sequence = s;
            JS_STATUS_OK
        }
        Err(e) => status(e),
    }
}
/// # Safety
/// Client is live; out writable and disjoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_client_poll(client: *mut JsInputClient, out: *mut JsInputStatus) -> JsStatus {
    let (Some(c), Some(out)) = (unsafe { client.as_ref() }, unsafe { out.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    let Some(s) = c.0.poll() else { return JS_STATUS_EMPTY };
    *out = JsInputStatus::default();
    match s {
        Status::Coalesced { count } => {
            out.kind = JS_INPUT_COALESCED;
            out.sequence = count;
        }
        Status::Completed { sequence, outcome } => {
            out.kind = 1;
            out.sequence = sequence;
            out.result = outcome_code(outcome);
        }
        Status::Rejected { sequence, error } => {
            out.kind = 2;
            out.sequence = sequence;
            out.result = status(error);
        }
        Status::Reset { epoch, geometry } => {
            out.kind = 3;
            out.epoch = epoch;
            out.geometry = geometry.into();
        }
        Status::Closed { reason: r, clean } => {
            out.kind = 4;
            out.reason = reason(r);
            out.clean = u32::from(clean);
        }
    }
    JS_STATUS_OK
}
/// # Safety
/// Client is live; destruction cannot race this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_client_reset(client: *mut JsInputClient) -> JsStatus {
    let Some(c) = (unsafe { client.as_ref() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    result(c.0.reset())
}
/// # Safety
/// Client is null or live; destruction cannot race this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_client_close(client: *mut JsInputClient) {
    if let Some(c) = unsafe { client.as_ref() } {
        c.0.close();
    }
}
/// # Safety
/// Client is null or live; destruction cannot race this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_client_finish(client: *mut JsInputClient) {
    if let Some(c) = unsafe { client.as_ref() } {
        c.0.finish();
    }
}
/// # Safety
/// Client is null or live; destruction cannot race this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_client_unsettled(client: *const JsInputClient) -> u64 {
    unsafe { client.as_ref() }.map_or(0, |c| c.0.unsettled())
}
/// # Safety
/// Slot is writable and exclusively owns its client handle, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_client_destroy(client: *mut *mut JsInputClient) {
    if let Some(slot) = unsafe { client.as_mut() }
        && !slot.is_null()
    {
        drop(unsafe { Box::from_raw(std::mem::replace(slot, ptr::null_mut())) });
    }
}

/// # Safety
/// Server is live; destruction cannot race this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_input_server_poll(server: *const JsInputServer) -> JsStatus {
    let Some(s) = (unsafe { server.as_ref() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if s._server.finished() { JS_STATUS_OK } else { JS_STATUS_EMPTY }
}
