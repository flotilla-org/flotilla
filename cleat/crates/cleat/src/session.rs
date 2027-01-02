#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    fs,
    io::{self, Read, Write},
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use cleat_protocol::image_delivery::{self, ImageReceiver, ImageTransfer, RenderBundle};
use cleat_protocol::{
    codec,
    compact::Stamped,
    limit::{Limit, Refusal, Rights},
    message::{ClientMessage, DaemonMessage},
    packet::{
        Ack, ActivityEvent, ActivitySession, ActivitySnapshot, ChannelExit, ChannelRole, CloseChannel, ControlError, ControlHello,
        ControllerHolder, DirectoryDelta, DirectoryEntry, DirectorySnapshot, Input, ObservationEvent, OpenChannel, PacketFrame,
        PacketSubscribeRequest, RenderPacket, Resize, RoleDenialReason, RoleRequest, RoleState, SessionObservation, SizeVote,
        CHANNEL_CONTROL, MSG_CONTROL_ACTIVITY_EVENT, MSG_CONTROL_ACTIVITY_SNAPSHOT, MSG_CONTROL_ERROR, MSG_CONTROL_HELLO,
        MSG_CONTROL_OPEN_CHANNEL, MSG_SESSION_ACK, MSG_SESSION_INPUT, MSG_SESSION_RENDER, MSG_SESSION_RESIZE, MSG_SESSION_ROLE,
        MSG_SESSION_VIEWPORT,
    },
    protocol::{AttachmentIdentity, ChildExit, Frame, RecordingState, SeatState},
    provider::{DirtyState, TerminalInputEvent, TerminalMouseEventKind, TerminalRenderUpdate},
    render_cache::Shown,
    screen_activity::ScreenActivity,
    vt::{ScreenGrid, VtEngineKind},
};
use http::StatusCode;

use self::session_line::{Incoming, Speech};
use crate::{
    cast_reader::CastError,
    deadline::{self, Bounded},
    host::actor::{PointerEvent, RawOutputRecovery, RawOutputReplay, RawOutputTap, SessionActor},
    http_uds,
    platform::{
        daemon::spawn_daemon_process,
        ipc::{
            bind_session_listener, set_listener_nonblocking, set_stream_nonblocking, set_stream_write_timeout, shutdown_stream,
            try_connect_session_stream, validate_session_socket_path, SessionStream,
        },
        terminal::{attach_signal_exit_requested, current_terminal_size, stdout_is_tty, AttachSignalHandlers, ForegroundTerminal},
    },
    runtime::{AmbientSessionCoordinates, RuntimeLayout, SessionMetadata, TerminalSize},
    vt::{self, VtEngine},
};

const DETACH_CLEANUP_SEQUENCE: &[u8] =
    b"\x1b_Ga=d,d=A,q=2;\x1b\\\x1b[?2026l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1016l\x1b[?2004l\x1b[?1004l\x1b[<u\x1b[r\x1b[0m\x1b[?25h\x1b[2J\x1b[H\x1b[?1049l";
const REATTACH_CLEAR_SEQUENCE: &[u8] = b"\x1b[2J\x1b[H";
const MAX_PENDING_CLIENT_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
// Leave room for control messages without prefetching megabytes of images.
const IMAGE_OUTPUT_HIGH_WATER: usize = 256 * 1024;
const PACKET_OUTPUT_WRITE_BUDGET: usize = 256 * 1024;
const PACKET_OUTPUT_TIME_BUDGET: Duration = Duration::from_millis(1);
const SESSION_DAEMON_SERVICING_TICK: Duration = Duration::from_millis(10);
const SESSION_DAEMON_IDLE_LINGER: Duration = Duration::from_secs(120);
/// How long a connection may stay open without a whole request, so that peers
/// that say nothing do not use up the descriptors. One costs the servicing loop
/// a read that does not block, so this need not be short; and a peer on a busy
/// host may be held up for a while between connecting and writing.
const SESSION_HTTP_HANDSHAKE_DEADLINE: Duration = Duration::from_secs(10);
/// Short: a response is written by the servicing loop, which waits for it.
const SESSION_HTTP_RESPONSE_WRITE_DEADLINE: Duration = Duration::from_millis(250);
const TERMINATE_SIGNAL: i32 = 15;
const SESSION_DAEMON_REGISTRATION_CHECK_INTERVAL: Duration = Duration::from_secs(1);
const SCREEN_STABLE_CHANGED_CELL_TOLERANCE: usize = 16;

pub struct ForegroundAttach {
    transport: ForegroundTransport,
}

enum ForegroundTransport {
    Legacy(Arc<Mutex<SessionStream>>),
    Packet(Box<PacketForegroundAttach>),
}

/// Connects to the daemon's one address, as often as asked.
pub(crate) type PacketConnect = Box<dyn Fn() -> Result<(SessionStream, cleat_protocol::packet::DirectorySnapshot), AttachError> + Send>;

struct PacketForegroundAttach {
    connect_only: bool,
    session_name: String,
    link: Arc<PacketLink>,
    connect: PacketConnect,
    channel: u32,
    initial_update: TerminalRenderUpdate,
    images: ImageReceiver,
    initial_role: RoleState,
    identity: AttachmentIdentity,
    verb: &'static str,
    limit: Duration,
}

/// The connection a viewer writes to. The output relay replaces it when the
/// daemon closes it, as an update does; a write that meets the closed one waits
/// for that, and goes out on the next.
struct PacketLink {
    state: Mutex<LinkState>,
    changed: Condvar,
}

struct LinkState {
    stream: SessionStream,
    connection: u64,
    ended: bool,
}

impl PacketLink {
    fn new(stream: SessionStream) -> Self {
        Self { state: Mutex::new(LinkState { stream, connection: 0, ended: false }), changed: Condvar::new() }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, LinkState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn reader(&self) -> Result<SessionStream, String> {
        self.lock().stream.try_clone().map_err(|err| format!("clone packet stream: {err}"))
    }

    /// Write from outside the output relay. Once the attachment has ended the
    /// frame is dropped: how it ended is the relay's to say.
    fn write(&self, frame: std::io::Result<PacketFrame>) -> Result<(), AttachError> {
        let frame = frame.map_err(|err| format!("encode packet attach frame: {err}"))?;
        let mut state = self.lock();
        while !state.ended {
            match frame.write(&mut state.stream) {
                Ok(()) => return Ok(()),
                Err(err) if is_graceful_socket_shutdown(&err) => {
                    let closed = state.connection;
                    state = self
                        .changed
                        .wait_while(state, |state| state.connection == closed && !state.ended)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                Err(err) => return Err(AttachError::Reconnect(format!("write packet attach frame: {err}"))),
            }
        }
        Ok(())
    }

    /// Write from the output relay, in answer to what it read. A closed
    /// connection is left to its next read, which decides what follows.
    fn answer(&self, frame: std::io::Result<PacketFrame>) -> Result<(), String> {
        let frame = frame.map_err(|err| format!("encode packet attach frame: {err}"))?;
        match frame.write(&mut self.lock().stream) {
            Err(err) if is_graceful_socket_shutdown(&err) => Ok(()),
            result => result.map_err(|err| format!("write packet attach frame: {err}")),
        }
    }

    /// Continue on `stream`. `false` when the attachment ended meanwhile.
    fn replace(&self, stream: SessionStream) -> bool {
        let mut state = self.lock();
        if state.ended {
            return false;
        }
        state.stream = stream;
        state.connection += 1;
        self.changed.notify_all();
        true
    }

    fn end(&self) {
        let mut state = self.lock();
        state.ended = true;
        shutdown_stream(&state.stream);
        self.changed.notify_all();
    }
}

/// Ask again while the process that answers says a newer one has replaced it.
/// The address leads to the newer one before the older one says so.
pub(crate) fn ask_newest(
    mut ask: impl FnMut() -> Result<http_uds::HttpResponse, RequestError>,
) -> Result<http_uds::HttpResponse, RequestError> {
    let mut response = ask()?;
    for _ in 0..3 {
        if !http_uds::is_superseded(response.status, &response.body) {
            break;
        }
        response = ask()?;
    }
    Ok(response)
}

/// Why a request to the daemon came to nothing.
#[derive(Debug)]
pub(crate) enum RequestError {
    /// It is wrong, or was answered with an error.
    Failed(String),
    /// Nothing serves the daemon's address.
    Unreached(String),
    /// The daemon went away before it answered.
    Broken(String),
    /// The verb's time ran out.
    TimedOut(String),
}

impl RequestError {
    pub(crate) fn connecting(to: impl std::fmt::Display, err: &io::Error) -> Self {
        let message = format!("connect {to}: {err}");
        if err.kind() == io::ErrorKind::TimedOut {
            Self::TimedOut(message)
        } else {
            Self::Unreached(message)
        }
    }

    pub(crate) fn asking(doing: impl std::fmt::Display, err: &io::Error) -> Self {
        let message = format!("{doing}: {err}");
        match err.kind() {
            io::ErrorKind::TimedOut => Self::TimedOut(message),
            io::ErrorKind::InvalidData => Self::Failed(message),
            _ => Self::Broken(message),
        }
    }

    /// For an attachment that the daemon has answered before: one that is not
    /// there any more went away meanwhile.
    pub(crate) fn since_answered(self) -> AttachError {
        match self {
            Self::Unreached(message) => AttachError::Reconnect(message),
            err => err.into(),
        }
    }
}

impl From<String> for RequestError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<RequestError> for String {
    fn from(err: RequestError) -> Self {
        match err {
            RequestError::Failed(message)
            | RequestError::Unreached(message)
            | RequestError::Broken(message)
            | RequestError::TimedOut(message) => message,
        }
    }
}

/// As an attachment begins. A daemon that does not run here is no lost one.
impl From<RequestError> for AttachError {
    fn from(err: RequestError) -> Self {
        match err {
            RequestError::Failed(message) | RequestError::Unreached(message) => Self::Other(message),
            RequestError::Broken(message) | RequestError::TimedOut(message) => Self::Reconnect(message),
        }
    }
}

/// A foreground channel's opening state: granted role, first render, and
/// the image files acquired while waiting for them.
struct ForegroundChannel {
    role: RoleState,
    update: TerminalRenderUpdate,
    images: ImageReceiver,
}

#[derive(Debug, Clone, Default)]
pub struct SessionStartOptions {
    pub record: bool,
    pub initial_size: TerminalSize,
    pub colors: cleat_protocol::vt::TerminalColors,
    pub tags: Vec<String>,
    pub environment_policy: crate::runtime::ChildEnvironmentPolicy,
    pub environment: Vec<(String, String)>,
    /// Run this program directly instead of `cmd` or the user's shell.
    pub argv: Option<Vec<String>>,
}

/// Why an attachment failed, before it opened or since.
#[derive(Debug)]
pub enum AttachError {
    /// The session may still be live; a fresh connection could recover it.
    Reconnect(String),
    /// A local, rendering, protocol, or other non-recoverable relay error.
    Other(String),
}

impl std::fmt::Display for AttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Reconnect(message) | Self::Other(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for AttachError {}

impl From<String> for AttachError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl From<&str> for AttachError {
    fn from(message: &str) -> Self {
        Self::Other(message.into())
    }
}

impl ForegroundAttach {
    pub fn relay_stdio(self) -> Result<(), AttachError> {
        let signal_handlers = AttachSignalHandlers::install()?;
        self.relay_stdio_with_handlers(signal_handlers)
    }

    /// Relay with handlers the caller installed *before* the attach
    /// handshake. The daemon writes the foreground marker at attach grant;
    /// a signal delivered between that grant and the relay starting must
    /// already be caught, or the process dies with default disposition
    /// (observed as a test race once the daemon got fast enough).
    pub fn relay_stdio_with_handlers(self, signal_handlers: AttachSignalHandlers) -> Result<(), AttachError> {
        self.relay_stdio_with_program_status(signal_handlers, crate::attach_status::ProgramStatusMode::Auto)
    }

    pub fn relay_stdio_with_program_status(
        self,
        signal_handlers: AttachSignalHandlers,
        mode: crate::attach_status::ProgramStatusMode,
    ) -> Result<(), AttachError> {
        match self.transport {
            ForegroundTransport::Legacy(stream) => relay_legacy_stdio(stream, signal_handlers),
            ForegroundTransport::Packet(packet) => relay_packet_stdio(*packet, signal_handlers, mode),
        }
    }
}

fn relay_legacy_stdio(stream: Arc<Mutex<SessionStream>>, signal_handlers: AttachSignalHandlers) -> Result<(), AttachError> {
    let _signal_handlers = signal_handlers;
    let mut cleanup = AttachCleanupGuard::stdout();
    let mut terminal = ForegroundTerminal::enter()?;
    let read_handle = {
        let stream = stream.lock().map_err(|_| "attach stream lock poisoned".to_string())?;
        stream.try_clone().map_err(|err| format!("clone attach stream: {err}"))?
    };
    let mut read_stream = read_handle;
    let alive = Arc::new(AtomicBool::new(true));
    let alive_out = Arc::clone(&alive);
    let nested_in =
        crate::runtime::ambient_session_coordinates()?.map(|source| format!("nested in {}/{}", source.daemon_name(), source.session_id()));
    let relay_out = thread::spawn(move || -> Result<(), AttachError> {
        let mut stdout = std::io::stdout().lock();
        let mut watcher_state = None;
        if let Some(message) = &nested_in {
            render_watcher_message_at_rows(&mut stdout, current_terminal_size().1, message)?;
            stdout.flush().map_err(|err| format!("flush nesting indicator: {err}"))?;
        }
        loop {
            match Frame::read(&mut read_stream) {
                Ok(Frame::Output(bytes)) => {
                    write_attach_output(&mut stdout, &bytes, watcher_state.as_ref(), nested_in.as_deref())?;
                    stdout.flush().map_err(|err| format!("flush stdout: {err}"))?;
                }
                Ok(Frame::SeatState(state)) => {
                    update_watcher_chrome(&mut stdout, &mut watcher_state, state, nested_in.as_deref())?;
                    stdout.flush().map_err(|err| format!("flush stdout: {err}"))?;
                }
                Ok(_) => {}
                Err(err) => {
                    alive_out.store(false, Ordering::SeqCst);
                    if is_graceful_socket_shutdown(&err) {
                        return Ok(());
                    }
                    let message = format!("read attach frame: {err}");
                    return Err(if err.kind() == std::io::ErrorKind::InvalidData {
                        AttachError::Other(message)
                    } else {
                        AttachError::Reconnect(message)
                    });
                }
            }
        }
    });

    let write_stream = Arc::clone(&stream);
    let alive_resize = Arc::clone(&alive);
    let resize_loop = thread::spawn(move || -> Result<(), AttachError> {
        let mut last = current_terminal_size();
        while alive_resize.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(100));
            let next = current_terminal_size();
            if next != last {
                let mut stream = write_stream.lock().map_err(|_| "attach stream lock poisoned".to_string())?;
                Frame::Resize { cols: next.0, rows: next.1 }
                    .write(&mut *stream)
                    .map_err(|err| AttachError::Reconnect(format!("write resize frame: {err}")))?;
                last = next;
            }
        }
        Ok(())
    });

    let mut buf = [0u8; 4096];
    let stdin_result: Result<(), AttachError> = loop {
        if !alive.load(Ordering::SeqCst) || attach_signal_exit_requested() {
            break Ok(());
        }
        match terminal.read_input(Duration::from_millis(100), &mut buf) {
            Ok(None) => continue,
            Ok(Some(0)) => break Ok(()),
            Ok(Some(n)) => {
                let mut stream = stream.lock().map_err(|_| "attach stream lock poisoned".to_string())?;
                if let Err(err) = Frame::Input(buf[..n].to_vec()).write(&mut *stream) {
                    if is_graceful_socket_shutdown(&err) {
                        break Ok(());
                    }
                    break Err(AttachError::Reconnect(format!("write input frame: {err}")));
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::UnexpectedEof
                        | std::io::ErrorKind::BrokenPipe
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionAborted
                ) =>
            {
                break Ok(())
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => break Err(format!("read stdin: {err}").into()),
        }
    };

    let signal_exit = attach_signal_exit_requested();
    alive.store(false, Ordering::SeqCst);
    if let Ok(stream) = stream.lock() {
        shutdown_stream(&stream);
    }
    let out_result = relay_out.join().map_err(|_| "stdout relay thread panicked".to_string())?;
    let resize_result = resize_loop.join().map_err(|_| "resize thread panicked".to_string())?;
    cleanup.emit()?;
    if signal_exit {
        return Ok(());
    }
    stdin_result?;
    out_result?;
    resize_result
}

struct AttachChrome {
    status: Option<crate::attach_status::StatusSnapshot>,
    status_enabled: bool,
    status_dirty: bool,
    status_active: bool,
    status_emitter: Arc<Mutex<crate::attach_status::StatusEmitter>>,
    session_name: String,
    nested_in: Option<String>,
    renderer: PacketTerminalRenderer,
    panning: bool,
    visible: bool,
    hidden: bool,
    role: RoleState,
    view: cleat_protocol::provider::ViewState,
    hint: Option<(String, Instant)>,
}

impl AttachChrome {
    fn emit_status(&mut self, writer: &mut impl Write) -> Result<(), String> {
        let live = self.view.status == cleat_protocol::provider::ViewStatus::Live;
        let active = self.status_enabled && live && self.status.as_ref().is_some_and(|status| status.available);
        if !self.status_dirty && self.status_active == active {
            return Ok(());
        }
        let mut emitter = self.status_emitter.lock().map_err(|_| "status emitter poisoned")?;
        let bytes = match &self.status {
            Some(status) => emitter.update(&status.records, status.program_reported, active),
            None => emitter.clear(),
        };
        writer.write_all(&bytes).map_err(|e| e.to_string())?;
        self.status_active = active;
        self.status_dirty = false;
        Ok(())
    }

    fn paint(&mut self, writer: &mut impl Write, update: Option<&TerminalRenderUpdate>) -> Result<(), String> {
        self.paint_at_size(writer, update, current_terminal_size())
    }

    fn paint_at_size(&mut self, writer: &mut impl Write, update: Option<&TerminalRenderUpdate>, size: (u16, u16)) -> Result<(), String> {
        let grid = update.map(|u| (u.cols, u.rows)).unwrap_or((self.renderer.cols, self.renderer.rows));
        if !self.hidden && (grid.0 > size.0 || grid.1 > size.1) {
            self.visible = true;
        }
        self.renderer.set_viewport(self.content_size_for(size));
        if self.renderer.bounds == self.hidden {
            self.renderer.bounds = !self.hidden;
            self.renderer.needs_full_repaint = true;
        }
        if let Some(update) = update {
            self.renderer.apply_and_render(writer, update)?;
        } else {
            self.renderer.repaint(writer)?;
        }
        self.render_at_size(writer, size)?;
        self.emit_status(writer)
    }

    fn content_size(&self) -> (u16, u16) {
        self.content_size_for(current_terminal_size())
    }

    fn content_size_for(&self, (cols, rows): (u16, u16)) -> (u16, u16) {
        (cols.max(1), rows.saturating_sub(u16::from(self.visible)).max(1))
    }

    fn translate_mouse(
        &self,
        mut mouse: cleat_protocol::provider::TerminalMouseEvent,
        terminal_rows: u16,
    ) -> Option<cleat_protocol::provider::TerminalMouseEvent> {
        let strip_row = self.visible || (self.hint.is_some() && !self.hidden);
        let release = mouse.kind == TerminalMouseEventKind::Release;
        if strip_row && mouse.cell_row == terminal_rows.saturating_sub(1) && !release {
            return None;
        }
        let (col, row) = if release {
            (
                self.renderer.geometry.x.saturating_add(mouse.cell_col).min(self.renderer.cols.saturating_sub(1)),
                self.renderer.geometry.y.saturating_add(mouse.cell_row).min(self.renderer.rows.saturating_sub(1)),
            )
        } else {
            self.renderer.geometry.to_grid(mouse.cell_col, mouse.cell_row)?
        };
        let (w, h) = self.renderer.mouse_cell_size;
        // Decoder coordinates are in cell units, retaining the sub-cell offset.
        mouse.x_px = (f32::from(col) + mouse.x_px.fract()) * f32::from(w);
        mouse.y_px = (f32::from(row) + mouse.y_px.fract()) * f32::from(h);
        mouse.cell_col = col;
        mouse.cell_row = row;
        Some(mouse)
    }

    fn render_at_size(&self, writer: &mut impl Write, (cols, rows): (u16, u16)) -> Result<(), String> {
        let message = if self.hidden {
            String::new()
        } else if let Some((hint, _)) = &self.hint {
            hint.clone()
        } else if self.visible {
            let drivers = self.role.participants.iter().filter(|p| p.role == ChannelRole::Controller).count();
            let watchers = self.role.participants.len() - drivers;
            let role = if self.role.role == ChannelRole::Controller { "driving" } else { "watching" };
            let exclusive = self.role.exclusive.as_ref().map(|p| format!(" | exclusive: {}", p.name)).unwrap_or_default();
            let view = match self.view.status {
                cleat_protocol::provider::ViewStatus::Live => "live",
                cleat_protocol::provider::ViewStatus::History => "history",
                cleat_protocol::provider::ViewStatus::Stale => "stale",
                cleat_protocol::provider::ViewStatus::Unavailable => "unavailable",
            };
            let size = self.role.fixed_size.as_ref().map(|size| format!(" | fixed {}x{}", size.cols, size.rows)).unwrap_or_default();
            let nesting = self.nested_in.as_ref().map(|source| format!("nested in {source} | ")).unwrap_or_default();
            format!(
                "cleat {} | {nesting}{}{}{role} | {drivers} drivers, {watchers} watchers | {view}{exclusive}{size}",
                self.session_name,
                self.renderer.geometry.description(),
                if self.panning { "pan (Esc exits) | " } else { "" }
            )
        } else {
            String::new()
        };
        let mut clipped = String::new();
        let mut width = 0;
        for ch in message.chars().filter(|ch| !ch.is_control()) {
            // Conservative width keeps non-ASCII labels from wrapping the strip.
            let n = if ch.is_ascii() { 1 } else { 2 };
            if width + n > usize::from(cols.saturating_sub(2)) {
                break;
            }
            clipped.push(ch);
            width += n;
        }
        writer.write_all(b"\x1b7").map_err(|e| e.to_string())?;
        if self.visible && rows > 1 {
            write!(writer, "\x1b[1;{}r", rows - 1).map_err(|e| e.to_string())?;
        } else {
            writer.write_all(b"\x1b[r").map_err(|e| e.to_string())?;
        }
        if self.visible || (self.hint.is_some() && !self.hidden) {
            write!(writer, "\x1b[{rows};1H\x1b[2K\x1b[7m {clipped}\x1b[0m").map_err(|e| e.to_string())?;
        }
        writer.write_all(b"\x1b8").map_err(|e| e.to_string())?;
        Ok(())
    }
}

fn relay_packet_stdio(
    packet: PacketForegroundAttach,
    signal_handlers: AttachSignalHandlers,
    mode: crate::attach_status::ProgramStatusMode,
) -> Result<(), AttachError> {
    use crate::attach_input::{Action, Command, InputDecoder};
    let _signal_handlers = signal_handlers;
    let mut cleanup = AttachCleanupGuard::stdout();
    let keyboard = cleanup.enabled.then(|| Arc::new(Mutex::new(crate::attach_keyboard::KeyboardMode::default())));
    cleanup.keyboard = keyboard.clone();
    let mut terminal = ForegroundTerminal::enter()?;
    let link = packet.link;
    let read_handle = link.reader()?;
    let alive = Arc::new(AtomicBool::new(true));
    let controller = Arc::new(AtomicBool::new(packet.initial_role.role == ChannelRole::Controller));
    let mut renderer = PacketTerminalRenderer::new(packet.initial_update.cols, packet.initial_update.rows);
    renderer.keyboard = keyboard.clone();
    let nested_in = if packet.connect_only {
        None
    } else {
        crate::runtime::ambient_session_coordinates()?.map(|source| format!("{}/{}", source.daemon_name(), source.session_id()))
    };
    let status_emitter = Arc::new(Mutex::new(crate::attach_status::StatusEmitter::default()));
    cleanup.status = Some(status_emitter.clone());
    let mut probe = crate::attach_status::Probe::new(mode);
    let probe_started = Instant::now();
    {
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(probe.query()).map_err(|e| e.to_string())?;
        stdout.flush().map_err(|e| e.to_string())?;
    }
    let chrome = Arc::new(Mutex::new(AttachChrome {
        status: None,
        status_enabled: probe.enabled,
        status_dirty: true,
        status_active: false,
        status_emitter,
        session_name: packet.session_name.clone(),
        renderer,
        panning: false,
        visible: nested_in.is_some() || packet.initial_role.participants.len() > 1,
        nested_in,
        hidden: false,
        role: packet.initial_role,
        view: Default::default(),
        hint: None,
    }));
    let alive_out = Arc::clone(&alive);
    let controller_out = Arc::clone(&controller);
    let chrome_out = Arc::clone(&chrome);
    let write_stream = Arc::clone(&link);
    let session_name = packet.session_name.clone();
    let connect = packet.connect;
    let channel = packet.channel;
    let initial_update = packet.initial_update;
    let mut images = packet.images;
    let identity = packet.identity.clone();
    let connect_only = packet.connect_only;
    let (verb, limit) = (packet.verb, packet.limit);
    let relay_link = Arc::clone(&link);
    let relay_alive = Arc::clone(&alive);
    let relay = move || -> Result<(), AttachError> {
        let mut read_stream = read_handle;
        // A daemon of the previous release says that the session moved, then
        // closes the channel. This one closes the connection. Either way the
        // address stays the same.
        let mut moved = false;
        let mut last_reconnect: Option<Instant> = None;
        let mut quick_reconnects = 0;
        {
            let mut stdout = std::io::stdout().lock();
            let mut chrome = chrome_out.lock().map_err(|_| "chrome poisoned")?;
            chrome.renderer.images.set_assets(images.commit(&initial_update.image_resources)?);
            chrome.paint(&mut stdout, Some(&initial_update))?;
            stdout.write_all(b"\x1b[?2004h\x1b[?1004h").map_err(|e| e.to_string())?;
            if chrome.renderer.keyboard.is_some() {
                stdout.write_all(crate::attach_keyboard::QUERY).map_err(|e| e.to_string())?;
                stdout.write_all(b"\x1b[?1016l\x1b[?1006h").map_err(|e| e.to_string())?;
                stdout.write_all(crate::attach_mouse::QUERY).map_err(|e| e.to_string())?;
            }
            stdout.flush().map_err(|e| e.to_string())?;
        }
        write_stream.answer(PacketFrame::new(channel, MSG_SESSION_ACK, &Ack { generation: initial_update.render_generation }))?;
        write_stream.answer(PacketFrame::new(channel, cleat_protocol::packet::MSG_SESSION_PROGRAM_STATUS, &true))?;
        loop {
            let lost = match PacketFrame::read(&mut read_stream) {
                Ok(frame) if (frame.channel, frame.msg_type) == (CHANNEL_CONTROL, cleat_protocol::packet::MSG_CONTROL_REDIRECT) => {
                    moved = true;
                    continue;
                }
                Ok(frame) if moved && (frame.channel, frame.msg_type) == (CHANNEL_CONTROL, MSG_CONTROL_ERROR) => {
                    Err("the session moved".to_string())
                }
                Ok(frame) => Ok(frame),
                Err(err) => {
                    // Normal session exit queues a channel-scoped ControlError
                    // in close_exited_session_channels before flushing the
                    // client. The handler below consumes that close and returns;
                    // EOF here while still alive is not a confirmed session end.
                    // Detach clears alive before shutting down the stream.
                    if !alive_out.load(Ordering::SeqCst) && is_graceful_socket_shutdown(&err) {
                        return Ok(());
                    }
                    if err.kind() == std::io::ErrorKind::InvalidData && !connect_only {
                        return Err(err.to_string().into());
                    }
                    Err(err.to_string())
                }
            };
            let frame = match lost {
                Ok(frame) => frame,
                Err(reason) => {
                    moved = false;
                    quick_reconnects =
                        if last_reconnect.is_some_and(|at| at.elapsed() < Duration::from_secs(1)) { quick_reconnects + 1 } else { 0 };
                    last_reconnect = Some(Instant::now());
                    let role = if controller_out.load(Ordering::SeqCst) { ChannelRole::Controller } else { ChannelRole::Watcher };
                    let options =
                        PacketAttachOptions { identity: identity.clone(), role, strict: false, take: false, connect_only, verb, limit };
                    let reopened = if quick_reconnects < 5 {
                        open_foreground(&connect, &session_name, &options)
                    } else {
                        Err("the daemon keeps closing the connection".into())
                    };
                    let (stream, opened) = reopened.map_err(|err| {
                        AttachError::Reconnect(format!("socket disconnected: {reason}; recovery requires a fresh connect: {err}"))
                    })?;
                    read_stream = stream.try_clone().map_err(|e| e.to_string())?;
                    if !write_stream.replace(stream) {
                        return Ok(());
                    }
                    images = opened.images;
                    write_stream.answer(PacketFrame::new(channel, cleat_protocol::packet::MSG_SESSION_PROGRAM_STATUS, &true))?;
                    controller_out.store(opened.role.role == ChannelRole::Controller, Ordering::SeqCst);
                    let mut stdout = std::io::stdout().lock();
                    let mut chrome = chrome_out.lock().map_err(|_| "chrome poisoned")?;
                    stdout
                        .write_all(&chrome.status_emitter.lock().map_err(|_| "status emitter poisoned")?.clear())
                        .map_err(|e| e.to_string())?;
                    chrome.status = None;
                    chrome.status_dirty = true;
                    chrome.role = opened.role;
                    chrome.renderer.needs_full_repaint = true;
                    chrome.renderer.images.set_assets(images.commit(&opened.update.image_resources)?);
                    chrome.paint(&mut stdout, Some(&opened.update))?;
                    stdout.flush().map_err(|e| e.to_string())?;
                    drop(chrome);
                    write_stream.answer(PacketFrame::new(
                        channel,
                        MSG_SESSION_ACK,
                        &Ack { generation: opened.update.render_generation },
                    ))?;
                    continue;
                }
            };
            let mut stdout = std::io::stdout().lock();
            match (frame.channel, frame.msg_type) {
                (id, cleat_protocol::packet::MSG_SESSION_IMAGE_FILE) if id == channel => {
                    let file = frame.decode::<cleat_protocol::packet::ImageFile>().map_err(|e| e.to_string())?;
                    let acquired = !connect_only && images.file(&file);
                    write_stream.answer(PacketFrame::new(
                        channel,
                        cleat_protocol::packet::MSG_SESSION_IMAGE_FILE_RESULT,
                        &cleat_protocol::packet::ImageFileResult { image_id: file.image_id, generation: file.generation, acquired },
                    ))?;
                }
                (id, cleat_protocol::packet::MSG_SESSION_IMAGE) if id == channel => {
                    images.chunk(frame.decode().map_err(|e| e.to_string())?)?;
                }
                (id, cleat_protocol::packet::MSG_SESSION_PROGRAM_STATUS) if id == channel => {
                    let status = frame.decode::<crate::attach_status::StatusSnapshot>().map_err(|e| e.to_string())?;
                    let mut chrome = chrome_out.lock().map_err(|_| "chrome poisoned")?;
                    chrome.status = Some(status);
                    chrome.status_dirty = true;
                    chrome.emit_status(&mut stdout)?;
                }
                (id, MSG_SESSION_RENDER) if id == channel => {
                    let mut packet = frame.decode::<RenderPacket>().map_err(|e| e.to_string())?;
                    if packet.view.status == cleat_protocol::provider::ViewStatus::History {
                        packet.update.terminal_modes.mouse_tracking_mode = cleat_protocol::vt::MouseTrackingMode::None;
                    }
                    let mut chrome = chrome_out.lock().map_err(|_| "chrome poisoned")?;
                    if let Some(notice) = &packet.view.notice {
                        chrome.hint = Some((notice.clone(), Instant::now() + Duration::from_secs(3)));
                    }
                    chrome.view = packet.view;
                    chrome.renderer.images.set_assets(images.commit(&packet.update.image_resources)?);
                    chrome.paint(&mut stdout, Some(&packet.update))?;
                    write_stream.answer(PacketFrame::new(
                        channel,
                        MSG_SESSION_ACK,
                        &Ack { generation: packet.update.render_generation },
                    ))?;
                }
                (id, cleat_protocol::packet::MSG_SESSION_CLIPBOARD) if id == channel => {
                    let event = frame.decode::<cleat_protocol::clipboard::ClipboardEvent>().map_err(|e| e.to_string())?;
                    if controller_out.load(Ordering::SeqCst) {
                        let _chrome = chrome_out.lock().map_err(|_| "chrome poisoned")?;
                        event.write_osc52(&mut stdout).map_err(|e| e.to_string())?;
                        stdout.flush().map_err(|e| e.to_string())?;
                    }
                }
                (id, MSG_SESSION_ROLE) if id == channel => {
                    let state = frame.decode::<RoleState>().map_err(|e| e.to_string())?;
                    controller_out.store(state.role == ChannelRole::Controller, Ordering::SeqCst);
                    let mut chrome = chrome_out.lock().map_err(|_| "chrome poisoned")?;
                    if state.participants.len() > 1 && !chrome.hidden {
                        chrome.visible = true;
                    }
                    chrome.role = state;
                    chrome.paint(&mut stdout, None)?;
                }
                (id, cleat_protocol::packet::MSG_SESSION_VIEW_STATE) if id == channel => {
                    let view = frame.decode::<cleat_protocol::provider::ViewState>().map_err(|e| e.to_string())?;
                    let mut chrome = chrome_out.lock().map_err(|_| "chrome poisoned")?;
                    if let Some(notice) = &view.notice {
                        chrome.hint = Some((notice.clone(), Instant::now() + Duration::from_secs(3)));
                    }
                    chrome.view = view;
                    chrome.paint(&mut stdout, None)?;
                }
                (CHANNEL_CONTROL, MSG_CONTROL_ERROR) => {
                    let error = frame.decode::<ControlError>().map_err(|e| e.to_string())?;
                    if error.channel == channel {
                        // Its address is another now; whoever is watching decides.
                        return if connect_only || error.message.starts_with(&format!("session {session_name} moved to ")) {
                            Err(AttachError::Reconnect(format!(
                                "socket channel closed: {}; recovery requires a fresh connect",
                                error.message
                            )))
                        } else {
                            Ok(())
                        };
                    }
                }
                _ => {}
            }
            stdout.flush().map_err(|e| e.to_string())?;
        }
    };
    let relay_out = thread::spawn(move || {
        let outcome = relay();
        relay_alive.store(false, Ordering::SeqCst);
        relay_link.end();
        outcome
    });
    let resize_stream = Arc::clone(&link);
    let alive_resize = Arc::clone(&alive);
    let chrome_resize = Arc::clone(&chrome);
    let resize_loop = thread::spawn(move || -> Result<(), AttachError> {
        let mut last = None;
        let mut cell_query = Instant::now();
        while alive_resize.load(Ordering::SeqCst) {
            let next = chrome_resize.lock().map_err(|_| "chrome poisoned")?.content_size();
            if last != Some(next) {
                {
                    let mut stdout = std::io::stdout().lock();
                    chrome_resize.lock().map_err(|_| "chrome poisoned")?.paint(&mut stdout, None)?;
                    stdout.flush().map_err(|e| e.to_string())?;
                }
                resize_stream.write(PacketFrame::new(channel, MSG_SESSION_RESIZE, &Resize { cols: next.0, rows: next.1 }))?;
                resize_stream.write(PacketFrame::new(
                    channel,
                    MSG_SESSION_VIEWPORT,
                    &cleat_protocol::packet::Viewport { command: cleat_protocol::provider::ViewportCommand::DeltaRows(0) },
                ))?;
                last = Some(next);
            }
            if cell_query.elapsed() >= Duration::from_secs(1) && stdout_is_tty()? {
                let mut stdout = std::io::stdout().lock();
                stdout.write_all(b"\x1b[16t").map_err(|e| e.to_string())?;
                stdout.flush().map_err(|e| e.to_string())?;
                cell_query = Instant::now();
            }
            thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    });
    let prefix = std::env::var("CLEAT_COMMAND_PREFIX")
        .ok()
        .and_then(|s| {
            let bytes = s.as_bytes();
            (bytes.len() == 2 && bytes[0] == b'^').then(|| bytes[1].to_ascii_uppercase() & 0x1f)
        })
        .filter(|byte| *byte != 0x1b && *byte != 0)
        .unwrap_or(0x1d);
    let mut decoder = InputDecoder::new(prefix);
    decoder.set_pixel_origin(crate::attach_mouse::pixel_origin(
        &std::env::var("TERM").unwrap_or_default(),
        &std::env::var("TERM_PROGRAM").unwrap_or_default(),
    ));
    let mut buf = [0u8; 4096];
    let stdin_result: Result<(), AttachError> = 'input: loop {
        if !alive.load(Ordering::SeqCst) || attach_signal_exit_requested() {
            break Ok(());
        }
        let expired = {
            let mut state = chrome.lock().map_err(|_| "chrome poisoned")?;
            if state.hint.as_ref().is_some_and(|(_, until)| Instant::now() >= *until) {
                state.hint = None;
                true
            } else {
                false
            }
        };
        if expired {
            link.write(PacketFrame::new(
                channel,
                MSG_SESSION_VIEWPORT,
                &cleat_protocol::packet::Viewport { command: cleat_protocol::provider::ViewportCommand::DeltaRows(0) },
            ))?;
        }
        {
            let mut stdout = std::io::stdout().lock();
            let mut chrome = chrome.lock().map_err(|_| "chrome poisoned")?;
            chrome.renderer.images.expire(&mut stdout)?;
            stdout.flush().map_err(|e| e.to_string())?;
        }
        decoder.set_driving(controller.load(Ordering::SeqCst));
        let actions = match terminal.read_input(crate::attach_status::INPUT_IDLE_TICK, &mut buf) {
            Ok(None) => {
                let bytes = probe.feed(&[], probe_started.elapsed());
                let mut actions = decoder.feed(&bytes);
                actions.extend(decoder.idle());
                actions
            }
            Ok(Some(0)) => {
                break Ok(());
            }
            Ok(Some(n)) => {
                let bytes = probe.feed(&buf[..n], probe_started.elapsed());
                let mut stdout = std::io::stdout().lock();
                let mut chrome = chrome.lock().map_err(|_| "chrome poisoned")?;
                chrome.status_enabled = probe.enabled;
                chrome.emit_status(&mut stdout)?;
                stdout.flush().map_err(|e| e.to_string())?;
                decoder.feed(&bytes)
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) if matches!(err.kind(), std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::BrokenPipe) => {
                break Ok(());
            }
            Err(err) => break Err(err.to_string().into()),
        };
        for action in actions {
            let mut event = None;
            let mut command = None;
            let mut hint = None;
            match action {
                Action::GraphicsReply(bytes) => {
                    let mut stdout = std::io::stdout().lock();
                    let mut chrome = chrome.lock().map_err(|_| "chrome poisoned")?;
                    chrome.renderer.images.reply(&mut stdout, &bytes)?;
                    chrome.renderer.refresh_images(&mut stdout)?;
                    stdout.flush().map_err(|e| e.to_string())?;
                }
                Action::KeyboardFlags(_) => {
                    if let Some(keyboard) = &keyboard {
                        let mut stdout = std::io::stdout().lock();
                        if keyboard.lock().map_err(|_| "keyboard mode poisoned")?.enable(&mut stdout).map_err(|e| e.to_string())? {
                            decoder.set_keyboard_flags(crate::attach_keyboard::FLAGS);
                        }
                        stdout.flush().map_err(|e| e.to_string())?;
                    }
                }
                Action::EnablePixelMouse => {
                    let mut stdout = std::io::stdout().lock();
                    stdout.write_all(b"\x1b[?1016h\x1b[?1016$p").map_err(|e| e.to_string())?;
                    stdout.flush().map_err(|e| e.to_string())?;
                }
                Action::MouseCellSize(w, h) => {
                    let mut chrome = chrome.lock().map_err(|_| "chrome poisoned")?;
                    chrome.renderer.mouse_cell_size = (w, h);
                    let (cols, rows) = chrome.content_size();
                    event = Some(TerminalInputEvent::Resize(cleat_protocol::provider::TerminalResizeEvent {
                        cols,
                        rows,
                        cell_width_px: f32::from(w),
                        cell_height_px: f32::from(h),
                    }));
                }
                Action::Key(key) => event = Some(TerminalInputEvent::Key(key)),
                Action::Raw(bytes) => event = Some(TerminalInputEvent::RawBytes(bytes)),
                Action::Paste(text) => event = Some(TerminalInputEvent::Paste(cleat_protocol::provider::TerminalPasteEvent { text })),
                Action::Focus(focused) => event = Some(TerminalInputEvent::Focus(cleat_protocol::provider::TerminalFocusEvent { focused })),
                Action::Mouse(mouse) => {
                    let chrome = chrome.lock().map_err(|_| "chrome poisoned")?;
                    event = chrome.translate_mouse(mouse, current_terminal_size().1).map(TerminalInputEvent::Mouse);
                }
                Action::Command(action @ (Command::Pan(_, _) | Command::RevealCursor)) => {
                    let mut stdout = std::io::stdout().lock();
                    let mut chrome = chrome.lock().map_err(|_| "chrome poisoned")?;
                    let size = chrome.content_size();
                    chrome.renderer.set_viewport(size);
                    chrome.panning = decoder.is_panning();
                    if let Command::Pan(x, y) = action {
                        chrome.renderer.geometry.pan(x, y);
                    } else if chrome.view.status == cleat_protocol::provider::ViewStatus::Live {
                        let cursor = chrome.renderer.last_update.as_ref().map(|u| (u.cursor.col, u.cursor.row));
                        if let Some((col, row)) = cursor {
                            chrome.renderer.geometry.reveal(col, row);
                        }
                    }
                    chrome.renderer.needs_full_repaint = true;
                    chrome.hint = None;
                    chrome.paint(&mut stdout, None)?;
                    stdout.flush().map_err(|e| e.to_string())?;
                }
                Action::Hint(text) => hint = Some(text.to_string()),
                Action::Command(Command::Detach) => {
                    break 'input Ok(());
                }
                Action::Command(Command::AutoSize) => {
                    if let Err(err) =
                        link.write(PacketFrame::new(channel, cleat_protocol::packet::MSG_SESSION_SIZE_POLICY, &None::<Resize>))
                    {
                        break 'input Err(err);
                    }
                    hint = Some(String::new());
                }
                Action::Command(Command::Chrome) => {
                    let mut chrome = chrome.lock().map_err(|_| "chrome poisoned")?;
                    chrome.visible = !chrome.visible;
                    chrome.hidden = !chrome.visible;
                    command = Some(cleat_protocol::provider::ViewportCommand::DeltaRows(0));
                }
                Action::Command(action @ (Command::Watch | Command::Drive | Command::Exclusive)) => {
                    let role = if action == Command::Watch { ChannelRole::Watcher } else { ChannelRole::Controller };
                    if let Err(err) = link.write(PacketFrame::new(
                        channel,
                        MSG_SESSION_ROLE,
                        &RoleRequest { role, take: action == Command::Exclusive, size_vote: true },
                    )) {
                        break 'input Err(err);
                    }
                    hint = Some(String::new());
                }
                Action::Command(action) => {
                    command = Some(match action {
                        Command::Top => cleat_protocol::provider::ViewportCommand::Top,
                        Command::Bottom => cleat_protocol::provider::ViewportCommand::Bottom,
                        Command::Up => cleat_protocol::provider::ViewportCommand::DeltaRows(-10),
                        _ => cleat_protocol::provider::ViewportCommand::DeltaRows(10),
                    });
                }
            }
            if let Some(event) = event {
                let local = matches!(event, TerminalInputEvent::Focus(_) | TerminalInputEvent::Mouse(_) | TerminalInputEvent::Resize(_));
                if controller.load(Ordering::SeqCst) || local {
                    if let Err(err) = link.write(PacketFrame::new(channel, MSG_SESSION_INPUT, &Input { event })) {
                        break 'input Err(err);
                    }
                    hint = Some(String::new());
                } else {
                    hint = Some("Watching; prefix then g to start driving".into());
                }
            }
            if let Some(command) = command {
                if let Err(err) = link.write(PacketFrame::new(channel, MSG_SESSION_VIEWPORT, &cleat_protocol::packet::Viewport { command }))
                {
                    break 'input Err(err);
                }
                hint = Some(String::new());
            }
            if let Some(hint) = hint {
                let mut stdout = std::io::stdout().lock();
                let mut chrome = chrome.lock().map_err(|_| "chrome poisoned")?;
                chrome.panning = decoder.is_panning();
                let restore = hint.is_empty() && chrome.hint.is_some() && !chrome.visible;
                chrome.hint = if hint.is_empty() {
                    None
                } else {
                    Some((hint.clone(), Instant::now() + Duration::from_secs(if hint.starts_with("cleat:") { 3600 } else { 3 })))
                };
                chrome.paint(&mut stdout, None)?;
                stdout.flush().map_err(|e| e.to_string())?;
                drop(chrome);
                drop(stdout);
                if restore {
                    link.write(PacketFrame::new(
                        channel,
                        MSG_SESSION_VIEWPORT,
                        &cleat_protocol::packet::Viewport { command: cleat_protocol::provider::ViewportCommand::DeltaRows(0) },
                    ))?;
                }
            }
        }
    };
    let signal_exit = attach_signal_exit_requested();
    alive.store(false, Ordering::SeqCst);
    link.end();
    let out_result = relay_out.join().map_err(|_| "packet stdout relay panicked")?;
    let resize_result = resize_loop.join().map_err(|_| "packet resize relay panicked")?;
    cleanup.emit()?;
    if signal_exit {
        return Ok(());
    }
    out_result?;
    stdin_result?;
    resize_result
}

#[cfg(all(test, unix))]
mod packet_detach_tests {
    use super::*;

    fn ack() -> std::io::Result<PacketFrame> {
        PacketFrame::new(1, MSG_SESSION_ACK, &Ack { generation: 1 })
    }

    // A write that meets a closed connection goes out on the next one; one
    // that meets the end of the attachment is dropped.
    #[test]
    fn a_write_waits_for_the_next_connection_or_the_end() {
        let (stream, peer) = SessionStream::pair().unwrap();
        drop(peer);
        let link = Arc::new(PacketLink::new(stream));
        let write = |link: &Arc<PacketLink>| {
            let link = Arc::clone(link);
            thread::spawn(move || link.write(ack()).map_err(|err| err.to_string()))
        };
        let waiting = write(&link);
        let (stream, mut peer) = SessionStream::pair().unwrap();
        assert!(link.replace(stream));
        waiting.join().unwrap().unwrap();
        assert_eq!(PacketFrame::read(&mut peer).unwrap().msg_type, MSG_SESSION_ACK);

        drop(peer);
        let waiting = write(&link);
        link.end();
        waiting.join().unwrap().unwrap();
        assert!(!link.replace(SessionStream::pair().unwrap().0));
    }

    // The output relay's own writes leave a closed connection to its next read.
    #[test]
    fn relay_writes_leave_a_closed_connection_to_the_next_read() {
        let (stream, peer) = SessionStream::pair().unwrap();
        drop(peer);
        let link = PacketLink::new(stream);
        assert!(link.answer(ack()).is_ok());
        let invalid = || Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid packet"));
        assert!(link.answer(invalid()).unwrap_err().contains("encode packet attach frame"));
        assert!(link.write(invalid()).unwrap_err().to_string().contains("encode packet attach frame"));
    }
}

#[derive(Debug)]
pub(crate) struct PacketTerminalRenderer {
    keyboard: Option<Arc<Mutex<crate::attach_keyboard::KeyboardMode>>>,
    mouse_cell_size: (u16, u16),
    images: crate::kitty_output::KittyOutput,
    geometry: crate::attachment_view::AttachmentView,
    bounds: bool,
    last_update: Option<TerminalRenderUpdate>,
    cols: u16,
    rows: u16,
    cells: Vec<Vec<cleat_protocol::provider::TerminalRenderCell>>,
    terminal_modes: cleat_protocol::vt::TerminalModeState,
    needs_full_repaint: bool,
    viewport: Option<(u16, u16)>,
}

impl PacketTerminalRenderer {
    pub(crate) fn new(cols: u16, rows: u16) -> Self {
        Self {
            keyboard: None,
            mouse_cell_size: (1, 1),
            images: Default::default(),
            geometry: crate::attachment_view::AttachmentView::new((cols, rows), (cols, rows)),
            bounds: false,
            last_update: None,
            cols,
            rows,
            cells: vec![vec![cleat_protocol::provider::TerminalRenderCell::default(); cols as usize]; rows as usize],
            terminal_modes: cleat_protocol::vt::TerminalModeState::default(),
            needs_full_repaint: true,
            viewport: None,
        }
    }

    fn repaint(&mut self, writer: &mut impl Write) -> Result<(), String> {
        if let Some(update) = self.last_update.clone() {
            self.needs_full_repaint = true;
            self.apply_and_render(writer, &update)?;
        }
        Ok(())
    }

    fn refresh_images(&mut self, writer: &mut impl Write) -> Result<(), String> {
        // last_update has metadata but no cell operations. Preserve the cursor
        // and synchronize the placement swap without invalidating cached rows.
        if let Some(update) = self.last_update.clone() {
            self.apply_and_render(writer, &update)?;
        }
        Ok(())
    }

    fn set_viewport(&mut self, size: (u16, u16)) {
        self.geometry.resize((self.cols, self.rows), size);
        if self.viewport != Some(size) {
            self.viewport = Some(size);
            self.needs_full_repaint = true;
        }
    }

    pub(crate) fn apply_and_render(&mut self, writer: &mut impl Write, update: &TerminalRenderUpdate) -> Result<(), String> {
        // Packet rendering reconstructs terminal rows from retained grid
        // state. Keep the synthesized cursor moves invisible just as the
        // source application did with synchronized output: terminals that
        // implement mode 2026 present the repaint atomically, while hiding the
        // cursor also prevents visible thrash on terminals that ignore it.
        writer.write_all(b"\x1b[?2026h\x1b[?25l\x1b[?7l").map_err(|err| format!("begin synchronized packet render: {err}"))?;
        // Always attempt to close the synchronized batch: an early return that
        // leaves mode 2026 set can freeze the attached terminal until
        // something else resets it.
        let rendered = self.render_frame(writer, update);
        let finished = writer.write_all(b"\x1b[?7h\x1b[?2026l").map_err(|err| format!("finish synchronized packet render: {err}"));
        rendered.and(finished)
    }

    fn render_frame(&mut self, writer: &mut impl Write, update: &TerminalRenderUpdate) -> Result<(), String> {
        // Retain only the frame metadata needed to repaint the cached cells.
        self.last_update = Some(TerminalRenderUpdate {
            cols: update.cols,
            rows: update.rows,
            cursor: update.cursor,
            terminal_modes: update.terminal_modes,
            geometry: update.geometry,
            image_resources: update.image_resources.clone(),
            image_placements: update.image_placements.clone(),
            ..Default::default()
        });
        self.geometry.resize((update.cols, update.rows), self.viewport.unwrap_or((update.cols, update.rows)));
        let resized = self.cols != update.cols || self.rows != update.rows;
        // Only switching screen buffers invalidates retained content. The other
        // TerminalModeState fields control input, not cell interpretation.
        let screen_changed = self.terminal_modes.active_alternate_screen != update.terminal_modes.active_alternate_screen;
        if resized {
            self.cols = update.cols;
            self.rows = update.rows;
            self.cells = vec![vec![cleat_protocol::provider::TerminalRenderCell::default(); self.cols as usize]; self.rows as usize];
        }
        if screen_changed {
            if let Some(keyboard) = &self.keyboard {
                keyboard.lock().map_err(|_| "keyboard mode poisoned")?.leave_screen(writer).map_err(|e| e.to_string())?;
            }
        }
        render_packet_terminal_modes(writer, self.terminal_modes, update.terminal_modes)?;
        self.terminal_modes = update.terminal_modes;
        if let Some(keyboard) = &self.keyboard {
            keyboard.lock().map_err(|_| "keyboard mode poisoned")?.enter_screen(writer).map_err(|e| e.to_string())?;
        }
        let mut dirty_rows = std::collections::BTreeSet::new();
        if self.needs_full_repaint || resized || screen_changed {
            dirty_rows.extend(self.geometry.y..self.geometry.y.saturating_add(self.viewport.map_or(self.rows, |size| size.1)));
        }
        for op in &update.ops {
            match op.kind {
                cleat_protocol::provider::TerminalRenderUpdateOpKind::FullVisibleReplace => {
                    self.cells =
                        vec![vec![cleat_protocol::provider::TerminalRenderCell::default(); self.cols as usize]; self.rows as usize];
                    self.replace_rows(&op.rows);
                    dirty_rows.extend(0..self.rows);
                }
                cleat_protocol::provider::TerminalRenderUpdateOpKind::RowReplace => {
                    self.replace_rows(&op.rows);
                    dirty_rows.extend(op.rows.iter().map(|row| row.row).filter(|row| *row < self.rows));
                }
                cleat_protocol::provider::TerminalRenderUpdateOpKind::ScrollCopy => {
                    let copied =
                        (0..op.row_count).filter_map(|offset| self.cells.get((op.src_row + offset) as usize).cloned()).collect::<Vec<_>>();
                    for (offset, row) in copied.into_iter().enumerate() {
                        let target_index = op.dst_row as usize + offset;
                        if let Some(target) = self.cells.get_mut(target_index) {
                            *target = row;
                            dirty_rows.insert(target_index as u16);
                        }
                    }
                }
            }
        }
        self.needs_full_repaint = false;
        let (visible_cols, visible_rows) = self.viewport.unwrap_or((self.cols, self.rows));
        for grid_row in dirty_rows.into_iter().filter(|row| *row >= self.geometry.y && *row - self.geometry.y < visible_rows) {
            let row_index = grid_row - self.geometry.y;
            // Overwrite retained cells without first erasing them. An outer
            // console can expose intermediate output despite mode 2026; EL2
            // otherwise flashes the current background across the whole row.
            let row = self.cells.get(grid_row as usize).map(Vec::as_slice).unwrap_or_default();
            let painted_cols = row.len().saturating_sub(self.geometry.x as usize).min(visible_cols as usize);
            let mut next_ascii_col = None;
            for (col, cell) in row.iter().skip(self.geometry.x as usize).take(visible_cols as usize).enumerate() {
                if cell.style.width == cleat_protocol::provider::TerminalCellWidth::SpacerTail && col > 0 {
                    continue;
                }
                // Only a blank or a single printable ASCII codepoint has a
                // host-independent one-column advance. Position explicitly on
                // both sides of every other glyph (including VS16 emoji), and
                // whenever a spacer or cropping breaks the contiguous run.
                let ascii = cell.style.width == cleat_protocol::provider::TerminalCellWidth::Narrow
                    && (cell.graphemes.is_empty() || matches!(cell.graphemes.as_slice(), [0x20..=0x7e]));
                if !ascii || next_ascii_col != Some(col) {
                    write!(writer, "\x1b[{};{}H", row_index + 1, col + 1).map_err(|err| format!("position packet cell: {err}"))?;
                }
                next_ascii_col = ascii.then_some(col + 1);
                let clipped_left = col == 0
                    && self.geometry.x > 0
                    && row
                        .get(self.geometry.x as usize - 1)
                        .is_some_and(|c| c.style.width == cleat_protocol::provider::TerminalCellWidth::Wide);
                let clipped_right = cell.style.width == cleat_protocol::provider::TerminalCellWidth::Wide && col + 1 >= painted_cols;
                if clipped_left || clipped_right {
                    let mut blank = cell.clone();
                    blank.graphemes.clear();
                    blank.style.width = cleat_protocol::provider::TerminalCellWidth::Narrow;
                    render_packet_cell(writer, &blank)?;
                } else {
                    render_packet_cell(writer, cell)?;
                }
            }
            if painted_cols < visible_cols as usize {
                // Clear only the area outside the session grid (including
                // rows below it after a resize), using the host's background.
                write!(writer, "\x1b[{};{}H\x1b[0m\x1b[K", row_index + 1, painted_cols + 1)
                    .map_err(|err| format!("clear packet row margin: {err}"))?;
            }
        }
        writer.write_all(b"\x1b[0m").map_err(|err| format!("reset packet render style: {err}"))?;
        self.images.render(writer, update, (self.geometry.x, self.geometry.y), (visible_cols, visible_rows))?;
        if self.bounds {
            let right = self.cols.saturating_sub(self.geometry.x);
            let bottom = self.rows.saturating_sub(self.geometry.y);
            if right < visible_cols {
                for row in 0..bottom.min(visible_rows) {
                    write!(writer, "\x1b[{};{}H│", row + 1, right + 1).map_err(|e| e.to_string())?;
                }
            }
            if bottom < visible_rows {
                write!(writer, "\x1b[{};1H{}", bottom + 1, "─".repeat(right.min(visible_cols) as usize)).map_err(|e| e.to_string())?;
                if right < visible_cols {
                    write!(writer, "┘").map_err(|e| e.to_string())?;
                }
            }
        }
        write!(
            writer,
            "\x1b[{};{}H",
            update.cursor.row.saturating_sub(self.geometry.y).min(visible_rows.saturating_sub(1)).saturating_add(1),
            update.cursor.col.saturating_sub(self.geometry.x).min(visible_cols.saturating_sub(1)).saturating_add(1)
        )
        .map_err(|err| format!("position packet cursor: {err}"))?;
        let cursor_style = match update.cursor.style {
            cleat_protocol::provider::TerminalCursorStyle::Block => 2,
            cleat_protocol::provider::TerminalCursorStyle::Underline => 4,
            cleat_protocol::provider::TerminalCursorStyle::Bar => 6,
            cleat_protocol::provider::TerminalCursorStyle::BlockHollow => 2,
        };
        write!(writer, "\x1b[{cursor_style} q").map_err(|err| format!("set packet cursor style: {err}"))?;
        writer
            .write_all(if update.cursor.visible && self.geometry.contains(update.cursor.col, update.cursor.row) {
                b"\x1b[?25h"
            } else {
                b"\x1b[?25l"
            })
            .map_err(|err| format!("set packet cursor visibility: {err}"))
    }

    fn replace_rows(&mut self, rows: &[cleat_protocol::provider::TerminalRenderRow]) {
        for row in rows {
            if let Some(target) = self.cells.get_mut(row.row as usize) {
                *target = row.cells.to_vec();
                target.resize(self.cols as usize, cleat_protocol::provider::TerminalRenderCell::default());
            }
        }
    }
}

fn render_packet_terminal_modes(
    writer: &mut impl Write,
    previous: cleat_protocol::vt::TerminalModeState,
    current: cleat_protocol::vt::TerminalModeState,
) -> Result<(), String> {
    if previous.active_alternate_screen != current.active_alternate_screen {
        writer
            .write_all(if current.active_alternate_screen { b"\x1b[?1049h" } else { b"\x1b[?1049l" })
            .map_err(|err| format!("set packet alternate screen: {err}"))?;
    }
    if previous.application_cursor_keys != current.application_cursor_keys {
        writer
            .write_all(if current.application_cursor_keys { b"\x1b[?1h" } else { b"\x1b[?1l" })
            .map_err(|err| format!("set packet cursor-key mode: {err}"))?;
    }
    if previous.mouse_tracking_mode != current.mouse_tracking_mode {
        writer.write_all(b"\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l").map_err(|err| format!("reset packet mouse mode: {err}"))?;
        let enable = match current.mouse_tracking_mode {
            cleat_protocol::vt::MouseTrackingMode::None => None,
            cleat_protocol::vt::MouseTrackingMode::X10 | cleat_protocol::vt::MouseTrackingMode::Normal => Some(&b"\x1b[?1000h"[..]),
            cleat_protocol::vt::MouseTrackingMode::Button => Some(&b"\x1b[?1002h"[..]),
            cleat_protocol::vt::MouseTrackingMode::Any => Some(&b"\x1b[?1003h"[..]),
        };
        if let Some(enable) = enable {
            writer.write_all(enable).map_err(|err| format!("set packet mouse mode: {err}"))?;
        }
    }

    Ok(())
}

fn render_packet_cell(writer: &mut impl Write, cell: &cleat_protocol::provider::TerminalRenderCell) -> Result<(), String> {
    use cleat_protocol::provider::{TerminalCellFlags as Flags, TerminalCellWidth};
    if cell.style.width == TerminalCellWidth::SpacerTail {
        return Ok(());
    }
    writer.write_all(b"\x1b[0m").map_err(|err| format!("reset packet cell style: {err}"))?;
    let flags = cell.style.flags;
    if flags.contains(Flags::BOLD) {
        writer.write_all(b"\x1b[1m").map_err(|err| format!("write bold style: {err}"))?;
    }
    if flags.contains(Flags::FAINT) {
        writer.write_all(b"\x1b[2m").map_err(|err| format!("write faint style: {err}"))?;
    }
    if flags.contains(Flags::ITALIC) {
        writer.write_all(b"\x1b[3m").map_err(|err| format!("write italic style: {err}"))?;
    }
    if flags.contains(Flags::UNDERLINE) {
        writer.write_all(b"\x1b[4m").map_err(|err| format!("write underline style: {err}"))?;
    }
    if flags.contains(Flags::INVERSE) {
        writer.write_all(b"\x1b[7m").map_err(|err| format!("write inverse style: {err}"))?;
    }
    if flags.contains(Flags::BLINK) {
        writer.write_all(b"\x1b[5m").map_err(|err| format!("write blink style: {err}"))?;
    }
    if flags.contains(Flags::INVISIBLE) {
        writer.write_all(b"\x1b[8m").map_err(|err| format!("write invisible style: {err}"))?;
    }
    if flags.contains(Flags::STRIKETHROUGH) {
        writer.write_all(b"\x1b[9m").map_err(|err| format!("write strikethrough style: {err}"))?;
    }
    if flags.contains(Flags::OVERLINE) {
        writer.write_all(b"\x1b[53m").map_err(|err| format!("write overline style: {err}"))?;
    }
    let fg = cell.style.resolved_fg;
    let bg = cell.style.resolved_bg;
    write!(writer, "\x1b[38;2;{};{};{}m", fg.r, fg.g, fg.b).map_err(|err| format!("write packet cell foreground: {err}"))?;
    // Default backgrounds must stay default: Kitty images with z < -(1 << 30)
    // are drawn behind explicit cell backgrounds. Background-only cells carry
    // their colour in the content (palette = 2, RGB = 3), rather than the style.
    if cell.style.bg_color.tag != cleat_protocol::provider::TerminalStyleColorTag::None || matches!(cell.style.content_tag, 2 | 3) {
        write!(writer, "\x1b[48;2;{};{};{}m", bg.r, bg.g, bg.b).map_err(|err| format!("write packet cell background: {err}"))?;
    }
    // Never allow untrusted URI bytes to terminate OSC or inject terminal controls.
    let uri = std::str::from_utf8(&cell.style.hyperlink_uri).ok().filter(|uri| !uri.is_empty() && !uri.chars().any(char::is_control));
    if let Some(uri) = uri {
        write!(writer, "\x1b]8;;{uri}\x1b\\").map_err(|err| format!("open packet hyperlink: {err}"))?;
    }
    if cell.graphemes.is_empty() || cell.graphemes.contains(&0x10eeee) {
        writer.write_all(b" ").map_err(|err| format!("write packet blank cell: {err}"))?;
    } else {
        for codepoint in &cell.graphemes {
            if let Some(character) = char::from_u32(*codepoint) {
                write!(writer, "{character}").map_err(|err| format!("write packet grapheme: {err}"))?;
            }
        }
    }
    if uri.is_some() {
        writer.write_all(b"\x1b]8;;\x1b\\").map_err(|err| format!("close packet hyperlink: {err}"))?;
    }
    Ok(())
}

fn write_attach_output(
    writer: &mut impl Write,
    bytes: &[u8],
    watcher_state: Option<&SeatState>,
    nested_in: Option<&str>,
) -> Result<(), String> {
    writer.write_all(bytes).map_err(|err| format!("write stdout: {err}"))?;
    if let Some(state) = watcher_state {
        render_seat_chrome(writer, state, nested_in)?;
    } else if let Some(message) = nested_in {
        render_watcher_message_at_rows(writer, current_terminal_size().1, message)?;
    }
    Ok(())
}

fn update_watcher_chrome(
    writer: &mut impl Write,
    watcher_state: &mut Option<SeatState>,
    state: SeatState,
    nested_in: Option<&str>,
) -> Result<(), String> {
    if state.role == "watcher" {
        render_seat_chrome(writer, &state, nested_in)?;
        *watcher_state = Some(state);
    } else if watcher_state.take().is_some() || nested_in.is_some() {
        render_seat_chrome(writer, &state, nested_in)?;
    }
    Ok(())
}

fn render_seat_chrome(writer: &mut impl Write, state: &SeatState, nested_in: Option<&str>) -> Result<(), String> {
    let (_, rows) = current_terminal_size();
    render_seat_chrome_at_rows(writer, state, rows, nested_in)
}

fn render_seat_chrome_at_rows(writer: &mut impl Write, state: &SeatState, rows: u16, nested_in: Option<&str>) -> Result<(), String> {
    if rows == 0 {
        return Ok(());
    }
    if state.role == "watcher" {
        let controller = state
            .controller
            .as_ref()
            .map(|identity| sanitize_attachment_name(identity.display_name()))
            .unwrap_or_else(|| "none".to_string());
        let nesting = nested_in.map(|source| format!("{source} | ")).unwrap_or_default();
        return render_watcher_message_at_rows(writer, rows, &format!("{nesting}watching — controller: {controller}"));
    }

    if let Some(message) = nested_in {
        return render_watcher_message_at_rows(writer, rows, message);
    }
    writer.write_all(b"\x1b7").map_err(|err| format!("save cursor for watcher banner: {err}"))?;
    write!(writer, "\x1b[r\x1b[{};1H\x1b[2K", rows).map_err(|err| format!("clear watcher banner: {err}"))?;
    writer.write_all(b"\x1b8").map_err(|err| format!("restore cursor after watcher banner: {err}"))
}

fn render_watcher_message_at_rows(writer: &mut impl Write, rows: u16, message: &str) -> Result<(), String> {
    let message: String = message.chars().filter(|character| !character.is_control()).collect();
    if rows == 0 {
        return Ok(());
    }
    writer.write_all(b"\x1b7").map_err(|err| format!("save cursor for watcher banner: {err}"))?;
    if rows > 1 {
        write!(writer, "\x1b[1;{}r", rows - 1).map_err(|err| format!("reserve watcher banner row: {err}"))?;
    }
    write!(writer, "\x1b[{};1H\x1b[2K\x1b[7m {message} \x1b[0m\x1b8", rows).map_err(|err| format!("write watcher banner: {err}"))
}

fn normalize_attachment_identity(mut identity: AttachmentIdentity) -> AttachmentIdentity {
    identity.name = sanitize_attachment_name(&identity.name);
    identity
}

fn sanitize_attachment_name(name: &str) -> String {
    let name = name.chars().filter(|character| !character.is_control()).take(128).collect::<String>();
    let name = name.trim();
    if name.is_empty() {
        "unknown".to_string()
    } else {
        name.to_string()
    }
}

fn is_graceful_socket_shutdown(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::UnexpectedEof
            | std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
    )
}

enum AttachCleanupTarget {
    Stdout,
    #[cfg(test)]
    Buffer(Arc<Mutex<Vec<u8>>>),
}

struct AttachCleanupGuard {
    keyboard: Option<Arc<Mutex<crate::attach_keyboard::KeyboardMode>>>,
    status: Option<Arc<Mutex<crate::attach_status::StatusEmitter>>>,
    target: AttachCleanupTarget,
    enabled: bool,
    emitted: bool,
}

impl AttachCleanupGuard {
    fn stdout() -> Self {
        Self {
            keyboard: None,
            status: None,
            target: AttachCleanupTarget::Stdout,
            enabled: stdout_is_tty().unwrap_or(false),
            emitted: false,
        }
    }

    #[cfg(test)]
    fn test_buffer(buffer: Arc<Mutex<Vec<u8>>>) -> Self {
        Self { keyboard: None, status: None, target: AttachCleanupTarget::Buffer(buffer), enabled: true, emitted: false }
    }

    #[cfg(test)]
    fn test_buffer_disabled(buffer: Arc<Mutex<Vec<u8>>>) -> Self {
        Self { keyboard: None, status: None, target: AttachCleanupTarget::Buffer(buffer), enabled: false, emitted: false }
    }

    fn restore_keyboard(&self, writer: &mut impl Write) -> Result<(), String> {
        if let Some(status) = &self.status {
            writer.write_all(&status.lock().map_err(|_| "status emitter poisoned")?.clear()).map_err(|e| e.to_string())?;
        }
        if self.enabled {
            if let Some(keyboard) = &self.keyboard {
                keyboard.lock().map_err(|_| "keyboard mode poisoned")?.close(writer).map_err(|e| e.to_string())?;
            }
            write_detach_cleanup(writer)?;
        }
        Ok(())
    }

    fn emit(&mut self) -> Result<(), String> {
        if self.emitted {
            return Ok(());
        }
        let result = match &self.target {
            AttachCleanupTarget::Stdout => {
                let mut stdout = std::io::stdout().lock();
                self.restore_keyboard(&mut stdout)
            }
            #[cfg(test)]
            AttachCleanupTarget::Buffer(buffer) => {
                if let Ok(mut buffer) = buffer.lock() {
                    self.restore_keyboard(&mut *buffer)
                } else {
                    Err("cleanup buffer lock poisoned".to_string())
                }
            }
        };
        if result.is_ok() {
            self.emitted = true;
        }
        result
    }
}

impl Drop for AttachCleanupGuard {
    fn drop(&mut self) {
        let _ = self.emit();
    }
}

fn write_detach_cleanup<W: Write>(writer: &mut W) -> Result<(), String> {
    writer.write_all(DETACH_CLEANUP_SEQUENCE).map_err(|err| format!("write detach cleanup: {err}"))?;
    writer.flush().map_err(|err| format!("flush detach cleanup: {err}"))
}

pub fn ensure_session_started(
    layout: &RuntimeLayout,
    id: Option<String>,
    vt_engine: Option<VtEngineKind>,
    cwd: Option<PathBuf>,
    cmd: Option<String>,
    options: SessionStartOptions,
) -> Result<SessionMetadata, String> {
    start_session(layout, id, vt_engine, cwd, cmd, options, true).map_err(Into::into)
}

/// Create a session without starting a daemon for it.
pub(crate) fn start_session_in_running_daemon(
    layout: &RuntimeLayout,
    id: Option<String>,
    vt_engine: Option<VtEngineKind>,
    cwd: Option<PathBuf>,
    cmd: Option<String>,
    options: SessionStartOptions,
) -> Result<SessionMetadata, String> {
    start_session(layout, id, vt_engine, cwd, cmd, options, false).map_err(Into::into)
}

pub(crate) fn start_session(
    layout: &RuntimeLayout,
    id: Option<String>,
    vt_engine: Option<VtEngineKind>,
    cwd: Option<PathBuf>,
    cmd: Option<String>,
    options: SessionStartOptions,
    start_daemon: bool,
) -> Result<SessionMetadata, RequestError> {
    let _limit = deadline::begin(format!("creating session {}", id.as_deref().unwrap_or_default()).trim_end(), deadline::limit());
    let vt_engine = vt_engine.unwrap_or_else(vt::default_vt_engine_kind);
    vt::ensure_available(vt_engine)?;
    let id = id.unwrap_or_else(|| format!("session-{}", uuid::Uuid::new_v4()));
    crate::session_name::validate_session_name(&id)?;
    crate::runtime::validate_environment(&options.environment)?;
    crate::runtime::validate_program(cmd.as_deref(), options.argv.as_deref())?;
    let mut session = layout.session_metadata(id, vt_engine, cwd, cmd);
    session.argv = options.argv;
    session.record = options.record;
    session.initial_size = options.initial_size;
    session.colors = options.colors;
    session.tags = options.tags;
    session.environment_policy = options.environment_policy;
    session.environment = options.environment;
    crate::runtime::normalize_tags(&mut session.tags);

    if start_daemon {
        ensure_daemon_started(layout)?;
    }
    let body = serde_json::to_vec(&session).map_err(|err| format!("serialize session create request: {err}"))?;
    let response = ask_newest(|| {
        let mut stream = connect_daemon(layout).map(Bounded).map_err(|err| {
            if start_daemon || err.kind() == io::ErrorKind::TimedOut {
                RequestError::connecting(layout.socket_path().display(), &err)
            } else {
                RequestError::Unreached(format!("source daemon {} is no longer running: {err}", layout.daemon_name()))
            }
        })?;
        deadline::unsettled(true);
        http_uds::write_request(&mut stream, http::Method::POST, "/sessions", &body)
            .map_err(|err| RequestError::asking("write session create request", &err))?;
        let response = http_uds::read_response(&mut stream).map_err(|err| RequestError::asking("read session create response", &err))?;
        deadline::unsettled(false);
        Ok(response)
    })?;
    if response.status != StatusCode::OK {
        return Err(http_error_message(response).into());
    }
    let response: http_uds::CreateSessionResponse =
        serde_json::from_slice(&response.body).map_err(|err| format!("parse session create response: {err}"))?;
    Ok(response.session)
}

pub fn attach_foreground(
    layout: &RuntimeLayout,
    id: &str,
    identity: AttachmentIdentity,
    strict: bool,
    take: bool,
) -> Result<ForegroundAttach, AttachError> {
    connect_foreground_upgrade(layout, id, "attach", identity, strict, take)
}

/// Named options keep local recovery and connect-only policy explicit at
/// each foreground packet entry point.
pub(crate) struct PacketAttachOptions {
    pub identity: AttachmentIdentity,
    pub role: ChannelRole,
    pub strict: bool,
    pub take: bool,
    pub connect_only: bool,
    pub verb: &'static str,
    /// How long opening the channel may take, now and when it is opened again.
    pub limit: Duration,
}

pub fn attach_packet_foreground(
    layout: &RuntimeLayout,
    id: &str,
    identity: AttachmentIdentity,
    role: ChannelRole,
    strict: bool,
    take: bool,
) -> Result<ForegroundAttach, AttachError> {
    let layout = layout.clone();
    let connect = Box::new(move || crate::daemon_connection::connect_packet_stream(&layout, &[]));
    let options =
        PacketAttachOptions { identity, role, strict, take, connect_only: false, verb: attach_verb(role), limit: deadline::limit() };
    attach_packet_stream(connect, id, options)
}

/// The verb that asks for `role`. It may be given another one later.
pub(crate) fn attach_verb(role: ChannelRole) -> &'static str {
    match role {
        ChannelRole::Watcher => "watch",
        ChannelRole::Controller => "attach",
    }
}

pub(crate) fn attach_packet_stream(
    connect: PacketConnect,
    id: &str,
    options: PacketAttachOptions,
) -> Result<ForegroundAttach, AttachError> {
    let (stream, opened) = open_foreground(&connect, id, &options)?;
    if options.strict && opened.role.role != ChannelRole::Controller {
        let holder = opened
            .role
            .controller
            .as_ref()
            .map(|identity| format!("{} ({})", identity.name, identity.kind.as_str()))
            .unwrap_or_else(|| "unknown".to_string());
        return Err(format!("session {id} controller seat is held by {holder}").into());
    }
    Ok(ForegroundAttach {
        transport: ForegroundTransport::Packet(Box::new(PacketForegroundAttach {
            connect_only: options.connect_only,
            session_name: id.to_owned(),
            link: Arc::new(PacketLink::new(stream)),
            connect,
            channel: FOREGROUND_CHANNEL,
            initial_update: opened.update,
            initial_role: opened.role,
            images: opened.images,
            identity: options.identity,
            verb: options.verb,
            limit: options.limit,
        })),
    })
}

const FOREGROUND_CHANNEL: u32 = 1;

fn open_foreground(
    connect: &PacketConnect,
    id: &str,
    options: &PacketAttachOptions,
) -> Result<(SessionStream, ForegroundChannel), AttachError> {
    let _limit = deadline::begin(format!("cleat {} {id}", options.verb), options.limit);
    let (mut stream, directory) = connect()?;
    if !directory.sessions.iter().any(|entry| entry.session_id == id) {
        return Err(format!("session {id} was not present in packet directory").into());
    }
    let opened = open_foreground_channel(&mut Bounded(&mut stream), id, options)?;
    Ok((stream, opened))
}

/// Why the stream failed before the channel opened. One that broke says nothing of the session,
/// which may still be live; one that carried what is no frame would again.
fn channel_broke(doing: &str, err: &std::io::Error) -> AttachError {
    let message = format!("{doing}: {err}");
    if err.kind() == std::io::ErrorKind::InvalidData {
        AttachError::Other(message)
    } else {
        AttachError::Reconnect(message)
    }
}

/// Open the foreground channel and wait for its role grant and first render.
fn open_foreground_channel(
    stream: &mut (impl Read + Write),
    id: &str,
    options: &PacketAttachOptions,
) -> Result<ForegroundChannel, AttachError> {
    let (cols, rows) = current_terminal_size();
    PacketFrame::new(
        CHANNEL_CONTROL,
        MSG_CONTROL_OPEN_CHANNEL,
        &OpenChannel {
            channel: FOREGROUND_CHANNEL,
            session_id: id.to_string(),
            role: options.role,
            take: options.take,
            identity: options.identity.clone(),
            size_vote: true,
        },
    )
    .map_err(|err| format!("encode foreground packet channel: {err}"))?
    .write(stream)
    .map_err(|err| channel_broke("open foreground packet channel", &err))?;
    PacketFrame::new(FOREGROUND_CHANNEL, MSG_SESSION_RESIZE, &Resize { cols, rows })
        .map_err(|err| format!("encode foreground packet resize: {err}"))?
        .write(stream)
        .map_err(|err| channel_broke("resize foreground packet channel", &err))?;

    let mut images = ImageReceiver::default();
    let mut initial_role = None;
    let mut initial_update = None;
    while initial_role.is_none() || initial_update.is_none() {
        let frame = PacketFrame::read(stream).map_err(|err| channel_broke("read foreground packet handshake", &err))?;
        match (frame.channel, frame.msg_type) {
            (FOREGROUND_CHANNEL, MSG_SESSION_ROLE) => {
                initial_role = Some(frame.decode::<RoleState>().map_err(|err| format!("decode foreground role: {err}"))?);
            }
            (FOREGROUND_CHANNEL, cleat_protocol::packet::MSG_SESSION_IMAGE_FILE) => {
                let file = frame.decode::<cleat_protocol::packet::ImageFile>().map_err(|e| e.to_string())?;
                let acquired = !options.connect_only && images.file(&file);
                PacketFrame::new(
                    FOREGROUND_CHANNEL,
                    cleat_protocol::packet::MSG_SESSION_IMAGE_FILE_RESULT,
                    &cleat_protocol::packet::ImageFileResult { image_id: file.image_id, generation: file.generation, acquired },
                )
                .map_err(|e| e.to_string())?
                .write(stream)
                .map_err(|err| channel_broke("answer foreground image offer", &err))?;
            }
            (FOREGROUND_CHANNEL, cleat_protocol::packet::MSG_SESSION_IMAGE) => {
                images.chunk(frame.decode().map_err(|e| e.to_string())?)?;
            }
            (FOREGROUND_CHANNEL, MSG_SESSION_RENDER) => {
                initial_update = Some(frame.decode::<RenderPacket>().map_err(|err| format!("decode foreground render: {err}"))?.update);
            }
            (CHANNEL_CONTROL, MSG_CONTROL_ERROR) => {
                let error = frame.decode::<ControlError>().map_err(|err| format!("decode foreground open error: {err}"))?;
                if error.channel == FOREGROUND_CHANNEL {
                    return Err(error.message.into());
                }
            }
            _ => {}
        }
    }
    Ok(ForegroundChannel { role: initial_role.expect("role checked above"), update: initial_update.expect("render checked above"), images })
}

pub fn watch_foreground(layout: &RuntimeLayout, id: &str, identity: AttachmentIdentity) -> Result<ForegroundAttach, AttachError> {
    connect_foreground_upgrade(layout, id, "watch", identity, false, false)
}

fn connect_foreground_upgrade(
    layout: &RuntimeLayout,
    id: &str,
    role: &str,
    identity: AttachmentIdentity,
    strict: bool,
    take: bool,
) -> Result<ForegroundAttach, AttachError> {
    let deadline = Instant::now() + Duration::from_millis(250);
    let mut asked_again = 0;
    loop {
        // It has answered for the session just now.
        let mut stream = connect_daemon(layout)
            .map(Bounded)
            .map_err(|err| RequestError::connecting(layout.socket_path().display(), &err).since_answered())?;
        let (cols, rows) = current_terminal_size();
        let body = serde_json::to_vec(&http_uds::AttachRequest {
            cols,
            rows,
            capabilities: attach_capabilities_to_http(attach_init_capabilities()),
            identity: identity.clone(),
            take,
            strict,
        })
        .map_err(|err| format!("serialize attach request: {err}"))?;
        http_uds::write_attach_upgrade_request(&mut stream, &format!("/sessions/{}/{role}", crate::session_name::path_segment(id)), &body)
            .map_err(|err| channel_broke(&format!("write {role} upgrade request"), &err))?;
        let response =
            http_uds::read_response_head(&mut stream).map_err(|err| channel_broke(&format!("read {role} upgrade response"), &err))?;
        match response.status {
            StatusCode::SWITCHING_PROTOCOLS => {
                let _ = response.write_output_warning(&mut std::io::stderr());
                return Ok(ForegroundAttach { transport: ForegroundTransport::Legacy(Arc::new(Mutex::new(stream.0))) });
            }
            StatusCode::CONFLICT => {
                let mut body = String::new();
                let _ = stream.read_to_string(&mut body);
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&body) {
                    if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
                        return Err(error.into());
                    }
                }
            }
            // A newer process has the address by now.
            StatusCode::MISDIRECTED_REQUEST if asked_again < 3 => {
                asked_again += 1;
                continue;
            }
            other => return Err(http_uds::upgrade_error(&mut stream, other).into()),
        }
        if Instant::now() >= deadline {
            return Err(format!("session {id} controller seat is held").into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

pub fn session_socket_path(root: &Path, id: &str) -> PathBuf {
    let _ = id;
    RuntimeLayout::new(root.to_path_buf()).socket_path()
}

pub fn daemon_pid_path(root: &Path, id: &str) -> PathBuf {
    let _ = id;
    RuntimeLayout::new(root.to_path_buf()).daemon_pid_path()
}

pub fn foreground_path(root: &Path, id: &str) -> PathBuf {
    RuntimeLayout::new(root.to_path_buf()).foreground_path(id)
}

fn default_vt_engine(session: &SessionMetadata) -> Result<Box<dyn VtEngine>, String> {
    #[cfg(test)]
    if session.vt_engine == VtEngineKind::Ghostty {
        return Ok(Box::new(TestReplayProbeVtEngine::new(session.initial_size.cols, session.initial_size.rows)));
    }

    if std::env::var_os("CARGO_BIN_EXE_cleat").is_some()
        && std::env::var_os("CLEAT_TEST_VT_ENGINE").as_deref() == Some(std::ffi::OsStr::new("replay-probe"))
    {
        return Ok(Box::new(TestReplayProbeVtEngine::new(session.initial_size.cols, session.initial_size.rows)));
    }
    vt::make_vt_engine_with_colors(session.vt_engine, session.initial_size.cols, session.initial_size.rows, session.colors)
}

#[derive(Debug)]
struct TestReplayProbeVtEngine {
    cols: u16,
    rows: u16,
}

impl TestReplayProbeVtEngine {
    fn new(cols: u16, rows: u16) -> Self {
        Self { cols, rows }
    }
}

impl VtEngine for TestReplayProbeVtEngine {
    fn feed(&mut self, _bytes: &[u8]) -> Result<(), String> {
        Ok(())
    }

    fn resize(&mut self, cols: u16, rows: u16) -> Result<(), String> {
        self.cols = cols;
        self.rows = rows;
        Ok(())
    }

    fn supports_replay(&self) -> bool {
        true
    }

    fn replay_payload(&self, capabilities: &vt::ClientCapabilities) -> Result<Option<Vec<u8>>, String> {
        let payload = format!("{:?}:{}", capabilities.color_level, capabilities.kitty_keyboard);
        Ok(Some(payload.into_bytes()))
    }

    fn screen_text(&self) -> Result<String, String> {
        Ok(format!("probe:{}x{}", self.cols, self.rows))
    }

    fn screen_grid(&mut self) -> Result<ScreenGrid, String> {
        Ok(ScreenGrid::default())
    }

    fn size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }
}

#[cfg(test)]
fn record_pty_output(engine: &mut dyn VtEngine, bytes: &[u8]) -> Result<(), String> {
    engine.feed(bytes)
}

fn attach_init_capabilities() -> vt::ClientCapabilities {
    vt::ClientCapabilities::detect()
}

fn attach_capabilities_to_http(capabilities: vt::ClientCapabilities) -> http_uds::AttachCapabilitiesRequest {
    http_uds::AttachCapabilitiesRequest {
        color_level: match capabilities.color_level {
            vt::ColorLevel::Sixteen => http_uds::AttachColorLevelRequest::Sixteen,
            vt::ColorLevel::Ansi256 => http_uds::AttachColorLevelRequest::Ansi256,
            vt::ColorLevel::TrueColor => http_uds::AttachColorLevelRequest::TrueColor,
        },
        kitty_keyboard: capabilities.kitty_keyboard,
    }
}

fn attach_capabilities_from_http(capabilities: http_uds::AttachCapabilitiesRequest) -> vt::ClientCapabilities {
    let color_level = match capabilities.color_level {
        http_uds::AttachColorLevelRequest::Sixteen => vt::ColorLevel::Sixteen,
        http_uds::AttachColorLevelRequest::Ansi256 => vt::ColorLevel::Ansi256,
        http_uds::AttachColorLevelRequest::TrueColor => vt::ColorLevel::TrueColor,
    };
    vt::ClientCapabilities::new(color_level, capabilities.kitty_keyboard)
}

#[cfg(test)]
fn apply_attach_state(
    engine: &mut dyn VtEngine,
    cols: u16,
    rows: u16,
    capabilities: &vt::ClientCapabilities,
) -> Result<Option<Vec<u8>>, String> {
    engine.resize(cols, rows)?;
    if engine.supports_replay() {
        engine.replay_payload(capabilities)
    } else {
        Ok(None)
    }
}

struct PendingSend {
    stream: SessionStream,
    result: std::sync::mpsc::Receiver<Result<crate::host::submission::SendOutcome, crate::host::submission::SendError>>,
}

struct PendingWait {
    stream: SessionStream,
    conditions: Vec<crate::protocol::WaitCondition>,
    selectors: Vec<terminal_screen::Selector>,
    screen_stable: Option<ScreenStableState>,
    timeout_ms: u64,
    registered_at: Instant,
}

#[derive(Clone, Debug, PartialEq)]
struct ScreenStableFingerprint {
    cols: u16,
    rows: u16,
    viewport_kind: cleat_protocol::provider::TerminalViewportKind,
    scrollback_offset_rows: u64,
    cells: Vec<cleat_protocol::provider::TerminalCell>,
}

impl ScreenStableFingerprint {
    fn from_snapshot(snapshot: cleat_protocol::provider::TerminalSnapshot) -> Self {
        Self {
            cols: snapshot.cols,
            rows: snapshot.rows,
            viewport_kind: snapshot.viewport_kind,
            scrollback_offset_rows: snapshot.scrollback_offset_rows,
            cells: snapshot.cells,
        }
    }

    fn significant_change_from(&self, other: &Self) -> bool {
        if self.cols != other.cols
            || self.rows != other.rows
            || self.viewport_kind != other.viewport_kind
            || self.scrollback_offset_rows != other.scrollback_offset_rows
            || self.cells.len() != other.cells.len()
        {
            return true;
        }

        self.cells.iter().zip(&other.cells).filter(|(left, right)| left != right).count() > SCREEN_STABLE_CHANGED_CELL_TOLERANCE
    }
}

#[derive(Clone, Debug)]
struct ScreenStableState {
    fingerprint: ScreenStableFingerprint,
    stable_since: Instant,
}

impl ScreenStableState {
    fn new(fingerprint: ScreenStableFingerprint, stable_since: Instant) -> Self {
        Self { fingerprint, stable_since }
    }

    fn observe(&mut self, fingerprint: ScreenStableFingerprint, observed_at: Instant) {
        if self.fingerprint.significant_change_from(&fingerprint) {
            self.fingerprint = fingerprint;
            self.stable_since = observed_at;
        }
    }
}

fn unix_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

struct PendingExpect {
    stream: SessionStream,
    text: String,
    since_offset: u64,
    last_checked_end: u64,
    timeout_ms: u64,
    registered_at: Instant,
}

/// Identity of one view on a packet connection, stable across the
/// packet_clients vec's swap_remove reordering.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct PacketChannelRef {
    client_id: u64,
    channel: u32,
    view: u32,
}

/// No view uses this id; it names the attachment as a whole.
const ATTACHMENT_VIEW: u32 = u32::MAX;
/// Bounds the daemon work and memory one attachment can claim.
const MAX_VIEWS_PER_ATTACHMENT: usize = 64;

impl PacketChannelRef {
    fn new(client_id: u64, channel: u32, view: u32) -> Self {
        Self { client_id, channel, view }
    }

    /// The session actor's key for this view's history position and held input.
    fn view_id(self) -> u128 {
        (u128::from(self.client_id) << 64) | (u128::from(self.channel) << 32) | u128::from(self.view)
    }

    /// Clipboard effects are delivered to an attachment, not to each view.
    fn attachment_id(self) -> u128 {
        Self { view: ATTACHMENT_VIEW, ..self }.view_id()
    }
}

pub(crate) const SESSION_TERMINATION_GRACE: Duration = Duration::from_secs(2);

#[cfg(unix)]
struct PendingTermination {
    session_id: String,
    deadline: Instant,
    tree: crate::platform::signals::ProcessTree,
}

#[cfg(unix)]
impl PendingTermination {
    fn service(
        &self,
        now: Instant,
        kill: impl FnOnce(&crate::platform::signals::ProcessTree) -> crate::platform::signals::SignalDelivery,
    ) -> Option<crate::platform::signals::SignalDelivery> {
        (now >= self.deadline).then(|| kill(&self.tree))
    }
}

#[cfg(unix)]
fn begin_termination(
    session_id: &str,
    started: &mut Option<Result<(), String>>,
    pending: &mut Vec<PendingTermination>,
    now: impl FnOnce() -> Instant,
    terminate: impl FnOnce() -> Result<crate::platform::signals::TreeTermination, String>,
) -> Result<(), String> {
    if let Some(delivery) = started {
        return delivery.clone();
    }
    let termination = terminate()?;
    // Retain the snapshot before propagating any partial delivery error.
    pending.push(PendingTermination {
        session_id: session_id.to_owned(),
        deadline: now() + SESSION_TERMINATION_GRACE,
        tree: termination.tree,
    });
    let delivery = termination.delivery.map_err(|err| format!("TERM delivery incomplete; KILL escalation scheduled: {err}"));
    *started = Some(delivery.clone());
    delivery
}

struct HostedSession {
    /// Completed sessions remain inspectable while they have unacknowledged results.
    exit_finalized: bool,
    delete_requested: bool,
    #[cfg(unix)]
    termination_started: Option<Result<(), String>>,
    metadata: SessionMetadata,
    actor: SessionActor,
    /// What foreground clients are sent. None where only [`PacketClient`]s come.
    raw_output_tap: Option<RawOutputTap>,
    active_client: Option<ActiveClient>,
    watchers: Vec<ActiveClient>,
    packet_control: crate::attachment_control::AttachmentControl<PacketChannelRef>,
    fixed_size: Option<(u16, u16)>,
    focused: bool,
    applied_size: (u16, u16),
    applied_cell_size: (u32, u32),
    packet_render_cache: cleat_protocol::render_cache::PacketRenderCache,
    had_foreground_client: bool,
    pending_sends: Vec<PendingSend>,
    pending_waits: Vec<PendingWait>,
    pending_expects: Vec<PendingExpect>,
    /// Render generation at the last screen-stable fingerprint snapshot; lets
    /// the servicing loop skip full-grid snapshots while nothing has rendered.
    screen_stable_snapshot_generation: Option<u64>,
    should_keep_session_dir: bool,
    /// This host's hosting epoch for the session; holders stating another
    /// epoch are stale.
    hosting_epoch: u64,
    /// What the session directory last said of its prompt, and of what runs.
    told_running: (bool, Option<String>),
    /// Frozen for an outgoing transfer: role changes, resize, tags and
    /// control operations wait; PTY input and output keep flowing.
    transferring: bool,
}

impl HostedSession {
    fn spawn(session_dir: PathBuf, session: SessionMetadata, coordinates: AmbientSessionCoordinates) -> Result<Self, String> {
        let actor_session_dir = session_dir.clone();
        let actor_session = session.clone();
        let actor = SessionActor::spawn(session.initial_size.rows, Arc::new(|| {}), move || {
            crate::session_runtime::SessionRuntime::spawn_in_daemon(
                actor_session_dir,
                &actor_session,
                default_vt_engine(&actor_session)?,
                &coordinates,
            )
        })?;
        let hosting_epoch = crate::runtime::hosting_epoch(&session_dir)?;
        Self::from_actor(session, actor, hosting_epoch)
    }

    fn from_actor(session: SessionMetadata, actor: SessionActor, hosting_epoch: u64) -> Result<Self, String> {
        let raw_output_tap = actor.subscribe_raw_output()?;
        Ok(Self { raw_output_tap: Some(raw_output_tap), ..Self::for_views(session, actor, hosting_epoch) })
    }

    /// A session that only packet clients attach to.
    fn for_views(session: SessionMetadata, actor: SessionActor, hosting_epoch: u64) -> Self {
        let should_keep_session_dir = session.record;
        Self {
            exit_finalized: false,
            delete_requested: false,
            #[cfg(unix)]
            termination_started: None,
            applied_size: (session.initial_size.cols, session.initial_size.rows),
            applied_cell_size: (1, 1),
            metadata: session,
            actor,
            raw_output_tap: None,
            active_client: None,
            watchers: Vec::new(),
            packet_control: Default::default(),
            fixed_size: None,
            focused: false,
            packet_render_cache: cleat_protocol::render_cache::PacketRenderCache::default(),
            had_foreground_client: false,
            pending_sends: Vec::new(),
            pending_waits: Vec::new(),
            pending_expects: Vec::new(),
            screen_stable_snapshot_generation: None,
            should_keep_session_dir,
            hosting_epoch,
            told_running: (false, None),
            transferring: false,
        }
    }

    /// Whether the session came to its prompt, left it, or runs something else
    /// since this was asked.
    fn running_changed(&mut self) -> bool {
        let now = (self.actor.observation().at_prompt(), self.actor.observation().running());
        if now == self.told_running {
            return false;
        }
        self.told_running = now;
        true
    }

    fn activity_session(&self, stable_threshold_ms: u64) -> ActivitySession {
        let activity = self.actor.screen_activity().snapshot(Instant::now(), Duration::from_millis(stable_threshold_ms));
        ActivitySession {
            session_id: self.metadata.id.clone(),
            tags: self.metadata.tags.clone(),
            activity: activity.screen_activity,
            stable_since_unix_ms: activity.quiet_since,
            last_output_at_unix_ms: activity.last_output_at,
        }
    }
}

fn write_http_wait_ready(stream: &mut SessionStream, condition: &crate::protocol::WaitCondition, elapsed_ms: u64) -> std::io::Result<()> {
    http_uds::write_json(
        stream,
        StatusCode::OK,
        &http_uds::WaitResultResponse {
            condition: Some(crate::server::wait_condition_to_http(condition.clone())),
            status: http_uds::WaitStatusResponse::Ready,
            elapsed_ms,
        },
    )
}

fn write_http_wait_result(stream: &mut SessionStream, status: crate::protocol::WaitStatus, elapsed_ms: u64) -> std::io::Result<()> {
    http_uds::write_json(
        stream,
        StatusCode::OK,
        &http_uds::WaitResultResponse { condition: None, status: wait_status_to_http(status), elapsed_ms },
    )
}

fn enqueue_output_chunk(
    layout: &RuntimeLayout,
    id: &str,
    actor: &SessionActor,
    active_client: &mut Option<ActiveClient>,
    watchers: &mut Vec<ActiveClient>,
    chunk: &[u8],
) {
    if let Some(client) = active_client.as_mut() {
        if client.enqueue_output(chunk).is_err() {
            let _ = fs::remove_file(layout.foreground_path(id));
            let _ = actor.record_detach();
            let _ = actor.set_query_passthrough(false);
            *active_client = None;
        }
    }
    watchers.retain_mut(|watcher| watcher.enqueue_output(chunk).is_ok());
}

fn drain_raw_output_tap(
    layout: &RuntimeLayout,
    id: &str,
    actor: &SessionActor,
    raw_output_tap: &mut Option<RawOutputTap>,
    active_client: &mut Option<ActiveClient>,
    watchers: &mut Vec<ActiveClient>,
) -> Result<bool, String> {
    let Some(raw_output_tap) = raw_output_tap else { return Ok(false) };
    let mut drained = false;
    loop {
        match raw_output_tap.try_recv() {
            Ok(chunk) => {
                drained = true;
                enqueue_output_chunk(layout, id, actor, active_client, watchers, &chunk.bytes);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(drained),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                recover_raw_output_tap(layout, id, actor, raw_output_tap, active_client, watchers, None)?;
                return Ok(drained);
            }
        }
    }
}

fn drain_raw_output_tap_before_client_install(
    layout: &RuntimeLayout,
    id: &str,
    hosted: &mut HostedSession,
    new_client: &mut ActiveClient,
    replay: RawOutputReplay,
    replay_mode: ReplayMode,
) -> Result<(), String> {
    let Some(raw_output_tap) = &mut hosted.raw_output_tap else {
        return Err(format!("session {id} has no output stream"));
    };
    let plan = plan_raw_output_client_install(raw_output_tap, replay, replay_mode);
    let existing_chunks = match &plan {
        RawOutputClientInstallPlan::Complete { existing_chunks, .. } | RawOutputClientInstallPlan::Disconnected { existing_chunks } => {
            existing_chunks
        }
    };
    for chunk in existing_chunks {
        enqueue_output_chunk(layout, id, &hosted.actor, &mut hosted.active_client, &mut hosted.watchers, chunk);
    }
    match plan {
        RawOutputClientInstallPlan::Complete { new_client_frames, .. } => {
            enqueue_frames(new_client, &new_client_frames)?;
        }
        RawOutputClientInstallPlan::Disconnected { .. } => {
            recover_raw_output_tap(
                layout,
                id,
                &hosted.actor,
                raw_output_tap,
                &mut hosted.active_client,
                &mut hosted.watchers,
                Some(NewRawOutputClient { client: new_client, replay_mode }),
            )?;
        }
    }
    Ok(())
}

enum RawOutputClientInstallPlan {
    Complete { existing_chunks: Vec<Arc<[u8]>>, new_client_frames: Vec<Frame> },
    Disconnected { existing_chunks: Vec<Arc<[u8]>> },
}

fn plan_raw_output_client_install(
    raw_output_tap: &RawOutputTap,
    replay: RawOutputReplay,
    replay_mode: ReplayMode,
) -> RawOutputClientInstallPlan {
    let mut existing_chunks = Vec::new();
    let mut live_after_replay = Vec::new();
    loop {
        match raw_output_tap.try_recv() {
            Ok(chunk) => {
                if chunk.sequence > replay.through_sequence {
                    live_after_replay.push(Arc::clone(&chunk.bytes));
                }
                existing_chunks.push(chunk.bytes);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                let mut new_client_frames = replay_frames(replay.payload, replay_mode);
                // Install-time only (never the per-byte path), so copying the
                // few live chunks into owned `Frame` payloads is fine.
                new_client_frames.extend(live_after_replay.into_iter().map(|bytes| Frame::Output(bytes.to_vec())));
                return RawOutputClientInstallPlan::Complete { existing_chunks, new_client_frames };
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                return RawOutputClientInstallPlan::Disconnected { existing_chunks };
            }
        }
    }
}

trait RawOutputRecoverySource {
    fn recover_raw_output(&self, capabilities: Vec<vt::ClientCapabilities>) -> Result<RawOutputRecovery, String>;
}

impl RawOutputRecoverySource for SessionActor {
    fn recover_raw_output(&self, capabilities: Vec<vt::ClientCapabilities>) -> Result<RawOutputRecovery, String> {
        SessionActor::recover_raw_output(self, capabilities)
    }
}

#[derive(Clone, Copy)]
enum ReplayMode {
    FreshTerminal,
    ResetTerminal,
}

impl ReplayMode {
    fn resets_terminal(self) -> bool {
        matches!(self, Self::ResetTerminal)
    }
}

#[derive(Clone, Copy)]
struct RawOutputRecoveryRequest {
    capabilities: vt::ClientCapabilities,
    replay_mode: ReplayMode,
}

struct RawOutputRecoveryPlan {
    tap: RawOutputTap,
    recipient_frames: Vec<Vec<Frame>>,
}

fn plan_raw_output_recovery(
    source: &impl RawOutputRecoverySource,
    requests: &[RawOutputRecoveryRequest],
) -> Result<RawOutputRecoveryPlan, String> {
    let recovery = source.recover_raw_output(requests.iter().map(|request| request.capabilities).collect())?;
    if recovery.payloads.len() != requests.len() {
        return Err(format!("raw output recovery returned {} payloads for {} clients", recovery.payloads.len(), requests.len()));
    }
    let recipient_frames =
        recovery.payloads.into_iter().zip(requests).map(|(payload, request)| replay_frames(payload, request.replay_mode)).collect();
    Ok(RawOutputRecoveryPlan { tap: recovery.tap, recipient_frames })
}

fn replay_frames(payload: Option<Vec<u8>>, replay_mode: ReplayMode) -> Vec<Frame> {
    let Some(payload) = payload.filter(|payload| !payload.is_empty()) else {
        return Vec::new();
    };
    let mut frames = Vec::with_capacity(usize::from(replay_mode.resets_terminal()) + 1);
    if replay_mode.resets_terminal() {
        frames.push(Frame::Output(REATTACH_CLEAR_SEQUENCE.to_vec()));
    }
    frames.push(Frame::Output(payload));
    frames
}

fn enqueue_frames(client: &mut ActiveClient, frames: &[Frame]) -> Result<(), String> {
    for frame in frames {
        client.enqueue_frame(frame)?;
    }
    Ok(())
}

struct NewRawOutputClient<'a> {
    client: &'a mut ActiveClient,
    replay_mode: ReplayMode,
}

fn recover_raw_output_tap(
    layout: &RuntimeLayout,
    id: &str,
    actor: &SessionActor,
    raw_output_tap: &mut RawOutputTap,
    active_client: &mut Option<ActiveClient>,
    watchers: &mut Vec<ActiveClient>,
    new_client: Option<NewRawOutputClient<'_>>,
) -> Result<(), String> {
    let requests: Vec<_> = active_client
        .iter()
        .map(|client| RawOutputRecoveryRequest { capabilities: client.capabilities, replay_mode: ReplayMode::ResetTerminal })
        .chain(
            watchers
                .iter()
                .map(|watcher| RawOutputRecoveryRequest { capabilities: watcher.capabilities, replay_mode: ReplayMode::ResetTerminal }),
        )
        .chain(new_client.as_ref().map(|new_client| RawOutputRecoveryRequest {
            capabilities: new_client.client.capabilities,
            replay_mode: new_client.replay_mode,
        }))
        .collect();
    let recovery = plan_raw_output_recovery(actor, &requests)?;
    *raw_output_tap = recovery.tap;
    let mut recipient_frames = recovery.recipient_frames.into_iter();
    if let Some(client) = active_client.as_mut() {
        if recipient_frames.next().is_some_and(|frames| enqueue_frames(client, &frames).is_err()) {
            let _ = fs::remove_file(layout.foreground_path(id));
            let _ = actor.record_detach();
            let _ = actor.set_query_passthrough(false);
            *active_client = None;
        }
    }
    watchers.retain_mut(|watcher| recipient_frames.next().is_none_or(|frames| enqueue_frames(watcher, &frames).is_ok()));
    if let Some(new_client) = new_client {
        if let Some(frames) = recipient_frames.next() {
            enqueue_frames(new_client.client, &frames)?;
        }
    }
    Ok(())
}

fn drain_watcher_inputs(watchers: &mut Vec<ActiveClient>) {
    let mut ignored = VecDeque::new();
    watchers.retain_mut(|watcher| {
        ignored.clear();
        watcher.drain_input_frames(&mut ignored, Duration::ZERO).unwrap_or_default()
    });
}

fn flush_watchers(watchers: &mut Vec<ActiveClient>) {
    watchers.retain_mut(|watcher| watcher.flush_pending_output().unwrap_or(false));
}

/// What time it is, for what a client has to do in time.
pub type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

#[cfg(any(unix, windows))]
pub fn run_session_daemon(root: &Path, daemon_name: &str, replace: bool) -> Result<(), String> {
    run_session_daemon_at(root, daemon_name, replace, Arc::new(Instant::now))
}

/// As [`run_session_daemon`], by another clock.
#[cfg(any(unix, windows))]
pub fn run_session_daemon_at(root: &Path, daemon_name: &str, replace: bool, clock: Clock) -> Result<(), String> {
    let layout = RuntimeLayout::new(root.to_path_buf()).with_daemon(daemon_name.to_string())?;
    let pid = std::process::id();
    let socket_path = layout.process_socket_path(pid);
    validate_session_socket_path(&socket_path)?;
    // From here to the publication, no other process of this daemon can start.
    let takeover = layout.lock_takeover()?;
    if !replace && try_connect_session_stream(&layout.socket_path()).is_ok() {
        return Ok(());
    }
    crate::numbered_layout::adopt_root(&layout)?;
    let warnings = crate::numbered_layout::absorb_dead(&layout);
    // Only a process that is gone can have had this number.
    let _ = fs::remove_file(&socket_path);
    let listener = bind_session_listener(&socket_path)?;
    set_listener_nonblocking(&listener, true)?;
    fs::write(layout.daemon_dir().join("build.json"), serde_json::to_vec(&crate::build_info::current()).map_err(|e| e.to_string())?)
        .map_err(|e| format!("write daemon build identity: {e}"))?;
    layout.publish_process(pid)?;
    drop(takeover);
    let mut older = older_processes::OlderProcesses::take_over(&layout, pid, warnings);

    #[cfg(unix)]
    let termination_diagnostics = crate::termination_diagnostics::TerminationDiagnostics::open(&layout.daemon_dir())?;
    let mut draining = false;
    let mut sessions: HashMap<String, HostedSession> = HashMap::new();
    #[cfg(unix)]
    let mut pending_terminations: Vec<PendingTermination> = Vec::new();
    let mut packet_clients: Vec<PacketClient> = Vec::new();
    let mut pending_http_handshakes: Vec<PendingHttpHandshake> = Vec::new();
    let mut http_requests: VecDeque<PendingHttpRequest> = VecDeque::new();
    let mut next_packet_client_id: u64 = 1;
    let mut exited_session: Option<(String, bool)> = None;
    let mut faulted_session: Option<String> = None;
    let mut idle_since = Some(Instant::now());
    let mut last_registration_check = Instant::now();
    let mut registration_was_lost = false;
    #[cfg(unix)]
    let mut transfers = transfer_host::TransferHub::new();

    loop {
        // Self-fencing watchdog: this process's own socket shows that it is
        // reachable. If it is gone, the runtime root was deleted (e.g. a test
        // tempdir was cleaned up) and no client can ever route to us again, so
        // terminate the hosted sessions and exit instead of servicing them
        // forever. Two consecutive misses guard against transient failures.
        // A newer process publishes itself without touching this file.
        if last_registration_check.elapsed() >= SESSION_DAEMON_REGISTRATION_CHECK_INTERVAL {
            last_registration_check = Instant::now();
            let registered = !fs::symlink_metadata(&socket_path).is_err_and(|err| err.kind() == io::ErrorKind::NotFound);
            if !registered && registration_was_lost {
                for hosted in sessions.values() {
                    // Tree, not Leader: this path has the same orphaned-child
                    // problem as SessionDelete — a background child in the
                    // leader's process group must not outlive the fenced daemon.
                    let _ = hosted.actor.dispatch_signal(TERMINATE_SIGNAL, crate::protocol::SignalTarget::Tree);
                }
                return Ok(());
            }
            registration_was_lost = !registered;
        }

        let mut did_work = false;
        #[cfg(unix)]
        pending_terminations.retain(|pending| match pending.service(Instant::now(), |tree| tree.kill_survivors()) {
            None => true,
            Some(delivery) => {
                termination_diagnostics.record(&pending.session_id, delivery);
                false
            }
        });

        loop {
            match retry_interrupted(|| listener.accept()) {
                Ok((stream, _)) => {
                    did_work = true;
                    if let Ok(pending) = PendingHttpHandshake::new(stream) {
                        pending_http_handshakes.push(pending);
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(err) => return Err(format!("accept client: {err}")),
            }
        }

        let mut handshake_index = 0;
        while handshake_index < pending_http_handshakes.len() {
            match pending_http_handshakes[handshake_index].poll(Instant::now()) {
                Ok(HttpHandshakePoll::Pending(handshake_did_work)) => {
                    did_work |= handshake_did_work;
                    handshake_index += 1;
                }
                Ok(HttpHandshakePoll::Ready(request)) => {
                    did_work = true;
                    let stream = pending_http_handshakes.swap_remove(handshake_index).into_stream();
                    if set_stream_nonblocking(&stream, false).is_ok() {
                        http_requests.push_back(PendingHttpRequest {
                            stream,
                            request,
                            admission: Default::default(),
                            older_sessions: None,
                        });
                    }
                }
                Err(err) => {
                    did_work = true;
                    let pending = pending_http_handshakes.swap_remove(handshake_index);
                    if err.kind() == io::ErrorKind::InvalidData {
                        let mut stream = pending.into_stream();
                        let _ = set_stream_nonblocking(&stream, false);
                        let _ = http_uds::write_error(&mut stream, StatusCode::INTERNAL_SERVER_ERROR, &format!("read HTTP request: {err}"));
                    }
                }
            }
        }

        for _ in 0..http_requests.len() {
            let Some(mut pending) = http_requests.pop_front() else { break };
            if !pending.admission.ready() {
                http_requests.push_back(pending);
                continue;
            }
            did_work = true;
            #[cfg(unix)]
            let held = |id: &str| transfers.held(id).is_some();
            #[cfg(not(unix))]
            let held = |_: &str| false;
            let is_local = |id: &str| sessions.contains_key(id) || held(id);
            let Some(mut pending) = route_to_older(&mut older, pending, is_local) else { continue };
            if matches!(http_uds::route(&pending.request), http_uds::Route::Sessions) {
                let mut listed: HashSet<&str> = sessions.keys().map(String::as_str).collect();
                #[cfg(unix)]
                listed.extend(transfers.all_held().map(|held| held.record.session.id.as_str()));
                listed.extend(pending.older_sessions.iter().flatten().map(|session| session.session.id.as_str()));
                // A session between two processes is in neither's list. Its
                // move ends with an event; then the list is taken afresh.
                if older.missed_in(&listed) {
                    pending.older_sessions = None;
                    older.park(pending);
                    continue;
                }
                #[cfg(unix)]
                if transfers.adopting_unlisted(&layout, &listed) {
                    pending.older_sessions = None;
                    transfers.park(pending);
                    continue;
                }
            }
            let mut http_state = HttpRequestState {
                older: &mut older,
                older_sessions: &mut pending.older_sessions,
                #[cfg(unix)]
                pending_terminations: &mut pending_terminations,
                layout: &layout,
                draining: &mut draining,
                sessions: &mut sessions,
                packet_clients: &mut packet_clients,
                now: clock(),
                next_packet_client_id: &mut next_packet_client_id,
                #[cfg(unix)]
                transfers: &mut transfers,
                admission: &mut pending.admission,
            };
            let mut response_committed = false;
            if let Err(err) = handle_http_request(&mut pending.stream, &pending.request, &mut http_state, &mut response_committed) {
                if !response_committed {
                    let _ = http_uds::write_error(&mut pending.stream, StatusCode::INTERNAL_SERVER_ERROR, &err);
                }
            }
            if !pending.admission.ready() {
                http_requests.push_back(pending);
            }
            if !sessions.is_empty() {
                idle_since = None;
            }
        }

        #[cfg(unix)]
        {
            did_work |= transfers.service(&layout, &mut sessions, &mut packet_clients)?;
            http_requests.extend(transfers.released.drain(..));
        }
        did_work |= service_older(
            &layout,
            &mut older,
            &mut sessions,
            &mut packet_clients,
            &mut http_requests,
            #[cfg(unix)]
            &mut transfers,
        )?;
        did_work |= service_packet_clients(&layout, &mut sessions, &mut packet_clients, &older, clock())?;
        let session_ids: Vec<String> = sessions.keys().cloned().collect();
        for session_id in session_ids {
            let Some(hosted) = sessions.get_mut(&session_id) else {
                continue;
            };
            if hosted.exit_finalized {
                if !hosted.actor.has_program_status() {
                    exited_session = Some((session_id, hosted.should_keep_session_dir));
                    break;
                }
                service_pending_waits(&hosted.actor, &mut hosted.pending_waits, &mut hosted.screen_stable_snapshot_generation);
                continue;
            }
            let service_result = contain_session_unwind(&session_id, || -> Result<(bool, Option<bool>), String> {
                maybe_panic_for_containment_test(&session_id);
                let session_did_work = service_hosted_session(&layout, &session_id, hosted, &mut packet_clients)?;
                // Exit state is read from the observation mirror — never a
                // blocking round-trip into a possibly-busy actor.
                let exited = hosted.actor.observation().exited();
                if !exited && hosted.actor.worker_finished() {
                    return Err("session actor stopped without reporting an exit".to_string());
                }
                let should_keep_session_dir =
                    if exited { Some(finish_exited_session(&layout, &session_id, hosted, &mut packet_clients)?) } else { None };
                Ok((session_did_work, should_keep_session_dir))
            });
            match service_result {
                Some((session_did_work, Some(should_keep_session_dir))) => {
                    did_work |= session_did_work;
                    if hosted.delete_requested || !hosted.actor.has_program_status() {
                        exited_session = Some((session_id, should_keep_session_dir));
                        break;
                    }
                    hosted.exit_finalized = true;
                    hosted.should_keep_session_dir = should_keep_session_dir;
                    hosted.active_client = None;
                    hosted.watchers.clear();
                    let _ = fs::remove_file(layout.foreground_path(&session_id));
                    close_exited_session_channels(&session_id, hosted.actor.observation().exit(), &mut packet_clients);
                    broadcast_directory_upsert(directory_entry_for_session(&layout, hosted, &packet_clients)?, &mut packet_clients)?;
                }
                Some((session_did_work, None)) => {
                    did_work |= session_did_work;
                }
                None => {
                    did_work = true;
                    faulted_session = Some(session_id);
                    break;
                }
            }
        }

        if let Some(session_id) = faulted_session.take() {
            cleanup_exited_session(&layout, &session_id, true);
            broadcast_directory_remove(&session_id, &mut packet_clients)?;
            sessions.remove(&session_id);
            close_exited_session_channels(&session_id, None, &mut packet_clients);
        }

        if let Some((session_id, should_keep_session_dir)) = exited_session.take() {
            cleanup_exited_session(&layout, &session_id, should_keep_session_dir);
            if let Some(hosted) = sessions.get(&session_id) {
                for client in packet_clients.iter_mut().filter(|client| client.observations) {
                    client.tell_exit(hosted)?;
                    client.told_exits.remove(&session_id);
                }
            }
            broadcast_directory_remove(&session_id, &mut packet_clients)?;
            let exit = sessions.remove(&session_id).and_then(|hosted| hosted.actor.observation().exit());
            close_exited_session_channels(&session_id, exit, &mut packet_clients);
        }

        service_activity_subscriptions(&layout, &sessions, &mut packet_clients)?;
        flush_packet_clients(&mut packet_clients);

        let termination_pending = {
            #[cfg(unix)]
            {
                !pending_terminations.is_empty()
            }
            #[cfg(not(unix))]
            {
                false
            }
        };
        #[cfg(unix)]
        let transfers_busy = transfers.busy();
        #[cfg(not(unix))]
        let transfers_busy = false;
        if sessions.is_empty() && !termination_pending && !transfers_busy && older.is_empty() {
            let idle_started = idle_since.get_or_insert_with(Instant::now);
            if draining || idle_started.elapsed() >= SESSION_DAEMON_IDLE_LINGER {
                break;
            }
        } else {
            idle_since = None;
        }

        if !did_work {
            wait_packet_output(&packet_clients);
        }
    }

    // First, so that whoever sees a connection close finds nothing listening.
    drop(listener);
    // The public socket stays where it points: at a newer process, or at this
    // one's, which clients then find closed.
    let _ = fs::remove_file(&socket_path);
    Ok(())
}

/// Hand `pending` to the older process that has its session, or hold it back
/// while that session is on its way here. `None` when this did either.
fn route_to_older(
    older: &mut older_processes::OlderProcesses,
    pending: PendingHttpRequest,
    is_local: impl Fn(&str) -> bool,
) -> Option<PendingHttpRequest> {
    use older_processes::Place;
    if older.is_empty() {
        return Some(pending);
    }
    let route = http_uds::route(&pending.request);
    let id = match &route {
        http_uds::Route::PacketConnect if older.unlisted() => {
            older.park(pending);
            return None;
        }
        http_uds::Route::Sessions if pending.older_sessions.is_none() => {
            if older.unlisted() {
                older.park(pending);
            } else {
                older.list(pending);
            }
            return None;
        }
        http_uds::Route::SessionCreate => serde_json::from_slice::<SessionMetadata>(pending.request.body()).ok().map(|session| session.id),
        route => route.session_id().map(str::to_owned),
    };
    let Some(id) = id.filter(|id| !is_local(id)) else { return Some(pending) };
    match older.place(&id) {
        Place::Moving => older.park(pending),
        // Its descriptors cannot pass through another process.
        Place::Older(_) if matches!(route, http_uds::Route::SessionAdopt { .. }) => {
            let mut stream = pending.stream;
            let message = format!("session {id} did not move at the last update; run cleat server handover, then try again");
            let _ = http_uds::write_error(&mut stream, StatusCode::CONFLICT, &message);
        }
        Place::Older(process) => older.relay(process, pending),
        Place::Nowhere => return Some(pending),
    }
    None
}

/// Take what the older processes reported since the last pass.
fn service_older(
    layout: &RuntimeLayout,
    older: &mut older_processes::OlderProcesses,
    sessions: &mut HashMap<String, HostedSession>,
    packet_clients: &mut Vec<PacketClient>,
    http_requests: &mut VecDeque<PendingHttpRequest>,
    #[cfg(unix)] transfers: &mut transfer_host::TransferHub,
) -> Result<bool, String> {
    #[cfg(unix)]
    let changes = older.service(layout, |id| sessions.contains_key(id) || transfers.held(id).is_some());
    #[cfg(not(unix))]
    let changes = older.service(layout, |id| sessions.contains_key(id));
    #[cfg(unix)]
    {
        transfers.expected = older.expected();
        transfers.lent = older.lent();
        for (records, mut accepted) in changes.held {
            for held in records {
                if !sessions.contains_key(&held.record.session.id) {
                    broadcast_directory_upsert(held.entry(), packet_clients)?;
                    transfers.hold(held);
                }
            }
            let _ = accepted.write_all(&[1]);
        }
    }
    for id in changes.removed {
        broadcast_directory_remove(&id, packet_clients)?;
    }
    for entry in changes.upserted {
        for client in packet_clients.iter_mut() {
            older_processes::close_relays_past_limit(client, &entry.session_id, &entry.tags)?;
        }
        broadcast_directory_upsert(entry, packet_clients)?;
    }
    http_requests.extend(changes.requests);
    Ok(changes.did_work)
}

/// Contains both panics and errors from servicing one session: either way
/// the caller faults that session and the daemon keeps serving the others.
/// `None` means the session must be faulted.
fn contain_session_unwind<T, F>(id: &str, action: F) -> Option<T>
where
    F: FnOnce() -> Result<T, String>,
{
    match panic::catch_unwind(AssertUnwindSafe(action)) {
        Ok(Ok(result)) => Some(result),
        Ok(Err(err)) => {
            eprintln!("contained error while servicing session {id}: {err}");
            None
        }
        Err(payload) => {
            eprintln!("contained panic while servicing session {id}: {}", panic_payload_message(payload.as_ref()));
            None
        }
    }
}

fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic payload".to_string()
    }
}

/// Close every channel to a session. `moved` is one that goes with the session
/// to another host; the others hear `reason`.
fn remove_packet_channels_for_session(
    session_id: &str,
    exit: Option<ChildExit>,
    reason: &str,
    moved: Option<u32>,
    packet_clients: &mut [PacketClient],
) {
    for client in packet_clients {
        // Tell the client each affected channel is gone before dropping it.
        // Directory deltas are selector-filtered, so an attached client may
        // never see the remove delta; the channel-scoped error is the only
        // guaranteed close signal. Enqueue failures mean the client transport
        // is already dead and its teardown path will reap it.
        let closed: Vec<u32> = client.channels.iter().filter(|(_, ch)| ch.session_id == session_id).map(|(id, _)| *id).collect();
        for channel in closed {
            if moved != Some(channel) {
                if let Some(exit) = exit {
                    let _ = client.send(DaemonMessage::Exited(ChannelExit { channel, exit_code: exit.code() }));
                }
                let _ = client.send(DaemonMessage::ChannelError(ControlError::new(channel, reason)));
            }
            client.take_channel(channel);
        }
    }
}

fn close_exited_session_channels(session_id: &str, exit: Option<ChildExit>, packet_clients: &mut [PacketClient]) {
    remove_packet_channels_for_session(session_id, exit, &format!("session {session_id} exited"), None, packet_clients);
}

/// O(clients x channels) scan, run on every directory-entry build. Fine at
/// expected client counts; cache per-session counters if that ever grows.
fn packet_role_counts(session_id: &str, packet_clients: &[PacketClient]) -> (u32, u32) {
    let mut controllers = 0u32;
    let mut watchers = 0u32;
    for client in packet_clients {
        for session_channel in client.channels.values().filter(|channel| channel.present_in(session_id)) {
            match session_channel.role() {
                ChannelRole::Controller => controllers = controllers.saturating_add(1),
                ChannelRole::Watcher => watchers = watchers.saturating_add(1),
            }
        }
    }
    (controllers, watchers)
}

fn packet_controller_identity(hosted: &HostedSession, packet_clients: &[PacketClient]) -> Option<AttachmentIdentity> {
    let holder = hosted.packet_control.exclusive().or_else(|| hosted.packet_control.controllers().next())?;
    packet_clients
        .iter()
        .find(|client| client.id == holder.client_id)
        .and_then(|client| client.channels.get(&holder.channel))
        .map(|channel| channel.identity.clone())
}

fn controller_identity(hosted: &HostedSession, packet_clients: &[PacketClient]) -> Option<AttachmentIdentity> {
    hosted.active_client.as_ref().map(|client| client.identity.clone()).or_else(|| packet_controller_identity(hosted, packet_clients))
}

fn sync_packet_geometry(hosted: &mut HostedSession) -> Result<(), String> {
    // Geometry and focus changes wait for an outgoing transfer to settle.
    if hosted.transferring {
        return Ok(());
    }
    let focused = hosted.active_client.is_some() || hosted.packet_control.focused();
    if focused != hosted.focused {
        hosted.actor.request_result(|reply| crate::host::actor::SessionCommand::Focus { focused, reply })?;
        hosted.focused = focused;
    }
    if let Some(size) = hosted.packet_control.application_cell_size() {
        if size != hosted.applied_cell_size {
            hosted.actor.set_cell_size(size.0, size.1)?;
            eprintln!("session {}: set_cell_size {}x{}", hosted.metadata.id, size.0, size.1);
            hosted.applied_cell_size = size;
        }
    }
    if let Some(size) = hosted.fixed_size.or_else(|| hosted.packet_control.geometry()) {
        if size != hosted.applied_size {
            hosted.actor.resize(size.0, size.1)?;
            hosted.applied_size = size;
        }
    }
    Ok(())
}

fn sync_packet_controller_presence(layout: &RuntimeLayout, hosted: &HostedSession, previously_had_controller: bool) -> Result<(), String> {
    hosted.actor.set_clipboard_target(if hosted.active_client.is_none() {
        hosted.packet_control.controllers().next().map(PacketChannelRef::attachment_id)
    } else {
        None
    })?;
    hosted.actor.retain_input_sources(hosted.packet_control.controllers().map(PacketChannelRef::view_id).collect())?;
    let has_controller = hosted.active_client.is_some() || hosted.packet_control.has_controllers();
    // Query authority follows the transport, not the number of drivers.
    // Also update on raw-to-packet takeover, when controller presence stays true.
    hosted.actor.set_query_passthrough(hosted.active_client.is_some())?;
    if has_controller == previously_had_controller {
        return Ok(());
    }
    if has_controller {
        let _ = fs::write(layout.foreground_path(&hosted.metadata.id), b"1");
        hosted.actor.record_attach()
    } else {
        let _ = fs::remove_file(layout.foreground_path(&hosted.metadata.id));
        hosted.actor.record_detach()
    }
}

fn packet_presence(
    hosted: &HostedSession,
    clients: &[PacketClient],
) -> (Vec<cleat_protocol::packet::Participant>, Option<AttachmentIdentity>) {
    let mut participants: Vec<_> = clients
        .iter()
        .filter(|client| !client.dead)
        .flat_map(|client| {
            client.channels.iter().filter(|(_, channel)| channel.present_in(&hosted.metadata.id)).map(move |(id, channel)| {
                cleat_protocol::packet::Participant {
                    connection: client.id,
                    channel: *id,
                    identity: channel.identity.clone(),
                    role: channel.role(),
                }
            })
        })
        .collect();
    if let Some(client) = &hosted.active_client {
        participants.push(cleat_protocol::packet::Participant {
            connection: 0,
            channel: 0,
            identity: client.identity.clone(),
            role: ChannelRole::Controller,
        });
    }
    for (index, client) in hosted.watchers.iter().enumerate() {
        participants.push(cleat_protocol::packet::Participant {
            connection: 0,
            channel: index as u32 + 1,
            identity: client.identity.clone(),
            role: ChannelRole::Watcher,
        });
    }
    participants.sort_by_key(|p| (p.connection, p.channel));
    let exclusive = if hosted.active_client.is_some() || hosted.packet_control.exclusive().is_some() {
        controller_identity(hosted, clients)
    } else {
        None
    };
    (participants, exclusive)
}

/// Who has a session, as every view's role state says.
struct Seats {
    controller: Option<AttachmentIdentity>,
    participants: Vec<cleat_protocol::packet::Participant>,
    exclusive: Option<AttachmentIdentity>,
    clipboard_writes: bool,
    fixed_size: Option<Resize>,
}

impl Seats {
    fn of(hosted: &HostedSession, packet_clients: &[PacketClient]) -> Self {
        let (participants, exclusive) = packet_presence(hosted, packet_clients);
        Self {
            controller: controller_identity(hosted, packet_clients),
            participants,
            exclusive,
            clipboard_writes: hosted.actor.clipboard().supported(),
            fixed_size: hosted.fixed_size.map(|(cols, rows)| Resize { cols, rows }),
        }
    }

    fn state(&self, client: &PacketClient, view: &PacketView) -> RoleState {
        let size_vote = match view.role {
            ChannelRole::Controller if view.size_vote && client.silent => SizeVote::Lapsed,
            ChannelRole::Controller if view.size_vote => SizeVote::Counted,
            _ => SizeVote::None,
        };
        RoleState {
            clipboard_writes: self.clipboard_writes,
            role: view.role,
            controller: self.controller.clone(),
            denial_reason: view.denial_reason,
            participants: self.participants.clone(),
            exclusive: self.exclusive.clone(),
            fixed_size: self.fixed_size,
            size_vote,
            limited: client.is_at_limit(Rights::new(view.role, view.size_vote)),
        }
    }
}

/// Tell one view where it stands.
fn send_seat_state(packet_clients: &mut [PacketClient], key: PacketChannelRef, seats: &Seats) -> Result<(), String> {
    let Some(client) = packet_clients.iter_mut().find(|client| client.id == key.client_id) else { return Ok(()) };
    let Some(view) = client.channels.get(&key.channel).and_then(|channel| channel.views.get(&key.view)) else { return Ok(()) };
    let state = seats.state(client, view);
    client.send(DaemonMessage::Role { channel: key.channel, view: key.view, state })
}

fn announce_seat_state(hosted: &mut HostedSession, packet_clients: &mut [PacketClient]) -> Result<(), String> {
    announce_seat_state_except(hosted, packet_clients, None)
}

fn announce_seat_state_except(
    hosted: &mut HostedSession,
    packet_clients: &mut [PacketClient],
    excluded: Option<PacketChannelRef>,
) -> Result<(), String> {
    let seats = Seats::of(hosted, packet_clients);
    let holder_kind = if hosted.active_client.is_some() { ControllerHolder::Stream } else { ControllerHolder::Packet };
    for watcher in &mut hosted.watchers {
        if watcher.denial_reason.is_some() {
            watcher.denial_reason = Some(RoleDenialReason { held_by: holder_kind });
        }
        watcher.enqueue_frame(&Frame::SeatState(SeatState { role: "watcher".to_string(), controller: seats.controller.clone() }))?;
    }
    for client in packet_clients {
        let views: Vec<_> = client
            .channels
            .iter()
            .filter(|(_, channel)| channel.session_id == hosted.metadata.id)
            .flat_map(|(id, channel)| channel.views.keys().map(|view| (*id, *view)))
            .collect();
        for (channel, view) in views {
            if excluded == Some(PacketChannelRef::new(client.id, channel, view)) {
                continue;
            }
            let packet_view = client.channels.get_mut(&channel).and_then(|channel| channel.views.get_mut(&view)).expect("listed above");
            let held = seats.exclusive.is_some()
                && packet_view.role == ChannelRole::Watcher
                && packet_view.requested_role == ChannelRole::Controller;
            packet_view.denial_reason = held.then_some(RoleDenialReason { held_by: holder_kind });
            let state = seats.state(client, &client.channels[&channel].views[&view]);
            client.send(DaemonMessage::Role { channel, view, state })?;
        }
    }
    Ok(())
}

fn inspect_hosted_session(
    hosted: &HostedSession,
    packet_clients: &[PacketClient],
) -> Result<cleat_protocol::protocol::InspectResult, String> {
    let mut result = hosted.actor.inspect(false, 0)?;
    if hosted.exit_finalized {
        result.session.state = "exited".into();
    }
    if let Some(client) = hosted.active_client.as_ref() {
        result.attachments.push(cleat_protocol::protocol::AttachmentInspect {
            role: "controller".to_string(),
            identity: client.identity.clone(),
            denial_reason: None,
        });
    }
    result.attachments.extend(hosted.watchers.iter().map(|client| cleat_protocol::protocol::AttachmentInspect {
        role: "watcher".to_string(),
        identity: client.identity.clone(),
        denial_reason: client.denial_reason,
    }));
    for client in packet_clients {
        result.attachments.extend(client.channels.values().filter(|channel| channel.present_in(&result.session.id)).map(|channel| {
            cleat_protocol::protocol::AttachmentInspect {
                role: match channel.role() {
                    ChannelRole::Controller => "controller",
                    ChannelRole::Watcher => "watcher",
                }
                .to_string(),
                identity: channel.identity.clone(),
                denial_reason: channel.denial_reason(),
            }
        }));
    }
    Ok(result)
}

fn directory_entry_for_session(
    layout: &RuntimeLayout,
    hosted: &HostedSession,
    packet_clients: &[PacketClient],
) -> Result<DirectoryEntry, String> {
    let inspect = inspect_hosted_session(hosted, packet_clients)?;
    let (packet_controllers, packet_watchers) = packet_role_counts(&inspect.session.id, packet_clients);
    Ok(DirectoryEntry {
        session_id: inspect.session.id.clone(),
        tags: inspect.session.tags,
        state: inspect.session.state,
        controller_count: (if hosted.active_client.is_some() { 1 } else { 0 }) + packet_controllers,
        watcher_count: u32::try_from(hosted.watchers.len()).unwrap_or(u32::MAX).saturating_add(packet_watchers),
        controller: controller_identity(hosted, packet_clients),
        recreatable: crate::recreate::session_is_recreatable(&layout.session_dir(&inspect.session.id)),
        cols: inspect.terminal.cols,
        rows: inspect.terminal.rows,
        epoch: Some(hosted.hosting_epoch),
        protocol: cleat_protocol::compact::VERSION,
        at_prompt: hosted.actor.observation().at_prompt(),
        running: hosted.actor.observation().running(),
    })
}

fn directory_daemon(draining: bool) -> cleat_protocol::packet::DirectoryDaemon {
    cleat_protocol::packet::DirectoryDaemon {
        generation: None,
        build: crate::build_info::current(),
        drain_state: if draining { "draining" } else { "serving" }.into(),
    }
}

fn directory_snapshot_for_sessions(
    layout: &RuntimeLayout,
    sessions: &HashMap<String, HostedSession>,
    packet_clients: &[PacketClient],
    selectors: &[String],
) -> Result<DirectorySnapshot, String> {
    let mut entries = Vec::new();
    for hosted in sessions.values() {
        let entry = directory_entry_for_session(layout, hosted, packet_clients)?;
        if directory_entry_matches_selectors(&entry, selectors) {
            entries.push(entry);
        }
    }
    entries.sort_by(|a, b| a.session_id.cmp(&b.session_id));
    Ok(DirectorySnapshot { daemon: None, sessions: entries })
}

fn activity_snapshot_for_sessions(
    sessions: &HashMap<String, HostedSession>,
    selectors: &[String],
    stable_threshold_ms: u64,
) -> ActivitySnapshot {
    let selects = |_: &str, tags: &[String]| selectors.iter().all(|selector| tags.contains(selector));
    ActivitySnapshot { stable_threshold_ms, sessions: matching_activity_sessions(sessions, selects, stable_threshold_ms) }
}

fn matching_activity_sessions(
    sessions: &HashMap<String, HostedSession>,
    selects: impl Fn(&str, &[String]) -> bool,
    stable_threshold_ms: u64,
) -> Vec<ActivitySession> {
    let mut activity_sessions = sessions
        .values()
        .filter(|hosted| selects(&hosted.metadata.id, &hosted.metadata.tags))
        .map(|hosted| hosted.activity_session(stable_threshold_ms))
        .collect::<Vec<_>>();
    activity_sessions.sort_by(|left, right| left.session_id.cmp(&right.session_id));
    activity_sessions
}

/// While output runs on, how often an observing client hears of a newer output time.
const OBSERVED_OUTPUT_EVERY: Duration = Duration::from_secs(5);

struct KnownObservation {
    generation: u64,
    sent: SessionObservation,
    sent_at: Instant,
}

/// Tell an observing client what changed in the sessions it selects.
fn service_observations(
    layout: &RuntimeLayout,
    sessions: &HashMap<String, HostedSession>,
    client: &mut PacketClient,
) -> Result<(), String> {
    let stable_ms =
        client.screen_activity_stable_ms.unwrap_or(crate::screen_activity::JSON_SCREEN_ACTIVITY_STABLE_AFTER.as_millis() as u64);
    let mut selected = matching_activity_sessions(sessions, |id, tags| client.selects(id, tags), stable_ms);
    client.told_exits.retain(|id| sessions.contains_key(id));
    // A session kept after its program ended: a client that connected since has yet to hear.
    for session in selected.extract_if(.., |session| sessions[&session.session_id].exit_finalized) {
        client.tell_exit(&sessions[&session.session_id])?;
    }
    let Some(admitted) = client.admit_activity(layout, &selected) else { return Ok(()) };
    if let Err(message) = admitted {
        client.observations = false;
        client.known_observations.clear();
        client.activity_output_leases.clear();
        return client.send(DaemonMessage::ChannelError(ControlError::new(CHANNEL_CONTROL, message)));
    }
    client.known_observations.retain(|id, _| selected.iter().any(|session| session.session_id == *id));
    for session in selected {
        let tracker = sessions[&session.session_id].actor.program_status_tracker();
        let generation = tracker.map_or(0, |tracker| tracker.generation());
        let output_changed_at_unix_ms = tracker.and_then(|tracker| tracker.output_changed_at());
        let known = client.known_observations.get_mut(&session.session_id);
        let output_due = known.as_ref().is_some_and(|known| {
            known.sent.output_changed_at_unix_ms != output_changed_at_unix_ms && known.sent_at.elapsed() >= OBSERVED_OUTPUT_EVERY
        });
        if !output_due
            && known.as_ref().is_some_and(|known| {
                known.generation == generation && known.sent.activity == session.activity && known.sent.tags == session.tags
            })
        {
            continue;
        }
        let (program_status, program_reported) =
            tracker.and_then(|tracker| tracker.snapshot_since(None)).map(|(_, records, reported)| (records, reported)).unwrap_or_default();
        let observation = SessionObservation {
            session_id: session.session_id.clone(),
            tags: session.tags,
            activity: session.activity,
            stable_since_unix_ms: session.stable_since_unix_ms,
            output_changed_at_unix_ms,
            program_status,
            program_reported,
            recognizer: tracker.and_then(|tracker| tracker.recognizer()),
        };
        if let Some(known) = known.filter(|_| !output_due) {
            // Roles that only moved on the screen, or times.
            let SessionObservation { stable_since_unix_ms, output_changed_at_unix_ms, .. } = known.sent;
            if known.sent == (SessionObservation { stable_since_unix_ms, output_changed_at_unix_ms, ..observation.clone() }) {
                known.generation = generation;
                continue;
            }
        }
        client
            .known_observations
            .insert(session.session_id, KnownObservation { generation, sent: observation.clone(), sent_at: Instant::now() });
        client.send(DaemonMessage::Observation(ObservationEvent::Observed(observation)))?;
    }
    Ok(())
}

fn service_activity_subscriptions(
    layout: &RuntimeLayout,
    sessions: &HashMap<String, HostedSession>,
    packet_clients: &mut Vec<PacketClient>,
) -> Result<(), String> {
    for client in packet_clients {
        if client.dead {
            continue;
        }
        let mut status_frames = Vec::new();
        for (channel, session) in &mut client.channels {
            if !session.program_status {
                continue;
            }
            if let Some(hosted) = sessions.get(&session.session_id) {
                if let Some((generation, available, records, _, program_reported)) =
                    hosted.actor.program_status_since(session.status_generation)
                {
                    session.status_generation = Some(generation);
                    status_frames.push(
                        PacketFrame::new(
                            *channel,
                            cleat_protocol::packet::MSG_SESSION_PROGRAM_STATUS,
                            &crate::attach_status::StatusSnapshot { available, records, program_reported },
                        )
                        .map_err(|e| e.to_string())?,
                    );
                }
            }
        }
        for frame in status_frames {
            client.enqueue_frame(&frame)?;
        }
        if client.observations {
            service_observations(layout, sessions, client)?;
            continue;
        }
        if client.program_status {
            let selected = matching_activity_sessions(sessions, |id, tags| client.selects(id, tags), 500);
            let Some(admitted) = client.admit_activity(layout, &selected) else { continue };
            if let Err(message) = admitted {
                client.send(DaemonMessage::ChannelError(ControlError::new(CHANNEL_CONTROL, message)))?;
                client.program_status = false;
                client.known_program_status.clear();
                client.known_program_status_generation.clear();
                continue;
            }
            let mut current_ids = HashSet::new();
            for selected in selected {
                let hosted = &sessions[&selected.session_id];
                current_ids.insert(selected.session_id.clone());
                let prior = client.known_program_status.get(&selected.session_id);
                let attribution_changed = prior.is_none_or(|known| known.tags != selected.tags);
                let generation = prior
                    .filter(|known| known.tags == selected.tags)
                    .and_then(|_| client.known_program_status_generation.get(&selected.session_id).copied());
                let Some((generation, available, records, roles, _)) = hosted.actor.program_status_since(generation) else {
                    continue;
                };
                client.known_program_status_generation.insert(selected.session_id.clone(), generation);
                if client.recognizer_roles && (attribution_changed || client.known_roles.get(&selected.session_id) != Some(&roles)) {
                    client.known_roles.insert(selected.session_id.clone(), roles.clone());
                    client.enqueue_control(
                        MSG_CONTROL_ACTIVITY_EVENT,
                        &ActivityEvent::RolesChanged {
                            session_id: selected.session_id.clone(),
                            tags: selected.tags.clone(),
                            roles,
                            changed_at_unix_ms: unix_time_ms(),
                        },
                    )?;
                }
                let session = cleat_protocol::packet::ProgramStatusSession {
                    session_id: selected.session_id,
                    tags: selected.tags,
                    available,
                    records,
                };
                if client.known_program_status.get(&session.session_id) != Some(&session) {
                    client.known_program_status.insert(session.session_id.clone(), session.clone());
                    client.enqueue_control(
                        MSG_CONTROL_ACTIVITY_EVENT,
                        &ActivityEvent::ProgramStatusChanged { session, changed_at_unix_ms: unix_time_ms() },
                    )?;
                }
            }
            let removed = client.known_program_status.keys().filter(|id| !current_ids.contains(*id)).cloned().collect::<Vec<_>>();
            for id in removed {
                client.known_program_status_generation.remove(&id);
                if client.recognizer_roles && client.known_roles.remove(&id).is_some() {
                    client.enqueue_control(
                        MSG_CONTROL_ACTIVITY_EVENT,
                        &ActivityEvent::RolesChanged {
                            session_id: id.clone(),
                            tags: client.known_program_status.get(&id).map(|known| known.tags.clone()).unwrap_or_default(),
                            roles: Vec::new(),
                            changed_at_unix_ms: unix_time_ms(),
                        },
                    )?;
                }
                if let Some(mut session) = client.known_program_status.remove(&id) {
                    session.records.clear();
                    client.enqueue_control(
                        MSG_CONTROL_ACTIVITY_EVENT,
                        &ActivityEvent::ProgramStatusChanged { session, changed_at_unix_ms: unix_time_ms() },
                    )?;
                }
            }
        }
        let Some(stable_threshold_ms) = client.screen_activity_stable_ms else {
            continue;
        };
        let current = matching_activity_sessions(sessions, |id, tags| client.selects(id, tags), stable_threshold_ms);
        let Some(admitted) = client.admit_activity(layout, &current) else { continue };
        if let Err(message) = admitted {
            client.send(DaemonMessage::ChannelError(ControlError::new(CHANNEL_CONTROL, message)))?;
            client.screen_activity_stable_ms = None;
            client.known_activity_sessions.clear();
            client.activity_output_leases.clear();
            continue;
        }

        let current_ids = current.iter().map(|session| session.session_id.clone()).collect::<HashSet<_>>();
        for session in current {
            let prior = client.known_activity_sessions.get(&session.session_id);
            let added = prior.is_none();
            let changed = prior.is_some_and(|known| known.activity != session.activity);
            client.known_activity_sessions.insert(session.session_id.clone(), session.clone());
            if added {
                client.enqueue_control(
                    MSG_CONTROL_ACTIVITY_EVENT,
                    &ActivityEvent::MembershipAdded { session, changed_at_unix_ms: unix_time_ms() },
                )?;
            } else if changed {
                let changed_at_unix_ms = match session.activity {
                    ScreenActivity::Active => session.last_output_at_unix_ms.unwrap_or(session.stable_since_unix_ms),
                    ScreenActivity::Stable => session.stable_since_unix_ms.saturating_add(stable_threshold_ms),
                };
                client.enqueue_control(MSG_CONTROL_ACTIVITY_EVENT, &ActivityEvent::ActivityChanged { session, changed_at_unix_ms })?;
            }
        }

        let mut removed_ids =
            client.known_activity_sessions.keys().filter(|session_id| !current_ids.contains(*session_id)).cloned().collect::<Vec<_>>();
        removed_ids.sort();
        for session_id in removed_ids {
            let Some(removed) = client.known_activity_sessions.remove(&session_id) else {
                continue;
            };
            client.enqueue_control(
                MSG_CONTROL_ACTIVITY_EVENT,
                &ActivityEvent::MembershipRemoved { session_id, tags: removed.tags, changed_at_unix_ms: unix_time_ms() },
            )?;
        }
    }
    Ok(())
}

fn directory_entry_matches_selectors(entry: &DirectoryEntry, selectors: &[String]) -> bool {
    selectors.iter().all(|selector| entry.tags.contains(selector))
}

fn broadcast_directory_upsert(entry: DirectoryEntry, packet_clients: &mut Vec<PacketClient>) -> Result<(), String> {
    for client in packet_clients {
        if client.selects(&entry.session_id, &entry.tags) {
            client.known_directory_sessions.insert(entry.session_id.clone());
            client.send(DaemonMessage::DirectoryChanged(DirectoryDelta {
                daemon: None,
                upserted: vec![entry.clone()],
                removed_session_ids: Vec::new(),
            }))?;
        } else if client.known_directory_sessions.remove(&entry.session_id) {
            client.send(DaemonMessage::DirectoryChanged(DirectoryDelta {
                daemon: None,
                upserted: Vec::new(),
                removed_session_ids: vec![entry.session_id.clone()],
            }))?;
        }
    }
    Ok(())
}

fn broadcast_directory_remove(session_id: &str, packet_clients: &mut Vec<PacketClient>) -> Result<(), String> {
    for client in packet_clients {
        if client.known_directory_sessions.remove(session_id) {
            client.send(DaemonMessage::DirectoryChanged(DirectoryDelta {
                daemon: None,
                upserted: Vec::new(),
                removed_session_ids: vec![session_id.to_string()],
            }))?;
        }
    }
    Ok(())
}

#[cfg(not(debug_assertions))]
fn maybe_panic_for_containment_test(_session_id: &str) {}

#[cfg(debug_assertions)]
fn maybe_panic_for_containment_test(session_id: &str) {
    if std::env::var("CLEAT_TEST_PANIC_SESSION_TICK").as_deref() == Ok(session_id) {
        panic!("test-requested panic for session {session_id}");
    }
}

#[cfg(not(debug_assertions))]
fn maybe_fail_after_http_upgrade(_route: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(debug_assertions)]
fn maybe_fail_after_http_upgrade(route: &str) -> Result<(), String> {
    if std::env::var("CLEAT_TEST_FAIL_AFTER_HTTP_UPGRADE").as_deref() == Ok(route) {
        return Err(format!("test-requested failure after {route} upgrade"));
    }
    Ok(())
}

fn cleanup_exited_session(layout: &RuntimeLayout, id: &str, should_keep_session_dir: bool) {
    let session_dir = layout.session_dir(id);
    let _ = fs::remove_file(layout.foreground_path(id));
    if should_keep_session_dir {
        let _ = crate::recreate::note_end(&session_dir);
    } else {
        let _ = fs::remove_dir_all(&session_dir);
    }
}

fn service_hosted_session(
    layout: &RuntimeLayout,
    id: &str,
    hosted: &mut HostedSession,
    packet_clients: &mut Vec<PacketClient>,
) -> Result<bool, String> {
    let mut did_work = false;
    let previous_controller_count = hosted.active_client.is_some();
    let previous_watcher_count = hosted.watchers.len();
    let mut resized = false;

    let output_drained =
        drain_raw_output_tap(layout, id, &hosted.actor, &mut hosted.raw_output_tap, &mut hosted.active_client, &mut hosted.watchers)?;
    did_work |= output_drained;
    drain_watcher_inputs(&mut hosted.watchers);

    if hosted.active_client.is_some() {
        let mut client_disconnected = false;
        let mut pending = VecDeque::new();
        if let Some(client) = hosted.active_client.as_mut() {
            // A read error is the client's, exactly like a clean disconnect: one that closes with
            // output unread resets the connection. The session goes on without it.
            client_disconnected = !client.drain_input_frames(&mut pending, Duration::ZERO).unwrap_or(false);
        }

        coalesce_resize_bursts(&mut pending);

        while let Some(frame) = pending.pop_front() {
            did_work = true;
            match frame {
                Frame::Input(bytes) => {
                    if let Err(error) = hosted.actor.controller_input(0, TerminalInputEvent::RawBytes(bytes)) {
                        if let Some(client) = hosted.active_client.as_mut() {
                            client.enqueue_frame(&Frame::Error(error))?;
                        }
                    }
                }
                Frame::Resize { cols, rows } => {
                    let size = hosted.fixed_size.unwrap_or((cols, rows));
                    hosted.actor.resize(size.0, size.1)?;
                    hosted.applied_size = size;
                    resized = true;
                }
                _ => {}
            }
        }

        if client_disconnected && hosted.active_client.is_some() {
            let _ = fs::remove_file(layout.foreground_path(id));
            hosted.actor.record_detach()?;
            hosted.actor.set_query_passthrough(false)?;
            hosted.active_client = None;
            did_work = true;
        }
    }

    let client_writable = match hosted.active_client.as_mut() {
        Some(client) => client.flush_pending_output()?,
        None => true,
    };
    if !client_writable {
        let _ = fs::remove_file(layout.foreground_path(id));
        hosted.actor.record_detach()?;
        hosted.actor.set_query_passthrough(false)?;
        hosted.active_client = None;
        did_work = true;
    }
    flush_watchers(&mut hosted.watchers);
    push_due_packet_renders(id, &hosted.actor, packet_clients, &mut hosted.packet_render_cache)?;
    if output_drained {
        hosted.actor.enqueue_screen_activity_flush()?;
    }
    let seats_changed =
        resized || previous_controller_count != hosted.active_client.is_some() || previous_watcher_count != hosted.watchers.len();
    if seats_changed {
        announce_seat_state(hosted, packet_clients)?;
    }
    if hosted.running_changed() || seats_changed {
        broadcast_directory_upsert(directory_entry_for_session(layout, hosted, packet_clients)?, packet_clients)?;
    }

    service_pending_sends(&mut hosted.pending_sends);
    service_pending_waits(&hosted.actor, &mut hosted.pending_waits, &mut hosted.screen_stable_snapshot_generation);
    service_pending_expects(layout, id, &hosted.actor, &mut hosted.pending_expects)?;
    // Recording flush happens actor-side after each pump slice; no per-tick
    // round-trip here (ADR 0004: the servicing side is never blocked).

    Ok(did_work)
}

/// A terminal drag generates a run of resize frames, but only the final size
/// is meaningful until an input frame establishes an ordering boundary. Each
/// resize synchronously pumps the PTY actor, so applying every intermediate
/// size can fill the raw-output tap before the daemon returns to drain it.
fn coalesce_resize_bursts(pending: &mut VecDeque<Frame>) {
    let mut coalesced = VecDeque::with_capacity(pending.len());
    let mut latest_resize = None;

    while let Some(frame) = pending.pop_front() {
        match frame {
            Frame::Resize { .. } => latest_resize = Some(frame),
            frame => {
                if let Some(resize) = latest_resize.take() {
                    coalesced.push_back(resize);
                }
                coalesced.push_back(frame);
            }
        }
    }
    if let Some(resize) = latest_resize {
        coalesced.push_back(resize);
    }
    *pending = coalesced;
}

/// Whether a screen-stable wait needs a fresh full-grid fingerprint. An
/// unchanged render generation means the actor has fed nothing to the engine
/// since the last fingerprint, so the screen cannot have changed and the
/// existing stability window simply keeps aging without a snapshot.
fn screen_stable_needs_snapshot(current_generation: u64, last_snapshot_generation: Option<u64>) -> bool {
    last_snapshot_generation != Some(current_generation)
}

fn service_pending_sends(sends: &mut Vec<PendingSend>) {
    sends.retain_mut(|send| {
        let result = match send.result.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("session actor unavailable".into()),
        };
        match result {
            Ok(outcome) => {
                let _ = http_uds::write_json(&mut send.stream, StatusCode::OK, &http_uds::SendResponse::from(outcome));
            }
            Err(error) => {
                let _ = http_uds::write_json(
                    &mut send.stream,
                    StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                    &error,
                );
            }
        }
        false
    });
}

fn fail_selector_waits(pending_waits: &mut Vec<PendingWait>, error: &str) {
    pending_waits.retain_mut(|wait| {
        if wait.selectors.is_empty() {
            return true;
        }
        let _ = http_uds::write_json(&mut wait.stream, StatusCode::CONFLICT, &crate::screen_query::error("screen_query_failed", error));
        false
    });
}

fn service_pending_waits(actor: &SessionActor, pending_waits: &mut Vec<PendingWait>, last_snapshot_generation: &mut Option<u64>) {
    let screen_stable_fingerprint = if pending_waits.iter().any(|wait| wait.screen_stable.is_some()) {
        // Read the generation before snapshotting: a pump landing in between
        // costs one redundant snapshot next tick instead of a missed change.
        let generation = actor.observation().render_generation();
        if screen_stable_needs_snapshot(generation, *last_snapshot_generation) {
            let fingerprint = actor.full_snapshot().ok().map(ScreenStableFingerprint::from_snapshot);
            if fingerprint.is_some() {
                *last_snapshot_generation = Some(generation);
            }
            fingerprint
        } else {
            None
        }
    } else {
        *last_snapshot_generation = None;
        None
    };
    // One lazy tree per servicing tick, shared by all selector waits.
    let selector_tree = if pending_waits.iter().any(|wait| !wait.selectors.is_empty()) {
        match actor.screen_tree() {
            Ok(tree) => Some(tree),
            Err(error) => {
                fail_selector_waits(pending_waits, &error);
                None
            }
        }
    } else {
        None
    };
    let now = Instant::now();
    pending_waits.retain_mut(|wait| {
        let elapsed = wait.registered_at.elapsed();
        let elapsed_ms = elapsed.as_millis() as u64;

        if elapsed_ms >= wait.timeout_ms {
            let _ = write_http_wait_result(&mut wait.stream, crate::protocol::WaitStatus::Timeout, elapsed_ms);
            return false;
        }

        if let (Some(state), Some(fingerprint)) = (wait.screen_stable.as_mut(), screen_stable_fingerprint.as_ref()) {
            state.observe(fingerprint.clone(), now);
        }

        let mut selectors = wait.selectors.iter();
        for condition in &wait.conditions {
            match condition {
                crate::protocol::WaitCondition::Select { .. } => {
                    let selector = selectors.next().expect("parsed at registration");
                    if selector_tree.as_ref().is_some_and(|tree| !selector.evaluate(tree).is_empty()) {
                        let _ = write_http_wait_ready(&mut wait.stream, condition, elapsed_ms);
                        return false;
                    }
                }
                crate::protocol::WaitCondition::ProgramState { states } => {
                    if actor.program_status_matches(states) {
                        let _ = write_http_wait_ready(&mut wait.stream, condition, elapsed_ms);
                        return false;
                    }
                }
                crate::protocol::WaitCondition::OutputIdle { quiet_ms } => {
                    let silence_since = match actor.last_pty_output_at().ok().flatten() {
                        Some(t) if t > wait.registered_at => t,
                        _ => wait.registered_at,
                    };
                    let quiet_duration = silence_since.elapsed().as_millis() as u64;
                    if quiet_duration >= *quiet_ms {
                        let _ = write_http_wait_ready(&mut wait.stream, condition, elapsed_ms);
                        return false;
                    }
                }
                crate::protocol::WaitCondition::TextMatch { text } => {
                    if actor.screen_contains(text.clone()).unwrap_or(false) {
                        let _ = write_http_wait_ready(&mut wait.stream, condition, elapsed_ms);
                        return false;
                    }
                }
                crate::protocol::WaitCondition::ScreenStable { stable_ms } => {
                    if let Some(state) = wait.screen_stable.as_ref() {
                        let stable_duration_ms = state.stable_since.elapsed().as_millis() as u64;
                        if stable_duration_ms >= *stable_ms {
                            let _ = write_http_wait_ready(&mut wait.stream, condition, elapsed_ms);
                            return false;
                        }
                    }
                }
            }
        }

        true
    });
}

fn service_pending_expects(
    layout: &RuntimeLayout,
    id: &str,
    actor: &SessionActor,
    pending_expects: &mut Vec<PendingExpect>,
) -> Result<(), String> {
    if pending_expects.is_empty() {
        return Ok(());
    }

    actor.flush_recording()?;
    let cast_path = layout.session_dir(id).join(crate::recording::CAST_FILE_NAME);
    pending_expects.retain_mut(|expect| {
        let elapsed = expect.registered_at.elapsed();
        let elapsed_ms = elapsed.as_millis() as u64;

        if elapsed_ms >= expect.timeout_ms {
            let _ = write_http_wait_result(&mut expect.stream, crate::protocol::WaitStatus::Timeout, elapsed_ms);
            return false;
        }

        let Ok(bounds) = crate::cast_reader::bounds(&cast_path) else {
            return true;
        };
        // A write that failed is cut off again, so the end can move back too.
        if bounds.end != expect.last_checked_end {
            expect.last_checked_end = bounds.end;
            match crate::cast_reader::read_output_since(&cast_path, expect.since_offset) {
                Ok(events) => {
                    let output: String = events.iter().map(|e| e.data.as_str()).collect();
                    if output.contains(&expect.text) {
                        let _ = write_http_wait_result(&mut expect.stream, crate::protocol::WaitStatus::Ready, elapsed_ms);
                        return false;
                    }
                }
                Err(CastError::Discarded(message)) => {
                    let _ = http_uds::write_error(&mut expect.stream, StatusCode::GONE, &message);
                    return false;
                }
                Err(CastError::Read(_)) => {}
            }
        }

        true
    });
    Ok(())
}

fn finish_exited_session(
    layout: &RuntimeLayout,
    id: &str,
    hosted: &mut HostedSession,
    packet_clients: &mut [PacketClient],
) -> Result<bool, String> {
    drain_raw_output_tap(layout, id, &hosted.actor, &mut hosted.raw_output_tap, &mut hosted.active_client, &mut hosted.watchers)?;
    service_pending_sends(&mut hosted.pending_sends);
    for mut send in hosted.pending_sends.drain(..) {
        let _ = http_uds::write_json(
            &mut send.stream,
            StatusCode::INTERNAL_SERVER_ERROR,
            &crate::host::submission::SendError::new(500, "error", "session exited during submission"),
        );
    }
    for mut wait in hosted.pending_waits.drain(..) {
        let elapsed_ms = wait.registered_at.elapsed().as_millis() as u64;
        let _ = write_http_wait_result(&mut wait.stream, crate::protocol::WaitStatus::SessionGone, elapsed_ms);
    }
    for mut expect in hosted.pending_expects.drain(..) {
        let elapsed_ms = expect.registered_at.elapsed().as_millis() as u64;
        let _ = write_http_wait_result(&mut expect.stream, crate::protocol::WaitStatus::SessionGone, elapsed_ms);
    }
    if let Some(client) = hosted.active_client.as_mut() {
        let _ = client.flush_pending_output();
    }
    flush_watchers(&mut hosted.watchers);
    flush_packet_clients(packet_clients);
    Ok(hosted.actor.should_keep_session_dir().unwrap_or(hosted.should_keep_session_dir))
}

#[cfg(not(any(unix, windows)))]
pub fn run_session_daemon(_root: &Path, _session: &SessionMetadata) -> Result<(), String> {
    Err("session daemon is only supported on unix".into())
}

struct HttpRequestState<'a> {
    older: &'a mut older_processes::OlderProcesses,
    older_sessions: &'a mut Option<Vec<cleat_protocol::protocol::InspectResult>>,
    #[cfg(unix)]
    pending_terminations: &'a mut Vec<PendingTermination>,
    layout: &'a RuntimeLayout,
    /// Another process has published itself at this daemon's address.
    draining: &'a mut bool,
    sessions: &'a mut HashMap<String, HostedSession>,
    packet_clients: &'a mut Vec<PacketClient>,
    now: Instant,
    next_packet_client_id: &'a mut u64,
    #[cfg(unix)]
    transfers: &'a mut transfer_host::TransferHub,
    admission: &'a mut crate::output_admission::Admission,
}

#[cfg(any(unix, windows))]
struct PendingHttpHandshake {
    stream: SessionStream,
    buffer: Vec<u8>,
    deadline: Instant,
    #[cfg(windows)]
    reader: crate::platform::ipc::OverlappedRead,
}

/// A parsed request. One whose subscription waits for output admission has
/// changed nothing yet, and is handled again when the verdict arrives.
struct PendingHttpRequest {
    stream: SessionStream,
    request: Box<http_uds::HttpRequest>,
    admission: crate::output_admission::Admission,
    /// For a list of sessions: those of the daemon's older processes.
    older_sessions: Option<Vec<cleat_protocol::protocol::InspectResult>>,
}

enum HttpHandshakePoll {
    Pending(bool),
    Ready(Box<http_uds::HttpRequest>),
}

#[cfg(any(unix, windows))]
impl PendingHttpHandshake {
    fn new(stream: SessionStream) -> Result<Self, String> {
        set_stream_nonblocking(&stream, true)?;
        set_stream_write_timeout(&stream, Some(SESSION_HTTP_RESPONSE_WRITE_DEADLINE))?;
        #[cfg(windows)]
        let reader =
            crate::platform::ipc::OverlappedRead::new(&stream, 8192).map_err(|err| format!("create HTTP handshake reader: {err}"))?;
        Ok(Self {
            stream,
            buffer: Vec::new(),
            deadline: Instant::now() + SESSION_HTTP_HANDSHAKE_DEADLINE,
            #[cfg(windows)]
            reader,
        })
    }

    fn poll(&mut self, now: Instant) -> io::Result<HttpHandshakePoll> {
        let mut did_work = false;
        loop {
            if self.buffer.len() >= 5 && !http_uds::looks_like_http_prefix(&self.buffer[..5]) {
                return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "connection did not start with HTTP"));
            }
            if let Some(request) = http_uds::try_parse_request(&self.buffer)? {
                return Ok(HttpHandshakePoll::Ready(Box::new(request)));
            }

            let Some(chunk) = self.read_available()? else {
                // Only now: this process may have been the one held up, with
                // the request waiting all the while.
                if now >= self.deadline {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "HTTP request handshake deadline exceeded"));
                }
                return Ok(HttpHandshakePoll::Pending(did_work));
            };
            if chunk.is_empty() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed before HTTP request completed"));
            }
            self.buffer.extend_from_slice(&chunk);
            did_work = true;
        }
    }

    #[cfg(unix)]
    fn read_available(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut chunk = vec![0; 8192];
        match retry_interrupted(|| self.stream.read(&mut chunk)) {
            Ok(read) => {
                chunk.truncate(read);
                Ok(Some(chunk))
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(err) => Err(err),
        }
    }

    #[cfg(windows)]
    fn read_available(&mut self) -> io::Result<Option<Vec<u8>>> {
        self.reader.poll()
    }

    fn into_stream(self) -> SessionStream {
        self.stream
    }
}

/// Start a guarded clear of exactly `draft`; its answer goes out once the actor has decided.
fn begin_composer_clear(
    hosted: &mut HostedSession,
    stream: &mut SessionStream,
    draft: &str,
    controller_idle_ms: u64,
    marker_name: Option<String>,
    keeping: crate::host::actor::DraftKeeping,
) -> Result<(), String> {
    let (selector, keys) = match crate::host::submission::composer_clear(draft) {
        Ok(clear) => clear,
        Err(error) => return http_uds::write_json(stream, StatusCode::BAD_REQUEST, &error).map_err(|e| e.to_string()),
    };
    let pending_stream = stream.try_clone().map_err(|err| format!("clone clear response: {err}"))?;
    let preconditions = crate::host::actor::SendPreconditions {
        controller_idle: Some(Duration::from_millis(controller_idle_ms)),
        selector: Some(selector),
    };
    let result = hosted.actor.begin_clear_draft(draft, keys, preconditions, marker_name, keeping)?;
    hosted.pending_sends.push(PendingSend { stream: pending_stream, result });
    Ok(())
}

fn handle_http_request(
    stream: &mut SessionStream,
    request: &http_uds::HttpRequest,
    state: &mut HttpRequestState<'_>,
    response_committed: &mut bool,
) -> Result<(), String> {
    // All output transports require an explicit upgraded-client declaration.
    // Validate before touching a session, sending a replay or granting a role.
    let output_context = if matches!(
        http_uds::route(request),
        http_uds::Route::SessionAttach { .. } | http_uds::Route::SessionWatch { .. } | http_uds::Route::PacketConnect
    ) {
        match crate::output_admission::verify(request, stream) {
            Ok(context) => Some(context),
            Err(message) => {
                return http_uds::write_error(stream, StatusCode::UPGRADE_REQUIRED, &message)
                    .map_err(|err| format!("write output admission error: {err}"))
            }
        }
    } else {
        None
    };
    let route = http_uds::route(request);
    if let Some(id) = route.session_id() {
        let holder_epoch = match http_uds::request_hosting_epoch(request) {
            Ok(epoch) => epoch,
            Err(err) => {
                return http_uds::write_error(stream, StatusCode::BAD_REQUEST, &err)
                    .map_err(|err| format!("write HTTP error response: {err}"))
            }
        };
        match state.sessions.get(id) {
            None => {
                #[cfg(unix)]
                if let Some(held) = state.transfers.held(id) {
                    return match route {
                        http_uds::Route::SessionInspect { .. } => http_uds::write_json(stream, StatusCode::OK, &held.record),
                        _ => http_uds::write_error(stream, StatusCode::CONFLICT, &held.message()),
                    }
                    .map_err(|err| format!("write HTTP response: {err}"));
                }
                if *state.draining {
                    return write_superseded(stream);
                }
            }
            Some(hosted) => {
                if hosted.exit_finalized
                    && (route.mutates_session()
                        || matches!(route, http_uds::Route::SessionAttach { .. } | http_uds::Route::SessionWatch { .. }))
                    && !matches!(route, http_uds::Route::SessionDelete { .. })
                {
                    return http_uds::write_error(
                        stream,
                        StatusCode::CONFLICT,
                        "session has exited; retained program status awaits acknowledgement",
                    )
                    .map_err(|err| err.to_string());
                }
                if let Some(held) = holder_epoch.filter(|held| route.mutates_session() && *held != hosted.hosting_epoch) {
                    #[cfg(unix)]
                    return transfer_host::write_stale_holder(stream, id, hosted.hosting_epoch, held)
                        .map_err(|err| format!("write HTTP stale-holder response: {err}"));
                    #[cfg(not(unix))]
                    return http_uds::write_error(
                        stream,
                        StatusCode::CONFLICT,
                        &format!(
                            "stale holder: session {id} is at hosting epoch {}; this holder's epoch {held} is stale",
                            hosted.hosting_epoch
                        ),
                    )
                    .map_err(|err| format!("write HTTP stale-holder response: {err}"));
                }
                if hosted.transferring && route_waits_for_transfer(&route) {
                    return http_uds::write_error(stream, StatusCode::CONFLICT, &transferring_message(id))
                        .map_err(|err| format!("write HTTP transferring response: {err}"));
                }
            }
        }
    }
    match route {
        http_uds::Route::Root | http_uds::Route::Health => {
            let hello = advertised_hello();
            let build = crate::build_info::current();
            // Exercise an installed-binary upgrade with real daemons in integration tests.
            #[cfg(debug_assertions)]
            let build = match std::env::var("CLEAT_TEST_DAEMON_BUILD_SHA") {
                Ok(sha) => cleat_protocol::build_info::BuildInfo { git_sha: Some(sha), ..build },
                Err(_) => build,
            };
            http_uds::write_json(
                stream,
                StatusCode::OK,
                &serde_json::json!({
                    "service": "cleat-session",
                    "build": build,
                    "pid": std::process::id(),
                    "session": state.layout.daemon_name(),
                    "packet_protocol": {"version": hello.version, "min_supported_version": hello.min_supported_version},
                    "ok": true,
                    "drain_state": if *state.draining { "draining" } else { "serving" },
                    "session_count": live_session_count(state),
                }),
            )
            .map_err(|err| format!("write HTTP response: {err}"))
        }
        http_uds::Route::Update if *state.draining => write_superseded(stream),
        http_uds::Route::Update => {
            let body = if request.body().is_empty() {
                http_uds::UpdateRequest::default()
            } else {
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP update request: {err}"))?
            };
            let response = stream.try_clone().map_err(|err| format!("clone HTTP update stream: {err}"))?;
            *response_committed = true;
            state.older.update(state.layout, response, body.drop_incompatible);
            Ok(())
        }
        http_uds::Route::Supersede => {
            *state.draining = true;
            state.older.stand_down();
            // Viewers find the new process at the address they already have.
            for client in state.packet_clients.iter_mut() {
                client.disconnect();
            }
            http_uds::write_no_content(stream).map_err(|err| format!("write HTTP supersede response: {err}"))
        }
        http_uds::Route::HeldSessions => {
            #[cfg(unix)]
            {
                let handing = stream.try_clone().map_err(|err| format!("clone HTTP stream: {err}"))?;
                *response_committed = true;
                state.transfers.hand_over_held(handing)
            }
            #[cfg(not(unix))]
            http_uds::write_error(stream, StatusCode::NOT_IMPLEMENTED, "session transfer is only supported on Unix")
                .map_err(|err| format!("write HTTP error response: {err}"))
        }
        http_uds::Route::Transfer | http_uds::Route::EmbeddedTransfer => {
            #[cfg(unix)]
            let embedded = matches!(route, http_uds::Route::EmbeddedTransfer);
            if !http_uds::request_has_upgrade_token(request, http_uds::TRANSFER_UPGRADE) {
                return http_uds::write_error(stream, StatusCode::BAD_REQUEST, "missing Upgrade: cleat-transfer/1")
                    .map_err(|err| format!("write HTTP transfer upgrade error: {err}"));
            }
            #[cfg(unix)]
            {
                let transfer_stream = stream.try_clone().map_err(|err| format!("clone HTTP transfer stream: {err}"))?;
                *response_committed = true;
                http_uds::write_transfer_switching_protocols(stream)
                    .map_err(|err| format!("write HTTP transfer upgrade response: {err}"))?;
                state.transfers.accept_incoming(transfer_stream, embedded);
                Ok(())
            }
            #[cfg(not(unix))]
            http_uds::write_error(stream, StatusCode::NOT_IMPLEMENTED, "session transfer is only supported on Unix")
                .map_err(|err| format!("write HTTP transfer error: {err}"))
        }
        http_uds::Route::SessionAdopt { id } => {
            #[cfg(unix)]
            {
                let Some(hosted) = state.sessions.get_mut(&id) else {
                    return write_missing_session(stream, &id);
                };
                if hosted.transferring || hosted.actor.observation().exited() || http_uds::request_hosting_epoch(request)?.is_none() {
                    return http_uds::write_error(
                        stream,
                        StatusCode::CONFLICT,
                        "adoption requires a live session and current holder epoch",
                    )
                    .map_err(|err| err.to_string());
                }
                let response = stream.try_clone().map_err(|err| err.to_string())?;
                http_uds::write_transfer_switching_protocols(stream).map_err(|err| err.to_string())?;
                *response_committed = true;
                state.transfers.start_embedded(hosted, response, state.layout.clone());
                Ok(())
            }
            #[cfg(not(unix))]
            {
                let _ = id;
                http_uds::write_error(stream, StatusCode::NOT_IMPLEMENTED, "session transfer is only supported on Unix")
                    .map_err(|err| err.to_string())
            }
        }
        http_uds::Route::SessionTransfer { id } => 'transfer: {
            let Some(hosted) = state.sessions.get_mut(&id) else {
                break 'transfer write_missing_session(stream, &id);
            };
            let body: http_uds::SessionTransferRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP transfer request: {err}"))?;
            let target = RuntimeLayout::new(PathBuf::from(&body.runtime_root)).with_daemon(body.daemon.clone())?;
            let same_daemon = target.daemon_name() == state.layout.daemon_name() && same_path(target.root(), state.layout.root());
            if same_daemon && !*state.draining {
                break 'transfer http_uds::write_error(
                    stream,
                    StatusCode::BAD_REQUEST,
                    &format!("session {id} is already hosted by daemon:{}", target.daemon_name()),
                )
                .map_err(|err| format!("write HTTP transfer error: {err}"));
            }
            if hosted.actor.observation().exited() {
                break 'transfer http_uds::write_error(stream, StatusCode::CONFLICT, &format!("session {id} has exited"))
                    .map_err(|err| format!("write HTTP transfer error: {err}"));
            }
            #[cfg(unix)]
            {
                let response = stream.try_clone().map_err(|err| format!("clone HTTP transfer response stream: {err}"))?;
                *response_committed = true;
                let timeout = Duration::from_millis(body.timeout_ms.clamp(100, 600_000));
                state.transfers.start_outgoing(hosted, response, target, same_daemon, timeout);
                Ok(())
            }
            #[cfg(not(unix))]
            http_uds::write_error(stream, StatusCode::NOT_IMPLEMENTED, "session transfer is only supported on Unix")
                .map_err(|err| format!("write HTTP transfer error: {err}"))
        }
        // What is left here is not the daemon's list. Only the newest process,
        // which adds its own, is told.
        http_uds::Route::Sessions if *state.draining && !http_uds::is_relayed(request) => write_superseded(stream),
        http_uds::Route::Sessions => {
            let mut sessions = Vec::new();
            for hosted in state.sessions.values() {
                sessions.push(inspect_hosted_session(hosted, state.packet_clients)?);
            }
            #[cfg(unix)]
            sessions.extend(state.transfers.all_held().map(|held| held.record.clone()));
            let mut known: HashSet<String> = sessions.iter().map(|session| session.session.id.clone()).collect();
            for session in state.older_sessions.take().into_iter().flatten() {
                if known.insert(session.session.id.clone()) {
                    sessions.push(session);
                }
            }
            sessions.sort_by(|a, b| a.session.id.cmp(&b.session.id));
            http_uds::write_json(stream, StatusCode::OK, &http_uds::SessionListResponse { sessions })
                .map_err(|err| format!("write HTTP sessions response: {err}"))
        }
        http_uds::Route::SessionCreate => {
            let session: SessionMetadata =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP session create request: {err}"))?;
            if *state.draining && !state.sessions.contains_key(&session.id) {
                return write_superseded(stream);
            }
            #[cfg(unix)]
            if let Some(held) = state.transfers.held(&session.id) {
                return http_uds::write_error(stream, StatusCode::CONFLICT, &held.message())
                    .map_err(|err| format!("write HTTP error response: {err}"));
            }
            crate::session_name::validate_session_name(&session.id)?;
            crate::runtime::validate_environment(&session.environment)?;
            crate::runtime::validate_program(session.cmd.as_deref(), session.argv.as_deref())?;
            vt::ensure_available(session.vt_engine)?;
            #[cfg(unix)]
            if state.transfers.transfer_pending(&session.id) {
                return http_uds::write_error(stream, StatusCode::CONFLICT, &format!("session {} is being transferred", session.id))
                    .map_err(|err| format!("write HTTP error response: {err}"));
            }
            let mut created = false;
            if !state.sessions.contains_key(&session.id) {
                let session_dir = state.layout.session_dir(&session.id);
                fs::create_dir_all(&session_dir).map_err(|err| format!("create session dir {}: {err}", session_dir.display()))?;
                crate::recreate::clear_end(&session_dir);
                let coordinates = state.layout.session_coordinates(&session.id)?;
                let hosted = HostedSession::spawn(session_dir, session.clone(), coordinates)?;
                #[cfg(unix)]
                state.transfers.note_epoch(&session.id, hosted.hosting_epoch);
                state.sessions.insert(session.id.clone(), hosted);
                created = true;
            }
            if created {
                if let Some(hosted) = state.sessions.get(&session.id) {
                    broadcast_directory_upsert(
                        directory_entry_for_session(state.layout, hosted, state.packet_clients)?,
                        state.packet_clients,
                    )?;
                }
            }
            let session =
                state.sessions.get(&session.id).ok_or_else(|| "created session disappeared before response".to_string())?.metadata.clone();
            http_uds::write_json(stream, StatusCode::OK, &http_uds::CreateSessionResponse { session })
                .map_err(|err| format!("write HTTP session create response: {err}"))
        }
        http_uds::Route::PacketConnect => {
            if *state.draining && !http_uds::is_relayed(request) {
                return write_superseded(stream);
            }
            let session_line::Agreed { speech, subscribe } = match session_line::agree(request) {
                Ok(agreed) => agreed,
                Err(refused) => {
                    return match refused.reason {
                        Some(reason) => http_uds::write_refusal(stream, refused.status, reason, &refused.message),
                        None => http_uds::write_error(stream, refused.status, &refused.message),
                    }
                    .map_err(|err| format!("write HTTP packet upgrade error: {err}"));
                }
            };
            let compact = speech.is_compact();
            let mut selectors = subscribe.selectors;
            crate::runtime::normalize_tags(&mut selectors);
            let mut directory = directory_snapshot_for_sessions(state.layout, state.sessions, state.packet_clients, &selectors)?;
            directory.daemon = Some(directory_daemon(*state.draining));
            #[cfg(unix)]
            directory.sessions.extend(state.transfers.all_held().map(|held| held.entry()));
            for entry in state.older.entries() {
                if !directory.sessions.iter().any(|known| known.session_id == entry.session_id) {
                    directory.sessions.push(entry.clone());
                }
            }
            directory.sessions.retain(|entry| {
                let allowed = subscribe.limit.as_ref().is_none_or(|limit| limit.allows(&entry.session_id, &entry.tags));
                allowed && directory_entry_matches_selectors(entry, &selectors)
            });
            directory.sessions.sort_by(|a, b| a.session_id.cmp(&b.session_id));
            let activity = subscribe
                .screen_activity_stable_ms
                .filter(|_| !subscribe.observations && !compact)
                .map(|stable_threshold_ms| activity_snapshot_for_sessions(state.sessions, &selectors, stable_threshold_ms));
            let output_context = output_context.expect("validated packet output context");
            let observed: Vec<_> = activity.iter().flat_map(|activity| &activity.sessions).map(|session| &*session.session_id).collect();
            let activity_output_leases = match state.admission.admit(&output_context, state.layout, &observed) {
                None => return Ok(()),
                Some(Ok(leases)) => leases,
                Some(Err(message)) => {
                    return http_uds::write_error(stream, StatusCode::CONFLICT, &message)
                        .map_err(|err| format!("write activity admission error: {err}"));
                }
            };
            let packet_stream = stream.try_clone().map_err(|err| format!("clone HTTP packet stream: {err}"))?;
            #[cfg(unix)]
            set_stream_nonblocking(&packet_stream, true).map_err(|err| format!("set HTTP packet stream nonblocking: {err}"))?;
            let client_id = *state.next_packet_client_id;
            let mut client = PacketClient::new(
                client_id,
                packet_stream,
                selectors,
                subscribe.screen_activity_stable_ms,
                &directory,
                activity.as_ref(),
                output_context,
            )?;
            client.heard_at = state.now;
            client.limit = subscribe.limit;
            client.stream_line().speech = speech;
            client.virtual_placements = subscribe.virtual_placements;
            client.observations = subscribe.observations;
            client.activity_output_leases = activity_output_leases;
            if compact {
                client.views = true;
                client.screen_activity_stable_ms = client.screen_activity_stable_ms.filter(|_| client.observations);
                client.enqueue_bytes(&session_line::hello()?)?;
            } else {
                client.program_status = subscribe.program_status || subscribe.recognizer_roles;
                client.recognizer_roles = subscribe.recognizer_roles;
                client.views = subscribe.views && advertised_hello().version >= cleat_protocol::packet::VIEWS_PROTOCOL_VERSION;
                client.enqueue_control(
                    MSG_CONTROL_HELLO,
                    &hello_for_subscription(client.virtual_placements, client.program_status, client.recognizer_roles, client.views),
                )?;
            }
            client.send(DaemonMessage::Directory(directory))?;
            if let Some(activity) = activity {
                client.enqueue_control(MSG_CONTROL_ACTIVITY_SNAPSHOT, &activity)?;
            }
            *response_committed = true;
            let upgrade = if compact { cleat_protocol::compact::UPGRADE } else { "cleat-packet/1" };
            http_uds::write_packet_switching_protocols(stream, upgrade, &client.output_context)
                .map_err(|err| format!("write HTTP packet upgrade response: {err}"))?;
            maybe_fail_after_http_upgrade("packet")?;
            *state.next_packet_client_id += 1;
            state.packet_clients.push(client);
            Ok(())
        }
        http_uds::Route::SessionInspect { id } => {
            let Some(hosted) = state.sessions.get(&id) else {
                return write_missing_session(stream, &id);
            };
            let result = inspect_hosted_session(hosted, state.packet_clients)?;
            http_uds::write_json(stream, StatusCode::OK, &result).map_err(|err| format!("write HTTP inspect response: {err}"))
        }
        http_uds::Route::SessionDelete { id } => {
            let Some(hosted) = state.sessions.get_mut(&id) else {
                return write_missing_session(stream, &id);
            };
            hosted.delete_requested = true;
            if hosted.exit_finalized {
                // Explicit session deletion disposes of retained results, without signalling a stale pid.
                hosted.actor.acknowledge_program_status();
                return http_uds::write_no_content(stream).map_err(|err| err.to_string());
            }
            #[cfg(unix)]
            begin_termination(&id, &mut hosted.termination_started, state.pending_terminations, Instant::now, || {
                hosted.actor.terminate_tree()
            })?;
            #[cfg(not(unix))]
            hosted.actor.dispatch_signal(TERMINATE_SIGNAL, crate::protocol::SignalTarget::Tree)?;
            http_uds::write_no_content(stream).map_err(|err| format!("write HTTP delete response: {err}"))
        }
        http_uds::Route::SessionAttach { id } => 'attach: {
            let Some(hosted) = state.sessions.get_mut(&id) else {
                break 'attach write_missing_session(stream, &id);
            };
            let body: http_uds::AttachRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP attach request: {err}"))?;
            let context = output_context.as_ref().expect("validated output context");
            let output_lease = match state.admission.admit(context, state.layout, &[&id]) {
                None => return Ok(()),
                Some(Ok(mut leases)) => leases.remove(&id).flatten(),
                Some(Err(message)) => {
                    return http_uds::write_error(stream, StatusCode::CONFLICT, &message)
                        .map_err(|err| format!("write output cycle error: {err}"))
                }
            };
            vacate_dead_packet_controller(hosted, state.packet_clients);
            let seat_is_held = hosted.active_client.is_some() || hosted.packet_control.has_controllers();
            if seat_is_held && body.strict {
                let holder = controller_identity(hosted, state.packet_clients)
                    .map(|identity| format!("{} ({})", identity.name, identity.kind.as_str()))
                    .unwrap_or_else(|| "unknown".to_string());
                http_uds::write_error(stream, StatusCode::CONFLICT, &format!("session {id} controller seat is held by {holder}"))
                    .map_err(|err| format!("write HTTP attach busy response: {err}"))?;
                break 'attach Ok(());
            }
            if seat_is_held && body.take {
                if let Some(controller) = hosted.active_client.take() {
                    let mut controller = controller;
                    controller.denial_reason = Some(RoleDenialReason { held_by: ControllerHolder::Stream });
                    hosted.watchers.push(controller);
                }
                hosted.packet_control.demote_all();
                hosted.actor.retain_input_sources(vec![])?;
                for client in state.packet_clients.iter_mut() {
                    for channel in client.channels.values_mut().filter(|c| c.session_id == id) {
                        for view in channel.views.values_mut() {
                            view.role = ChannelRole::Watcher;
                            view.denial_reason = Some(RoleDenialReason { held_by: ControllerHolder::Stream });
                        }
                    }
                }
            }
            let grant_controller = !seat_is_held || body.take;

            let capabilities = attach_capabilities_from_http(body.capabilities);
            let replay = if grant_controller {
                let size = hosted.fixed_size.unwrap_or((body.cols, body.rows));
                let replay = hosted.actor.apply_attach_state(size.0, size.1, capabilities)?;
                hosted.applied_size = size;
                replay
            } else {
                hosted.actor.replay_payload(capabilities)?
            };
            let attach_stream = stream.try_clone().map_err(|err| format!("clone HTTP attach stream: {err}"))?;
            let mut client = ActiveClient::new(attach_stream, capabilities, normalize_attachment_identity(body.identity))?;
            client._output_lease = output_lease;
            if !grant_controller {
                client.denial_reason = Some(RoleDenialReason {
                    held_by: if hosted.active_client.is_some() { ControllerHolder::Stream } else { ControllerHolder::Packet },
                });
            }
            let replay_mode = if hosted.had_foreground_client { ReplayMode::ResetTerminal } else { ReplayMode::FreshTerminal };
            let role = if grant_controller { "controller" } else { "watcher" };
            let seat_controller =
                if grant_controller { Some(client.identity.clone()) } else { controller_identity(hosted, state.packet_clients) };
            if !grant_controller {
                client.enqueue_frame(&Frame::SeatState(SeatState { role: role.to_string(), controller: seat_controller }))?;
            }
            drain_raw_output_tap_before_client_install(state.layout, &id, hosted, &mut client, replay, replay_mode)?;
            *response_committed = true;
            http_uds::write_switching_protocols(stream, output_context.as_ref().expect("validated output context"))
                .map_err(|err| format!("write HTTP attach upgrade response: {err}"))?;
            maybe_fail_after_http_upgrade("attach")?;
            #[cfg(unix)]
            set_stream_nonblocking(&client.stream, true).map_err(|err| format!("set HTTP attach stream nonblocking: {err}"))?;
            if grant_controller {
                let _ = fs::write(state.layout.foreground_path(&id), b"1");
                hosted.active_client = Some(client);
            } else {
                hosted.watchers.push(client);
            }
            let activation = (|| {
                if grant_controller {
                    hosted.actor.set_query_passthrough(true)?;
                    hosted.actor.record_attach()?;
                }
                announce_seat_state(hosted, state.packet_clients)?;
                broadcast_directory_upsert(directory_entry_for_session(state.layout, hosted, state.packet_clients)?, state.packet_clients)
            })();
            if let Err(err) = activation {
                if grant_controller {
                    hosted.active_client = None;
                    let _ = hosted.actor.set_query_passthrough(false);
                    let _ = fs::remove_file(state.layout.foreground_path(&id));
                } else {
                    hosted.watchers.pop();
                }
                return Err(err);
            }
            hosted.had_foreground_client |= grant_controller;
            Ok(())
        }
        http_uds::Route::SessionWatch { id } => {
            let Some(hosted) = state.sessions.get_mut(&id) else {
                return write_missing_session(stream, &id);
            };
            let body: http_uds::AttachRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP watch request: {err}"))?;
            let context = output_context.as_ref().expect("validated output context");
            let output_lease = match state.admission.admit(context, state.layout, &[&id]) {
                None => return Ok(()),
                Some(Ok(mut leases)) => leases.remove(&id).flatten(),
                Some(Err(message)) => {
                    return http_uds::write_error(stream, StatusCode::CONFLICT, &message)
                        .map_err(|err| format!("write output cycle error: {err}"))
                }
            };
            let capabilities = attach_capabilities_from_http(body.capabilities);
            let replay = hosted.actor.replay_payload(capabilities)?;
            let watch_stream = stream.try_clone().map_err(|err| format!("clone HTTP watch stream: {err}"))?;
            let mut watcher = ActiveClient::new(watch_stream, capabilities, normalize_attachment_identity(body.identity))?;
            watcher._output_lease = output_lease;
            watcher.enqueue_frame(&Frame::SeatState(SeatState {
                role: "watcher".to_string(),
                controller: controller_identity(hosted, state.packet_clients),
            }))?;
            drain_raw_output_tap_before_client_install(state.layout, &id, hosted, &mut watcher, replay, ReplayMode::FreshTerminal)?;
            *response_committed = true;
            http_uds::write_switching_protocols(stream, output_context.as_ref().expect("validated output context"))
                .map_err(|err| format!("write HTTP watch upgrade response: {err}"))?;
            maybe_fail_after_http_upgrade("watch")?;
            #[cfg(unix)]
            set_stream_nonblocking(&watcher.stream, true).map_err(|err| format!("set HTTP watch stream nonblocking: {err}"))?;
            hosted.watchers.push(watcher);
            let activation = (|| {
                announce_seat_state(hosted, state.packet_clients)?;
                broadcast_directory_upsert(directory_entry_for_session(state.layout, hosted, state.packet_clients)?, state.packet_clients)
            })();
            if let Err(err) = activation {
                hosted.watchers.pop();
                return Err(err);
            }
            Ok(())
        }
        http_uds::Route::SessionDetach { id } => {
            let Some(hosted) = state.sessions.get_mut(&id) else {
                return write_missing_session(stream, &id);
            };
            let _ = fs::remove_file(state.layout.foreground_path(&id));
            if hosted.active_client.is_some() {
                hosted.actor.record_detach()?;
            }
            // Detaching closes each attachment holding a controller view,
            // with every view it holds.
            let controllers: Vec<_> = hosted.packet_control.controllers().collect();
            let mut detached: Vec<_> = controllers.iter().map(|key| (key.client_id, key.channel)).collect();
            detached.dedup();
            for controller in controllers {
                hosted.packet_control.remove(controller);
                hosted.actor.release_input(controller.view_id())?;
                hosted.actor.release_attachment_view(controller.view_id());
            }
            for (client_id, channel) in detached {
                let Some(client) = state.packet_clients.iter_mut().find(|client| client.id == client_id) else {
                    continue;
                };
                let Some(removed) = client.channels.remove(&channel) else {
                    continue;
                };
                for view in removed.views.keys() {
                    let key = PacketChannelRef::new(client_id, channel, *view);
                    hosted.packet_control.remove(key);
                    hosted.actor.release_input(key.view_id())?;
                    hosted.actor.release_attachment_view(key.view_id());
                }
                client.send(DaemonMessage::ChannelError(ControlError::new(channel, format!("session {id} detached"))))?;
            }
            hosted.actor.set_query_passthrough(false)?;
            hosted.active_client = None;
            announce_seat_state(hosted, state.packet_clients)?;
            broadcast_directory_upsert(directory_entry_for_session(state.layout, hosted, state.packet_clients)?, state.packet_clients)?;
            http_uds::write_no_content(stream).map_err(|err| format!("write HTTP detach response: {err}"))
        }
        http_uds::Route::SessionExpect { id } => 'expect: {
            let Some(hosted) = state.sessions.get_mut(&id) else {
                break 'expect write_missing_session(stream, &id);
            };
            let body: http_uds::ExpectRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP expect request: {err}"))?;
            let recording = hosted.actor.recording()?.state();
            if recording == RecordingState::Off {
                http_uds::write_error(stream, StatusCode::CONFLICT, "recording not active")
                    .map_err(|err| format!("write HTTP expect error: {err}"))?;
                break 'expect Ok(());
            }

            let cast_path = state.layout.session_dir(&id).join(crate::recording::CAST_FILE_NAME);
            hosted.actor.flush_recording()?;
            let bounds = crate::cast_reader::bounds(&cast_path);
            let since_offset = match bounds.clone().and_then(|bounds| bounds.pin(body.since_offset)) {
                Ok(offset) => offset,
                Err(CastError::Discarded(message)) => {
                    break 'expect http_uds::write_error(stream, StatusCode::GONE, &message)
                        .map_err(|err| format!("write HTTP expect error: {err}"));
                }
                Err(CastError::Read(_)) => body.since_offset,
            };
            if recording == RecordingState::Discarded {
                break 'expect http_uds::write_error(
                    stream,
                    StatusCode::CONFLICT,
                    "recording not active: it was discarded and has not been resumed",
                )
                .map_err(|err| format!("write HTTP expect error: {err}"));
            }
            if cast_path.exists() {
                if let Ok(events) = crate::cast_reader::read_output_since(&cast_path, since_offset) {
                    let output: String = events.iter().map(|event| event.data.as_str()).collect();
                    if output.contains(&body.text) {
                        http_uds::write_json(
                            stream,
                            StatusCode::OK,
                            &http_uds::WaitResultResponse { condition: None, status: http_uds::WaitStatusResponse::Ready, elapsed_ms: 0 },
                        )
                        .map_err(|err| format!("write HTTP expect response: {err}"))?;
                        break 'expect Ok(());
                    }
                }
            }

            let pending_stream = stream.try_clone().map_err(|err| format!("clone HTTP expect stream: {err}"))?;
            if let Err(err) = set_stream_nonblocking(&pending_stream, true) {
                http_uds::write_error(stream, StatusCode::INTERNAL_SERVER_ERROR, &format!("set nonblocking: {err}"))
                    .map_err(|err| format!("write HTTP expect error: {err}"))?;
                break 'expect Ok(());
            }
            hosted.pending_expects.push(PendingExpect {
                stream: pending_stream,
                text: body.text,
                since_offset,
                // Of before the read above, so nothing recorded since is missed.
                last_checked_end: bounds.map_or(0, |bounds| bounds.end),
                timeout_ms: body.timeout_ms,
                registered_at: Instant::now(),
            });
            Ok(())
        }
        http_uds::Route::SessionInput { id } => {
            let Some(hosted) = state.sessions.get_mut(&id) else {
                return write_missing_session(stream, &id);
            };
            let body: http_uds::InputRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP input request: {err}"))?;
            match body {
                http_uds::InputRequest::Send {
                    text,
                    submit,
                    no_enter,
                    paste,
                    controller_idle_ms,
                    selector,
                    marker_name,
                    acknowledge,
                    key,
                } => {
                    let mode = match (submit, no_enter, paste) {
                        (true, true, _) => {
                            return http_uds::write_error(stream, StatusCode::BAD_REQUEST, "submit and no_enter are mutually exclusive")
                                .map_err(|error| format!("write send validation error: {error}"))
                        }
                        (_, false, true) => {
                            return http_uds::write_error(stream, StatusCode::BAD_REQUEST, "paste requires no_enter")
                                .map_err(|error| format!("write send validation error: {error}"))
                        }
                        (true, false, false) => crate::host::actor::SendMode::Submit,
                        (false, true, true) => crate::host::actor::SendMode::Paste,
                        (false, no_enter, false) => crate::host::actor::SendMode::Type { enter: !no_enter },
                    };
                    if let Some(error) = crate::host::submission::validate_key(key.as_deref()) {
                        return http_uds::write_json(stream, StatusCode::BAD_REQUEST, &error).map_err(|e| e.to_string());
                    }
                    let selector = match selector.map(|source| terminal_screen::Selector::parse(&source)).transpose() {
                        Ok(selector) => selector,
                        Err(error) => {
                            return http_uds::write_json(
                                stream,
                                StatusCode::BAD_REQUEST,
                                &crate::host::submission::SendError::new(400, "error", error.to_string()),
                            )
                            .map_err(|e| e.to_string())
                        }
                    };
                    let pending_stream = stream.try_clone().map_err(|err| format!("clone send response: {err}"))?;
                    let result = hosted.actor.begin_keyed_send(
                        text.into_bytes(),
                        mode,
                        crate::host::actor::SendPreconditions { controller_idle: controller_idle_ms.map(Duration::from_millis), selector },
                        marker_name,
                        key,
                    )?;
                    if acknowledge {
                        hosted.actor.acknowledge_program_status();
                    }
                    hosted.pending_sends.push(PendingSend { stream: pending_stream, result });
                    return Ok(());
                }
                http_uds::InputRequest::GuardedClear { draft, controller_idle_ms, marker_name } => {
                    return begin_composer_clear(
                        hosted,
                        stream,
                        &draft,
                        controller_idle_ms,
                        marker_name,
                        crate::host::actor::DraftKeeping::Drop,
                    );
                }
                http_uds::InputRequest::SetDraftAside { draft, controller_idle_ms, marker_name } => {
                    return begin_composer_clear(
                        hosted,
                        stream,
                        &draft,
                        controller_idle_ms,
                        marker_name,
                        crate::host::actor::DraftKeeping::SetAside,
                    );
                }
                http_uds::InputRequest::RestoreDrafts { controller_idle_ms } => {
                    let pending_stream = stream.try_clone().map_err(|err| format!("clone restore response: {err}"))?;
                    let result = hosted.actor.begin_restore_drafts(Duration::from_millis(controller_idle_ms))?;
                    hosted.pending_sends.push(PendingSend { stream: pending_stream, result });
                    return Ok(());
                }
                http_uds::InputRequest::AcknowledgeProgramStatus => hosted.actor.acknowledge_program_status(),
                http_uds::InputRequest::Text { text } => {
                    hosted.actor.write_input(text.into_bytes())?;
                }
                http_uds::InputRequest::Paste { text } => {
                    hosted.actor.paste(text.into_bytes())?;
                }
                http_uds::InputRequest::Key { key } => {
                    let bytes = http_input_key_bytes(key);
                    hosted.actor.write_input(bytes)?;
                }
                http_uds::InputRequest::RawBytes { bytes } => {
                    hosted.actor.write_input(bytes)?;
                }
                http_uds::InputRequest::Resize { cols, rows } => {
                    if hosted.transferring {
                        return http_uds::write_error(stream, StatusCode::CONFLICT, &transferring_message(&id))
                            .map_err(|err| format!("write HTTP transferring response: {err}"));
                    }
                    hosted.actor.resize(cols, rows)?;
                    broadcast_directory_upsert(
                        directory_entry_for_session(state.layout, hosted, state.packet_clients)?,
                        state.packet_clients,
                    )?;
                }
            }
            http_uds::write_no_content(stream).map_err(|err| format!("write HTTP input response: {err}"))
        }
        http_uds::Route::SessionKeys { id } => {
            let Some(hosted) = state.sessions.get(&id) else {
                return write_missing_session(stream, &id);
            };
            let body: http_uds::KeysRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP keys request: {err}"))?;
            hosted.actor.write_input(body.bytes)?;
            http_uds::write_no_content(stream).map_err(|err| format!("write HTTP keys response: {err}"))
        }
        http_uds::Route::SessionKeysWithMark { id } => {
            let Some(hosted) = state.sessions.get(&id) else {
                return write_missing_session(stream, &id);
            };
            let body: http_uds::KeysWithMarkRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP keys-with-mark request: {err}"))?;
            let offset = hosted.actor.write_input_with_mark(body.bytes, body.marker_name)?;
            http_uds::write_json(stream, StatusCode::OK, &http_uds::MarkResponse { offset })
                .map_err(|err| format!("write HTTP keys-with-mark response: {err}"))
        }
        http_uds::Route::SessionPasteWithMark { id } => {
            let Some(hosted) = state.sessions.get(&id) else {
                return write_missing_session(stream, &id);
            };
            let body: http_uds::PasteWithMarkRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP paste-with-mark request: {err}"))?;
            let offset = hosted.actor.paste_with_mark(body.text.into_bytes(), body.marker_name)?;
            http_uds::write_json(stream, StatusCode::OK, &http_uds::MarkResponse { offset })
                .map_err(|err| format!("write HTTP paste-with-mark response: {err}"))
        }
        http_uds::Route::SessionRecord { id } => {
            let Some(hosted) = state.sessions.get_mut(&id) else {
                return write_missing_session(stream, &id);
            };
            let body: http_uds::RecordRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP record request: {err}"))?;
            hosted.actor.set_recording(body.enable, body.only_if_off)?;
            hosted.metadata.record = hosted.actor.recording()?.active;
            http_uds::write_no_content(stream).map_err(|err| format!("write HTTP record response: {err}"))
        }
        http_uds::Route::SessionRecordDiscard { id } => {
            let Some(hosted) = state.sessions.get_mut(&id) else {
                return write_missing_session(stream, &id);
            };
            let body: http_uds::RecordDiscardRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP record discard request: {err}"))?;
            let discarded = hosted.actor.discard_recording(body.restart)?;
            hosted.metadata.record = hosted.actor.recording()?.active;
            match discarded {
                Some(discarded_bytes) => http_uds::write_json(stream, StatusCode::OK, &http_uds::RecordDiscardResponse { discarded_bytes }),
                None => http_uds::write_error(stream, StatusCode::CONFLICT, &format!("session {id} has no recording to discard")),
            }
            .map_err(|err| format!("write HTTP record discard response: {err}"))
        }
        http_uds::Route::SessionTags { id } => {
            let Some(hosted) = state.sessions.get_mut(&id) else {
                return write_missing_session(stream, &id);
            };
            let body: http_uds::TagRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP tag request: {err}"))?;
            let tags = hosted.actor.update_tags(body.add, body.remove)?;
            retag_session(state.layout, state.sessions, state.packet_clients, &id, &tags)?;
            http_uds::write_json(stream, StatusCode::OK, &http_uds::TagResponse { tags })
                .map_err(|err| format!("write HTTP tag response: {err}"))
        }
        http_uds::Route::SessionRecognizer { id } => {
            let Some(hosted) = state.sessions.get_mut(&id) else {
                return write_missing_session(stream, &id);
            };
            let body: http_uds::RecognizerRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP recognizer request: {err}"))?;
            let tags = match hosted.actor.set_recognizer(body.id) {
                Ok(tags) => tags,
                Err(error) => {
                    return http_uds::write_error(stream, StatusCode::UNPROCESSABLE_ENTITY, &error)
                        .map_err(|err| format!("write HTTP recognizer error: {err}"))
                }
            };
            retag_session(state.layout, state.sessions, state.packet_clients, &id, &tags)?;
            http_uds::write_json(stream, StatusCode::OK, &http_uds::TagResponse { tags })
                .map_err(|err| format!("write HTTP recognizer response: {err}"))
        }
        http_uds::Route::SessionMark { id } => {
            let Some(hosted) = state.sessions.get(&id) else {
                return write_missing_session(stream, &id);
            };
            let body: http_uds::MarkRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP mark request: {err}"))?;
            let offset = hosted.actor.mark(body.name)?;
            http_uds::write_json(stream, StatusCode::OK, &http_uds::MarkResponse { offset })
                .map_err(|err| format!("write HTTP mark response: {err}"))
        }
        http_uds::Route::SessionResolveMarker { id } => {
            let Some(hosted) = state.sessions.get(&id) else {
                return write_missing_session(stream, &id);
            };
            let body: http_uds::ResolveMarkerRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP resolve-marker request: {err}"))?;
            let marker_name = body.name;
            match hosted.actor.resolve_marker(marker_name.clone())? {
                Some(offset) => http_uds::write_json(stream, StatusCode::OK, &http_uds::MarkResponse { offset })
                    .map_err(|err| format!("write HTTP resolve-marker response: {err}")),
                None => {
                    let mut message = format!("marker not found: {marker_name}");
                    if hosted.actor.recording()?.starts_at > 0 {
                        message.push_str("; the recording was discarded, and its earlier markers with it");
                    }
                    http_uds::write_error(stream, StatusCode::NOT_FOUND, &message)
                        .map_err(|err| format!("write HTTP resolve-marker error: {err}"))
                }
            }
        }
        http_uds::Route::SessionResolveNextMarker { id } => {
            let Some(hosted) = state.sessions.get(&id) else {
                return write_missing_session(stream, &id);
            };
            let body: http_uds::ResolveNextMarkerRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP resolve-next-marker request: {err}"))?;
            let offset = hosted.actor.resolve_next_marker_after(body.after)?;
            http_uds::write_json(stream, StatusCode::OK, &http_uds::ResolveNextMarkerResponse { offset })
                .map_err(|err| format!("write HTTP resolve-next-marker response: {err}"))
        }
        http_uds::Route::SessionResize { id } => {
            let Some(hosted) = state.sessions.get_mut(&id) else {
                return write_missing_session(stream, &id);
            };
            let body: http_uds::ResizeRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP resize request: {err}"))?;
            hosted.fixed_size = Some((body.cols.max(1), body.rows.max(1)));
            sync_packet_geometry(hosted)?;
            announce_seat_state(hosted, state.packet_clients)?;
            broadcast_directory_upsert(directory_entry_for_session(state.layout, hosted, state.packet_clients)?, state.packet_clients)?;
            http_uds::write_no_content(stream).map_err(|err| format!("write HTTP resize response: {err}"))
        }
        http_uds::Route::SessionScreen { id } => {
            let Some(hosted) = state.sessions.get(&id) else {
                return write_missing_session(stream, &id);
            };
            let params = match crate::screen_query::parameters(request.uri().query().unwrap_or("")) {
                Ok(params) => params,
                Err(err) => {
                    return http_uds::write_json(stream, StatusCode::BAD_REQUEST, &crate::screen_query::error("invalid_query", err))
                        .map_err(|e| e.to_string())
                }
            };
            if let Some(producer) = params.get("producer") {
                if producer != "graph" {
                    return http_uds::write_json(
                        stream,
                        StatusCode::BAD_REQUEST,
                        &crate::screen_query::error("invalid_producer", "only graph is available"),
                    )
                    .map_err(|e| e.to_string());
                }
            }
            if params.contains_key("tree") || params.contains_key("select") {
                let selector = match params.get("select").map(|source| terminal_screen::Selector::parse(source)).transpose() {
                    Ok(selector) => selector,
                    Err(err) => {
                        return http_uds::write_json(stream, StatusCode::BAD_REQUEST, &crate::screen_query::error("invalid_selector", err))
                            .map_err(|e| e.to_string())
                    }
                };
                return match hosted.actor.screen_tree() {
                    Ok(tree) => http_uds::write_json(stream, StatusCode::OK, &crate::screen_query::query(&tree, selector.as_ref())),
                    Err(err) => http_uds::write_json(stream, StatusCode::CONFLICT, &crate::screen_query::error("unsupported", err)),
                }
                .map_err(|e| e.to_string());
            }
            match hosted.actor.capture_text() {
                Ok(text) => http_uds::write_json(stream, StatusCode::OK, &http_uds::ScreenResponse { text })
                    .map_err(|err| format!("write HTTP screen response: {err}")),
                Err(err) => http_uds::write_json(stream, StatusCode::CONFLICT, &crate::screen_query::error("unsupported", err))
                    .map_err(|err| format!("write HTTP screen error: {err}")),
            }
        }
        http_uds::Route::SessionSignal { id } => {
            let Some(hosted) = state.sessions.get(&id) else {
                return write_missing_session(stream, &id);
            };
            let body: http_uds::SignalRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP signal request: {err}"))?;
            hosted.actor.dispatch_signal(body.signal, signal_target_from_http(body.target))?;
            http_uds::write_no_content(stream).map_err(|err| format!("write HTTP signal response: {err}"))
        }
        http_uds::Route::SessionSnapshot { id } => {
            let Some(hosted) = state.sessions.get(&id) else {
                return write_missing_session(stream, &id);
            };
            match hosted.actor.full_snapshot() {
                Ok(snapshot) => http_uds::write_json(stream, StatusCode::OK, &http_uds::snapshot_response(snapshot))
                    .map_err(|err| format!("write HTTP snapshot response: {err}")),
                Err(err) => {
                    http_uds::write_error(stream, StatusCode::CONFLICT, &err).map_err(|err| format!("write HTTP snapshot error: {err}"))
                }
            }
        }
        http_uds::Route::SessionWait { id } => 'wait: {
            let Some(hosted) = state.sessions.get_mut(&id) else {
                break 'wait write_missing_session(stream, &id);
            };
            let body: http_uds::WaitRequest =
                serde_json::from_slice(request.body()).map_err(|err| format!("parse HTTP wait request: {err}"))?;
            let mut conditions: Vec<_> = body.conditions.into_iter().map(wait_condition_from_http).collect();
            if let Some(select) = body.select {
                conditions.push(crate::protocol::WaitCondition::Select { select });
            }
            let mut selectors = Vec::new();
            for condition in &conditions {
                if let crate::protocol::WaitCondition::Select { select } = condition {
                    match terminal_screen::Selector::parse(select) {
                        Ok(selector) => selectors.push(selector),
                        Err(err) => {
                            http_uds::write_json(stream, StatusCode::BAD_REQUEST, &crate::screen_query::error("invalid_selector", err))
                                .map_err(|e| e.to_string())?;
                            break 'wait Ok(());
                        }
                    }
                }
            }
            if conditions.is_empty() {
                http_uds::write_error(stream, StatusCode::BAD_REQUEST, "at least one wait condition is required")
                    .map_err(|err| format!("write HTTP wait error: {err}"))?;
                break 'wait Ok(());
            }

            if conditions.iter().any(|c| matches!(c, crate::protocol::WaitCondition::ProgramState { .. }))
                && !hosted.actor.program_status_available()
            {
                http_uds::write_error(stream, StatusCode::CONFLICT, "program status unavailable for this VT engine")
                    .map_err(|err| format!("write HTTP wait error: {err}"))?;
                break 'wait Ok(());
            }
            for condition in &conditions {
                if let crate::protocol::WaitCondition::ProgramState { states } = condition {
                    if states.is_empty() {
                        http_uds::write_error(stream, StatusCode::BAD_REQUEST, "at least one program state is required")
                            .map_err(|err| format!("write HTTP wait error: {err}"))?;
                        break 'wait Ok(());
                    }
                    if hosted.actor.program_status_matches(states) {
                        http_uds::write_json(
                            stream,
                            StatusCode::OK,
                            &http_uds::WaitResultResponse {
                                condition: Some(crate::server::wait_condition_to_http(condition.clone())),
                                status: http_uds::WaitStatusResponse::Ready,
                                elapsed_ms: 0,
                            },
                        )
                        .map_err(|err| format!("write HTTP wait response: {err}"))?;
                        break 'wait Ok(());
                    }
                }
            }
            if hosted.exit_finalized {
                http_uds::write_json(
                    stream,
                    StatusCode::OK,
                    &http_uds::WaitResultResponse { condition: None, status: http_uds::WaitStatusResponse::SessionGone, elapsed_ms: 0 },
                )
                .map_err(|err| format!("write HTTP wait response: {err}"))?;
                break 'wait Ok(());
            }
            if !selectors.is_empty() {
                let tree = match hosted.actor.screen_tree() {
                    Ok(tree) => tree,
                    Err(err) => {
                        http_uds::write_json(stream, StatusCode::CONFLICT, &crate::screen_query::error("unsupported", err))
                            .map_err(|e| e.to_string())?;
                        break 'wait Ok(());
                    }
                };
                for (selector, condition) in
                    selectors.iter().zip(conditions.iter().filter(|c| matches!(c, crate::protocol::WaitCondition::Select { .. })))
                {
                    if !selector.evaluate(&tree).is_empty() {
                        write_http_wait_ready(stream, condition, 0).map_err(|e| e.to_string())?;
                        break 'wait Ok(());
                    }
                }
            }
            let has_text_match = conditions.iter().any(|condition| matches!(condition, crate::protocol::WaitCondition::TextMatch { .. }));
            let has_screen_stable =
                conditions.iter().any(|condition| matches!(condition, crate::protocol::WaitCondition::ScreenStable { .. }));
            if has_text_match {
                if let Err(err) = hosted.actor.validate_text_matching() {
                    http_uds::write_error(stream, StatusCode::CONFLICT, &format!("text matching not supported: {err}"))
                        .map_err(|err| format!("write HTTP wait error: {err}"))?;
                    break 'wait Ok(());
                }
            }
            let registered_at = Instant::now();
            let screen_stable = if has_screen_stable {
                // Read the generation before snapshotting (same conservative
                // ordering as service_pending_waits) and seed the snapshot
                // memo, so the next servicing tick doesn't immediately take a
                // second full-grid snapshot right after this one.
                let generation = hosted.actor.observation().render_generation();
                match hosted.actor.full_snapshot() {
                    Ok(snapshot) => {
                        hosted.screen_stable_snapshot_generation = Some(generation);
                        Some(ScreenStableState::new(ScreenStableFingerprint::from_snapshot(snapshot), registered_at))
                    }
                    Err(err) => {
                        http_uds::write_error(stream, StatusCode::CONFLICT, &format!("screen stability not supported: {err}"))
                            .map_err(|err| format!("write HTTP wait error: {err}"))?;
                        break 'wait Ok(());
                    }
                }
            } else {
                None
            };

            if has_text_match {
                for condition in &conditions {
                    if let crate::protocol::WaitCondition::TextMatch { text } = condition {
                        if hosted.actor.screen_contains(text.clone())? {
                            http_uds::write_json(
                                stream,
                                StatusCode::OK,
                                &http_uds::WaitResultResponse {
                                    condition: Some(crate::server::wait_condition_to_http(condition.clone())),
                                    status: http_uds::WaitStatusResponse::Ready,
                                    elapsed_ms: 0,
                                },
                            )
                            .map_err(|err| format!("write HTTP wait response: {err}"))?;
                            break 'wait Ok(());
                        }
                    }
                }
            }

            let pending_stream = stream.try_clone().map_err(|err| format!("clone HTTP wait stream: {err}"))?;
            if let Err(err) = set_stream_nonblocking(&pending_stream, true) {
                http_uds::write_error(stream, StatusCode::INTERNAL_SERVER_ERROR, &format!("set nonblocking: {err}"))
                    .map_err(|err| format!("write HTTP wait error: {err}"))?;
                break 'wait Ok(());
            }
            hosted.pending_waits.push(PendingWait {
                stream: pending_stream,
                conditions,
                selectors,
                screen_stable,
                timeout_ms: body.timeout_ms,
                registered_at,
            });
            Ok(())
        }
        _ => {
            http_uds::write_error(stream, StatusCode::NOT_FOUND, "not found").map_err(|err| format!("write HTTP not found response: {err}"))
        }
    }
}

/// Control operations that wait while a session is frozen for transfer (see
/// also `Route::mutates_session`, the stale-holder list). PTY input keeps
/// flowing; anything that changes roles, geometry, tags, the
/// recording's markers, or the session's lifetime does not.
fn route_waits_for_transfer(route: &http_uds::Route) -> bool {
    use http_uds::Route;
    matches!(
        route,
        Route::SessionDelete { .. }
            | Route::SessionAttach { .. }
            | Route::SessionWatch { .. }
            | Route::SessionDetach { .. }
            | Route::SessionKeysWithMark { .. }
            | Route::SessionPasteWithMark { .. }
            | Route::SessionMark { .. }
            | Route::SessionRecord { .. }
            | Route::SessionRecordDiscard { .. }
            | Route::SessionResize { .. }
            | Route::SessionSignal { .. }
            | Route::SessionTags { .. }
            | Route::SessionRecognizer { .. }
            | Route::SessionTransfer { .. }
    )
}

/// Ends the answer to a request that a move holds up. The newest process takes
/// it as the sign to ask again.
const TRANSFERRING_SUFFIX: &str = "is transferring; retry when it completes";

fn transferring_message(id: &str) -> String {
    format!("session {id} {TRANSFERRING_SUFFIX}")
}

/// This process was reached just as a newer one took its place. The same
/// address leads there now.
fn write_superseded(stream: &mut SessionStream) -> Result<(), String> {
    http_uds::write_error(stream, StatusCode::MISDIRECTED_REQUEST, "a newer process serves this daemon; ask again")
        .map_err(|err| format!("write HTTP superseded response: {err}"))
}

/// Everything reachable at this daemon's address.
fn live_session_count(state: &HttpRequestState<'_>) -> usize {
    let mut ids: HashSet<&str> = state.sessions.keys().map(String::as_str).collect();
    #[cfg(unix)]
    ids.extend(state.transfers.all_held().map(|held| held.record.session.id.as_str()));
    ids.extend(state.older.entries().map(|entry| entry.session_id.as_str()));
    ids.len()
}

fn same_path(left: &Path, right: &Path) -> bool {
    let canonical = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    canonical(left) == canonical(right)
}

/// The packet protocol range this daemon advertises. Debug builds can
/// advertise another version to exercise the transfer compatibility gate.
fn advertised_hello() -> ControlHello {
    #[cfg(debug_assertions)]
    if let Some(version) = std::env::var("CLEAT_TEST_PACKET_PROTOCOL_VERSION").ok().and_then(|value| value.parse::<u16>().ok()) {
        return ControlHello { version, min_supported_version: version };
    }
    ControlHello::current()
}

fn hello_for_subscription(virtual_placements: bool, program_status: bool, recognizer_roles: bool, views: bool) -> ControlHello {
    let hello = advertised_hello();
    if views {
        return hello;
    }
    // Clients that did not opt in to views keep the hello they saw before.
    if recognizer_roles && hello == ControlHello::current() {
        return ControlHello { version: 15, min_supported_version: cleat_protocol::packet::MIN_SUPPORTED_PROTOCOL_VERSION };
    }
    if !recognizer_roles && program_status && hello == ControlHello::current() {
        return ControlHello { version: 14, min_supported_version: cleat_protocol::packet::MIN_SUPPORTED_PROTOCOL_VERSION };
    }
    if !recognizer_roles && !program_status && hello == ControlHello::current() {
        // Some protocol-12 clients compare the maximum version directly.
        // Preserve their original hello as well as their render payloads.
        ControlHello {
            version: if virtual_placements { 13 } else { cleat_protocol::packet::MIN_SUPPORTED_PROTOCOL_VERSION },
            min_supported_version: cleat_protocol::packet::MIN_SUPPORTED_PROTOCOL_VERSION,
        }
    } else {
        hello
    }
}

/// The session is not hosted here. A client that saw its directory a moment ago, or finds one
/// kept for its recording, reports this message, so it is the one clients give themselves.
fn write_missing_session(stream: &mut SessionStream, id: &str) -> Result<(), String> {
    http_uds::write_error(stream, StatusCode::NOT_FOUND, &format!("missing session {id}"))
        .map_err(|err| format!("write HTTP missing session response: {err}"))
}

fn signal_target_from_http(target: http_uds::SignalTargetRequest) -> crate::protocol::SignalTarget {
    match target {
        http_uds::SignalTargetRequest::Foreground => crate::protocol::SignalTarget::Foreground,
        http_uds::SignalTargetRequest::Leader => crate::protocol::SignalTarget::Leader,
        http_uds::SignalTargetRequest::Tree => crate::protocol::SignalTarget::Tree,
    }
}

fn wait_condition_from_http(condition: http_uds::WaitConditionRequest) -> crate::protocol::WaitCondition {
    match condition {
        http_uds::WaitConditionRequest::Select { select } => crate::protocol::WaitCondition::Select { select },
        http_uds::WaitConditionRequest::ProgramState { states } => crate::protocol::WaitCondition::ProgramState { states },
        http_uds::WaitConditionRequest::OutputIdle { quiet_ms } => crate::protocol::WaitCondition::OutputIdle { quiet_ms },
        http_uds::WaitConditionRequest::TextMatch { text } => crate::protocol::WaitCondition::TextMatch { text },
        http_uds::WaitConditionRequest::ScreenStable { stable_ms } => crate::protocol::WaitCondition::ScreenStable { stable_ms },
    }
}

fn wait_status_to_http(status: crate::protocol::WaitStatus) -> http_uds::WaitStatusResponse {
    match status {
        crate::protocol::WaitStatus::Ready => http_uds::WaitStatusResponse::Ready,
        crate::protocol::WaitStatus::Timeout => http_uds::WaitStatusResponse::Timeout,
        crate::protocol::WaitStatus::SessionGone => http_uds::WaitStatusResponse::SessionGone,
    }
}

fn http_input_key_bytes(key: http_uds::KeyRequest) -> Vec<u8> {
    match key {
        http_uds::KeyRequest::UnicodeScalar { codepoint } => {
            let mut bytes = Vec::new();
            if let Some(ch) = char::from_u32(codepoint) {
                let mut buf = [0; 4];
                bytes.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            bytes
        }
        http_uds::KeyRequest::Named { key } => match key {
            http_uds::NamedKey::Enter => b"\r".to_vec(),
            http_uds::NamedKey::Escape => b"\x1b".to_vec(),
            http_uds::NamedKey::Backspace => b"\x7f".to_vec(),
            http_uds::NamedKey::Tab => b"\t".to_vec(),
            http_uds::NamedKey::Delete => b"\x1b[3~".to_vec(),
            http_uds::NamedKey::ArrowUp => b"\x1b[A".to_vec(),
            http_uds::NamedKey::ArrowDown => b"\x1b[B".to_vec(),
            http_uds::NamedKey::ArrowRight => b"\x1b[C".to_vec(),
            http_uds::NamedKey::ArrowLeft => b"\x1b[D".to_vec(),
        },
    }
}

/// How messages reach a client, and its own arrive.
enum Line {
    Stream(StreamLine),
    /// The client is in this process, and takes these messages as they are.
    Joined(Vec<DaemonMessage>),
}

/// A client's connection, and what is on its way in and out.
struct StreamLine {
    stream: SessionStream,
    speech: Speech,
    pending_output: PendingOutput,
    input_reader: ActiveClientReader,
    input_buffer: Vec<u8>,
    image_output_cursor: u32,
}

struct PacketClient {
    /// The most that it may do, if it said.
    limit: Option<Limit>,
    /// When something last came from it, and whether that is too long ago.
    /// Only clients that say that they are still there are ever silent.
    heard_at: Instant,
    silent: bool,
    /// Opted in to views (protocol 16): channels open with a default view and
    /// may open more.
    views: bool,
    observations: bool,
    known_observations: HashMap<String, KnownObservation>,
    /// Sessions still held whose program this observing client knows has ended.
    told_exits: HashSet<String>,
    recognizer_roles: bool,
    known_roles: HashMap<String, Vec<cleat_protocol::recognizer::Role>>,
    program_status: bool,
    known_program_status: HashMap<String, cleat_protocol::packet::ProgramStatusSession>,
    known_program_status_generation: HashMap<String, u64>,
    virtual_placements: bool,
    activity_output_leases: crate::output_admission::Leases,
    activity_admission: crate::output_admission::Admission,
    output_context: crate::output_admission::OutputContext,
    id: u64,
    line: Line,
    waiting_open: Option<WaitingOpen>,
    /// What depends on `waiting_open`, or on one another's order.
    deferred: VecDeque<Incoming>,
    channels: HashMap<u32, PacketSessionChannel>,
    /// Onward connections, for channels on sessions of older processes.
    relays: Vec<older_processes::Relay>,
    selectors: Vec<String>,
    screen_activity_stable_ms: Option<u64>,
    known_activity_sessions: HashMap<String, ActivitySession>,
    /// What older processes without observations said, for a client of these.
    older_observations: cleat_client::client::Observations,
    known_directory_sessions: HashSet<String>,
    /// Marked when this client's transport fails or its output backlog
    /// overflows. Client failures are never daemon-fatal: the client is
    /// reaped (with role release) on the next servicing pass.
    dead: bool,
}

/// A channel open waiting for output admission. It owns the admission, so an
/// open that comes to nothing drops the lease it was granted.
struct WaitingOpen {
    open: OpenChannel,
    default_view: bool,
    admission: crate::output_admission::Admission,
    /// The session is on its way here from an older process.
    moving: bool,
}

/// One attachment: a client's subscription to one session over a packet
/// connection. It holds one or more views; legacy channels hold exactly one.
struct PacketSessionChannel {
    program_status: bool,
    status_generation: Option<u64>,
    _output_lease: Option<crate::output_admission::OutputLease>,
    session_id: String,
    identity: AttachmentIdentity,
    /// Views protocol: per-view messages are wrapped, and live views share the
    /// attachment's `live` render stream. Otherwise the one view's renders,
    /// live or history, travel unwrapped under its own credit.
    views_protocol: bool,
    views: BTreeMap<u32, PacketView>,
    /// The shared live render stream of a views-protocol attachment.
    live: RenderCredit,
    /// Delivery sequence shared by every render on the channel, live or history.
    last_sent_generation: u64,
    clipboard_loss: u64,
    local_images: bool,
    image_resident: HashSet<cleat_protocol::image_delivery::ImageKey>,
    /// What the live stream has shown a client whose format can say that rows
    /// moved.
    shown: Shown,
    /// Render deliveries in send order; the front one is being written.
    image_transfers: VecDeque<ImageTransfer>,
}

/// One render stream's acknowledgement credit: one unacknowledged render.
struct RenderCredit {
    in_flight_generation: Option<u64>,
    last_source_generation: u64,
    next_capture: Instant,
}

impl RenderCredit {
    fn new(in_flight_generation: Option<u64>, last_source_generation: u64) -> Self {
        Self { in_flight_generation, last_source_generation, next_capture: Instant::now() }
    }
}

/// A sub-address within an attachment: its own role, size vote, focus and
/// history position.
struct PacketView {
    role: ChannelRole,
    requested_role: ChannelRole,
    /// Its size counts while it has control.
    size_vote: bool,
    denial_reason: Option<RoleDenialReason>,
    history: bool,
    view_changed: bool,
    view_state: cleat_protocol::provider::ViewState,
    /// Legacy channels: the channel's one render stream. Views protocol: this
    /// view's history renders.
    credit: RenderCredit,
}

impl PacketView {
    fn new(role: ChannelRole, requested_role: ChannelRole, denial_reason: Option<RoleDenialReason>, credit: RenderCredit) -> Self {
        Self {
            role,
            requested_role,
            size_vote: true,
            denial_reason,
            history: false,
            view_changed: false,
            view_state: Default::default(),
            credit,
        }
    }

    fn voting(mut self, size_vote: bool) -> Self {
        self.size_vote = size_vote;
        self
    }
}

impl PacketSessionChannel {
    /// Release render credit for an acknowledged render. An unwrapped ack
    /// (`view` None) releases the attachment's live stream, or a legacy
    /// channel's one stream, and never a view's history credit; a wrapped ack
    /// releases only that view's history credit. Packet capture already
    /// consumed actor damage into the daemon cache.
    fn release_credit(&mut self, view: Option<u32>, generation: u64) {
        let credit = match view {
            None if self.views_protocol => Some(&mut self.live),
            None => self.views.get_mut(&cleat_protocol::packet::DEFAULT_VIEW).map(|view| &mut view.credit),
            Some(view) if self.views_protocol => self.views.get_mut(&view).map(|view| &mut view.credit),
            Some(_) => None,
        };
        if let Some(credit) = credit.filter(|credit| credit.in_flight_generation == Some(generation)) {
            credit.in_flight_generation = None;
        }
    }

    fn has_controller(&self) -> bool {
        self.views.values().any(|view| view.role == ChannelRole::Controller)
    }

    fn has_sizer(&self) -> bool {
        self.views.values().any(|view| view.role == ChannelRole::Controller && view.size_vote)
    }

    /// Presence counts attachments that show the session in at least one view.
    fn present_in(&self, session_id: &str) -> bool {
        self.session_id == session_id && !self.views.is_empty()
    }

    /// Presence counts attachments: one drives while any of its views does.
    fn role(&self) -> ChannelRole {
        if self.has_controller() {
            ChannelRole::Controller
        } else {
            ChannelRole::Watcher
        }
    }

    /// A watching attachment reports why its views were refused control.
    fn denial_reason(&self) -> Option<RoleDenialReason> {
        if self.has_controller() {
            None
        } else {
            self.views.values().find_map(|view| view.denial_reason)
        }
    }
}

impl PacketClient {
    /// Tell an observing client, once, that a session's program ended.
    fn tell_exit(&mut self, hosted: &HostedSession) -> Result<(), String> {
        let session_id = &hosted.metadata.id;
        let Some(exit) = hosted.actor.observation().exit() else { return Ok(()) };
        let selected = self.selects(session_id, &hosted.metadata.tags);
        if !selected || !self.told_exits.insert(session_id.clone()) {
            return Ok(());
        }
        self.send(DaemonMessage::Observation(ObservationEvent::Exited { session_id: session_id.clone(), exit_code: exit.code() }))
    }

    fn new(
        id: u64,
        stream: SessionStream,
        selectors: Vec<String>,
        screen_activity_stable_ms: Option<u64>,
        initial_directory: &DirectorySnapshot,
        initial_activity: Option<&ActivitySnapshot>,
        output_context: crate::output_admission::OutputContext,
    ) -> Result<Self, String> {
        let input_reader = ActiveClientReader::new(&stream)?;
        let line = StreamLine {
            stream,
            speech: Speech::Packets,
            pending_output: PendingOutput::new(),
            input_reader,
            input_buffer: Vec::new(),
            image_output_cursor: 0,
        };
        let mut client = Self::on(id, Line::Stream(line), selectors, output_context);
        client.screen_activity_stable_ms = screen_activity_stable_ms;
        client.known_activity_sessions = initial_activity
            .into_iter()
            .flat_map(|snapshot| &snapshot.sessions)
            .map(|session| (session.session_id.clone(), session.clone()))
            .collect();
        client.known_directory_sessions = initial_directory.sessions.iter().map(|entry| entry.session_id.clone()).collect();
        Ok(client)
    }

    fn on(id: u64, line: Line, selectors: Vec<String>, output_context: crate::output_admission::OutputContext) -> Self {
        Self {
            id,
            line,
            limit: None,
            heard_at: Instant::now(),
            silent: false,
            virtual_placements: false,
            views: false,
            observations: false,
            known_observations: HashMap::new(),
            told_exits: HashSet::new(),
            recognizer_roles: false,
            known_roles: HashMap::new(),
            program_status: false,
            known_program_status: HashMap::new(),
            known_program_status_generation: HashMap::new(),
            output_context,
            activity_output_leases: HashMap::new(),
            activity_admission: Default::default(),
            waiting_open: None,
            deferred: VecDeque::new(),
            channels: HashMap::new(),
            relays: Vec::new(),
            selectors,
            screen_activity_stable_ms: None,
            known_activity_sessions: HashMap::new(),
            older_observations: Default::default(),
            known_directory_sessions: HashSet::new(),
            dead: false,
        }
    }

    /// Say something to the client, in the order said.
    fn send(&mut self, message: DaemonMessage) -> Result<(), String> {
        if let Line::Joined(messages) = &mut self.line {
            messages.push(message);
            return Ok(());
        }
        let Line::Stream(line) = &mut self.line else { unreachable!("checked above") };
        if self.dead {
            return Ok(());
        }
        let bytes = line.speech.encode(&message, self.views, self.virtual_placements)?;
        self.enqueue_bytes(&bytes)
    }

    /// Whether it is told of a session: it asked for it, and its limit has it.
    fn selects(&self, session_id: &str, tags: &[String]) -> bool {
        self.allows(session_id, tags) && self.selectors.iter().all(|selector| tags.contains(selector))
    }

    fn allows(&self, session_id: &str, tags: &[String]) -> bool {
        self.limit.as_ref().is_none_or(|limit| limit.allows(session_id, tags))
    }

    fn may_size(&self) -> bool {
        self.limit.as_ref().is_none_or(|limit| limit.rights.size_vote())
    }

    fn is_at_limit(&self, rights: Rights) -> bool {
        !self.may_size() && self.limit.as_ref().is_some_and(|limit| rights >= limit.rights)
    }

    /// Cut what a view asks for down to the connection's limit.
    fn limit_request(&self, role: &mut ChannelRole, take: &mut bool, size_vote: &mut bool) {
        let Some(limit) = &self.limit else { return };
        let rights = Rights::new(*role, *size_vote).min(limit.rights);
        (*role, *size_vote) = (rights.role(), rights.size_vote());
        *take &= *role == ChannelRole::Controller;
    }

    fn take_channel(&mut self, channel: u32) -> Option<PacketSessionChannel> {
        if let Line::Stream(line) = &mut self.line {
            line.speech.close_channel(channel);
        }
        self.channels.remove(&channel)
    }

    fn close_view(&mut self, channel: u32, view: u32) {
        if let Line::Stream(line) = &mut self.line {
            line.speech.close_view(channel, view);
        }
    }

    /// Send a render, for `view` alone or on the attachment's stream, after
    /// the images it needs and the client lacks.
    fn send_render(&mut self, channel: u32, view: Option<u32>, bundle: RenderBundle) -> Result<(), String> {
        let Some(session) = self.channels.get_mut(&channel) else { return Ok(()) };
        match &mut self.line {
            Line::Stream(_) => {
                let mut transfer = ImageTransfer::negotiated(channel, bundle, &mut session.image_resident, self.virtual_placements)?
                    .local_files(session.local_images);
                if let Some(view) = view {
                    transfer = transfer.for_view(view);
                }
                session.image_transfers.push_back(transfer);
            }
            Line::Joined(messages) => {
                let (packet, images) = image_delivery::missing(bundle, &mut session.image_resident, self.virtual_placements)?;
                messages.extend(images.into_iter().map(|image| DaemonMessage::SharedImage { channel, image }));
                messages.push(match view {
                    Some(view) => DaemonMessage::ViewRender { channel, view, packet },
                    None => DaemonMessage::Render { channel, packet },
                });
            }
        }
        Ok(())
    }

    /// Send a whole live frame, as what changed since the last where the format
    /// can say that rows moved.
    fn send_live(&mut self, channel: u32, mut bundle: RenderBundle) -> Result<(), String> {
        if self.speaks_compact() {
            if let Some(session) = self.channels.get_mut(&channel) {
                session.shown.bring_to(&mut bundle.packet.update);
            }
        }
        self.send_render(channel, None, bundle)
    }

    fn speaks_compact(&self) -> bool {
        matches!(&self.line, Line::Stream(line) if line.speech.is_compact())
    }

    /// Close the connection once this pass ends. The client connects again to
    /// the same address and finds its sessions there.
    fn disconnect(&mut self) {
        let _ = self.flush_pending_output();
        self.dead = true;
    }

    /// What this client subscribed to, for a connection on its behalf.
    fn subscription(&self) -> PacketSubscribeRequest {
        PacketSubscribeRequest {
            recognizer_roles: self.recognizer_roles,
            program_status: self.program_status,
            virtual_placements: self.virtual_placements,
            views: self.views,
            observations: self.observations,
            selectors: self.selectors.clone(),
            screen_activity_stable_ms: self.screen_activity_stable_ms,
            ..Default::default()
        }
    }

    /// Hold a lease for each of `sessions` and no other. `None` while their
    /// admission waits for the output coordinator.
    fn admit_activity(&mut self, layout: &RuntimeLayout, sessions: &[ActivitySession]) -> Option<Result<(), String>> {
        self.activity_output_leases.retain(|id, _| sessions.iter().any(|session| &session.session_id == id));
        let missing: Vec<_> =
            sessions.iter().map(|session| &*session.session_id).filter(|id| !self.activity_output_leases.contains_key(*id)).collect();
        let leases = self.activity_admission.admit(&self.output_context, layout, &missing)?;
        Some(leases.map(|leases| self.activity_output_leases.extend(leases)))
    }

    fn enqueue_control<T: serde::Serialize>(&mut self, msg_type: u8, value: &T) -> Result<(), String> {
        let frame = PacketFrame::new(CHANNEL_CONTROL, msg_type, value).map_err(|err| format!("encode packet control frame: {err}"))?;
        self.enqueue_frame(&frame)
    }

    /// Errors only on encode failures (a programming error in frame
    /// construction). A reader that stalls long enough to overflow its
    /// backlog is a client-scoped failure: the client is marked dead and
    /// reaped later, never surfaced as a daemon-level error.
    fn enqueue_frame(&mut self, frame: &PacketFrame) -> Result<(), String> {
        if self.speaks_compact() {
            return Err("this client takes no packet frames".into());
        }
        let mut bytes = Vec::with_capacity(frame.encoded_len());
        frame.write(&mut bytes).map_err(|err| format!("buffer packet frame: {err}"))?;
        self.enqueue_bytes(&bytes)
    }

    fn enqueue_bytes(&mut self, bytes: &[u8]) -> Result<(), String> {
        let Line::Stream(line) = &mut self.line else { return Err("a client in this process takes no bytes".into()) };
        if self.dead {
            return Ok(());
        }
        if line.pending_output.len().saturating_add(bytes.len()) > MAX_PENDING_CLIENT_OUTPUT_BYTES {
            self.dead = true;
            line.pending_output = PendingOutput::new();
            return Ok(());
        }
        line.pending_output.write_all(bytes).map_err(|err| format!("buffer a message: {err}"))
    }

    /// Whether `incoming` has to wait behind a waiting channel open: opens and
    /// closes keep their order, and the rest of a channel follows them.
    fn must_defer(&self, incoming: &Incoming) -> bool {
        let opening = self.waiting_open.as_ref().map(|waiting| waiting.open.channel);
        if opening.is_none() && self.deferred.is_empty() {
            return false;
        }
        let subject = incoming.subject();
        incoming.controls() || opening == Some(subject) || self.deferred.iter().any(|earlier| earlier.subject() == subject)
    }

    fn drain_input(&mut self, pending: &mut VecDeque<Incoming>, timeout: Duration, now: Instant) -> Result<bool, std::io::Error> {
        let Line::Stream(line) = &mut self.line else { return Ok(true) };
        let mut first_poll = true;
        loop {
            let chunk = if first_poll {
                first_poll = false;
                line.input_reader.poll_timeout(&mut line.stream, timeout)?
            } else {
                line.input_reader.poll(&mut line.stream)?
            };
            match chunk {
                Some(bytes) if bytes.is_empty() => return Ok(false),
                Some(bytes) => {
                    self.heard_at = now;
                    line.input_buffer.extend_from_slice(&bytes);
                }
                None => break,
            }
        }

        while let Some(incoming) = line.speech.take(&mut line.input_buffer).map_err(io::Error::other)? {
            pending.push_back(incoming);
        }
        Ok(true)
    }

    /// Whether it has said nothing for so long that it may be gone.
    fn is_overdue(&self, now: Instant) -> bool {
        self.speaks_compact() && now.saturating_duration_since(self.heard_at) >= Duration::from_millis(session_line::SILENT_AFTER_MS)
    }

    #[cfg(unix)]
    fn has_pending_output(&self) -> bool {
        matches!(&self.line, Line::Stream(line) if !line.pending_output.is_empty())
            || self.channels.values().any(|channel| channel.image_transfers.front().is_some_and(ImageTransfer::ready))
    }

    /// The client's connection. One in this process has none to ask for.
    fn stream_line(&mut self) -> &mut StreamLine {
        match &mut self.line {
            Line::Stream(line) => line,
            Line::Joined(_) => unreachable!("a joined client has no stream"),
        }
    }

    /// Rotate after every frame, including across calls when backpressure or a
    /// time budget stops a round. HashMap iteration order must not pick winners.
    fn queue_image_frames(&mut self, mut elapsed: impl FnMut() -> Duration) -> Result<(), String> {
        let queued = |client: &Self| match &client.line {
            Line::Stream(line) => line.pending_output.len(),
            Line::Joined(_) => IMAGE_OUTPUT_HIGH_WATER,
        };
        if queued(self) >= IMAGE_OUTPUT_HIGH_WATER {
            return Ok(());
        }
        let mut channels: Vec<_> = self
            .channels
            .iter()
            .filter(|(_, channel)| channel.image_transfers.front().is_some_and(ImageTransfer::ready))
            .map(|(id, _)| *id)
            .collect();
        channels.sort_unstable();
        if channels.is_empty() {
            return Ok(());
        }
        let cursor = self.stream_line().image_output_cursor;
        let mut index = channels.partition_point(|id| *id <= cursor) % channels.len();
        let mut idle = 0;
        let mut visited = false;
        // Always allow one frame, even if scheduling or sorting exhausted the
        // soft time budget, so repeated preemption cannot prevent progress.
        while idle < channels.len() && queued(self) < IMAGE_OUTPUT_HIGH_WATER && (!visited || elapsed() < PACKET_OUTPUT_TIME_BUDGET) {
            visited = true;
            let id = channels[index];
            index = (index + 1) % channels.len();
            self.stream_line().image_output_cursor = id;
            let channel = self.channels.get_mut(&id).expect("channel exists");
            let message = channel.image_transfers.front_mut().and_then(|transfer| transfer.next(id));
            if channel.image_transfers.front().is_some_and(ImageTransfer::complete) {
                channel.image_transfers.pop_front();
            }
            if let Some(message) = message {
                self.send(message)?;
                idle = 0;
            } else {
                idle += 1;
            }
        }
        Ok(())
    }

    fn flush_pending_output(&mut self) -> Result<bool, String> {
        let started = Instant::now();
        self.queue_image_frames(|| started.elapsed())?;
        let Line::Stream(line) = &mut self.line else { return Ok(true) };
        let mut written = 0;
        while !line.pending_output.is_empty()
            && written < PACKET_OUTPUT_WRITE_BUDGET
            && (written == 0 || started.elapsed() < PACKET_OUTPUT_TIME_BUDGET)
        {
            let count = line.pending_output.len().min(PACKET_OUTPUT_WRITE_BUDGET - written);
            match retry_interrupted(|| line.stream.write(&line.pending_output.as_slice()[..count])) {
                Ok(0) => return Ok(false),
                Ok(n) => {
                    line.pending_output.consume(n);
                    written += n;
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(err) if is_graceful_socket_shutdown(&err) => return Ok(false),
                Err(err) => return Err(format!("flush packet client output: {err}")),
            }
        }
        Ok(true)
    }
}

fn service_packet_clients(
    layout: &RuntimeLayout,
    sessions: &mut HashMap<String, HostedSession>,
    packet_clients: &mut Vec<PacketClient>,
    older: &older_processes::OlderProcesses,
    now: Instant,
) -> Result<bool, String> {
    use older_processes::Place;
    let mut did_work = false;
    for client in packet_clients.iter_mut() {
        did_work |= older_processes::service_relays(older, client, |id| sessions.contains_key(id))?;
    }
    let mut index = 0;
    while index < packet_clients.len() {
        let mut pending = VecDeque::new();
        // A transport read error is a client-scoped failure, exactly like a
        // clean disconnect: drop the one client, never the daemon.
        let connected =
            !packet_clients[index].dead && packet_clients[index].drain_input(&mut pending, Duration::ZERO, now).unwrap_or(false);
        if !connected {
            let removed = packet_clients.swap_remove(index);
            release_packet_client_roles(layout, sessions, &removed, packet_clients)?;
            did_work = true;
            continue;
        }

        let silent = packet_clients[index].is_overdue(now);
        if silent != packet_clients[index].silent {
            set_silent(layout, sessions, packet_clients, index, silent)?;
            did_work = true;
        }

        // A channel open whose verdict has arrived goes first, then the frames
        // deferred behind it. Until then, only frames that depend on neither pass.
        let client = &mut packet_clients[index];
        let mut resumed = client.waiting_open.take_if(|waiting| {
            let arrived = !waiting.moving
                || sessions.contains_key(&waiting.open.session_id)
                || !matches!(older.place(&waiting.open.session_id), Place::Moving);
            arrived && waiting.admission.ready()
        });
        let mut arrived = std::mem::take(&mut pending);
        pending.append(&mut client.deferred);
        pending.append(&mut arrived);
        loop {
            let requested = match resumed.take() {
                Some(waiting) => Some(waiting),
                None => match pending.front() {
                    Some(incoming) if !packet_clients[index].must_defer(incoming) => requested_open(older, sessions, incoming),
                    _ => None,
                }
                .inspect(|_| drop(pending.pop_front())),
            };
            let handled = if let Some(mut waiting) = requested {
                if !limit_open(sessions, Some(older), &mut packet_clients[index], &mut waiting.open)? {
                    continue;
                }
                let place =
                    if sessions.contains_key(&waiting.open.session_id) { Place::Nowhere } else { older.place(&waiting.open.session_id) };
                let mut updates = Vec::new();
                match place {
                    Place::Moving => {
                        waiting.moving = true;
                        packet_clients[index].waiting_open = Some(waiting);
                        Ok(updates)
                    }
                    Place::Older(process) => {
                        older_processes::open_relayed(older, process, layout, &mut packet_clients[index], waiting).map(|()| updates)
                    }
                    Place::Nowhere => open_packet_channel(layout, sessions, packet_clients, index, waiting, &mut updates).map(|()| updates),
                }
            } else if let Some(incoming) = pending.pop_front() {
                if packet_clients[index].must_defer(&incoming) {
                    packet_clients[index].deferred.push_back(incoming);
                    continue;
                }
                if older_processes::relay(&mut packet_clients[index], &incoming) {
                    continue;
                }
                match incoming {
                    Incoming::Packet(frame) => handle_packet_frame(layout, sessions, packet_clients, index, frame),
                    Incoming::Message(stamped) => handle_stamped(layout, sessions, packet_clients, index, stamped),
                }
            } else {
                break;
            };
            did_work = true;
            // A frame-handling error is scoped to the client that sent the
            // frame (its channel bookkeeping is suspect from here on): drop
            // that client, keep the daemon and its sessions running.
            match handled {
                Ok(updates) => {
                    for entry in updates {
                        broadcast_directory_upsert(entry, packet_clients)?;
                    }
                }
                Err(err) => {
                    eprintln!("dropping packet client after frame error: {err}");
                    packet_clients[index].dead = true;
                    break;
                }
            }
        }
        index += 1;
    }
    Ok(did_work)
}

/// The channel open that `incoming` asks for, if its session is not here but
/// with an older process, or on its way from one.
fn requested_open(
    older: &older_processes::OlderProcesses,
    sessions: &HashMap<String, HostedSession>,
    incoming: &Incoming,
) -> Option<WaitingOpen> {
    if older.is_empty() {
        return None;
    }
    let (open, default_view) = incoming.open()?;
    let elsewhere = !sessions.contains_key(&open.session_id) && !matches!(older.place(&open.session_id), older_processes::Place::Nowhere);
    elsewhere.then(|| WaitingOpen { open, default_view, admission: Default::default(), moving: false })
}

/// Hold an open to the client's limit. False when that refuses it, which the
/// client then has been told. It learns no more of a session that does not
/// exist than of one that it may not open.
fn limit_open(
    sessions: &HashMap<String, HostedSession>,
    older: Option<&older_processes::OlderProcesses>,
    client: &mut PacketClient,
    open: &mut OpenChannel,
) -> Result<bool, String> {
    if client.limit.is_none() {
        return Ok(true);
    }
    let here = sessions.get(&open.session_id).map(|hosted| &*hosted.metadata.tags);
    let tags = here.or_else(|| older?.tags(&open.session_id));
    if !client.allows(&open.session_id, tags.unwrap_or_default()) {
        client.send(DaemonMessage::ChannelError(past_limit(open.channel, &open.session_id)))?;
        return Ok(false);
    }
    client.limit_request(&mut open.role, &mut open.take, &mut open.size_vote);
    Ok(true)
}

fn past_limit(channel: u32, session_id: &str) -> ControlError {
    ControlError::refused(channel, Refusal::NotAllowed, format!("session {session_id} is outside this connection's limit"))
}

/// Give a session its new tags, and close it to the clients whose limit they
/// take it out of.
fn retag_session(
    layout: &RuntimeLayout,
    sessions: &mut HashMap<String, HostedSession>,
    packet_clients: &mut Vec<PacketClient>,
    session_id: &str,
    tags: &[String],
) -> Result<(), String> {
    sessions.get_mut(session_id).ok_or("no such session")?.metadata.tags = tags.to_vec();
    for index in 0..packet_clients.len() {
        let client = &packet_clients[index];
        if client.allows(session_id, tags) {
            continue;
        }
        let open: Vec<u32> =
            client.channels.iter().filter(|(_, open)| open.session_id == session_id).map(|(channel, _)| *channel).collect();
        for channel in open {
            packet_clients[index].send(DaemonMessage::ChannelError(past_limit(channel, session_id)))?;
            let close = ClientMessage::CloseChannel(CloseChannel { channel, reason: None });
            handle_client_message(layout, sessions, packet_clients, index, close)?;
        }
    }
    broadcast_directory_upsert(directory_entry_for_session(layout, &sessions[session_id], packet_clients)?, packet_clients)
}

/// A client that has said nothing for a while keeps its roles, and no longer
/// holds the size. What it says next gives it its votes back.
fn set_silent(
    layout: &RuntimeLayout,
    sessions: &mut HashMap<String, HostedSession>,
    packet_clients: &mut Vec<PacketClient>,
    index: usize,
    silent: bool,
) -> Result<(), String> {
    let client = &mut packet_clients[index];
    client.silent = silent;
    for relay in &client.relays {
        relay.set_silent(silent);
    }
    let id = client.id;
    let mut affected: Vec<String> = Vec::new();
    for (channel, attachment) in &client.channels {
        let Some(hosted) = sessions.get_mut(&attachment.session_id) else { continue };
        for view in attachment.views.keys() {
            hosted.packet_control.set_silent(PacketChannelRef::new(id, *channel, *view), silent);
        }
        affected.push(attachment.session_id.clone());
    }
    affected.sort();
    affected.dedup();
    for session_id in affected {
        let hosted = sessions.get_mut(&session_id).expect("listed above");
        // A failing session is found out as it is serviced.
        let _ = sync_packet_geometry(hosted);
        announce_seat_state(hosted, packet_clients)?;
        if let Ok(entry) = directory_entry_for_session(layout, hosted, packet_clients) {
            broadcast_directory_upsert(entry, packet_clients)?;
        }
    }
    Ok(())
}

/// Free controller slots held by a disconnected packet client and re-announce
/// the affected sessions' attachment counts.
fn release_packet_client_roles(
    layout: &RuntimeLayout,
    sessions: &mut HashMap<String, HostedSession>,
    removed: &PacketClient,
    packet_clients: &mut Vec<PacketClient>,
) -> Result<(), String> {
    let mut affected: Vec<&String> = Vec::new();
    for (channel, session_channel) in &removed.channels {
        if let Some(hosted) = sessions.get_mut(&session_channel.session_id) {
            let previously_had_controller = hosted.active_client.is_some() || hosted.packet_control.has_controllers();
            for view in session_channel.views.keys() {
                let key = PacketChannelRef::new(removed.id, *channel, *view);
                hosted.packet_control.remove(key);
                let _ = hosted.actor.release_input(key.view_id());
                hosted.actor.release_attachment_view(key.view_id());
            }
            let _ = sync_packet_geometry(hosted);
            let _ = sync_packet_controller_presence(layout, hosted, previously_had_controller);
        }
        affected.push(&session_channel.session_id);
    }
    affected.sort();
    affected.dedup();
    for session_id in affected {
        if let Some(hosted) = sessions.get_mut(session_id) {
            // A failing session actor must not turn role release into a
            // daemon-fatal error; the session faults on its own servicing
            // pass and broadcasts its removal there.
            let _ = announce_seat_state(hosted, packet_clients);
            match directory_entry_for_session(layout, hosted, packet_clients) {
                Ok(entry) => broadcast_directory_upsert(entry, packet_clients)?,
                Err(err) => eprintln!("skipping directory update for session {session_id}: {err}"),
            }
        }
    }
    Ok(())
}

/// A dead client awaiting reaping must not hold the controller slot against
/// a live requester (packet role grants and legacy attach alike).
fn vacate_dead_packet_controller(hosted: &mut HostedSession, packet_clients: &[PacketClient]) {
    hosted.packet_control.retain(|current| packet_controller_holder_is_live(current, packet_clients));
}

fn packet_controller_holder_is_live(current: PacketChannelRef, packet_clients: &[PacketClient]) -> bool {
    packet_clients.iter().any(|client| client.id == current.client_id && !client.dead)
}

/// Resolve a controller/watcher request for the `requester` view, demoting
/// every other controller view when `take` is set, including views on the
/// requester's own attachment. Legacy stream controllers are moved into the
/// watcher set so their connection and output stream remain alive.
fn grant_packet_role(
    hosted: &mut HostedSession,
    packet_clients: &mut [PacketClient],
    requester: PacketChannelRef,
    RoleRequest { role, take, size_vote }: RoleRequest,
) -> Result<(ChannelRole, Option<RoleDenialReason>), String> {
    vacate_dead_packet_controller(hosted, packet_clients);
    if role == ChannelRole::Controller && hosted.active_client.is_some() {
        if !take {
            hosted.packet_control.request(requester, false, false);
            return Ok((ChannelRole::Watcher, Some(RoleDenialReason { held_by: ControllerHolder::Stream })));
        }
        if let Some(mut controller) = hosted.active_client.take() {
            controller.denial_reason = Some(RoleDenialReason { held_by: ControllerHolder::Packet });
            hosted.watchers.push(controller);
        }
    }
    let granted = hosted.packet_control.request(requester, role == ChannelRole::Controller, take);
    hosted.packet_control.set_vote(requester, size_vote);
    if granted && take {
        for client in packet_clients.iter_mut() {
            for (channel, session) in &mut client.channels {
                if session.session_id != hosted.metadata.id {
                    continue;
                }
                for (view, packet_view) in &mut session.views {
                    if PacketChannelRef::new(client.id, *channel, *view) != requester {
                        packet_view.role = ChannelRole::Watcher;
                        packet_view.denial_reason = Some(RoleDenialReason { held_by: ControllerHolder::Packet });
                    }
                }
            }
        }
    }
    let denial = (role == ChannelRole::Controller && !granted).then_some(RoleDenialReason { held_by: ControllerHolder::Packet });
    Ok((if granted { ChannelRole::Controller } else { ChannelRole::Watcher }, denial))
}

/// A frame of a client's connection: the message in it, or one of those that
/// only connections have.
fn handle_packet_frame(
    layout: &RuntimeLayout,
    sessions: &mut HashMap<String, HostedSession>,
    packet_clients: &mut [PacketClient],
    index: usize,
    frame: PacketFrame,
) -> Result<Vec<DirectoryEntry>, String> {
    if frame.channel != CHANNEL_CONTROL && frame.msg_type == cleat_protocol::packet::MSG_SESSION_PROGRAM_STATUS {
        let enabled = frame.decode::<bool>().map_err(|e| e.to_string())?;
        if let Some(session) = packet_clients[index].channels.get_mut(&frame.channel) {
            session.program_status = enabled;
            session.status_generation = None;
        }
        return Ok(Vec::new());
    }
    let message = codec::decode_client(&frame, packet_clients[index].views)
        .map_err(|err| format!("decode packet {} on channel {}: {err}", frame.msg_type, frame.channel))?;
    match message {
        Some(message) => handle_client_message(layout, sessions, packet_clients, index, message),
        None => Ok(Vec::new()),
    }
}

/// A message that may say which host of its session it was meant for. One meant
/// for another host changes nothing here.
fn handle_stamped(
    layout: &RuntimeLayout,
    sessions: &mut HashMap<String, HostedSession>,
    packet_clients: &mut [PacketClient],
    index: usize,
    Stamped { message, epoch }: Stamped,
) -> Result<Vec<DirectoryEntry>, String> {
    let channel = message.channel();
    let session_id = match &message {
        ClientMessage::OpenChannel(open) => Some(&open.session_id),
        ClientMessage::OpenAttachment(open) => Some(&open.session_id),
        _ => packet_clients[index].channels.get(&channel).map(|open| &open.session_id),
    };
    let hosted = session_id.and_then(|id| sessions.get(id));
    if let Some((hosted, epoch)) = hosted.zip(epoch).filter(|(hosted, epoch)| *epoch != hosted.hosting_epoch) {
        let message = format!("session {} is at hosting epoch {}, not {epoch}", hosted.metadata.id, hosted.hosting_epoch);
        packet_clients[index].send(DaemonMessage::ChannelError(ControlError::refused(channel, Refusal::StaleHolder, message)))?;
        let close = ClientMessage::CloseChannel(CloseChannel { channel, reason: None });
        return handle_client_message(layout, sessions, packet_clients, index, close);
    }
    handle_client_message(layout, sessions, packet_clients, index, message)
}

/// Do what a client asks. The result is the sessions whose directory entries
/// changed.
fn handle_client_message(
    layout: &RuntimeLayout,
    sessions: &mut HashMap<String, HostedSession>,
    packet_clients: &mut [PacketClient],
    index: usize,
    message: ClientMessage,
) -> Result<Vec<DirectoryEntry>, String> {
    let mut updates = Vec::new();
    match message {
        ClientMessage::OpenChannel(mut open) => {
            if !limit_open(sessions, None, &mut packet_clients[index], &mut open)? {
                return Ok(updates);
            }
            let requested = WaitingOpen { open, default_view: true, admission: Default::default(), moving: false };
            open_packet_channel(layout, sessions, packet_clients, index, requested, &mut updates)?;
        }
        ClientMessage::OpenAttachment(open) => {
            if !packet_clients[index].views {
                packet_clients[index].send(DaemonMessage::ChannelError(ControlError::new(
                    open.channel,
                    "an attachment without a default view needs the views protocol",
                )))?;
                return Ok(updates);
            }
            let mut open = session_line::without_view(open);
            if !limit_open(sessions, None, &mut packet_clients[index], &mut open)? {
                return Ok(updates);
            }
            let requested = WaitingOpen { open, default_view: false, admission: Default::default(), moving: false };
            open_packet_channel(layout, sessions, packet_clients, index, requested, &mut updates)?;
        }
        ClientMessage::CloseChannel(close) => {
            let client_id = packet_clients[index].id;
            if let Some(removed) = packet_clients[index].take_channel(close.channel) {
                if let Some(hosted) = sessions.get_mut(&removed.session_id) {
                    let previously_had_controller = hosted.active_client.is_some() || hosted.packet_control.has_controllers();
                    for view in removed.views.keys() {
                        let key = PacketChannelRef::new(client_id, close.channel, *view);
                        hosted.packet_control.remove(key);
                        hosted.actor.release_attachment_view(key.view_id());
                    }
                    sync_packet_geometry(hosted)?;
                    sync_packet_controller_presence(layout, hosted, previously_had_controller)?;
                    announce_seat_state(hosted, packet_clients)?;
                    updates.push(directory_entry_for_session(layout, hosted, packet_clients)?);
                }
            }
        }
        ClientMessage::ImageFile { channel, result } => {
            if let Some(session) = packet_clients[index].channels.get_mut(&channel) {
                if let Some(transfer) = session.image_transfers.front_mut() {
                    if !result.acquired {
                        session.local_images = false;
                    }
                    transfer.file_result(result)?;
                }
            }
        }
        ClientMessage::Ack { channel, generation } => {
            if let Some(session) = packet_clients[index].channels.get_mut(&channel) {
                session.release_credit(None, generation);
            }
        }
        ClientMessage::ViewAck { channel, view, generation } => {
            if let Some(session) = packet_clients[index].channels.get_mut(&channel) {
                session.release_credit(Some(view), generation);
            }
        }
        ClientMessage::SizePolicy { channel, fixed } => {
            if let Some(session) = packet_clients[index].channels.get(&channel) {
                // Pinning is session-wide; any view that sizes it may set it.
                // Whoever may not is told where it stands.
                let may = session.has_sizer();
                if let Some(hosted) = sessions.get_mut(&session.session_id) {
                    if !may {
                        announce_seat_state(hosted, packet_clients)?;
                    } else {
                        hosted.fixed_size = fixed.map(|size| (size.cols.max(1), size.rows.max(1)));
                        sync_packet_geometry(hosted)?;
                        announce_seat_state(hosted, packet_clients)?;
                        updates.push(directory_entry_for_session(layout, hosted, packet_clients)?);
                    }
                }
            }
        }
        ClientMessage::OpenView { channel, mut open } => {
            packet_clients[index].limit_request(&mut open.role, &mut open.take, &mut open.size_vote);
            open_packet_view(layout, sessions, packet_clients, index, channel, open, &mut updates)?;
        }
        ClientMessage::CloseView { channel, view } => {
            close_packet_view(layout, sessions, packet_clients, index, channel, view, &mut updates)?;
        }
        ClientMessage::Input { channel, view, event } => {
            handle_view_input(layout, sessions, packet_clients, index, (channel, view), event, &mut updates)?;
        }
        ClientMessage::Resize { channel, view, size } => {
            let Some(session) = packet_clients[index].channels.get(&channel).filter(|session| session.views.contains_key(&view)) else {
                return Ok(updates);
            };
            if let Some(hosted) = sessions.get_mut(&session.session_id) {
                hosted.packet_control.resize(PacketChannelRef::new(packet_clients[index].id, channel, view), size.cols, size.rows);
                sync_packet_geometry(hosted)?;
                updates.push(directory_entry_for_session(layout, hosted, packet_clients)?);
            }
        }
        ClientMessage::Viewport { channel, view, command } => {
            let Some(session) = packet_clients[index].channels.get(&channel).filter(|session| session.views.contains_key(&view)) else {
                return Ok(updates);
            };
            if let Some(hosted) = sessions.get(&session.session_id) {
                let key = PacketChannelRef::new(packet_clients[index].id, channel, view);
                move_packet_view(hosted, packet_clients, index, key, command)?;
            }
        }
        ClientMessage::Role { channel, view, mut request } => {
            packet_clients[index].limit_request(&mut request.role, &mut request.take, &mut request.size_vote);
            if packet_clients[index].channels.get(&channel).is_some_and(|session| session.views.contains_key(&view)) {
                let key = PacketChannelRef::new(packet_clients[index].id, channel, view);
                apply_packet_role_request(layout, sessions, packet_clients, index, key, request, &mut updates)?;
            }
        }
        ClientMessage::ViewportAt { channel, view, history, row } => {
            let Some(session) = packet_clients[index].channels.get(&channel).filter(|session| session.views.contains_key(&view)) else {
                return Ok(updates);
            };
            if let Some(hosted) = sessions.get(&session.session_id) {
                let key = PacketChannelRef::new(packet_clients[index].id, channel, view);
                let placed = hosted.actor.request_result(|reply| crate::host::actor::SessionCommand::SetAttachmentViewAt {
                    id: key.view_id(),
                    history,
                    row,
                    reply,
                });
                if let Some(placed) = placed.transpose() {
                    note_packet_view_move(packet_clients, index, key, placed)?;
                }
            }
        }
        ClientMessage::History { channel, request } => {
            let hosted = packet_clients[index].channels.get(&channel).and_then(|session| sessions.get(&session.session_id));
            let Some(hosted) = hosted else {
                return Ok(updates);
            };
            let answer = match hosted.actor.request_result(|reply| crate::host::actor::SessionCommand::HistoryRows { request, reply }) {
                Ok(rows) => DaemonMessage::History { channel, rows },
                Err(err) => DaemonMessage::ChannelError(ControlError::new(channel, err)),
            };
            packet_clients[index].send(answer)?;
        }
        ClientMessage::Alive => {}
    }
    Ok(updates)
}

/// Input of one view.
fn handle_view_input(
    layout: &RuntimeLayout,
    sessions: &mut HashMap<String, HostedSession>,
    packet_clients: &mut [PacketClient],
    index: usize,
    (channel, view): (u32, u32),
    event: TerminalInputEvent,
    updates: &mut Vec<DirectoryEntry>,
) -> Result<(), String> {
    let key = PacketChannelRef::new(packet_clients[index].id, channel, view);
    let Some(session) = packet_clients[index].channels.get(&channel) else {
        return Ok(());
    };
    let Some(packet_view) = session.views.get(&view) else {
        return Ok(());
    };
    let (role, history) = (packet_view.role, packet_view.history);
    let Some(hosted) = sessions.get_mut(&session.session_id) else {
        return Ok(());
    };
    match event {
        TerminalInputEvent::Resize(event) => {
            hosted.packet_control.resize(key, event.cols, event.rows);
            if event.cell_width_px.is_finite()
                && event.cell_height_px.is_finite()
                && event.cell_width_px > 0.0
                && event.cell_height_px > 0.0
            {
                hosted.packet_control.set_cell_size(key, event.cell_width_px.round() as u32, event.cell_height_px.round() as u32);
            }
            sync_packet_geometry(hosted)?;
            updates.push(directory_entry_for_session(layout, hosted, packet_clients)?);
        }
        TerminalInputEvent::Focus(event) => {
            hosted.packet_control.focus(key, event.focused);
            sync_packet_geometry(hosted)?;
        }
        TerminalInputEvent::Mouse(mut event) => {
            let modes = hosted.packet_render_cache.latest().map(|u| u.packet.update.terminal_modes).unwrap_or_default();
            let local_wheel = event.kind == TerminalMouseEventKind::Wheel
                && (history
                    || role == ChannelRole::Watcher
                    || !(modes.mouse_tracking || modes.active_alternate_screen && modes.alternate_scroll));
            if local_wheel {
                let delta = if event.wheel_delta_y.is_finite() { (event.wheel_delta_y.round() as i64).saturating_neg() } else { 0 };
                if delta != 0 {
                    move_packet_view(hosted, packet_clients, index, key, cleat_protocol::provider::ViewportCommand::DeltaRows(delta))?;
                }
            } else if !history
                && role == ChannelRole::Controller
                && ((event.cell_col < hosted.applied_size.0 && event.cell_row < hosted.applied_size.1)
                    || event.kind == TerminalMouseEventKind::Release)
            {
                event.cell_col = event.cell_col.min(hosted.applied_size.0.saturating_sub(1));
                event.cell_row = event.cell_row.min(hosted.applied_size.1.saturating_sub(1));
                let source = hosted.packet_control.cell_size(key);
                event.x_px = event.x_px / source.0 as f32 * hosted.applied_cell_size.0 as f32;
                event.y_px = event.y_px / source.1 as f32 * hosted.applied_cell_size.1 as f32;
                event.x_px = event.x_px.clamp(0.0, (f32::from(hosted.applied_size.0) * hosted.applied_cell_size.0 as f32 - 1.0).max(0.0));
                event.y_px = event.y_px.clamp(0.0, (f32::from(hosted.applied_size.1) * hosted.applied_cell_size.1 as f32 - 1.0).max(0.0));
                if let Err(message) = route_packet_input_event(&hosted.actor, key.view_id(), TerminalInputEvent::Mouse(event)) {
                    packet_clients[index].send(DaemonMessage::ChannelError(ControlError::new(channel, message)))?;
                }
            }
        }
        event if role == ChannelRole::Controller => {
            if matches!(
                event,
                TerminalInputEvent::Text(_)
                    | TerminalInputEvent::Paste(_)
                    | TerminalInputEvent::Key(cleat_protocol::provider::TerminalKeyEvent {
                        action: cleat_protocol::provider::TerminalKeyAction::Press,
                        ..
                    })
                    | TerminalInputEvent::RawBytes(_)
            ) {
                // Typing returns this view, and only this view, to live.
                hosted.actor.release_attachment_view(key.view_id());
                let packet_view = packet_clients[index].channels.get_mut(&channel).and_then(|s| s.views.get_mut(&view));
                if let Some(packet_view) = packet_view.filter(|v| v.history) {
                    packet_view.history = false;
                    packet_view.view_changed = true;
                }
            }
            if let Err(message) = route_packet_input_event(&hosted.actor, key.view_id(), event) {
                packet_clients[index].send(DaemonMessage::ChannelError(ControlError::new(channel, message)))?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Move one view's history position. The resulting frame flows back through
/// the next render rather than a reply; a refused move reports stale state.
fn move_packet_view(
    hosted: &HostedSession,
    packet_clients: &mut [PacketClient],
    index: usize,
    key: PacketChannelRef,
    command: cleat_protocol::provider::ViewportCommand,
) -> Result<(), String> {
    let result =
        hosted.actor.request_result(|reply| crate::host::actor::SessionCommand::SetAttachmentView { id: key.view_id(), command, reply });
    note_packet_view_move(packet_clients, index, key, result)
}

fn note_packet_view_move(
    packet_clients: &mut [PacketClient],
    index: usize,
    key: PacketChannelRef,
    result: Result<bool, String>,
) -> Result<(), String> {
    let client = &mut packet_clients[index];
    let Some(session) = client.channels.get_mut(&key.channel) else {
        return Ok(());
    };
    match result {
        Ok(history) => {
            if let Some(packet_view) = session.views.get_mut(&key.view) {
                packet_view.history = history;
                packet_view.view_changed = true;
            }
        }
        Err(err) => {
            let state = cleat_protocol::provider::ViewState { status: cleat_protocol::provider::ViewStatus::Stale, notice: Some(err) };
            client.send(DaemonMessage::ViewState { channel: key.channel, view: key.view, state })?;
        }
    }
    Ok(())
}

fn apply_packet_role_request(
    layout: &RuntimeLayout,
    sessions: &mut HashMap<String, HostedSession>,
    packet_clients: &mut [PacketClient],
    index: usize,
    requester: PacketChannelRef,
    request: RoleRequest,
    updates: &mut Vec<DirectoryEntry>,
) -> Result<(), String> {
    let Some(session_id) = packet_clients[index].channels.get(&requester.channel).map(|session| session.session_id.clone()) else {
        return Ok(());
    };
    let Some(hosted) = sessions.get_mut(&session_id) else {
        return Ok(());
    };
    // Role changes wait for an outgoing transfer; the client keeps its role.
    if hosted.transferring {
        return Ok(());
    }
    let previously_had_controller = hosted.active_client.is_some() || hosted.packet_control.has_controllers();
    let (granted, denial_reason) = grant_packet_role(hosted, packet_clients, requester, request)?;
    let client = &mut packet_clients[index];
    if let Some(packet_view) = client.channels.get_mut(&requester.channel).and_then(|session| session.views.get_mut(&requester.view)) {
        packet_view.role = granted;
        packet_view.requested_role = request.role;
        packet_view.size_vote = request.size_vote;
        packet_view.denial_reason = denial_reason;
    }
    let seats = Seats::of(hosted, packet_clients);
    send_seat_state(packet_clients, requester, &seats)?;
    sync_packet_geometry(hosted)?;
    sync_packet_controller_presence(layout, hosted, previously_had_controller)?;
    if let Some(hosted) = sessions.get(&session_id) {
        updates.push(directory_entry_for_session(layout, hosted, packet_clients)?);
    }
    if let Some(hosted) = sessions.get_mut(&session_id) {
        announce_seat_state_except(hosted, packet_clients, Some(requester))?;
    }
    Ok(())
}

fn open_packet_channel(
    layout: &RuntimeLayout,
    sessions: &mut HashMap<String, HostedSession>,
    packet_clients: &mut [PacketClient],
    index: usize,
    requested: WaitingOpen,
    updates: &mut Vec<DirectoryEntry>,
) -> Result<(), String> {
    let WaitingOpen { mut open, default_view, mut admission, .. } = requested;
    if open.channel == CHANNEL_CONTROL {
        packet_clients[index].send(DaemonMessage::ChannelError(ControlError::new(open.channel, "session channel must be non-zero")))?;
        return Ok(());
    }
    if packet_clients[index].channels.contains_key(&open.channel) {
        return Err("session channel is already open".into());
    }
    open.identity = normalize_attachment_identity(open.identity);
    let Some(hosted) = sessions.get_mut(&open.session_id) else {
        packet_clients[index]
            .send(DaemonMessage::ChannelError(ControlError::new(open.channel, format!("unknown session {}", open.session_id))))?;
        return Ok(());
    };
    if hosted.exit_finalized {
        if let Some(exit) = hosted.actor.observation().exit() {
            packet_clients[index].send(DaemonMessage::Exited(ChannelExit { channel: open.channel, exit_code: exit.code() }))?;
        }
        packet_clients[index]
            .send(DaemonMessage::ChannelError(ControlError::new(open.channel, format!("session {} has exited", open.session_id))))?;
        return Ok(());
    }
    if hosted.transferring {
        packet_clients[index].send(DaemonMessage::ChannelError(ControlError::new(open.channel, transferring_message(&open.session_id))))?;
        return Ok(());
    }

    let output_lease = match admission.admit(&packet_clients[index].output_context, layout, &[&open.session_id]) {
        None => {
            packet_clients[index].waiting_open = Some(WaitingOpen { open, default_view, admission, moving: false });
            return Ok(());
        }
        Some(Ok(mut leases)) => leases.remove(&open.session_id).flatten(),
        Some(Err(message)) => {
            packet_clients[index].send(DaemonMessage::ChannelError(ControlError::new(open.channel, message)))?;
            return Ok(());
        }
    };

    // Probe render state before granting a role: a session whose VT engine
    // cannot serve it (e.g. the passthrough placeholder) must fail this one
    // channel, not demote the current controller or tear down the daemon.
    // Mid synchronized-output batch the actor withholds a fresh render; the
    // new attachment starts from the last completed presentation instead.
    let rendered = hosted.actor.packet_render(true).and_then(|update| match update {
        Some(update) => Ok((update, true)),
        None => hosted
            .packet_render_cache
            .since(0)
            .map(|update| (update, false))
            .ok_or_else(|| "no completed presentation to retain".to_string()),
    });
    let (update, fresh) = match rendered {
        Ok(rendered) => rendered,
        Err(err) => {
            packet_clients[index].send(DaemonMessage::ChannelError(ControlError::new(
                open.channel,
                format!("open channel for session {}: {err}", open.session_id),
            )))?;
            return Ok(());
        }
    };
    packet_clients[index].send(DaemonMessage::Opened { channel: open.channel, epoch: hosted.hosting_epoch })?;
    if !default_view {
        // No view, no reader: the attachment's live stream starts with a full
        // frame when its first view opens.
        if fresh {
            hosted.packet_render_cache.store(update.clone());
        }
        packet_clients[index].channels.insert(
            open.channel,
            PacketSessionChannel {
                program_status: false,
                status_generation: None,
                _output_lease: output_lease,
                session_id: open.session_id,
                identity: open.identity,
                views_protocol: true,
                views: BTreeMap::new(),
                live: RenderCredit::new(None, 0),
                last_sent_generation: update.packet.update.render_generation,
                clipboard_loss: 0,
                local_images: true,
                image_resident: HashSet::new(),
                shown: Shown::default(),
                image_transfers: VecDeque::new(),
            },
        );
        return Ok(());
    }
    let previously_had_controller = hosted.active_client.is_some() || hosted.packet_control.has_controllers();
    // The channel opens with its default view.
    let requester = PacketChannelRef::new(packet_clients[index].id, open.channel, cleat_protocol::packet::DEFAULT_VIEW);
    let (granted, denial_reason) =
        grant_packet_role(hosted, packet_clients, requester, RoleRequest { role: open.role, take: open.take, size_vote: open.size_vote })?;
    let session_id = open.session_id;
    let generation = update.packet.update.render_generation;
    let controller =
        if granted == ChannelRole::Controller { Some(open.identity.clone()) } else { controller_identity(hosted, packet_clients) };
    if fresh {
        hosted.packet_render_cache.store(update.clone());
    }
    // The initial render travels on the live stream of a views attachment, or
    // on the one view's stream of a legacy channel.
    let views_protocol = packet_clients[index].views;
    let (live, view_credit) = if views_protocol {
        (RenderCredit::new(Some(generation), generation), RenderCredit::new(None, generation))
    } else {
        (RenderCredit::new(None, generation), RenderCredit::new(Some(generation), generation))
    };
    packet_clients[index].channels.insert(
        open.channel,
        PacketSessionChannel {
            program_status: false,
            status_generation: None,
            _output_lease: output_lease,
            session_id: session_id.clone(),
            identity: open.identity,
            views_protocol,
            views: BTreeMap::from([(
                cleat_protocol::packet::DEFAULT_VIEW,
                PacketView::new(granted, open.role, denial_reason, view_credit).voting(open.size_vote),
            )]),
            live,
            last_sent_generation: generation,
            clipboard_loss: 0,
            local_images: true,
            image_resident: HashSet::new(),
            shown: Shown::default(),
            image_transfers: VecDeque::new(),
        },
    );
    let seats = Seats { controller, ..Seats::of(hosted, packet_clients) };
    send_seat_state(packet_clients, requester, &seats)?;
    packet_clients[index].send_live(open.channel, update)?;
    sync_packet_geometry(hosted)?;
    sync_packet_controller_presence(layout, hosted, previously_had_controller)?;
    if let Some(hosted) = sessions.get(&session_id) {
        updates.push(directory_entry_for_session(layout, hosted, packet_clients)?);
    }
    if let Some(hosted) = sessions.get_mut(&session_id) {
        announce_seat_state_except(hosted, packet_clients, Some(requester))?;
    }
    Ok(())
}

/// Views protocol: open another view on an attachment. A live view needs no
/// render of its own: the client already holds the attachment's live stream.
fn open_packet_view(
    layout: &RuntimeLayout,
    sessions: &mut HashMap<String, HostedSession>,
    packet_clients: &mut [PacketClient],
    index: usize,
    channel: u32,
    open: cleat_protocol::packet::OpenView,
    updates: &mut Vec<DirectoryEntry>,
) -> Result<(), String> {
    let Some(session) = packet_clients[index].channels.get(&channel).filter(|session| session.views_protocol) else {
        return Ok(());
    };
    // A view id already in use is the client's own mistake: the open view
    // keeps going and the request is ignored.
    if session.views.contains_key(&open.view) {
        return Ok(());
    }
    // A reserved id, or one view too many, is refused alone: the daemon closes
    // that view and leaves the attachment and connection as they are.
    if open.view == ATTACHMENT_VIEW || session.views.len() >= MAX_VIEWS_PER_ATTACHMENT {
        return packet_clients[index].send(DaemonMessage::ViewRefused { channel, view: open.view });
    }
    let session_id = session.session_id.clone();
    let last_sent_generation = session.last_sent_generation;
    let Some(hosted) = sessions.get_mut(&session_id) else {
        return Ok(());
    };
    let previously_had_controller = hosted.active_client.is_some() || hosted.packet_control.has_controllers();
    let requester = PacketChannelRef::new(packet_clients[index].id, channel, open.view);
    // A view opened during an outgoing transfer waits as a watcher, like a
    // role request; the client asks again once the session settles.
    let (granted, denial_reason) = if hosted.transferring {
        hosted.packet_control.request(requester, false, false);
        (ChannelRole::Watcher, None)
    } else {
        let request = RoleRequest { role: open.role, take: open.take, size_vote: open.size_vote };
        grant_packet_role(hosted, packet_clients, requester, request)?
    };
    let session = packet_clients[index].channels.get_mut(&channel).expect("channel checked above");
    let view = PacketView::new(granted, open.role, denial_reason, RenderCredit::new(None, last_sent_generation));
    session.views.insert(open.view, view.voting(open.size_vote));
    let seats = Seats::of(hosted, packet_clients);
    send_seat_state(packet_clients, requester, &seats)?;
    sync_packet_geometry(hosted)?;
    sync_packet_controller_presence(layout, hosted, previously_had_controller)?;
    updates.push(directory_entry_for_session(layout, hosted, packet_clients)?);
    announce_seat_state_except(hosted, packet_clients, Some(requester))?;
    Ok(())
}

/// Close one view. The attachment, its other views and the connection's
/// other channels stay open, even when this was the attachment's last view.
fn close_packet_view(
    layout: &RuntimeLayout,
    sessions: &mut HashMap<String, HostedSession>,
    packet_clients: &mut [PacketClient],
    index: usize,
    channel: u32,
    view: u32,
    updates: &mut Vec<DirectoryEntry>,
) -> Result<(), String> {
    let client_id = packet_clients[index].id;
    let Some(session) = packet_clients[index].channels.get_mut(&channel).filter(|session| session.views_protocol) else {
        return Ok(());
    };
    if session.views.remove(&view).is_none() {
        return Ok(());
    }
    let session_id = session.session_id.clone();
    packet_clients[index].close_view(channel, view);
    let Some(hosted) = sessions.get_mut(&session_id) else {
        return Ok(());
    };
    let previously_had_controller = hosted.active_client.is_some() || hosted.packet_control.has_controllers();
    let key = PacketChannelRef::new(client_id, channel, view);
    hosted.packet_control.remove(key);
    hosted.actor.release_input(key.view_id())?;
    hosted.actor.release_attachment_view(key.view_id());
    sync_packet_geometry(hosted)?;
    sync_packet_controller_presence(layout, hosted, previously_had_controller)?;
    announce_seat_state(hosted, packet_clients)?;
    updates.push(directory_entry_for_session(layout, hosted, packet_clients)?);
    Ok(())
}

/// What a due render delivers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenderTarget {
    /// A legacy channel's one view, live or history, unwrapped.
    Legacy,
    /// A views attachment's shared live stream.
    Live,
    /// One view's own history frame, wrapped.
    History,
}

fn push_due_packet_renders(
    session_id: &str,
    actor: &SessionActor,
    packet_clients: &mut [PacketClient],
    render_cache: &mut cleat_protocol::render_cache::PacketRenderCache,
) -> Result<(), String> {
    if !packet_clients.iter().any(|client| client.channels.values().any(|channel| channel.session_id == session_id)) {
        return Ok(());
    }

    // Transient clipboard effects drain even with clean cells or render credit
    // held. They reach an attachment once, however many controller views it has.
    for client in packet_clients.iter_mut() {
        let channels: Vec<_> =
            client.channels.iter().filter(|(_, c)| c.session_id == session_id && c.has_controller()).map(|(id, _)| *id).collect();
        for channel in channels {
            let target = PacketChannelRef::new(client.id, channel, cleat_protocol::packet::DEFAULT_VIEW).attachment_id();
            let (dropped, events) = {
                let mut clipboard = actor.clipboard().lock();
                (clipboard.queue.dropped, clipboard.drain(target))
            };
            let session = client.channels.get_mut(&channel).expect("channel exists");
            if session.clipboard_loss != dropped {
                session.clipboard_loss = dropped;
                client.send(DaemonMessage::ClipboardLoss { channel, loss: cleat_protocol::packet::ClipboardLoss { dropped } })?;
            }
            for event in events {
                client.send(DaemonMessage::Clipboard { channel, event })?;
            }
        }
    }
    // While every stream waits for its reader, let damage gather: the frame
    // that follows has all of it, and those between would go unseen.
    if actor.observation().dirty() != DirtyState::Clean && attached_streams(session_id, packet_clients).any(|stream| stream.is_free()) {
        let result = actor.packet_render(false);
        match result {
            Ok(Some(update)) => render_cache.store(update),
            Ok(None) => {}
            Err(error) => {
                let state =
                    cleat_protocol::provider::ViewState { status: cleat_protocol::provider::ViewStatus::Stale, notice: Some(error) };
                for client in packet_clients.iter_mut() {
                    let channels: Vec<_> = client.channels.iter().filter(|(_, c)| c.session_id == session_id).map(|(id, _)| *id).collect();
                    for id in channels {
                        // Legacy channels report on their one view; views
                        // attachments on each view following the live stream.
                        let channel = client.channels.get_mut(&id).expect("channel exists");
                        let views: Vec<u32> = channel
                            .views
                            .iter()
                            .filter(|(_, view)| !channel.views_protocol || !view.history)
                            .map(|(view, _)| *view)
                            .collect();
                        for view in views {
                            let channel = client.channels.get_mut(&id).expect("channel exists");
                            let packet_view = channel.views.get_mut(&view).expect("view exists");
                            if packet_view.view_state != state {
                                packet_view.view_state = state.clone();
                                client.send(DaemonMessage::ViewState { channel: id, view, state: state.clone() })?;
                            }
                        }
                    }
                }
                return Ok(());
            }
        }
    }

    let Some(latest_generation) = render_cache.latest_generation() else {
        return Ok(());
    };

    let now = Instant::now();
    // A views-protocol view that came back to live needs no frame of its own:
    // tell it to follow the attachment's live stream again.
    for client in packet_clients.iter_mut() {
        let mut notices = Vec::new();
        for (id, channel) in client.channels.iter_mut().filter(|(_, c)| c.session_id == session_id && c.views_protocol) {
            for (view, packet_view) in channel.views.iter_mut().filter(|(_, v)| !v.history && v.view_changed) {
                packet_view.view_changed = false;
                packet_view.credit.in_flight_generation = None;
                packet_view.view_state = Default::default();
                notices.push((*id, *view));
            }
        }
        for (channel, view) in notices {
            client.send(DaemonMessage::ViewState { channel, view, state: Default::default() })?;
        }
    }
    let mut due: Vec<_> = packet_clients
        .iter()
        .enumerate()
        .flat_map(|(index, client)| {
            client.channels.iter().filter(|(_, channel)| channel.session_id == session_id).flat_map(move |(channel, session)| {
                let key = move |view| PacketChannelRef::new(client.id, *channel, view);
                let legacy = (!session.views_protocol)
                    .then(|| session.views.get(&cleat_protocol::packet::DEFAULT_VIEW))
                    .flatten()
                    .filter(|view| {
                        view.credit.in_flight_generation.is_none()
                            && (view.view_changed || view.credit.last_source_generation < latest_generation)
                            && (now >= view.credit.next_capture
                                || (!view.history && view.view_state.status != cleat_protocol::provider::ViewStatus::Stale))
                    })
                    .map(|_| (key(cleat_protocol::packet::DEFAULT_VIEW), index, RenderTarget::Legacy));
                let live = (session.views_protocol
                    && session.views.values().any(|view| !view.history)
                    && session.live.in_flight_generation.is_none()
                    && session.live.last_source_generation < latest_generation
                    && now >= session.live.next_capture)
                    .then(|| (key(cleat_protocol::packet::DEFAULT_VIEW), index, RenderTarget::Live));
                let history = session
                    .views
                    .iter()
                    .filter(move |(_, view)| {
                        session.views_protocol
                            && view.history
                            && view.credit.in_flight_generation.is_none()
                            && (view.view_changed || view.credit.last_source_generation < latest_generation)
                            && now >= view.credit.next_capture
                    })
                    .map(move |(view, _)| (key(*view), index, RenderTarget::History));
                legacy.into_iter().chain(live).chain(history)
            })
        })
        .collect();
    due.sort_by_key(|(key, _, target)| (*target != RenderTarget::Live && key.view_id() <= render_cache.history_cursor, key.view_id()));
    let mut captures = 0;
    for (key, index, target) in due {
        let session = &packet_clients[index].channels[&key.channel];
        let history = target != RenderTarget::Live && session.views[&key.view].history;
        if history && captures >= 2 {
            continue;
        }
        let result = if history {
            captures += 1;
            render_cache.history_cursor = key.view_id();
            actor.request_result(|reply| crate::host::actor::SessionCommand::CaptureAttachmentView { id: key.view_id(), reply }).map(
                |capture| match capture {
                    Some(frame) => Some(RenderBundle {
                        images: frame.images.into_iter().map(cleat_protocol::image_backing::RetainedImage::from_owned).collect(),
                        packet: RenderPacket {
                            update: frame.update,
                            links: frame.links,
                            view: cleat_protocol::provider::ViewState {
                                status: cleat_protocol::provider::ViewStatus::History,
                                notice: frame.discarded.then(|| "Earlier history was discarded".into()),
                            },
                            history: Some(frame.history),
                        },
                    }),
                    // A views attachment returns the view to its live stream
                    // instead of sending it a live frame of its own.
                    None if target == RenderTarget::History => None,
                    None => {
                        let mut packet = render_cache.since(0).expect("cache generation checked above");
                        packet.packet.view.notice = Some("History was cleared; returned to live".into());
                        Some(packet)
                    }
                },
            )
        } else if target == RenderTarget::Live {
            // What moved is found in whole frames.
            let since = if packet_clients[index].speaks_compact() { 0 } else { session.live.last_source_generation };
            Ok(Some(render_cache.since(since).expect("cache generation checked above")))
        } else if session.views[&key.view].view_changed {
            Ok(Some(render_cache.since(0).expect("cache generation checked above")))
        } else {
            Ok(Some(render_cache.since(session.views[&key.view].credit.last_source_generation).expect("cache generation checked above")))
        };
        let next_generation = session.last_sent_generation.saturating_add(1);
        let result = result.and_then(|packet| {
            let Some(mut packet) = packet else {
                return Ok(None);
            };
            packet.packet.update.render_generation = next_generation;
            let view = packet.packet.view.clone();
            match target {
                RenderTarget::Live => packet_clients[index].send_live(key.channel, packet)?,
                RenderTarget::Legacy => packet_clients[index].send_render(key.channel, None, packet)?,
                RenderTarget::History => packet_clients[index].send_render(key.channel, Some(key.view), packet)?,
            }
            Ok(Some(view))
        });
        let client = &mut packet_clients[index];
        let session = client.channels.get_mut(&key.channel).expect("due channel");
        match result {
            Ok(Some(view)) => {
                session.last_sent_generation = next_generation;
                if target == RenderTarget::Live {
                    session.live.in_flight_generation = Some(next_generation);
                    session.live.last_source_generation = latest_generation;
                    for packet_view in session.views.values_mut().filter(|v| !v.history) {
                        packet_view.view_state = view.clone();
                    }
                } else {
                    let packet_view = session.views.get_mut(&key.view).expect("due view");
                    packet_view.history = view.status == cleat_protocol::provider::ViewStatus::History;
                    packet_view.view_state = view;
                    packet_view.view_changed = false;
                    packet_view.credit.in_flight_generation = Some(next_generation);
                    packet_view.credit.last_source_generation = latest_generation;
                    packet_view.credit.next_capture = now + Duration::from_millis(34);
                }
            }
            Ok(None) => {
                let state = cleat_protocol::provider::ViewState {
                    status: cleat_protocol::provider::ViewStatus::Live,
                    notice: Some("History was cleared; returned to live".into()),
                };
                let packet_view = session.views.get_mut(&key.view).expect("due view");
                packet_view.history = false;
                packet_view.view_changed = false;
                packet_view.view_state = state.clone();
                client.send(DaemonMessage::ViewState { channel: key.channel, view: key.view, state })?;
            }
            Err(err) => {
                let state = cleat_protocol::provider::ViewState { status: cleat_protocol::provider::ViewStatus::Stale, notice: Some(err) };
                let views: Vec<u32> = if target == RenderTarget::Live {
                    session.live.next_capture = now + Duration::from_millis(250);
                    session.views.iter().filter(|(_, v)| !v.history).map(|(view, _)| *view).collect()
                } else {
                    session.views.get_mut(&key.view).expect("due view").credit.next_capture = now + Duration::from_millis(250);
                    vec![key.view]
                };
                for view in views {
                    let session = client.channels.get_mut(&key.channel).expect("due channel");
                    let packet_view = session.views.get_mut(&view).expect("due view");
                    if packet_view.view_state != state {
                        packet_view.view_state = state.clone();
                        client.send(DaemonMessage::ViewState { channel: key.channel, view, state: state.clone() })?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// A stream of frames that views follow: an attachment's live stream, a view's
/// own while it shows history, or a legacy channel's only one.
struct RenderStream<'a> {
    credit: &'a RenderCredit,
    view_changed: bool,
}

impl RenderStream<'_> {
    fn is_free(&self) -> bool {
        self.credit.in_flight_generation.is_none()
    }

    /// When to look again for a frame it is owed, if it is free and owed one.
    fn retry_at(self, latest_generation: u64) -> Option<Instant> {
        let owed = self.view_changed || self.credit.last_source_generation < latest_generation;
        let credit = self.credit;
        (owed && self.is_free()).then_some(credit.next_capture)
    }
}

impl PacketSessionChannel {
    fn streams(&self) -> impl Iterator<Item = RenderStream<'_>> {
        let live = (self.views_protocol && self.views.values().any(|view| !view.history))
            .then_some(RenderStream { credit: &self.live, view_changed: false });
        let own = self.views.values().filter(|view| !self.views_protocol || view.history);
        live.into_iter().chain(own.map(|view| RenderStream { credit: &view.credit, view_changed: view.view_changed }))
    }
}

fn attached_streams<'a>(session_id: &'a str, packet_clients: &'a [PacketClient]) -> impl Iterator<Item = RenderStream<'a>> {
    let channels = packet_clients.iter().flat_map(|client| client.channels.values());
    channels.filter(move |channel| channel.session_id == session_id).flat_map(PacketSessionChannel::streams)
}

fn route_packet_input_event(actor: &SessionActor, source: u128, event: TerminalInputEvent) -> Result<(), String> {
    match event {
        event @ (TerminalInputEvent::Text(_)
        | TerminalInputEvent::Paste(_)
        | TerminalInputEvent::RawBytes(_)
        | TerminalInputEvent::Key(_)) => actor.controller_input(source, event),
        TerminalInputEvent::Resize(event) => {
            actor.resize(event.cols, event.rows)?;
            if event.cell_width_px.is_finite()
                && event.cell_height_px.is_finite()
                && event.cell_width_px > 0.0
                && event.cell_height_px > 0.0
            {
                actor.set_cell_size(event.cell_width_px.round() as u32, event.cell_height_px.round() as u32)?;
            }
            Ok(())
        }
        TerminalInputEvent::Mouse(event) => match PointerEvent::from(event) {
            PointerEvent::Wheel(event) => actor.application_wheel(event).map(|_| ()),
            PointerEvent::Mouse(event) => actor.mouse(source, event).map(|_| ()),
        },

        TerminalInputEvent::Focus(_) => Ok(()),
    }
}

/// Flush failures mark the client dead rather than dropping it here:
/// removal happens in `service_packet_clients`, which also releases any
/// controller role the client held.
/// Large history frames can fill a Unix socket's send buffer. Sleeping a
/// whole servicing tick between each partial write adds latency to every
/// channel on that connection. Include ready, not-yet-encoded asset frames:
/// draining the byte buffer must not impose a 10ms sleep between image batches.
/// File offers awaiting acquisition replies are deliberately excluded.
fn wait_packet_output(clients: &[PacketClient]) {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;

        use nix::poll::{poll, PollFd, PollFlags};
        let mut pending: Vec<_> = clients
            .iter()
            .filter(|client| !client.dead && client.has_pending_output())
            .filter_map(|client| match &client.line {
                Line::Stream(line) => Some(PollFd::new(line.stream.as_fd(), PollFlags::POLLOUT)),
                Line::Joined(_) => None,
            })
            .collect();
        if !pending.is_empty() && poll(&mut pending, SESSION_DAEMON_SERVICING_TICK.as_millis() as u16).is_ok() {
            return;
        }
    }
    #[cfg(not(unix))]
    let _ = clients;
    thread::sleep(SESSION_DAEMON_SERVICING_TICK);
}

fn flush_packet_clients(packet_clients: &mut [PacketClient]) {
    for client in packet_clients {
        if client.dead {
            continue;
        }
        if !client.flush_pending_output().unwrap_or(false) {
            client.dead = true;
        }
    }
}

/// Bytes queued for a client socket, consumed from the front on partial
/// writes. A start cursor makes consumption O(1) instead of `Vec::drain`'s
/// per-write memmove of the whole backlog (issue #135). The consumed prefix
/// is compacted away once it outgrows the live remainder, so total memmove
/// work is bounded by total bytes queued (amortized O(1) per byte).
struct PendingOutput {
    buf: Vec<u8>,
    start: usize,
}

impl PendingOutput {
    fn new() -> Self {
        Self { buf: Vec::new(), start: 0 }
    }

    /// Bytes not yet written to the socket — the quantity capped by
    /// `MAX_PENDING_CLIENT_OUTPUT_BYTES`, exactly what `Vec::len` measured
    /// before the cursor existed.
    fn len(&self) -> usize {
        self.buf.len() - self.start
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn as_slice(&self) -> &[u8] {
        &self.buf[self.start..]
    }

    fn consume(&mut self, n: usize) {
        self.start += n;
        debug_assert!(self.start <= self.buf.len());
        if self.start >= self.buf.len() {
            self.buf.clear();
            self.start = 0;
        } else if self.start > self.len() {
            // The dead prefix outgrew the live remainder: one memmove that
            // touches fewer bytes than were consumed since the last
            // compaction keeps append targets (and memory) bounded.
            self.buf.copy_within(self.start.., 0);
            let remaining = self.buf.len() - self.start;
            self.buf.truncate(remaining);
            self.start = 0;
        }
    }
}

/// Frames append their wire encoding straight into the backlog through
/// `io::Write`, so enqueueing copies each payload exactly once — no
/// intermediate encode buffer.
impl Write for PendingOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
impl From<Vec<u8>> for PendingOutput {
    fn from(buf: Vec<u8>) -> Self {
        Self { buf, start: 0 }
    }
}

struct ActiveClient {
    _output_lease: Option<crate::output_admission::OutputLease>,
    stream: SessionStream,
    pending_output: PendingOutput,
    input_reader: ActiveClientReader,
    input_buffer: Vec<u8>,
    capabilities: vt::ClientCapabilities,
    identity: AttachmentIdentity,
    denial_reason: Option<RoleDenialReason>,
}

impl ActiveClient {
    fn new(stream: SessionStream, capabilities: vt::ClientCapabilities, identity: AttachmentIdentity) -> Result<Self, String> {
        let input_reader = ActiveClientReader::new(&stream)?;
        Ok(Self {
            stream,
            pending_output: PendingOutput::new(),
            input_reader,
            input_buffer: Vec::new(),
            capabilities,
            identity,
            denial_reason: None,
            _output_lease: None,
        })
    }

    fn drain_input_frames(&mut self, pending: &mut VecDeque<Frame>, timeout: Duration) -> Result<bool, std::io::Error> {
        let mut first_poll = true;
        loop {
            let chunk = if first_poll {
                first_poll = false;
                self.input_reader.poll_timeout(&mut self.stream, timeout)?
            } else {
                self.input_reader.poll(&mut self.stream)?
            };
            match chunk {
                Some(bytes) if bytes.is_empty() => return Ok(false),
                Some(bytes) => self.input_buffer.extend_from_slice(&bytes),
                None => break,
            }
        }

        while let Some(frame) = Frame::read_from_buffer(&mut self.input_buffer)? {
            pending.push_back(frame);
        }
        Ok(true)
    }

    fn enqueue_frame(&mut self, frame: &Frame) -> Result<(), String> {
        if self.pending_output.len().saturating_add(frame.encoded_len()) > MAX_PENDING_CLIENT_OUTPUT_BYTES {
            return Err(format!("client output backlog exceeded {} bytes", MAX_PENDING_CLIENT_OUTPUT_BYTES));
        }
        frame.write(&mut self.pending_output).map_err(|err| format!("buffer client frame: {err}"))
    }

    /// Frames a raw PTY output chunk straight into the backlog — header plus
    /// one payload copy, with no intermediate `Frame` allocation. This is the
    /// per-byte fan-out hot path (issue #135).
    fn enqueue_output(&mut self, payload: &[u8]) -> Result<(), String> {
        if self.pending_output.len().saturating_add(Frame::output_encoded_len(payload.len())) > MAX_PENDING_CLIENT_OUTPUT_BYTES {
            return Err(format!("client output backlog exceeded {} bytes", MAX_PENDING_CLIENT_OUTPUT_BYTES));
        }
        Frame::write_output(&mut self.pending_output, payload).map_err(|err| format!("buffer client frame: {err}"))
    }

    fn flush_pending_output(&mut self) -> Result<bool, String> {
        while !self.pending_output.is_empty() {
            match retry_interrupted(|| self.stream.write(self.pending_output.as_slice())) {
                Ok(0) => return Ok(false),
                Ok(n) => {
                    self.pending_output.consume(n);
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(err) if is_graceful_socket_shutdown(&err) => return Ok(false),
                Err(err) => return Err(format!("flush client output: {err}")),
            }
        }
        Ok(true)
    }
}

#[cfg(windows)]
struct ActiveClientReader {
    reader: crate::platform::ipc::OverlappedRead,
}

#[cfg(windows)]
impl ActiveClientReader {
    fn new(stream: &SessionStream) -> Result<Self, String> {
        let reader = crate::platform::ipc::OverlappedRead::new(stream, 64 * 1024)
            .map_err(|err| format!("create foreground client reader: {err}"))?;
        Ok(Self { reader })
    }

    fn poll(&mut self, _stream: &mut SessionStream) -> Result<Option<Vec<u8>>, std::io::Error> {
        self.reader.poll()
    }

    fn poll_timeout(&mut self, _stream: &mut SessionStream, timeout: Duration) -> Result<Option<Vec<u8>>, std::io::Error> {
        self.reader.poll_timeout(timeout)
    }
}

#[cfg(not(windows))]
struct ActiveClientReader;

#[cfg(not(windows))]
impl ActiveClientReader {
    fn new(_stream: &SessionStream) -> Result<Self, String> {
        Ok(Self)
    }

    fn poll(&mut self, stream: &mut SessionStream) -> Result<Option<Vec<u8>>, std::io::Error> {
        self.poll_timeout(stream, Duration::ZERO)
    }

    fn poll_timeout(&mut self, stream: &mut SessionStream, _timeout: Duration) -> Result<Option<Vec<u8>>, std::io::Error> {
        let mut buf = vec![0; 64 * 1024];
        match retry_interrupted(|| stream.read(&mut buf)) {
            Ok(0) => Ok(Some(Vec::new())),
            Ok(n) => {
                buf.truncate(n);
                Ok(Some(buf))
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(err) => Err(err),
        }
    }
}

fn retry_interrupted<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    loop {
        match operation() {
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

fn wait_for_socket(path: &Path) -> Result<(), String> {
    // Feature builds can spend several seconds loading the Ghostty VT library
    // and starting the daemon process under CI load before the socket is bound.
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if try_connect_session_stream(path).is_ok() {
            return Ok(());
        }
        deadline::remaining().map_err(|err| format!("wait for socket {}: {err}", path.display()))?;
        thread::sleep(Duration::from_millis(20));
    }
    Err(format!("timed out waiting for socket {}", path.display()))
}

/// Whether nothing listens at the daemon's address. Any other failure to
/// connect says nothing about it.
pub(crate) fn is_unavailable(err: &io::Error) -> bool {
    matches!(err.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused)
}

/// Whether something listens at an address, even if it no longer accepts.
pub(crate) fn listens(socket: &Path) -> bool {
    match try_connect_session_stream(socket) {
        Ok(_) => true,
        Err(err) => err.kind() == io::ErrorKind::TimedOut,
    }
}

/// Whether some process still serves the daemon, though not at its address.
pub(crate) fn has_process(layout: &RuntimeLayout) -> bool {
    layout.process_ids().into_iter().any(|pid| listens(&layout.process_socket_path(pid)))
        || !crate::numbered_layout::live(layout).is_empty()
}

/// Connect to a running daemon. If the newest process died while it was taking
/// over from others, they still have their sessions but nothing leads to them:
/// start another process to finish. A daemon without any is not started.
pub(crate) fn connect_daemon(layout: &RuntimeLayout) -> io::Result<SessionStream> {
    let layout = &crate::numbered_layout::current(layout);
    let socket = layout.socket_path();
    match try_connect_session_stream(&socket) {
        Err(err) if is_unavailable(&err) && crate::numbered_layout::before_import(layout).is_empty() && has_process(layout) => {
            ensure_daemon_started(layout).map_err(|err| {
                let kind = if deadline::has_expired() { io::ErrorKind::TimedOut } else { io::ErrorKind::Other };
                io::Error::new(kind, err)
            })?;
            try_connect_session_stream(&socket)
        }
        result => result,
    }
}

/// Reach the daemon, starting it if nothing answers at its address.
pub(crate) fn ensure_daemon_started(layout: &RuntimeLayout) -> Result<(), String> {
    match try_connect_session_stream(&layout.socket_path()) {
        Ok(_) => return Ok(()),
        // One is there, and does not accept: another would not help.
        Err(err) if err.kind() == io::ErrorKind::TimedOut => {
            return Err(RequestError::connecting(layout.socket_path().display(), &err).into());
        }
        Err(_) => {}
    }
    // Longer than the public socket's path, whatever number the process gets.
    validate_session_socket_path(&layout.process_socket_path(9_999_999))?;
    spawn_daemon_process(layout.root(), layout.daemon_name(), false)?;
    wait_for_socket(&layout.socket_path()).map_err(|err| match write_failure(&layout.daemon_dir()) {
        // What a daemon that could not start says reaches nobody.
        Some(cause) => format!("{err}: write in {}: {cause}", layout.daemon_dir().display()),
        None => err,
    })
}

/// Why nothing can be written in `directory`, such as a full disk, if so.
fn write_failure(directory: &Path) -> Option<io::Error> {
    let probe = directory.join(format!(".probe-{}", uuid::Uuid::new_v4()));
    let written = fs::write(&probe, [0; 4096]);
    let _ = fs::remove_file(probe);
    written.err()
}

fn http_error_message(response: http_uds::HttpResponse) -> String {
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&response.body) {
        if let Some(message) = value.get("error").and_then(|value| value.as_str()) {
            return message.to_string();
        }
    }
    format!("HTTP request returned {}", response.status)
}

#[cfg(test)]
mod tests {
    // An `expect` that waits on a recording is answered when it is discarded,
    // also when it waits from the start and recording goes on.
    #[cfg(unix)]
    #[test]
    fn a_pending_expect_ends_with_the_recording_it_waits_on() {
        use std::io::Read;
        let temp = tempfile::tempdir().unwrap();
        let layout = RuntimeLayout::new(temp.path().to_path_buf());
        let dir = layout.session_dir("alpha");
        std::fs::create_dir_all(&dir).unwrap();
        let session = SessionMetadata {
            id: "alpha".into(),
            vt_engine: cleat_protocol::vt::VtEngineKind::Passthrough,
            cwd: None,
            cmd: Some("sleep 30".into()),
            argv: None,
            tags: vec![],
            environment_policy: crate::runtime::ChildEnvironmentPolicy::Inherit,
            environment: vec![],
            record: true,
            initial_size: Default::default(),
            colors: Default::default(),
        };
        let runtime_dir = dir.clone();
        let actor = super::SessionActor::spawn(24, Arc::new(|| {}), move || {
            crate::session_runtime::SessionRuntime::spawn(
                runtime_dir,
                &session,
                Box::new(vt::passthrough::PassthroughVtEngine::new(80, 24)),
            )
        })
        .unwrap();
        let held = crate::cast_reader::bounds(&dir.join(crate::recording::CAST_FILE_NAME)).unwrap();
        let (stream, mut peer) = std::os::unix::net::UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut expects = vec![super::PendingExpect {
            stream,
            text: "never said".into(),
            since_offset: held.pin(0).unwrap(),
            last_checked_end: held.end,
            timeout_ms: 60000,
            registered_at: Instant::now(),
        }];
        super::service_pending_expects(&layout, "alpha", &actor, &mut expects).unwrap();
        assert_eq!(expects.len(), 1, "it waits while the recording is there");

        actor.discard_recording(true).unwrap();
        super::service_pending_expects(&layout, "alpha", &actor, &mut expects).unwrap();
        assert!(expects.is_empty());
        let mut response = String::new();
        peer.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 410") && response.contains("discarded"), "{response}");
    }

    // flotilla-org/flotilla#6052: the limit is on what a peer does not say, not
    // on how late this process comes to read it.
    #[cfg(unix)]
    #[test]
    fn a_request_that_waited_for_a_daemon_that_was_held_up_is_answered() {
        use std::io::Write;
        let late = Instant::now() + super::SESSION_HTTP_HANDSHAKE_DEADLINE * 2;
        let (stream, mut peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut handshake = super::PendingHttpHandshake::new(stream).unwrap();
        peer.write_all(b"GET / HTTP/1.1\r\n").unwrap();
        assert!(matches!(handshake.poll(Instant::now()), Ok(super::HttpHandshakePoll::Pending(true))));
        peer.write_all(b"Host: cleat\r\n\r\n").unwrap();
        assert!(matches!(handshake.poll(late), Ok(super::HttpHandshakePoll::Ready(_))));

        let (stream, mut peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut handshake = super::PendingHttpHandshake::new(stream).unwrap();
        peer.write_all(b"GET / HTTP/1.1\r\n").unwrap();
        assert_eq!(handshake.poll(late).err().unwrap().kind(), std::io::ErrorKind::TimedOut, "it has not said all");
    }

    // Once a registered selector's provider fails, reply immediately with a
    // structured error and remove it; unrelated waits remain pending.
    #[cfg(unix)]
    #[test]
    fn pending_selector_provider_failure_is_an_error() {
        use std::io::Read;
        let (stream, mut peer) = std::os::unix::net::UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut waits = vec![super::PendingWait {
            stream,
            conditions: vec![crate::protocol::WaitCondition::Select { select: "region".into() }],
            selectors: vec![terminal_screen::Selector::parse("region").unwrap()],
            screen_stable: None,
            timeout_ms: 60000,
            registered_at: Instant::now(),
        }];
        let (other, _other_peer) = std::os::unix::net::UnixStream::pair().unwrap();
        waits.push(super::PendingWait {
            stream: other,
            conditions: vec![crate::protocol::WaitCondition::OutputIdle { quiet_ms: 60000 }],
            selectors: vec![],
            screen_stable: None,
            timeout_ms: 60000,
            registered_at: Instant::now(),
        });
        super::fail_selector_waits(&mut waits, "provider unavailable");
        assert_eq!(waits.len(), 1);
        assert!(waits[0].selectors.is_empty());
        let mut response = String::new();
        peer.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 409"));
        let body: serde_json::Value = serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body["error"]["code"], "screen_query_failed");
        assert_eq!(body["error"]["message"], "provider unavailable");
    }

    use std::{
        cell::RefCell,
        collections::VecDeque,
        io::{self, Write},
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    use super::{
        apply_attach_state, attach_foreground, attach_init_capabilities, default_vt_engine, record_pty_output, session_socket_path,
        AttachCleanupGuard, PacketTerminalRenderer, ScreenStableFingerprint, ScreenStableState, TestReplayProbeVtEngine,
        SCREEN_STABLE_CHANGED_CELL_TOLERANCE,
    };
    use cleat_protocol::{
        protocol::AttachmentIdentity,
        provider::{TerminalCursor, TerminalRenderRow, TerminalRenderUpdate, TerminalRenderUpdateOp, TerminalRenderUpdateOpKind},
    };

    use crate::{
        http_uds::read_http_request_for_test,
        runtime::{RuntimeLayout, SessionMetadata, TerminalSize},
        vt::{self, VtEngine},
    };

    #[cfg(unix)]
    #[test]
    fn partial_term_delivery_retains_escalation_after_leader_exit() {
        use nix::{errno::Errno, sys::signal::Signal};

        use crate::platform::signals::{ProcessTree, TreeTermination};

        // 1 exits on TERM, 2 resists it, and 3 is inaccessible. No real
        // processes or privilege boundaries are needed for this regression.
        let live = RefCell::new(vec![1, 2, 3]);
        let deliveries = RefCell::new(Vec::new());
        let deliver = |pid, signal| {
            deliveries.borrow_mut().push((pid, signal));
            if pid == 3 {
                return Err(Errno::EPERM);
            }
            if pid == 1 || signal == Signal::SIGKILL {
                live.borrow_mut().retain(|&alive| alive != pid);
            }
            Ok(())
        };
        let now = Instant::now();
        let mut started = None;
        let mut pending = Vec::new();
        let result = super::begin_termination(
            "test-session",
            &mut started,
            &mut pending,
            || now,
            || {
                let tree = ProcessTree::test_snapshot(&[1, 2, 3]);
                let delivery = tree.signal_with(Signal::SIGTERM, |pid, _| live.borrow().contains(&pid), &deliver);
                Ok(TreeTermination { tree, delivery })
            },
        );
        assert!(result.as_ref().unwrap_err().contains("EPERM"));
        assert_eq!(*live.borrow(), vec![2, 3]);
        assert_eq!(deliveries.borrow().len(), 3, "delivery continues past EPERM");
        assert_eq!(pending.len(), 1, "partial TERM must retain escalation");
        assert_eq!(started, Some(result.clone()));
        assert_eq!(
            super::begin_termination(
                "test-session",
                &mut started,
                &mut pending,
                || now + Duration::from_secs(1),
                || panic!("retry must not recapture")
            ),
            result,
            "retry must not silently claim complete delivery"
        );
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].deadline, now + super::SESSION_TERMINATION_GRACE, "retry must not postpone escalation");
        assert!(pending[0].service(now, |_| panic!("must not kill before grace")).is_none());
        let escalation = pending.remove(0);
        // The leader/actor can already be gone; only the captured identities
        // and deadline are needed to kill the permitted survivor.
        let kill = escalation
            .service(now + super::SESSION_TERMINATION_GRACE, |tree| {
                tree.deliver_with(Signal::SIGKILL, |pid, _| live.borrow().contains(&pid), &deliver)
            })
            .unwrap();
        assert_eq!(kill.delivered, vec![2]);
        assert_eq!(kill.errors.len(), 1);
        assert!(kill.errors[0].contains("EPERM"));
        assert_eq!(escalation.session_id, "test-session");
        assert_eq!(*live.borrow(), vec![3], "inaccessible process is not reported dead");
        assert!(deliveries.borrow().contains(&(2, Signal::SIGKILL)));
        assert!(!deliveries.borrow().contains(&(1, Signal::SIGKILL)));
    }

    #[cfg(unix)]
    #[test]
    fn successful_term_and_disappearing_targets_schedule_once() {
        use nix::{errno::Errno, sys::signal::Signal};

        use crate::platform::signals::{ProcessTree, TreeTermination};

        let now = Instant::now();
        let mut started = None;
        let mut pending = Vec::new();
        super::begin_termination(
            "test-session",
            &mut started,
            &mut pending,
            || now,
            || {
                let tree = ProcessTree::test_snapshot(&[1, 2]);
                let delivery = tree.signal_with(
                    Signal::SIGTERM,
                    |_, _| true,
                    |pid, _| {
                        if pid == 2 {
                            Err(Errno::ESRCH)
                        } else {
                            Ok(())
                        }
                    },
                );
                Ok(TreeTermination { tree, delivery })
            },
        )
        .unwrap();
        super::begin_termination("test-session", &mut started, &mut pending, || now, || panic!("already started")).unwrap();
        assert_eq!(pending.len(), 1);
        let mut killed = Vec::new();
        pending[0]
            .service(now + super::SESSION_TERMINATION_GRACE, |tree| {
                tree.deliver_with(
                    Signal::SIGKILL,
                    |pid, _| pid == 1,
                    |pid, _| {
                        killed.push(pid);
                        Ok(())
                    },
                )
            })
            .unwrap();
        assert_eq!(killed, vec![1]);
    }

    #[cfg(unix)]
    #[test]
    fn termination_refusal_does_not_schedule_or_latch() {
        let mut started = None;
        let mut pending = Vec::new();
        let result = super::begin_termination("test-session", &mut started, &mut pending, Instant::now, || Err("ownership refused".into()));
        assert_eq!(result, Err("ownership refused".into()));
        assert!(started.is_none());
        assert!(pending.is_empty());
    }

    fn cached_row(row: u16, text: &str) -> TerminalRenderRow {
        TerminalRenderRow {
            row,
            col_count: 1,
            cells: vec![cleat_protocol::provider::TerminalRenderCell {
                graphemes: text.chars().map(u32::from).collect(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        }
    }

    fn cached_update(
        generation: u64,
        kind: TerminalRenderUpdateOpKind,
        rows: Vec<TerminalRenderRow>,
    ) -> cleat_protocol::image_delivery::RenderBundle {
        cleat_protocol::image_delivery::RenderBundle::live(
            TerminalRenderUpdate {
                render_generation: generation,
                cols: 1,
                rows: 3,
                ops: vec![TerminalRenderUpdateOp { kind, row_count: rows.len() as u16, col_count: 1, rows, ..Default::default() }],
                ..Default::default()
            },
            vec![],
        )
    }

    #[test]
    fn packet_cache_catches_up_each_client_without_cells_for_image_only_changes() {
        use TerminalRenderUpdateOpKind::{FullVisibleReplace, RowReplace};
        let mut cache = cleat_protocol::render_cache::PacketRenderCache::default();
        cache.store(cached_update(1, FullVisibleReplace, vec![cached_row(0, "a"), cached_row(1, "b"), cached_row(2, "c")]));
        cache.store(cached_update(2, RowReplace, vec![cached_row(0, "A")]));
        cache.store(cached_update(3, RowReplace, vec![cached_row(2, "C")]));
        let mut image_only = cached_update(4, RowReplace, vec![]);
        image_only.packet.update.image_resources.push(cleat_protocol::provider::TerminalImageResource {
            image_id: 42,
            generation: 4,
            ..Default::default()
        });
        cache.store(image_only);
        let slow = cache.since(1).unwrap().packet.update;
        assert_eq!(slow.ops.len(), 2);
        assert_eq!(slow.ops[0].rows[0], cached_row(0, "A"));
        assert_eq!(slow.ops[1].rows[0], cached_row(2, "C"));
        assert_eq!(cache.since(2).unwrap().packet.update.ops.len(), 1);
        let current = cache.since(3).unwrap().packet.update;
        assert!(current.ops.is_empty());
        assert_eq!(current.image_resources[0].image_id, 42);
        let initial = cache.since(0).unwrap().packet.update;
        assert_eq!(initial.ops[0].kind, FullVisibleReplace);
        assert_eq!(initial.ops[0].rows, vec![cached_row(0, "A"), cached_row(1, "b"), cached_row(2, "C")]);
    }

    #[test]
    fn packet_cache_materializes_overlapping_scrolls_and_resets_on_screen_change() {
        use TerminalRenderUpdateOpKind::{FullVisibleReplace, ScrollCopy};
        let mut cache = cleat_protocol::render_cache::PacketRenderCache::default();
        cache.store(cached_update(1, FullVisibleReplace, vec![cached_row(0, "a"), cached_row(1, "b"), cached_row(2, "c")]));
        let mut scroll = cached_update(2, ScrollCopy, vec![]);
        scroll.packet.update.ops[0].src_row = 0;
        scroll.packet.update.ops[0].dst_row = 1;
        scroll.packet.update.ops[0].row_count = 2;
        cache.store(scroll);
        let caught_up = cache.since(1).unwrap().packet.update;
        assert_eq!(caught_up.ops[0].rows[0], cached_row(1, "a"));
        assert_eq!(caught_up.ops[1].rows[0], cached_row(2, "b"));
        let mut other_screen = cached_update(3, FullVisibleReplace, vec![cached_row(0, "x"), cached_row(1, "y"), cached_row(2, "z")]);
        other_screen.packet.update.terminal_modes.active_alternate_screen = true;
        cache.store(other_screen);
        let caught_up = cache.since(2).unwrap().packet.update;
        assert_eq!(caught_up.ops[0].kind, FullVisibleReplace);
        assert_eq!(caught_up.ops[0].rows[0], cached_row(0, "x"));
    }

    // Ops arrive decoded from the wire: rows past the grid are skipped, and a
    // source row near u16::MAX neither overflows nor panics.
    #[test]
    fn packet_cache_skips_scroll_rows_outside_the_grid() {
        use TerminalRenderUpdateOpKind::{FullVisibleReplace, ScrollCopy};
        let mut cache = cleat_protocol::render_cache::PacketRenderCache::default();
        cache.store(cached_update(1, FullVisibleReplace, vec![cached_row(0, "a"), cached_row(1, "b"), cached_row(2, "c")]));
        let mut scroll = cached_update(2, ScrollCopy, vec![]);
        scroll.packet.update.ops[0].src_row = u16::MAX - 1;
        scroll.packet.update.ops[0].dst_row = 0;
        scroll.packet.update.ops[0].row_count = 4;
        cache.store(scroll);
        let caught_up = cache.since(1).unwrap().packet.update;
        assert!(caught_up.ops.is_empty(), "rows outside the grid were copied: {:?}", caught_up.ops);
    }

    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn packet_katzensteg_background_image_keeps_default_cells_transparent() {
        use cleat_protocol::image_delivery::CaptureImages;
        use cleat_protocol::provider::{DirtyState, TerminalStyleColorTag};

        use crate::vt::ghostty::GhosttyVtEngine;
        let mut source = GhosttyVtEngine::new(4, 2);
        source.set_cell_size(10, 20).unwrap();
        // Katzensteg places frames below non-default cell backgrounds.
        source.feed(b"\x1b_Ga=T,C=1,i=7,p=1,f=32,s=1,v=1,c=4,r=2,z=-1610612636;ESIz/w==\x1b\\\x1b[H \x1b[48;2;0;0;0m \x1b[44m \x1b[0m\x1b[2;1H\x1b[48;2;1;2;3m\x1b[K\x1b[0m").unwrap();
        let update = source.render_update(DirtyState::Full).unwrap();
        assert_eq!(update.ops[0].rows[0].cells[0].style.bg_color.tag, TerminalStyleColorTag::None);
        let images = CaptureImages::default()
            .capture(&update.image_resources, |id, generation, copy| source.with_image_resource_data(id, generation, copy))
            .unwrap();
        let mut renderer = PacketTerminalRenderer::new(4, 2);
        renderer.images.set_assets(images);
        let mut host = GhosttyVtEngine::new(4, 2);
        host.set_cell_size(10, 20).unwrap();
        let mut output = Vec::new();
        renderer.apply_and_render(&mut output, &update).unwrap();
        host.feed(&output).unwrap();
        let mut decoder = crate::attach_input::InputDecoder::new(0x1d);
        for action in decoder.feed(&host.drain_replies()) {
            if let crate::attach_input::Action::GraphicsReply(reply) = action {
                renderer.images.reply(&mut Vec::new(), &reply).unwrap();
            }
        }
        output.clear();
        renderer.repaint(&mut output).unwrap();
        host.feed(&output).unwrap();
        let displayed = host.render_update(DirtyState::Full).unwrap();
        assert_eq!(displayed.image_placements.len(), 1);
        assert_eq!(displayed.image_placements[0].z, -1610612636);
        assert_eq!(
            displayed.ops[0].rows[0].cells[0].style.bg_color.tag,
            TerminalStyleColorTag::None,
            "an explicit background hides Katzensteg's below-background image"
        );
        assert_eq!(
            displayed.ops[0].rows[0].cells[1].style.bg_color.tag,
            TerminalStyleColorTag::Rgb,
            "the application's explicit background must still occlude the image"
        );
        assert_eq!(displayed.ops[0].rows[0].cells[2].style.resolved_bg, update.ops[0].rows[0].cells[2].style.resolved_bg);
        for cell in &displayed.ops[0].rows[1].cells {
            assert_eq!(
                cell.style.resolved_bg,
                cleat_protocol::provider::TerminalRgb { r: 1, g: 2, b: 3 },
                "erased coloured cells must retain their background"
            );
        }
    }

    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn packet_images_round_trip_file_upload_replacement_and_pan_through_terminal_engine() {
        use cleat_protocol::image_delivery::CaptureImages;

        use crate::vt::{ghostty::GhosttyVtEngine, VtEngine};
        let mut source = GhosttyVtEngine::new(10, 10);
        source.set_cell_size(10, 20).unwrap();
        let mut host = GhosttyVtEngine::new(12, 12);
        host.set_cell_size(10, 20).unwrap();
        let mut capture = CaptureImages::default();
        let mut renderer = PacketTerminalRenderer::new(10, 10);
        renderer.set_viewport((8, 8));
        for value in [17, 29] {
            let pixels = vec![value; 10 * 10 * 4];
            source
                .feed(
                    format!("\x1b[H\x1b_Ga=T,C=1,i=7,p=1,f=32,s=10,v=10,c=10,r=10;{}\x1b\\", crate::kitty_output::base64(&pixels))
                        .as_bytes(),
                )
                .unwrap();
            let update = source.render_update(cleat_protocol::provider::DirtyState::Full).unwrap();
            assert_eq!(update.image_resources.len(), 1);
            let images = capture
                .capture(&update.image_resources, |id, generation, callback| source.with_image_resource_data(id, generation, callback))
                .unwrap();
            renderer.images.set_assets(images);
            let mut output = Vec::new();
            renderer.apply_and_render(&mut output, &update).unwrap();
            host.feed(&output).unwrap();
            let replies = host.drain_replies();
            let mut decoder = crate::attach_input::InputDecoder::new(0x1d);
            for action in decoder.feed(&replies) {
                if let crate::attach_input::Action::GraphicsReply(reply) = action {
                    renderer.images.reply(&mut Vec::new(), &reply).unwrap();
                } else {
                    panic!("unexpected reply {action:?}");
                }
            }
            output.clear();
            renderer.repaint(&mut output).unwrap();
            host.feed(&output).unwrap();
            let displayed = host.render_update(cleat_protocol::provider::DirtyState::Full).unwrap();
            assert_eq!(displayed.image_placements.len(), 1);
            let resource = &displayed.image_resources[0];
            let mut actual = Vec::new();
            assert!(host
                .with_image_resource_data(resource.image_id, resource.generation, &mut |data| {
                    actual.extend_from_slice(data);
                    true
                })
                .unwrap());
            assert_eq!(actual, pixels);
            renderer.geometry.pan(2, 2);
            output.clear();
            renderer.repaint(&mut output).unwrap();
            host.feed(&output).unwrap();
            let displayed = host.render_update(cleat_protocol::provider::DirtyState::Full).unwrap();
            assert_eq!(displayed.image_placements[0].source_x, 2);
            assert_eq!(displayed.image_placements[0].source_y, 2);
        }
        source.feed(b"\x1b_Ga=d,d=I,i=7;\x1b\\").unwrap();
        let update = source.render_update(cleat_protocol::provider::DirtyState::Full).unwrap();
        renderer.images.set_assets(vec![]);
        let mut output = Vec::new();
        renderer.apply_and_render(&mut output, &update).unwrap();
        host.feed(&output).unwrap();
        assert!(host.render_update(cleat_protocol::provider::DirtyState::Full).unwrap().image_placements.is_empty());
    }

    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn packet_image_replacement_keeps_previous_frame_until_upload_reply() {
        use cleat_protocol::image_delivery::CaptureImages;
        use cleat_protocol::provider::DirtyState;

        use crate::vt::ghostty::GhosttyVtEngine;
        let mut source = GhosttyVtEngine::new(4, 2);
        let mut host = GhosttyVtEngine::new(4, 2);
        source.set_cell_size(10, 20).unwrap();
        host.set_cell_size(10, 20).unwrap();
        let mut capture = CaptureImages::default();
        let mut renderer = PacketTerminalRenderer::new(4, 2);
        for (frame, id) in [7, 7, 8].into_iter().enumerate() {
            // Katzensteg transmits a fresh image, places it, then deletes the old one.
            source.feed(format!("\x1b[H\x1b_Ga=T,C=1,i={id},p=1,f=32,s=1,v=1,c=4,r=2,z=-1610612636;ESIz/w==\x1b\\").as_bytes()).unwrap();
            if id == 8 {
                source.feed(b"\x1b_Ga=d,d=I,i=7;\x1b\\").unwrap();
            }
            let update = source.render_update(DirtyState::Full).unwrap();
            let assets = capture
                .capture(&update.image_resources, |id, generation, copy| source.with_image_resource_data(id, generation, copy))
                .unwrap();
            renderer.images.set_assets(assets);
            let mut output = Vec::new();
            renderer.apply_and_render(&mut output, &update).unwrap();
            host.feed(&output).unwrap();
            if frame > 0 {
                assert_eq!(
                    host.render_update(DirtyState::Full).unwrap().image_placements.len(),
                    1,
                    "replacement upload must not expose a blank frame before its acknowledgement"
                );
            }
            let mut decoder = crate::attach_input::InputDecoder::new(0x1d);
            for action in decoder.feed(&host.drain_replies()) {
                if let crate::attach_input::Action::GraphicsReply(reply) = action {
                    renderer.images.reply(&mut Vec::new(), &reply).unwrap();
                }
            }
            output.clear();
            renderer.refresh_images(&mut output).unwrap();
            assert!(!output.windows(4).any(|bytes| bytes == b"\x1b[2K"), "image acknowledgement must not erase/repaint text rows");
            host.feed(&output).unwrap();
            let displayed = host.render_update(DirtyState::Full).unwrap();
            assert_eq!(displayed.image_placements.len(), 1);
            assert_eq!(displayed.image_resources.len(), 1, "retired frame must be released after replacement");
        }
    }

    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn packet_placeholder_cells_become_resolved_image_placements() {
        use cleat_protocol::image_delivery::CaptureImages;

        use crate::vt::{ghostty::GhosttyVtEngine, VtEngine};
        let mut source = GhosttyVtEngine::new(10, 10);
        source.set_cell_size(10, 20).unwrap();
        source.feed(b"\x1b_Ga=t,i=7,f=32,s=1,v=1;ESIz/w==\x1b\\\x1b_Ga=p,i=7,p=1,U=1,c=1,r=1;\x1b\\").unwrap();
        source.feed("\x1b[38;2;0;0;7m\u{10eeee}\u{0305}\u{0305}\x1b[0m".as_bytes()).unwrap();
        let update = source.render_update(cleat_protocol::provider::DirtyState::Full).unwrap();
        assert_eq!(update.image_placements.len(), 1);
        assert_ne!(update.image_placements[0].flags & cleat_protocol::provider::TERMINAL_IMAGE_PLACEMENT_VIRTUAL, 0);
        let images = CaptureImages::default()
            .capture(&update.image_resources, |id, generation, copy| source.with_image_resource_data(id, generation, copy))
            .unwrap();
        let mut renderer = PacketTerminalRenderer::new(10, 10);
        renderer.images.set_assets(images);
        let mut host = GhosttyVtEngine::new(10, 10);
        host.set_cell_size(10, 20).unwrap();
        let mut output = Vec::new();
        renderer.apply_and_render(&mut output, &update).unwrap();
        host.feed(&output).unwrap();
        let mut decoder = crate::attach_input::InputDecoder::new(0x1d);
        for reply in decoder.feed(&host.drain_replies()) {
            if let crate::attach_input::Action::GraphicsReply(reply) = reply {
                renderer.images.reply(&mut Vec::new(), &reply).unwrap();
            }
        }
        output.clear();
        renderer.repaint(&mut output).unwrap();
        host.feed(&output).unwrap();
        let actual = host.render_update(cleat_protocol::provider::DirtyState::Full).unwrap();
        assert_eq!(actual.image_placements.len(), 1);
        assert!(host.screen_grid().unwrap().cells.iter().all(|cell| !cell.graphemes.contains(&0x10eeee)));
    }

    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn packet_render_preserves_unchanged_background_during_repaint() {
        use crate::vt::ghostty::GhosttyVtEngine;
        let mut source = GhosttyVtEngine::new(8, 2);
        source.feed(b"\x1b[48;2;17;23;29m\x1b[2J\x1b[2;1H*").unwrap();
        let mut renderer = PacketTerminalRenderer::new(8, 2);
        let mut host = GhosttyVtEngine::new(8, 2);
        let initial = source.render_update(cleat_protocol::provider::DirtyState::Full).unwrap();
        let mut output = Vec::new();
        renderer.apply_and_render(&mut output, &initial).unwrap();
        host.feed(&output).unwrap();
        let expected = host.screen_grid().unwrap().cells[..8].to_vec();

        source.feed(b"\x1b[2;1H+").unwrap();
        let update = source.render_update(cleat_protocol::provider::DirtyState::Full).unwrap();
        output.clear();
        renderer.apply_and_render(&mut output, &update).unwrap();
        // An outer console may not preserve synchronized-output boundaries.
        // Observe every prefix: repainting must not erase this unchanged row
        // to the host's default background, even temporarily.
        let output = String::from_utf8(output).unwrap().replace("\x1b[?2026h", "").replace("\x1b[?2026l", "");
        for (offset, byte) in output.bytes().enumerate() {
            host.feed(&[byte]).unwrap();
            assert_eq!(host.screen_grid().unwrap().cells[..8], expected, "unchanged row flashed at output byte {offset}");
        }
        assert_eq!(host.screen_grid().unwrap().cells[8].graphemes, vec!['+' as u32]);
    }

    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn packet_repaint_keeps_outer_cursor_visible_across_transport_chunks() {
        use cleat_protocol::provider::DirtyState;

        use crate::{
            host::presentation::{publish_from_engine, PresentationGate},
            vt::ghostty::GhosttyVtEngine,
        };
        // The outer session (e.g. Wheelhouse running `ssh … cleat attach`)
        // publishes through the same gate as any hosted session.
        let mut source = GhosttyVtEngine::new(20, 3);
        let mut host = GhosttyVtEngine::new(20, 3);
        let mut gate = PresentationGate::default();
        let mut renderer = PacketTerminalRenderer::new(20, 3);
        source.feed(b"prompt> \x1b[?25h").unwrap();
        let mut bytes = Vec::new();
        renderer.apply_and_render(&mut bytes, &source.render_update(DirtyState::Full).unwrap()).unwrap();
        host.feed(&bytes).unwrap();
        assert!(publish_from_engine(&mut gate, &mut host, DirtyState::Full).unwrap().cursor.visible);
        // The source only echoes a character: it never requests cursor hiding.
        source.feed(b"a").unwrap();
        let update = source.render_update(DirtyState::Partial).unwrap();
        assert!(update.cursor.visible);
        bytes.clear();
        renderer.apply_and_render(&mut bytes, &update).unwrap();
        // Any transport may split the repaint; split right after the hide.
        let split = b"\x1b[?2026h\x1b[?25l".len();
        assert_eq!(&bytes[..split], b"\x1b[?2026h\x1b[?25l");
        host.feed(&bytes[..split]).unwrap();
        let intermediate = publish_from_engine(&mut gate, &mut host, DirtyState::Partial);
        host.feed(&bytes[split..]).unwrap();
        let completed = publish_from_engine(&mut gate, &mut host, DirtyState::Partial).expect("the batch ended");
        assert!(completed.cursor.visible);
        assert!(intermediate.is_none(), "attach repaint exposed a hidden cursor although source cursor stayed visible");
        assert!(host.screen_text().unwrap().contains("prompt> a"));
    }

    #[test]
    fn packet_render_batches_repaint_with_cursor_hidden() {
        let mut renderer = PacketTerminalRenderer::new(2, 2);
        let update = TerminalRenderUpdate {
            cols: 2,
            rows: 2,
            cursor: TerminalCursor { col: 1, row: 1, visible: true, ..TerminalCursor::default() },
            ..TerminalRenderUpdate::default()
        };
        let mut output = Vec::new();

        renderer.apply_and_render(&mut output, &update).expect("render packet update");

        assert!(output.starts_with(b"\x1b[?2026h\x1b[?25l"), "repaint must start atomically with the cursor hidden: {output:?}");
        assert!(
            output.ends_with(b"\x1b[?25h\x1b[?7h\x1b[?2026l"),
            "cursor restoration must remain inside the synchronized batch: {output:?}"
        );
        let cursor_restore = output.windows(b"\x1b[?25h".len()).position(|bytes| bytes == b"\x1b[?25h").expect("cursor restore");
        let last_row_repaint = output.windows(b"\x1b[2;1H".len()).position(|bytes| bytes == b"\x1b[2;1H").expect("last row repaint");
        assert!(cursor_restore > last_row_repaint, "cursor must stay hidden throughout synthesized row movement");
    }

    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn packet_render_clears_old_content_outside_shrunken_grid() {
        use crate::vt::ghostty::GhosttyVtEngine;
        let mut source = GhosttyVtEngine::new(4, 3);
        source.feed(b"\x1b[1;1HXXXX\x1b[2;1HXXXX\x1b[3;1HXXXX").unwrap();
        let mut renderer = PacketTerminalRenderer::new(4, 3);
        renderer.set_viewport((4, 3));
        let mut host = GhosttyVtEngine::new(4, 3);
        let mut output = Vec::new();
        renderer.apply_and_render(&mut output, &source.render_update(cleat_protocol::provider::DirtyState::Full).unwrap()).unwrap();
        host.feed(&output).unwrap();

        let mut source = GhosttyVtEngine::new(2, 1);
        source.feed(b"OK").unwrap();
        output.clear();
        renderer.apply_and_render(&mut output, &source.render_update(cleat_protocol::provider::DirtyState::Full).unwrap()).unwrap();
        host.feed(&output).unwrap();
        let grid = host.screen_grid().unwrap();
        assert_eq!(grid.cells[0].graphemes, vec!['O' as u32]);
        assert_eq!(grid.cells[1].graphemes, vec!['K' as u32]);
        assert!(grid.cells[2..].iter().all(|cell| cell.graphemes.iter().all(|c| *c == 0 || *c == 32)));
    }

    #[test]
    fn packet_render_clips_smaller_watcher_and_hides_offscreen_cursor() {
        use cleat_protocol::provider::{TerminalCellWidth, TerminalRenderCell};
        let mut renderer = PacketTerminalRenderer::new(4, 2);
        renderer.set_viewport((2, 1));
        let mut wide = TerminalRenderCell { graphemes: vec!['界' as u32], ..Default::default() };
        wide.style.width = TerminalCellWidth::Wide;
        let update = TerminalRenderUpdate {
            cols: 4,
            rows: 2,
            cursor: TerminalCursor { col: 3, row: 1, visible: true, ..Default::default() },
            ops: vec![TerminalRenderUpdateOp {
                kind: TerminalRenderUpdateOpKind::FullVisibleReplace,
                rows: vec![
                    TerminalRenderRow {
                        row: 0,
                        cells: vec![TerminalRenderCell { graphemes: vec!['A' as u32], ..Default::default() }, wide].into(),
                        ..Default::default()
                    },
                    TerminalRenderRow {
                        row: 1,
                        cells: vec![TerminalRenderCell { graphemes: vec!['Z' as u32], ..Default::default() }].into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut output = Vec::new();
        renderer.apply_and_render(&mut output, &update).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains('A'));
        assert!(!output.contains('界'));
        assert!(!output.contains('Z'));
        assert!(!output.contains("\x1b[2;1H"));
        assert!(!output.contains("\x1b[?25h"));
    }

    #[test]
    fn attachment_chrome_clamps_pan_and_maps_mouse_after_visibility_and_role_changes() {
        use cleat_protocol::{
            packet::{ChannelRole, RoleState},
            provider::{TerminalModifiers, TerminalMouseButtons, TerminalMouseEvent, TerminalMouseEventKind},
        };
        let mut chrome = super::AttachChrome {
            status: None,
            status_enabled: false,
            status_dirty: true,
            status_active: false,
            status_emitter: Default::default(),
            session_name: "whatever3".to_owned(),
            nested_in: None,
            renderer: PacketTerminalRenderer::new(120, 40),
            panning: false,
            visible: false,
            hidden: false,
            role: RoleState {
                clipboard_writes: false,
                role: ChannelRole::Controller,
                controller: None,
                denial_reason: None,
                participants: vec![],
                exclusive: None,
                fixed_size: Some(cleat_protocol::packet::Resize { cols: 120, rows: 40 }),
                size_vote: Default::default(),
                limited: false,
            },
            view: Default::default(),
            hint: None,
        };
        let update = TerminalRenderUpdate { cols: 120, rows: 40, ..Default::default() };
        chrome.paint_at_size(&mut Vec::new(), Some(&update), (80, 24)).unwrap();
        assert!(chrome.visible, "a clipped solo fixed-size driver needs indicators");
        chrome.renderer.geometry.pan(100, 100);
        assert_eq!((chrome.renderer.geometry.x, chrome.renderer.geometry.y), (40, 17));
        let mouse = |kind, col, row| TerminalMouseEvent {
            kind,
            cell_col: col,
            cell_row: row,
            x_px: 0.5,
            y_px: 0.5,
            button: None,
            buttons: TerminalMouseButtons::empty(),
            modifiers: TerminalModifiers::empty(),
            wheel_delta_x: 0.0,
            wheel_delta_y: 0.0,
        };
        for kind in
            [TerminalMouseEventKind::Press, TerminalMouseEventKind::Release, TerminalMouseEventKind::Move, TerminalMouseEventKind::Wheel]
        {
            assert_eq!(chrome.translate_mouse(mouse(kind, 1, 23), 24).is_none(), kind != TerminalMouseEventKind::Release);
            let mapped = chrome.translate_mouse(mouse(kind, 1, 2), 24).unwrap();
            assert_eq!((mapped.cell_col, mapped.cell_row), (41, 19));
            assert_eq!((mapped.x_px, mapped.y_px), (41.5, 19.5));
        }
        chrome.visible = false;
        chrome.hidden = true;
        chrome.hint = Some(("hidden hint".into(), Instant::now()));
        let mut output = Vec::new();
        chrome.paint_at_size(&mut output, None, (80, 24)).unwrap();
        assert!(!String::from_utf8(output).unwrap().contains("hidden hint"));
        assert_eq!((chrome.renderer.geometry.x, chrome.renderer.geometry.y), (40, 16));
        assert_eq!(chrome.translate_mouse(mouse(TerminalMouseEventKind::Press, 79, 23), 24).unwrap().cell_row, 39);
        chrome.role.role = ChannelRole::Watcher;
        chrome.paint_at_size(&mut Vec::new(), None, (130, 50)).unwrap();
        assert_eq!((chrome.renderer.geometry.x, chrome.renderer.geometry.y), (0, 0));
        assert!(chrome.translate_mouse(mouse(TerminalMouseEventKind::Press, 120, 0), 50).is_none());
        assert_eq!(chrome.translate_mouse(mouse(TerminalMouseEventKind::Release, 0, 40), 50).unwrap().cell_row, 39);
        chrome.renderer.mouse_cell_size = (10, 20);
        let mut precise = mouse(TerminalMouseEventKind::Press, 1, 2);
        precise.x_px = 1.25;
        precise.y_px = 2.75;
        let mapped = chrome.translate_mouse(precise, 50).unwrap();
        assert_eq!((mapped.x_px, mapped.y_px), (12.5, 55.0));
    }

    #[test]
    fn packet_render_pan_uses_cached_rows_and_translates_dirty_rows_and_cursor() {
        use cleat_protocol::provider::{TerminalRenderCell, TerminalViewportKind};
        // The same crop applies to live, alternate-screen and retained history rows.
        for kind in [TerminalViewportKind::LiveNormal, TerminalViewportKind::LiveAlternate, TerminalViewportKind::NormalScrollback] {
            let mut renderer = PacketTerminalRenderer::new(4, 3);
            renderer.set_viewport((2, 1));
            let update = TerminalRenderUpdate {
                cols: 4,
                rows: 3,
                viewport_kind: kind,
                cursor: TerminalCursor { col: 3, row: 2, visible: true, ..Default::default() },
                ops: vec![TerminalRenderUpdateOp {
                    kind: TerminalRenderUpdateOpKind::FullVisibleReplace,
                    rows: vec![TerminalRenderRow {
                        row: 2,
                        cells: "ABCD".chars().map(|c| TerminalRenderCell { graphemes: vec![c as u32], ..Default::default() }).collect(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            };
            renderer.apply_and_render(&mut Vec::new(), &update).unwrap();
            renderer.geometry.pan(2, 2);
            let mut output = Vec::new();
            renderer.repaint(&mut output).unwrap();
            let output = String::from_utf8(output).unwrap();
            assert!(output.contains("mC") && output.contains("mD"), "{output:?}");
            assert!(output.contains("\x1b[1;2H"));
            assert!(output.contains("\x1b[?25h"));
            assert_eq!((renderer.geometry.x, renderer.geometry.y), (2, 2));

            let mut changed = update.clone();
            changed.ops[0].kind = TerminalRenderUpdateOpKind::RowReplace;
            changed.ops[0].rows[0].cells[2].graphemes = vec!['Z' as u32];
            let mut output = Vec::new();
            renderer.apply_and_render(&mut output, &changed).unwrap();
            let output = String::from_utf8(output).unwrap();
            assert!(output.contains("\x1b[1;1H\x1b[0m"));
            assert!(output.contains("mZ"));
            assert!(!output.contains("\x1b[3;1H"));
            assert_eq!((renderer.geometry.x, renderer.geometry.y), (2, 2));
        }
    }

    #[test]
    fn packet_render_blanks_wide_characters_cut_at_either_edge() {
        use cleat_protocol::provider::{TerminalCellWidth, TerminalRenderCell};
        let mut wide = TerminalRenderCell { graphemes: vec!['界' as u32], ..Default::default() };
        wide.style.width = TerminalCellWidth::Wide;
        let mut tail = TerminalRenderCell::default();
        tail.style.width = TerminalCellWidth::SpacerTail;
        let mut renderer = PacketTerminalRenderer::new(5, 1);
        renderer.set_viewport((3, 1));
        let update = TerminalRenderUpdate {
            cols: 5,
            rows: 1,
            ops: vec![TerminalRenderUpdateOp {
                kind: TerminalRenderUpdateOpKind::FullVisibleReplace,
                rows: vec![TerminalRenderRow {
                    row: 0,
                    cells: vec![
                        wide.clone(),
                        tail.clone(),
                        TerminalRenderCell { graphemes: vec!['X' as u32], ..Default::default() },
                        wide,
                        tail,
                    ]
                    .into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        renderer.apply_and_render(&mut Vec::new(), &update).unwrap();
        renderer.geometry.pan(1, 0);
        let mut output = Vec::new();
        renderer.repaint(&mut output).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("\x1b[1;1H\x1b[0m") && output.contains("mX"), "{output:?}");
        assert!(!output.contains('界'));
        #[cfg(feature = "ghostty-vt")]
        {
            let mut host = crate::vt::ghostty::GhosttyVtEngine::new(3, 1);
            host.feed(b"old").unwrap();
            host.feed(output.as_bytes()).unwrap();
            let grid = host.screen_grid().unwrap();
            assert_eq!(grid.cells.iter().map(|c| c.graphemes.clone()).collect::<Vec<_>>(), vec![vec![32], vec!['X' as u32], vec![32]]);
        }
    }

    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn packet_render_prompt_stays_inside_shared_grid_border() {
        use crate::vt::{ghostty::GhosttyVtEngine, VtEngine};
        for (cols, prompt) in
            [(4, "☁️☁️r@"), (73, "~/dev/cleat on 🌱 main [⇡] via 🦀 v1.98.0 on ☁️  (eu-west-2) on ☁️  robert@changedirection.org")]
        {
            let mut source = GhosttyVtEngine::new(cols, 4);
            source.feed(prompt.as_bytes()).unwrap();
            let update = source.render_update(cleat_protocol::provider::DirtyState::Full).unwrap();
            let host_cols = cols + 17;
            let mut renderer = PacketTerminalRenderer::new(cols, 4);
            renderer.set_viewport((host_cols, 6));
            renderer.bounds = true;
            let mut output = Vec::new();
            renderer.apply_and_render(&mut output, &update).unwrap();
            let mut host = GhosttyVtEngine::new(host_cols, 6);
            host.feed(b"\x1b[?2027h").unwrap();
            host.feed(&output).unwrap();
            let grid = host.screen_grid().unwrap();
            let cloud_count = grid.cells.iter().filter(|cell| cell.graphemes.contains(&0x2601)).count();
            assert_eq!(cloud_count, 2, "both cloud glyphs must survive rendering");
            let expected = source.screen_grid().unwrap();
            for row in 0..4usize {
                for col in 0..usize::from(cols) {
                    let expected_cell = &expected.cells[row * usize::from(cols) + col];
                    if expected_cell.graphemes.iter().any(|c| (33..127).contains(c)) {
                        assert_eq!(
                            grid.cells[row * usize::from(host_cols) + col].graphemes,
                            expected_cell.graphemes,
                            "ASCII shifted at ({col}, {row})"
                        );
                    }
                }
                for col in usize::from(cols + 1)..usize::from(host_cols) {
                    let cell = &grid.cells[row * usize::from(host_cols) + col];
                    assert!(
                        cell.graphemes.iter().all(|c| *c == 0 || *c == 32),
                        "text escaped the border at ({col}, {row}): {:?}",
                        cell.graphemes
                    );
                }
            }
        }
    }

    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn packet_render_wider_host_grapheme_at_bottom_right_does_not_scroll() {
        use crate::vt::{ghostty::GhosttyVtEngine, VtEngine};
        let mut source = GhosttyVtEngine::new(4, 2);
        source.feed(b"\x1b[?2027l").unwrap();
        source.feed("safe\r\nabc☁️".as_bytes()).unwrap();
        let update = source.render_update(cleat_protocol::provider::DirtyState::Full).unwrap();
        let mut renderer = PacketTerminalRenderer::new(4, 2);
        let mut output = Vec::new();
        renderer.apply_and_render(&mut output, &update).unwrap();
        let mut host = GhosttyVtEngine::new(4, 2);
        host.feed(b"\x1b[?2027h").unwrap();
        host.feed(&output).unwrap();
        assert_eq!(host.screen_grid().unwrap().row_text(0), "safe");
    }

    #[test]
    fn packet_render_ascii_runs_keep_unicode_position_boundaries() {
        use cleat_protocol::provider::{TerminalCellWidth, TerminalRenderCell};
        // Include empty blanks, style changes, combining marks, wide cells,
        // and a narrow cell containing multiple ASCII codepoints.
        let mut cells = ["A", "B", "", "☁️", "C", "D", "e\u{301}", "E", "F", "界", "", "G", "H", "ij", "K"]
            .into_iter()
            .map(|text| TerminalRenderCell { graphemes: text.chars().map(u32::from).collect(), ..Default::default() })
            .collect::<Vec<_>>();
        cells[1].style.resolved_fg.r = 127;
        cells[9].style.width = TerminalCellWidth::Wide;
        cells[10].style.width = TerminalCellWidth::SpacerTail;
        let update = TerminalRenderUpdate {
            cols: cells.len() as u16,
            rows: 1,
            ops: vec![TerminalRenderUpdateOp {
                kind: TerminalRenderUpdateOpKind::RowReplace,
                rows: vec![TerminalRenderRow { row: 0, cells: cells.into(), ..Default::default() }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut output = Vec::new();
        PacketTerminalRenderer::new(update.cols, 1).apply_and_render(&mut output, &update).unwrap();
        let output = String::from_utf8(output).unwrap();
        for col in [1, 4, 5, 7, 8, 10, 12, 14, 15] {
            assert!(output.contains(&format!("\x1b[1;{col}H")), "missing position at {col}: {output:?}");
        }
        for col in [2, 3, 6, 9, 11, 13] {
            assert!(!output.contains(&format!("\x1b[1;{col}H")), "unnecessary position at {col}: {output:?}");
        }
    }

    #[test]
    fn packet_renderer_relays_links_without_leaking_or_injecting_controls() {
        use super::render_packet_cell;
        let mut cell = cleat_protocol::provider::TerminalRenderCell { graphemes: vec!['L' as u32], ..Default::default() };
        cell.style.hyperlink_uri = b"https://example.com/actual".to_vec();
        let mut output = Vec::new();
        render_packet_cell(&mut output, &cell).unwrap();
        assert!(output.ends_with(b"\x1b]8;;https://example.com/actual\x1b\\L\x1b]8;;\x1b\\"));
        for uri in [b"https://bad/\x1b]52;;evil".as_slice(), b"https://bad/\x07", b"https://bad/\n", b"\xff"] {
            cell.style.hyperlink_uri = uri.to_vec();
            output.clear();
            render_packet_cell(&mut output, &cell).unwrap();
            assert!(!output.windows(4).any(|bytes| bytes == b"\x1b]8;"));
            assert!(output.ends_with(b"L"));
        }
    }

    #[cfg(feature = "ghostty-vt")]
    #[test]
    fn packet_renderer_round_trips_link_frames_through_nested_terminal() {
        use cleat_protocol::provider::DirtyState;

        use crate::vt::{ghostty::GhosttyVtEngine, VtEngine};
        let mut inner = GhosttyVtEngine::new(8, 2);
        inner.feed(b"\x1b]8;;https://actual.test\x1b\\label\x1b]8;;\x1b\\").unwrap();
        let mut renderer = PacketTerminalRenderer::new(8, 2);
        let mut output = Vec::new();
        renderer.apply_and_render(&mut output, &inner.render_update(DirtyState::Full).unwrap()).unwrap();
        let mut outer = GhosttyVtEngine::new(8, 2);
        outer.feed(&output).unwrap();
        let update = outer.render_update(DirtyState::Full).unwrap();
        assert_eq!(update.ops[0].rows[0].cells[0].style.hyperlink_uri, b"https://actual.test");
        assert!(update.ops[0].rows[0].cells[5].style.hyperlink_uri.is_empty());
        inner.feed(b"\r\x1b[2Kplain").unwrap();
        output.clear();
        renderer.apply_and_render(&mut output, &inner.render_update(DirtyState::Partial).unwrap()).unwrap();
        outer.feed(&output).unwrap();
        let update = outer.render_update(DirtyState::Full).unwrap();
        assert!(update.ops[0].rows[0].cells[0].style.hyperlink_uri.is_empty());
    }

    #[test]
    fn packet_render_bounds_use_only_spare_cells_and_can_be_hidden() {
        let mut renderer = PacketTerminalRenderer::new(2, 1);
        renderer.bounds = true;
        renderer.set_viewport((3, 2));
        let update = TerminalRenderUpdate { cols: 2, rows: 1, ..Default::default() };
        let mut output = Vec::new();
        renderer.apply_and_render(&mut output, &update).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("\x1b[1;3H│"));
        assert!(output.contains("\x1b[2;1H──┘"));
        renderer.bounds = false;
        let mut output = Vec::new();
        renderer.repaint(&mut output).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("\x1b[2;1H\x1b[0m\x1b[K"));
        assert!(!output.contains(['│', '─', '┘']));
        renderer.bounds = true;
        renderer.set_viewport((2, 1));
        let mut output = Vec::new();
        renderer.repaint(&mut output).unwrap();
        assert!(!String::from_utf8(output).unwrap().contains(['│', '─', '┘']));
    }

    #[test]
    fn packet_render_repaints_only_replaced_rows() {
        let mut renderer = PacketTerminalRenderer::new(8, 4);
        let initial = TerminalRenderUpdate { cols: 8, rows: 4, ..TerminalRenderUpdate::default() };
        let mut initial_output = Vec::new();
        renderer.apply_and_render(&mut initial_output, &initial).expect("render initial packet update");

        let update = TerminalRenderUpdate {
            cols: 8,
            rows: 4,
            ops: vec![TerminalRenderUpdateOp {
                kind: TerminalRenderUpdateOpKind::RowReplace,
                rows: vec![TerminalRenderRow { row: 2, ..TerminalRenderRow::default() }],
                ..TerminalRenderUpdateOp::default()
            }],
            ..TerminalRenderUpdate::default()
        };
        let mut output = Vec::new();
        renderer.apply_and_render(&mut output, &update).expect("render dirty packet row");

        assert_eq!(output.windows(b";1H\x1b[0m".len()).filter(|bytes| *bytes == b";1H\x1b[0m").count(), 1, "{output:?}");
        assert!(output.windows(b"\x1b[3;1H".len()).any(|bytes| bytes == b"\x1b[3;1H"), "{output:?}");
        assert!(output.len() < initial_output.len() / 2, "single-row output should be proportional to one row");
    }

    #[test]
    fn packet_render_repaints_only_scroll_copy_destinations() {
        let mut renderer = PacketTerminalRenderer::new(2, 4);
        let base = TerminalRenderUpdate { cols: 2, rows: 4, ..TerminalRenderUpdate::default() };
        renderer.apply_and_render(&mut Vec::new(), &base).expect("render initial frame");
        let update = TerminalRenderUpdate {
            ops: vec![TerminalRenderUpdateOp {
                kind: TerminalRenderUpdateOpKind::ScrollCopy,
                src_row: 0,
                dst_row: 1,
                row_count: 2,
                ..TerminalRenderUpdateOp::default()
            }],
            ..base
        };
        let mut output = Vec::new();
        renderer.apply_and_render(&mut output, &update).expect("render scroll copy");

        assert_eq!(output.windows(b";1H\x1b[0m".len()).filter(|bytes| *bytes == b";1H\x1b[0m").count(), 2, "{output:?}");
        assert!(output.windows(b"\x1b[2;1H".len()).any(|bytes| bytes == b"\x1b[2;1H"), "{output:?}");
        assert!(output.windows(b"\x1b[3;1H".len()).any(|bytes| bytes == b"\x1b[3;1H"), "{output:?}");
    }

    #[test]
    fn packet_render_mode_changes_only_repaint_when_switching_screens() {
        use cleat_protocol::vt::{MouseReportFormat, MouseTrackingMode, TerminalModeState};

        let default = TerminalModeState::default();
        let cases = [
            TerminalModeState { active_alternate_screen: true, ..default },
            TerminalModeState { application_cursor_keys: true, ..default },
            TerminalModeState { alternate_scroll: true, ..default },
            TerminalModeState { mouse_tracking: true, ..default },
            TerminalModeState { mouse_tracking_mode: MouseTrackingMode::X10, ..default },
            TerminalModeState { mouse_tracking_mode: MouseTrackingMode::Normal, ..default },
            TerminalModeState { mouse_tracking_mode: MouseTrackingMode::Button, ..default },
            TerminalModeState { mouse_tracking_mode: MouseTrackingMode::Any, ..default },
            TerminalModeState { mouse_report_format: MouseReportFormat::Sgr, ..default },
            TerminalModeState { mouse_report_format: MouseReportFormat::SgrPixels, ..default },
            TerminalModeState { mouse_sgr: true, ..default },
            TerminalModeState { mouse_sgr_pixels: true, ..default },
        ];
        for changed in cases {
            let mut renderer = PacketTerminalRenderer::new(2, 3);
            let mut update = TerminalRenderUpdate { cols: 2, rows: 3, ..Default::default() };
            renderer.apply_and_render(&mut Vec::new(), &update).unwrap();
            // Exercise both setting and resetting each field, with and without
            // a concurrent row replacement. Input modes must preserve dirty rows.
            for replace_row in [false, true] {
                update.ops = if replace_row {
                    vec![TerminalRenderUpdateOp {
                        kind: TerminalRenderUpdateOpKind::RowReplace,
                        rows: vec![TerminalRenderRow { row: 1, ..Default::default() }],
                        ..Default::default()
                    }]
                } else {
                    vec![]
                };
                for current in [changed, default] {
                    update.terminal_modes = current;
                    let mut output = Vec::new();
                    renderer.apply_and_render(&mut output, &update).unwrap();
                    let painted_rows = output.windows(b";1H\x1b[0m".len()).filter(|bytes| *bytes == b";1H\x1b[0m").count();
                    let expected = if changed.active_alternate_screen { 3 } else { usize::from(replace_row) };
                    assert_eq!(painted_rows, expected, "mode {changed:?} -> {current:?}, replace_row={replace_row}");
                    assert_eq!(renderer.terminal_modes, current, "mode state must still advance");
                    if changed.active_alternate_screen || changed.application_cursor_keys {
                        let mode = if changed.active_alternate_screen { 1049 } else { 1 };
                        let suffix = if current == default { 'l' } else { 'h' };
                        assert!(String::from_utf8_lossy(&output).contains(&format!("\x1b[?{mode}{suffix}")));
                    }
                }
            }
        }
    }

    #[test]
    fn packet_render_repaints_every_row_for_full_repaint_triggers() {
        fn painted_rows(output: &[u8]) -> usize {
            output.windows(b";1H\x1b[0m".len()).filter(|bytes| *bytes == b";1H\x1b[0m").count()
        }

        let base = TerminalRenderUpdate { cols: 2, rows: 2, ..TerminalRenderUpdate::default() };

        let mut resized_renderer = PacketTerminalRenderer::new(1, 1);
        let mut resized_output = Vec::new();
        resized_renderer.apply_and_render(&mut resized_output, &base).expect("render resize");
        assert_eq!(painted_rows(&resized_output), 2);

        let mut full_renderer = PacketTerminalRenderer::new(2, 2);
        full_renderer.apply_and_render(&mut Vec::new(), &base).expect("render initial frame");
        let mut full_update = base;
        full_update.ops =
            vec![TerminalRenderUpdateOp { kind: TerminalRenderUpdateOpKind::FullVisibleReplace, ..TerminalRenderUpdateOp::default() }];
        let mut full_output = Vec::new();
        full_renderer.apply_and_render(&mut full_output, &full_update).expect("render full replacement");
        assert_eq!(painted_rows(&full_output), 2);
    }

    #[cfg(unix)]
    #[test]
    fn attach_foreground_uses_http_upgrade_request() {
        use std::{fs, os::unix::net::UnixListener, sync::mpsc, thread, time::Duration};

        let temp = tempfile::tempdir().expect("tempdir");
        let layout = RuntimeLayout::new(temp.path().to_path_buf());
        layout.ensure_daemon_dirs().expect("create daemon dirs");
        fs::create_dir_all(layout.session_dir("alpha")).expect("create session dir");
        let socket_path = session_socket_path(temp.path(), "alpha");
        let listener = UnixListener::bind(&socket_path).expect("bind socket");
        let (tx, rx) = mpsc::channel();
        let reader = thread::spawn(move || {
            use std::io::Write;

            let (mut stream, _) = listener.accept().expect("accept connection");
            let request = read_http_request_for_test(&mut stream);
            tx.send(request).expect("send request");
            stream
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: cleat-attach/1\r\nx-cleat-output-admission: 1\r\n\r\n")
                .expect("write response");
        });

        let attach = attach_foreground(&layout, "alpha", AttachmentIdentity::default(), false, false).expect("attach");
        drop(attach);
        let request = rx.recv_timeout(Duration::from_secs(1)).expect("receive request");

        reader.join().expect("join reader");
        assert!(request.starts_with("POST /sessions/alpha/attach HTTP/1.1\r\n"), "{request}");
        assert!(request.contains("Connection: Upgrade\r\n"), "{request}");
        assert!(request.contains("Upgrade: cleat-attach/1\r\n"), "{request}");
        // Capabilities are detected from the ambient environment, so compare
        // against the serialization of whatever detection currently reports.
        let expected_capabilities =
            serde_json::to_string(&super::attach_capabilities_to_http(attach_init_capabilities())).expect("serialize capabilities");
        assert!(request.contains(&format!(r#""capabilities":{expected_capabilities}"#)), "{request}");
        assert!(request.contains(r#""identity":{"kind":"principal","name":""}"#), "{request}");
    }

    #[test]
    fn cleanup_guard_writes_on_drop() {
        let output = Arc::new(Mutex::new(Vec::new()));
        let guard = AttachCleanupGuard::test_buffer(Arc::clone(&output));

        drop(guard);

        assert_eq!(
            *output.lock().expect("lock output"),
            b"\x1b_Ga=d,d=A,q=2;\x1b\\\x1b[?2026l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1016l\x1b[?2004l\x1b[?1004l\x1b[<u\x1b[r\x1b[0m\x1b[?25h\x1b[2J\x1b[H\x1b[?1049l"
        );
    }

    #[test]
    fn cleanup_writes_fixed_reset_sequence_when_emitted() {
        let output = Arc::new(Mutex::new(Vec::new()));
        let mut guard = AttachCleanupGuard::test_buffer(Arc::clone(&output));

        guard.emit().expect("emit cleanup");
        drop(guard);

        assert_eq!(
            *output.lock().expect("lock output"),
            b"\x1b_Ga=d,d=A,q=2;\x1b\\\x1b[?2026l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1016l\x1b[?2004l\x1b[?1004l\x1b[<u\x1b[r\x1b[0m\x1b[?25h\x1b[2J\x1b[H\x1b[?1049l"
        );
    }

    #[test]
    fn watcher_chrome_reserves_the_last_row_and_names_the_controller() {
        let mut output = Vec::new();
        super::render_seat_chrome_at_rows(
            &mut output,
            &cleat_protocol::protocol::SeatState {
                role: "watcher".to_string(),
                controller: Some(cleat_protocol::protocol::AttachmentIdentity {
                    kind: cleat_protocol::protocol::AttachmentKind::Supervisor,
                    name: "crew-runner".to_string(),
                }),
            },
            24,
            None,
        )
        .expect("render watcher chrome");

        let output = String::from_utf8(output).expect("watcher chrome is utf8");
        assert!(output.contains("\u{1b}[1;23r"));
        assert!(output.contains("\u{1b}[24;1H"));
        assert!(output.contains("watching — controller: crew-runner"));
    }

    #[test]
    fn watcher_chrome_strips_control_sequences_from_controller_identity() {
        let mut output = Vec::new();
        super::render_seat_chrome_at_rows(
            &mut output,
            &cleat_protocol::protocol::SeatState {
                role: "watcher".to_string(),
                controller: Some(cleat_protocol::protocol::AttachmentIdentity {
                    kind: cleat_protocol::protocol::AttachmentKind::Tool,
                    name: "bad\u{1b}]2;injected\u{7}\nname".to_string(),
                }),
            },
            24,
            None,
        )
        .expect("render sanitized watcher chrome");

        let output = String::from_utf8(output).expect("watcher chrome is utf8");
        assert!(!output.contains("\u{1b}]2;injected"));
        assert!(!output.contains('\u{7}'));
        assert!(!output.contains('\n'));
        assert!(output.contains("watching — controller: bad]2;injectedname"));
    }

    #[test]
    fn nested_watcher_chrome_composes_nesting_and_controller_on_one_row() {
        let state = cleat_protocol::protocol::SeatState {
            role: "watcher".into(),
            controller: Some(cleat_protocol::protocol::AttachmentIdentity {
                kind: cleat_protocol::protocol::AttachmentKind::Supervisor,
                name: "crew-runner".into(),
            }),
        };
        for rows in [1, 24] {
            let mut output = Vec::new();
            super::render_seat_chrome_at_rows(&mut output, &state, rows, Some("nested in source/shell")).unwrap();
            let output = String::from_utf8(output).unwrap();
            assert!(output.contains("nested in source/shell | watching — controller: crew-runner"));
            assert_eq!(output.matches("\x1b[2K").count(), 1, "must paint one combined banner");
        }
        let mut output = Vec::new();
        super::write_attach_output(&mut output, b"terminal output", Some(&state), Some("nested in source/shell")).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.starts_with("terminal output"));
        assert!(output.contains("nested in source/shell | watching — controller: crew-runner"));
        assert_eq!(output.matches("\x1b[2K").count(), 1);

        let mut watcher_state = Some(state);
        let mut output = Vec::new();
        super::update_watcher_chrome(
            &mut output,
            &mut watcher_state,
            cleat_protocol::protocol::SeatState { role: "controller".into(), controller: None },
            Some("nested in source/shell"),
        )
        .unwrap();
        assert!(watcher_state.is_none());
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("nested in source/shell"));
        assert!(!output.contains("watching"));
        assert_eq!(output.matches("\x1b[2K").count(), 1);
    }

    #[test]
    fn legacy_banner_strips_control_characters_from_nesting_text() {
        for role in ["watcher", "controller"] {
            let state = cleat_protocol::protocol::SeatState { role: role.into(), controller: None };
            let mut output = Vec::new();
            super::render_seat_chrome_at_rows(&mut output, &state, 24, Some("nested in source/bad\x1b]2;title\x07\nname")).unwrap();
            let output = String::from_utf8(output).unwrap();
            assert!(output.contains("nested in source/bad]2;titlename"));
            assert!(!output.contains("\x1b]2;title"));
            assert!(!output.contains('\x07'));
            assert!(!output.contains('\n'));
        }
    }

    #[test]
    fn controller_output_does_not_render_watcher_chrome() {
        let mut output = Vec::new();
        super::write_attach_output(&mut output, b"last terminal row", None, None).expect("relay controller output");

        assert_eq!(output, b"last terminal row");
    }

    #[test]
    fn cleanup_does_not_write_when_target_is_disabled() {
        let output = Arc::new(Mutex::new(Vec::new()));
        let mut guard = AttachCleanupGuard::test_buffer_disabled(Arc::clone(&output));

        guard.emit().expect("emit cleanup");
        drop(guard);

        assert!(output.lock().expect("lock output").is_empty());
    }

    #[test]
    fn graceful_socket_shutdown_classifies_broken_pipe_disconnects() {
        let err = std::io::Error::new(std::io::ErrorKind::BrokenPipe, "broken pipe");
        assert!(super::is_graceful_socket_shutdown(&err));
    }

    #[test]
    fn interrupted_socket_operations_are_retried() {
        let mut attempts = 0;

        let value = super::retry_interrupted(|| {
            attempts += 1;
            if attempts < 3 {
                Err(io::Error::new(io::ErrorKind::Interrupted, "injected interrupt"))
            } else {
                Ok(7)
            }
        })
        .expect("operation should succeed after transient interrupts");

        assert_eq!(value, 7);
        assert_eq!(attempts, 3);
    }

    #[cfg(unix)]
    #[test]
    fn packet_client_backlog_overflow_marks_client_dead_not_daemon_fatal() {
        let (stream, _peer) = std::os::unix::net::UnixStream::pair().expect("unix stream pair");
        let mut client = super::PacketClient::new(
            1,
            stream,
            Vec::new(),
            None,
            &cleat_protocol::packet::DirectorySnapshot { daemon: None, sessions: Vec::new() },
            None,
            crate::output_admission::OutputContext::External,
        )
        .expect("create packet client");
        client.stream_line().pending_output = super::PendingOutput::from(vec![0; super::MAX_PENDING_CLIENT_OUTPUT_BYTES - 1]);

        let frame = cleat_protocol::packet::PacketFrame { channel: 1, msg_type: 0, payload: vec![0; 64] };
        client.enqueue_frame(&frame).expect("overflow must not surface as a daemon-level error");

        assert!(client.dead, "overflowing client should be marked dead for reaping");
        assert!(client.stream_line().pending_output.is_empty(), "backlog should be released");

        client.enqueue_frame(&frame).expect("enqueue to a dead client is a no-op");
        assert!(client.stream_line().pending_output.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn dead_packet_client_does_not_hold_the_controller_slot() {
        let (stream, _peer) = std::os::unix::net::UnixStream::pair().expect("unix stream pair");
        let mut client = super::PacketClient::new(
            7,
            stream,
            Vec::new(),
            None,
            &cleat_protocol::packet::DirectorySnapshot { daemon: None, sessions: Vec::new() },
            None,
            crate::output_admission::OutputContext::External,
        )
        .expect("create packet client");
        let holder = super::PacketChannelRef::new(7, 1, 0);

        assert!(super::packet_controller_holder_is_live(holder, std::slice::from_ref(&client)));

        client.dead = true;
        assert!(!super::packet_controller_holder_is_live(holder, std::slice::from_ref(&client)));
        assert!(!super::packet_controller_holder_is_live(holder, &[]), "a reaped holder is not live either");
    }

    #[test]
    fn contain_session_unwind_contains_errors_as_faults() {
        let contained = super::contain_session_unwind("alpha", || -> Result<(), String> { Err("actor died".into()) });
        assert!(contained.is_none(), "a servicing error should fault the session, not the daemon");

        let ok = super::contain_session_unwind("alpha", || Ok(7));
        assert_eq!(ok, Some(7));
    }

    #[test]
    fn pending_output_partial_consumes_preserve_byte_order_without_upfront_memmove() {
        let mut pending = super::PendingOutput::new();
        pending.write_all(b"abcdefgh").expect("queue bytes");

        pending.consume(3);
        assert_eq!(pending.as_slice(), b"defgh");
        assert_eq!(pending.len(), 5);
        // Consumed less than remains: the cursor advances, nothing moves yet.
        assert_eq!(pending.start, 3);

        pending.write_all(b"ij").expect("queue more bytes");
        assert_eq!(pending.as_slice(), b"defghij");

        // Dead prefix (7) now exceeds the remainder (3): compaction fires.
        pending.consume(4);
        assert_eq!(pending.as_slice(), b"hij");
        assert_eq!(pending.start, 0);

        pending.consume(3);
        assert!(pending.is_empty());
        assert_eq!(pending.start, 0);
    }

    /// The zero-copy output path must produce byte-identical backlogs to the
    /// generic `Frame` path it replaces (issue #135).
    #[cfg(unix)]
    #[test]
    fn enqueue_output_frames_bytes_identically_to_enqueue_frame() {
        let (stream_a, _peer_a) = std::os::unix::net::UnixStream::pair().expect("unix stream pair");
        let (stream_b, _peer_b) = std::os::unix::net::UnixStream::pair().expect("unix stream pair");
        let capabilities = crate::vt::ClientCapabilities::conservative_fallback();
        let mut via_output = super::ActiveClient::new(stream_a, capabilities, AttachmentIdentity::default()).expect("create active client");
        let mut via_frame = super::ActiveClient::new(stream_b, capabilities, AttachmentIdentity::default()).expect("create active client");

        let payload = b"\x1b[1mchunk\x00\xff";
        via_output.enqueue_output(payload).expect("enqueue output payload");
        via_frame.enqueue_frame(&super::Frame::Output(payload.to_vec())).expect("enqueue output frame");

        assert_eq!(via_output.pending_output.as_slice(), via_frame.pending_output.as_slice());
    }

    #[cfg(unix)]
    #[test]
    fn active_client_rejects_unbounded_output_backlog() {
        let (stream, _peer) = std::os::unix::net::UnixStream::pair().expect("unix stream pair");
        let mut client =
            super::ActiveClient::new(stream, crate::vt::ClientCapabilities::conservative_fallback(), AttachmentIdentity::default())
                .expect("create active client");
        client.pending_output = super::PendingOutput::from(vec![0; super::MAX_PENDING_CLIENT_OUTPUT_BYTES - 1]);

        let err = client.enqueue_frame(&super::Frame::Output(vec![1])).expect_err("backlog should overflow");
        assert!(err.contains("client output backlog exceeded"));

        let err = client.enqueue_output(&[1]).expect_err("zero-copy path enforces the same backlog cap");
        assert!(err.contains("client output backlog exceeded"));
    }

    #[test]
    fn default_vt_engine_starts_with_default_size() {
        let session = SessionMetadata {
            id: "test".to_string(),
            vt_engine: vt::default_vt_engine_kind(),
            cwd: None,
            cmd: None,
            argv: None,
            tags: Vec::new(),
            environment_policy: crate::runtime::ChildEnvironmentPolicy::Inherit,
            environment: Vec::new(),
            record: false,
            initial_size: TerminalSize::default(),
            colors: cleat_protocol::vt::TerminalColors::default(),
        };
        let engine = default_vt_engine(&session).expect("create default vt engine");
        assert_eq!(engine.size(), (crate::runtime::DEFAULT_TERMINAL_COLS, crate::runtime::DEFAULT_TERMINAL_ROWS));
        #[cfg(feature = "ghostty-vt")]
        assert!(engine.supports_replay());
        #[cfg(not(feature = "ghostty-vt"))]
        assert!(!engine.supports_replay());
        #[cfg(feature = "ghostty-vt")]
        assert!(engine.replay_payload(&vt::ClientCapabilities::conservative_fallback()).expect("replay payload").is_some());
        #[cfg(not(feature = "ghostty-vt"))]
        assert_eq!(engine.replay_payload(&vt::ClientCapabilities::conservative_fallback()).expect("replay payload"), None);
    }

    #[test]
    fn vt_engine_helpers_feed_and_resize_default_engine() {
        let session = SessionMetadata {
            id: "test".to_string(),
            vt_engine: vt::default_vt_engine_kind(),
            cwd: None,
            cmd: None,
            argv: None,
            tags: Vec::new(),
            environment_policy: crate::runtime::ChildEnvironmentPolicy::Inherit,
            environment: Vec::new(),
            record: false,
            initial_size: TerminalSize { cols: 120, rows: 40 },
            colors: cleat_protocol::vt::TerminalColors::default(),
        };
        let mut engine = default_vt_engine(&session).expect("create default vt engine");
        assert_eq!(engine.size(), (120, 40));
        record_pty_output(engine.as_mut(), b"hello").expect("feed output");
        let replay =
            apply_attach_state(engine.as_mut(), 132, 40, &vt::ClientCapabilities::conservative_fallback()).expect("apply attach state");

        assert_eq!(engine.size(), (132, 40));
        #[cfg(feature = "ghostty-vt")]
        assert!(replay.is_some());
        #[cfg(not(feature = "ghostty-vt"))]
        assert_eq!(replay, None);
    }

    #[test]
    fn lifecycle_attach_init_capabilities_detect_from_environment() {
        // Detection reads the ambient environment, so assert the wiring rather
        // than a specific level; the pure detection logic is unit-tested in
        // `vt::tests`.
        assert_eq!(attach_init_capabilities(), vt::ClientCapabilities::detect());
    }

    fn screen_stable_fingerprint_with_cells(cell_count: usize, changed_prefix: usize) -> ScreenStableFingerprint {
        let cells = (0..cell_count)
            .map(|index| cleat_protocol::provider::TerminalCell {
                graphemes: vec![if index < changed_prefix { 'x' as u32 } else { 'a' as u32 }],
                ..cleat_protocol::provider::TerminalCell::default()
            })
            .collect();
        ScreenStableFingerprint {
            cols: cell_count as u16,
            rows: 1,
            viewport_kind: cleat_protocol::provider::TerminalViewportKind::LiveNormal,
            scrollback_offset_rows: 0,
            cells,
        }
    }

    #[test]
    fn screen_stable_tolerates_small_rendered_cell_churn() {
        let baseline = screen_stable_fingerprint_with_cells(80, 0);
        let spinner_tick = screen_stable_fingerprint_with_cells(80, SCREEN_STABLE_CHANGED_CELL_TOLERANCE);

        assert!(!baseline.significant_change_from(&spinner_tick));
    }

    #[test]
    fn screen_stable_resets_on_large_rendered_cell_change() {
        let baseline = screen_stable_fingerprint_with_cells(80, 0);
        let changed = screen_stable_fingerprint_with_cells(80, SCREEN_STABLE_CHANGED_CELL_TOLERANCE + 1);

        assert!(baseline.significant_change_from(&changed));
    }

    #[test]
    fn screen_stable_resets_on_geometry_change() {
        let baseline = screen_stable_fingerprint_with_cells(80, 0);
        let mut resized = baseline.clone();
        resized.cols = 40;

        assert!(baseline.significant_change_from(&resized));
    }

    #[test]
    fn screen_stable_observe_only_resets_timestamp_for_significant_changes() {
        let baseline = screen_stable_fingerprint_with_cells(80, 0);
        let mut state = ScreenStableState::new(baseline, Instant::now());
        let original_stable_since = state.stable_since;

        state.observe(screen_stable_fingerprint_with_cells(80, 1), original_stable_since + Duration::from_millis(100));
        assert_eq!(state.stable_since, original_stable_since);

        let reset_at = original_stable_since + Duration::from_millis(200);
        state.observe(screen_stable_fingerprint_with_cells(80, SCREEN_STABLE_CHANGED_CELL_TOLERANCE + 1), reset_at);
        assert_eq!(state.stable_since, reset_at);
    }

    #[test]
    fn screen_stable_snapshot_gating_tracks_render_generation() {
        // No fingerprint taken yet: always snapshot.
        assert!(super::screen_stable_needs_snapshot(0, None));
        // Nothing rendered since the last fingerprint: the screen cannot have
        // changed, skip the snapshot and let the stability window age.
        assert!(!super::screen_stable_needs_snapshot(7, Some(7)));
        // A pump advanced the generation: re-fingerprint.
        assert!(super::screen_stable_needs_snapshot(8, Some(7)));
    }

    #[test]
    fn lifecycle_apply_attach_state_uses_attach_capabilities_for_replay() {
        let mut engine = TestReplayProbeVtEngine::new(80, 24);
        let capabilities = vt::ClientCapabilities::new(vt::ColorLevel::Ansi256, true);

        let replay = apply_attach_state(&mut engine, 100, 30, &capabilities).expect("apply attach state");

        assert_eq!(engine.size(), (100, 30));
        assert_eq!(replay, Some(b"Ansi256:true".to_vec()));
    }

    #[test]
    fn client_install_plan_sends_snapshot_covered_chunks_only_to_existing_clients() {
        let (tap_tx, tap) = crate::host::actor::RawOutputTap::test_channel(2);
        tap_tx
            .send(crate::host::actor::RawOutputChunk { sequence: 1, bytes: b"line2\n".to_vec().into() })
            .expect("queue snapshot-covered output");
        tap_tx
            .send(crate::host::actor::RawOutputChunk { sequence: 2, bytes: b"line3\n".to_vec().into() })
            .expect("queue post-snapshot output");

        let plan = super::plan_raw_output_client_install(
            &tap,
            crate::host::actor::RawOutputReplay { payload: Some(b"line2\n".to_vec()), through_sequence: 1 },
            super::ReplayMode::FreshTerminal,
        );

        let super::RawOutputClientInstallPlan::Complete { existing_chunks, new_client_frames } = plan else {
            panic!("connected tap should produce a complete install plan");
        };
        assert_eq!(existing_chunks, vec![Arc::from(&b"line2\n"[..]), Arc::from(&b"line3\n"[..])]);
        assert_eq!(
            new_client_frames,
            vec![
                cleat_protocol::protocol::Frame::Output(b"line2\n".to_vec()),
                cleat_protocol::protocol::Frame::Output(b"line3\n".to_vec())
            ]
        );
    }

    #[test]
    fn resize_burst_is_coalesced_to_the_latest_geometry_without_reordering_input() {
        let mut frames = VecDeque::from([
            cleat_protocol::protocol::Frame::Resize { cols: 94, rows: 24 },
            cleat_protocol::protocol::Frame::Resize { cols: 95, rows: 30 },
            cleat_protocol::protocol::Frame::Resize { cols: 99, rows: 48 },
            cleat_protocol::protocol::Frame::Input(b"x".to_vec()),
            cleat_protocol::protocol::Frame::Resize { cols: 100, rows: 49 },
            cleat_protocol::protocol::Frame::Resize { cols: 101, rows: 50 },
        ]);

        super::coalesce_resize_bursts(&mut frames);

        assert_eq!(
            frames,
            VecDeque::from([
                cleat_protocol::protocol::Frame::Resize { cols: 99, rows: 48 },
                cleat_protocol::protocol::Frame::Input(b"x".to_vec()),
                cleat_protocol::protocol::Frame::Resize { cols: 101, rows: 50 },
            ])
        );
    }

    struct FakeRawOutputRecoverySource {
        seen_capabilities: RefCell<Vec<vt::ClientCapabilities>>,
        payloads: Vec<Option<Vec<u8>>>,
    }

    impl super::RawOutputRecoverySource for FakeRawOutputRecoverySource {
        fn recover_raw_output(&self, capabilities: Vec<vt::ClientCapabilities>) -> Result<crate::host::actor::RawOutputRecovery, String> {
            self.seen_capabilities.replace(capabilities);
            let (_tap_tx, tap) = crate::host::actor::RawOutputTap::test_channel(1);
            Ok(crate::host::actor::RawOutputRecovery { tap, payloads: self.payloads.clone() })
        }
    }

    #[test]
    fn disconnected_tap_recovers_with_terminal_reset_and_fresh_replay() {
        let (tap_tx, tap) = crate::host::actor::RawOutputTap::test_channel(1);
        tap_tx
            .send(crate::host::actor::RawOutputChunk { sequence: 1, bytes: b"queued\n".to_vec().into() })
            .expect("queue output before overflow");
        drop(tap_tx);
        let install = super::plan_raw_output_client_install(
            &tap,
            crate::host::actor::RawOutputReplay { payload: Some(b"stale snapshot".to_vec()), through_sequence: 0 },
            super::ReplayMode::FreshTerminal,
        );
        let super::RawOutputClientInstallPlan::Disconnected { existing_chunks } = install else {
            panic!("dropped tap sender should require recovery");
        };
        assert_eq!(existing_chunks, vec![Arc::from(&b"queued\n"[..])]);

        let capabilities = vt::ClientCapabilities::new(vt::ColorLevel::Ansi256, true);
        let source = FakeRawOutputRecoverySource {
            seen_capabilities: RefCell::new(Vec::new()),
            payloads: vec![Some(b"fresh snapshot with OVERFLOW_END".to_vec())],
        };
        let recovery = super::plan_raw_output_recovery(
            &source,
            &[super::RawOutputRecoveryRequest { capabilities, replay_mode: super::ReplayMode::ResetTerminal }],
        )
        .expect("plan recovery");

        assert_eq!(*source.seen_capabilities.borrow(), vec![capabilities]);
        assert_eq!(
            recovery.recipient_frames,
            vec![vec![
                cleat_protocol::protocol::Frame::Output(super::REATTACH_CLEAR_SEQUENCE.to_vec()),
                cleat_protocol::protocol::Frame::Output(b"fresh snapshot with OVERFLOW_END".to_vec())
            ]]
        );
    }

    #[cfg(not(feature = "ghostty-vt"))]
    #[test]
    fn vt_engine_helpers_compile_without_ghostty_feature() {
        let mut engine = vt::make_default_vt_engine(80, 24);

        record_pty_output(engine.as_mut(), b"hello").expect("feed output");
        let replay =
            apply_attach_state(engine.as_mut(), 100, 30, &vt::ClientCapabilities::conservative_fallback()).expect("apply attach state");

        assert_eq!(engine.size(), (100, 30));
        assert_eq!(replay, None);
    }
}

#[path = "session_in_app.rs"]
pub(crate) mod in_app;

#[cfg(unix)]
#[path = "session_transfer.rs"]
mod transfer_host;

#[path = "session_line.rs"]
mod session_line;

#[path = "session_older.rs"]
mod older_processes;
pub(crate) use older_processes::UPDATE_LIMIT;

#[cfg(all(test, unix))]
#[path = "session_packet_output_tests.rs"]
mod packet_output_tests;

#[cfg(all(test, feature = "ghostty-vt"))]
mod packet_keyboard_tests {
    use super::*;
    use crate::{
        attach_keyboard::KeyboardMode,
        vt::{ghostty::GhosttyVtEngine, VtEngine},
    };

    #[test]
    fn packet_keyboard_restores_outer_stack_across_screen_changes_and_cleanup() {
        let mut outer = GhosttyVtEngine::new(80, 24);
        outer.feed(b"\x1b[>5u").unwrap();
        let keyboard = Arc::new(Mutex::new(KeyboardMode::default()));
        let mut renderer = PacketTerminalRenderer::new(80, 24);
        renderer.keyboard = Some(keyboard.clone());
        let mut bytes = Vec::new();
        keyboard.lock().unwrap().enable(&mut bytes).unwrap();
        outer.feed(&bytes).unwrap();
        assert_eq!(outer.drain_replies(), b"\x1b[?31u");
        for alternate in [true, false, true, false, true] {
            bytes.clear();
            renderer
                .apply_and_render(
                    &mut bytes,
                    &TerminalRenderUpdate {
                        cols: 80,
                        rows: 24,
                        terminal_modes: cleat_protocol::vt::TerminalModeState { active_alternate_screen: alternate, ..Default::default() },
                        ..Default::default()
                    },
                )
                .unwrap();
            outer.feed(&bytes).unwrap();
            assert_eq!(outer.drain_replies(), b"\x1b[?31u");
        }
        let output = Arc::new(Mutex::new(Vec::new()));
        let mut cleanup = AttachCleanupGuard::test_buffer(output.clone());
        cleanup.keyboard = Some(keyboard);
        cleanup.emit().unwrap();
        cleanup.emit().unwrap();
        outer.feed(&output.lock().unwrap()).unwrap();
        outer.feed(crate::attach_keyboard::QUERY).unwrap();
        assert_eq!(outer.drain_replies(), b"\x1b[?5u");
    }

    #[test]
    fn decoded_pixel_positions_encode_for_cell_and_pixel_applications() {
        let mut mode = crate::attach_mouse::MouseMode::default();
        mode.set_pixel_origin(0);
        mode.reply(b"\x1b[6;20;10t");
        mode.reply(b"\x1b[?1016;2$y");
        mode.reply(b"\x1b[?1016;1$y");
        let event = mode.decode(b"\x1b[<0;16;26M").unwrap();
        for (format, expected) in [(b"\x1b[?1006h".as_slice(), b"\x1b[<0;2;2M".as_slice()), (b"\x1b[?1016h", b"\x1b[<0;16;26M")] {
            let mut app = GhosttyVtEngine::new(80, 24);
            app.set_cell_size(10, 20).unwrap();
            app.feed(b"\x1b[?1000h").unwrap();
            app.feed(format).unwrap();
            let bytes = app
                .encode_mouse(
                    vt::MouseAction::Press,
                    Some(vt::MouseButton::Left),
                    true,
                    Default::default(),
                    event.x_px * 10.0,
                    event.y_px * 20.0,
                )
                .unwrap();
            assert_eq!(bytes, expected);
            let wheel = crate::host::actor::mouse_report_bytes_from_wheel(
                crate::host::actor::SessionWheelEvent {
                    modifiers: Default::default(),
                    cell_col: event.cell_col,
                    cell_row: event.cell_row,
                    x_px: event.x_px * 10.0,
                    y_px: event.y_px * 20.0,
                    wheel_delta_x: 0.0,
                    wheel_delta_y: 1.0,
                },
                app.terminal_mode_state().unwrap(),
            )
            .unwrap();
            let expected_wheel = String::from_utf8(expected.to_vec()).unwrap().replacen("<0;", "<64;", 1);
            assert_eq!(wheel, expected_wheel.as_bytes());
        }
    }

    #[test]
    fn pixel_mouse_format_survives_application_mode_changes_and_cleanup_disables_it() {
        let mut outer = GhosttyVtEngine::new(80, 24);
        outer.feed(b"\x1b[?1006h\x1b[?1016h").unwrap();
        let mut previous = cleat_protocol::vt::TerminalModeState::default();
        for tracking in [
            cleat_protocol::vt::MouseTrackingMode::Normal,
            cleat_protocol::vt::MouseTrackingMode::Any,
            cleat_protocol::vt::MouseTrackingMode::None,
        ] {
            let current = cleat_protocol::vt::TerminalModeState {
                mouse_tracking_mode: tracking,
                active_alternate_screen: !previous.active_alternate_screen,
                ..Default::default()
            };
            let mut bytes = Vec::new();
            render_packet_terminal_modes(&mut bytes, previous, current).unwrap();
            outer.feed(&bytes).unwrap();
            assert_eq!(outer.terminal_mode_state().unwrap().mouse_report_format, cleat_protocol::vt::MouseReportFormat::SgrPixels);
            previous = current;
        }
        let mut bytes = Vec::new();
        write_detach_cleanup(&mut bytes).unwrap();
        outer.feed(&bytes).unwrap();
        assert!(!outer.terminal_mode_state().unwrap().mouse_sgr_pixels);
    }

    #[test]
    fn outer_kitty_events_are_reencoded_for_each_applications_current_mode() {
        use crate::attach_input::{Action, InputDecoder};
        let mut legacy = GhosttyVtEngine::new(80, 24);
        let mut kitty = GhosttyVtEngine::new(80, 24);
        kitty.feed(b"\x1b[>3u").unwrap();
        let mut decoder = InputDecoder::new(0x1d);
        decoder.set_keyboard_flags(31);
        let mut legacy_bytes = Vec::new();
        let mut kitty_bytes = Vec::new();
        for action in decoder.feed(b"\x1b[97;5u\x1b[97;5:2u\x1b[97;1:3u") {
            let Action::Key(event) = action else { panic!("expected key") };
            legacy_bytes.extend(legacy.encode_key(&event).unwrap());
            kitty_bytes.extend(kitty.encode_key(&event).unwrap());
        }
        assert_eq!(legacy_bytes, b"\x01\x01");
        assert_eq!(kitty_bytes, b"\x1b[97;5u\x1b[97;5:2u\x1b[97;1:3u");
    }
}

#[cfg(test)]
#[path = "session_repaint_measurements.rs"]
mod repaint_measurements;
