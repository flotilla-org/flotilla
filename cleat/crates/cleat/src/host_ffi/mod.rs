//! The C interface of a process that hosts sessions: one that starts daemons
//! and the sessions on them, runs terminals itself, and moves sessions between
//! the two (`include/cleat_host.h`). It adds these to the client's handles
//! ([`cleat_client::ffi`]), which do the rest.
use std::{path::PathBuf, ptr};

use cleat_client::connection::Connection;
pub use cleat_client::ffi::*;
use cleat_protocol::{
    provider::{ProviderFeatures, TerminalGeometry, TerminalSnapshot},
    vt::{Rgb, TerminalColors, VtEngineKind},
};

use crate::{
    daemon_connection::RuntimeDaemon,
    proxy_command::ProxyTarget,
    runtime::{ChildEnvironmentPolicy, RuntimeLayout, TerminalSize},
    server::SessionService,
    session::{ensure_session_started, SessionStartOptions},
    vt,
};

mod in_process;
mod mock;
mod transfer;

use in_process::InProcessSession;
use mock::MockSession;
use transfer::Transfer;
pub use transfer::{cleat_session_adopt, cleat_session_hosting, cleat_session_transfer, cleat_session_transfer_error};

pub const CLEAT_PROVIDER_BACKEND_MOCK: u32 = 0;
pub const CLEAT_PROVIDER_BACKEND_IN_PROCESS: u32 = 1;
pub const CLEAT_PROVIDER_BACKEND_DAEMON: u32 = 2;
pub const CLEAT_PROVIDER_VT_DEFAULT: u32 = 0;
pub const CLEAT_PROVIDER_VT_PASSTHROUGH: u32 = 1;
pub const CLEAT_PROVIDER_VT_GHOSTTY: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CleatProviderDesc {
    pub abi_version: u32,
    pub requested_features: u32,
    pub backend: u32,
    pub runtime_root: *const u8,
    pub runtime_root_len: usize,
    pub daemon_name: *const u8,
    pub daemon_name_len: usize,
    pub directory_selectors: *const CleatStr,
    pub directory_selector_count: usize,
}

/// Which daemon `cleat proxy` relays to and which Cleat runs it (see
/// [`crate::proxy_command`]). `size` is `sizeof(cleat_proxy_target)`; later
/// versions may append fields. Empty strings are absent.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CleatProxyTarget {
    pub size: usize,
    /// The far end's Cleat, as one path; empty for `cleat` on its PATH.
    pub cleat: CleatStr,
    /// The daemon's name; empty for the default daemon.
    pub daemon: CleatStr,
    /// The daemon's runtime root; empty for the one Cleat discovers.
    pub runtime_root: CleatStr,
}

impl Default for CleatProxyTarget {
    fn default() -> Self {
        Self {
            size: std::mem::size_of::<Self>(),
            cleat: CleatStr::default(),
            daemon: CleatStr::default(),
            runtime_root: CleatStr::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatSessionDesc {
    pub cols: u16,
    pub rows: u16,
    pub cell_width_px: f32,
    pub cell_height_px: f32,
    pub vt_engine: u32,
    pub command: *const u8,
    pub command_len: usize,
    pub cwd: *const u8,
    pub cwd_len: usize,
    pub id: *const u8,
    pub id_len: usize,
    pub record: bool,
    pub colors: *const CleatSessionColors,
    pub tags: *const CleatStr,
    pub tag_count: usize,
    /// Requested attachment role for daemon sessions: CLEAT_ROLE_UNKNOWN /
    /// CLEAT_ROLE_CONTROLLER request control (the daemon may grant watcher if
    /// another controller holds exclusive control); CLEAT_ROLE_WATCHER attaches
    /// read-only; CLEAT_ROLE_NO_VIEW attaches with no default view. Ignored by
    /// other backends.
    pub role: u32,
    /// UTF-8 name used in seat status and watcher banners.
    pub attachment_name: *const u8,
    pub attachment_name_len: usize,
    /// CLEAT_ATTACHMENT_PRINCIPAL / SUPERVISOR / TOOL.
    pub attachment_kind: u32,
    /// Program and arguments run directly, with no shell or login profile.
    /// When `argc` is nonzero `command` must be empty. Creation only.
    pub argv: *const CleatStr,
    pub argc: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CleatSessionColors {
    pub size: usize,
    pub has_foreground: bool,
    pub foreground: CleatRgb,
    pub has_background: bool,
    pub background: CleatRgb,
    pub has_cursor: bool,
    pub cursor: CleatRgb,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatCell {
    pub graphemes: *const u32,
    pub grapheme_count: usize,
    pub fg: CleatRgb,
    pub bg: CleatRgb,
    pub flags: u32,
    pub width: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CleatSnapshot {
    pub cols: u16,
    pub rows: u16,
    pub geometry: CleatTerminalGeometry,
    pub viewport_kind: u32,
    pub scrollback_offset_rows: u64,
    pub scrollbar: CleatTerminalScrollbarState,
    pub terminal_modes: CleatTerminalModeState,
    pub render_generation: u64,
    pub cells: *const CleatCell,
    pub cell_count: usize,
    pub dirty_rows: *const u16,
    pub dirty_row_count: usize,
    pub cursor: CleatCursor,
    pub dirty: CleatDirtyState,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CleatViewportRequest {
    pub kind: u32,
    pub scrollback_offset_rows: u64,
}

/// What hosting keeps with a provider.
struct Host {
    backend: HostBackend,
    runtime_root: PathBuf,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HostBackend {
    Mock,
    InProcess,
    Daemon,
}

/// What hosting keeps with a session.
#[derive(Default)]
struct Hosting {
    transfer: Transfer,
    end_error: String,
    last_snapshot: Option<Box<OwnedSnapshot>>,
}

struct OwnedSnapshot {
    snapshot: CleatSnapshot,
    cells: Vec<CleatCell>,
    dirty_rows: Vec<u16>,
    _graphemes: Vec<Vec<u32>>,
    virtual_placements: Vec<CleatVirtualPlacement>,
}

impl OwnedSnapshot {
    fn from_snapshot(snapshot: TerminalSnapshot) -> Box<Self> {
        let graphemes: Vec<Vec<u32>> = snapshot.cells.iter().map(|cell| cell.graphemes.clone()).collect();
        let cells: Vec<CleatCell> = snapshot
            .cells
            .iter()
            .zip(graphemes.iter())
            .map(|(cell, graphemes)| CleatCell {
                graphemes: graphemes.as_ptr(),
                grapheme_count: graphemes.len(),
                fg: CleatRgb { r: cell.fg.r, g: cell.fg.g, b: cell.fg.b },
                bg: CleatRgb { r: cell.bg.r, g: cell.bg.g, b: cell.bg.b },
                flags: cell.flags.bits(),
                width: cell_width_tag(cell.width),
            })
            .collect();
        let mut owned = Box::new(Self {
            snapshot: CleatSnapshot {
                cols: snapshot.cols,
                rows: snapshot.rows,
                geometry: snapshot.geometry.into(),
                viewport_kind: viewport_kind_to_ffi(snapshot.viewport_kind),
                scrollback_offset_rows: snapshot.scrollback_offset_rows,
                scrollbar: scrollbar_to_ffi(snapshot.scrollbar),
                terminal_modes: terminal_modes_to_ffi(snapshot.terminal_modes),
                render_generation: snapshot.render_generation,
                cells: ptr::null(),
                cell_count: cells.len(),
                dirty_rows: ptr::null(),
                dirty_row_count: snapshot.dirty_rows.len(),
                cursor: cursor_to_ffi(snapshot.cursor),
                dirty: snapshot.dirty.into(),
            },
            cells,
            dirty_rows: snapshot.dirty_rows,
            virtual_placements: snapshot.virtual_placements.iter().map(virtual_placement_to_ffi).collect(),
            _graphemes: graphemes,
        });
        owned.snapshot.cells = owned.cells.as_ptr();
        owned.snapshot.dirty_rows = if owned.dirty_rows.is_empty() { ptr::null() } else { owned.dirty_rows.as_ptr() };
        owned
    }
}

/// # Safety
///
/// `desc` may be null. When non-null, it must point to a valid `CleatProviderDesc`.
#[no_mangle]
pub unsafe extern "C" fn cleat_provider_open(desc: *const CleatProviderDesc) -> *mut CleatProvider {
    let requested = unsafe { desc.as_ref() }.copied().unwrap_or(CleatProviderDesc {
        abi_version: CLEAT_PROVIDER_ABI_VERSION,
        requested_features: ProviderFeatures::CELL_SNAPSHOTS.bits(),
        backend: CLEAT_PROVIDER_BACKEND_MOCK,
        runtime_root: ptr::null(),
        runtime_root_len: 0,
        daemon_name: ptr::null(),
        daemon_name_len: 0,
        directory_selectors: ptr::null(),
        directory_selector_count: 0,
    });
    open_provider(requested).map_or(ptr::null_mut(), |provider| Box::into_raw(Box::new(provider)))
}

fn open_provider(requested: CleatProviderDesc) -> Option<CleatProvider> {
    if requested.abi_version != CLEAT_PROVIDER_ABI_VERSION {
        return None;
    }
    let backend = match requested.backend {
        CLEAT_PROVIDER_BACKEND_MOCK => HostBackend::Mock,
        CLEAT_PROVIDER_BACKEND_IN_PROCESS => HostBackend::InProcess,
        CLEAT_PROVIDER_BACKEND_DAEMON => HostBackend::Daemon,
        _ => return None,
    };
    let runtime_root = match unsafe { read_optional_utf8(requested.runtime_root, requested.runtime_root_len) }.ok()? {
        Some(path) => PathBuf::from(path),
        None => RuntimeLayout::discover().ok()?.root().to_path_buf(),
    };
    let daemon_name = unsafe { read_optional_utf8(requested.daemon_name, requested.daemon_name_len) }.ok()?;
    let selectors = unsafe { read_strings(requested.directory_selectors, requested.directory_selector_count) }.ok()?;
    let host = Box::new(Host { backend, runtime_root: runtime_root.clone() });
    if backend != HostBackend::Daemon {
        return Some(CleatProvider::new(None, Wake::default(), Some(host)));
    }
    let mut layout = RuntimeLayout::new(runtime_root);
    if let Some(name) = daemon_name {
        layout = layout.with_daemon(name).ok()?;
    }
    Some(CleatProvider::connect(Box::new(RuntimeDaemon(layout)), selectors, Some(host)))
}

/// The layout a connection's daemon runs under, if this process manages it.
fn managed_layout(connection: &Connection) -> Option<&RuntimeLayout> {
    (connection.opener() as &dyn std::any::Any).downcast_ref::<RuntimeDaemon>().map(|daemon| &daemon.0)
}

fn proxy_target_from_ffi(target: &CleatProxyTarget) -> Option<ProxyTarget> {
    if target.size < std::mem::size_of::<CleatProxyTarget>() {
        return None;
    }
    let read = |field: CleatStr| unsafe { read_optional_utf8(field.ptr, field.len) }.ok().map(Option::unwrap_or_default);
    Some(ProxyTarget { cleat: read(target.cleat)?, daemon: read(target.daemon)?, runtime_root: read(target.runtime_root)? })
}

/// The `cleat proxy` command line for `target`, quoted for a POSIX shell, as
/// UTF-8 with no NUL: what a route's far end runs (`ssh host <command>`, an
/// exec into a VM, …). Cleat chooses no route; the client builds its own argv
/// around this and opens it with `cleat_provider_open_transport`. `out_len`
/// receives the length; a null `buffer` queries it. False for a target that
/// isn't UTF-8, holds a NUL or has a `size` too small for this ABI, or when
/// `capacity` is too small.
///
/// # Safety
///
/// `target` must point to a valid `CleatProxyTarget` and `out_len` to a
/// `usize`. A non-null `buffer` must hold `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn cleat_proxy_command(
    target: *const CleatProxyTarget,
    buffer: *mut u8,
    capacity: usize,
    out_len: *mut usize,
) -> bool {
    let (Some(target), Some(out_len)) = (unsafe { target.as_ref() }, unsafe { out_len.as_mut() }) else {
        return false;
    };
    let command = proxy_target_from_ffi(target).and_then(|target| target.shell_command().ok());
    command.is_some_and(|command| unsafe { copy_whole(command.as_bytes(), buffer, capacity, out_len) })
}

/// # Safety
///
/// `provider` must be a valid provider pointer. `desc` may be null. When
/// non-null, it must point to a valid `CleatSessionDesc`.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_create(provider: *mut CleatProvider, desc: *const CleatSessionDesc) -> *mut CleatSession {
    let Some(provider) = (unsafe { provider.as_ref() }) else {
        return ptr::null_mut();
    };
    let desc = unsafe { desc.as_ref() }.copied().unwrap_or(CleatSessionDesc {
        cols: 80,
        rows: 24,
        cell_width_px: 0.0,
        cell_height_px: 0.0,
        vt_engine: 0,
        command: ptr::null(),
        command_len: 0,
        cwd: ptr::null(),
        cwd_len: 0,
        id: ptr::null(),
        id_len: 0,
        record: false,
        colors: ptr::null(),
        tags: ptr::null(),
        tag_count: 0,
        role: CLEAT_ROLE_UNKNOWN,
        attachment_name: ptr::null(),
        attachment_name_len: 0,
        attachment_kind: CLEAT_ATTACHMENT_TOOL,
        argv: ptr::null(),
        argc: 0,
    });
    create_session(provider, desc).map_or(ptr::null_mut(), |session| Box::into_raw(Box::new(session)))
}

fn create_session(provider: &CleatProvider, desc: CleatSessionDesc) -> Result<CleatSession, String> {
    let host = provider.host::<Host>().ok_or("sessions cannot be created over a remote transport; create them on the daemon's host")?;
    let identity = unsafe { attachment_identity(&attach_desc(desc, "")) }?;
    let (cols, rows) = (desc.cols.max(1), desc.rows.max(1));
    let geometry = TerminalGeometry::from_cell_size(cols, rows, desc.cell_width_px, desc.cell_height_px);
    let wake = provider.wake().clone();
    let mut session = match host.backend {
        HostBackend::Mock => CleatSession::hosted(Box::new(MockSession::new(cols, rows, wake.clone())), geometry, wake),
        HostBackend::InProcess => {
            let hosted = InProcessSession::spawn(&host.runtime_root, desc, geometry, &wake)?;
            CleatSession::hosted(Box::new(hosted), geometry, wake)
        }
        HostBackend::Daemon => create_daemon_session(provider, desc)?,
    };
    session.host::<Hosting>().transfer = Transfer::new(host.runtime_root.clone(), identity);
    Ok(session)
}

/// The attachment that `desc` asks for, to the session named `id`.
fn attach_desc(desc: CleatSessionDesc, id: &str) -> CleatAttachDesc {
    CleatAttachDesc {
        id: id.as_ptr(),
        id_len: id.len(),
        cols: desc.cols,
        rows: desc.rows,
        cell_width_px: desc.cell_width_px,
        cell_height_px: desc.cell_height_px,
        role: desc.role,
        attachment_name: desc.attachment_name,
        attachment_name_len: desc.attachment_name_len,
        attachment_kind: desc.attachment_kind,
    }
}

/// The program and settings a session is created with.
struct Program {
    id: Option<String>,
    command: Option<String>,
    argv: Option<Vec<String>>,
    cwd: Option<PathBuf>,
    tags: Vec<String>,
    vt_engine: VtEngineKind,
    colors: TerminalColors,
}

impl Program {
    fn read(desc: CleatSessionDesc) -> Result<Self, String> {
        let text =
            |what: &str, ptr, len| unsafe { read_optional_utf8(ptr, len) }.map_err(|err| format!("{what} is not valid UTF-8: {err}"));
        let argv = unsafe { read_strings(desc.argv, desc.argc) }.map_err(|err| format!("argv is not valid UTF-8: {err}"))?;
        Ok(Self {
            id: text("id", desc.id, desc.id_len)?,
            command: text("command", desc.command, desc.command_len)?,
            argv: (!argv.is_empty()).then_some(argv),
            cwd: text("cwd", desc.cwd, desc.cwd_len)?.map(PathBuf::from),
            tags: unsafe { read_strings(desc.tags, desc.tag_count) }.map_err(|err| format!("tag is not valid UTF-8: {err}"))?,
            vt_engine: vt_engine_from_tag(desc.vt_engine)?,
            colors: session_colors_from_desc(desc),
        })
    }
}

/// Start a session on the provider's daemon and attach to it.
fn create_daemon_session(provider: &CleatProvider, desc: CleatSessionDesc) -> Result<CleatSession, String> {
    let layout = provider.connection().and_then(|connection| managed_layout(connection)).ok_or("provider has no daemon connection")?;
    let program = Program::read(desc)?;
    let metadata = ensure_session_started(
        layout,
        program.id,
        Some(program.vt_engine),
        program.cwd,
        program.command,
        SessionStartOptions {
            record: desc.record,
            initial_size: TerminalSize { cols: desc.cols.max(1), rows: desc.rows.max(1) },
            colors: program.colors,
            tags: program.tags,
            environment_policy: ChildEnvironmentPolicy::Inherit,
            environment: Vec::new(),
            argv: program.argv,
        },
    )?;
    unsafe { CleatSession::attach(provider, &attach_desc(desc, &metadata.id)) }
}

fn vt_engine_from_tag(tag: u32) -> Result<VtEngineKind, String> {
    match tag {
        CLEAT_PROVIDER_VT_DEFAULT => Ok(vt::default_vt_engine_kind()),
        CLEAT_PROVIDER_VT_PASSTHROUGH => Ok(VtEngineKind::Passthrough),
        CLEAT_PROVIDER_VT_GHOSTTY => Ok(VtEngineKind::Ghostty),
        other => Err(format!("unsupported vt engine tag {other}")),
    }
}

fn session_colors_from_desc(desc: CleatSessionDesc) -> TerminalColors {
    let Some(colors) = (unsafe { desc.colors.as_ref() }) else {
        return TerminalColors::default();
    };
    if colors.size < std::mem::size_of::<CleatSessionColors>() {
        return TerminalColors::default();
    }
    TerminalColors {
        default_foreground: colors.has_foreground.then_some(rgb_from_ffi(colors.foreground)),
        default_background: colors.has_background.then_some(rgb_from_ffi(colors.background)),
        default_cursor: colors.has_cursor.then_some(rgb_from_ffi(colors.cursor)),
    }
}

fn rgb_from_ffi(rgb: CleatRgb) -> Rgb {
    Rgb { r: rgb.r, g: rgb.g, b: rgb.b }
}

/// Request whole-tree termination without destroying the handle or recording.
/// Only controller handles may end sessions. In-process and mock backends are
/// unsupported; errors are available through `cleat_session_end_error`.
/// # Safety
/// `session` must be live and exclusively owned for the duration of this call.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_end(session: *mut CleatSession) -> bool {
    let role = unsafe { cleat_session_role(session) };
    let Some(session) = (unsafe { session.as_mut() }) else {
        return false;
    };
    let result = end_session(session, role);
    let ended = result.is_ok();
    session.host::<Hosting>().end_error = result.err().unwrap_or_default();
    ended
}

fn end_session(session: &mut CleatSession, role: u32) -> Result<(), String> {
    if role != CLEAT_ROLE_CONTROLLER {
        let role = if role == CLEAT_ROLE_WATCHER { "watcher" } else { "unknown" };
        return Err(format!("session role {role} cannot end a session; controller role required"));
    }
    let Some(attached) = session.attached() else {
        let kind = if session.hosted_as::<MockSession>().is_some() { "mock" } else { "in-process" };
        return Err(format!("ending {kind} sessions is unsupported"));
    };
    let layout = managed_layout(attached.connection())
        .ok_or("ending sessions over a remote transport is unsupported; end them on the daemon's host")?;
    SessionService::new(layout.clone()).request_end(attached.id())
}

/// Error from the last end attempt, empty after success.
/// # Safety
/// `session` and `out` must be valid. The string is borrowed until the next end
/// attempt or session destruction.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_end_error(session: *const CleatSession, out: *mut CleatStr) -> bool {
    let (Some(session), Some(out)) = (unsafe { session.as_ref() }, unsafe { out.as_mut() }) else {
        return false;
    };
    *out = str_to_ffi(session.host_ref::<Hosting>().map_or("", |hosting| &hosting.end_error));
    true
}

/// Always returns false for daemon-backed sessions: they are fed by render
/// updates rather than snapshots, and no full-grid state is held client-side.
/// Use `cleat_session_render_update` instead; the first update after a channel
/// opens is full-dirty and carries the complete grid.
///
/// A snapshot reads current state even inside a synchronized-output batch
/// (mode 2026); hosts that present frames should use render updates, which
/// withhold intermediate state until the batch completes.
///
/// # Safety
///
/// `session` must be a valid session pointer. `out` must point to writable
/// storage for a `CleatSnapshot`. Only one snapshot may be live per session;
/// callers must release the previous snapshot before requesting another one.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_snapshot(session: *mut CleatSession, out: *mut CleatSnapshot) -> bool {
    let (Some(session), Some(out)) = (unsafe { session.as_mut() }, unsafe { out.as_mut() }) else {
        return false;
    };
    if session.host::<Hosting>().last_snapshot.is_some() {
        return false;
    }
    let snapshot = if let Some(mock) = session.hosted_as::<MockSession>() {
        Some(mock.snapshot())
    } else {
        session.hosted_as::<InProcessSession>().and_then(|session| session.snapshot())
    };
    let Some(mut snapshot) = snapshot else {
        return false;
    };
    snapshot.geometry = session.geometry();
    let owned = OwnedSnapshot::from_snapshot(snapshot);
    *out = owned.snapshot;
    session.host::<Hosting>().last_snapshot = Some(owned);
    true
}

/// Borrow the declarations belonging to the outstanding snapshot.
/// # Safety
/// `session` must be a valid session pointer; `count` must be writable.
/// The result is valid until that snapshot is released or the session destroyed.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_snapshot_virtual_placements(
    session: *mut CleatSession,
    count: *mut usize,
) -> *const CleatVirtualPlacement {
    let Some(count) = (unsafe { count.as_mut() }) else {
        return ptr::null();
    };
    *count = 0;
    let Some(owned) = (unsafe { session.as_ref() }).and_then(|session| session.host_ref::<Hosting>()?.last_snapshot.as_ref()) else {
        return ptr::null();
    };
    *count = owned.virtual_placements.len();
    if *count == 0 {
        ptr::null()
    } else {
        owned.virtual_placements.as_ptr()
    }
}

/// # Safety
///
/// `session` must be a valid session pointer. `request`, when non-null, must
/// point to a valid `CleatViewportRequest`. `out` must point to writable
/// storage for a `CleatSnapshot`.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_viewport_snapshot(
    session: *mut CleatSession,
    request: *const CleatViewportRequest,
    out: *mut CleatSnapshot,
) -> bool {
    let request = unsafe { request.as_ref() }
        .copied()
        .unwrap_or(CleatViewportRequest { kind: CLEAT_VIEWPORT_LIVE_NORMAL, scrollback_offset_rows: 0 });
    if !matches!(request.kind, 0 | CLEAT_VIEWPORT_LIVE_NORMAL) || request.scrollback_offset_rows != 0 {
        return false;
    }
    unsafe { cleat_session_snapshot(session, out) }
}

/// # Safety
///
/// `session` must be a valid session pointer. `snapshot` may be null; when
/// non-null, it must point to a `CleatSnapshot` previously filled by
/// `cleat_session_snapshot` for this session.
#[no_mangle]
pub unsafe extern "C" fn cleat_session_release_snapshot(session: *mut CleatSession, snapshot: *mut CleatSnapshot) {
    if let Some(session) = unsafe { session.as_mut() } {
        session.host::<Hosting>().last_snapshot = None;
    }
    if let Some(snapshot) = unsafe { snapshot.as_mut() } {
        *snapshot = CleatSnapshot::default();
    }
}

#[cfg(test)]
mod tests;
